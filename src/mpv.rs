//! The video engine: mpv, the free player, used as a library. It is never part of the download:
//! the system's own copy is loaded when the first video starts, so people who never watch one
//! here pay nothing. mpv draws each picture into an off-screen texture with the same graphics
//! context as the window, and the window copies it where the player sits.
//!
//! Nothing here waits for mpv: commands are sent without waiting, and what the player shows
//! (time, length, tracks…) arrives as events, so a slow server never freezes the window.
use eframe::egui;
use eframe::egui_glow::{CallbackFn, Painter};
use eframe::glow::{self, HasContext as _};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// Finds OpenGL functions by name (eframe hands this out at start).
pub type Finder = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

type Handle = *mut c_void;
type Wake = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct GlInit {
    find: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    find_ctx: *mut c_void,
    /// Only read by mpv before 0.35.
    extra: *const c_char,
}

#[repr(C)]
struct Fbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    format: c_int,
}

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    reply: u64,
    data: *mut c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

// From mpv's client.h and render.h; these numbers are part of its stable interface.
const FORMAT_STRING: c_int = 1;
const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_END_FILE: c_int = 7;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PROPERTY: c_int = 22;
const PARAM_API: c_int = 1;
const PARAM_GL_INIT: c_int = 2;
const PARAM_FBO: c_int = 3;
const PARAM_FLIP_Y: c_int = 4;
const PARAM_WAYLAND: c_int = 9;
const PARAM_BLOCK: c_int = 12;
const UPDATE_FRAME: u64 = 1;

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The functions used from libmpv.
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            /// Kept loaded for as long as the app runs: unloading a library with threads isn't safe.
            _lib: libloading::Library,
        }

        impl Api {
            /// # Safety
            /// `lib` must be libmpv, whose functions have these types.
            unsafe fn new(lib: libloading::Library) -> Result<Api, libloading::Error> {
                $(let $name = *lib.get(concat!("mpv_", stringify!($name), "\0").as_bytes())?;)*
                Ok(Api { $($name,)* _lib: lib })
            }
        }
    };
}

api! {
    create: fn() -> Handle;
    initialize: fn(Handle) -> c_int;
    terminate_destroy: fn(Handle);
    set_option_string: fn(Handle, *const c_char, *const c_char) -> c_int;
    command_async: fn(Handle, u64, *const *const c_char) -> c_int;
    observe_property: fn(Handle, u64, *const c_char, c_int) -> c_int;
    wait_event: fn(Handle, f64) -> *mut Event;
    set_wakeup_callback: fn(Handle, Option<Wake>, *mut c_void);
    error_string: fn(c_int) -> *const c_char;
    render_context_create: fn(*mut Handle, Handle, *mut Param) -> c_int;
    render_context_set_update_callback: fn(Handle, Option<Wake>, *mut c_void);
    render_context_update: fn(Handle) -> u64;
    render_context_render: fn(Handle, *mut Param) -> c_int;
    render_context_free: fn(Handle);
    client_api_version: fn() -> std::ffi::c_ulong;
    stream_cb_add_ro: fn(Handle, *const c_char, *mut c_void, OpenStream) -> c_int;
}

/// From mpv's stream_cb.h: how it reads what this app loads ahead.
#[repr(C)]
struct StreamInfo {
    cookie: *mut c_void,
    read: Option<unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64>,
    seek: Option<unsafe extern "C" fn(*mut c_void, i64) -> i64>,
    size: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Since version 1.106 of its interface.
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}

type OpenStream = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;

/// The reader, and what stops it. Apart, because mpv stops it from another thread while it reads.
struct Stream {
    reader: Mutex<crate::ahead::Reader>,
    stop: crate::ahead::Stop,
}

