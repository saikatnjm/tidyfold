//! Picture thumbnails for the grid and list. Two background workers make them, newest request
//! first (so what's on screen comes first), and sleep when there's nothing to do: no CPU at idle.
//! On Linux, thumbnails other apps already made (`~/.cache/thumbnails`, the freedesktop.org
//! spec) are reused when they're still current, so folders you've opened in Files load at once.
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

/// The longest side of a thumbnail, in pixels: sharp at grid size on a high-DPI screen.
pub const SIDE: u32 = 160;
/// Thumbnails kept in memory (about 100 KB each at most).
const KEEP: usize = 800;
/// Pictures bigger than this get an icon instead (decoding would take too long). Videos and PDFs
/// aren't capped: the system's tools read only what they need.
const MAX_BYTES: u64 = 80_000_000;
const WORKERS: usize = 2;

/// A picture is identified by its path, modified time and size, so an edited file gets a new
/// thumbnail, even when files swap names within the same second.
pub type Key = (PathBuf, i64, u64);

struct Queue {
    items: Mutex<Vec<Key>>,
    wake: Condvar,
}

pub struct Thumbs {
    ready: HashMap<Key, Option<TextureHandle>>,
    order: VecDeque<Key>,
    /// Asked for and not back yet (queued or being made).
    pending: HashSet<Key>,
    queue: Arc<Queue>,
    tx: Sender<(Key, Option<ColorImage>)>,
    rx: Receiver<(Key, Option<ColorImage>)>,
    started: bool,
    /// Settings → Picture thumbnails. Off: files show their icons (app icons still load).
    pub enabled: bool,
}

impl Default for Thumbs {
    fn default() -> Self {
        let (tx, rx) = channel();
        Thumbs {
            ready: HashMap::new(),
            order: VecDeque::new(),
            pending: HashSet::new(),
            queue: Arc::new(Queue { items: Mutex::new(Vec::new()), wake: Condvar::new() }),
            tx,
            rx,
            started: false,
            enabled: true,
        }
    }
}

/// The picture formats the bundled decoders read.
pub fn can_thumb(path: &Path) -> bool {
    decodable(path) || crate::formats::is_extra(path) || crate::system_thumbs::worth_trying(path)
}

/// The picture formats the bundled decoders read.
fn decodable(path: &Path) -> bool {
    matches!(crate::kinds::ext(path).as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "ico")
}

/// The shared freedesktop.org thumbnail for `path`, if a file manager already made one.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn shared_find(path: &Path, modified: i64, at_least: u32) -> Option<image::DynamicImage> {
    shared::find(path, modified, at_least)
}

/// `path` as a file:// URI, escaped the way GLib does it.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn file_uri(path: &Path) -> String {
    shared::uri(path)
}

impl Thumbs {
    /// Call once per frame before drawing: requests from the last frame that haven't started are
    /// dropped, so scrolling past a thousand photos doesn't leave a thousand jobs behind.
    pub fn begin_frame(&mut self) {
        let stale: Vec<Key> = std::mem::take(&mut *self.queue.items.lock().unwrap_or_else(|e| e.into_inner()));
        for k in stale {
            self.pending.remove(&k);
        }
    }

