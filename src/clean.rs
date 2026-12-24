//! The Clean screen: suggestions for freeing space, each a list with checkboxes and a running total.
//! Nothing is picked for you except the extra copies of duplicates, and everything goes to the
//! Trash with Undo.
use crate::icons;
use crate::index::{FileRec, Index};
use crate::kinds::Kind;
use crate::theme::{self, Pal};
use crate::thumbs::Thumbs;
use crate::time;
use eframe::egui::{self, vec2, Align, Button, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

pub const DUPE_MIN: u64 = 100_000;

/// What counts as large or old: chosen in Settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Limits {
    pub large: u64,
    pub download_days: i64,
    pub shot_days: i64,
    pub empty_days: i64,
}

impl Limits {
    pub fn from(p: &crate::settings::Prefs) -> Limits {
        Limits { large: p.large_mb * 1_000_000, download_days: p.download_days, shot_days: p.shot_days, empty_days: p.empty_days }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits::from(&crate::settings::Prefs::default())
    }
}
/// Long lists show this many rows; the rest are still counted and can be picked with "Select all".
const MAX_ROWS: usize = 400;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Duplicates,
    Large,
    OldDownloads,
    OldScreenshots,
    EmptyFolders,
    Caches,
    Installers,
    BrokenLinks,
}

impl Section {
    fn mark(self) -> icons::Mark {
        match self {
            Section::Duplicates => icons::Mark::Copies,
            Section::Large => icons::Mark::Large,
            Section::OldDownloads => icons::Mark::Download,
            Section::OldScreenshots => icons::Mark::Screenshot,
            Section::EmptyFolders => icons::Mark::Folder,
            Section::Caches => icons::Mark::Clock,
            Section::Installers => icons::Mark::Box,
            Section::BrokenLinks => icons::Mark::Document,
        }
    }

    const ALL: [Section; 8] = [
        Section::Duplicates,
        Section::Large,
        Section::Caches,
        Section::OldDownloads,
        Section::Installers,
        Section::OldScreenshots,
        Section::EmptyFolders,
        Section::BrokenLinks,
    ];

    fn title(self) -> &'static str {
        match self {
            Section::Duplicates => "Duplicate files",
            Section::Large => "Large files",
            Section::OldDownloads => "Old downloads",
            Section::OldScreenshots => "Old screenshots",
            Section::EmptyFolders => "Empty folders",
            Section::Caches => "App caches",
            Section::Installers => "Leftover installers",
            Section::BrokenLinks => "Broken shortcuts",
        }
    }

    fn blurb(self, l: &Limits) -> String {
        let days = |n: i64| crate::app::count(n.max(0) as usize, "day");
        match self {
            Section::Duplicates => "Exact copies, checked byte for byte. The original is kept; pick another with “Keep this”.".into(),
            Section::Large => format!("Files over {}", time::size(l.large)),
            Section::OldDownloads => format!("In Downloads, untouched for {}", days(l.download_days)),
            Section::OldScreenshots => format!("Screenshots older than {}", days(l.shot_days)),
            Section::EmptyFolders => format!("Nothing inside, untouched for {}. They free no space, just clutter", days(l.empty_days)),
            Section::Caches => "Files apps keep to be faster, and make again when needed. Hover one to see what it is".into(),
            Section::Installers => "Setup files of apps you already have".into(),
            Section::BrokenLinks => "Shortcuts to files that are gone".into(),
        }
    }

    fn color(self) -> Color32 {
        match self {
            Section::Duplicates => theme::kind_color(Kind::Audio),
            Section::Large => theme::kind_color(Kind::Video),
            Section::OldDownloads => Color32::from_rgb(0xc9, 0x8a, 0x2e),
            Section::OldScreenshots => theme::kind_color(Kind::Image),
            Section::EmptyFolders => theme::kind_color(Kind::Folder),
            Section::Caches => theme::kind_color(Kind::Document),
            Section::Installers => theme::kind_color(Kind::App),
            Section::BrokenLinks => theme::kind_color(Kind::Other),
        }
    }
}

