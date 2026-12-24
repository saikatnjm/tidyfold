//! One walk over the home folder, made in the background, that feeds both the category views
//! (Images, Videos…) and the Clean suggestions. Kept in memory only: nothing is written to disk.
use crate::kinds::{self, Kind};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Debug)]
pub struct FileRec {
    pub path: PathBuf,
    pub size: u64,
    pub modified: i64,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Index {
    pub files: Vec<FileRec>,
    /// Folders with nothing at all inside (not even hidden files), below the top level of each
    /// root: Desktop, Documents and the like are never suggested, even when empty.
    pub empty_dirs: Vec<FileRec>,
    /// Folders inside a project or an app's data (see MARKERS): Clean never ticks or suggests
    /// their duplicates, which may be parts the project needs.
    pub projects: std::collections::HashSet<PathBuf>,
    /// Folders we can't remove files from (another user's, read-only): Clean skips them all.
    pub locked: std::collections::HashSet<PathBuf>,
}

impl Index {
    /// Can this file be moved to the Trash at all?
    pub fn removable(&self, f: &FileRec) -> bool {
        f.path.parent().is_none_or(|d| !self.locked.contains(d))
    }

    /// Removable, and not part of a project or an app's data.
    pub fn loose(&self, f: &FileRec) -> bool {
        self.removable(f) && f.path.parent().is_none_or(|d| !self.projects.contains(d))
    }
}

/// Can we add and remove files in `dir`? (Removing a file needs write access to its folder.)
#[cfg(unix)]
fn writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn access(path: *const std::os::raw::c_char, mode: std::os::raw::c_int) -> std::os::raw::c_int;
    }
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // W_OK | X_OK
    unsafe { access(c.as_ptr(), 2 | 1) == 0 }
}

/// Windows decides per file; a read-only folder is rare there, so trust the Trash to report it.
#[cfg(not(unix))]
fn writable(_dir: &Path) -> bool {
    true
}

/// Folders never worth walking: caches, build output, version control, app sandboxes.
const SKIP: &[&str] =
    &["node_modules", "target", "__pycache__", "venv", ".venv", "snap", "AppData", "Library", "$RECYCLE.BIN", "System Volume Information"];

/// A folder holding one of these is a project or an app's data (a code repo, a Python env, a
/// website, a database, a browser profile): its empty folders are part of how it works, so
/// none inside it is ever suggested.
const MARKERS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".project",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "setup.py",
    "requirements.txt",
    "manage.py",
    "pyvenv.cfg",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "CMakeLists.txt",
    "Makefile",
    "Gemfile",
    "composer.json",
    "Dockerfile",
    "docker-compose.yml",
    "compose.yml",
    "compose.yaml",
    "wp-config.php",
    "PG_VERSION",
    "prefs.js",
    "compatibility.ini",
];

/// Empty folders this many to a parent are a layout (cache shards, mount points), not clutter.
const LAYOUT: usize = 6;

/// Folders a Mac shows as one file: photo and film libraries, apps, projects. Taking a "copy" out
/// of one would break it, so nothing looks inside.
const PACKAGES: &[&str] = &[
    "photoslibrary",
    "photolibrary",
    "aplibrary",
    "musiclibrary",
    "tvlibrary",
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
    "app",
    "bundle",
    "framework",
    "xcodeproj",
    "xcworkspace",
    "sparsebundle",
    "backupbundle",
    "rtfd",
    "pages",
    "numbers",
    "key",
    "lrdata",
    "lrlibrary",
    "pvm",
    "utm",
    "vmwarevm",
];

fn skip_dir(name: &str) -> bool {
    let package = name.rsplit_once('.').is_some_and(|(_, ext)| PACKAGES.iter().any(|p| ext.eq_ignore_ascii_case(p)));
    name.starts_with('.') || package || SKIP.contains(&name)
}

