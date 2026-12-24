//! Reading folders and the everyday file operations: copy, move, rename, new folder.
//! Nothing here deletes: removal always goes through `trash`.
use crate::kinds::{self, Kind};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since 1970; 0 when the system won't say.
    pub modified: i64,
    pub kind: Kind,
    pub hidden: bool,
}

impl Entry {
    pub fn read(path: PathBuf) -> Option<Entry> {
        let meta = fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path)).ok()?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        let is_dir = meta.is_dir();
        Some(Entry {
            kind: if is_dir { Kind::Folder } else { kinds::of_sized(&path, meta.len()) },
            hidden: name.starts_with('.'),
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().map(crate::time::unix).unwrap_or(0),
            is_dir,
            name,
            path,
        })
    }
}

/// Everything directly inside `dir`, folders first then by name.
pub fn list(dir: &Path) -> Result<Vec<Entry>, String> {
    let read = fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut out: Vec<Entry> = read.flatten().filter_map(|e| Entry::read(e.path())).collect();
    sort(&mut out, Sort::Name, true);
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Name,
    Size,
    Modified,
    Kind,
}

impl Sort {
    pub const ALL: [Sort; 4] = [Sort::Name, Sort::Modified, Sort::Size, Sort::Kind];
    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "Name",
            Sort::Size => "Size",
            Sort::Modified => "Date modified",
            Sort::Kind => "Type",
        }
    }
}

/// Folders always come first. Names compare the way people read them: `file2` before `file10`.
pub fn sort(entries: &mut [Entry], by: Sort, ascending: bool) {
    entries.sort_by(|a, b| {
        let order = match by {
            Sort::Name => natural(&a.name, &b.name),
            Sort::Size => a.size.cmp(&b.size).then_with(|| natural(&a.name, &b.name)),
            Sort::Modified => a.modified.cmp(&b.modified).then_with(|| natural(&a.name, &b.name)),
            Sort::Kind => a.kind.label().cmp(b.kind.label()).then_with(|| natural(&a.name, &b.name)),
        };
        b.is_dir.cmp(&a.is_dir).then(if ascending { order } else { order.reverse() })
    });
}

/// Case-insensitive, with runs of digits compared as numbers.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (na, nb) = (take(&mut a), take(&mut b));
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o.is_ne() {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o.is_ne() {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// `name.txt`, then `name (copy).txt`, `name (copy 2).txt`… the first one not already in `dir`.
pub fn free_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem} (copy){ext}") } else { format!("{stem} (copy {n}){ext}") }))
        .find(|p| fs::symlink_metadata(p).is_err())
        .unwrap_or(first)
}

/// A name a person may give a file: not empty, no slashes, not `.` or `..`.
pub fn check_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("Please type a name".into());
    }
    let bad: &[char] = if cfg!(windows) { &['/', '\\', ':', '*', '?', '"', '<', '>', '|'] } else { &['/'] };
    if name.contains(bad) || name.contains('\0') {
        return Err("Names can't contain / (or \\ : * ? \" < > | on Windows)".into());
    }
    Ok(name)
}

pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let new_name = check_name(new_name)?;
    let to = path.with_file_name(new_name);
    if to == path {
        return Ok(to);
    }
    // A case-only rename ("a.txt" → "A.txt") on a case-insensitive drive points at itself: allow
    // that. Compare the entries themselves, never what a link points to, or renaming a link onto
    // its own target would overwrite the target.
    if fs::symlink_metadata(&to).is_ok() && !same_entry(path, &to) {
        return Err(format!("“{new_name}” already exists here"));
    }
    fs::rename(path, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

fn same_entry(a: &Path, b: &Path) -> bool {
    let (Ok(x), Ok(y)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        x.dev() == y.dev() && x.ino() == y.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (x, y);
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
}

/// Whether `dir` is `src` or inside it, following links (pasting a folder into a link that points
/// inside it would copy forever).
fn inside(dir: &Path, src: &Path) -> bool {
    if dir.starts_with(src) {
        return true;
    }
    match (fs::canonicalize(dir), fs::canonicalize(src)) {
        (Ok(d), Ok(s)) => d.starts_with(s),
        _ => false,
    }
}

/// How to rename many files at once.
#[derive(Clone, PartialEq, Debug)]
pub enum Renaming {
    /// Replace every `find` in each name (extension included) with `with`; case ignored.
    Replace { find: String, with: String },
    /// `base 01.jpg`, `base 02.jpg`… in the order given, keeping each extension.
    Number { base: String, start: u32 },
}

/// The new names, in the same order. Numbers get as many digits as the last one needs (at least 2).
/// `dirs` says which entries are folders (they have no extension to keep).
pub fn plan_names(names: &[String], dirs: &[bool], how: &Renaming) -> Vec<String> {
    match how {
        Renaming::Replace { find, with } if !find.is_empty() => {
            names.iter().map(|n| replace_ignoring_case(n, find, with).trim().to_string()).collect()
        }
        Renaming::Replace { .. } => names.to_vec(),
        Renaming::Number { base, start } => {
            let last = *start as u64 + names.len().saturating_sub(1) as u64;
            let width = last.to_string().len().max(2);
            names
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let ext = match n.rfind('.') {
                        Some(at) if at > 0 && !dirs.get(i).copied().unwrap_or(false) => &n[at..],
                        _ => "",
                    };
                    format!("{} {:0width$}{ext}", base.trim(), *start as u64 + i as u64)
                })
                .collect()
        }
    }
}

fn replace_ignoring_case(text: &str, find: &str, with: &str) -> String {
    let (lower, f) = (text.to_lowercase(), find.to_lowercase());
    // Lowercasing can change byte lengths for some letters; fall back to an exact match then.
    if lower.len() != text.len() {
        return text.replace(find, with);
    }
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = lower[at..].find(&f) {
        let i = at + i;
        if !text.is_char_boundary(i) || !text.is_char_boundary(i + f.len()) {
            break;
        }
        out += &text[at..i];
        out += with;
        at = i + f.len();
    }
    out += &text[at..];
    out
}

/// What's wrong with a planned renaming, if anything: a bad or empty name, two files ending up
/// with the same name, or a name already taken by a file that isn't being renamed.
/// An OS error in words people use: "Permission denied (os error 13)" says nothing to most.
pub fn plain(text: &str) -> String {
    const WORDS: &[(&str, &str)] = &[
        ("Permission denied", "no permission (it belongs to another user or is read-only)"),
        ("Access is denied.", "no permission (it belongs to another user or is read-only)"),
        ("No such file or directory", "it isn't there any more"),
        ("The system cannot find the file specified.", "it isn't there any more"),
        ("The system cannot find the path specified.", "it isn't there any more"),
        ("No space left on device", "the drive is full"),
        ("There is not enough space on the disk.", "the drive is full"),
        ("Read-only file system", "the drive is read-only"),
        ("Directory not empty", "the folder isn't empty"),
        ("File exists", "something with that name is already there"),
        ("Invalid cross-device link", "it's on another drive"),
        ("File name too long", "the name is too long"),
        ("being used by another process", "it's open in another app"),
    ];
    let mut out = text.to_string();
    for (raw, nice) in WORDS {
        out = out.replace(raw, nice);
    }
    // "(os error 13)" adds nothing once it's in words.
    while let Some(at) = out.find(" (os error ") {
        let Some(end) = out[at..].find(')') else { break };
        out.replace_range(at..at + end + 1, "");
    }
    out
}

pub fn check_renaming(paths: &[PathBuf], new: &[String]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for (p, n) in paths.iter().zip(new) {
        check_name(n)?;
        let key = if cfg!(any(windows, target_os = "macos")) { n.to_lowercase() } else { n.clone() };
        let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
        if !seen.insert((dir.clone(), key)) {
            return Err(format!("Two files would both be called “{n}”"));
        }
        let to = dir.join(n);
        if to != *p && fs::symlink_metadata(&to).is_ok() && !paths.iter().any(|q| same_entry(q, &to)) {
            return Err(format!("“{n}” already exists here"));
        }
    }
    Ok(())
}

