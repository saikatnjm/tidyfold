//! Pictures of files the bundled decoders can't read (PDFs, videos, SVGs, fonts, TIFFs…), made by
//! the thumbnailers the system already has, so Tidyfold previews them without carrying a PDF or
//! video library of its own.
//!
//! - Linux and BSD: the freedesktop.org thumbnail cache that file managers share, then the
//!   `*.thumbnailer` entries in `share/thumbnailers` (evince, gdk-pixbuf, ffmpegthumbnailer,
//!   totem, gnome-font-viewer… whichever are installed).
//! - macOS: Quick Look's `qlmanage`.
//! - Windows: nothing yet (planned: the shell's IShellItemImageFactory).
//!
//! Every helper runs with a time limit, off the UI thread, and its output goes to a private temp
//! folder that is cleaned up straight away.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

// The helpers are Linux and macOS tools; Windows thumbnails are still to come.
#[cfg_attr(windows, allow(dead_code))]
const LIMIT: Duration = Duration::from_secs(6);

/// A picture of `path` about `size` pixels on its longer side, if the system can make one.
pub fn picture(path: &Path, modified: i64, size: u32) -> Option<image::DynamicImage> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // A smaller shared thumbnail would look soft, so it's only the fallback.
        crate::thumbs::shared_find(path, modified, size)
            .or_else(|| linux::run(path, size))
            .or_else(|| crate::thumbs::shared_find(path, modified, 0))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = modified;
        mac::run(path, size)
    }
    #[cfg(windows)]
    {
        let _ = (path, modified, size);
        None
    }
}

/// Whether a picture is worth asking for: the kinds system thumbnailers usually handle.
pub fn worth_trying(path: &Path) -> bool {
    mime(&crate::kinds::ext(path)).is_some()
}

/// The MIME type for an extension, for the kinds thumbnailers know.
fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "pdf" => "application/pdf",
        "eps" | "ps" => "application/postscript",
        "djvu" => "image/vnd.djvu",
        "cbz" => "application/vnd.comicbook+zip",
        "cbr" => "application/vnd.comicbook-rar",
        "xps" | "oxps" => "application/oxps",
        "epub" => "application/epub+zip",
        "svg" => "image/svg+xml",
        "svgz" => "image/svg+xml-compressed",
        "tif" | "tiff" => "image/tiff",
        "heic" | "heif" => "image/heif",
        "avif" => "image/avif",
        "jxl" => "image/jxl",
        "psd" => "image/vnd.adobe.photoshop",
        "xcf" => "image/x-xcf",
        "raw" | "cr2" | "nef" | "arw" | "dng" | "orf" | "rw2" => "image/x-dcraw",
        "tga" => "image/x-tga",
        "icns" => "image/x-icns",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "mpg" | "mpeg" => "video/mpeg",
        "3gp" => "video/3gpp",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odp" => "application/vnd.oasis.opendocument.presentation",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        "stl" => "model/stl",
        "blend" => "application/x-blender",
        _ => return None,
    })
}

/// Runs a helper, killing it if it takes longer than LIMIT.
#[cfg_attr(windows, allow(dead_code))]
fn run_limited(mut cmd: Command) -> bool {
    let Ok(mut child) =
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()
    else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < LIMIT => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// A fresh private folder for one helper's output.
#[cfg_attr(windows, allow(dead_code))]
fn scratch() -> Option<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    // A fresh folder only we can open; if the name is already taken (left over, or planted by
    // someone else), try another rather than use it.
    for _ in 0..20 {
        let dir = std::env::temp_dir().join(format!("tidyfold-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        if b.create(&dir).is_ok() {
            return Some(dir);
        }
    }
    None
}

#[cfg_attr(windows, allow(dead_code))]
fn read_and_clean(dir: &Path, file: &Path) -> Option<image::DynamicImage> {
    let img = image::ImageReader::open(file).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.decode().ok());
    let _ = std::fs::remove_dir_all(dir);
    img
}

#[cfg(all(unix, not(target_os = "macos")))]
mod linux {
    use super::*;
    use std::sync::OnceLock;

    struct Entry {
        exec: String,
        mimes: Vec<String>,
    }