pub struct Clean {
    /// The limits these lists were made with (Settings can change them: then Clean rebuilds).
    pub limits: Limits,
    large: Vec<FileRec>,
    old_downloads: Vec<FileRec>,
    old_shots: Vec<FileRec>,
    empty: Vec<FileRec>,
    broken: Vec<FileRec>,
    /// Caches and leftover installers, found in the background (None: still looking).
    junk: Option<crate::junk::Found>,
    junk_rx: Option<Receiver<crate::junk::Found>>,
    dupes: Option<Vec<Vec<FileRec>>>,
    dupes_rx: Option<Receiver<Vec<Vec<FileRec>>>>,
    stop: Arc<AtomicBool>,
    checked: HashSet<PathBuf>,
    /// Copies the person unticked: never ticked again by a later scan.
    kept: HashSet<PathBuf>,
    /// Copies the person picked as the one to keep ("Keep this one").
    chosen: HashSet<PathBuf>,
    pub open: Option<Section>,
    /// Set after Undo: the lists may be missing files that came back.
    pub stale: bool,
    pub reveal: Option<PathBuf>,
    /// "See what's taking up space" was clicked.
    pub map: bool,
    /// The row clicked last: shown in the preview panel and in Quick Look.
    pub focus: Option<PathBuf>,
    /// Scroll the focused row into view on the next frame (after the arrow keys moved it).
    scroll_focus: bool,
}

