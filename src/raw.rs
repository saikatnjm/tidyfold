//! From Photoloft, by the same maker. Camera RAW: Tidyfold shows the JPEG the camera put inside the file (no demosaicing). This reads
//! just enough of TIFF, Canon CR3 and Fuji RAF to find that JPEG, the date and the camera's basics.
//! Everything is bounds-checked and read by seeking: a broken file is an error, never a panic.
use std::collections::HashSet;
use std::io::{Cursor, Read, Seek, SeekFrom};

const MAX_IFDS: usize = 64;
const MAX_ENTRIES: usize = 1000;
const MAX_BOXES: usize = 1000;
const MAX_JPEG: u64 = 128 << 20;
/// The box Canon keeps the CR3 preview in, and the one with the camera's metadata.
const CR3_PREVIEW: [u8; 16] = [0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16];
const CR3_META: [u8; 16] = [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];

/// A file (or a slice of memory) read in ranges, never past its end.
pub struct Src<R> {
    r: R,
    pub len: u64,
}

impl<R: Read + Seek> Src<R> {
    pub fn new(mut r: R) -> Result<Self, String> {
        let len = r.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        Ok(Self { r, len })
    }

    pub fn at(&mut self, off: u64, n: u64) -> Option<Vec<u8>> {
        if off.checked_add(n)? > self.len || n > MAX_JPEG {
            return None;
        }
        let mut buf = vec![0; n as usize];
        self.r.seek(SeekFrom::Start(off)).ok()?;
        self.r.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

/// What the camera wrote, gathered from the file's TIFF blocks (the first value seen wins).
#[derive(Default, Debug)]
pub struct Meta {
    pub orientation: Option<u16>,
    pub date: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub f_number: Option<(u32, u32)>,
    pub shutter: Option<(u32, u32)>,
    pub focal: Option<(u32, u32)>,
    pub iso: Option<u32>,
    /// Embedded JPEGs: (offset, length).
    jpegs: Vec<(u64, u64)>,
}

/// Where the embedded picture is, with its size in pixels (as stored, before rotating).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
    pub offset: u64,
    pub len: u64,
    pub width: u32,
    pub height: u32,
}

/// Reads a TIFF structure (also the EXIF block of a JPEG or HEIC) into `m`.
pub fn tiff<R: Read + Seek>(src: &mut Src<R>, m: &mut Meta) -> Result<(), String> {
    let head = src.at(0, 8).ok_or("not a TIFF file")?;
    let le = match &head[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Err("not a TIFF file".into()),
    };
    let u16_of = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
    let u32_of = |b: &[u8]| {
        let a = [b[0], b[1], b[2], b[3]];
        if le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        }
    };
    // 42 is TIFF; Panasonic writes 0x55 and Olympus "RO" / "RS".
    if ![42, 0x55, 0x4f52, 0x5352].contains(&u16_of(&head[2..])) {
        return Err("not a TIFF file".into());
    }
    let mut queue = vec![u32_of(&head[4..]) as u64];
    let mut seen = HashSet::new();
    let (mut next, mut read) = (0, 0);
    while next < queue.len() && seen.len() < MAX_IFDS {
        let ifd = queue[next];
        next += 1;
        if ifd == 0 || !seen.insert(ifd) {
            continue;
        }
        let Some(n) = src.at(ifd, 2).map(|b| u16_of(&b) as usize).filter(|&n| n <= MAX_ENTRIES) else { continue };
        let Some(entries) = src.at(ifd + 2, n as u64 * 12) else { continue };
        read += 1;
        let (mut jpeg_at, mut jpeg_len, mut strip, mut strip_len, mut compression) = (None, None, None, None, 0);
        for e in entries.as_chunks::<12>().0 {
            let (tag, ty, count, val) = (u16_of(e), u16_of(&e[2..]), u32_of(&e[4..]), &e[8..12]);
            let num = if ty == 3 { u32::from(u16_of(val)) } else { u32_of(val) };
            let text = |src: &mut Src<R>| -> Option<String> {
                let n = count.min(256);
                let b = if count <= 4 { val[..n as usize].to_vec() } else { src.at(u32_of(val) as u64, n as u64)? };
                let s = String::from_utf8_lossy(&b).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
                (!s.is_empty()).then_some(s)
            };
            let ratio = |src: &mut Src<R>| -> Option<(u32, u32)> {
                let b = src.at(u32_of(val) as u64, 8)?;
                let r = (u32_of(&b), u32_of(&b[4..]));
                (r.1 != 0).then_some(r)
            };
            match tag {
                0x0103 => compression = num,
                0x010f => m.make = m.make.take().or_else(|| text(src)),
                0x0110 => m.model = m.model.take().or_else(|| text(src)),
                0x0111 if count == 1 => strip = Some(num),
                0x0112 if (1..=8).contains(&num) => m.orientation = m.orientation.or(Some(num as u16)),
                0x0117 if count == 1 => strip_len = Some(num),
                0x002e if count > 4 => m.jpegs.push((u32_of(val) as u64, count as u64)),
                0x014a => {
                    if count == 1 {
                        queue.push(num as u64);
                    } else if let Some(list) = src.at(u32_of(val) as u64, count.min(16) as u64 * 4) {
                        queue.extend(list.as_chunks::<4>().0.iter().map(|b| u32_of(b) as u64));
                    }
                }
                0x0201 => jpeg_at = Some(num),
                0x0202 => jpeg_len = Some(num),
                0x829a => m.shutter = m.shutter.or_else(|| ratio(src)),
                0x829d => m.f_number = m.f_number.or_else(|| ratio(src)),
                0x8769 => queue.push(num as u64),
                0x8827 => m.iso = m.iso.or(Some(num)),
                0x9003 => m.date = m.date.take().or_else(|| text(src).and_then(|t| find_date(t.as_bytes()))),
                0x920a => m.focal = m.focal.or_else(|| ratio(src)),
                0xa434 => m.lens = m.lens.take().or_else(|| text(src)),
                _ => {}
            }
        }
        if let (Some(o), Some(l)) = (jpeg_at, jpeg_len) {
            m.jpegs.push((o as u64, l as u64));
        }
        if let (Some(o), Some(l), 6 | 7) = (strip, strip_len, compression) {
            m.jpegs.push((o as u64, l as u64));
        }
        if let Some(b) = src.at(ifd + 2 + n as u64 * 12, 4) {
            queue.push(u32_of(&b) as u64);
        }
    }
    if read == 0 {
        return Err("damaged TIFF file".into());
    }
    Ok(())
}

