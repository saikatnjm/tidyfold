//! Previews for the info panel and Quick Look: pictures, the start of text files, and what's in
//! a folder. Loading runs on a background thread; only one preview is kept in memory at a time.
use crate::kinds::{self, Kind};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

/// The longest side of a decoded picture: sharp in Quick Look, small in memory.
const IMAGE_SIDE: u32 = 1400;
/// How much of a text file is read.
const TEXT_BYTES: usize = 64 * 1024;
/// Pictures bigger than this aren't decoded (they would take seconds and lots of memory).
const IMAGE_MAX_BYTES: u64 = 80_000_000;

pub enum Content {
    /// Nothing to show beyond the details (videos, apps, unknown files).
    None,
    Loading,
    Text {
        text: String,
        cut: bool,
        lines: usize,
    },
    /// A picture. Width and height are the file's own pixels, or 0 for a page or frame the
    /// system drew (a PDF's first page, a video still).
    Image {
        texture: TextureHandle,
        width: u32,
        height: u32,
    },
    Folder {
        folders: usize,
        files: usize,
        hidden: usize,
        first: Vec<(String, bool)>,
    },
    Error(String),
}

enum Loaded {
    None,
    /// A folder's total size and file count, sent after its listing (it can take a while).
    Size(u64, u64),
    Text(String, bool),
    Image(ColorImage, u32, u32),
    Folder {
        folders: usize,
        files: usize,
        hidden: usize,
        first: Vec<(String, bool)>,
    },
    Error(String),
}

#[derive(Default)]
pub struct Preview {
    path: Option<PathBuf>,
    content: Option<Content>,
    rx: Option<Receiver<(PathBuf, Loaded)>>,
    /// Details read once when the item is picked (cheap), not every frame.
    pub meta: Option<std::fs::Metadata>,
    pub link: Option<PathBuf>,
    /// Bytes and files inside a folder, once counted.
    pub size: Option<(u64, u64)>,
    /// When the current content arrived, for a gentle fade-in.
    shown_at: Option<std::time::Instant>,
    /// Tells the current folder count to give up when another item is picked.
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Preview {
    /// Loads the shown item again if it changed on disk since (after F5 or coming back to the
    /// window), so an edited file never keeps its old preview.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        let Some(path) = self.path.clone() else { return };
        let now = std::fs::metadata(&path).ok();
        let key = |m: &Option<std::fs::Metadata>| m.as_ref().map(|m| (m.len(), m.modified().ok()));
        if key(&now) != key(&self.meta) {
            self.path = None;
            self.want(Some(&path), ctx);
        }
    }

    /// Starts loading `path` unless it's already shown or on its way.
    pub fn want(&mut self, path: Option<&Path>, ctx: &egui::Context) {
        if self.path.as_deref() == path {
            return;
        }
        self.path = path.map(Path::to_path_buf);
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        self.cancel = Default::default();
        self.content = None;
        self.rx = None;
        self.size = None;
        self.meta = path.and_then(|p| std::fs::metadata(p).ok());
        self.link = path.and_then(|p| std::fs::read_link(p).ok());
        let Some(path) = path else { return };
        self.content = Some(Content::Loading);
        let (tx, rx) = channel();
        let (p, ctx) = (path.to_path_buf(), ctx.clone());
        let is_dir = self.meta.as_ref().is_some_and(|m| m.is_dir());
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            let loaded = load(&p);
            if tx.send((p.clone(), loaded)).is_err() {
                return;
            }
            ctx.request_repaint();
            if is_dir {
                // A link to a folder: count the folder, not the link itself.
                let real = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                let (bytes, files) = crate::fsops::tree_size_until(&real, &cancel);
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let _ = tx.send((p, Loaded::Size(bytes, files)));
                ctx.request_repaint();
            }
        });
        self.rx = Some(rx);
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Some((path, loaded)) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            if self.path.as_deref() == Some(&path) {
                self.take(loaded, ctx);
            }
        }
    }

    fn take(&mut self, loaded: Loaded, ctx: &egui::Context) {
        if let Loaded::Size(bytes, files) = loaded {
            self.size = Some((bytes, files));
            self.rx = None;
            return;
        }
        if !self.meta.as_ref().is_some_and(|m| m.is_dir()) {
            self.rx = None;
        }
        self.shown_at = Some(std::time::Instant::now());
        self.content = Some(match loaded {
            Loaded::Size(..) | Loaded::None => Content::None,
            Loaded::Text(text, cut) => Content::Text { lines: text.lines().count(), text, cut },
            Loaded::Image(img, width, height) => {
                Content::Image { texture: ctx.load_texture("preview", img, TextureOptions::LINEAR), width, height }
            }
            Loaded::Folder { folders, files, hidden, first } => Content::Folder { folders, files, hidden, first },
            Loaded::Error(e) => Content::Error(e),
        });
    }

    /// 0 → 1 over a fifth of a second after new content arrives (asks for frames until done).
    pub fn fade(&self, ctx: &egui::Context) -> f32 {
        let Some(at) = self.shown_at else { return 1.0 };
        if crate::theme::anim(1.0) == 0.0 {
            return 1.0;
        }
        let t = (at.elapsed().as_secs_f32() / 0.2).min(1.0);
        if t < 1.0 {
            ctx.request_repaint();
        }
        // Ease out: quick at first, settling softly.
        1.0 - (1.0 - t).powi(3)
    }

    pub fn content(&self) -> Option<&Content> {
        self.content.as_ref()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

fn load(path: &Path) -> Loaded {
    let Ok(meta) = std::fs::metadata(path) else { return Loaded::Error("Can't read this item".into()) };
    if meta.is_dir() {
        return folder(path);
    }
    // Named pipes, sockets and devices would block forever when opened.
    if !meta.is_file() {
        return Loaded::None;
    }
    let kind = kinds::of(path, false);
    if kind == Kind::Image && (decodable(path) || crate::formats::kind(path) == crate::formats::Kind::Raw) {
        if meta.len() > IMAGE_MAX_BYTES {
            return Loaded::None;
        }
        return match image_preview(path) {
            Ok((img, w, h)) => Loaded::Image(img, w, h),
            Err(e) => Loaded::Error(e),
        };
    }
    if kinds::ext(path) == "zip" {
        if let Some(l) = zip_listing(path) {
            return l;
        }
    }
    // SVGs are text, but a picture of them is what people want to see.
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    let system = || {
        crate::system_thumbs::worth_trying(path).then(|| crate::system_thumbs::picture(path, modified, 512)).flatten().map(|img| {
            let rgba = img.to_rgba8();
            Loaded::Image(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()), 0, 0)
        })
    };
    if kinds::ext(path).starts_with("svg") {
        if let Some(l) = system() {
            return l;
        }
    }
    if !matches!(kind, Kind::Video | Kind::Audio | Kind::Archive | Kind::App | Kind::Image) {
        if let Some((text, cut)) = text_preview(path) {
            return Loaded::Text(text, cut);
        }
    }
    system().unwrap_or(Loaded::None)
}