impl Clean {
    pub fn start(idx: &Index, downloads: &Path, limits: Limits, ctx: &egui::Context) -> Clean {
        let now = time::now();
        // Files we couldn't remove anyway are never suggested.
        let owned = |v: Vec<&FileRec>| v.into_iter().filter(|f| idx.removable(f)).cloned().collect::<Vec<_>>();
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        // Never duplicates inside a project or an app (they may be parts it needs), nor files
        // we can't remove.
        let files: Vec<FileRec> = idx.files.iter().filter(|f| idx.loose(f)).cloned().collect();
        let (junk_tx, junk_rx) = channel();
        {
            // Only the installers matter here, so the thread needn't hold the whole index.
            let some = Index {
                files: idx.files.iter().filter(|f| f.kind == Kind::App || crate::kinds::ext(&f.path) == "dmg").cloned().collect(),
                projects: idx.projects.clone(),
                locked: idx.locked.clone(),
                ..Default::default()
            };
            let (stop, ctx) = (stop.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = junk_tx.send(crate::junk::find(&some, &crate::places::home(), &stop));
                ctx.request_repaint();
            });
        }
        let (stop2, ctx) = (stop.clone(), ctx.clone());
        // Hashing reads files, so it runs on its own thread, only when Clean is opened.
        std::thread::spawn(move || {
            let idx = Index { files, ..Default::default() };
            let sets: Vec<Vec<FileRec>> = idx.duplicates(DUPE_MIN, &stop2).into_iter().map(|s| s.into_iter().cloned().collect()).collect();
            let _ = tx.send(sets);
            ctx.request_repaint();
        });
        Clean {
            limits,
            large: owned(idx.large(limits.large)),
            old_downloads: owned(idx.old_in(downloads, limits.download_days, now)),
            old_shots: owned(idx.old_screenshots(limits.shot_days, now)),
            // A folder made this week is probably about to be used.
            empty: {
                let keep = protected_dirs();
                idx.empty_dirs
                    .iter()
                    .filter(|d| now - d.modified > limits.empty_days * 86_400 && !keep.contains(&d.path))
                    .cloned()
                    .collect()
            },
            broken: owned(idx.broken.iter().collect()),
            junk: None,
            junk_rx: Some(junk_rx),
            dupes: None,
            dupes_rx: Some(rx),
            stop,
            checked: HashSet::new(),
            kept: HashSet::new(),
            chosen: HashSet::new(),
            open: None,
            stale: false,
            reveal: None,
            map: false,
            focus: None,
            scroll_focus: false,
        }
    }

    /// Keeps the open list, the focused file and the ticks from an older build of the lists.
    pub fn carry_over(&mut self, old: Clean) {
        self.open = old.open;
        self.focus = old.focus.filter(|f| f.exists());
        self.checked = old.checked.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect();
        self.kept = old.kept;
        self.chosen = old.chosen;
    }

    pub fn poll(&mut self) {
        if let Some(found) = self.junk_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.junk_rx = None;
            self.junk = Some(found);
        }
        if let Some(sets) = self.dupes_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.dupes_rx = None;
            let mut sets = sets;
            for s in &mut sets {
                // The person's own pick of which copy to keep wins over the guess.
                if let Some(at) = s.iter().position(|f| self.chosen.contains(&f.path)) {
                    s.swap(0, at);
                }
                // The copy being kept is never ticked, whatever was ticked before the rescan.
                self.checked.remove(&s[0].path);
                // Tick every other copy, except ones the person already chose to keep.
                for f in &s[1..] {
                    if !self.kept.contains(&f.path) {
                        self.checked.insert(f.path.clone());
                    }
                }
            }
            self.dupes = Some(sets);
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn ready(&self) -> bool {
        self.dupes.is_some() && self.junk.is_some()
    }

    /// The files a section suggests (for duplicates: the extra copies only).
    fn files(&self, s: Section) -> Vec<&FileRec> {
        match s {
            Section::Duplicates => self.dupes.iter().flatten().flat_map(|set| &set[1..]).collect(),
            Section::Large => self.large.iter().collect(),
            Section::OldDownloads => self.old_downloads.iter().collect(),
            Section::OldScreenshots => self.old_shots.iter().collect(),
            Section::EmptyFolders => self.empty.iter().collect(),
            Section::Caches => self.junk.iter().flat_map(|j| &j.caches).collect(),
            Section::Installers => self.junk.iter().flat_map(|j| &j.installers).collect(),
            Section::BrokenLinks => self.broken.iter().collect(),
        }
    }

    /// Nothing suggested in any list.
    pub fn is_empty(&self) -> bool {
        Section::ALL.iter().all(|&s| self.files(s).is_empty())
    }

    /// The most space all suggestions together could free (a file in two lists counts once).
    pub fn reclaimable(&self) -> u64 {
        let mut seen = HashSet::new();
        Section::ALL.iter().flat_map(|&s| self.files(s)).filter(|f| seen.insert(&f.path)).map(|f| f.size).sum()
    }

    /// What "Move to Trash" sends: ticked files that are still listed, minus whatever would
    /// remove the last copy of a duplicate. "Select all" in Large files can tick every copy, and
    /// a copy can be deleted elsewhere after the scan; either way one copy always stays.
    /// What "Move to Trash" would send. `disk`: also check which files still exist (on the
    /// click only; the selection bar asks every frame, so it skips the disk).
    fn to_trash(&self, disk: bool) -> Vec<&FileRec> {
        let mut seen = HashSet::new();
        let mut out: Vec<&FileRec> = Section::ALL
            .iter()
            .flat_map(|&s| self.files(s))
            .chain(self.dupes.iter().flatten().flatten())
            .filter(|f| self.checked.contains(&f.path) && seen.insert(&f.path))
            .collect();
        // Every duplicate set keeps at least one copy, whatever was ticked.
        let going: HashSet<PathBuf> = out.iter().map(|f| f.path.clone()).collect();
        let there = |f: &FileRec| !disk || f.path.exists();
        let mut keep = HashSet::new();
        for set in self.dupes.iter().flatten() {
            if set.iter().any(|f| !going.contains(&f.path) && there(f)) {
                continue;
            }
            if let Some(k) = set.iter().find(|f| there(f)) {
                keep.insert(k.path.clone());
            }
        }
        out.retain(|o| !keep.contains(&o.path));
        out
    }

    fn checked_total(&self) -> (usize, u64) {
        self.to_trash(false).iter().fold((0, 0), |(n, b), f| (n + 1, b + f.size))
    }

    /// Drops files that went to the Trash from every list.
    pub fn forget(&mut self, gone: &[&Path]) {
        let hit = |f: &FileRec| gone.iter().any(|g| f.path.starts_with(g));
        self.large.retain(|f| !hit(f));
        self.old_downloads.retain(|f| !hit(f));
        self.old_shots.retain(|f| !hit(f));
        self.empty.retain(|f| !hit(f));
        self.broken.retain(|f| !hit(f));
        if let Some(j) = &mut self.junk {
            j.caches.retain(|f| !hit(f));
            j.installers.retain(|f| !hit(f));
        }
        if let Some(sets) = &mut self.dupes {
            for s in sets.iter_mut() {
                s.retain(|f| !hit(f));
            }
            sets.retain(|s| s.len() > 1);
        }
        self.checked.retain(|p| !gone.iter().any(|g| p.starts_with(g)));
    }

    /// Draws the screen. Returns the files to move to the Trash when the button is pressed.
    /// The rows of the open list, in the order they are drawn.
    pub fn order(&self) -> Vec<PathBuf> {
        match self.open {
            Some(Section::Duplicates) => {
                self.dupes.iter().flatten().flat_map(|set| set.iter().map(|f| f.path.clone())).take(MAX_ROWS).collect()
            }
            Some(s) => self.files(s).into_iter().take(MAX_ROWS).map(|f| f.path.clone()).collect(),
            None => Vec::new(),
        }
    }

    /// Moves the focus to the next or previous row of the open list.
    pub fn step(&mut self, step: i64) {
        let order = self.order();
        let n = order.len() as i64;
        if n == 0 {
            return;
        }
        let cur = self.focus.as_ref().and_then(|f| order.iter().position(|p| p == f)).map_or(-1, |i| i as i64);
        self.focus = Some(order[(cur + step).rem_euclid(n) as usize].clone());
        self.scroll_focus = true;
    }

    /// `space` is the home drive's (total, free) bytes, when known.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        p: &Pal,
        indexed: bool,
        busy: bool,
        thumbs: &mut Thumbs,
        space: Option<(u64, u64)>,
    ) -> Option<Vec<PathBuf>> {
        let mut go = None;
        let (n, bytes) = self.checked_total();
        if n > 0 {
            egui::Panel::bottom("clean-bar").frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(0, 10))).show(ui, |ui| {
                Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(Margin::symmetric(16, 10)).show(
                    ui,
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{} selected", crate::app::count(n, "item"))).strong());
                            ui.label(RichText::new(format!("· frees {}", time::size(bytes))).color(p.muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let label = RichText::new("Move to Trash").color(Color32::WHITE).strong();
                                if ui
                                    .add_enabled(!busy && self.ready(), Button::new(label).fill(p.accent_deep).min_size(vec2(140.0, 32.0)))
                                    .on_hover_text(if self.ready() { "You can undo this" } else { "Still checking for duplicates…" })
                                    .clicked()
                                {
                                    // A folder that was empty at the scan may have files now: only
                                    // empty ones go (checked here, once, not every frame).
                                    let still_empty = |f: &&FileRec| {
                                        f.kind != Kind::Folder
                                            || f.size > 0
                                            || std::fs::read_dir(&f.path).is_ok_and(|mut r| r.next().is_none())
                                    };
                                    go = Some(self.to_trash(true).into_iter().filter(still_empty).map(|f| f.path.clone()).collect());
                                }
                                if ui.button("Clear").clicked() {
                                    // Remember these as kept, so a rescan doesn't tick them again.
                                    self.kept.extend(self.checked.drain());
                                }
                            });
                        });
                    },
                );
            });
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("Free up space").size(24.0).strong());
            let line = if !indexed {
                "Looking through your files…".to_string()
            } else if !self.ready() {
                format!("Up to {} so far · still checking for duplicates…", time::size(self.reclaimable()))
            } else {
                match self.reclaimable() {
                    0 if self.is_empty() => "All tidy. Nothing to suggest right now.".into(),
                    0 => "Nothing big to free, just a little clutter to tidy.".into(),
                    b => format!("Up to {} can be freed. Review each list; nothing is deleted for good.", time::size(b)),
                }
            };
            ui.label(RichText::new(line).color(p.muted));
            if let Some((total, free)) = space {
                ui.add_space(12.0);
                storage_bar(ui, p, total, free, if self.ready() { self.reclaimable() } else { 0 });
            }
            ui.add_space(8.0);
            if ui.button("See what's taking up space").on_hover_text("A map of your files, biggest boxes first").clicked() {
                self.map = true;
            }
            ui.add_space(14.0);
            for s in Section::ALL {
                self.card(ui, p, s, thumbs);
                ui.add_space(10.0);
            }
            ui.add_space(20.0);
        });
        go
    }

    fn card(&mut self, ui: &mut egui::Ui, p: &Pal, s: Section, thumbs: &mut Thumbs) {
        let (count, total) = self.files(s).iter().fold((0, 0), |(n, b), f| (n + 1, b + f.size));
        let loading = match s {
            Section::Duplicates => self.dupes.is_none(),
            Section::Caches | Section::Installers => self.junk.is_none(),
            _ => false,
        };
        let open = self.open == Some(s);
        Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(1.0, if open { p.accent } else { p.line }))
            .corner_radius(12)
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (head, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                let painter = ui.painter();
                painter.rect_filled(
                    egui::Rect::from_center_size(head.left_center() + vec2(18.0, 0.0), egui::Vec2::splat(icons::ROW)),
                    CornerRadius::same(9),
                    s.color().linear_multiply(0.18),
                );
                icons::mark(painter, head.left_center() + vec2(18.0, 0.0), 17.0, s.mark(), s.color());
                painter.text(
                    head.left_center() + vec2(48.0, -9.0),
                    egui::Align2::LEFT_CENTER,
                    s.title(),
                    egui::FontId::proportional(15.5),
                    p.text,
                );
                painter.text(
                    head.left_center() + vec2(48.0, 10.0),
                    egui::Align2::LEFT_CENTER,
                    s.blurb(&self.limits),
                    egui::FontId::proportional(12.0),
                    p.muted,
                );
                let right = if loading {
                    "Checking…".to_string()
                } else if count == 0 {
                    "None".into()
                } else if s == Section::EmptyFolders {
                    crate::app::count(count, "folder")
                } else if s == Section::BrokenLinks {
                    crate::app::count(count, "shortcut")
                } else if s == Section::Caches {
                    format!("{} · {}", crate::app::count(count, "app"), time::size(total))
                } else {
                    format!("{} · {}", crate::app::count(count, "file"), time::size(total))
                };
                painter.text(
                    head.right_center() - vec2(30.0, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    right,
                    egui::FontId::proportional(14.0),
                    if count == 0 { p.muted } else { p.text },
                );
                if count > 0 {
                    icons::chevron(painter, head.right_center() - vec2(10.0, 0.0), open, p.muted);
                }
                if count > 0 && resp.clicked() {
                    self.open = if open { None } else { Some(s) };
                }
                if !open || count == 0 {
                    return;
                }
                ui.add_space(6.0);
                ui.separator();
                let paths: Vec<PathBuf> = self.files(s).iter().map(|f| f.path.clone()).collect();
                ui.horizontal(|ui| {
                    if ui.button("Select all").clicked() {
                        self.checked.extend(paths.iter().cloned());
                        for f in &paths {
                            self.kept.remove(f);
                        }
                    }
                    if ui.button("Select none").clicked() {
                        for f in &paths {
                            self.checked.remove(f);
                            self.kept.insert(f.clone());
                        }
                    }
                    if count > MAX_ROWS {
                        ui.label(RichText::new(format!("Showing the first {MAX_ROWS} of {count}")).color(p.muted).size(12.0));
                    }
                });
                ui.add_space(4.0);
                if s == Section::Duplicates {
                    let sets = self.dupes.clone().unwrap_or_default();
                    let mut shown = 0;
                    for set in &sets {
                        if shown >= MAX_ROWS {
                            break;
                        }
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("{} copies · {} each", set.len(), time::size(set[0].size)))
                                .size(12.0)
                                .color(p.muted)
                                .strong(),
                        );
                        let why = why_keep(set);
                        for (i, f) in set.iter().enumerate() {
                            let tag = if i == 0 { Some(why) } else { None };
                            if self.row(ui, p, f, tag, i > 0, thumbs) {
                                self.keep_instead(&f.path);
                            }
                            shown += 1;
                        }
                    }
                } else {
                    let owned: Vec<FileRec> = self.files(s).into_iter().take(MAX_ROWS).cloned().collect();
                    for f in &owned {
                        self.row(ui, p, f, None, false, thumbs);
                    }
                }
            });
    }

    /// Makes `path` the copy to keep in its set: it's unticked and the old keeper is ticked.
    fn keep_instead(&mut self, path: &std::path::Path) {
        let Some(sets) = &mut self.dupes else { return };
        let Some(set) = sets.iter_mut().find(|s| s.iter().any(|f| f.path == path)) else { return };
        let at = set.iter().position(|f| f.path == path).unwrap_or(0);
        let old = set[0].path.clone();
        set.swap(0, at);
        self.chosen.remove(&old);
        self.chosen.insert(path.to_path_buf());
        self.checked.remove(path);
        self.kept.remove(&old);
        self.checked.insert(old);
    }

    /// One row. `tag` labels the copy being kept; `can_keep` offers "Keep this one". Returns
    /// whether that was clicked.
    fn row(&mut self, ui: &mut egui::Ui, p: &Pal, f: &FileRec, tag: Option<(&str, &str)>, can_keep: bool, thumbs: &mut Thumbs) -> bool {
        let mut keep_clicked = false;
        let now = time::now();
        let focused = self.focus.as_ref() == Some(&f.path);
        let bg = ui.painter().add(egui::Shape::Noop);
        let line = ui.horizontal(|ui| {
            let mut on = self.checked.contains(&f.path);
            if ui.checkbox(&mut on, "").changed() {
                if on {
                    self.checked.insert(f.path.clone());
                    self.kept.remove(&f.path);
                } else {
                    self.checked.remove(&f.path);
                    self.kept.insert(f.path.clone());
                }
            }
            let (r, icon) = ui.allocate_exact_size(vec2(34.0, 26.0), Sense::click());
            match thumbs.get(&f.path, f.modified, f.size, ui.ctx()) {
                Some(tex) => {
                    crate::app::paint_thumb(ui.painter(), r, tex, p);
                }
                None => icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), egui::Vec2::splat(icons::LINE)),
                    f.kind,
                    &crate::kinds::ext(&f.path),
                    p,
                ),
            }
            let name = crate::app::file_name(&f.path);
            let folder = f.path.parent().map(friendly_folder).unwrap_or_default();
            let what = self.junk.as_ref().and_then(|j| j.what.get(&f.path)).map(|w| format!("{w}\n")).unwrap_or_default();
            let resp = ui
                .add(egui::Label::new(RichText::new(&name)).truncate().sense(Sense::click()))
                .on_hover_text(format!("{what}{}\nClick to preview · Space for Quick Look · double-click to open", f.path.display()));
            if resp.clicked() || icon.clicked() {
                self.focus = Some(f.path.clone());
            }
            if resp.double_clicked() || icon.double_clicked() {
                crate::app::open_path(&f.path);
            }
            if focused && std::mem::take(&mut self.scroll_focus) {
                resp.scroll_to_me(None);
            }
            resp.context_menu(|ui| {
                if ui.button("Open").clicked() {
                    crate::app::open_path(&f.path);
                    ui.close();
                }
                if ui.button("Show in folder").clicked() {
                    self.reveal = Some(f.path.clone());
                    ui.close();
                }
            });
            if let Some((t, why)) = tag {
                Frame::new()
                    .fill(p.accent_soft)
                    .corner_radius(5)
                    .inner_margin(Margin::symmetric(6, 1))
                    .show(ui, |ui| {
                        ui.label(RichText::new(t).size(11.0).color(p.text));
                    })
                    .response
                    .on_hover_text(why);
            }
            if can_keep
                && ui
                    .add(Button::new(RichText::new("Keep this").size(11.0).color(p.muted)).frame(false))
                    .on_hover_text("Keep this copy instead; the other one gets ticked")
                    .clicked()
            {
                keep_clicked = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let size = if f.kind == Kind::Folder && f.size == 0 { "Empty".to_string() } else { time::size(f.size) };
                ui.add_sized([74.0, 20.0], egui::Label::new(RichText::new(size).color(p.muted)));
                ui.add_sized([96.0, 20.0], egui::Label::new(RichText::new(time::ago(f.modified, now)).color(p.muted)));
                ui.add(egui::Label::new(RichText::new(folder).color(p.muted).size(12.0)).truncate());
            });
        });
        if focused {
            ui.painter()
                .set(bg, egui::Shape::rect_filled(line.response.rect.expand2(vec2(6.0, 1.0)), CornerRadius::same(6), p.accent_soft));
        }
        keep_clicked
    }
}

