//! Loading films ahead. Media servers slow down for a minute at a time, so one connection per film
//! reads well ahead of where the person is watching, into small files on disk. Only what's around
//! that place is kept (about 300 MB, however long the film), and it's all gone a little after the
//! film is closed.
//!
//! mpv reads through [`Reader`] as if from a file; nothing here opens a network port.
use crate::server;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const MB: u64 = 1024 * 1024;
/// How far ahead to read.
pub const AHEAD: u64 = 250 * MB;
/// How much of what was watched to keep, for going back a little.
const BEHIND: u64 = 50 * MB;
/// The start and the end hold a film's index: always kept.
const ENDS: u64 = 4 * MB;
/// Freed in pieces of this size: each is a file.
const PIECE: u64 = 2 * MB;
/// Never fill a disk that is nearly full.
const LEAVE_FREE: u64 = 1024 * MB;
/// A closed film's part stays this long, in case it's opened again.
const LINGER: Duration = Duration::from_secs(600);
/// One loaded before it was opened stays longer.
const WAIT_FOR_YOU: Duration = Duration::from_secs(3 * 3600);

/// Where a film is: its address without a password, and the login for it.
#[derive(Clone, PartialEq)]
pub struct Source {
    pub url: String,
    pub user: String,
    pub password: String,
}

/// How bytes are fetched; tests bring their own.
trait Net: Send + Sync {
    fn size(&self) -> Option<u64>;
    fn from(&self, at: u64) -> Option<Box<dyn Line>>;
}

/// A running download.
trait Line: Send {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn stop(&mut self);
}

impl Net for Source {
    fn size(&self) -> Option<u64> {
        server::size(&self.url, &self.user, &self.password)
    }
    fn from(&self, at: u64) -> Option<Box<dyn Line>> {
        server::stream(&self.url, &self.user, &self.password, at).map(|c| Box::new(c) as Box<dyn Line>)
    }
}

impl Line for Child {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stdout.as_mut().map_or(Ok(0), |s| s.read(buf))
    }
    fn stop(&mut self) {
        let _ = self.kill();
        let _ = self.wait();
    }
}

/// A piece on disk: `from..to` within the film are there.
struct Piece {
    file: File,
    from: u64,
    to: u64,
}

struct State {
    pieces: HashMap<u64, Piece>,
    /// Where the player last read.
    at: u64,
    readers: usize,
    /// Read before anybody opened it: where to start, for "Load ahead".
    prepared: Option<u64>,
    last_used: Instant,
    /// The server gave up on us.
    failed: bool,
    /// The film is no longer wanted: the thread ends.
    over: bool,
    /// Bytes since the last time the speed was worked out.
    since: (Instant, u64),
    /// Bytes a second, lately.
    speed: f64,
}

pub struct Film {
    source: Source,
    dir: PathBuf,
    pub size: u64,
    state: Mutex<State>,
    news: Condvar,
}

