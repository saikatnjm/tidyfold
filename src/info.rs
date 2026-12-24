//! The info panel on the right and Quick Look (Space): a real preview and every detail worth
//! knowing about a file, in plain words, with the exact values a power user wants underneath.
use crate::app::{count, file_name};
use crate::icons;
use crate::kinds::{self, Kind};
use crate::preview::{Content, Preview};
use crate::theme::Pal;
use crate::time;
use eframe::egui::{self, pos2, vec2, Align, Align2, Button, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText, Sense, Stroke};
use std::path::{Path, PathBuf};

/// What the panel describes.
pub enum Target {
    Nothing,
    One(PathBuf),
    Many { count: usize, bytes: u64 },
}

/// What a click in the panel asks for.
pub enum Ask {
    Open(PathBuf),
    Reveal(PathBuf),
    QuickLook,
}

/// "PNG image", "Folder", "Rust source"… (a friendly kind, with the extension for clarity).
fn kind_line(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "Folder".into();
    }
    let ext = kinds::ext(path).to_uppercase();
    let kind = kinds::of(path, false);
    let word = match kind {
        Kind::Image => "image",
        Kind::Video => "video",
        Kind::Audio => "audio",
        Kind::Document => "document",
        Kind::Archive => "archive",
        Kind::App => "installer",
        Kind::Code => "code",
        _ => "file",
    };
    if ext.is_empty() {
        format!("{}{}", word[..1].to_uppercase(), &word[1..])
    } else {
        format!("{ext} {word}")
    }
}

pub fn panel(ui: &mut egui::Ui, p: &Pal, preview: &Preview, target: &Target, show_place: bool) -> Option<Ask> {
    let mut ask = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(4.0);
        match target {
            Target::Nothing => {
                ui.add_space(60.0);
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::Vec2::splat(icons::TILE), Sense::hover());
                    icons::paint(ui.painter(), r, Kind::Folder, "", p);
                    ui.add_space(10.0);
                    ui.label(RichText::new("No file selected").size(15.0).strong());
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(RichText::new("Click a file to preview it here.\nSpace opens Quick Look.").color(p.muted)).wrap(),
                    );
                });
            }
            Target::Many { count: n, bytes } => {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(96.0, 96.0), Sense::hover());
                    for (i, k) in [Kind::Document, Kind::Image, Kind::Folder].into_iter().enumerate() {
                        let off = vec2((i as f32 - 1.0) * 14.0, (1.0 - i as f32) * 4.0);
                        icons::paint(ui.painter(), r.shrink((96.0 - icons::LARGE) / 2.0).translate(off), k, "", p);
                    }
                    ui.label(RichText::new(count(*n, "item")).size(17.0).strong());
                    ui.label(RichText::new(format!("{} of files selected", time::size(*bytes))).color(p.muted));
                });
            }
            Target::One(path) => ask = one(ui, p, preview, path, show_place),
        }
    });
    ask
}

