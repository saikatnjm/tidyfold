//! The optional Photos screen: every photo on this computer by the month it was taken, a viewer
//! (see `viewer`) and look-alikes (see `alike`). Nothing is moved, copied or sent anywhere.
use crate::alike::{self, Group};
use crate::index::{FileRec, Index};
use crate::kinds::{self, Kind};
use crate::theme::Pal;
use crate::thumbs::Thumbs;
use crate::viewer::{self, Viewer};
use crate::{formats, time};
use eframe::egui::{self, pos2, vec2, Align2, Button, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

const GAP: f32 = 6.0;
const HEAD: f32 = 46.0;

pub enum Ask {
    Say(String),
    Trash(Vec<PathBuf>),
    Rename(Vec<PathBuf>),
    /// Shown in its folder.
    Reveal(PathBuf),
    /// A new file was made: say so and look at the disk again.
    Saved(PathBuf),
}

struct Shot {
    file: FileRec,
    /// `2026-12-24 18:05:00`: when the camera took it, or when the file last changed.
    when: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Show {
    All,
    Camera,
    Screenshots,
}

/// A line of the timeline: a month, or a range of `Photos::shown`.
enum Row {
    Month(String, usize),
    Shots(usize, usize),
}

struct Search {
    done: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    total: usize,
    rx: Receiver<Option<Vec<Group>>>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

type Dates = HashMap<PathBuf, (i64, String)>;

pub struct Photos {
    /// Remembers when photos were taken, so they aren't read again.
    dates_file: PathBuf,
    dates: Dates,
    dates_rx: Option<Receiver<Dates>>,
    /// Screenshots only: the asked-for view has been opened.
    posed: bool,
    /// The index the lists were made from.
    from: (usize, usize),
    shots: Vec<Shot>,
    shown: Vec<usize>,
    rows: Vec<Row>,
    /// How far down each row starts, and the whole height last.
    tops: Vec<f32>,
    /// What `rows` was made for.
    made_for: Option<(usize, Show, String)>,
    show: Show,
    picked: HashSet<PathBuf>,
    /// Where a Shift-click starts from, in `shown`.
    anchor: usize,
    viewer: Option<Viewer>,
    alike: Option<Vec<Group>>,
    ticked: HashSet<PathBuf>,
    search: Option<Search>,
    looking: bool,
}

impl Photos {
    pub fn new(dates_file: PathBuf) -> Photos {
        Photos {
            dates_file,
            dates: Dates::new(),
            dates_rx: None,
            posed: false,
            from: (0, 0),
            shots: Vec::new(),
            shown: Vec::new(),
            rows: Vec::new(),
            tops: Vec::new(),
            made_for: None,
            show: Show::All,
            picked: HashSet::new(),
            anchor: 0,
            viewer: None,
            alike: None,
            ticked: HashSet::new(),
            search: None,
            looking: false,
        }
    }

    /// The viewer covers the window.
    pub fn viewing(&self) -> bool {
        self.viewer.is_some()
    }

    /// Shows these photos, starting at one of them.
    pub fn open(&mut self, list: Vec<PathBuf>, at: usize) {
        self.viewer = Some(Viewer::new(list, at));
    }

    /// Escape: lets go of the picked photos, or leaves the look-alikes.
    pub fn back(&mut self) -> bool {
        if !self.picked.is_empty() {
            self.picked.clear();
        } else if self.looking {
            self.leave_alike();
        } else {
            return false;
        }
        true
    }

    fn leave_alike(&mut self) {
        (self.looking, self.search, self.alike) = (false, None, None);
        self.ticked.clear();
    }

    /// Screenshot mode only: `TIDYFOLD_PHOTOS=<alike, or the number of a photo to open>`, with
    /// `TIDYFOLD_PHOTOS_FIX=<auto|crop>`.
    pub fn pose(&mut self, ctx: &egui::Context, frame: u64) {
        let Ok(what) = std::env::var("TIDYFOLD_PHOTOS") else { return };
        // Once, when the photos are in.
        if frame < 60 || self.posed || self.shown.is_empty() || self.dates_rx.is_some() {
            return;
        }
        self.posed = true;
        if what == "alike" {
            self.start_alike(ctx);
        } else if let Some(n) = what.parse().ok().filter(|n| *n < self.shown.len()) {
            let mut v = Viewer::new(self.paths_shown(), n);
            let fix = std::env::var("TIDYFOLD_PHOTOS_FIX").unwrap_or_default();
            v.pose(!fix.is_empty(), fix == "crop");
            self.viewer = Some(v);
        }
    }

    pub fn settled(&self) -> bool {
        self.dates_rx.is_none() && self.search.is_none() && self.viewer.as_ref().is_none_or(Viewer::settled)
    }

    fn paths_shown(&self) -> Vec<PathBuf> {
        self.shown.iter().map(|&i| self.shots[i].file.path.clone()).collect()
    }

    /// Follows the index: takes the photos out of it, and reads when they were taken.
    fn follow(&mut self, ctx: &egui::Context, idx: &Index) {
        if let Some(d) = self.dates_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.dates_rx = None;
            self.dates = d;
            self.date();
        }
        let now = (idx.files.as_ptr() as usize, idx.files.len());
        if now == self.from {
            return;
        }
        self.from = now;
        self.shots =
            idx.files.iter().filter(|f| is_photo(f) && idx.loose(f)).map(|f| Shot { file: f.clone(), when: String::new() }).collect();
        self.date();
        let here: HashSet<&Path> = self.shots.iter().map(|s| s.file.path.as_path()).collect();
        self.picked.retain(|p| here.contains(p.as_path()));
        self.ticked.retain(|p| here.contains(p.as_path()));
        if let Some(groups) = &mut self.alike {
            for g in groups.iter_mut() {
                g.files.retain(|f| here.contains(f.path.as_path()));
            }
            groups.retain(|g| g.files.len() > 1);
        }
        let (files, file, old, ctx) = (
            self.shots.iter().map(|s| s.file.clone()).collect::<Vec<_>>(),
            self.dates_file.clone(),
            std::mem::take(&mut self.dates),
            ctx.clone(),
        );
        self.dates = old.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_dates(&files, &file, old));
            ctx.request_repaint();
        });
        self.dates_rx = Some(rx);
    }

    /// Puts the photos in order, newest first.
    fn date(&mut self) {
        let zone = time::local_offset();
        for s in &mut self.shots {
            let known = self.dates.get(&s.file.path).filter(|d| d.0 == s.file.modified && !d.1.is_empty());
            s.when = known.map_or_else(|| time::format_unix(s.file.modified + zone), |d| d.1.clone());
        }
        self.shots.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.file.path.cmp(&b.file.path)));
        self.made_for = None;
    }

    /// Which photos to show and where each row goes, for `cols` photos in a row.
    fn lay_out(&mut self, cols: usize, cell: f32, find: &str) {
        let made_for = (cols, self.show, find.to_string());
        if self.made_for.as_ref() != Some(&made_for) {
            self.made_for = Some(made_for);
            let words: Vec<String> = find.split_whitespace().map(str::to_lowercase).collect();
            let fits = |s: &Shot| {
                let shot = kinds::is_screenshot(&s.file.path);
                let path = s.file.path.to_string_lossy().to_lowercase();
                (match self.show {
                    Show::All => true,
                    Show::Camera => !shot,
                    Show::Screenshots => shot,
                }) && words.iter().all(|w| path.contains(w.as_str()))
            };
            self.shown = (0..self.shots.len()).filter(|&i| fits(&self.shots[i])).collect();
            self.rows.clear();
            let month = |i: usize| self.shots[self.shown[i]].when.get(..7).unwrap_or("");
            let mut i = 0;
            while i < self.shown.len() {
                let mut end = i + 1;
                while end < self.shown.len() && month(end) == month(i) {
                    end += 1;
                }
                self.rows.push(Row::Month(month_name(month(i)), end - i));
                while i < end {
                    let n = cols.min(end - i);
                    self.rows.push(Row::Shots(i, i + n));
                    i += n;
                }
            }
        }
        self.tops.clear();
        let mut y = 0.0;
        for r in &self.rows {
            self.tops.push(y);
            y += if matches!(r, Row::Month(..)) { HEAD } else { cell + GAP };
        }
        self.tops.push(y);
    }

    /// The viewer, over the whole window. True while it is open.
    pub fn view(&mut self, ui: &mut egui::Ui) -> Option<Ask> {
        let v = self.viewer.as_mut()?;
        match v.ui(ui)? {
            viewer::Ask::Close => {
                self.viewer = None;
                None
            }
            viewer::Ask::Trash(p) => Some(Ask::Trash(vec![p])),
            viewer::Ask::Saved(p) => Some(Ask::Saved(p)),
            viewer::Ask::Say(s) => Some(Ask::Say(s)),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Pal, idx: Option<&Index>, find: &str, thumbs: &mut Thumbs) -> Option<Ask> {
        let ctx = ui.ctx().clone();
        if let Some(idx) = idx {
            self.follow(&ctx, idx);
        }
        if let Some(got) = self.search.as_ref().and_then(|s| s.rx.try_recv().ok()) {
            self.search = None;
            self.alike = got;
        }
        let mut ask = None;
        let frame = egui::Frame::new().fill(p.bg).inner_margin(egui::Margin { left: 24, right: 12, top: 8, bottom: 0 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if self.looking {
                ask = self.alike_ui(ui, p, &ctx, thumbs);
                return;
            }
            ask = self.head(ui, p, &ctx, idx.is_some());
            if idx.is_none() {
                return;
            }
            let wide = ui.available_width() - 14.0;
            let cols = ((wide + GAP) / (150.0 + GAP)).floor().max(2.0) as usize;
            let cell = (wide + GAP) / cols as f32 - GAP;
            self.lay_out(cols, cell, find.trim());
            if self.shown.is_empty() {
                ui.add_space(70.0);
                let text = if find.trim().is_empty() && self.show == Show::All { "No photos found." } else { "No photos match." };
                ui.vertical_centered(|ui| ui.label(RichText::new(text).size(16.0).color(p.muted)));
                return;
            }
            let height = self.tops.last().copied().unwrap_or(0.0) + 20.0;
            egui::ScrollArea::vertical().id_salt("photos").auto_shrink(false).show_viewport(ui, |ui, seen| {
                ui.set_height(height);
                let origin = ui.max_rect().min;
                let first = self.tops.partition_point(|t| *t <= seen.min.y).saturating_sub(1);
                for r in first..self.rows.len() {
                    if self.tops[r] > seen.max.y {
                        break;
                    }
                    let at = origin + vec2(0.0, self.tops[r]);
                    match &self.rows[r] {
                        Row::Month(name, n) => {
                            let base = at + vec2(0.0, 27.0);
                            let end = ui.painter().text(base, Align2::LEFT_CENTER, name, FontId::proportional(16.0), p.text);
                            let n = count(*n, "photo");
                            ui.painter().text(
                                end.right_center() + vec2(10.0, 1.0),
                                Align2::LEFT_CENTER,
                                n,
                                FontId::proportional(12.0),
                                p.muted,
                            );
                        }
                        &Row::Shots(a, b) => {
                            for i in a..b {
                                let r = Rect::from_min_size(at + vec2((i - a) as f32 * (cell + GAP), 0.0), vec2(cell, cell));
                                self.cell(ui, p, &ctx, thumbs, i, r);
                            }
                        }
                    }
                }
            });
        });
        ask
    }

    fn head(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context, ready: bool) -> Option<Ask> {
        let mut ask = None;
        ui.horizontal(|ui| {
            if !self.picked.is_empty() {
                ui.label(RichText::new(format!("{} picked", count(self.picked.len(), "photo"))).size(15.0).color(p.text));
                if ui.button("Clear").on_hover_text("Esc").clicked() {
                    self.picked.clear();
                    return;
                }
            } else {
                let kinds = [(Show::All, "All"), (Show::Camera, "Photos"), (Show::Screenshots, "Screenshots")];
                crate::app::segmented(ui, p, "photos-show", &mut self.show, &kinds);
                if !ready || self.dates_rx.is_some() {
                    ui.spinner();
                    let text = if ready { "Reading when they were taken…" } else { "Looking for photos…" };
                    ui.label(RichText::new(text).color(p.muted));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                if self.picked.is_empty() {
                    let some = !self.shown.is_empty();
                    let play = Button::new(RichText::new("Slideshow").color(Color32::WHITE)).fill(p.accent_deep);
                    if ui.add_enabled(some, play).clicked() {
                        let mut v = Viewer::new(self.paths_shown(), 0);
                        v.slideshow(ctx);
                        self.viewer = Some(v);
                    }
                    if ui.add_enabled(some, Button::new("Find look-alikes")).clicked() {
                        self.start_alike(ctx);
                    }
                    if ui
                        .button("Photoloft")
                        .on_hover_text("Albums, tags, backup and Google Photos import: a free app from the same maker")
                        .clicked()
                    {
                        ask = open_photoloft().err().map(Ask::Say);
                    }
                    return;
                }
                // In the order they're shown: that's the order numbers are given in.
                let picked = || self.paths_shown().into_iter().filter(|x| self.picked.contains(x)).collect::<Vec<_>>();
                let bin = ui.button("Move to Trash").on_hover_text("Delete. You can undo this").clicked();
                if bin || ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                    // Everything picked, even what the search box hides now, would be a surprise.
                    ask = Some(Ask::Trash(picked()));
                }
                if ui.button("Rename…").clicked() {
                    ask = Some(Ask::Rename(picked()));
                }
                if self.picked.len() == 1 && ui.button("Show in folder").clicked() {
                    ask = picked().pop().map(Ask::Reveal);
                }
            });
        });
        ui.add_space(4.0);
        ask.filter(|a| !matches!(a, Ask::Trash(v) | Ask::Rename(v) if v.is_empty()))
    }

    fn cell(&mut self, ui: &egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, i: usize, r: Rect) {
        let file = &self.shots[self.shown[i]].file;
        let id = egui::Id::unique(("photo", &file.path));
        let resp = ui.interact(r, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let on = self.picked.contains(&file.path);
        let grow = ctx.animate_bool_with_time(id, on, crate::theme::anim(0.12));
        picture(ui, p, ctx, thumbs, file, r.shrink(8.0 * grow));
        let tick = Rect::from_min_size(r.min + vec2(8.0, 8.0), vec2(24.0, 24.0));
        let over_tick = resp.hover_pos().is_some_and(|at| tick.expand(4.0).contains(at));
        if on || resp.hovered() {
            tick_mark(ui.painter(), tick.center(), on, over_tick, p);
        }
        if !resp.clicked() {
            return;
        }
        let path = file.path.clone();
        let (shift, ctrl) = ctx.input(|i| (i.modifiers.shift, i.modifiers.command));
        if shift && !self.picked.is_empty() {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            for &k in self.shown.iter().take(b + 1).skip(a) {
                self.picked.insert(self.shots[k].file.path.clone());
            }
        } else if ctrl || over_tick || !self.picked.is_empty() {
            self.anchor = i;
            if !self.picked.remove(&path) {
                self.picked.insert(path);
            }
        } else {
            self.viewer = Some(Viewer::new(self.paths_shown(), i));
        }
    }

    // ---------- look-alikes ----------

    fn start_alike(&mut self, ctx: &egui::Context) {
        let files: Vec<FileRec> = self.shown.iter().map(|&i| self.shots[i].file.clone()).collect();
        let (done, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let (tx, rx) = channel();
        self.search = Some(Search { done: done.clone(), stop: stop.clone(), total: files.len(), rx });
        (self.looking, self.alike) = (true, None);
        self.ticked.clear();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(alike::find(&files, &done, &stop));
            ctx.request_repaint();
        });
    }

    fn alike_ui(&mut self, ui: &mut egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs) -> Option<Ask> {
        let mut ask = None;
        let (mut n, mut bytes) = (0, 0);
        for f in self.alike.iter().flatten().flat_map(|g| &g.files).filter(|f| self.ticked.contains(&f.path)) {
            (n, bytes) = (n + 1, bytes + f.size);
        }
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() {
                self.leave_alike();
                return;
            }
            ui.label(RichText::new("Look-alikes").size(16.0).color(p.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                if n > 0 {
                    let text = RichText::new(format!("Move {} to Trash", count(n, "photo"))).color(Color32::WHITE);
                    if ui.add(Button::new(text).fill(p.accent_deep)).on_hover_text("You can undo this").clicked() {
                        ask = self.trash_ticked();
                    }
                    ui.label(RichText::new(time::size(bytes)).color(p.muted));
                }
            });
        });
        ui.add_space(6.0);
        if let Some(s) = &self.search {
            let done = s.done.load(Ordering::Relaxed).min(s.total);
            ui.add_space(70.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(format!("Comparing photos: {done} of {}", s.total)).color(p.text));
                ui.add_space(8.0);
                ui.add(egui::ProgressBar::new(done as f32 / s.total.max(1) as f32).desired_width(280.0).fill(p.accent));
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            return None;
        }
        let groups = self.alike.take()?;
        if groups.is_empty() {
            ui.add_space(70.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("No look-alikes. Every photo is different.").size(16.0).color(p.muted)));
        }
        egui::ScrollArea::vertical().id_salt("alike").auto_shrink(false).show(ui, |ui| {
            for g in &groups {
                let wide = ui.available_width() - 12.0;
                let cols = ((wide + GAP) / (140.0 + GAP)).floor().max(1.0) as usize;
                let rows = g.files.len().div_ceil(cols);
                let (r, _) = ui.allocate_exact_size(vec2(wide, 40.0 + rows as f32 * (164.0 + GAP) + 12.0), Sense::hover());
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let title = count(g.files.len(), "photo");
                ui.painter().text(r.min + vec2(0.0, 20.0), Align2::LEFT_CENTER, title, FontId::proportional(14.5), p.text);
                let all = g.files.iter().skip(1).all(|f| self.ticked.contains(&f.path));
                let b = Rect::from_min_size(r.min + vec2(90.0, 6.0), vec2(120.0, 28.0));
                if ui.put(b, Button::new(if all { "Keep them all" } else { "Keep the best" })).clicked() {
                    for (i, f) in g.files.iter().enumerate() {
                        if i == 0 || all {
                            self.ticked.remove(&f.path);
                        } else {
                            self.ticked.insert(f.path.clone());
                        }
                    }
                }
                for (i, f) in g.files.iter().enumerate() {
                    let at = r.min + vec2((i % cols) as f32 * (140.0 + GAP), 40.0 + (i / cols) as f32 * (164.0 + GAP));
                    let c = Rect::from_min_size(at, vec2(140.0, 140.0));
                    let id = egui::Id::unique(("alike", &f.path));
                    let resp = ui
                        .interact(c, id, Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(f.path.to_string_lossy());
                    picture(ui, p, ctx, thumbs, f, c);
                    let on = self.ticked.contains(&f.path);
                    if on {
                        ui.painter().rect_filled(c, CornerRadius::same(8), Color32::from_black_alpha(110));
                    }
                    let tick = c.min + vec2(20.0, 20.0);
                    tick_mark(ui.painter(), tick, on, resp.hovered(), p);
                    if i == 0 {
                        let tag = Rect::from_min_size(c.left_bottom() + vec2(8.0, -30.0), vec2(44.0, 22.0));
                        ui.painter().rect_filled(tag, CornerRadius::same(11), p.accent_deep);
                        ui.painter().text(tag.center(), Align2::CENTER_CENTER, "Best", FontId::proportional(12.0), Color32::WHITE);
                    }
                    let size = time::size(f.size);
                    ui.painter().text(c.left_bottom() + vec2(2.0, 12.0), Align2::LEFT_CENTER, size, FontId::proportional(11.5), p.muted);
                    if resp.clicked() {
                        let at_tick = resp.interact_pointer_pos().is_some_and(|q| (q - tick).length() < 18.0);
                        if !at_tick {
                            self.viewer = Some(Viewer::new(g.files.iter().map(|f| f.path.clone()).collect(), i));
                        } else if !self.ticked.remove(&f.path) {
                            self.ticked.insert(f.path.clone());
                        }
                    }
                }
            }
        });
        self.alike = Some(groups);
        ask
    }

    /// The ticked photos that are still what was compared; at least one of each group stays.
    fn trash_ticked(&mut self) -> Option<Ask> {
        let mut out = Vec::new();
        let mut changed = 0;
        for g in self.alike.iter().flatten() {
            let same = |f: &FileRec| {
                std::fs::metadata(&f.path).is_ok_and(|m| m.len() == f.size && m.modified().is_ok_and(|t| time::unix(t) == f.modified))
            };
            let mut go: Vec<&FileRec> = g.files.iter().filter(|f| self.ticked.contains(&f.path)).collect();
            let before = go.len();
            go.retain(|f| same(f));
            changed += before - go.len();
            let stays = g.files.iter().any(|f| !self.ticked.contains(&f.path) && f.path.is_file());
            out.extend(go.into_iter().skip(usize::from(!stays)).map(|f| f.path.clone()));
        }
        self.ticked.clear();
        if out.is_empty() {
            return (changed > 0).then(|| Ask::Say("Those photos have changed since. Look for look-alikes again".into()));
        }
        Some(Ask::Trash(out))
    }
}