/// What's inside a zip file, read from its central directory (no unpacking, no crate): the
/// top-level folders and files, shown like a folder.
fn zip_listing(path: &Path) -> Option<Loaded> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    // The end record sits in the last 22 bytes plus a comment of up to 64 KB.
    let tail_len = len.min(22 + 65_535);
    f.seek(SeekFrom::Start(len - tail_len)).ok()?;
    let mut tail = vec![0; tail_len as usize];
    f.read_exact(&mut tail).ok()?;
    let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])?;
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as u64;
    let count = u16_at(&tail, end + 10);
    let (dir_size, dir_at) = (u32_at(&tail, end + 12), u32_at(&tail, end + 16));
    if dir_size > 32_000_000 || dir_at + dir_size > len {
        return None;
    }
    f.seek(SeekFrom::Start(dir_at)).ok()?;
    let mut dir = vec![0; dir_size as usize];
    f.read_exact(&mut dir).ok()?;
    let mut top: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    for _ in 0..count {
        if i + 46 > dir.len() || dir[i..i + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let (n, extra, comment) = (u16_at(&dir, i + 28), u16_at(&dir, i + 30), u16_at(&dir, i + 32));
        let name = String::from_utf8_lossy(dir.get(i + 46..i + 46 + n)?).replace('\\', "/");
        i += 46 + n + extra + comment;
        let mut parts = name.splitn(2, '/');
        let first = parts.next().unwrap_or_default().to_string();
        let is_dir = parts.next().is_some();
        if first.is_empty() || first == "__MACOSX" || top.iter().any(|(t, _)| *t == first) {
            continue;
        }
        top.push((first, is_dir));
    }
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let folders = top.iter().filter(|t| t.1).count();
    let files = top.len() - folders;
    top.truncate(60);
    Some(Loaded::Folder { folders, files, hidden: 0, first: top })
}

/// The picture formats the bundled decoders read.
fn decodable(path: &Path) -> bool {
    matches!(kinds::ext(path).as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "ico")
}

fn image_preview(path: &Path) -> Result<(ColorImage, u32, u32), String> {
    let img = crate::thumbs::upright(path).map_err(|e| match e {
        image::ImageError::IoError(e) => e.to_string(),
        _ => "Can't show this picture".to_string(),
    })?;
    Ok(fitted(img))
}

fn fitted(img: image::DynamicImage) -> (ColorImage, u32, u32) {
    let (w, h) = (img.width(), img.height());
    let small = if w > IMAGE_SIDE || h > IMAGE_SIDE { img.thumbnail(IMAGE_SIDE, IMAGE_SIDE) } else { img };
    let rgba = small.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    (ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), w, h)
}

/// A look at a file in the Safe folder, made in memory only.
pub enum Inside {
    Picture(ColorImage),
    Text(String, bool),
}