    /// The installed thumbnailers, read once.
    fn entries() -> &'static [Entry] {
        static ALL: OnceLock<Vec<Entry>> = OnceLock::new();
        ALL.get_or_init(|| {
            let mut dirs: Vec<PathBuf> = Vec::new();
            if let Some(home) = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            {
                dirs.push(home);
            }
            let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
            dirs.extend(sys.split(':').map(PathBuf::from));
            let mut out = Vec::new();
            for d in dirs {
                let Ok(read) = std::fs::read_dir(d.join("thumbnailers")) else { continue };
                for f in read.flatten() {
                    if let Some(e) = std::fs::read_to_string(f.path()).ok().and_then(|t| parse(&t)) {
                        out.push(e);
                    }
                }
            }
            out
        })
    }

    fn parse(text: &str) -> Option<Entry> {
        let (mut exec, mut mimes, mut try_exec) = (None, Vec::new(), None);
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Exec=") {
                exec = Some(v.trim().to_string());
            } else if let Some(v) = line.strip_prefix("MimeType=") {
                mimes = v.split(';').filter(|m| !m.is_empty()).map(str::to_string).collect();
            } else if let Some(v) = line.strip_prefix("TryExec=") {
                try_exec = Some(v.trim().to_string());
            }
        }
        if let Some(t) = try_exec {
            if !installed(&t) {
                return None;
            }
        }
        Some(Entry { exec: exec?, mimes })
    }

    fn installed(prog: &str) -> bool {
        if prog.contains('/') {
            return Path::new(prog).exists();
        }
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).exists()))
    }

    pub fn run(path: &Path, size: u32) -> Option<image::DynamicImage> {
        let mime = mime(&crate::kinds::ext(path))?;
        direct(path, mime, size).or_else(|| thumbnailer(path, mime, size))
    }

    /// Well-known tools called directly: they work where a distro's sandboxed thumbnailers
    /// (evince under AppArmor, for one) refuse to read or write outside their own folders.
    fn direct(path: &Path, mime: &str, size: u32) -> Option<image::DynamicImage> {
        let dir = scratch()?;
        let out = dir.join("thumb.png");
        let mut cmd;
        if mime == "application/pdf" && installed("pdftoppm") {
            cmd = Command::new("pdftoppm");
            let stem = dir.join("thumb");
            cmd.args(["-png", "-singlefile", "-f", "1", "-scale-to"]).arg(size.to_string()).arg(path).arg(&stem);
        } else if mime.starts_with("video/") && installed("ffmpegthumbnailer") {
            cmd = Command::new("ffmpegthumbnailer");
            cmd.arg("-i").arg(path).arg("-o").arg(&out).arg("-s").arg(size.to_string());
        } else if mime.starts_with("video/") && installed("ffmpeg") {
            cmd = Command::new("ffmpeg");
            cmd.args(["-v", "quiet", "-ss", "3", "-i"])
                .arg(path)
                .args(["-frames:v", "1", "-vf"])
                .arg(format!("scale={size}:-2"))
                .arg("-y")
                .arg(&out);
        } else {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        if !run_limited(cmd) {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        read_and_clean(&dir, &out)
    }

    fn thumbnailer(path: &Path, mime: &str, size: u32) -> Option<image::DynamicImage> {
        let entry = entries().iter().find(|e| e.mimes.iter().any(|m| m == mime))?;
        let dir = scratch()?;
        let out = dir.join("thumb.png");
        let uri = crate::thumbs::file_uri(path);
        // Split the Exec line into words and fill in the spec's placeholders.
        let words: Vec<String> = entry
            .exec
            .split_whitespace()
            .map(|w| match w {
                "%s" => size.to_string(),
                "%u" => uri.clone(),
                "%i" => path.display().to_string(),
                "%o" => out.display().to_string(),
                "%%" => "%".into(),
                other => other.to_string(),
            })
            .collect();
        let (prog, args) = words.split_first()?;
        let mut cmd = Command::new(prog);
        cmd.args(args);
        if !run_limited(cmd) {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        read_and_clean(&dir, &out)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_thumbnailer_entries() {
            let e = parse("[Thumbnailer Entry]\nTryExec=sh\nExec=sh -c x %s %u %o\nMimeType=application/pdf;image/tiff;\n").unwrap();
            assert_eq!(e.mimes, ["application/pdf", "image/tiff"]);
            assert!(e.exec.starts_with("sh "));
            assert!(parse("[Thumbnailer Entry]\nTryExec=no-such-program-here\nExec=x\n").is_none());
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;

    pub fn run(path: &Path, size: u32) -> Option<image::DynamicImage> {
        let dir = scratch()?;
        let mut cmd = Command::new("qlmanage");
        cmd.arg("-t").arg("-s").arg(size.to_string()).arg("-o").arg(&dir).arg(path);
        if !run_limited(cmd) {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        let name = format!("{}.png", path.file_name()?.to_string_lossy());
        read_and_clean(&dir, &dir.join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_files_to_ask_about() {
        assert!(worth_trying(Path::new("/a/Report.PDF")));
        assert!(worth_trying(Path::new("/a/clip.mkv")));
        assert!(!worth_trying(Path::new("/a/notes.txt")));
    }
}