/// A picture the viewer can show.
pub fn can_view(path: &Path) -> bool {
    formats::is_extra(path) || matches!(kinds::ext(path).as_str(), "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif")
}

/// A photo a person would call one: not an icon, a web picture or a drawing's source file.
fn is_photo(f: &FileRec) -> bool {
    if formats::is_extra(&f.path) {
        return f.size > 20_000;
    }
    if f.kind != Kind::Image {
        return false;
    }
    match kinds::ext(&f.path).as_str() {
        "jpg" | "jpeg" => f.size > 20_000,
        "png" | "webp" => f.size > 60_000,
        _ => false,
    }
}

fn month_name(month: &str) -> String {
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let name = month.split_once('-').and_then(|(y, m)| Some((y, MONTHS.get(m.parse::<usize>().ok()?.checked_sub(1)?)?)));
    name.map_or_else(|| "No date".into(), |(y, m)| format!("{m} {y}"))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// EXIF's `2023:03:04 05:06:07` as `2023-03-04 05:06:07`; None for the zeros some cameras write.
fn tidy_date(d: &str) -> Option<String> {
    let (day, clock) = d.trim().split_once(' ')?;
    let mut parts = day.split(':').map(str::parse::<u32>);
    let (y, m, d) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    let good = (1826..=9999).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d);
    good.then(|| format!("{y:04}-{m:02}-{d:02} {clock}"))
}

