//! Tidyfold Movies: only the Movies screen of Tidyfold, as a small app of its own. It shares every
//! module with the file manager (see `main.rs`) and what they remember: servers, Watch later and
//! where a film was stopped are the same in both. Its own part is here: the window, its settings,
//! and asking before this computer's folders are read.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// Shared files hold what only the file manager uses.
#![allow(dead_code)]

mod about;
mod ahead;
mod apps;
mod cursor;
mod defaults;
mod films;
mod fonts;
mod formats;
mod fsops;
mod hood;
mod icons;
mod index;
mod kinds;
mod library;
mod mpv;
mod places;
mod player;
mod posters;
mod ratings;
mod raw;
mod server;
mod settings;
mod shelf;
mod subs;
mod system_thumbs;
mod theme;
mod thumbs;
mod time;
mod trash;
mod update;
mod watch;
mod widgets;

use crate::icons::Glyph;
use crate::index::{FileRec, Index};
use crate::kinds::Kind;
use crate::settings::{Look, Settings};
use crate::theme::Pal;
use crate::update::Update;
use crate::widgets::{card, modal, open_path, row, segmented, theme_tile, toggle};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Rect, RichText, Sense,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

pub const APP_NAME: &str = "Tidyfold Movies";
pub const PROGRAM: &str = "tidyfold-movies";
pub const SETTINGS_FILE: &str = "movies.conf";

const REPO_URL: &str = "https://github.com/saikatnjm/tidyfold";
const COFFEE_URL: &str = "https://buymeacoffee.com/njmsaikat";