impl Film {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first byte at or after `at` that isn't here yet (the film's size if all is).
    fn missing(&self, s: &State, mut at: u64) -> u64 {
        while at < self.size {
            match s.pieces.get(&(at / PIECE)) {
                Some(p) if p.from <= at && at < p.to => at = p.to,
                _ => break,
            }
        }
        at.min(self.size)
    }

    /// The next byte worth fetching, or None when enough is here.
    fn wanted(&self, s: &State) -> Option<u64> {
        let near = |from: u64, to: u64| Some(self.missing(s, from)).filter(|&m| m < to.min(self.size));
        match s.prepared {
            // Nobody reads yet: the index at both ends, then the place to start from.
            Some(from) if s.readers == 0 => {
                near(0, ENDS).or_else(|| near(self.size.saturating_sub(ENDS), self.size)).or_else(|| near(from, from + AHEAD))
            }
            _ => near(s.at, s.at + AHEAD),
        }
    }

    /// Bytes ready without a gap after the place being watched, and what "enough" is.
    pub fn ready(&self) -> (u64, u64) {
        let s = self.lock();
        let from = if s.readers == 0 { s.prepared.unwrap_or(s.at) } else { s.at };
        (self.missing(&s, from).saturating_sub(from), AHEAD.min(self.size.saturating_sub(from)))
    }

    /// The share of the film up to which it is ready, 0 to 1.
    pub fn ready_to(&self) -> f64 {
        let s = self.lock();
        // A look at the index at the end says nothing about what's loaded.
        if s.at >= self.size.saturating_sub(ENDS) {
            return 0.0;
        }
        self.missing(&s, s.at) as f64 / self.size.max(1) as f64
    }

    /// Bytes a second the server sends.
    pub fn speed(&self) -> f64 {
        self.lock().speed
    }

    /// Is the place at this share of the film here already?
    #[cfg(test)]
    fn has(&self, share: f64) -> bool {
        let at = (share.clamp(0.0, 1.0) * self.size as f64) as u64;
        let s = self.lock();
        self.missing(&s, at) >= (at + 4 * MB).min(self.size)
    }

    fn write(&self, s: &mut State, at: u64, data: &[u8]) -> std::io::Result<()> {
        let n = at / PIECE;
        // Only what continues a piece can join it; else the piece starts again here.
        if s.pieces.get(&n).is_none_or(|p| p.to != at) {
            self.make_room(s, n);
            let path = self.dir.join(n.to_string());
            let _ = std::fs::remove_file(&path);
            let mut o = std::fs::OpenOptions::new();
            o.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            s.pieces.insert(n, Piece { file: o.open(path)?, from: at, to: at });
        }
        let Some(p) = s.pieces.get_mut(&n) else { return Ok(()) };
        p.file.seek(SeekFrom::Start(at - n * PIECE))?;
        p.file.write_all(data)?;
        p.to = at + data.len() as u64;
        Ok(())
    }

    /// Frees the pieces farthest from where the person is, behind them first.
    fn make_room(&self, s: &mut State, coming: u64) {
        let most = ((AHEAD + BEHIND + 2 * ENDS) / PIECE) as usize;
        while s.pieces.len() >= most {
            let here = if s.readers == 0 { s.prepared.unwrap_or(s.at) } else { s.at } / PIECE;
            let ends = |n: u64| n < ENDS / PIECE || n >= self.size.saturating_sub(ENDS) / PIECE;
            // Watched pieces count as five times as far: 50 MB behind is worth 250 ahead.
            let far = |n: u64| if n < here { (here - n) * (AHEAD / BEHIND) } else { n - here };
            let Some(n) = s.pieces.keys().copied().filter(|&n| n != coming && !ends(n)).max_by_key(|&n| far(n)) else { return };
            s.pieces.remove(&n);
            let _ = std::fs::remove_file(self.dir.join(n.to_string()));
        }
    }

    /// The download, on its own thread: follows the player, and rests when enough is here.
    fn work(self: Arc<Film>, net: &dyn Net) {
        let mut line: Option<(Box<dyn Line>, u64)> = None;
        let mut buf = vec![0u8; 128 * 1024];
        let mut tries = 0;
        loop {
            let want = {
                let mut s = self.lock();
                loop {
                    let idle = if s.prepared.is_some() { WAIT_FOR_YOU } else { LINGER };
                    if s.readers == 0 && s.last_used.elapsed() > idle {
                        s.over = true;
                    }
                    if s.over {
                        break None;
                    }
                    // One waiting for its turn gives way to the one being watched, and a closed one rests.
                    let rest = s.failed || s.readers == 0 && (s.prepared.is_none() || others_watched(&self));
                    if let Some(w) = self.wanted(&s).filter(|_| !rest) {
                        break Some(w);
                    }
                    s = self.news.wait_timeout(s, Duration::from_secs(2)).unwrap_or_else(|e| e.into_inner()).0;
                }
            };
            let Some(want) = want else { break };
            if line.as_ref().is_none_or(|(_, at)| *at != want) {
                if let Some((mut l, _)) = line.take() {
                    l.stop();
                }
                line = net.from(want).map(|l| (l, want));
            }
            // To the end of the piece at most, so each write goes to one file.
            let room = (PIECE - want % PIECE).min(buf.len() as u64) as usize;
            let got = line.as_mut().map_or(0, |(l, _)| l.read(&mut buf[..room]).unwrap_or(0));
            let mut s = self.lock();
            if got == 0 {
                if let Some((mut l, _)) = line.take() {
                    l.stop();
                }
                tries += 1;
                if tries >= 6 {
                    s.failed = true;
                    self.news.notify_all();
                    tries = 0;
                } else if !s.over {
                    drop(self.news.wait_timeout(s, Duration::from_millis(if cfg!(test) { 1 } else { 400 * tries })));
                }
                continue;
            }
            tries = 0;
            s.since.1 += got as u64;
            let long = s.since.0.elapsed().as_secs_f64();
            if long > 1.0 {
                let fresh = s.since.1 as f64 / long;
                s.speed = if s.speed > 0.0 { s.speed * 0.6 + fresh * 0.4 } else { fresh };
                s.since = (Instant::now(), 0);
            }
            if self.write(&mut s, want, &buf[..got]).is_err() {
                s.failed = true; // the disk is full
            }
            if let Some((_, at)) = &mut line {
                *at = want + got as u64;
            }
            self.news.notify_all();
        }
        if let Some((mut l, _)) = line {
            l.stop();
        }
        self.lock().pieces.clear();
        let _ = std::fs::remove_dir_all(&self.dir);
        all().retain(|f| !Arc::ptr_eq(f, &self));
    }

    fn end(&self) {
        self.lock().over = true;
        self.news.notify_all();
    }
}