/// When each photo was taken: from last time if the file hasn't changed, else from the file.
/// Photos without a date are remembered too, with an empty one.
fn read_dates(files: &[FileRec], store: &Path, mut old: Dates) -> Dates {
    if old.is_empty() {
        for l in std::fs::read_to_string(store).unwrap_or_default().lines() {
            let mut parts = l.splitn(3, '\t');
            if let (Some(Ok(m)), Some(d), Some(path)) = (parts.next().map(str::parse), parts.next(), parts.next()) {
                old.insert(path.into(), (m, d.into()));
            }
        }
    }
    let mut out = Dates::with_capacity(files.len());
    let mut fresh = old.len() != files.len();
    for f in files {
        let known = old.remove(&f.path).filter(|d| d.0 == f.modified);
        let date = known.unwrap_or_else(|| {
            fresh = true;
            (f.modified, viewer::camera(&f.path).date.as_deref().and_then(tidy_date).unwrap_or_default())
        });
        out.insert(f.path.clone(), date);
    }
    if fresh {
        let mut text = String::new();
        for (p, (m, d)) in &out {
            if let Some(p) = p.to_str().filter(|p| !p.contains(['\n', '\r'])) {
                text += &format!("{m}\t{d}\t{p}\n");
            }
        }
        // Only a memory of what the files say: losing it means reading them again.
        let tmp = store.with_extension("tmp");
        let _ = store.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, store));
    }
    out
}

