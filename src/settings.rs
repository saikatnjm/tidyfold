//! Remembered between runs: the view choices and the folders pinned to the sidebar. A plain
//! `key = value` text file anyone can read or edit, in the usual place for each system:
//! `~/.config/tidyfold/settings.conf` (or `$XDG_CONFIG_HOME`), `~/Library/Application Support/
//! Tidyfold/settings.conf`, or `%APPDATA%\Tidyfold\settings.conf`.
use crate::fsops::Sort;
use crate::theme::Palette;
use std::path::PathBuf;

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub grid: bool,
    pub sort: Sort,
    pub ascending: bool,
    pub show_hidden: bool,
    pub show_info: bool,
    /// The sidebar: shown or closed, and how wide.
    pub show_side: bool,
    pub side_width: u16,
    /// The sidebar's folded sections, one bit for each of `SECTIONS`.
    pub folded: u8,
    /// Folders pinned to the sidebar, in the order they were added.
    pub favorites: Vec<PathBuf>,
    /// Look for a new version (at most once a day). Sends nothing about the person's files.
    pub check_updates: bool,
    /// When it last looked, in Unix seconds.
    pub last_check: i64,
    /// The folder open when Tidyfold last closed (for "Start in: last folder").
    pub last_folder: Option<PathBuf>,
    /// The window's size when it last closed.
    pub window: Option<(u32, u32)>,
    /// What the Settings window changes, kept together.
    pub prefs: Prefs,
}

/// Light, dark, or whatever the system uses.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Look {
    System,
    Light,
    Dark,
}

/// The choices in the Settings window.
#[derive(Clone, PartialEq, Debug)]
pub struct Prefs {
    pub look: Look,
    /// The colours, independent of light and dark.
    pub palette: Palette,
    /// 0 small, 1 normal, 2 large.
    pub text_size: u8,
    pub animations: bool,
    /// Open the last folder instead of Home.
    pub start_last: bool,
    pub thumbnails: bool,
    /// Clean: a file this big (MB) is "large".
    pub large_mb: u64,
    /// Clean: downloads untouched this many days are "old".
    pub download_days: i64,
    pub shot_days: i64,
    pub empty_days: i64,
    /// The Safe folder locks after this many minutes without a touch.
    pub lock_minutes: i64,
    /// Play videos and music inside Tidyfold (with the system's mpv). Off by default.
    pub player: bool,
    /// Continue videos where they were stopped.
    pub resume: bool,
    /// Tidyfold Movies: list this computer's films (asked for on its first page).
    pub local_films: bool,
    /// Posters of films on servers.
    pub posters: bool,
    /// Start films with the 1080p copy instead of the 720p one.
    pub high_quality: bool,
    /// Load servers' films ahead, on disk.
    pub read_ahead: bool,
    /// The Photos screen and its viewer. Off by default.
    pub photos: bool,
    /// Let AI apps use Tidyfold's tools (see `mcp`). Off by default.
    pub mcp: bool,
    /// AI apps may read what's inside text files, not only names and sizes.
    pub ai_read: bool,
    /// AI apps may change files, and move them to the Trash, until these times.
    pub ai_changes_until: i64,
    pub ai_trash_until: i64,
    /// Folders outside the home folder AI apps may use too.
    pub ai_folders: Vec<PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            look: Look::System,
            palette: Palette::default(),
            text_size: 1,
            animations: true,
            start_last: false,
            thumbnails: true,
            large_mb: 100,
            download_days: 90,
            shot_days: 30,
            empty_days: 30,
            lock_minutes: 5,
            player: false,
            resume: true,
            local_films: false,
            posters: true,
            high_quality: false,
            read_ahead: true,
            photos: false,
            mcp: false,
            ai_read: false,
            ai_changes_until: 0,
            ai_trash_until: 0,
            ai_folders: Vec::new(),
        }
    }
}

impl Prefs {
    /// How much bigger than normal everything is drawn.
    pub fn zoom(&self) -> f32 {
        match self.text_size {
            0 => 0.9,
            2 => 1.15,
            _ => 1.0,
        }
    }
}

/// The sidebar's sections, as the settings file names them.
pub const SECTIONS: [&str; 5] = ["favorites", "places", "drives", "library", "categories"];

