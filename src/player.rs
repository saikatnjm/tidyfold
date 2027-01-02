//! The video player: fills the window (or the screen) with the picture, and puts its controls on
//! top while the mouse moves. Off until it's turned on in Settings. The engine is in `mpv`.
//! Always dark, whatever the theme: light controls around a film are tiring.
use crate::films::Json;
use crate::kinds;
use crate::mpv::{self, Finder, Now};
use crate::subs::{self, Cue, Fit, Sub, Want};
use crate::theme::{self, Pal};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Key, Modifiers, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

/// One thing to play: a file, or an address on a server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub name: String,
    /// What mpv opens. May hold a server's password: never shown, saved or logged.
    pub open: String,
    /// The same without a password: remembers where you stopped.
    pub key: String,
    /// A subtitle file fetched for it.
    pub subtitles: Option<PathBuf>,
    /// The same film elsewhere, for when this one won't play.
    pub spares: Vec<Clip>,
    /// The film's name, when it's known better than from the file.
    pub title: Option<String>,
    /// The library's name for the film, and its year.
    pub film: Option<String>,
    pub year: Option<u16>,
    /// "English · Dual audio · DHAKA-FLIX", to tell copies apart.
    pub about: String,
    /// A place in `library::QUALITIES`, by its name; 0: it doesn't say.
    pub quality: u8,
    /// In bytes; 0: not known.
    pub size: u64,
    /// The film's rating and genres.
    pub fact: Option<crate::ratings::Fact>,
}

/// A video that was watched to the end.
pub struct Seen {
    pub key: String,
    pub title: String,
    pub url: String,
}

/// Where a video was stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub key: String,
    pub time: f64,
    pub length: f64,
    pub when: i64,
}

impl Mark {
    /// How much has been watched, 0 to 1.
    pub fn share(&self) -> f32 {
        if self.length > 0.0 {
            (self.time / self.length).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }
}

impl Clip {
    pub fn file(path: &Path) -> Clip {
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let full = path.to_string_lossy().into_owned();
        Clip { name, open: full.clone(), key: full, ..Default::default() }
    }

    /// Where to load it ahead from: one whole file on a server, not a live stream.
    pub fn source(&self) -> Option<crate::ahead::Source> {
        if self.local().is_some()
            || kinds::of(Path::new(&self.name), false) != kinds::Kind::Video
            || crate::ahead::refused().contains(&self.key)
        {
            return None;
        }
        let host = self.open.split_once("://")?.1.split('/').next()?;
        let (user, password) = host.rsplit_once('@').map_or(("", ""), |(login, _)| login.split_once(':').unwrap_or((login, "")));
        Some(crate::ahead::Source { url: self.key.clone(), user: crate::watch::decode(user), password: crate::watch::decode(password) })
    }

    fn local(&self) -> Option<&Path> {
        (!self.key.contains("://")).then(|| Path::new(&self.key))
    }
}

/// What the window should do after a frame of the player.
pub enum Ask {
    /// Open the current video with the system's own player.
    Elsewhere(PathBuf),
    Say(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Subtitles,
    Sound,
    Speed,
    List,
    Copies,
    Picture,
    About,
}

/// When to stop by itself.
#[derive(Clone, Copy, PartialEq)]
enum Sleep {
    At(f64),
    /// After this video.
    End,
}

/// Looking for subtitles on the internet.
#[derive(Default)]
enum Online {
    #[default]
    Not,
    Looking(Receiver<Result<Vec<Sub>, String>>),
    Found(Vec<Sub>),
    Failed(String),
}

pub struct Cinema {
    find: Option<Finder>,
    wayland: *mut c_void,
    player: Option<mpv::Player>,
    /// A second, silent player for the small picture over the seek bar.
    peek: Option<(mpv::Player, String, f64)>,
    list: Vec<Clip>,
    at: usize,
    menu: Option<Menu>,
    /// When the mouse last moved or a key was pressed.
    awake_at: f64,
    /// Where the seek bar is being dragged to.
    drag: Option<f64>,
    /// A short word in the middle after a key ("+10 s", "Volume 60%").
    flash: Option<(String, f64)>,
    full: bool,
    /// The window's size before it became a small one.
    small: Option<egui::Vec2>,
    marks: Marks,
    /// Continue where you stopped (a switch in Settings).
    pub resume: bool,
    /// Load servers' films ahead on disk (a switch in Settings).
    pub read_ahead: bool,
    /// The video on screen is read that way.
    through: bool,
    /// Play the next one by itself.
    pub go_on: bool,
    moved_on: bool,
    saved_at: f64,
    awake: StayAwake,
    /// Whether subtitles are above the controls; None right after a player is made.
    lifted: Option<bool>,
    volume: f64,
    /// Since when the video has been waiting for the server.
    stuck: Option<f64>,
    /// Choices kept between videos.
    taste: Taste,
    /// Where fetched subtitles go.
    subs_dir: Option<PathBuf>,
    online: Online,
    getting: Option<Receiver<Result<PathBuf, String>>>,
    /// "Add by itself" had its turn for this video.
    tried: bool,
    /// The search under way is its doing: the best one found is added.
    by_itself: bool,
    /// The lines of the subtitle on screen, by its file.
    lines: Option<(String, Vec<Cue>)>,
    reading: Option<(String, Receiver<Vec<Cue>>)>,
    /// Lines the person tapped, and when they heard them.
    heard: Vec<(f64, f64)>,
    /// Screenshot mode: where the mouse is on the seek bar.
    hover: Option<f32>,
    posed_from: Option<f64>,
    /// When the next episode starts by itself.
    leaving: Option<f64>,
    /// Watched to the end, for the Movies page to note.
    pub seen: Vec<Seen>,
    /// The person's playlists, and what they put on one from here.
    pub lists: Vec<String>,
    pub keep: Vec<(String, Seen)>,
    /// The video is on Watch later; and one to put there, or take off.
    pub later: bool,
    pub wait: Option<Seen>,
    sleep: Option<Sleep>,
    /// Play from here to there, again and again.
    part: (Option<f64>, Option<f64>),
    /// The picture turned, in degrees.
    turned: u16,
    abouts: crate::about::Abouts,
}

const FIRST_VOLUME: f64 = 60.0;

/// Sound settings: kept name, name on screen, mpv's filter.
const TONES: [(&str, &str, &str); 5] = [
    ("", "As it is", ""),
    ("voices", "Clear voices", "lavfi=[highpass=f=90,equalizer=f=2600:t=q:w=0.9:g=6]"),
    ("bass", "More bass", "lavfi=[bass=g=7:f=110]"),
    ("treble", "More treble", "lavfi=[treble=g=6:f=6000]"),
    ("night", "Night: quiet and loud parts closer", "lavfi=[dynaudnorm=f=150:g=7:p=0.7]"),
];

/// Seconds to say no before the next episode.
const LEAVE: f64 = 10.0;

/// A server that sends nothing for this long is given up when there's another copy.
const PATIENCE: f64 = 20.0;

impl Cinema {
    pub fn new(cc: &eframe::CreationContext<'_>, marks: Option<PathBuf>) -> Cinema {
        let taste = Taste::load(marks.as_ref().map(|m| m.with_file_name("player-choices")));
        Cinema {
            find: cc.get_proc_address.clone(),
            wayland: wayland(cc),
            player: None,
            peek: None,
            list: Vec::new(),
            at: 0,
            menu: None,
            awake_at: 0.0,
            drag: None,
            flash: None,
            full: false,
            small: None,
            subs_dir: marks.as_ref().map(|m| m.with_file_name("watch").join("subtitles")),
            online: Online::Not,
            getting: None,
            tried: false,
            by_itself: false,
            lines: None,
            reading: None,
            heard: Vec::new(),
            hover: None,
            posed_from: None,
            leaving: None,
            seen: Vec::new(),
            lists: Vec::new(),
            keep: Vec::new(),
            later: false,
            wait: None,
            sleep: None,
            part: (None, None),
            turned: 0,
            abouts: crate::about::Abouts::new(marks.as_ref().map(|m| m.with_file_name("watch").join("about")).unwrap_or_default()),
            marks: Marks::load(marks),
            resume: true,
            read_ahead: true,
            through: false,
            go_on: true,
            moved_on: false,
            saved_at: 0.0,
            awake: StayAwake::default(),
            lifted: None,
            // As loud as last time; the first time, not at full.
            volume: taste.get("volume").and_then(|v| v.parse().ok()).filter(|v| (5.0..=130.0).contains(v)).unwrap_or(FIRST_VOLUME),
            taste,
            stuck: None,
        }
    }

    /// What the lists know the video on screen by.
    pub fn shelf_key(&self) -> &str {
        self.list.get(self.at).map_or("", |c| c.film.as_deref().unwrap_or(&c.key))
    }

    fn entry(&self) -> Seen {
        let clip = &self.list[self.at];
        Seen { key: self.shelf_key().into(), title: named(clip).unwrap_or_else(|| stem(&clip.name)), url: clip.key.clone() }
    }

    fn for_later(&mut self, ctx: &egui::Context) {
        self.wait = Some(self.entry());
        self.say(ctx, if self.later { "Taken off Watch later" } else { "Saved in Watch later" });
        self.later = !self.later;
    }

    /// The menu with the playlists is open.
    pub fn wants_lists(&self) -> bool {
        self.menu == Some(Menu::List)
    }

    pub fn open(&self) -> bool {
        !self.list.is_empty()
    }

    /// Plays `list[at]`; the rest is what comes next.
    pub fn play(&mut self, ctx: &egui::Context, list: Vec<Clip>, at: usize) {
        self.keep_mark();
        self.list = list;
        self.menu = None;
        if self.list.is_empty() {
            return;
        }
        if self.player.is_none() {
            if let Some(find) = self.find.clone() {
                let volume = self.volume.to_string();
                // Test pictures are taken in silence.
                let mut options = vec![("volume", volume.as_str()), ("volume-max", "130")];
                if std::env::var_os("TIDYFOLD_SHOT").is_some() {
                    options.push(("ao", "null"));
                }
                self.player = mpv::Player::new(ctx, find, self.wayland, &options);
                self.lifted = None;
                self.look();
                self.equalize();
            }
        }
        self.start(ctx, at.min(self.list.len() - 1));
    }

    fn start(&mut self, ctx: &egui::Context, at: usize) {
        self.start_from(ctx, at, None);
    }

    /// Goes on with another copy of the same film, from the same moment. False: there is none.
    fn next_copy(&mut self, ctx: &egui::Context) -> bool {
        if self.list[self.at].spares.is_empty() {
            return false;
        }
        self.take_copy(ctx, 0, false);
        self.say(ctx, "That copy wouldn't play. Trying another");
        true
    }

    /// Changes to the spare copy `n`; the one until now is kept as a spare, or dropped.
    fn take_copy(&mut self, ctx: &egui::Context, n: usize, keep: bool) {
        let clip = &mut self.list[self.at];
        let old = Clip { spares: Vec::new(), ..clip.clone() };
        let mut next = clip.spares.remove(n);
        next.spares = std::mem::take(&mut clip.spares);
        if keep {
            next.spares.insert(0, old);
        }
        next.title = clip.title.take();
        (next.film, next.year, next.fact) = (clip.film.take(), clip.year, clip.fact);
        if next.subtitles.is_none() {
            next.subtitles = clip.subtitles.take();
        }
        // One that never opened says nothing about where the person was.
        let time = self.player.as_ref().map_or(0.0, |p| p.now.time).max(if self.resume { self.marks.get(&clip.key) } else { 0.0 });
        self.list[self.at] = next;
        self.start_from(ctx, self.at, Some(time));
    }

