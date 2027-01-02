//! The window: sidebar of places and categories, a folder or category view, and the Clean screen.
use crate::clean::Clean;
use crate::fsops::{self, Entry, Sort};
use crate::icons::{self, Glyph, Mark};
use crate::index::{self, FileRec, Index};
use crate::info::{self, Ask, Target};
use crate::kinds::{self, Kind};
use crate::places::{self, Std};
use crate::preview::Preview;
use crate::theme::{self, Pal};
use crate::thumbs::Thumbs;
use crate::time;
use crate::trash::{self, Trashed};
pub use crate::widgets::{appear, buttons, file_name, modal, open_failure, open_path, segmented, WINDOW};
use crate::widgets::{card, row, theme_tile, toggle};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Rect, RichText, Sense, Stroke,
    TextEdit,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// The sidebar's categories, like a phone's file app: each is a slice of the home index.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cat {
    Recent,
    Images,
    Screenshots,
    Videos,
    Audio,
    Documents,
    Downloads,
    Apps,
}

impl Cat {
    fn mark(self) -> Mark {
        match self {
            Cat::Recent => Mark::Clock,
            Cat::Images => Mark::Picture,
            Cat::Screenshots => Mark::Screenshot,
            Cat::Videos => Mark::Film,
            Cat::Audio => Mark::Music,
            Cat::Documents => Mark::Document,
            Cat::Downloads => Mark::Download,
            Cat::Apps => Mark::Box,
        }
    }

    pub const ALL: [Cat; 8] =
        [Cat::Recent, Cat::Images, Cat::Screenshots, Cat::Videos, Cat::Audio, Cat::Documents, Cat::Downloads, Cat::Apps];

    pub fn label(self) -> &'static str {
        match self {
            Cat::Recent => "Recent",
            Cat::Images => "Images",
            Cat::Screenshots => "Screenshots",
            Cat::Videos => "Videos",
            Cat::Audio => "Audio",
            Cat::Documents => "Documents",
            Cat::Downloads => "Downloads",
            Cat::Apps => "Installers & archives",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Cat::Recent => theme::kind_color(Kind::App),
            Cat::Images => theme::kind_color(Kind::Image),
            Cat::Screenshots => Color32::from_rgb(0x4f, 0x9d, 0xa6),
            Cat::Videos => theme::kind_color(Kind::Video),
            Cat::Audio => theme::kind_color(Kind::Audio),
            Cat::Documents => theme::kind_color(Kind::Document),
            Cat::Downloads => Color32::from_rgb(0xc9, 0x8a, 0x2e),
            Cat::Apps => theme::kind_color(Kind::Archive),
        }
    }

    /// Whether a file belongs here; `now` is the current Unix time (for Recent).
    pub fn holds(self, f: &FileRec, downloads: &Path, now: i64) -> bool {
        match self {
            Cat::Recent => f.modified <= now + 60 && now - f.modified <= RECENT_DAYS * 86_400,
            Cat::Images => f.kind == Kind::Image,
            Cat::Screenshots => kinds::is_screenshot(&f.path),
            Cat::Videos => f.kind == Kind::Video,
            Cat::Audio => f.kind == Kind::Audio,
            Cat::Documents => f.kind == Kind::Document,
            Cat::Downloads => f.path.starts_with(downloads),
            Cat::Apps => matches!(f.kind, Kind::App | Kind::Archive),
        }
    }
}

/// Recent shows files changed in the last two weeks.
const RECENT_DAYS: i64 = 14;

/// A copy or move running in the background.
struct PasteJob {
    rx: Receiver<Moved>,
    progress: Arc<fsops::Progress>,
    /// Bytes to copy in all (0 until counted).
    total: Arc<AtomicU64>,
    work: Work,
}

/// What a background job is doing.
#[derive(Clone, Copy, PartialEq)]
enum Work {
    Copy,
    Move,
    Zip,
    Unzip,
}

impl Work {
    /// "Copying", "Pasted", and "paste it" for when it couldn't.
    fn words(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Work::Copy => ("Copying", "Pasted", "paste it"),
            Work::Move => ("Moving", "Moved", "move it"),
            Work::Zip => ("Compressing", "Compressed", "compress it"),
            Work::Unzip => ("Unpacking", "Unpacked", "unpack it"),
        }
    }
}

/// How a background job went.
#[derive(Default)]
struct Moved {
    done: Vec<Pair>,
    errors: Vec<String>,
    /// What was replaced, now in the Trash.
    old: Vec<Trashed>,
}

/// What to do when a name is taken where files are going.
#[derive(Clone, Copy, PartialEq)]
enum Clash {
    KeepBoth,
    Replace,
    Skip,
}

/// A copy or move waiting for that choice.
struct Waiting {
    paths: Vec<PathBuf>,
    dir: PathBuf,
    cut: bool,
    names: Vec<String>,
}

/// A tab that isn't on screen.
struct Tab {
    view: View,
    back: Vec<View>,
    forward: Vec<View>,
    search: String,
    search_all: bool,
}

/// The command box (Ctrl+K).
struct Palette {
    text: String,
    at: usize,
    fresh: bool,
}

/// Things the command box and shortcuts do to the window itself.
#[derive(Clone, Copy, PartialEq)]
enum Cmd {
    NewTab,
    CloseTab,
    NewWindow,
    Grid,
    List,
    Hidden,
    Details,
    Sidebar,
    Refresh,
    Search,
    Settings(u8),
    About,
    Activity,
}

/// A drive's (total, free) bytes.
type Space = (u64, u64);

/// News from the update thread.
enum UpdateNews {
    /// The latest release on GitHub (None: no answer), and whether the person asked (Check now).
    Latest(Option<String>, bool),
    Installed(Result<PathBuf, String>),
}

/// (old path, new path) of a file that was moved, copied or renamed.
type Pair = (PathBuf, PathBuf);

/// Something Ctrl+Z can take back.
enum Undo {
    Trash(Vec<Trashed>),
    /// Renamed in place, (old path, new path): one file or many at once.
    Renamed(Vec<(PathBuf, PathBuf)>),
    /// Moved to another folder, (old path, new path).
    Moved(Vec<(PathBuf, PathBuf)>),
    /// New copies; taking them back sends them to the Trash.
    Copied(Vec<PathBuf>),
    /// A new folder; taken back only while it's still empty.
    Created(PathBuf),
    /// Copied or moved over things that went to the Trash.
    Replaced {
        pairs: Vec<Pair>,
        cut: bool,
        old: Vec<Trashed>,
    },
}

/// Each path sent to the Trash, and how it went.
type TrashDone = Vec<(PathBuf, Result<Trashed, String>)>;

#[derive(Clone, PartialEq, Debug)]
pub enum View {
    Folder(PathBuf),
    Category(Cat),
    Clean,
    /// Installed apps, biggest first.
    Apps,
    /// Private files, encrypted (see `vault`).
    Safe,
    /// What's taking up space (see `spacemap`).
    Map,
    /// Videos here and on servers, with the optional player (see `watch`).
    Watch,
    /// Photos by month, with the optional viewer (see `photos`).
    Photos,
    /// What's in the Trash, with Restore and Delete forever (Linux; elsewhere the system's own).
    Trash,
}

/// Something asked for while drawing, done once the frame's borrows are over.
enum Action {
    Open(PathBuf),
    Go(View),
    Reveal(PathBuf),
    Copy,
    Cut,
    Paste,
    Trash,
    Rename(PathBuf),
    NewFolder,
    Properties,
    Undo,
    SelectAll,
    /// Puts the full paths of the picked items (or the folder you're in) on the clipboard.
    CopyPath,
    Terminal,
    /// Files dragged onto a folder: (folder, files, copy instead of move).
    Drop(PathBuf, Vec<PathBuf>, bool),
    /// Rename the picked items together.
    RenameMany,
    /// Encrypt these and move them into the Safe folder.
    ToSafe(Vec<PathBuf>),
    /// Pack the picked items into a zip.
    Compress,
    Extract(PathBuf),
    /// Open a folder in a new tab.
    Tab(PathBuf),
    Do(Cmd),
}

/// The "Rename N items" dialog.
struct RenameMany {
    /// In the order shown, which is the order numbers are given.
    paths: Vec<PathBuf>,
    number: bool,
    find: String,
    with: String,
    base: String,
    start: String,
    first: bool,
    /// Which paths are folders, read once (numbering keeps a folder's name extension-free).
    dirs: Vec<bool>,
    /// The last names checked against the disk, and the answer: checked again only when the
    /// names change, not every frame.
    checked: Option<(Vec<String>, Option<String>)>,
}

/// What's being dragged around the window.
#[derive(Clone)]
struct Dragged(Vec<PathBuf>);

struct Toast {
    text: String,
    undo: bool,
    until: f64,
}

struct Props {
    paths: Vec<PathBuf>,
    size: Option<(u64, u64)>,
    rx: Option<Receiver<(u64, u64)>>,
}