/// The photo filling a square, or its icon until it's ready.
fn picture(ui: &egui::Ui, p: &Pal, ctx: &egui::Context, thumbs: &mut Thumbs, f: &FileRec, r: Rect) {
    let round = CornerRadius::same(8);
    ui.painter().rect_filled(r, round, p.card);
    let Some(tex) = thumbs.get(&f.path, f.modified, f.size, ctx) else {
        let icon = Rect::from_center_size(r.center(), egui::Vec2::splat(crate::icons::PEEK));
        crate::icons::paint(ui.painter(), icon, Kind::Image, &kinds::ext(&f.path), p);
        return;
    };
    let shape = tex.aspect_ratio();
    let cut = if shape > 1.0 { vec2((1.0 - 1.0 / shape) / 2.0, 0.0) } else { vec2(0.0, (1.0 - shape) / 2.0) };
    let uv = Rect::from_min_max(pos2(cut.x, cut.y), pos2(1.0 - cut.x, 1.0 - cut.y));
    egui::Image::new(tex).uv(uv).corner_radius(round).paint_at(ui, r);
}

fn tick_mark(painter: &egui::Painter, c: egui::Pos2, on: bool, hot: bool, p: &Pal) {
    let fill = if on { p.accent_deep } else { Color32::from_black_alpha(if hot { 150 } else { 90 }) };
    painter.circle(c, 11.0, fill, Stroke::new(1.5, Color32::WHITE));
    if on || hot {
        let pts = vec![c + vec2(-4.5, 0.5), c + vec2(-1.5, 3.8), c + vec2(4.8, -3.6)];
        painter.add(egui::Shape::line(pts, Stroke::new(2.0, Color32::WHITE)));
    }
}