/// Kept only in the cloud (OneDrive, iCloud Drive): reading it would download it, so Clean never
/// compares it. It takes no space here anyway.
fn cloud_only(path: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(path) else { return false };
    #[cfg(windows)]
    {
        // FILE_ATTRIBUTE_OFFLINE, RECALL_ON_OPEN and RECALL_ON_DATA_ACCESS
        std::os::windows::fs::MetadataExt::file_attributes(&m) & (0x1000 | 0x4_0000 | 0x40_0000) != 0
    }
    #[cfg(target_os = "macos")]
    {
        // SF_DATALESS
        std::os::macos::fs::MetadataExt::st_flags(&m) & 0x4000_0000 != 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = m;
        false
    }
}

/// Walks `roots`, counting files into `seen` so the UI can show progress. Stops early when `stop` is set.
pub fn build(roots: &[PathBuf], seen: &AtomicU64, stop: &AtomicBool) -> Index {
    let mut files = Vec::new();
    let mut empty_dirs = Vec::new();
    let (mut projects, mut locked) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    // Each folder carries whether it sits inside a project or app (see MARKERS).
    let mut stack: Vec<(PathBuf, bool)> = roots.iter().map(|r| (r.clone(), false)).collect();
    while let Some((dir, inside)) = stack.pop() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let entries: Vec<_> = read.flatten().collect();
        let any = !entries.is_empty();
        // A marker right in a root (a stray ~/package.json, a dotfiles ~/.git) doesn't make the
        // whole home folder a project.
        let is_root = roots.contains(&dir);
        let inside = inside || (!is_root && entries.iter().any(|e| MARKERS.iter().any(|m| e.file_name() == **m)));
        if inside {
            projects.insert(dir.clone());
        }
        if !writable(&dir) {
            locked.insert(dir.clone());
        }
        for e in entries {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name();
            let name = name.to_string_lossy();
            if ft.is_dir() {
                if !skip_dir(&name) {
                    stack.push((e.path(), inside));
                }
            } else if ft.is_file() && !name.starts_with('.') {
                let Ok(m) = e.metadata() else { continue };
                // Joining a name to its folder reserves up to twice the room: give it back.
                let mut path = e.path();
                path.shrink_to_fit();
                files.push(FileRec {
                    kind: kinds::of_sized(&path, m.len()),
                    size: m.len(),
                    modified: m.modified().map(crate::time::unix).unwrap_or(0),
                    path,
                });
                seen.fetch_add(1, Ordering::Relaxed);
            }
        }
        let top = roots.iter().any(|r| dir == *r || dir.parent() == Some(r.as_path()));
        // An empty folder goes only if its own folder lets us remove it.
        let parent_ok = dir.parent().is_some_and(writable);
        if !any && !top && !inside && parent_ok {
            if let Ok(m) = std::fs::symlink_metadata(&dir) {
                let modified = m.modified().map(crate::time::unix).unwrap_or(0);
                empty_dirs.push(FileRec { path: dir, size: 0, modified, kind: Kind::Folder });
            }
        }
    }
    let mut per_parent: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    for d in &empty_dirs {
        *per_parent.entry(d.path.parent().unwrap_or(&d.path).to_path_buf()).or_default() += 1;
    }
    empty_dirs.retain(|d| per_parent.get(d.path.parent().unwrap_or(&d.path)).is_some_and(|&n| n < LAYOUT));
    files.shrink_to_fit();
    Index { files, empty_dirs, projects, locked }
}

impl Index {
    /// Every file of one kind, newest first.
    #[cfg(test)]
    pub fn of_kind(&self, kind: Kind) -> Vec<&FileRec> {
        let mut v: Vec<_> = self.files.iter().filter(|f| f.kind == kind).collect();
        v.sort_by_key(|f| std::cmp::Reverse(f.modified));
        v
    }

    /// Files bigger than `min`, biggest first.
    pub fn large(&self, min: u64) -> Vec<&FileRec> {
        let mut v: Vec<_> = self.files.iter().filter(|f| f.size >= min).collect();
        v.sort_by_key(|f| std::cmp::Reverse(f.size));
        v
    }

    /// Files under `dir` not touched for `days` days, oldest first.
    pub fn old_in(&self, dir: &Path, days: i64, now: i64) -> Vec<&FileRec> {
        let cutoff = now - days * 86_400;
        let mut v: Vec<_> = self.files.iter().filter(|f| f.path.starts_with(dir) && f.modified < cutoff).collect();
        v.sort_by_key(|f| f.modified);
        v
    }