pub struct App {
    view: View,
    back: Vec<View>,
    forward: Vec<View>,
    /// Everything in the current view before search; `shown` is what's drawn.
    items: Vec<Entry>,
    shown: Vec<Entry>,
    error: Option<String>,
    sort: Sort,
    ascending: bool,
    grid: bool,
    show_hidden: bool,
    search: String,
    search_all: bool,
    focus_search: bool,
    selected: HashSet<PathBuf>,
    anchor: Option<usize>,
    reveal: Option<PathBuf>,
    clipboard: Option<(Vec<PathBuf>, bool)>,
    undo: Vec<Undo>,
    trash_rx: Option<Receiver<TrashDone>>,
    /// The running Trash job is Undo taking back a paste, so it isn't undoable itself.
    trash_is_undo: bool,
    paste_job: Option<PasteJob>,
    cinema: crate::player::Cinema,
    watch: crate::watch::Watch,
    photos: crate::photos::Photos,
    /// Photos on their way to the Trash, once the batch before them is done.
    trash_next: Vec<PathBuf>,
    /// The player was switched on without mpv on this computer.
    mpv_missing: bool,
    /// For background work started outside `update` to wake the window.
    ctx: Option<egui::Context>,
    /// Sizes of the folders inside the folder you're in, counted in the background.
    dir_sizes: std::collections::HashMap<PathBuf, u64>,
    dir_sizes_rx: Option<Receiver<(PathBuf, u64)>>,
    /// Stops the current count when you go somewhere else.
    dir_sizes_stop: Arc<AtomicBool>,
    /// Size and free space of the home drive, the top folder and each drive: (total, free).
    space: std::collections::HashMap<PathBuf, Space>,
    space_rx: Option<Receiver<Vec<(PathBuf, Space)>>>,
    /// Installed apps, once listed (in the background, at start).
    apps: Option<Vec<crate::apps::AppInfo>>,
    apps_rx: Option<Receiver<Vec<crate::apps::AppInfo>>>,
    /// The app whose "Uninstall" dialog is open.
    uninstall: Option<crate::apps::AppInfo>,
    trash_items: Option<Vec<crate::trash::Item>>,
    trash_list_rx: Option<Receiver<Vec<crate::trash::Item>>>,
    /// Items waiting for "Delete forever" to be confirmed.
    forever: Option<Vec<crate::trash::Item>>,
    forever_rx: Option<Receiver<Vec<String>>>,
    /// Look in the Trash again at the next chance (something may have gone in or come out).
    relist_trash: bool,
    safe: crate::safe_ui::SafeView,
    /// The About window is open.
    about: bool,
    /// Counts places opened, so each one fades in once.
    visit: u64,
    /// The Settings window is open.
    settings_open: bool,
    settings_tab: u8,
    defaults: crate::defaults::Defaults,
    /// The "Under the hood" window is open.
    hood_open: bool,
    probe: crate::hood::Probe,
    prefs: crate::settings::Prefs,
    /// egui's own animation length, to bring back when animations are turned on again.
    anim_time: f32,
    update: crate::update::Update,
    update_rx: Option<Receiver<UpdateNews>>,
    /// "Later" was pressed: no bar until the next start.
    update_later: bool,
    check_updates: bool,
    last_check: i64,
    toast: Option<Toast>,
    rename: Option<(PathBuf, String, bool)>,
    rename_many: Option<RenameMany>,
    /// The apps offered in "Open with" for the file whose menu is open.
    openers: Option<(PathBuf, Vec<PathBuf>)>,
    /// Where a selection box started and what was selected before it (kept with Ctrl).
    band: Option<(egui::Pos2, HashSet<PathBuf>)>,
    /// The moving end of a Shift+arrow selection.
    cursor: Option<usize>,
    /// Where each file on screen was drawn this frame, for the selection box.
    item_rects: Vec<(usize, Rect)>,
    new_folder: Option<(String, bool)>,
    location: Option<String>,
    /// The path box just opened: give it the keyboard once (asking every frame would keep it
    /// from ever losing focus, so a click elsewhere couldn't close it).
    location_fresh: bool,
    /// A sort chosen while searching Everywhere: results then follow it instead of best match.
    search_sorted: bool,
    /// Look at the installed apps again at the next chance.
    rescan_apps: bool,
    props: Option<Props>,
    preview: Preview,
    thumbs: Thumbs,
    show_info: bool,
    show_side: bool,
    side_width: u16,
    /// The sidebar's folded sections (`settings::SECTIONS`).
    folded: u8,
    /// Goes up when the width is reset, so that egui forgets the old one.
    side_reset: u32,
    quick: bool,
    dialog_error: Option<String>,
    index: Option<Index>,
    index_rx: Option<Receiver<Index>>,
    /// The index saved last time, for search until the new walk is done.
    saved_rx: Option<Receiver<Index>>,
    /// `index` is that saved one: fine to search, too old for Clean.
    index_old: bool,
    /// Tells which folders changed, where the system can (see `live`).
    live: Option<crate::live::Live>,
    /// The indexed folders' names, for search.
    dir_names: crate::search::Names,
    map: Option<crate::spacemap::SpaceMap>,
    /// Every open tab; the one at `tab` is on screen, and its place here is out of date.
    tabs: Vec<Tab>,
    tab: usize,
    waiting: Option<Waiting>,
    palette: Option<Palette>,
    /// What AI apps changed, while that window is open.
    activity: Option<Vec<crate::mcp::Done>>,
    window: Option<(u32, u32)>,
    /// Every indexed file name, lowercased once, for instant Everywhere search.
    names: crate::search::Names,
    index_seen: Arc<AtomicU64>,
    index_stop: Arc<AtomicBool>,
    index_stale: bool,
    cat_stats: Vec<(usize, u64)>,
    clean: Option<Clean>,
    drives: Vec<(String, PathBuf)>,
    downloads: PathBuf,
    was_focused: bool,
    shot: Option<PathBuf>,
    /// Folders pinned to the sidebar.
    favorites: Vec<PathBuf>,
    /// What's on disk, to save only when something changed.
    saved: crate::settings::Settings,
    /// Letters typed to jump to a file by name, and when the last one came.
    jump: (String, f64),
    /// The file list's scroll offset and visible height, from the last frame.
    view_scroll: (f32, f32),
    /// Categories' own sort (see `order`).
    cat_sort: (Sort, bool),
    /// Set by reload: look whether the previewed file changed on disk.
    recheck_preview: bool,
    frame: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let _ = WINDOW.set(cc.egui_ctx.clone());
        cc.egui_ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::System);
        theme::apply(&cc.egui_ctx);
        match std::env::var("TIDYFOLD_THEME").ok().as_deref() {
            Some("light") => cc.egui_ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Light),
            Some("dark") => cc.egui_ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark),
            _ => {}
        }
        let saved = crate::settings::Settings::load();
        let home_or_last = || match &saved.last_folder {
            Some(f) if saved.prefs.start_last && f.is_dir() => f.clone(),
            _ => places::home(),
        };
        let start = match std::env::var("TIDYFOLD_VIEW").ok().as_deref() {
            Some("clean") => View::Clean,
            Some("apps") => View::Apps,
            Some("trash") => View::Trash,
            Some("map") => View::Map,
            Some("safe") => View::Safe,
            Some("watch") => View::Watch,
            Some("photos") => View::Photos,
            Some(v) if v.starts_with("cat:") => {
                Cat::ALL.into_iter().find(|c| c.label().eq_ignore_ascii_case(&v[4..])).map_or(View::Folder(places::home()), View::Category)
            }
            Some(v) if v.starts_with("folder:") => View::Folder(PathBuf::from(&v[7..])),
            _ => std::env::args()
                .nth(1)
                .filter(|a| Path::new(a).is_dir())
                .map_or_else(|| View::Folder(home_or_last()), |a| View::Folder(PathBuf::from(a))),
        };
        // `tidyfold .` must become a real path, or Up, thumbnails and Undo get lost.
        let start = match start {
            View::Folder(p) => View::Folder(std::path::absolute(&p).unwrap_or(p)),
            v => v,
        };
        let mut app = App {
            view: start.clone(),
            back: Vec::new(),
            forward: Vec::new(),
            items: Vec::new(),
            shown: Vec::new(),
            error: None,
            sort: saved.sort,
            ascending: saved.ascending,
            grid: saved.grid,
            show_hidden: saved.show_hidden,
            search: String::new(),
            search_all: false,
            focus_search: false,
            selected: HashSet::new(),
            anchor: None,
            reveal: None,
            clipboard: None,
            undo: Vec::new(),
            trash_rx: None,
            paste_job: None,
            ctx: Some(cc.egui_ctx.clone()),
            dir_sizes: Default::default(),
            dir_sizes_rx: None,
            dir_sizes_stop: Default::default(),
            space: Default::default(),
            space_rx: None,
            apps: None,
            apps_rx: None,
            uninstall: None,
            trash_items: None,
            trash_list_rx: None,
            forever: None,
            forever_rx: None,
            relist_trash: false,
            safe: crate::safe_ui::SafeView::new(crate::vault::dir()),
            toast: None,
            rename: None,
            rename_many: None,
            openers: None,
            band: None,
            // TIDYFOLD_ABOUT opens it, for screenshots.
            about: std::env::var_os("TIDYFOLD_ABOUT").is_some(),
            visit: 0,
            settings_open: std::env::var_os("TIDYFOLD_SETTINGS").is_some(),
            defaults: Default::default(),
            settings_tab: std::env::var("TIDYFOLD_SETTINGS").ok().and_then(|t| t.parse().ok()).unwrap_or(0),
            hood_open: std::env::var_os("TIDYFOLD_HOOD").is_some(),
            probe: crate::hood::Probe::default(),
            prefs: saved.prefs.clone(),
            anim_time: cc.egui_ctx.global_style().animation_time,
            // TIDYFOLD_UPDATE=0.2.0 shows the bar, for screenshots.
            update: std::env::var("TIDYFOLD_UPDATE").map_or(crate::update::Update::None, crate::update::Update::Available),
            update_rx: None,
            update_later: false,
            check_updates: saved.check_updates,
            last_check: saved.last_check,
            trash_is_undo: false,
            cursor: None,
            item_rects: Vec::new(),
            new_folder: None,
            location: None,
            location_fresh: false,
            search_sorted: false,
            rescan_apps: false,
            props: None,
            preview: Preview::default(),
            thumbs: Thumbs::default(),
            show_info: saved.show_info,
            show_side: saved.show_side,
            side_width: saved.side_width,
            folded: saved.folded,
            side_reset: 0,
            quick: false,
            dialog_error: None,
            index: None,
            index_rx: None,
            saved_rx: None,
            index_old: false,
            live: crate::live::Live::start(&cc.egui_ctx),
            dir_names: Default::default(),
            map: None,
            tabs: vec![Tab { view: start.clone(), back: Vec::new(), forward: Vec::new(), search: String::new(), search_all: false }],
            tab: 0,
            waiting: None,
            // TIDYFOLD_PALETTE, TIDYFOLD_ACTIVITY: for screenshots.
            palette: std::env::var("TIDYFOLD_PALETTE").ok().map(|text| Palette { text, at: 0, fresh: true }),
            activity: std::env::var_os("TIDYFOLD_ACTIVITY").map(|_| crate::mcp::history()),
            window: saved.window,
            names: Default::default(),
            index_seen: Arc::new(AtomicU64::new(0)),
            index_stop: Arc::new(AtomicBool::new(false)),
            index_stale: false,
            cat_stats: vec![(0, 0); Cat::ALL.len()],
            clean: None,
            drives: places::drives(),
            downloads: Std::Downloads.path(),
            was_focused: true,
            mpv_missing: false,
            trash_next: Vec::new(),
            photos: crate::photos::Photos::new(crate::places::data().join("photo-dates")),
            watch: crate::watch::Watch::new(crate::places::data().join("watch")),
            cinema: crate::player::Cinema::new(cc, Some(crate::places::data().join("watched.txt"))),
            shot: std::env::var_os("TIDYFOLD_SHOT").map(PathBuf::from),
            frame: 0,
            favorites: saved.favorites.clone(),
            saved,
            jump: (String::new(), 0.0),
            view_scroll: (0.0, 0.0),
            cat_sort: (Sort::Modified, false),
            recheck_preview: false,
        };
        // Screenshot overrides; settings are never saved in screenshot mode.
        if app.shot.is_some() {
            app.grid = std::env::var("TIDYFOLD_LIST").is_err();
            app.show_info = std::env::var("TIDYFOLD_NO_INFO").is_err();
            let side = std::env::var("TIDYFOLD_SIDE").ok().and_then(|v| v.parse().ok()).unwrap_or(app.side_width);
            (app.show_side, app.side_width) = (side > 0, side);
        }
        app.apply_prefs(&cc.egui_ctx);
        app.load_index(&cc.egui_ctx);
        app.start_index(&cc.egui_ctx);
        app.start_apps(&cc.egui_ctx);
        if crate::trash::LISTABLE {
            app.start_trash_list(&cc.egui_ctx); // for the size beside Trash in the sidebar
        }
        app.check_space(&cc.egui_ctx);
        // At most once a day, and never in screenshot mode.
        if app.shot.is_none() && app.check_updates && crate::time::now() - app.last_check > 86_400 {
            app.check_for_update(&cc.egui_ctx, false);
        }
        if start == View::Map {
            app.start_map(&cc.egui_ctx, places::home());
        }
        app.load(start);
        // More tabs, for screenshots: folders separated like a PATH.
        for dir in std::env::var_os("TIDYFOLD_TABS").iter().flat_map(std::env::split_paths) {
            app.new_tab(View::Folder(dir));
        }
        if let Some(f) = std::env::var_os("TIDYFOLD_PLAY") {
            app.watch(&cc.egui_ctx, Path::new(&f));
        }
        // Screenshots of search: an Everywhere query to show once the index is in.
        if let Ok(q) = std::env::var("TIDYFOLD_SEARCH") {
            app.search = q;
            app.search_all = app.view != View::Watch;
        }
        app
    }

    /// Saves the view choices and favorites when they change (never in screenshot mode, whose
    /// settings come from the environment).
    fn save_settings(&mut self) {
        if self.shot.is_some() {
            return;
        }
        let now = crate::settings::Settings {
            grid: self.grid,
            sort: self.sort,
            ascending: self.ascending,
            show_hidden: self.show_hidden,
            show_info: self.show_info,
            show_side: self.show_side,
            side_width: self.side_width,
            folded: self.folded,
            favorites: self.favorites.clone(),
            check_updates: self.check_updates,
            last_check: self.last_check,
            last_folder: match &self.view {
                View::Folder(f) => Some(f.clone()),
                _ => self.saved.last_folder.clone(),
            },
            window: self.saved.window,
            prefs: self.prefs.clone(),
        };
        // The picture may be taken already: still never save what the environment chose.
        if now != self.saved && std::env::var_os("TIDYFOLD_SHOT").is_none() {
            // Other windows save too: start from the file as it is now and change only what
            // this window changed, so one window never undoes another's pin or view choice.
            let mut disk = crate::settings::Settings::load();
            let old = &self.saved;
            if now.grid != old.grid {
                disk.grid = now.grid;
            }
            if now.sort != old.sort {
                disk.sort = now.sort;
            }
            if now.ascending != old.ascending {
                disk.ascending = now.ascending;
            }
            if now.show_hidden != old.show_hidden {
                disk.show_hidden = now.show_hidden;
            }
            if now.show_info != old.show_info {
                disk.show_info = now.show_info;
            }
            if now.show_side != old.show_side {
                disk.show_side = now.show_side;
            }
            if now.side_width != old.side_width {
                disk.side_width = now.side_width;
            }
            if now.folded != old.folded {
                disk.folded = now.folded;
            }
            if now.check_updates != old.check_updates {
                disk.check_updates = now.check_updates;
            }
            disk.last_check = disk.last_check.max(now.last_check);
            if now.prefs != old.prefs {
                disk.prefs = now.prefs.clone();
            }
            if now.last_folder != old.last_folder {
                disk.last_folder = now.last_folder.clone();
            }
            disk.favorites.retain(|f| now.favorites.contains(f) || !old.favorites.contains(f));
            for f in &now.favorites {
                if !disk.favorites.contains(f) {
                    disk.favorites.push(f.clone());
                }
            }
            disk.save();
            self.saved = now;
        }
    }

    /// Counts each subfolder's size, one after another, smallest folders first to finish.
    fn count_dir_sizes(&mut self) {
        // Only folders not counted yet; never the system's virtual folders, whose "files" are
        // memory and devices (/proc/kcore alone claims 128 TB).
        let dirs: Vec<PathBuf> = self
            .items
            .iter()
            .filter(|e| e.is_dir && !self.dir_sizes.contains_key(&e.path))
            .map(|e| e.path.clone())
            .filter(|p| {
                !(cfg!(unix) && [Path::new("/proc"), Path::new("/sys"), Path::new("/dev"), Path::new("/run")].contains(&p.as_path()))
            })
            .collect();
        if dirs.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.dir_sizes_stop = stop.clone();
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            for d in dirs {
                let (bytes, _) = fsops::tree_size_until(&d, &stop);
                if stop.load(Ordering::Relaxed) || tx.send((d, bytes)).is_err() {
                    return;
                }
                if let Some(c) = &ctx {
                    c.request_repaint();
                }
            }
        });
        self.dir_sizes_rx = Some(rx);
    }

    /// Reads how full each drive is, in the background (after start, Trash, paste and when the
    /// window comes back into focus).
    fn check_space(&mut self, ctx: &egui::Context) {
        if self.space_rx.is_some() {
            return;
        }
        let mut paths = vec![places::home(), places::root()];
        paths.extend(self.drives.iter().map(|(_, p)| p.clone()));
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = paths.into_iter().filter_map(|p| places::space(&p).map(|s| (p, s))).collect();
            let _ = tx.send(found);
            ctx.request_repaint();
        });
        self.space_rx = Some(rx);
    }

    fn start_apps(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::apps::list());
            ctx.request_repaint();
        });
        self.apps_rx = Some(rx);
    }

    fn start_trash_list(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::trash::list());
            ctx.request_repaint();
        });
        self.trash_list_rx = Some(rx);
    }

    // ---------- the home index, in the background ----------

    fn start_index(&mut self, ctx: &egui::Context) {
        if self.index_rx.is_some() {
            return;
        }
        self.index_stale = false;
        self.index_seen.store(0, Ordering::Relaxed);
        let (tx, rx) = channel();
        let (seen, stop, ctx) = (self.index_seen.clone(), self.index_stop.clone(), ctx.clone());
        let roots = index::default_roots();
        std::thread::spawn(move || {
            let idx = index::build(&roots, &seen, &stop);
            // A walk cut short by closing the window isn't worth keeping. Failing to save only
            // makes the next start's first search wait.
            if !stop.load(Ordering::Relaxed) {
                let _ = idx.save(&index_file());
            }
            let _ = tx.send(idx);
            ctx.request_repaint();
        });
        self.index_rx = Some(rx);
    }

    /// Reads the index saved last time, so search works while the walk runs.
    fn load_index(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Some(idx) = Index::load(&index_file(), &index::default_roots()) {
                let _ = tx.send(idx);
                ctx.request_repaint();
            }
        });
        self.saved_rx = Some(rx);
    }

    /// Search points into the index by position, so its names must follow every change.
    fn rebuild_names(&mut self) {
        if let Some(idx) = &self.index {
            self.names = crate::search::Names::build(&idx.files);
            self.dir_names = crate::search::Names::build(&idx.dirs);
        }
    }

    /// Takes in what changed on disk since the last frame.
    fn poll_live(&mut self) {
        let Some(live) = &mut self.live else { return };
        live.open(match &self.view {
            View::Folder(p) => Some(p),
            _ => None,
        });
        let patches = live.take();
        if patches.is_empty() {
            return;
        }
        let mut here = false;
        let mut indexed = false;
        for patch in patches {
            here |= matches!(&self.view, View::Folder(p) if patch.touched.contains(p));
            self.index_stale |= patch.lost;
            if patch.reread.is_empty() && patch.gone.is_empty() {
                continue;
            }
            indexed = true;
            // A walk under way may have passed that folder already: go again after it.
            self.index_stale |= self.index_rx.is_some();
            if let Some(idx) = &mut self.index {
                idx.apply(patch);
            }
        }
        if indexed {
            self.rebuild_names();
            self.recount();
            if let Some(c) = self.clean.as_mut().filter(|_| self.view != View::Clean) {
                c.stale = true;
            }
        }
        if here || indexed && (self.search_all || matches!(self.view, View::Category(_))) {
            self.reload();
        }
    }

    fn start_map(&mut self, ctx: &egui::Context, root: PathBuf) {
        self.map = Some(crate::spacemap::SpaceMap::start(root, ctx));
    }

    /// Asks GitHub for the latest version, off the window's thread.
    fn check_for_update(&mut self, ctx: &egui::Context, asked: bool) {
        if self.update_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(UpdateNews::Latest(crate::update::latest(), asked));
            ctx.request_repaint();
        });
        self.update_rx = Some(rx);
    }

    fn start_update(&mut self, ctx: &egui::Context) {
        let crate::update::Update::Available(v) = self.update.clone() else { return };
        if self.shot.is_some() {
            return;
        }
        self.update = crate::update::Update::Running(v.clone());
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(UpdateNews::Installed(crate::update::install(&v)));
            ctx.request_repaint();
        });
        self.update_rx = Some(rx);
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        use crate::update::Update;
        let Some(news) = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.update_rx = None;
        match news {
            UpdateNews::Latest(found, asked) => {
                if found.is_some() {
                    self.last_check = crate::time::now();
                }
                match found {
                    // Already installed and waiting for a restart: keep offering that.
                    Some(_) if matches!(self.update, Update::Done(_) | Update::Running(_)) => {}
                    Some(v) if crate::update::newer(&v) => {
                        self.update = Update::Available(v);
                        self.update_later = false;
                    }
                    Some(_) if asked => self.say(format!("You have the latest version ({})", env!("CARGO_PKG_VERSION")), false, ctx),
                    None if asked => self.say("Couldn't reach GitHub to check. Try again later".into(), false, ctx),
                    _ => {}
                }
            }
            UpdateNews::Installed(Ok(exe)) => self.update = Update::Done(exe),
            UpdateNews::Installed(Err(e)) => {
                if let Update::Running(v) = &self.update {
                    let v = v.clone();
                    open_path(Path::new(&crate::update::steps_page()));
                    self.update = Update::Failed(format!(
                        "Couldn't install {v} by itself ({e}). The steps for your system are open in your browser."
                    ));
                }
            }
        }
    }

    /// The bar at the top when a new version is out.
    fn update_bar(&mut self, ui: &mut egui::Ui, p: &Pal) {
        use crate::update::Update;
        if self.update == Update::None || self.update_later {
            return;
        }
        let ctx = ui.ctx().clone();
        egui::Panel::top("update").frame(Frame::new().fill(p.accent_soft).inner_margin(Margin::symmetric(14, 7))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                icons::paint(ui.painter(), r, Kind::Folder, "", p);
                match self.update.clone() {
                    Update::Available(v) => {
                        ui.label(RichText::new(format!("Tidyfold {v} is out.")).strong());
                        ui.label(RichText::new(format!("You have {}.", env!("CARGO_PKG_VERSION"))).color(p.muted));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Later").clicked() {
                                self.update_later = true;
                            }
                            if ui.button("What's new").clicked() {
                                open_path(Path::new(&crate::update::release_page(&v)));
                            }
                            let now = Button::new(RichText::new("Update now").color(Color32::WHITE).strong()).fill(p.accent);
                            if ui.add(now).on_hover_text("Downloads it, checks it, and installs it over this copy").clicked() {
                                self.start_update(&ctx);
                            }
                        });
                    }
                    Update::Running(v) => {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(format!("Installing Tidyfold {v}…"));
                        ui.label(RichText::new("You can keep working.").color(p.muted));
                    }
                    Update::Done(exe) => {
                        ui.label(RichText::new("The new version is installed.").strong());
                        ui.label(RichText::new("Restart Tidyfold to use it.").color(p.muted));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Later").clicked() {
                                self.update_later = true;
                            }
                            let go = Button::new(RichText::new("Restart now").color(Color32::WHITE).strong()).fill(p.accent);
                            if ui.add(go).clicked() {
                                if self.paste_job.is_some() {
                                    self.say("Wait for the copy to finish, then restart".into(), false, &ctx);
                                } else if crate::update::restart(&exe) {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                } else {
                                    self.say("Couldn't start the new version. Close Tidyfold and open it again".into(), false, &ctx);
                                }
                            }
                        });
                    }
                    Update::Failed(text) => {
                        ui.add(egui::Label::new(text).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.update = Update::None;
                            }
                        });
                    }
                    Update::None => {}
                }
            });
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_update(ctx);
        if let Some(idx) = self.index_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.index_rx = None;
            self.saved_rx = None;
            self.index_old = false;
            if let Some(live) = &self.live {
                live.index(idx.dirs.iter().map(|d| d.path.clone()).collect());
            }
            self.index = Some(idx);
            self.rebuild_names();
            self.recount();
            crate::hood::give_back_memory();
            if !matches!(self.view, View::Folder(_)) || self.search_all {
                self.reload();
            }
            if self.view == View::Clean || self.clean.is_some() {
                self.start_clean(ctx);
            }
        }
        if let Some(idx) = self.saved_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.saved_rx = None;
            if self.index.is_none() {
                self.index = Some(idx);
                self.index_old = true;
                self.rebuild_names();
                self.recount();
                if !matches!(self.view, View::Folder(_)) || self.search_all {
                    self.reload();
                }
            }
        }
        self.poll_live();
        if self.index_rx.is_some() {
            // Show the count climbing while the walk runs (it ends on its own).
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let mut sized = false;
        loop {
            let got = match self.dir_sizes_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(got)) => got,
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    self.dir_sizes_rx = None; // all counted
                    break;
                }
                _ => break,
            };
            let (dir, bytes) = got;
            for e in self.items.iter_mut().chain(self.shown.iter_mut()).filter(|e| e.path == dir) {
                e.size = bytes;
            }
            self.dir_sizes.insert(dir, bytes);
            sized = true;
        }
        if sized && self.order().0 == Sort::Size {
            self.refilter();
        }
        if let Some(found) = self.space_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.space_rx = None;
            self.space = found.into_iter().collect();
        }
        if let Some(list) = self.apps_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.apps_rx = None;
            self.apps = Some(list);
        }
        if let Some(went) = self.paste_job.as_ref().and_then(|j| j.rx.try_recv().ok()) {
            let job = self.paste_job.take().expect("just polled");
            self.finish_paste(ctx, job, went);
        }
        if self.paste_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Some(e) = open_failure() {
            self.say(e, false, ctx);
        }
        if self.rescan_apps && self.apps_rx.is_none() {
            self.rescan_apps = false;
            self.start_apps(ctx);
        }
        // Not while a delete runs: its own relist follows when it ends.
        if self.relist_trash && crate::trash::LISTABLE && self.trash_list_rx.is_none() && self.forever_rx.is_none() {
            self.relist_trash = false;
            self.start_trash_list(ctx);
        }
        if let Some(list) = self.trash_list_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.trash_list_rx = None;
            self.trash_items = Some(list);
        }
        if let Some(errors) = self.forever_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.forever_rx = None;
            match errors.first() {
                None => self.say("Deleted for good".into(), false, ctx),
                Some(e) => self.say(format!("Couldn't delete {} of them: {e}", errors.len()), false, ctx),
            }
            self.check_space(ctx);
            self.start_trash_list(ctx);
        }
        if let Some(done) = self.trash_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.trash_rx = None;
            self.finish_trash(done);
            self.check_space(ctx);
            self.relist_trash = true;
            if self.view == View::Apps {
                self.start_apps(ctx); // a Mac app may have gone to (or failed to go to) the Trash
            }
        }
        if let Some(c) = &mut self.clean {
            c.poll();
        }
        self.preview.poll(ctx);
        self.thumbs.poll(ctx);
        if let Some(p) = &mut self.props {
            if let Some(s) = p.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
                p.size = Some(s);
                p.rx = None;
            }
        }
    }

    fn recount(&mut self) {
        let Some(idx) = &self.index else { return };
        let now = time::now();
        for (i, c) in Cat::ALL.into_iter().enumerate() {
            let files = idx.files.iter().filter(|f| c.holds(f, &self.downloads, now));
            self.cat_stats[i] = files.fold((0, 0), |(n, b), f| (n + 1, b + f.size));
        }
    }

    /// Files were renamed, moved or copied: the index and Clean's lists need a fresh look.
    fn mark_changed(&mut self) {
        // Where the system reports changes, the index follows by itself (see `poll_live`).
        self.index_stale |= self.live.is_none();
        // Folder sizes may have changed too: count again (the current count is stopped).
        self.dir_sizes_stop.store(true, Ordering::Relaxed);
        self.dir_sizes_rx = None;
        self.dir_sizes.clear();
        if let Some(c) = &mut self.clean {
            c.stale = true;
        }
    }

    /// Builds Clean's lists from the index. A rebuild stops the old duplicate search and keeps
    /// what the person had open and ticked (for files that still exist).
    fn start_clean(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.index.as_ref().filter(|_| !self.index_old) else { return };
        let mut fresh = Clean::start(idx, &self.downloads, crate::clean::Limits::from(&self.prefs), ctx);
        if let Some(old) = self.clean.take() {
            old.stop();
            fresh.carry_over(old);
        }
        self.clean = Some(fresh);
    }

    // ---------- navigation ----------

    fn go(&mut self, view: View) {
        if view == self.view {
            self.reload();
            return;
        }
        self.back.push(std::mem::replace(&mut self.view, view.clone()));
        self.forward.clear();
        self.search.clear();
        self.search_all = false;
        self.load(view);
    }

    fn go_back(&mut self) {
        // Inside the Safe folder, Back first climbs out of its folders.
        if self.in_safe() && self.safe.up() {
            return;
        }
        if self.view == View::Map && self.map.as_mut().is_some_and(|m| m.up()) {
            return;
        }
        if let Some(v) = self.back.pop() {
            self.forward.push(std::mem::replace(&mut self.view, v.clone()));
            self.load(v);
        }
    }

    fn go_forward(&mut self) {
        if let Some(v) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.view, v.clone()));
            self.load(v);
        }
    }

    fn go_up(&mut self) {
        if let View::Folder(p) = &self.view {
            if let Some(parent) = p.parent() {
                let (parent, child) = (parent.to_path_buf(), p.clone());
                self.go(View::Folder(parent));
                self.selected.insert(child.clone());
                self.reveal = Some(child);
            }
        }
    }

    fn load(&mut self, view: View) {
        self.view = view;
        self.visit += 1;
        self.dir_sizes_stop.store(true, Ordering::Relaxed);
        self.dir_sizes_rx = None;
        self.dir_sizes.clear();
        self.view_scroll = (0.0, 0.0);
        // A search belongs to the place it was typed in (Back and Forward too).
        self.search.clear();
        self.search_all = false;
        self.search_sorted = false;
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
        self.reload();
    }

    /// Reads the current view again (after a change, or when the window comes back into focus).
    /// F5: look again, folder sizes included.
    fn refresh(&mut self) {
        self.relist_trash = true;
        self.rescan_apps = self.view == View::Apps;
        self.dir_sizes_stop.store(true, Ordering::Relaxed);
        self.dir_sizes_rx = None;
        self.dir_sizes.clear();
        self.reload();
    }

    fn reload(&mut self) {
        self.error = None;
        self.recheck_preview = true;
        self.items = match &self.view {
            View::Folder(p) => match fsops::list(p) {
                Ok(v) => v,
                Err(e) => {
                    self.error = Some(e);
                    Vec::new()
                }
            },
            View::Category(c) => match &self.index {
                Some(idx) => idx.files.iter().filter(|f| c.holds(f, &self.downloads, time::now())).map(rec_entry).collect(),
                None => Vec::new(),
            },
            View::Clean | View::Apps | View::Trash | View::Safe | View::Watch | View::Photos | View::Map => Vec::new(),
        };
        self.selected.retain(|p| p.exists());
        for e in self.items.iter_mut().filter(|e| e.is_dir) {
            e.size = self.dir_sizes.get(&e.path).copied().unwrap_or(0);
        }
        if self.dir_sizes_rx.is_none()
            && matches!(self.view, View::Folder(_))
            && self.items.iter().any(|e| e.is_dir && !self.dir_sizes.contains_key(&e.path))
        {
            self.count_dir_sizes();
        }
        self.refilter();
    }

    fn refilter(&mut self) {
        let q = crate::search::Query::parse(&self.search);
        let now = time::now();
        // Everywhere shows at most this many; with a sort picked, all matches are sorted first
        // so "biggest" really is the biggest.
        const SHOWN: usize = 5000;
        let everywhere = self.search_all && !q.is_empty();
        let source: Vec<Entry> = if everywhere {
            let limit = if self.search_sorted { usize::MAX } else { SHOWN };
            match &self.index {
                Some(idx) => {
                    // A few folders first: there are far fewer of them, and they're easily missed.
                    let folders = self.dir_names.find_in(&q, &idx.dirs, now, if self.search_sorted { usize::MAX } else { 50 });
                    let folders = folders.into_iter().filter_map(|i| idx.dirs.get(i));
                    let files = self.names.find_in(&q, &idx.files, now, limit).into_iter().filter_map(|i| idx.files.get(i));
                    folders.chain(files).map(rec_entry).collect()
                }
                None => Vec::new(),
            }
        } else {
            self.items
                .iter()
                .filter(|e| {
                    (self.show_hidden || !e.hidden)
                        && (q.is_empty() || q.matches(&e.name, e.size, e.modified, e.kind, now) && q.in_folder(&e.path))
                })
                .cloned()
                .collect()
        };
        self.shown = source;
        let (by, asc) = self.order();
        // Everywhere results come best match first until a sort is picked.
        if !everywhere || self.search_sorted {
            fsops::sort(&mut self.shown, by, asc);
        }
        if everywhere {
            self.shown.truncate(SHOWN);
        }
    }

    /// The sort in use. Categories keep their own, newest first by default: that's what people
    /// expect from "Images" or "Downloads", and the header and menu then say so honestly.
    fn order(&self) -> (Sort, bool) {
        if matches!(self.view, View::Category(_)) {
            self.cat_sort
        } else {
            (self.sort, self.ascending)
        }
    }

    fn set_order(&mut self, by: Sort, asc: bool) {
        if self.search_all {
            self.search_sorted = true;
        }
        if matches!(self.view, View::Category(_)) {
            self.cat_sort = (by, asc);
        } else {
            (self.sort, self.ascending) = (by, asc);
        }
        self.refilter();
    }

    fn picked(&self) -> Vec<PathBuf> {
        self.shown.iter().filter(|e| self.selected.contains(&e.path)).map(|e| e.path.clone()).collect()
    }

    /// The Safe folder is what's on screen (not an Everywhere search typed over it).
    fn in_safe(&self) -> bool {
        self.view == View::Safe && !(self.search_all && !self.search.trim().is_empty())
    }

    fn move_to_safe(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if !self.safe.add(ctx, paths) {
            self.say("Wait for the Safe folder to finish what it's doing".into(), false, ctx);
        } else if !self.safe.unlocked() {
            self.go(View::Safe); // to unlock it, or make it
        }
    }

    fn current_dir(&self) -> Option<&Path> {
        match &self.view {
            View::Folder(p) if !self.search_all => Some(p),
            _ => None,
        }
    }

    /// Plays a file here; the others of its kind in the list come after it.
    fn watch(&mut self, ctx: &egui::Context, path: &Path) {
        use crate::player::Clip;
        let kind = crate::kinds::of(path, false);
        let mut list: Vec<Clip> = self.shown.iter().filter(|e| !e.is_dir && e.kind == kind).map(|e| Clip::file(&e.path)).collect();
        let this = Clip::file(path);
        let at = list.iter().position(|c| *c == this).unwrap_or_else(|| {
            list = vec![this];
            0
        });
        self.cinema.resume = self.prefs.resume;
        self.cinema.play(ctx, list, at);
    }

    // ---------- file actions ----------

    fn act(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::Open(p) => {
                if p.is_dir() {
                    self.go(View::Folder(p));
                } else if self.prefs.player && matches!(crate::kinds::of(&p, false), Kind::Video | Kind::Audio) {
                    self.watch(ctx, &p);
                } else if self.prefs.photos && crate::photos::can_view(&p) {
                    // The folder's other pictures come before and after it.
                    let mut list: Vec<PathBuf> =
                        self.shown.iter().filter(|e| !e.is_dir && crate::photos::can_view(&e.path)).map(|e| e.path.clone()).collect();
                    let at = list.iter().position(|x| *x == p).unwrap_or_else(|| {
                        list = vec![p.clone()];
                        0
                    });
                    self.photos.open(list, at);
                } else {
                    open_path(&p);
                }
            }
            Action::Go(v) => {
                if v == View::Map && self.map.is_none() {
                    self.start_map(ctx, places::home());
                }
                if v == View::Clean && self.clean.is_none() {
                    self.start_clean(ctx);
                }
                if v == View::Trash {
                    self.relist_trash = true;
                }
                // Apps come and go between visits (installed, removed in a terminal).
                if v == View::Apps && self.apps.is_some() {
                    self.rescan_apps = true;
                }
                self.go(v);
            }
            Action::CopyPath => {
                let mut paths = self.picked();
                if paths.is_empty() {
                    paths.extend(self.current_dir().map(Path::to_path_buf));
                }
                if !paths.is_empty() {
                    let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                    ctx.copy_text(text.join("\n"));
                    self.say(if paths.len() == 1 { "Copied the path".into() } else { format!("Copied {} paths", paths.len()) }, false, ctx);
                }
            }
            Action::Drop(dir, paths, copy) => {
                // Dropping a folder onto itself, or files where they already are, does nothing.
                let paths: Vec<PathBuf> = paths.into_iter().filter(|p| *p != dir && (copy || p.parent() != Some(&dir))).collect();
                if !paths.is_empty() {
                    self.start_transfer(ctx, paths, dir, !copy);
                }
            }
            Action::Terminal => {
                let opened = self.current_dir().map(open_terminal);
                if let Some(Err(e)) = opened {
                    self.say(e, false, ctx);
                }
            }
            Action::Reveal(p) => {
                if let Some(parent) = p.parent() {
                    self.go(View::Folder(parent.to_path_buf()));
                    self.selected = HashSet::from([p.clone()]);
                    self.reveal = Some(p);
                }
            }
            Action::Copy | Action::Cut => {
                let paths = self.picked();
                if !paths.is_empty() {
                    let cut = matches!(a, Action::Cut);
                    self.say(
                        format!("{} {} — paste with Ctrl+V", if cut { "Cut" } else { "Copied" }, count(paths.len(), "item")),
                        false,
                        ctx,
                    );
                    // The paths go on the system clipboard too: other apps can paste them as text,
                    // and the window only reports Ctrl+V when the clipboard isn't empty.
                    let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                    ctx.copy_text(text.join("\n"));
                    self.clipboard = Some((paths, cut));
                }
            }
            Action::Paste if self.in_safe() => {
                let paths = self.clipboard.take().map(|(paths, _)| paths).unwrap_or_default();
                self.move_to_safe(ctx, paths.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect());
            }
            Action::Paste => self.paste(ctx),
            Action::Compress => {
                let paths = self.picked();
                if let Some(dir) = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf) {
                    self.start_job(ctx, Work::Zip, move |total, pr| match crate::archive::compress(&paths, &dir, total, pr) {
                        Ok(to) => Moved { done: vec![(paths[0].clone(), to)], ..Default::default() },
                        Err(e) => Moved { errors: vec![e], ..Default::default() },
                    });
                }
            }
            Action::Extract(path) => {
                if let Some(dir) = path.parent().map(Path::to_path_buf) {
                    self.start_job(ctx, Work::Unzip, move |total, pr| match crate::archive::extract(&path, &dir, total, pr) {
                        Ok(to) => Moved { done: vec![(path.clone(), to)], ..Default::default() },
                        Err(e) => Moved { errors: vec![e], ..Default::default() },
                    });
                }
            }
            Action::Tab(dir) => self.new_tab(View::Folder(dir)),
            Action::Do(cmd) => self.command(ctx, cmd),
            Action::ToSafe(paths) => self.move_to_safe(ctx, paths),
            Action::Trash if self.in_safe() => self.safe.ask_delete(),
            Action::SelectAll if self.in_safe() => self.safe.select_all(&self.search),
            Action::Trash => {
                let paths = self.picked();
                self.start_trash(ctx, paths);
            }
            Action::Rename(p) => {
                let name = file_name(&p);
                self.rename = Some((p, name, true));
                self.dialog_error = None;
            }
            Action::RenameMany => {
                // In the order they're shown: that's the order people expect numbers in.
                let picked: HashSet<PathBuf> = self.picked().into_iter().collect();
                let paths: Vec<PathBuf> = self.shown.iter().filter(|e| picked.contains(&e.path)).map(|e| e.path.clone()).collect();
                let base = self.current_dir().map(file_name).unwrap_or_else(|| "File".into());
                self.rename_together(paths, base);
            }
            Action::NewFolder => {
                if self.current_dir().is_some() {
                    self.new_folder = Some(("New folder".into(), true));
                    self.dialog_error = None;
                }
            }
            Action::Properties => {
                let paths = self.picked();
                let paths = if paths.is_empty() { self.current_dir().map(|d| vec![d.to_path_buf()]).unwrap_or_default() } else { paths };
                if !paths.is_empty() {
                    let (tx, rx) = channel();
                    let (list, ctx) = (paths.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let total = list.iter().map(|p| fsops::tree_size(p)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
                        let _ = tx.send(total);
                        ctx.request_repaint();
                    });
                    self.props = Some(Props { paths, size: None, rx: Some(rx) });
                }
            }
            Action::Undo => {
                self.undo(ctx);
                self.relist_trash = true;
            }
            Action::SelectAll => {
                self.selected = self.shown.iter().map(|e| e.path.clone()).collect();
            }
        }
    }

    fn paste(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.current_dir().map(Path::to_path_buf) else {
            self.say("Open a folder to paste into".into(), false, ctx);
            return;
        };
        let Some((paths, cut)) = self.clipboard.clone() else {
            return;
        };
        // Things renamed, moved or trashed since they were copied can't be pasted.
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect();
        if paths.is_empty() {
            self.clipboard = None;
            self.say("What you copied isn't there any more".into(), false, ctx);
            return;
        }
        // Cut and pasted where it already is: nothing to move.
        if cut && paths.iter().all(|p| p.parent() == Some(dir.as_path())) {
            self.clipboard = None;
            self.say("Already in this folder".into(), false, ctx);
            return;
        }
        self.start_transfer(ctx, paths, dir, cut);
    }

    /// Copies or moves `paths` into `dir` (paste and drag and drop), asking first when a name is taken.
    fn start_transfer(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, dir: PathBuf, cut: bool) {
        if self.paste_job.is_some() {
            self.say("Wait for the current copy to finish".into(), false, ctx);
            return;
        }
        let names = fsops::clashes(&paths, &dir);
        if names.is_empty() {
            self.transfer(ctx, paths, dir, cut, Clash::KeepBoth);
        } else {
            self.waiting = Some(Waiting { paths, dir, cut, names });
        }
    }

    fn transfer(&mut self, ctx: &egui::Context, mut paths: Vec<PathBuf>, dir: PathBuf, cut: bool, how: Clash) {
        if how == Clash::Skip {
            paths.retain(|p| fsops::clashes(std::slice::from_ref(p), &dir).is_empty());
            if paths.is_empty() {
                self.say("Nothing to do: they were all there already".into(), false, ctx);
                return;
            }
        }
        self.start_job(ctx, if cut { Work::Move } else { Work::Copy }, move |total, pr| {
            total.store(paths.iter().map(|p| fsops::tree_size(p).0).sum(), Ordering::Relaxed);
            let mut out = Moved::default();
            for p in &paths {
                let r = match how {
                    Clash::Replace => fsops::replace_into(p, &dir, cut, pr),
                    _ if cut => fsops::move_into(p, &dir, pr).map(|to| (to, None)),
                    _ => fsops::copy_into(p, &dir, pr).map(|to| (to, None)),
                };
                match r {
                    Ok((to, old)) => {
                        out.done.push((p.clone(), to));
                        out.old.extend(old);
                    }
                    Err(e) => out.errors.push(e),
                }
                if pr.stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            out
        });
    }

    /// Runs file work in the background, so big folders never freeze the window; its progress
    /// and a Stop button show in the status bar.
    fn start_job(&mut self, ctx: &egui::Context, work: Work, run: impl FnOnce(&AtomicU64, &fsops::Progress) -> Moved + Send + 'static) {
        if self.paste_job.is_some() {
            self.say("Wait for the current copy to finish".into(), false, ctx);
            return;
        }
        let progress = Arc::new(fsops::Progress::default());
        let total = Arc::new(AtomicU64::new(0));
        let (tx, rx) = channel();
        let (pr, tot, ctx2) = (progress.clone(), total.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(run(&tot, &pr));
            ctx2.request_repaint();
        });
        self.paste_job = Some(PasteJob { rx, progress, total, work });
        ctx.request_repaint();
    }

    fn finish_paste(&mut self, ctx: &egui::Context, job: PasteJob, went: Moved) {
        let Moved { done: pairs, errors, old } = went;
        let cut = job.work == Work::Move;
        self.mark_changed();
        self.check_space(ctx);
        self.reload();
        // A move onto its own folder "lands" where it was: nothing to undo for those.
        let pairs: Vec<(PathBuf, PathBuf)> = pairs.into_iter().filter(|(a, b)| a != b).collect();
        let done: Vec<PathBuf> = pairs.iter().map(|(_, to)| to.clone()).collect();
        if !old.is_empty() {
            self.relist_trash = true;
            self.undo.push(Undo::Replaced { pairs, cut, old });
        } else if !pairs.is_empty() {
            self.undo.push(if cut { Undo::Moved(pairs) } else { Undo::Copied(done.clone()) });
        }
        // Select what landed here (not what went into a subfolder, or while you were elsewhere).
        self.selected = done.iter().filter(|d| self.shown.iter().any(|e| &e.path == *d)).cloned().collect();
        // A cut that didn't finish (stopped, disk full) stays on the clipboard to try again.
        if let (true, Some((paths, true))) = (cut, &self.clipboard) {
            let left: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
            self.clipboard = if left.is_empty() { None } else { Some((left, true)) };
        }
        let (_, verb, fail) = job.work.words();
        // Links aren't kept in archives: say so rather than leave a silent hole.
        let left_out = match job.progress.skipped.load(Ordering::Relaxed) {
            n if n > 0 && matches!(job.work, Work::Zip | Work::Unzip) => format!("; {} left out", count(n as usize, "special item")),
            _ => String::new(),
        };
        let text = if job.progress.stop.load(Ordering::Relaxed) {
            format!("Stopped. {verb} {} before that", count(done.len(), "item"))
        } else {
            match errors.first() {
                None if matches!(job.work, Work::Zip | Work::Unzip) => {
                    format!("{verb} to “{}”{left_out}", done.first().map(|d| file_name(d)).unwrap_or_default())
                }
                None => format!("{verb} {}", count(done.len(), "item")),
                Some(e) if done.is_empty() && errors.len() == 1 => format!("Couldn't {fail}: {e}"),
                Some(e) => format!("{verb} {}; {} failed: {e}", count(done.len(), "item"), errors.len()),
            }
        };
        self.say(text, !done.is_empty(), ctx);
    }

    /// Opens "Rename N items".
    fn rename_together(&mut self, paths: Vec<PathBuf>, base: String) {
        if paths.len() < 2 {
            return;
        }
        self.rename_many = Some(RenameMany {
            dirs: paths.iter().map(|p| p.is_dir()).collect(),
            checked: None,
            paths,
            number: false,
            find: String::new(),
            with: String::new(),
            base,
            start: "1".into(),
            first: true,
        });
        self.dialog_error = None;
    }

    fn photo_ask(&mut self, ctx: &egui::Context, ask: Option<crate::photos::Ask>) {
        use crate::photos::Ask;
        match ask {
            Some(Ask::Say(text)) => self.say(text, false, ctx),
            // One batch at a time: the next waits its turn (see `ui`).
            Some(Ask::Trash(paths)) => self.trash_next.extend(paths),
            Some(Ask::Reveal(path)) => self.act(ctx, Action::Reveal(path)),
            Some(Ask::Saved(path)) => {
                self.mark_changed();
                self.say(format!("Saved “{}”", file_name(&path)), false, ctx);
            }
            Some(Ask::Rename(paths)) if paths.len() == 1 => self.act(ctx, Action::Rename(paths[0].clone())),
            Some(Ask::Rename(paths)) => self.rename_together(paths, "Photo".into()),
            None => {}
        }
    }

    /// Moves to the Trash in the background (Windows' Recycle Bin is slow), then offers Undo.
    pub fn start_trash(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.trash_rx.is_some() {
            self.say("Still moving things to the Trash; try again in a moment".into(), false, ctx);
            return;
        }
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let done: Vec<_> = paths
                .into_iter()
                .map(|p| {
                    let r = trash::trash(&p);
                    (p, r)
                })
                .collect();
            let _ = tx.send(done);
            ctx2.request_repaint();
        });
        self.trash_rx = Some(rx);
        self.say("Moving to the Trash…".into(), false, ctx);
    }

    fn finish_trash(&mut self, done: TrashDone) {
        let mut moved = Vec::new();
        let mut errors = Vec::new();
        for (p, r) in done {
            match r {
                Ok(t) => {
                    if let Some(idx) = &mut self.index {
                        idx.files.retain(|f| !f.path.starts_with(&p));
                        idx.dirs.retain(|d| !d.path.starts_with(&p));
                    }
                    if let Some(m) = &mut self.map {
                        m.forget(&p);
                    }
                    moved.push(t);
                }
                Err(e) => errors.push(format!("{}: {e}", file_name(&p))),
            }
        }
        if let Some(c) = &mut self.clean {
            let gone: Vec<&Path> = moved.iter().map(|t| t.from.as_path()).collect();
            c.forget(&gone);
        }
        self.rebuild_names();
        self.recount();
        self.reload();
        let n = moved.len();
        let undoable = moved.iter().any(Trashed::can_undo);
        let text = match errors.first() {
            None => format!("Moved {} to the Trash", count(n, "item")),
            Some(e) if n == 0 && errors.len() == 1 => format!("Couldn't move to the Trash: {e}"),
            Some(e) if n == 0 => format!("Couldn't move {} to the Trash ({e})", count(errors.len(), "item")),
            Some(e) => format!("Moved {} to the Trash; {} couldn't go ({e})", count(n, "item"), errors.len()),
        };
        // The Recycle Bin and Finder put things back themselves; Undo only takes back what it can.
        let moved: Vec<Trashed> = moved.into_iter().filter(Trashed::can_undo).collect();
        if !moved.is_empty() && !self.trash_is_undo {
            self.undo.push(Undo::Trash(moved));
        }
        self.trash_is_undo = false;
        self.toast = Some(Toast { text, undo: undoable && n > 0, until: f64::INFINITY });
    }

    fn undo(&mut self, ctx: &egui::Context) {
        let Some(last) = self.undo.pop() else {
            self.say("Nothing to undo".into(), false, ctx);
            return;
        };
        let (mut back, mut errors): (Vec<PathBuf>, Vec<String>) = (Vec::new(), Vec::new());
        match last {
            // Whatever couldn't come back stays on the Undo list, so once the problem is
            // fixed the next Ctrl+Z tries it again instead of undoing something older.
            Undo::Trash(batch) => {
                let mut left = Vec::new();
                for t in batch {
                    match t.restore() {
                        Ok(()) => back.push(t.from.clone()),
                        Err(e) => {
                            errors.push(e);
                            left.push(t);
                        }
                    }
                }
                if !left.is_empty() {
                    self.undo.push(Undo::Trash(left));
                }
            }
            Undo::Renamed(pairs) => {
                // Through rename_many: swaps work and nothing is ever overwritten.
                let now: Vec<PathBuf> = pairs.iter().map(|(_, to)| to.clone()).collect();
                let old: Vec<String> = pairs.iter().map(|(from, _)| file_name(from)).collect();
                match fsops::rename_many(&now, &old) {
                    Ok(v) => back = v,
                    Err(e) => {
                        errors.push(e);
                        self.undo.push(Undo::Renamed(pairs));
                    }
                }
            }
            Undo::Moved(pairs) => {
                let mut left = Vec::new();
                for (from, to) in pairs.into_iter().rev() {
                    if std::fs::symlink_metadata(&from).is_ok() {
                        errors.push(format!("something named “{}” is back in its old place", file_name(&from)));
                        left.push((from, to));
                    } else {
                        match std::fs::rename(&to, &from) {
                            Ok(()) => back.push(from),
                            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                                // Moving it back would mean copying everything: say how instead.
                                errors.push(format!("“{}” is on another drive now: cut and paste it back", file_name(&from)))
                            }
                            Err(e) => {
                                errors.push(format!("“{}”: {e}", file_name(&to)));
                                left.push((from, to));
                            }
                        }
                    }
                }
                if !left.is_empty() {
                    left.reverse();
                    self.undo.push(Undo::Moved(left));
                }
            }
            Undo::Replaced { pairs, cut, old } => {
                // The new ones make room first, then the old ones come back.
                for (from, to) in pairs.into_iter().rev() {
                    let r = if !cut {
                        trash::trash(&to).map(|_| ())
                    } else if std::fs::symlink_metadata(&from).is_ok() {
                        Err(format!("something named “{}” is back in its old place", file_name(&from)))
                    } else {
                        std::fs::rename(&to, &from).map_err(|e| format!("“{}”: {e}", file_name(&to)))
                    };
                    match r {
                        Ok(()) if cut => back.push(from),
                        Ok(()) => {}
                        Err(e) => errors.push(e),
                    }
                }
                let mut left = Vec::new();
                for t in old {
                    match t.restore() {
                        Ok(()) => back.push(t.from.clone()),
                        Err(e) => {
                            errors.push(e);
                            left.push(t);
                        }
                    }
                }
                if !left.is_empty() {
                    self.undo.push(Undo::Trash(left));
                }
            }
            Undo::Copied(copies) => {
                if self.trash_rx.is_some() {
                    self.undo.push(Undo::Copied(copies));
                    self.say("Still moving things to the Trash; try again in a moment".into(), false, ctx);
                    return;
                }
                let n = copies.len();
                // Taking back a paste isn't itself something to undo.
                self.trash_is_undo = true;
                self.start_trash(ctx, copies);
                self.say(format!("Moving the {} pasted to the Trash", count(n, "item")), false, ctx);
                return;
            }
            Undo::Created(dir) => match std::fs::remove_dir(&dir) {
                Ok(()) => back.push(dir),
                Err(_) => errors.push(format!("“{}” isn't empty any more", file_name(&dir))),
            },
        }
        self.index_stale |= self.live.is_none();
        self.reload();
        self.selected = back.iter().cloned().collect();
        let text = match errors.first() {
            None => format!("Put back {}", count(back.len(), "item")),
            Some(e) if back.is_empty() => format!("Couldn't put it back: {e}"),
            Some(e) => format!("Put back {}; {} couldn't come back ({e})", count(back.len(), "item"), errors.len()),
        };
        self.say(text, false, ctx);
        if let Some(c) = &mut self.clean {
            c.stale = true;
        }
    }

    /// What the player saw to its end goes on the Watched list.
    fn note_seen(&mut self) {
        self.watch.trade(&mut self.cinema);
    }

    fn say(&mut self, text: String, undo: bool, ctx: &egui::Context) {
        let until = ctx.input(|i| i.time) + 4.0;
        self.toast = Some(Toast { text, undo, until });
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(4.1));
    }

    // ---------- tabs and commands ----------

    fn new_tab(&mut self, view: View) {
        self.leave_tab();
        self.tab += 1;
        self.tabs
            .insert(self.tab, Tab { view: view.clone(), back: Vec::new(), forward: Vec::new(), search: String::new(), search_all: false });
        self.back.clear();
        self.forward.clear();
        self.load(view);
    }

    /// Puts what's on screen back in its tab.
    fn leave_tab(&mut self) {
        self.tabs[self.tab] = Tab {
            view: self.view.clone(),
            back: std::mem::take(&mut self.back),
            forward: std::mem::take(&mut self.forward),
            search: std::mem::take(&mut self.search),
            search_all: self.search_all,
        };
    }

    /// Shows tab `at` (its place in `tabs` is up to date).
    fn enter_tab(&mut self, at: usize) {
        self.tab = at;
        let t = &mut self.tabs[at];
        self.back = std::mem::take(&mut t.back);
        self.forward = std::mem::take(&mut t.forward);
        let (view, search, all) = (t.view.clone(), std::mem::take(&mut t.search), t.search_all);
        self.load(view);
        if !search.is_empty() {
            (self.search, self.search_all) = (search, all);
            self.refilter();
        }
    }

    fn show_tab(&mut self, at: usize) {
        if at != self.tab && at < self.tabs.len() {
            self.leave_tab();
            self.enter_tab(at);
        }
    }

    fn close_tab(&mut self, ctx: &egui::Context, at: usize) {
        if self.tabs.len() == 1 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        self.tabs.remove(at);
        if at == self.tab {
            self.enter_tab(at.min(self.tabs.len() - 1));
        } else if at < self.tab {
            self.tab -= 1;
        }
    }

    /// The row of tabs, once there's more than one.
    fn tab_bar(&mut self, ui: &mut egui::Ui, p: &Pal) {
        if self.tabs.len() < 2 {
            return;
        }
        let ctx = ui.ctx().clone();
        let (mut show, mut close, mut add) = (None, None, false);
        egui::Panel::top("tabs").frame(Frame::new().fill(p.panel).inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 0 })).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let w = ((ui.available_width() - 36.0) / self.tabs.len() as f32 - 4.0).clamp(40.0, 210.0);
                    for i in 0..self.tabs.len() {
                        let on = i == self.tab;
                        let title = view_title(if on { &self.view } else { &self.tabs[i].view });
                        let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
                        let round = CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
                        if on || resp.hovered() {
                            ui.painter().rect_filled(r, round, if on { p.bg } else { p.hover });
                        }
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            title.clone(),
                            FontId::proportional(13.0),
                            if on { p.text } else { p.muted },
                        );
                        job.wrap = egui::text::TextWrapping::truncate_at_width((w - 38.0).max(0.0));
                        let g = ui.painter().layout_job(job);
                        ui.painter().galley(r.left_center() + vec2(12.0, -g.size().y / 2.0), g, p.text);
                        let x = Rect::from_center_size(r.right_center() - vec2(15.0, 0.0), vec2(20.0, 20.0));
                        let cross = ui.interact(x, ui.scope_id().with(("close-tab", i)), Sense::click());
                        if cross.hovered() {
                            ui.painter().rect_filled(x, CornerRadius::same(5), p.line);
                        }
                        ui.painter().text(x.center(), Align2::CENTER_CENTER, "×", FontId::proportional(15.0), p.muted);
                        if cross.on_hover_text("Close (Ctrl+W)").clicked() || resp.middle_clicked() {
                            close = Some(i);
                        } else if resp.on_hover_text(title).clicked() {
                            show = Some(i);
                        }
                    }
                    add = ui.add(Button::new(RichText::new("+").size(16.0)).frame(false)).on_hover_text("New tab (Ctrl+T)").clicked();
                });
            },
        );
        if let Some(i) = close {
            self.close_tab(&ctx, i);
        } else if let Some(i) = show {
            self.show_tab(i);
        } else if add {
            self.command(&ctx, Cmd::NewTab);
        }
    }

    fn command(&mut self, ctx: &egui::Context, cmd: Cmd) {
        match cmd {
            Cmd::NewTab => {
                let here = if let View::Folder(f) = &self.view { f.clone() } else { places::home() };
                self.new_tab(View::Folder(here));
            }
            Cmd::CloseTab => self.close_tab(ctx, self.tab),
            Cmd::NewWindow => {
                let here = if let View::Folder(f) = &self.view { f.clone() } else { places::home() };
                open_window(&here);
            }
            Cmd::Grid => self.grid = true,
            Cmd::List => self.grid = false,
            Cmd::Hidden => {
                self.show_hidden = !self.show_hidden;
                self.refilter();
            }
            Cmd::Details => self.show_info = !self.show_info,
            Cmd::Sidebar => self.show_side = !self.show_side,
            Cmd::Refresh => self.refresh(),
            Cmd::Search => self.focus_search = true,
            Cmd::Settings(tab) => (self.settings_open, self.settings_tab) = (true, tab),
            Cmd::About => self.about = true,
            Cmd::Activity => self.activity = Some(crate::mcp::history()),
        }
    }

    /// Everything the command box offers for what's typed: (name, shortcut or place, what it does).
    fn commands(&self, typed: &str) -> Vec<(String, String, Action)> {
        let mut all: Vec<(String, &str, Action)> = Vec::new();
        let mut add = |name: &str, keys: &'static str, a: Action| all.push((name.to_string(), keys, a));
        let here = self.current_dir().is_some();
        let picked = self.picked();
        if !picked.is_empty() {
            add("Copy", "Ctrl+C", Action::Copy);
            add("Cut", "Ctrl+X", Action::Cut);
            if let [one] = picked.as_slice() {
                add("Rename", "F2", Action::Rename(one.clone()));
                if crate::archive::can_extract(one) {
                    add("Extract here", "", Action::Extract(one.clone()));
                }
            } else {
                add("Rename together", "F2", Action::RenameMany);
            }
            add("Compress to zip", "", Action::Compress);
            add("Move to Trash", "Delete", Action::Trash);
        }
        if here {
            add("New folder", "Ctrl+Shift+N", Action::NewFolder);
            if self.clipboard.is_some() {
                add("Paste", "Ctrl+V", Action::Paste);
            }
            add("Open terminal here", "", Action::Terminal);
            add("Copy path", "Ctrl+Shift+C", Action::CopyPath);
        }
        if !self.undo.is_empty() {
            add("Undo", "Ctrl+Z", Action::Undo);
        }
        add("Clean: free up space", "", Action::Go(View::Clean));
        add("What's taking up space", "", Action::Go(View::Map));
        add("New tab", "Ctrl+T", Action::Do(Cmd::NewTab));
        add("Close tab", "Ctrl+W", Action::Do(Cmd::CloseTab));
        add("New window", "Ctrl+N", Action::Do(Cmd::NewWindow));
        add("Search files", "Ctrl+F", Action::Do(Cmd::Search));
        add("Grid view", "Ctrl+1", Action::Do(Cmd::Grid));
        add("List view", "Ctrl+2", Action::Do(Cmd::List));
        add(if self.show_hidden { "Hide hidden files" } else { "Show hidden files" }, "Ctrl+H", Action::Do(Cmd::Hidden));
        add("Preview and details", "Ctrl+I", Action::Do(Cmd::Details));
        add("Sidebar", "F9", Action::Do(Cmd::Sidebar));
        add("Refresh", "F5", Action::Do(Cmd::Refresh));
        add("Settings", "Ctrl+,", Action::Do(Cmd::Settings(0)));
        add("Theme: light, dark or system", "", Action::Do(Cmd::Settings(1)));
        add("AI access", "", Action::Do(Cmd::Settings(4)));
        add("What AI apps changed", "", Action::Do(Cmd::Activity));
        add("About Tidyfold", "F1", Action::Do(Cmd::About));
        add("Go to Home", "", Action::Go(View::Folder(places::home())));
        for std in Std::ALL {
            add(&format!("Go to {}", std.label()), "", Action::Go(View::Folder(std.path())));
        }
        for c in Cat::ALL {
            add(&format!("Show {}", c.label().to_lowercase()), "", Action::Go(View::Category(c)));
        }
        add("Apps", "", Action::Go(View::Apps));
        add("Safe folder", "", Action::Go(View::Safe));
        if crate::trash::LISTABLE {
            add("Open the Trash", "", Action::Go(View::Trash));
        }
        let lower = typed.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let mut out: Vec<(String, String, Action)> = all
            .into_iter()
            .filter(|(name, ..)| words.iter().all(|w| name.to_lowercase().contains(w)))
            .map(|(name, keys, a)| (name, keys.to_string(), a))
            .collect();
        // Then folders anywhere, by name.
        if let Some(idx) = self.index.as_ref().filter(|_| !words.is_empty()) {
            let q = crate::search::Query::parse(typed);
            for i in self.dir_names.find_in(&q, &idx.dirs, time::now(), 8) {
                if let Some(d) = idx.dirs.get(i) {
                    let at = d.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    out.push((file_name(&d.path), at, Action::Go(View::Folder(d.path.clone()))));
                }
            }
        }
        out
    }

    fn palette_dialog(&mut self, ctx: &egui::Context, p: &Pal, enter: bool, esc: bool) -> Option<Action> {
        let mut pal = self.palette.take()?;
        let mut list = self.commands(&pal.text);
        let most = 10;
        let (down, up) = ctx.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp)));
        let len = list.len();
        if len > 0 {
            pal.at = match (down, up) {
                (true, _) => (pal.at + 1) % len,
                (_, true) => (pal.at + len - 1) % len,
                _ => pal.at.min(len - 1),
            };
        }
        let mut clicked = None;
        modal(ctx, "palette", |ui| {
            ui.set_width(480.0);
            let edit =
                ui.add(TextEdit::singleline(&mut pal.text).desired_width(f32::INFINITY).hint_text("Type a command or a folder's name"));
            // The box keeps the keyboard: arrows and Enter are for the list below it.
            if std::mem::take(&mut pal.fresh) || !edit.has_focus() {
                edit.request_focus();
            }
            if edit.changed() {
                pal.at = 0;
            }
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.set_min_height(most as f32 * 30.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if list.is_empty() {
                    ui.label(RichText::new("Nothing by that name").color(p.muted));
                }
                let first = (pal.at + 1).saturating_sub(most);
                for (i, (name, hint, _)) in list.iter().enumerate().skip(first).take(most) {
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    if i == pal.at || resp.hovered() {
                        ui.painter().rect_filled(r, CornerRadius::same(7), if i == pal.at { p.accent_soft } else { p.hover });
                    }
                    let line = |text: &str, size: f32, color: Color32, width: f32| {
                        let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), FontId::proportional(size), color);
                        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
                        ui.painter().layout_job(job)
                    };
                    let g = line(name, 13.5, p.text, r.width() * 0.55);
                    ui.painter().galley(r.left_center() + vec2(10.0, -g.size().y / 2.0), g, p.text);
                    let g = line(hint, 11.5, p.muted, r.width() * 0.4);
                    ui.painter().galley(r.right_center() - vec2(10.0 + g.size().x, g.size().y / 2.0), g, p.muted);
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
        if let Some(i) = clicked.or((enter && len > 0).then_some(pal.at)) {
            return Some(list.swap_remove(i).2);
        }
        if !esc {
            self.palette = Some(pal);
        }
        None
    }

    /// "Already there": replace, keep both, or skip.
    fn clash_dialog(&mut self, ctx: &egui::Context, p: &Pal, esc: bool) {
        let Some(w) = &self.waiting else { return };
        let (mut how, mut cancel) = (None, esc);
        modal(ctx, "clash", |ui| {
            ui.set_width(430.0);
            let title = match w.names.as_slice() {
                [one] => format!("“{one}” is already in “{}”", place_name(&w.dir)),
                many => format!("{} are already in “{}”", count(many.len(), "item"), place_name(&w.dir)),
            };
            ui.add(egui::Label::new(RichText::new(title).size(16.0).strong()).wrap());
            ui.add_space(6.0);
            if w.names.len() > 1 {
                let mut some = w.names.iter().take(4).map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ");
                if w.names.len() > 4 {
                    some += &format!(" and {} more", w.names.len() - 4);
                }
                ui.add(egui::Label::new(RichText::new(some).color(p.muted)).wrap());
                ui.add_space(4.0);
            }
            ui.add(
                egui::Label::new(RichText::new("If you replace, the old one goes to the Trash and Undo brings it back.").color(p.muted))
                    .wrap(),
            );
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let size = vec2(88.0, 30.0);
                let both = Button::new(RichText::new("Keep both").color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(size);
                if ui.add(both).clicked() {
                    how = Some(Clash::KeepBoth);
                }
                if ui.add(Button::new("Replace").min_size(size)).clicked() {
                    how = Some(Clash::Replace);
                }
                if ui.add(Button::new("Skip").min_size(size)).on_hover_text("Leave the ones already there, and bring the rest").clicked() {
                    how = Some(Clash::Skip);
                }
                cancel |= ui.add(Button::new("Cancel").min_size(size)).clicked();
            });
        });
        if let Some(how) = how {
            if let Some(w) = self.waiting.take() {
                self.transfer(ctx, w.paths, w.dir, w.cut, how);
            }
        } else if cancel {
            self.waiting = None;
        }
    }

    /// What AI apps changed, each with Undo.
    fn activity_dialog(&mut self, ctx: &egui::Context, p: &Pal, esc: bool) {
        let Some(list) = &self.activity else { return };
        let (mut close, mut undo) = (esc, None);
        modal(ctx, "activity", |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new("What AI apps changed").size(17.0).strong());
            ui.add_space(8.0);
            if list.is_empty() {
                ui.label(
                    RichText::new("Nothing yet. Every change an AI app makes is listed here, and you can take it back.").color(p.muted),
                );
            }
            egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                for (i, d) in list.iter().take(200).enumerate() {
                    row(ui, p, i == 0, &d.what, &format!("{} · {}", d.who, time::ago(d.at, time::now())), |ui| {
                        if d.undone {
                            ui.label(RichText::new("Undone").color(p.muted));
                        } else if ui.button("Undo").clicked() {
                            undo = Some(d.clone());
                        }
                    });
                }
            });
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close |= ui.add(Button::new("Close").min_size(vec2(90.0, 30.0))).clicked();
            });
        });
        if let Some(d) = undo {
            match crate::mcp::undo(&d) {
                Ok(n) => self.say(format!("Put back {}", count(n, "item")), false, ctx),
                Err(e) => self.say(e, false, ctx),
            }
            self.activity = Some(crate::mcp::history());
            self.relist_trash = true;
            self.mark_changed();
            self.reload();
        }
        if close {
            self.activity = None;
        }
    }

    fn map_view(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let mut trash = None;
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 16, right: 16, top: 6, bottom: 0 })).show(
            ui,
            |ui| {
                let mut roots = vec![places::home(), places::root()];
                roots.extend(self.drives.iter().map(|(_, d)| d.clone()));
                let mut pick = None;
                ui.horizontal_wrapped(|ui| {
                    for r in &roots {
                        let on = self.map.as_ref().is_some_and(|m| m.root() == r);
                        if ui.add(Button::selectable(on, place_name(r))).clicked() {
                            pick = Some(r.clone());
                        }
                    }
                });
                ui.add_space(4.0);
                if let Some(r) = pick {
                    self.start_map(&ctx, r);
                }
                let busy = self.trash_rx.is_some();
                match self.map.as_mut().and_then(|m| m.ui(ui, p, busy)) {
                    Some(crate::spacemap::Ask::Reveal(path)) if path.is_dir() => actions.push(Action::Go(View::Folder(path))),
                    Some(crate::spacemap::Ask::Reveal(path)) => actions.push(Action::Reveal(path)),
                    Some(crate::spacemap::Ask::Trash(path)) => trash = Some(path),
                    None => {}
                }
            },
        );
        if let Some(path) = trash {
            self.start_trash(&ctx, vec![path]);
        }
    }

    // ---------- keyboard ----------

    fn keys(&mut self, ctx: &egui::Context) -> Vec<Action> {
        let mut out = Vec::new();
        let mut refilter = false;
        let typing = ctx.memory(|m| m.focused().is_some());
        let dialog = self.rename.is_some()
            || self.rename_many.is_some()
            || self.new_folder.is_some()
            || self.props.is_some()
            || self.waiting.is_some()
            || self.palette.is_some()
            || self.activity.is_some()
            || self.uninstall.is_some()
            || self.forever.is_some()
            || (self.in_safe() && self.safe.dialog())
            || (self.view == View::Watch && self.watch.dialog())
            || self.settings_open
            || self.hood_open
            || self.about;
        if matches!(self.view, View::Watch | View::Photos)
            && self.search.is_empty()
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && !(self.settings_open || self.about || self.hood_open)
            && !dialog
            && (if self.view == View::Watch { self.watch.back(ctx) } else { self.photos.back() })
        {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
            return out;
        }
        if self.quick {
            ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, Key::Escape) || i.consume_key(egui::Modifiers::NONE, Key::Space) {
                    self.quick = false;
                }
                let step = if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) || i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)
                {
                    1
                } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) || i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                    -1
                } else {
                    0
                };
                if step != 0 {
                    self.step_selection(step);
                }
            });
            return out;
        }
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::COMMAND, Key::I) {
                self.show_info = !self.show_info;
            }
            if i.consume_key(egui::Modifiers::NONE, Key::F9) || i.consume_key(egui::Modifiers::COMMAND, Key::B) {
                self.show_side = !self.show_side;
            }
            if i.consume_key(egui::Modifiers::NONE, Key::F1) {
                self.about = !self.about;
            }
            if i.consume_key(egui::Modifiers::COMMAND, Key::Comma) {
                self.settings_open = true;
            }
            if i.consume_key(egui::Modifiers::COMMAND, Key::F) {
                self.focus_search = true;
            }
            if !dialog {
                let (ctrl, shift) = (egui::Modifiers::COMMAND, egui::Modifiers::SHIFT);
                if i.consume_key(ctrl, Key::K) || i.consume_key(ctrl | shift, Key::P) {
                    self.palette = Some(Palette { text: String::new(), at: 0, fresh: true });
                }
                if i.consume_key(ctrl, Key::T) {
                    out.push(Action::Do(Cmd::NewTab));
                }
                if i.consume_key(ctrl, Key::W) {
                    out.push(Action::Do(Cmd::CloseTab));
                }
                // The Mac keeps ⌘Tab for itself: Ctrl+Tab switches tabs everywhere.
                let n = self.tabs.len();
                let to = if i.consume_key(egui::Modifiers::CTRL | shift, Key::Tab) {
                    (self.tab + n - 1) % n
                } else if i.consume_key(egui::Modifiers::CTRL, Key::Tab) {
                    (self.tab + 1) % n
                } else {
                    self.tab
                };
                self.show_tab(to);
            }
            if i.consume_key(egui::Modifiers::COMMAND, Key::L) {
                if let View::Folder(p) = &self.view {
                    self.location = Some(p.display().to_string());
                    self.location_fresh = true;
                }
            }
            if typing || dialog {
                return;
            }
            // Typing letters jumps to the first file whose name starts with them (like Finder).
            let typed: String =
                i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.as_str()) } else { None }).collect();
            if !typed.is_empty() && !i.modifiers.command && self.view != View::Clean {
                let fresh = i.time - self.jump.1 > 1.0;
                if fresh {
                    self.jump.0.clear();
                }
                // A space only counts in the middle of a name; on its own it's Quick Look.
                if !(self.jump.0.is_empty() && typed.trim().is_empty()) {
                    self.jump.0.push_str(&typed.to_lowercase());
                    self.jump.1 = i.time;
                    let want = self.jump.0.clone();
                    if let Some(at) = self.shown.iter().position(|e| e.name.to_lowercase().starts_with(&want)) {
                        let path = self.shown[at].path.clone();
                        self.selected = HashSet::from([path.clone()]);
                        self.anchor = Some(at);
                        self.cursor = None;
                        self.reveal = Some(path);
                    }
                }
            }
            // Alt+arrows move between folders. Checked before the plain arrows, which would take
            // them too (a plain-key shortcut ignores extra Alt and Shift).
            if i.consume_key(egui::Modifiers::ALT, Key::ArrowLeft) {
                self.go_back();
            }
            if i.consume_key(egui::Modifiers::ALT, Key::ArrowRight) {
                self.go_forward();
            }
            if i.consume_key(egui::Modifiers::ALT, Key::ArrowUp) {
                self.go_up();
            }
            // The Mac's Delete key is Backspace: ⌘⌫ moves to the Trash, as in Finder.
            if cfg!(target_os = "macos") && i.consume_key(egui::Modifiers::COMMAND, Key::Backspace) {
                out.push(Action::Trash);
            }
            if i.consume_key(egui::Modifiers::NONE, Key::Backspace) {
                self.go_back();
            }
            // Shift+arrows grow the selection. Checked before the plain arrows,
            // which would take Shift+arrow too.
            if i.consume_key(egui::Modifiers::SHIFT, Key::ArrowDown) {
                self.extend_selection(1);
            }
            if i.consume_key(egui::Modifiers::SHIFT, Key::ArrowUp) {
                self.extend_selection(-1);
            }
            // Up and down move the preview through the list, in every view.
            if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                self.step_selection(1);
            }
            if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                self.step_selection(-1);
            }
            // Home and End jump to the ends.
            if i.consume_key(egui::Modifiers::NONE, Key::Home) {
                self.select_at(0);
            }
            if i.consume_key(egui::Modifiers::NONE, Key::End) {
                self.select_at(self.shown.len().wrapping_sub(1));
            }
            let cmd = egui::Modifiers::COMMAND;
            if !i.modifiers.shift && i.consume_key(cmd, Key::N) {
                let here = match &self.view {
                    View::Folder(f) => f.clone(),
                    _ => places::home(),
                };
                open_window(&here);
            }
            if i.consume_key(cmd, Key::Num1) {
                self.grid = true;
            }
            if i.consume_key(cmd, Key::Num2) {
                self.grid = false;
            }
            if i.consume_key(cmd | egui::Modifiers::SHIFT, Key::C) {
                out.push(Action::CopyPath);
            }
            // The window turns Ctrl+C/X/V into clipboard events rather than key presses (Paste
            // only when the system clipboard holds something, which Copy and Cut make sure of).
            for e in &i.events {
                match e {
                    egui::Event::Copy => out.push(Action::Copy),
                    egui::Event::Cut => out.push(Action::Cut),
                    egui::Event::Paste(_) | egui::Event::PasteImage(_) => out.push(Action::Paste),
                    _ => {}
                }
            }
            if i.consume_key(cmd, Key::C) {
                out.push(Action::Copy);
            }
            if i.consume_key(cmd, Key::X) {
                out.push(Action::Cut);
            }
            if i.consume_key(cmd, Key::V) {
                out.push(Action::Paste);
            }
            if i.consume_key(cmd, Key::Z) {
                out.push(Action::Undo);
            }
            if i.consume_key(cmd, Key::A) {
                out.push(Action::SelectAll);
            }
            if i.consume_key(cmd, Key::H) {
                self.show_hidden = !self.show_hidden;
                self.refilter();
            }
            if i.consume_key(cmd | egui::Modifiers::SHIFT, Key::N) {
                out.push(Action::NewFolder);
            }
            if i.consume_key(egui::Modifiers::NONE, Key::Delete) {
                out.push(Action::Trash);
            }
            if i.consume_key(egui::Modifiers::NONE, Key::F2) {
                match self.picked().as_slice() {
                    [one] => out.push(Action::Rename(one.clone())),
                    [] => {}
                    _ => out.push(Action::RenameMany),
                }
            }
            if i.consume_key(egui::Modifiers::ALT, Key::Enter) {
                out.push(Action::Properties);
            }
            if i.consume_key(egui::Modifiers::NONE, Key::Enter) {
                if self.in_safe() {
                    self.safe.open_picked();
                }
                if let [one] = self.picked().as_slice() {
                    out.push(Action::Open(one.clone()));
                }
            }
            if i.consume_key(egui::Modifiers::NONE, Key::F5) {
                self.refresh();
            }
            let one =
                if self.view == View::Clean { self.clean.as_ref().is_some_and(|c| c.focus.is_some()) } else { self.picked().len() == 1 };
            // A space typed in the middle of a name jump is part of the name, not Quick Look.
            let jumping = self.jump.1 == i.time && self.jump.0.ends_with(' ');
            if i.consume_key(egui::Modifiers::NONE, Key::Space) && one && !jumping {
                self.quick = true;
            }
            // Escape clears a search first (egui has already let go of the box by now), then
            // the selection.
            if i.consume_key(egui::Modifiers::NONE, Key::Escape) {
                if self.search.is_empty() {
                    self.selected.clear();
                } else {
                    self.search.clear();
                    self.search_all = false;
                    self.search_sorted = false;
                    refilter = true;
                }
            }
        });
        if refilter {
            self.refilter();
        }
        out
    }

    // ---------- drawing ----------

    fn sidebar(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        let (least, _, most) = crate::settings::SIDE;
        // The window's first frames can be tiny, and egui would remember the sidebar squeezed into
        // them: forget its width until the window has its real size.
        if self.frame < 10 && ui.available_width() < 600.0 {
            self.side_reset += 1;
        }
        let mut open = self.show_side;
        // Dragging the edge past the narrowest width closes it; dragging back out opens it.
        let shown = egui::Panel::left(("sidebar", self.side_reset))
            .resizable(true)
            .show_separator_line(false)
            .default_size(self.side_width as f32)
            .size_range(least as f32..=most as f32)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin { left: 12, right: 10, top: 14, bottom: 10 }))
            .show_collapsible(ui, &mut open, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                    icons::paint(ui.painter(), r, Kind::Folder, "", p);
                    if ui.available_width() > 116.0 {
                        ui.label(RichText::new(crate::APP_NAME).size(17.0).strong());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if tool(ui, p, Glyph::Sliders, true, "Settings (Ctrl+,)") {
                            self.settings_open = true;
                        }
                    });
                });
                ui.add_space(12.0);

                // Clean, first and prominent: it's what most people come for.
                let clean_sel = self.view == View::Clean;
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
                let fill = if clean_sel {
                    p.accent_soft
                } else if resp.hovered() {
                    p.hover
                } else {
                    p.card
                };
                ui.painter().rect(
                    rect,
                    CornerRadius::same(10),
                    fill,
                    Stroke::new(1.0, if clean_sel { p.accent } else { p.line }),
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(rect.left_center() + vec2(14.0, -8.0), Align2::LEFT_CENTER, "Clean", FontId::proportional(15.0), p.text);
                let sub = match (&self.index, &self.clean) {
                    (None, _) => "Looking at your files…".to_string(),
                    (Some(_), Some(c)) if c.ready() => match c.reclaimable() {
                        0 if c.is_empty() => "Nothing to clean".into(),
                        0 => "A little clutter".into(),
                        b => format!("Up to {} to free", time::size(b)),
                    },
                    (Some(_), _) => "Free up space".into(),
                };
                let mut job = egui::text::LayoutJob::simple_singleline(sub, FontId::proportional(11.5), p.muted);
                job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 50.0).max(0.0));
                let sub = ui.painter().layout_job(job);
                ui.painter().galley(rect.left_center() + vec2(14.0, 10.0 - sub.size().y / 2.0), sub, p.muted);
                sparkle(ui.painter(), rect.right_center() - vec2(22.0, 0.0), p.accent);
                if resp.clicked() {
                    actions.push(Action::Go(View::Clean));
                }
                // Photos and Watch, when switched on: buttons right here, not lost in the lists.
                let tiles: Vec<(View, &str, Kind)> = [
                    self.prefs.photos.then_some((View::Photos, "Photos", Kind::Image)),
                    self.prefs.player.then_some((View::Watch, "Movies", Kind::Video)),
                ]
                .into_iter()
                .flatten()
                .collect();
                if !tiles.is_empty() {
                    let across = if ui.available_width() < 170.0 { 1 } else { tiles.len() };
                    let w = (ui.available_width() - 6.0 * (across - 1) as f32) / across as f32;
                    for row in tiles.chunks(across) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (view, name, kind) in row {
                                if side_tile(ui, p, w, self.view == *view, theme::kind_color(*kind), name) {
                                    actions.push(Action::Go(view.clone()));
                                }
                            }
                        });
                    }
                }
                ui.add_space(8.0);
                let mut folded = self.folded;

                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    if !self.favorites.is_empty() && section(ui, p, "FAVORITES", &mut folded, 0) {
                        let mut unpin = None;
                        for fav in self.favorites.clone() {
                            let sel = self.view == View::Folder(fav.clone()) && !self.search_all;
                            let name = file_name(&fav);
                            let missing = !fav.is_dir();
                            let resp = side_row(
                                ui,
                                p,
                                sel,
                                Mark::Folder,
                                if missing { p.muted } else { p.accent },
                                &name,
                                if missing { "gone" } else { "" },
                            )
                            .on_hover_text(format!("{}\nRight-click to remove", fav.display()));
                            if resp.clicked() && !missing {
                                actions.push(Action::Go(View::Folder(fav.clone())));
                            }
                            if !missing {
                                drop_target(ui, &resp, resp.rect, &fav, p, actions);
                            }
                            resp.context_menu(|ui| {
                                if !missing && ui.button("Open in new window").clicked() {
                                    open_window(&fav);
                                    ui.close();
                                }
                                if ui.button("Remove from sidebar").clicked() {
                                    unpin = Some(fav.clone());
                                    ui.close();
                                }
                            });
                        }
                        if let Some(f) = unpin {
                            self.favorites.retain(|x| *x != f);
                        }
                    }
                    let places_open = section(ui, p, "PLACES", &mut folded, 1);
                    let home = places::home();
                    let mut place = |ui: &mut egui::Ui, label: &str, path: PathBuf, mark: Mark, color: Color32, drive_space: bool| {
                        let sel = self.view == View::Folder(path.clone()) && !self.search_all;
                        let space = drive_space.then(|| self.space.get(&path).copied()).flatten();
                        let right = space.map(|(_, free)| format!("{} free", time::size(free))).unwrap_or_default();
                        let resp = side_row(ui, p, sel, mark, color, label, &right);
                        if let Some((total, free)) = space {
                            usage_line(ui, p, resp.rect, total, free);
                        }
                        drop_target(ui, &resp, resp.rect, &path, p, actions);
                        if resp.clicked() {
                            actions.push(Action::Go(View::Folder(path)));
                        }
                    };
                    if places_open {
                        place(ui, "Home", home.clone(), Mark::Home, p.folder, false);
                        for s in Std::ALL {
                            let path = s.path();
                            if path.is_dir() {
                                place(ui, s.label(), path, s.mark(), p.folder, false);
                            }
                        }
                    }
                    if section(ui, p, "DRIVES", &mut folded, 2) {
                        place(ui, "Computer", places::root(), Mark::Computer, p.muted, true);
                        for (name, path) in self.drives.clone() {
                            place(ui, &name, path, Mark::Drive, theme::kind_color(Kind::App), true);
                        }
                    }
                    let library = section(ui, p, "LIBRARY", &mut folded, 3);
                    if library {
                        let apps_right = match &self.apps {
                            Some(list) => time::size(list.iter().filter(|a| !a.shared).filter_map(|a| a.size).sum()),
                            None => String::new(),
                        };
                        if side_item(ui, p, self.view == View::Apps, Mark::Apps, theme::kind_color(Kind::App), "Apps", &apps_right) {
                            actions.push(Action::Go(View::Apps));
                        }
                        let safe = side_row(ui, p, self.view == View::Safe, Mark::Lock, p.accent, "Safe folder", self.safe.state());
                        if safe.dnd_hover_payload::<Dragged>().is_some() {
                            let edge = Stroke::new(2.0, p.accent);
                            ui.painter().rect_stroke(safe.rect.shrink(1.0), CornerRadius::same(8), edge, egui::StrokeKind::Inside);
                        }
                        if let Some(d) = safe.dnd_release_payload::<Dragged>() {
                            actions.push(Action::ToSafe(d.0.clone()));
                        }
                        if safe.clicked() {
                            actions.push(Action::Go(View::Safe));
                        }
                        let trash_right = match &self.trash_items {
                            Some(t) if !t.is_empty() => time::size(t.iter().map(|i| i.size).sum()),
                            _ => String::new(),
                        };
                        if side_item(ui, p, self.view == View::Trash, Mark::Bin, p.muted, "Trash", &trash_right) {
                            if crate::trash::LISTABLE {
                                actions.push(Action::Go(View::Trash));
                            } else {
                                crate::trash::open_system_trash();
                            }
                        }
                    }
                    let kinds_open = section(ui, p, "CATEGORIES", &mut folded, 4);
                    for (i, c) in Cat::ALL.into_iter().enumerate().filter(|_| kinds_open) {
                        let (n, bytes) = self.cat_stats[i];
                        let right = if self.index.is_some() {
                            if n == 0 {
                                "–".to_string()
                            } else {
                                time::size(bytes)
                            }
                        } else {
                            String::new()
                        };
                        if side_item(ui, p, self.view == View::Category(c), c.mark(), c.color(), c.label(), &right) {
                            actions.push(Action::Go(View::Category(c)));
                        }
                    }
                });
                self.folded = folded;
            });
        // Remember the width once the mouse lets go (not the ones it slides through).
        if let Some(s) = shown.filter(|_| open && !ui.input(|i| i.pointer.any_down())) {
            let w = s.response.rect.width().round() as u16;
            let settled = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(egui::Id::unique("side-width"), 0u16), w)) == w;
            if settled && self.frame >= 10 && (least..=most).contains(&w) {
                self.side_width = w;
            }
        }
        self.show_side = open;
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        egui::Panel::top("toolbar").frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 14, right: 14, top: 10, bottom: 8 })).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    if tool(ui, p, Glyph::Sidebar, true, if self.show_side { "Hide the sidebar (F9)" } else { "Show the sidebar (F9)" }) {
                        self.show_side = !self.show_side;
                    }
                    if tool(ui, p, Glyph::Back, !self.back.is_empty(), "Back (Alt+Left)") {
                        self.go_back();
                    }
                    if tool(ui, p, Glyph::Forward, !self.forward.is_empty(), "Forward (Alt+Right)") {
                        self.go_forward();
                    }
                    let can_up = matches!(&self.view, View::Folder(f) if f.parent().is_some());
                    if tool(ui, p, Glyph::Up, can_up, "Up (Alt+Up)") {
                        self.go_up();
                    }
                    if tool(ui, p, Glyph::Refresh, self.view != View::Clean, "Refresh (F5)") {
                        self.refresh();
                    }
                    ui.add_space(4.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if tool(
                            ui,
                            p,
                            Glyph::Info,
                            true,
                            if self.show_info { "Hide details (Ctrl+I)" } else { "Show preview and details (Ctrl+I)" },
                        ) {
                            self.show_info = !self.show_info;
                        }
                        if self.view != View::Clean {
                            let files =
                                !matches!(self.view, View::Apps | View::Trash | View::Safe | View::Watch | View::Photos | View::Map);
                            let (g, tip) = if self.grid { (Glyph::List, "List view") } else { (Glyph::Grid, "Grid view") };
                            if files && tool(ui, p, g, true, tip) {
                                self.grid = !self.grid;
                            }
                            let (by, asc) = self.order();
                            if files {
                                ui.menu_button(format!("Sort: {}", by.label()), |ui| {
                                    for s in Sort::ALL {
                                        if ui.add(Button::selectable(by == s, s.label())).clicked() {
                                            self.set_order(s, asc);
                                        }
                                    }
                                    ui.separator();
                                    if ui.add(Button::selectable(asc, "Ascending")).clicked() {
                                        self.set_order(by, true);
                                    }
                                    if ui.add(Button::selectable(!asc, "Descending")).clicked() {
                                        self.set_order(by, false);
                                    }
                                    ui.separator();
                                    if ui.checkbox(&mut self.show_hidden, "Show hidden files (Ctrl+H)").changed() {
                                        self.refilter();
                                    }
                                });
                            }
                            // Movies has its own, wide one.
                            if self.view != View::Watch || self.search_all {
                                self.search_box(ui, p);
                            }
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.breadcrumbs(ui, p, actions));
                    });
                });
            },
        );
    }

    fn search_box(&mut self, ui: &mut egui::Ui, p: &Pal) {
        let hint = match &self.view {
            View::Folder(f) if !self.search_all => format!("Search {}", file_name(f)),
            View::Category(c) if !self.search_all => format!("Search {}", c.label().to_lowercase()),
            View::Apps if !self.search_all => "Search apps".into(),
            View::Trash if !self.search_all => "Search the Trash".into(),
            View::Safe if !self.search_all => "Search the Safe folder".into(),
            View::Watch if !self.search_all => "Search videos".into(),
            View::Photos if !self.search_all => "Search photos".into(),
            _ => "Search all files".into(),
        };
        ui.allocate_ui_with_layout(vec2(330.0, 32.0), Layout::left_to_right(Align::Center), |ui| {
            Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(8).inner_margin(Margin::symmetric(8, 2)).show(
                ui,
                |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(16.0, 22.0), Sense::hover());
                        icons::glyph(ui.painter(), r, Glyph::Search, p.muted);
                        let edit = ui
                            .add(
                                TextEdit::singleline(&mut self.search)
                                    .frame(Frame::new())
                                    .desired_width(200.0)
                                    .min_size(vec2(0.0, 22.0))
                                    .align(egui::Align2::LEFT_CENTER)
                                    .hint_text(hint),
                            )
                            .on_hover_text(
                                "Words in any order. Filters: ext:pdf  kind:video  size:>100mb  modified:<7d  modified:2025  *.jpg  work/",
                            );
                        if self.focus_search {
                            edit.request_focus();
                            self.focus_search = false;
                        }
                        if edit.changed() {
                            self.refilter();
                        }
                        // egui lets go of the box when Escape is pressed, before this runs.
                        if (edit.has_focus() || edit.lost_focus()) && ui.input(|i| i.key_pressed(Key::Escape)) {
                            self.search.clear();
                            self.search_all = false;
                            self.search_sorted = false;
                            self.refilter();
                        }
                        let label = RichText::new("Everywhere").size(11.5).color(if self.search_all { p.text } else { p.muted });
                        if ui
                            .add(Button::selectable(self.search_all, label))
                            .on_hover_text("Search every file and folder in your home folder")
                            .clicked()
                        {
                            self.search_all = !self.search_all;
                            self.refilter();
                        }
                    });
                },
            );
        });
    }

    fn breadcrumbs(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        if let Some(text) = &mut self.location {
            let edit = ui.add(TextEdit::singleline(text).desired_width(ui.available_width() - 8.0).hint_text("Type a folder path"));
            let fresh = std::mem::take(&mut self.location_fresh);
            if fresh {
                edit.request_focus();
            }
            if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                // `~/Music` works as in a terminal.
                let typed = text.trim();
                let path = match typed.strip_prefix('~') {
                    Some(rest) => places::home().join(rest.trim_start_matches(['/', '\\'])),
                    None => PathBuf::from(typed),
                };
                self.location = None;
                if path.is_dir() {
                    actions.push(Action::Go(View::Folder(path)));
                } else if path.exists() {
                    actions.push(Action::Reveal(path));
                } else {
                    let ctx = ui.ctx().clone();
                    self.say(format!("There's no folder at {}", path.display()), false, &ctx);
                }
            } else if !fresh && (edit.lost_focus() || !edit.has_focus()) {
                // Escape, or a click anywhere else.
                self.location = None;
            }
            return;
        }
        if self.search_all && !self.search.trim().is_empty() {
            // The full query is already in the search box: keep the title short so it never runs under it.
            ui.add(egui::Label::new(RichText::new(format!("Results for “{}”", self.search.trim())).size(16.0).strong()).truncate());
            return;
        }
        match self.view.clone() {
            View::Folder(path) => {
                let home = places::home();
                let mut crumbs: Vec<(String, PathBuf)> = Vec::new();
                let mut cur = Some(path.as_path());
                while let Some(c) = cur {
                    if c == home {
                        crumbs.push(("Home".into(), c.to_path_buf()));
                        break;
                    }
                    let name = c.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| c.display().to_string());
                    crumbs.push((name, c.to_path_buf()));
                    cur = c.parent();
                }
                crumbs.reverse();
                // Show as many of the last folders as fit before the search box; "…" stands for
                // the rest. Anything still too wide is clipped, never drawn under the search box.
                let avail = ui.available_width();
                ui.shrink_clip_rect(ui.available_rect_before_wrap());
                let style = |last: bool, name: &str| {
                    let t = RichText::new(name).size(if last { 15.5 } else { 13.5 }).color(if last { p.text } else { p.muted });
                    if last {
                        t.strong()
                    } else {
                        t
                    }
                };
                let gap = ui.spacing().item_spacing.x;
                let pad = ui.spacing().button_padding.x * 2.0;
                let measure = |t: RichText| {
                    egui::WidgetText::from(t)
                        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button)
                        .size()
                        .x
                };
                let sep = measure(RichText::new("›")) + gap;
                let dots = measure(RichText::new("›  …")) + gap;
                let n = crumbs.len();
                let mut first = n - 1;
                let mut used = measure(style(true, &crumbs[n - 1].0)) + pad + gap;
                while first > 0 {
                    let w = measure(style(false, &crumbs[first - 1].0)) + pad + gap + sep;
                    let more = if first - 1 > 0 { dots } else { 0.0 };
                    if used + w + more > avail {
                        break;
                    }
                    used += w;
                    first -= 1;
                }
                if first > 0 {
                    ui.label(RichText::new("…").color(p.muted)).on_hover_text(crumbs[first - 1].1.display().to_string());
                }
                for (i, (name, path)) in crumbs.iter().enumerate().skip(first) {
                    if i > first || first > 0 {
                        ui.label(RichText::new("›").color(p.muted));
                    }
                    let last = i + 1 == n;
                    if ui.add(Button::new(style(last, name)).frame(false)).on_hover_text("Click to open · Ctrl+L to type a path").clicked()
                    {
                        if last {
                            self.location = Some(path.display().to_string());
                            self.location_fresh = true;
                        } else {
                            actions.push(Action::Go(View::Folder(path.clone())));
                        }
                    }
                }
            }
            View::Category(c) => {
                ui.label(RichText::new(c.label()).size(16.0).strong());
            }
            View::Clean => {
                ui.label(RichText::new("Clean").size(16.0).strong());
            }
            View::Apps => {
                ui.label(RichText::new("Apps").size(16.0).strong());
            }
            View::Map => {
                ui.label(RichText::new("What's taking up space").size(16.0).strong());
            }
            View::Trash => {
                ui.label(RichText::new("Trash").size(16.0).strong());
            }
            View::Safe => {
                ui.label(RichText::new("Safe folder").size(16.0).strong());
            }
            View::Watch => {
                ui.label(RichText::new("Movies").size(16.0).strong());
            }
            View::Photos => {
                ui.label(RichText::new("Photos").size(16.0).strong());
            }
        }
    }

    fn status(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        egui::Panel::bottom("status").frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(16, 7))).show(ui, |ui| {
            ui.horizontal(|ui| {
                let now = ui.input(|i| i.time);
                let toast = self.toast.as_ref().filter(|t| t.until > now);
                if let Some(t) = toast {
                    let (text, undo) = (fsops::plain(&t.text), t.undo);
                    let key = text.bytes().fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
                    let shown = appear(ui.ctx(), egui::Id::unique("toast-in"), key, 0.22);
                    ui.set_opacity(shown);
                    Frame::new().fill(p.text).corner_radius(8).inner_margin(Margin::symmetric(12, 5)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(text).color(p.bg));
                            if undo
                                && ui
                                    .add(Button::new(RichText::new("Undo").color(p.accent).strong()).frame(false))
                                    .on_hover_text("Ctrl+Z")
                                    .clicked()
                            {
                                actions.push(Action::Undo);
                            }
                            if ui
                                .add(Button::new(RichText::new("×").color(p.muted).size(16.0)).frame(false))
                                .on_hover_text("Close")
                                .clicked()
                            {
                                self.toast = None;
                            }
                        });
                    });
                } else {
                    let n = self.shown.len();
                    let sel = self.selected.len();
                    let mut line = match (&self.view, &self.apps) {
                        (View::Clean, _) => String::new(),
                        (View::Apps, Some(a)) => count(a.len(), "app"),
                        (View::Apps, None) => String::new(),
                        (View::Trash | View::Safe | View::Watch | View::Photos | View::Map, _) => String::new(),
                        _ => count(n, "item"),
                    };
                    if sel > 0 {
                        let bytes: u64 = self.shown.iter().filter(|e| self.selected.contains(&e.path)).map(|e| e.size).sum();
                        line = format!("{sel} of {n} selected · {}", time::size(bytes));
                    }
                    ui.label(RichText::new(line).color(p.muted).size(12.0));
                }
                ui.set_opacity(1.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.hood_label(ui, p) {
                        self.hood_open = true;
                    }
                    if let Some(job) = &self.paste_job {
                        let (done, total) = (job.progress.done.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
                        if ui.small_button("Stop").on_hover_text("Stops after the current file; half-copied items are removed").clicked() {
                            job.progress.stop.store(true, Ordering::Relaxed);
                        }
                        let frac = if total > 0 { (done as f32 / total as f32).min(1.0) } else { 0.0 };
                        ui.add(egui::ProgressBar::new(frac).desired_width(120.0).desired_height(6.0).fill(p.accent));
                        let verb = job.work.words().0;
                        let what = if total > 0 {
                            format!("{verb}… {} of {}", time::size(done), time::size(total))
                        } else {
                            format!("{verb}…")
                        };
                        ui.label(RichText::new(what).color(p.muted).size(12.0));
                    } else if self.index_rx.is_some() {
                        let n = self.index_seen.load(Ordering::Relaxed);
                        ui.label(RichText::new(format!("Looking through your files… {n}")).color(p.muted).size(12.0));
                        ui.spinner();
                    } else if let Some((paths, cut)) = &self.clipboard {
                        ui.label(
                            RichText::new(format!(
                                "{} {} on the clipboard",
                                count(paths.len(), "item"),
                                if *cut { "cut" } else { "copied" }
                            ))
                            .color(p.muted)
                            .size(12.0),
                        );
                    }
                });
            });
        });
    }

    fn files(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 0 })).show(
            ui,
            |ui| {
                let full = ui.max_rect();
                if let Some(e) = &self.error {
                    ui.painter().text(
                        full.center(),
                        Align2::CENTER_CENTER,
                        format!("Can't open this folder\n{}", fsops::plain(e)),
                        FontId::proportional(15.0),
                        p.muted,
                    );
                    return;
                }
                if self.shown.is_empty() {
                    let text = match (&self.view, self.index.is_some()) {
                        (_, _) if !self.search.trim().is_empty() => "Nothing matches your search",
                        (View::Category(_), false) => "Looking through your files…",
                        (View::Category(_), true) => "No files of this kind in your home folder",
                        _ => "This folder is empty",
                    };
                    let back = ui.interact(full, ui.scope_id().with("empty"), Sense::click());
                    crate::cursor::arrow(&back);
                    if self.current_dir().is_some() {
                        back.context_menu(|ui| background_menu(ui, self.clipboard.is_some(), self.current_dir().is_some(), actions));
                    }
                    ui.painter().text(full.center(), Align2::CENTER_CENTER, text, FontId::proportional(15.0), p.muted);
                    return;
                }
                let show_place = !matches!(self.view, View::Folder(_)) || self.search_all;
                if self.grid {
                    self.grid_view(ui, p, actions);
                } else {
                    self.list_view(ui, p, actions, show_place);
                }
            },
        );
    }

    fn click(&mut self, i: usize, mods: egui::Modifiers) {
        let path = self.shown[i].path.clone();
        if mods.shift {
            // The list may have shrunk since the anchor was set (search, sort, Trash).
            let a = self.anchor.filter(|&a| a < self.shown.len()).unwrap_or(i);
            let (lo, hi) = (a.min(i), a.max(i));
            if !mods.command {
                self.selected.clear();
            }
            for e in &self.shown[lo..=hi] {
                self.selected.insert(e.path.clone());
            }
            self.cursor = Some(i);
        } else if mods.command {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
            self.anchor = Some(i);
            self.cursor = None;
        } else {
            self.selected = HashSet::from([path]);
            self.anchor = Some(i);
            self.cursor = None;
        }
    }

    fn item_menu(&mut self, ui: &mut egui::Ui, i: usize, show_place: bool, actions: &mut Vec<Action>) {
        let e = &self.shown[i];
        let path = e.path.clone();
        if !self.selected.contains(&path) {
            self.selected = HashSet::from([path.clone()]);
            self.anchor = Some(i);
            self.cursor = None;
        }
        let many = self.selected.len() > 1;
        if !many && ui.button("Open").clicked() {
            actions.push(Action::Open(path.clone()));
            ui.close();
        }
        if !many && path.is_dir() && ui.button("Open in new tab").clicked() {
            actions.push(Action::Tab(path.clone()));
            ui.close();
        }
        if !many && crate::archive::can_extract(&path) && ui.button("Extract here").clicked() {
            actions.push(Action::Extract(path.clone()));
            ui.close();
        }
        if !many && path.is_dir() && ui.button("Open in new window").clicked() {
            open_window(&path);
            ui.close();
        }
        if !many && !path.is_dir() {
            self.open_with_menu(ui, &path);
        }
        if show_place && !many && ui.button("Show in folder").clicked() {
            actions.push(Action::Reveal(path.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button("Copy").clicked() {
            actions.push(Action::Copy);
            ui.close();
        }
        if ui.button("Cut").clicked() {
            actions.push(Action::Cut);
            ui.close();
        }
        if !many && path.is_dir() {
            let pinned = self.favorites.contains(&path);
            if ui.button(if pinned { "Remove from sidebar" } else { "Add to sidebar" }).clicked() {
                if pinned {
                    self.favorites.retain(|f| *f != path);
                } else {
                    self.favorites.push(path.clone());
                }
                ui.close();
            }
        }
        if !many && ui.button("Rename…").clicked() {
            actions.push(Action::Rename(path.clone()));
            ui.close();
        }
        if many && ui.button(format!("Rename {} items…", self.selected.len())).clicked() {
            actions.push(Action::RenameMany);
            ui.close();
        }
        if ui.button("Compress to zip").clicked() {
            actions.push(Action::Compress);
            ui.close();
        }
        if ui.button("Copy path").clicked() {
            actions.push(Action::CopyPath);
            ui.close();
        }
        if ui.button("Move to Safe folder").on_hover_text("Encrypts it; only your password opens it").clicked() {
            actions.push(Action::ToSafe(self.picked()));
            ui.close();
        }
        if ui.button("Move to Trash").clicked() {
            actions.push(Action::Trash);
            ui.close();
        }
        ui.separator();
        if ui.button("Properties").clicked() {
            actions.push(Action::Properties);
            ui.close();
        }
    }

    /// "Open with" and the apps that handle this kind of file (found once per file, when the
    /// menu opens).
    fn open_with_menu(&mut self, ui: &mut egui::Ui, path: &Path) {
        if cfg!(windows) {
            if ui.button("Open with…").clicked() {
                crate::apps::windows_chooser(path);
                ui.close();
            }
            return;
        }
        ui.menu_button("Open with", |ui| {
            let Some(apps) = &self.apps else {
                ui.label(RichText::new("Looking at your apps…").weak());
                return;
            };
            if self.openers.as_ref().is_none_or(|(p, _)| p != path) {
                // A Mac offers every app (the list scrolls); elsewhere the matching ones are few.
                let keep = if cfg!(target_os = "macos") { usize::MAX } else { 14 };
                let list = crate::apps::openers(apps, path).into_iter().take(keep).map(|a| a.path.clone()).collect();
                self.openers = Some((path.to_path_buf(), list));
            }
            let chosen: Vec<&crate::apps::AppInfo> = self
                .openers
                .as_ref()
                .map(|(_, l)| l.iter().filter_map(|p| apps.iter().find(|a| &a.path == p)).collect())
                .unwrap_or_default();
            if chosen.is_empty() {
                ui.label(RichText::new("No app says it opens this").weak());
            }
            let mut failed = None;
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for app in chosen {
                    if ui.button(&app.name).clicked() {
                        failed = crate::apps::open_with(app, path).err();
                        ui.close();
                    }
                }
            });
            if let Some(e) = failed {
                self.toast = Some(Toast { text: e, undo: false, until: ui.input(|i| i.time) + 4.0 });
            }
        });
    }

    /// Dragging files from the list, and dropping them onto a folder in it.
    fn drag_and_drop(&mut self, ui: &egui::Ui, i: usize, resp: &egui::Response, rect: Rect, p: &Pal, actions: &mut Vec<Action>) {
        if resp.drag_started_by(egui::PointerButton::Primary) {
            let path = self.shown[i].path.clone();
            if !self.selected.contains(&path) {
                self.selected = HashSet::from([path]);
                self.anchor = Some(i);
                self.cursor = None;
            }
            egui::DragAndDrop::set_payload(ui.ctx(), Dragged(self.picked()));
        }
        let e = &self.shown[i];
        if e.is_dir {
            drop_target(ui, resp, rect, &e.path, p, actions);
        }
    }

    /// Where to scroll so row `row` (each `step` tall, spacing included) is on screen, or None
    /// when it already is: arrow keys move the selection without the list jumping about.
    fn scroll_into_view(&self, row: usize, step: f32) -> Option<f32> {
        let (top, height) = self.view_scroll;
        let y = row as f32 * step;
        if height <= 0.0 {
            return Some((y - 120.0).max(0.0));
        }
        if y < top {
            Some(y)
        } else if y + step > top + height {
            Some(y + step - height)
        } else {
            None
        }
    }

    fn take_reveal(&mut self, ui: &egui::Ui, i: usize, rect: Rect) {
        if self.reveal.as_ref() == Some(&self.shown[i].path) {
            ui.scroll_to_rect(rect, Some(Align::Center));
            self.reveal = None;
        }
    }

    fn grid_view(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>) {
        let (cw, ch) = (126.0, 132.0);
        let width = ui.available_width();
        let cols = ((width / cw).floor() as usize).max(1);
        let rows = self.shown.len().div_ceil(cols);
        let gap = (width - cols as f32 * cw) / cols as f32;
        let mods = ui.input(|i| i.modifiers);
        let mut clicked_any = false;
        let reveal_row = self.reveal.as_ref().and_then(|r| self.shown.iter().position(|e| &e.path == r)).map(|i| i / cols);
        // One scroll position per place: a new folder starts at the top, Back returns to where you were.
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(format!("{:?}{}", self.view, self.grid));
        if let Some(row) = reveal_row {
            if let Some(y) = self.scroll_into_view(row, ch + ui.spacing().item_spacing.y) {
                area = area.vertical_scroll_offset(y);
            }
            self.reveal = None;
        }
        let bg = self.background_area(ui);
        let out = area.show_rows(ui, ch, rows, |ui, range| {
            for row in range {
                let (row_rect, _) = ui.allocate_exact_size(vec2(width, ch), Sense::hover());
                for col in 0..cols {
                    let i = row * cols + col;
                    if i >= self.shown.len() {
                        break;
                    }
                    let rect = Rect::from_min_size(row_rect.min + vec2(col as f32 * (cw + gap) + gap / 2.0, 0.0), vec2(cw, ch)).shrink(3.0);
                    self.item_rects.push((i, rect));
                    let id = ui.scope_id().with(("cell", &self.shown[i].path));
                    let resp = ui.interact(rect, id, Sense::click_and_drag());
                    crate::cursor::arrow(&resp);
                    self.drag_and_drop(ui, i, &resp, rect, p, actions);
                    let e = &self.shown[i];
                    let sel = self.selected.contains(&e.path);
                    let cut = self.clipboard.as_ref().is_some_and(|(v, c)| *c && v.contains(&e.path));
                    let painter = ui.painter_at(rect);
                    // Finder-style: a soft tile behind the picture and a filled pill behind the name
                    // when selected; only a faint tile on hover.
                    let tile = Rect::from_center_size(pos2(rect.center().x, rect.top() + 42.0), vec2(rect.width() - 6.0, 80.0));
                    if sel {
                        painter.rect_filled(tile, CornerRadius::same(10), p.accent_soft);
                    } else {
                        // Hover eases in and out instead of flicking on.
                        let h = ui.ctx().animate_bool_with_time(id.with("hover"), resp.hovered(), theme::anim(0.12));
                        if h > 0.0 {
                            painter.rect_filled(tile, CornerRadius::same(10), p.hover.gamma_multiply(h));
                        }
                    }
                    let mut icon = Rect::from_center_size(tile.center(), egui::Vec2::splat(icons::TILE));
                    match self.thumbs.get(&e.path, e.modified, e.size, ui.ctx()) {
                        Some(tex) => icon = paint_thumb(&painter, tile.shrink2(vec2(8.0, 8.0)), tex, p),
                        None => icons::paint(&painter, icon, e.kind, &kinds::ext(&e.path), p),
                    }
                    if cut {
                        painter.rect_filled(icon, CornerRadius::same(6), p.bg.gamma_multiply(0.5));
                    }
                    let ink = if sel { Color32::WHITE } else { p.text };
                    let mut job =
                        egui::text::LayoutJob::simple(two_lines(&e.name, 17), FontId::proportional(12.5), ink, rect.width() - 14.0);
                    job.halign = Align::Center;
                    job.wrap.max_rows = 2;
                    job.wrap.overflow_character = Some('…');
                    let galley = painter.layout_job(job);
                    let at = pos2(rect.center().x, tile.bottom() + 6.0);
                    if sel {
                        let pill = Rect::from_min_size(pos2(at.x - galley.size().x / 2.0, at.y), galley.size()).expand2(vec2(6.0, 2.0));
                        painter.rect_filled(pill, CornerRadius::same(5), p.accent_deep);
                    }
                    painter.galley(at, galley, ink);
                    let resp = resp.on_hover_text(hover_text(e));
                    if resp.clicked() {
                        self.click(i, mods);
                        clicked_any = true;
                    }
                    if resp.double_clicked() {
                        actions.push(Action::Open(self.shown[i].path.clone()));
                    }
                    if resp.middle_clicked() && self.shown[i].is_dir {
                        actions.push(Action::Tab(self.shown[i].path.clone()));
                    }
                    let show_place = !matches!(self.view, View::Folder(_)) || self.search_all;
                    resp.context_menu(|ui| self.item_menu(ui, i, show_place, actions));
                }
            }
        });
        self.view_scroll = (out.state.clamped_offset().y, out.inner_rect.height());
        self.background(ui, bg, clicked_any, actions);
    }

    fn list_view(&mut self, ui: &mut egui::Ui, p: &Pal, actions: &mut Vec<Action>, show_place: bool) {
        let rh = 30.0;
        let width = ui.available_width();
        // Column header: click to sort.
        let cols: [(Sort, &str, f32); 4] = [
            (Sort::Name, "Name", 0.0),
            (Sort::Modified, "Modified", 150.0),
            (Sort::Size, "Size", 90.0),
            (Sort::Kind, if show_place { "Folder" } else { "Type" }, if show_place { 220.0 } else { 100.0 }),
        ];
        let fixed: f32 = cols.iter().map(|c| c.2).sum();
        let name_w = (width - fixed - 16.0).max(160.0);
        let (head, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
        let mut x = head.left() + 8.0;
        let (by, asc) = self.order();
        for (s, label, w) in cols {
            let w = if w == 0.0 { name_w } else { w };
            let cell = Rect::from_min_size(pos2(x, head.top()), vec2(w, head.height()));
            let resp = ui.interact(cell, ui.scope_id().with(("col", label)), Sense::click());
            let color = if by == s || resp.hovered() { p.text } else { p.muted };
            // Size is right-aligned under its numbers; the rest start where their text starts.
            let (anchor, at) = if s == Sort::Size {
                (Align2::RIGHT_CENTER, pos2(x + 70.0, cell.center().y))
            } else {
                (Align2::LEFT_CENTER, pos2(if s == Sort::Name { x + 30.0 } else { x }, cell.center().y))
            };
            let r = ui.painter().text(at, anchor, label, FontId::proportional(12.0), color);
            if by == s {
                icons::triangle(ui.painter(), pos2(r.right() + 8.0, r.center().y), !asc, color);
            }
            if resp.clicked() {
                // Names read A→Z; sizes and dates make more sense biggest and newest first.
                self.set_order(s, if by == s { !asc } else { s == Sort::Name || s == Sort::Kind });
            }
            x += w + if s == Sort::Size { 10.0 } else { 0.0 };
        }
        ui.painter().line_segment([pos2(head.left(), head.bottom()), pos2(head.right(), head.bottom())], Stroke::new(1.0, p.line));
        let mods = ui.input(|i| i.modifiers);
        let now = time::now();
        let mut clicked_any = false;
        let reveal = self.reveal.as_ref().and_then(|r| self.shown.iter().position(|e| &e.path == r));
        // One scroll position per place: a new folder starts at the top, Back returns to where you were.
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(format!("{:?}{}", self.view, self.grid));
        if let Some(i) = reveal {
            if let Some(y) = self.scroll_into_view(i, rh + ui.spacing().item_spacing.y) {
                area = area.vertical_scroll_offset(y);
            }
            self.reveal = None;
        }
        let bg = self.background_area(ui);
        let out = area.show_rows(ui, rh, self.shown.len(), |ui, range| {
            for i in range {
                let (rect, resp) = ui.allocate_exact_size(vec2(width, rh), Sense::click_and_drag());
                crate::cursor::arrow(&resp);
                self.take_reveal(ui, i, rect);
                self.item_rects.push((i, rect));
                self.drag_and_drop(ui, i, &resp, rect, p, actions);
                let e = &self.shown[i];
                let sel = self.selected.contains(&e.path);
                let painter = ui.painter_at(rect);
                if sel {
                    painter.rect_filled(rect, CornerRadius::same(7), p.accent_soft);
                } else if resp.hovered() {
                    painter.rect_filled(rect, CornerRadius::same(7), p.hover);
                } else if i % 2 == 1 {
                    painter.rect_filled(rect, CornerRadius::same(7), p.panel.gamma_multiply(0.5));
                }
                let mut x = rect.left() + 8.0;
                let small = Rect::from_center_size(pos2(x + 11.0, rect.center().y), egui::Vec2::splat(icons::LINE));
                if let Some(tex) = self.thumbs.get(&e.path, e.modified, e.size, ui.ctx()) {
                    paint_thumb(&painter, small, tex, p);
                } else {
                    icons::paint(&painter, small, e.kind, &kinds::ext(&e.path), p);
                }
                let font = FontId::proportional(13.0);
                let clip = |w: f32| {
                    painter.with_clip_rect(Rect::from_min_max(pos2(rect.left(), rect.top()), pos2(rect.left() + w, rect.bottom())))
                };
                // Long names end in "…" before the next column instead of running into it.
                let mut job = egui::text::LayoutJob::simple_singleline(e.name.clone(), font.clone(), p.text);
                job.wrap =
                    egui::text::TextWrapping {
                        max_width: name_w - 42.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…')
                    };
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                painter.galley(pos2(x + 30.0, rect.center().y - galley.size().y / 2.0), galley, p.text);
                x += name_w;
                let date = if e.modified > 0 {
                    if now - e.modified < 7 * 86_400 {
                        time::ago(e.modified, now)
                    } else {
                        time::format_day(e.modified)
                    }
                } else {
                    String::new()
                };
                painter.text(pos2(x, rect.center().y), Align2::LEFT_CENTER, date, font.clone(), p.muted);
                x += 150.0;
                let size = match (e.is_dir, self.dir_sizes.get(&e.path)) {
                    (false, _) => time::size(e.size),
                    (true, Some(&b)) => time::size(b),
                    (true, None) if self.dir_sizes_rx.is_some() => "…".into(),
                    (true, None) => String::new(),
                };
                painter.text(pos2(x + 70.0, rect.center().y), Align2::RIGHT_CENTER, size, font.clone(), p.muted);
                x += 90.0 + 10.0;
                let last = if show_place { e.path.parent().map(file_name).unwrap_or_default() } else { e.kind.label().to_string() };
                clip(rect.right() - 4.0).text(pos2(x, rect.center().y), Align2::LEFT_CENTER, last, font, p.muted);
                let resp = resp.on_hover_text(hover_text(e));
                if resp.clicked() {
                    self.click(i, mods);
                    clicked_any = true;
                }
                if resp.double_clicked() {
                    actions.push(Action::Open(self.shown[i].path.clone()));
                }
                if resp.middle_clicked() && self.shown[i].is_dir {
                    actions.push(Action::Tab(self.shown[i].path.clone()));
                }
                resp.context_menu(|ui| self.item_menu(ui, i, show_place, actions));
            }
        });
        self.view_scroll = (out.state.clamped_offset().y, out.inner_rect.height());
        self.background(ui, bg, clicked_any, actions);
    }

    /// The empty space around the files: a click clears the selection, right-click offers New folder and Paste.
    /// The empty space behind the files: a click there clears the selection, a right-click offers
    /// New folder and Paste. It must be registered *before* the files, so it sits underneath them;
    /// egui gives a click to the last widget added, and on top it would swallow every click.
    fn background_area(&mut self, ui: &egui::Ui) -> egui::Response {
        self.item_rects.clear();
        let resp = ui.interact(ui.available_rect_before_wrap(), ui.scope_id().with("background"), Sense::click_and_drag());
        crate::cursor::arrow(&resp);
        resp
    }

    fn background(&mut self, ui: &egui::Ui, resp: egui::Response, clicked_item: bool, actions: &mut Vec<Action>) {
        // Dragging over empty space draws a box; what it touches is selected (Ctrl adds to the
        // selection). Only the rows on screen can be reached, as in any file manager.
        if resp.drag_started_by(egui::PointerButton::Primary) {
            if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                let keep = if ui.input(|i| i.modifiers.command) { self.selected.clone() } else { HashSet::new() };
                self.band = Some((start, keep));
            }
        }
        if let (Some((start, keep)), Some(now)) = (&self.band, ui.input(|i| i.pointer.latest_pos())) {
            let area = Rect::from_two_pos(*start, now);
            let p = theme::pal(ui.ctx());
            ui.painter().rect(
                area,
                CornerRadius::same(3),
                p.accent.gamma_multiply(0.12),
                Stroke::new(1.0, p.accent),
                egui::StrokeKind::Inside,
            );
            let mut sel = keep.clone();
            for (i, r) in &self.item_rects {
                if r.intersects(area) {
                    if let Some(e) = self.shown.get(*i) {
                        sel.insert(e.path.clone());
                    }
                }
            }
            self.selected = sel;
            if let Some((i, _)) = self.item_rects.iter().find(|(_, r)| r.intersects(area)) {
                self.anchor = Some(*i);
                self.cursor = None;
            }
        }
        if self.band.is_some() && (resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down())) {
            self.band = None;
        }
        // Right-clicking empty space is about the folder, so its menu acts on the folder.
        if (resp.clicked() || resp.secondary_clicked()) && !clicked_item {
            self.selected.clear();
        }
        if self.current_dir().is_some() {
            resp.context_menu(|ui| background_menu(ui, self.clipboard.is_some(), self.current_dir().is_some(), actions));
        }
    }

    /// Installed apps, biggest first: open one, or remove what you don't use.
    fn apps_view(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context) {
        let mut trash = None;
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 24, right: 24, top: 8, bottom: 0 })).show(
            ui,
            |ui| {
                let Some(list) = &self.apps else {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Looking at your apps…").color(p.muted));
                    });
                    return;
                };
                let q = self.search.trim().to_lowercase();
                let shown: Vec<&crate::apps::AppInfo> =
                    list.iter().filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q)).collect();
                let total: u64 = list.iter().filter(|a| !a.shared).filter_map(|a| a.size).sum();
                ui.label(RichText::new("Apps").size(22.0));
                ui.label(RichText::new(format!("{} installed · {} in all · biggest first", list.len(), time::size(total))).color(p.muted));
                ui.add_space(10.0);
                if shown.is_empty() {
                    ui.label(RichText::new("No apps match your search").color(p.muted));
                    return;
                }
                let rh = 52.0;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, rh, shown.len(), |ui, range| {
                    for app in &shown[range] {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), rh), Sense::hover());
                        let painter = ui.painter_at(rect);
                        if resp.hovered() {
                            painter.rect_filled(rect, CornerRadius::same(10), p.hover);
                        }
                        let icon = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), egui::Vec2::splat(icons::ROW));
                        let tex = app.icon.as_ref().and_then(|i| {
                            let m = std::fs::metadata(i).ok()?;
                            let modified = m
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map_or(0, |d| d.as_secs() as i64);
                            self.thumbs.icon(i, modified, m.len(), ctx)
                        });
                        match tex {
                            Some(t) => {
                                painter.image(t.id(), icon, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                            }
                            None => icons::paint(&painter, icon, Kind::App, "", p),
                        }
                        let x = rect.left() + 58.0;
                        painter.text(pos2(x, rect.center().y - 9.0), Align2::LEFT_CENTER, &app.name, FontId::proportional(14.5), p.text);
                        painter.text(
                            pos2(x, rect.center().y + 10.0),
                            Align2::LEFT_CENTER,
                            app.source.label(),
                            FontId::proportional(11.5),
                            p.muted,
                        );
                        let size = app.size.map_or("–".to_string(), time::size);
                        painter.text(
                            pos2(rect.right() - 16.0, rect.center().y),
                            Align2::RIGHT_CENTER,
                            size,
                            FontId::proportional(13.0),
                            p.muted,
                        );
                        // Open and Uninstall show on the row under the pointer.
                        if resp.hovered() || ui.rect_contains_pointer(rect) {
                            let mut b = rect;
                            b.set_right(rect.right() - 110.0);
                            b.set_left(b.right() - 200.0);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(b).layout(Layout::right_to_left(Align::Center)), |ui| {
                                let removable = !matches!(app.source, crate::apps::Source::Other);
                                if removable && ui.button("Uninstall…").clicked() {
                                    match app.source {
                                        crate::apps::Source::Bundle => trash = Some(app.path.clone()),
                                        crate::apps::Source::Windows => {
                                            if let Some(page) = crate::apps::uninstall_page() {
                                                open_path(Path::new(page));
                                            }
                                        }
                                        _ => self.uninstall = Some((*app).clone()),
                                    }
                                }
                                if !cfg!(windows) && ui.button("Open").clicked() {
                                    if let Err(e) = crate::apps::launch(app) {
                                        self.toast = Some(Toast { text: e, undo: false, until: ui.input(|i| i.time) + 4.0 });
                                    }
                                }
                            });
                        }
                    }
                });
            },
        );
        // A Mac app is removed by moving it to the Trash, which Undo can put back.
        if let Some(path) = trash {
            if let Some(list) = &mut self.apps {
                list.retain(|a| a.path != path);
            }
            self.start_trash(ctx, vec![path]);
        }
    }

    /// How to remove a Linux app: that needs the person's password, so Tidyfold shows the exact
    /// command (and the Software app, when there is one) rather than running it.
    /// Puts the Settings choices into effect: theme, text size, motion, thumbnails, Clean.
    fn apply_prefs(&mut self, ctx: &egui::Context) {
        use crate::settings::Look;
        // A new palette re-colours both themes.
        if theme::set_palette(self.prefs.palette) {
            theme::apply(ctx);
        }
        // Screenshots pick their theme with TIDYFOLD_THEME.
        if std::env::var_os("TIDYFOLD_THEME").is_none() {
            let look = match self.prefs.look {
                Look::System => egui::ThemePreference::System,
                Look::Light => egui::ThemePreference::Light,
                Look::Dark => egui::ThemePreference::Dark,
            };
            ctx.options_mut(|o| o.theme_preference = look);
        }
        if (ctx.zoom_factor() - self.prefs.zoom()).abs() > 0.001 {
            ctx.set_zoom_factor(self.prefs.zoom());
        }
        // A screenshot is one early frame: nothing may still be fading in.
        let animate = self.prefs.animations && self.shot.is_none();
        theme::ANIMATE.store(animate, Ordering::Relaxed);
        let t = if animate { self.anim_time } else { 0.0 };
        ctx.all_styles_mut(|s| s.animation_time = t);
        self.thumbs.enabled = self.prefs.thumbnails;
        // New limits: Clean makes its lists again (keeping what was ticked).
        if self.clean.as_ref().is_some_and(|c| c.limits != crate::clean::Limits::from(&self.prefs)) {
            self.start_clean(ctx);
        }
    }

    fn settings_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.settings_open {
            return;
        }
        use crate::settings::Look;
        use crate::theme::Palette as Colors;
        let before = (self.prefs.clone(), self.show_hidden);
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let (mut about, mut hood) = (false, false);
        let days = |n: i64| if n == 365 { "1 year".to_string() } else { format!("{n} days") };
        modal(ctx, "settings", |ui| {
            ui.set_width(540.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            // Title, and a close button.
            ui.horizontal(|ui| {
                ui.label(RichText::new("Settings").size(19.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().circle_filled(r.center(), 13.0, p.hover);
                    }
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, "×", FontId::proportional(18.0), p.muted);
                    if resp.on_hover_text("Close (Esc)").clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                segmented(
                    ui,
                    p,
                    "settings-tab",
                    &mut self.settings_tab,
                    &[(0, "General"), (1, "Appearance"), (2, "Clean"), (5, "Default apps"), (4, "AI"), (3, "About")],
                );
            });
            ui.add_space(14.0);
            // One size for every tab, so the window never jumps: what's longer scrolls inside.
            let tall = (ctx.content_rect().height() - 210.0).clamp(160.0, 440.0);
            let area = egui::ScrollArea::vertical().id_salt(("settings", self.settings_tab)).auto_shrink([false, false]);
            area.min_scrolled_height(tall).max_height(tall).show(ui, |ui| {
                // Room for the scroll bar, on every tab alike.
                ui.set_max_width(526.0);
                match self.settings_tab {
                    5 => self.defaults.ui(ui, p, true),
                    0 => {
                        card(ui, p, |ui| {
                            row(ui, p, true, "Start in", "Where Tidyfold opens", |ui| {
                                segmented(ui, p, "start", &mut self.prefs.start_last, &[(false, "Home"), (true, "Last folder")]);
                            });
                            row(ui, p, false, "View", "How folders are shown", |ui| {
                                segmented(ui, p, "view", &mut self.grid, &[(true, "Grid"), (false, "List")]);
                            });
                        });
                        ui.add_space(12.0);
                        card(ui, p, |ui| {
                            row(ui, p, true, "Picture thumbnails", "Off: plain icons, a little less memory", |ui| {
                                toggle(ui, p, &mut self.prefs.thumbnails);
                            });
                            row(ui, p, false, "Preview panel", "Details and a preview of what you select", |ui| {
                                toggle(ui, p, &mut self.show_info);
                            });
                            row(ui, p, false, "Sidebar", "F9 shows or hides it. Drag its edge to resize", |ui| {
                                toggle(ui, p, &mut self.show_side);
                            });
                            row(ui, p, false, "Lock the Safe folder", "After this long without a touch", |ui| {
                                let choices = [(1, "1 min"), (5, "5 min"), (15, "15 min"), (60, "1 hour")];
                                segmented(ui, p, "safe-lock", &mut self.prefs.lock_minutes, &choices);
                            });
                            row(ui, p, false, "Play videos in Tidyfold", "Adds Movies to the sidebar. Uses mpv, a free player", |ui| {
                                if toggle(ui, p, &mut self.prefs.player) {
                                    self.mpv_missing = self.prefs.player && !crate::mpv::available();
                                }
                            });
                            if self.prefs.player && self.mpv_missing {
                                let (what, how) = crate::mpv::how_to_add();
                                row(ui, p, false, what, how, |ui| {
                                    if ui.button("Copy").clicked() {
                                        ui.ctx().copy_text(how.into());
                                    }
                                    if ui.button("Check again").clicked() {
                                        self.mpv_missing = !crate::mpv::available();
                                    }
                                });
                            }
                            if self.prefs.player {
                                row(ui, p, false, "Continue where you stopped", "Remembered only on this computer", |ui| {
                                    toggle(ui, p, &mut self.prefs.resume);
                                    if ui.button("Forget all").clicked() {
                                        self.cinema.forget();
                                    }
                                });
                            }
                            if self.prefs.player {
                                row(
                                    ui,
                                    p,
                                    false,
                                    "Load films ahead",
                                    "While you watch from a server: up to 320 MB on disk, then deleted",
                                    |ui| {
                                        toggle(ui, p, &mut self.prefs.read_ahead);
                                    },
                                );
                                crate::widgets::film_rows(ui, p, &mut self.prefs);
                            }
                            row(ui, p, false, "Photos", "Your photos by month, a viewer with fixes, slideshows and look-alikes", |ui| {
                                toggle(ui, p, &mut self.prefs.photos);
                            });
                            row(ui, p, false, "Hidden files", "Names that start with a dot", |ui| {
                                toggle(ui, p, &mut self.show_hidden);
                            });
                        });
                    }
                    1 => {
                        card(ui, p, |ui| {
                            ui.add_space(12.0);
                            ui.label(RichText::new("Theme").size(14.0).color(p.text));
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                for (look, name) in [(Look::System, "System"), (Look::Light, "Light"), (Look::Dark, "Dark")] {
                                    if theme_tile(ui, p, look, name, self.prefs.look == look) {
                                        self.prefs.look = look;
                                    }
                                }
                            });
                            ui.add_space(12.0);
                            row(ui, p, false, "Palette", "The colours; Theme sets light or dark", |ui| {
                                let choices: Vec<_> = Colors::ALL.iter().map(|palette| (*palette, palette.name())).collect();
                                segmented(ui, p, "palette", &mut self.prefs.palette, &choices);
                            });
                            ui.add_space(12.0);
                            row(ui, p, false, "Text size", "Makes everything bigger or smaller", |ui| {
                                segmented(ui, p, "size", &mut self.prefs.text_size, &[(0, "Small"), (1, "Normal"), (2, "Large")]);
                            });
                            row(ui, p, false, "Smooth animations", "Off: menus and previews appear at once", |ui| {
                                toggle(ui, p, &mut self.prefs.animations);
                            });
                        });
                    }
                    2 => {
                        ui.label(
                            RichText::new("What Clean suggests. Nothing goes until you say so, and it goes to the Trash.")
                                .size(12.5)
                                .color(p.muted),
                        );
                        ui.add_space(10.0);
                        card(ui, p, |ui| {
                            row(ui, p, true, "Large files", "Bigger than", |ui| {
                                segmented(
                                    ui,
                                    p,
                                    "large",
                                    &mut self.prefs.large_mb,
                                    &[(100, "100 MB"), (500, "500 MB"), (1000, "1 GB"), (4000, "4 GB")],
                                );
                            });
                            let d = |n: i64| (n, days(n));
                            for (first, title, hint, id, value, opts) in [
                                (
                                    false,
                                    "Old downloads",
                                    "Untouched for",
                                    "dl",
                                    &mut self.prefs.download_days,
                                    [d(30), d(90), d(180), d(365)],
                                ),
                                (false, "Old screenshots", "Older than", "shots", &mut self.prefs.shot_days, [d(7), d(30), d(90), d(365)]),
                                (
                                    false,
                                    "Empty folders",
                                    "Untouched for",
                                    "empty",
                                    &mut self.prefs.empty_days,
                                    [d(7), d(30), d(90), d(365)],
                                ),
                            ] {
                                let opts: Vec<(i64, &str)> = opts.iter().map(|(n, l)| (*n, l.as_str())).collect();
                                row(ui, p, first, title, hint, |ui| {
                                    segmented(ui, p, id, value, &opts);
                                });
                            }
                        });
                    }
                    4 => self.ai_settings(ui, p),
                    _ => {
                        card(ui, p, |ui| {
                            row(
                                ui,
                                p,
                                true,
                                &format!("{} {}", crate::APP_NAME, env!("CARGO_PKG_VERSION")),
                                "MIT license, free forever",
                                |ui| {
                                    let busy = self.update_rx.is_some();
                                    if ui.add_enabled(!busy, Button::new(if busy { "Checking…" } else { "Check for updates" })).clicked()
                                    {
                                        self.check_for_update(ui.ctx(), true);
                                    }
                                    if ui.button("Older versions").clicked() {
                                        open_path(Path::new(crate::update::ALL_VERSIONS));
                                    }
                                },
                            );
                            row(
                                ui,
                                p,
                                false,
                                "Tell me about new versions",
                                "Once a day it asks GitHub for the version number. Nothing else is sent",
                                |ui| {
                                    toggle(ui, p, &mut self.check_updates);
                                },
                            );
                        });
                        ui.add_space(12.0);
                        card(ui, p, |ui| {
                            let pr = &self.probe;
                            let now = match (pr.mb, pr.started) {
                                (Some(m), Some(s)) => format!("Using {m} MB now, started in {s:.2} s"),
                                _ => "No web engine inside".into(),
                            };
                            row(ui, p, true, "Native Rust", &now, |ui| {
                                if ui.button("Under the hood").clicked() {
                                    hood = true;
                                }
                            });
                            row(
                                ui,
                                p,
                                false,
                                "Lock whole apps too?",
                                "Lockdot puts any app behind a PIN. Free, from the same maker",
                                |ui| {
                                    if ui.button("Get Lockdot").on_hover_text(LOCKDOT_URL).clicked() {
                                        open_path(Path::new(LOCKDOT_URL));
                                    }
                                },
                            );
                            if self.prefs.player {
                                let who = "mpv, IMDb, Wikidata, Wikipedia (CC BY-SA), OMDb (CC BY-NC 4.0), SubSource, BanglaSubtitle, OpenSubtitles";
                                row(ui, p, false, "Movies is made possible by", who, |_| {});
                            }
                            row(ui, p, false, "Star, support, report a problem", "Links to GitHub and Buy me a coffee", |ui| {
                                if ui.button("About Tidyfold").clicked() {
                                    about = true;
                                }
                            });
                        });
                    }
                }
            });
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let link = |ui: &mut egui::Ui, t: &str| {
                    ui.add(egui::Label::new(RichText::new(t).size(12.5).color(p.muted)).sense(Sense::click()))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                };
                if link(ui, "Reset to defaults").clicked() {
                    self.prefs = crate::settings::Prefs::default();
                    let d = crate::settings::Settings::default();
                    (self.grid, self.show_info, self.show_hidden, self.check_updates) =
                        (d.grid, d.show_info, d.show_hidden, d.check_updates);
                    (self.show_side, self.side_width, self.folded) = (d.show_side, d.side_width, d.folded);
                    self.side_reset += 1;
                }
                if let Some(f) = crate::settings::Settings::path().filter(|f| f.exists()) {
                    if link(ui, "Open settings file").on_hover_text(f.display().to_string()).clicked() {
                        open_path(&f);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let done =
                        Button::new(RichText::new("Done").color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(vec2(88.0, 30.0));
                    if ui.add(done).clicked() {
                        close = true;
                    }
                });
            });
        });
        if (self.prefs.clone(), self.show_hidden) != before {
            self.apply_prefs(ctx);
            if self.show_hidden != before.1 {
                self.refilter();
            }
        }
        if about || hood {
            self.defaults.forget();
            self.settings_open = false;
            self.about = about;
            self.hood_open = hood;
        }
        if close {
            self.defaults.forget();
            self.settings_open = false;
        }
    }

    fn ai_settings(&mut self, ui: &mut egui::Ui, p: &Pal) {
        let now = time::now();
        let hint = "Your own AI app can find, sort and clean files with Tidyfold's tools. Tidyfold itself sends nothing anywhere.";
        ui.label(RichText::new(hint).size(12.5).color(p.muted));
        ui.add_space(10.0);
        card(ui, p, |ui| {
            row(ui, p, true, "Let AI apps use Tidyfold", "Claude, or any app that speaks MCP. It can look, not touch", |ui| {
                if toggle(ui, p, &mut self.prefs.mcp) {
                    // Off means off: switching back on starts from looking only.
                    (self.prefs.ai_changes_until, self.prefs.ai_trash_until) = (0, 0);
                }
            });
            if !self.prefs.mcp {
                return;
            }
            row(ui, p, false, "Connect your AI app", "Paste this into its MCP settings", |ui| {
                if ui.button("Copy setup").clicked() {
                    ui.ctx().copy_text(crate::mcp::setup());
                    self.toast = Some(Toast {
                        text: "Copied. Paste it into your AI app's MCP settings".into(),
                        undo: false,
                        until: ui.input(|i| i.time) + 4.0,
                    });
                }
            });
            row(ui, p, false, "Read inside text files", "Off: it sees only names, sizes and dates", |ui| {
                toggle(ui, p, &mut self.prefs.ai_read);
            });
            for (title, what, until) in [
                ("Allow changes for one hour", "Make folders, move, rename and copy", &mut self.prefs.ai_changes_until),
                ("Allow the Trash for one hour", "It can never delete anything for good", &mut self.prefs.ai_trash_until),
            ] {
                let left = *until - now;
                let mut on = (1..=crate::mcp::SESSION).contains(&left);
                let hint = if on { format!("{what}. {} min left", left / 60 + 1) } else { what.to_string() };
                row(ui, p, false, title, &hint, |ui| {
                    if toggle(ui, p, &mut on) {
                        *until = if on { now + crate::mcp::SESSION } else { 0 };
                    }
                });
            }
            let hint = match self.prefs.ai_folders.len() {
                0 => "Your home folder, without hidden files or the Safe folder".to_string(),
                n => format!("Your home folder and {} more", count(n, "folder")),
            };
            row(ui, p, false, "Folders it may use", &hint, |ui| {
                if !self.prefs.ai_folders.is_empty() && ui.button("Only Home").clicked() {
                    self.prefs.ai_folders.clear();
                }
                let open = match &self.view {
                    View::Folder(f) if !f.starts_with(places::home()) && f.parent().is_some() && !self.prefs.ai_folders.contains(f) => {
                        Some(f.clone())
                    }
                    _ => None,
                };
                if let Some(f) = open {
                    if ui.button(format!("Add “{}”", two_lines(&file_name(&f), 9))).on_hover_text(f.display().to_string()).clicked() {
                        self.prefs.ai_folders.push(f);
                    }
                }
            });
            row(ui, p, false, "Activity", "Every change an AI app made, each with Undo", |ui| {
                if ui.button("Show").clicked() {
                    self.activity = Some(crate::mcp::history());
                    self.settings_open = false;
                }
            });
        });
    }

    /// "⚙ Native Rust 38 MB · 0.2 s" at the right of the status bar: true when clicked.
    fn hood_label(&self, ui: &mut egui::Ui, p: &Pal) -> bool {
        let pr = &self.probe;
        let mut job = egui::text::LayoutJob::default();
        let font = FontId::proportional(11.5);
        let fmt = |c: Color32| egui::TextFormat { font_id: font.clone(), color: c, ..Default::default() };
        job.append("Native Rust", 0.0, fmt(p.accent));
        let mut nums = Vec::new();
        if let Some(mb) = pr.mb {
            nums.push(format!("{mb} MB"));
        }
        if let Some(s) = pr.started {
            nums.push(format!("{s:.1} s"));
        }
        if !nums.is_empty() {
            job.append(&format!("  {}", nums.join(" · ")), 0.0, fmt(p.muted));
        }
        let mut tip = String::from("A native Rust app: no web engine inside");
        if let Some(mb) = pr.mb {
            tip += &format!("\nMemory in use: {mb} MB{}", if crate::hood::PEAK { " (peak)" } else { "" });
        }
        if let Some(c) = pr.cpu {
            tip += &format!("\nCPU: {c:.1}%");
        }
        if let Some(s) = pr.started {
            tip += &format!("\nStarted in {s:.2} s");
        }
        tip += "\nClick for more";
        let label = ui.add(egui::Label::new(job).sense(Sense::click())).on_hover_text(tip);
        let (r, cog) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
        icons::glyph(ui.painter(), r, Glyph::Cog, p.accent);
        if label.hovered() || cog.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        label.clicked() || cog.clicked()
    }

    fn hood_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.hood_open {
            return;
        }
        // Keep the numbers live while it's open.
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let pr = &self.probe;
        let size = std::env::current_exe().ok().and_then(|e| std::fs::metadata(e).ok()).map(|m| m.len());
        modal(ctx, "hood", |ui| {
            ui.set_width(470.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                icons::glyph(ui.painter(), r, Glyph::Cog, p.accent);
                ui.label(RichText::new("Under the hood").size(18.0).strong());
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Tidyfold is a native Rust app. No Electron, no web engine, no garbage collector: the window is drawn \
                     straight on the graphics card, files are read on background threads so it never freezes, and it sleeps \
                     when nothing changes, using no CPU at rest.",
                )
                .color(p.text),
            );
            ui.add_space(10.0);
            egui::Grid::new("hood-stack").num_columns(2).spacing([24.0, 5.0]).show(ui, |ui| {
                for (what, how) in [
                    ("Window", "egui + eframe (OpenGL)"),
                    ("Pictures", "the image crate: pure Rust decoders"),
                    ("Search", "its own name index, in memory"),
                    ("Files", "Rust's standard library, on background threads"),
                ] {
                    ui.label(RichText::new(what).color(p.muted));
                    ui.label(RichText::new(how).monospace().size(12.0));
                    ui.end_row();
                }
            });
            ui.add_space(12.0);
            let mono = |t: String| RichText::new(t).monospace().size(12.0);
            egui::Grid::new("hood-numbers").num_columns(3).striped(true).spacing([24.0, 6.0]).show(ui, |ui| {
                ui.label("");
                ui.label(RichText::new("Tidyfold, now").strong().color(p.accent));
                ui.label(RichText::new("Typical Electron app").strong().color(p.muted));
                ui.end_row();
                let dash = || "–".to_string();
                ui.label(if crate::hood::PEAK { "Memory (peak)" } else { "Memory" });
                ui.label(mono(pr.mb.map_or_else(dash, |m| format!("{m} MB"))));
                ui.label(mono("400 to 900 MB".into()).color(p.muted));
                ui.end_row();
                ui.label("CPU right now");
                ui.label(mono(pr.cpu.map_or_else(|| "measuring…".to_string(), |c| format!("{c:.1}%"))));
                ui.label(mono("varies".into()).color(p.muted));
                ui.end_row();
                ui.label("Start-up");
                ui.label(mono(pr.started.map_or_else(dash, |s| format!("{s:.2} s"))));
                ui.label(mono("3 to 10 s".into()).color(p.muted));
                ui.end_row();
                ui.label("App size");
                ui.label(mono(size.map_or_else(dash, time::size)));
                ui.label(mono("100 to 300 MB".into()).color(p.muted));
                ui.end_row();
                ui.label("Processes");
                ui.label(mono("1".into()));
                ui.label(mono("4 to 8".into()).color(p.muted));
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new("Tidyfold's numbers are measured live on this computer; CPU is its share of one core. The Electron column is a rough guide, not a measurement.")
                    .size(11.5)
                    .color(p.muted),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Source code").on_hover_text(REPO_URL).clicked() {
                    open_path(Path::new(REPO_URL));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        });
        if close {
            self.hood_open = false;
        }
    }

    fn about_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        if !self.about {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        modal(ctx, "about", |ui| {
            ui.set_width(340.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(icons::TILE), Sense::hover());
                icons::paint(ui.painter(), r, Kind::Folder, "", p);
                ui.add_space(6.0);
                ui.label(RichText::new(crate::APP_NAME).size(20.0).strong());
                ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(p.muted));
                ui.add_space(8.0);
                ui.label("Your files, tidy and findable. Free and open source, made in Rust.");
                ui.add_space(14.0);
                let wide = vec2(240.0, 34.0);
                let star = Button::new(RichText::new("Star on GitHub").color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(wide);
                if ui.add(star).on_hover_text(REPO_URL).clicked() {
                    open_path(Path::new(REPO_URL));
                }
                ui.add_space(4.0);
                if ui.add(Button::new("Buy me a coffee").min_size(wide)).on_hover_text(COFFEE_URL).clicked() {
                    open_path(Path::new(COFFEE_URL));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    // Centre the row of small links.
                    ui.add_space(((ui.available_width() - 220.0) / 2.0).max(0.0));
                    for (label, url) in [("Website", SITE_URL.to_string()), ("Report a problem", format!("{REPO_URL}/issues/new/choose"))] {
                        if ui.add(egui::Link::new(RichText::new(label).color(p.accent))).clicked() {
                            open_path(Path::new(&url));
                        }
                        ui.add_space(12.0);
                    }
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - 290.0) / 2.0).max(0.0));
                    ui.checkbox(&mut self.check_updates, "Tell me about new versions")
                        .on_hover_text("Once a day, asks GitHub for the latest version number. Sends nothing about your files.");
                    let busy = self.update_rx.is_some();
                    if ui.add_enabled(!busy, Button::new(if busy { "Checking…" } else { "Check now" })).clicked() {
                        self.check_for_update(ui.ctx(), true);
                    }
                });
                ui.add_space(8.0);
                ui.label(RichText::new("MIT license").size(11.5).color(p.muted));
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.about = false;
        }
    }

    fn trash_view(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context) {
        let mut restore = None;
        let mut forever = None;
        // While "Delete forever" waits for an answer or runs, the list stays as it is.
        let busy = self.forever.is_some() || self.forever_rx.is_some() || self.trash_list_rx.is_some();
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 24, right: 24, top: 8, bottom: 0 })).show(
            ui,
            |ui| {
                let Some(list) = &self.trash_items else {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Looking in the Trash…").color(p.muted));
                    });
                    return;
                };
                let q = self.search.trim().to_lowercase();
                let shown: Vec<&crate::trash::Item> = list.iter().filter(|t| q.is_empty() || t.name.to_lowercase().contains(&q)).collect();
                let total: u64 = list.iter().map(|t| t.size).sum();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Trash").size(22.0));
                        let line = if list.is_empty() {
                            "Empty".to_string()
                        } else {
                            format!("{} · {} · newest first", count(list.len(), "item"), time::size(total))
                        };
                        ui.label(RichText::new(line).color(p.muted));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !list.is_empty() && ui.add_enabled(!busy, Button::new("Empty Trash…")).clicked() {
                            forever = Some(list.clone());
                        }
                    });
                });
                ui.add_space(10.0);
                if list.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new("Nothing in the Trash").color(p.muted)));
                    return;
                }
                if shown.is_empty() {
                    ui.label(RichText::new("Nothing in the Trash matches your search").color(p.muted));
                    return;
                }
                let rh = 52.0;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, rh, shown.len(), |ui, range| {
                    for item in &shown[range] {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), rh), Sense::hover());
                        let painter = ui.painter_at(rect);
                        let hot = resp.hovered() || ui.rect_contains_pointer(rect);
                        if hot {
                            painter.rect_filled(rect, CornerRadius::same(10), p.hover);
                        }
                        let kind = if item.is_dir { Kind::Folder } else { crate::kinds::of(&item.original, false) };
                        let icon = Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), egui::Vec2::splat(icons::ROW));
                        icons::paint(&painter, icon, kind, &crate::kinds::ext(&item.original), p);
                        let x = rect.left() + 58.0;
                        painter.text(pos2(x, rect.center().y - 9.0), Align2::LEFT_CENTER, &item.name, FontId::proportional(14.5), p.text);
                        let from = item.original.parent().map(|d| d.display().to_string()).unwrap_or_default();
                        let when = item.deleted.replacen('T', " ", 1);
                        let when = when.get(..16).unwrap_or(&when);
                        painter.text(
                            pos2(x, rect.center().y + 10.0),
                            Align2::LEFT_CENTER,
                            format!("From {from} · deleted {when}"),
                            FontId::proportional(11.5),
                            p.muted,
                        );
                        painter.text(
                            pos2(rect.right() - 16.0, rect.center().y),
                            Align2::RIGHT_CENTER,
                            time::size(item.size),
                            FontId::proportional(13.0),
                            p.muted,
                        );
                        if hot {
                            let mut b = rect;
                            b.set_right(rect.right() - 100.0);
                            b.set_left(b.right() - 240.0);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(b).layout(Layout::right_to_left(Align::Center)), |ui| {
                                ui.add_enabled_ui(!busy, |ui| {
                                    if ui.button("Delete forever…").clicked() {
                                        forever = Some(vec![(*item).clone()]);
                                    }
                                    if ui.button("Restore").on_hover_text(format!("Back to {from}")).clicked() {
                                        restore = Some((*item).clone());
                                    }
                                });
                            });
                        }
                    }
                });
            },
        );
        if let Some(item) = restore {
            match crate::trash::restore(&item) {
                Ok(to) => {
                    if let Some(list) = &mut self.trash_items {
                        list.retain(|t| t.stored != item.stored);
                    }
                    self.say(format!("Restored to {}", to.parent().unwrap_or(&to).display()), false, ctx);
                    self.check_space(ctx);
                }
                Err(e) => {
                    self.say(e, false, ctx);
                    self.relist_trash = true;
                }
            }
        }
        if forever.is_some() {
            self.forever = forever;
        }
    }

    /// The only place anything is deleted for good, so it always asks first.
    fn forever_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        let Some(items) = self.forever.clone() else { return };
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut go = false;
        modal(ctx, "forever", |ui| {
            let title = match items.as_slice() {
                [one] => format!("Delete “{}” forever?", one.name),
                _ => format!("Delete all {} forever?", count(items.len(), "item")),
            };
            ui.label(RichText::new(title).size(16.0).strong());
            ui.add_space(6.0);
            let size = time::size(items.iter().map(|t| t.size).sum());
            ui.label(RichText::new(format!("This frees {size} and can't be undone.")).color(p.muted));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let label = RichText::new("Delete forever").color(Color32::WHITE).strong();
                if ui.add(Button::new(label).fill(Color32::from_rgb(0xb4, 0x3c, 0x32))).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        if go {
            let (tx, rx) = channel();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let errors: Vec<String> = items.iter().filter_map(|t| crate::trash::delete_forever(t).err()).collect();
                let _ = tx.send(errors);
                c.request_repaint();
            });
            self.forever_rx = Some(rx);
            if let Some(list) = &mut self.trash_items {
                list.retain(|t| !self.forever.as_ref().is_some_and(|f| f.iter().any(|x| x.stored == t.stored)));
            }
        }
        if go || close {
            self.forever = None;
        }
    }

    fn uninstall_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        let Some(app) = self.uninstall.clone() else { return };
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        modal(ctx, "uninstall", |ui| {
            ui.label(RichText::new(format!("Uninstall {}", app.name)).size(16.0).strong());
            ui.add_space(6.0);
            ui.label(RichText::new("Removing an app needs your password. Run this in a terminal:").color(p.muted));
            ui.add_space(6.0);
            if !app.also.is_empty() {
                ui.label(RichText::new(format!("This also removes: {}", app.also.join(", "))).color(p.text));
                ui.add_space(6.0);
            }
            if let Some(cmd) = app.uninstall_command() {
                Frame::new().fill(p.panel).corner_radius(6).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.label(RichText::new(&cmd).monospace());
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy command").clicked() {
                        ctx.copy_text(cmd.clone());
                        self.say("Copied the command".into(), false, ctx);
                        close = true;
                    }
                    let software = ["gnome-software", "plasma-discover"].into_iter().find(|s| has_program(s));
                    if let Some(sw) = software {
                        if ui.button("Open in Software").clicked() {
                            let id = app.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                            let mut c = std::process::Command::new(sw);
                            if sw == "gnome-software" {
                                c.arg(format!("--details={id}"));
                            }
                            let _ = c.spawn();
                            close = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            }
        });
        if close {
            self.uninstall = None;
        }
    }

    fn rename_many_dialog(&mut self, ctx: &egui::Context, p: &Pal, enter: bool, esc: bool) {
        let Some(r) = &mut self.rename_many else { return };
        let names: Vec<String> = r.paths.iter().map(|p| file_name(p)).collect();
        let how = if r.number {
            fsops::Renaming::Number { base: r.base.clone(), start: r.start.trim().parse().unwrap_or(1) }
        } else {
            fsops::Renaming::Replace { find: r.find.clone(), with: r.with.clone() }
        };
        let new = fsops::plan_names(&names, &r.dirs, &how);
        let changes = names.iter().zip(&new).filter(|(a, b)| a != b).count();
        let problem = match &r.checked {
            Some((names, answer)) if *names == new => answer.clone(),
            _ => {
                let answer = fsops::check_renaming(&r.paths, &new).err();
                r.checked = Some((new.clone(), answer.clone()));
                answer
            }
        };
        let (mut ok, mut cancel) = (false, false);
        modal(ctx, "rename-many", |ui| {
            ui.set_min_width(420.0);
            ui.label(RichText::new(format!("Rename {} items", names.len())).size(17.0).strong());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut r.number, false, "Replace text");
                ui.selectable_value(&mut r.number, true, "Number them");
            });
            ui.add_space(6.0);
            egui::Grid::new("rename-many-fields").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                if r.number {
                    ui.label("Name");
                    let e = ui.add(TextEdit::singleline(&mut r.base).desired_width(260.0));
                    if std::mem::take(&mut r.first) {
                        e.request_focus();
                    }
                    ui.end_row();
                    ui.label("Start at");
                    ui.add(TextEdit::singleline(&mut r.start).desired_width(60.0));
                    ui.end_row();
                } else {
                    ui.label("Find");
                    let e = ui.add(TextEdit::singleline(&mut r.find).desired_width(260.0).hint_text("text in the names"));
                    if std::mem::take(&mut r.first) {
                        e.request_focus();
                    }
                    ui.end_row();
                    ui.label("Replace with");
                    ui.add(TextEdit::singleline(&mut r.with).desired_width(260.0));
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            // A preview of the first few, so there are no surprises.
            Frame::new().fill(p.panel).corner_radius(6).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                for (a, b) in names.iter().zip(&new).take(6) {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(a).color(p.muted).size(12.0)).truncate());
                        ui.label(RichText::new("›").color(p.muted).size(13.0));
                        ui.add(egui::Label::new(RichText::new(b).size(12.0).color(if a == b { p.muted } else { p.text })).truncate());
                    });
                }
                if names.len() > 6 {
                    ui.label(RichText::new(format!("and {} more", names.len() - 6)).color(p.muted).size(12.0));
                }
            });
            if let Some(e) = problem.as_ref().or(self.dialog_error.as_ref()) {
                ui.add_space(4.0);
                ui.label(RichText::new(fsops::plain(e)).color(p.danger).size(12.0));
            }
            ui.add_space(8.0);
            (ok, cancel) = buttons(ui, p, &format!("Rename {changes}"));
        });
        if (ok || enter) && problem.is_none() && changes > 0 {
            match fsops::rename_many(&r.paths, &new) {
                Ok(done) => {
                    let pairs: Vec<(PathBuf, PathBuf)> =
                        r.paths.iter().cloned().zip(done.iter().cloned()).filter(|(a, b)| a != b).collect();
                    // Undo renames by text, so names that aren't valid text make it not undoable.
                    if pairs.iter().all(|(a, _)| a.file_name().is_some_and(|n| n.to_str().is_some())) {
                        self.undo.push(Undo::Renamed(pairs));
                    }
                    self.rename_many = None;
                    self.mark_changed();
                    self.reload();
                    self.selected = done.into_iter().collect();
                    self.say(format!("Renamed {}", count(changes, "item")), true, ctx);
                }
                Err(e) => self.dialog_error = Some(e),
            }
        } else if cancel || esc {
            self.rename_many = None;
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, p: &Pal) {
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        // Rename.
        if let Some((path, name, first)) = &mut self.rename {
            let (mut ok, mut cancel) = (false, false);
            modal(ctx, "rename", |ui| {
                ui.label(RichText::new("Rename").size(17.0).strong());
                ui.add_space(6.0);
                let edit = ui.add(TextEdit::singleline(name).desired_width(320.0));
                if *first {
                    edit.request_focus();
                    // Select the name without its extension, like every desktop does.
                    if let Some(mut state) = TextEdit::load_state(ui.ctx(), edit.id) {
                        let stem = name.rfind('.').filter(|&i| i > 0 && !path.is_dir()).unwrap_or(name.len());
                        let end = name[..stem].chars().count();
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(end),
                        )));
                        state.store(ui.ctx(), edit.id);
                    }
                    *first = false;
                }
                if let Some(e) = &self.dialog_error {
                    ui.label(RichText::new(fsops::plain(e)).color(p.danger).size(12.0));
                }
                ui.add_space(8.0);
                (ok, cancel) = buttons(ui, p, "Rename");
            });
            if ok || enter {
                let from = path.clone();
                match fsops::rename(path, name) {
                    Ok(to) => {
                        self.rename = None;
                        // Undo renames by text, so a name that isn't valid text isn't undoable.
                        if to != from && from.file_name().is_some_and(|n| n.to_str().is_some()) {
                            self.undo.push(Undo::Renamed(vec![(from, to.clone())]));
                        }
                        self.mark_changed();
                        self.reload();
                        self.selected = HashSet::from([to.clone()]);
                        self.reveal = Some(to);
                    }
                    Err(e) => self.dialog_error = Some(e),
                }
            } else if cancel || esc {
                self.rename = None;
            }
        }
        self.rename_many_dialog(ctx, p, enter, esc);
        // New folder.
        let here = self.current_dir().map(Path::to_path_buf);
        if let Some((name, first)) = &mut self.new_folder {
            let (mut ok, mut cancel) = (false, false);
            modal(ctx, "newfolder", |ui| {
                ui.label(RichText::new("New folder").size(17.0).strong());
                ui.add_space(6.0);
                let edit = ui.add(TextEdit::singleline(name).desired_width(320.0));
                if *first {
                    edit.request_focus();
                    if let Some(mut state) = TextEdit::load_state(ui.ctx(), edit.id) {
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(name.chars().count()),
                        )));
                        state.store(ui.ctx(), edit.id);
                    }
                    *first = false;
                }
                if let Some(e) = &self.dialog_error {
                    ui.label(RichText::new(fsops::plain(e)).color(p.danger).size(12.0));
                }
                ui.add_space(8.0);
                (ok, cancel) = buttons(ui, p, "Create");
            });
            if ok || enter {
                match here.map(|d| fsops::new_folder(&d, name)) {
                    Some(Ok(to)) => {
                        self.new_folder = None;
                        self.undo.push(Undo::Created(to.clone()));
                        self.reload();
                        self.selected = HashSet::from([to.clone()]);
                        self.reveal = Some(to);
                    }
                    Some(Err(e)) => self.dialog_error = Some(e),
                    None => self.new_folder = None,
                }
            } else if cancel || esc {
                self.new_folder = None;
            }
        }
        // Properties.
        if let Some(props) = &self.props {
            let mut close = false;
            modal(ctx, "props", |ui| {
                ui.set_width(380.0);
                let one = props.paths.len() == 1;
                let first = &props.paths[0];
                let entry = Entry::read(first.clone());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(icons::PEEK), Sense::hover());
                    let kind = if one { entry.as_ref().map_or(Kind::Other, |e| e.kind) } else { Kind::Other };
                    icons::paint(ui.painter(), r, kind, &if one { kinds::ext(first) } else { String::new() }, p);
                    ui.vertical(|ui| {
                        let title = if one { file_name(first) } else { count(props.paths.len(), "item") };
                        ui.label(RichText::new(title).size(16.0).strong());
                        if one {
                            if let Some(e) = &entry {
                                ui.label(
                                    RichText::new(if e.is_dir { "Folder".to_string() } else { format!("{} file", e.kind.label()) })
                                        .color(p.muted),
                                );
                            }
                        }
                    });
                });
                ui.add_space(10.0);
                egui::Grid::new("props-grid").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, k: &str, v: String| {
                        ui.label(RichText::new(k).color(p.muted));
                        ui.add(egui::Label::new(v).wrap());
                        ui.end_row();
                    };
                    let size = match props.size {
                        Some((bytes, files)) if one && entry.as_ref().is_some_and(|e| e.is_dir) => {
                            format!("{} · {}", time::size(bytes), count(files as usize, "file"))
                        }
                        Some((bytes, _)) => format!("{} ({bytes} bytes)", time::size(bytes)),
                        None => "Counting…".into(),
                    };
                    row(ui, "Size", size);
                    if let Some(parent) = first.parent() {
                        row(ui, "Where", parent.display().to_string());
                    }
                    if one {
                        if let Some(e) = &entry {
                            if e.modified > 0 {
                                row(ui, "Modified", format!("{} ({})", time::format_day(e.modified), time::ago(e.modified, time::now())));
                            }
                        }
                        if let Ok(m) = std::fs::metadata(first) {
                            if let Some(c) = m.created().ok().map(time::unix) {
                                row(ui, "Created", time::format_day(c));
                            }
                            row(ui, "Access", if m.permissions().readonly() { "Read only".into() } else { "Read and write".into() });
                        }
                    }
                });
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui.add(Button::new("Close").min_size(vec2(90.0, 30.0))).clicked();
                });
            });
            if close || esc || enter {
                self.props = None;
            }
        }
    }

    /// What the info panel describes: the one picked item, the open folder, or a count.
    fn info_target(&self) -> Target {
        if self.view == View::Clean {
            return match self.clean.as_ref().and_then(|c| c.focus.clone()) {
                Some(path) => Target::One(path),
                None => Target::Nothing,
            };
        }
        let picked = self.picked();
        match picked.as_slice() {
            [one] => Target::One(one.clone()),
            [] => match self.current_dir() {
                Some(d) if self.view != View::Clean => Target::One(d.to_path_buf()),
                _ => Target::Nothing,
            },
            many => Target::Many {
                count: many.len(),
                bytes: self.shown.iter().filter(|e| self.selected.contains(&e.path)).map(|e| e.size).sum(),
            },
        }
    }

    fn info_panel(&mut self, ui: &mut egui::Ui, p: &Pal, target: &Target, actions: &mut Vec<Action>) {
        let show_place = !matches!(self.view, View::Folder(_)) || self.search_all;
        let ask = egui::Panel::right("info")
            .resizable(true)
            .default_size(300.0)
            .min_size(240.0)
            .max_size(480.0)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin { left: 14, right: 12, top: 12, bottom: 8 }))
            .show(ui, |ui| info::panel(ui, p, &self.preview, target, show_place))
            .inner;
        match ask {
            Some(Ask::Open(path)) => actions.push(Action::Open(path)),
            Some(Ask::Reveal(path)) => actions.push(Action::Reveal(path)),
            Some(Ask::QuickLook) => {
                if matches!(target, Target::One(path) if self.selected.contains(path) || self.view == View::Clean) {
                    self.quick = true;
                }
            }
            None => {}
        }
    }

    /// Moves the single selection to the next or previous item (Quick Look's arrows).
    fn select_at(&mut self, at: usize) {
        if self.view == View::Clean {
            return;
        }
        if let Some(e) = self.shown.get(at) {
            let path = e.path.clone();
            self.selected = HashSet::from([path.clone()]);
            self.anchor = Some(at);
            self.cursor = Some(at);
            self.reveal = Some(path);
        }
    }

    /// Shift+arrow: moves the far end of the selection, keeping the anchor where it is.
    fn extend_selection(&mut self, step: i64) {
        if self.view == View::Clean || self.shown.is_empty() {
            return;
        }
        let last = self.shown.len() - 1;
        let anchor = self.anchor.unwrap_or(0).min(last);
        let from = self.cursor.unwrap_or(anchor).min(last);
        let to = (from as i64 + step).clamp(0, last as i64) as usize;
        let (a, b) = if anchor <= to { (anchor, to) } else { (to, anchor) };
        self.selected = self.shown[a..=b].iter().map(|e| e.path.clone()).collect();
        self.anchor = Some(anchor);
        self.cursor = Some(to);
        self.reveal = Some(self.shown[to].path.clone());
    }

    fn step_selection(&mut self, step: i64) {
        if self.view == View::Clean {
            if let Some(c) = &mut self.clean {
                c.step(step);
            }
            return;
        }
        if self.in_safe() {
            return self.safe.step(step, &self.search);
        }
        let n = self.shown.len() as i64;
        if n == 0 {
            return;
        }
        let cur = self.shown.iter().position(|e| self.selected.contains(&e.path)).map_or(-1, |i| i as i64);
        let next = (cur + step).rem_euclid(n) as usize;
        let path = self.shown[next].path.clone();
        self.selected = HashSet::from([path.clone()]);
        self.anchor = Some(next);
        self.cursor = Some(next);
        self.reveal = Some(path);
    }

    fn screenshot(&mut self, ctx: &egui::Context) {
        if self.shot.is_none() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        if self.frame == 8 {
            if let Ok(name) = std::env::var("TIDYFOLD_SELECT") {
                if let Some(e) = self.shown.iter().find(|e| e.name == name) {
                    self.selected = HashSet::from([e.path.clone()]);
                    self.quick = std::env::var("TIDYFOLD_QUICK").is_ok();
                }
            }
        }
        self.safe.pose(ctx, self.frame);
        self.watch.pose(ctx, self.frame);
        self.photos.pose(ctx, self.frame);
        let loading = matches!(self.preview.content(), Some(crate::preview::Content::Loading));
        let settled = self.index_rx.is_none()
            && self.apps_rx.is_none()
            && self.clean.as_ref().is_none_or(Clean::ready)
            && !loading
            && (self.view != View::Map || self.map.as_ref().is_some_and(|m| m.ready()))
            && self.safe.settled()
            && self.watch.settled()
            && (self.view != View::Photos || self.photos.settled() && self.frame > 240);
        // Settled for a few frames, so a picture that has just arrived is drawn too.
        let calm = ctx.data_mut(|d| {
            let calm: &mut u32 = d.get_temp_mut_or_default(egui::Id::unique("shot-calm"));
            *calm = if settled { *calm + 1 } else { 0 };
            *calm
        });
        if self.frame < 30 || calm < 5 {
            ctx.request_repaint();
            return;
        }
        // Let fades and Quick Look's opening finish, so nothing is caught half-drawn.
        let ql = !self.quick || ctx.animate_bool_with_time(egui::Id::unique("ql-open"), true, theme::anim(0.16)) >= 1.0;
        if self.preview.fade(ctx) < 1.0 || !ql {
            return;
        }
        if self.view == View::Clean {
            if let Some(c) = &mut self.clean {
                if std::env::var("TIDYFOLD_OPEN").is_ok() && c.open.is_none() {
                    c.open = Some(crate::clean::Section::Duplicates);
                    return;
                }
                if let (Ok(name), None) = (std::env::var("TIDYFOLD_SELECT"), &c.focus) {
                    if let Some(found) = c.order().into_iter().find(|p| file_name(p) == name) {
                        c.focus = Some(found);
                        self.quick = std::env::var("TIDYFOLD_QUICK").is_ok();
                        return;
                    }
                }
                if c.focus.is_some() && self.preview.path() != c.focus.as_deref() {
                    return;
                }
            }
        }
        self.capture(ctx);
    }

    fn capture(&mut self, ctx: &egui::Context) {
        let Some(path) = self.shot.take() else { return };
        crate::widgets::capture(ctx, path);
    }
}