unsafe extern "C" fn stream_open(_: *mut c_void, uri: *mut c_char, info: *mut StreamInfo) -> c_int {
    const LOADING_FAILED: c_int = -13;
    // SAFETY: mpv passes its own C string and a struct to fill in.
    unsafe {
        let Some(reader) = CStr::from_ptr(uri).to_str().ok().and_then(crate::ahead::open) else { return LOADING_FAILED };
        let stop = reader.stop();
        (*info).cookie = Box::into_raw(Box::new(Stream { reader: Mutex::new(reader), stop })).cast();
        (*info).read = Some(stream_read);
        (*info).seek = Some(stream_seek);
        (*info).size = Some(stream_size);
        (*info).close = Some(stream_close);
        (*info).cancel = Some(stream_cancel);
    }
    0
}

/// # Safety
/// `cookie` must come from `stream_open` and not be closed yet, as mpv promises.
unsafe fn stream<'a>(cookie: *mut c_void) -> &'a Stream {
    unsafe { &*cookie.cast::<Stream>() }
}

unsafe extern "C" fn stream_read(cookie: *mut c_void, buf: *mut c_char, len: u64) -> i64 {
    // SAFETY: mpv owns `len` bytes at `buf`; zeroed first, so they are never read unset.
    let (s, buf) = unsafe {
        buf.write_bytes(0, len as usize);
        (stream(cookie), std::slice::from_raw_parts_mut(buf.cast::<u8>(), len as usize))
    };
    let got = s.reader.lock().unwrap_or_else(|e| e.into_inner()).read(buf);
    got.map_or(-1, |n| n as i64)
}

unsafe extern "C" fn stream_seek(cookie: *mut c_void, to: i64) -> i64 {
    let s = unsafe { stream(cookie) };
    s.reader.lock().unwrap_or_else(|e| e.into_inner()).seek(to.max(0) as u64) as i64
}

unsafe extern "C" fn stream_size(cookie: *mut c_void) -> i64 {
    let s = unsafe { stream(cookie) };
    s.reader.lock().unwrap_or_else(|e| e.into_inner()).size() as i64
}

unsafe extern "C" fn stream_cancel(cookie: *mut c_void) {
    unsafe { stream(cookie) }.stop.now();
}

unsafe extern "C" fn stream_close(cookie: *mut c_void) {
    // SAFETY: made by `Box::into_raw` in `stream_open`; mpv closes it once and last.
    drop(unsafe { Box::from_raw(cookie.cast::<Stream>()) });
}

/// Where libmpv may be. On Windows and macOS only full paths, so a stray file in the current
/// folder is never loaded.
fn places() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        let names = ["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"];
        let own = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from));
        let data = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Tidyfold"));
        for dir in own.into_iter().chain(data) {
            v.extend(names.iter().map(|n| dir.join(n)));
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/lib", "/usr/local/lib", "/opt/local/lib"] {
        v.extend(["libmpv.2.dylib", "libmpv.dylib"].iter().map(|n| PathBuf::from(dir).join(n)));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    v.extend(["libmpv.so.2", "libmpv.so.1"].map(PathBuf::from));
    v
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Api> = OnceLock::new();
    if let Some(a) = API.get() {
        return Some(a);
    }
    // Not remembered when it's missing: people install mpv while Tidyfold is open.
    let found = places().into_iter().find_map(|p| {
        // SAFETY: these names belong to libmpv, and `Api` matches its published interface.
        unsafe { Api::new(libloading::Library::new(&p).ok()?).ok() }
    })?;
    Some(API.get_or_init(|| found))
}

/// Is mpv on this computer? (Loads it, so only ask when a video or the setting needs it.)
pub fn available() -> bool {
    api().is_some()
}

/// How to add mpv here, for Settings and the player's empty state.
pub fn how_to_add() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("Download libmpv-2.dll from mpv.io and put it in this folder", "%LOCALAPPDATA%\\Tidyfold")
    } else if cfg!(target_os = "macos") {
        ("Install mpv with Homebrew", "brew install mpv")
    } else {
        ("Install the mpv library", linux_command())
    }
}

