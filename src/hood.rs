//! The live proof of what Tidyfold is made of: its own memory and CPU use, and how fast it
//! started. Shown small at the right of the status bar ("Native Rust 38 MB · 0.2 s"); a click
//! opens "Under the hood". Read with plain system calls, no extra crates, and only on frames
//! that are drawn anyway (at most every 2 s), so measuring costs nothing at rest.
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// When the program started (set first thing in `main`).
pub static START: OnceLock<Instant> = OnceLock::new();

#[derive(Default)]
pub struct Probe {
    last: Option<Instant>,
    /// Memory in use, MB.
    pub mb: Option<u64>,
    /// CPU use since the last reading, % of one core.
    pub cpu: Option<f32>,
    /// (when, CPU seconds used by then)
    cpu_at: Option<(Instant, f64)>,
    /// Seconds from start to the first frame on screen.
    pub started: Option<f32>,
}

impl Probe {
    /// Call on every drawn frame; reads again when the last reading is older than 2 s.
    pub fn tick(&mut self) {
        if self.started.is_none() {
            self.started = START.get().map(|t| t.elapsed().as_secs_f32());
            return; // the first frame has better things to do than measuring
        }
        if self.last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        let now = Instant::now();
        self.last = Some(now);
        self.mb = memory_kb().map(|kb| (kb + 512) / 1024);
        if let Some(used) = cpu_seconds() {
            // Needs two readings: an average since start would only show the start-up burst.
            if let Some((then, before)) = self.cpu_at {
                let wall = now.duration_since(then).as_secs_f64();
                if wall > 0.0 {
                    self.cpu = Some((((used - before) / wall) * 100.0).max(0.0) as f32);
                }
            }
            self.cpu_at = Some((now, used));
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
extern "C" {
    fn mallopt(param: i32, value: i32) -> i32;
    fn malloc_trim(pad: usize) -> i32;
}

/// Linux's allocator keeps a separate pool of memory per thread, up to 8 for each CPU core. Two
/// are plenty here: less is held back. Call first thing in `main`.
pub fn hold_less_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: a plain setting (M_ARENA_MAX = -8), changed before any other thread starts.
    unsafe {
        mallopt(-8, 2);
    }
}

/// Hands freed memory back to the system after a big job, instead of keeping it for later.
pub fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim may be called at any time, from any thread.
    unsafe {
        malloc_trim(0);
    }
}

/// Is the memory figure the peak rather than the current use? (macOS without extra crates.)
pub const PEAK: bool = cfg!(target_os = "macos");

/// This process's memory, in kB: on Linux its fair share of shared pages (PSS), on Windows the
/// working set, on macOS the peak resident size.
fn memory_kb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/self/smaps_rollup").ok()?;
        let line = text.lines().find(|l| l.starts_with("Pss:"))?;
        line.split_whitespace().nth(1)?.parse().ok()
    }
    #[cfg(windows)]
    {
        win::memory_kb()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        // ru_maxrss is in bytes on macOS, kB on the BSDs.
        let max = unix::usage()?.max_rss as u64;
        Some(if cfg!(target_os = "macos") { max / 1024 } else { max })
    }
    #[cfg(not(any(unix, windows)))]
    None
}

/// CPU time this process has used so far, in seconds.
fn cpu_seconds() -> Option<f64> {
    #[cfg(unix)]
    {
        let u = unix::usage()?;
        Some(u.user + u.system)
    }
    #[cfg(windows)]
    {
        win::cpu_seconds()
    }
    #[cfg(not(any(unix, windows)))]
    None
}

#[cfg(unix)]
mod unix {
    #[repr(C)]
    struct Timeval {
        sec: i64,
        /// On macOS a 32-bit number followed by padding: only the low half is read.
        usec: i64,
    }

    #[repr(C)]
    struct Rusage {
        utime: Timeval,
        stime: Timeval,
        maxrss: i64,
        rest: [i64; 13],
    }

    extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }

    pub struct Usage {
        pub user: f64,
        pub system: f64,
        #[cfg_attr(target_os = "linux", allow(dead_code))]
        pub max_rss: i64,
    }

    pub fn usage() -> Option<Usage> {
        let mut r = Rusage { utime: Timeval { sec: 0, usec: 0 }, stime: Timeval { sec: 0, usec: 0 }, maxrss: 0, rest: [0; 13] };
        // RUSAGE_SELF = 0
        if unsafe { getrusage(0, &mut r) } != 0 {
            return None;
        }
        let secs = |t: &Timeval| t.sec as f64 + (t.usec & 0xffff_ffff) as f64 / 1e6;
        Some(Usage { user: secs(&r.utime), system: secs(&r.stime), max_rss: r.maxrss })
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working_set: usize,
        working_set: usize,
        rest: [usize; 6],
    }

    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, cb: u32) -> i32;
        fn GetProcessTimes(process: *mut c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }

    pub fn memory_kb() -> Option<u64> {
        let mut c =
            Counters { cb: std::mem::size_of::<Counters>() as u32, page_faults: 0, peak_working_set: 0, working_set: 0, rest: [0; 6] };
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        (ok != 0).then_some(c.working_set as u64 / 1024)
    }

    pub fn cpu_seconds() -> Option<f64> {
        let (mut a, mut b, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) };
        // In units of 100 ns.
        (ok != 0).then_some((kernel + user) as f64 / 1e7)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_its_own_numbers() {
        let _ = START.set(Instant::now());
        let mut p = Probe::default();
        p.tick();
        assert!(p.started.is_some());
        assert!(p.mb.is_none(), "the first frame only notes the start time");
        p.tick();
        assert!(p.mb.is_some_and(|m| m > 0 && m < 10_000), "{:?}", p.mb);
        assert!(cpu_seconds().is_some_and(|s| s >= 0.0));
    }
}