    fn start_from(&mut self, ctx: &egui::Context, at: usize, time: Option<f64>) {
        self.at = at;
        self.stuck = None;
        self.moved_on = false;
        self.drag = None;
        self.peek = None;
        self.awake_at = ctx.input(|i| i.time);
        let from = time.unwrap_or_else(|| if self.resume { self.marks.get(&self.list[at].key) } else { 0.0 });
        if from > 0.0 {
            self.say(ctx, format!("Continuing from {}", clock(from)));
        }
        (self.online, self.getting, self.tried, self.lines, self.reading) = (Online::Not, None, false, None, None);
        self.heard.clear();
        self.leaving = None;
        (self.part, self.turned) = ((None, None), 0);
        let clip = &mut self.list[at];
        if clip.size == 0 {
            clip.size = clip.local().and_then(|p| p.metadata().ok()).map_or(0, |m| m.len());
        }
        // The subtitle and its timing from last time.
        if let Some(f) = self.taste.get(&format!("sub {}", clip.key)).map(PathBuf::from).filter(|f| f.is_file()) {
            clip.subtitles = Some(f);
        }
        let fit = self.taste.fit(&clip.key);
        if let Some(pl) = &mut self.player {
            (pl.now.sub_delay, pl.now.sub_speed) = (fit.delay, fit.speed);
            pl.set("sub-delay", &fit.delay.to_string());
            pl.set("sub-speed", &fit.speed.to_string());
            for (what, plain) in [("ab-loop-a", "no"), ("ab-loop-b", "no"), ("video-rotate", "0")] {
                pl.set(what, plain);
            }
            pl.set("alang", self.taste.get("sound").unwrap_or_default());
            pl.send(&["change-list", "sub-files", "clr", ""]);
            if let Some(f) = &self.list[at].subtitles {
                pl.send(&["change-list", "sub-files", "append", &f.to_string_lossy()]);
            }
            let able = self.read_ahead && pl.reads_ahead;
            let place = |c: &Clip| c.source().filter(|_| able).map(|s| crate::ahead::address(&s));
            let ahead = place(&self.list[at]);
            self.through = ahead.is_some();
            // What's on disk needn't be in memory too.
            pl.set("demuxer-max-bytes", if self.through { "32MiB" } else { "96MiB" });
            pl.set("demuxer-max-back-bytes", if self.through { "8MiB" } else { "32MiB" });
            // On a slow server one longer wait is better than many short ones.
            pl.set("cache-pause-wait", if self.through { "4" } else { "1" });
            pl.open(ahead.as_ref().unwrap_or(&self.list[at].open), from);
            // Waits behind this one, so mpv opens it early and there's no gap.
            if let Some(next) = self.list.get(at + 1).filter(|_| self.go_on) {
                pl.send(&["loadfile", place(next).as_ref().unwrap_or(&next.open), "append"]);
            }
        }
        ctx.request_repaint();
    }

    fn step(&mut self, ctx: &egui::Context, by: isize) {
        let to = self.at as isize + by;
        if (0..self.list.len() as isize).contains(&to) {
            self.keep_mark();
            self.start(ctx, to as usize);
        }
    }

    pub fn close(&mut self, ctx: &egui::Context) {
        self.keep_mark();
        self.marks.save();
        self.player = None;
        self.peek = None;
        self.list.clear();
        self.menu = None;
        self.awake.set(false);
        if self.full {
            self.set_full(ctx, false);
        }
        self.set_small(ctx, false);
        ctx.request_repaint();
    }

    /// At exit: the window is already going, so only what must be saved or stopped.
    pub fn shut(&mut self) {
        self.keep_mark();
        self.marks.save();
        self.awake.set(false);
        self.peek = None;
        self.player = None;
    }

    /// Screenshot mode only: the video has been on screen for a moment. `TIDYFOLD_PLAY_AT` jumps
    /// there first, and `TIDYFOLD_PLAY_MENU` opens a menu (0 to 6).
    pub fn posed(&mut self, ctx: &egui::Context) -> bool {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        self.awake_at = ctx.input(|i| i.time);
        let Some(pl) = self.player.as_ref() else { return ctx.cumulative_frame_nr() > 40 };
        if pl.now.error.is_some() {
            return true;
        }
        if !pl.now.loaded {
            return false;
        }
        if let Some(n) = std::env::var("TIDYFOLD_PLAY_MENU").ok().and_then(|m| m.parse::<usize>().ok()) {
            self.menu = [Menu::Subtitles, Menu::Sound, Menu::Speed, Menu::List, Menu::Copies, Menu::Picture, Menu::About].get(n).copied();
        }
        let at = std::env::var("TIDYFOLD_PLAY_AT").ok().and_then(|t| t.parse().ok()).unwrap_or(0.0);
        if self.posed_from.is_none() {
            self.posed_from = Some(at);
            if at > 0.0 {
                pl.send(&["seek", &at.to_string(), "absolute+exact"]);
            }
            return false;
        }
        // `TIDYFOLD_PLAY_FOR`: how long to play first; `TIDYFOLD_PLAY_HOVER`: the mouse at this share
        // of the seek bar.
        let long = std::env::var("TIDYFOLD_PLAY_FOR").ok().and_then(|t| t.parse().ok()).unwrap_or(1.5);
        self.hover = std::env::var("TIDYFOLD_PLAY_HOVER").ok().and_then(|t| t.parse().ok());
        !pl.now.seeking && pl.now.time >= at + long && pl.now.time < at + long + 20.0
    }

    pub fn marks(&self) -> Vec<Mark> {
        if self.resume {
            self.marks.recent()
        } else {
            Vec::new()
        }
    }

    /// Forgets where every video was stopped.
    pub fn forget(&mut self) {
        self.marks.all.clear();
        self.marks.changed = true;
        self.marks.save();
    }

    /// Forgets where one video was stopped.
    pub fn forget_one(&mut self, key: &str) {
        self.marks.changed |= self.marks.all.remove(key).is_some();
        self.marks.save();
    }

    /// The picture as the person set it, all done by the graphics card. Lucid mode is a sharper one
    /// with a little more colour, on top of that.
    fn look(&self) {
        let Some(pl) = &self.player else { return };
        let lucid = self.taste.on("lucid");
        pl.set("sharpen", if lucid { "0.6" } else { "0" });
        for (what, more) in [("brightness", 1), ("contrast", 6), ("saturation", 12), ("gamma", 0)] {
            let v = self.own(what) + if lucid { more } else { 0 };
            pl.set(what, &v.clamp(-100, 100).to_string());
        }
        pl.set("panscan", if self.taste.on("fill") { "1" } else { "0" });
    }

    fn own(&self, what: &str) -> i32 {
        self.taste.get(what).and_then(|v| v.parse().ok()).unwrap_or(0).clamp(-60, 60)
    }

    fn equalize(&self) {
        let Some(pl) = &self.player else { return };
        let on = self.taste.get("equalizer").unwrap_or_default();
        pl.set("af", TONES.iter().find(|t| t.0 == on).map_or("", |t| t.2));
    }

    fn flip_lucid(&mut self, ctx: &egui::Context) {
        let on = !self.taste.on("lucid");
        self.taste.set("lucid", if on { "yes" } else { "" });
        self.taste.save();
        self.look();
        self.say(ctx, if on { "Lucid mode: a sharper picture" } else { "Lucid mode off" });
    }

    /// The first time marks where the part starts, then where it ends, then lets go.
    fn mark_part(&mut self, ctx: &egui::Context) {
        let Some(pl) = &self.player else { return };
        let now = pl.now.time;
        let (part, words) = match self.part {
            (None, _) => ((Some(now), None), format!("Repeat from {}. Press B where it should end", clock(now))),
            (Some(a), None) if now > a + 0.5 => ((Some(a), Some(now)), format!("Repeating {} to {}", clock(a), clock(now))),
            _ => ((None, None), "Repeat off".into()),
        };
        self.part = part;
        for (what, t) in [("ab-loop-a", part.0), ("ab-loop-b", part.1)] {
            pl.set(what, &t.map_or("no".into(), |t| format!("{t:.3}")));
        }
        self.say(ctx, words);
    }

    fn doze(&mut self, ctx: &egui::Context) {
        self.sleep = None;
        if let Some(pl) = &mut self.player {
            pl.set("pause", "yes");
            pl.now.paused = true;
        }
        self.keep_mark();
        self.marks.save();
        self.say(ctx, "Sleep timer: paused");
    }

    fn keep_mark(&mut self) {
        if let (Some(pl), Some(clip), true) = (&self.player, self.list.get(self.at), self.resume) {
            if pl.now.loaded {
                self.marks.set(&clip.key, pl.now.time, pl.now.length);
            }
        }
        let (Some(pl), Some(clip)) = (&self.player, self.list.get(self.at)) else { return };
        if !pl.now.loaded {
            return;
        }
        self.taste.set("volume", &format!("{:.0}", self.volume));
        self.taste.keep_fit(&clip.key, Fit { delay: pl.now.sub_delay, speed: pl.now.sub_speed });
        self.taste.save();
        let long = pl.now.length > 300.0 && kinds::of(Path::new(&clip.name), false) == kinds::Kind::Video;
        if long && Marks::finished(pl.now.time, pl.now.length) && self.resume {
            let key = clip.film.clone().unwrap_or_else(|| clip.key.clone());
            let title = named(clip).unwrap_or_else(|| stem(&clip.name));
            if self.seen.last().is_none_or(|s| s.key != key) {
                self.seen.push(Seen { key, title, url: clip.key.clone() });
            }
            // The next episode waits under "Continue watching".
            if let Some(next) = self.list.get(self.at + 1).filter(|n| episode(&clip.name).is_some() && episode(&n.name).is_some()) {
                self.marks.up_next(&next.key);
            }
        }
    }