// ---------- the films being loaded ----------

fn all() -> MutexGuard<'static, Vec<Arc<Film>>> {
    static ALL: Mutex<Vec<Arc<Film>>> = Mutex::new(Vec::new());
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

fn others_watched(me: &Film) -> bool {
    // Only a try: two films must never wait for each other's lock.
    let films = all().clone();
    films.iter().any(|f| !std::ptr::eq(&**f, me) && f.state.try_lock().is_ok_and(|s| s.readers > 0))
}

/// This run's own folder, in the system's place for things that may go at any time.
fn folder() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let own = |v: &str| std::env::var_os(v).map(PathBuf::from).filter(|p| p.is_absolute());
        let base = if cfg!(windows) {
            own("LOCALAPPDATA")
        } else if cfg!(target_os = "macos") {
            own("HOME").map(|h| h.join("Library/Caches"))
        } else {
            own("XDG_CACHE_HOME").or_else(|| own("HOME").map(|h| h.join(".cache")))
        };
        let top = base.unwrap_or_else(std::env::temp_dir).join("tidyfold").join("ahead");
        // What a crash left behind.
        for e in std::fs::read_dir(&top).into_iter().flatten().flatten() {
            let old =
                e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t > Duration::from_secs(86400));
            let gone = cfg!(target_os = "linux") && !std::path::Path::new("/proc").join(e.file_name()).exists();
            if old || gone {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        top.join(std::process::id().to_string())
    })
    .clone()
}

/// The film at `source`, already loading or from now on (blocking: asks the server for the size).
/// None when the server can't start in the middle of a file, or the disk is nearly full.
fn film(source: &Source, net: Box<dyn Net>) -> Option<Arc<Film>> {
    let known = || {
        let films = all().clone();
        films.into_iter().find(|f| {
            f.source == *source && {
                let s = f.lock();
                !s.over && !s.failed
            }
        })
    };
    if let Some(f) = known() {
        return Some(f);
    }
    let size = net.size().filter(|s| *s > 0)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = folder().join(NEXT.fetch_add(1, Relaxed).to_string());
    std::fs::create_dir_all(&dir).ok()?;
    if crate::places::space(&dir).is_some_and(|(_, free)| free < LEAVE_FREE) {
        let _ = std::fs::remove_dir_all(&dir);
        return None;
    }
    let state = State {
        pieces: HashMap::new(),
        at: 0,
        readers: 0,
        prepared: None,
        last_used: Instant::now(),
        failed: false,
        over: false,
        since: (Instant::now(), 0),
        speed: 0.0,
    };
    let f = Arc::new(Film { source: source.clone(), dir, size, state: Mutex::new(state), news: Condvar::new() });
    {
        let mut films = all();
        // Another film's leftovers go as soon as a new one starts.
        let closed = |f: &&Arc<Film>| f.state.try_lock().is_ok_and(|s| s.readers == 0 && s.prepared.is_none());
        films.iter().filter(closed).for_each(|f| f.end());
        films.push(f.clone());
    }
    let worker = f.clone();
    std::thread::spawn(move || worker.work(&*net));
    Some(f)
}

