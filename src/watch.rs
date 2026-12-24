//! The Watch screen: videos on this computer and on media servers, as a wall of posters. Part of
//! the optional player. Posters, IMDb ratings and subtitles come from OMDb and OpenSubtitles,
//! only after the person adds their own free keys: until then no title ever leaves the computer.
use crate::films::{self, Film, Name, Subtitle};
use crate::index::FileRec;
use crate::kinds::{self, Kind};
use crate::player::{clock, Clip, Mark};
use crate::server::{self, Item, Server};
use crate::theme::Pal;
use crate::thumbs::Thumbs;
use eframe::egui::{
    self, pos2, vec2, Align2, Button, Color32, ColorImage, CornerRadius, FontId, Rect, RichText, Sense, Stroke, TextEdit, TextureHandle,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

const CARD: egui::Vec2 = vec2(150.0, 280.0);
const POSTER: egui::Vec2 = vec2(150.0, 224.0);
const GAP: f32 = 18.0;

/// What to do after a frame of this screen.
pub enum Ask {
    Play(Vec<Clip>, usize),
    Say(String),
}

/// A video on the wall.
#[derive(Clone)]
struct Tile {
    clip: Clip,
    name: Name,
    size: u64,
    /// For files here: used for a thumbnail when there's no poster.
    modified: i64,
    path: Option<PathBuf>,
}

#[derive(Default)]
struct Info {
    film: Option<Film>,
    poster: Option<TextureHandle>,
}

struct Answer {
    name: Name,
    film: Result<Option<Film>, String>,
    poster: Option<ColorImage>,
}

#[derive(Default)]
struct Queue {
    jobs: Mutex<Vec<(Name, String)>>,
    ready: Condvar,
}

/// A server's top folder and what's in it.
type Reached = Result<(String, Vec<Item>), String>;

#[derive(Default)]
struct Form {
    address: String,
    user: String,
    password: String,
    error: String,
    /// The first field has had its cursor.
    seen: bool,
    rx: Option<Receiver<Reached>>,
}

/// The "Find servers" window: looks around the home network, and checks a pasted list.
struct Finder {
    text: String,
    seen: bool,
    tx: Sender<Tried>,
    rx: Receiver<Tried>,
    /// Pasted addresses still being tried, and how many there were.
    left: usize,
    total: usize,
    looking: bool,
    found: Vec<String>,
}

impl Finder {
    /// Tries every address, a few at a time.
    fn check(&mut self, list: Vec<String>, ctx: &egui::Context) {
        (self.left, self.total) = (list.len(), list.len());
        self.found.clear();
        let jobs = std::sync::Arc::new(std::sync::Mutex::new(list));
        for _ in 0..8 {
            let (jobs, tx, ctx) = (jobs.clone(), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                while let Some(a) = jobs.lock().ok().and_then(|mut j| j.pop()) {
                    // Closing the window ends the search.
                    if tx.send(Tried::One(server::find(&a, "", "").ok().map(|(url, _)| url))).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
    }
}

enum Tried {
    /// The address that opened, or none.
    One(Option<String>),
    /// The home network has been looked through.
    Near(Vec<String>),
}

#[derive(Clone, Default, PartialEq)]
struct Keys {
    omdb: String,
    subtitles: String,
    languages: String,
}

type Found = Result<Vec<Subtitle>, String>;

#[derive(Default)]
enum Subs {
    #[default]
    Not,
    Looking(Receiver<Found>),
    Found(Vec<Subtitle>),
    Getting(Receiver<Result<(PathBuf, u32), String>>),
    Done(PathBuf, u32),
    Failed(String),
}

pub struct Watch {
    dir: PathBuf,
    cache: PathBuf,
    servers: Vec<Server>,
    /// The server and folder being looked at; None is the start page.
    at: Option<(usize, String)>,
    items: Vec<Item>,
    tiles: Vec<Tile>,
    folders: Vec<Item>,
    skipped: usize,
    list_rx: Option<Receiver<Result<Vec<Item>, String>>>,
    error: String,
    local: Vec<Tile>,
    local_from: usize,
    form: Option<Form>,
    finder: Option<Finder>,
    keys: Keys,
    keys_form: Option<Keys>,
    forget: Option<usize>,
    details: Option<(Arc<[Tile]>, usize)>,
    subs: Subs,
    info: HashMap<String, Info>,
    asked: HashSet<String>,
    queue: Arc<Queue>,
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    started: bool,
    /// Said once, e.g. when the day's free lookups are used up; lookups stop until a new key.
    trouble: String,
    /// Screenshot mode: a video to start as if it had been double-clicked.
    posed: Option<(Vec<Tile>, usize)>,
}

/// All episodes of a show share one entry.
fn key(n: &Name) -> String {
    format!("{}\n{}\n{}", n.title.to_lowercase(), n.year.unwrap_or(0), n.episode.is_some())
}

impl Watch {
    /// `dir` holds the servers, the keys and what was looked up.
    pub fn new(dir: PathBuf) -> Watch {
        let (tx, rx) = channel();
        Watch {
            cache: dir.join("films"),
            dir,
            servers: Vec::new(),
            at: None,
            items: Vec::new(),
            tiles: Vec::new(),
            folders: Vec::new(),
            skipped: 0,
            list_rx: None,
            error: String::new(),
            local: Vec::new(),
            local_from: usize::MAX,
            form: None,
            finder: None,
            keys: Keys { languages: "en".into(), ..Default::default() },
            keys_form: None,
            forget: None,
            details: None,
            subs: Subs::Not,
            info: HashMap::new(),
            asked: HashSet::new(),
            queue: Arc::default(),
            tx,
            rx,
            started: false,
            trouble: String::new(),
            posed: None,
        }
    }

    /// Screenshot mode only: `TIDYFOLD_WATCH=<address>` connects to a server, and
    /// `TIDYFOLD_WATCH_PICK=<n>` opens the details of the n-th video there.
    pub fn pose(&mut self, ctx: &egui::Context, frame: u64) {
        let Ok(address) = std::env::var("TIDYFOLD_WATCH") else { return };
        if let (3, Some(list)) = (frame, address.strip_prefix("find:")) {
            self.look_around(ctx);
            if let Some(f) = &mut self.finder {
                f.text = list.replace(' ', "\n");
                f.check(server::addresses(list), ctx);
            }
        } else if frame == 3 && !address.is_empty() {
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            let form = Form { address: address.clone(), rx: Some(rx), ..Default::default() };
            std::thread::spawn(move || {
                let _ = tx.send(server::find(&address, "", ""));
                ctx.request_repaint();
            });
            self.form = Some(form);
        }
        if frame == 40 {
            if let Some(i) = std::env::var("TIDYFOLD_WATCH_PICK").ok().and_then(|n| n.parse().ok()) {
                let tiles = if self.at.is_some() { self.tiles.clone() } else { self.local.clone() };
                if std::env::var_os("TIDYFOLD_WATCH_PLAY").is_some() {
                    self.posed = Some((tiles, i));
                } else {
                    self.details = Some((tiles.into(), i));
                }
            }
        }
    }

    /// Nothing is loading (for screenshots).
    pub fn settled(&self) -> bool {
        self.list_rx.is_none()
            && self.form.as_ref().is_none_or(|f| f.rx.is_none())
            && self.finder.as_ref().is_none_or(|f| f.left == 0 && !f.looking)
    }

    /// Reads the saved servers and keys the first time the screen is opened.
    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.servers = server::load(&self.dir.join("servers"));
        if let Ok(text) = std::fs::read_to_string(self.dir.join("watch-keys")) {
            for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
                match k {
                    "omdb" => self.keys.omdb = v.into(),
                    "opensubtitles" => self.keys.subtitles = v.into(),
                    "languages" => self.keys.languages = v.into(),
                    _ => {}
                }
            }
        }
    }

    /// A dialog is open: the window's own keys stay quiet.
    pub fn dialog(&self) -> bool {
        self.form.is_some() || self.keys_form.is_some() || self.details.is_some() || self.forget.is_some()
    }

    /// Escape: closes a dialog, or goes one folder up. False when there was nothing to do.
    pub fn back(&mut self, ctx: &egui::Context) -> bool {
        if self.dialog() {
            (self.form, self.keys_form, self.details, self.forget) = (None, None, None, None);
            return true;
        }
        let Some((i, url)) = self.at.clone() else { return false };
        match self.servers.get(i).and_then(|s| server::parent(s, &url)) {
            Some(up) => self.go(ctx, i, up),
            None => self.at = None,
        }
        true
    }

    fn save_servers(&self) -> Option<Ask> {
        let _ = std::fs::create_dir_all(&self.dir);
        server::save(&self.dir.join("servers"), &self.servers).err().map(|e| Ask::Say(format!("Couldn't save the server: {e}")))
    }

    fn go(&mut self, ctx: &egui::Context, i: usize, url: String) {
        let Some(server) = self.servers.get(i).cloned() else { return };
        let (tx, rx) = channel();
        let (ctx, to) = (ctx.clone(), url.clone());
        std::thread::spawn(move || {
            let _ = tx.send(server::list(&server, &to));
            ctx.request_repaint();
        });
        self.at = Some((i, url));
        self.list_rx = Some(rx);
        self.error.clear();
        self.show(Vec::new());
    }

    /// Splits a server's folder into folders and videos.
    fn show(&mut self, items: Vec<Item>) {
        let server = self.at.as_ref().and_then(|(i, _)| self.servers.get(*i));
        self.tiles = server.map(|s| items.iter().filter(|i| playable(i)).map(|i| tile_of(s, i)).collect()).unwrap_or_default();
        self.folders = items.iter().filter(|i| i.dir).cloned().collect();
        self.skipped = items.len() - self.tiles.len() - self.folders.len();
        self.items = items;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(got) = self.list_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.list_rx = None;
            match got {
                Ok(items) => self.show(items),
                Err(e) => self.error = e,
            }
        }
        while let Ok(a) = self.rx.try_recv() {
            let id = key(&a.name);
            match a.film {
                Ok(film) => {
                    let poster = a.poster.map(|img| ctx.load_texture(format!("poster:{id}"), img, egui::TextureOptions::LINEAR));
                    self.info.insert(id, Info { film, poster });
                }
                Err(e) => {
                    self.trouble = e;
                    self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
            }
        }
    }

    /// Asks for a film's details once, when its tile is first seen. Kept answers need no network.
    fn want(&mut self, ctx: &egui::Context, name: &Name) {
        if name.title.is_empty() || !self.trouble.is_empty() || !self.asked.insert(key(name)) {
            return;
        }
        if self.asked.len() == 1 {
            let (queue, tx, ctx, cache) = (self.queue.clone(), self.tx.clone(), ctx.clone(), self.cache.clone());
            std::thread::spawn(move || loop {
                let mut jobs = queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
                let (name, key) = loop {
                    match jobs.pop() {
                        Some(j) => break j, // the newest first: it's what is on screen
                        None => jobs = queue.ready.wait(jobs).unwrap_or_else(|e| e.into_inner()),
                    }
                };
                drop(jobs);
                if tx.send(look_up(&cache, name, &key)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner()).push((name.clone(), self.keys.omdb.clone()));
        self.queue.ready.notify_one();
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        videos: Option<&[FileRec]>,
        marks: &[Mark],
        search: &str,
        thumbs: &mut Thumbs,
    ) -> Option<Ask> {
        self.start();
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let mut ask = self.posed.take().map(|(t, i)| Ask::Play(t.into_iter().map(|t| t.clip).collect(), i));
        // The wall of this computer's videos, made again when the index changes.
        if let Some(v) = videos {
            if v.len() != self.local_from {
                self.local_from = v.len();
                self.local = v.iter().filter(|f| f.kind == Kind::Video).map(local_tile).collect();
                self.local.sort_by_key(|t| std::cmp::Reverse(t.modified));
            }
        }
        let frame = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 24, right: 12, top: 8, bottom: 0 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            self.head(ui, p, &ctx);
            ui.add_space(8.0);
            egui::ScrollArea::vertical().id_salt(("watch", &self.at)).auto_shrink(false).show(ui, |ui| {
                let find = search.trim().to_lowercase();
                let fits = |name: &str| find.split_whitespace().all(|w| name.to_lowercase().contains(w));
                let clicked = if self.at.is_some() {
                    self.server_page(ui, p, &ctx, thumbs, &fits)
                } else {
                    self.start_page(ui, p, &ctx, thumbs, marks, &fits, videos.is_some())
                };
                ask = clicked.or(ask.take());
                if self.info.values().any(|i| i.film.is_some()) {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Posters and details from OMDb (omdbapi.com), CC BY-NC 4.0. Ratings are IMDb's.")
                            .size(11.0)
                            .color(p.muted),
                    );
                }
                ui.add_space(24.0);
            });
        });
        ask = self.dialogs(&ctx, p, marks).or(ask);
        ask
    }

    fn head(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            match self.at.clone() {
                None => _ = ui.label(RichText::new("Videos here and on your servers").color(p.muted)),
                Some((i, url)) => {
                    if ui.button("Back").clicked() {
                        self.back(ctx);
                    }
                    let server = self.servers.get(i).cloned();
                    if let Some(s) = server {
                        if crumb(ui, p, &s.name) {
                            self.go(ctx, i, s.url.clone());
                        }
                        // The folders on the way here, each a way back.
                        let rest = url.strip_prefix(&s.url).unwrap_or("").trim_end_matches('/').to_string();
                        let mut so_far = s.url.clone();
                        for part in rest.split('/').filter(|x| !x.is_empty()) {
                            so_far += part;
                            so_far.push('/');
                            ui.label(RichText::new("›").color(p.muted));
                            if crumb(ui, p, &decode(part)) {
                                self.go(ctx, i, so_far.clone());
                            }
                        }
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                if ui.add(Button::new(RichText::new("Add a server").color(Color32::WHITE)).fill(p.accent_deep)).clicked() {
                    self.form = Some(Form::default());
                }
                if ui.button("Find servers").clicked() {
                    self.look_around(ctx);
                }
                let name = if self.keys.omdb.is_empty() { "Get posters and ratings" } else { "Posters and subtitles" };
                if ui.button(name).clicked() {
                    self.keys_form = Some(self.keys.clone());
                }
            });
        });
        if !self.trouble.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.trouble).color(p.danger));
                if ui.button("Try again").clicked() {
                    self.trouble.clear();
                    self.asked.clear();
                }
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_page(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        marks: &[Mark],
        fits: &dyn Fn(&str) -> bool,
        ready: bool,
    ) -> Option<Ask> {
        let mut ask = None;
        let going: Vec<(Tile, f32)> =
            marks.iter().filter_map(|m| Some((self.marked(m)?, m.share()))).filter(|(t, _)| fits(&t.clip.name)).take(12).collect();
        if !going.is_empty() {
            section(ui, p, "Continue watching", "");
            let (tiles, shares): (Vec<_>, Vec<_>) = going.into_iter().unzip();
            ask = self.wall(ui, p, ctx, thumbs, &tiles.iter().collect::<Vec<_>>(), &shares).or(ask);
        }
        section(ui, p, "Servers", "");
        if self.servers.is_empty() {
            ui.label(
                RichText::new(
                    "Have a media server, or does your internet provider run one for its customers? Add it and play its films here.",
                )
                .color(p.muted),
            );
        } else {
            let mut to = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
                for (i, s) in self.servers.iter().enumerate() {
                    let (r, resp) = ui.allocate_exact_size(vec2(240.0, 60.0), Sense::click());
                    let fill = if resp.hovered() { p.hover } else { p.card };
                    ui.painter().rect(r, CornerRadius::same(12), fill, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
                    server_icon(ui.painter(), r.left_center() + vec2(28.0, 0.0), p.accent);
                    let text = ui.painter().with_clip_rect(r.shrink(8.0));
                    text.text(r.left_center() + vec2(54.0, -9.0), Align2::LEFT_CENTER, &s.name, FontId::proportional(14.5), p.text);
                    let kind = if s.url.starts_with("ftp") { "FTP server" } else { "Web server" };
                    text.text(r.left_center() + vec2(54.0, 11.0), Align2::LEFT_CENTER, kind, FontId::proportional(11.5), p.muted);
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(&s.url);
                    if resp.clicked() {
                        to = Some((i, s.url.clone()));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Remove this server…").clicked() {
                            self.forget = Some(i);
                            ui.close();
                        }
                    });
                }
            });
            if let Some((i, url)) = to {
                self.go(ctx, i, url);
                return ask;
            }
        }
        // Lent to the wall, not copied: there can be thousands.
        let all = std::mem::take(&mut self.local);
        let tiles: Vec<&Tile> = all.iter().filter(|t| fits(&t.clip.name)).collect();
        section(ui, p, "On this computer", &if tiles.is_empty() { String::new() } else { count(tiles.len(), "video") });
        if !ready {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Looking for videos…").color(p.muted));
            });
        } else if tiles.is_empty() {
            ui.label(RichText::new("No videos found.").color(p.muted));
        }
        let ask = self.wall(ui, p, ctx, thumbs, &tiles, &[]).or(ask);
        self.local = all;
        ask
    }

    fn server_page(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        fits: &dyn Fn(&str) -> bool,
    ) -> Option<Ask> {
        if self.list_rx.is_some() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| ui.spinner());
            return None;
        }
        let (at, url) = self.at.clone()?;
        if !self.error.is_empty() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(&self.error).size(16.0).color(p.text));
                ui.add_space(8.0);
                if ui.button("Try again").clicked() {
                    self.go(ctx, at, url);
                }
            });
            return None;
        }
        let folders: Vec<Item> = self.folders.iter().filter(|f| fits(&f.name)).cloned().collect();
        let mut to = None;
        if !folders.is_empty() {
            let wide = ui.available_width() - 12.0;
            let cols = ((wide + 12.0) / 272.0).floor().max(1.0);
            let w = (wide - 12.0 * (cols - 1.0)) / cols;
            for row in folders.chunks(cols as usize) {
                let (r, _) = ui.allocate_exact_size(vec2(wide, 42.0), Sense::hover());
                if !ui.is_rect_visible(r) {
                    continue;
                }
                for (k, f) in row.iter().enumerate() {
                    let b = Rect::from_min_size(r.min + vec2(k as f32 * (w + 12.0), 0.0), vec2(w, 40.0));
                    let resp = ui
                        .interact(b, egui::Id::unique(("watch-dir", &f.url)), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.painter().rect_filled(b, CornerRadius::same(10), if resp.hovered() { p.hover } else { p.card });
                    crate::icons::paint(
                        ui.painter(),
                        Rect::from_center_size(b.left_center() + vec2(24.0, 0.0), egui::Vec2::splat(crate::icons::LINE)),
                        Kind::Folder,
                        "",
                        p,
                    );
                    line(ui, &f.name, b.left_center() + vec2(46.0, 0.0), b.width() - 56.0, 13.5, p.text);
                    if resp.clicked() {
                        to = Some(f.url.clone());
                    }
                }
            }
            ui.add_space(14.0);
        }
        if let Some(url) = to {
            self.go(ctx, at, url);
            return None;
        }
        let all = std::mem::take(&mut self.tiles);
        let tiles: Vec<&Tile> = all.iter().filter(|t| fits(&t.clip.name)).collect();
        let ask = self.wall(ui, p, ctx, thumbs, &tiles, &[]);
        let none = tiles.is_empty();
        self.tiles = all;
        if folders.is_empty() && none {
            let text = if self.items.is_empty() { "This folder is empty." } else { "No videos here." };
            ui.label(RichText::new(text).color(p.muted));
        }
        if self.skipped > 0 {
            ui.add_space(6.0);
            ui.label(RichText::new(format!("{} not shown", count(self.skipped, "other file"))).size(12.0).color(p.muted));
        }
        ask
    }

    /// Posters in rows. A click shows the details, a double click plays.
    fn wall(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, tiles: &[&Tile], done: &[f32]) -> Option<Ask> {
        let wide = ui.available_width() - 12.0;
        let cols = ((wide + GAP) / (CARD.x + GAP)).floor().max(1.0) as usize;
        let mut ask = None;
        for (row, chunk) in tiles.chunks(cols).enumerate() {
            let (r, _) = ui.allocate_exact_size(vec2(wide, CARD.y), Sense::hover());
            if !ui.is_rect_visible(r) {
                continue;
            }
            for (k, t) in chunk.iter().enumerate() {
                let i = row * cols + k;
                let card = Rect::from_min_size(r.min + vec2(k as f32 * (CARD.x + GAP), 0.0), CARD);
                self.want(ctx, &t.name);
                let id = egui::Id::unique(("watch-card", &t.clip.key, done.len()));
                let resp = ui.interact(card, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                let hot = ctx.animate_bool_with_time(id, resp.hovered(), crate::theme::anim(0.15));
                self.card(ui, p, ctx, thumbs, t, card, hot, done.get(i).copied());
                if resp.double_clicked() {
                    self.details = None;
                    ask = Some(Ask::Play(tiles.iter().map(|t| t.clip.clone()).collect(), i));
                } else if resp.clicked() {
                    self.subs = Subs::Not;
                    self.details = Some((tiles.iter().map(|t| (*t).clone()).collect(), i));
                }
            }
        }
        ask
    }

    #[allow(clippy::too_many_arguments)]
    fn card(&self, ui: &egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, t: &Tile, card: Rect, hot: f32, done: Option<f32>) {
        let r = Rect::from_min_size(card.min, POSTER).translate(vec2(0.0, 3.0 * (1.0 - hot)));
        let info = self.info.get(&key(&t.name));
        self.picture(ui, p, ctx, thumbs, t, r);
        if hot > 0.0 {
            ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(2.0, p.accent.gamma_multiply(hot)), egui::StrokeKind::Inside);
        }
        if let Some(rating) = info.and_then(|i| i.film.as_ref()).and_then(|f| f.rating.as_ref()) {
            let g = ui.painter().layout_no_wrap(rating.clone(), FontId::proportional(12.5), Color32::WHITE);
            let b = Rect::from_min_size(r.min + vec2(8.0, 8.0), vec2(g.size().x + 28.0, 22.0));
            ui.painter().rect_filled(b, CornerRadius::same(11), Color32::from_black_alpha(185));
            star(ui.painter(), b.left_center() + vec2(12.0, 0.0), 5.5);
            ui.painter().galley(pos2(b.left() + 21.0, b.center().y - g.size().y / 2.0), g, Color32::WHITE);
        }
        if let Some(k) = done {
            let b = Rect::from_min_max(pos2(r.left() + 8.0, r.bottom() - 12.0), pos2(r.right() - 8.0, r.bottom() - 8.0));
            ui.painter().rect_filled(b, CornerRadius::same(2), Color32::from_black_alpha(150));
            ui.painter().rect_filled(Rect::from_min_size(b.min, vec2(b.width() * k, 4.0)), CornerRadius::same(2), p.accent);
        }
        let film = info.and_then(|i| i.film.as_ref());
        line(ui, &title(t, film), pos2(card.left() + 2.0, r.bottom() + 16.0), CARD.x - 4.0, 13.5, p.text);
        line(ui, &under(t, film), pos2(card.left() + 2.0, r.bottom() + 34.0), CARD.x - 4.0, 11.5, p.muted);
    }

    /// The poster, else a frame of the video, else its name on a plain card.
    fn picture(&self, ui: &egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, t: &Tile, r: Rect) {
        let round = CornerRadius::same(10);
        ui.painter().rect_filled(r, round, p.card);
        let poster = self.info.get(&key(&t.name)).and_then(|i| i.poster.as_ref());
        let frame = match (&t.path, poster) {
            (Some(path), None) => thumbs.get(path, t.modified, t.size, ctx),
            _ => poster,
        };
        match frame {
            Some(tex) => {
                // Fills the card and cuts off what doesn't fit, like a poster in a frame.
                let (have, want) = (tex.aspect_ratio(), r.width() / r.height());
                let cut = if have > want { vec2((1.0 - want / have) / 2.0, 0.0) } else { vec2(0.0, (1.0 - have / want) / 2.0) };
                let uv = Rect::from_min_max(pos2(cut.x, cut.y), pos2(1.0 - cut.x, 1.0 - cut.y));
                egui::Image::new(tex).uv(uv).corner_radius(round).paint_at(ui, r);
            }
            None => {
                let color = crate::theme::kind_color(Kind::Video);
                ui.painter().circle_filled(r.center() - vec2(0.0, 34.0), 22.0, color.gamma_multiply(0.18));
                let c = r.center() - vec2(-2.0, 34.0);
                let tri = vec![c + vec2(-7.0, -10.0), c + vec2(10.0, 0.0), c + vec2(-7.0, 10.0)];
                ui.painter().add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
                let name = title(t, None);
                let mut job = egui::text::LayoutJob::simple(name, FontId::proportional(13.5), p.text, r.width() - 24.0);
                job.halign = egui::Align::Center;
                job.wrap.max_rows = 4;
                let g = ui.painter().layout_job(job);
                ui.painter().galley(pos2(r.center().x, r.center().y + 4.0), g, p.text);
            }
        }
    }

    /// Where a half-watched video is now: a file still here, or on a server still in the list.
    fn marked(&self, m: &Mark) -> Option<Tile> {
        if !m.key.contains("://") {
            let path = PathBuf::from(&m.key);
            let known = self.local.iter().find(|t| t.path.as_ref() == Some(&path));
            return known.cloned().or_else(|| {
                path.is_file().then(|| Tile {
                    clip: Clip::file(&path),
                    name: films::read_name(&crate::app::file_name(&path)),
                    size: 0,
                    modified: 0,
                    path: None,
                })
            });
        }
        let s = self.servers.iter().find(|s| m.key.starts_with(&s.url))?;
        let name = decode(m.key.trim_end_matches('/').rsplit('/').next()?);
        Some(tile_of(s, &Item { name, url: m.key.clone(), dir: false, size: None }))
    }

    // ---------- dialogs ----------

    fn dialogs(&mut self, ctx: &egui::Context, p: &Pal, marks: &[Mark]) -> Option<Ask> {
        self.add_dialog(ctx, p)
            .or_else(|| self.finder_dialog(ctx, p))
            .or_else(|| self.keys_dialog(ctx, p))
            .or_else(|| self.forget_dialog(ctx, p))
            .or_else(|| self.details_dialog(ctx, p, marks))
    }

    fn add_dialog(&mut self, ctx: &egui::Context, p: &Pal) -> Option<Ask> {
        let form = self.form.as_mut()?;
        let (mut ok, mut cancel) = (false, false);
        if let Some(got) = form.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            form.rx = None;
            match got {
                Ok((url, items)) => {
                    let name = url.split("://").nth(1).unwrap_or(&url).trim_end_matches('/').to_string();
                    let new = Server { name: decode(&name), url: url.clone(), user: form.user.clone(), password: form.password.clone() };
                    self.form = None;
                    self.servers.retain(|s| s.url != url);
                    self.servers.push(new);
                    self.at = Some((self.servers.len() - 1, url));
                    self.error.clear();
                    self.show(items);
                    return self.save_servers();
                }
                Err(e) => form.error = e,
            }
        }
        let busy = form.rx.is_some();
        crate::app::modal(ctx, "watch-add", |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new("Add a server").size(18.0));
            ui.label(
                RichText::new("Its IP address or name, for FTP servers and web pages that list files. A link to one video plays at once.")
                    .color(p.muted),
            );
            ui.add_space(8.0);
            let first = ui.add_enabled(!busy, field(&mut form.address, "172.16.50.4 or media.example.com"));
            if !std::mem::replace(&mut form.seen, true) {
                first.request_focus();
            }
            ui.add_enabled(!busy, field(&mut form.user, "Name (only if it needs one)"));
            ui.add_enabled(!busy, field(&mut form.password, "Password").password(true));
            if !form.password.is_empty() {
                ui.label(RichText::new("Kept in a file only you can read. FTP and http send it unencrypted.").size(12.0).color(p.muted));
            }
            if !form.error.is_empty() {
                ui.label(RichText::new(&form.error).color(p.danger));
            }
            ui.add_space(10.0);
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Looking for the server…").color(p.muted));
                });
            }
            (ok, cancel) = crate::app::buttons(ui, p, "Connect");
            ok |= ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        if cancel {
            self.form = None;
        } else if ok && !busy && !form.address.trim().is_empty() {
            form.error.clear();
            if let Some(clip) = link(form.address.trim()) {
                self.form = None;
                return Some(Ask::Play(vec![clip], 0));
            }
            let (tx, rx) = channel();
            let (a, u, w, ctx) = (form.address.trim().to_string(), form.user.clone(), form.password.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(server::find(&a, &u, &w));
                ctx.request_repaint();
            });
            form.rx = Some(rx);
        }
        None
    }

    fn look_around(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let (near, ctx) = (tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            // Only the ones that let us in without a password can be shown as open.
            let open = server::nearby().into_iter().filter_map(|a| server::find(&a, "", "").ok()).map(|(url, _)| url).collect();
            let _ = near.send(Tried::Near(open));
            ctx.request_repaint();
        });
        self.finder = Some(Finder { text: String::new(), seen: false, tx, rx, left: 0, total: 0, looking: true, found: Vec::new() });
    }

    fn finder_dialog(&mut self, ctx: &egui::Context, p: &Pal) -> Option<Ask> {
        let f = self.finder.as_mut()?;
        while let Ok(t) = f.rx.try_recv() {
            let new = match t {
                Tried::One(url) => {
                    f.left = f.left.saturating_sub(1);
                    url.into_iter().collect()
                }
                Tried::Near(urls) => {
                    f.looking = false;
                    urls
                }
            };
            for url in new {
                if !f.found.contains(&url) {
                    f.found.push(url);
                }
            }
        }
        let list = server::addresses(&f.text);
        let (mut check, mut close, mut add) = (false, ctx.input(|i| i.key_pressed(egui::Key::Escape)), None);
        crate::app::modal(ctx, "watch-find", |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Find servers").size(18.0));
            let about = "Many internet providers list media servers for their customers on their website. Paste the list, and see which ones open for you.";
            ui.add(egui::Label::new(RichText::new(about).color(p.muted)).wrap());
            ui.add_space(8.0);
            let hint = "172.16.50.4\nftp.example.com";
            let edit = TextEdit::multiline(&mut f.text).hint_text(hint).desired_rows(4).desired_width(f32::INFINITY);
            let field =
                egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| ui.add(edit.margin(egui::Margin::symmetric(10, 8)))).inner;
            if !std::mem::replace(&mut f.seen, true) {
                field.request_focus();
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let words = if list.is_empty() { "Check".to_string() } else { format!("Check {}", count(list.len(), "server")) };
                let go = Button::new(RichText::new(words).color(Color32::WHITE)).fill(p.accent_deep);
                check = ui.add_enabled(!list.is_empty() && f.left == 0, go).clicked();
                close |= ui.button("Close").clicked();
                if f.left > 0 {
                    ui.spinner();
                    ui.label(RichText::new(format!("{} of {} tried", f.total - f.left, f.total)).color(p.muted));
                } else if f.looking {
                    ui.spinner();
                    ui.label(RichText::new("Looking on your home network…").color(p.muted));
                }
            });
            ui.add_space(8.0);
            egui::ScrollArea::vertical().id_salt("found").max_height(200.0).show(ui, |ui| {
                for url in &f.found {
                    ui.horizontal(|ui| {
                        let there = self.servers.iter().any(|s| s.url == *url);
                        if there {
                            ui.add_enabled(false, Button::new("Added"));
                        } else if ui.button("Add").clicked() {
                            add = Some(url.clone());
                        }
                        ui.add(egui::Label::new(RichText::new(decode(url)).color(p.text)).truncate());
                    });
                }
            });
            if f.found.is_empty() && f.left == 0 && !f.looking {
                let none = if f.total > 0 { "None of these opened." } else { "No servers announced themselves on your home network." };
                ui.label(RichText::new(none).color(p.muted));
            }
            ui.label(RichText::new("Only play what you have the right to watch.").size(12.0).color(p.muted));
        });
        if check {
            f.check(list, ctx);
        }
        if close {
            self.finder = None;
        }
        let url = add?;
        let name = decode(url.split("://").nth(1).unwrap_or(&url).trim_end_matches('/'));
        self.servers.push(Server { name, url, user: String::new(), password: String::new() });
        self.save_servers()
    }

    fn keys_dialog(&mut self, ctx: &egui::Context, p: &Pal) -> Option<Ask> {
        let form = self.keys_form.as_mut()?;
        let (mut ok, mut cancel) = (false, false);
        crate::app::modal(ctx, "watch-keys", |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new("Posters, ratings and subtitles").size(18.0));
            ui.label(
                RichText::new(
                    "Both are free and need a key of your own. The titles of your videos are sent to them, and nothing else about you.",
                )
                .color(p.muted),
            );
            ui.add_space(10.0);
            for (what, link, hint, value) in [
                ("Posters and IMDb ratings: OMDb", "https://www.omdbapi.com/apikey.aspx", "OMDb key", &mut form.omdb),
                ("Subtitles: OpenSubtitles", "https://www.opensubtitles.com/consumers", "OpenSubtitles key", &mut form.subtitles),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(what).color(p.text));
                    let get = egui::Label::new(RichText::new("Get a free key").color(p.accent)).sense(Sense::click());
                    if ui.add(get).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(link).clicked() {
                        crate::app::open_path(Path::new(link));
                    }
                });
                ui.add(field(value, hint));
                ui.add_space(6.0);
            }
            ui.label(RichText::new("Subtitle languages, best first").color(p.text));
            ui.add(field(&mut form.languages, "en,bn"));
            ui.add_space(12.0);
            (ok, cancel) = crate::app::buttons(ui, p, "Save");
        });
        if cancel {
            self.keys_form = None;
        } else if ok {
            let mut k = self.keys_form.take()?;
            for v in [&mut k.omdb, &mut k.subtitles, &mut k.languages] {
                *v = v.trim().replace(['\n', '\r'], "");
            }
            self.keys = k;
            // Look again at everything, now with the key.
            self.trouble.clear();
            self.asked.clear();
            self.info.retain(|_, i| i.film.is_some());
            let text = format!("omdb={}\nopensubtitles={}\nlanguages={}\n", self.keys.omdb, self.keys.subtitles, self.keys.languages);
            if let Err(e) = private(&self.dir.join("watch-keys"), &text) {
                return Some(Ask::Say(format!("Couldn't save the keys: {e}")));
            }
        }
        None
    }

    fn forget_dialog(&mut self, ctx: &egui::Context, p: &Pal) -> Option<Ask> {
        let i = self.forget?;
        let name = self.servers.get(i)?.name.clone();
        let (mut ok, mut cancel) = (false, false);
        crate::app::modal(ctx, "watch-forget", |ui| {
            ui.set_width(360.0);
            ui.label(RichText::new(format!("Remove “{name}”?")).size(18.0));
            ui.label(RichText::new("Only from this list. Nothing on the server changes.").color(p.muted));
            ui.add_space(12.0);
            (ok, cancel) = crate::app::buttons(ui, p, "Remove");
        });
        if ok || cancel {
            self.forget = None;
        }
        if ok {
            self.servers.remove(i);
            self.at = None;
            return self.save_servers();
        }
        None
    }

    fn details_dialog(&mut self, ctx: &egui::Context, p: &Pal, marks: &[Mark]) -> Option<Ask> {
        let (tiles, i) = self.details.clone()?;
        let t = tiles.get(i)?.clone();
        self.poll_subs();
        let info = self.info.get(&key(&t.name));
        let film = info.and_then(|x| x.film.clone());
        let poster = info.and_then(|x| x.poster.clone());
        let mark = marks.iter().find(|m| m.key == t.clip.key);
        let (mut play, mut close, mut find, mut get) = (false, false, false, None);
        crate::app::modal(ctx, "watch-details", |ui| {
            ui.set_width(600.0);
            ui.horizontal_top(|ui| {
                if let Some(tex) = &poster {
                    ui.add(egui::Image::new(tex).fit_to_exact_size(vec2(180.0, 270.0)).corner_radius(10));
                    ui.add_space(12.0);
                }
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(title(&t, film.as_ref())).size(22.0).color(p.text)).wrap());
                    ui.label(RichText::new(under(&t, film.as_ref())).color(p.muted));
                    if let Some(f) = &film {
                        if let Some(rating) = &f.rating {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                                star(ui.painter(), r.center(), 7.0);
                                ui.label(RichText::new(rating).size(17.0).color(p.text));
                                let votes = if f.votes.is_empty() { "IMDb".into() } else { format!("IMDb, {} votes", f.votes) };
                                ui.label(RichText::new(votes).color(p.muted));
                            });
                        }
                        let facts: Vec<&str> = [f.runtime.as_str(), f.genre.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
                        ui.label(RichText::new(facts.join(" · ")).color(p.muted));
                        ui.add_space(6.0);
                        ui.add(egui::Label::new(RichText::new(&f.plot).color(p.text)).wrap());
                    } else if self.keys.omdb.is_empty() {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Add a free OMDb key to see its poster, story and IMDb rating.").color(p.muted));
                    }
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(&t.clip.name).size(11.5).color(p.muted)).wrap());
                });
            });
            self.subs_ui(ui, p, &mut find, &mut get);
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let words = mark.map_or_else(|| "Play".into(), |m| format!("Continue from {}", clock(m.time)));
                let b = Button::new(RichText::new(words).color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(vec2(130.0, 34.0));
                play = ui.add(b).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter));
                close = ui.add(Button::new("Close").min_size(vec2(80.0, 34.0))).clicked();
            });
        });
        if find {
            self.look_for_subs(ctx, &t, film.as_ref());
        }
        if let Some(s) = get {
            self.get_sub(ctx, &t, s);
        }
        if close {
            self.details = None;
        }
        if play {
            self.details = None;
            let mut list: Vec<Clip> = tiles.iter().map(|t| t.clip.clone()).collect();
            if let Subs::Done(f, _) = &self.subs {
                list[i].subtitles = Some(f.clone());
            }
            return Some(Ask::Play(list, i));
        }
        None
    }

    fn subs_ui(&self, ui: &mut egui::Ui, p: &Pal, find: &mut bool, get: &mut Option<Subtitle>) {
        if self.keys.subtitles.is_empty() {
            return;
        }
        ui.add_space(12.0);
        match &self.subs {
            Subs::Not => *find = ui.button("Find subtitles").clicked(),
            Subs::Looking(_) | Subs::Getting(_) => _ = ui.spinner(),
            Subs::Failed(e) => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(e).color(p.danger));
                    *find = ui.button("Try again").clicked();
                });
            }
            Subs::Found(all) if all.is_empty() => _ = ui.label(RichText::new("No subtitles found in your languages.").color(p.muted)),
            Subs::Found(all) => {
                egui::ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
                    for s in all.iter().take(40) {
                        ui.horizontal(|ui| {
                            if ui.button("Get").clicked() {
                                *get = Some(s.clone());
                            }
                            let deaf = if s.hearing_impaired { " · for the hard of hearing" } else { "" };
                            ui.label(RichText::new(format!("{}{deaf}", s.language)).color(p.text));
                            ui.add(egui::Label::new(RichText::new(&s.release).size(12.0).color(p.muted)).truncate());
                        });
                    }
                });
            }
            Subs::Done(f, left) => {
                let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ui.label(RichText::new(format!("Ready: {name}. {} left today", count(*left as usize, "download"))).color(p.accent));
            }
        }
    }

    fn poll_subs(&mut self) {
        let next = match &self.subs {
            Subs::Looking(rx) => rx.try_recv().ok().map(|r| r.map_or_else(Subs::Failed, Subs::Found)),
            Subs::Getting(rx) => rx.try_recv().ok().map(|r| r.map_or_else(Subs::Failed, |(f, left)| Subs::Done(f, left))),
            _ => None,
        };
        if let Some(n) = next {
            self.subs = n;
        }
    }

    fn look_for_subs(&mut self, ctx: &egui::Context, t: &Tile, film: Option<&Film>) {
        let (tx, rx) = channel();
        let (k, name, langs, path, ctx) =
            (self.keys.subtitles.clone(), t.name.clone(), self.keys.languages.clone(), t.path.clone(), ctx.clone());
        let imdb = film.map(|f| f.imdb_id.clone()).filter(|s| !s.is_empty());
        std::thread::spawn(move || {
            let hash = path.as_deref().and_then(films::hash);
            let _ = tx.send(films::find_subtitles(&k, &name, imdb.as_deref(), &langs, hash));
            ctx.request_repaint();
        });
        self.subs = Subs::Looking(rx);
    }

    fn get_sub(&mut self, ctx: &egui::Context, t: &Tile, s: Subtitle) {
        let (tx, rx) = channel();
        // Beside the video when it's here, so every player finds it; else in Tidyfold's cache.
        let file = format!(
            "{}.{}.srt",
            crate::player::stem(&t.clip.name).replace(['/', '\\', ':'], " "),
            s.language.replace(['/', '\\', '.'], "")
        );
        let dir = t.path.as_ref().and_then(|p| p.parent()).map_or_else(|| self.cache.join("subtitles"), Path::to_path_buf);
        let (k, ctx) = (self.keys.subtitles.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let to = films::free_name(&dir.join(file));
            let _ = tx.send(films::get_subtitle(&k, s.file_id, &to).map(|left| (to, left)));
            ctx.request_repaint();
        });
        self.subs = Subs::Getting(rx);
    }
}