const SIGNATURE: &str = r#"
  ___      _ _         _
 / __| __ _(_) |____ _| |_
 \__ \/ _` | | / / _` |  _|
 |___/\__,_|_|_\_\__,_|\__|

        .-"""-.
       /  o o  \      Tidyfold Movies - your films, from here and your servers.
       \   ^   /      (the sloth is still on episode 1. no spoilers.)
        '-...-'
       /|     |\
  Built by Saikat · https://saikatroy.netlify.app/ · https://buymeacoffee.com/njmsaikat · https://github.com/saikatnjm
"#;

enum News {
    /// The latest version, and whether the person asked.
    Latest(Option<String>, bool),
    Installed(Result<PathBuf, String>),
}

struct Movies {
    watch: watch::Watch,
    cinema: player::Cinema,
    thumbs: thumbs::Thumbs,
    settings: Settings,
    saved: Settings,
    /// This computer's videos, once asked for.
    films: Option<Vec<FileRec>>,
    films_rx: Option<Receiver<Vec<FileRec>>>,
    stop: Arc<AtomicBool>,
    search: String,
    focus_search: bool,
    settings_open: bool,
    tab: u8,
    defaults: defaults::Defaults,
    /// How to add mpv, when it isn't there.
    mpv_missing: bool,
    toast: Option<(String, f64)>,
    update: Update,
    update_rx: Option<Receiver<News>>,
    later: bool,
    anim_time: f32,
    frame: u64,
    shot: Option<PathBuf>,
}

/// The videos found last time, to show while the folders are read again.
fn films_file() -> PathBuf {
    places::data().join("watch").join("computer")
}

/// Reads the folders for videos, off the window's thread: first what was found last time.
fn look(ctx: &egui::Context, stop: Arc<AtomicBool>) -> Receiver<Vec<FileRec>> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let roots = index::default_roots();
        if let Some(old) = Index::load(&films_file(), &roots) {
            let _ = tx.send(old.files);
            ctx.request_repaint();
        }
        let mut found = index::build(&roots, &AtomicU64::new(0), &stop);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // Only videos are kept: the rest of the computer is none of this app's business.
        found.files.retain(|f| f.kind == Kind::Video);
        found.files.shrink_to_fit();
        found.dirs = Vec::new();
        if let Some(dir) = films_file().parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = found.save(&films_file());
        let _ = tx.send(found.files);
        hood::give_back_memory();
        ctx.request_repaint();
    });
    rx
}

impl Movies {
    fn new(cc: &eframe::CreationContext) -> Movies {
        let ctx = &cc.egui_ctx;
        let _ = widgets::WINDOW.set(ctx.clone());
        theme::apply(ctx);
        let settings = Settings::load();
        let shot = std::env::var_os("TIDYFOLD_SHOT").map(PathBuf::from);
        let tab = std::env::var("TIDYFOLD_SETTINGS").ok().and_then(|t| t.parse().ok());
        let mut m = Movies {
            watch: watch::Watch::new(places::data().join("watch")),
            cinema: player::Cinema::new(cc, Some(places::data().join("watched.txt"))),
            thumbs: Default::default(),
            saved: settings.clone(),
            settings,
            films: None,
            films_rx: None,
            stop: Default::default(),
            search: std::env::var("TIDYFOLD_SEARCH").unwrap_or_default(),
            focus_search: false,
            settings_open: tab.is_some(),
            tab: tab.unwrap_or(0),
            defaults: Default::default(),
            mpv_missing: false,
            toast: None,
            update: std::env::var("TIDYFOLD_UPDATE").map_or(Update::None, Update::Available),
            update_rx: None,
            later: false,
            anim_time: ctx.global_style().animation_time,
            frame: 0,
            shot,
        };
        match std::env::var("TIDYFOLD_THEME").ok().as_deref() {
            Some("light") => ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Light),
            Some("dark") => ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark),
            _ => {}
        }
        m.apply(ctx);
        if m.settings.prefs.local_films {
            m.films_rx = Some(look(ctx, m.stop.clone()));
        }
        let due = time::now() - m.settings.last_check > 86_400;
        if m.settings.check_updates && due && m.shot.is_none() {
            m.check(ctx, false);
        }
        // "Open with" from a file manager.
        if let Some(f) = std::env::args_os().nth(1).map(PathBuf::from).filter(|f| f.is_file()) {
            m.play(ctx, vec![player::Clip::file(&std::path::absolute(&f).unwrap_or(f))], 0);
        }
        m
    }

    fn apply(&mut self, ctx: &egui::Context) {
        let p = &self.settings.prefs;
        if theme::set_palette(p.palette) {
            theme::apply(ctx);
        }
        if std::env::var_os("TIDYFOLD_THEME").is_none() {
            let look = match p.look {
                Look::System => egui::ThemePreference::System,
                Look::Light => egui::ThemePreference::Light,
                Look::Dark => egui::ThemePreference::Dark,
            };
            ctx.options_mut(|o| o.theme_preference = look);
        }
        if (ctx.zoom_factor() - p.zoom()).abs() > 0.001 {
            ctx.set_zoom_factor(p.zoom());
        }
        let animate = p.animations && self.shot.is_none();
        theme::ANIMATE.store(animate, Ordering::Relaxed);
        let t = if animate { self.anim_time } else { 0.0 };
        ctx.all_styles_mut(|s| s.animation_time = t);
        (self.cinema.resume, self.cinema.read_ahead, self.watch.read_ahead) = (p.resume, p.read_ahead, p.read_ahead);
        (self.watch.posters.off, self.watch.high_quality) = (!p.posters, p.high_quality);
        self.watch.local_off = !p.local_films;
    }

    fn say(&mut self, ctx: &egui::Context, text: impl Into<String>) {
        self.toast = Some((text.into(), ctx.input(|i| i.time) + 4.5));
    }

    fn play(&mut self, ctx: &egui::Context, list: Vec<player::Clip>, at: usize) {
        self.cinema.play(ctx, list, at);
    }

    // ---------- new versions ----------

    fn check(&mut self, ctx: &egui::Context, asked: bool) {
        if self.update_rx.is_none() {
            self.behind(ctx, move || News::Latest(update::latest(), asked));
        }
    }

    fn behind(&mut self, ctx: &egui::Context, work: impl FnOnce() -> News + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        self.update_rx = Some(rx);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.films_rx {
            loop {
                match rx.try_recv() {
                    Ok(f) => self.films = Some(f),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        self.films_rx = None;
                        break;
                    }
                }
            }
        }
        self.watch.trade(&mut self.cinema);
        if let Some(text) = widgets::open_failure() {
            self.say(ctx, text);
        }
        let Some(news) = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.update_rx = None;
        match news {
            News::Latest(found, asked) => {
                if found.is_some() {
                    self.settings.last_check = time::now();
                }
                match found {
                    Some(v) if update::newer(&v) => (self.update, self.later) = (Update::Available(v), false),
                    Some(_) if asked => self.say(ctx, format!("You have the latest version ({})", env!("CARGO_PKG_VERSION"))),
                    None if asked => self.say(ctx, "Couldn't reach GitHub to check. Try again later"),
                    _ => {}
                }
            }
            News::Installed(Ok(exe)) => self.update = Update::Done(exe),
            News::Installed(Err(e)) => {
                open_path(Path::new(&update::steps_page()));
                self.update = Update::Failed(format!("Couldn't install it by itself ({e}). The steps are open in your browser."));
            }
        }
    }

    /// "0.2.0 is out": what's new, and the choice to update or not.
    fn update_bar(&mut self, ui: &mut egui::Ui, p: &Pal) {
        if self.update == Update::None || self.later {
            return;
        }
        let ctx = ui.ctx().clone();
        egui::Panel::top("update").frame(Frame::new().fill(p.accent_soft).inner_margin(Margin::symmetric(18, 7))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let words = match &self.update {
                    Update::Available(v) => format!("Version {v} is out. You have {}.", env!("CARGO_PKG_VERSION")),
                    Update::Running(v) => format!("Installing {v}… You can keep watching."),
                    Update::Done(_) => "The new version is installed. Restart to use it.".into(),
                    Update::Failed(e) => e.clone(),
                    Update::None => String::new(),
                };
                ui.label(words);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !matches!(self.update, Update::Running(_)) && ui.button("Later").clicked() {
                        self.later = true;
                    }
                    let main = |t: &str| Button::new(RichText::new(t).color(Color32::WHITE)).fill(p.accent_deep);
                    match self.update.clone() {
                        Update::Available(v) => {
                            if ui.button("What's new").clicked() {
                                open_path(Path::new(&update::release_page(&v)));
                            }
                            let tip = "Downloads it, checks it, and installs it over this copy";
                            if ui.add(main("Update now")).on_hover_text(tip).clicked() && self.shot.is_none() {
                                self.update = Update::Running(v.clone());
                                self.behind(&ctx, move || News::Installed(update::install(&v)));
                            }
                        }
                        Update::Done(exe) if ui.add(main("Restart now")).clicked() => {
                            if update::restart(&exe) {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            } else {
                                self.say(&ctx, "Couldn't start the new version. Close this window and open it again");
                            }
                        }
                        _ => {}
                    }
                });
            });
        });
    }

    // ---------- the window ----------

    fn bar(&mut self, ui: &mut egui::Ui, p: &Pal) {
        egui::Panel::top("bar").frame(Frame::new().fill(p.panel).inner_margin(Margin::symmetric(20, 8))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                icons::mark(ui.painter(), r.center(), 20.0, icons::Mark::Film, p.accent);
                ui.label(RichText::new(APP_NAME).size(16.5).color(p.text));
                if self.films_rx.is_some() {
                    ui.add_space(10.0);
                    ui.add(egui::Spinner::new().size(13.0));
                    ui.label(RichText::new("Looking through your folders for films").size(12.5).color(p.muted));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, CornerRadius::same(8), p.hover);
                    }
                    icons::glyph(ui.painter(), Rect::from_center_size(r.center(), vec2(20.0, 20.0)), Glyph::Sliders, p.text);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Settings"));
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Settings").clicked() {
                        self.settings_open = true;
                        self.mpv_missing = !mpv::available();
                    }
                });
            });
        });
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let free = !self.settings_open && !self.watch.dialog();
        if free && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            self.focus_search = true;
        }
        if free && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Comma)) {
            self.settings_open = true;
            self.mpv_missing = !mpv::available();
        }
        let typing = ctx.memory(|m| m.focused().is_some());
        let back = ctx.input(|i| i.key_pressed(Key::Escape)) && self.search.is_empty()
            || !typing && ctx.input(|i| i.key_pressed(Key::Backspace) || i.pointer.button_pressed(egui::PointerButton::Extra1));
        if free && back && self.watch.back(ctx) {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        }
    }

    fn settings_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.settings_open {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let (mut check, mut look_again) = (false, false);
        modal(ctx, "settings", |ui| {
            ui.set_width(540.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new("Settings").size(19.0).strong());
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                segmented(ui, p, "tab", &mut self.tab, &[(0, "Watching"), (1, "Appearance"), (3, "Default apps"), (2, "About")])
            });
            ui.add_space(14.0);
            // One size for every tab, so the window never jumps: what's longer scrolls inside.
            let tall = (ctx.content_rect().height() - 210.0).clamp(160.0, 330.0);
            let area = egui::ScrollArea::vertical().id_salt(("settings", self.tab)).auto_shrink([false, false]);
            area.min_scrolled_height(tall).max_height(tall).show(ui, |ui| {
                ui.set_max_width(526.0);
                if self.tab == 3 {
                    self.defaults.ui(ui, p, false);
                    return;
                }
                let prefs = &mut self.settings.prefs;
                card(ui, p, |ui| match self.tab {
                    0 => {
                        if self.mpv_missing {
                            let (what, how) = mpv::how_to_add();
                            row(ui, p, true, what, how, |ui| {
                                if ui.button("Copy").clicked() {
                                    ui.ctx().copy_text(how.into());
                                }
                                if ui.button("Check again").clicked() {
                                    self.mpv_missing = !mpv::available();
                                }
                            });
                        }
                        row(ui, p, !self.mpv_missing, "Films on this computer", "Lists the videos in your folders", |ui| {
                            look_again = toggle(ui, p, &mut prefs.local_films);
                        });
                        row(ui, p, false, "Continue where you stopped", "Remembered only on this computer", |ui| {
                            toggle(ui, p, &mut prefs.resume);
                            if ui.button("Forget all").clicked() {
                                self.cinema.forget();
                            }
                        });
                        let hint = "While you watch from a server: up to 320 MB on disk, then deleted";
                        row(ui, p, false, "Load films ahead", hint, |ui| _ = toggle(ui, p, &mut prefs.read_ahead));
                        widgets::film_rows(ui, p, prefs);
                    }
                    1 => {
                        ui.add_space(12.0);
                        ui.label(RichText::new("Theme").size(14.0).color(p.text));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            for (look, name) in [(Look::System, "System"), (Look::Light, "Light"), (Look::Dark, "Dark")] {
                                if theme_tile(ui, p, look, name, prefs.look == look) {
                                    prefs.look = look;
                                }
                            }
                        });
                        ui.add_space(8.0);
                        row(ui, p, false, "Text size", "Makes everything bigger or smaller", |ui| {
                            segmented(ui, p, "text", &mut prefs.text_size, &[(0, "Small"), (1, "Normal"), (2, "Large")]);
                        });
                        row(ui, p, false, "Smooth animations", "Off: menus appear at once", |ui| _ = toggle(ui, p, &mut prefs.animations));
                    }
                    _ => {
                        let version = format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"));
                        row(ui, p, true, &version, "MIT license, free forever", |ui| {
                            check = ui.add_enabled(self.update_rx.is_none(), Button::new("Check for updates")).clicked();
                            if ui.button("Older versions").clicked() {
                                open_path(Path::new(update::ALL_VERSIONS));
                            }
                        });
                        row(ui, p, false, "Tell me about new versions", "Once a day it asks GitHub for the version number", |ui| {
                            toggle(ui, p, &mut self.settings.check_updates);
                        });
                        row(ui, p, false, "Tidyfold", "The file manager this comes from, with Movies inside", |ui| {
                            if ui.button("Website").clicked() {
                                open_path(Path::new(update::SITE));
                            }
                        });
                        let who =
                            "mpv, IMDb, Wikidata, Wikipedia (CC BY-SA), OMDb (CC BY-NC 4.0), SubSource, BanglaSubtitle, OpenSubtitles";
                        row(ui, p, false, "Made possible by", who, |_| {});
                        row(ui, p, false, "Like it?", "A star helps others find it", |ui| {
                            for (name, url) in [("Buy me a coffee", COFFEE_URL), ("Star on GitHub", REPO_URL)] {
                                if ui.button(name).on_hover_text(url).clicked() {
                                    open_path(Path::new(url));
                                }
                            }
                        });
                    }
                });
            });
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = Button::new(RichText::new("Done").color(Color32::WHITE).strong()).fill(p.accent_deep);
                close |= ui.add(done.min_size(vec2(88.0, 30.0))).clicked();
            });
        });
        if check {
            self.check(ctx, true);
        }
        if look_again {
            self.local_changed(ctx);
        }
        self.apply(ctx);
        if close {
            self.defaults.forget();
        }
        self.settings_open = !close;
    }

    /// This computer's films were asked for, or are no longer wanted.
    fn local_changed(&mut self, ctx: &egui::Context) {
        self.stop.store(true, Ordering::Relaxed);
        (self.films, self.films_rx) = (None, None);
        if self.settings.prefs.local_films {
            self.stop = Default::default();
            self.films_rx = Some(look(ctx, self.stop.clone()));
        } else {
            let _ = std::fs::remove_file(films_file());
        }
        self.apply(ctx);
    }

    fn save(&mut self) {
        if self.settings != self.saved && self.shot.is_none() {
            self.settings.save();
            self.saved = self.settings.clone();
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.frame += 1;
        self.poll(&ctx);
        if self.cinema.open() {
            match self.cinema.ui(ui) {
                Some(player::Ask::Elsewhere(f)) => {
                    self.cinema.close(&ctx);
                    open_path(&f);
                }
                Some(player::Ask::Say(text)) => self.say(&ctx, text),
                None => {}
            }
            mpv::tidy_up(ui.painter());
            if self.shot.is_some() && self.cinema.posed(&ctx) {
                self.capture(&ctx);
            }
            return;
        }
        let p = theme::pal(&ctx);
        self.thumbs.begin_frame();
        self.keys(&ctx);
        self.update_bar(ui, &p);
        self.bar(ui, &p);
        ui.painter().rect_filled(ui.available_rect_before_wrap(), CornerRadius::ZERO, p.bg);
        let marks = self.cinema.marks();
        let focus = std::mem::take(&mut self.focus_search);
        match self.watch.ui(ui, &p, self.films.as_deref(), &marks, (&mut self.search, focus), &mut self.thumbs) {
            Some(watch::Ask::Play(list, at)) => self.play(&ctx, list, at),
            Some(watch::Ask::Forget(key)) => self.cinema.forget_one(&key),
            Some(watch::Ask::Say(text)) => self.say(&ctx, text),
            Some(watch::Ask::Local) => {
                self.settings.prefs.local_films = true;
                self.local_changed(&ctx);
            }
            None => {}
        }
        // A video dropped on the window plays.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        let clips: Vec<_> = dropped.iter().filter(|f| kinds::of(f, false) == Kind::Video).map(|f| player::Clip::file(f)).collect();
        if !clips.is_empty() {
            self.play(&ctx, clips, 0);
        }
        self.settings_dialog(&ctx, &p);
        self.toast(&ctx, &p);
        if let Some(size) = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size() * ctx.zoom_factor()) {
            self.settings.window = Some((size.x.round() as u32, size.y.round() as u32));
        }
        // The window's size alone waits until it closes.
        if (Settings { window: None, ..self.settings.clone() }) != (Settings { window: None, ..self.saved.clone() }) {
            self.save();
        }
        mpv::tidy_up(ui.painter());
        self.screenshot(&ctx);
    }

    fn toast(&mut self, ctx: &egui::Context, p: &Pal) {
        let Some((text, until)) = &self.toast else { return };
        let left = until - ctx.input(|i| i.time);
        if left <= 0.0 {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("toast")));
        let area = ctx.content_rect();
        let g = painter.layout(text.clone(), FontId::proportional(14.0), Color32::WHITE, (area.width() - 80.0).min(560.0));
        let r = Rect::from_center_size(pos2(area.center().x, area.bottom() - 40.0), g.size() + vec2(32.0, 18.0));
        painter.rect_filled(r, CornerRadius::same(10), if ctx.theme() == egui::Theme::Dark { p.accent_deep } else { p.text });
        painter.galley(Align2::CENTER_CENTER.align_size_within_rect(g.size(), r).min, g, Color32::WHITE);
    }

    // ---------- pictures for the site ----------

    fn screenshot(&mut self, ctx: &egui::Context) {
        if self.shot.is_none() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        self.watch.pose(ctx, self.frame);
        let calm = ctx.data_mut(|d| {
            let calm: &mut u32 = d.get_temp_mut_or_default(egui::Id::unique("shot-calm"));
            *calm = if self.watch.settled() && self.films_rx.is_none() { *calm + 1 } else { 0 };
            *calm
        });
        if self.frame > 60 && calm > 10 {
            self.capture(ctx);
        }
    }

    fn capture(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.shot.take() {
            widgets::capture(ctx, path);
        }
    }
}

impl eframe::App for Movies {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The same saving as in the file manager: letters go into a smaller picture.
        raw.max_texture_side = raw.max_texture_side.map(|side| side.min(2048));
        if self.shot.is_some() {
            raw.events.retain(|e| {
                !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. })
            });
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        cursor::settle(ui.ctx());
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.cinema.shut();
        self.watch.trade(&mut self.cinema);
        ahead::finish();
        if let Some(gl) = gl {
            mpv::finish(gl);
        }
        self.stop.store(true, Ordering::Relaxed);
        self.save();
    }
}

fn icon() -> egui::IconData {
    match image::load_from_memory(include_bytes!("../packaging/icons/tidyfold-movies.png")).map(|i| i.into_rgba8()) {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

fn main() -> eframe::Result {
    let _ = hood::START.set(std::time::Instant::now());
    hood::hold_less_memory();
    if std::env::args().any(|a| a == "--version") {
        println!("{PROGRAM} {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    println!("{SIGNATURE}");
    cursor::follow_desktop();
    let size = Settings::load().window.map_or([1120.0, 760.0], |(w, h)| [w as f32, h as f32]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(size)
            .with_min_inner_size([620.0, 440.0])
            .with_title(APP_NAME)
            .with_app_id(PROGRAM)
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            fonts::install(&cc.egui_ctx);
            time::warm_up();
            Ok(Box::new(Movies::new(cc)))
        }),
    )
}