/// Starts loading a film before it is opened, from about this share of it (blocking). Only one
/// waits like this at a time.
pub fn prepare(source: &Source, share: f32) -> bool {
    let Some(f) = film(source, Box::new(source.clone())) else { return false };
    let from = (f.size as f64 * f64::from(share)) as u64;
    let films = all().clone();
    for other in films.iter().filter(|o| !Arc::ptr_eq(o, &f)) {
        let waiting = {
            let mut s = other.lock();
            s.prepared.take().is_some() && s.readers == 0
        };
        if waiting {
            other.end();
        }
    }
    let mut s = f.lock();
    // A little before, as the place is only a guess.
    s.prepared = Some(from.saturating_sub(16 * MB));
    s.last_used = Instant::now();
    drop(s);
    f.news.notify_all();
    true
}

/// The film at `url`, if it is being loaded.
pub fn status(url: &str) -> Option<Arc<Film>> {
    all().iter().find(|f| f.source.url == url && f.state.try_lock().is_ok_and(|s| !s.over && !s.failed)).cloned()
}

/// At exit.
pub fn finish() {
    let films: Vec<_> = std::mem::take(&mut *all());
    films.iter().for_each(|f| f.end());
    if !films.is_empty() {
        let _ = std::fs::remove_dir_all(folder());
    }
}

// ---------- what mpv reads ----------

pub struct Reader {
    film: Arc<Film>,
    at: u64,
    cancelled: Arc<AtomicBool>,
    /// For the small pictures over the seek bar: takes what is on disk, else reads on a line of
    /// its own, so the film's download never moves.
    aside: Option<Option<(Box<dyn Line>, u64)>>,
}

/// Makes a waiting read give up, from any thread.
pub struct Stop(Arc<Film>, Arc<AtomicBool>);

impl Stop {
    pub fn now(&self) {
        self.1.store(true, Relaxed);
        // With the lock, so the reader is either before its check or already waiting.
        drop(self.0.lock());
        self.0.news.notify_all();
    }
}

impl Reader {
    fn new(film: Arc<Film>) -> Reader {
        let mut s = film.lock();
        s.readers += 1;
        s.prepared = None;
        s.at = 0;
        drop(s);
        film.news.notify_all();
        Reader { film, at: 0, cancelled: Arc::default(), aside: None }
    }

    fn aside(film: Arc<Film>) -> Reader {
        Reader { film, at: 0, cancelled: Arc::default(), aside: Some(None) }
    }

    pub fn size(&self) -> u64 {
        self.film.size
    }

    pub fn seek(&mut self, to: u64) -> u64 {
        self.at = to.min(self.film.size);
        self.at
    }

    pub fn stop(&self) -> Stop {
        Stop(self.film.clone(), self.cancelled.clone())
    }

