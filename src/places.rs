//! The sidebar's places: home, the standard folders (in the user's own language on Linux),
//! and drives.
use std::path::{Path, PathBuf};

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    env_dir(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Std {
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
}

impl Std {
    pub fn mark(self) -> crate::icons::Mark {
        use crate::icons::Mark;
        match self {
            Std::Desktop => Mark::Desktop,
            Std::Documents => Mark::Document,
            Std::Downloads => Mark::Download,
            Std::Music => Mark::Music,
            Std::Pictures => Mark::Picture,
            Std::Videos => Mark::Film,
        }
    }

    pub const ALL: [Std; 6] = [Std::Desktop, Std::Documents, Std::Downloads, Std::Pictures, Std::Music, Std::Videos];

    pub fn label(self) -> &'static str {
        match self {
            Std::Desktop => "Desktop",
            Std::Documents => "Documents",
            Std::Downloads => "Downloads",
            Std::Music => "Music",
            Std::Pictures => "Pictures",
            Std::Videos => "Videos",
        }
    }

    fn xdg_key(self) -> &'static str {
        match self {
            Std::Desktop => "XDG_DESKTOP_DIR",
            Std::Documents => "XDG_DOCUMENTS_DIR",
            Std::Downloads => "XDG_DOWNLOAD_DIR",
            Std::Music => "XDG_MUSIC_DIR",
            Std::Pictures => "XDG_PICTURES_DIR",
            Std::Videos => "XDG_VIDEOS_DIR",
        }
    }

    /// The folder on this computer. macOS calls Videos "Movies".
    pub fn path(self) -> PathBuf {
        // The sidebar asks on every frame: the file is read once, at start.
        static NAMES: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let home = home();
        if cfg!(all(unix, not(target_os = "macos"))) {
            let text = NAMES.get_or_init(|| {
                let config = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
                std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default()
            });
            if let Some(p) = parse_user_dirs(text, self.xdg_key(), &home) {
                return p;
            }
        }
        if cfg!(target_os = "macos") && self == Std::Videos {
            return home.join("Movies");
        }
        home.join(self.label())
    }
}

/// Reads one line of `~/.config/user-dirs.dirs`, e.g. `XDG_DOWNLOAD_DIR="$HOME/Téléchargements"`.
fn parse_user_dirs(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text.lines().map(str::trim).find(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with('=')))?;
    let value = line.split_once('=')?.1.trim().trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    // A folder set to $HOME itself means "turned off".
    (path != home && path.is_absolute()).then_some(path)
}

/// Mounted drives a person would recognise: USB sticks and second disks.
pub fn drives() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    if cfg!(windows) {
        for letter in b'A'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            // The system drive is already in the sidebar as "Computer".
            if root.exists() && !root.as_os_str().eq_ignore_ascii_case(self::root().as_os_str()) {
                out.push((format!("Drive {}:", letter as char), root));
            }
        }
    } else {
        let user = std::env::var("USER").unwrap_or_default();
        let parents: Vec<PathBuf> = if cfg!(target_os = "macos") {
            vec![PathBuf::from("/Volumes")]
        } else {
            vec![PathBuf::from("/media").join(&user), PathBuf::from("/run/media").join(&user), PathBuf::from("/mnt")]
        };
        for parent in parents {
            for e in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
                let p = e.path();
                // macOS keeps only real volumes in /Volumes; Linux folders may be left empty.
                let mounted = cfg!(target_os = "macos") || is_mounted(&p, &parent);
                if p.is_dir() && mounted && std::fs::canonicalize(&p).ok() != Some(PathBuf::from("/")) {
                    out.push((e.file_name().to_string_lossy().into_owned(), p));
                }
            }
        }
    }
    out
}

/// Whether something is mounted on `dir`: it then sits on another device than its parent.
#[cfg(unix)]
fn is_mounted(dir: &Path, parent: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    dev(dir).zip(dev(parent)).is_some_and(|(d, p)| d != p)
}

#[cfg(not(unix))]
fn is_mounted(_dir: &Path, _parent: &Path) -> bool {
    true
}

/// Size and free space of the drive holding `path`, in bytes: (total, free).
/// Unix asks `df` (POSIX output, the same on Linux and macOS); Windows asks the system directly.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, free_to_caller: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: a NUL-terminated wide string and three valid out-pointers, as the API asks.
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
        let _ = free;
        #[allow(clippy::needless_return)]
        return (ok != 0 && total > 0).then_some((total, avail));
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("df").arg("-kP").arg(path).output().ok()?;
        parse_df(&String::from_utf8_lossy(&out.stdout))
    }
}

/// The second line of `df -kP`: blocks, used, available (KiB) after the device name.
#[cfg_attr(windows, allow(dead_code))]
fn parse_df(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().nth(1)?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    // Device and mount names can hold spaces and numbers: anchor on the "97%" column, with
    // blocks, used and available just before it.
    let pct = cols.iter().position(|c| c.ends_with('%') && c[..c.len() - 1].parse::<u64>().is_ok())?;
    let total: u64 = cols.get(pct.checked_sub(3)?)?.parse().ok()?;
    let avail: u64 = cols.get(pct - 1)?.parse().ok()?;
    (total > 0).then_some((total * 1024, avail * 1024))
}

/// The computer's top folder.
pub fn root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())))
    } else {
        PathBuf::from("/")
    }
}

/// Where what Tidyfold remembers is kept (its settings are apart, see `settings`).
pub fn data() -> PathBuf {
    let home = home();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Tidyfold")
    } else if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map_or_else(|| home.join("AppData/Local"), PathBuf::from).join("Tidyfold")
    } else {
        let data = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty());
        data.map_or_else(|| home.join(".local/share"), PathBuf::from).join("tidyfold")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_df() {
        let t = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/sda2   220666876 212803868   7863008      97% /media/alex/My Drive\n";
        assert_eq!(parse_df(t), Some((220666876 * 1024, 7863008 * 1024)));
        assert_eq!(parse_df("junk"), None);
        let nas = "Filesystem 1024-blocks Used Available Capacity Mounted on\n//nas/Backup 2024 100 40 60 40% /mnt/b 2024\n";
        assert_eq!(parse_df(nas), Some((100 * 1024, 60 * 1024)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_mounted_folders_are_drives() {
        assert!(is_mounted(Path::new("/proc"), Path::new("/")));
        assert!(!is_mounted(Path::new("/proc/self"), Path::new("/proc")));
    }

    // user-dirs.dirs is a Linux file with Unix paths, which aren't absolute paths on Windows.
    #[cfg(unix)]
    #[test]
    fn reads_user_dirs() {
        let text = "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\nXDG_MUSIC_DIR=\"$HOME/\"\nXDG_VIDEOS_DIR=\"/data/films\"\n";
        let home = Path::new("/home/u");
        assert_eq!(parse_user_dirs(text, "XDG_DOWNLOAD_DIR", home), Some(PathBuf::from("/home/u/Téléchargements")));
        assert_eq!(parse_user_dirs(text, "XDG_MUSIC_DIR", home), None, "$HOME itself means off");
        assert_eq!(parse_user_dirs(text, "XDG_VIDEOS_DIR", home), Some(PathBuf::from("/data/films")));
        assert_eq!(parse_user_dirs(text, "XDG_DESKTOP_DIR", home), None);
    }
}