/// Previews a file that `read` gives the first so many bytes of (pictures and text only: other
/// kinds would need a decrypted copy on disk).
pub fn inside(name: &str, size: u64, read: impl Fn(usize) -> Result<crate::vault::Bytes, String>) -> Result<Option<Inside>, String> {
    let path = Path::new(name);
    let kind = kinds::of(path, false);
    if kind == Kind::Image && decodable(path) {
        if size > IMAGE_MAX_BYTES {
            return Ok(None);
        }
        let img = crate::thumbs::upright_bytes(&read(size as usize)?).map_err(|_| "Can't show this picture".to_string())?;
        return Ok(Some(Inside::Picture(fitted(img).0)));
    }
    if matches!(kind, Kind::Video | Kind::Audio | Kind::Archive | Kind::App | Kind::Image) {
        return Ok(None);
    }
    Ok(as_text(&read(TEXT_BYTES)?).map(|t| Inside::Text(t, size > TEXT_BYTES as u64)))
}

/// The start of a file, if it reads as text (UTF-8, no NUL bytes). Works for READMEs, logs,
/// config files and code, whatever their extension.
pub fn text_preview(path: &Path) -> Option<(String, bool)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(TEXT_BYTES);
    f.by_ref().take(TEXT_BYTES as u64 + 1).read_to_end(&mut buf).ok()?;
    let cut = buf.len() > TEXT_BYTES;
    buf.truncate(TEXT_BYTES);
    as_text(&buf).map(|t| (t, cut))
}

fn as_text(bytes: &[u8]) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.replace("\r\n", "\n")),
        // A character cut in half at the end of what was read is fine; anything else isn't text.
        Err(e) if e.error_len().is_none() => Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).replace("\r\n", "\n")),
        Err(_) => None,
    }
}

fn folder(path: &Path) -> Loaded {
    let Ok(read) = std::fs::read_dir(path) else { return Loaded::Error("Can't open this folder".into()) };
    let (mut folders, mut files, mut hidden) = (0, 0, 0);
    let mut first = Vec::new();
    for e in read.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        if name.starts_with('.') {
            hidden += 1;
            continue;
        }
        if is_dir {
            folders += 1;
        } else {
            files += 1;
        }
        first.push((name, is_dir));
    }
    first.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| crate::fsops::natural(&a.0, &b.0)));
    first.truncate(12);
    Loaded::Folder { folders, files, hidden, first }
}

/// `rwxr-xr--` style permissions, for Linux and macOS power users.
#[cfg(unix)]
pub fn mode_string(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::PermissionsExt;
    let m = meta.permissions().mode();
    let mut s = String::with_capacity(9);
    for shift in [6, 3, 0] {
        let bits = (m >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    format!("{s}  ({:o})", m & 0o777)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;
    use std::fs;

    #[test]
    fn text_is_detected_by_content() {
        assert_eq!(as_text(b"hello\r\nworld").as_deref(), Some("hello\nworld"));
        assert_eq!(as_text("\u{feff}ছবি".as_bytes()).as_deref(), Some("ছবি"));
        assert!(as_text(b"PK\x03\x04\x00\x00").is_none(), "NUL bytes mean binary");
        assert!(as_text(b"\xff\xfe\xfa abc").is_none(), "invalid UTF-8 isn't text");
        // A multi-byte character cut at the end of the buffer still reads.
        let cut = &"abcছ".as_bytes()[..5];
        assert_eq!(as_text(cut).as_deref(), Some("abc"));
    }

    #[test]
    fn previews_text_folders_and_pictures() {
        let d = scratch("preview");
        fs::write(d.join("README"), "# Title\nline two\n").unwrap();
        fs::write(d.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        fs::create_dir(d.join("sub")).unwrap();
        fs::write(d.join(".hidden"), "x").unwrap();
        image::RgbaImage::from_pixel(3000, 1000, image::Rgba([200, 120, 20, 255])).save(d.join("wide.png")).unwrap();

        assert!(matches!(load(&d.join("README")), Loaded::Text(t, false) if t.starts_with("# Title")));
        assert!(matches!(load(&d.join("blob.bin")), Loaded::None));
        match load(&d) {
            Loaded::Folder { folders, files, hidden, first } => {
                assert_eq!((folders, files, hidden), (1, 3, 1));
                assert_eq!(first[0], ("sub".to_string(), true), "folders first");
            }
            _ => panic!("expected a folder summary"),
        }
        match load(&d.join("wide.png")) {
            Loaded::Image(img, w, h) => {
                assert_eq!((w, h), (3000, 1000), "reports the real size");
                assert_eq!(img.resolution(), [IMAGE_SIDE as usize, 467], "keeps the shape, shrinks to fit");
            }
            _ => panic!("expected a picture"),
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn modes() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("mode");
        let f = d.join("run.sh");
        fs::write(&f, "#!/bin/sh").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o754)).unwrap();
        assert_eq!(mode_string(&fs::metadata(&f).unwrap()), "rwxr-xr--  (754)");
        fs::remove_dir_all(d).unwrap();
    }
}