    /// A small window that stays above the others, or back again.
    fn set_small(&mut self, ctx: &egui::Context, on: bool) {
        use egui::ViewportCommand as To;
        if on == self.small.is_some() {
            return;
        }
        if on {
            if self.full {
                self.set_full(ctx, false);
            }
            self.small = Some(ctx.content_rect().size());
            self.menu = None;
            ctx.send_viewport_cmd(To::MinInnerSize(vec2(320.0, 180.0)));
            ctx.send_viewport_cmd(To::InnerSize(vec2(480.0, 270.0)));
            ctx.send_viewport_cmd(To::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                // Wayland lets no app do this by itself.
                self.say(ctx, "To keep it on top: Alt+Space, then Always on Top");
            }
        } else if let Some(size) = self.small.take() {
            ctx.send_viewport_cmd(To::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd(To::InnerSize(size));
            ctx.send_viewport_cmd(To::MinInnerSize(vec2(620.0, 440.0)));
        }
    }

    fn set_full(&mut self, ctx: &egui::Context, on: bool) {
        if on {
            self.set_small(ctx, false);
        }
        self.full = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn say(&mut self, ctx: &egui::Context, text: impl Into<String>) {
        self.flash = Some((text.into(), ctx.input(|i| i.time) + 1.2));
        ctx.request_repaint_after(std::time::Duration::from_millis(1250));
    }

    fn seek(&mut self, ctx: &egui::Context, by: f64) {
        if let Some(pl) = &self.player {
            pl.send(&["seek", &by.to_string(), "relative+exact"]);
        }
        self.say(ctx, format!("{}{} s", if by < 0.0 { "−" } else { "+" }, by.abs()));
    }

    fn louder(&mut self, ctx: &egui::Context, by: f64) {
        let Some(pl) = &mut self.player else { return };
        let v = (pl.now.volume + by).clamp(0.0, 130.0);
        pl.now.volume = v; // so holding the key adds up before mpv answers
        pl.set("volume", &v.to_string());
        if pl.now.muted {
            pl.set("mute", "no");
        }
        self.volume = v;
        self.say(ctx, format!("Volume {v:.0}%"));
    }

    fn set_speed(&mut self, ctx: &egui::Context, to: f64) {
        let to = (to.clamp(0.25, 4.0) * 100.0).round() / 100.0;
        if let Some(pl) = &mut self.player {
            pl.now.speed = to;
            pl.set("speed", &to.to_string());
        }
        self.say(ctx, format!("{to}×"));
    }

    /// Saves the picture on screen beside the system's other pictures.
    fn snap(&mut self, ctx: &egui::Context) -> Option<Ask> {
        let pl = self.player.as_ref()?;
        let dir = crate::places::Std::Pictures.path();
        let _ = std::fs::create_dir_all(&dir);
        let stem = Path::new(&self.list[self.at].name).file_stem()?.to_string_lossy().replace(['/', '\\', ':'], " ");
        let time = clock(pl.now.time).replace(':', ".");
        let to = (1..)
            .map(|n| dir.join(if n == 1 { format!("{stem} {time}.png") } else { format!("{stem} {time} ({n}).png") }))
            .find(|p| !p.exists())?;
        pl.send(&["screenshot-to-file", &to.to_string_lossy(), "video"]);
        self.say(ctx, "Picture saved");
        Some(Ask::Say(format!("Saved “{}” in Pictures", to.file_name()?.to_string_lossy())))
    }

    fn keys(&mut self, ctx: &egui::Context) -> Option<Ask> {
        let hit = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let plain = |k: Key| hit(Modifiers::NONE, k);
        let now = self.player.as_ref().map(|p| p.now.clone()).unwrap_or_default();
        if plain(Key::Escape) {
            if self.menu.take().is_some() {
            } else if self.full {
                self.set_full(ctx, false);
            } else {
                self.close(ctx);
            }
            return None;
        }
        if plain(Key::F) || plain(Key::F11) {
            self.set_full(ctx, !self.full);
        }
        if plain(Key::I) {
            self.set_small(ctx, self.small.is_none());
        }
        if plain(Key::Space) || plain(Key::K) {
            self.toggle();
        }
        // The Shift ones first: a plain key would take them too.
        if hit(Modifiers::SHIFT, Key::ArrowLeft) {
            self.seek(ctx, -60.0);
        }
        if hit(Modifiers::SHIFT, Key::ArrowRight) {
            self.seek(ctx, 60.0);
        }
        for (k, by) in [(Key::ArrowLeft, -5.0), (Key::ArrowRight, 5.0), (Key::J, -10.0), (Key::L, 10.0)] {
            if plain(k) {
                self.seek(ctx, by);
            }
        }
        for (k, by) in [(Key::ArrowUp, 5.0), (Key::ArrowDown, -5.0)] {
            if plain(k) {
                self.louder(ctx, by);
            }
        }
        if plain(Key::N) || plain(Key::PageDown) {
            self.step(ctx, 1);
        }
        if plain(Key::P) || plain(Key::PageUp) {
            self.step(ctx, -1);
        }
        if plain(Key::OpenBracket) {
            self.set_speed(ctx, now.speed - 0.25);
        }
        if plain(Key::CloseBracket) {
            self.set_speed(ctx, now.speed + 0.25);
        }
        if plain(Key::C) {
            self.flip_lucid(ctx);
        }
        if plain(Key::B) {
            self.mark_part(ctx);
        }
        if plain(Key::W) {
            self.for_later(ctx);
        }
        if plain(Key::O) {
            self.menu = if self.menu == Some(Menu::About) { None } else { Some(Menu::About) };
        }
        if plain(Key::Backspace) {
            self.set_speed(ctx, 1.0);
        }
        let mut word = None;
        if let Some(pl) = &self.player {
            if plain(Key::M) {
                pl.set("mute", if now.muted { "no" } else { "yes" });
                word = Some(if now.muted { "Sound on" } else { "Muted" }.to_string());
            }
            if plain(Key::Period) {
                pl.send(&["frame-step"]);
            }
            if plain(Key::Comma) {
                pl.send(&["frame-back-step"]);
            }
            if plain(Key::V) {
                let on = tracks(&now.tracks, "sub").iter().any(|t| t.on);
                pl.set("sid", if on { "no" } else { "auto" });
                word = Some(if on { "Subtitles off" } else { "Subtitles on" }.into());
            }
            for (k, by) in [(Key::Z, -0.1), (Key::X, 0.1), (Key::G, -0.1), (Key::H, 0.1)] {
                if plain(k) {
                    pl.set("sub-delay", &format!("{:.1}", now.sub_delay + by));
                    word = Some(format!("Subtitles {:+.1} s", now.sub_delay + by));
                }
            }
            let digits = [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            for (n, k) in digits.into_iter().enumerate() {
                if plain(k) {
                    pl.send(&["seek", &(n * 10).to_string(), "absolute-percent"]);
                }
            }
        }
        if let Some(w) = word {
            self.say(ctx, w);
        }
        if plain(Key::S) {
            return self.snap(ctx);
        }
        None
    }

    fn toggle(&mut self) {
        let Some(pl) = &mut self.player else { return };
        if pl.now.ended {
            pl.send(&["seek", "0", "absolute"]);
            pl.set("pause", "no");
        } else {
            pl.set("pause", if pl.now.paused { "no" } else { "yes" });
            pl.now.paused = !pl.now.paused;
        }
    }

    /// Draws the player over the whole window. Call instead of everything else while `open`.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Ask> {
        let ctx = ui.ctx().clone();
        let p = theme::pal_for(true);
        let time = ctx.input(|i| i.time);
        if let Some(pl) = &mut self.player {
            pl.poll();
        }
        if ctx.input(|i| i.pointer.is_moving() || i.pointer.any_down() || !i.events.is_empty() && i.keys_down.iter().next().is_some()) {
            self.awake_at = time;
        }
        let mut ask = self.keys(&ctx);
        if !self.open() {
            return ask;
        }
        let area = ui.available_rect_before_wrap();
        ui.painter().rect_filled(area, CornerRadius::ZERO, Color32::BLACK);
        let Some(now) = self.player.as_ref().map(|p| p.now.clone()) else {
            return self.missing(ui, area, &p).or(ask);
        };

        // Another copy, when this one can't be played or its server has gone quiet.
        let quiet = now.error.is_none() && !now.paused && !now.ended && (!now.loaded || now.waiting);
        self.stuck = if quiet { self.stuck.or(Some(time)) } else { None };
        // Reading ahead can end early or be refused; the server itself is worth one try.
        let cut = now.ended && now.length > 0.0 && now.time < now.length - 60.0;
        if self.through && (now.error.is_some() || cut) {
            crate::ahead::refused().insert(self.list[self.at].key.clone());
            self.start_from(&ctx, self.at, Some(now.time.max(self.marks.get(&self.list[self.at].key))));
            return ask;
        }
        if (now.error.is_some() || self.stuck.is_some_and(|since| time - since > PATIENCE)) && self.next_copy(&ctx) {
            return ask;
        }
        if quiet {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }

        // The end: the next one, unless it was turned off or this is the last.
        if now.ended && now.loaded && !self.moved_on {
            self.moved_on = true;
            if self.sleep == Some(Sleep::End) {
                self.doze(&ctx);
            } else if self.go_on && !now.looping && self.at + 1 < self.list.len() {
                // After a film or an episode, a moment to say no; short clips just go on.
                if now.length > 600.0 {
                    self.leaving = Some(time + LEAVE);
                    self.keep_mark();
                } else {
                    self.step(&ctx, 1);
                }
            }
        }
        if !now.ended {
            self.leaving = None;
        }
        if self.leaving.is_some_and(|t| time >= t) {
            self.step(&ctx, 1);
            return ask;
        }
        if matches!(self.sleep, Some(Sleep::At(t)) if time >= t) {
            self.doze(&ctx);
        }
        self.poll_subs(&ctx, &now);
        // Every so often, so a crash loses little.
        if time - self.saved_at > 20.0 {
            self.saved_at = time;
            self.keep_mark();
            self.marks.save();
        }
        let playing = now.loaded && !now.paused && !now.ended;
        self.awake.set(playing);

        // The picture. A click pauses, a double click is full screen.
        let resp = ui.interact(area, egui::Id::unique("cinema"), Sense::click());
        if let Some(pl) = &self.player {
            pl.paint(ui.painter(), area);
        }
        // Out of the dark when it opens.
        let k = crate::widgets::appear(&ctx, egui::Id::unique("cinema-in"), 0, 0.4);
        if k < 1.0 {
            ui.painter().rect_filled(area, CornerRadius::ZERO, Color32::from_black_alpha(((1.0 - k) * 255.0) as u8));
        }
        if resp.double_clicked() {
            self.toggle(); // undoes the first click's pause
            self.set_full(&ctx, !self.full);
        } else if resp.clicked() && self.menu.take().is_none() {
            self.toggle();
        }
        let wheel = ctx.input(|i| i.smooth_scroll_delta().y);
        if resp.hovered() && wheel.abs() > 0.5 {
            self.louder(&ctx, f64::from(wheel.signum()) * 2.0);
        }

        if let Some(e) = now.error.clone().or_else(|| self.player.as_ref().is_some_and(mpv::Player::failed).then(|| "graphics".into())) {
            ask = self.trouble(ui, area, &p, &e).or(ask);
        } else if !now.loaded || now.waiting || (now.seeking && !now.paused) {
            let c = area.center();
            ui.put(Rect::from_center_size(c, vec2(44.0, 44.0)), egui::Spinner::new().size(40.0).color(Color32::WHITE));
            if now.waiting && now.waiting_percent > 0.0 {
                label(ui.painter(), c + vec2(0.0, 40.0), Align2::CENTER_CENTER, &format!("{:.0}%", now.waiting_percent), 13.0);
            }
            // Why it takes so long, and what could help.
            if let Some(words) = self.stuck.filter(|s| time - s > 4.0).and_then(|_| self.pace(&now)) {
                label(ui.painter(), c + vec2(0.0, 62.0), Align2::CENTER_CENTER, &words, 13.0);
                if !self.list[self.at].spares.is_empty() {
                    let r = Rect::from_center_size(c + vec2(0.0, 94.0), vec2(150.0, 32.0));
                    let b = egui::Button::new(RichText::new("Try another copy").color(Color32::WHITE)).fill(p.accent_deep);
                    if ui.put(r, b).clicked() {
                        self.menu = Some(Menu::Copies);
                    }
                }
            }
        }
        // A sound file has no picture: say what's playing.
        if now.loaded && now.size.0 < 1.0 && now.error.is_none() && !tracks(&now.tracks, "video").iter().any(|t| t.on) {
            icon(
                ui.painter(),
                Rect::from_center_size(area.center() - vec2(0.0, 24.0), egui::Vec2::splat(crate::icons::LARGE)),
                Icon::Note,
                p.accent,
            );
            label(ui.painter(), area.center() + vec2(0.0, 44.0), Align2::CENTER_CENTER, &now.title, 17.0);
        }

        // Controls: there while the mouse moves, when paused, or with a menu open.
        let show = !playing || self.menu.is_some() || self.drag.is_some() || time - self.awake_at < 2.5;
        let k = ctx.animate_bool_with_time(egui::Id::unique("cinema-bar"), show, theme::anim(0.22));
        // Subtitles move up out of the controls' way.
        if self.lifted != Some(show) {
            if let Some(pl) = &self.player {
                self.lifted = Some(show);
                let clear = 100.0 - 100.0 * 100.0 / area.height().max(200.0);
                pl.set("sub-pos", &format!("{:.0}", if show { clear } else { 100.0 }));
            }
        }
        if let Some(at) = self.leaving {
            self.next_up(ui, area, &p, at - time);
        }
        if show {
            ctx.request_repaint_after(std::time::Duration::from_millis(400));
        } else {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        if k > 0.0 {
            ui.scope(|ui| {
                ui.set_opacity(k * k * (3.0 - 2.0 * k));
                ask = self.bars(ui, area, &p, &now).or(ask.take());
            });
        }
        if let Some((text, until)) = &self.flash {
            let left = (*until - time) as f32;
            if left > 0.0 {
                let painter = ui.painter().clone();
                let g =
                    painter.layout_no_wrap(text.clone(), FontId::proportional(18.0), Color32::WHITE.gamma_multiply((left * 4.0).min(1.0)));
                let at = Rect::from_center_size(pos2(area.center().x, area.top() + 84.0), g.size() + vec2(32.0, 18.0));
                painter.rect_filled(at, CornerRadius::same(12), Color32::from_black_alpha((170.0 * (left * 4.0).min(1.0)) as u8));
                painter.galley(at.center() - g.size() / 2.0, g, Color32::WHITE);
            }
        }
        ask
    }

    fn bars(&mut self, ui: &mut egui::Ui, area: Rect, p: &Pal, now: &Now) -> Option<Ask> {
        let ctx = ui.ctx().clone();
        let mut ask = None;
        shade(ui.painter(), Rect::from_min_size(area.min, vec2(area.width(), 90.0)), true);
        shade(ui.painter(), Rect::from_min_max(pos2(area.left(), area.bottom() - 150.0), area.max), false);

        // Top: back, and what's playing.
        let back = Rect::from_min_size(area.min + vec2(14.0, 12.0), vec2(38.0, 38.0));
        if button(ui, back, Icon::Back, "Back to your files (Esc)", true) {
            self.close(&ctx);
            return None;
        }
        let name = self.list[self.at].name.clone();
        let title = if let Some(t) = named(&self.list[self.at]) {
            t
        } else if now.title.is_empty() || stem(&now.title) == stem(&name) || now.title.contains("://") {
            stem(&name)
        } else {
            now.title.clone()
        };
        let later = Rect::from_min_size(pos2(area.right() - 52.0, back.top()), back.size());
        let tip = if self.later { "On Watch later: take it off (W)" } else { "Watch later (W)" };
        if button(ui, later, if self.later { Icon::Saved } else { Icon::Later }, tip, true) {
            self.for_later(&ctx);
        }
        let clip = Rect::from_min_max(back.right_top() + vec2(10.0, 0.0), pos2(later.left() - 10.0, back.bottom()));
        label(&ui.painter().with_clip_rect(clip), clip.left_center(), Align2::LEFT_CENTER, &title, 16.0);

        // The seek bar.
        let bar = Rect::from_min_max(pos2(area.left() + 24.0, area.bottom() - 84.0), pos2(area.right() - 24.0, area.bottom() - 60.0));
        self.seek_bar(ui, bar, p, now);

        // The row of buttons, left and right.
        let y = area.bottom() - 34.0;
        let mut x = area.left() + 21.0;
        let mut next = |w: f32| {
            let r = Rect::from_center_size(pos2(x + w / 2.0, y), vec2(w, 38.0));
            x += w + 4.0;
            r
        };
        let many = self.list.len() > 1;
        if many && button(ui, next(38.0), Icon::Previous, "Previous (P)", self.at > 0) {
            self.step(&ctx, -1);
        }
        if button(ui, next(38.0), Icon::Less, "Back 10 seconds (J)", now.loaded) {
            self.seek(&ctx, -10.0);
        }
        let main = if now.ended {
            Icon::Again
        } else if now.paused {
            Icon::Play
        } else {
            Icon::Pause
        };
        if button(ui, next(46.0), main, if now.paused || now.ended { "Play (Space)" } else { "Pause (Space)" }, now.loaded) {
            self.toggle();
        }
        if button(ui, next(38.0), Icon::More, "Forward 10 seconds (L)", now.loaded) {
            self.seek(&ctx, 10.0);
        }
        if many && button(ui, next(38.0), Icon::Next, "Next (N)", self.at + 1 < self.list.len()) {
            self.step(&ctx, 1);
        }
        let quiet = now.muted || now.volume < 1.0;
        if button(ui, next(38.0), if quiet { Icon::Mute } else { Icon::Volume }, "Mute (M)", true) {
            if let Some(pl) = &self.player {
                pl.set("mute", if now.muted { "no" } else { "yes" });
            }
        }
        if area.width() > 620.0 {
            let r = next(84.0).shrink2(vec2(0.0, 6.0));
            let resp =
                ui.interact(r, egui::Id::unique("cinema-volume"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if let Some(at) = resp.interact_pointer_pos() {
                let v = f64::from(((at.x - r.left()) / r.width()).clamp(0.0, 1.0)) * 100.0;
                self.volume = v;
                if let Some(pl) = &mut self.player {
                    pl.now.volume = v;
                    pl.set("volume", &v.to_string());
                    pl.set("mute", "no");
                }
            }
            let share = if now.muted { 0.0 } else { (now.volume / 100.0).clamp(0.0, 1.0) as f32 };
            track(ui.painter(), r, share, 1.0, p, resp.hovered());
        }
        let text = format!("{} / {}", clock(self.drag.unwrap_or(now.time)), clock(now.length));
        let at = next(10.0).left_center() + vec2(8.0, 0.0);
        label(ui.painter(), at, Align2::LEFT_CENTER, &text, 13.5);
        let taken = at.x + ui.painter().layout_no_wrap(text, FontId::proportional(13.5), Color32::WHITE).size().x + 12.0;

        let mut x = area.right() - 21.0;
        let mut next = |w: f32| {
            let r = Rect::from_center_size(pos2(x - w / 2.0, y), vec2(w, 38.0));
            x -= w + 4.0;
            r
        };
        if button(ui, next(38.0), if self.full { Icon::Window } else { Icon::Full }, "Full screen (F)", true) {
            self.set_full(&ctx, !self.full);
        }
        // In the small window only this one is left of the buttons on the right: there is no room.
        let tip = if self.small.is_some() { "Back to the big window (I)" } else { "Small window (I)" };
        if button(ui, next(38.0), Icon::Small, tip, true) {
            self.set_small(&ctx, self.small.is_none());
        }
        if area.width() < 600.0 {
            return ask;
        }
        // From the right, with what is given up last when the window is narrow (the highest stays).
        let mut all = vec![
            (Icon::List, "Playlist", Some(Menu::List), 5),
            (Icon::Quality, "Quality: which copy this is, and the others", Some(Menu::Copies), 8),
            (Icon::Info, "About this film (O)", Some(Menu::About), 6),
            (Icon::Speed, "Speed, repeat and sleep timer", Some(Menu::Speed), 4),
            (Icon::Fix, "Picture", Some(Menu::Picture), 3),
            (Icon::Note, "Sound", Some(Menu::Sound), 7),
            (Icon::Subtitles, "Subtitles", Some(Menu::Subtitles), 9),
            (Icon::Camera, "Save this picture (S)", None, 1),
        ];
        let seen = now.size.0 > 0.0;
        all.retain(|b| seen || !matches!(b.0, Icon::Quality | Icon::Fix | Icon::Camera));
        let wide = |i: Icon| if i == Icon::Quality { 58.0 } else { 38.0 };
        let room = area.right() - 21.0 - 84.0 - taken;
        while all.iter().map(|b| wide(b.0) + 4.0).sum::<f32>() > room {
            let Some(least) = all.iter().map(|b| b.3).min() else { break };
            all.retain(|b| b.3 != least);
        }
        let mut snap = false;
        for (i, tip, m, _) in all {
            let r = next(wide(i));
            let hit = if i == Icon::Quality {
                let q = crate::library::measured(now.size.0, now.size.1);
                words(ui, r, crate::library::QUALITIES[q as usize], tip)
            } else {
                button(ui, r, i, tip, m.is_some() || now.loaded)
            };
            match m {
                Some(m) if hit => self.menu = if self.menu == Some(m) { None } else { Some(m) },
                None => snap = hit,
                _ => {}
            }
        }
        if snap {
            ask = self.snap(&ctx);
        }
        if let Some(m) = self.menu {
            self.menu_ui(&ctx, area, p, now, m);
        }
        ask
    }

    fn seek_bar(&mut self, ui: &mut egui::Ui, bar: Rect, p: &Pal, now: &Now) {
        let ctx = ui.ctx().clone();
        let long = now.length > 0.0;
        let resp = ui.interact(bar, egui::Id::unique("cinema-seek"), if long { Sense::click_and_drag() } else { Sense::hover() });
        let to_time = |x: f32| f64::from(((x - bar.left()) / bar.width()).clamp(0.0, 1.0)) * now.length;
        if let (Some(at), true) = (resp.interact_pointer_pos(), long) {
            let t = to_time(at.x);
            if self.drag.is_none_or(|d| (d - t).abs() > 0.05) {
                if let Some(pl) = &self.player {
                    // Quick jumps while dragging, the exact spot on letting go.
                    pl.send(&["seek", &t.to_string(), "absolute+keyframes"]);
                }
            }
            self.drag = Some(t);
        }
        if resp.drag_stopped() || resp.clicked() {
            if let (Some(t), Some(pl)) = (self.drag.take(), &mut self.player) {
                pl.now.time = t;
                pl.send(&["seek", &t.to_string(), "absolute+exact"]);
            }
        }
        let share = |t: f64| if long { (t / now.length).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let hot = resp.hovered() || self.drag.is_some();
        let on_disk = self.through.then(|| crate::ahead::status(&self.list[self.at].key)).flatten();
        let ready = share(now.loaded_to).max(on_disk.map_or(0.0, |f| f.ready_to() as f32));
        track(ui.painter(), bar, share(self.drag.unwrap_or(now.time)), ready, p, hot);
        for (_, t) in chapters(&now.chapters) {
            if t > 0.5 && long {
                let x = bar.left() + bar.width() * share(t);
                ui.painter().line_segment(
                    [pos2(x, bar.center().y - 4.0), pos2(x, bar.center().y + 4.0)],
                    Stroke::new(2.0, Color32::from_black_alpha(190)),
                );
            }
        }
        // The part that repeats.
        if let ((Some(a), b), true) = (self.part, long) {
            let x = |t: f64| bar.left() + bar.width() * share(t);
            let r = Rect::from_min_max(pos2(x(a), bar.center().y - 7.0), pos2(x(b.unwrap_or(a)) + 2.0, bar.center().y - 4.0));
            ui.painter().rect_filled(r, CornerRadius::same(1), Color32::WHITE);
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let Some(at) = resp
            .hover_pos()
            .or(resp.interact_pointer_pos())
            .or(self.hover.map(|h| pos2(bar.left() + bar.width() * h, bar.center().y)))
            .filter(|_| long)
        else {
            return;
        };
        let t = to_time(at.x);
        let mut text = clock(t);
        if let Some((name, _)) = chapters(&now.chapters).into_iter().rev().find(|(n, c)| *c <= t && !n.is_empty()) {
            text = format!("{text}  {name}");
        }
        // A small picture of that moment: from a file here, or a server's film that is read ahead.
        let picture = now.size.0 > 0.0 && (self.list[self.at].local().is_some() || self.through);
        let size = if picture { vec2(192.0, (192.0 * now.size.1 / now.size.0) as f32).min(vec2(192.0, 192.0)) } else { vec2(0.0, 0.0) };
        let x = at.x.clamp(bar.left() + size.x / 2.0, bar.right() - size.x / 2.0);
        if picture {
            let r = Rect::from_min_size(pos2(x - size.x / 2.0, bar.top() - size.y - 30.0), size);
            // On a server only once the mouse rests: each look is a request.
            let moving = self.through && ctx.input(|i| i.pointer.time_since_last_movement()) < 0.15;
            if !moving {
                self.peek_at(&ctx, t);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(160));
            }
            ui.painter().rect_filled(r.expand(2.0), CornerRadius::same(4), Color32::from_white_alpha(60));
            ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::BLACK);
            if let Some((peek, ..)) = &mut self.peek {
                peek.poll();
                peek.paint(ui.painter(), r);
            }
        }
        label(ui.painter(), pos2(x, bar.top() - 14.0), Align2::CENTER_CENTER, &text, 13.0);
    }

    fn peek_at(&mut self, ctx: &egui::Context, t: f64) {
        let clip = &self.list[self.at];
        let aside = clip.source().filter(|_| self.through).map(|s| crate::ahead::address(&s) + crate::ahead::ASIDE);
        let file = aside.unwrap_or_else(|| clip.open.clone());
        if self.peek.as_ref().is_none_or(|(_, f, _)| *f != file) {
            let quiet = [
                ("aid", "no"),
                ("sid", "no"),
                ("hwdec", "no"),
                ("hr-seek", "no"),
                ("audio-display", "no"),
                ("cache", if self.through { "no" } else { "auto" }),
                ("demuxer-readahead-secs", "0"),
                ("demuxer-max-bytes", "8MiB"),
                ("demuxer-max-back-bytes", "0"),
                ("vd-lavc-threads", "2"),
                ("vd-lavc-skiploopfilter", "all"),
            ];
            let Some(mut pl) = self.find.clone().and_then(|f| mpv::Player::new(ctx, f, self.wayland, &quiet)) else { return };
            pl.open(&file, t);
            pl.set("pause", "yes");
            self.peek = Some((pl, file, t));
            return;
        }
        if let Some((pl, _, at)) = &mut self.peek {
            if (*at - t).abs() > 0.5 && pl.now.loaded && !pl.now.seeking {
                *at = t;
                pl.send(&["seek", &t.to_string(), "absolute+keyframes"]);
            }
        }
    }

    fn menu_ui(&mut self, ctx: &egui::Context, area: Rect, p: &Pal, now: &Now, menu: Menu) {
        let max = (area.height() - 190.0).max(120.0);
        let place = egui::Area::new(egui::Id::unique("cinema-menu")).order(egui::Order::Foreground).pivot(Align2::RIGHT_BOTTOM);
        let k = crate::widgets::appear(ctx, egui::Id::unique("cinema-menu-in"), menu as u64, 0.22);
        place.fixed_pos(area.max - vec2(24.0, 96.0 - 10.0 * (1.0 - k))).show(ctx, |ui| {
            ui.set_opacity(k);
            *ui.visuals_mut() = theme::visuals(*p, true);
            egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(10).show(ui, |ui| {
                ui.set_width(if matches!(menu, Menu::Subtitles | Menu::Copies | Menu::About) { 380.0 } else { 300.0 });
                egui::ScrollArea::vertical().max_height(max).show(ui, |ui| match menu {
                    Menu::Subtitles => self.subtitles(ui, p, now),
                    Menu::Sound => self.sound(ui, p, now),
                    Menu::Speed => self.speeds(ui, p, now),
                    Menu::List => self.queue(ui, p),
                    Menu::Copies => self.copies(ui, p, now),
                    Menu::Picture => self.picture(ui, p),
                    Menu::About => self.about(ui, p, now),
                });
            });
        });
    }

    fn subtitles(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now) {
        let Some(pl) = &self.player else { return };
        head(ui, p, "Subtitles");
        let all = tracks(&now.tracks, "sub");
        if choice(ui, p, "Off", !all.iter().any(|t| t.on)) {
            pl.set("sid", "no");
        }
        for t in &all {
            if choice(ui, p, &t.label(), t.on) {
                pl.set("sid", &t.id.to_string());
            }
        }
        // Subtitle files beside the video that mpv didn't match by name.
        for f in self.list[self.at].local().map(beside).unwrap_or_default() {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !all.iter().any(|t| t.file.as_deref() == Some(&*f.to_string_lossy())) && choice(ui, p, &format!("Load {name}"), false) {
                pl.send(&["sub-add", &f.to_string_lossy(), "select"]);
            }
        }
        if let Some(on) = all.iter().find(|t| t.on) {
            head(ui, p, "Timing and size");
            nudge(ui, p, "Timing", &format!("{:+.1} s", now.sub_delay), |by| {
                pl.set("sub-delay", &format!("{:.1}", now.sub_delay + by * 0.1))
            });
            nudge(ui, p, "Size", &format!("{:.0}%", now.sub_scale * 100.0), |by| {
                pl.set("sub-scale", &format!("{:.1}", (now.sub_scale + by * 0.1).clamp(0.5, 3.0)));
            });
            if let Some(f) = on.file.clone() {
                self.tap(ui, p, now, &f);
            }
        }
        self.find_online(ui, p);
    }

    /// The lines around now: the one just heard is tapped, and the subtitle moves to fit.
    fn tap(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now, file: &str) {
        if self.lines.as_ref().is_none_or(|(f, _)| f != file) {
            if self.reading.as_ref().is_none_or(|(f, _)| f != file) {
                let (tx, rx) = channel();
                let (what, ctx) = (file.to_string(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let _ = tx.send(subs::read(&what));
                    ctx.request_repaint();
                });
                self.reading = Some((file.into(), rx));
                self.heard.clear();
            }
            if let Some(got) = self.reading.as_ref().and_then(|(_, rx)| rx.try_recv().ok()) {
                self.lines = Some((file.into(), got));
            }
        }
        let Some((_, lines)) = self.lines.as_ref().filter(|(f, l)| f == file && !l.is_empty()) else { return };
        ui.add_space(4.0);
        ui.label(
            RichText::new("Too early or too late? Tap the line you just heard. If it drifts off later, tap once more then.")
                .size(12.0)
                .color(p.muted),
        );
        let own = (now.time - now.sub_delay) / if now.sub_speed > 0.0 { now.sub_speed } else { 1.0 };
        let here = lines.partition_point(|c| c.at <= own);
        let mut tapped = None;
        for (i, c) in lines.iter().enumerate().skip(here.saturating_sub(4)).take(8) {
            let said: String = c.text.chars().take(90).collect();
            if choice(ui, p, &said, i + 1 == here) {
                tapped = Some(c.at);
            }
        }
        if let (Some(line), Some(pl)) = (tapped, &mut self.player) {
            // People tap a moment after the line starts.
            self.heard.push((line, now.time - 0.3));
            let f = subs::fit(&self.heard, Fit { delay: now.sub_delay, speed: now.sub_speed });
            (pl.now.sub_delay, pl.now.sub_speed) = (f.delay, f.speed);
            pl.set("sub-delay", &format!("{:.3}", f.delay));
            pl.set("sub-speed", &format!("{:.6}", f.speed));
        }
    }

    fn want(&self) -> Want {
        let clip = &self.list[self.at];
        let n = crate::films::read_name(&clip.name);
        let episode = n.episode.map(|e| (n.season.unwrap_or(1), e));
        let title = clip.title.clone().filter(|_| episode.is_none()).map(|t| t.split(" (").next().unwrap_or("").to_string());
        Want { title: title.unwrap_or(n.title), year: clip.year.or(n.year), episode, file: clip.name.clone() }
    }

    fn look_online(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let (want, ctx) = (self.want(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(subs::search(&want));
            ctx.request_repaint();
        });
        self.online = Online::Looking(rx);
    }

    fn get_online(&mut self, ctx: &egui::Context, s: Sub) {
        let Some(dir) = self.subs_dir.clone() else { return };
        let (tx, rx) = channel();
        let (episode, ctx) = (self.want().episode, ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(subs::download(&s, episode, &dir));
            ctx.request_repaint();
        });
        self.getting = Some(rx);
    }

    fn poll_subs(&mut self, ctx: &egui::Context, now: &Now) {
        // "Add by itself": once per video, when it has none in that language.
        let auto = self.taste.get("subtitles").filter(|l| !l.is_empty()).map(str::to_string);
        if let (Some(lang), false, true) = (&auto, self.tried, now.loaded && now.size.0 > 0.0) {
            self.tried = true;
            let name = subs::LANGUAGES.iter().find(|l| l.0 == lang).map_or("", |l| l.1);
            let has = self.list[self.at].subtitles.is_some() || tracks(&now.tracks, "sub").iter().any(|t| language(&t.lang) == name);
            if !has && now.length > 600.0 && !self.want().title.is_empty() {
                self.look_online(ctx);
                self.by_itself = true;
                self.heard.clear();
            }
        } else if now.loaded && auto.is_none() {
            self.tried = true;
        }
        if let Online::Looking(rx) = &self.online {
            if let Ok(got) = rx.try_recv() {
                self.online = got.map_or_else(Online::Failed, Online::Found);
                if let (Online::Found(all), Some(lang), true) = (&self.online, auto, std::mem::take(&mut self.by_itself)) {
                    if let Some(s) = all.iter().find(|s| s.lang == lang).cloned() {
                        self.get_online(ctx, s);
                    }
                }
            }
        }
        if let Some(got) = self.getting.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.getting = None;
            match got {
                Ok(f) => {
                    let path = f.to_string_lossy().into_owned();
                    let key = self.list[self.at].key.clone();
                    self.taste.set(&format!("sub {key}"), &path);
                    if let Some(pl) = &mut self.player {
                        pl.send(&["sub-add", &path, "select"]);
                        // The old timing was another file's.
                        (pl.now.sub_delay, pl.now.sub_speed) = (0.0, 1.0);
                        pl.set("sub-delay", "0");
                        pl.set("sub-speed", "1");
                    }
                    self.heard.clear();
                    self.taste.save();
                    self.say(ctx, "Subtitles added");
                }
                Err(e) => self.online = Online::Failed(e),
            }
        }
    }

    fn find_online(&mut self, ui: &mut egui::Ui, p: &Pal) {
        head(ui, p, "From the internet");
        let ctx = ui.ctx().clone();
        let (mut look, mut get) = (false, None);
        if self.getting.is_some() {
            ui.spinner();
        }
        match &self.online {
            Online::Not => {
                look = choice(ui, p, "Find Bangla and English subtitles", false);
                ui.label(RichText::new("Sends the film's name to SubSource and BanglaSubtitle.").size(11.5).color(p.muted));
            }
            Online::Looking(_) => _ = ui.spinner(),
            Online::Failed(e) => {
                ui.label(RichText::new(e).color(p.danger));
                look = choice(ui, p, "Try again", false);
            }
            Online::Found(all) if all.is_empty() => _ = ui.label(RichText::new("None found for this one.").color(p.muted)),
            Online::Found(all) => {
                for (code, name) in subs::LANGUAGES {
                    let mine: Vec<&Sub> = all.iter().filter(|s| s.lang == code).take(12).collect();
                    if !mine.is_empty() {
                        ui.label(RichText::new(name).size(12.0).color(p.muted));
                    }
                    for s in mine {
                        let sure = if s.exact { "✔ " } else { "" };
                        let short: String = s.name.chars().take(70).collect();
                        if choice(ui, p, &format!("{sure}{short}"), false) {
                            get = Some(s.clone());
                        }
                    }
                }
                ui.label(RichText::new("✔ named like this very file").size(11.5).color(p.muted));
            }
        }
        if look {
            self.by_itself = false;
            self.look_online(&ctx);
        }
        if let Some(s) = get {
            self.get_online(&ctx, s);
        }
        head(ui, p, "Add by itself when a film starts");
        let now = self.taste.get("subtitles").unwrap_or_default().to_string();
        for (code, name) in [("", "Never")].into_iter().chain(subs::LANGUAGES) {
            if choice(ui, p, name, now == code) {
                self.taste.set("subtitles", code);
                self.taste.save();
                self.tried = false;
            }
        }
    }

    fn copies(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now) {
        let clip = &self.list[self.at];
        let true_one = crate::library::measured(now.size.0, now.size.1);
        // The one on screen is known by its picture, the others by their names.
        let all: Vec<(&Clip, u8)> = [(clip, true_one)].into_iter().chain(clip.spares.iter().map(|c| (c, c.quality))).collect();
        let marks = crate::library::compare(&all.iter().map(|(c, q)| (*q, c.size)).collect::<Vec<_>>());
        head(ui, p, if all.len() > 1 { "Quality: pick a copy" } else { "Quality" });
        let mut to = None;
        for (i, ((c, q), mark)) in all.iter().zip(marks).enumerate() {
            let mut about = Vec::new();
            if c.size > 0 {
                about.push(crate::time::size(c.size));
                if now.length > 60.0 {
                    about.push(format!("needs {:.1} Mbit/s", c.size as f64 * 8.0 / 1e6 / now.length));
                }
            }
            about.push(if c.about.is_empty() { stem(&c.name) } else { c.about.clone() });
            if copy_row(ui, p, crate::library::grade(*q), mark, &about.join(" · "), i == 0) && i > 0 {
                to = Some(i - 1);
            }
        }
        if all.len() == 1 {
            ui.label(RichText::new("There is no other copy to change to.").size(12.0).color(p.muted));
        }
        if let Some(words) = self.pace(now) {
            ui.label(RichText::new(words).size(12.0).color(p.muted));
        }
        if let Some(n) = to {
            self.keep_mark();
            self.take_copy(&ui.ctx().clone(), n, true);
        }
    }

    fn picture(&mut self, ui: &mut egui::Ui, p: &Pal) {
        head(ui, p, "Picture");
        if choice(ui, p, "Lucid mode: sharper, more colour (C)", self.taste.on("lucid")) {
            self.flip_lucid(ui.ctx());
        }
        let fill = self.taste.on("fill");
        if choice(ui, p, "Fill the window: no black bars, edges cut", fill) {
            self.taste.set("fill", if fill { "" } else { "yes" });
            self.look();
        }
        let turned = if self.turned == 0 { String::new() } else { format!(" ({}°)", self.turned) };
        if choice(ui, p, &format!("Turn it{turned}"), self.turned > 0) {
            self.turned = (self.turned + 90) % 360;
            if let Some(pl) = &self.player {
                pl.set("video-rotate", &self.turned.to_string());
            }
        }
        let all = [("brightness", "Brightness"), ("contrast", "Contrast"), ("saturation", "Colour"), ("gamma", "Dark parts")];
        let mut to = None;
        for (what, name) in all {
            let v = self.own(what);
            nudge(ui, p, name, &format!("{v:+}"), |by| to = Some((what, v + by as i32 * 4)));
        }
        if let Some((what, v)) = to {
            self.taste.set(what, &if v == 0 { String::new() } else { v.clamp(-60, 60).to_string() });
            self.look();
        }
        if all.iter().any(|a| self.own(a.0) != 0) && choice(ui, p, "Back to normal", false) {
            all.iter().for_each(|a| self.taste.set(a.0, ""));
            self.look();
        }
        self.taste.save();
    }

    /// The film, then the file.
    fn about(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now) {
        let clip = &self.list[self.at];
        let mut title = named(clip).unwrap_or_else(|| stem(&clip.name));
        if let Some(y) = clip.year.filter(|y| !title.contains(&y.to_string())) {
            title += &format!(" ({y})");
        }
        ui.add(egui::Label::new(RichText::new(title).size(18.0).color(p.text)).wrap());
        if let Some(f) = &clip.fact {
            crate::watch::known_facts(ui, p, f);
            ui.add_space(4.0);
            match self.abouts.get(ui.ctx(), f.imdb) {
                crate::about::State::Here(a) => crate::about::show(ui, p, a, true),
                crate::about::State::Looking => _ = ui.spinner(),
                crate::about::State::Nothing => _ = ui.label(RichText::new("Its story isn't known.").size(12.0).color(p.muted)),
            }
        }
        ui.add_space(6.0);
        head(ui, p, "This video");
        let mut rows = vec![("File", clip.name.clone())];
        if now.size.0 > 0.0 {
            let q = crate::library::measured(now.size.0, now.size.1);
            rows.push(("Picture", format!("{} × {}, {}", now.size.0, now.size.1, crate::library::grade(q))));
        }
        if clip.size > 0 {
            let rate = if now.length > 1.0 { format!(", {:.1} Mbit/s", clip.size as f64 * 8.0 / 1e6 / now.length) } else { String::new() };
            rows.push(("Size", crate::time::size(clip.size) + &rate));
        }
        let names = |kind: &str| tracks(&now.tracks, kind).iter().map(Track::label).collect::<Vec<_>>().join(", ");
        rows.extend([("Sound", names("audio")), ("Subtitles", names("sub"))]);
        let by = if now.hardware.is_empty() || now.hardware == "no" { "the processor" } else { "the graphics card" };
        rows.push(("Decoded by", by.into()));
        for (what, value) in rows.iter().filter(|r| !r.1.is_empty()) {
            ui.add(egui::Label::new(RichText::new(format!("{what}: {value}")).size(12.5).color(p.muted)).wrap());
        }
    }

    /// "The server sends 1.2 Mbit/s, this film needs 2.4"
    fn pace(&self, now: &Now) -> Option<String> {
        let f = crate::ahead::status(&self.list[self.at].key).filter(|_| self.through)?;
        let (sends, needs) = (f.speed() * 8.0 / 1e6, f.size as f64 * 8.0 / 1e6 / now.length.max(1.0));
        (now.length > 0.0 && sends > 0.0).then(|| format!("The server sends {sends:.1} Mbit/s, this film needs {needs:.1}"))
    }

    fn next_up(&mut self, ui: &mut egui::Ui, area: Rect, p: &Pal, left: f64) {
        let Some(next) = self.list.get(self.at + 1) else { return };
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        let r = Rect::from_center_size(area.center(), vec2(420.0, 130.0));
        ui.painter().rect_filled(r, CornerRadius::same(14), Color32::from_black_alpha(200));
        label(
            ui.painter(),
            r.center_top() + vec2(0.0, 28.0),
            Align2::CENTER_CENTER,
            &format!("Next in {:.0} s", left.max(0.0).ceil()),
            14.0,
        );
        let name = named(next).unwrap_or_else(|| stem(&next.name));
        label(&ui.painter().with_clip_rect(r.shrink(14.0)), r.center_top() + vec2(0.0, 54.0), Align2::CENTER_CENTER, &name, 15.0);
        let b = |t: &str| egui::Button::new(RichText::new(t).color(Color32::WHITE));
        let ctx = ui.ctx().clone();
        if ui
            .put(Rect::from_center_size(r.center_bottom() + vec2(-68.0, -30.0), vec2(120.0, 32.0)), b("Play now").fill(p.accent_deep))
            .clicked()
        {
            self.step(&ctx, 1);
        } else if ui
            .put(
                Rect::from_center_size(r.center_bottom() + vec2(68.0, -30.0), vec2(120.0, 32.0)),
                b("Stay here").fill(Color32::from_gray(60)),
            )
            .clicked()
        {
            self.leaving = None;
        }
    }

    fn sound(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now) {
        let Some(pl) = &self.player else { return };
        head(ui, p, "Sound");
        let all = tracks(&now.tracks, "audio");
        if all.is_empty() {
            ui.label(RichText::new("This video has no sound").color(p.muted));
            return;
        }
        for t in &all {
            if choice(ui, p, &t.label(), t.on) {
                pl.set("aid", &t.id.to_string());
                // The next film starts in this language too.
                self.taste.set("sound", &t.lang);
                self.taste.save();
            }
        }
        nudge(ui, p, "Timing", &format!("{:+.1} s", now.audio_delay), |by| {
            pl.set("audio-delay", &format!("{:.1}", now.audio_delay + by * 0.1))
        });
        head(ui, p, "Tone");
        let on = self.taste.get("equalizer").unwrap_or_default().to_string();
        for (key, name, _) in TONES {
            if choice(ui, p, name, on == key) {
                self.taste.set("equalizer", key);
                self.taste.save();
                self.equalize();
            }
        }
    }

    fn speeds(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now) {
        head(ui, p, "Speed");
        ui.horizontal_wrapped(|ui| {
            for s in [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0] {
                let name = if s == 1.0 { "Normal".into() } else { format!("{s}×") };
                if ui.add(egui::Button::selectable((now.speed - s).abs() < 0.01, name)).clicked() {
                    self.set_speed(ui.ctx(), s);
                }
            }
        });
        head(ui, p, "Repeat");
        let part = match self.part {
            (Some(a), Some(b)) => format!("Repeating {} to {}: stop (B)", clock(a), clock(b)),
            (Some(a), None) => format!("From {}: end the part here (B)", clock(a)),
            _ => "Repeat a part: start here (B)".into(),
        };
        if choice(ui, p, &part, self.part.0.is_some()) {
            self.mark_part(ui.ctx());
        }
        let Some(pl) = &self.player else { return };
        if choice(ui, p, "Play this again and again", now.looping) {
            pl.set("loop-file", if now.looping { "no" } else { "inf" });
        }
        head(ui, p, "Sleep timer");
        let time = ui.input(|i| i.time);
        let left = if let Some(Sleep::At(t)) = self.sleep { ((t - time) / 60.0).ceil().max(0.0) } else { 0.0 };
        if left > 0.0 {
            ui.label(RichText::new(format!("Pauses in {left:.0} min")).size(12.0).color(p.accent));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add(egui::Button::selectable(self.sleep.is_none(), "Off")).clicked() {
                self.sleep = None;
            }
            for m in [15.0, 30.0, 45.0, 60.0, 90.0] {
                if ui.add(egui::Button::selectable(false, format!("{m} min"))).clicked() {
                    self.sleep = Some(Sleep::At(time + m * 60.0));
                }
            }
            if ui.add(egui::Button::selectable(self.sleep == Some(Sleep::End), "After this video")).clicked() {
                self.sleep = Some(Sleep::End);
            }
        });
        let all = chapters(&now.chapters);
        if all.len() > 1 {
            head(ui, p, "Chapters");
            for (i, (name, t)) in all.iter().enumerate() {
                let name = if name.is_empty() { format!("Chapter {}", i + 1) } else { name.clone() };
                if choice(ui, p, &format!("{}  {name}", clock(*t)), now.chapter as usize == i && now.chapter >= 0.0) {
                    pl.set("chapter", &i.to_string());
                }
            }
        }
    }

    fn queue(&mut self, ui: &mut egui::Ui, p: &Pal) {
        head(ui, p, "Playlist");
        let mut go = None;
        for (i, c) in self.list.iter().enumerate() {
            if choice(ui, p, &named(c).unwrap_or_else(|| stem(&c.name)), i == self.at) && i != self.at {
                go = Some(i);
            }
        }
        head(ui, p, "At the end");
        if choice(ui, p, "Play the next one", self.go_on) {
            self.go_on = !self.go_on;
        }
        if self.list.len() > self.at + 2 && choice(ui, p, "Mix what's left", false) {
            mix(&mut self.list[self.at + 1..], crate::time::now() as u64 ^ self.awake_at.to_bits());
            // The one mpv had ready is another now.
            if let Some(pl) = &self.player {
                pl.send(&["playlist-clear"]);
            }
            self.say(ui.ctx(), "Mixed");
        }
        head(ui, p, "Keep this video on");
        if choice(ui, p, "Watch later (W)", self.later) {
            self.for_later(ui.ctx());
        }
        let to = self.lists.iter().position(|l| choice(ui, p, l, false)).map(|i| self.lists[i].clone());
        let to = to.or_else(|| choice(ui, p, "A new playlist", false).then(String::new));
        if let Some(list) = to {
            let words = if list.is_empty() { "Added to a new playlist".into() } else { format!("Added to {list}") };
            self.keep.push((list, self.entry()));
            self.say(ui.ctx(), words);
        }
        if let Some(i) = go {
            self.keep_mark();
            self.start(ui.ctx(), i);
        }
    }

    /// mpv isn't here: how to add it, and another way to watch now.
    fn missing(&mut self, ui: &mut egui::Ui, area: Rect, p: &Pal) -> Option<Ask> {
        let (what, how) = mpv::how_to_add();
        let ctx = ui.ctx().clone();
        let mut ask = None;
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), vec2(440.0, 260.0))));
        *ui.visuals_mut() = theme::visuals(*p, true);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("One more piece to play videos here").size(20.0).color(p.text));
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("Tidyfold plays videos with mpv, a free player that isn't on this computer yet. {what}:"))
                    .color(p.muted),
            );
            ui.add_space(10.0);
            ui.label(RichText::new(how).monospace().color(p.text));
            ui.add_space(16.0);
            if ui.button("Copy").clicked() {
                ctx.copy_text(how.into());
                ask = Some(Ask::Say("Copied".into()));
            }
            if ui.button("Try again").clicked() {
                let (list, at) = (std::mem::take(&mut self.list), self.at);
                self.play(&ctx, list, at);
            }
            if let Some(f) = self.list.get(self.at).and_then(Clip::local).map(Path::to_path_buf) {
                if ui.button("Open in another app").clicked() {
                    ask = Some(Ask::Elsewhere(f));
                }
            }
            if ui.button("Close").clicked() {
                self.close(&ctx);
            }
        });
        ask
    }

    fn trouble(&mut self, ui: &mut egui::Ui, area: Rect, p: &Pal, error: &str) -> Option<Ask> {
        let away = self.list[self.at].local().is_none();
        let text = match error {
            "graphics" => "This computer's graphics can't show video here.",
            "loading failed" if away => "The server didn't answer, or the video isn't there any more.",
            "loading failed" => "This file can't be opened. It may have been moved, or you may not be allowed to read it.",
            _ if away => "This video can't be played. The server may be busy, or the file damaged.",
            _ => "This file can't be played. It may be damaged or not finished downloading.",
        };
        label(ui.painter(), area.center() - vec2(0.0, 26.0), Align2::CENTER_CENTER, text, 16.0);
        let file = self.list[self.at].local().map(Path::to_path_buf);
        let r = Rect::from_center_size(area.center() + vec2(0.0, 18.0), vec2(180.0, 34.0));
        let words = RichText::new(if file.is_some() { "Open in another app" } else { "Try again" }).color(Color32::WHITE);
        if ui.put(r, egui::Button::new(words).fill(p.accent_deep)).clicked() {
            match file {
                Some(f) => return Some(Ask::Elsewhere(f)),
                None => self.start(&ui.ctx().clone(), self.at),
            }
        }
        None
    }
}

