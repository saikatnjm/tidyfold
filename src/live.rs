//! Keeps the open folder and the search index current without polling. On Linux the kernel says
//! which folder changed (inotify); the thread here sleeps until then. Elsewhere there's no watcher
//! yet and the window looks again when it comes back into focus.
#[cfg(target_os = "linux")]
pub use linux::Live;

#[cfg(not(target_os = "linux"))]
pub struct Live;

#[cfg(not(target_os = "linux"))]
impl Live {
    pub fn start(_ctx: &eframe::egui::Context) -> Option<Live> {
        None
    }
    pub fn open(&mut self, _dir: Option<&std::path::Path>) {}
    pub fn index(&self, _dirs: Vec<std::path::PathBuf>) {}
    pub fn take(&self) -> Vec<crate::index::Patch> {
        Vec::new()
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::index::{self, Patch};
    use std::collections::{HashMap, HashSet};
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::{Arc, Mutex, MutexGuard};

    extern "C" {
        fn inotify_init1(flags: c_int) -> c_int;
        fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
        fn inotify_rm_watch(fd: c_int, wd: c_int) -> c_int;
        fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize;
    }

    const CLOEXEC: c_int = 0o2000000;
    const CLOSE_WRITE: u32 = 0x8;
    const MOVED_FROM: u32 = 0x40;
    const MOVED_TO: u32 = 0x80;
    const CREATE: u32 = 0x100;
    const DELETE: u32 = 0x200;
    const OVERFLOW: u32 = 0x4000;
    const IGNORED: u32 = 0x8000;
    const ONLYDIR: u32 = 0x0100_0000;
    const DONT_FOLLOW: u32 = 0x0200_0000;
    const ISDIR: u32 = 0x4000_0000;
    const WHAT: u32 = CLOSE_WRITE | MOVED_FROM | MOVED_TO | CREATE | DELETE | ONLYDIR;

    /// Each watch costs the kernel about 1 KB, and other apps need some too.
    const MOST: usize = 30_000;
    /// Changes come in bursts (unpacking, a build): wait this long and take them together.
    const GATHER: std::time::Duration = std::time::Duration::from_millis(400);

    #[derive(Default)]
    struct Watches {
        by_id: HashMap<c_int, PathBuf>,
        ids: HashMap<PathBuf, c_int>,
        /// The ones the index covers; the open folder may be somewhere else.
        indexed: HashSet<PathBuf>,
    }

    impl Watches {
        /// False when the kernel has no room for more.
        fn add(&mut self, fd: c_int, dir: &Path, follow: bool) -> bool {
            if self.ids.contains_key(dir) {
                return true;
            }
            let Ok(c) = CString::new(dir.as_os_str().as_bytes()) else { return true };
            // SAFETY: `c` is a valid C string for the length of the call.
            let id = unsafe { inotify_add_watch(fd, c.as_ptr(), WHAT | if follow { 0 } else { DONT_FOLLOW }) };
            if id < 0 {
                // ENOSPC is the limit; anything else is only about this folder.
                return std::io::Error::last_os_error().raw_os_error() != Some(28);
            }
            // The same folder by another path (through a link) shares its watch: the first name stays.
            if let std::collections::hash_map::Entry::Vacant(e) = self.by_id.entry(id) {
                e.insert(dir.to_path_buf());
                self.ids.insert(dir.to_path_buf(), id);
            }
            true
        }

        fn drop_under(&mut self, fd: c_int, dir: &Path) {
            let gone: Vec<(PathBuf, c_int)> = self.ids.iter().filter(|(p, _)| p.starts_with(dir)).map(|(p, id)| (p.clone(), *id)).collect();
            for (p, id) in gone {
                // SAFETY: plain numbers; an id already gone is only an error code.
                unsafe { inotify_rm_watch(fd, id) };
                self.ids.remove(&p);
                self.by_id.remove(&id);
                self.indexed.remove(&p);
            }
        }
    }

    pub struct Live {
        fd: c_int,
        watches: Arc<Mutex<Watches>>,
        open: Option<PathBuf>,
        rx: Receiver<Patch>,
    }

    fn lock(w: &Mutex<Watches>) -> MutexGuard<'_, Watches> {
        w.lock().unwrap_or_else(|e| e.into_inner())
    }

