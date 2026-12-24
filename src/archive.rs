//! Makes zip files, and unpacks zip, tar and tar.gz. Plain formats read and written here; only the
//! compression itself comes from `flate2`, which the picture decoder already brings along.
//!
//! Unpacking never trusts the archive: names can't lead outside the new folder, links are left
//! out, nothing is overwritten, and a half-finished folder is removed.
use crate::fsops::{free_path, Progress};
use flate2::{read::DeflateDecoder, read::MultiGzDecoder, write::DeflateEncoder, Compression, Crc};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The largest size the plain zip format can write down.
const ZIP_MOST: u64 = u32::MAX as u64 - 1;

/// Can this be unpacked here?
pub fn can_extract(path: &Path) -> bool {
    kind(path).is_some()
}

#[derive(Clone, Copy, PartialEq)]
enum Packed {
    Zip,
    Tar,
    TarGz,
}

fn kind(path: &Path) -> Option<Packed> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    if name.ends_with(".zip") {
        Some(Packed::Zip)
    } else if name.ends_with(".tar") {
        Some(Packed::Tar)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some(Packed::TarGz)
    } else {
        None
    }
}

/// The archive's name without its ending: what its folder is called.
fn stem(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let cut = [".tar.gz", ".tgz", ".tar", ".zip"].iter().find(|e| name.to_lowercase().ends_with(**e)).map_or(0, |e| e.len());
    match name.get(..name.len() - cut) {
        Some(s) if !s.trim_matches('.').is_empty() => s.to_string(),
        _ => "Archive".into(),
    }
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "stopped")
}

fn bad(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.to_string())
}