/// The Wayland connection, for hardware decoding.
fn wayland(cc: &eframe::CreationContext<'_>) -> *mut c_void {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        if let Ok(RawDisplayHandle::Wayland(w)) = cc.display_handle().map(|h| h.as_raw()) {
            return w.display.as_ptr();
        }
    }
    let _ = cc;
    std::ptr::null_mut()
}

/// Season and episode, if the name has them.
fn episode(name: &str) -> Option<(u16, u16)> {
    let n = crate::films::read_name(name);
    n.episode.map(|e| (n.season.unwrap_or(1), e))
}

// ---------- choices ----------

/// Small choices of the player, a line each: the sound's language, "Lucid mode", and each video's
/// subtitle and its timing. The newest last.
#[derive(Default)]
struct Taste {
    file: Option<PathBuf>,
    all: Vec<(String, String)>,
    changed: bool,
}

impl Taste {
    const KEEP: usize = 600;

    fn load(file: Option<PathBuf>) -> Taste {
        let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let all = text.lines().filter_map(|l| l.split_once('\t')).map(|(k, v)| (k.into(), v.into())).collect();
        Taste { file, all, changed: false }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.all.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    fn on(&self, key: &str) -> bool {
        self.get(key) == Some("yes")
    }

    /// An empty value forgets it.
    fn set(&mut self, key: &str, value: &str) {
        if self.get(key).unwrap_or_default() == value || (key.to_string() + value).contains(['\n', '\r', '\t']) {
            return;
        }
        self.changed = true;
        self.all.retain(|(k, _)| k != key);
        if !value.is_empty() {
            self.all.push((key.into(), value.into()));
        }
    }

    fn fit(&self, key: &str) -> Fit {
        let plain = Fit { delay: 0.0, speed: 1.0 };
        let read = |t: &str| {
            let (d, s) = t.split_once(' ')?;
            let (delay, speed) = (d.parse::<f64>().ok()?, s.parse::<f64>().ok()?);
            (delay.is_finite() && (0.5..2.0).contains(&speed)).then_some(Fit { delay, speed })
        };
        self.get(&format!("fit {key}")).and_then(read).unwrap_or(plain)
    }

    fn keep_fit(&mut self, key: &str, f: Fit) {
        let plain = f.delay.abs() < 0.05 && (f.speed - 1.0).abs() < 1e-4;
        self.set(&format!("fit {key}"), &if plain { String::new() } else { format!("{:.3} {:.6}", f.delay, f.speed) });
    }

    fn save(&mut self) {
        let (Some(f), true) = (&self.file, self.changed) else { return };
        self.changed = false;
        // The oldest videos' go first; the choices for all videos stay.
        let per = |k: &str| k.starts_with("sub ") || k.starts_with("fit ");
        let mut extra = self.all.iter().filter(|(k, _)| per(k)).count().saturating_sub(Self::KEEP);
        self.all.retain(|(k, _)| {
            let drop = per(k) && extra > 0;
            extra -= usize::from(drop);
            !drop
        });
        let text: String = self.all.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect();
        let _ = crate::watch::private(f, &text);
    }
}

// ---------- where you stopped ----------

#[derive(Default)]
struct Marks {
    file: Option<PathBuf>,
    all: HashMap<String, Mark>,
    changed: bool,
}

impl Marks {
    const KEEP: usize = 300;