fn look_up(cache: &Path, name: Name, omdb: &str) -> Answer {
    let film = match films::cached(cache, &name) {
        Some(known) => Ok(known),
        None if omdb.is_empty() => Ok(None),
        None => films::details(omdb, &name).inspect(|f| films::remember(cache, &name, f.as_ref())),
    };
    let poster = film.as_ref().ok().and_then(Option::as_ref).and_then(|f| {
        let url = f.poster.as_deref()?;
        let id = if f.imdb_id.chars().all(|c| c.is_ascii_alphanumeric()) && !f.imdb_id.is_empty() { &f.imdb_id } else { return None };
        let file = cache.join(format!("{id}.poster"));
        if !file.exists() {
            if omdb.is_empty() {
                return None;
            }
            films::poster(url, &file).ok()?;
        }
        let img = image::load_from_memory(&std::fs::read(&file).ok()?).ok()?.thumbnail(360, 540).to_rgba8();
        Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
    });
    Answer { name, film, poster }
}

/// A typed address that is one video or live stream, not a server's folder.
fn link(address: &str) -> Option<Clip> {
    let (scheme, rest) = address.split_once("://")?;
    if !["http", "https", "ftp"].contains(&scheme.to_ascii_lowercase().as_str()) || !rest.contains('/') {
        return None;
    }
    let path = rest.split(['?', '#']).next()?;
    let name = decode(path.rsplit('/').next()?);
    let ext = Path::new(&name).extension()?.to_string_lossy().to_lowercase();
    let media = ["m3u8", "mpd", "ts"].contains(&ext.as_str()) || matches!(kinds::of(Path::new(&name), false), Kind::Video | Kind::Audio);
    // The key is written down when the video is stopped part-way: never with a password in it.
    let host = rest.split('/').next()?;
    let bare = host.rsplit('@').next()?;
    let key = format!("{scheme}://{bare}{}", &rest[host.len()..]);
    media.then(|| Clip { open: server::plain_ftp(address), key, name, subtitles: None })
}

