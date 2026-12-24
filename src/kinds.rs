//! What kind of file something is, from its name alone (no file is opened to decide).
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    App,
    Code,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Folder => "Folder",
            Kind::Image => "Image",
            Kind::Video => "Video",
            Kind::Audio => "Audio",
            Kind::Document => "Document",
            Kind::Archive => "Archive",
            Kind::App => "App",
            Kind::Code => "Code",
            Kind::Other => "File",
        }
    }
}

const IMAGE: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "svg", "ico", "raw", "cr2", "cr3", "nef", "arw",
    "dng", "orf", "rw2", "nrw", "sr2", "raf", "pef", "srw", "erf", "3fr", "mef", "mos", "kdc", "dcr", "psd", "xcf",
];
const VIDEO: &[&str] = &["mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv", "mpg", "mpeg", "3gp", "mts"];
const AUDIO: &[&str] = &["mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "aac", "wma", "aiff", "aif", "mid", "midi"];
const DOCUMENT: &[&str] = &[
    "pdf", "doc", "docx", "odt", "rtf", "txt", "md", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp", "epub", "mobi", "pages", "numbers",
    "key", "tex",
];
const ARCHIVE: &[&str] = &["zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "img", "dmg", "cab"];
const APP: &[&str] = &["deb", "rpm", "appimage", "flatpakref", "snap", "exe", "msi", "msix", "apk", "pkg", "app", "run"];
const CODE: &[&str] =
    &["rs", "py", "js", "ts", "c", "h", "cpp", "go", "java", "kt", "sh", "html", "css", "json", "toml", "yaml", "yml", "xml"];

/// The file's extension, lower-cased (`"Photo.JPG"` → `"jpg"`).
pub fn ext(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub fn of_ext(ext: &str) -> Kind {
    let has = |list: &[&str]| list.contains(&ext);
    if has(IMAGE) {
        Kind::Image
    } else if has(VIDEO) {
        Kind::Video
    } else if has(AUDIO) {
        Kind::Audio
    } else if has(DOCUMENT) {
        Kind::Document
    } else if has(ARCHIVE) {
        Kind::Archive
    } else if has(APP) {
        Kind::App
    } else if has(CODE) {
        Kind::Code
    } else {
        Kind::Other
    }
}

pub fn of(path: &Path, is_dir: bool) -> Kind {
    if is_dir {
        Kind::Folder
    } else {
        of_ext(&ext(path))
    }
}

/// `of`, for a file whose size is known: a tiny `.mts` is TypeScript, not a camcorder's video.
pub fn of_sized(path: &Path, size: u64) -> Kind {
    match of(path, false) {
        Kind::Video if size < 64 * 1024 && ext(path) == "mts" => of_ext("ts"),
        kind => kind,
    }
}

/// A screenshot, by the names Linux, Windows, macOS and Android give them.
pub fn is_screenshot(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let in_shots = path.parent().and_then(|p| p.file_name()).is_some_and(|d| d.to_string_lossy().to_lowercase().starts_with("screenshot"));
    of_ext(&ext(path)) == Kind::Image
        && (name.starts_with("screenshot") || name.starts_with("screen shot") || name.starts_with("scrot") || in_shots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_extension() {
        assert_eq!(of(Path::new("a/Photo.JPG"), false), Kind::Image);
        assert_eq!(of(Path::new("film.mkv"), false), Kind::Video);
        assert_eq!(of(Path::new("main.ts"), false), Kind::Code);
        assert_eq!(of(Path::new("song.flac"), false), Kind::Audio);
        assert_eq!(of(Path::new("cv.pdf"), false), Kind::Document);
        assert_eq!(of(Path::new("backup.tar.gz"), false), Kind::Archive);
        assert_eq!(of(Path::new("setup.exe"), false), Kind::App);
        assert_eq!(of(Path::new("README"), false), Kind::Other);
        assert_eq!(of(Path::new("photos.jpg"), true), Kind::Folder);
    }

    #[test]
    fn screenshots() {
        assert!(is_screenshot(Path::new("/h/Pictures/Screenshot from 2026-01-02.png")));
        assert!(is_screenshot(Path::new("/h/Desktop/Screen Shot 2026-01-02 at 10.00.png")));
        assert!(is_screenshot(Path::new("/h/Pictures/Screenshots/a.png")));
        assert!(!is_screenshot(Path::new("/h/Pictures/holiday.png")));
        assert!(!is_screenshot(Path::new("/h/Pictures/Screenshot notes.txt")));
    }
}
