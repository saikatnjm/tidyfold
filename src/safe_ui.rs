//! The Safe folder's screen: making it, unlocking it, and what's inside. Slow work (stretching
//! the password, encrypting) runs on a thread that owns the open `Safe` and hands it back, so
//! there is never more than one job and the window never freezes.
use crate::app::{appear, buttons, count, modal};
use crate::fsops::Progress;
use crate::icons::{self, Glyph};
use crate::kinds::{self, Kind};
use crate::theme::Pal;
use crate::time;
use crate::vault::{self, Added, Item, OpenError, Safe, MIN_PASSWORD};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Rect, RichText, Sense, Stroke,
    TextEdit,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use zeroize::{Zeroize, Zeroizing};

type Secret = Zeroizing<String>;

/// What a finished job says.
enum Done {
    Created(Result<Secret, String>),
    Opened(Result<bool, OpenError>),
    Added(Added),
    Out(Vec<PathBuf>, Option<String>),
    Removed(usize, Result<(), String>),
    Password(Result<(), String>),
    Recovery(Result<Secret, String>),
    Copied(Result<PathBuf, String>),
}

struct Job {
    rx: Receiver<(Option<Safe>, Done)>,
    label: &'static str,
    progress: Arc<Progress>,
    /// Bytes to go through; 0 for jobs too short for a bar.
    total: Arc<AtomicU64>,
}

enum Ask {
    /// Set a new password; the flag: right after opening with the recovery key.
    Password(bool),
    NewRecovery,
    /// Delete these for good.
    Forever(Vec<String>),
    /// Decrypt a copy for another app.
    OpenCopy(Box<Item>),
}

/// A file read for its preview: its path, and what was found.
type Peeked = (String, Result<Option<crate::preview::Inside>, String>);

enum Peek {
    Loading,
    Picture(egui::TextureHandle),
    Text(String, bool),
    Nothing,
    Failed(String),
}

/// What the rest of the window has to do about something that happened here.
#[derive(Default)]
pub struct News {
    pub say: Option<String>,
    /// Files came or went outside the Safe folder.
    pub changed: bool,
    /// Decrypted copies to open in their app.
    pub open: Option<PathBuf>,
}

pub struct SafeView {
    dir: PathBuf,
    safe: Option<Safe>,
    unlocked: bool,
    /// There is one already (asked of the disk only when that can have changed).
    made: bool,
    /// What is inside, also while a job has the `Safe`.
    items: Vec<Item>,
    folder: String,
    picked: BTreeSet<String>,
    anchor: Option<String>,
    password: Secret,
    again: Secret,
    error: Option<String>,
    focus: bool,
    wrong: u32,
    wait_until: i64,
    job: Option<Job>,
    ask: Option<Ask>,
    /// The recovery key, shown once after it was made.
    recovery: Option<Secret>,
    noted: bool,
    /// Files sent here while it was locked, to move in once it opens.
    waiting: Vec<PathBuf>,
    peek: Option<(String, Peek)>,
    peek_rx: Option<Receiver<Peeked>>,
    last_used: i64,
}

impl SafeView {
    pub fn new(dir: PathBuf) -> Self {
        vault::clear_leftovers(&dir);
        SafeView {
            made: vault::exists(&dir),
            dir,
            safe: None,
            unlocked: false,
            items: Vec::new(),
            folder: String::new(),
            picked: BTreeSet::new(),
            anchor: None,
            password: Secret::default(),
            again: Secret::default(),
            error: None,
            focus: true,
            wrong: 0,
            wait_until: 0,
            job: None,
            ask: None,
            recovery: None,
            noted: false,
            waiting: Vec::new(),
            peek: None,
            peek_rx: None,
            last_used: 0,
        }
    }