fn linux_command() -> &'static str {
    let has = |p: &str| std::path::Path::new(p).exists();
    if has("/usr/bin/apt") {
        // The package was renamed when its interface went from 1 to 2.
        let old = std::fs::read_to_string("/etc/os-release").is_ok_and(|t| t.contains("jammy") || t.contains("bullseye"));
        if old {
            "sudo apt install libmpv1"
        } else {
            "sudo apt install libmpv2"
        }
    } else if has("/usr/bin/dnf") {
        "sudo dnf install mpv-libs"
    } else if has("/usr/bin/pacman") {
        "sudo pacman -S mpv"
    } else if has("/usr/bin/zypper") {
        "sudo zypper install libmpv2"
    } else {
        "Install \"mpv\" with your system's package manager"
    }
}

/// What the player knows about the video, kept up to date by mpv's events.
#[derive(Default, Clone, Debug)]
pub struct Now {
    pub time: f64,
    pub length: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    /// Read ahead up to this time.
    pub loaded_to: f64,
    /// Waiting for more of the file, and how full the buffer is (%).
    pub waiting: bool,
    pub waiting_percent: f64,
    pub seeking: bool,
    pub ended: bool,
    pub size: (f64, f64),
    pub title: String,
    /// mpv's lists, as JSON.
    pub tracks: String,
    pub chapters: String,
    pub chapter: f64,
    pub sub_delay: f64,
    /// Subtitle times are multiplied by this, before the delay.
    pub sub_speed: f64,
    pub audio_delay: f64,
    pub sub_scale: f64,
    pub looping: bool,
    /// "vaapi", "d3d11va"…: decoded by the graphics card. Empty or "no": by the processor.
    pub hardware: String,
    /// The first picture (or sound) is ready.
    pub loaded: bool,
    pub error: Option<String>,
}

const WATCHED: &[(&CStr, c_int)] = &[
    (c"time-pos", FORMAT_DOUBLE),
    (c"duration", FORMAT_DOUBLE),
    (c"pause", FORMAT_FLAG),
    (c"volume", FORMAT_DOUBLE),
    (c"mute", FORMAT_FLAG),
    (c"speed", FORMAT_DOUBLE),
    (c"demuxer-cache-time", FORMAT_DOUBLE),
    (c"paused-for-cache", FORMAT_FLAG),
    (c"cache-buffering-state", FORMAT_DOUBLE),
    (c"seeking", FORMAT_FLAG),
    (c"eof-reached", FORMAT_FLAG),
    (c"dwidth", FORMAT_DOUBLE),
    (c"dheight", FORMAT_DOUBLE),
    (c"media-title", FORMAT_STRING),
    (c"track-list", FORMAT_STRING),
    (c"chapter-list", FORMAT_STRING),
    (c"chapter", FORMAT_DOUBLE),
    (c"sub-delay", FORMAT_DOUBLE),
    (c"sub-speed", FORMAT_DOUBLE),
    (c"audio-delay", FORMAT_DOUBLE),
    (c"sub-scale", FORMAT_DOUBLE),
    (c"loop-file", FORMAT_STRING),
    (c"hwdec-current", FORMAT_STRING),
];

impl Now {
    fn number(&mut self, name: &str, v: f64) {
        match name {
            "time-pos" => self.time = v,
            "duration" => self.length = v,
            "volume" => self.volume = v,
            "speed" => self.speed = v,
            "demuxer-cache-time" => self.loaded_to = v,
            "cache-buffering-state" => self.waiting_percent = v,
            "dwidth" => self.size.0 = v,
            "dheight" => self.size.1 = v,
            "chapter" => self.chapter = v,
            "sub-delay" => self.sub_delay = v,
            "sub-speed" => self.sub_speed = v,
            "audio-delay" => self.audio_delay = v,
            "sub-scale" => self.sub_scale = v,
            _ => {}
        }
    }