fn one(ui: &mut egui::Ui, p: &Pal, preview: &Preview, path: &Path, show_place: bool) -> Option<Ask> {
    let mut ask = None;
    let meta = preview.meta.as_ref();
    let is_dir = meta.is_some_and(|m| m.is_dir());
    let width = ui.available_width();

    // The preview itself; a click opens Quick Look.
    let resp = preview_box(ui, p, preview, path, is_dir, vec2(width, 210.0), false);
    if resp.clicked() {
        ask = Some(Ask::QuickLook);
    }
    let resp = resp.on_hover_text("Quick Look (Space)");
    let _ = resp;

    ui.add_space(10.0);
    ui.add(egui::Label::new(RichText::new(file_name(path)).size(16.5).strong()).wrap());
    let mut sub = kind_line(path, is_dir);
    if let Some(Content::Text { lines, cut, .. }) = preview.content() {
        sub += &format!(" · {}{}", if *cut { "over " } else { "" }, count(*lines, "line"));
    }
    if let Some(Content::Image { width: width @ 1.., height, .. }) = preview.content() {
        sub += &format!(" · {width} × {height}");
    }
    ui.label(RichText::new(sub).color(p.muted));
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.add(Button::new(RichText::new("Open").strong()).min_size(vec2(72.0, 28.0))).clicked() {
            ask = Some(Ask::Open(path.to_path_buf()));
        }
        if show_place && ui.add(Button::new("Show in folder").min_size(vec2(0.0, 28.0))).clicked() {
            ask = Some(Ask::Reveal(path.to_path_buf()));
        }
    });
    ui.add_space(10.0);
    ui.separator();
    ui.add_space(4.0);

    egui::Grid::new("info-grid").num_columns(2).spacing([12.0, 7.0]).min_col_width(70.0).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, k: &str, v: String| {
            ui.label(RichText::new(k).color(p.muted));
            ui.add(egui::Label::new(v).wrap());
            ui.end_row();
        };
        if is_dir {
            let size = match preview.size {
                Some((bytes, files)) => format!("{} · {}", time::size(bytes), count(files as usize, "file")),
                None => "Counting…".into(),
            };
            row(ui, "Size", size);
            if let Some(Content::Folder { folders, files, hidden, .. }) = preview.content() {
                let mut v = format!("{} · {}", count(*folders, "folder"), count(*files, "file"));
                if *hidden > 0 {
                    v += &format!(" · {hidden} hidden");
                }
                row(ui, "Holds", v);
            }
        } else if let Some(m) = meta {
            row(ui, "Size", format!("{} ({} bytes)", time::size(m.len()), group_digits(m.len())));
        }
        if let Some(Content::Image { width: width @ 1.., height, .. }) = preview.content() {
            let mp = f64::from(*width) * f64::from(*height) / 1e6;
            row(ui, "Dimensions", format!("{width} × {height} px ({mp:.1} MP)"));
        }
        if let Some(m) = meta {
            let now = time::now();
            if let Ok(t) = m.modified() {
                let t = time::unix(t);
                row(ui, "Modified", format!("{} · {}", time::format_day(t), time::ago(t, now)));
            }
            if let Ok(t) = m.created() {
                row(ui, "Created", time::format_day(time::unix(t)));
            }
            if let Ok(t) = m.accessed() {
                row(ui, "Opened", time::ago(time::unix(t), now));
            }
            #[cfg(unix)]
            row(ui, "Permissions", crate::preview::mode_string(m));
            #[cfg(not(unix))]
            row(ui, "Access", if m.permissions().readonly() { "Read only".into() } else { "Read and write".into() });
        }
        if let Some(target) = &preview.link {
            row(ui, "Points to", target.display().to_string());
        }
        if let Some(parent) = path.parent() {
            ui.label(RichText::new("Where").color(p.muted));
            let resp = ui.add(egui::Label::new(RichText::new(home_relative(parent)).color(p.accent)).wrap().sense(Sense::click()));
            if resp.on_hover_text("Open this folder").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                ask = Some(Ask::Reveal(path.to_path_buf()));
            }
            ui.end_row();
        }
    });
    ui.add_space(8.0);
    ui.label(RichText::new("Full path").color(p.muted).size(11.5));
    let mut full = path.display().to_string();
    // Screenshots for the website show the demo home as a tidy, made-up one.
    if let Ok(alias) = std::env::var("TIDYFOLD_SHOT_HOME") {
        let home = crate::places::home().display().to_string();
        full = full.replacen(&home, &alias, 1);
    }
    ui.add(
        egui::TextEdit::multiline(&mut full)
            .desired_rows(1)
            .desired_width(f32::INFINITY)
            .font(egui::TextStyle::Monospace)
            .interactive(true),
    );
    ask
}

/// "~/Pictures/Holiday" for a folder in the home folder; any other path as it is.
fn home_relative(dir: &std::path::Path) -> String {
    let home = crate::places::home();
    match dir.strip_prefix(&home) {
        Ok(rel) if rel.as_os_str().is_empty() => "Home".into(),
        Ok(rel) => format!("~{}{}", std::path::MAIN_SEPARATOR, rel.display()),
        Err(_) => dir.display().to_string(),
    }
}

