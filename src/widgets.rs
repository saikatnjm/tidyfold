//! What Tidyfold and Tidyfold Movies draw alike: dialogs, settings rows, switches. Also how both
//! open a file or a link.
use crate::theme::{self, Pal};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText, Sense, Stroke,
};
use std::path::{Path, PathBuf};

/// Why the last open failed, for the window to say (opening happens off its thread).
static OPEN_FAILED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// The window, for threads that need to wake it.
pub static WINDOW: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();

/// The message for an open that failed since the last call, if any.
pub fn open_failure() -> Option<String> {
    OPEN_FAILED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub fn open_path(path: &Path) {
    #[cfg(target_os = "windows")]
    let r = {
        // Through explorer, never `cmd /C start`: cmd would run `&` in a file name as a command.
        // Quoted as one argument: explorer splits an unquoted path at commas.
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer.exe").raw_arg(format!("\"{}\"", path.display())).spawn()
    };
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(path).stderr(std::process::Stdio::null()).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(path).stderr(std::process::Stdio::null()).spawn();
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let fail = |text: String| *OPEN_FAILED.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
    match r {
        Err(_) => fail(format!("Couldn't open “{name}”: no program here opens files")),
        // explorer.exe reports nothing useful in its exit code; the others say when no app
        // handles the file.
        Ok(mut child) if !cfg!(windows) => {
            std::thread::spawn(move || {
                if child.wait().is_ok_and(|s| !s.success()) {
                    fail(format!("No app is set up to open “{name}”. Try Open with…"));
                    // Wake the window so it says so now, not at the next mouse move.
                    if let Some(ctx) = WINDOW.get() {
                        ctx.request_repaint();
                    }
                }
            });
        }
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
    }
}

pub fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// A dialog that blocks the window behind it: clicks there do nothing while it's open (a
/// sidebar click under "New folder" used to change where the folder would go).
pub fn modal(ctx: &egui::Context, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    let p = theme::pal(ctx);
    // A shade away from the cards inside, with room around the edges.
    let fill = if ctx.theme() == egui::Theme::Dark { p.panel } else { p.bg };
    let shown = appear(ctx, egui::Id::unique(("modal-in", id)), 0, 0.2);
    let frame = Frame::popup(&ctx.global_style())
        .fill(fill.gamma_multiply(shown))
        .stroke(Stroke::new(1.0, p.line.gamma_multiply(shown)))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(20));
    egui::Modal::new(egui::Id::unique(("modal", id))).frame(frame).show(ctx, |ui| {
        ui.set_min_width(340.0);
        ui.set_opacity(shown);
        add(ui);
    });
}

/// 0 to 1 while something comes into view, quick at first and settling softly. It starts over
/// when `key` changes, or when it wasn't drawn on the last frame; at rest it asks for nothing.
pub fn appear(ctx: &egui::Context, id: egui::Id, key: u64, secs: f32) -> f32 {
    let secs = theme::anim(secs);
    let (now, frame) = (ctx.input(|i| i.time), ctx.cumulative_frame_nr());
    let start = ctx.data_mut(|d| {
        let (start, k, seen) = d.get_temp::<(f64, u64, u64)>(id).unwrap_or((now, key, frame));
        let start = if k != key || frame > seen + 1 { now } else { start };
        d.insert_temp(id, (start, key, frame));
        start
    });
    if secs <= 0.0 {
        return 1.0;
    }
    let t = ((now - start) as f32 / secs).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    1.0 - (1.0 - t).powi(3)
}

/// A rounded group of settings rows, like System Settings.
pub fn card(ui: &mut egui::Ui, p: &Pal, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(16, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// One setting: its name and a short hint on the left, its control on the right, a thin line
/// above every row but the first.
pub fn row(ui: &mut egui::Ui, p: &Pal, first: bool, title: &str, hint: &str, control: impl FnOnce(&mut egui::Ui)) {
    if !first {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, p.line));
    }
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
    let at = r.left_center();
    ui.painter().text(at - vec2(0.0, 9.0), Align2::LEFT_CENTER, title, FontId::proportional(14.0), p.text);
    ui.painter().text(at + vec2(0.0, 10.0), Align2::LEFT_CENTER, hint, FontId::proportional(12.0), p.muted);
    // A child of its own, so that a row without a control still takes its whole height.
    control(&mut ui.new_child(egui::UiBuilder::new().max_rect(r).layout(Layout::right_to_left(Align::Center))));
}

