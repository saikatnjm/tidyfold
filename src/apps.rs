//! Installed apps, biggest first, so people can see what's taking space and remove what they
//! don't use. Read straight from what each system already keeps, no extra crate:
//! - Linux: the menu's `.desktop` entries; sizes from dpkg's records, Flatpak's app folders
//!   and Snap's package files.
//! - macOS: the `.app` bundles in /Applications and ~/Applications.
//! - Windows: the "Apps & features" list in the registry (through `reg query`).
use std::path::PathBuf;

// Each system builds only its own kinds.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A system package (dpkg/apt), by package name.
    Package(String),
    Flatpak {
        id: String,
        user: bool,
    },
    Snap(String),
    /// A macOS bundle, moved to the Trash to uninstall.
    Bundle,
    /// A Windows program, removed through Settings.
    Windows,
    Other,
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::Package(_) => "System package",
            Source::Flatpak { .. } => "Flatpak",
            Source::Snap(_) => "Snap",
            Source::Bundle => "App",
            Source::Windows => "Program",
            Source::Other => "App",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub name: String,
    /// The `.desktop` file, `.app` bundle or install folder.
    pub path: PathBuf,
    pub icon: Option<PathBuf>,
    /// Bytes on disk, when the system says.
    pub size: Option<u64>,
    pub source: Source,
    /// File types it says it opens (Linux), for "Open with".
    pub mimes: Vec<String>,
    /// Another app from the same package comes earlier in the list and already counts its
    /// size, so totals skip this one.
    pub shared: bool,
    /// The other apps that uninstalling this one removes too.
    pub also: Vec<String>,
}

impl AppInfo {
    /// The command that removes it, for systems where that needs the person's password.
    pub fn uninstall_command(&self) -> Option<String> {
        match &self.source {
            Source::Package(p) => Some(format!("sudo apt remove {p}")),
            Source::Flatpak { id, user } => Some(format!("flatpak uninstall {}{id}", if *user { "--user " } else { "" })),
            Source::Snap(n) => Some(format!("sudo snap remove {n}")),
            _ => None,
        }
    }
}

/// Every app in the menu, biggest first. Slow-ish (reads package records): call it off the
/// window's thread.
pub fn list() -> Vec<AppInfo> {
    let mut apps = imp::list();
    apps.sort_by(|a, b| b.size.unwrap_or(0).cmp(&a.size.unwrap_or(0)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    link_shared(&mut apps);
    apps
}

/// One package can bring several apps: count its size once, and say what else goes with it.
fn link_shared(apps: &mut [AppInfo]) {
    let owned = |s: &Source| matches!(s, Source::Package(_) | Source::Flatpak { .. } | Source::Snap(_));
    for i in 0..apps.len() {
        if !owned(&apps[i].source) {
            continue;
        }
        let (before, rest) = apps.split_at(i);
        let source = &rest[0].source;
        let shared = before.iter().any(|a| a.source == *source);
        let also = apps.iter().enumerate().filter(|(j, a)| *j != i && a.source == *source).map(|(_, a)| a.name.clone()).collect();
        apps[i].shared = shared;
        apps[i].also = also;
    }
    // Parts of the desktop itself are never offered for removal: taking one out can take the
    // whole desktop with it.
    for a in apps {
        if matches!(&a.source, Source::Package(p) if part_of_desktop(p)) {
            a.source = Source::Other;
            a.also.clear();
        }
    }
}

fn part_of_desktop(package: &str) -> bool {
    const PARTS: &[&str] = &[
        // Ubuntu and GNOME
        "ubuntu-desktop",
        "ubuntu-desktop-minimal",
        "ubuntu-session",
        "ubuntu-settings",
        "gdm3",
        "gnome-shell",
        "gnome-session",
        "gnome-session-bin",
        "gnome-settings-daemon",
        "gnome-control-center",
        "gnome-menus",
        "gnome-terminal",
        "nautilus",
        "software-properties-common",
        "software-properties-gtk",
        "software-properties-qt",
        "update-manager",
        "update-notifier",
        "ubuntu-drivers-common",
        "ubuntu-release-upgrader-gtk",
        "ubuntu-release-upgrader-qt",
        "language-selector-common",
        "language-selector-gnome",
        "snapd",
        "xorg",
        "yelp",
        "zenity",
        // KDE
        "sddm",
        "systemsettings",
        "dolphin",
        "konsole",
        "kde-cli-tools",
        "khelpcenter",
        "kinfocenter",
        "kmenuedit",
        "kwin-x11",
        "kwin-wayland",
        "powerdevil",
        // Xfce, Cinnamon, MATE
        "lightdm",
        "xfce4-panel",
        "xfce4-session",
        "xfce4-settings",
        "xfce4-terminal",
        "xfdesktop4",
        "xfwm4",
        "thunar",
        "cinnamon",
        "nemo",
        "mate-panel",
        "caja",
    ];
    PARTS.contains(&package) || package.starts_with("plasma-")
}

/// The apps that say they open `file`, best guess first. Linux asks `xdg-mime` for the file's
/// type; a Mac offers every app (it sorts it out itself); Windows uses its own chooser instead.
pub fn openers<'a>(apps: &'a [AppInfo], file: &std::path::Path) -> Vec<&'a AppInfo> {
    if cfg!(target_os = "macos") {
        let mut v: Vec<&AppInfo> = apps.iter().collect();
        v.sort_by_key(|a| a.name.to_lowercase());
        return v;
    }
    let Some(mime) = std::process::Command::new("xdg-mime")
        .args(["query", "filetype"])
        .arg(file)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|m| !m.is_empty())
    else {
        return Vec::new();
    };
    // Exact type first, then apps for the whole family (`image/*`), then plain-text editors for code.
    let family = mime.split('/').next().unwrap_or_default().to_string() + "/*";
    let text = mime.starts_with("text/") || mime.contains("script") || mime.contains("json") || mime.contains("xml");
    let rank = |a: &AppInfo| {
        if a.mimes.contains(&mime) {
            Some(0)
        } else if a.mimes.contains(&family) {
            Some(1)
        } else if text && a.mimes.iter().any(|m| m == "text/plain") {
            Some(2)
        } else {
            None
        }
    };
    let mut v: Vec<(u8, &AppInfo)> = apps.iter().filter_map(|a| rank(a).map(|r| (r, a))).collect();
    v.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.name.to_lowercase().cmp(&y.1.name.to_lowercase())));
    v.into_iter().map(|(_, a)| a).collect()
}