/// 1234567 → "1,234,567".
fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Draws the preview in `size`; `big` is Quick Look (more text, larger picture).
fn preview_box(ui: &mut egui::Ui, p: &Pal, preview: &Preview, path: &Path, is_dir: bool, size: egui::Vec2, big: bool) -> egui::Response {
    let fade = preview.fade(ui.ctx());
    ui.scope(|ui| {
        // New content fades in (and rises a few pixels) instead of popping.
        ui.multiply_opacity(fade);
        ui.add_space((1.0 - fade) * 6.0);
        let r = preview_content(ui, p, preview, path, is_dir, size, big);
        ui.add_space(-(1.0 - fade) * 6.0);
        r
    })
    .inner
}

fn preview_content(
    ui: &mut egui::Ui,
    p: &Pal,
    preview: &Preview,
    path: &Path,
    is_dir: bool,
    size: egui::Vec2,
    big: bool,
) -> egui::Response {
    let content = preview.content();
    match content {
        Some(Content::Text { text, cut, .. }) if *cut || !text.trim().is_empty() => {
            let lines = if big { usize::MAX } else { 40 };
            let shown: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
            let resp = Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(10)
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(size.x - 22.0);
                    egui::ScrollArea::both().id_salt(("text", big)).max_height(size.y - 20.0).auto_shrink([false, true]).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(shown).monospace().size(if big { 12.5 } else { 11.0 })).extend());
                        if *cut || (!big && text.lines().count() > lines) {
                            ui.label(RichText::new("…").color(p.muted));
                        }
                    });
                })
                .response;
            ui.interact(resp.rect, ui.scope_id().with(("pv", big)), Sense::click())
        }
        Some(Content::Image { texture, width, .. }) => {
            let (rect, resp) = ui.allocate_exact_size(size, if big { Sense::click_and_drag() } else { Sense::click() });
            let tex = texture.resolution_vec2();
            let scale = (rect.width() / tex.x).min(rect.height() / tex.y).min(if big { 2.0 } else { 1.0 });
            ui.painter().rect_filled(rect, CornerRadius::same(10), p.panel);
            if !big {
                let img = Rect::from_center_size(rect.center(), tex * scale);
                egui::Image::new((texture.id(), tex)).corner_radius(6).paint_at(ui, img);
                return resp;
            }
            // Quick Look: zoom toward the pointer (scroll, pinch, + − 0), drag to move, and
            // double-click for fit ↔ actual size. Each picture starts fitted.
            let id = egui::Id::unique(("ql-zoom", path));
            let (mut zoom, mut pan): (f32, egui::Vec2) = ui.data(|d| d.get_temp(id)).unwrap_or((1.0, egui::Vec2::ZERO));
            let fit = tex * scale;
            // "Actual size": the file's own pixels (the texture may be a smaller copy).
            let actual = (*width as f32).max(tex.x) / fit.x;
            let old = zoom;
            if resp.hovered() {
                let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
                zoom *= pinch * (scroll * 0.003).exp();
            }
            // Plain keys only: Ctrl with + − 0 scales the whole window.
            let key = |k| ui.input(|i| !i.modifiers.command && i.key_pressed(k));
            if key(egui::Key::Plus) || key(egui::Key::Equals) {
                zoom *= 1.25;
            }
            if key(egui::Key::Minus) {
                zoom /= 1.25;
            }
            if key(egui::Key::Num0) {
                zoom = 1.0;
            }
            if resp.double_clicked() {
                zoom = if zoom > 1.01 { 1.0 } else { actual.max(2.0) };
            }
            zoom = zoom.clamp(1.0, actual.max(2.0) * 4.0);
            if zoom != old {
                // keep the point under the pointer still (the centre, for the keyboard)
                let at = resp.hover_pos().unwrap_or(rect.center()) - rect.center();
                pan = at - (at - pan) * (zoom / old);
            }
            pan += resp.drag_delta();
            let shown = fit * zoom;
            let room = ((shown - rect.size()) / 2.0).max(egui::Vec2::ZERO);
            pan = pan.clamp(-room, room);
            if zoom <= 1.0 {
                pan = egui::Vec2::ZERO;
            }
            ui.data_mut(|d| d.insert_temp(id, (zoom, pan)));
            let img = Rect::from_center_size(rect.center() + pan, shown);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().with_clip_rect(rect).image(texture.id(), img, uv, egui::Color32::WHITE);
            if zoom > 1.0 {
                if resp.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                let label = format!("{:.0}%", zoom / actual * 100.0);
                let at = rect.right_bottom() - vec2(10.0, 10.0);
                let galley = ui.painter().layout_no_wrap(label, FontId::proportional(12.0), p.text);
                let bg = Rect::from_min_size(at - galley.size() - vec2(10.0, 6.0), galley.size() + vec2(10.0, 6.0));
                ui.painter().rect_filled(bg, CornerRadius::same(6), p.card);
                ui.painter().galley(bg.min + vec2(5.0, 3.0), galley, p.text);
            }
            resp
        }
        Some(Content::Folder { first, .. }) if !first.is_empty() => {
            // A peek inside: the first items as a small grid, like the folder itself.
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            if !big {
                ui.painter().rect_filled(rect, CornerRadius::same(10), p.panel);
            }
            let (cw, ch, icon, chars) = if big { (120.0, 110.0, icons::TILE, 16) } else { (86.0, 84.0, icons::PEEK, 11) };
            let inner = rect.shrink(if big { 0.0 } else { 8.0 });
            // No wider than its items, so one or two sit in the middle.
            let cols = ((inner.width() / cw) as usize).clamp(1, first.len());
            let rows = ((inner.height() / ch) as usize).max(1);
            let pad = (inner.width() - cols as f32 * cw) / 2.0;
            let room = cols * rows;
            let more = first.len().saturating_sub(room);
            // Centre the peek in its box, whatever the number of items.
            let used = first.len().min(room).div_ceil(cols) as f32;
            let inner = inner.translate(vec2(0.0, ((inner.height() - used * ch) / 2.0).max(0.0)));
            for (i, (name, dir)) in first.iter().take(if more > 0 { room - 1 } else { room }).enumerate() {
                let cell = Rect::from_min_size(inner.min + vec2(pad + (i % cols) as f32 * cw, (i / cols) as f32 * ch), vec2(cw, ch));
                let kind = if *dir { Kind::Folder } else { kinds::of(Path::new(name), false) };
                let ic = Rect::from_center_size(cell.center() - vec2(0.0, ch * 0.13), vec2(icon, icon));
                icons::paint(ui.painter(), ic, kind, &kinds::ext(Path::new(name)), p);
                let font = FontId::proportional(if big { 12.0 } else { 10.5 });
                ui.painter().text(pos2(cell.center().x, ic.bottom() + 9.0), Align2::CENTER_CENTER, short(name, chars), font, p.text);
            }
            if more > 0 {
                let i = room - 1;
                let cell = Rect::from_min_size(inner.min + vec2(pad + (i % cols) as f32 * cw, (i / cols) as f32 * ch), vec2(cw, ch));
                ui.painter().text(cell.center(), Align2::CENTER_CENTER, format!("+{more} more"), FontId::proportional(11.5), p.muted);
            }
            resp
        }
        _ => {
            let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
            ui.painter().rect_filled(rect, CornerRadius::same(10), p.panel);
            let kind = if is_dir { Kind::Folder } else { kinds::of(path, false) };
            // One steady size: it is a label, not a picture, however much room there is.
            let side = (rect.height().min(rect.width()) * 0.55).min(icons::LARGE);
            icons::paint(
                ui.painter(),
                Rect::from_center_size(rect.center() - vec2(0.0, 10.0), vec2(side, side)),
                kind,
                &kinds::ext(path),
                p,
            );
            let note = match content {
                Some(Content::Loading) => "Loading preview…".to_string(),
                Some(Content::Error(e)) => e.clone(),
                Some(Content::Folder { first, hidden: 1.., .. }) if first.is_empty() => "Only hidden files".into(),
                Some(Content::Folder { first, .. }) if first.is_empty() => "Empty folder".into(),
                Some(Content::Text { .. }) => "Empty file".into(),
                Some(Content::Folder { first, .. }) => first.iter().take(3).map(|f| short(&f.0, 14)).collect::<Vec<_>>().join(" · "),
                _ if !is_dir && matches!(kind, Kind::Video | Kind::Audio) => "Press Enter to play".into(),
                _ => String::new(),
            };
            ui.painter().text(rect.center_bottom() - vec2(0.0, 18.0), Align2::CENTER_CENTER, note, FontId::proportional(11.5), p.muted);
            resp
        }
    }
}