/// The picture size of the JPEG at `off`, or `None` if it is not one we can show (lossless JPEG is
/// how cameras pack the raw sensor data itself).
fn jpeg_size<R: Read + Seek>(src: &mut Src<R>, off: u64, len: u64) -> Option<(u32, u32)> {
    let end = off.checked_add(len).filter(|&e| e <= src.len && len <= MAX_JPEG)?;
    if src.at(off, 2)? != [0xff, 0xd8] {
        return None;
    }
    let mut at = off + 2;
    for _ in 0..200 {
        let h = src.at(at, 4).filter(|h| h[0] == 0xff && at + 4 <= end)?;
        match h[1] {
            0xff => at += 1,
            0xc0..=0xc2 => {
                let b = src.at(at + 5, 4)?;
                return Some((u16::from_be_bytes([b[2], b[3]]).into(), u16::from_be_bytes([b[0], b[1]]).into()));
            }
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf | 0xd9 | 0xda => return None,
            _ => at += 2 + u64::from(u16::from_be_bytes([h[2], h[3]])),
        }
    }
    None
}

/// Adds what a JPEG's own EXIF says, where `m` does not know yet.
fn jpeg_exif<R: Read + Seek>(src: &mut Src<R>, off: u64, len: u64, m: &mut Meta) {
    let Some(head) = src.at(off, len.min(128 * 1024)) else { return };
    let Some(at) = head.windows(6).position(|w| w == b"Exif\0\0") else { return };
    if let Ok(mut exif) = Src::new(Cursor::new(&head[at + 6..])) {
        let _ = tiff(&mut exif, m);
        m.jpegs.clear(); // its offsets are not the file's
    }
}

/// An ISO-BMFF box: its name and where its contents start and end.
pub struct Bx {
    pub kind: [u8; 4],
    pub start: u64,
    pub end: u64,
}

/// The boxes lying between `at` and `end`; stops at the first one that does not fit.
pub fn boxes<R: Read + Seek>(src: &mut Src<R>, mut at: u64, end: u64) -> Vec<Bx> {
    let mut out = Vec::new();
    while out.len() < MAX_BOXES && at.saturating_add(8) <= end {
        let Some(h) = src.at(at, 8) else { break };
        let (mut size, mut header) = (u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]])), 8);
        if size == 1 {
            let Some(b) = src.at(at + 8, 8) else { break };
            size = b.iter().fold(0, |a, &x| a << 8 | u64::from(x));
            header = 16;
        } else if size == 0 {
            size = end - at;
        }
        if size < header || size > end - at {
            break;
        }
        out.push(Bx { kind: [h[4], h[5], h[6], h[7]], start: at + header, end: at + size });
        at += size;
    }
    out
}