    fn flag(&mut self, name: &str, v: bool) {
        match name {
            "pause" => self.paused = v,
            "mute" => self.muted = v,
            "paused-for-cache" => self.waiting = v,
            "seeking" => self.seeking = v,
            "eof-reached" => self.ended = v,
            _ => {}
        }
    }

    fn text(&mut self, name: &str, v: String) {
        match name {
            "media-title" => self.title = v,
            "track-list" => self.tracks = v,
            "chapter-list" => self.chapters = v,
            "loop-file" => self.looping = v != "no" && v != "0",
            "hwdec-current" => self.hardware = v,
            _ => {}
        }
    }
}

/// One player. Drop it to stop: its graphics parts are freed at the next painted frame.
pub struct Player {
    api: &'static Api,
    handle: Handle,
    screen: Arc<Mutex<Screen>>,
    /// What the callbacks point to: must outlive the handle.
    waker: *mut egui::Context,
    /// Commands kept until mpv has a renderer: opened before that, a video would have no picture.
    early: std::cell::RefCell<Vec<Vec<CString>>>,
    pub now: Now,
    /// This mpv can read films that Tidyfold loads ahead.
    pub reads_ahead: bool,
}

/// The part that needs the graphics context: mpv's renderer and the texture it draws into.
struct Screen {
    api: &'static Api,
    handle: Handle,
    render: Handle,
    waker: *mut egui::Context,
    find: Finder,
    /// The Wayland connection, which hardware decoding needs. Null elsewhere.
    wayland: *mut c_void,
    target: Option<(glow::Framebuffer, glow::Texture, i32, i32)>,
    failed: bool,
}

// SAFETY: mpv's functions may be called from any thread; the pointers are only used under the
// mutex, and the graphics calls only while painting, when the context is current.
unsafe impl Send for Screen {}

/// Players that were closed, waiting for a painted frame to free their graphics parts.
static CLOSED: Mutex<Vec<Arc<Mutex<Screen>>>> = Mutex::new(Vec::new());

/// Called by mpv from its own threads, when it has something new.
unsafe extern "C" fn wake(ctx: *mut c_void) {
    // SAFETY: `ctx` is the `waker` of a player that is still open (see `Screen::free`).
    unsafe { (*ctx.cast::<egui::Context>()).request_repaint() };
}

unsafe extern "C" fn find_gl(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: `ctx` is the Finder passed in `GlInit`, alive during the call; `name` is a C string.
    unsafe { (*ctx.cast::<Finder>())(CStr::from_ptr(name)).cast_mut() }
}