/// Writes a file only this person can read, all at once.
fn private(to: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = to.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&tmp)?.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, to)
}

fn playable(i: &Item) -> bool {
    !i.dir && matches!(kinds::of(Path::new(&i.name), false), Kind::Video | Kind::Audio)
}

fn tile_of(s: &Server, i: &Item) -> Tile {
    let clip = Clip { name: i.name.clone(), open: server::play_url(s, &i.url), key: i.url.clone(), subtitles: None };
    let name = if kinds::of(Path::new(&i.name), false) == Kind::Video { films::read_name(&i.name) } else { Name::default() };
    Tile { clip, name, size: i.size.unwrap_or(0), modified: 0, path: None }
}

fn local_tile(f: &FileRec) -> Tile {
    let clip = Clip::file(&f.path);
    Tile { name: films::read_name(&clip.name), clip, size: f.size, modified: f.modified, path: Some(f.path.clone()) }
}

fn title(t: &Tile, film: Option<&Film>) -> String {
    match film {
        Some(f) if !f.title.is_empty() => f.title.clone(),
        _ if !t.name.title.is_empty() => t.name.title.clone(),
        _ => crate::player::stem(&t.clip.name),
    }
}

/// "2021", "S2 E5 · 2005", or the size when nothing better is known.
fn under(t: &Tile, film: Option<&Film>) -> String {
    let mut v = Vec::new();
    if let Some(e) = t.name.episode {
        v.push(t.name.season.map_or_else(|| format!("E{e}"), |s| format!("S{s} E{e}")));
    }
    match film.map(|f| f.year.clone()).filter(|y| !y.is_empty()).or_else(|| t.name.year.map(|y| y.to_string())) {
        Some(y) => v.push(y),
        None if t.size > 0 => v.push(crate::time::size(t.size)),
        None => {}
    }
    v.join(" · ")
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `%20` and the like, for showing.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16)).map(|d| d as u8);
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        match (b[i], hex(b.get(i + 1)), hex(b.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push(h * 16 + l);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn field<'a>(value: &'a mut String, hint: &'a str) -> TextEdit<'a> {
    TextEdit::singleline(value).hint_text(hint).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8))
}