    fn load(file: Option<PathBuf>) -> Marks {
        let text = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let all = text.lines().filter_map(|l| {
            let mut parts = l.splitn(4, '\t');
            let mut number = || parts.next()?.parse::<f64>().ok().filter(|n| n.is_finite());
            let (time, length, when) = (number()?, number()?, number()? as i64);
            let key = parts.next()?.to_string();
            Some((key.clone(), Mark { key, time, length, when }))
        });
        Marks { all: all.collect(), file, changed: false }
    }

    fn get(&self, key: &str) -> f64 {
        self.all.get(key).map_or(0.0, |m| m.time)
    }

    /// The last watched first.
    fn recent(&self) -> Vec<Mark> {
        let mut v: Vec<Mark> = self.all.values().cloned().collect();
        v.sort_by_key(|m| std::cmp::Reverse(m.when));
        v
    }

    fn finished(time: f64, length: f64) -> bool {
        length > 0.0 && time > length * 0.95
    }

    /// Not begun yet, but worth showing.
    fn up_next(&mut self, key: &str) {
        if !self.all.contains_key(key) && !key.contains(['\n', '\r']) {
            self.changed = true;
            self.all.insert(key.into(), Mark { key: key.into(), time: 0.0, length: 0.0, when: crate::time::now() });
        }
    }