/// An on/off switch.
pub fn toggle(ui: &mut egui::Ui, p: &Pal, on: &mut bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 23.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, theme::anim(0.14));
    let off = if ui.visuals().dark_mode { Color32::from_gray(78) } else { Color32::from_gray(206) };
    ui.painter().rect_filled(r, CornerRadius::same(12), off.lerp_to_gamma(p.accent_deep, t));
    let x = egui::lerp(r.left() + 11.5..=r.right() - 11.5, t);
    ui.painter().circle_filled(pos2(x, r.center().y + 0.6), 9.6, Color32::from_black_alpha(40));
    ui.painter().circle_filled(pos2(x, r.center().y), 9.5, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A row of joined buttons, one of them chosen.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, p: &Pal, salt: &str, value: &mut T, choices: &[(T, &str)]) -> bool {
    let font = FontId::proportional(13.0);
    let galleys: Vec<_> = choices.iter().map(|(_, l)| ui.painter().layout_no_wrap(l.to_string(), font.clone(), p.text)).collect();
    let widths: Vec<f32> = galleys.iter().map(|g| (g.size().x + 26.0).max(54.0)).collect();
    let (r, _) = ui.allocate_exact_size(vec2(widths.iter().sum::<f32>() + 4.0, 30.0), Sense::hover());
    let dark = ui.visuals().dark_mode;
    ui.painter().rect_filled(r, CornerRadius::same(8), if dark { Color32::from_gray(38) } else { p.hover });
    // The chosen button's chip slides over to a new choice.
    if let Some(i) = choices.iter().position(|(v, _)| v == value) {
        let slide = |what: &str, to: f32| ui.ctx().animate_value_with_time(egui::Id::unique((salt, what)), to, theme::anim(0.16));
        let (off, w) = (slide("x", widths[..i].iter().sum()), slide("w", widths[i]));
        let chip = Rect::from_min_size(pos2(r.left() + 2.0 + off, r.top() + 2.0), vec2(w, 26.0));
        let fill = if dark { Color32::from_rgb(0x4a, 0x50, 0x42) } else { Color32::WHITE };
        let shade = Color32::from_black_alpha(if dark { 60 } else { 22 });
        ui.painter().rect_filled(chip.translate(vec2(0.0, 0.8)), CornerRadius::same(6), shade);
        ui.painter().rect_filled(chip, CornerRadius::same(6), fill);
    }
    let mut x = r.left() + 2.0;
    let mut changed = false;
    for (i, ((v, label), w)) in choices.iter().zip(&widths).enumerate() {
        let seg = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(*w, 26.0));
        x += w;
        let resp = ui.interact(seg, egui::Id::unique((salt, i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let chosen = *value == *v;
        if resp.clicked() && !chosen {
            *value = *v;
            changed = true;
        }
        if !chosen && i > 0 && *value != choices[i - 1].0 {
            // A faint divider between two buttons that aren't chosen.
            ui.painter().vline(seg.left(), seg.y_range().shrink(6.0), Stroke::new(1.0, p.line));
        }
        let color = if chosen || resp.hovered() { p.text } else { p.muted };
        ui.painter().text(seg.center(), Align2::CENTER_CENTER, *label, font.clone(), color);
    }
    changed
}

/// A small picture of the window in a theme, to pick it by.
pub fn theme_tile(ui: &mut egui::Ui, p: &Pal, look: crate::settings::Look, name: &str, chosen: bool) -> bool {
    use crate::settings::Look;
    let (r, resp) = ui.allocate_exact_size(vec2(146.0, 112.0), Sense::click());
    let pic = Rect::from_min_size(r.min + vec2(3.0, 3.0), vec2(140.0, 80.0));
    let mini = |painter: &egui::Painter, q: &Pal| {
        painter.rect_filled(pic, CornerRadius::same(7), q.bg);
        let side = Rect::from_min_max(pic.min, pos2(pic.left() + 40.0, pic.bottom()));
        painter.rect_filled(side, CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }, q.panel);
        for k in 0..4 {
            let y = pic.top() + 14.0 + k as f32 * 11.0;
            let w = if k == 0 { 24.0 } else { 18.0 + (k % 2) as f32 * 6.0 };
            painter.rect_filled(
                Rect::from_min_size(pos2(side.left() + 7.0, y), vec2(w, 4.0)),
                CornerRadius::same(2),
                if k == 1 { q.accent } else { q.line },
            );
        }
        for k in 0..6 {
            let (cx, cy) = ((k % 3) as f32, (k / 3) as f32);
            let at = pos2(side.right() + 12.0 + cx * 30.0, pic.top() + 14.0 + cy * 30.0);
            painter.rect_filled(Rect::from_min_size(at, vec2(20.0, 15.0)), CornerRadius::same(3), q.folder);
            painter.rect_filled(Rect::from_min_size(at + vec2(2.0, 19.0), vec2(16.0, 3.0)), CornerRadius::same(1), q.line);
        }
    };
    let painter = ui.painter();
    match look {
        Look::Light => mini(painter, &theme::LIGHT),
        Look::Dark => mini(painter, &theme::DARK),
        Look::System => {
            let half = pic.center().x;
            mini(&painter.with_clip_rect(Rect::from_min_max(pic.min, pos2(half, pic.bottom()))), &theme::LIGHT);
            mini(&painter.with_clip_rect(Rect::from_min_max(pos2(half, pic.top()), pic.max)), &theme::DARK);
        }
    }
    let ring = if chosen {
        Stroke::new(2.5, p.accent)
    } else if resp.hovered() {
        Stroke::new(1.0, p.muted)
    } else {
        Stroke::new(1.0, p.line)
    };
    painter.rect_stroke(pic.expand(if chosen { 2.0 } else { 0.0 }), CornerRadius::same(9), ring, egui::StrokeKind::Outside);
    let label = FontId::proportional(13.0);
    painter.text(pos2(r.center().x, pic.bottom() + 17.0), Align2::CENTER_CENTER, name, label, if chosen { p.text } else { p.muted });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

pub fn buttons(ui: &mut egui::Ui, p: &Pal, ok_label: &str) -> (bool, bool) {
    let mut out = (false, false);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let size = vec2(96.0, 30.0);
        out.0 = ui.add(Button::new(RichText::new(ok_label).color(Color32::WHITE).strong()).fill(p.accent_deep).min_size(size)).clicked();
        out.1 = ui.add(Button::new("Cancel").min_size(size)).clicked();
    });
    out
}

/// Saves a picture of the window, then closes it (screenshot mode).
pub fn capture(ctx: &egui::Context, path: PathBuf) {
    let ctx2 = ctx.clone();
    let callback = egui::ScreenshotCallback::new(move |img| {
        let [w, h] = img.resolution();
        let rgb: Vec<u8> = img.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
        match image::save_buffer(&path, &rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8) {
            Ok(()) => println!("screenshot saved to {}", path.display()),
            Err(e) => eprintln!("screenshot failed: {e}"),
        }
        ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx2.request_repaint();
    });
    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
}

/// The settings about films on servers, the same in both programs.
pub fn film_rows(ui: &mut egui::Ui, p: &Pal, prefs: &mut crate::settings::Prefs) {
    row(ui, p, false, "Start with", "720p keeps playing on a slow server; 1080p is sharper", |ui| {
        segmented(ui, p, "quality", &mut prefs.high_quality, &[(false, "720p"), (true, "1080p")]);
    });
    row(ui, p, false, "Posters", "Off: names only, and less to download", |ui| _ = toggle(ui, p, &mut prefs.posters));
}