    /// Screenshots older than `days` days, oldest first.
    pub fn old_screenshots(&self, days: i64, now: i64) -> Vec<&FileRec> {
        let cutoff = now - days * 86_400;
        let mut v: Vec<_> = self.files.iter().filter(|f| f.modified < cutoff && kinds::is_screenshot(&f.path)).collect();
        v.sort_by_key(|f| f.modified);
        v
    }

    /// Sets of identical files (at least `min` bytes each). Size first, then a quick hash of the
    /// start and end, then a full hash, and finally a byte-for-byte check: a set is only ever
    /// files that really are the same. Within a set the oldest file comes first: that's the one to keep.
    pub fn duplicates(&self, min: u64, stop: &AtomicBool) -> Vec<Vec<&FileRec>> {
        let mut by_size: HashMap<u64, Vec<&FileRec>> = HashMap::new();
        for f in self.files.iter().filter(|f| f.size >= min.max(1)) {
            by_size.entry(f.size).or_default().push(f);
        }
        let mut sets = Vec::new();
        for group in by_size.into_values().filter(|g| g.len() > 1) {
            let group: Vec<&FileRec> = one_per_inode(group).into_iter().filter(|f| !cloud_only(&f.path)).collect();
            if group.len() < 2 {
                continue;
            }
            for quick in split_by(group, |f| sample_hash(&f.path, f.size)) {
                for full in split_by(quick, |f| full_hash(&f.path)) {
                    if stop.load(Ordering::Relaxed) {
                        return sets;
                    }
                    sets.extend(confirm(full));
                }
            }
        }
        for s in &mut sets {
            s.sort_by_cached_key(|f| original_rank(f));
        }
        sets.sort_by_key(|s| std::cmp::Reverse(s[0].size * (s.len() as u64 - 1)));
        sets
    }
}

/// Orders the copies in a set so the likely original comes first, the way people would guess:
/// a name that doesn't look like a copy ("photo copy.jpg", "photo (1).jpg"), then a file kept
/// somewhere deliberate (Pictures, Documents) over one in Downloads, Desktop or a backup or
/// temp folder, then the oldest, then the shorter path.
pub fn original_rank(f: &FileRec) -> (bool, bool, i64, usize, std::path::PathBuf) {
    (looks_like_copy(&f.path), in_passing_place(&f.path), f.modified, f.path.as_os_str().len(), f.path.clone())
}

pub fn looks_like_copy(path: &Path) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    // "(1)" to "(99)": what browsers and file managers add. "(2024)" is a year, not a copy.
    let numbered = stem
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once('('))
        .is_some_and(|(_, n)| (1..=2).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()));
    numbered
        || stem.starts_with("copy of ")
        || [" - copy", "_copy", "-copy", " copy"].iter().any(|t| stem.ends_with(t) && stem.len() > t.len())
        || stem.contains(" copy ")
}

pub fn in_passing_place(path: &Path) -> bool {
    path.parent().into_iter().flat_map(|p| p.components()).any(|c| {
        let c = c.as_os_str().to_string_lossy().to_lowercase();
        matches!(c.as_str(), "downloads" | "desktop" | "tmp" | "temp" | ".cache" | "cache" | "trash" | "backup" | "backups")
    })
}

/// Hard links are one file under two names: trashing one frees nothing, so only one name
/// of each counts.
fn one_per_inode(files: Vec<&FileRec>) -> Vec<&FileRec> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut seen = std::collections::HashSet::new();
        files
            .into_iter()
            .filter(|f| match std::fs::symlink_metadata(&f.path) {
                Ok(m) => seen.insert((m.dev(), m.ino())),
                Err(_) => false,
            })
            .collect()
    }
    #[cfg(not(unix))]
    files
}

/// Groups by `key`, dropping files it can't read and groups of one.
fn split_by(files: Vec<&FileRec>, key: impl Fn(&FileRec) -> Option<u64>) -> Vec<Vec<&FileRec>> {
    let mut m: HashMap<u64, Vec<&FileRec>> = HashMap::new();
    for f in files {
        if let Some(k) = key(f) {
            m.entry(k).or_default().push(f);
        }
    }
    m.into_values().filter(|g| g.len() > 1).collect()
}

