//! From Photoloft, by the same maker. The one place a photo is turned into pixels for Photos. Ordinary pictures are decoded directly, camera
//! RAW shows the JPEG the camera embedded ([`crate::raw`]), and iPhone HEIC is converted once by the
//! system's own decoder into the cache. Originals are only ever read.
use crate::raw;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

const RAW: &[(&str, &str)] = &[
    ("dng", "DNG RAW"),
    ("cr2", "Canon RAW (CR2)"),
    ("cr3", "Canon RAW (CR3)"),
    ("nef", "Nikon RAW (NEF)"),
    ("nrw", "Nikon RAW (NRW)"),
    ("arw", "Sony RAW (ARW)"),
    ("sr2", "Sony RAW (SR2)"),
    ("orf", "Olympus RAW (ORF)"),
    ("rw2", "Panasonic RAW (RW2)"),
    ("raf", "Fuji RAW (RAF)"),
    ("pef", "Pentax RAW (PEF)"),
    ("srw", "Samsung RAW (SRW)"),
    ("erf", "Epson RAW (ERF)"),
    ("3fr", "Hasselblad RAW (3FR)"),
    ("mef", "Mamiya RAW (MEF)"),
    ("mos", "Leaf RAW (MOS)"),
    ("kdc", "Kodak RAW (KDC)"),
    ("dcr", "Kodak RAW (DCR)"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Plain,
    Raw,
    Heic,
}

fn extension(path: &Path) -> String {
    path.extension().map_or(String::new(), |e| e.to_string_lossy().to_ascii_lowercase())
}

pub fn kind(path: &Path) -> Kind {
    let e = extension(path);
    if e == "heic" || e == "heif" {
        Kind::Heic
    } else if RAW.iter().any(|r| r.0 == e) {
        Kind::Raw
    } else {
        Kind::Plain
    }
}

/// Pictures made from iPhone photos: safe to delete, they are made again.
fn cache_dir() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_else(std::env::temp_dir);
    if cfg!(windows) {
        var("LOCALAPPDATA").unwrap_or(home).join("Tidyfold").join("cache")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Caches/Tidyfold")
    } else {
        var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")).join("tidyfold")
    }
}

/// Is this a file extension this module adds to the ordinary picture formats?
pub fn is_extra(path: &Path) -> bool {
    kind(path) != Kind::Plain
}

/// Decodes a photo the right way up.
pub fn open(path: &Path) -> Result<DynamicImage, String> {
    match kind(path) {
        Kind::Plain => decode(path, true),
        Kind::Raw => {
            let file = File::open(path).map_err(|e| e.to_string())?;
            let (jpeg, meta) = raw::preview_jpeg(file)?;
            let mut img = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).map_err(|e| e.to_string())?;
            if let Some(o) = meta.orientation.and_then(|o| image::metadata::Orientation::from_exif(o as u8)) {
                img.apply_orientation(o);
            }
            Ok(img)
        }
        // libheif and Windows turn the pixels themselves (an orientation tag left behind would turn
        // them twice); macOS `sips` keeps the tag.
        Kind::Heic => decode(&converted(path)?, cfg!(target_os = "macos")),
    }
}

fn decode(path: &Path, orient: bool) -> Result<DynamicImage, String> {
    let e = |e: image::ImageError| e.to_string();
    let reader = ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(e)?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(e)?;
    if orient {
        img.apply_orientation(orientation);
    }
    Ok(img)
}

/// What a RAW or HEIC file says about itself, without decoding it.
#[derive(Default)]
pub struct Details {
    pub format: String,
    /// The picture's size as shown (turned upright); 0 if unknown.
    pub width: u32,
    pub height: u32,
    pub meta: raw::Meta,
}

pub fn details(path: &Path) -> Details {
    let mut d = Details::default();
    let ext = extension(path);
    match kind(path) {
        Kind::Plain => {}
        Kind::Raw => {
            d.format = RAW.iter().find(|r| r.0 == ext).map_or_else(String::new, |r| r.1.to_string());
            if let Some((meta, preview)) = File::open(path).ok().and_then(|f| raw::read(f).ok()) {
                if let Some(p) = preview {
                    (d.width, d.height) = if meta.orientation.is_some_and(|o| o >= 5) { (p.height, p.width) } else { (p.width, p.height) };
                }
                d.meta = meta;
            }
        }
        Kind::Heic => {
            d.format = ext.to_ascii_uppercase();
            if let Some(h) = File::open(path).ok().and_then(|f| heic_details(f).ok()) {
                (d.width, d.height, d.meta) = (h.width, h.height, h.meta);
            }
        }
    }
    d
}