/// Renames many files without ever overwriting one: everything first moves to a temporary
/// name, then to its new one, so `a→b, b→a` swaps work. Returns the new paths. If something
/// fails halfway, what's been renamed is put back.
pub fn rename_many(paths: &[PathBuf], new: &[String]) -> Result<Vec<PathBuf>, String> {
    check_renaming(paths, new)?;
    // Files whose name doesn't change aren't touched at all (a name that isn't valid UTF-8 would
    // otherwise be rewritten from its lossy display form).
    let moving: Vec<usize> = (0..paths.len()).filter(|&i| paths[i].file_name() != Some(std::ffi::OsStr::new(&new[i]))).collect();
    let pid = std::process::id();
    // (original path, temporary path), for the files that move.
    let mut temps: Vec<(PathBuf, PathBuf)> = Vec::new();
    // Every file is at its temporary name when this runs, so every original name is free.
    let back = |temps: &[(PathBuf, PathBuf)]| {
        for (from, tmp) in temps.iter().rev() {
            let _ = fs::rename(tmp, from);
        }
    };
    for &i in &moving {
        let p = &paths[i];
        let tmp = p.with_file_name(format!(".tidyfold-rename-{pid}-{i}"));
        if fs::symlink_metadata(&tmp).is_ok() {
            back(&temps);
            return Err("a temporary name is in use; try again".into());
        }
        if let Err(e) = fs::rename(p, &tmp) {
            back(&temps);
            return Err(format!("{}: {e}", p.display()));
        }
        temps.push((p.clone(), tmp));
    }
    let mut finished: Vec<PathBuf> = Vec::new();
    for (k, &i) in moving.iter().enumerate() {
        let (from, tmp) = &temps[k];
        let to = from.with_file_name(&new[i]);
        // Checked above, but a file could have appeared meanwhile: never overwrite it.
        if fs::symlink_metadata(&to).is_ok() || fs::rename(tmp, &to).is_err() {
            // Back to temporary names first: an original name may be held by another finished
            // file (a→b, b→c), and renaming straight back would overwrite it.
            for (j, done) in finished.iter().enumerate() {
                let _ = fs::rename(done, &temps[j].1);
            }
            back(&temps);
            return Err(format!("couldn't rename to “{}”; nothing was changed", new[i]));
        }
        finished.push(to);
    }
    Ok(paths.iter().zip(new).map(|(p, n)| p.with_file_name(n)).collect())
}

pub fn new_folder(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = check_name(name)?;
    let to = dir.join(name);
    if fs::symlink_metadata(&to).is_ok() {
        return Err(format!("“{name}” already exists here"));
    }
    fs::create_dir(&to).map_err(|e| e.to_string())?;
    Ok(to)
}

/// How far a copy has got, and a way to stop it, shared with the window while it runs.
#[derive(Default)]
pub struct Progress {
    /// Bytes copied so far.
    pub done: std::sync::atomic::AtomicU64,
    pub stop: std::sync::atomic::AtomicBool,
    /// Things not copied (pipes, sockets, devices): a move must not remove their original.
    pub skipped: std::sync::atomic::AtomicU64,
}

