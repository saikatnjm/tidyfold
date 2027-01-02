//! The photo viewer of the optional Photos screen: zoom, slideshow and fixes that never touch the
//! original ("Save a copy" writes a new file). One worker thread decodes; the photos before and
//! after are made ready early, and big ones are drawn in tiles only while zoomed in.
use crate::edits::{clean_crop, rotate_rect, unrotate_rect, Edits, Tone};
use crate::player::{button, label, shade, Icon, StayAwake};
use crate::theme::{self, Pal};
use crate::{formats, raw};
use eframe::egui::{
    self, pos2, vec2, Align2, Button, Color32, ColorImage, CornerRadius, Key, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2,
};
use image::RgbaImage;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, Weak};

/// The longest side drawn while a photo fits the window; also the biggest texture allowed.
const SIDE: u32 = 2048;
const PANEL: f32 = 250.0;

pub enum Ask {
    Close,
    Trash(PathBuf),
    /// A copy with the fixes was written here.
    Saved(PathBuf),
    Say(String),
}

#[derive(Clone, PartialEq)]
struct Want {
    path: PathBuf,
    edits: Edits,
    full: bool,
}

struct Made {
    want: Want,
    /// Where each piece goes (0..1 of the picture), and its pixels.
    tiles: Result<Vec<(Rect, ColorImage)>, String>,
    size: [u32; 2],
    facts: Vec<String>,
}

#[derive(Clone)]
struct Pic {
    tiles: Vec<(Rect, TextureHandle)>,
    size: [u32; 2],
    edits: Edits,
    full: bool,
    facts: Vec<String>,
    error: Option<String>,
}

#[derive(Default)]
struct Queue {
    /// Wanted, the most wanted last; and what the worker is on.
    jobs: Mutex<(Vec<Want>, Option<Want>)>,
    ready: Condvar,
}

/// Wakes the worker when the viewer closes, so that its thread ends.
struct Work(Arc<Queue>);

impl Drop for Work {
    fn drop(&mut self) {
        self.0.jobs.lock().unwrap_or_else(|e| e.into_inner()).0.clear();
        self.0.ready.notify_all();
    }
}

pub struct Viewer {
    list: Vec<PathBuf>,
    at: usize,
    pics: HashMap<PathBuf, Pic>,
    /// Fixes made since the viewer opened, by photo. They last until it closes or a copy is saved.
    fixes: HashMap<PathBuf, Edits>,
    zoom: f32,
    pan: Vec2,
    panel: bool,
    /// The crop being drawn, on the photo as it is shown.
    crop: Option<[f32; 4]>,
    /// Which part of the crop is held: left, top, right, bottom; all four to move it.
    held: [bool; 4],
    /// Slideshow: when the next photo comes.
    next_at: Option<f64>,
    pace: f64,
    /// The photo before this one, while it fades away.
    fade: Option<(Pic, f64)>,
    moved_at: f64,
    /// A short message over the photo, and when it goes.
    flash: Option<(String, f64)>,
    saving: Option<Receiver<Result<PathBuf, String>>>,
    full_screen: bool,
    awake: StayAwake,
    work: Work,
    tx: Sender<Made>,
    rx: Receiver<Made>,
    started: bool,
}

impl Viewer {
    pub fn new(list: Vec<PathBuf>, at: usize) -> Viewer {
        let (tx, rx) = channel();
        Viewer {
            at: at.min(list.len().saturating_sub(1)),
            list,
            pics: HashMap::new(),
            fixes: HashMap::new(),
            zoom: 1.0,
            pan: Vec2::ZERO,
            panel: false,
            crop: None,
            held: [false; 4],
            next_at: None,
            pace: 5.0,
            fade: None,
            moved_at: 0.0,
            flash: None,
            saving: None,
            full_screen: false,
            awake: StayAwake::default(),
            work: Work(Arc::default()),
            tx,
            rx,
            started: false,
        }
    }

    /// Starts showing one photo after the other, filling the screen.
    pub fn slideshow(&mut self, ctx: &egui::Context) {
        self.next_at = Some(ctx.input(|i| i.time) + self.pace);
        (self.panel, self.crop) = (false, None);
        self.fill(ctx, true);
    }

    fn stop_slideshow(&mut self, ctx: &egui::Context) {
        self.next_at = None;
        self.awake.set(false);
        self.fill(ctx, false);
    }