/// Splits a group into sets whose contents really are byte-for-byte equal.
fn confirm(mut files: Vec<&FileRec>) -> Vec<Vec<&FileRec>> {
    let mut sets = Vec::new();
    while let Some(first) = files.pop() {
        let (same, rest): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| same_bytes(&first.path, &f.path));
        files = rest;
        if !same.is_empty() {
            let mut set = vec![first];
            set.extend(same);
            sets.push(set);
        }
    }
    sets
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (File::open(a), File::open(b)) else {
        return false;
    };
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let na = read_full(&mut fa, &mut ba);
        let nb = read_full(&mut fb, &mut bb);
        match (na, nb) {
            (Ok(0), Ok(0)) => return true,
            (Ok(x), Ok(y)) if x == y && ba[..x] == bb[..y] => {}
            _ => return false,
        }
    }
}

fn read_full(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// FNV-1a over 64-bit words: plain, dependency-free, plenty for grouping (sets are confirmed byte by byte).
#[derive(Clone, Copy)]
struct Hasher(u64);

impl Hasher {
    fn new() -> Self {
        Hasher(0xcbf2_9ce4_8422_2325)
    }
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.0 = (self.0 ^ u64::from_le_bytes(*w)).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(29);
        }
        for &b in rest {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

const SAMPLE: usize = 16 * 1024;

/// A hash of the first and last 16 KB: most different files of the same size differ there.
fn sample_hash(path: &Path, size: u64) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let mut buf = vec![0u8; SAMPLE];
    let mut h = Hasher::new();
    let n = read_full(&mut f, &mut buf).ok()?;
    h.write(&buf[..n]);
    if size > (SAMPLE * 2) as u64 {
        f.seek(SeekFrom::End(-(SAMPLE as i64))).ok()?;
        let n = read_full(&mut f, &mut buf).ok()?;
        h.write(&buf[..n]);
    }
    Some(h.0)
}

fn full_hash(path: &Path) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut h = Hasher::new();
    loop {
        let n = read_full(&mut f, &mut buf).ok()?;
        if n == 0 {
            return Some(h.0);
        }
        h.write(&buf[..n]);
    }
}

