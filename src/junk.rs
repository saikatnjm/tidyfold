//! Clean's junk lists: caches and old logs that apps make again by themselves, and installers of
//! apps that are already installed. Only places known to hold such files are looked at, everything
//! is shown with what it is, nothing is ticked for you, and it all goes to the Trash.
use crate::index::{FileRec, Index};
use crate::kinds::Kind;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Smaller than this isn't worth a row.
const LEAST: u64 = 5_000_000;

/// Caches people would know by name: where (under home), and what it is.
#[cfg(all(unix, not(target_os = "macos")))]
const KNOWN: &[(&str, &str)] = &[
    (".cache/thumbnails", "Small pictures of your files, made again when needed"),
    (".cache/mozilla", "Firefox's saved web pages. Close Firefox first"),
    (".cache/google-chrome", "Chrome's saved web pages. Close Chrome first"),
    (".cache/chromium", "Chromium's saved web pages. Close Chromium first"),
    (".cache/BraveSoftware", "Brave's saved web pages. Close Brave first"),
    (".cache/microsoft-edge", "Edge's saved web pages. Close Edge first"),
    (".cache/pip", "Python packages, downloaded again when needed"),
    (".cache/uv", "Python packages, downloaded again when needed"),
    (".cache/yarn", "JavaScript packages, downloaded again when needed"),
    (".cache/go-build", "Go's build leftovers, made again on the next build"),
    (".cache/huggingface", "Downloaded AI models. Big to download again"),
    (".cache/torch", "Downloaded AI models. Big to download again"),
    (".cache/ms-playwright", "Test browsers, downloaded again when needed"),
    (".npm/_cacache", "JavaScript packages, downloaded again when needed"),
    (".cargo/registry/cache", "Rust packages, downloaded again when needed"),
    (".gradle/caches", "Java build leftovers, made again on the next build"),
];
#[cfg(target_os = "macos")]
const KNOWN: &[(&str, &str)] = &[
    ("Library/Caches/Homebrew", "Homebrew's downloads, fetched again when needed"),
    ("Library/Caches/Google/Chrome", "Chrome's saved web pages. Close Chrome first"),
    ("Library/Caches/Firefox", "Firefox's saved web pages. Close Firefox first"),
    ("Library/Caches/pip", "Python packages, downloaded again when needed"),
    ("Library/Caches/Yarn", "JavaScript packages, downloaded again when needed"),
    ("Library/Developer/Xcode/DerivedData", "Xcode's build leftovers, made again on the next build"),
    ("Library/Logs", "Apps' old logs"),
    (".npm/_cacache", "JavaScript packages, downloaded again when needed"),
    (".cargo/registry/cache", "Rust packages, downloaded again when needed"),
];
#[cfg(windows)]
const KNOWN: &[(&str, &str)] = &[
    ("AppData/Local/pip/Cache", "Python packages, downloaded again when needed"),
    ("AppData/Local/npm-cache", "JavaScript packages, downloaded again when needed"),
    ("AppData/Local/CrashDumps", "Reports of apps that crashed"),
    ("AppData/Local/Google/Chrome/User Data/Default/Cache", "Chrome's saved web pages. Close Chrome first"),
    ("AppData/Local/Microsoft/Edge/User Data/Default/Cache", "Edge's saved web pages. Close Edge first"),
    (".cargo/registry/cache", "Rust packages, downloaded again when needed"),
];

/// What a scan found.
#[derive(Default)]
pub struct Found {
    /// Cache folders, biggest first.
    pub caches: Vec<FileRec>,
    /// What each cache is.
    pub what: HashMap<PathBuf, String>,
    pub installers: Vec<FileRec>,
}

/// Looks for caches and leftover installers. Reads a lot of folders, so call it off the window's thread.
pub fn find(idx: &Index, home: &Path, stop: &std::sync::atomic::AtomicBool) -> Found {
    let mut out = Found::default();
    let mut add = |path: PathBuf, what: String| {
        // A link could lead anywhere: only real folders right where they're expected.
        let Ok(m) = std::fs::symlink_metadata(&path) else { return };
        if !m.is_dir() || stop.load(std::sync::atomic::Ordering::Relaxed) || out.what.contains_key(&path) {
            return;
        }
        let (size, _) = crate::fsops::tree_size_until(&path, stop);
        if size >= LEAST {
            let modified = m.modified().map(crate::time::unix).unwrap_or(0);
            out.what.insert(path.clone(), what);
            out.caches.push(FileRec { path, size, modified, kind: Kind::Folder });
        }
    };
    for (rel, what) in KNOWN {
        add(home.join(rel), (*what).to_string());
    }
    // On Linux every app is asked to keep what it can make again in ~/.cache, one folder each.
    if cfg!(all(unix, not(target_os = "macos"))) {
        for e in std::fs::read_dir(home.join(".cache")).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with("tidyfold") {
                add(e.path(), format!("What “{name}” keeps to be faster. It should make it again"));
            }
        }
    }
    out.caches.sort_by_key(|f| std::cmp::Reverse(f.size));
    out.installers = installers(idx);
    out
}

