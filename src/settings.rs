//! Remembered between runs: the view choices and the folders pinned to the sidebar. A plain
//! `key = value` text file anyone can read or edit, in the usual place for each system:
//! `~/.config/tidyfold/settings.conf` (or `$XDG_CONFIG_HOME`), `~/Library/Application Support/
//! Tidyfold/settings.conf`, or `%APPDATA%\Tidyfold\settings.conf`.
use crate::fsops::Sort;
use std::path::PathBuf;

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub grid: bool,
    pub sort: Sort,
    pub ascending: bool,
    pub show_hidden: bool,
    pub show_info: bool,
    /// Folders pinned to the sidebar, in the order they were added.
    pub favorites: Vec<PathBuf>,
    /// Look for a new version (at most once a day). Sends nothing about the person's files.
    pub check_updates: bool,
    /// When it last looked, in Unix seconds.
    pub last_check: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            grid: true,
            sort: Sort::Name,
            ascending: true,
            show_hidden: false,
            show_info: true,
            favorites: Vec::new(),
            check_updates: true,
            last_check: 0,
        }
    }
}

fn sort_key(s: Sort) -> &'static str {
    match s {
        Sort::Name => "name",
        Sort::Size => "size",
        Sort::Modified => "modified",
        Sort::Kind => "type",
    }
}

impl Settings {
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let yes = matches!(v, "true" | "yes" | "1");
            match k {
                "view" => s.grid = v != "list",
                "sort" => {
                    s.sort = match v {
                        "size" => Sort::Size,
                        "modified" => Sort::Modified,
                        "type" => Sort::Kind,
                        _ => Sort::Name,
                    }
                }
                "ascending" => s.ascending = yes,
                "show_hidden" => s.show_hidden = yes,
                "show_details" => s.show_info = yes,
                "favorite" if !v.is_empty() => s.favorites.push(unescape(v)),
                "check_updates" => s.check_updates = yes,
                "last_update_check" => s.last_check = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("# Tidyfold settings. Safe to edit while Tidyfold is closed.\n");
        out += &format!("view = {}\n", if self.grid { "grid" } else { "list" });
        out += &format!("sort = {}\n", sort_key(self.sort));
        out += &format!("ascending = {}\n", self.ascending);
        out += &format!("show_hidden = {}\n", self.show_hidden);
        out += &format!("show_details = {}\n", self.show_info);
        out += &format!("check_updates = {}\n", self.check_updates);
        out += &format!("last_update_check = {}\n", self.last_check);
        for f in &self.favorites {
            out += &format!("favorite = {}\n", escape(f));
        }
        out
    }

    pub fn load() -> Settings {
        // Read even a damaged file, so one bad byte doesn't throw away every favorite.
        file().and_then(|f| std::fs::read(f).ok()).map(|b| Settings::parse(&String::from_utf8_lossy(&b))).unwrap_or_default()
    }

    /// Writes to a temporary file first and renames it over, so a crash never leaves half a file.
    pub fn save(&self) {
        let Some(f) = file() else { return };
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = f.with_extension("conf.tmp");
        if std::fs::write(&tmp, self.to_text()).is_ok() {
            let _ = std::fs::rename(&tmp, &f);
        }
    }
}

/// Folder paths are written one per line, readable, with `%XX` for what would break the line:
/// `%`, control characters (a newline in a folder name), spaces at either end, and the bytes of
/// a name that isn't valid UTF-8.
fn escape(path: &std::path::Path) -> String {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().into_owned().into_bytes();
    let utf8 = std::str::from_utf8(&bytes).is_ok();
    let last = bytes.len().saturating_sub(1);
    let mut out = Vec::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        let edge_space = b == b' ' && (i == 0 || i == last);
        if b == b'%' || b < 0x20 || b == 0x7f || edge_space || (!utf8 && b >= 0x80) {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        } else {
            out.push(b);
        }
    }
    // Only ASCII was added, and other bytes are kept only when the name was valid UTF-8.
    String::from_utf8(out).unwrap_or_default()
}

fn unescape(v: &str) -> PathBuf {
    let b = v.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let code = if b[i] == b'%' && i + 2 < b.len() { hex(b[i + 1]).zip(hex(b[i + 2])).map(|(h, l)| (h * 16 + l) as u8) } else { None };
        match code {
            Some(c) => {
                out.push(c);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    #[cfg(unix)]
    return PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(out));
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(&out).into_owned())
}

fn file() -> Option<PathBuf> {
    let dir = if cfg!(target_os = "macos") {
        crate::places::home().join("Library/Application Support/Tidyfold")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("Tidyfold")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::places::home().join(".config"))
            .join("tidyfold")
    };
    Some(dir.join("settings.conf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_ignores_junk() {
        let s = Settings {
            grid: false,
            sort: Sort::Modified,
            ascending: false,
            show_hidden: true,
            show_info: false,
            favorites: vec![PathBuf::from("/home/a/Work = stuff"), PathBuf::from("/media/x"), PathBuf::from(" /odd\nname 100% ছবি ")],
            check_updates: false,
            last_check: 1_798_070_700,
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        let odd = Settings::parse("nonsense\nsort = sideways\n# view = list\nfavorite =\n");
        assert_eq!(odd, Settings::default());
    }
}