/// Canon CR3: the preview sits in a `PRVW` box, the metadata in small TIFF blocks (`CMT1`, `CMT2`).
fn cr3<R: Read + Seek>(src: &mut Src<R>, m: &mut Meta) {
    let top = boxes(src, 0, src.len);
    for b in &top {
        if &b.kind == b"moov" {
            for u in boxes(src, b.start, b.end) {
                if &u.kind != b"uuid" || src.at(u.start, 16).is_none_or(|id| id != CR3_META) {
                    continue;
                }
                for c in boxes(src, u.start + 16, u.end) {
                    if !matches!(&c.kind, b"CMT1" | b"CMT2") {
                        continue;
                    }
                    if let Some(data) = src.at(c.start, (c.end - c.start).min(1 << 20)) {
                        if let Ok(mut t) = Src::new(Cursor::new(data)) {
                            let _ = tiff(&mut t, m);
                            m.jpegs.clear();
                        }
                    }
                }
            }
        }
    }
    for b in &top {
        if &b.kind == b"uuid" && src.at(b.start, 16).is_some_and(|id| id == CR3_PREVIEW) {
            // 8 bytes of header, then the PRVW box; its JPEG follows 16 bytes of sizes.
            for p in boxes(src, b.start + 24, b.end) {
                if &p.kind == b"PRVW" && p.end - p.start > 16 {
                    m.jpegs.push((p.start + 16, p.end - p.start - 16));
                }
            }
        }
    }
}

/// Reads a RAW file: the camera's details and the largest picture it embedded, if it has one.
pub fn read<R: Read + Seek>(r: R) -> Result<(Meta, Option<Preview>), String> {
    let mut src = Src::new(r)?;
    let head = src.at(0, 16).ok_or("the file is too short")?;
    let mut m = Meta::default();
    if head.starts_with(b"FUJIFILMCCD-RAW") {
        let b = src.at(84, 8).ok_or("damaged RAF file")?;
        let be = |b: &[u8]| u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        m.jpegs.push((be(&b), be(&b[4..])));
    } else if &head[4..12] == b"ftypcrx " {
        cr3(&mut src, &mut m);
    } else {
        tiff(&mut src, &mut m)?;
    }
    let mut found = std::mem::take(&mut m.jpegs);
    found.sort_by_key(|&(_, len)| std::cmp::Reverse(len));
    let preview = found
        .into_iter()
        .take(MAX_IFDS)
        .find_map(|(offset, len)| jpeg_size(&mut src, offset, len).map(|(width, height)| Preview { offset, len, width, height }));
    if let Some(p) = preview {
        jpeg_exif(&mut src, p.offset, p.len, &mut m);
    }
    Ok((m, preview))
}

/// The embedded JPEG's bytes and the camera's details.
pub fn preview_jpeg<R: Read + Seek>(mut r: R) -> Result<(Vec<u8>, Meta), String> {
    let (m, p) = read(&mut r)?;
    let p = p.ok_or("This RAW file has no preview picture that Tidyfold can show.")?;
    let jpeg = Src::new(r)?.at(p.offset, p.len).ok_or("damaged RAW file")?;
    Ok((jpeg, m))
}

/// The earliest `2023:03:04 05:06:07` in a stretch of bytes.
fn find_date(buf: &[u8]) -> Option<String> {
    let mut best: Option<&[u8]> = None;
    for w in buf.windows(19) {
        if w[4] == b':' && looks_like_date(w) && best.is_none_or(|b| w < b) {
            best = Some(w);
        }
    }
    best.map(|b| String::from_utf8_lossy(b).into_owned())
}