impl Player {
    /// Starts mpv without opening anything yet. `None`: it isn't on this computer or won't start.
    pub fn new(ctx: &egui::Context, find: Finder, wayland: *mut c_void, options: &[(&str, &str)]) -> Option<Player> {
        let api = api()?;
        // SAFETY: plain calls in the order mpv's documentation gives; the handle is checked.
        unsafe {
            let handle = (api.create)();
            if handle.is_null() {
                return None;
            }
            let base = [
                ("vo", "libmpv"),
                ("hwdec", "auto-safe"),
                // Only what this app sets: no config files, scripts or web page readers.
                ("config", "no"),
                ("load-scripts", "no"),
                ("ytdl", "no"),
                ("terminal", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("audio-client-name", "Tidyfold"),
                // Stay on the last picture at the end; the app decides what comes next.
                ("keep-open", "yes"),
                // Read ahead, with a cap on memory, and open the next video early.
                ("cache", "yes"),
                ("cache-secs", "120"),
                ("demuxer-max-bytes", "96MiB"),
                ("demuxer-max-back-bytes", "32MiB"),
                ("prefetch-playlist", "yes"),
                ("network-timeout", "15"),
                ("sub-auto", "fuzzy"),
                // Never SDL, mpv's last resort for sound on Linux: it catches the signal that asks
                // the app to quit, and keeps a whole core busy. No sound system: play in silence.
                // Set twice, for versions that don't know PipeWire.
                ("ao", if cfg!(target_os = "linux") { "pulse,alsa,null" } else { "" }),
                ("ao", if cfg!(target_os = "linux") { "pipewire,pulse,alsa,null" } else { "" }),
            ];
            for (k, v) in base.iter().chain(options) {
                if let (Ok(k), Ok(v)) = (CString::new(*k), CString::new(*v)) {
                    // An option this version doesn't know is simply skipped.
                    (api.set_option_string)(handle, k.as_ptr(), v.as_ptr());
                }
            }
            if (api.initialize)(handle) < 0 {
                (api.terminate_destroy)(handle);
                return None;
            }
            // Older versions have a shorter `StreamInfo`; there, films come straight from the server.
            let reads_ahead = (api.client_api_version)() >= (1 << 16 | 106)
                && CString::new(crate::ahead::SCHEME)
                    .is_ok_and(|n| (api.stream_cb_add_ro)(handle, n.as_ptr(), std::ptr::null_mut(), stream_open) >= 0);
            for (name, format) in WATCHED {
                (api.observe_property)(handle, 0, name.as_ptr(), *format);
            }
            let waker = Box::into_raw(Box::new(ctx.clone()));
            (api.set_wakeup_callback)(handle, Some(wake), waker.cast());
            let screen = Screen { api, handle, render: std::ptr::null_mut(), waker, find, wayland, target: None, failed: false };
            let now = Now { volume: 100.0, speed: 1.0, sub_scale: 1.0, sub_speed: 1.0, ..Default::default() };
            Some(Player { api, handle, screen: Arc::new(Mutex::new(screen)), waker, early: Default::default(), now, reads_ahead })
        }
    }

    /// Sends a command, e.g. `["seek", "10"]`, without waiting for it.
    pub fn send(&self, words: &[&str]) {
        let Ok(owned) = words.iter().map(|w| CString::new(*w)).collect::<Result<Vec<_>, _>>() else { return };
        if self.drawable() {
            self.send_now(&owned);
        } else {
            self.early.borrow_mut().push(owned);
        }
    }

    fn drawable(&self) -> bool {
        !self.screen.lock().unwrap_or_else(|e| e.into_inner()).render.is_null()
    }

    fn send_now(&self, owned: &[CString]) {
        let mut args: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        args.push(std::ptr::null());
        // SAFETY: a null-ended list of C strings, which mpv copies before returning.
        unsafe { (self.api.command_async)(self.handle, 0, args.as_ptr()) };
    }

    pub fn set(&self, name: &str, value: &str) {
        self.send(&["set", name, value]);
    }

    /// Plays a path or address, from `start` seconds in.
    pub fn open(&mut self, what: &str, start: f64) {
        self.now = Now {
            volume: self.now.volume,
            muted: self.now.muted,
            speed: self.now.speed,
            sub_scale: self.now.sub_scale,
            sub_delay: self.now.sub_delay,
            sub_speed: self.now.sub_speed,
            looping: self.now.looping,
            ..Default::default()
        };
        self.set("start", &if start > 0.0 { format!("{start:.2}") } else { "none".into() });
        self.send(&["loadfile", what, "replace"]);
        self.set("pause", "no");
    }

    /// Takes in what happened since the last frame.
    pub fn poll(&mut self) {
        if !self.early.borrow().is_empty() && self.drawable() {
            for words in self.early.take() {
                self.send_now(&words);
            }
        }
        loop {
            // SAFETY: with no waiting time it returns at once; the event is valid until the next
            // call, and its data has the type its id and format say.
            unsafe {
                let e = &*(self.api.wait_event)(self.handle, 0.0);
                match e.id {
                    0 => break,
                    EVENT_FILE_LOADED => {
                        self.now.loaded = true;
                        self.now.error = None;
                    }
                    EVENT_END_FILE if !e.data.is_null() => {
                        let end = &*e.data.cast::<EndFile>();
                        if end.reason == 4 {
                            let text = CStr::from_ptr((self.api.error_string)(end.error)).to_string_lossy();
                            self.now.error = Some(text.into_owned());
                        }
                    }
                    EVENT_PROPERTY if !e.data.is_null() => {
                        let p = &*e.data.cast::<Property>();
                        let name = CStr::from_ptr(p.name).to_string_lossy();
                        match p.format {
                            FORMAT_DOUBLE => self.now.number(&name, *p.data.cast::<f64>()),
                            FORMAT_FLAG => self.now.flag(&name, *p.data.cast::<c_int>() != 0),
                            FORMAT_STRING => {
                                let text = CStr::from_ptr(*p.data.cast::<*const c_char>()).to_string_lossy();
                                self.now.text(&name, text.into_owned());
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Draws the picture into `rect`.
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let screen = self.screen.clone();
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(CallbackFn::new(move |info, painter| {
                screen.lock().unwrap_or_else(|e| e.into_inner()).paint(&info, painter);
            })),
        });
    }

    /// The graphics card or driver can't show video this way.
    pub fn failed(&self) -> bool {
        self.screen.lock().unwrap_or_else(|e| e.into_inner()).failed
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.send(&["stop"]);
        CLOSED.lock().unwrap_or_else(|e| e.into_inner()).push(self.screen.clone());
        // SAFETY: `waker` lives until `Screen::free`.
        unsafe { (*self.waker).request_repaint() };
    }
}

impl Screen {
    /// Makes mpv's renderer; it needs the graphics context, so it happens while painting.
    fn start(&mut self) -> bool {
        let mut init = GlInit { find: find_gl, find_ctx: (&raw mut self.find).cast(), extra: std::ptr::null() };
        let mut params = vec![
            Param { kind: PARAM_API, data: c"opengl".as_ptr().cast_mut().cast() },
            Param { kind: PARAM_GL_INIT, data: (&raw mut init).cast() },
        ];
        if !self.wayland.is_null() {
            params.push(Param { kind: PARAM_WAYLAND, data: self.wayland });
        }
        params.push(Param { kind: 0, data: std::ptr::null_mut() });
        // SAFETY: a zero-ended list whose values outlive the call, with the context current.
        unsafe {
            if (self.api.render_context_create)(&raw mut self.render, self.handle, params.as_mut_ptr()) < 0 {
                self.render = std::ptr::null_mut();
                return false;
            }
            (self.api.render_context_set_update_callback)(self.render, Some(wake), self.waker.cast());
            (*self.waker).request_repaint(); // the kept commands can go now
        }
        true
    }

    fn paint(&mut self, info: &egui::PaintCallbackInfo, painter: &Painter) {
        if self.failed {
            return;
        }
        if self.render.is_null() && !self.start() {
            self.failed = true;
            return;
        }
        let gl = painter.gl();
        let at = info.viewport_in_pixels();
        let (w, h) = (at.width_px.max(1), at.height_px.max(1));
        // SAFETY: called while egui paints, so the context is current; every object used is ours,
        // and egui puts its own state back after a callback.
        unsafe {
            let fresh = (self.api.render_context_update)(self.render) & UPDATE_FRAME != 0;
            let resized = self.target.is_none_or(|t| (t.2, t.3) != (w, h));
            if resized && !self.resize(gl, w, h) {
                self.failed = true;
                return;
            }
            let Some((fbo, ..)) = self.target else { return };
            if fresh || resized {
                let mut to = Fbo { fbo: fbo.0.get() as c_int, w, h, format: 0 };
                let (mut flip, mut block): (c_int, c_int) = (1, 0);
                let mut params = [
                    Param { kind: PARAM_FBO, data: (&raw mut to).cast() },
                    Param { kind: PARAM_FLIP_Y, data: (&raw mut flip).cast() },
                    // Never hold up the window to hit a picture's exact time.
                    Param { kind: PARAM_BLOCK, data: (&raw mut block).cast() },
                    Param { kind: 0, data: std::ptr::null_mut() },
                ];
                (self.api.render_context_render)(self.render, params.as_mut_ptr());
            }
            let clip = info.clip_rect_in_pixels();
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(clip.left_px, clip.from_bottom_px, clip.width_px, clip.height_px);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, painter.intermediate_fbo());
            let (x, y) = (at.left_px, at.from_bottom_px);
            gl.blit_framebuffer(0, 0, w, h, x, y, x + w, y + h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
        }
    }

    /// # Safety
    /// The graphics context must be current.
    unsafe fn resize(&mut self, gl: &glow::Context, w: i32, h: i32) -> bool {
        unsafe {
            self.drop_target(gl);
            let (Ok(tex), Ok(fbo)) = (gl.create_texture(), gl.create_framebuffer()) else { return false };
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            let none = glow::PixelUnpackData::Slice(None);
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, none);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            let ok = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            self.target = Some((fbo, tex, w, h));
            ok
        }
    }

    /// # Safety
    /// The graphics context must be current.
    unsafe fn drop_target(&mut self, gl: &glow::Context) {
        if let Some((fbo, tex, ..)) = self.target.take() {
            unsafe {
                gl.delete_framebuffer(fbo);
                gl.delete_texture(tex);
            }
        }
    }

    /// Frees everything, in the order mpv asks for: its renderer first, then the player.
    ///
    /// # Safety
    /// The graphics context must be current, and this must be the last use of the player.
    unsafe fn free(&mut self, gl: &glow::Context) -> std::thread::JoinHandle<()> {
        unsafe {
            (self.api.set_wakeup_callback)(self.handle, None, std::ptr::null_mut());
            if !self.render.is_null() {
                (self.api.render_context_set_update_callback)(self.render, None, std::ptr::null_mut());
                (self.api.render_context_free)(self.render);
                self.render = std::ptr::null_mut();
            }
            self.drop_target(gl);
            // Closing can take a moment (a slow server): not on the window's thread.
            struct Last(&'static Api, Handle, *mut egui::Context);
            // SAFETY: nothing else uses the handle or the waker any more.
            unsafe impl Send for Last {}
            let last = Last(self.api, self.handle, self.waker);
            std::thread::spawn(move || {
                let last = last;
                (last.0.terminate_destroy)(last.1);
                drop(Box::from_raw(last.2));
            })
        }
    }
}

/// Frees closed players. Call once a frame, after everything else is drawn.
pub fn tidy_up(painter: &egui::Painter) {
    if CLOSED.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        return;
    }
    let rect = egui::Rect::from_min_size(painter.clip_rect().min, egui::vec2(1.0, 1.0));
    painter.add(egui::PaintCallback { rect, callback: Arc::new(CallbackFn::new(|_, painter| drop(free_closed(painter.gl())))) });
}

/// Frees closed players now. The graphics context must be current (while painting, or at exit).
fn free_closed(gl: &glow::Context) -> Vec<std::thread::JoinHandle<()>> {
    let closed = std::mem::take(&mut *CLOSED.lock().unwrap_or_else(|e| e.into_inner()));
    // SAFETY: the context is current, and each one's `Player` is gone.
    closed.iter().map(|screen| unsafe { screen.lock().unwrap_or_else(|e| e.into_inner()).free(gl) }).collect()
}

/// At exit: frees the last player and gives it a moment to finish, so its threads don't outlive
/// the program's own clean-up. A server that doesn't answer isn't waited for.
pub fn finish(gl: &glow::Context) {
    let going = free_closed(gl);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while going.iter().any(|t| !t.is_finished()) && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