impl App {
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.frame += 1;
        self.probe.tick();
        self.poll(&ctx);
        let news = self.safe.poll(&ctx, self.prefs.lock_minutes);
        if news.changed {
            self.mark_changed();
            self.check_space(&ctx);
            self.reload();
        }
        if let Some(text) = news.say {
            self.say(text, false, &ctx);
        }
        if let Some(copy) = news.open {
            open_path(&copy);
        }
        // Coming back to the window: the files may have changed meanwhile (event-driven, no polling).
        let focused = ctx.input(|i| i.focused);
        // The window's first focus comes right after start, when all of this has just been read.
        let just_started = crate::hood::START.get().is_some_and(|t| t.elapsed().as_secs() < 2);
        if focused && !self.was_focused && !just_started {
            self.drives = places::drives();
            self.check_space(&ctx);
            self.relist_trash = true;
            self.rescan_apps = self.view == View::Apps;
            if matches!(self.view, View::Folder(_)) {
                self.reload();
            }
        }
        self.was_focused = focused;
        self.note_seen();
        if self.cinema.open() {
            match self.cinema.ui(ui) {
                Some(crate::player::Ask::Elsewhere(f)) => {
                    self.cinema.close(&ctx);
                    open_path(&f);
                }
                Some(crate::player::Ask::Say(text)) => self.say(text, false, &ctx),
                None => {}
            }
            crate::mpv::tidy_up(ui.painter());
            if self.shot.is_some() && self.cinema.posed(&ctx) {
                self.capture(&ctx);
            }
            return;
        }
        if self.trash_rx.is_none() && !self.trash_next.is_empty() {
            let next = std::mem::take(&mut self.trash_next);
            self.start_trash(&ctx, next);
        }
        if self.photos.viewing() {
            let ask = self.photos.view(ui);
            self.photo_ask(&ctx, ask);
            // A picture of the viewer itself, once the photo is there.
            if self.shot.is_some() {
                ctx.request_repaint();
                if self.photos.settled() && self.frame > 120 {
                    self.capture(&ctx);
                }
            }
            return;
        }
        if self.index_stale
            && self.index_rx.is_none()
            && (self.view != View::Clean || self.clean.as_ref().is_some_and(|c| c.stale))
            && !matches!(self.view, View::Folder(_))
        {
            self.start_index(&ctx);
        }
        let p = theme::pal(&ctx);
        self.thumbs.begin_frame();
        let mut actions = self.keys(&ctx);
        self.sidebar(ui, &p, &mut actions);
        self.update_bar(ui, &p);
        self.tab_bar(ui, &p);
        self.toolbar(ui, &p, &mut actions);
        self.status(ui, &p, &mut actions);
        let target = self.info_target();
        let want = match &target {
            Target::One(path) if self.show_info || self.quick => Some(path.clone()),
            _ => None,
        };
        self.preview.want(want.as_deref(), &ctx);
        if self.show_info
            && !matches!(self.view, View::Apps | View::Trash | View::Safe | View::Watch | View::Photos | View::Map)
            && (self.view != View::Clean || matches!(target, Target::One(_)))
        {
            self.info_panel(ui, &p, &target, &mut actions);
        }
        // A newly opened place fades in, over a background that is there from the start.
        ui.painter().rect_filled(ui.available_rect_before_wrap(), CornerRadius::ZERO, p.bg);
        ui.set_opacity(0.25 + 0.75 * appear(&ctx, egui::Id::unique("place-in"), self.visit, 0.18));
        if self.view == View::Clean {
            let mut trash_paths = None;
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 24, right: 24, top: 8, bottom: 0 }))
                .show(ui, |ui| {
                    match &mut self.clean {
                        Some(c) => {
                            let space = self.space.get(&places::home()).copied();
                            if let Some(paths) = c.ui(ui, &p, self.index.is_some(), self.trash_rx.is_some(), &mut self.thumbs, space) {
                                trash_paths = Some(paths);
                            }
                            if let Some(path) = c.reveal.take() {
                                actions.push(Action::Reveal(path));
                            }
                            if std::mem::take(&mut c.map) {
                                actions.push(Action::Go(View::Map));
                            }
                            if c.stale && self.index_rx.is_none() && !self.index_stale {
                                // Undo brought files back: look again.
                                c.stale = false;
                                self.index_stale = true;
                            }
                        }
                        None => {
                            ui.add_space(40.0);
                            ui.vertical_centered(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Looking through your files…").color(p.muted));
                            });
                        }
                    }
                });
            if let Some(paths) = trash_paths {
                self.start_trash(&ctx, paths);
            }
        } else if self.view == View::Map && !(self.search_all && !self.search.trim().is_empty()) {
            self.map_view(ui, &p, &mut actions);
        } else if self.view == View::Apps && !(self.search_all && !self.search.trim().is_empty()) {
            self.apps_view(ui, &p, &ctx);
        } else if self.view == View::Trash && !(self.search_all && !self.search.trim().is_empty()) {
            self.trash_view(ui, &p, &ctx);
        } else if self.in_safe() {
            let search = self.search.clone();
            self.safe.ui(ui, &p, &search);
        } else if self.view == View::Watch && !(self.search_all && !self.search.trim().is_empty()) {
            self.cinema.resume = self.prefs.resume;
            self.cinema.read_ahead = self.prefs.read_ahead;
            self.watch.read_ahead = self.prefs.read_ahead;
            (self.watch.posters.off, self.watch.high_quality) = (!self.prefs.posters, self.prefs.high_quality);
            let marks = self.cinema.marks();
            let focus = std::mem::take(&mut self.focus_search);
            let videos = self.index.as_ref().map(|i| i.files.as_slice());
            match self.watch.ui(ui, &p, videos, &marks, (&mut self.search, focus), &mut self.thumbs) {
                Some(crate::watch::Ask::Play(list, at)) => {
                    self.cinema.resume = self.prefs.resume;
                    self.cinema.play(&ctx, list, at);
                }
                Some(crate::watch::Ask::Forget(key)) => self.cinema.forget_one(&key),
                // Here the whole computer is indexed anyway.
                Some(crate::watch::Ask::Local) => {}
                Some(crate::watch::Ask::Say(text)) => self.say(text, false, &ctx),
                None => {}
            }
        } else if self.view == View::Photos && !(self.search_all && !self.search.trim().is_empty()) {
            let search = self.search.clone();
            let ask = self.photos.ui(ui, &p, self.index.as_ref(), &search, &mut self.thumbs);
            self.photo_ask(&ctx, ask);
        } else {
            self.files(ui, &p, &mut actions);
        }
        self.dialogs(&ctx, &p);
        let (enter, esc) = ctx.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        self.clash_dialog(&ctx, &p, esc);
        self.activity_dialog(&ctx, &p, esc);
        actions.extend(self.palette_dialog(&ctx, &p, enter, esc));
        // Files dropped here from another app are copied, never taken from it.
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| p.is_absolute()).collect());
        if let (false, Some(dir)) = (dropped.is_empty(), self.current_dir()) {
            actions.push(Action::Drop(dir.to_path_buf(), dropped, true));
        }
        if let Some(size) = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size() * ctx.zoom_factor()) {
            self.window = Some((size.x.round() as u32, size.y.round() as u32));
        }
        self.uninstall_dialog(&ctx, &p);
        self.forever_dialog(&ctx, &p);
        self.about_dialog(&ctx, &p);
        self.settings_dialog(&ctx, &p);
        // Switched off while it was open.
        if (self.view == View::Watch && !self.prefs.player) || (self.view == View::Photos && !self.prefs.photos) {
            self.go(View::Folder(crate::places::home()));
        }
        self.hood_dialog(&ctx, &p);
        if !self.quick {
            ctx.animate_bool_with_time(egui::Id::unique("ql-open"), false, 0.0);
        }
        if self.quick {
            match (&target, self.preview.path()) {
                (Target::One(path), Some(shown)) if shown == path => {
                    let order: Vec<PathBuf> = match (&self.view, &self.clean) {
                        (View::Clean, Some(c)) => c.order(),
                        _ => self.shown.iter().map(|e| e.path.clone()).collect(),
                    };
                    let n = order.len();
                    let i = order.iter().position(|e| e == path).unwrap_or(0);
                    let open = ctx.animate_bool_with_time(egui::Id::unique("ql-open"), true, theme::anim(0.16));
                    if info::quick_look(&ctx, &p, &self.preview, path, (i, n), open) {
                        self.quick = false;
                    }
                }
                (Target::One(_), _) => {}
                _ => self.quick = false,
            }
        }
        for a in actions {
            self.act(&ctx, a);
        }
        drag_label(&ctx, &p);
        self.save_settings();
        if std::mem::take(&mut self.recheck_preview) {
            self.preview.refresh(&ctx);
        }
        if self.view == View::Clean && self.clean.is_none() && self.index.is_some() {
            self.start_clean(&ctx);
        }
        crate::mpv::tidy_up(ui.painter());
        self.screenshot(&ctx);
    }
}