    impl Live {
        pub fn start(ctx: &eframe::egui::Context) -> Option<Live> {
            // SAFETY: no pointers.
            let fd = unsafe { inotify_init1(CLOEXEC) };
            if fd < 0 {
                return None;
            }
            let watches: Arc<Mutex<Watches>> = Default::default();
            let (tx, rx) = channel();
            let (w, ctx) = (watches.clone(), ctx.clone());
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                // Sleeps in `read` until something changes; ends with the program.
                while let Some(first) = next(fd, &mut buf) {
                    std::thread::sleep(GATHER);
                    let mut events = first;
                    if let Some(more) = waiting(fd, &mut buf) {
                        events.extend(more);
                    }
                    let patch = follow(fd, &w, events);
                    if patch.lost || !patch.touched.is_empty() {
                        if tx.send(patch).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
            });
            Some(Live { fd, watches, open: None, rx })
        }

        /// Watches the folder on screen instead of the one before it.
        pub fn open(&mut self, dir: Option<&Path>) {
            if self.open.as_deref() == dir {
                return;
            }
            let mut w = lock(&self.watches);
            if let Some(old) = self.open.take().filter(|o| !w.indexed.contains(o)) {
                if let Some(id) = w.ids.remove(&old) {
                    w.by_id.remove(&id);
                    // SAFETY: plain numbers.
                    unsafe { inotify_rm_watch(self.fd, id) };
                }
            }
            if let Some(d) = dir {
                w.add(self.fd, d, true);
                self.open = Some(d.to_path_buf());
            }
        }

        /// Watches every folder of the index, off the window's thread.
        pub fn index(&self, dirs: Vec<PathBuf>) {
            let (fd, w) = (self.fd, self.watches.clone());
            std::thread::spawn(move || {
                for chunk in dirs.chunks(200) {
                    let mut w = lock(&w);
                    for d in chunk {
                        if w.ids.len() >= MOST || !w.add(fd, d, false) {
                            return;
                        }
                        w.indexed.insert(d.clone());
                    }
                }
            });
        }

        pub fn take(&self) -> Vec<Patch> {
            self.rx.try_iter().collect()
        }
    }

    type Event = (c_int, u32, PathBuf);