/// Starts Photoloft if it's installed, else opens its page.
fn open_photoloft() -> Result<(), String> {
    let name = if cfg!(windows) { "photoloft.exe" } else { "photoloft" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    dirs.extend(std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin")));
    let app = dirs.iter().map(|d| d.join(name)).find(|f| f.is_file());
    let mac = Path::new("/Applications/Photoloft.app");
    match app {
        Some(app) => {
            let mut child = std::process::Command::new(app).spawn().map_err(|e| format!("Couldn't open Photoloft: {e}"))?;
            std::thread::spawn(move || child.wait());
        }
        None if cfg!(target_os = "macos") && mac.exists() => crate::app::open_path(mac),
        None => crate::app::open_path(Path::new("https://photoloft.pages.dev")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str, size: u64) -> FileRec {
        let path = PathBuf::from(path);
        FileRec { kind: kinds::of(&path, false), path, size, modified: 5 }
    }

    #[test]
    fn dates_and_months() {
        assert_eq!(tidy_date("2023:03:04 05:06:07").as_deref(), Some("2023-03-04 05:06:07"));
        assert_eq!(tidy_date("0000:00:00 00:00:00"), None);
        assert_eq!(tidy_date("rubbish"), None);
        assert_eq!(month_name("2026-12"), "December 2026");
        assert_eq!(month_name(""), "No date");
        assert_eq!(count(1, "photo"), "1 photo");
    }

    #[test]
    fn only_real_photos_are_shown() {
        assert!(is_photo(&rec("/a/IMG_1.JPG", 2_000_000)));
        assert!(is_photo(&rec("/a/x.raf", 2_000_000)), "RAW files the file list doesn't know");
        assert!(!is_photo(&rec("/a/logo.png", 4_000)));
        assert!(!is_photo(&rec("/a/icon.svg", 400_000)));
    }

    #[test]
    fn months_become_rows() {
        let mut ph = Photos::new(PathBuf::new());
        for (n, when) in ["2026-12-03", "2026-12-02", "2026-12-01", "2026-11-30"].into_iter().enumerate() {
            ph.shots.push(Shot { file: rec(&format!("/a/{n}.jpg"), 90_000), when: when.into() });
        }
        ph.lay_out(2, 100.0, "");
        let rows: Vec<String> = ph
            .rows
            .iter()
            .map(|r| match r {
                Row::Month(m, n) => format!("{m} {n}"),
                Row::Shots(a, b) => format!("{a}..{b}"),
            })
            .collect();
        assert_eq!(rows, ["December 2026 3", "0..2", "2..3", "November 2026 1", "3..4"]);
        ph.lay_out(2, 100.0, "3.jpg");
        assert_eq!(ph.shown, [3]);
    }

    #[test]
    fn a_whole_group_is_never_thrown_away() {
        let d = crate::fsops::tests::scratch("alike-trash");
        let files: Vec<FileRec> = ["a.jpg", "b.jpg"]
            .iter()
            .map(|n| {
                let path = d.join(n);
                std::fs::write(&path, b"photo").unwrap();
                let m = std::fs::metadata(&path).unwrap();
                FileRec { path, size: m.len(), modified: time::unix(m.modified().unwrap()), kind: Kind::Image }
            })
            .collect();
        let mut ph = Photos::new(PathBuf::new());
        ph.ticked = files.iter().map(|f| f.path.clone()).collect();
        ph.alike = Some(vec![Group { files: files.clone() }]);
        let Some(Ask::Trash(go)) = ph.trash_ticked() else { panic!("nothing to trash") };
        assert_eq!(go, [files[1].path.clone()]);
        // A photo that was changed after comparing isn't touched.
        ph.ticked = [files[1].path.clone()].into();
        std::fs::write(&files[1].path, b"a new picture").unwrap();
        assert!(matches!(ph.trash_ticked(), Some(Ask::Say(_))));
        let _ = std::fs::remove_dir_all(&d);
    }
}