impl eframe::App for App {
    /// Screenshot mode ignores the real mouse, so a pointer resting over the window can't leave a
    /// hover or a tooltip in the picture.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // egui draws letters into one picture as wide as the graphics card allows (16,384 pixels
        // on most), and holds it twice. This width fits every letter in use and saves megabytes.
        raw.max_texture_side = raw.max_texture_side.map(|side| side.min(2048));
        if self.shot.is_some() {
            raw.events.retain(|e| {
                !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. })
            });
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        crate::cursor::settle(ui.ctx());
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.cinema.shut();
        self.note_seen();
        crate::ahead::finish();
        if let Some(gl) = gl {
            crate::mpv::finish(gl);
        }
        self.index_stop.store(true, Ordering::Relaxed);
        if self.window != self.saved.window && std::env::var_os("TIDYFOLD_SHOT").is_none() {
            let mut disk = crate::settings::Settings::load();
            disk.window = self.window;
            disk.save();
        }
        if let Some(c) = &self.clean {
            c.stop();
        }
        self.safe.close();
        // Closing mid-copy: stop, and wait for the current file so nothing is left half-written
        // under its real name (the half-made copy is removed).
        if let Some(job) = &self.paste_job {
            job.progress.stop.store(true, Ordering::Relaxed);
            let _ = job.rx.recv_timeout(std::time::Duration::from_secs(60));
        }
    }
}