fn section(ui: &mut egui::Ui, p: &Pal, name: &str, right: &str) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(16.0).color(p.text));
        ui.label(RichText::new(right).size(12.0).color(p.muted));
    });
    ui.add_space(4.0);
}

fn crumb(ui: &mut egui::Ui, p: &Pal, name: &str) -> bool {
    let l = egui::Label::new(RichText::new(name).size(16.0).color(p.text)).truncate().sense(Sense::click());
    ui.add(l).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// One line of text, centred on `at.y`, with "…" when it's too long.
fn line(ui: &egui::Ui, text: &str, at: egui::Pos2, width: f32, size: f32, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let g = ui.painter().layout_job(job);
    ui.painter().galley(at - vec2(0.0, g.size().y / 2.0), g, color);
}

/// Drawn, so it never shows as a blank box: five kite shapes around the middle.
fn star(painter: &egui::Painter, c: egui::Pos2, r: f32) {
    let gold = Color32::from_rgb(0xf0, 0xc0, 0x40);
    let at = |k: f32, r: f32| {
        let a = -std::f32::consts::FRAC_PI_2 + k * std::f32::consts::PI / 5.0;
        c + vec2(a.cos(), a.sin()) * r
    };
    for k in 0..5 {
        let k = k as f32 * 2.0;
        painter.add(egui::Shape::convex_polygon(
            vec![c, at(k - 1.0, r * 0.45), at(k, r), at(k + 1.0, r * 0.45)],
            gold,
            Stroke::new(0.5, gold),
        ));
    }
}

fn server_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    for y in [-7.0, 7.0] {
        let r = Rect::from_center_size(c + vec2(0.0, y), vec2(26.0, 11.0));
        painter.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.6, color), egui::StrokeKind::Middle);
        painter.circle_filled(r.left_center() + vec2(6.0, 0.0), 1.7, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_files_become_tiles_without_showing_the_password() {
        let s = Server { name: "s".into(), url: "ftp://10.0.0.2/".into(), user: "me".into(), password: "p@ss".into() };
        let i = Item { name: "Show.S02E05.720p.mkv".into(), url: "ftp://10.0.0.2/Show.S02E05.720p.mkv".into(), dir: false, size: Some(5) };
        assert!(playable(&i));
        let t = tile_of(&s, &i);
        assert!(!t.clip.key.contains("p@ss") && !t.clip.key.contains("me"), "what's saved has no password");
        assert!(t.clip.open.contains("p%40ss"));
        assert_eq!(under(&t, None), "S2 E5 · 5 bytes".replace("5 bytes", &crate::time::size(5)));
    }

    #[test]
    fn a_video_link_is_told_from_a_server() {
        assert_eq!(link("http://h/a/The%20Film.mkv?t=1").unwrap().name, "The Film.mkv");
        assert!(link("https://h/live/tv.m3u8").is_some());
        assert_eq!(link("ftp://h/A%20B.mp4").unwrap().open, "ftp://h/A B.mp4");
        let c = link("ftp://me:p%40ss@h/A.mkv").unwrap();
        assert_eq!((c.key.as_str(), c.open.as_str()), ("ftp://h/A.mkv", "ftp://me:p%40ss@h/A.mkv"));
        for server in ["http://h/films/", "192.168.0.4", "http://media.mp4", "file:///etc/a.mp4"] {
            assert!(link(server).is_none(), "{server}");
        }
    }

    #[test]
    fn plurals_and_names() {
        assert_eq!(count(1, "video"), "1 video");
        assert_eq!(count(2, "video"), "2 videos");
        assert_eq!(decode("The%20Long%20Road%"), "The Long Road%");
    }
}