    /// For the sidebar.
    pub fn state(&self) -> &'static str {
        match (self.unlocked, self.made) {
            (true, _) => "Open",
            (_, true) => "Locked",
            _ => "",
        }
    }

    pub fn unlocked(&self) -> bool {
        self.unlocked
    }

    /// Something here is waiting for an answer, so the window's own keys stay quiet.
    pub fn dialog(&self) -> bool {
        self.ask.is_some() || self.recovery.is_some()
    }

    /// Nothing is loading (for screenshots).
    pub fn settled(&self) -> bool {
        self.job.is_none() && self.peek_rx.is_none()
    }

    /// Screenshot mode only: `TIDYFOLD_SAFE=<password>` makes or opens it, `TIDYFOLD_SAFE_ADD`
    /// moves a file or folder in, and `TIDYFOLD_SELECT` picks one.
    pub fn pose(&mut self, ctx: &egui::Context, frame: u64) {
        let Ok(password) = std::env::var("TIDYFOLD_SAFE") else { return };
        if frame == 3 {
            if let Some(add) = std::env::var_os("TIDYFOLD_SAFE_ADD") {
                self.waiting.push(add.into());
            }
            self.password = Zeroizing::new(password);
            if self.made {
                self.unlock(ctx);
            } else {
                self.create(ctx);
            }
        }
        if let (true, true, Ok(name)) = (self.unlocked, self.picked.is_empty(), std::env::var("TIDYFOLD_SELECT")) {
            if self.items.iter().any(|i| i.path == name) {
                self.pick(&name);
            }
        }
    }

    // ---------- jobs ----------

    fn start(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        work: impl FnOnce(Option<Safe>, &Progress, &AtomicU64) -> (Option<Safe>, Done) + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let (progress, total) = (Arc::new(Progress::default()), Arc::new(AtomicU64::new(0)));
        let (pr, tot, ctx, safe) = (progress.clone(), total.clone(), ctx.clone(), self.safe.take());
        std::thread::spawn(move || {
            let _ = tx.send(work(safe, &pr, &tot));
            ctx.request_repaint();
        });
        self.job = Some(Job { rx, label, progress, total });
    }

    fn create(&mut self, ctx: &egui::Context) {
        let (dir, pw) = (self.dir.clone(), std::mem::take(&mut self.password));
        self.again.zeroize();
        self.start(ctx, "Making your Safe folder…", move |_, _, _| match Safe::create(&dir, &pw) {
            Ok((safe, key)) => (Some(safe), Done::Created(Ok(key))),
            Err(e) => (None, Done::Created(Err(e))),
        });
    }

    fn unlock(&mut self, ctx: &egui::Context) {
        let (dir, pw) = (self.dir.clone(), std::mem::take(&mut self.password));
        self.start(ctx, "Unlocking…", move |_, _, _| match Safe::open(&dir, &pw) {
            Ok((safe, by_recovery)) => (Some(safe), Done::Opened(Ok(by_recovery))),
            Err(e) => (None, Done::Opened(Err(e))),
        });
    }

    /// Moves files in: now if it's open, else as soon as it is. `false`: another job is running.
    pub fn add(&mut self, ctx: &egui::Context, mut paths: Vec<PathBuf>) -> bool {
        if !self.unlocked {
            paths.retain(|p| !self.waiting.contains(p));
            self.waiting.extend(paths);
            return true;
        }
        if self.job.is_some() {
            return false;
        }
        let folder = self.folder.clone();
        self.start(ctx, "Moving in and checking…", move |safe, pr, total| {
            let Some(mut safe) = safe else { return (None, Done::Added(Added::default())) };
            // Each byte is counted twice: encrypted, then read back and compared.
            total.store(paths.iter().map(|p| crate::fsops::tree_size(p).0 * 2).sum(), Ordering::Relaxed);
            let added = safe.add(&paths, &folder, pr);
            (Some(safe), Done::Added(added))
        });
        true
    }

    fn take_out(&mut self, ctx: &egui::Context, paths: Vec<String>) {
        let bytes: u64 = paths.iter().map(|p| self.weight(p)).sum();
        self.start(ctx, "Moving out…", move |safe, pr, total| {
            let Some(mut safe) = safe else { return (None, Done::Out(Vec::new(), None)) };
            total.store(bytes, Ordering::Relaxed);
            let (out, err) = safe.take_out(&paths, None, pr);
            (Some(safe), Done::Out(out, err))
        });
    }

    /// Bytes in an item, folders included.
    fn weight(&self, path: &str) -> u64 {
        self.items.iter().filter(|i| i.path == path || vault::within(&i.path, path)).map(|i| i.size).sum()
    }

    /// Takes in finished work. Called every frame, also when another place is shown.
    pub fn poll(&mut self, ctx: &egui::Context, lock_after: i64) -> News {
        let mut news = News::default();
        if let Some((path, got)) = self.peek_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.peek_rx = None;
            use crate::preview::Inside;
            let peek = match got {
                Ok(Some(Inside::Picture(img))) => Peek::Picture(ctx.load_texture("safe-peek", img, egui::TextureOptions::LINEAR)),
                Ok(Some(Inside::Text(t, cut))) => Peek::Text(t, cut),
                Ok(None) => Peek::Nothing,
                Err(e) => Peek::Failed(e),
            };
            if self.unlocked {
                self.peek = Some((path, peek));
            }
        }
        let got = self.job.as_ref().and_then(|j| match j.rx.try_recv() {
            Ok(got) => Some(got),
            // The thread is gone without an answer: don't wait for ever.
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some((None, Done::Opened(Err(OpenError::Other("Something went wrong; unlock it again".into())))))
            }
            Err(_) => None,
        });
        if let Some((safe, done)) = got {
            let stopped = self.job.take().is_some_and(|j| j.progress.stop.load(Ordering::Relaxed));
            self.unlocked = safe.is_some();
            self.made = self.unlocked || vault::exists(&self.dir);
            self.items = safe.as_ref().map(|s| s.items.clone()).unwrap_or_default();
            self.safe = safe;
            self.last_used = time::now();
            self.tidy_selection();
            self.finish(ctx, done, stopped, &mut news);
        } else if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        self.auto_lock(ctx, lock_after, &mut news);
        news
    }

    fn finish(&mut self, ctx: &egui::Context, done: Done, stopped: bool, news: &mut News) {
        match done {
            Done::Created(Ok(key)) => {
                self.noted = false;
                self.recovery = Some(key);
                self.opened(ctx);
            }
            Done::Opened(Ok(by_recovery)) => {
                if by_recovery {
                    self.ask_password(true);
                }
                self.opened(ctx);
            }
            Done::Opened(Err(e)) => {
                self.focus = true;
                self.error = Some(match e {
                    OpenError::Wrong => {
                        // Each miss after the third waits longer. The real protection is how
                        // slow every guess is made by Argon2; this only slows a person down.
                        self.wrong += 1;
                        if self.wrong >= 3 {
                            self.wait_until = time::now() + (1i64 << (self.wrong - 2).min(5));
                        }
                        "That password isn't right".into()
                    }
                    OpenError::Busy => "It's open in another Tidyfold window. Lock it there first".into(),
                    OpenError::Other(e) => e,
                });
            }
            Done::Created(Err(e)) => {
                self.focus = true;
                self.error = Some(e);
            }
            Done::Added(a) => {
                news.changed = a.moved > 0;
                news.say = Some(match (a.failed.first(), a.left.first()) {
                    _ if stopped => format!("Stopped. {} moved in; the rest stayed where it was", count(a.moved, "item")),
                    (Some((p, e)), _) if a.moved == 0 => format!("Couldn't move “{}” in: {e}", crate::app::file_name(p)),
                    (Some((p, e)), _) => {
                        format!("Moved {} in; {} stayed out (“{}”: {e})", count(a.moved, "item"), a.failed.len(), crate::app::file_name(p))
                    }
                    (None, Some(p)) => {
                        format!("Moved in, but the original “{}” couldn't be removed. Delete it yourself", crate::app::file_name(p))
                    }
                    (None, None) => format!("Moved {} to the Safe folder", count(a.moved, "item")),
                });
            }
            Done::Out(out, err) => {
                news.changed = !out.is_empty();
                news.say = Some(match (out.as_slice(), err) {
                    (_, Some(_)) if stopped => format!("Stopped. {} moved out", count(out.len(), "item")),
                    (_, Some(e)) => format!("Couldn't move out {e}"),
                    ([one], None) => format!("Moved to {}", one.display()),
                    (many, None) => format!("Moved out {}", count(many.len(), "item")),
                });
            }
            Done::Removed(n, r) => {
                news.changed = true;
                news.say = Some(match r {
                    Ok(()) => format!("Deleted {} forever", count(n, "item")),
                    Err(e) => format!("Couldn't delete everything: {e}"),
                });
            }
            Done::Password(r) => {
                news.say = Some(match r {
                    Ok(()) => "Your new password is set".into(),
                    Err(e) => format!("The password wasn't changed: {e}"),
                });
            }
            Done::Recovery(Ok(key)) => {
                self.noted = false;
                self.recovery = Some(key);
            }
            Done::Recovery(Err(e)) => news.say = Some(format!("Couldn't make a new recovery key: {e}")),
            Done::Copied(Ok(path)) => news.open = Some(path),
            Done::Copied(Err(e)) => news.say = Some(format!("Couldn't open it: {e}")),
        }
    }

    fn opened(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.wrong = 0;
        let waiting = std::mem::take(&mut self.waiting);
        if !waiting.is_empty() {
            self.add(ctx, waiting);
        }
    }

    // ---------- locking ----------

    pub fn lock(&mut self) {
        if self.job.is_some() {
            return; // never in the middle of a move
        }
        if self.unlocked {
            vault::clear_opened();
        }
        self.unlocked = false;
        self.safe = None;
        self.items.clear();
        self.folder.clear();
        self.picked.clear();
        self.anchor = None;
        self.password.zeroize();
        self.again.zeroize();
        self.recovery = None;
        self.ask = None;
        self.peek = None;
        self.peek_rx = None;
        self.error = None;
        self.focus = true;
    }

    /// Locks after `minutes` without a key, click or pointer move in this window.
    fn auto_lock(&mut self, ctx: &egui::Context, minutes: i64, news: &mut News) {
        // The recovery key is shown once: locking would take it away before it's written down.
        if !self.unlocked || self.job.is_some() || self.recovery.is_some() {
            return;
        }
        // Checked before this frame's input counts, and against the wall clock: a computer that
        // slept for an hour wakes up with it locked.
        let left = self.last_used + minutes * 60 - time::now();
        if left <= 0 {
            self.lock();
            news.say = Some("Safe folder locked".into());
            return;
        }
        if ctx.input(|i| !i.events.is_empty()) {
            self.last_used = time::now();
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(left as u64 + 1));
    }

    /// On exit: lets a running move finish the file it's on, then locks.
    pub fn close(&mut self) {
        if let Some(j) = self.job.take() {
            j.progress.stop.store(true, Ordering::Relaxed);
            let _ = j.rx.recv_timeout(std::time::Duration::from_secs(60));
        }
        self.lock();
    }

    // ---------- moving around ----------

    /// To the folder above, inside the Safe folder. `false` at its top.
    pub fn up(&mut self) -> bool {
        if !self.unlocked || self.folder.is_empty() {
            return false;
        }
        let was = std::mem::take(&mut self.folder);
        self.folder = was.rsplit_once('/').map_or(String::new(), |p| p.0.into());
        self.pick(&was);
        true
    }

    fn enter(&mut self, folder: &str) {
        self.folder = folder.into();
        self.picked.clear();
        self.anchor = None;
    }

    fn pick(&mut self, path: &str) {
        self.picked = BTreeSet::from([path.to_string()]);
        self.anchor = Some(path.into());
    }

    fn tidy_selection(&mut self) {
        let there = |p: &String| self.items.iter().any(|i| i.path == *p);
        self.picked.retain(there);
        while !self.folder.is_empty() && !self.items.iter().any(|i| i.dir && i.path == self.folder) {
            self.folder = self.folder.rsplit_once('/').map_or(String::new(), |p| p.0.into());
        }
    }

    fn shown(&self, search: &str) -> Vec<Item> {
        let q = search.trim().to_lowercase();
        if q.is_empty() {
            return Safe::list(&self.items, &self.folder);
        }
        let mut v: Vec<Item> = self.items.iter().filter(|i| i.name().to_lowercase().contains(&q)).cloned().collect();
        v.sort_by(|a, b| crate::fsops::natural(a.name(), b.name()));
        v
    }

    pub fn select_all(&mut self, search: &str) {
        self.picked = self.shown(search).into_iter().map(|i| i.path).collect();
    }

    pub fn step(&mut self, by: i64, search: &str) {
        let shown = self.shown(search);
        if !shown.is_empty() {
            let at = shown.iter().position(|i| self.picked.contains(&i.path)).map_or(-1, |i| i as i64);
            let next = if at < 0 && by < 0 { shown.len() as i64 - 1 } else { (at + by).rem_euclid(shown.len() as i64) };
            self.pick(&shown[next as usize].path);
        }
    }

    pub fn ask_delete(&mut self) {
        if self.unlocked && self.job.is_none() && !self.picked.is_empty() {
            self.ask = Some(Ask::Forever(self.picked.iter().cloned().collect()));
        }
    }

    /// Enter: into a folder, or a copy of a file for its app.
    pub fn open_picked(&mut self) {
        let [one] = &self.picked.iter().cloned().collect::<Vec<_>>()[..] else { return };
        let Some(item) = self.items.iter().find(|i| i.path == *one).cloned() else { return };
        if item.dir {
            self.enter(&item.path);
        } else if self.job.is_none() {
            self.ask = Some(Ask::OpenCopy(Box::new(item)));
        }
    }

    fn ask_password(&mut self, recovered: bool) {
        self.password.zeroize();
        self.again.zeroize();
        self.error = None;
        self.focus = true;
        self.ask = Some(Ask::Password(recovered));
    }

    // ---------- drawing ----------

    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Pal, search: &str) {
        let ctx = ui.ctx().clone();
        if self.unlocked {
            self.inside(ui, p, search);
        } else {
            egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(24)).show(ui, |ui| self.door(ui, p));
        }
        self.dialogs(&ctx, p);
    }

    /// The way in: setting it up the first time, the password after that.
    fn door(&mut self, ui: &mut egui::Ui, p: &Pal) {
        let new = !self.made;
        let ctx = ui.ctx().clone();
        let busy = self.job.is_some();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let high = if new { 575.0 } else { 330.0 };
            ui.add_space(((ui.available_height() - high) / 2.0).max(8.0));
            ui.vertical_centered(|ui| {
                ui.set_max_width(400.0);
                let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(icons::TILE), Sense::hover());
                ui.painter().circle_filled(r.center(), icons::TILE / 2.0, p.accent_soft);
                icons::glyph(ui.painter(), r.shrink(8.0), Glyph::Lock, p.accent);
                ui.add_space(12.0);
                ui.label(RichText::new(if new { "Make a Safe folder" } else { "Safe folder" }).size(23.0).strong());
                ui.add_space(4.0);
                let about = if new {
                    "A place for private files. They're encrypted on this computer, and only your password or recovery key opens them."
                } else {
                    "Your private files are locked and encrypted."
                };
                ui.label(RichText::new(about).color(p.muted));
                if !self.waiting.is_empty() {
                    ui.add_space(6.0);
                    let n = count(self.waiting.len(), "item");
                    let line =
                        if new { format!("{n} will move in once it's made") } else { format!("{n} will move in once it's unlocked") };
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() - 330.0).max(0.0) / 2.0);
                        ui.label(RichText::new(line).color(p.accent).strong());
                        if ui.small_button("Don't move").clicked() {
                            self.waiting.clear();
                        }
                    });
                }
                ui.add_space(16.0);
                let mut go = secret_box(ui, p, "safe-password", "Password", &mut self.password, &mut self.focus, !busy);
                if new {
                    ui.add_space(8.0);
                    go = secret_box(ui, p, "safe-again", "The same password again", &mut self.again, &mut false, !busy);
                }
                ui.add_space(8.0);
                let wait = self.wait_until - time::now();
                let typed = !self.password.is_empty();
                let hint = if busy {
                    None
                } else if wait > 0 {
                    ctx.request_repaint_after(std::time::Duration::from_millis(500));
                    Some((format!("That password isn't right. Try again in {}", count(wait as usize, "second")), p.danger))
                } else if let (Some(e), false) = (&self.error, typed) {
                    Some((e.clone(), p.danger))
                } else if new {
                    let (text, ok) = check(&self.password, &self.again);
                    Some((text, if ok { p.accent } else { p.muted }))
                } else {
                    Some(("Forgot it? Type your recovery key instead.".into(), p.muted))
                };
                if let Some((text, color)) = hint {
                    ui.label(RichText::new(text).size(12.5).color(color));
                }
                ui.add_space(10.0);
                if busy {
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() - 190.0).max(0.0) / 2.0);
                        ui.spinner();
                        ui.label(RichText::new(self.job.as_ref().map_or("", |j| j.label)).color(p.muted));
                    });
                } else {
                    let ready = wait <= 0 && if new { check(&self.password, &self.again).1 } else { typed };
                    let label = RichText::new(if new { "Make it" } else { "Unlock" }).size(15.0).color(Color32::WHITE).strong();
                    let button = Button::new(label).fill(p.accent_deep).corner_radius(9).min_size(vec2(300.0, 38.0));
                    if ui.add_enabled(ready, button).clicked() || (go && ready) {
                        forget_typing(&ctx);
                        if new {
                            self.create(&ctx);
                        } else {
                            self.unlock(&ctx);
                        }
                    }
                }
                if new {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(
                            "Nobody can reset a forgotten password, not even us. You'll get a recovery key next: keep it somewhere safe.\n\nMoving a file in removes the original, but SSDs and backups can keep traces of it. And nothing here is protected while it's unlocked on a computer with malware.",
                        )
                        .size(12.5)
                        .color(p.muted),
                    );
                    ui.add_space(8.0);
                    let link = RichText::new("Want to lock whole apps too? Try Lockdot").size(12.5).color(p.accent);
                    if ui.add(Button::new(link).frame(false)).on_hover_text(crate::app::LOCKDOT_URL).clicked() {
                        crate::app::open_path(Path::new(crate::app::LOCKDOT_URL));
                    }
                }
            });
        });
    }

    fn inside(&mut self, ui: &mut egui::Ui, p: &Pal, search: &str) {
        let ctx = ui.ctx().clone();
        let shown = self.shown(search);
        self.picked.retain(|s| shown.iter().any(|i| i.path == *s));
        let one = match self.picked.iter().collect::<Vec<_>>()[..] {
            [one] => shown.iter().find(|i| i.path == *one).cloned(),
            _ => None,
        };
        self.look_at(&ctx, one.as_ref());
        if !self.picked.is_empty() {
            self.side(ui, p, one.as_ref());
        }
        let frame = Frame::new().fill(p.bg).inner_margin(Margin { left: 24, right: 24, top: 8, bottom: 0 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            self.header(ui, p);
            if shown.is_empty() {
                ui.add_space(((ui.available_height() - 150.0) / 2.0).max(10.0));
                ui.vertical_centered(|ui| {
                    ui.set_max_width(420.0);
                    let title = match (search.trim().is_empty(), self.folder.is_empty()) {
                        (false, _) => "Nothing here matches your search",
                        (_, true) => "Nothing in here yet",
                        _ => "This folder is empty",
                    };
                    ui.label(RichText::new(title).size(16.0));
                    if search.trim().is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "Right-click any file and choose Move to Safe folder, drag it onto Safe folder in the sidebar, or copy it and paste it here.",
                            )
                            .color(p.muted),
                        );
                    }
                });
                return;
            }
            let rh = 46.0;
            let mut enter = false;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, rh, shown.len(), |ui, range| {
                for item in &shown[range] {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), rh), Sense::hover());
                    let resp = ui.interact(rect, egui::Id::unique(("safe-item", &item.path)), Sense::click());
                    crate::cursor::arrow(&resp);
                    let on = self.picked.contains(&item.path);
                    let painter = ui.painter_at(rect);
                    if on || resp.hovered() {
                        painter.rect_filled(rect.shrink2(vec2(0.0, 1.0)), CornerRadius::same(9), if on { p.accent_soft } else { p.hover });
                    }
                    let as_path = Path::new(item.name());
                    let kind = if item.dir { Kind::Folder } else { kinds::of(as_path, false) };
                    let icon = Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), egui::Vec2::splat(icons::ROW));
                    icons::paint(&painter, icon, kind, &kinds::ext(as_path), p);
                    let names = Rect::from_min_max(pos2(rect.left() + 52.0, rect.top()), pos2(rect.right() - 200.0, rect.bottom()));
                    let name = crate::fsops::plain(item.name());
                    painter.with_clip_rect(names).text(names.left_center(), Align2::LEFT_CENTER, name, FontId::proportional(14.0), p.text);
                    let small = FontId::proportional(12.0);
                    if item.modified > 0 {
                        let at = pos2(rect.right() - 90.0, rect.center().y);
                        painter.text(at, Align2::RIGHT_CENTER, time::format_day(item.modified), small.clone(), p.muted);
                    }
                    painter.text(pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER, time::size(item.size), small, p.muted);
                    if resp.clicked() || (resp.secondary_clicked() && !on) {
                        self.click(&shown, &item.path, ui.input(|i| i.modifiers));
                    }
                    if resp.double_clicked() {
                        self.pick(&item.path);
                        enter = true;
                    }
                    resp.context_menu(|ui| self.menu(ui, item));
                }
            });
            if enter {
                self.open_picked();
            }
        });
    }

    fn click(&mut self, shown: &[Item], path: &str, mods: egui::Modifiers) {
        let at = |s: &str| shown.iter().position(|i| i.path == s);
        if let (true, Some(a), Some(b)) = (mods.shift, self.anchor.as_deref().and_then(at), at(path)) {
            self.picked = shown[a.min(b)..=a.max(b)].iter().map(|i| i.path.clone()).collect();
        } else if mods.command {
            if !self.picked.remove(path) {
                self.picked.insert(path.into());
            }
            self.anchor = Some(path.into());
        } else {
            self.pick(path);
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui, item: &Item) {
        let free = self.job.is_none();
        let many = self.picked.len() > 1;
        if !many && ui.add_enabled(free || item.dir, Button::new(if item.dir { "Open" } else { "Open in its app…" })).clicked() {
            self.pick(&item.path);
            self.open_picked();
            ui.close();
        }
        if ui.add_enabled(free, Button::new("Move out of the Safe folder")).clicked() {
            let paths = self.picked.iter().cloned().collect();
            self.take_out(&ui.ctx().clone(), paths);
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(free, Button::new("Delete forever…")).clicked() {
            self.ask_delete();
            ui.close();
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, p: &Pal) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    // Safe folder › Taxes › 2025
                    let title = |text: &str, last: bool| RichText::new(text).size(22.0).color(if last { p.text } else { p.muted });
                    let parts: Vec<String> = self.folder.split('/').filter(|s| !s.is_empty()).map(String::from).collect();
                    if ui.add(Button::new(title("Safe folder", parts.is_empty())).frame(false)).clicked() {
                        self.enter("");
                    }
                    for (i, part) in parts.iter().enumerate() {
                        ui.label(title("›", false));
                        if ui.add(Button::new(title(part, i + 1 == parts.len())).frame(false)).clicked() {
                            self.enter(&parts[..=i].join("/"));
                        }
                    }
                });
                let files = self.items.iter().filter(|i| !i.dir);
                let line = format!("{} · {} · encrypted", count(files.clone().count(), "file"), time::size(files.map(|i| i.size).sum()));
                ui.label(RichText::new(line).color(p.muted));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.job.is_none(), |ui| {
                    let lock = Button::new(RichText::new("Lock").color(Color32::WHITE).strong()).fill(p.accent_deep);
                    if ui.add(lock.min_size(vec2(72.0, 30.0))).on_hover_text("It also locks by itself").clicked() {
                        self.lock();
                    }
                    ui.menu_button("Password…", |ui| {
                        if ui.button("Change password…").clicked() {
                            self.ask_password(false);
                            ui.close();
                        }
                        if ui.button("New recovery key…").clicked() {
                            self.ask = Some(Ask::NewRecovery);
                            ui.close();
                        }
                    });
                });
            });
        });
        if let Some(j) = &self.job {
            ui.add_space(8.0);
            Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(Margin::symmetric(14, 9)).show(
                ui,
                |ui| {
                    ui.horizontal(|ui| {
                        let (done, total) = (j.progress.done.load(Ordering::Relaxed), j.total.load(Ordering::Relaxed));
                        ui.spinner();
                        ui.label(j.label);
                        if total > 0 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Stop").clicked() {
                                    j.progress.stop.store(true, Ordering::Relaxed);
                                }
                                let part = (done as f32 / total as f32).min(1.0);
                                ui.add(egui::ProgressBar::new(part).desired_width(220.0).fill(p.accent_deep).show_percentage());
                            });
                        }
                    });
                },
            );
        }
        ui.add_space(12.0);
    }

    /// The panel beside the list: a look at the file and what can be done with it.
    fn side(&mut self, ui: &mut egui::Ui, p: &Pal, one: Option<&Item>) {
        let ctx = ui.ctx().clone();
        let picked: Vec<String> = self.picked.iter().cloned().collect();
        egui::Panel::right("safe-side")
            .resizable(true)
            .default_size(300.0)
            .min_size(240.0)
            .max_size(520.0)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::same(14)))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                // The buttons keep their place at the bottom whatever the preview's height.
                let room = (ui.available_height() - 160.0).max(80.0);
                egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room).auto_shrink([false, false]).show(
                    ui,
                    |ui| match one {
                        None => {
                            ui.label(RichText::new(format!("{} selected", count(picked.len(), "item"))).size(17.0).strong());
                        }
                        Some(item) => {
                            self.peek_ui(ui, p, item);
                            ui.add_space(4.0);
                            ui.label(RichText::new(crate::fsops::plain(item.name())).size(16.0).strong());
                            if item.modified > 0 {
                                ui.label(RichText::new(format!("Modified {}", time::format_day(item.modified))).color(p.muted));
                            }
                            if !item.from.is_empty() {
                                ui.label(RichText::new(format!("Came from {}", item.from)).color(p.muted));
                            }
                        }
                    },
                );
                let bytes: u64 = picked.iter().map(|s| self.weight(s)).sum();
                ui.label(RichText::new(time::size(bytes)).color(p.muted));
                let centered = Layout::top_down(Align::Center);
                ui.with_layout(centered, |ui| {
                    if self.job.is_some() {
                        ui.disable();
                    }
                    let wide = vec2(ui.available_width(), 32.0);
                    let out = Button::new(RichText::new("Move out").color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(wide);
                    if ui.add(out).on_hover_text("Decrypts it and puts it back where it came from").clicked() {
                        self.take_out(&ctx, picked.clone());
                    }
                    if let Some(item) = one {
                        let label = if item.dir { "Open" } else { "Open in its app…" };
                        if ui.add(Button::new(label).min_size(wide)).clicked() {
                            self.open_picked();
                        }
                    }
                    if ui.add(Button::new(RichText::new("Delete forever…").color(p.danger)).min_size(wide)).clicked() {
                        self.ask_delete();
                    }
                });
            });
    }

    fn peek_ui(&self, ui: &mut egui::Ui, p: &Pal, item: &Item) {
        let peek = self.peek.as_ref().filter(|(path, _)| *path == item.path).map(|x| &x.1);
        let shown = appear(ui.ctx(), egui::Id::unique("safe-peek-in"), item.path.len() as u64, 0.18);
        match peek {
            Some(Peek::Picture(tex)) => {
                let size = tex.resolution_vec2();
                let scale = (ui.available_width() / size.x).min(420.0 / size.y).min(1.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), size.y * scale), Sense::hover());
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                let at = Rect::from_center_size(r.center(), size * scale);
                ui.painter().add(
                    egui::epaint::RectShape::filled(at, CornerRadius::same(8), Color32::WHITE.gamma_multiply(shown))
                        .with_texture(tex.id(), uv),
                );
            }
            Some(Peek::Text(text, cut)) => {
                Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let start: String = text.lines().take(60).collect::<Vec<_>>().join("\n");
                    ui.label(RichText::new(start).size(12.0).monospace());
                    if *cut || text.lines().count() > 60 {
                        ui.label(RichText::new("…").color(p.muted));
                    }
                });
            }
            Some(Peek::Failed(e)) => {
                ui.label(RichText::new(e).color(p.danger));
            }
            Some(Peek::Loading) => {
                ui.vertical_centered(|ui| ui.spinner());
            }
            _ => {
                let path = Path::new(item.name());
                let kind = if item.dir { Kind::Folder } else { kinds::of(path, false) };
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 130.0), Sense::hover());
                icons::paint(ui.painter(), Rect::from_center_size(r.center(), egui::Vec2::splat(icons::LARGE)), kind, &kinds::ext(path), p);
            }
        }
    }

    /// Reads the picked file into memory for its preview: nothing decrypted touches the disk.
    fn look_at(&mut self, ctx: &egui::Context, item: Option<&Item>) {
        let Some(item) = item else {
            self.peek = None;
            return;
        };
        if self.peek.as_ref().is_some_and(|(p, _)| *p == item.path) {
            return;
        }
        if item.dir {
            self.peek = Some((item.path.clone(), Peek::Nothing));
            return;
        }
        self.peek = Some((item.path.clone(), Peek::Loading));
        let (tx, rx) = channel();
        let (dir, item, ctx) = (self.dir.clone(), item.clone(), ctx.clone());
        std::thread::spawn(move || {
            let got = crate::preview::inside(item.name(), item.size, |max| Safe::read(&dir, &item, max));
            let _ = tx.send((item.path.clone(), got));
            ctx.request_repaint();
        });
        self.peek_rx = Some(rx);
    }

    // ---------- questions ----------

    fn dialogs(&mut self, ctx: &egui::Context, p: &Pal) {
        if self.recovery.is_some() {
            return self.recovery_dialog(ctx, p);
        }
        let Some(ask) = &self.ask else { return };
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut go = false;
        match ask {
            Ask::Password(recovered) => {
                let recovered = *recovered;
                modal(ctx, "safe-new-password", |ui| {
                    ui.set_width(360.0);
                    ui.label(RichText::new("Choose a new password").size(17.0).strong());
                    let why = if recovered {
                        "You opened it with your recovery key."
                    } else {
                        "The old one stops working. Your recovery key stays the same."
                    };
                    ui.label(RichText::new(why).color(p.muted));
                    ui.add_space(10.0);
                    secret_box(ui, p, "safe-new", "New password", &mut self.password, &mut self.focus, true);
                    ui.add_space(6.0);
                    let enter = secret_box(ui, p, "safe-new-again", "The same password again", &mut self.again, &mut false, true);
                    let (text, ok) = check(&self.password, &self.again);
                    ui.label(RichText::new(text).size(12.5).color(if ok { p.accent } else { p.muted }));
                    ui.add_space(8.0);
                    let (yes, no) = buttons(ui, p, "Set password");
                    go = ok && (yes || enter);
                    close |= no;
                });
                if go {
                    forget_typing(ctx);
                    let pw = std::mem::take(&mut self.password);
                    self.start(ctx, "Setting the new password…", move |safe, _, _| {
                        let r = safe.as_ref().map_or(Ok(()), |s| s.set_password(&pw));
                        (safe, Done::Password(r))
                    });
                }
                if go || close {
                    self.password.zeroize();
                    self.again.zeroize();
                }
            }
            Ask::NewRecovery => {
                modal(ctx, "safe-new-recovery", |ui| {
                    ui.set_width(360.0);
                    ui.label(RichText::new("Make a new recovery key?").size(17.0).strong());
                    ui.label(RichText::new("The old key stops working. Your password stays the same.").color(p.muted));
                    ui.add_space(12.0);
                    let (yes, no) = buttons(ui, p, "Make it");
                    go = yes;
                    close |= no;
                });
                if go {
                    self.start(ctx, "Making a new recovery key…", |safe, _, _| {
                        let r = safe.as_ref().map_or(Err("It's locked".into()), |s| s.new_recovery());
                        (safe, Done::Recovery(r))
                    });
                }
            }
            Ask::Forever(paths) => {
                let paths = paths.clone();
                modal(ctx, "safe-forever", |ui| {
                    ui.set_width(360.0);
                    let title = match paths.as_slice() {
                        [one] => format!("Delete “{}” forever?", crate::fsops::plain(one.rsplit('/').next().unwrap_or(one))),
                        _ => format!("Delete {} forever?", count(paths.len(), "item")),
                    };
                    ui.label(RichText::new(title).size(17.0).strong());
                    ui.label(RichText::new("It doesn't go to the Trash and can't be undone.").color(p.muted));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let label = RichText::new("Delete forever").color(Color32::WHITE).strong();
                        go = ui.add(Button::new(label).fill(Color32::from_rgb(0xb4, 0x3c, 0x32))).clicked();
                        close |= ui.button("Cancel").clicked();
                    });
                });
                if go {
                    self.start(ctx, "Deleting…", move |safe, _, _| {
                        let Some(mut safe) = safe else { return (None, Done::Removed(0, Ok(()))) };
                        let r = safe.remove(&paths);
                        (Some(safe), Done::Removed(paths.len(), r))
                    });
                }
            }
            Ask::OpenCopy(item) => {
                let item = item.clone();
                modal(ctx, "safe-open-copy", |ui| {
                    ui.set_width(380.0);
                    ui.label(RichText::new(format!("Open “{}” in its app?", crate::fsops::plain(item.name()))).size(17.0).strong());
                    ui.label(
                        RichText::new(
                            "The app gets a decrypted copy to look at, removed when the Safe folder locks. Changes made there aren't kept, and the app may remember the file's name.",
                        )
                        .color(p.muted),
                    );
                    ui.add_space(12.0);
                    let (yes, no) = buttons(ui, p, "Open");
                    go = yes || ui.input(|i| i.key_pressed(Key::Enter)) && !ui.ctx().memory(|m| m.focused().is_some());
                    close |= no;
                });
                if go {
                    let (dir, bytes) = (self.dir.clone(), item.size);
                    self.start(ctx, "Opening…", move |safe, pr, total| {
                        total.store(bytes, Ordering::Relaxed);
                        let r = Safe::open_copy(&dir, &item, pr);
                        (safe, Done::Copied(r))
                    });
                }
            }
        }
        if go || close {
            self.ask = None;
        }
    }

    fn recovery_dialog(&mut self, ctx: &egui::Context, p: &Pal) {
        let Some(key) = &self.recovery else { return };
        let mut done = false;
        modal(ctx, "safe-recovery", |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new("Your recovery key").size(19.0).strong());
            ui.label(
                RichText::new("If you forget your password, this key is the only other way in. Write it down or keep it in a password manager. It's shown only now.")
                    .color(p.muted),
            );
            ui.add_space(12.0);
            Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(10).inner_margin(16).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    // Two rows of four groups.
                    let (a, b) = key.split_at(key.len() / 2);
                    for half in [a, b.trim_start_matches('-')] {
                        ui.label(RichText::new(half).monospace().size(20.0).color(p.text));
                    }
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Copy").clicked() {
                    ctx.copy_text(key.to_string());
                }
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, p.muted);
                ui.checkbox(&mut self.noted, "I've saved it somewhere safe");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = RichText::new("Done").color(Color32::WHITE).strong();
                    done = ui.add_enabled(self.noted, Button::new(label).fill(p.accent_deep).min_size(vec2(84.0, 30.0))).clicked();
                });
            });
        });
        if done {
            self.recovery = None;
            self.last_used = time::now();
        }
    }
}