    /// The first half minute and the end credits aren't worth coming back to.
    fn set(&mut self, key: &str, time: f64, length: f64) {
        // One that is next stays so until it's really begun.
        if time < 30.0 && self.all.get(key).is_some_and(|m| m.length == 0.0) {
            return;
        }
        if key.contains(['\n', '\r']) {
            return;
        }
        self.changed = true;
        if time < 30.0 || Marks::finished(time, length) {
            self.all.remove(key);
        } else {
            self.all.insert(key.into(), Mark { key: key.into(), time, length, when: crate::time::now() });
        }
    }

    fn save(&mut self) {
        let (Some(f), true) = (&self.file, self.changed) else { return };
        self.changed = false;
        let line = |m: &Mark| format!("{:.1}\t{:.1}\t{}\t{}\n", m.time, m.length, m.when, m.key);
        let text: String = self.recent().iter().take(Self::KEEP).map(line).collect();
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = f.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, f);
        }
    }
}

// ---------- keeping the screen on ----------

/// Stops the screen from turning off while a video plays, with the system's own tool.
#[derive(Default)]
pub struct StayAwake {
    on: bool,
    #[cfg(unix)]
    helper: Option<std::process::Child>,
}

impl StayAwake {
    pub fn set(&mut self, on: bool) {
        if self.on == on {
            return;
        }
        self.on = on;
        #[cfg(unix)]
        {
            if let Some(mut c) = self.helper.take() {
                drop(c.stdin.take()); // `cat` ends, and the helper with it
                std::thread::spawn(move || c.wait());
            }
            if on {
                // `cat` waits on a pipe from here, so it ends by itself even if Tidyfold crashes.
                let ways: [(&str, &[&str]); 3] = [
                    ("caffeinate", &["-d", "cat"]),
                    ("gnome-session-inhibit", &["--inhibit", "idle", "--reason", "Playing a video", "cat"]),
                    ("systemd-inhibit", &["--what=idle:sleep", "--who=Tidyfold", "--why=Playing a video", "cat"]),
                ];
                self.helper = ways.iter().find_map(|(name, args)| {
                    let mut c = std::process::Command::new(name);
                    c.args(*args)
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    c.spawn().ok()
                });
            }
        }
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetThreadExecutionState(flags: u32) -> u32;
            }
            // CONTINUOUS, plus SYSTEM_REQUIRED and DISPLAY_REQUIRED while playing.
            // SAFETY: a plain setting for this thread.
            unsafe { SetThreadExecutionState(if on { 0x8000_0003 } else { 0x8000_0000 }) };
        }
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        self.set(false);
    }
}