/// Copies everything from `from` to `to`, counting and stopping on the way. At most `most` bytes:
/// an archive that holds more than it says is damaged, or a trap.
fn pump(from: &mut impl Read, to: &mut impl Write, most: u64, pr: &Progress) -> io::Result<(u64, u32)> {
    let mut buf = vec![0u8; 128 * 1024];
    let (mut n, mut crc) = (0u64, Crc::new());
    loop {
        if pr.stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let k = match from.read(&mut buf) {
            Ok(0) => return Ok((n, crc.sum())),
            Ok(k) => k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        n += k as u64;
        if n > most {
            return Err(bad("it holds more than it says"));
        }
        crc.update(&buf[..k]);
        to.write_all(&buf[..k])?;
        pr.add(k as u64);
    }
}

// ---------- making a zip ----------

struct Written {
    name: String,
    crc: u32,
    packed: u64,
    size: u64,
    at: u64,
    stamp: u32,
    method: u16,
    mode: u32,
}

/// Packs `paths` into a new zip in `dir`. Returns where it is.
pub fn compress(paths: &[PathBuf], dir: &Path, total: &AtomicU64, pr: &Progress) -> Result<PathBuf, String> {
    total.store(paths.iter().map(|p| crate::fsops::tree_size(p).0).sum(), Ordering::Relaxed);
    let name = match paths {
        [one] => one.file_name().map_or_else(|| "Archive".into(), |n| n.to_string_lossy().into_owned()),
        _ => "Archive".into(),
    };
    let to = free_path(dir, &format!("{name}.zip"));
    let made = File::create_new(&to).and_then(|f| {
        let mut out = BufWriter::new(f);
        let mut done = Vec::new();
        for p in paths {
            let name = p.file_name().ok_or_else(|| bad("no name"))?.to_string_lossy().into_owned();
            pack(&mut out, p, name, &mut done, pr)?;
        }
        finish_zip(&mut out, &done)?;
        out.flush()
    });
    match made {
        Ok(()) => Ok(to),
        Err(e) => {
            // Only what this call just made.
            let _ = fs::remove_file(&to);
            Err(format!("couldn't make the zip: {e}"))
        }
    }
}

fn pack(out: &mut BufWriter<File>, path: &Path, name: String, done: &mut Vec<Written>, pr: &Progress) -> io::Result<()> {
    if pr.stop.load(Ordering::Relaxed) {
        return Err(stopped());
    }
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() && !m.is_file() {
        pr.skipped.fetch_add(1, Ordering::Relaxed); // links, pipes and devices
        return Ok(());
    }
    if done.len() >= 65_000 || name.len() > 60_000 {
        return Err(bad("too many files for one zip"));
    }
    let at = out.stream_position()?;
    if m.len() > ZIP_MOST || at > ZIP_MOST {
        return Err(bad("a zip can't hold more than 4 GB"));
    }
    let name = if m.is_dir() { format!("{name}/") } else { name };
    // Pictures, films and archives are compressed already: trying again only takes time.
    let squeezed =
        matches!(crate::kinds::of(path, m.is_dir()), crate::kinds::Kind::Video | crate::kinds::Kind::Archive | crate::kinds::Kind::Folder)
            || matches!(crate::kinds::ext(path).as_str(), "jpg" | "jpeg" | "png" | "webp" | "mp3" | "m4a" | "ogg" | "opus" | "flac");
    #[cfg(unix)]
    let mode = std::os::unix::fs::MetadataExt::mode(&m);
    #[cfg(not(unix))]
    let mode = if m.is_dir() { 0o040_755 } else { 0o100_644 };
    let mut w = Written {
        name,
        crc: 0,
        packed: 0,
        size: 0,
        at,
        stamp: dos_time(m.modified().map(crate::time::unix).unwrap_or(0) + crate::time::local_offset()),
        method: if squeezed { 0 } else { 8 },
        mode,
    };
    out.write_all(&local_header(&w))?;
    if m.is_file() {
        let start = out.stream_position()?;
        let mut f = File::open(path)?;
        (w.size, w.crc) = if w.method == 8 {
            let mut z = DeflateEncoder::new(&mut *out, Compression::default());
            let r = pump(&mut f, &mut z, ZIP_MOST, pr)?;
            z.finish()?;
            r
        } else {
            pump(&mut f, out, ZIP_MOST, pr)?
        };
        let end = out.stream_position()?;
        w.packed = end - start;
        if w.packed > ZIP_MOST {
            return Err(bad("a zip can't hold more than 4 GB"));
        }
        // The sizes are known only now: go back and fill them in.
        out.seek(SeekFrom::Start(at))?;
        out.write_all(&local_header(&w))?;
        out.seek(SeekFrom::Start(end))?;
    }
    let inner = m.is_dir().then(|| w.name.clone());
    done.push(w);
    if let Some(prefix) = inner {
        let mut kids: Vec<_> = fs::read_dir(path)?.collect::<io::Result<_>>()?;
        kids.sort_by_key(|e| e.file_name());
        for e in kids {
            pack(out, &e.path(), format!("{prefix}{}", e.file_name().to_string_lossy()), done, pr)?;
        }
    }
    Ok(())
}

/// The fields a file's own header and its line in the list at the end share.
fn common(w: &Written) -> Vec<u8> {
    let mut b = Vec::with_capacity(26);
    b.extend(20u16.to_le_bytes()); // needs zip 2.0
    b.extend(0x0800u16.to_le_bytes()); // names are UTF-8
    b.extend(w.method.to_le_bytes());
    b.extend(w.stamp.to_le_bytes());
    b.extend(w.crc.to_le_bytes());
    b.extend((w.packed as u32).to_le_bytes());
    b.extend((w.size as u32).to_le_bytes());
    b.extend((w.name.len() as u16).to_le_bytes());
    b.extend(0u16.to_le_bytes()); // no extra fields
    b
}

fn local_header(w: &Written) -> Vec<u8> {
    let mut b = b"PK\x03\x04".to_vec();
    b.extend(common(w));
    b.extend(w.name.as_bytes());
    b
}

fn finish_zip(out: &mut BufWriter<File>, done: &[Written]) -> io::Result<()> {
    let start = out.stream_position()?;
    for w in done {
        out.write_all(b"PK\x01\x02")?;
        out.write_all(&(3u16 << 8 | 20).to_le_bytes())?; // made on Unix, so permissions count
        out.write_all(&common(w))?;
        out.write_all(&[0; 6])?; // no comment, first disk, no internal attributes
        out.write_all(&(w.mode << 16 | if w.name.ends_with('/') { 0x10 } else { 0 }).to_le_bytes())?;
        out.write_all(&(w.at as u32).to_le_bytes())?;
        out.write_all(w.name.as_bytes())?;
    }
    let end = out.stream_position()?;
    if end > ZIP_MOST {
        return Err(bad("a zip can't hold more than 4 GB"));
    }
    out.write_all(b"PK\x05\x06\0\0\0\0")?;
    out.write_all(&(done.len() as u16).to_le_bytes())?;
    out.write_all(&(done.len() as u16).to_le_bytes())?;
    out.write_all(&((end - start) as u32).to_le_bytes())?;
    out.write_all(&(start as u32).to_le_bytes())?;
    out.write_all(&[0, 0])
}

/// Local time as zip keeps it: two 16-bit halves, years from 1980, two-second steps.
fn dos_time(local: i64) -> u32 {
    let (y, m, d) = crate::time::civil(local.div_euclid(86_400));
    let s = local.rem_euclid(86_400) as u32;
    if !(1980..2108).contains(&y) {
        return 1 << 21 | 1 << 16; // 1 January 1980
    }
    (((y - 1980) as u32) << 25) | (m << 21) | (d << 16) | ((s / 3600) << 11) | ((s / 60 % 60) << 5) | (s % 60 / 2)
}

// ---------- unpacking ----------

/// Unpacks into a new folder in `dir`, named after the archive (or after the one thing in it).
/// Returns where it landed.
pub fn extract(path: &Path, dir: &Path, total: &AtomicU64, pr: &Progress) -> Result<PathBuf, String> {
    let kind = kind(path).ok_or("Tidyfold unpacks zip, tar and tar.gz")?;
    // Out of sight until it's whole.
    let work = free_path(dir, &format!(".tidyfold-unpacking-{}", std::process::id()));
    fs::create_dir(&work).map_err(|e| e.to_string())?;
    let r = match kind {
        Packed::Zip => unzip(path, &work, total, pr),
        Packed::Tar => {
            total.store(path.metadata().map(|m| m.len()).unwrap_or(0), Ordering::Relaxed);
            File::open(path).and_then(|f| untar(BufReader::new(f), &work, pr))
        }
        // How much a tar.gz holds isn't written anywhere: the bar stays open-ended.
        Packed::TarGz => File::open(path).and_then(|f| untar(MultiGzDecoder::new(BufReader::new(f)), &work, pr)),
    };
    let landed = r.and_then(|()| {
        let kids: Vec<_> = fs::read_dir(&work)?.collect::<io::Result<_>>()?;
        match kids.as_slice() {
            // One folder (or file) inside: no need for another folder around it.
            [one] => {
                let to = free_path(dir, &one.file_name().to_string_lossy());
                fs::rename(one.path(), &to)?;
                fs::remove_dir(&work)?;
                Ok(to)
            }
            [] => Err(bad("there's nothing in it to unpack")),
            _ => {
                let to = free_path(dir, &stem(path));
                fs::rename(&work, &to)?;
                Ok(to)
            }
        }
    });
    landed.map_err(|e| {
        // Only the folder this call just made.
        let _ = fs::remove_dir_all(&work);
        format!("couldn't unpack “{}”: {e}", path.file_name().unwrap_or_default().to_string_lossy())
    })
}

/// Where an archive's name goes inside `root`. None for the folder itself; an error for a name
/// that tries to get out.
fn place(root: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    let name = name.replace('\\', "/");
    let mut to = root.to_path_buf();
    let mut any = false;
    if name.starts_with('/') || name.contains('\0') {
        return Err(bad("it tries to write outside its own folder"));
    }
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(bad("it tries to write outside its own folder")),
            // On Windows a colon names a drive or a hidden stream.
            p if cfg!(windows) => {
                to.push(p.replace([':', '*', '?', '"', '<', '>', '|'], "_"));
                any = true;
            }
            p => {
                to.push(p);
                any = true;
            }
        }
    }
    Ok(any.then_some(to))
}