    /// Takes finished thumbnails and turns them into textures.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((key, img)) = self.rx.try_recv() {
            self.pending.remove(&key);
            let tex = img.map(|img| ctx.load_texture(format!("thumb:{}", key.0.display()), img, TextureOptions::LINEAR));
            self.order.push_back(key.clone());
            self.ready.insert(key, tex);
            while self.order.len() > KEEP {
                if let Some(old) = self.order.pop_front() {
                    self.ready.remove(&old);
                }
            }
        }
    }

    /// The thumbnail if it's ready; otherwise asks for it and returns `None` for now.
    pub fn get(&mut self, path: &Path, modified: i64, size: u64, ctx: &egui::Context) -> Option<&TextureHandle> {
        if !self.enabled {
            return None;
        }
        self.icon(path, modified, size, ctx)
    }

    /// Like `get`, but also with thumbnails turned off: for app icons, which are pictures of
    /// the app rather than of a file.
    pub fn icon(&mut self, path: &Path, modified: i64, size: u64, ctx: &egui::Context) -> Option<&TextureHandle> {
        if (size > MAX_BYTES && decodable(path)) || !can_thumb(path) {
            return None;
        }
        let key = (path.to_path_buf(), modified, size);
        if self.ready.contains_key(&key) {
            return self.ready.get(&key).and_then(Option::as_ref);
        }
        if self.pending.insert(key.clone()) {
            self.start(ctx);
            self.queue.items.lock().unwrap_or_else(|e| e.into_inner()).push(key);
            self.queue.wake.notify_one();
        }
        None
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.started {
            return;
        }
        self.started = true;
        for _ in 0..WORKERS {
            let (queue, tx, ctx) = (self.queue.clone(), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                let key = {
                    let mut items = queue.items.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        // Newest first: the pictures on screen right now.
                        if let Some(k) = items.pop() {
                            break k;
                        }
                        items = queue.wake.wait(items).unwrap_or_else(|e| e.into_inner());
                    }
                };
                let img = make(&key.0, key.1);
                if tx.send((key, img)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
    }
}

/// Makes one thumbnail: from the shared cache when it's current, otherwise from the picture.
fn make(path: &Path, modified: i64) -> Option<ColorImage> {
    // Opening a named pipe or device would block the worker for good.
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let img = if decodable(path) {
        shared::find(path, modified, 0).or_else(|| upright(path).ok())?
    } else {
        // iPhone photos need a converter, so the system's thumbnail is asked first.
        let own = |_| crate::formats::open(path).ok();
        match crate::formats::kind(path) {
            crate::formats::Kind::Raw => own(())?,
            crate::formats::Kind::Heic => crate::system_thumbs::picture(path, modified, 256).or_else(|| own(()))?,
            crate::formats::Kind::Plain => crate::system_thumbs::picture(path, modified, 256)?,
        }
    };
    let small = if img.width() > SIDE || img.height() > SIDE { img.thumbnail(SIDE, SIDE) } else { img };
    let rgba = small.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

/// Decodes a picture and turns it the way its EXIF tag says, so phone portraits aren't sideways.
pub fn upright(path: &Path) -> image::ImageResult<image::DynamicImage> {
    if crate::formats::is_extra(path) {
        return crate::formats::open(path).map_err(|e| image::ImageError::IoError(std::io::Error::other(e)));
    }
    decode(image::ImageReader::open(path)?)
}

/// The same for a picture held in memory.
pub fn upright_bytes(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    decode(image::ImageReader::new(std::io::Cursor::new(bytes)))
}

fn decode<R: std::io::BufRead + std::io::Seek>(reader: image::ImageReader<R>) -> image::ImageResult<image::DynamicImage> {
    use image::ImageDecoder;
    let mut decoder = reader.with_guessed_format()?.into_decoder()?;
    // `into_decoder` skips the memory limit that `decode` checks, so check it here.
    image::Limits::default().reserve(decoder.total_bytes())?;
    let turn = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(turn);
    Ok(img)
}

/// Removes the small pictures other apps keep of a file (it went into the Safe folder).
pub fn forget(path: &Path) {
    #[cfg(all(unix, not(target_os = "macos")))]
    for p in shared::places(path) {
        let _ = std::fs::remove_file(p);
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let _ = path;
}

#[cfg(all(unix, not(target_os = "macos")))]
mod shared {
    //! Reading the freedesktop.org thumbnail cache that GNOME Files, Nautilus, Nemo, Thunar and
    //! Dolphin share: `~/.cache/thumbnails/{xx-large,x-large,large,normal}/<md5 of the URI>.png`.
    use std::path::{Path, PathBuf};

    /// Every place the cache may hold a picture of `path`.
    pub fn places(path: &Path) -> Vec<PathBuf> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| crate::places::home().join(".cache"), PathBuf::from)
            .join("thumbnails");
        let name = format!("{}.png", hex(&md5(uri(path).as_bytes())));
        ["normal", "large", "x-large", "xx-large"].iter().map(|s| base.join(s).join(&name)).collect()
    }

    pub fn find(path: &Path, modified: i64, at_least: u32) -> Option<image::DynamicImage> {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?
            .join("thumbnails");
        let name = format!("{}.png", hex(&md5(uri(path).as_bytes())));
        for (size, side) in [("large", 256), ("normal", 128), ("x-large", 512), ("xx-large", 1024)] {
            if side < at_least {
                continue;
            }
            let file = cache.join(size).join(&name);
            let Ok(bytes) = std::fs::read(&file) else { continue };
            // The spec says a thumbnail is only valid while the picture's mtime matches.
            if png_text(&bytes, "Thumb::MTime").and_then(|v| v.parse::<i64>().ok()) != Some(modified) {
                continue;
            }
            if let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) {
                return Some(img);
            }
        }
        None
    }

    /// `file:///home/me/My%20Photos/a.jpg`, escaped the way GLib's `g_filename_to_uri` does,
    /// so the hash matches the one other apps used.
    pub fn uri(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut out = String::from("file://");
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"!$&'()*+,-./:=@_~".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// Finds a `tEXt` value in a PNG (the spec stores the source's mtime there).
    pub fn png_text(png: &[u8], key: &str) -> Option<String> {
        let mut i = 8;
        while i + 8 <= png.len() {
            let len = u32::from_be_bytes(png[i..i + 4].try_into().ok()?) as usize;
            let kind = &png[i + 4..i + 8];
            let data = png.get(i + 8..i + 8 + len)?;
            if kind == b"tEXt" {
                if let Some(nul) = data.iter().position(|&b| b == 0) {
                    if &data[..nul] == key.as_bytes() {
                        return Some(String::from_utf8_lossy(&data[nul + 1..]).into_owned());
                    }
                }
            }
            if kind == b"IDAT" || kind == b"IEND" {
                // Text chunks come before the picture data in these files.
                return None;
            }
            i += 12 + len;
        }
        None
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// MD5 (RFC 1321): only to find cache files by name, as the spec requires; not for security.
    pub fn md5(input: &[u8]) -> [u8; 16] {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16,
            23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
        let mut msg = input.to_vec();
        let bits = (input.len() as u64).wrapping_mul(8);
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bits.to_le_bytes());
        let (mut a0, mut b0, mut c0, mut d0) = (0x6745_2301u32, 0xefcd_ab89u32, 0x98ba_dcfeu32, 0x1032_5476u32);
        for chunk in msg.as_chunks::<64>().0 {
            let m: Vec<u32> = chunk.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
            let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
            for i in 0..64 {
                let (f, g) = match i {
                    0..=15 => ((b & c) | (!b & d), i),
                    16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                    32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                    _ => (c ^ (b | !d), (7 * i) % 16),
                };
                let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
                a = d;
                d = c;
                c = b;
                b = b.wrapping_add(f.rotate_left(S[i]));
            }
            a0 = a0.wrapping_add(a);
            b0 = b0.wrapping_add(b);
            c0 = c0.wrapping_add(c);
            d0 = d0.wrapping_add(d);
        }
        let mut out = [0u8; 16];
        for (i, v) in [a0, b0, c0, d0].into_iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn md5_matches_rfc_1321() {
            assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
            assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
            assert_eq!(hex(&md5(b"The quick brown fox jumps over the lazy dog")), "9e107d9d372bb6826bd81d3542a419d6");
            let long = "1234567890".repeat(8);
            assert_eq!(hex(&md5(long.as_bytes())), "57edf4a22be3c955ac49da2e2107b67a");
        }

        #[test]
        fn uris_match_glib() {
            assert_eq!(uri(Path::new("/home/me/My Photos/a(1).jpg")), "file:///home/me/My%20Photos/a(1).jpg");
            assert_eq!(uri(Path::new("/h/ছবি.png")), "file:///h/%E0%A6%9B%E0%A6%AC%E0%A6%BF.png");
            // The spec's own example.
            assert_eq!(hex(&md5(b"file:///home/jens/photos/me.png")), "c6ee772d9e49320e97ec29a7eb5b1697");
        }

        #[test]
        fn reuses_current_shared_thumbnails_only() {
            let d = crate::fsops::tests::scratch("shared-thumbs");
            let pic = d.join("photo.jpg");
            std::fs::write(&pic, b"not really a jpeg").unwrap();
            let mtime = 1_700_000_000i64;
            // A cached thumbnail with the tEXt chunk the spec asks for.
            let mut png = Vec::new();
            image::RgbaImage::from_pixel(8, 4, image::Rgba([1, 2, 3, 255]))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let text = format!("Thumb::MTime\0{mtime}");
            let mut chunk = (text.len() as u32).to_be_bytes().to_vec();
            chunk.extend_from_slice(b"tEXt");
            chunk.extend_from_slice(text.as_bytes());
            chunk.extend_from_slice(&[0, 0, 0, 0]); // CRC isn't checked by us
            let at = 8 + 25; // after the signature and IHDR
            png.splice(at..at, chunk);
            let cache = d.join("cache/thumbnails/large");
            std::fs::create_dir_all(&cache).unwrap();
            std::fs::write(cache.join(format!("{}.png", hex(&md5(uri(&pic).as_bytes())))), &png).unwrap();
            assert_eq!(png_text(&png, "Thumb::MTime").as_deref(), Some("1700000000"));

            std::env::set_var("XDG_CACHE_HOME", d.join("cache"));
            assert!(find(&pic, mtime, 256).is_some(), "current thumbnail is used");
            assert!(find(&pic, mtime, 512).is_none(), "too small for Quick Look");
            assert!(find(&pic, mtime + 1, 0).is_none(), "stale thumbnail is ignored");
            std::fs::remove_dir_all(d).unwrap();
        }
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
mod shared {
    pub fn find(_: &std::path::Path, _: i64, _: u32) -> Option<image::DynamicImage> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_exif_orientation() {
        let d = crate::fsops::tests::scratch("thumbs-exif");
        let pic = d.join("portrait.jpg");
        image::RgbImage::from_pixel(40, 20, image::Rgb([10, 20, 30])).save(&pic).unwrap();
        // An EXIF block saying "turn 90° clockwise", placed right after the JPEG's start marker.
        let exif = b"\xFF\xE1\x00\x22Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut bytes = std::fs::read(&pic).unwrap();
        bytes.splice(2..2, exif.iter().copied());
        std::fs::write(&pic, bytes).unwrap();
        let img = upright(&pic).unwrap();
        assert_eq!((img.width(), img.height()), (20, 40));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn makes_small_thumbnails_keeping_shape() {
        let d = crate::fsops::tests::scratch("thumbs");
        let pic = d.join("wide.png");
        image::RgbaImage::from_pixel(1000, 500, image::Rgba([10, 20, 30, 255])).save(&pic).unwrap();
        let img = make(&pic, 0).unwrap();
        assert_eq!(img.resolution(), [SIDE as usize, SIDE as usize / 2]);
        assert!(make(&d.join("missing.png"), 0).is_none());
        assert!(can_thumb(Path::new("a.JPG")) && can_thumb(Path::new("a.pdf")) && !can_thumb(Path::new("a.txt")));
        std::fs::remove_dir_all(d).unwrap();
    }
}