/// How full the drive is: used space, the part Clean could free in a lighter shade, and what's
/// free, with the numbers underneath.
/// Folders an empty one must never be suggested from, wherever they sit: the system's own
/// folders (Desktop, Documents… even when moved, or inside OneDrive), the screenshots folder, and
/// mount points (an unmounted drive's folder is empty, and must stay).
fn protected_dirs() -> HashSet<PathBuf> {
    let mut out: HashSet<PathBuf> = crate::places::Std::ALL.iter().map(|s| s.path()).collect();
    for s in crate::places::Std::ALL {
        out.insert(s.path().join("Screenshots"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        for name in ["Desktop", "Documents", "Pictures", "Music", "Videos"] {
            out.insert(home.join("OneDrive").join(name));
        }
    }
    for line in std::fs::read_to_string("/etc/fstab").unwrap_or_default().lines() {
        let mut cols = line.split_whitespace();
        if let (Some(dev), Some(at)) = (cols.next(), cols.next()) {
            if !dev.starts_with('#') {
                out.insert(PathBuf::from(at.replace("\\040", " ")));
            }
        }
    }
    out
}

fn storage_bar(ui: &mut egui::Ui, p: &Pal, total: u64, free: u64, can_free: u64) {
    let used = total.saturating_sub(free);
    let can_free = can_free.min(used);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(5), p.line);
    let w = |b: u64| rect.width() * (b as f32 / total.max(1) as f32);
    let full = used as f32 / total.max(1) as f32 > 0.9;
    let used_rect = egui::Rect::from_min_size(rect.min, vec2(w(used), rect.height()));
    painter.rect_filled(used_rect, CornerRadius::same(5), if full { p.danger } else { p.accent });
    if can_free > 0 {
        let x = rect.left() + w(used - can_free);
        let r = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(used_rect.right(), rect.bottom()));
        // Lighter than "used" but clearly part of it, in light and dark themes alike.
        painter.rect_filled(r, CornerRadius::same(5), p.accent.gamma_multiply(0.4));
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} used of {}", time::size(used), time::size(total))).size(12.0).color(p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut text = format!("{} free", time::size(free));
            if can_free > 0 {
                text += &format!(" · {} more after cleaning", time::size(can_free));
            }
            ui.label(RichText::new(text).size(12.0).color(if full { p.danger } else { p.muted }));
        });
    });
}

