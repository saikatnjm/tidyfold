//! The Movies screen: videos on this computer and on media servers, as a wall of posters. Part of
//! the optional player. The film library's ratings and genres are matched here, from whole public
//! tables. Posters and stories from OMDb need the person's own free key: without it, only a
//! film whose page is opened is looked up, on Wikidata and Wikipedia, once the ratings are on.
use crate::films::{self, Film, Name, Subtitle};
use crate::index::FileRec;
use crate::kinds::{self, Kind};
use crate::library::{self, Filter, Library, Sort};
use crate::player::{clock, Clip, Mark};
use crate::posters::Posters;
use crate::ratings::{self, Fact, GENRES};
use crate::server::{self, Item, Server};
use crate::shelf::Shelf;
use crate::theme::Pal;
use crate::thumbs::Thumbs;
use eframe::egui::{
    self, pos2, vec2, Align2, Button, Color32, ColorImage, CornerRadius, FontId, Rect, RichText, Sense, Stroke, TextEdit, TextureHandle,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

const CARD: egui::Vec2 = vec2(150.0, 280.0);
const POSTER: egui::Vec2 = vec2(150.0, 224.0);
const GAP: f32 = 18.0;

/// What to do after a frame of this screen.
pub enum Ask {
    Play(Vec<Clip>, usize),
    Say(String),
    /// Forget where this video was stopped.
    Forget(String),
    /// Look for this computer's films (only Tidyfold Movies waits to be asked).
    Local,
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

/// Which of the start page's lists is open, once there are servers.
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Films,
    Series,
    ForYou,
    List,
    Lists,
    Watched,
    Here,
    Servers,
}

const PAGES: [(Page, &str); 8] = [
    (Page::Films, "Films"),
    (Page::Series, "Series"),
    (Page::ForYou, "For you"),
    (Page::List, "Watch later"),
    (Page::Lists, "Playlists"),
    (Page::Watched, "Watched"),
    (Page::Here, "On this computer"),
    (Page::Servers, "Servers"),
];

/// One card in a row or on a list.
#[derive(Clone)]
enum Shown {
    /// In the library: its place there.
    Film(u32),
    Video(Box<Tile>),
    /// A folder on a server: a series, or a season.
    Folder(String, String),
}

/// What the lists hold, worked out again only when something behind it changed.
#[derive(Default)]
struct Known {
    of: Option<(i64, usize, u32, usize, usize, i64, usize)>,
    /// With the mark's address and how much has been watched.
    going: Vec<(Shown, String, f32)>,
    list: Vec<Shown>,
    watched: Vec<Shown>,
    lists: Vec<Vec<Shown>>,
    /// Of films in the library: watched, or how far.
    seen: HashSet<u32>,
    begun: HashMap<u32, f32>,
    rows: Vec<(String, Vec<u32>)>,
}

/// Fetching the ratings, in the background.
struct Fetching {
    rx: Receiver<Result<(), String>>,
    progress: Arc<ratings::Progress>,
}

type Opened = (Vec<Clip>, usize);

/// A copy to look into: its server, address, whether that is the video itself, and what's known.
type Job = (Server, String, bool, Version);

/// Reading the servers, in the background.
struct Reading {
    rx: Receiver<Option<Library>>,
    progress: Arc<library::Progress>,
}

/// One copy of a film, once its folder has been read.
#[derive(Clone)]
struct Version {
    /// Without its quality, which is shown on its own.
    about: String,
    quality: u8,
    place: String,
    /// None: its server didn't answer, or there's no video in it.
    tile: Option<Tile>,
}

/// The film whose details are open.
struct Chosen {
    /// The library's name for it.
    key: String,
    fact: Option<Fact>,
    title: String,
    year: u16,
    name: Name,
    /// The folder its poster is in.
    url: String,
    server: Server,
    rx: Option<Receiver<Vec<Version>>>,
    copies: Vec<Version>,
    /// Play the best copy as soon as it's known.
    play: bool,
}

pub struct Watch {
    /// This computer's films wait until they're asked for (Tidyfold Movies).
    pub local_off: bool,
    /// The playlist whose cards are being drawn.
    on_list: Option<usize>,
    /// Play this playlist, from the card with this key.
    from: Option<(usize, String)>,
    renaming: Option<(usize, String)>,
    /// Asked whether to delete it.
    dropping: Option<usize>,
    /// Why a playlist didn't play.
    list_note: String,
    abouts: crate::about::Abouts,
    /// Start with the 1080p copy, not the 720p one.
    pub high_quality: bool,
    /// Files here that are neither films nor folders: games, software, subtitles.
    rest: Vec<Item>,
    first_address: String,
    shelf: Shelf,
    known: Known,
    /// Beside the library's films, in their order. Empty until the ratings were fetched.
    facts: Vec<Fact>,
    facts_rx: Option<Receiver<Vec<Fact>>>,
    fetching: Option<Fetching>,
    /// None: never fetched.
    rated: Option<bool>,
    fetch_error: String,
    /// The episodes around one that is about to play.
    opening: Option<Receiver<Opened>>,
    /// The folder a card led to: from there, back is back to the cards.
    entry: Option<String>,
    matched: bool,
    /// By a video's folder: where its poster is.
    covers: HashMap<String, String>,
    /// The search in the kind the page doesn't show, and its films.
    others: ((String, bool, i64), Vec<u32>),
    sites_text: String,
    /// Films can be loaded before they're watched (a switch in Settings).
    pub read_ahead: bool,
    page: Page,
    library: Library,
    /// What the filters let through; made again when `asked_for` changes.
    fitting: Vec<u32>,
    filter: Filter,
    asked_for: Option<Filter>,
    languages: Vec<u8>,
    reading: Option<Reading>,
    /// The servers couldn't be read this time; not tried again by itself.
    unread: bool,
    pub posters: Posters,
    chosen: Option<Chosen>,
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
    film_posed: bool,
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
            local_off: false,
            high_quality: false,
            rest: Vec::new(),
            first_address: String::new(),
            shelf: Shelf::default(),
            known: Known::default(),
            facts: Vec::new(),
            facts_rx: None,
            fetching: None,
            rated: None,
            fetch_error: String::new(),
            opening: None,
            on_list: None,
            from: None,
            renaming: None,
            dropping: None,
            list_note: String::new(),
            abouts: crate::about::Abouts::new(dir.join("about")),
            entry: None,
            matched: false,
            covers: HashMap::new(),
            others: Default::default(),
            sites_text: String::new(),
            read_ahead: true,
            page: Page::Films,
            library: Library::default(),
            fitting: Vec::new(),
            filter: Filter::default(),
            asked_for: None,
            languages: Vec::new(),
            reading: None,
            unread: false,
            posters: Posters::new(dir.join("posters")),
            chosen: None,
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
            film_posed: false,
        }
    }

    /// Screenshot mode only: `TIDYFOLD_WATCH=<address>` connects to a server, and
    /// `TIDYFOLD_WATCH_PICK=<n>` opens the details of the n-th video there.
    pub fn pose(&mut self, ctx: &egui::Context, frame: u64) {
        // `TIDYFOLD_MOVIES=<n>` opens a page.
        if let (1, Some((page, _))) = (frame, std::env::var("TIDYFOLD_MOVIES").ok().and_then(|n| PAGES.get(n.parse::<usize>().ok()?))) {
            self.page = *page;
        }
        // `TIDYFOLD_FILM=<words>` opens the best fit in the library.
        let early = self.library.is_empty() || self.facts.is_empty() && self.rated.is_some();
        if let (false, false, Ok(words)) = (self.film_posed, early, std::env::var("TIDYFOLD_FILM")) {
            self.film_posed = true;
            let best = self.library.search(&Filter { text: words, ..Default::default() }, &[]).first().copied();
            if let Some(n) = best {
                self.choose_film(ctx, n, std::env::var_os("TIDYFOLD_WATCH_PLAY").is_some());
            }
        }
        // On the Playlists page, `TIDYFOLD_WATCH_PLAY` plays the first one from its second card.
        if self.page == Page::Lists && !early && !self.film_posed && std::env::var_os("TIDYFOLD_WATCH_PLAY").is_some() {
            if let Some(s) = self.known.lists.first().and_then(|l| l.get(1)) {
                (self.from, self.film_posed) = (Some((0, self.named(s).0)), true);
            }
        }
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
            && self.reading.is_none()
            && self.facts_rx.is_none()
            && self.opening.is_none()
            && (self.film_posed || std::env::var_os("TIDYFOLD_FILM").is_none())
            && self.posters.settled()
            && self.abouts.settled()
            && self.from.is_none()
            && (self.film_posed || self.page != Page::Lists || std::env::var_os("TIDYFOLD_WATCH_PLAY").is_none())
            && self.chosen.as_ref().is_none_or(|c| c.rx.is_none())
    }

    /// Reads the saved servers and keys the first time the screen is opened.
    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.servers = server::load(&self.dir.join("servers"));
        self.shelf = Shelf::load(&self.dir.join("shelf"));
        self.rated = ratings::stale(&self.dir.join("ratings"));
        let saved = std::fs::read_to_string(self.dir.join("library")).ok().and_then(Library::read);
        self.take_library(saved.unwrap_or_default());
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
        self.form.is_some() || self.keys_form.is_some() || self.details.is_some() || self.forget.is_some() || self.chosen.is_some()
    }

    /// Escape: closes a dialog, or goes one folder up. False when there was nothing to do.
    pub fn back(&mut self, ctx: &egui::Context) -> bool {
        if self.dialog() {
            (self.form, self.keys_form, self.details, self.forget, self.chosen) = (None, None, None, None, None);
            return true;
        }
        let Some((i, url)) = self.at.clone() else { return false };
        if self.entry.as_ref() == Some(&url) {
            (self.at, self.entry) = (None, None);
            return true;
        }
        match self.servers.get(i).and_then(|s| server::parent(s, &url)) {
            Some(up) => self.go(ctx, i, up),
            // A welcome page's folders are on other servers: from there, back to the page itself.
            None if self.servers.get(i).is_some_and(|s| !url.starts_with(&s.url)) => self.go(ctx, i, self.servers[i].url.clone()),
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
        self.rest = items.iter().filter(|i| !i.dir && !playable(i)).cloned().collect();
        self.skipped = items.len() - self.tiles.len() - self.folders.len();
        self.items = items;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.posters.poll(ctx);
        if let Some(f) = self.facts_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.facts_rx = None;
            // Made for this very list, or it has changed since and new ones are on the way.
            if f.is_empty() || f.len() == self.library.movies.len() {
                self.facts = f;
                self.asked_for = None;
                if let Some(c) = &mut self.chosen {
                    let n = self.library.places(&[&c.key])[0];
                    c.fact = n.and_then(|n| self.facts.get(n as usize)).copied().filter(|f| f.imdb > 0);
                }
            }
        }
        if let Some(f) = &self.fetching {
            match f.rx.try_recv() {
                Ok(got) => {
                    self.fetching = None;
                    self.fetch_error = got.err().unwrap_or_default();
                    self.rated = ratings::stale(&self.dir.join("ratings"));
                    self.match_facts(ctx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.fetching = None,
                Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(500)),
            }
        }
        if let Some(r) = &self.reading {
            match r.rx.try_recv() {
                Ok(got) => {
                    self.reading = None;
                    self.unread = got.is_none();
                    if let Some(l) = got {
                        self.take_library(l);
                        self.match_facts(ctx);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => (self.reading, self.unread) = (None, true),
                Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(300)),
            }
        }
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

    fn take_library(&mut self, l: Library) {
        self.library = l;
        self.languages = self.library.languages();
        self.asked_for = None;
        self.filter.root = None;
        self.facts.clear();
        self.covers.clear();
    }

    /// Finds the library's films in the ratings, off the window's thread.
    fn match_facts(&mut self, ctx: &egui::Context) {
        if self.rated.is_none() || self.library.is_empty() {
            return;
        }
        let (tx, rx) = channel();
        let (file, text, ctx) = (self.dir.join("ratings"), self.library.text().to_string(), ctx.clone());
        std::thread::spawn(move || {
            let facts = Library::read(text).map(|l| ratings::load(&file, &l)).unwrap_or_default();
            let _ = tx.send(facts);
            ctx.request_repaint();
        });
        self.facts_rx = Some(rx);
    }

    fn fetch_ratings(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let progress = Arc::new(ratings::Progress::default());
        let (file, p, ctx) = (self.dir.join("ratings"), progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(ratings::build(&file, &p));
            ctx.request_repaint();
        });
        self.fetch_error.clear();
        self.fetching = Some(Fetching { rx, progress });
    }

    /// A video was watched to the end.
    /// What the player leaves for the lists, and the playlists' names for it.
    pub fn trade(&mut self, c: &mut crate::player::Cinema) {
        if let Some(s) = c.wait.take() {
            self.start();
            self.shelf.list_or_not(&s.key, &s.title, &s.url);
        }
        if c.open() {
            self.start();
            c.later = self.shelf.listed(c.shelf_key());
        }
        for s in std::mem::take(&mut c.seen) {
            self.start();
            self.shelf.saw(&s.key, &s.title, &s.url);
        }
        for (name, s) in std::mem::take(&mut c.keep) {
            self.start();
            let i = self.shelf.lists.iter().position(|l| l.0 == name).unwrap_or_else(|| self.shelf.new_list());
            if !self.shelf.on_list(i, &s.key) {
                self.shelf.put(i, &s.key, &s.title, &s.url);
            }
        }
        if c.wants_lists() {
            self.start();
            c.lists = self.shelf.lists.iter().map(|l| l.0.clone()).collect();
        }
    }

    /// Works out what the lists hold.
    fn know(&mut self, marks: &[Mark]) {
        let day = crate::time::now() / 86400;
        let newest = marks.first().map_or(0, |m| m.when);
        let of = (
            self.library.built,
            self.library.movies.len() + self.facts.len(),
            self.shelf.edition,
            marks.len(),
            self.local.len(),
            newest + day,
            self.servers.len(),
        );
        if self.known.of == Some(of) {
            return;
        }
        let mut k = Known { of: Some(of), ..Default::default() };
        let urls: Vec<&str> = marks.iter().map(|m| m.key.as_str()).collect();
        let mut shows = HashSet::new();
        for (m, film) in marks.iter().zip(self.library.holding(&urls)) {
            if let Some(n) = film {
                let new = !k.begun.contains_key(&n);
                // The last watched first: that's the episode a series is at.
                k.begun.entry(n).or_insert(m.share());
                if new && !self.library.movies[n as usize].series {
                    k.going.push((Shown::Film(n), m.key.clone(), m.share()));
                    continue;
                }
            }
            let Some(t) = self.marked(m) else { continue };
            // One card for a show, at its last episode.
            if t.name.episode.is_none() || shows.insert(t.name.title.to_lowercase()) {
                k.going.push((Shown::Video(Box::new(t)), m.key.clone(), m.share()));
            }
        }
        k.going.truncate(24);
        let place = |all: &[crate::shelf::Entry]| -> Vec<Shown> {
            let keys: Vec<&str> = all.iter().map(|e| e.key.as_str()).collect();
            let one = |(e, n): (&crate::shelf::Entry, Option<u32>)| match n {
                Some(n) => Some(Shown::Film(n)),
                None if e.url.contains("://") && e.url.ends_with('/') => Some(Shown::Folder(e.title.clone(), e.url.clone())),
                None => {
                    let key = if e.url.is_empty() { e.key.clone() } else { e.url.clone() };
                    self.marked(&Mark { key, time: 0.0, length: 0.0, when: 0 }).map(|t| Shown::Video(Box::new(t)))
                }
            };
            all.iter().zip(self.library.places(&keys)).filter_map(one).collect()
        };
        k.list = place(&self.shelf.list);
        k.watched = place(&self.shelf.watched);
        k.lists = self.shelf.lists.iter().map(|l| place(&l.1)).collect();
        k.seen = k.watched.iter().filter_map(|s| if let Shown::Film(n) = s { Some(*n) } else { None }).collect();
        k.rows = self.suggest(&k, day);
        self.known = k;
    }

    /// "Picked for you", and a row for each liked genre.
    fn suggest(&self, k: &Known, day: i64) -> Vec<(String, Vec<u32>)> {
        if self.facts.is_empty() {
            return Vec::new();
        }
        let mut likes: Vec<(usize, u8)> = GENRES.iter().enumerate().map(|(i, g)| (i, self.shelf.liked(g.0))).filter(|l| l.1 > 0).collect();
        likes.sort_by_key(|l| std::cmp::Reverse(l.1));
        let this_year = crate::time::civil(day).0 as u16;
        let fresh = |n: &u32| !k.seen.contains(n) && !k.begun.contains_key(n) && !self.library.movies[*n as usize].series;
        // Changes a little every day, and only then.
        let chance = |n: u32| (films::fnv(&format!("{day} {n}")) % 1000) as f32 / 400.0;
        let mut picks: Vec<(u32, f32)> = Vec::new();
        for (n, (m, f)) in (0u32..).zip(self.library.movies.iter().zip(&self.facts)) {
            let liked: f32 = likes.iter().filter(|(i, _)| f.genres & (1 << i) != 0).map(|(_, w)| f32::from(*w)).sum();
            if liked == 0.0 || !fresh(&n) {
                continue;
            }
            let new = if m.year + 3 >= this_year {
                1.5
            } else if m.year >= 2010 {
                0.6
            } else {
                0.0
            };
            picks.push((n, liked.min(6.0) + new + (f.weight() - 60.0) / 6.0 + chance(n)));
        }
        picks.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut rows = vec![("Picked for you".to_string(), picks.iter().take(24).map(|p| p.0).collect())];
        for (i, _) in likes {
            let mut v: Vec<u32> =
                (0u32..).zip(&self.facts).filter(|(n, f)| f.genres & (1 << i) != 0 && f.rating >= 60 && fresh(n)).map(|x| x.0).collect();
            v.sort_by_key(|n| (std::cmp::Reverse(self.library.movies[*n as usize].year), std::cmp::Reverse(self.facts[*n as usize].votes)));
            v.truncate(24);
            rows.push((GENRES[i].0.to_string(), v));
        }
        rows.retain(|r: &(String, Vec<u32>)| !r.1.is_empty());
        rows
    }

    /// Plays one video; an episode with the ones around it, so the next follows.
    fn play_alone(&mut self, ctx: &egui::Context, t: &Tile) -> Option<Ask> {
        let alone = Some(Ask::Play(vec![t.clip.clone()], 0));
        if t.name.episode.is_none() {
            return alone;
        }
        let place = |all: Vec<Clip>| all.iter().position(|c| c.key == t.clip.key).map(|i| (all, i));
        if let Some(path) = &t.path {
            let dir = path.parent();
            let near = self.local.iter().filter(|l| l.path.as_ref().is_some_and(|p| p.parent() == dir));
            let mut all: Vec<Clip> = near.map(|l| l.clip.clone()).collect();
            all.sort_by_key(|c| crate::library::norm(&c.name));
            return place(all).map(|(all, i)| Ask::Play(all, i)).or(alone);
        }
        let Some(server) = self.server_of(&t.clip.key).map(|i| self.servers[i].clone()) else { return alone };
        let folder = t.clip.key[..t.clip.key.trim_end_matches('/').rfind('/').map_or(0, |i| i + 1)].to_string();
        let (tx, rx) = channel();
        let (one, ctx) = (t.clip.clone(), ctx.clone());
        std::thread::spawn(move || {
            let items = server::list(&server, &folder).unwrap_or_default();
            let all: Vec<Clip> = items.iter().filter(|i| playable(i)).map(|i| tile_of(&server, i).clip).collect();
            let found = all.iter().position(|c| c.key == one.key).map(|i| (all, i));
            let _ = tx.send(found.unwrap_or((vec![one], 0)));
            ctx.request_repaint();
        });
        self.opening = Some(rx);
        None
    }

    /// Rating and genres, for the player's "About this film".
    fn add_facts(&self, list: &mut [Clip]) {
        let urls: Vec<&str> = list.iter().map(|c| c.key.as_str()).collect();
        let found = self.library.holding(&urls);
        for (c, n) in list.iter_mut().zip(found) {
            let Some(n) = n.map(|n| n as usize) else { continue };
            c.fact = self.facts.get(n).copied().filter(|f| f.imdb > 0);
            c.year = c.year.or(Some(self.library.movies[n].year).filter(|y| *y > 0));
        }
    }

    /// A film's copies on the servers in use, the one to start with first.
    fn jobs(&self, m: &library::Movie) -> Vec<Job> {
        let mut jobs: Vec<Job> = Vec::new();
        for c in self.library.copies(m).iter().take(12) {
            let root = self.library.root(c);
            if let Some(s) = self.servers.iter().find(|s| s.url == root.server) {
                let all = Library::about(c);
                let about = all.strip_prefix(library::QUALITIES[c.quality as usize % 5]).unwrap_or(&all).trim_start_matches(" · ");
                let v = Version { about: about.into(), quality: c.quality, place: root.name.clone(), tile: None };
                jobs.push((s.clone(), self.library.url(c), c.file, v));
            }
        }
        // 720p first: these servers slow down at times, and it needs a third of what 1080p does.
        // Or 1080p, for whoever chose it in Settings.
        let order = if self.high_quality { [4, 3, 1, 0, 2] } else { [4, 2, 0, 1, 3] };
        jobs.sort_by_key(|j| order[j.3.quality as usize % 5]);
        jobs
    }

    /// Finds the videos of a playlist's films, a few at a time, then plays them in order.
    fn play_list(&mut self, ctx: &egui::Context, all: &[Shown], from: usize, mixed: bool) {
        enum Step {
            Ready(Box<Clip>),
            Film(Vec<Job>, Box<Clip>),
            Folder(Server, String),
        }
        let step = |s: &Shown| -> Option<Step> {
            match s {
                Shown::Video(t) => Some(Step::Ready(Box::new(t.clip.clone()))),
                Shown::Folder(_, url) => Some(Step::Folder(self.servers[self.server_of(url)?].clone(), url.clone())),
                Shown::Film(n) => {
                    let m = self.library.movies.get(*n as usize)?;
                    let mut jobs = self.jobs(m);
                    if m.series {
                        let j = jobs.swap_remove(jobs.iter().position(|j| !j.2)?);
                        return Some(Step::Folder(j.0, j.1));
                    }
                    let title = self.library.title(m);
                    let title = if m.year > 0 { format!("{title} ({})", m.year) } else { title.into() };
                    let year = (m.year > 0).then_some(m.year);
                    Some(Step::Film(
                        jobs,
                        Box::new(Clip { film: Some(self.library.key(m)), title: Some(title), year, ..Default::default() }),
                    ))
                }
            }
        };
        let steps: Vec<(usize, Step)> = all.iter().enumerate().take(500).filter_map(|(i, s)| Some((i, step(s)?))).collect();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let find = |s: &Step| -> Vec<Clip> {
                match s {
                    Step::Ready(c) => vec![(**c).clone()],
                    Step::Folder(server, url) => episodes(server, url),
                    Step::Film(jobs, film) => {
                        let found = jobs.iter().find_map(|(s, url, file, v)| Some((video_at(s, url, *file)?, v)));
                        let one = found.map(|(t, v)| Clip {
                            film: film.film.clone(),
                            title: film.title.clone(),
                            year: film.year,
                            ..clip_of(&t, v)
                        });
                        one.into_iter().collect()
                    }
                }
            };
            let (at, got) = (std::sync::atomic::AtomicUsize::new(0), std::sync::Mutex::new(Vec::new()));
            std::thread::scope(|sc| {
                for _ in 0..6 {
                    sc.spawn(|| {
                        while let Some((i, s)) = steps.get(at.fetch_add(1, Relaxed)) {
                            let clips = find(s);
                            got.lock().unwrap_or_else(|e| e.into_inner()).push((*i, clips));
                        }
                    });
                }
            });
            let mut got = got.into_inner().unwrap_or_else(|e| e.into_inner());
            got.sort_by_key(|g| g.0);
            let start = got.iter().filter(|g| g.0 < from).map(|g| g.1.len()).sum::<usize>();
            let mut list: Vec<Clip> = got.into_iter().flat_map(|g| g.1).collect();
            if mixed {
                crate::player::mix(&mut list, crate::time::now() as u64 * 7919);
            }
            let start = if mixed { 0 } else { start.min(list.len().saturating_sub(1)) };
            let _ = tx.send((list, start));
            ctx.request_repaint();
        });
        self.opening = Some(rx);
    }

    /// Which playlists it is on, to tick or untick, and a new one.
    fn list_picks(&mut self, ui: &mut egui::Ui, key: &str, title: &str, url: &str) {
        for i in 0..self.shelf.lists.len() {
            let on = self.shelf.on_list(i, key);
            let name: String = self.shelf.lists[i].0.chars().take(30).collect();
            if ui.add(Button::selectable(on, name)).clicked() {
                self.shelf.put(i, key, title, url);
            }
        }
        if ui.button(if self.shelf.lists.is_empty() { "Add to a new playlist" } else { "+ New playlist" }).clicked() {
            let i = self.shelf.new_list();
            self.shelf.put(i, key, title, url);
        }
    }

    fn lists_page(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        fits: &dyn Fn(&str) -> bool,
    ) -> Option<Ask> {
        section(ui, p, "Playlists", "");
        ui.horizontal(|ui| {
            if ui.button("New playlist").clicked() {
                let i = self.shelf.new_list();
                self.renaming = Some((i, self.shelf.lists[i].0.clone()));
            }
            if self.opening.is_some() {
                ui.spinner();
                ui.label(RichText::new("Finding the videos…").color(p.muted));
            } else {
                ui.label(RichText::new(&self.list_note).color(p.danger));
            }
        });
        if self.shelf.lists.is_empty() {
            ui.add_space(6.0);
            let text = "Films, series and your own videos, one after another in the order you choose. Add them on a film's page, with a \
                        right click on a poster, or from the player's Playlist button.";
            ui.label(RichText::new(text).color(p.muted));
        }
        let all = std::mem::take(&mut self.known.lists);
        let (mut ask, mut play, mut drop) = (None, None, None);
        for (i, on) in all.iter().enumerate() {
            let Some(name) = self.shelf.lists.get(i).map(|l| l.0.clone()) else { continue };
            ui.add_space(14.0);
            ui.push_id(("playlist", i), |ui| {
                ui.horizontal(|ui| {
                    if self.renaming.as_ref().is_some_and(|r| r.0 == i) {
                        let (_, text) = self.renaming.as_mut().unwrap_or_else(|| unreachable!());
                        let typed = ui.add(field(text, "Name").desired_width(220.0));
                        if !typed.has_focus() && !typed.lost_focus() {
                            typed.request_focus();
                        }
                        if ui.button("Save").clicked() || typed.lost_focus() {
                            if let Some((_, text)) = self.renaming.take() {
                                self.shelf.rename(i, &text);
                            }
                        }
                        return;
                    }
                    ui.label(RichText::new(&name).size(16.0).color(p.text));
                    ui.label(RichText::new(count(on.len(), "video")).size(12.0).color(p.muted));
                    let some = !on.is_empty() && self.opening.is_none();
                    let b = Button::new(RichText::new("Play").color(Color32::WHITE)).fill(p.accent_deep);
                    if ui.add_enabled(some, b).clicked() {
                        play = Some((i, 0, false));
                    }
                    if ui.add_enabled(some && on.len() > 1, Button::new("Shuffle")).clicked() {
                        play = Some((i, 0, true));
                    }
                    if ui.button("Rename").clicked() {
                        self.renaming = Some((i, name.clone()));
                    }
                    if self.dropping == Some(i) {
                        if ui.add(Button::new(RichText::new("Delete this playlist").color(p.danger))).clicked() {
                            drop = Some(i);
                        }
                        if ui.button("Keep it").clicked() {
                            self.dropping = None;
                        }
                    } else if ui.button("Delete").clicked() {
                        self.dropping = Some(i);
                    }
                });
                ui.add_space(4.0);
                if on.is_empty() {
                    ui.label(RichText::new("Nothing on it yet.").color(p.muted));
                    return;
                }
                let cards: Vec<_> = on.iter().filter(|s| fits(&self.named(s).1)).map(|s| (s.clone(), None)).collect();
                self.on_list = Some(i);
                ask = self.cards(ui, p, ctx, thumbs, &format!("playlist {i}"), &cards).or(ask.take());
                self.on_list = None;
            });
        }
        if let Some((i, key)) = self.from.take() {
            let at = all.get(i).and_then(|l| l.iter().position(|s| self.named(s).0 == key));
            play = at.map(|at| (i, at, false));
        }
        if let Some((i, from, mixed)) = play {
            self.play_list(ctx, &all[i], from, mixed);
        }
        if let Some(i) = drop {
            (self.dropping, self.renaming) = (None, None);
            self.shelf.drop_list(i);
        }
        self.known.lists = all;
        ask
    }

    /// Which server an address belongs to; through a welcome page, its films folder says.
    fn server_of(&self, url: &str) -> Option<usize> {
        self.servers.iter().position(|s| url.starts_with(&s.url)).or_else(|| {
            let root = self.library.roots.iter().find(|r| url.starts_with(&r.url))?;
            self.servers.iter().position(|s| s.url == root.server)
        })
    }

    fn open_folder(&mut self, ctx: &egui::Context, url: String) {
        if let Some(i) = self.server_of(&url) {
            self.entry = Some(url.clone());
            self.go(ctx, i, url);
        }
    }

    /// The key, title and address of a card, for Watch later and Watched.
    fn named(&self, s: &Shown) -> (String, String, String) {
        match s {
            Shown::Film(n) => {
                let m = &self.library.movies[*n as usize];
                let url = self.library.copies(m).first().map(|c| self.library.url(c)).unwrap_or_default();
                (self.library.key(m), self.library.title(m).to_string(), url)
            }
            Shown::Video(t) => (t.clip.key.clone(), title(t, None), t.clip.key.clone()),
            Shown::Folder(name, url) => (url.clone(), name.clone(), url.clone()),
        }
    }

    /// Draws a card and does what a click on it means. `mark`: its place under "Continue watching".
    #[allow(clippy::too_many_arguments)]
    fn shown(
        &mut self,
        ui: &egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: Option<&mut Thumbs>,
        s: &Shown,
        row: &str,
        card: Rect,
        mark: Option<(&str, f32)>,
    ) -> Option<Ask> {
        let (key, name, url) = self.named(s);
        let id = egui::Id::unique(("shown", row, &key, mark.map(|m| m.0)));
        let resp = ui.interact(card, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = ctx.animate_bool_with_time(id, resp.hovered(), crate::theme::anim(0.15));
        let mut ask = None;
        match s {
            Shown::Film(n) => {
                self.film_card(ui, p, ctx, *n, card, hot);
                if resp.double_clicked() {
                    self.choose_film(ctx, *n, true);
                } else if resp.clicked() {
                    self.choose_film(ctx, *n, false);
                }
            }
            Shown::Video(t) => {
                self.want(ctx, &t.name);
                let thumbs = thumbs?;
                self.card(ui, p, ctx, thumbs, t, card, hot, mark.map(|m| m.1).filter(|k| *k > 0.0));
                if mark.is_some_and(|m| m.1 == 0.0) {
                    badge(ui, card, "Up next");
                }
                if resp.double_clicked() {
                    self.details = None;
                    ask = self.play_alone(ctx, t);
                } else if resp.clicked() {
                    self.subs = Subs::Not;
                    self.details = Some((vec![(**t).clone()].into(), 0));
                }
            }
            Shown::Folder(title, url) => {
                let server = self.server_of(url).map(|i| self.servers[i].clone());
                let r = Rect::from_min_size(card.min, POSTER);
                ui.painter().rect_filled(r, CornerRadius::same(10), if resp.hovered() { p.hover } else { p.card });
                match server.and_then(|s| self.posters.get(ctx, &s, url)) {
                    Some(tex) => fill(ui, tex, r, 1.0),
                    None => blank(ui, p, title, r),
                }
                line(ui, title, pos2(card.left() + 2.0, r.bottom() + 16.0), CARD.x - 4.0, 13.5, p.text);
                if resp.clicked() {
                    self.open_folder(ctx, url.clone());
                }
            }
        }
        resp.context_menu(|ui| {
            if ui.button(if self.shelf.listed(&key) { "Take off Watch later" } else { "Watch later" }).clicked() {
                self.shelf.list_or_not(&key, &name, &url);
                ui.close();
            }
            if ui.button(if self.shelf.seen(&key) { "Not watched" } else { "Mark as watched" }).clicked() {
                self.shelf.seen_or_not(&key, &name, &url);
                ui.close();
            }
            if let Some(i) = self.on_list {
                ui.separator();
                if ui.button("Play the list from here").clicked() {
                    self.from = Some((i, key.clone()));
                    ui.close();
                }
                for (words, by) in [("Move earlier", -1), ("Move later", 1)] {
                    if ui.button(words).clicked() {
                        self.shelf.shift(i, &key, by);
                        ui.close();
                    }
                }
                if ui.button("Take off this playlist").clicked() {
                    self.shelf.put(i, &key, &name, &url);
                    ui.close();
                }
            } else {
                ui.menu_button("Playlists", |ui| self.list_picks(ui, &key, &name, &url));
            }
            if let Some((at, _)) = mark {
                if ui.button("Take off Continue watching").clicked() {
                    ask = Some(Ask::Forget(at.to_string()));
                    ui.close();
                }
            }
        });
        ask
    }

    /// Cards side by side, scrolled sideways.
    fn rail(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        name: &str,
        all: &[(Shown, Option<(&str, f32)>)],
    ) -> Option<Ask> {
        section(ui, p, name, "");
        self.cards(ui, p, ctx, thumbs, name, all)
    }

    fn cards(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        name: &str,
        all: &[(Shown, Option<(&str, f32)>)],
    ) -> Option<Ask> {
        let mut ask = None;
        egui::ScrollArea::horizontal().id_salt(("rail", name)).auto_shrink([false, true]).show(ui, |ui| {
            let wide = all.len() as f32 * (CARD.x + GAP);
            let (r, _) = ui.allocate_exact_size(vec2(wide, CARD.y + 6.0), Sense::hover());
            for (i, (s, mark)) in all.iter().enumerate() {
                let card = Rect::from_min_size(r.min + vec2(i as f32 * (CARD.x + GAP), 0.0), CARD);
                if ui.is_rect_visible(card) {
                    ask = self.shown(ui, p, ctx, Some(thumbs), s, name, card, *mark).or(ask.take());
                }
            }
        });
        ask
    }

    fn going(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, fits: &dyn Fn(&str) -> bool) -> Option<Ask> {
        let going = std::mem::take(&mut self.known.going);
        let on: Vec<_> =
            going.iter().filter(|g| fits(&self.named(&g.0).1)).map(|(s, at, k)| (s.clone(), Some((at.as_str(), *k)))).collect();
        let ask = if on.is_empty() { None } else { self.rail(ui, p, ctx, thumbs, "Continue watching", &on) };
        self.known.going = going;
        ask
    }

    /// Watch later, or Watched: rows of cards.
    fn kept_page(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        watched: bool,
        fits: &dyn Fn(&str) -> bool,
    ) -> Option<Ask> {
        let all = std::mem::take(if watched { &mut self.known.watched } else { &mut self.known.list });
        let on: Vec<&Shown> = all.iter().filter(|s| fits(&self.named(s).1)).collect();
        let name = if watched { "Watched" } else { "Watch later" };
        section(ui, p, name, &if on.is_empty() { String::new() } else { on.len().to_string() });
        if on.is_empty() {
            let text = match (all.is_empty(), watched) {
                (false, _) => "Nothing here fits the search.",
                (_, true) => "Films and episodes you finish, or mark as watched, appear here.",
                _ => {
                    "Save a film or a series for later with “Watch later”: on its page, in the player, or with a right click on its poster."
                }
            };
            ui.label(RichText::new(text).color(p.muted));
        }
        let wide = ui.available_width() - 12.0;
        let cols = ((wide + GAP) / (CARD.x + GAP)).floor().max(1.0) as usize;
        let mut ask = None;
        for row in on.chunks(cols) {
            let (r, _) = ui.allocate_exact_size(vec2(wide, CARD.y), Sense::hover());
            if !ui.is_rect_visible(r) {
                continue;
            }
            for (k, s) in row.iter().enumerate() {
                let card = Rect::from_min_size(r.min + vec2(k as f32 * (CARD.x + GAP), 0.0), CARD);
                ask = self.shown(ui, p, ctx, Some(thumbs), s, name, card, None).or(ask);
            }
        }
        *(if watched { &mut self.known.watched } else { &mut self.known.list }) = all;
        ask
    }

    fn search_field(&mut self, ui: &mut egui::Ui, p: &Pal, search: &mut String, focus: bool) {
        let inside = self.at.is_some();
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = 22.0;
            let frame = egui::Frame::new().fill(p.card).stroke(Stroke::new(1.5, if search.is_empty() { p.line } else { p.accent }));
            frame.corner_radius(10).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 22.0), Sense::hover());
                crate::icons::glyph(ui.painter(), r, crate::icons::Glyph::Search, p.accent);
                let series = self.library.movies.iter().filter(|m| m.series).count();
                let hint = if self.library.is_empty() {
                    if inside { "Search in this folder" } else { "Search videos" }.to_string()
                } else {
                    format!(
                        "Search {} and {} on your servers",
                        count(self.library.movies.len() - series, "film"),
                        thousands(series) + " series"
                    )
                };
                let wide = (ui.available_width() - 200.0).clamp(160.0, 520.0);
                let edit = TextEdit::singleline(search)
                    .frame(egui::Frame::new())
                    .desired_width(wide)
                    .min_size(vec2(0.0, 22.0))
                    .align(Align2::LEFT_CENTER)
                    .font(FontId::proportional(15.5))
                    .hint_text(hint);
                let resp = ui.add(edit);
                if focus {
                    resp.request_focus();
                }
                // egui lets go of the box when Escape is pressed, before this runs.
                if (resp.has_focus() || resp.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    search.clear();
                }
            });
            if !search.is_empty() && ui.button("Clear").clicked() {
                search.clear();
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn results(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        fits: &dyn Fn(&str) -> bool,
        series: bool,
    ) -> Option<Ask> {
        let mut ask = None;
        // The other kind in one row; the page's own kind with its filters.
        let want = (self.filter.text.clone(), !series, self.library.built);
        if self.others.0 != want {
            let f = Filter { text: want.0.clone(), series: want.1, ..Default::default() };
            let mut found = self.library.search(&f, &self.facts);
            found.truncate(24);
            self.others = (want, found);
        }
        let others: Vec<_> = self.others.1.iter().map(|n| (Shown::Film(*n), None)).collect();
        // With few of the page's own kind, those come first: they are what was looked for.
        let few = (1..=12).contains(&self.fitting.len());
        if few {
            self.films_page(ui, p, ctx, series);
            ui.add_space(10.0);
        }
        if !others.is_empty() {
            ask = self.rail(ui, p, ctx, thumbs, if series { "Films" } else { "Series" }, &others);
        }
        let here: Vec<_> =
            self.local.iter().filter(|t| fits(&t.clip.name)).take(24).map(|t| (Shown::Video(Box::new(t.clone())), None)).collect();
        if !here.is_empty() {
            ask = self.rail(ui, p, ctx, thumbs, "On this computer", &here).or(ask);
        }
        if !few {
            self.films_page(ui, p, ctx, series);
        }
        ask
    }

    fn for_you(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs) -> Option<Ask> {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("What you like:").color(p.muted));
            for (g, _) in GENRES {
                let n = self.shelf.liked(g);
                let words = match n {
                    0 => g.to_string(),
                    1 => format!("{g}: sometimes"),
                    _ => format!("{g}: mostly"),
                };
                if ui.add(Button::selectable(n > 0, words)).on_hover_text("Click to change: sometimes, mostly, off").clicked() {
                    self.shelf.like(g);
                }
            }
        });
        let mut ask = self.going(ui, p, ctx, thumbs, &|_| true);
        let list = std::mem::take(&mut self.known.list);
        if !list.is_empty() {
            let on: Vec<_> = list.iter().take(24).map(|s| (s.clone(), None)).collect();
            ask = self.rail(ui, p, ctx, thumbs, "Watch later", &on).or(ask);
        }
        self.known.list = list;
        let rows = std::mem::take(&mut self.known.rows);
        for (name, all) in &rows {
            let on: Vec<_> = all.iter().map(|n| (Shown::Film(*n), None)).collect();
            ask = self.rail(ui, p, ctx, thumbs, name, &on).or(ask);
        }
        if rows.is_empty() {
            ui.add_space(16.0);
            let text = if self.rated.is_none() {
                "Get the ratings first (the button above): they say which genre a film is."
            } else {
                "Choose a genre or two above."
            };
            ui.label(RichText::new(text).color(p.muted));
        }
        self.known.rows = rows;
        ask
    }

    fn sites(&mut self, ui: &mut egui::Ui, p: &Pal) {
        section(ui, p, "Sites", "");
        ui.label(RichText::new("Streaming websites you like. They open in your browser.").color(p.muted));
        ui.add_space(6.0);
        let mut drop = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
            for (i, s) in self.shelf.sites.iter().enumerate() {
                let resp = ui.add(Button::new(RichText::new(&s.name).size(14.5)).min_size(vec2(150.0, 42.0))).on_hover_text(&s.url);
                if resp.clicked() {
                    crate::widgets::open_path(Path::new(&s.url));
                }
                resp.context_menu(|ui| {
                    if ui.button("Remove this site").clicked() {
                        drop = Some(i);
                        ui.close();
                    }
                });
            }
        });
        if let Some(i) = drop {
            self.shelf.drop_site(i);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let resp = ui.add(field(&mut self.sites_text, "Paste a link, or a whole list").desired_width(320.0));
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Add").clicked() || enter) && self.shelf.add_sites(&self.sites_text, "") > 0 {
                self.sites_text.clear();
            }
        });
    }

    /// Reads the servers when the list is a day old, or on request.
    fn read_servers(&mut self, ctx: &egui::Context) {
        if self.servers.is_empty() {
            return;
        }
        if let Some(r) = self.reading.take() {
            r.progress.stop.store(true, Relaxed);
        }
        let (tx, rx) = channel();
        let progress = Arc::new(library::Progress::default());
        let (servers, p, ctx, file) = (self.servers.clone(), progress.clone(), ctx.clone(), self.dir.join("library"));
        std::thread::spawn(move || {
            // The last list, from the file: what a server that's away had stays in it.
            let old = std::fs::read_to_string(&file).ok().and_then(Library::read).unwrap_or_default();
            let new = library::build(&servers, &old, &server::list, &p);
            if let (Some(l), false) = (&new, p.stop.load(Relaxed)) {
                let _ = private(&file, l.text());
            }
            let _ = tx.send(new);
            ctx.request_repaint();
        });
        self.unread = false;
        self.reading = Some(Reading { rx, progress });
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        videos: Option<&[FileRec]>,
        marks: &[Mark],
        (search, focus): (&mut String, bool),
        thumbs: &mut Thumbs,
    ) -> Option<Ask> {
        self.start();
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if self.facts.is_empty() && self.facts_rx.is_none() && self.rated.is_some() && !self.library.is_empty() && !self.matched {
            self.matched = true;
            self.match_facts(&ctx);
        }
        // Asked for once, then kept fresh by itself.
        if self.rated == Some(true) && self.fetching.is_none() && self.fetch_error.is_empty() {
            self.fetch_ratings(&ctx);
        }
        if self.reading.is_none() && !self.unread && !self.servers.is_empty() && self.library.stale() {
            self.read_servers(&ctx);
        }
        let mut ask = self.posed.take().map(|(t, i)| Ask::Play(t.into_iter().map(|t| t.clip).collect(), i));
        if let Some((all, i)) = self.opening.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.opening = None;
            self.list_note.clear();
            if all.is_empty() {
                self.list_note = "Nothing on it can be reached right now.".into();
            } else {
                ask = Some(Ask::Play(all, i));
            }
        }
        // The wall of this computer's videos, made again when the index changes.
        if let Some(v) = videos {
            if v.len() != self.local_from {
                self.local_from = v.len();
                self.local = v.iter().filter(|f| f.kind == Kind::Video).map(local_tile).collect();
                self.local.sort_by_key(|t| std::cmp::Reverse(t.modified));
            }
        }
        self.know(marks);
        let frame = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 24, right: 12, top: 8, bottom: 0 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if self.local_off && self.servers.is_empty() && self.at.is_none() {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| ask = self.welcome(ui, p, &ctx).or(ask.take()));
                return;
            }
            self.head(ui, p, &ctx);
            ui.add_space(6.0);
            self.search_field(ui, p, search, focus);
            ui.add_space(8.0);
            egui::ScrollArea::vertical().id_salt(("watch", &self.at, self.page as u8)).auto_shrink(false).show(ui, |ui| {
                // Another page comes up softly, from a little below.
                let page = films::fnv(&format!("{:?} {}", self.at, self.page as u8));
                let k = crate::widgets::appear(&ctx, egui::Id::unique("watch-page"), page, 0.3);
                ui.set_opacity(k);
                ui.add_space(14.0 * (1.0 - k));
                if self.filter.text != search.trim() {
                    self.filter.text = search.trim().to_string();
                }
                let find = search.trim().to_lowercase();
                let fits = |name: &str| find.split_whitespace().all(|w| name.to_lowercase().contains(w));
                let clicked = if self.at.is_some() {
                    // What fits in this folder, then what fits anywhere.
                    let wide = !find.is_empty() && !self.library.is_empty();
                    let here = self.folders.iter().any(|f| fits(&f.name)) || self.tiles.iter().any(|t| fits(&t.clip.name));
                    let mut asked = None;
                    if !wide || here || self.list_rx.is_some() {
                        if wide {
                            section(ui, p, "In this folder", "");
                        }
                        asked = self.server_page(ui, p, &ctx, thumbs, &fits);
                    }
                    if wide {
                        ui.add_space(10.0);
                        asked = self.results(ui, p, &ctx, thumbs, &fits, self.page == Page::Series).or(asked);
                    }
                    asked
                } else {
                    self.start_page(ui, p, &ctx, thumbs, &fits, videos.is_some())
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
        if let Some(Ask::Play(list, _)) = &mut ask {
            self.add_facts(list);
        }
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
                        if url != s.url {
                            let on = self.shelf.listed(&url);
                            if ui.button(if on { "✔ Watch later" } else { "Watch later" }).clicked() {
                                let name = decode(url.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
                                self.shelf.list_or_not(&url, &name, &url);
                            }
                        }
                        // The folders on the way here, each a way back.
                        let rest = url.strip_prefix(&s.url).unwrap_or("").trim_end_matches('/').to_string();
                        let mut so_far = s.url.clone();
                        let parts: Vec<&str> = rest.split('/').filter(|x| !x.is_empty()).collect();
                        for (n, part) in parts.iter().enumerate() {
                            so_far += part;
                            so_far.push('/');
                            // Long ways keep their last two.
                            if n + 2 < parts.len() {
                                continue;
                            }
                            ui.label(RichText::new("›").color(p.muted));
                            if crumb(ui, p, &decode(part)) {
                                self.go(ctx, i, so_far.clone());
                            }
                        }
                    }
                }
            }
            if self.at.is_some() {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                if ui.add(Button::new(RichText::new("Add a server").color(Color32::WHITE)).fill(p.accent_deep)).clicked() {
                    self.form = Some(Form::default());
                }
                if ui.button("Find servers").clicked() {
                    self.look_around(ctx);
                }
                if ui.button("Posters and stories").clicked() {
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

    /// The first page of Tidyfold Movies, until there is something to show: this computer's films,
    /// the servers that are open here, or one by its address.
    fn welcome(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context) -> Option<Ask> {
        let mut ask = None;
        let two = ui.available_width() > 640.0;
        let wide = if two { 620.0 } else { ui.available_width() - 12.0 };
        ui.add_space((ui.available_height() * 0.5 - if two { 210.0 } else { 300.0 }).max(12.0));
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - wide) / 2.0).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(wide);
                ui.label(RichText::new("Where are your films?").size(28.0).color(p.text));
                ui.label(RichText::new("Start with either. The other can be added any time.").size(14.5).color(p.muted));
                ui.add_space(18.0);
                let size = vec2(if two { (wide - 16.0) / 2.0 } else { wide }, 172.0);
                let (mut here, mut look) = (false, false);
                let mut doors = |ui: &mut egui::Ui| {
                    ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
                    let about = "Lists the videos in your folders. Nothing is moved, changed or uploaded.";
                    here = door(ui, p, size, "Films on my computer", about, |painter, c| {
                        crate::icons::mark(painter, c, 26.0, crate::icons::Mark::Film, p.accent);
                    });
                    let about = "Looks on your home network, and checks a list from your internet provider: which ones open for you?";
                    look = door(ui, p, size, "Servers open to me", about, |painter, c| server_icon(painter, c, p.accent));
                };
                if two {
                    ui.horizontal(&mut doors);
                } else {
                    ui.vertical(&mut doors);
                }
                if here {
                    ask = Some(Ask::Local);
                }
                if look {
                    self.look_around(ctx);
                }
                ui.add_space(22.0);
                ui.label(RichText::new("Know the address already? An IP address, a name or a link.").color(p.muted));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let typed = ui.add(field(&mut self.first_address, "172.16.50.4 or media.example.com").desired_width(wide - 130.0));
                    let enter = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let go = Button::new(RichText::new("Add server").color(Color32::WHITE)).fill(p.accent_deep);
                    if (ui.add(go.min_size(vec2(100.0, 32.0))).clicked() || enter) && !self.first_address.trim().is_empty() {
                        let mut form = Form { address: self.first_address.trim().into(), seen: true, ..Default::default() };
                        if let Some(clip) = link(&form.address) {
                            ask = Some(Ask::Play(vec![clip], 0));
                        } else {
                            connect(&mut form, ctx);
                            self.form = Some(form);
                        }
                    }
                });
                ui.add_space(16.0);
                ui.label(RichText::new("Only play what you have the right to watch.").size(12.0).color(p.muted));
            });
        });
        ask
    }

    #[allow(clippy::too_many_arguments)]
    fn start_page(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        fits: &dyn Fn(&str) -> bool,
        ready: bool,
    ) -> Option<Ask> {
        let mut ask = None;
        // Without servers there is only one list, so nothing to choose.
        let page = (!self.servers.is_empty()).then_some(self.page);
        if page.is_some() {
            self.pages(ui, p, ctx);
        }
        if let (Some(at), false) = (page, self.filter.text.is_empty()) {
            // One search looks everywhere: films, series and this computer.
            if matches!(at, Page::List | Page::Watched) {
                ask = self.kept_page(ui, p, ctx, thumbs, at == Page::Watched, fits);
                ui.add_space(10.0);
            }
            return self.results(ui, p, ctx, thumbs, fits, at == Page::Series).or(ask);
        }
        match page {
            Some(Page::ForYou) => return self.for_you(ui, p, ctx, thumbs),
            Some(Page::List) => return self.kept_page(ui, p, ctx, thumbs, false, fits),
            Some(Page::Lists) => return self.lists_page(ui, p, ctx, thumbs, fits),
            Some(Page::Watched) => return self.kept_page(ui, p, ctx, thumbs, true, fits),
            Some(Page::Series) => {
                self.films_page(ui, p, ctx, true);
                return None;
            }
            Some(Page::Films) => {
                let ask = self.going(ui, p, ctx, thumbs, fits);
                self.films_page(ui, p, ctx, false);
                return ask;
            }
            Some(Page::Servers) => {}
            Some(Page::Here) | None => ask = self.going(ui, p, ctx, thumbs, fits),
        }
        if page != Some(Page::Here) {
            section(ui, p, "Servers", "");
        }
        if page == Some(Page::Here) {
        } else if self.servers.is_empty() {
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
        if page == Some(Page::Servers) {
            self.sites(ui, p);
            return ask;
        }
        // Lent to the wall, not copied: there can be thousands.
        let all = std::mem::take(&mut self.local);
        let tiles: Vec<&Tile> = all.iter().filter(|t| fits(&t.clip.name)).collect();
        section(ui, p, "On this computer", &if tiles.is_empty() { String::new() } else { count(tiles.len(), "video") });
        if !ready && self.local_off {
            ui.label(RichText::new("Films and videos in your own folders can be here too.").color(p.muted));
            ui.add_space(6.0);
            if ui.button("Find films on this computer").clicked() {
                self.local = all;
                return Some(Ask::Local);
            }
        } else if !ready {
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
            // Through the browser, as with films: never with a password in the address.
            let open = self.servers.get(at).is_some_and(|s| s.user.is_empty() && s.password.is_empty() && s.url.starts_with("http"));
            let words = RichText::new(count(self.skipped, "other file")).size(13.0).color(p.muted);
            egui::CollapsingHeader::new(words).id_salt(("rest", &url)).show(ui, |ui| {
                for i in self.rest.iter().filter(|i| fits(&i.name)).take(300) {
                    ui.horizontal(|ui| {
                        if open && ui.button("Download").on_hover_text("With your web browser").clicked() {
                            crate::widgets::open_path(Path::new(&i.url));
                        }
                        let size = i.size.map_or(String::new(), |n| format!("  {}", crate::time::size(n)));
                        ui.add(egui::Label::new(RichText::new(format!("{}{size}", i.name)).color(p.text)).truncate());
                    });
                }
            });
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
    fn card(
        &mut self,
        ui: &egui::Ui,
        p: &Pal,
        ctx: &egui::Context,
        thumbs: &mut Thumbs,
        t: &Tile,
        card: Rect,
        hot: f32,
        done: Option<f32>,
    ) {
        let r = Rect::from_min_size(card.min, POSTER).translate(vec2(0.0, 3.0 * (1.0 - hot)));
        self.picture(ui, p, ctx, thumbs, t, r);
        let info = self.info.get(&key(&t.name));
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
            bar(ui, p, r, k);
        }
        let film = info.and_then(|i| i.film.as_ref());
        line(ui, &title(t, film), pos2(card.left() + 2.0, r.bottom() + 16.0), CARD.x - 4.0, 13.5, p.text);
        line(ui, &under(t, film), pos2(card.left() + 2.0, r.bottom() + 34.0), CARD.x - 4.0, 11.5, p.muted);
    }

    /// The picture the server has for this video's film or series.
    fn cover(&mut self, ctx: &egui::Context, t: &Tile) -> Option<egui::TextureHandle> {
        let at = &t.clip.key;
        let folder = at[..at.rfind('/').filter(|_| at.contains("://"))? + 1].to_string();
        // An episode's is in the folder of its series, above the season's.
        if !self.covers.contains_key(&folder) {
            let film = self.library.holding(&[at.as_str()])[0];
            let of = film.and_then(|n| {
                let m = &self.library.movies[n as usize];
                self.library.copies(m).iter().find(|c| !c.file).map(|c| self.library.url(c))
            });
            self.covers.insert(folder.clone(), of.unwrap_or(folder.clone()));
        }
        let of = self.covers.get(&folder)?;
        let server = &self.servers[self.server_of(of)?];
        self.posters.get(ctx, server, of).cloned()
    }

    /// The poster, else a frame of the video, else its name on a plain card.
    fn picture(&mut self, ui: &egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, t: &Tile, r: Rect) {
        let round = CornerRadius::same(10);
        ui.painter().rect_filled(r, round, p.card);
        let poster = self.info.get(&key(&t.name)).and_then(|i| i.poster.as_ref());
        let frame = match (&t.path, poster) {
            (Some(path), None) => thumbs.get(path, t.modified, t.size, ctx),
            _ => poster,
        }
        .cloned();
        let cover = if frame.is_none() && t.path.is_none() { self.cover(ctx, t) } else { None };
        let tex = cover.or(frame);
        let k = arrived(ui, &t.clip.key, tex.is_some());
        match tex {
            Some(tex) => fill(ui, &tex, r, k),
            None => blank(ui, p, &title(t, None), r),
        }
    }

    fn pages(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context) {
        let mut again = false;
        ui.horizontal(|ui| {
            for (page, name) in PAGES {
                if ui.add(Button::selectable(self.page == page, name)).clicked() {
                    self.page = page;
                }
            }
            if !matches!(self.page, Page::Films | Page::Series | Page::ForYou) {
                return;
            }
            ui.add_space(10.0);
            match &self.reading {
                Some(r) => {
                    ui.spinner();
                    let (done, known) = (r.progress.done.load(Relaxed), r.progress.known.load(Relaxed));
                    ui.label(RichText::new(format!("Reading your servers: {done} of {} folders", known.max(done))).color(p.muted));
                }
                None if self.unread => {
                    ui.label(RichText::new("Your servers couldn't be read.").color(p.danger));
                    again = ui.button("Try again").clicked();
                }
                None if self.page == Page::ForYou => {}
                None => again = ui.button("Refresh").on_hover_text("Read the servers again. This happens by itself once a day.").clicked(),
            }
        });
        if again {
            self.read_servers(ctx);
        }
        if !matches!(self.page, Page::Films | Page::Series | Page::ForYou) || self.library.is_empty() {
            return;
        }
        if let Some(f) = &self.fetching {
            ui.horizontal(|ui| {
                ui.spinner();
                let (done, all) = (f.progress.done.load(Relaxed), f.progress.total.load(Relaxed));
                ui.label(
                    RichText::new(format!("Getting ratings and genres: {done} of {all}. A few minutes; you can go on.")).color(p.muted),
                );
            });
        } else if self.rated.is_none() || !self.fetch_error.is_empty() {
            let mut get = false;
            ui.horizontal(|ui| {
                let tip =
                    "Fetches the public tables of IMDb and Wikidata (about 15 MB) and matches them on this computer. After that, a film you open is looked up on Wikidata and Wikipedia for its story and actors.";
                get = ui.button("Get IMDb ratings and genres").on_hover_text(tip).clicked();
                let words = if self.fetch_error.is_empty() { "Free, without a key" } else { &self.fetch_error };
                ui.label(RichText::new(words).color(if self.fetch_error.is_empty() { p.muted } else { p.danger }));
            });
            if get {
                self.fetch_ratings(ctx);
            }
        }
    }

    /// Every film, or every series, on the servers, with filters above.
    fn films_page(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context, series: bool) {
        if self.library.is_empty() {
            let text =
                if self.reading.is_some() { "Making a list of the films on your servers…" } else { "No films found on your servers." };
            ui.add_space(40.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(text).color(p.muted)));
            return;
        }
        if self.filter.series != series {
            // What was chosen for one says little about the other.
            self.filter = Filter { text: self.filter.text.clone(), series, ..Default::default() };
        }
        if self.asked_for.as_ref() != Some(&self.filter) {
            self.fitting = self.library.search(&self.filter, &self.facts);
            self.asked_for = Some(self.filter.clone());
        }
        let how_many = if series { format!("{} series", thousands(self.fitting.len())) } else { count(self.fitting.len(), "film") };
        section(ui, p, if series { "Series" } else { "Films" }, &how_many);
        let mut any_film = false;
        let known = !self.facts.is_empty();
        let top = self.library.movies.iter().any(|m| m.rank > 0);
        let dated = self.library.dated();
        let f = &mut self.filter;
        ui.horizontal_wrapped(|ui| {
            let sorts: &[(Sort, &str)] = &[
                (Sort::Newest, "Newest"),
                (Sort::Added, "Recently added"),
                (Sort::Oldest, "Oldest"),
                (Sort::Name, "Name"),
                (Sort::Rated, "Top rated"),
                (Sort::Top, "Top 250"),
            ];
            choose(
                ui,
                "Sort",
                &mut f.sort,
                sorts
                    .iter()
                    .filter(|s| (top && !series || s.0 != Sort::Top) && (known || s.0 != Sort::Rated) && (dated || s.0 != Sort::Added))
                    .map(|(s, n)| (*s, (*n).to_string())),
            );
            let any = |n: &str| (0, n.to_string());
            if known && !series {
                let g = (1u8..).zip(GENRES).map(|(i, g)| (i, g.0.to_string()));
                choose(ui, "Genre", &mut f.genre, std::iter::once((0, "Any".to_string())).chain(g));
            }
            let q = (1..library::QUALITIES.len()).rev().map(|i| (i as u8, library::QUALITIES[i].to_string()));
            choose(ui, "Quality", &mut f.quality, std::iter::once((0, "Any".to_string())).chain(q));
            let l = self.languages.iter().map(|&l| (l, library::language_name(l).to_string()));
            choose(ui, "Language", &mut f.language, std::iter::once((0, "Any".to_string())).chain(l));
            if ui.add(Button::selectable(f.dual, "Dual audio")).clicked() {
                f.dual = !f.dual;
            }
            let decades = (190..=202u16).rev().map(|d| (d * 10, format!("{}s", d * 10)));
            choose(ui, "Years", &mut f.decade, std::iter::once(any("Any")).chain(decades));
            if self.library.roots.len() > 1 {
                let r = (0u16..).zip(&self.library.roots).filter(|(_, r)| r.series == series).map(|(i, r)| (Some(i), r.name.clone()));
                choose(ui, "Folder", &mut f.root, std::iter::once((None, "Any".to_string())).chain(r));
            }
            let plain = Filter { text: f.text.clone(), sort: f.sort, series, ..Default::default() };
            if *f != plain && ui.button("Clear").clicked() {
                *f = plain;
            }
            any_film = !series && ui.button("Surprise me").on_hover_text("Any film from this list").clicked();
        });
        if any_film && !self.fitting.is_empty() {
            let mut b = [0u8; 4];
            let _ = getrandom::fill(&mut b);
            self.choose_film(ctx, self.fitting[u32::from_le_bytes(b) as usize % self.fitting.len()], false);
        }
        ui.add_space(10.0);
        if self.fitting.is_empty() {
            ui.label(
                RichText::new(if self.library.movies.iter().any(|m| m.series == series) {
                    "Nothing fits. Try fewer words or filters."
                } else {
                    "None found on your servers."
                })
                .color(p.muted),
            );
            return;
        }
        // Only the rows on screen are touched: there can be thousands.
        let wide = ui.available_width() - 12.0;
        let cols = ((wide + GAP) / (CARD.x + GAP)).floor().max(1.0) as usize;
        let rows = self.fitting.len().div_ceil(cols);
        let high = CARD.y + ui.spacing().item_spacing.y;
        let (all, _) = ui.allocate_exact_size(vec2(wide, rows as f32 * high), Sense::hover());
        let seen = ui.clip_rect();
        let from = ((seen.top() - all.top()) / high).floor().max(0.0) as usize;
        let to = (((seen.bottom() - all.top()) / high).ceil().max(0.0) as usize).min(rows);
        for i in from * cols..(to * cols).min(self.fitting.len()) {
            let (row, k) = (i / cols, i % cols);
            let card = Rect::from_min_size(all.min + vec2(k as f32 * (CARD.x + GAP), row as f32 * high), CARD);
            self.shown(ui, p, ctx, None, &Shown::Film(self.fitting[i]), "films", card, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn film_card(&mut self, ui: &egui::Ui, p: &Pal, ctx: &egui::Context, n: u32, card: Rect, hot: f32) {
        let m = self.library.movies[n as usize];
        let r = Rect::from_min_size(card.min, POSTER).translate(vec2(0.0, 3.0 * (1.0 - hot)));
        let copies = self.library.copies(&m);
        // The first copy that lies in a folder, where a poster can be too.
        let folder = copies.iter().find(|c| !c.file).map(|c| (self.library.root(c).server.clone(), self.library.url(c)));
        let title = self.library.title(&m).to_string();
        let tex = folder.and_then(|(server, url)| {
            let server = self.servers.iter().find(|s| s.url == server)?;
            self.posters.get(ctx, server, &url)
        });
        ui.painter().rect_filled(r, CornerRadius::same(10), p.card);
        let k = arrived(ui, n, tex.is_some());
        match tex {
            Some(tex) => fill(ui, tex, r, k),
            None => blank(ui, p, &title, r),
        }
        if hot > 0.0 {
            ui.painter().rect_stroke(r, CornerRadius::same(10), Stroke::new(2.0, p.accent.gamma_multiply(hot)), egui::StrokeKind::Inside);
        }
        if let Some(f) = self.facts.get(n as usize) {
            score(ui, r, f);
        }
        if self.known.seen.contains(&n) {
            tick(ui, r);
        } else if let Some(k) = self.known.begun.get(&n).filter(|_| !m.series) {
            bar(ui, p, r, *k);
        }
        let mut under: Vec<String> = Vec::new();
        if m.year > 0 {
            under.push(m.year.to_string());
        }
        let mut q: Vec<u8> = copies.iter().map(|c| c.quality).filter(|q| *q > 0).collect();
        q.dedup();
        under.extend(q.iter().take(2).map(|q| library::QUALITIES[*q as usize].to_string()));
        line(ui, &title, pos2(card.left() + 2.0, r.bottom() + 16.0), CARD.x - 4.0, 13.5, p.text);
        line(ui, &under.join(" · "), pos2(card.left() + 2.0, r.bottom() + 34.0), CARD.x - 4.0, 11.5, p.muted);
    }

    /// Opens a film's details and looks into the folders of its copies.
    fn choose_film(&mut self, ctx: &egui::Context, n: u32, play: bool) {
        let Some(m) = self.library.movies.get(n as usize).copied() else { return };
        if m.series {
            if let Some(url) = self.library.copies(&m).first().map(|c| self.library.url(c)) {
                self.open_folder(ctx, url);
            }
            return;
        }
        let jobs = self.jobs(&m);
        let Some((server, url, ..)) = jobs.iter().find(|j| !j.2).or(jobs.first()).cloned() else { return };
        let title = self.library.title(&m).to_string();
        let name = Name { title: title.clone(), year: (m.year > 0).then_some(m.year), ..Default::default() };
        self.want(ctx, &name);
        let (tx, rx) = channel();
        let copies = jobs.iter().map(|j| j.3.clone()).collect();
        let to = ctx.clone();
        std::thread::spawn(move || {
            let look = |(s, url, file, v): &Job| {
                let tile = video_at(s, url, *file);
                let quality = if v.quality > 0 { v.quality } else { tile.as_ref().map_or(0, |t| t.clip.quality) };
                Version { tile, quality, ..v.clone() }
            };
            let all = std::thread::scope(|sc| {
                let t: Vec<_> = jobs.iter().map(|j| sc.spawn(move || look(j))).collect();
                t.into_iter().filter_map(|t| t.join().ok()).collect()
            });
            let _ = tx.send(all);
            to.request_repaint();
        });
        self.subs = Subs::Not;
        let fact = self.facts.get(n as usize).copied().filter(|f| f.imdb > 0);
        self.chosen = Some(Chosen { key: self.library.key(&m), fact, title, year: m.year, name, url, server, rx: Some(rx), copies, play });
    }

    fn film_dialog(&mut self, ctx: &egui::Context, p: &Pal, marks: &[Mark]) -> Option<Ask> {
        self.poll_subs();
        let mut c = self.chosen.take()?;
        if let Some(got) = c.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            c.rx = None;
            c.copies = got;
        }
        let film = self.info.get(&key(&c.name)).and_then(|i| i.film.clone());
        let better = self.info.get(&key(&c.name)).and_then(|i| i.poster.clone());
        let poster = better.or_else(|| self.posters.get(ctx, &c.server, &c.url).cloned());
        // Where the person stopped, in whichever copy; else the first that answers.
        let marked = |v: &Version| v.tile.as_ref().and_then(|t| marks.iter().find(|m| m.key == t.clip.key));
        let best = c.copies.iter().position(|v| marked(v).is_some()).or_else(|| c.copies.iter().position(|v| v.tile.is_some()));
        let (mut play, mut close, mut find, mut get) = (None, false, false, None);
        crate::widgets::modal(ctx, "watch-film", |ui| {
            ui.set_width(600.0);
            ui.horizontal_top(|ui| {
                // Its place is kept while it loads, so nothing moves.
                let (r, _) = ui.allocate_exact_size(vec2(180.0, 270.0), Sense::hover());
                match &poster {
                    Some(tex) => fill(ui, tex, r, 1.0),
                    None => {
                        ui.painter().rect_filled(r, CornerRadius::same(10), p.card);
                        blank(ui, p, &c.title, r);
                    }
                }
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(&c.title).size(22.0).color(p.text)).wrap());
                    if c.year > 0 {
                        ui.label(RichText::new(c.year.to_string()).color(p.muted));
                    }
                    match (&film, &c.fact) {
                        (Some(f), _) => facts(ui, p, f),
                        (None, Some(f)) => known_facts(ui, p, f),
                        _ => {}
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let on = self.shelf.listed(&c.key);
                        if ui.add(Button::selectable(on, if on { "On Watch later" } else { "Add to Watch later" })).clicked() {
                            self.shelf.list_or_not(&c.key, &c.title, &c.url);
                        }
                        let seen = self.shelf.seen(&c.key);
                        if ui.add(Button::selectable(seen, if seen { "Watched" } else { "Mark as watched" })).clicked() {
                            self.shelf.seen_or_not(&c.key, &c.title, &c.url);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if !self.shelf.lists.is_empty() {
                            ui.label(RichText::new("Playlists").size(12.0).color(p.muted));
                        }
                        self.list_picks(ui, &c.key, &c.title, &c.url);
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new(count(c.copies.len(), "copy")).size(12.0).color(p.muted));
                    let known: Vec<(u8, u64)> = c.copies.iter().filter_map(|v| v.tile.as_ref().map(|t| (v.quality, t.size))).collect();
                    let mut marks = library::compare(&known).into_iter();
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for (i, v) in c.copies.iter().enumerate() {
                            let mark = if v.tile.is_some() { marks.next().unwrap_or_default() } else { "" };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(library::grade(v.quality)).strong().color(p.text));
                                ui.label(RichText::new(mark).size(12.0).color(p.accent));
                                let size = v.tile.as_ref().filter(|t| t.size > 0).map(|t| crate::time::size(t.size));
                                let about: Vec<&str> =
                                    [size.as_deref().unwrap_or(""), &v.about, &v.place].into_iter().filter(|s| !s.is_empty()).collect();
                                ui.add(egui::Label::new(RichText::new(about.join(" · ")).size(12.0).color(p.muted)).truncate());
                            });
                            ui.horizontal(|ui| {
                                let there = v.tile.is_some();
                                let words = if there || c.rx.is_some() { "Play" } else { "Away" };
                                if ui
                                    .add_enabled(there, Button::new(words))
                                    .on_disabled_hover_text("No answer, or no video there")
                                    .clicked()
                                {
                                    play = Some(i);
                                }
                                // Through the browser, which shows how far it is. Never with a password in the address.
                                let web = v.tile.as_ref().map(|t| &t.clip).filter(|c| c.open == c.key && c.key.starts_with("http"));
                                if let Some(c) = web {
                                    if ui.button("Download").on_hover_text("With your web browser").clicked() {
                                        crate::widgets::open_path(Path::new(&c.key));
                                    }
                                    if ui.button("Copy link").clicked() {
                                        ui.ctx().copy_text(c.key.clone());
                                    }
                                    if ui.button("Other player").on_hover_text("VLC, or what plays videos on this computer").clicked() {
                                        elsewhere(&self.dir, c);
                                    }
                                }
                            });
                        }
                    });
                });
            });
            // A low window keeps its room for the copies and the buttons.
            let room = (ctx.content_rect().height() - 560.0).min(130.0);
            if let Some(f) = c.fact.filter(|_| room > 50.0) {
                ui.add_space(8.0);
                // Its place is kept while it's asked for, so nothing moves.
                egui::ScrollArea::vertical().id_salt("story").max_height(room).min_scrolled_height(room).auto_shrink(false).show(
                    ui,
                    |ui| match self.abouts.get(ctx, f.imdb) {
                        crate::about::State::Here(a) => crate::about::show(ui, p, a, film.is_none()),
                        crate::about::State::Looking => _ = ui.spinner(),
                        crate::about::State::Nothing => _ = ui.label(RichText::new("Its story isn't known.").size(12.0).color(p.muted)),
                    },
                );
            }
            self.subs_ui(ui, p, &mut find, &mut get);
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let words =
                    best.and_then(|i| marked(&c.copies[i])).map_or_else(|| "Play".into(), |m| format!("Continue from {}", clock(m.time)));
                let b = Button::new(RichText::new(words).color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(vec2(130.0, 34.0));
                if ui.add_enabled(best.is_some(), b).clicked() || c.play && c.rx.is_none() || ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    play = play.or(best);
                }
                close = ui.add(Button::new("Close").min_size(vec2(80.0, 34.0))).clicked();
                if let Some(v) = best.filter(|_| self.read_ahead).map(|i| &c.copies[i]) {
                    load_ahead(ui, p, v, marked(v).map_or(0.0, Mark::share));
                }
                if c.rx.is_some() {
                    ui.spinner();
                } else if best.is_none() {
                    ui.label(RichText::new("No copy can be reached right now.").color(p.danger));
                }
            });
        });
        if c.rx.is_none() {
            c.play = false;
        }
        if let Some(t) = best.and_then(|i| c.copies[i].tile.clone()) {
            // Searched by the film's own name: file names on servers can be anything.
            let t = Tile { name: c.name.clone(), ..t };
            if find {
                self.look_for_subs(ctx, &t, film.as_ref());
            }
            if let Some(s) = get {
                self.get_sub(ctx, &t, s);
            }
        }
        if let Some(i) = play {
            // The one asked for, and the others in case it won't play.
            let clip_of = |v: &Version| v.tile.as_ref().map(|t| clip_of(t, v));
            let mut clip = clip_of(c.copies.get(i)?)?;
            clip.film = Some(c.key.clone());
            clip.year = (c.year > 0).then_some(c.year);
            clip.title = Some(if c.year > 0 { format!("{} ({})", c.title, c.year) } else { c.title.clone() });
            clip.spares = c.copies.iter().enumerate().filter(|(k, _)| *k != i).filter_map(|(_, v)| clip_of(v)).collect();
            if let Subs::Done(f, _) = &self.subs {
                clip.subtitles = Some(f.clone());
            }
            return Some(Ask::Play(vec![clip], 0));
        }
        if !close {
            self.chosen = Some(c);
        }
        None
    }

    /// Where a half-watched video is now: a file still here, or on a server still in the list.
    fn marked(&self, m: &Mark) -> Option<Tile> {
        if !m.key.contains("://") {
            let path = PathBuf::from(&m.key);
            let known = self.local.iter().find(|t| t.path.as_ref() == Some(&path));
            return known.cloned().or_else(|| {
                path.is_file().then(|| Tile {
                    clip: Clip::file(&path),
                    name: films::read_name(&crate::widgets::file_name(&path)),
                    size: 0,
                    modified: 0,
                    path: None,
                })
            });
        }
        let s = &self.servers[self.server_of(&m.key)?];
        let name = decode(m.key.trim_end_matches('/').rsplit('/').next()?);
        Some(tile_of(s, &Item { name, url: m.key.clone(), dir: false, size: None, added: 0 }))
    }

    // ---------- dialogs ----------

    fn dialogs(&mut self, ctx: &egui::Context, p: &Pal, marks: &[Mark]) -> Option<Ask> {
        self.add_dialog(ctx, p)
            .or_else(|| self.finder_dialog(ctx, p))
            .or_else(|| self.keys_dialog(ctx, p))
            .or_else(|| self.forget_dialog(ctx, p))
            .or_else(|| self.film_dialog(ctx, p, marks))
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
                    self.read_servers(ctx);
                    self.at = Some((self.servers.len() - 1, url));
                    self.error.clear();
                    self.show(items);
                    return self.save_servers();
                }
                Err(e) => form.error = e,
            }
        }
        let busy = form.rx.is_some();
        crate::widgets::modal(ctx, "watch-add", |ui| {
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
            (ok, cancel) = crate::widgets::buttons(ui, p, "Connect");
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
            connect(form, ctx);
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
        crate::widgets::modal(ctx, "watch-find", |ui| {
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
            // Its room is kept from the start, so the window stays one size.
            let found = egui::ScrollArea::vertical().id_salt("found").auto_shrink([false, false]);
            found.min_scrolled_height(130.0).max_height(130.0).show(ui, |ui| {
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
        crate::widgets::modal(ctx, "watch-keys", |ui| {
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
                        crate::widgets::open_path(Path::new(link));
                    }
                });
                ui.add(field(value, hint));
                ui.add_space(6.0);
            }
            ui.label(RichText::new("Subtitle languages, best first").color(p.text));
            ui.add(field(&mut form.languages, "en,bn"));
            ui.add_space(12.0);
            (ok, cancel) = crate::widgets::buttons(ui, p, "Save");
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
        crate::widgets::modal(ctx, "watch-forget", |ui| {
            ui.set_width(360.0);
            ui.label(RichText::new(format!("Remove “{name}”?")).size(18.0));
            ui.label(RichText::new("Only from this list. Nothing on the server changes.").color(p.muted));
            ui.add_space(12.0);
            (ok, cancel) = crate::widgets::buttons(ui, p, "Remove");
        });
        if ok || cancel {
            self.forget = None;
        }
        if ok {
            self.servers.remove(i);
            self.at = None;
            if let Some(r) = self.reading.take() {
                r.progress.stop.store(true, Relaxed);
            }
            let left = self.library.only(&self.servers);
            if let Err(e) = private(&self.dir.join("library"), left.text()) {
                self.trouble = format!("Couldn't save the list of films: {e}");
            }
            self.take_library(left);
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
        crate::widgets::modal(ctx, "watch-details", |ui| {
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
                        facts(ui, p, f);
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
            if let ([_], None) = (&list[..], &list[0].subtitles) {
                return self.play_alone(ctx, &t);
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

/// The rating, length, kind and story.
fn facts(ui: &mut egui::Ui, p: &Pal, f: &Film) {
    if let Some(rating) = &f.rating {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
            star(ui.painter(), r.center(), 7.0);
            ui.label(RichText::new(rating).size(17.0).color(p.text));
            let votes = if f.votes.is_empty() { "IMDb".into() } else { format!("IMDb, {} votes", f.votes) };
            ui.label(RichText::new(votes).color(p.muted));
        });
    }
    let words: Vec<&str> = [f.runtime.as_str(), f.genre.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    ui.label(RichText::new(words.join(" · ")).color(p.muted));
    ui.add_space(6.0);
    ui.add(egui::Label::new(RichText::new(&f.plot).color(p.text)).wrap());
}

/// The same, from the public tables.
pub fn known_facts(ui: &mut egui::Ui, p: &Pal, f: &Fact) {
    if f.rating > 0 {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
            star(ui.painter(), r.center(), 7.0);
            ui.label(RichText::new(format!("{}.{}", f.rating / 10, f.rating % 10)).size(17.0).color(p.text));
            ui.label(RichText::new(format!("IMDb, {}", count(f.votes as usize, "vote"))).color(p.muted));
        });
    }
    if let Some(t) = f.tomatoes {
        ui.label(RichText::new(format!("{t}% on Rotten Tomatoes")).color(p.muted));
    }
    ui.label(RichText::new(f.genre_names()).color(p.muted));
}

/// The rating in the poster's corner.
fn score(ui: &egui::Ui, r: Rect, f: &Fact) {
    if f.rating == 0 {
        return;
    }
    let text = format!("{}.{}", f.rating / 10, f.rating % 10);
    let g = ui.painter().layout_no_wrap(text, FontId::proportional(12.5), Color32::WHITE);
    let b = Rect::from_min_size(r.min + vec2(8.0, 8.0), vec2(g.size().x + 28.0, 22.0));
    ui.painter().rect_filled(b, CornerRadius::same(11), Color32::from_black_alpha(185));
    star(ui.painter(), b.left_center() + vec2(12.0, 0.0), 5.5);
    ui.painter().galley(pos2(b.left() + 21.0, b.center().y - g.size().y / 2.0), g, Color32::WHITE);
}

/// "Watched", in the other corner.
fn tick(ui: &egui::Ui, r: Rect) {
    let c = r.right_top() + vec2(-19.0, 19.0);
    ui.painter().circle_filled(c, 11.0, Color32::from_black_alpha(185));
    let line = vec![c + vec2(-4.5, 0.5), c + vec2(-1.0, 4.0), c + vec2(5.0, -3.5)];
    ui.painter().add(egui::Shape::line(line, Stroke::new(2.0, Color32::WHITE)));
}

fn badge(ui: &egui::Ui, card: Rect, text: &str) {
    let g = ui.painter().layout_no_wrap(text.into(), FontId::proportional(12.0), Color32::WHITE);
    let at = pos2(card.left() + 8.0, card.top() + POSTER.y - 32.0);
    ui.painter().rect_filled(Rect::from_min_size(at, g.size() + vec2(16.0, 7.0)), CornerRadius::same(10), Color32::from_black_alpha(185));
    ui.painter().galley(at + vec2(8.0, 3.5), g, Color32::WHITE);
}

/// Fills the card and cuts off what doesn't fit, like a poster in a frame.
/// 0 to 1 when a picture arrives while its place is on screen; 1 at once when it was there already.
fn arrived(ui: &egui::Ui, what: impl std::hash::Hash + std::fmt::Debug, there: bool) -> f32 {
    let k = ui.ctx().animate_bool_with_time(egui::Id::unique(("arrived", what)), there, crate::theme::anim(0.35));
    k * (2.0 - k)
}

fn fill(ui: &egui::Ui, tex: &TextureHandle, r: Rect, shown: f32) {
    let (have, want) = (tex.aspect_ratio(), r.width() / r.height());
    let cut = if have > want { vec2((1.0 - want / have) / 2.0, 0.0) } else { vec2(0.0, (1.0 - have / want) / 2.0) };
    let uv = Rect::from_min_max(pos2(cut.x, cut.y), pos2(1.0 - cut.x, 1.0 - cut.y));
    egui::Image::new(tex).uv(uv).tint(Color32::WHITE.gamma_multiply(shown)).corner_radius(CornerRadius::same(10)).paint_at(ui, r);
}

/// A card without a picture: a play sign and the name.
fn blank(ui: &egui::Ui, p: &Pal, name: &str, r: Rect) {
    let color = crate::theme::kind_color(Kind::Video);
    ui.painter().circle_filled(r.center() - vec2(0.0, 34.0), 22.0, color.gamma_multiply(0.18));
    let c = r.center() - vec2(-2.0, 34.0);
    let tri = vec![c + vec2(-7.0, -10.0), c + vec2(10.0, 0.0), c + vec2(-7.0, 10.0)];
    ui.painter().add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
    let mut job = egui::text::LayoutJob::simple(name.to_string(), FontId::proportional(13.5), p.text, r.width() - 24.0);
    job.halign = egui::Align::Center;
    job.wrap.max_rows = 4;
    let g = ui.painter().layout_job(job);
    ui.painter().galley(pos2(r.center().x, r.center().y + 4.0), g, p.text);
}

/// How much of it has been watched, at the poster's foot.
fn bar(ui: &egui::Ui, p: &Pal, r: Rect, k: f32) {
    let b = Rect::from_min_max(pos2(r.left() + 8.0, r.bottom() - 12.0), pos2(r.right() - 8.0, r.bottom() - 8.0));
    ui.painter().rect_filled(b, CornerRadius::same(2), Color32::from_black_alpha(150));
    ui.painter().rect_filled(Rect::from_min_size(b.min, vec2(b.width() * k, 4.0)), CornerRadius::same(2), p.accent);
}

/// "Quality: 720p", with the choices in a menu.
fn choose<T: PartialEq>(ui: &mut egui::Ui, what: &str, now: &mut T, all: impl Iterator<Item = (T, String)>) {
    let mut all: Vec<(T, String)> = all.collect();
    let on = all.iter().position(|(v, _)| v == now);
    let name = on.map_or("Any", |i| all[i].1.as_str());
    let mut to = None;
    ui.menu_button(format!("{what}: {name}"), |ui| {
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (i, (_, name)) in all.iter().enumerate() {
                if ui.add(Button::selectable(on == Some(i), name)).clicked() {
                    to = Some(i);
                    ui.close();
                }
            }
        });
    });
    if let Some(i) = to {
        *now = all.swap_remove(i).0;
    }
}

/// "Load ahead": the first part of a film, before it is watched.
fn load_ahead(ui: &mut egui::Ui, p: &Pal, v: &Version, share: f32) {
    let Some(source) = v.tile.as_ref().and_then(|t| t.clip.source()) else { return };
    let mb = |b: u64| b / (1024 * 1024);
    if let Some(film) = crate::ahead::status(&source.url) {
        let (ready, enough) = film.ready();
        ui.add(egui::ProgressBar::new(ready as f32 / enough.max(1) as f32).desired_width(110.0).desired_height(8.0).fill(p.accent));
        let words = if ready >= enough { "Loaded ahead".to_string() } else { format!("Loading: {} of {} MB", mb(ready), mb(enough)) };
        ui.label(RichText::new(words).color(p.muted));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        return;
    }
    let tip = "Loads the first 250 MB now, so it plays without stops later. Deleted after you've watched it, or after 3 hours.";
    if ui.add(Button::new("Load ahead").min_size(vec2(100.0, 34.0))).on_hover_text(tip).clicked() {
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            crate::ahead::prepare(&source, share);
            ctx.request_repaint();
        });
    }
}

/// The film in a folder on a server: its biggest video, with a subtitle file that lies beside it
/// (blocking). Looks one folder further when there is no video.
fn video_at(s: &Server, url: &str, file: bool) -> Option<Tile> {
    if file {
        let name = decode(url.rsplit('/').next()?);
        return Some(tile_of(s, &Item { name, url: url.into(), dir: false, size: None, added: 0 }));
    }
    let look = |url: &str| -> Option<(Option<Tile>, Vec<Item>)> {
        let items = server::list(s, url).ok()?;
        let video = |i: &&Item| !i.dir && kinds::of(Path::new(&i.name), false) == Kind::Video;
        let mut t = items.iter().filter(video).max_by_key(|i| i.size).map(|i| tile_of(s, i));
        if let Some(t) = &mut t {
            let srt = items.iter().find(|i| !i.dir && i.name.to_lowercase().ends_with(".srt"));
            t.clip.subtitles = srt.map(|i| PathBuf::from(server::play_url(s, &i.url)));
        }
        Some((t, items))
    };
    let (tile, items) = look(url)?;
    tile.or_else(|| items.iter().filter(|i| i.dir).take(3).find_map(|i| look(&i.url)?.0))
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
    media.then(|| Clip { open: server::plain_ftp(address), key, name, ..Default::default() })
}

/// Writes a file only this person can read, all at once.
pub fn private(to: &Path, text: &str) -> std::io::Result<()> {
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

/// Hands a server's film to the system's own player, through a small playlist: given the address
/// itself, the system would open the browser.
fn elsewhere(dir: &Path, c: &Clip) {
    let to = dir.join("open.m3u");
    let _ = std::fs::create_dir_all(dir);
    let name = c.name.replace(['\n', '\r'], " ");
    if std::fs::write(&to, format!("#EXTM3U\n#EXTINF:-1,{name}\n{}\n", c.key)).is_ok() {
        crate::widgets::open_path(&to);
    }
}

fn playable(i: &Item) -> bool {
    !i.dir && matches!(kinds::of(Path::new(&i.name), false), Kind::Video | Kind::Audio)
}

/// The clip of a copy, with what tells it from the others.
fn clip_of(t: &Tile, v: &Version) -> Clip {
    let about: Vec<&str> = [v.about.as_str(), &v.place].into_iter().filter(|s| !s.is_empty()).collect();
    Clip { about: about.join(" · "), quality: if v.quality > 0 { v.quality } else { t.clip.quality }, ..t.clip.clone() }
}

/// The videos in a series' folder, or in its seasons'.
fn episodes(s: &Server, url: &str) -> Vec<Clip> {
    let videos = |all: &[Item]| all.iter().filter(|i| playable(i)).map(|i| tile_of(s, i).clip).collect::<Vec<_>>();
    let all = server::list(s, url).unwrap_or_default();
    let mut out = videos(&all);
    if out.is_empty() {
        for i in all.iter().filter(|i| i.dir).take(30) {
            out.extend(videos(&server::list(s, &i.url).unwrap_or_default()));
        }
    }
    out
}

fn tile_of(s: &Server, i: &Item) -> Tile {
    let clip = Clip {
        name: i.name.clone(),
        open: server::play_url(s, &i.url),
        key: i.url.clone(),
        quality: library::quality(&i.name),
        size: i.size.unwrap_or(0),
        ..Default::default()
    };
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
    if what == "copy" && n != 1 {
        return format!("{n} copies");
    }
    format!("{} {what}{}", thousands(n), if n == 1 { "" } else { "s" })
}

/// 27859 → "27,859"
fn thousands(n: usize) -> String {
    if n < 1000 {
        return n.to_string();
    }
    format!("{},{:03}", thousands(n / 1000), n % 1000)
}

/// `%20` and the like, for showing.
pub fn decode(s: &str) -> String {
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

/// Tries the form's address, off the window's thread.
fn connect(form: &mut Form, ctx: &egui::Context) {
    let (tx, rx) = channel();
    let (a, u, w, ctx) = (form.address.trim().to_string(), form.user.clone(), form.password.clone(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tx.send(server::find(&a, &u, &w));
        ctx.request_repaint();
    });
    form.rx = Some(rx);
}

/// A big button of the first page: a drawing, a name and what it does.
fn door(ui: &mut egui::Ui, p: &Pal, size: egui::Vec2, name: &str, about: &str, draw: impl FnOnce(&egui::Painter, egui::Pos2)) -> bool {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let hot = ui.ctx().animate_bool_with_time(resp.id, resp.hovered() || resp.has_focus(), crate::theme::anim(0.15));
    let edge = Stroke::new(1.0 + hot, p.line.lerp_to_gamma(p.accent, hot));
    ui.painter().rect(r, CornerRadius::same(16), p.card, edge, egui::StrokeKind::Inside);
    let disc = r.min + vec2(46.0, 48.0);
    ui.painter().circle_filled(disc, 26.0, p.accent_soft);
    draw(ui.painter(), disc);
    ui.painter().text(r.min + vec2(22.0, 100.0), Align2::LEFT_CENTER, name, FontId::proportional(17.0), p.text);
    let text = ui.painter().layout(about.into(), FontId::proportional(13.0), p.muted, r.width() - 44.0);
    ui.painter().galley(r.min + vec2(22.0, 116.0), text, p.muted);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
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
        let i = Item {
            name: "Show.S02E05.720p.mkv".into(),
            url: "ftp://10.0.0.2/Show.S02E05.720p.mkv".into(),
            dir: false,
            size: Some(5),
            added: 0,
        };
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