/// Writes one file out. Nothing is overwritten: a second file of the same name is left out.
fn put(to: &Path, from: &mut impl Read, most: u64, mode: u32, modified: i64, pr: &Progress) -> io::Result<Option<(u64, u32)>> {
    if let Some(d) = to.parent() {
        fs::create_dir_all(d)?;
    }
    let mut f = match File::create_new(to) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            pr.skipped.fetch_add(1, Ordering::Relaxed);
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let r = pump(from, &mut f, most, pr)?;
    // Runnable files stay runnable; nothing gets special rights from an archive.
    #[cfg(unix)]
    if mode & 0o111 != 0 {
        let _ = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o755));
    }
    let _ = mode;
    if modified > 0 {
        let _ = f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(modified as u64));
    }
    Ok(Some(r))
}

fn n16(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u64)
}

fn n32(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
}

fn n64(b: &[u8], i: usize) -> u64 {
    n32(b, i) | n32(b, i + 4) << 32
}

fn unzip(path: &Path, root: &Path, total: &AtomicU64, pr: &Progress) -> io::Result<()> {
    let damaged = || bad("the zip is damaged or cut short");
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    // The end record is in the last 22 bytes plus a comment of up to 64 KB.
    let tail_len = len.min(22 + 65_535 + 20);
    f.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0; tail_len as usize];
    f.read_exact(&mut tail)?;
    let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..].starts_with(b"PK\x05\x06")).ok_or_else(damaged)?;
    let (mut size, mut at) = (n32(&tail, end + 12), n32(&tail, end + 16));
    // Big zips keep the real numbers in a second record, and where that is just before this one.
    if end >= 20 && tail[end - 20..].starts_with(b"PK\x06\x07") {
        let mut b = [0; 56];
        f.seek(SeekFrom::Start(n64(&tail, end - 20 + 8)))?;
        f.read_exact(&mut b)?;
        if b.starts_with(b"PK\x06\x06") {
            (size, at) = (n64(&b, 40), n64(&b, 48));
        }
    }
    if size > 256_000_000 || at.checked_add(size).is_none_or(|e| e > len) {
        return Err(damaged());
    }
    let mut list = vec![0; size as usize];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut list)?;

    struct Item {
        name: String,
        flags: u64,
        method: u64,
        crc: u32,
        packed: u64,
        size: u64,
        at: u64,
        mode: u32,
        modified: i64,
    }
    let mut items = Vec::new();
    let mut i = 0;
    while list.len() >= i + 46 && list[i..].starts_with(b"PK\x01\x02") {
        let h = &list[i..];
        let (n, extra, comment) = (n16(h, 28) as usize, n16(h, 30) as usize, n16(h, 32) as usize);
        let name = String::from_utf8_lossy(h.get(46..46 + n).ok_or_else(damaged)?).into_owned();
        let mut it = Item {
            name,
            flags: n16(h, 8),
            method: n16(h, 10),
            crc: n32(h, 16) as u32,
            packed: n32(h, 20),
            size: n32(h, 24),
            at: n32(h, 42),
            // The upper half is Unix's mode, when it was made on Unix.
            mode: if h[5] == 3 { (n32(h, 38) >> 16) as u32 } else { 0 },
            modified: from_dos(n32(h, 12) as u32) - crate::time::local_offset(),
        };
        // Numbers too big for 32 bits are in an extra field, in this order, only those needed.
        let mut x = h.get(46 + n..46 + n + extra).ok_or_else(damaged)?;
        while x.len() >= 4 {
            let l = n16(x, 2) as usize;
            let Some(body) = x.get(4..4 + l) else { break };
            if n16(x, 0) == 1 {
                let mut k = 0;
                for v in [&mut it.size, &mut it.packed, &mut it.at] {
                    if *v == u32::MAX as u64 && body.len() >= k + 8 {
                        *v = n64(body, k);
                        k += 8;
                    }
                }
            }
            x = &x[4 + l..];
        }
        items.push(it);
        i += 46 + n + extra + comment;
    }
    let sum = items.iter().fold(0u64, |a, it| a.saturating_add(it.size));
    total.store(sum, Ordering::Relaxed);
    if let Some((_, free)) = crate::places::space(root).filter(|(_, free)| sum > *free) {
        return Err(bad(&format!("it needs {} and only {} is free", crate::time::size(sum), crate::time::size(free))));
    }
    for it in items {
        let Some(to) = place(root, &it.name)? else { continue };
        if it.name.ends_with('/') || it.name.ends_with('\\') {
            fs::create_dir_all(&to)?;
            continue;
        }
        if it.mode & 0o170_000 == 0o120_000 {
            pr.skipped.fetch_add(1, Ordering::Relaxed); // a link could lead anywhere
            continue;
        }
        if it.flags & 1 != 0 {
            return Err(bad("it's locked with a password, which Tidyfold can't open yet"));
        }
        let mut head = [0; 30];
        f.seek(SeekFrom::Start(it.at))?;
        f.read_exact(&mut head)?;
        if !head.starts_with(b"PK\x03\x04") {
            return Err(damaged());
        }
        f.seek(SeekFrom::Current((n16(&head, 26) + n16(&head, 28)) as i64))?;
        let data = BufReader::new((&f).take(it.packed));
        let got = match it.method {
            0 => put(&to, &mut { data }, it.size, it.mode, it.modified, pr)?,
            8 => put(&to, &mut DeflateDecoder::new(data), it.size, it.mode, it.modified, pr)?,
            _ => return Err(bad("it uses a kind of compression Tidyfold doesn't know")),
        };
        if got.is_some_and(|(n, crc)| n != it.size || crc != it.crc) {
            return Err(damaged());
        }
    }
    Ok(())
}

