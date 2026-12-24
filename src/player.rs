//! The video player: fills the window (or the screen) with the picture, and puts its controls on
//! top while the mouse moves. Off until it's turned on in Settings. The engine is in `mpv`.
//! Always dark, whatever the theme: light controls around a film are tiring.
use crate::films::Json;
use crate::mpv::{self, Finder, Now};
use crate::theme::{self, Pal};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Key, Modifiers, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

/// One thing to play: a file, or an address on a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub name: String,
    /// What mpv opens. May hold a server's password: never shown, saved or logged.
    pub open: String,
    /// The same without a password: remembers where you stopped.
    pub key: String,
    /// A subtitle file fetched for it.
    pub subtitles: Option<PathBuf>,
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
        Clip { name, open: full.clone(), key: full, subtitles: None }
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
    marks: Marks,
    /// Continue where you stopped (a switch in Settings).
    pub resume: bool,
    /// Play the next one by itself.
    pub go_on: bool,
    moved_on: bool,
    saved_at: f64,
    awake: StayAwake,
    /// Whether subtitles are above the controls; None right after a player is made.
    lifted: Option<bool>,
    volume: f64,
}

impl Cinema {
    pub fn new(cc: &eframe::CreationContext<'_>, marks: Option<PathBuf>) -> Cinema {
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
            marks: Marks::load(marks),
            resume: true,
            go_on: true,
            moved_on: false,
            saved_at: 0.0,
            awake: StayAwake::default(),
            lifted: None,
            volume: 100.0,
        }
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
            }
        }
        self.start(ctx, at.min(self.list.len() - 1));
    }

    fn start(&mut self, ctx: &egui::Context, at: usize) {
        self.at = at;
        self.moved_on = false;
        self.drag = None;
        self.peek = None;
        self.awake_at = ctx.input(|i| i.time);
        let from = if self.resume { self.marks.get(&self.list[at].key) } else { 0.0 };
        if from > 0.0 {
            self.say(ctx, format!("Continuing from {}", clock(from)));
        }
        if let Some(pl) = &mut self.player {
            pl.send(&["change-list", "sub-files", "clr", ""]);
            if let Some(f) = &self.list[at].subtitles {
                pl.send(&["change-list", "sub-files", "append", &f.to_string_lossy()]);
            }
            pl.open(&self.list[at].open, from);
            // Waits behind this one, so mpv opens it early and there's no gap.
            if let Some(next) = self.list.get(at + 1).filter(|_| self.go_on) {
                pl.send(&["loadfile", &next.open, "append"]);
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
    /// there first, and `TIDYFOLD_PLAY_MENU` opens a menu (0 to 3).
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
            self.menu = [Menu::Subtitles, Menu::Sound, Menu::Speed, Menu::List].get(n).copied();
        }
        let at = std::env::var("TIDYFOLD_PLAY_AT").ok().and_then(|t| t.parse().ok()).unwrap_or(0.0);
        if pl.now.time < at {
            pl.send(&["seek", &at.to_string(), "absolute+exact"]);
        }
        pl.now.time >= at + 1.5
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

    fn keep_mark(&mut self) {
        if let (Some(pl), Some(clip), true) = (&self.player, self.list.get(self.at), self.resume) {
            if pl.now.loaded {
                self.marks.set(&clip.key, pl.now.time, pl.now.length);
            }
        }
    }

    fn set_full(&mut self, ctx: &egui::Context, on: bool) {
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
            for (k, by) in [(Key::Z, -0.1), (Key::X, 0.1)] {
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
        let p = theme::DARK;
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

        // The end: the next one, unless it was turned off or this is the last.
        if now.ended && now.loaded && !self.moved_on {
            self.moved_on = true;
            if self.go_on && !now.looping && self.at + 1 < self.list.len() {
                self.step(&ctx, 1);
            }
        }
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
        if show {
            ctx.request_repaint_after(std::time::Duration::from_millis(400));
        } else {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        if k > 0.0 {
            ui.scope(|ui| {
                ui.set_opacity(k);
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
        let title = if now.title.is_empty() || stem(&now.title) == stem(&name) || now.title.contains("://") {
            stem(&name)
        } else {
            now.title.clone()
        };
        let clip = Rect::from_min_max(back.right_top() + vec2(10.0, 0.0), pos2(area.right() - 20.0, back.bottom()));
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

        let mut x = area.right() - 40.0;
        let mut next = |w: f32| {
            let r = Rect::from_center_size(pos2(x, y), vec2(w, 38.0));
            x -= w + 4.0;
            r
        };
        if button(ui, next(38.0), if self.full { Icon::Window } else { Icon::Full }, "Full screen (F)", true) {
            self.set_full(&ctx, !self.full);
        }
        let mut menu = |ui: &mut egui::Ui, r: Rect, i: Icon, tip: &str, m: Menu| {
            if button(ui, r, i, tip, true) {
                self.menu = if self.menu == Some(m) { None } else { Some(m) };
            }
        };
        if many {
            menu(ui, next(38.0), Icon::List, "What's next", Menu::List);
        }
        menu(ui, next(38.0), Icon::Speed, "Speed and loop", Menu::Speed);
        menu(ui, next(38.0), Icon::Note, "Sound", Menu::Sound);
        menu(ui, next(38.0), Icon::Subtitles, "Subtitles", Menu::Subtitles);
        if now.size.0 > 0.0 && button(ui, next(38.0), Icon::Camera, "Save this picture (S)", now.loaded) {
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
        track(ui.painter(), bar, share(self.drag.unwrap_or(now.time)), share(now.loaded_to), p, hot);
        for (_, t) in chapters(&now.chapters) {
            if t > 0.5 && long {
                let x = bar.left() + bar.width() * share(t);
                ui.painter().line_segment(
                    [pos2(x, bar.center().y - 4.0), pos2(x, bar.center().y + 4.0)],
                    Stroke::new(2.0, Color32::from_black_alpha(190)),
                );
            }
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let Some(at) = resp.hover_pos().or(resp.interact_pointer_pos()).filter(|_| long) else { return };
        let t = to_time(at.x);
        let mut text = clock(t);
        if let Some((name, _)) = chapters(&now.chapters).into_iter().rev().find(|(n, c)| *c <= t && !n.is_empty()) {
            text = format!("{text}  {name}");
        }
        // A small picture of that moment. Only for files here: on a server it would load twice.
        let picture = now.size.0 > 0.0 && self.list[self.at].local().is_some();
        let size = if picture { vec2(192.0, (192.0 * now.size.1 / now.size.0) as f32).min(vec2(192.0, 192.0)) } else { vec2(0.0, 0.0) };
        let x = at.x.clamp(bar.left() + size.x / 2.0, bar.right() - size.x / 2.0);
        if picture {
            let r = Rect::from_min_size(pos2(x - size.x / 2.0, bar.top() - size.y - 30.0), size);
            self.peek_at(&ctx, t);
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
        let file = self.list[self.at].open.clone();
        if self.peek.as_ref().is_none_or(|(_, f, _)| *f != file) {
            let quiet = [
                ("aid", "no"),
                ("sid", "no"),
                ("hwdec", "no"),
                ("hr-seek", "no"),
                ("audio-display", "no"),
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
        place.fixed_pos(area.max - vec2(24.0, 96.0)).show(ctx, |ui| {
            *ui.visuals_mut() = theme::visuals(*p, true);
            egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(10).show(ui, |ui| {
                ui.set_width(300.0);
                egui::ScrollArea::vertical().max_height(max).show(ui, |ui| match menu {
                    Menu::Subtitles => self.subtitles(ui, p, now),
                    Menu::Sound => self.sound(ui, p, now),
                    Menu::Speed => self.speeds(ui, p, now),
                    Menu::List => self.queue(ui, p),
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
        if all.iter().any(|t| t.on) {
            head(ui, p, "Timing and size");
            nudge(ui, p, "Timing", &format!("{:+.1} s", now.sub_delay), |by| {
                pl.set("sub-delay", &format!("{:.1}", now.sub_delay + by * 0.1))
            });
            nudge(ui, p, "Size", &format!("{:.0}%", now.sub_scale * 100.0), |by| {
                pl.set("sub-scale", &format!("{:.1}", (now.sub_scale + by * 0.1).clamp(0.5, 3.0)));
            });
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
            }
        }
        nudge(ui, p, "Timing", &format!("{:+.1} s", now.audio_delay), |by| {
            pl.set("audio-delay", &format!("{:.1}", now.audio_delay + by * 0.1))
        });
    }

    fn speeds(&mut self, ui: &mut egui::Ui, p: &Pal, now: &Now) {
        head(ui, p, "Speed");
        for s in [0.5, 0.75, 1.0, 1.25, 1.5, 2.0] {
            let name = if s == 1.0 { "Normal".into() } else { format!("{s}×") };
            if choice(ui, p, &name, (now.speed - s).abs() < 0.01) {
                self.set_speed(ui.ctx(), s);
            }
        }
        let Some(pl) = &self.player else { return };
        head(ui, p, "Repeat");
        if choice(ui, p, "Play this again and again", now.looping) {
            pl.set("loop-file", if now.looping { "no" } else { "inf" });
        }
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
            if choice(ui, p, &stem(&c.name), i == self.at) && i != self.at {
                go = Some(i);
            }
        }
        head(ui, p, "At the end");
        if choice(ui, p, "Play the next one", self.go_on) {
            self.go_on = !self.go_on;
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

    /// The first half minute and the end credits aren't worth coming back to.
    fn set(&mut self, key: &str, time: f64, length: f64) {
        if key.contains(['\n', '\r']) {
            return;
        }
        self.changed = true;
        if time < 30.0 || (length > 0.0 && time > length * 0.95) {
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
        let lang = language(&self.lang);
        match (lang.is_empty(), self.title.is_empty()) {
            (false, false) => format!("{lang} · {}", self.title),
            (false, true) => lang,
            (true, false) => self.title.clone(),
            _ => format!("Track {}", self.id),
        }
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
    Left,
    Right,
    Bin,
    Fix,
    Turn,
}

pub fn button(ui: &mut egui::Ui, r: Rect, i: Icon, tip: &str, enabled: bool) -> bool {
    let resp = ui.interact(r, egui::Id::unique(("cinema-button", i as u8)), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(10), Color32::from_white_alpha(36));
    }
    icon(ui.painter(), r, i, if enabled { Color32::WHITE } else { Color32::from_white_alpha(80) });
    enabled && resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked()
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