// ---------- small helpers ----------

fn rec_entry(f: &FileRec) -> Entry {
    Entry {
        name: file_name(&f.path),
        path: f.path.clone(),
        is_dir: f.kind == Kind::Folder,
        size: f.size,
        modified: f.modified,
        kind: f.kind,
        hidden: false,
    }
}

fn index_file() -> PathBuf {
    crate::places::data().join("index")
}

/// A folder's name as people know it: Home, Computer, or its own.
pub fn place_name(p: &Path) -> String {
    if p == places::home() {
        "Home".into()
    } else if p == places::root() {
        "Computer".into()
    } else {
        file_name(p)
    }
}

fn view_title(v: &View) -> String {
    match v {
        View::Folder(f) => place_name(f),
        View::Category(c) => c.label().into(),
        View::Clean => "Clean".into(),
        View::Apps => "Apps".into(),
        View::Safe => "Safe folder".into(),
        View::Map => "Space".into(),
        View::Watch => "Movies".into(),
        View::Photos => "Photos".into(),
        View::Trash => "Trash".into(),
    }
}

pub fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn hover_text(e: &Entry) -> String {
    let mut s = e.name.clone();
    if !e.is_dir {
        s += &format!("\n{} · {}", e.kind.label(), time::size(e.size));
    }
    if e.modified > 0 {
        s += &format!("\nModified {}", time::format_day(e.modified));
    }
    s
}