/// The label on the copy that's kept, and why it was picked (shown on hover).
fn why_keep(set: &[FileRec]) -> (&'static str, &'static str) {
    use crate::index::{in_passing_place, looks_like_copy};
    let (keep, rest) = (&set[0], &set[1..]);
    if !looks_like_copy(&keep.path) && rest.iter().any(|f| looks_like_copy(&f.path)) {
        ("Keep · original", "The others are named like copies (“copy”, “(1)”)")
    } else if !in_passing_place(&keep.path) && rest.iter().any(|f| in_passing_place(&f.path)) {
        ("Keep · original", "Kept in a proper folder; the others are in Downloads, Desktop or a backup")
    } else if rest.iter().all(|f| f.modified >= keep.modified) {
        ("Keep · oldest", "The oldest copy is most likely the original")
    } else {
        ("Keep", "Your pick")
    }
}

/// `Pictures/Holiday` for folders under home, the full path elsewhere.
fn friendly_folder(dir: &Path) -> String {
    let home = crate::places::home();
    match dir.strip_prefix(&home) {
        Ok(rel) if rel.as_os_str().is_empty() => "Home".into(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => dir.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str, size: u64) -> FileRec {
        FileRec { path: PathBuf::from(path), size, modified: 0, kind: Kind::Other }
    }

    fn clean_with(large: Vec<FileRec>, dupes: Vec<Vec<FileRec>>) -> Clean {
        Clean {
            limits: Limits::default(),
            large,
            old_downloads: vec![rec("/h/Downloads/a.zip", 5)],
            old_shots: Vec::new(),
            empty: Vec::new(),
            broken: Vec::new(),
            junk: Some(Default::default()),
            junk_rx: None,
            dupes: Some(dupes),
            dupes_rx: None,
            stop: Arc::new(AtomicBool::new(false)),
            checked: HashSet::new(),
            kept: HashSet::new(),
            chosen: HashSet::new(),
            open: None,
            stale: false,
            reveal: None,
            map: false,
            focus: None,
            scroll_focus: false,
        }
    }

    #[test]
    fn totals_count_each_file_once_and_keep_originals() {
        let big = rec("/h/v.mkv", 500);
        let c = clean_with(vec![big.clone()], vec![vec![rec("/h/keep.iso", 300), big.clone()]]);
        // v.mkv is both large and a duplicate copy; keep.iso is the original and isn't suggested.
        assert_eq!(c.reclaimable(), 505);
    }

    #[test]
    fn forgets_trashed_files() {
        let mut c = clean_with(vec![rec("/h/big", 500)], vec![vec![rec("/h/a", 10), rec("/h/b", 10)]]);
        c.checked.insert(PathBuf::from("/h/b"));
        assert_eq!(c.checked_total(), (1, 10));
        c.forget(&[Path::new("/h/b"), Path::new("/h/big")]);
        assert!(c.dupes.as_ref().unwrap().is_empty(), "a set of one is no longer a duplicate");
        assert!(c.large.is_empty());
        assert_eq!(c.checked_total(), (0, 0));
    }

    #[test]
    fn never_trashes_the_last_copy() {
        let dir = std::env::temp_dir().join(format!("tidyfold-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        let ra = FileRec { path: a.clone(), ..rec("/x", 1) };
        let rb = FileRec { path: b.clone(), ..rec("/x", 1) };
        // Both copies are large and both get ticked by "Select all".
        let mut c = clean_with(vec![ra.clone(), rb.clone()], vec![vec![ra, rb]]);
        c.checked.extend([a.clone(), b.clone()]);
        let going: Vec<_> = c.to_trash(true).iter().map(|f| f.path.clone()).collect();
        assert_eq!(going, vec![b.clone()], "the oldest copy stays");
        // A ticked file that's no longer listed isn't sent.
        c.checked.insert(dir.join("unlisted"));
        assert_eq!(c.checked_total().0, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