fn from_dos(v: u32) -> i64 {
    let day = crate::search::days(1980 + (v >> 25) as i64, (v >> 21 & 15).max(1) as i64, (v >> 16 & 31).max(1) as i64);
    day * 86_400 + (v >> 11 & 31) as i64 * 3600 + (v >> 5 & 63) as i64 * 60 + (v & 31) as i64 * 2
}

fn untar(mut from: impl Read, root: &Path, pr: &Progress) -> io::Result<()> {
    let text = |b: &[u8]| String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned();
    // A name too long for the header comes in a record of its own, before the file.
    let (mut long, mut long_size): (Option<String>, Option<u64>) = (None, None);
    let mut any = false;
    loop {
        let mut h = [0u8; 512];
        match from.read_exact(&mut h) {
            Ok(()) => {}
            // Some tars just stop, without the two empty blocks at the end.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && any => return Ok(()),
            Err(e) => return Err(e),
        }
        if h.iter().all(|&b| b == 0) {
            return Ok(());
        }
        let sum: u64 = h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u64 }).sum();
        if number(&h[148..156]) != Some(sum) {
            return Err(bad("the tar is damaged"));
        }
        any = true;
        let what = h[156];
        let size = long_size.take().or_else(|| number(&h[124..136])).ok_or_else(|| bad("the tar is damaged"))?;
        let pad = (512 - size % 512) % 512;
        if matches!(what, b'L' | b'x') {
            if size > 1_000_000 {
                return Err(bad("the tar is damaged"));
            }
            let mut b = vec![0; size as usize];
            from.read_exact(&mut b)?;
            io::copy(&mut (&mut from).take(pad), &mut io::sink())?;
            if what == b'L' {
                long = Some(text(&b));
            } else {
                let (path, size) = pax(&b);
                long = path.or(long);
                long_size = size;
            }
            continue;
        }
        let name = long.take().unwrap_or_else(|| {
            let (name, prefix) = (text(&h[..100]), text(&h[345..500]));
            // The prefix is only a name in the POSIX kind of tar.
            if h[257..263] == *b"ustar\0" && !prefix.is_empty() {
                format!("{prefix}/{name}")
            } else {
                name
            }
        });
        let mut data = (&mut from).take(size);
        match (what, place(root, &name)?) {
            (b'5', Some(to)) => fs::create_dir_all(to)?,
            (b'0' | 0 | b'7', Some(to)) if name.ends_with('/') => fs::create_dir_all(to)?,
            (b'0' | 0 | b'7', Some(to)) => {
                let mode = number(&h[100..108]).unwrap_or(0) as u32;
                let when = number(&h[136..148]).unwrap_or(0).min(i64::MAX as u64 / 2) as i64;
                if put(&to, &mut data, size, mode, when, pr)?.is_some_and(|(n, _)| n != size) {
                    return Err(bad("the archive is cut short"));
                }
            }
            (b'g', _) | (_, None) => {}
            _ => _ = pr.skipped.fetch_add(1, Ordering::Relaxed), // links and devices
        }
        // Whatever wasn't used, and the padding up to the next block.
        io::copy(&mut data, &mut io::sink())?;
        io::copy(&mut (&mut from).take(pad), &mut io::sink())?;
    }
}