/// Grid labels: at most two lines, the middle elided so the extension stays visible.
fn two_lines(name: &str, per_line: usize) -> String {
    let n = name.chars().count();
    if n <= per_line * 2 {
        return name.to_string();
    }
    let head: String = name.chars().take(per_line * 2 - 8).collect();
    let tail: String = name.chars().skip(n - 6).collect();
    format!("{head}…{tail}")
}

/// Opens the system's terminal in `dir`: the first one found of the usual ones, each told where
/// to start in its own way (and started there too, for those that only look at that).
fn open_terminal(dir: &Path) -> Result<(), String> {
    use std::process::Command;
    #[cfg(target_os = "macos")]
    let tries: Vec<Command> = {
        let mut c = Command::new("open");
        c.args(["-a", "Terminal"]).arg(dir);
        vec![c]
    };
    #[cfg(windows)]
    let tries: Vec<Command> = {
        use std::os::windows::process::CommandExt;
        let mut wt = Command::new("wt.exe");
        // `-d .` with the folder as the working directory: wt reads `;` in its arguments as a
        // command separator, so the folder's name never goes on its command line.
        wt.args(["-d", "."]);
        let mut cmd = Command::new("cmd.exe");
        cmd.arg("/K").creation_flags(0x0000_0010); // a new console window
        vec![wt, cmd]
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let tries: Vec<Command> = {
        let d = dir.as_os_str();
        let with = |prog: &str, flag: &[&str]| {
            let mut c = Command::new(prog);
            c.args(flag).arg(d);
            c
        };
        let mut v = Vec::new();
        // The terminal the person chose, when their desktop says.
        if let Some(t) = std::env::var_os("TERMINAL") {
            v.push(Command::new(t));
        }
        v.push(with("gnome-terminal", &["--working-directory"]));
        v.push(with("kgx", &["--working-directory"]));
        v.push(with("konsole", &["--workdir"]));
        v.push(with("xfce4-terminal", &["--working-directory"]));
        v.push(with("kitty", &["--directory"]));
        v.push(with("alacritty", &["--working-directory"]));
        v.push(with("wezterm", &["start", "--cwd"]));
        v.push(with("foot", &["-D"]));
        v.push(Command::new("x-terminal-emulator"));
        v.push(Command::new("xterm"));
        v
    };
    for mut c in tries {
        if c.current_dir(dir).spawn().is_ok() {
            return Ok(());
        }
    }
    Err("Couldn't find a terminal to open".into())
}

/// Whether a program is on the PATH.
fn has_program(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(name).is_file()))
}