/// Installers whose app is already here: the exact package for a .deb, or an app of the same name.
fn installers(idx: &Index) -> Vec<FileRec> {
    let files: Vec<&FileRec> = idx
        .files
        .iter()
        .filter(|f| matches!(crate::kinds::ext(&f.path).as_str(), "deb" | "rpm" | "dmg" | "exe" | "msi" | "msix" | "pkg" | "flatpakref"))
        .filter(|f| idx.loose(f))
        .collect();
    if files.is_empty() {
        return Vec::new();
    }
    let apps: Vec<String> = crate::apps::list().iter().map(|a| plain(&a.name)).filter(|n| n.len() >= 4).collect();
    let mut out: Vec<FileRec> = files.into_iter().filter(|f| installed(&f.path, &apps)).cloned().collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.size));
    out
}

/// Letters and digits only, lowercased: "Visual Studio Code" and "visual-studio-code" agree.
fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn installed(path: &Path, apps: &[String]) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if crate::kinds::ext(path) == "deb" {
        // name_version_arch.deb: dpkg keeps a list of files for each installed package.
        let name = stem.split('_').next().unwrap_or_default();
        let info = Path::new("/var/lib/dpkg/info");
        let known = |n: String| info.join(n).exists();
        if !name.is_empty() && !name.contains('/') && (known(format!("{name}.list")) || known(format!("{name}:amd64.list"))) {
            return true;
        }
    }
    // The app's whole name, then a version or nothing: "Zoom" must not claim "ZoomIt-setup".
    let words: Vec<String> = stem.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(plain).collect();
    let mut joined = String::new();
    for (i, w) in words.iter().enumerate() {
        joined += w;
        let rest = words.get(i + 1).map_or("", String::as_str);
        let ends = rest.is_empty()
            || rest.starts_with(|c: char| c.is_ascii_digit())
            || matches!(
                rest,
                "setup"
                    | "installer"
                    | "install"
                    | "desktop"
                    | "x64"
                    | "x86"
                    | "amd64"
                    | "arm64"
                    | "aarch64"
                    | "universal"
                    | "mac"
                    | "win"
                    | "linux"
                    | "stable"
                    | "latest"
            )
            || (rest.starts_with('v') && rest[1..].starts_with(|c: char| c.is_ascii_digit()));
        if ends && apps.contains(&joined) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_an_installer_by_its_apps_name() {
        let apps = vec!["zoom".to_string(), "visualstudiocode".into(), "firefox".into()];
        let is = |n: &str| installed(Path::new(n), &apps);
        assert!(is("/d/Zoom-5.17.dmg") && is("/d/Visual Studio Code.dmg") && is("/d/Firefox Setup 130.exe") && is("/d/firefox_v2.msi"));
        assert!(!is("/d/ZoomIt.exe") && !is("/d/zoom-plugin.exe") && !is("/d/setup.exe") && !is("/d/.exe"));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn finds_big_caches_only_and_says_what_they_are() {
        let d = crate::fsops::tests::scratch("junk");
        for (at, size) in [(".cache/pip", 6_000_000), (".cache/small", 10), (".cache/some-app", 7_000_000), ("Documents", 9_000_000)] {
            std::fs::create_dir_all(d.join(at)).unwrap();
            std::fs::write(d.join(at).join("data"), vec![0; size]).unwrap();
        }
        std::os::unix::fs::symlink(d.join("Documents"), d.join(".cache/link")).unwrap();
        let f = find(&Index::default(), &d, &Default::default());
        let paths: Vec<_> = f.caches.iter().map(|c| c.path.clone()).collect();
        assert_eq!(paths, vec![d.join(".cache/some-app"), d.join(".cache/pip")]);
        assert!(f.what[&d.join(".cache/pip")].contains("Python"));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