/// The `meta` box of a HEIF file: where the EXIF block is, and the picture's size.
fn heic_details<R: Read + Seek>(r: R) -> Result<Details, String> {
    let mut file = raw::Src::new(r)?;
    let end = file.len;
    let top = raw::boxes(&mut file, 0, end);
    let meta = top.iter().find(|b| &b.kind == b"meta").ok_or("not a HEIF file")?;
    let body = file.at(meta.start, (meta.end - meta.start).min(8 << 20)).ok_or("damaged HEIF file")?;
    let mut src = raw::Src::new(Cursor::new(body))?;
    let (mut exif_id, mut places, mut size, mut turned) = (None, Vec::new(), (0u32, 0u32), false);
    // `meta` is a full box: 4 bytes of version and flags come before its children.
    let end = src.len;
    for b in raw::boxes(&mut src, 4, end) {
        match &b.kind {
            b"iinf" => {
                let version = src.at(b.start, 1).map_or(0, |v| v[0]);
                let first = b.start + if version == 0 { 6 } else { 8 };
                for e in raw::boxes(&mut src, first, b.end) {
                    let Some(d) = src.at(e.start, (e.end - e.start).min(16)) else { continue };
                    let mut c = Cur(&d);
                    let version = c.num(1);
                    c.num(3);
                    let id_len = match version {
                        Some(2) => 2,
                        Some(3) => 4,
                        _ => continue,
                    };
                    let id = c.num(id_len);
                    c.num(2);
                    if &e.kind == b"infe" && c.0.starts_with(b"Exif") {
                        exif_id = id;
                    }
                }
            }
            b"iloc" => {
                if let Some(d) = src.at(b.start, b.end - b.start) {
                    places = iloc(&d);
                }
            }
            b"iprp" => {
                for ipco in raw::boxes(&mut src, b.start, b.end) {
                    if &ipco.kind != b"ipco" {
                        continue;
                    }
                    for p in raw::boxes(&mut src, ipco.start, ipco.end) {
                        if &p.kind == b"ispe" {
                            if let Some(d) = src.at(p.start, 12) {
                                let mut c = Cur(&d[4..]);
                                let s = (c.num(4).unwrap_or(0) as u32, c.num(4).unwrap_or(0) as u32);
                                if u64::from(s.0) * u64::from(s.1) > u64::from(size.0) * u64::from(size.1) {
                                    size = s; // the biggest is the photo; others are thumbnails and tiles
                                }
                            }
                        } else if &p.kind == b"irot" {
                            turned |= src.at(p.start, 1).is_some_and(|a| a[0] & 1 == 1);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut d = Details { width: size.0, height: size.1, ..Default::default() };
    if turned {
        std::mem::swap(&mut d.width, &mut d.height);
    }
    let place = exif_id.and_then(|id| places.iter().find(|p| p.0 == id));
    if let Some(&(_, offset, len)) = place {
        if let Some(data) = file.at(offset, len.min(1 << 20)).filter(|d| d.len() > 4) {
            // The item starts with the distance from here to the TIFF header.
            let skip = 4 + Cur(&data).num(4).unwrap_or(0) as usize;
            if let Some(block) = data.get(skip..) {
                let _ = raw::tiff(&mut raw::Src::new(Cursor::new(block))?, &mut d.meta);
            }
        }
    }
    Ok(d)
}

/// Reads big-endian numbers off the front of a slice.
struct Cur<'a>(&'a [u8]);

impl Cur<'_> {
    /// An `n`-byte number (`n` = 0 is 0).
    fn num(&mut self, n: usize) -> Option<u64> {
        if n > 8 || n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a.iter().fold(0, |v, &x| v << 8 | u64::from(x)))
    }
}

/// Item locations: (item id, file offset, length) of each item stored in one piece of the file.
fn iloc(d: &[u8]) -> Vec<(u64, u64, u64)> {
    let mut out = Vec::new();
    let mut c = Cur(d);
    let mut parse = || -> Option<()> {
        let version = c.num(1)?;
        c.num(3)?;
        let sizes = c.num(2)?;
        let [offset_size, length_size, base_size, index_size] = [12, 8, 4, 0].map(|s| (sizes >> s & 15) as usize);
        if version > 2 || [offset_size, length_size, base_size].iter().any(|s| ![0, 4, 8].contains(s)) {
            return None;
        }
        let wide = if version < 2 { 2 } else { 4 };
        for _ in 0..c.num(wide)?.min(4096) {
            let id = c.num(wide)?;
            let method = if version == 0 { 0 } else { c.num(2)? & 15 };
            c.num(2)?;
            let base = c.num(base_size)?;
            let extents = c.num(2)?;
            for i in 0..extents.min(4096) {
                if version > 0 {
                    c.num(index_size)?;
                }
                let (offset, len) = (c.num(offset_size)?, c.num(length_size)?);
                if i == 0 && extents == 1 && method == 0 {
                    out.push((id, base.checked_add(offset)?, len));
                }
            }
        }
        Some(())
    };
    let _ = parse();
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decoder {
    Sips,
    Wic,
    HeifDec,
    HeifConvert,
}

/// Which system decoder converts HEIC, given the system and which commands are installed.
pub fn choose(os: &str, has: impl Fn(&str) -> bool) -> Option<Decoder> {
    match os {
        "macos" => Some(Decoder::Sips),
        "windows" => Some(Decoder::Wic),
        _ if has("heif-dec") => Some(Decoder::HeifDec),
        _ if has("heif-convert") => Some(Decoder::HeifConvert),
        _ => None,
    }
}

fn on_path(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

const INSTALL_LINUX: &str = "To see iPhone photos, install libheif\n(on Ubuntu: sudo apt install libheif-examples).";
const INSTALL_WINDOWS: &str = "Install HEIF Image Extensions from the Microsoft Store\nto see iPhone photos.";

/// Windows' own imaging library does the work; paths travel in variables, never inside the script.
const WIC: &str = "$ErrorActionPreference='Stop'; Add-Type -AssemblyName PresentationCore; \
    $i=[IO.File]::OpenRead($env:PL_IN); \
    try { $d=[Windows.Media.Imaging.BitmapDecoder]::Create($i,'PreservePixelFormat','OnLoad'); \
    $e=New-Object Windows.Media.Imaging.JpegBitmapEncoder; $e.QualityLevel=92; \
    $e.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($d.Frames[0])); \
    $o=[IO.File]::Create($env:PL_OUT); try { $e.Save($o) } finally { $o.Dispose() } } finally { $i.Dispose() }";

fn command(decoder: Decoder, input: &Path, output: &Path) -> Command {
    let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
    let (name, list) = match decoder {
        Decoder::Sips => {
            let mut a = args(&["-s", "format", "jpeg"]);
            a.extend([input.into(), "--out".into(), output.into()]);
            ("sips", a)
        }
        Decoder::HeifDec | Decoder::HeifConvert => {
            let mut a = args(&["-q", "92"]);
            a.extend([input.into(), output.into()]);
            (if decoder == Decoder::HeifDec { "heif-dec" } else { "heif-convert" }, a)
        }
        Decoder::Wic => ("powershell", args(&["-NoProfile", "-NonInteractive", "-Command", WIC])),
    };
    let mut c = Command::new(name);
    c.args(list).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if decoder == Decoder::Wic {
        c.env("PL_IN", input).env("PL_OUT", output);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    c
}

/// Runs the converter, giving up (and stopping it) after `limit`.
fn run(mut c: Command, limit: Duration) -> bool {
    let Ok(mut child) = c.spawn() else { return false };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Converts into `target` by way of a scratch folder, so a half-written picture is never read back.
fn convert(decoder: Decoder, input: &Path, target: &Path) -> bool {
    let scratch = target.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::create_dir_all(&scratch).is_err() {
        return false;
    }
    let out = scratch.join("out.jpg");
    let ok = run(command(decoder, input, &out), Duration::from_secs(30));
    // libheif numbers the files when one HEIC holds several pictures.
    let made = [out, scratch.join("out-1.jpg")].into_iter().find(|p| p.is_file());
    let ok = ok && made.is_some_and(|m| std::fs::rename(m, target).is_ok());
    let _ = std::fs::remove_dir_all(&scratch);
    ok
}

/// The cached JPEG of a HEIC photo, made on first use. A failure is remembered until Tidyfold closes.
fn converted(path: &Path) -> Result<PathBuf, String> {
    static BUSY: Mutex<Option<HashSet<u64>>> = Mutex::new(None);
    static DONE: Condvar = Condvar::new();
    static FAILED: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);

    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let mut key: u64 = 0xcbf2_9ce4_8422_2325; // FNV-1a
    let bytes = path.as_os_str().as_encoded_bytes().iter().copied();
    for b in bytes.chain(mtime.to_le_bytes()).chain(meta.len().to_le_bytes()) {
        key = (key ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let target = cache_dir().join("heic").join(format!("{key:016x}.jpg"));

    // Thumbnail and viewer may want the same photo at once: the second waits for the first.
    let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    while busy.get_or_insert_default().contains(&key) {
        busy = DONE.wait(busy).unwrap_or_else(|e| e.into_inner());
    }
    if target.is_file() {
        return Ok(target);
    }
    if let Some(e) = FAILED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().get(&key) {
        return Err(e.clone());
    }
    let os = std::env::consts::OS;
    let decoder = choose(os, on_path).ok_or(INSTALL_LINUX)?;
    busy.get_or_insert_default().insert(key);
    drop(busy);
    let ok = convert(decoder, path, &target);
    let result = if ok {
        Ok(target)
    } else {
        let why = if os == "windows" { INSTALL_WINDOWS } else { "Your computer's decoder couldn't read this iPhone photo." };
        FAILED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(key, why.to_string());
        Err(why.to_string())
    };
    BUSY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().remove(&key);
    DONE.notify_all();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::tests::{bx, sample_tiff};

    #[test]
    fn chooses_the_system_decoder() {
        assert_eq!(choose("macos", |_| false), Some(Decoder::Sips));
        assert_eq!(choose("windows", |_| false), Some(Decoder::Wic));
        assert_eq!(choose("linux", |_| true), Some(Decoder::HeifDec));
        assert_eq!(choose("linux", |c| c == "heif-convert"), Some(Decoder::HeifConvert));
        assert_eq!(choose("linux", |c| c == "ffmpeg"), None);
    }

    #[test]
    fn kinds_by_extension() {
        assert_eq!(kind(Path::new("a.HEIC")), Kind::Heic);
        assert_eq!(kind(Path::new("a.Cr3")), Kind::Raw);
        assert_eq!(kind(Path::new("a.jpg")), Kind::Plain);
        assert_eq!(kind(Path::new("a.avif")), Kind::Plain);
    }

    /// ftyp, then meta (iinf, iloc, iprp) with the EXIF block after it, as iPhones lay it out.
    fn heic(version: u8) -> Vec<u8> {
        let exif = [&0u32.to_be_bytes()[..], &sample_tiff()].concat();
        let full = |v: u8, body: &[u8]| [&[v, 0, 0, 0][..], body].concat();
        let infe = bx(b"infe", &full(2, &[&[0, 7, 0, 0][..], b"Exif\0"].concat()));
        let iinf = bx(b"iinf", &full(0, &[&[0, 1][..], &infe].concat()));
        let ispe = bx(b"ispe", &full(0, &[4032u32.to_be_bytes(), 3024u32.to_be_bytes()].concat()));
        let iprp = bx(b"iprp", &bx(b"ipco", &[ispe, bx(b"irot", &[1])].concat()));
        let build = |offset: u32| {
            let mut loc = vec![0x44, 0x00]; // 4-byte offsets and lengths, no base offset
            if version < 2 {
                loc.extend([0, 1, 0, 7]);
            } else {
                loc.extend([0, 0, 0, 1, 0, 0, 0, 7]);
            }
            if version > 0 {
                loc.extend([0, 0]); // construction method
            }
            loc.extend([0, 0, 0, 1]); // data reference, one extent
            loc.extend(offset.to_be_bytes());
            loc.extend((exif.len() as u32).to_be_bytes());
            let meta = bx(b"meta", &full(0, &[iinf.clone(), bx(b"iloc", &full(version, &loc)), iprp.clone()].concat()));
            [bx(b"ftyp", b"heic\0\0\0\0"), meta].concat()
        };
        let offset = build(0).len() as u32 + 8;
        [build(offset), bx(b"mdat", &exif)].concat()
    }

    #[test]
    fn reads_the_date_from_a_heic_without_decoding() {
        for version in 0..3 {
            let d = heic_details(Cursor::new(heic(version))).unwrap();
            assert_eq!(d.meta.date.as_deref(), Some("2023:03:04 05:06:07"), "iloc v{version}");
            assert_eq!(d.meta.orientation, Some(6));
            assert_eq!((d.width, d.height), (3024, 4032));
        }
        let whole = heic(1);
        for cut in 0..200 {
            let _ = heic_details(Cursor::new(whole[..cut].to_vec()));
        }
        assert!(heic_details(Cursor::new(b"not a heif file at all".to_vec())).is_err());
    }
}