fn short(name: &str, n: usize) -> String {
    if name.chars().count() <= n {
        name.to_string()
    } else {
        format!("{}…", name.chars().take(n - 1).collect::<String>())
    }
}

/// Quick Look: a big preview over the window. Returns true when it should close.
/// `open` runs 0 → 1 as it opens: the dimming and the card fade in, and the card grows a little.
pub fn quick_look(ctx: &egui::Context, p: &Pal, preview: &Preview, path: &Path, position: (usize, usize), open: f32) -> bool {
    let mut close = false;
    let screen = ctx.content_rect();
    // Dim everything behind it; a click there closes it.
    egui::Area::new(egui::Id::unique("ql-dim")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
        ui.painter().rect_filled(r, CornerRadius::ZERO, egui::Color32::from_black_alpha((140.0 * open) as u8));
        if resp.clicked() {
            close = true;
        }
    });
    // Every opening starts with the picture fitted.
    if open < 1.0 {
        ctx.data_mut(|d| d.remove::<(f32, egui::Vec2)>(egui::Id::unique(("ql-zoom", path))));
    }
    let grow = 0.96 + 0.04 * open;
    let size = vec2((screen.width() * 0.78).min(1100.0), (screen.height() * 0.82).min(820.0)) * grow;
    egui::Area::new(egui::Id::unique("ql")).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.multiply_opacity(open);
        Frame::new().fill(p.bg).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(Margin::same(16)).show(ui, |ui| {
            ui.set_width(size.x);
            ui.horizontal(|ui| {
                ui.label(RichText::new(file_name(path)).size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(Button::new("Close").min_size(vec2(70.0, 26.0))).clicked() {
                        close = true;
                    }
                    let (i, n) = position;
                    if n > 1 {
                        ui.label(RichText::new(format!("{} of {n}  ·  arrow keys to move", i + 1)).color(p.muted).size(12.0));
                    }
                });
            });
            ui.add_space(8.0);
            let is_dir = preview.meta.as_ref().is_some_and(|m| m.is_dir());
            preview_box(ui, p, preview, path, is_dir, vec2(size.x, size.y - 90.0), true);
            ui.add_space(8.0);
            let mut line = kind_line(path, is_dir);
            if let Some(m) = &preview.meta {
                if !is_dir {
                    line += &format!(" · {}", time::size(m.len()));
                }
                if let Ok(t) = m.modified() {
                    line += &format!(" · modified {}", time::format_day(time::unix(t)));
                }
            }
            if let Some(Content::Image { width: width @ 1.., height, .. }) = preview.content() {
                line += &format!(" · {width} × {height} · scroll to zoom, double-click for actual size");
            }
            ui.label(RichText::new(line).color(p.muted));
        });
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_kinds_and_numbers() {
        assert_eq!(kind_line(Path::new("a.png"), false), "PNG image");
        assert_eq!(kind_line(Path::new("main.rs"), false), "RS code");
        assert_eq!(kind_line(Path::new("README"), false), "File");
        assert_eq!(kind_line(Path::new("x"), true), "Folder");
        assert_eq!(group_digits(1_234_567), "1,234,567");
        assert_eq!(group_digits(999), "999");
        assert_eq!(short("a-very-long-name.txt", 8), "a-very-…");
    }
}