/// Opens `file` in `app`.
pub fn open_with(app: &AppInfo, file: &std::path::Path) -> Result<(), String> {
    use std::process::Command;
    let r = if cfg!(target_os = "macos") {
        Command::new("open").arg("-a").arg(&app.path).arg(file).spawn()
    } else {
        Command::new("gio").arg("launch").arg(&app.path).arg(file).spawn()
    };
    r.map(|_| ()).map_err(|_| format!("Couldn't open it with {}", app.name))
}

/// Windows' own "How do you want to open this file?" chooser.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_chooser(file: &std::path::Path) {
    let _ = std::process::Command::new("rundll32.exe").arg("shell32.dll,OpenAs_RunDLL").arg(file).spawn();
}

/// Starts an app.
pub fn launch(app: &AppInfo) -> Result<(), String> {
    imp::launch(app)
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{AppInfo, Source};
    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn data_dirs() -> Vec<PathBuf> {
        let home = crate::places::home();
        let mut v = vec![std::env::var_os("XDG_DATA_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))];
        v.push(home.join(".local/share/flatpak/exports/share"));
        v.push(PathBuf::from("/var/lib/flatpak/exports/share"));
        v.push(PathBuf::from("/var/lib/snapd/desktop"));
        let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        v.extend(sys.split(':').map(PathBuf::from));
        let mut seen = HashSet::new();
        v.retain(|d| seen.insert(d.clone()));
        v
    }

    /// The fields of a `[Desktop Entry]` section (unlocalised).
    pub(super) fn entry(text: &str) -> HashMap<String, String> {
        let mut out = HashMap::new();
        let mut inside = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                inside = line == "[Desktop Entry]";
                continue;
            }
            if let (true, Some((k, v))) = (inside, line.split_once('=')) {
                out.entry(k.trim().to_string()).or_insert_with(|| v.trim().to_string());
            }
        }
        out
    }

    pub fn list() -> Vec<AppInfo> {
        let dirs = data_dirs();
        let (owners, sizes) = dpkg();
        let mut seen = HashSet::new();
        let mut apps = Vec::new();
        for (at, dir) in dirs.iter().enumerate() {
            let Ok(rd) = fs::read_dir(dir.join("applications")) else { continue };
            let mut files: Vec<PathBuf> =
                rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")).collect();
            files.sort();
            for path in files {
                let id = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                // The first folder holding an id wins (a user's copy hides the system one).
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else { continue };
                let e = entry(&text);
                let yes = |k: &str| e.get(k).is_some_and(|v| v == "true");
                if e.get("Type").map(String::as_str) != Some("Application") || yes("NoDisplay") || yes("Hidden") {
                    continue;
                }
                let Some(name) = e.get("Name").cloned() else { continue };
                // A user's own copy of an entry belongs to no package: ask the ones it hides.
                let (source, size) = owner(&path, &e, &owners, &sizes)
                    .or_else(|| {
                        dirs[at + 1..].iter().find_map(|d| {
                            let hidden = d.join("applications").join(&id);
                            let text = fs::read_to_string(&hidden).ok()?;
                            owner(&hidden, &entry(&text), &owners, &sizes)
                        })
                    })
                    .unwrap_or((Source::Other, None));
                let icon = e.get("Icon").and_then(|i| find_icon(i, &dirs));
                let mimes =
                    e.get("MimeType").map(|m| m.split(';').filter(|x| !x.is_empty()).map(str::to_string).collect()).unwrap_or_default();
                apps.push(AppInfo { name, path, icon, size, source, mimes, shared: false, also: Vec::new() });
            }
        }
        apps
    }

    /// Who installed this entry (Flatpak, Snap or a package) and how big it is.
    fn owner(
        path: &Path,
        e: &HashMap<String, String>,
        owners: &HashMap<PathBuf, String>,
        sizes: &HashMap<String, u64>,
    ) -> Option<(Source, Option<u64>)> {
        if let Some(id) = e.get("X-Flatpak") {
            let mine = crate::places::home().join(".local/share/flatpak/app").join(id);
            let user = mine.exists();
            let root = if user { mine } else { Path::new("/var/lib/flatpak/app").join(id) };
            Some((Source::Flatpak { id: id.clone(), user }, Some(crate::fsops::tree_size(&root).0)))
        } else if let Some(snap) = e.get("X-SnapInstanceName") {
            Some((Source::Snap(snap.clone()), snap_size(snap)))
        } else {
            let pkg = owners.get(path).or_else(|| fs::canonicalize(path).ok().and_then(|c| owners.get(&c)))?;
            Some((Source::Package(pkg.clone()), sizes.get(pkg).copied()))
        }
    }

    /// Which package owns each file (only `.desktop` files are kept), and each package's
    /// installed size in bytes, from dpkg's own records.
    fn dpkg() -> (HashMap<PathBuf, String>, HashMap<String, u64>) {
        let mut owners = HashMap::new();
        if let Ok(rd) = fs::read_dir("/var/lib/dpkg/info") {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_none_or(|x| x != "list") {
                    continue;
                }
                let pkg = p.file_stem().unwrap_or_default().to_string_lossy();
                let pkg = pkg.split(':').next().unwrap_or_default().to_string();
                let Ok(text) = fs::read_to_string(&p) else { continue };
                for line in text.lines().filter(|l| l.ends_with(".desktop")) {
                    owners.insert(PathBuf::from(line), pkg.clone());
                }
            }
        }
        (owners, dpkg_sizes(&fs::read_to_string("/var/lib/dpkg/status").unwrap_or_default()))
    }

    pub(super) fn dpkg_sizes(status: &str) -> HashMap<String, u64> {
        let mut sizes = HashMap::new();
        for block in status.split("\n\n") {
            let mut name = None;
            let mut kib = None;
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("Package: ") {
                    name = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("Installed-Size: ") {
                    kib = v.trim().parse::<u64>().ok();
                }
            }
            if let (Some(n), Some(k)) = (name, kib) {
                sizes.insert(n, k * 1024);
            }
        }
        sizes
    }

    /// A snap's size is its package file (the newest revision kept).
    fn snap_size(name: &str) -> Option<u64> {
        let prefix = format!("{name}_");
        fs::read_dir("/var/lib/snapd/snaps")
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().strip_prefix(&prefix).is_some_and(|r| r.ends_with(".snap") && !r.contains('_')))
            .filter_map(|e| e.metadata().ok())
            .max_by_key(|m| m.modified().ok())
            .map(|m| m.len())
    }

    /// Looks an icon name up the way menus do, in the shared "hicolor" theme and pixmaps,
    /// preferring a PNG near 128 px (which Tidyfold can draw straight away).
    fn find_icon(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
        let p = Path::new(name);
        if p.is_absolute() {
            return p.exists().then(|| p.to_path_buf());
        }
        if name.contains('/') {
            return None;
        }
        let mut roots: Vec<PathBuf> = vec![crate::places::home().join(".icons")];
        roots.extend(dirs.iter().map(|d| d.join("icons")));
        for size in ["128x128", "256x256", "96x96", "64x64", "48x48", "512x512", "scalable"] {
            for root in &roots {
                for ext in ["png", "svg"] {
                    let f = root.join("hicolor").join(size).join("apps").join(format!("{name}.{ext}"));
                    if f.exists() {
                        return Some(f);
                    }
                }
            }
        }
        ["png", "svg", "xpm"].iter().map(|e| PathBuf::from(format!("/usr/share/pixmaps/{name}.{e}"))).find(|f| f.exists())
    }

    pub fn launch(app: &AppInfo) -> Result<(), String> {
        use std::process::Command;
        // gio and gtk-launch read the entry themselves, with its working folder and settings.
        if Command::new("gio").arg("launch").arg(&app.path).spawn().is_ok() {
            return Ok(());
        }
        let id = app.path.file_stem().unwrap_or_default();
        Command::new("gtk-launch").arg(id).spawn().map(|_| ()).map_err(|_| "Couldn't start the app".to_string())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{AppInfo, Source};
    use std::path::PathBuf;

    pub fn list() -> Vec<AppInfo> {
        let mut apps = Vec::new();
        for dir in [PathBuf::from("/Applications"), crate::places::home().join("Applications")] {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = e.path();
                if path.extension().is_some_and(|x| x == "app") {
                    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let size = Some(crate::fsops::tree_size(&path).0);
                    let icon = icon(&path);
                    let (source, mimes, also) = (Source::Bundle, Vec::new(), Vec::new());
                    apps.push(AppInfo { name, icon, path, size, source, mimes, shared: false, also });
                }
            }
        }
        apps
    }

    /// The bundle's own icon as a PNG. Tidyfold can't draw .icns, so macOS' `sips` converts it
    /// once into the cache folder.
    fn icon(app: &std::path::Path) -> Option<PathBuf> {
        use std::hash::{Hash, Hasher};
        let resources = app.join("Contents/Resources");
        // A binary Info.plist reads as no name: take the first .icns then.
        let named = std::fs::read_to_string(app.join("Contents/Info.plist")).ok().and_then(|t| super::plist_icon(&t));
        let icns = named.map(|n| resources.join(n)).filter(|p| p.is_file()).or_else(|| {
            let mut all: Vec<PathBuf> = std::fs::read_dir(&resources).ok()?.flatten().map(|e| e.path()).collect();
            all.sort();
            all.into_iter().find(|p| p.extension().is_some_and(|x| x == "icns"))
        })?;
        let cache = crate::places::home().join("Library/Caches/tidyfold/app-icons");
        std::fs::create_dir_all(&cache).ok()?;
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        icns.hash(&mut hash);
        let png = cache.join(format!("{:016x}.png", hash.finish()));
        let changed = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        // An update brings a newer icon: convert again then.
        if png.is_file() && changed(&png) >= changed(&icns) {
            return Some(png);
        }
        let done = std::process::Command::new("sips")
            .args(["-s", "format", "png", "--resampleHeightWidthMax", "128"])
            .arg(&icns)
            .arg("--out")
            .arg(&png)
            .output()
            .is_ok_and(|o| o.status.success());
        done.then_some(png)
    }

    pub fn launch(app: &AppInfo) -> Result<(), String> {
        std::process::Command::new("open").arg(&app.path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
mod imp {
    use super::AppInfo;

    pub fn list() -> Vec<AppInfo> {
        let mut apps = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for key in [
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall",
        ] {
            use std::os::windows::process::CommandExt;
            // `reg` writes in the console's code page: switch it to UTF-8 first, or names with
            // é, ® or other scripts come out as �.
            let Ok(out) = std::process::Command::new("cmd")
                .raw_arg(format!("/d /c chcp 65001>nul & reg query \"{key}\" /s"))
                .creation_flags(0x0800_0000)
                .output()
            else {
                continue;
            };
            for app in super::parse_reg(&String::from_utf8_lossy(&out.stdout)) {
                if seen.insert(app.name.clone()) {
                    apps.push(app);
                }
            }
        }
        apps
    }

    pub fn launch(_app: &AppInfo) -> Result<(), String> {
        Err("Start it from the Start menu".into())
    }
}

/// The icon file a Mac bundle's text `Info.plist` names, with its `.icns` ending.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn plist_icon(plist: &str) -> Option<String> {
    let after = plist.split_once("<key>CFBundleIconFile</key>")?.1;
    let name = after.trim_start().strip_prefix("<string>")?.split_once("</string>")?.0.trim();
    if name.is_empty() {
        None
    } else if name.ends_with(".icns") {
        Some(name.to_string())
    } else {
        Some(format!("{name}.icns"))
    }
}

/// Reads `reg query … /s` output: one block per program, `Name  REG_TYPE  value` lines.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn parse_reg(text: &str) -> Vec<AppInfo> {
    let mut out = Vec::new();
    let mut cur: std::collections::HashMap<String, String> = Default::default();
    let mut flush = |cur: &mut std::collections::HashMap<String, String>| {
        let hidden = cur.get("SystemComponent").is_some_and(|v| v.ends_with('1')) || cur.contains_key("ParentKeyName");
        if let (Some(name), false) = (cur.get("DisplayName"), hidden) {
            let size = cur.get("EstimatedSize").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()).map(|k| k * 1024);
            let icon = cur.get("DisplayIcon").map(|i| PathBuf::from(i.split(',').next().unwrap_or(i).trim_matches('"')));
            let path = cur.get("InstallLocation").map(PathBuf::from).unwrap_or_default();
            let (source, mimes, also) = (Source::Windows, Vec::new(), Vec::new());
            out.push(AppInfo { name: name.clone(), path, icon, size, source, mimes, shared: false, also });
        }
        cur.clear();
    };
    for line in text.lines() {
        if line.starts_with("HKEY_") {
            flush(&mut cur);
            continue;
        }
        let parts: Vec<&str> = line.trim().splitn(3, "    ").collect();
        if let [k, t, v] = parts.as_slice() {
            if t.starts_with("REG_") {
                cur.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    flush(&mut cur);
    out
}

/// The tab on Windows' Settings where programs are removed.
pub fn uninstall_page() -> Option<&'static str> {
    cfg!(windows).then_some("ms-settings:appsfeatures")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_windows_program_list() {
        let text = "HKEY_LOCAL_MACHINE\\X\\Uninstall\\Foo\n    DisplayName    REG_SZ    Foo Editor\n    EstimatedSize    REG_DWORD    0x400\n\nHKEY_LOCAL_MACHINE\\X\\Uninstall\\KB1\n    DisplayName    REG_SZ    Update\n    SystemComponent    REG_DWORD    0x1\n";
        let apps = parse_reg(text);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Foo Editor");
        assert_eq!(apps[0].size, Some(1024 * 1024));
    }

    #[test]
    fn shared_packages_count_once_and_the_desktop_stays() {
        let app = |name: &str, package: &str| AppInfo {
            name: name.into(),
            path: PathBuf::new(),
            icon: None,
            size: Some(1),
            source: Source::Package(package.into()),
            mimes: Vec::new(),
            shared: false,
            also: Vec::new(),
        };
        let mut apps = [app("A", "tools"), app("B", "tools"), app("Settings", "gnome-control-center")];
        link_shared(&mut apps);
        assert!(!apps[0].shared && apps[1].shared);
        assert_eq!(apps[0].also, vec!["B"]);
        assert_eq!(apps[1].also, vec!["A"]);
        assert_eq!(apps[2].uninstall_command(), None);
    }

    #[test]
    fn reads_the_mac_icon_name() {
        let plist = "<dict>\n\t<key>CFBundleIconFile</key>\n\t<string>AppIcon</string>\n</dict>";
        assert_eq!(plist_icon(plist).as_deref(), Some("AppIcon.icns"));
        assert_eq!(plist_icon("bplist00"), None);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn reads_desktop_entries_and_package_sizes() {
        let e = imp::entry("[Desktop Entry]\nName=Files\nName[de]=Dateien\nType=Application\n[Desktop Action new]\nName=New window\n");
        assert_eq!(e.get("Name").map(String::as_str), Some("Files"));
        let s = imp::dpkg_sizes("Package: gimp\nStatus: install ok installed\nInstalled-Size: 20\n\nPackage: x\n");
        assert_eq!(s.get("gimp"), Some(&20480));
        assert!(!s.contains_key("x"));
    }
}