    fn fill(&mut self, ctx: &egui::Context, on: bool) {
        if self.full_screen != on {
            self.full_screen = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
    }

    fn close(&mut self, ctx: &egui::Context) -> Option<Ask> {
        self.stop_slideshow(ctx);
        Some(Ask::Close)
    }

    /// Screenshot mode: opens the fixes, with one applied.
    pub fn pose(&mut self, fixes: bool, crop: bool) {
        self.panel = fixes;
        if fixes && !crop {
            self.fixes.insert(self.list[self.at].clone(), Edits { auto: true, light: 0.3, ..Default::default() });
        }
        if crop {
            self.crop = Some([0.15, 0.1, 0.85, 0.9]);
        }
    }

    pub fn settled(&self) -> bool {
        self.pics.get(&self.list[self.at]).is_some_and(|p| p.edits == self.edits_shown(self.at))
    }

    fn step(&mut self, by: isize, time: f64) {
        let n = self.list.len() as isize;
        let to = self.at as isize + by;
        // A slideshow goes round; the arrows stop at the ends.
        let to = if self.next_at.is_some() { to.rem_euclid(n) } else { to.clamp(0, n - 1) };
        if to as usize != self.at {
            self.fade = self.pics.get(&self.list[self.at]).cloned().map(|p| (p, time));
            self.at = to as usize;
            self.fresh();
        }
        if self.next_at.is_some() {
            self.next_at = Some(time + self.pace);
        }
    }

    fn fresh(&mut self) {
        (self.zoom, self.pan, self.crop) = (1.0, Vec2::ZERO, None);
    }

    /// The photo went to the Trash: carry on with the next one. False when none is left.
    fn drop_current(&mut self) -> bool {
        let gone = self.list.remove(self.at);
        self.pics.remove(&gone);
        self.at = self.at.min(self.list.len().saturating_sub(1));
        self.fade = None;
        self.fresh();
        !self.list.is_empty()
    }

    fn fixes(&self) -> Edits {
        self.fixes.get(&self.list[self.at]).cloned().unwrap_or_default()
    }

    /// The fixes to draw a photo with: while cropping, the whole of it is shown.
    fn edits_shown(&self, at: usize) -> Edits {
        let mut e = self.fixes.get(&self.list[at]).cloned().unwrap_or_default();
        if at == self.at && self.crop.is_some() {
            e.crop = None;
        }
        e
    }

    fn poll(&mut self, ctx: &egui::Context, full: bool) {
        while let Ok(m) = self.rx.try_recv() {
            let name = format!("photo:{}", m.want.path.display());
            let (tiles, error) = match m.tiles {
                Ok(t) => (t.into_iter().map(|(r, img)| (r, ctx.load_texture(&name, img, egui::TextureOptions::LINEAR))).collect(), None),
                Err(e) => (Vec::new(), Some(e)),
            };
            let pic = Pic { tiles, size: m.size, edits: m.want.edits, full: m.want.full, facts: m.facts, error };
            self.pics.insert(m.want.path, pic);
        }
        if !self.started {
            self.started = true;
            let (queue, tx, ctx) = (Arc::downgrade(&self.work.0), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || work(&queue, &tx, &ctx));
        }
        // The neighbours are made ready too; everything else is let go.
        let n = self.list.len();
        let near = [(self.at + n - 1) % n, (self.at + 1) % n, self.at];
        let keep: Vec<&PathBuf> = near.iter().map(|&i| &self.list[i]).collect();
        self.pics.retain(|p, _| keep.contains(&p));
        let mut wanted: Vec<Want> = Vec::new();
        for i in near {
            let want = Want { path: self.list[i].clone(), edits: self.edits_shown(i), full: full && i == self.at };
            let have = self.pics.get(&want.path);
            // Pieces drawn for zooming are only kept for the photo being looked at.
            let done =
                have.is_some_and(|p| p.error.is_some() || (p.edits == want.edits && (p.full || !want.full) && (i == self.at || !p.full)));
            if !done && !wanted.contains(&want) {
                wanted.push(want);
            }
        }
        let mut jobs = self.work.0.jobs.lock().unwrap_or_else(|e| e.into_inner());
        wanted.retain(|w| jobs.1.as_ref() != Some(w));
        if jobs.0 != wanted {
            jobs.0 = wanted;
            self.work.0.ready.notify_one();
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Ask> {
        let ctx = ui.ctx().clone();
        let p = theme::pal_for(true);
        ui.style_mut().visuals = theme::visuals(p, true);
        let whole = ui.max_rect();
        let time = ctx.input(|i| i.time);
        if self.moved_at == 0.0 || ctx.input(|i| i.pointer.delta() != Vec2::ZERO || i.pointer.any_down()) {
            self.moved_at = time;
        }
        ui.painter().rect_filled(whole, CornerRadius::ZERO, Color32::from_rgb(12, 12, 11));

        let mut ask = self.keys(&ctx, time);
        if self.list.is_empty() {
            return self.close(&ctx);
        }
        if let Some(got) = self.saving.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.saving = None;
            let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text = got.as_ref().map_or_else(|e| format!("Couldn't save the copy: {e}"), |p| format!("Saved “{}”", name(p)));
            self.flash = Some((text.clone(), time + 3.0));
            ask = Some(got.map_or(Ask::Say(text), Ask::Saved));
        }
        let area = if self.panel { whole.with_max_x(whole.right() - PANEL) } else { whole };
        let shown = self.picture(ui, area, time);
        if self.crop.is_some() {
            self.crop_ui(ui, shown, &p);
        }

        // Slideshow: on to the next photo once it's ready.
        if let Some(at) = self.next_at {
            self.awake.set(true);
            if time >= at && self.pics.contains_key(&self.list[(self.at + 1) % self.list.len()]) {
                self.step(1, time);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((at - time).clamp(0.05, 1.0)));
        }

        let show = self.next_at.is_none() || time - self.moved_at < 2.0;
        let k = ctx.animate_bool_with_time(egui::Id::unique("viewer-bar"), show, theme::anim(0.22));
        if !show {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
        if k > 0.0 {
            ui.scope(|ui| {
                ui.set_opacity(k);
                ask = self.bar(ui, area, time).or(ask.take());
            });
        }
        if let Some((text, until)) = &mut self.flash {
            *until = until.min(time + 3.0);
            if time < *until {
                let g = ui.painter().layout_no_wrap(text.clone(), egui::FontId::proportional(15.0), Color32::WHITE);
                let r = Rect::from_center_size(pos2(area.center().x, area.bottom() - 44.0), g.size() + vec2(30.0, 16.0));
                ui.painter().rect_filled(r, CornerRadius::same(12), Color32::from_black_alpha(190));
                ui.painter().galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(*until - time));
            } else {
                self.flash = None;
            }
        }
        if self.panel {
            ask = self.fixes_ui(ui, whole.with_min_x(area.right()), &p).or(ask);
        }
        ask
    }

    fn keys(&mut self, ctx: &egui::Context, time: f64) -> Option<Ask> {
        let hit = |k: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        if hit(Key::Escape) {
            if self.crop.take().is_some() {
                return None;
            }
            if self.next_at.is_some() {
                self.stop_slideshow(ctx);
                return None;
            }
            if self.full_screen {
                self.fill(ctx, false);
                return None;
            }
            return self.close(ctx);
        }
        if self.crop.is_some() {
            if hit(Key::Enter) {
                self.apply_crop();
            }
            return None;
        }
        if hit(Key::ArrowLeft) || hit(Key::PageUp) {
            self.step(-1, time);
        }
        if hit(Key::ArrowRight) || hit(Key::PageDown) {
            self.step(1, time);
        }
        if hit(Key::Space) {
            if self.next_at.is_some() {
                self.stop_slideshow(ctx);
            } else {
                self.slideshow(ctx);
            }
        }
        if hit(Key::F) || hit(Key::F11) {
            self.fill(ctx, !self.full_screen);
        }
        if hit(Key::E) {
            self.panel = !self.panel;
        }
        if hit(Key::R) {
            self.turn(1);
        }
        if hit(Key::Num0) {
            (self.zoom, self.pan) = (1.0, Vec2::ZERO);
        }
        if hit(Key::Plus) || hit(Key::Equals) {
            self.zoom = (self.zoom * 1.4).min(40.0);
        }
        if hit(Key::Minus) {
            self.zoom = (self.zoom / 1.4).max(1.0);
        }
        if hit(Key::Delete) {
            return self.trash();
        }
        None
    }

    fn trash(&mut self) -> Option<Ask> {
        let path = self.list[self.at].clone();
        self.drop_current();
        self.flash = Some(("Moved to the Trash".into(), f64::INFINITY));
        Some(Ask::Trash(path))
    }

    /// Draws the photo and handles zooming and dragging. Returns where the photo is.
    fn picture(&mut self, ui: &mut egui::Ui, area: Rect, time: f64) -> Rect {
        let ctx = ui.ctx().clone();
        let resp = ui.interact(area, egui::Id::unique("viewer-photo"), Sense::click_and_drag());
        let pic = self.pics.get(&self.list[self.at]).cloned();
        let ppp = ctx.pixels_per_point();
        let place = |pic: &Pic, zoom: f32, pan: Vec2| {
            let size = vec2(pic.size[0].max(1) as f32, pic.size[1].max(1) as f32) / ppp;
            let fit = (area.width() / size.x).min(area.height() / size.y).min(1.0);
            Rect::from_center_size(area.center() + pan, size * fit * zoom)
        };

        let mut full = false;
        let mut shown = area;
        if let Some(pic) = &pic {
            let old = place(pic, self.zoom, self.pan);
            if self.crop.is_none() {
                let (scroll, pinch, at) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
                let by = if resp.hovered() { pinch * (scroll / 240.0).exp() } else { 1.0 };
                let most = (8.0 * pic.size[0].max(pic.size[1]) as f32 / ppp / old.width().max(old.height()) * self.zoom).max(4.0);
                let mut to = (self.zoom * by).clamp(1.0, most);
                if resp.double_clicked() {
                    // One photo pixel for each screen pixel, or back to the whole photo.
                    let real = pic.size[0] as f32 / ppp / (old.width() / self.zoom);
                    to = if self.zoom > 1.01 { 1.0 } else { real.max(2.0) };
                }
                if to != self.zoom {
                    // What's under the pointer stays there.
                    let at = at.unwrap_or(area.center()) - area.center();
                    self.pan = at - (at - self.pan) * (to / self.zoom);
                    self.zoom = to;
                }
                if resp.dragged() {
                    self.pan += resp.drag_delta();
                }
            }
            // Never lose the photo off the side.
            let now = place(pic, self.zoom, Vec2::ZERO).size();
            let room = ((now - area.size()) / 2.0).max(Vec2::ZERO);
            self.pan = self.pan.clamp(-room, room);
            shown = place(pic, self.zoom, self.pan);
            full = shown.width().max(shown.height()) * ppp > SIDE as f32 * 1.05 && pic.size[0].max(pic.size[1]) > SIDE;
            if room != Vec2::ZERO && resp.hovered() {
                ctx.set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
        }
        self.poll(&ctx, full);

        let painter = ui.painter().with_clip_rect(area);
        let draw = |pic: &Pic, r: Rect, k: f32| {
            for (part, tex) in &pic.tiles {
                let at = |q: Pos2| r.min + q.to_vec2() * r.size();
                let to = Rect::from_min_max(at(part.min), at(part.max));
                if to.intersects(area) {
                    painter.image(tex.id(), to, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(k));
                }
            }
        };
        let secs = theme::anim(if self.next_at.is_some() { 0.8 } else { 0.16 });
        if let Some((old, since)) = &self.fade {
            let k = if secs > 0.0 { ((time - since) as f32 / secs).clamp(0.0, 1.0) } else { 1.0 };
            if k < 1.0 {
                draw(old, place(old, 1.0, Vec2::ZERO), 1.0 - k);
                if let Some(pic) = &pic {
                    draw(pic, shown, k);
                }
                ctx.request_repaint();
                return shown;
            }
            self.fade = None;
        }
        match &pic {
            Some(pic) => {
                draw(pic, shown, 1.0);
                if let Some(e) = &pic.error {
                    label(&painter, area.center(), Align2::CENTER_CENTER, e, 16.0);
                }
            }
            None => _ = ui.put(Rect::from_center_size(area.center(), vec2(28.0, 28.0)), egui::Spinner::new()),
        }
        shown
    }

    fn bar(&mut self, ui: &mut egui::Ui, area: Rect, time: f64) -> Option<Ask> {
        let ctx = ui.ctx().clone();
        shade(ui.painter(), Rect::from_min_size(area.min, vec2(area.width(), 90.0)), true);
        let y = area.top() + 31.0;
        let spot = |x: f32| Rect::from_center_size(pos2(x, y), vec2(38.0, 38.0));
        if button(ui, spot(area.left() + 33.0), Icon::Back, "Back to your photos (Esc)", true) {
            return self.close(&ctx);
        }
        let mut ask = None;
        let mut x = area.right() - 33.0;
        let mut next = || {
            x -= 44.0;
            spot(x + 44.0)
        };
        let (icon, tip) = if self.full_screen { (Icon::Window, "Leave full screen (F)") } else { (Icon::Full, "Full screen (F)") };
        if button(ui, next(), icon, tip, true) {
            self.fill(&ctx, !self.full_screen);
        }
        if button(ui, next(), Icon::Bin, "Move to the Trash (Delete)", self.crop.is_none()) {
            ask = self.trash();
            if self.list.is_empty() {
                return ask;
            }
        }
        if button(ui, next(), Icon::Fix, "Fix this photo (E)", self.next_at.is_none()) {
            self.panel = !self.panel;
        }
        if button(ui, next(), Icon::Turn, "Turn (R)", self.crop.is_none()) {
            self.turn(1);
        }
        let playing = self.next_at.is_some();
        if button(ui, next(), if playing { Icon::Pause } else { Icon::Play }, "Slideshow (Space)", self.list.len() > 1) {
            if playing {
                self.stop_slideshow(&ctx);
            } else {
                self.slideshow(&ctx);
            }
        }
        if playing {
            let r = next();
            let words = format!("{:.0} s", self.pace);
            let resp = ui.interact(r, egui::Id::unique("viewer-pace"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            label(ui.painter(), r.center(), Align2::CENTER_CENTER, &words, 15.0);
            if resp.on_hover_text("Time for each photo").clicked() {
                self.pace = if self.pace < 4.0 {
                    5.0
                } else if self.pace < 8.0 {
                    10.0
                } else {
                    3.0
                };
                self.next_at = Some(time + self.pace);
            }
        }
        let name = self.list[self.at].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let clip = Rect::from_min_max(pos2(area.left() + 62.0, area.top()), pos2(x, area.top() + 62.0));
        let text = format!("{name}   {} of {}", self.at + 1, self.list.len());
        label(&ui.painter().with_clip_rect(clip), clip.left_center(), Align2::LEFT_CENTER, &text, 15.0);

        // Previous and next, at the sides.
        if self.crop.is_none() && self.next_at.is_none() {
            let side = |x: f32| Rect::from_center_size(pos2(x, area.center().y), vec2(38.0, 38.0));
            // A soft dark round behind each arrow, or it's lost on a bright or busy photo.
            let back = |r: Rect| _ = ui.painter().circle_filled(r.center(), 19.0, Color32::from_black_alpha(110));
            if self.at > 0 {
                back(side(area.left() + 30.0));
            }
            if self.at + 1 < self.list.len() {
                back(side(area.right() - 30.0));
            }
            if self.at > 0 && button(ui, side(area.left() + 30.0), Icon::Left, "Previous (←)", true) {
                self.step(-1, time);
            }
            if self.at + 1 < self.list.len() && button(ui, side(area.right() - 30.0), Icon::Right, "Next (→)", true) {
                self.step(1, time);
            }
        }
        ask
    }

    fn change(&mut self, f: impl FnOnce(&mut Edits)) {
        let mut e = self.fixes();
        f(&mut e);
        let path = self.list[self.at].clone();
        if e.is_empty() {
            self.fixes.remove(&path);
        } else {
            self.fixes.insert(path, e);
        }
    }

    fn turn(&mut self, by: u8) {
        self.change(|e| e.rot = (e.rot + by) % 4);
        (self.zoom, self.pan) = (1.0, Vec2::ZERO);
    }

    fn apply_crop(&mut self) {
        let Some(c) = self.crop.take() else { return };
        // A crop of everything is no crop.
        let whole = c[0] < 0.003 && c[1] < 0.003 && c[2] > 0.997 && c[3] > 0.997;
        self.change(|e| e.crop = (!whole).then(|| clean_crop(unrotate_rect(c, e.rot))));
    }

    fn fixes_ui(&mut self, ui: &mut egui::Ui, r: Rect, p: &Pal) -> Option<Ask> {
        ui.painter().rect_filled(r, CornerRadius::ZERO, p.panel);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(18.0)));
        let ui = &mut ui;
        ui.spacing_mut().item_spacing.y = 8.0;
        let wide = vec2(ui.available_width(), 32.0);
        ui.label(RichText::new("Fix this photo").size(17.0).color(p.text));
        ui.label(RichText::new("The original is never changed.").size(12.0).color(p.muted));
        ui.add_space(4.0);
        if self.crop.is_some() {
            ui.label(RichText::new("Drag the corners and sides to choose what stays.").color(p.text));
            if ui.add_sized(wide, Button::new(RichText::new("Crop").color(Color32::WHITE)).fill(p.accent_deep)).clicked() {
                self.apply_crop();
            } else if ui.add_sized(wide, Button::new("Cancel")).clicked() {
                self.crop = None;
            }
            return None;
        }
        let was = self.fixes();
        let mut e = was.clone();
        if ui.add_sized(wide, Button::selectable(e.auto, "Automatic fix")).on_hover_text("Better contrast and colours").clicked() {
            e.auto = !e.auto;
        }
        ui.label(RichText::new("Brighten shadows").color(p.muted));
        ui.spacing_mut().slider_width = wide.x;
        ui.add(egui::Slider::new(&mut e.light, 0.0..=1.0).show_value(false));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let third = vec2((wide.x - 12.0) / 3.0, 30.0);
            for (tone, name) in [(Tone::Color, "Colour"), (Tone::Bw, "B&W"), (Tone::Sepia, "Sepia")] {
                if ui.add(Button::selectable(e.tone == tone, name).min_size(third)).clicked() {
                    e.tone = tone;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let half = vec2((wide.x - 6.0) / 2.0, 30.0);
            if ui.add(Button::new("Turn left").min_size(half)).clicked() {
                e.rot = (e.rot + 3) % 4;
            }
            if ui.add(Button::new("Turn right").min_size(half)).clicked() {
                e.rot = (e.rot + 1) % 4;
            }
        });
        if ui.add_sized(wide, Button::new("Crop…")).clicked() {
            self.crop = Some(e.crop.map_or([0.08, 0.08, 0.92, 0.92], |c| rotate_rect(c, e.rot)));
            (self.zoom, self.pan) = (1.0, Vec2::ZERO);
        }
        if e != was {
            self.change(|x| *x = e.clone());
        }
        ui.add_space(6.0);
        let busy = self.saving.is_some();
        let save = Button::new(RichText::new(if busy { "Saving…" } else { "Save a copy" }).color(Color32::WHITE));
        if ui.add_enabled_ui(!e.is_empty() && !busy, |ui| ui.add_sized(wide, save.fill(p.accent_deep))).inner.clicked() {
            let (tx, rx) = channel();
            let (path, ctx) = (self.list[self.at].clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let _ = tx.send(save_copy(&path, &e));
                ctx.request_repaint();
            });
            self.saving = Some(rx);
        } else if !was.is_empty() && ui.add_sized(wide, Button::new("Undo all")).clicked() {
            self.change(|x| *x = Edits::default());
        }
        ui.add_space(10.0);
        for f in self.pics.get(&self.list[self.at]).map(|p| p.facts.clone()).unwrap_or_default() {
            ui.add(egui::Label::new(RichText::new(f).size(12.5).color(p.muted)).wrap());
        }
        None
    }

    fn crop_ui(&mut self, ui: &mut egui::Ui, photo: Rect, p: &Pal) {
        let Some(c) = &mut self.crop else { return };
        let to = |c: &[f32; 4]| {
            let at = |x: f32, y: f32| photo.min + vec2(x * photo.width(), y * photo.height());
            Rect::from_min_max(at(c[0], c[1]), at(c[2], c[3]))
        };
        let resp = ui.interact(photo.expand(12.0), egui::Id::unique("viewer-crop"), Sense::drag());
        let r = to(c);
        // The sides near the pointer; inside, all four: that moves it.
        let near = |at: Pos2| {
            let (x, y) = ((r.left() - 14.0..=r.right() + 14.0).contains(&at.x), (r.top() - 14.0..=r.bottom() + 14.0).contains(&at.y));
            let mut h = [
                y && (at.x - r.left()).abs() < 14.0,
                x && (at.y - r.top()).abs() < 14.0,
                y && (at.x - r.right()).abs() < 14.0,
                x && (at.y - r.bottom()).abs() < 14.0,
            ];
            if h == [false; 4] && r.contains(at) {
                h = [true; 4];
            }
            h
        };
        if resp.drag_started() {
            self.held = ui.ctx().input(|i| i.pointer.press_origin()).map(near).unwrap_or_default();
        }
        if resp.dragged() {
            let mut d = resp.drag_delta() / photo.size();
            if self.held == [true; 4] {
                d = d.clamp(vec2(-c[0], -c[1]), vec2(1.0 - c[2], 1.0 - c[3]));
            }
            for (i, held) in self.held.into_iter().enumerate() {
                if held {
                    c[i] = (c[i] + if i % 2 == 0 { d.x } else { d.y }).clamp(0.0, 1.0);
                }
            }
            // The sides stop before they meet.
            for (a, b) in [(0, 2), (1, 3)] {
                if c[b] - c[a] < 0.05 {
                    if self.held[a] {
                        c[a] = (c[b] - 0.05).max(0.0);
                    }
                    if c[b] - c[a] < 0.05 {
                        c[b] = c[a] + 0.05;
                    }
                }
            }
        }
        if let Some(at) = resp.hover_pos() {
            use egui::CursorIcon as C;
            let h = if resp.dragged() { self.held } else { near(at) };
            ui.ctx().set_cursor_icon(match h {
                [true, true, true, true] => C::Move,
                [true, true, ..] | [_, _, true, true] => C::ResizeNwSe,
                [_, true, true, _] | [true, _, _, true] => C::ResizeNeSw,
                [true, ..] | [_, _, true, _] => C::ResizeHorizontal,
                [_, true, ..] | [.., true] => C::ResizeVertical,
                _ => C::Default,
            });
        }
        let r = to(c);
        let dark = Color32::from_black_alpha(150);
        for side in [
            Rect::from_min_max(photo.min, pos2(photo.right(), r.top())),
            Rect::from_min_max(pos2(photo.left(), r.bottom()), photo.max),
            Rect::from_min_max(pos2(photo.left(), r.top()), pos2(r.left(), r.bottom())),
            Rect::from_min_max(pos2(r.right(), r.top()), pos2(photo.right(), r.bottom())),
        ] {
            ui.painter().rect_filled(side, CornerRadius::ZERO, dark);
        }
        let thin = Stroke::new(1.0, Color32::from_white_alpha(70));
        for k in [1.0 / 3.0, 2.0 / 3.0] {
            ui.painter().vline(r.left() + r.width() * k, r.y_range(), thin);
            ui.painter().hline(r.x_range(), r.top() + r.height() * k, thin);
        }
        ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Middle);
        for at in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()] {
            ui.painter().circle(at, 6.0, Color32::WHITE, Stroke::new(1.5, p.accent_deep));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The worker
// ---------------------------------------------------------------------------------------------

type Base = (PathBuf, RgbaImage, [u32; 2], Vec<String>);

fn work(queue: &Weak<Queue>, tx: &Sender<Made>, ctx: &egui::Context) {
    // Decoded photos at screen size, before fixes: moving a slider doesn't read the file again.
    let mut bases: VecDeque<Base> = VecDeque::new();
    loop {
        let want = {
            let Some(q) = queue.upgrade() else { return };
            let mut jobs = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.1 = None;
            if let Some(w) = jobs.0.pop() {
                jobs.1 = Some(w.clone());
                w
            } else {
                // Woken by new work or by the viewer closing; the pause covers a missed wake.
                let _ = q.ready.wait_timeout(jobs, std::time::Duration::from_secs(2));
                continue;
            }
        };
        let made = make(&want, &mut bases);
        let (tiles, size, facts) = match made {
            Ok((t, s, f)) => (Ok(t), s, f),
            Err(e) => (Err(e), [1, 1], Vec::new()),
        };
        if tx.send(Made { want, tiles, size, facts }).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

type Drawn = (Vec<(Rect, ColorImage)>, [u32; 2], Vec<String>);

fn make(want: &Want, bases: &mut VecDeque<Base>) -> Result<Drawn, String> {
    if want.full {
        let img = want.edits.apply(formats::open(&want.path)?.to_rgba8());
        let size = [img.width(), img.height()];
        return Ok((cut(&img), size, facts(&want.path, size)));
    }
    if !bases.iter().any(|b| b.0 == want.path) {
        let img = formats::open(&want.path)?;
        let size = [img.width(), img.height()];
        let small = if size[0].max(size[1]) > SIDE { img.thumbnail(SIDE, SIDE) } else { img };
        while bases.len() >= 3 {
            bases.pop_front();
        }
        bases.push_back((want.path.clone(), small.to_rgba8(), size, facts(&want.path, size)));
    }
    let base = bases.iter().find(|b| b.0 == want.path).ok_or("Can't show this photo")?;
    let img = want.edits.apply(base.1.clone());
    // The size the photo would have with these fixes at full quality.
    let grow = base.2[0] as f32 / base.1.width().max(1) as f32;
    let size = [img.width(), img.height()].map(|s| (s as f32 * grow).round() as u32);
    Ok((cut(&img), size, base.3.clone()))
}

/// Pieces small enough for any graphics card.
fn cut(img: &RgbaImage) -> Vec<(Rect, ColorImage)> {
    let (w, h) = img.dimensions();
    let mut out = Vec::new();
    for y in (0..h).step_by(SIDE as usize) {
        for x in (0..w).step_by(SIDE as usize) {
            let (cw, ch) = (SIDE.min(w - x), SIDE.min(h - y));
            let at = |x: u32, y: u32| pos2(x as f32 / w as f32, y as f32 / h as f32);
            let piece = image::imageops::crop_imm(img, x, y, cw, ch).to_image();
            let piece = ColorImage::from_rgba_unmultiplied([cw as usize, ch as usize], piece.as_raw());
            out.push((Rect::from_min_max(at(x, y), at(x + cw, y + ch)), piece));
        }
    }
    out
}

/// The EXIF block of a JPEG, found in its first bytes without decoding it.
fn jpeg_exif(head: &[u8]) -> Option<&[u8]> {
    if !head.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while let Some(&[0xFF, kind, a, b]) = head.get(i..i + 4) {
        let len = usize::from(a) << 8 | usize::from(b);
        if kind == 0xDA || len < 2 {
            return None; // the picture starts: no EXIF
        }
        let body = head.get(i + 4..(i + 2 + len).min(head.len()))?;
        if kind == 0xE1 && body.starts_with(b"Exif\0\0") {
            return Some(&body[6..]);
        }
        i += 2 + len;
    }
    None
}

/// What the camera wrote into the file. Reads only its beginning.
pub fn camera(path: &Path) -> raw::Meta {
    use std::io::Read;
    if formats::is_extra(path) {
        return formats::details(path).meta;
    }
    let mut meta = raw::Meta::default();
    let mut head = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(192 * 1024).read_to_end(&mut head));
    if let Some(exif) = read.ok().and_then(|_| jpeg_exif(&head)) {
        let _ = raw::Src::new(std::io::Cursor::new(exif)).and_then(|mut s| raw::tiff(&mut s, &mut meta));
    }
    meta
}

fn facts(path: &Path, size: [u32; 2]) -> Vec<String> {
    let m = camera(path);
    let mut out = Vec::new();
    let file = std::fs::metadata(path).ok();
    match (&m.date, &file) {
        (Some(d), _) if d.len() >= 16 => out.push(format!("Taken {} at {}", d[..10].replace(':', "-"), &d[11..16])),
        (_, Some(f)) => out.extend(f.modified().map(|t| crate::time::format_day(crate::time::unix(t)))),
        _ => {}
    }
    let bytes = file.map(|f| format!(" · {}", crate::time::size(f.len()))).unwrap_or_default();
    out.push(format!("{} × {}{bytes}", size[0], size[1]));
    let make = m.make.unwrap_or_default();
    if let Some(model) = m.model {
        out.push(if model.to_lowercase().starts_with(&make.to_lowercase()) { model } else { format!("{make} {model}") });
    }
    out.extend(m.lens);
    let value = |(n, d): (u32, u32)| f64::from(n) / f64::from(d.max(1));
    let shots = [
        m.f_number.map(|v| format!("f/{:.1}", value(v)).replace(".0", "")),
        m.shutter.map(value).filter(|s| *s > 0.0).map(|s| if s >= 1.0 { format!("{s:.0} s") } else { format!("1/{:.0} s", 1.0 / s) }),
        m.iso.map(|v| format!("ISO {v}")),
        m.focal.map(|v| format!("{:.0} mm", value(v))),
    ];
    let shots: Vec<String> = shots.into_iter().flatten().collect();
    if !shots.is_empty() {
        out.push(shots.join(" · "));
    }
    out
}

/// Writes the photo with its fixes as a new JPEG beside the original, or in Pictures when that
/// folder can't be written to. Never replaces a file. The camera's details go along.
fn save_copy(path: &Path, edits: &Edits) -> Result<PathBuf, String> {
    use image::ImageEncoder;
    let mut img = edits.apply(formats::open(path)?.to_rgba8());
    // JPEG has no see-through parts: they become white, not black.
    for px in img.pixels_mut() {
        let a = u32::from(px.0[3]);
        for c in &mut px.0[..3] {
            *c = ((u32::from(*c) * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut data = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, 93);
    if let Some(mut exif) = std::fs::read(path).ok().and_then(|b| jpeg_exif(&b).map(<[u8]>::to_vec)) {
        let _ = image::metadata::Orientation::remove_from_exif_chunk(&mut exif); // it's upright now
        let _ = enc.set_exif_metadata(exif);
    }
    enc.write_image(&rgb, rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8).map_err(|e| e.to_string())?;
    let name = format!("{} (edited).jpg", path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default());
    let beside = path.parent().unwrap_or(Path::new("."));
    write_new(beside, &name, &data).or_else(|e| match crate::places::Std::Pictures.path() {
        p if p != beside => write_new(&p, &name, &data),
        _ => Err(e),
    })
}

fn write_new(dir: &Path, name: &str, data: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    for _ in 0..20 {
        let to = crate::fsops::free_path(dir, name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&to) {
            Ok(mut f) => {
                return f.write_all(data).and_then(|()| f.sync_all()).map(|()| to.clone()).map_err(|e| {
                    let _ = std::fs::remove_file(&to); // our own half-written copy
                    e.to_string()
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free name".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let p = dir.join(name);
        RgbaImage::from_fn(w, h, |x, _| image::Rgba([(x % 256) as u8, 90, 40, 255])).save(&p).unwrap();
        p
    }

    #[test]
    fn a_copy_never_replaces_anything_and_keeps_the_original() {
        let d = crate::fsops::tests::scratch("photo-copy");
        let p = photo(&d, "a.png", 60, 40);
        let before = std::fs::read(&p).unwrap();
        let e = Edits { rot: 1, crop: Some([0.0, 0.0, 0.5, 1.0]), ..Default::default() };
        let one = save_copy(&p, &e).unwrap();
        let two = save_copy(&p, &e).unwrap();
        assert_ne!(one, two);
        assert_eq!(image::image_dimensions(&one).unwrap(), (40, 30));
        assert_eq!(std::fs::read(&p).unwrap(), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn big_photos_are_cut_into_pieces_that_cover_them() {
        let t = cut(&RgbaImage::new(SIDE * 2 + 5, 10));
        assert_eq!(t.len(), 3);
        assert_eq!(t[0].0.min, pos2(0.0, 0.0));
        assert_eq!(t[2].0.max, pos2(1.0, 1.0));
        assert_eq!(t[2].1.resolution(), [5, 10]);
    }

    #[test]
    fn fixes_keep_the_full_size_in_mind() {
        let d = crate::fsops::tests::scratch("photo-size");
        let p = photo(&d, "wide.png", 4096, 1000);
        let mut bases = VecDeque::new();
        let want = Want { path: p, edits: Edits { rot: 1, ..Default::default() }, full: false };
        let (tiles, size, facts) = make(&want, &mut bases).unwrap();
        assert_eq!(size, [1000, 4096]);
        assert_eq!(tiles[0].1.resolution(), [500, 2048]);
        assert!(facts.iter().any(|f| f.starts_with("4096 × 1000")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn exif_is_found_and_broken_files_are_fine() {
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xE1, 0, 12];
        jpg.extend(b"Exif\0\0ABCD");
        assert_eq!(jpeg_exif(&jpg), Some(&b"ABCD"[..]));
        for n in 0..jpg.len() {
            let _ = jpeg_exif(&jpg[..n]);
        }
        assert_eq!(jpeg_exif(&[0xFF, 0xD8, 0xFF, 0xE1, 0, 0, 0, 0]), None);
    }
}