    /// Fills some of `buf`, waiting for the server if need be. 0 at the end, None when it's over.
    pub fn read(&mut self, buf: &mut [u8]) -> Option<usize> {
        if self.at >= self.film.size || buf.is_empty() {
            return Some(0);
        }
        if self.aside.is_some() {
            return self.read_aside(buf);
        }
        let mut s = self.film.lock();
        s.at = self.at;
        s.last_used = Instant::now();
        self.film.news.notify_all();
        loop {
            if self.cancelled.load(Relaxed) || s.over {
                return None;
            }
            let n = self.at / PIECE;
            if let Some(p) = s.pieces.get_mut(&n).filter(|p| p.from <= self.at && self.at < p.to) {
                let len = (p.to - self.at).min(buf.len() as u64) as usize;
                p.file.seek(SeekFrom::Start(self.at - n * PIECE)).ok()?;
                p.file.read_exact(&mut buf[..len]).ok()?;
                self.at += len as u64;
                return Some(len);
            }
            if s.failed {
                return None;
            }
            s = self.film.news.wait_timeout(s, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            // Another reader of the same film may have moved it.
            s.at = self.at;
        }
    }
}

impl Reader {
    fn read_aside(&mut self, buf: &mut [u8]) -> Option<usize> {
        let n = self.at / PIECE;
        let mut s = self.film.lock();
        if s.over {
            return None;
        }
        if let Some(p) = s.pieces.get_mut(&n).filter(|p| p.from <= self.at && self.at < p.to) {
            let len = (p.to - self.at).min(buf.len() as u64) as usize;
            p.file.seek(SeekFrom::Start(self.at - n * PIECE)).ok()?;
            p.file.read_exact(&mut buf[..len]).ok()?;
            self.at += len as u64;
            return Some(len);
        }
        drop(s);
        let line = self.aside.as_mut()?;
        for _ in 0..2 {
            if self.cancelled.load(Relaxed) {
                return None;
            }
            if line.as_ref().is_none_or(|(_, at)| *at != self.at) {
                if let Some((mut l, _)) = line.take() {
                    l.stop();
                }
                *line = self.film.source.from(self.at).map(|l| (l, self.at));
            }
            let got = line.as_mut().map_or(0, |(l, _)| l.read(buf).unwrap_or(0));
            if got > 0 {
                self.at += got as u64;
                if let Some((_, at)) = line {
                    *at = self.at;
                }
                return Some(got);
            }
            // It may have been closed while nobody looked: once more, with a new one.
            if let Some((mut l, _)) = line.take() {
                l.stop();
            }
        }
        None
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(line) = self.aside.take() {
            if let Some((mut l, _)) = line {
                l.stop();
            }
            return;
        }
        let mut s = self.film.lock();
        s.readers -= 1;
        s.last_used = Instant::now();
        drop(s);
        self.film.news.notify_all();
    }
}

/// The addresses handed to mpv, which must not show a password in its own messages.
fn names() -> MutexGuard<'static, Vec<Source>> {
    static NAMES: Mutex<Vec<Source>> = Mutex::new(Vec::new());
    NAMES.lock().unwrap_or_else(|e| e.into_inner())
}

pub const SCHEME: &str = "tidyfold";

/// After an address: read it without moving the download.
pub const ASIDE: &str = "-aside";

/// What to tell mpv to open.
pub fn address(source: &Source) -> String {
    let mut n = names();
    let i = n.iter().position(|s| s == source).unwrap_or_else(|| {
        n.push(source.clone());
        n.len() - 1
    });
    format!("{SCHEME}://{i}")
}

/// Opens what [`address`] made (blocking; mpv calls it on its own thread).
pub fn open(address: &str) -> Option<Reader> {
    let name = address.strip_prefix(SCHEME)?.strip_prefix("://")?.trim_end_matches('/');
    let (name, aside) = name.strip_suffix(ASIDE).map_or((name, false), |n| (n, true));
    let source = names().get(name.parse::<usize>().ok()?).cloned()?;
    if aside {
        // Only of a film that is playing.
        return status(&source.url).map(Reader::aside);
    }
    Some(Reader::new(film(&source, Box::new(source.clone()))?))
}