// ---------- reading mpv's lists ----------

struct Track {
    id: i64,
    title: String,
    lang: String,
    on: bool,
    file: Option<String>,
}

impl Track {
    fn label(&self) -> String {
        // One of `subs`' own files, "9db1b79db1ea39b1.bn.srt".
        let own = self
            .title
            .strip_suffix(".srt")
            .and_then(|t| t.split_once('.'))
            .filter(|(n, _)| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()));
        if let Some((_, code)) = own {
            let name = subs::LANGUAGES.iter().find(|l| l.0 == code).map_or(code, |l| l.1);
            return format!("{name} · from the internet");
        }
        let lang = language(&self.lang);
        match (lang.is_empty(), self.title.is_empty()) {
            (false, false) => format!("{lang} · {}", self.title),
            (false, true) => lang,
            (true, false) => self.title.clone(),
            _ => format!("Track {}", self.id),
        }
    }
}

/// Its film's title, or "Dark · S1 E3". None: only the file's name is known.
fn named(clip: &Clip) -> Option<String> {
    let n = crate::films::read_name(&clip.name);
    match n.episode {
        Some(e) if !n.title.is_empty() => Some(format!("{} · S{} E{e}", n.title, n.season.unwrap_or(1))),
        _ => clip.title.clone(),
    }
}

fn tracks(json: &str, kind: &str) -> Vec<Track> {
    let Some(all) = crate::films::parse(json) else { return Vec::new() };
    let text = |t: &Json, k: &str| t.get(k).and_then(Json::str).unwrap_or_default().to_string();
    let mine = all.items().iter().filter(|t| t.get("type").and_then(Json::str) == Some(kind));
    mine.map(|t| Track {
        id: t.get("id").and_then(Json::num).unwrap_or(0.0) as i64,
        title: text(t, "title"),
        lang: text(t, "lang"),
        on: t.get("selected").and_then(Json::bool).unwrap_or(false),
        file: t.get("external-filename").and_then(Json::str).map(String::from),
    })
    .collect()
}

fn chapters(json: &str) -> Vec<(String, f64)> {
    let Some(all) = crate::films::parse(json) else { return Vec::new() };
    let one = |c: &Json| Some((c.get("title").and_then(Json::str).unwrap_or_default().to_string(), c.get("time").and_then(Json::num)?));
    all.items().iter().filter_map(one).collect()
}

/// The common language codes as words; the rest stay as they are.
fn language(code: &str) -> String {
    let name = match code.split('-').next().unwrap_or("").to_lowercase().as_str() {
        "en" | "eng" => "English",
        "bn" | "ben" => "Bangla",
        "hi" | "hin" => "Hindi",
        "ta" | "tam" => "Tamil",
        "te" | "tel" => "Telugu",
        "ur" | "urd" => "Urdu",
        "ar" | "ara" => "Arabic",
        "es" | "spa" => "Spanish",
        "fr" | "fre" | "fra" => "French",
        "de" | "ger" | "deu" => "German",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "ru" | "rus" => "Russian",
        "ja" | "jpn" => "Japanese",
        "ko" | "kor" => "Korean",
        "zh" | "chi" | "zho" => "Chinese",
        "tr" | "tur" => "Turkish",
        "id" | "ind" => "Indonesian",
        "und" => "",
        _ => return code.to_string(),
    };
    name.into()
}

fn beside(video: &Path) -> Vec<PathBuf> {
    let Some(read) = video.parent().and_then(|d| std::fs::read_dir(d).ok()) else { return Vec::new() };
    let sub = |p: &PathBuf| matches!(crate::kinds::ext(p).as_str(), "srt" | "ass" | "ssa" | "vtt" | "sub");
    let mut v: Vec<PathBuf> = read.flatten().map(|e| e.path()).filter(sub).take(40).collect();
    v.sort();
    v
}

/// 75 → "1:15", 3675 → "1:01:15".
pub fn clock(secs: f64) -> String {
    let s = if secs.is_finite() { secs.max(0.0) as u64 } else { 0 };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn stem(name: &str) -> String {
    Path::new(name).file_stem().map_or_else(|| name.into(), |s| s.to_string_lossy().into_owned())
}

// ---------- drawing ----------

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Back,
    Play,
    Pause,
    Again,
    Previous,
    Next,
    Less,
    More,
    Volume,
    Mute,
    Subtitles,
    Note,
    Speed,
    List,
    Camera,
    Full,
    Window,
    Small,
    Left,
    Right,
    Bin,
    Fix,
    Turn,
    /// A clock, and the same with a tick.
    Later,
    Saved,
    Info,
    /// Not drawn: the quality in words.
    Quality,
}

pub fn button(ui: &mut egui::Ui, r: Rect, i: Icon, tip: &str, enabled: bool) -> bool {
    let resp = ui.interact(r, egui::Id::unique(("cinema-button", i as u8)), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(10), Color32::from_white_alpha(36));
    }
    icon(ui.painter(), r, i, if enabled { Color32::WHITE } else { Color32::from_white_alpha(80) });
    enabled && resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked()
}

/// The same, with a word in a frame instead of a drawing.
fn words(ui: &mut egui::Ui, r: Rect, text: &str, tip: &str) -> bool {
    let resp = ui.interact(r, egui::Id::unique("cinema-quality"), Sense::click());
    let frame = Rect::from_center_size(r.center(), vec2(r.width() - 4.0, 22.0));
    if resp.hovered() {
        ui.painter().rect_filled(frame, CornerRadius::same(6), Color32::from_white_alpha(36));
    }
    ui.painter().rect_stroke(frame, CornerRadius::same(6), Stroke::new(1.4, Color32::WHITE), egui::StrokeKind::Inside);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.5), Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked()
}