fn looks_like_date(w: &[u8]) -> bool {
    let digits = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18];
    if !digits.iter().all(|&i| w[i].is_ascii_digit()) || w[7] != b':' || w[10] != b' ' || w[13] != b':' || w[16] != b':' {
        return false;
    }
    let n = |a: usize, b: usize| w[a..b].iter().fold(0u32, |acc, d| acc * 10 + (d - b'0') as u32);
    (1900..=2100).contains(&n(0, 4))
        && (1..=12).contains(&n(5, 7))
        && (1..=31).contains(&n(8, 10))
        && n(11, 13) < 24
        && n(14, 16) < 60
        && n(17, 19) < 61
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 90]));
        image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&img).unwrap();
        out
    }

    /// A little-endian IFD: entries of (tag, type, count, value) and the next IFD's offset.
    fn ifd(entries: &[(u16, u16, u32, u32)], next: u32) -> Vec<u8> {
        let mut d = (entries.len() as u16).to_le_bytes().to_vec();
        for &(tag, ty, count, val) in entries {
            d.extend(tag.to_le_bytes());
            d.extend(ty.to_le_bytes());
            d.extend(count.to_le_bytes());
            d.extend(val.to_le_bytes());
        }
        d.extend(next.to_le_bytes());
        d
    }

    /// IFD0 has orientation 6, a small JPEG and pointers to a SubIFD (a big JPEG) and the EXIF IFD.
    pub fn sample_tiff() -> Vec<u8> {
        let (small, big) = (jpeg(16, 8), jpeg(120, 60));
        let mut d = b"II*\0".to_vec();
        d.extend(8u32.to_le_bytes());
        let (sub, exif, date, small_at) = (200u32, 260u32, 300u32, 400u32);
        let big_at = small_at + small.len() as u32;
        d.extend(ifd(
            &[(0x112, 3, 1, 6), (0x14a, 4, 1, sub), (0x201, 4, 1, small_at), (0x202, 4, 1, small.len() as u32), (0x8769, 4, 1, exif)],
            0,
        ));
        d.resize(sub as usize, 0);
        d.extend(ifd(&[(0x103, 3, 1, 6), (0x111, 4, 1, big_at), (0x117, 4, 1, big.len() as u32)], 0));
        d.resize(exif as usize, 0);
        d.extend(ifd(&[(0x9003, 2, 20, date)], 0));
        d.resize(date as usize, 0);
        d.extend(b"2023:03:04 05:06:07\0");
        d.resize(small_at as usize, 0);
        d.extend(small);
        d.extend(big);
        d
    }

    #[test]
    fn picks_the_largest_preview_with_date_and_orientation() {
        let (m, p) = read(Cursor::new(sample_tiff())).unwrap();
        assert_eq!(m.orientation, Some(6));
        assert_eq!(m.date.as_deref(), Some("2023:03:04 05:06:07"));
        let p = p.unwrap();
        assert_eq!((p.width, p.height), (120, 60));
        let (bytes, _) = preview_jpeg(Cursor::new(sample_tiff())).unwrap();
        assert_eq!(bytes, jpeg(120, 60));
    }

    #[test]
    fn broken_files_are_errors_not_panics() {
        let good = sample_tiff();
        for cut in [0, 3, 8, 9, 20, 100, 399, 420] {
            assert!(preview_jpeg(Cursor::new(good[..cut.min(good.len())].to_vec())).is_err(), "{cut}");
        }
        // An IFD whose next pointer and SubIFD point back at itself.
        let mut looped = b"II*\0".to_vec();
        looped.extend(8u32.to_le_bytes());
        looped.extend(ifd(&[(0x14a, 4, 1, 8), (0x8769, 4, 1, 8)], 8));
        assert!(preview_jpeg(Cursor::new(looped)).is_err());
        // Counts and offsets far past the end.
        let mut huge = b"II*\0".to_vec();
        huge.extend(8u32.to_le_bytes());
        huge.extend(ifd(&[(0x14a, 4, u32::MAX, 8), (0x10f, 2, u32::MAX, u32::MAX), (0x201, 4, 1, 4), (0x202, 4, 1, u32::MAX)], u32::MAX));
        assert!(preview_jpeg(Cursor::new(huge)).is_err());
        let mut many = b"II*\0".to_vec();
        many.extend(8u32.to_le_bytes());
        many.extend(u16::MAX.to_le_bytes());
        many.resize(64, 0);
        assert!(preview_jpeg(Cursor::new(many)).is_err());
        assert!(preview_jpeg(Cursor::new(b"FUJIFILMCCD-RAW 0201".to_vec())).is_err());
    }

    #[test]
    fn reads_fuji_raf() {
        let j = jpeg(40, 30);
        let mut d = b"FUJIFILMCCD-RAW ".to_vec();
        d.resize(84, 0);
        d.extend(100u32.to_be_bytes());
        d.extend((j.len() as u32).to_be_bytes());
        d.resize(100, 0);
        d.extend(&j);
        assert_eq!(preview_jpeg(Cursor::new(d)).unwrap().0, j);
    }

    pub fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut d = (body.len() as u32 + 8).to_be_bytes().to_vec();
        d.extend(kind);
        d.extend(body);
        d
    }

    #[test]
    fn walks_a_canon_cr3() {
        let j = jpeg(64, 48);
        let mut cmt1 = b"II*\0".to_vec();
        cmt1.extend(8u32.to_le_bytes());
        cmt1.extend(ifd(&[(0x112, 3, 1, 8)], 0));
        let meta = [&CR3_META[..], &bx(b"CMT1", &cmt1)].concat();
        let prvw = [&[0u8; 16][..], &j].concat();
        let preview = [&CR3_PREVIEW[..], &[0; 8], &bx(b"PRVW", &prvw)].concat();
        let d = [bx(b"ftyp", b"crx \0\0\0\x01"), bx(b"moov", &bx(b"uuid", &meta)), bx(b"uuid", &preview)].concat();
        let (bytes, m) = preview_jpeg(Cursor::new(d.clone())).unwrap();
        assert_eq!((bytes, m.orientation), (j, Some(8)));
        assert!(preview_jpeg(Cursor::new(d[..d.len() - 10].to_vec())).is_err());
    }
}