/// Films that can't be read this way are played straight from the server.
pub fn refused() -> MutexGuard<'static, HashSet<String>> {
    static REFUSED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    REFUSED.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn byte(i: u64) -> u8 {
        (i.wrapping_mul(2_654_435_761) >> 13) as u8
    }

    #[derive(Clone)]
    struct Fake {
        size: u64,
        /// Breaks off after this many bytes.
        breaks: u64,
        lines: Arc<AtomicUsize>,
    }

    struct FakeLine(u64, u64, u64);

    impl Net for Fake {
        fn size(&self) -> Option<u64> {
            Some(self.size)
        }
        fn from(&self, at: u64) -> Option<Box<dyn Line>> {
            self.lines.fetch_add(1, Relaxed);
            (self.breaks > 0).then(|| Box::new(FakeLine(at, self.size, self.breaks)) as Box<dyn Line>)
        }
    }

    impl Line for FakeLine {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = (buf.len() as u64).min(self.1 - self.0).min(self.2);
            for (i, b) in buf[..n as usize].iter_mut().enumerate() {
                *b = byte(self.0 + i as u64);
            }
            self.0 += n;
            self.2 -= n;
            Ok(n as usize)
        }
        fn stop(&mut self) {}
    }

    fn open(name: &str, size: u64, breaks: u64) -> (Reader, Arc<AtomicUsize>) {
        let lines = Arc::new(AtomicUsize::new(0));
        let source = Source { url: name.into(), user: String::new(), password: String::new() };
        let net = Fake { size, breaks, lines: lines.clone() };
        (Reader::new(film(&source, Box::new(net)).unwrap()), lines)
    }

    fn check(r: &mut Reader, at: u64, len: usize) {
        r.seek(at);
        let mut got = 0;
        let mut buf = vec![0; 70_000];
        while got < len {
            let n = r.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            for (i, b) in buf[..n].iter().enumerate() {
                assert_eq!(*b, byte(at + (got + i) as u64), "at {}", at + (got + i) as u64);
            }
            got += n;
        }
        assert!(got as u64 >= (len as u64).min(r.size() - at));
    }

    /// One test: films share one list, so others running beside it would end each other's.
    #[test]
    fn reads_what_the_server_has() {
        // Every byte is right after jumps, across pieces, and when the line breaks now and then.
        let (mut r, lines) = open("a", 9 * MB + 12_345, 3 * MB + 7);
        check(&mut r, 0, 100_000);
        check(&mut r, 9 * MB, 12_345);
        check(&mut r, 5 * MB + 17, 3 * MB as usize);
        check(&mut r, 0, (9 * MB + 12_345) as usize);
        assert_eq!(r.read(&mut [0; 9]), Some(0), "the end");
        assert!(lines.load(Relaxed) < 40);
        let dir = r.film.dir.clone();
        drop(r);

        // A long film keeps only what's around the place, and its two ends.
        let (mut r, _) = open("b", 900 * MB, u64::MAX);
        check(&mut r, 0, 1000);
        check(&mut r, 700 * MB, 3 * MB as usize);
        let full = Instant::now();
        while r.film.ready().0 < 150 * MB && full.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(r.film.ready_to() > 0.9 && r.film.has(0.78) && !r.film.has(0.3));
        assert!(r.film.lock().pieces.len() as u64 * PIECE <= AHEAD + BEHIND + 2 * ENDS);
        check(&mut r, 690 * MB, 1000);
        let gone = Instant::now();
        while dir.exists() && gone.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!dir.exists(), "the film before it left nothing");
        r.stop().now();
        r.seek(300 * MB);
        assert_eq!(r.read(&mut [0; 9]), None);
        drop(r);

        // A look elsewhere leaves the download where it is.
        let (mut r, _) = open("d", 900 * MB, u64::MAX);
        check(&mut r, 0, 1000);
        let mut look = Reader::aside(r.film.clone());
        check(&mut look, 10, 1000);
        {
            let s = r.film.lock();
            assert_eq!((s.at < 2000, s.readers), (true, 1));
        }
        drop(look);
        assert_eq!(r.film.lock().readers, 1);
        assert!(r.film.speed() >= 0.0);
        drop(r);

        // A server that has gone away ends the reading instead of waiting for ever.
        let (mut r, _) = open("c", 9 * MB, 0);
        assert_eq!(r.read(&mut [0; 9]), None);
        drop(r);
        finish();
    }
}