/// What to say about a new password typed twice, and whether it can be used.
fn check(password: &str, again: &str) -> (String, bool) {
    let n = password.chars().count();
    if n < MIN_PASSWORD {
        (format!("At least {MIN_PASSWORD} characters. A few random words make a strong one."), false)
    } else if again.is_empty() {
        ("Now type it again".into(), false)
    } else if password != again {
        ("The two aren't the same yet".into(), false)
    } else {
        ("Both match".into(), true)
    }
}

const BOXES: [&str; 4] = ["safe-password", "safe-again", "safe-new", "safe-new-again"];

/// A password field; gives back whether Enter was pressed in it.
fn secret_box(ui: &mut egui::Ui, p: &Pal, id: &'static str, hint: &str, text: &mut Secret, focus: &mut bool, on: bool) -> bool {
    let edit = TextEdit::singleline(&mut **text)
        .id(egui::Id::unique(id))
        .password(true)
        .hint_text(hint)
        .desired_width(280.0)
        .frame(Frame::new().fill(p.card).stroke(Stroke::new(1.0, p.line)).corner_radius(9).inner_margin(Margin::symmetric(12, 9)));
    let resp = ui.add_enabled(on, edit);
    if std::mem::take(focus) {
        resp.request_focus();
    }
    resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

/// The text boxes remember what was typed, for undo: drop that once a password was used.
fn forget_typing(ctx: &egui::Context) {
    for id in BOXES {
        ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(egui::Id::unique(id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::tests::scratch;
    use std::fs;

    /// Draws a frame, then runs the job it started to its end.
    fn frame(ctx: &egui::Context, v: &mut SafeView) -> News {
        let mut news = News::default();
        for _ in 0..2000 {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                let n = v.poll(ui.ctx(), 5);
                news.changed |= n.changed;
                news.say = n.say.or(news.say.take());
                news.open = n.open.or(news.open.take());
                v.ui(ui, &crate::theme::pal_for(false), "");
            });
            out.textures_delta.clear();
            if v.settled() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(v.settled(), "a job never finished");
        news
    }
    fn type_in(v: &mut SafeView, pw: &str) {
        v.password = Zeroizing::new(pw.into());
        v.again = Zeroizing::new(pw.into());
    }

    #[test]
    fn from_the_first_password_to_a_deleted_file() {
        let d = scratch("safe-ui");
        let ctx = egui::Context::default();
        let mut v = SafeView::new(d.join(".safe"));
        let (a, b) = (d.join("a.txt"), d.join("b"));
        fs::write(&a, "hello there").unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(b.join("in.txt"), "deep").unwrap();
        // Sent here before there is a Safe folder: they wait, untouched.
        assert!(v.add(&ctx, vec![a.clone(), b.clone()]));
        frame(&ctx, &mut v);
        assert!(!v.unlocked() && a.exists() && b.exists());
        type_in(&mut v, "a fine password");
        v.create(&ctx);
        let news = frame(&ctx, &mut v);
        assert!(v.unlocked() && !a.exists() && !b.exists() && news.changed, "{:?}", news.say);
        assert!(v.dialog(), "the recovery key is shown");
        v.last_used = 0;
        frame(&ctx, &mut v);
        assert!(v.unlocked(), "never locks while the recovery key is on screen");
        v.recovery = None;

        // Too long without a touch: locked, and nothing left in memory.
        frame(&ctx, &mut v);
        assert!(!v.unlocked() && v.items.is_empty() && v.peek.is_none());
        type_in(&mut v, "wrong password");
        v.unlock(&ctx);
        frame(&ctx, &mut v);
        assert!(!v.unlocked() && v.error.is_some() && v.password.is_empty());
        type_in(&mut v, "a fine password");
        v.unlock(&ctx);
        frame(&ctx, &mut v);
        assert!(v.unlocked());

        // Look at a file, walk into a folder and back.
        v.pick("a.txt");
        frame(&ctx, &mut v);
        assert!(matches!(&v.peek, Some((p, Peek::Text(t, false))) if p == "a.txt" && t == "hello there"));
        v.pick("b");
        v.open_picked();
        assert_eq!(v.shown("").len(), 1);
        frame(&ctx, &mut v);
        assert!(v.up() && !v.up() && v.picked.contains("b"));
        assert_eq!(v.shown("IN.T").len(), 1, "search looks in every folder");

        // Out again, back where it came from.
        v.take_out(&ctx, vec!["b".into()]);
        frame(&ctx, &mut v);
        assert_eq!(fs::read_to_string(b.join("in.txt")).unwrap(), "deep");
        // And gone for good, only after the question.
        v.select_all("");
        v.ask_delete();
        frame(&ctx, &mut v);
        assert!(v.dialog() && v.items.len() == 1);
        v.ask = None;
        v.start(&ctx, "", |safe, _, _| {
            let mut safe = safe.unwrap();
            let r = safe.remove(&["a.txt".into()]);
            (Some(safe), Done::Removed(1, r))
        });
        frame(&ctx, &mut v);
        assert!(v.items.is_empty() && v.picked.is_empty() && !a.exists());
        v.close();
        assert!(!v.unlocked());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn wrong_passwords_wait_longer_each_time() {
        let d = scratch("safe-wait");
        let ctx = egui::Context::default();
        let mut v = SafeView::new(d.join(".safe"));
        type_in(&mut v, "a fine password");
        v.create(&ctx);
        frame(&ctx, &mut v);
        v.lock();
        for (n, at_least) in [(1, 0), (2, 0), (3, 1), (4, 2)] {
            type_in(&mut v, "guess");
            v.unlock(&ctx);
            frame(&ctx, &mut v);
            assert_eq!(v.wrong, n);
            let wait = (v.wait_until - time::now()).max(0);
            assert!(wait >= at_least && (n >= 3 || wait == 0), "miss {n}: {wait} s");
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn new_passwords() {
        assert!(!check("short", "short").1 && !check("long enough", "").1 && !check("long enough", "long enougH").1);
        assert!(check("ছবি ছবি ছবি", "ছবি ছবি ছবি").1);
    }
}