/// Opens a file with the app the system picked for it (no extra crate).
const REPO_URL: &str = "https://github.com/saikatnjm/tidyfold";
/// The author's app locker: a whole app behind a PIN, which isn't a file manager's job.
pub const LOCKDOT_URL: &str = "https://saikatnjm.github.io/Lockdot/";
const COFFEE_URL: &str = "https://buymeacoffee.com/njmsaikat";
const SITE_URL: &str = "https://tidyfold.pages.dev";

/// Another Tidyfold window, showing `dir` (each window is its own small process).
pub fn open_window(dir: &Path) {
    let Ok(exe) = std::env::current_exe() else { return };
    // After an update replaced the program, Linux names the running one "… (deleted)": start
    // the new one at the same place.
    let exe = match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => exe,
    };
    if let Ok(mut child) = std::process::Command::new(exe).arg(dir).stdout(std::process::Stdio::null()).spawn() {
        // Collect it when it closes, so it doesn't linger as a zombie process.
        std::thread::spawn(move || child.wait());
    }
}

/// Draws a thumbnail fitted inside `area`, with rounded corners and a hairline edge. Returns
/// where it landed.
pub fn paint_thumb(painter: &egui::Painter, area: Rect, tex: &egui::TextureHandle, p: &Pal) -> Rect {
    let size = tex.resolution_vec2();
    let scale = (area.width() / size.x).min(area.height() / size.y);
    let r = Rect::from_center_size(area.center(), size * scale);
    let round = CornerRadius::same(if area.height() > 30.0 { 6 } else { 3 });
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    // A light backing: a dark logo on a transparent background would vanish into the dark theme
    // and look like an empty box. Photos cover it completely.
    painter.rect_filled(r, round, Color32::from_gray(228));
    painter.add(egui::epaint::RectShape::filled(r, round, Color32::WHITE).with_texture(tex.id(), uv));
    painter.rect_stroke(r, round, Stroke::new(1.0, p.line), egui::StrokeKind::Outside);
    r
}

