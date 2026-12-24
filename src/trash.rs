//! Moving files and folders to the system Trash, and back again for Undo. Nothing is ever deleted for good.
//! Adapted from Photoloft's tested module.
//!
//! - Linux and BSD: the freedesktop.org Trash (what Files, Dolphin and Nemo use), so "Restore" works there too.
//! - macOS: `~/.Trash`, or Finder for photos on other drives.
//! - Windows: the Recycle Bin.

use std::path::{Path, PathBuf};

/// Where a file or folder went, so Undo can put it back.
pub struct Trashed {
    pub from: PathBuf,
    /// The file inside the Trash; `None` when only the system knows (Recycle Bin, Finder).
    stored: Option<PathBuf>,
    /// The freedesktop `.trashinfo` written next to it.
    info: Option<PathBuf>,
}

impl Trashed {
    pub fn can_undo(&self) -> bool {
        self.stored.is_some()
    }

    /// Where it was, the file in the Trash and its .trashinfo, to write down for a later Undo.
    pub fn parts(&self) -> (&Path, Option<&Path>, Option<&Path>) {
        (&self.from, self.stored.as_deref(), self.info.as_deref())
    }

    pub fn from_parts(from: PathBuf, stored: Option<PathBuf>, info: Option<PathBuf>) -> Trashed {
        Trashed { from, stored, info }
    }

    /// Puts it back where it was. Refuses to overwrite a file that took its place.
    pub fn restore(&self) -> Result<(), String> {
        let Some(stored) = &self.stored else {
            return Err("restore it from the Trash".into());
        };
        if self.from.exists() {
            return Err(format!("{} already exists", self.from.display()));
        }
        if let Some(dir) = self.from.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::rename(stored, &self.from).map_err(|e| e.to_string())?;
        if let Some(info) = &self.info {
            let _ = std::fs::remove_file(info);
        }
        Ok(())
    }
}

/// One thing in the Trash, as the Trash view lists it.
#[derive(Clone, Debug)]
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub struct Item {
    pub name: String,
    /// Where it was before it went to the Trash.
    pub original: PathBuf,
    /// When, as the Trash wrote it: `2026-12-24T09:05:00` (local time).
    pub deleted: String,
    pub size: u64,
    pub is_dir: bool,
    /// The file inside the Trash; also what identifies the item.
    pub stored: PathBuf,
    info: PathBuf,
    /// The .trashinfo as it was read, to notice if it changed before acting on it.
    raw: String,
}

/// Can Tidyfold show what's in the Trash itself? (The freedesktop Trash on Linux and BSD; the
/// Recycle Bin and Finder's Trash are shown by their own windows instead.)
pub const LISTABLE: bool = cfg!(all(unix, not(target_os = "macos")));

/// What's in the home Trash, newest first. Folder sizes are counted, so call it off the
/// window's thread.
pub fn list() -> Vec<Item> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut out = Vec::new();
        if let Some(dir) = imp::home_trash() {
            out = imp::list_in(&dir, None);
        }
        // Files from other drives go to `.Trash-<uid>` at the top of that drive.
        for (top, dir) in imp::drive_trashes() {
            out.extend(imp::list_in(&dir, Some(&top)));
        }
        out.sort_by(|a, b| b.deleted.cmp(&a.deleted));
        out
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    Vec::new()
}

/// Is `item` still what the list showed? Another app may have emptied the Trash and put a
/// different file under the same name since.
fn unchanged(item: &Item) -> Result<(), String> {
    let now = std::fs::read_to_string(&item.info).unwrap_or_default();
    if item.raw.is_empty() || now != item.raw {
        return Err(format!("“{}” changed in the Trash since it was listed: look again", item.name));
    }
    Ok(())
}

/// Puts an item back where it was. Refuses to overwrite something that took its place.
pub fn restore(item: &Item) -> Result<PathBuf, String> {
    unchanged(item)?;
    if std::fs::symlink_metadata(&item.original).is_ok() {
        return Err(format!("“{}” is back in its old place already", item.name));
    }
    if let Some(dir) = item.original.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&item.stored, &item.original).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&item.info);
    Ok(item.original.clone())
}

/// Deletes an item for good: the one place Tidyfold ever deletes anything, and only after
/// the person confirmed it.
pub fn delete_forever(item: &Item) -> Result<(), String> {
    unchanged(item)?;
    let m = std::fs::symlink_metadata(&item.stored).map_err(|e| e.to_string())?;
    let r = if m.is_dir() { std::fs::remove_dir_all(&item.stored) } else { std::fs::remove_file(&item.stored) };
    r.map_err(|e| format!("“{}”: {e}", item.name))?;
    let _ = std::fs::remove_file(&item.info);
    Ok(())
}