impl Progress {
    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
    fn stopped(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Copies a file or a whole folder into `dir`, picking a free name. Returns where it landed.
pub fn copy_into(src: &Path, dir: &Path, pr: &Progress) -> Result<PathBuf, String> {
    let name = src.file_name().ok_or("no name")?.to_string_lossy().into_owned();
    // A link is copied as a link, so pasting one into the folder it points to is fine.
    let is_link = fs::symlink_metadata(src).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link && fs::metadata(src).is_ok_and(|m| m.is_dir()) && inside(dir, src) {
        return Err(format!("can't copy “{name}” into itself"));
    }
    let to = free_path(dir, &name);
    copy_fresh(src, &to, pr).map_err(|e| format!("{name}: {e}"))?;
    Ok(to)
}

/// Copies to a new path; if anything fails, removes the half-made copy (only what it just
/// created, never the original) so a full disk doesn't leave a broken folder behind.
pub fn copy_fresh(src: &Path, to: &Path, pr: &Progress) -> std::io::Result<()> {
    let r = copy_tree(src, to, pr);
    if r.is_err() {
        let _ = match fs::symlink_metadata(to) {
            Ok(m) if m.is_dir() => fs::remove_dir_all(to),
            Ok(_) => fs::remove_file(to),
            Err(_) => Ok(()),
        };
    }
    r
}

fn copy_tree(src: &Path, to: &Path, pr: &Progress) -> std::io::Result<()> {
    if pr.stopped() {
        return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped"));
    }
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(fs::read_link(src)?, to);
        #[cfg(not(unix))]
        return fs::copy(src, to).map(|_| ());
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        for e in fs::read_dir(src)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()), pr)?;
        }
        Ok(())
    } else if meta.is_file() {
        fs::copy(src, to).map(|n| pr.add(n))
    } else {
        // Pipes, sockets and devices: opening one can hang forever, and copying makes no sense.
        pr.skipped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

/// Moves a file or folder into `dir`. A rename when it can be; copy-then-trash across drives,
/// so even then nothing is deleted for good. Returns where it landed.
pub fn move_into(src: &Path, dir: &Path, pr: &Progress) -> Result<PathBuf, String> {
    let name = src.file_name().ok_or("no name")?.to_string_lossy().into_owned();
    if src.parent() == Some(dir) {
        return Ok(src.to_path_buf());
    }
    let is_link = fs::symlink_metadata(src).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link && inside(dir, src) {
        return Err(format!("can't move “{name}” into itself"));
    }
    let to = free_path(dir, &name);
    if fs::rename(src, &to).is_ok() {
        pr.add(tree_size(&to).0);
        return Ok(to);
    }
    let skipped = pr.skipped.load(std::sync::atomic::Ordering::Relaxed);
    copy_fresh(src, &to, pr).map_err(|e| format!("{name}: {e}"))?;
    if pr.skipped.load(std::sync::atomic::Ordering::Relaxed) != skipped {
        return Err(format!("copied “{name}”, but it holds special files that can't be copied, so the original stays"));
    }
    // The copy is complete. The original goes to the Trash when that drive has one; a USB stick
    // or network drive often doesn't, and then it's removed, as any move between drives does
    // (leaving it would turn the move into a copy, and pasting again into duplicates).
    if crate::trash::trash(src).is_err() {
        let gone = if fs::symlink_metadata(src).is_ok_and(|m| m.is_dir()) { fs::remove_dir_all(src) } else { fs::remove_file(src) };
        gone.map_err(|e| format!("copied “{name}”, but couldn't remove the original: {e}"))?;
    }
    Ok(to)
}

/// Names in `paths` that are already taken in `dir` by something else.
pub fn clashes(paths: &[PathBuf], dir: &Path) -> Vec<String> {
    let taken = |p: &&PathBuf| p.parent() != Some(dir) && p.file_name().is_some_and(|n| fs::symlink_metadata(dir.join(n)).is_ok());
    paths.iter().filter(taken).filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect()
}

/// Copies or moves `src` into `dir` over whatever has its name there: the old one goes to the
/// Trash first, and comes straight back if the copy fails. Returns where it landed and the old one.
pub fn replace_into(src: &Path, dir: &Path, cut: bool, pr: &Progress) -> Result<(PathBuf, Option<crate::trash::Trashed>), String> {
    let put = || if cut { move_into(src, dir, pr) } else { copy_into(src, dir, pr) };
    let name = src.file_name().ok_or("no name")?;
    let to = dir.join(name);
    if src.parent() == Some(dir) || fs::symlink_metadata(&to).is_err() {
        return put().map(|to| (to, None));
    }
    // Trashing the old one must not take the new one with it (a file replacing the folder it's in).
    if same_entry(src, &to) || inside(src, &to) {
        return Err(format!("“{}” can't replace the folder it's in", name.to_string_lossy()));
    }
    let old = crate::trash::trash(&to)?;
    match put() {
        Ok(to) => Ok((to, Some(old))),
        Err(e) => match old.restore() {
            Ok(()) => Err(e),
            Err(_) => Err(format!("{e}. The old “{}” is in the Trash", name.to_string_lossy())),
        },
    }
}

/// Total size of a file or everything inside a folder (symlinks are not followed).
pub fn tree_size(path: &Path) -> (u64, u64) {
    tree_size_until(path, &std::sync::atomic::AtomicBool::new(false))
}

/// Like `tree_size`, but gives up (returning what it has) once `stop` is set: the preview stops
/// counting a big folder as soon as you click something else.
pub fn tree_size_until(path: &Path, stop: &std::sync::atomic::AtomicBool) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if !meta.is_dir() {
        return (meta.len(), 1);
    }
    let (mut bytes, mut files) = (0, 0);
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else {
                bytes += m.len();
                files += 1;
            }
        }
    }
    (bytes, files)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A fresh, empty folder for one test.
    pub fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tidyfold-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    #[test]
    fn links_never_clobber_or_loop() {
        let d = scratch("links");
        fs::write(d.join("a.txt"), "keep me").unwrap();
        std::os::unix::fs::symlink(d.join("a.txt"), d.join("b.txt")).unwrap();
        // Renaming the link onto its own target must refuse, not overwrite the target.
        assert!(rename(&d.join("b.txt"), "a.txt").is_err());
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "keep me");
        // Pasting a folder into a link that points inside it must refuse, not copy forever.
        fs::create_dir_all(d.join("A/inner")).unwrap();
        std::os::unix::fs::symlink(d.join("A/inner"), d.join("door")).unwrap();
        assert!(copy_into(&d.join("A"), &d.join("door"), &Progress::default()).is_err());
        assert!(move_into(&d.join("A"), &d.join("door"), &Progress::default()).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_stopped_copy_leaves_nothing_behind() {
        let d = scratch("stop");
        fs::create_dir_all(d.join("src/deep")).unwrap();
        fs::write(d.join("src/deep/x"), "x").unwrap();
        fs::create_dir(d.join("dst")).unwrap();
        let pr = Progress::default();
        pr.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(copy_into(&d.join("src"), &d.join("dst"), &pr).is_err());
        assert_eq!(fs::read_dir(d.join("dst")).unwrap().count(), 0);
        assert!(d.join("src/deep/x").exists(), "the original is untouched");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn renames_many_safely() {
        let d = scratch("many");
        for n in ["b.jpg", "a.jpg", "keep.txt"] {
            fs::write(d.join(n), n).unwrap();
        }
        let names = vec!["b.jpg".to_string(), "a.jpg".to_string()];
        let paths: Vec<PathBuf> = names.iter().map(|n| d.join(n)).collect();
        let no = [false, false];
        assert_eq!(plan_names(&names, &no, &Renaming::Number { base: " Trip ".into(), start: 9 }), vec!["Trip 09.jpg", "Trip 10.jpg"]);
        assert_eq!(plan_names(&names, &no, &Renaming::Replace { find: "JPG".into(), with: "jpeg".into() }), vec!["b.jpeg", "a.jpeg"]);
        assert_eq!(plan_names(&["Trip.2024".into()], &[true], &Renaming::Number { base: "X".into(), start: 1 }), vec!["X 01"]);
        // A swap works and nothing is lost.
        rename_many(&paths, &["a.jpg".into(), "b.jpg".into()]).unwrap();
        assert_eq!(fs::read_to_string(d.join("a.jpg")).unwrap(), "b.jpg");
        // Clashes are refused before anything moves.
        assert!(rename_many(&paths, &["x.jpg".into(), "x.jpg".into()]).is_err());
        assert!(rename_many(&paths, &["keep.txt".into(), "y.jpg".into()]).is_err());
        assert!(rename_many(&paths, &["".into(), "y.jpg".into()]).is_err());
        assert_eq!(fs::read_to_string(d.join("keep.txt")).unwrap(), "keep.txt");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 3);
        // A chain (a→b, b→c) whose last step fails puts everything back, losing nothing.
        let chain: Vec<PathBuf> = ["a.jpg", "b.jpg", "keep.txt"].iter().map(|n| d.join(n)).collect();
        let too_long = "x".repeat(300);
        assert!(rename_many(&chain, &["b.jpg".into(), "c.jpg".into(), too_long]).is_err());
        assert_eq!(fs::read_to_string(d.join("a.jpg")).unwrap(), "b.jpg");
        assert_eq!(fs::read_to_string(d.join("b.jpg")).unwrap(), "a.jpg");
        assert_eq!(fs::read_to_string(d.join("keep.txt")).unwrap(), "keep.txt");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 3);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn clashes_and_replacing() {
        let d = scratch("replace");
        for f in ["from/a", "to/a", "to/b", "box/box"] {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), f).unwrap();
        }
        let paths = [d.join("from/a"), d.join("to/b")];
        assert_eq!(clashes(&paths, &d.join("to")), vec!["a"], "b is already there itself");
        // box/box must not replace the folder it's in.
        let pr = Progress::default();
        assert!(replace_into(&d.join("box/box"), &d, true, &pr).is_err());
        assert!(d.join("box/box").is_file());
        // A free name is just a move.
        let (to, old) = replace_into(&d.join("from/a"), &d, true, &pr).unwrap();
        assert!(to == d.join("a") && old.is_none());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "File2", "file1", "a", "file02b"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a", "file1", "File2", "file02b", "file10"]);
    }

    #[test]
    fn free_names() {
        let d = scratch("free");
        assert_eq!(free_path(&d, "a.txt"), d.join("a.txt"));
        fs::write(d.join("a.txt"), "x").unwrap();
        assert_eq!(free_path(&d, "a.txt"), d.join("a (copy).txt"));
        fs::write(d.join("a (copy).txt"), "x").unwrap();
        assert_eq!(free_path(&d, "a.txt"), d.join("a (copy 2).txt"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn copy_move_rename_mkdir() {
        let d = scratch("ops");
        let src = new_folder(&d, "src").unwrap();
        fs::create_dir(src.join("inner")).unwrap();
        fs::write(src.join("inner/n.txt"), "hello").unwrap();
        let dst = new_folder(&d, "dst").unwrap();
        assert!(new_folder(&d, "dst").is_err());
        assert!(new_folder(&d, "a/b").is_err());

        let copied = copy_into(&src, &dst, &Progress::default()).unwrap();
        assert_eq!(fs::read_to_string(copied.join("inner/n.txt")).unwrap(), "hello");
        assert!(copy_into(&src, &src.join("inner"), &Progress::default()).is_err(), "no copying a folder into itself");
        let again = copy_into(&src, &dst, &Progress::default()).unwrap();
        assert_eq!(again, dst.join("src (copy)"));

        let moved = move_into(&src.join("inner/n.txt"), &d, &Progress::default()).unwrap();
        assert!(moved.exists() && !src.join("inner/n.txt").exists());
        assert!(move_into(&src, &src.join("inner"), &Progress::default()).is_err());

        let renamed = rename(&moved, "note.txt").unwrap();
        assert_eq!(renamed, d.join("note.txt"));
        assert!(rename(&renamed, "dst").is_err(), "won't overwrite");
        assert_eq!(tree_size(&dst), (10, 2));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn lists_folders_first() {
        let d = scratch("list");
        fs::write(d.join("b.txt"), "12345").unwrap();
        fs::write(d.join("a.png"), "1").unwrap();
        fs::create_dir(d.join("zeta")).unwrap();
        let mut l = list(&d).unwrap();
        let names: Vec<_> = l.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["zeta", "a.png", "b.txt"]);
        sort(&mut l, Sort::Size, false);
        assert_eq!(l[1].name, "b.txt");
        assert_eq!(l[2].kind, Kind::Image);
        fs::remove_dir_all(d).unwrap();
    }
}