/// A sidebar section's title: a click folds or opens it. True when it's open.
fn section(ui: &mut egui::Ui, p: &Pal, title: &str, folded: &mut u8, bit: u8) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::click());
    if resp.clicked() {
        *folded ^= 1 << bit;
    }
    let open = *folded & (1 << bit) == 0;
    let color = if resp.hovered() { p.text } else { p.muted };
    let at = pos2(rect.left() + 9.0, rect.center().y + 3.0);
    ui.painter().text(at, Align2::LEFT_CENTER, title, FontId::proportional(10.5), color);
    let faint = if open && !resp.hovered() { color.gamma_multiply(0.55) } else { color };
    icons::chevron(ui.painter(), pos2(rect.right() - 14.0, at.y), open, faint);
    resp.on_hover_text(if open { "Click to fold" } else { "Click to open" });
    open
}

/// A button under Clean for one of the optional screens.
fn side_tile(ui: &mut egui::Ui, p: &Pal, width: f32, selected: bool, color: Color32, label: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let fill = if selected {
        p.accent_soft
    } else if resp.hovered() {
        p.hover
    } else {
        p.card
    };
    let edge = Stroke::new(1.0, if selected { p.accent } else { p.line });
    ui.painter().rect(rect, CornerRadius::same(9), fill, edge, egui::StrokeKind::Inside);
    let icon = Rect::from_center_size(rect.left_center() + vec2(20.0, 0.0), vec2(20.0, 16.0));
    ui.painter().rect_filled(icon, CornerRadius::same(4), color);
    let c = icon.center();
    let shape = if label == "Movies" {
        // a screen with a play mark
        vec![c + vec2(-2.8, -4.2), c + vec2(4.4, 0.0), c + vec2(-2.8, 4.2)]
    } else {
        // a picture: a hill, and the sun
        ui.painter().circle_filled(c + vec2(4.5, -3.2), 1.8, Color32::WHITE);
        vec![c + vec2(-7.5, 5.5), c + vec2(-1.5, -2.5), c + vec2(4.5, 5.5)]
    };
    ui.painter().add(egui::Shape::convex_polygon(shape, Color32::WHITE, Stroke::NONE));
    ui.painter().text(rect.left_center() + vec2(37.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(13.5), p.text);
    resp.clicked()
}

/// One sidebar row: coloured marker, label, and an optional quiet value on the right.
fn side_item(ui: &mut egui::Ui, p: &Pal, selected: bool, mark: Mark, color: Color32, label: &str, right: &str) -> bool {
    side_row(ui, p, selected, mark, color, label, right).clicked()
}

/// A thin bar along the bottom of a drive's row: how full it is (red past 90%).
fn usage_line(ui: &egui::Ui, p: &Pal, row: Rect, total: u64, free: u64) {
    let frac = 1.0 - free as f32 / total.max(1) as f32;
    let track = Rect::from_min_max(pos2(row.left() + 32.0, row.bottom() - 4.0), pos2(row.right() - 8.0, row.bottom() - 2.0));
    ui.painter().rect_filled(track, CornerRadius::same(1), p.line);
    let fill = Rect::from_min_size(track.min, vec2(track.width() * frac.clamp(0.0, 1.0), track.height()));
    ui.painter().rect_filled(fill, CornerRadius::same(1), if frac > 0.9 { p.danger } else { p.accent.gamma_multiply(0.8) });
}

fn side_row(ui: &mut egui::Ui, p: &Pal, selected: bool, mark: Mark, color: Color32, label: &str, right: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 27.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, CornerRadius::same(8), p.accent_soft);
    } else if resp.hovered() {
        painter.rect_filled(rect, CornerRadius::same(8), p.hover);
    }
    icons::mark(painter, rect.left_center() + vec2(17.0, 0.0), 15.0, mark, color);
    let text_color = if selected { p.text } else { p.text.gamma_multiply(0.92) };
    // The label gets all the room the text on the right leaves, and ends in "…" when it's longer.
    let right_w = if right.is_empty() || rect.width() < 150.0 {
        0.0
    } else {
        painter.text(rect.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, right, FontId::proportional(11.0), p.muted).width() + 8.0
    };
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), FontId::proportional(13.5), text_color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 40.0 - right_w).max(0.0));
    let text = painter.layout_job(job);
    painter.galley(rect.left_center() + vec2(32.0, -text.size().y / 2.0), text, text_color);
    resp
}

fn tool(ui: &mut egui::Ui, p: &Pal, g: Glyph, enabled: bool, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(7), p.hover);
    }
    icons::glyph(ui.painter(), rect, g, if enabled { p.text } else { p.muted.gamma_multiply(0.5) });
    enabled && resp.on_hover_text(tip).clicked()
}

fn sparkle(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    for (d, r) in [(vec2(0.0, 0.0), 7.0), (vec2(9.0, -8.0), 3.5)] {
        let c = c + d;
        let pts = vec![
            c + vec2(0.0, -r),
            c + vec2(r * 0.25, -r * 0.25),
            c + vec2(r, 0.0),
            c + vec2(r * 0.25, r * 0.25),
            c + vec2(0.0, r),
            c + vec2(-r * 0.25, r * 0.25),
            c + vec2(-r, 0.0),
            c + vec2(-r * 0.25, -r * 0.25),
        ];
        painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

/// A folder files can be dropped on: outlined while they hover, moved (or copied with Ctrl,
/// ⌥ on a Mac) when let go.
fn drop_target(ui: &egui::Ui, resp: &egui::Response, rect: Rect, dir: &Path, p: &Pal, actions: &mut Vec<Action>) {
    if resp.dnd_hover_payload::<Dragged>().is_some_and(|d| !d.0.iter().any(|f| f == dir)) {
        ui.painter().rect_stroke(rect.shrink(1.0), CornerRadius::same(8), Stroke::new(2.0, p.accent), egui::StrokeKind::Inside);
    }
    if let Some(d) = resp.dnd_release_payload::<Dragged>() {
        if d.0.iter().any(|f| f == dir) {
            return; // let go on one of the dragged items itself
        }
        let copy = ui.input(|i| i.modifiers.command || i.modifiers.alt);
        actions.push(Action::Drop(dir.to_path_buf(), d.0.clone(), copy));
    }
}

/// A small label under the pointer while files are dragged.
fn drag_label(ctx: &egui::Context, p: &Pal) {
    let Some(d) = egui::DragAndDrop::payload::<Dragged>(ctx) else { return };
    let Some(at) = ctx.pointer_hover_pos() else { return };
    let copy = ctx.input(|i| i.modifiers.command || i.modifiers.alt);
    let text = format!("{} {}", if copy { "Copy" } else { "Move" }, count(d.0.len(), "item"));
    egui::Area::new(egui::Id::unique("drag-label")).order(egui::Order::Tooltip).fixed_pos(at + vec2(14.0, 10.0)).interactable(false).show(
        ctx,
        |ui| {
            Frame::new().fill(p.accent_deep).corner_radius(6).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
                ui.label(RichText::new(text).color(Color32::WHITE).size(12.0));
            });
        },
    );
}

fn background_menu(ui: &mut egui::Ui, can_paste: bool, in_folder: bool, actions: &mut Vec<Action>) {
    if ui.button("New folder").clicked() {
        actions.push(Action::NewFolder);
        ui.close();
    }
    if ui.add_enabled(can_paste, Button::new("Paste")).clicked() {
        actions.push(Action::Paste);
        ui.close();
    }
    ui.separator();
    if ui.button("Select all").clicked() {
        actions.push(Action::SelectAll);
        ui.close();
    }
    if in_folder {
        if ui.button("Copy path").clicked() {
            actions.push(Action::CopyPath);
            ui.close();
        }
        if ui.button("Open terminal here").clicked() {
            actions.push(Action::Terminal);
            ui.close();
        }
    }
    if ui.button("Properties").clicked() {
        actions.push(Action::Properties);
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every symbol the window draws as text must be in egui's bundled fonts, or it shows as an
    /// empty box (it did: the toast's ✕).
    #[test]
    fn symbols_are_in_the_fonts() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |_| {});
        out.textures_delta.clear();
        let text = "›•…·“”×–—é";
        let missing: String = ctx.fonts_mut(|f| text.chars().filter(|&c| !f.has_glyph(&FontId::proportional(13.0), c)).collect());
        ctx.tex_manager().write().take_delta().clear();
        assert!(missing.is_empty(), "not in the fonts: {missing}");
    }

    #[test]
    fn labels() {
        assert_eq!(count(1, "item"), "1 item");
        assert_eq!(count(3, "file"), "3 files");
        assert_eq!(two_lines("short.txt", 15), "short.txt");
        let long = two_lines("a very long file name indeed that goes on.pdf", 15);
        assert!(long.ends_with("on.pdf") && long.contains('…') && long.chars().count() <= 30);
    }

    #[test]
    fn categories() {
        let dl = Path::new("/h/Downloads");
        let f = |p: &str| FileRec { path: PathBuf::from(p), size: 1, modified: 0, kind: kinds::of(Path::new(p), false) };
        assert!(Cat::Images.holds(&f("/h/a.png"), dl, 0));
        assert!(Cat::Downloads.holds(&f("/h/Downloads/x/a.png"), dl, 0));
        assert!(!Cat::Downloads.holds(&f("/h/a.png"), dl, 0));
        assert!(Cat::Apps.holds(&f("/h/a.deb"), dl, 0) && Cat::Apps.holds(&f("/h/a.zip"), dl, 0));
    }
}