/// Tar's numbers: octal digits, or raw bytes when the first bit is set.
fn number(b: &[u8]) -> Option<u64> {
    if b[0] & 0x80 != 0 {
        return b[1..].iter().try_fold(0u64, |n, &c| n.checked_mul(256)?.checked_add(c as u64));
    }
    let s = std::str::from_utf8(b).ok()?.trim_matches(['\0', ' ']);
    if s.is_empty() {
        Some(0)
    } else {
        u64::from_str_radix(s, 8).ok()
    }
}

/// The path and size from a pax record: lines of `length key=value`.
fn pax(mut b: &[u8]) -> (Option<String>, Option<u64>) {
    let (mut path, mut size) = (None, None);
    while let Some(sp) = b.iter().position(|&c| c == b' ') {
        let Some(len) = std::str::from_utf8(&b[..sp]).ok().and_then(|s| s.parse::<usize>().ok()) else { break };
        if len <= sp + 1 || len > b.len() {
            break;
        }
        let line = String::from_utf8_lossy(&b[sp + 1..len]).into_owned();
        match line.trim_end_matches('\n').split_once('=') {
            Some(("path", v)) => path = Some(v.to_string()),
            Some(("size", v)) => size = v.parse().ok(),
            _ => {}
        }
        b = &b[len..];
    }
    (path, size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;

    fn unpack(a: &Path, to: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(to).unwrap();
        extract(a, to, &Default::default(), &Default::default())
    }

    #[test]
    fn zips_and_unzips() {
        let d = scratch("zip");
        fs::create_dir_all(d.join("Trip ছবি/empty")).unwrap();
        fs::write(d.join("Trip ছবি/notes.txt"), "hello ".repeat(5000)).unwrap();
        fs::write(d.join("Trip ছবি/pic.jpg"), [1, 2, 3]).unwrap();
        let zip = compress(&[d.join("Trip ছবি")], &d, &Default::default(), &Default::default()).unwrap();
        assert!(zip.ends_with("Trip ছবি.zip") && fs::metadata(&zip).unwrap().len() < 5000);
        let out = unpack(&zip, &d.join("out")).unwrap();
        assert_eq!(out, d.join("out/Trip ছবি"), "no folder around a single folder");
        assert_eq!(fs::read_to_string(out.join("notes.txt")).unwrap(), "hello ".repeat(5000));
        assert_eq!(fs::read(out.join("pic.jpg")).unwrap(), [1, 2, 3]);
        assert!(out.join("empty").is_dir());

        // One changed byte is noticed, and nothing half-unpacked stays behind.
        let mut b = fs::read(&zip).unwrap();
        let at = b.windows(3).position(|w| w == [1, 2, 3]).unwrap();
        b[at] = 9;
        fs::write(d.join("bad.zip"), b).unwrap();
        assert!(unpack(&d.join("bad.zip"), &d.join("out2")).is_err());
        assert_eq!(fs::read_dir(d.join("out2")).unwrap().count(), 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn names_cant_get_out() {
        let r = Path::new("/r");
        assert_eq!(place(r, "a/./b").unwrap(), Some(PathBuf::from("/r/a/b")));
        assert_eq!(place(r, "./").unwrap(), None);
        for evil in ["../x", "a/../../x", "/etc/passwd", "a\\..\\..\\x", "\\x"] {
            assert!(place(r, evil).is_err(), "{evil}");
        }
    }

    /// Checked against the system's own tools where they exist, both ways.
    #[cfg(target_os = "linux")]
    #[test]
    fn agrees_with_tar_and_unzip() {
        let d = scratch("tar");
        let deep = format!("src/{}/{}", "long-folder-name-".repeat(5), "another-long-name-".repeat(5));
        fs::create_dir_all(d.join(&deep)).unwrap();
        fs::write(d.join(&deep).join("file.txt"), "deep").unwrap();
        fs::write(d.join("src/run.sh"), "#!/bin/sh").unwrap();
        fs::set_permissions(d.join("src/run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d.join("src/link")).unwrap();
        for (flags, name) in [("--format=gnu", "a.tar"), ("--format=pax", "b.tar"), ("-z", "c.tar.gz")] {
            let ok = std::process::Command::new("tar").current_dir(&d).args([flags, "-cf", name, "src"]).status();
            if !ok.is_ok_and(|s| s.success()) {
                return;
            }
            let out = unpack(&d.join(name), &d.join(format!("out-{name}"))).unwrap();
            assert_eq!(fs::read_to_string(out.join(deep.strip_prefix("src/").unwrap()).join("file.txt")).unwrap(), "deep", "{name}");
            let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(out.join("run.sh")).unwrap().permissions());
            assert_ne!(mode & 0o100, 0);
            assert!(fs::symlink_metadata(out.join("link")).is_err(), "links are left out");
        }
        let zip = compress(&[d.join("src")], &d, &Default::default(), &Default::default()).unwrap();
        if let Ok(o) = std::process::Command::new("unzip").arg("-t").arg(&zip).output() {
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