/// The sidebar's narrowest, usual and widest widths.
pub const SIDE: (u16, u16, u16) = (120, 226, 380);

impl Default for Settings {
    fn default() -> Self {
        Settings {
            grid: true,
            sort: Sort::Name,
            ascending: true,
            show_hidden: false,
            show_info: true,
            show_side: true,
            side_width: SIDE.1,
            folded: 0,
            favorites: Vec::new(),
            check_updates: true,
            last_check: 0,
            last_folder: None,
            window: None,
            prefs: Prefs::default(),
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
                "show_sidebar" => s.show_side = yes,
                "sidebar_folded" => {
                    s.folded =
                        SECTIONS.iter().enumerate().filter(|(_, n)| v.split_whitespace().any(|w| w == **n)).map(|(i, _)| 1 << i).sum()
                }
                "sidebar_width" => s.side_width = v.parse().ok().filter(|n| (SIDE.0..=SIDE.2).contains(n)).unwrap_or(SIDE.1),
                "favorite" if !v.is_empty() => s.favorites.push(unescape(v)),
                "check_updates" => s.check_updates = yes,
                "last_update_check" => s.last_check = v.parse().unwrap_or(0),
                "last_folder" if !v.is_empty() => s.last_folder = Some(unescape(v)),
                "theme" => {
                    s.prefs.look = match v {
                        "light" => Look::Light,
                        "dark" => Look::Dark,
                        _ => Look::System,
                    }
                }
                "palette" => s.prefs.palette = Palette::parse(v),
                "text_size" => {
                    s.prefs.text_size = match v {
                        "small" => 0,
                        "large" => 2,
                        _ => 1,
                    }
                }
                "animations" => s.prefs.animations = yes,
                "start_in" => s.prefs.start_last = v == "last",
                "thumbnails" => s.prefs.thumbnails = yes,
                // Out-of-range numbers fall back to the default instead of hiding everything.
                "large_file_mb" => s.prefs.large_mb = v.parse().ok().filter(|n| (1..=1_000_000).contains(n)).unwrap_or(100),
                "old_download_days" => s.prefs.download_days = v.parse().ok().filter(|n| (1..=36_500).contains(n)).unwrap_or(90),
                "old_screenshot_days" => s.prefs.shot_days = v.parse().ok().filter(|n| (1..=36_500).contains(n)).unwrap_or(30),
                "empty_folder_days" => s.prefs.empty_days = v.parse().ok().filter(|n| (0..=36_500).contains(n)).unwrap_or(30),
                "player" => s.prefs.player = yes,
                "resume_videos" => s.prefs.resume = yes,
                "posters" => s.prefs.posters = yes,
                "high_quality" => s.prefs.high_quality = yes,
                "local_films" => s.prefs.local_films = yes,
                "read_ahead" => s.prefs.read_ahead = yes,
                "photos" => s.prefs.photos = yes,
                "ai_access" => s.prefs.mcp = yes,
                "ai_reads_files" => s.prefs.ai_read = yes,
                "ai_changes_until" => s.prefs.ai_changes_until = v.parse().unwrap_or(0),
                "ai_trash_until" => s.prefs.ai_trash_until = v.parse().unwrap_or(0),
                "ai_folder" if !v.is_empty() => s.prefs.ai_folders.push(unescape(v)),
                "window" => {
                    s.window =
                        v.split_once('x').and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?))).filter(|(w, h)| {
                            // Sizes no screen has would open a window nobody can reach.
                            (400..=16_000).contains(w) && (300..=16_000).contains(h)
                        })
                }
                "safe_lock_minutes" => s.prefs.lock_minutes = v.parse().ok().filter(|n| (1..=1440).contains(n)).unwrap_or(5),
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("# {0} settings. Safe to edit while {0} is closed.\n", crate::APP_NAME);
        out += &format!("view = {}\n", if self.grid { "grid" } else { "list" });
        out += &format!("sort = {}\n", sort_key(self.sort));
        out += &format!("ascending = {}\n", self.ascending);
        out += &format!("show_hidden = {}\n", self.show_hidden);
        out += &format!("show_details = {}\n", self.show_info);
        out += &format!("show_sidebar = {}\n", self.show_side);
        out += &format!("sidebar_width = {}\n", self.side_width);
        let folded: Vec<&str> = SECTIONS.iter().enumerate().filter(|(i, _)| self.folded & (1 << i) != 0).map(|(_, n)| *n).collect();
        out += &format!("sidebar_folded = {}\n", folded.join(" "));
        out += &format!("check_updates = {}\n", self.check_updates);
        out += &format!("last_update_check = {}\n", self.last_check);
        let p = &self.prefs;
        out += &format!(
            "theme = {}\n",
            match p.look {
                Look::System => "system",
                Look::Light => "light",
                Look::Dark => "dark",
            }
        );
        out += &format!("palette = {}\n", p.palette.key());
        out += &format!("text_size = {}\n", ["small", "normal", "large"][p.text_size.min(2) as usize]);
        out += &format!("animations = {}\n", p.animations);
        out += &format!("start_in = {}\n", if p.start_last { "last" } else { "home" });
        out += &format!("thumbnails = {}\n", p.thumbnails);
        out += &format!("large_file_mb = {}\n", p.large_mb);
        out += &format!("old_download_days = {}\n", p.download_days);
        out += &format!("old_screenshot_days = {}\n", p.shot_days);
        out += &format!("empty_folder_days = {}\n", p.empty_days);
        out += &format!("safe_lock_minutes = {}\n", p.lock_minutes);
        out += &format!("player = {}\n", p.player);
        out += &format!("resume_videos = {}\n", p.resume);
        out += &format!("read_ahead = {}\n", p.read_ahead);
        out += &format!("posters = {}\n", p.posters);
        out += &format!("high_quality = {}\n", p.high_quality);
        out += &format!("local_films = {}\n", p.local_films);
        out += &format!("photos = {}\n", p.photos);
        out += &format!("ai_access = {}\n", p.mcp);
        out += &format!("ai_reads_files = {}\n", p.ai_read);
        out += &format!("ai_changes_until = {}\n", p.ai_changes_until);
        out += &format!("ai_trash_until = {}\n", p.ai_trash_until);
        for f in &p.ai_folders {
            out += &format!("ai_folder = {}\n", escape(f));
        }
        if let Some((w, h)) = self.window {
            out += &format!("window = {w}x{h}\n");
        }
        if let Some(f) = &self.last_folder {
            out += &format!("last_folder = {}\n", escape(f));
        }
        for f in &self.favorites {
            out += &format!("favorite = {}\n", escape(f));
        }
        out
    }

    /// Where the file is, to open it from Settings.
    pub fn path() -> Option<PathBuf> {
        file()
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
    Some(dir.join(crate::SETTINGS_FILE))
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
            show_side: false,
            side_width: 150,
            folded: 0b1010,
            favorites: vec![PathBuf::from("/home/a/Work = stuff"), PathBuf::from("/media/x"), PathBuf::from(" /odd\nname 100% ছবি ")],
            check_updates: false,
            last_check: 1_798_070_700,
            last_folder: Some(PathBuf::from("/home/a/My Work")),
            window: Some((1400, 900)),
            prefs: Prefs {
                look: Look::Dark,
                palette: Palette::Ubuntu,
                text_size: 2,
                animations: false,
                start_last: true,
                thumbnails: false,
                large_mb: 500,
                download_days: 30,
                shot_days: 7,
                empty_days: 365,
                lock_minutes: 15,
                player: true,
                resume: false,
                local_films: true,
                posters: false,
                high_quality: true,
                read_ahead: false,
                photos: true,
                mcp: true,
                ai_read: true,
                ai_changes_until: 1_798_070_700,
                ai_trash_until: 5,
                ai_folders: vec![PathBuf::from("/media/Work = 1")],
            },
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
        let odd = Settings::parse("nonsense\nsort = sideways\n# view = list\nfavorite =\n");
        assert_eq!(odd, Settings::default());
    }

    #[test]
    fn palettes_parse_with_blue_as_the_fallback() {
        assert_eq!(Settings::default().prefs.palette, Palette::Blue);
        for palette in Palette::ALL {
            let text = format!("palette = {}\n", palette.key());
            assert_eq!(Settings::parse(&text).prefs.palette, palette);
            assert_eq!(Palette::parse(&palette.key().to_uppercase()), palette);
        }
        assert_eq!(Settings::parse("palette = chartreuse\n").prefs.palette, Palette::Blue);
    }
}