/// Where to look by default: the home folder (the walk skips hidden folders, caches and app data).
pub fn default_roots() -> Vec<PathBuf> {
    vec![crate::places::home()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;
    use std::fs;

    fn index_of(d: &Path) -> Index {
        build(&[d.to_path_buf()], &AtomicU64::new(0), &AtomicBool::new(false))
    }

    #[test]
    fn walks_and_skips_hidden_and_junk_folders() {
        let d = scratch("walk");
        fs::create_dir_all(d.join("Pictures/trip")).unwrap();
        fs::create_dir_all(d.join(".cache")).unwrap();
        fs::create_dir_all(d.join("code/node_modules")).unwrap();
        fs::write(d.join("Pictures/trip/a.jpg"), "a").unwrap();
        fs::write(d.join(".cache/b.jpg"), "b").unwrap();
        fs::write(d.join("code/node_modules/c.jpg"), "c").unwrap();
        fs::write(d.join(".hidden.jpg"), "d").unwrap();
        // A Mac's photo library is one thing: its insides are never offered as copies.
        fs::create_dir_all(d.join("Photos Library.photoslibrary/originals/0")).unwrap();
        fs::write(d.join("Photos Library.photoslibrary/originals/0/a.jpg"), "a").unwrap();
        fs::write(d.join("song.mp3"), "e").unwrap();
        let idx = index_of(&d);
        assert_eq!(idx.files.len(), 2);
        assert_eq!(idx.of_kind(Kind::Image).len(), 1);
        assert_eq!(idx.of_kind(Kind::Audio)[0].path, d.join("song.mp3"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn finds_true_duplicates_only() {
        let d = scratch("dupes");
        let big: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let mut almost = big.clone();
        almost[50_000] ^= 1; // same size, same start and end: only the full check tells them apart
        fs::write(d.join("a.bin"), &big).unwrap();
        fs::create_dir(d.join("sub")).unwrap();
        fs::write(d.join("sub/a copy.bin"), &big).unwrap();
        fs::write(d.join("b.bin"), &almost).unwrap();
        fs::write(d.join("x.txt"), "same").unwrap();
        fs::write(d.join("y.txt"), "same").unwrap();
        fs::write(d.join("empty1"), "").unwrap();
        fs::write(d.join("empty2"), "").unwrap();
        let idx = index_of(&d);
        let sets = idx.duplicates(1, &AtomicBool::new(false));
        assert_eq!(sets.len(), 2, "{sets:?}");
        assert_eq!(sets[0].len(), 2);
        assert!(sets[0].iter().all(|f| f.path.ends_with("a.bin") || f.path.ends_with("a copy.bin")));
        assert_eq!(sets[1][0].size, 4);
        assert!(idx.duplicates(10, &AtomicBool::new(false)).len() == 1, "min size filters small files");
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn finds_only_truly_empty_folders_below_the_top() {
        let d = scratch("empties");
        for sub in [
            "Top",
            "Work/old",
            "Work/notes",
            "Work/keep",
            "Code/app/src/static",
            "Shards/a",
            "Shards/b",
            "Shards/c",
            "Shards/d",
            "Shards/e",
            "Shards/f",
        ] {
            fs::create_dir_all(d.join(sub)).unwrap();
        }
        fs::write(d.join("Work/notes/a.txt"), b"x").unwrap();
        fs::write(d.join("Work/keep/.hidden"), b"x").unwrap();
        fs::write(d.join("Code/app/Cargo.toml"), b"x").unwrap();
        let idx = index_of(&d);
        let names: Vec<_> = idx.empty_dirs.iter().map(|f| f.path.strip_prefix(&d).unwrap().to_path_buf()).collect();
        // Top is a top-level folder (like Desktop); keep has a hidden file; notes has a file;
        // static belongs to a project; the shards are a layout
        assert_eq!(names, vec![PathBuf::from("Work/old")]);
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_are_not_duplicates() {
        let d = scratch("hardlink");
        fs::write(d.join("a.bin"), vec![7u8; 4096]).unwrap();
        fs::hard_link(d.join("a.bin"), d.join("b.bin")).unwrap();
        assert!(index_of(&d).duplicates(1, &AtomicBool::new(false)).is_empty());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn guesses_the_original() {
        let f = |p: &str, m: i64| FileRec { path: std::path::PathBuf::from(p), size: 1, modified: m, kind: crate::kinds::Kind::Image };
        let mut set = [f("/h/Downloads/beach.jpg", 1), f("/h/Pictures/beach (1).jpg", 0), f("/h/Pictures/beach.jpg", 5)];
        set.sort_by_cached_key(original_rank);
        assert_eq!(set[0].path, std::path::PathBuf::from("/h/Pictures/beach.jpg"), "a plain name in Pictures beats an older copy");
        assert!(looks_like_copy(Path::new("a - Copy.txt")) && looks_like_copy(Path::new("Copy of a.txt")));
        assert!(!looks_like_copy(Path::new("copy.txt")) && !looks_like_copy(Path::new("report (draft).pdf")));
        assert!(!looks_like_copy(Path::new("photocopy.pdf")) && !looks_like_copy(Path::new("Report (2024).pdf")));
    }

    #[test]
    fn large_and_old() {
        let d = scratch("old");
        fs::create_dir(d.join("Downloads")).unwrap();
        fs::write(d.join("Downloads/old.zip"), vec![0u8; 300]).unwrap();
        fs::write(d.join("Screenshot 1.png"), "x").unwrap();
        fs::write(d.join("small.txt"), "x").unwrap();
        let mut idx = index_of(&d);
        let now = crate::time::now();
        assert!(idx.old_in(&d.join("Downloads"), 90, now).is_empty(), "fresh files aren't old");
        for f in &mut idx.files {
            f.modified = now - 200 * 86_400;
        }
        assert_eq!(idx.old_in(&d.join("Downloads"), 90, now).len(), 1);
        assert_eq!(idx.old_screenshots(30, now).len(), 1);
        assert_eq!(idx.large(100).len(), 1);
        fs::remove_dir_all(d).unwrap();
    }
}