fn icon(painter: &Painter, r: Rect, i: Icon, color: Color32) {
    let c = r.center();
    let s = r.height().min(r.width()) * 0.21;
    let st = Stroke::new((s * 0.19).max(1.6), color);
    let at = |x: f32, y: f32| c + vec2(x * s, y * s);
    let fill = |pts: Vec<Pos2>| painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    let line = |pts: Vec<Pos2>| painter.add(Shape::line(pts, st));
    let arc = |r: f32, from: f32, to: f32| {
        (0..=18).map(|k| from + (to - from) * k as f32 / 18.0).map(|a| at(a.cos() * r, a.sin() * r)).collect::<Vec<_>>()
    };
    match i {
        Icon::Quality => {}
        Icon::Later => {
            painter.circle_stroke(c, s * 1.2, st);
            line(vec![at(0.0, -0.65), at(0.0, 0.05), at(0.5, 0.35)]);
        }
        Icon::Saved => {
            painter.circle_filled(c, s * 1.3, color);
            painter.add(Shape::line(vec![at(-0.55, 0.05), at(-0.15, 0.45), at(0.6, -0.4)], Stroke::new(st.width, Color32::BLACK)));
        }
        Icon::Info => {
            painter.circle_stroke(c, s * 1.2, st);
            painter.circle_filled(at(0.0, -0.55), s * 0.17, color);
            line(vec![at(0.0, -0.1), at(0.0, 0.65)]);
        }
        Icon::Back => _ = line(vec![at(0.45, -0.9), at(-0.45, 0.0), at(0.45, 0.9)]),
        Icon::Left => _ = line(vec![at(0.45, -1.1), at(-0.45, 0.0), at(0.45, 1.1)]),
        Icon::Right => _ = line(vec![at(-0.45, -1.1), at(0.45, 0.0), at(-0.45, 1.1)]),
        Icon::Bin => {
            line(vec![at(-1.05, -0.75), at(1.05, -0.75)]);
            line(vec![at(-0.4, -0.75), at(-0.4, -1.15), at(0.4, -1.15), at(0.4, -0.75)]);
            line(vec![at(-0.8, -0.75), at(-0.65, 1.15), at(0.65, 1.15), at(0.8, -0.75)]);
        }
        Icon::Fix => {
            // Three sliders.
            for (y, knob) in [(-0.8, 0.4), (0.0, -0.4), (0.8, 0.15)] {
                line(vec![at(-1.1, y), at(1.1, y)]);
                painter.circle_filled(at(knob, y), s * 0.32, color);
            }
        }
        Icon::Turn => {
            line(arc(0.95, -0.4, 4.3));
            fill(vec![at(0.42, -0.55), at(1.42, -0.55), at(0.92, 0.2)]);
        }
        Icon::Play => _ = fill(vec![at(-0.75, -1.15), at(1.15, 0.0), at(-0.75, 1.15)]),
        Icon::Pause => {
            for x in [-0.55, 0.55] {
                painter.rect_filled(Rect::from_center_size(at(x, 0.0), vec2(s * 0.6, s * 2.1)), CornerRadius::same(2), color);
            }
        }
        Icon::Previous | Icon::Next => {
            let d = if i == Icon::Next { 1.0 } else { -1.0 };
            fill(vec![at(-0.8 * d, -0.9), at(0.5 * d, 0.0), at(-0.8 * d, 0.9)]);
            line(vec![at(0.8 * d, -0.9), at(0.8 * d, 0.9)]);
        }
        Icon::Less | Icon::More | Icon::Again => {
            // An open circle with an arrow head, turning back or forward.
            let d = if i == Icon::More { 1.0 } else { -1.0 };
            let up = -std::f32::consts::FRAC_PI_2;
            line(arc(1.15, up, up + d * 5.0));
            fill(vec![at(0.0, -1.65), at(0.0, -0.65), at(0.75 * d, -1.15)]);
            if i != Icon::Again {
                painter.text(at(0.0, 0.08), Align2::CENTER_CENTER, "10", FontId::proportional(s * 0.98), color);
            }
        }
        Icon::Volume | Icon::Mute => {
            fill(vec![at(-1.2, -0.4), at(-0.7, -0.4), at(-0.7, 0.4), at(-1.2, 0.4)]);
            fill(vec![at(-0.75, -0.4), at(-0.05, -0.95), at(-0.05, 0.95), at(-0.75, 0.4)]);
            if i == Icon::Volume {
                line(arc(0.55, -0.9, 0.9));
                line(arc(1.05, -0.9, 0.9));
            } else {
                line(vec![at(0.4, -0.45), at(1.2, 0.45)]);
                line(vec![at(1.2, -0.45), at(0.4, 0.45)]);
            }
        }
        Icon::Subtitles => {
            painter.rect_stroke(Rect::from_center_size(c, vec2(s * 2.5, s * 1.9)), CornerRadius::same(3), st, egui::StrokeKind::Middle);
            line(vec![at(-0.8, 0.45), at(0.15, 0.45)]);
            line(vec![at(0.45, 0.45), at(0.8, 0.45)]);
            line(vec![at(-0.8, 0.0), at(-0.35, 0.0)]);
            line(vec![at(-0.05, 0.0), at(0.8, 0.0)]);
        }
        Icon::Note => {
            painter.circle_filled(at(-0.6, 0.75), s * 0.38, color);
            painter.circle_filled(at(0.7, 0.5), s * 0.38, color);
            line(vec![at(-0.3, 0.75), at(-0.3, -0.85), at(1.0, -1.1), at(1.0, 0.5)]);
        }
        Icon::Speed => {
            line(arc(1.1, 2.5, 6.92));
            line(vec![at(0.0, 0.1), at(0.55, -0.5)]);
            painter.circle_filled(at(0.0, 0.1), s * 0.22, color);
        }
        Icon::List => {
            for y in [-0.75, 0.0, 0.75] {
                painter.circle_filled(at(-1.0, y), s * 0.14, color);
                line(vec![at(-0.55, y), at(1.1, y)]);
            }
        }
        Icon::Camera => {
            painter.rect_stroke(
                Rect::from_center_size(at(0.0, 0.12), vec2(s * 2.5, s * 1.7)),
                CornerRadius::same(3),
                st,
                egui::StrokeKind::Middle,
            );
            painter.circle_stroke(at(0.0, 0.15), s * 0.45, st);
            line(vec![at(-0.4, -0.95), at(0.4, -0.95)]);
        }
        Icon::Small => {
            line(vec![at(1.1, -0.1), at(1.1, -0.9), at(-1.1, -0.9), at(-1.1, 0.9), at(-0.2, 0.9)]);
            painter.rect_filled(Rect::from_min_max(at(0.15, 0.2), at(1.2, 1.0)), CornerRadius::same(1), color);
        }
        Icon::Full | Icon::Window => {
            // Corners pointing out, or in.
            let (far, near) = if i == Icon::Full { (1.0, 0.4) } else { (0.4, 1.0) };
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                line(vec![at(x * near, y * far), at(x * far, y * far), at(x * far, y * near)]);
            }
        }
    }
}

/// White words with a soft dark edge, readable over any picture.
pub fn label(painter: &Painter, at: Pos2, align: Align2, text: &str, size: f32) {
    let font = FontId::proportional(size);
    painter.text(at + vec2(0.0, 1.0), align, text, font.clone(), Color32::from_black_alpha(200));
    painter.text(at, align, text, font, Color32::WHITE);
}

/// A bar: done, ready (loaded) and left. Thicker, with a knob, under the mouse.
fn track(painter: &Painter, r: Rect, done: f32, ready: f32, p: &Pal, hot: bool) {
    let h = if hot { 6.0 } else { 4.0 };
    let line = Rect::from_center_size(r.center(), vec2(r.width(), h));
    let part = |k: f32| Rect::from_min_size(line.min, vec2(line.width() * k.clamp(0.0, 1.0), h));
    let round = CornerRadius::same(3);
    painter.rect_filled(line, round, Color32::from_white_alpha(50));
    painter.rect_filled(part(ready), round, Color32::from_white_alpha(80));
    painter.rect_filled(part(done), round, p.accent);
    if hot {
        painter.circle_filled(pos2(part(done).right(), line.center().y), 7.0, Color32::WHITE);
    }
}

/// Darkens the edge of the picture behind the controls.
pub fn shade(painter: &Painter, r: Rect, top: bool) {
    let (dark, clear) = (Color32::from_black_alpha(190), Color32::TRANSPARENT);
    let (a, b) = if top { (dark, clear) } else { (clear, dark) };
    let mut m = egui::Mesh::default();
    for (at, c) in [(r.left_top(), a), (r.right_top(), a), (r.right_bottom(), b), (r.left_bottom(), b)] {
        m.colored_vertex(at, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(m));
}

fn head(ui: &mut egui::Ui, p: &Pal, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(12.0).color(p.muted));
}

/// One line to pick, with a dot when it's on.
fn choice(ui: &mut egui::Ui, p: &Pal, text: &str, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(7), p.hover);
    }
    if on {
        ui.painter().circle_filled(r.left_center() + vec2(12.0, 0.0), 3.5, p.accent);
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(14.0), p.text);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 34.0);
    let g = ui.painter().layout_job(job);
    ui.painter().galley(r.left_center() + vec2(26.0, -g.size().y / 2.0), g, p.text);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A copy: how good it is, what sets it apart, and the rest in small.
fn copy_row(ui: &mut egui::Ui, p: &Pal, grade: &str, mark: &str, about: &str, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(7), p.hover);
    }
    if on {
        ui.painter().circle_filled(r.left_center() + vec2(12.0, 0.0), 3.5, p.accent);
    }
    let left = r.left() + 26.0;
    ui.painter().text(pos2(left, r.top() + 14.0), Align2::LEFT_CENTER, grade, FontId::proportional(14.0), p.text);
    ui.painter().text(pos2(r.right() - 8.0, r.top() + 14.0), Align2::RIGHT_CENTER, mark, FontId::proportional(12.0), p.accent);
    let mut job = egui::text::LayoutJob::simple_singleline(about.into(), FontId::proportional(11.5), p.muted);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.right() - left - 8.0);
    let g = ui.painter().layout_job(job);
    ui.painter().galley(pos2(left, r.top() + 26.0), g, p.muted);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(about).clicked()
}

/// Shuffles in place.
pub fn mix<T>(all: &mut [T], seed: u64) {
    let mut s = seed | 1;
    for i in (1..all.len()).rev() {
        // xorshift: good enough for the order of songs
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        all.swap(i, (s % (i as u64 + 1)) as usize);
    }
}

/// A value with − and + beside it.
fn nudge(ui: &mut egui::Ui, p: &Pal, name: &str, value: &str, mut change: impl FnMut(f64)) {
    ui.horizontal(|ui| {
        ui.add_space(26.0);
        ui.label(RichText::new(name).color(p.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new("+").min_size(vec2(28.0, 26.0))).clicked() {
                change(1.0);
            }
            ui.add_sized(vec2(58.0, 20.0), egui::Label::new(RichText::new(value).color(p.muted)));
            if ui.add(egui::Button::new("−").min_size(vec2(28.0, 26.0))).clicked() {
                change(-1.0);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_like_a_clock() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(75.4), "1:15");
        assert_eq!(clock(3675.0), "1:01:15");
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(clock(-3.0), "0:00");
    }

    #[test]
    fn remembers_the_middle_but_not_the_ends() {
        let dir = std::env::temp_dir().join(format!("tidyfold-marks-{}", std::process::id()));
        let file = dir.join("watched.txt");
        let mut m = Marks::load(Some(file.clone()));
        m.set("/films/a\tb.mkv", 600.0, 6000.0);
        m.set("/films/start.mkv", 5.0, 6000.0);
        m.set("/films/end.mkv", 5900.0, 6000.0);
        m.save();
        let again = Marks::load(Some(file));
        assert_eq!(again.get("/films/a\tb.mkv"), 600.0);
        assert_eq!(again.all.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keeps_choices_and_what_is_next() {
        let dir = std::env::temp_dir().join(format!("tidyfold-taste-{}", std::process::id()));
        let file = dir.join("choices");
        let mut t = Taste::load(Some(file.clone()));
        t.set("sound", "hin");
        t.keep_fit("http://a/b.mkv", Fit { delay: 1.25, speed: 0.96 });
        t.keep_fit("http://a/c.mkv", Fit { delay: 0.01, speed: 1.0 });
        t.set("bad", "a\nb");
        for i in 0..Taste::KEEP {
            t.set(&format!("sub {i}"), "x");
        }
        t.save();
        let t = Taste::load(Some(file));
        assert_eq!((t.get("sound"), t.get("bad"), t.get("sub 0")), (Some("hin"), None, Some("x")));
        assert_eq!(t.all.len(), Taste::KEEP + 1, "the oldest went");
        assert_eq!(t.fit("http://a/c.mkv"), Fit { delay: 0.0, speed: 1.0 });
        let _ = std::fs::remove_dir_all(dir);

        let mut m = Marks::load(None);
        m.up_next("e2");
        m.set("e2", 3.0, 1500.0);
        assert_eq!(m.all.len(), 1, "a short look leaves it next");
        m.set("e2", 90.0, 1500.0);
        m.set("e2", 1490.0, 1500.0);
        assert!(m.all.is_empty());
    }

    #[test]
    fn names_episodes() {
        let clip = |name: &str, title: Option<&str>| Clip { name: name.into(), title: title.map(String::from), ..Default::default() };
        assert_eq!(named(&clip("Dark S01E03  1080p NF WEBRip.mkv", None)).as_deref(), Some("Dark · S1 E3"));
        assert_eq!(named(&clip("Heat.1995.mkv", Some("Heat (1995)"))).as_deref(), Some("Heat (1995)"));
        assert_eq!(named(&clip("holiday.mp4", None)), None);
    }

    #[test]
    fn reads_the_track_list() {
        let json = r#"[{"id":1,"type":"video","selected":true},{"id":1,"type":"audio","lang":"eng","selected":true},
            {"id":2,"type":"audio","lang":"hin","title":"5.1"},{"id":1,"type":"sub","external-filename":"/f/a.srt"}]"#;
        let a = tracks(json, "audio");
        assert_eq!(a.iter().map(Track::label).collect::<Vec<_>>(), ["English", "Hindi · 5.1"]);
        assert!(a[0].on && !a[1].on);
        assert_eq!(tracks(json, "sub")[0].file.as_deref(), Some("/f/a.srt"));
        assert!(tracks("junk", "sub").is_empty());
    }
}