/// Opens the system's own Trash window (Recycle Bin, Finder's Trash, or the file manager's).
pub fn open_system_trash() {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer.exe").arg("shell:RecycleBinFolder").spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".Trash")).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("gio").args(["open", "trash:///"]).spawn();
}

/// Moves one file or folder to the Trash.
pub fn trash(path: &Path) -> Result<Trashed, String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    if std::fs::symlink_metadata(&path).is_err() {
        return Err(format!("{} is gone", path.display()));
    }
    imp::trash(&path)
}

/// `name.jpg`, then `name 2.jpg`, `name 3.jpg`… until `taken` says no.
#[cfg_attr(windows, allow(dead_code))]
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..).map(|n| format!("{stem} {n}{ext}")).find(|c| !taken(c)).unwrap_or_default()
}

/// Shortens a name to at most `max` bytes, keeping its extension and whole characters: the
/// Trash needs room for "name 2.trashinfo" under the 255-byte limit. The original path is
/// still what gets restored.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn short_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let ext = match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 16 => &name[i..],
        _ => "",
    };
    let mut cut = max - ext.len();
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{ext}", &name[..cut])
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{free_name, Trashed};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::path::{Path, PathBuf};

    pub fn trash(path: &Path) -> Result<Trashed, String> {
        let dev = fs::symlink_metadata(path).map_err(|e| e.to_string())?.dev();
        let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("no home folder")?;
        let data = data_home(&home);
        let home_trash = data.join("Trash");
        // The home Trash if the file is on the same drive; otherwise `.Trash-<uid>` at the top of its drive
        // (moving across drives would mean copying everything).
        // A folder that isn't made yet will be on the drive of the nearest one that is.
        let same_drive = |p: &Path| p.ancestors().find_map(|a| fs::metadata(a).ok()).is_some_and(|m| m.dev() == dev);
        // On another drive the spec stores the path relative to that drive's top.
        let mut top_dir = None;
        let dir = if same_drive(&data) || same_drive(&home) {
            home_trash
        } else {
            let uid = fs::metadata(&home).map_err(|e| e.to_string())?.uid();
            let mut top = path.parent().ok_or("no folder")?.to_path_buf();
            while let Some(up) = top.parent() {
                if !same_drive(up) {
                    break;
                }
                top = up.to_path_buf();
            }
            let dir = top.join(format!(".Trash-{uid}"));
            top_dir = Some(top);
            dir
        };
        let (files, infos) = (dir.join("files"), dir.join("info"));
        for d in [&dir, &files, &infos] {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(d).map_err(|e| format!("can't use the Trash: {e}"))?;
        }

        let name = super::short_name(&path.file_name().ok_or("no file name")?.to_string_lossy(), 200);
        // Claim a name by creating its .trashinfo first, as the spec asks, so two apps never collide.
        let mut claimed = None;
        for _ in 0..50 {
            let n = free_name(&name, |c| files.join(c).exists() || infos.join(format!("{c}.trashinfo")).exists());
            let info = infos.join(format!("{n}.trashinfo"));
            if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&info) {
                let when = crate::time::format_unix(now_local()).replacen(' ', "T", 1);
                let shown = top_dir.as_deref().and_then(|t| path.strip_prefix(t).ok()).unwrap_or(path);
                let body = format!("[Trash Info]\nPath={}\nDeletionDate={when}\n", encode(shown));
                f.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
                claimed = Some((files.join(&n), info));
                break;
            }
        }
        let (stored, info) = claimed.ok_or("can't name the file in the Trash")?;
        if let Err(e) = fs::rename(path, &stored) {
            let _ = fs::remove_file(&info);
            return Err(e.to_string());
        }
        Ok(Trashed { from: path.to_path_buf(), stored: Some(stored), info: Some(info) })
    }

    /// `$XDG_DATA_HOME`, when it's set to a real (absolute) folder, as the spec asks.
    fn data_home(home: &Path) -> PathBuf {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".local/share"))
    }

    pub fn home_trash() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute())?;
        Some(data_home(&home).join("Trash"))
    }

    /// `(drive top, its .Trash-<uid>)` for every mounted drive that has one.
    pub fn drive_trashes() -> Vec<(PathBuf, PathBuf)> {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
        let Ok(uid) = fs::metadata(&home).map(|m| m.uid()) else { return Vec::new() };
        let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
        let mut out = Vec::new();
        for line in mounts.lines() {
            let Some(at) = line.split_whitespace().nth(1) else { continue };
            let top = PathBuf::from(at.replace("\\040", " "));
            let dir = top.join(format!(".Trash-{uid}"));
            if top != Path::new("/") && dir.join("info").is_dir() && !out.iter().any(|(t, _)| *t == top) {
                out.push((top, dir));
            }
        }
        out
    }

    /// Every item with a readable .trashinfo in `dir` (a Trash folder with files/ and info/).
    /// `top` is the drive's top for a `.Trash-<uid>`, whose paths are relative to it.
    pub fn list_in(dir: &Path, top: Option<&Path>) -> Vec<super::Item> {
        let (files, infos) = (dir.join("files"), dir.join("info"));
        let Ok(read) = fs::read_dir(&infos) else { return Vec::new() };
        let mut out = Vec::new();
        for e in read.flatten() {
            let info = e.path();
            let Some(stem) = info.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".trashinfo")) else { continue };
            // "..trashinfo" would make the item the Trash's own files folder (or the Trash).
            if matches!(stem, "" | "." | "..") {
                continue;
            }
            let stored = files.join(stem);
            let Ok(m) = fs::symlink_metadata(&stored) else { continue };
            let text = fs::read_to_string(&info).unwrap_or_default();
            let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(str::trim).map(str::to_string));
            let Some(original) = field("Path=").map(|p| decode(&p)) else { continue };
            let original = match top {
                _ if original.is_absolute() => original,
                Some(t) => t.join(original),
                None => continue,
            };
            // A restore must land somewhere real: never back above where it came from.
            if original.components().any(|c| c == std::path::Component::ParentDir) {
                continue;
            }
            let size = if m.is_dir() { crate::fsops::tree_size_until(&stored, &Default::default()).0 } else { m.len() };
            out.push(super::Item {
                name: original.file_name().map_or_else(|| stem.to_string(), |n| n.to_string_lossy().into_owned()),
                original,
                deleted: field("DeletionDate=").unwrap_or_default(),
                size,
                is_dir: m.is_dir(),
                stored,
                info,
                raw: text,
            });
        }
        out
    }

    /// Undoes `encode`: `%20` → a space, and any byte, so names that aren't UTF-8 survive.
    pub fn decode(text: &str) -> PathBuf {
        use std::os::unix::ffi::OsStringExt;
        let b = text.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if b[i] == b'%' && i + 2 < b.len() {
                if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        PathBuf::from(std::ffi::OsString::from_vec(out))
    }

    /// The spec wants local time; `date +%z` is the one dependency-free way to know the offset.
    fn now_local() -> i64 {
        let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let off = std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| {
                let s = s.trim();
                let sign = if s.starts_with('-') { -1 } else { 1 };
                let n: i64 = s.get(1..)?.parse().ok()?;
                Some(sign * (n / 100 * 3600 + n % 100 * 60))
            })
            .unwrap_or(0);
        utc + off
    }

    /// Percent-encodes a path the way `.trashinfo` files expect.
    fn encode(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut out = String::new();
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn decodes_what_it_encodes() {
            for p in ["/home/a/My File (1).txt", "/x/ছবি/100%.png", "/a/b"] {
                assert_eq!(decode(&encode(Path::new(p))), PathBuf::from(p));
            }
            assert_eq!(decode("/a%2"), PathBuf::from("/a%2"), "a cut-off escape stays as it is");
        }

        #[test]
        fn encodes_paths() {
            assert_eq!(super::encode(std::path::Path::new("/a b/ছবি.jpg")), "/a%20b/%E0%A6%9B%E0%A6%AC%E0%A6%BF.jpg");
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{free_name, Trashed};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    pub fn trash(path: &Path) -> Result<Trashed, String> {
        let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("no home folder")?;
        let bin = home.join(".Trash");
        let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
        if dev(path).is_some() && dev(path) == dev(&bin) {
            let name = path.file_name().ok_or("no file name")?.to_string_lossy().into_owned();
            let stored = bin.join(free_name(&name, |c| bin.join(c).exists()));
            if std::fs::rename(path, &stored).is_ok() {
                return Ok(Trashed { from: path.to_path_buf(), stored: Some(stored), info: None });
            }
        }
        // Another drive: Finder knows that drive's Trash.
        let quoted = path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("tell application \"Finder\" to delete POSIX file \"{quoted}\"");
        let ok = std::process::Command::new("osascript").args(["-e", &script]).output().is_ok_and(|o| o.status.success());
        if ok {
            Ok(Trashed { from: path.to_path_buf(), stored: None, info: None })
        } else {
            Err("Finder couldn't move it to the Trash".into())
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::Trashed;
    use std::os::windows::process::CommandExt;
    use std::path::Path;

    pub fn trash(path: &Path) -> Result<Trashed, String> {
        const NO_WINDOW: u32 = 0x0800_0000;
        // Network and removable drives have no Recycle Bin: Windows would delete for good, so refuse.
        let script = "$p = $env:APP_TRASH_PATH; \
            if ($p.StartsWith('\\\\') -or ([System.IO.DriveInfo]::new([System.IO.Path]::GetPathRoot($p))).DriveType -ne 'Fixed') { exit 3 }; \
            Add-Type -AssemblyName Microsoft.VisualBasic; \
            if (Test-Path -LiteralPath $p -PathType Container) { \
              [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteDirectory($p, 'OnlyErrorDialogs', 'SendToRecycleBin') \
            } else { \
              [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($p, 'OnlyErrorDialogs', 'SendToRecycleBin') }";
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("APP_TRASH_PATH", path)
            .creation_flags(NO_WINDOW)
            .output()
            .map(|o| o.status.code());
        if let Ok(Some(3)) = status {
            return Err("this drive has no Recycle Bin, so nothing was deleted".into());
        }
        let ok = matches!(status, Ok(Some(0)));
        if ok && !path.exists() {
            Ok(Trashed { from: path.to_path_buf(), stored: None, info: None })
        } else {
            Err("couldn't move it to the Recycle Bin".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_keep_extension_and_characters() {
        assert_eq!(short_name("a.txt", 200), "a.txt");
        let long = format!("{}.jpg", "ছবি".repeat(40));
        let s = short_name(&long, 200);
        assert!(s.len() <= 200 && s.ends_with(".jpg"));
    }

    #[test]
    fn free_names() {
        assert_eq!(free_name("a.jpg", |_| false), "a.jpg");
        assert_eq!(free_name("a.jpg", |c| c == "a.jpg" || c == "a 2.jpg"), "a 3.jpg");
        assert_eq!(free_name(".hidden", |c| c == ".hidden"), ".hidden 2");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn trash_and_restore() {
        let root = std::env::temp_dir().join(format!("tidyfold-trash-{}", std::process::id()));
        let photo = root.join("pics/a b.jpg");
        std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
        std::fs::write(&photo, b"jpeg").unwrap();
        std::env::set_var("XDG_DATA_HOME", root.join("data"));
        let t = trash(&photo).unwrap();
        assert!(!photo.exists() && t.can_undo());
        let info = std::fs::read_to_string(root.join("data/Trash/info/a b.jpg.trashinfo")).unwrap();
        assert!(info.contains("Path=") && info.contains("a%20b.jpg") && info.contains("DeletionDate="));
        t.restore().unwrap();
        assert_eq!(std::fs::read(&photo).unwrap(), b"jpeg");
        assert!(!root.join("data/Trash/info/a b.jpg.trashinfo").exists());
        // Folders go to the Trash whole, and come back whole.
        let dir = root.join("pics");
        let t = trash(&dir).unwrap();
        assert!(!dir.exists());
        t.restore().unwrap();
        assert!(photo.exists());
        // The Trash view: list what's there, put one back, delete one for good.
        let other = root.join("pics/note.txt");
        std::fs::write(&other, b"hi").unwrap();
        trash(&photo).unwrap();
        trash(&other).unwrap();
        let bin = root.join("data/Trash");
        let mut items = imp::list_in(&bin, None);
        items.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["a b.jpg", "note.txt"]);
        assert_eq!((items[0].original.clone(), items[0].size), (photo.clone(), 4));
        std::fs::write(&photo, b"new").unwrap();
        assert!(restore(&items[0]).is_err(), "never overwrites what took its place");
        std::fs::remove_file(&photo).unwrap();
        assert_eq!(restore(&items[0]).unwrap(), photo);
        assert_eq!(std::fs::read(&photo).unwrap(), b"jpeg");
        // A broken info file never makes the Trash itself an item.
        std::fs::write(bin.join("info/...trashinfo"), "[Trash Info]\nPath=/x\n").unwrap();
        std::fs::write(bin.join("info/..trashinfo"), "[Trash Info]\nPath=/x\n").unwrap();
        assert_eq!(imp::list_in(&bin, None).len(), 1);
        std::fs::remove_file(bin.join("info/...trashinfo")).unwrap();
        std::fs::remove_file(bin.join("info/..trashinfo")).unwrap();
        // If the item changed since it was listed, nothing happens to it.
        let mut stale = items[1].clone();
        stale.raw = "[Trash Info]\nPath=/somewhere/else\n".into();
        assert!(delete_forever(&stale).is_err() && bin.join("files/note.txt").exists());
        delete_forever(&items[1]).unwrap();
        assert!(imp::list_in(&bin, None).is_empty() && !other.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