    /// Waits for changes. None when watching is no longer possible.
    fn next(fd: c_int, buf: &mut [u8]) -> Option<Vec<Event>> {
        loop {
            // SAFETY: the kernel writes at most `buf.len()` bytes into `buf`.
            let n = unsafe { read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                return Some(events(&buf[..n as usize]));
            }
            if n == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return None;
            }
        }
    }

    /// Whatever else is already there, without waiting.
    fn waiting(fd: c_int, buf: &mut [u8]) -> Option<Vec<Event>> {
        #[repr(C)]
        struct PollFd {
            fd: c_int,
            events: i16,
            revents: i16,
        }
        extern "C" {
            fn poll(fds: *mut PollFd, n: std::os::raw::c_ulong, timeout: c_int) -> c_int;
        }
        let mut out = Vec::new();
        for _ in 0..64 {
            let mut p = PollFd { fd, events: 1, revents: 0 };
            // SAFETY: one valid PollFd, and a count of one.
            if unsafe { poll(&mut p, 1, 0) } <= 0 {
                break;
            }
            out.extend(next(fd, buf)?);
        }
        Some(out)
    }

    /// Reads the kernel's records: watch, mask, cookie, name length, name padded with zeros.
    fn events(mut b: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        while b.len() >= 16 {
            let num = |i: usize| u32::from_ne_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
            let len = num(12) as usize;
            let Some(name) = b.get(16..16 + len) else { break };
            let end = name.iter().position(|&c| c == 0).unwrap_or(len);
            out.push((num(0) as c_int, num(4), PathBuf::from(std::ffi::OsStr::from_bytes(&name[..end]))));
            b = &b[16 + len..];
        }
        out
    }

    /// Works out what a burst of changes means for the index, reading only the folders involved.
    fn follow(fd: c_int, watches: &Mutex<Watches>, events: Vec<Event>) -> Patch {
        let mut patch = Patch::default();
        let mut touched = HashSet::new();
        {
            let mut w = lock(watches);
            for (id, mask, name) in events {
                if mask & OVERFLOW != 0 {
                    patch.lost = true;
                }
                if mask & IGNORED != 0 {
                    if let Some(p) = w.by_id.remove(&id) {
                        w.ids.remove(&p);
                        w.indexed.remove(&p);
                    }
                    continue;
                }
                let Some(dir) = w.by_id.get(&id).cloned() else { continue };
                if mask & ISDIR != 0 && mask & (DELETE | MOVED_FROM) != 0 {
                    let gone = dir.join(&name);
                    w.drop_under(fd, &gone);
                    patch.gone.push(gone);
                }
                if w.indexed.contains(&dir) {
                    patch.reread.insert(dir.clone());
                }
                touched.insert(dir);
            }
        }
        let mut found = index::Index::default();
        for dir in patch.reread.iter() {
            let Some((files, dirs)) = index::read_dir(dir) else { continue };
            found.files.extend(files);
            for sub in dirs {
                if lock(watches).indexed.contains(&sub) {
                    continue;
                }
                // A folder that wasn't there before: walk it, and watch what it holds.
                let new = index::build(&[sub], &Default::default(), &Default::default());
                let mut w = lock(watches);
                for d in &new.dirs {
                    if w.ids.len() < MOST && w.add(fd, &d.path, false) {
                        w.indexed.insert(d.path.clone());
                    }
                }
                found.files.extend(new.files);
                found.dirs.extend(new.dirs);
                found.projects.extend(new.projects);
                found.locked.extend(new.locked);
            }
        }
        // A new folder and one inside it can both be on the list: each file once.
        let mut seen = HashSet::new();
        found.files.retain(|f| seen.insert(f.path.clone()));
        patch.found = found;
        patch.touched = touched.into_iter().collect();
        patch
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn wait(live: &Live) -> Patch {
            for _ in 0..100 {
                if let Some(p) = live.take().into_iter().next() {
                    return p;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("no change was reported");
        }

        #[test]
        fn follows_new_moved_and_deleted_files() {
            let d = crate::fsops::tests::scratch("live");
            std::fs::create_dir(d.join("sub")).unwrap();
            let mut idx = index::build(std::slice::from_ref(&d), &Default::default(), &Default::default());
            let live = Live::start(&Default::default()).unwrap();
            live.index(idx.dirs.iter().map(|f| f.path.clone()).collect());
            std::thread::sleep(std::time::Duration::from_millis(100));

            std::fs::create_dir_all(d.join("new/deep")).unwrap();
            std::fs::write(d.join("new/deep/a.txt"), "hello").unwrap();
            let p = wait(&live);
            assert!(p.touched.contains(&d));
            idx.apply(p);
            assert!(idx.files.iter().any(|f| f.path == d.join("new/deep/a.txt")));

            std::fs::rename(d.join("new"), d.join("sub/moved")).unwrap();
            idx.apply(wait(&live));
            let files: Vec<_> = idx.files.iter().map(|f| f.path.clone()).collect();
            assert_eq!(files, vec![d.join("sub/moved/deep/a.txt")], "found at its new place only");
            std::fs::remove_dir_all(&d).unwrap();
        }

        #[test]
        fn watches_the_open_folder_even_outside_the_index() {
            let d = crate::fsops::tests::scratch("live-open");
            let mut live = Live::start(&Default::default()).unwrap();
            live.open(Some(&d));
            std::fs::write(d.join("x"), "1").unwrap();
            let p = wait(&live);
            assert_eq!(p.touched, vec![d.clone()]);
            assert!(p.reread.is_empty() && p.found.files.is_empty());
            std::fs::remove_dir_all(&d).unwrap();
        }
    }
}
