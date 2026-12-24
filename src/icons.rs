//! File and folder icons, drawn with shapes (no image files, no icon font).
use crate::kinds::Kind;
use crate::theme::{self, Pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Painter, Rect, Shape, Stroke};

/// The app's icon sizes. Every file icon uses one of these, so none looks out of place.
/// One-line rows: the file list, folder tiles, dialogs' lists.
pub const LINE: f32 = 22.0;
/// Two-line rows: apps, the Trash, the Safe folder, Clean.
pub const ROW: f32 = 32.0;
/// Small previews of what's in a folder, and a picture still loading.
pub const PEEK: f32 = 40.0;
/// The grid of files, and a dialog's own icon.
pub const TILE: f32 = 56.0;
/// The largest: one file on its own, in the side panel or Quick Look.
pub const LARGE: f32 = 72.0;

/// Draws the icon for `kind` filling `rect` (best square-ish).
pub fn paint(painter: &Painter, rect: Rect, kind: Kind, ext: &str, p: &Pal) {
    let s = rect.width().min(rect.height());
    let r = Rect::from_center_size(rect.center(), vec2(s, s));
    if kind == Kind::Folder {
        folder(painter, r, p.folder);
    } else {
        page(painter, r, kind, ext, p);
    }
}

fn folder(painter: &Painter, r: Rect, color: Color32) {
    let w = r.width();
    let round = CornerRadius::same((w * 0.08) as u8);
    let back = Rect::from_min_max(pos2(r.left() + w * 0.06, r.top() + w * 0.2), pos2(r.right() - w * 0.06, r.bottom() - w * 0.14));
    let tab = Rect::from_min_size(back.min - vec2(0.0, w * 0.08), vec2(w * 0.36, w * 0.2));
    let dim = color.linear_multiply(0.78);
    painter.rect_filled(tab, round, dim);
    painter.rect_filled(back, round, dim);
    let front = Rect::from_min_max(pos2(back.left(), back.top() + w * 0.1), back.max);
    painter.rect_filled(front, round, color);
    painter.line_segment(
        [pos2(front.left() + w * 0.04, front.top() + 1.0), pos2(front.right() - w * 0.04, front.top() + 1.0)],
        Stroke::new(1.0, Color32::from_white_alpha(70)),
    );
}

fn page(painter: &Painter, r: Rect, kind: Kind, ext: &str, p: &Pal) {
    let w = r.width();
    let body = Rect::from_center_size(r.center(), vec2(w * 0.72, w * 0.9));
    let fold = w * 0.2;
    let color = theme::kind_color(kind);
    let (tl, tr, br, bl) = (body.left_top(), body.right_top(), body.right_bottom(), body.left_bottom());
    let outline = vec![tl, pos2(tr.x - fold, tr.y), pos2(tr.x, tr.y + fold), br, bl];
    painter.add(Shape::convex_polygon(outline, p.card, Stroke::new(1.0, p.line)));
    painter.add(Shape::convex_polygon(
        vec![pos2(tr.x - fold, tr.y), pos2(tr.x - fold, tr.y + fold), pos2(tr.x, tr.y + fold)],
        p.hover,
        Stroke::new(1.0, p.line),
    ));
    // A coloured band with the extension, like a label on a folder tab.
    let band =
        Rect::from_min_max(pos2(body.left() - w * 0.06, body.bottom() - w * 0.34), pos2(body.right() - w * 0.1, body.bottom() - w * 0.12));
    painter.rect_filled(band, CornerRadius::same((w * 0.04) as u8), color);
    let label: String = if ext.is_empty() {
        kind.label().chars().take(3).collect::<String>().to_uppercase()
    } else {
        ext.chars().take(4).collect::<String>().to_uppercase()
    };
    painter.text(band.center(), Align2::CENTER_CENTER, label, FontId::proportional((w * 0.15).max(7.0)), Color32::WHITE);
    // A hint of content above the band.
    let lines = (w * 0.04).max(1.0);
    for k in 0..2 {
        let y = body.top() + w * (0.24 + k as f32 * 0.12);
        painter.line_segment(
            [pos2(body.left() + w * 0.1, y), pos2(body.right() - w * (0.24 + k as f32 * 0.1), y)],
            Stroke::new(lines, color.linear_multiply(0.35)),
        );
    }
}

/// Small line icons that say what a place or list is, in the sidebar and on the Clean screen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Home,
    Desktop,
    Document,
    Download,
    Picture,
    Music,
    Film,
    Computer,
    Drive,
    Folder,
    Apps,
    Lock,
    Bin,
    Clock,
    Screenshot,
    Box,
    Copies,
    Large,
}

/// Draws `m` in a square `size` wide around `c`.
pub fn mark(painter: &Painter, c: egui::Pos2, size: f32, m: Mark, color: Color32) {
    let u = size / 16.0;
    let st = Stroke::new((1.4 * u).max(1.3), color);
    let at = |x: f32, y: f32| c + vec2(x * u, y * u);
    let line = |pts: &[(f32, f32)]| _ = painter.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    let closed = |pts: &[(f32, f32)]| _ = painter.add(Shape::closed_line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    let frame = |x: f32, y: f32, w: f32, h: f32, round: f32| {
        let r = Rect::from_min_size(at(x, y), vec2(w * u, h * u));
        painter.rect_stroke(r, round * u, st, egui::StrokeKind::Middle);
    };
    let dot = |x: f32, y: f32, r: f32| _ = painter.circle_filled(at(x, y), r * u, color);
    match m {
        Mark::Home => {
            line(&[(-7.0, 0.0), (0.0, -6.5), (7.0, 0.0)]);
            line(&[(-5.0, -1.5), (-5.0, 6.0), (5.0, 6.0), (5.0, -1.5)]);
            line(&[(-1.6, 6.0), (-1.6, 2.0), (1.6, 2.0), (1.6, 6.0)]);
        }
        Mark::Desktop => {
            frame(-7.0, -6.0, 14.0, 9.0, 1.5);
            line(&[(0.0, 3.0), (0.0, 6.0)]);
            line(&[(-3.5, 6.0), (3.5, 6.0)]);
        }
        Mark::Document => {
            closed(&[(-5.0, -7.0), (1.5, -7.0), (5.0, -3.5), (5.0, 7.0), (-5.0, 7.0)]);
            line(&[(-2.3, 0.0), (2.3, 0.0)]);
            line(&[(-2.3, 3.2), (2.3, 3.2)]);
        }
        Mark::Download => {
            line(&[(0.0, -7.0), (0.0, 2.5)]);
            line(&[(-3.8, -1.2), (0.0, 2.6), (3.8, -1.2)]);
            line(&[(-6.5, 3.0), (-6.5, 6.3), (6.5, 6.3), (6.5, 3.0)]);
        }
        Mark::Picture => {
            frame(-7.0, -6.0, 14.0, 12.0, 1.8);
            dot(3.2, -2.4, 1.4);
            line(&[(-6.6, 4.0), (-2.4, -0.6), (1.2, 3.2), (3.2, 1.4), (6.6, 4.4)]);
        }
        Mark::Music => {
            line(&[(-2.6, 4.8), (-2.6, -5.0), (5.4, -6.6), (5.4, 3.2)]);
            dot(-4.4, 4.9, 2.2);
            dot(3.6, 3.3, 2.2);
        }
        Mark::Film => {
            frame(-7.0, -5.5, 14.0, 11.0, 1.8);
            let play = vec![at(-1.8, -3.0), at(3.2, 0.0), at(-1.8, 3.0)];
            painter.add(Shape::convex_polygon(play, color, Stroke::NONE));
        }
        Mark::Computer => {
            frame(-5.5, -5.5, 11.0, 7.5, 1.2);
            line(&[(-7.5, 5.0), (7.5, 5.0)]);
        }
        Mark::Drive => {
            frame(-7.0, -4.5, 14.0, 9.0, 1.8);
            line(&[(-7.0, 0.8), (7.0, 0.8)]);
            dot(4.0, 2.7, 0.9);
        }
        Mark::Folder => {
            closed(&[(-7.0, -5.0), (-2.0, -5.0), (-0.2, -3.0), (7.0, -3.0), (7.0, 5.5), (-7.0, 5.5)]);
        }
        Mark::Apps => {
            for (x, y) in [(-6.3, -6.3), (1.0, -6.3), (-6.3, 1.0), (1.0, 1.0)] {
                frame(x, y, 5.3, 5.3, 1.3);
            }
        }
        Mark::Lock => {
            frame(-5.5, -1.0, 11.0, 7.5, 1.6);
            line(&[(-3.3, -1.0), (-3.3, -3.6), (-2.2, -5.9), (0.0, -6.8), (2.2, -5.9), (3.3, -3.6), (3.3, -1.0)]);
            dot(0.0, 2.7, 1.2);
        }
        Mark::Bin => {
            line(&[(-6.3, -4.3), (6.3, -4.3)]);
            line(&[(-2.4, -4.3), (-2.4, -6.7), (2.4, -6.7), (2.4, -4.3)]);
            line(&[(-4.8, -4.3), (-4.0, 6.8), (4.0, 6.8), (4.8, -4.3)]);
        }
        Mark::Clock => {
            painter.circle_stroke(c, 6.6 * u, st);
            line(&[(0.0, -3.8), (0.0, 0.3), (2.8, 1.9)]);
        }
        Mark::Screenshot => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                line(&[(x * 6.5, y * 2.8), (x * 6.5, y * 6.0), (x * 3.0, y * 6.0)]);
            }
            dot(0.0, 0.0, 1.7);
        }
        Mark::Box => {
            frame(-6.8, -6.0, 13.6, 4.0, 1.0);
            line(&[(-5.6, -2.0), (-5.6, 6.2), (5.6, 6.2), (5.6, -2.0)]);
            line(&[(-1.8, 1.0), (1.8, 1.0)]);
        }
        Mark::Copies => {
            frame(-6.5, -3.0, 9.0, 9.5, 1.5);
            line(&[(-3.2, -6.2), (6.0, -6.2), (6.0, 3.4)]);
        }
        Mark::Large => {
            // small, medium, large
            for (x, h) in [(-4.8, 4.0), (0.0, 8.0), (4.8, 12.5)] {
                let r = Rect::from_min_max(at(x - 1.6, 6.3 - h), at(x + 1.6, 6.3));
                painter.rect_filled(r, 1.0 * u, color);
            }
        }
    }
}

/// Simple drawn glyphs for toolbar buttons, so they look the same on every OS.
#[derive(Clone, Copy)]
pub enum Glyph {
    Back,
    Forward,
    Up,
    Grid,
    List,
    Refresh,
    Search,
    Info,
    /// A window with its left part marked off.
    Sidebar,
    /// Settings: three sliders.
    Sliders,
    /// Rust's cog, for "Native Rust".
    Cog,
    /// The Safe folder's padlock.
    Lock,
}

pub fn glyph(painter: &Painter, rect: Rect, g: Glyph, color: Color32) {
    let c = rect.center();
    let s = rect.height().min(rect.width()) * 0.28;
    let st = Stroke::new(1.6, color);
    match g {
        Glyph::Back | Glyph::Forward | Glyph::Up => {
            let (a, b, tip) = match g {
                Glyph::Back => (vec2(s * 0.5, -s * 0.9), vec2(s * 0.5, s * 0.9), vec2(-s * 0.5, 0.0)),
                Glyph::Forward => (vec2(-s * 0.5, -s * 0.9), vec2(-s * 0.5, s * 0.9), vec2(s * 0.5, 0.0)),
                _ => (vec2(-s * 0.9, s * 0.5), vec2(s * 0.9, s * 0.5), vec2(0.0, -s * 0.5)),
            };
            painter.add(Shape::line(vec![c + a, c + tip, c + b], st));
        }
        Glyph::Grid => {
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let q = Rect::from_center_size(c + vec2(dx * s * 0.55, dy * s * 0.55), vec2(s * 0.8, s * 0.8));
                painter.rect_stroke(q, CornerRadius::same(2), st, egui::StrokeKind::Middle);
            }
        }
        Glyph::List => {
            for k in -1..=1 {
                let y = c.y + k as f32 * s * 0.7;
                painter.line_segment([pos2(c.x - s * 0.9, y), pos2(c.x + s * 0.9, y)], st);
            }
        }
        Glyph::Lock => {
            let body = Rect::from_center_size(c + vec2(0.0, s * 0.45), vec2(s * 1.7, s * 1.3));
            painter.rect_filled(body, CornerRadius::same((s * 0.28) as u8), color);
            let st = Stroke::new((s * 0.24).max(1.6), color);
            let top = c.y - s * 0.45;
            let mut arch = vec![pos2(c.x - s * 0.5, body.top())];
            arch.extend((0..=12).map(|k| {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 12.0);
                pos2(c.x + a.cos() * s * 0.5, top + a.sin() * s * 0.5)
            }));
            arch.push(pos2(c.x + s * 0.5, body.top()));
            painter.add(Shape::line(arch, st));
        }
        Glyph::Refresh => {
            let pts: Vec<_> = (0..=20)
                .map(|i| {
                    let a = 0.6 + i as f32 / 20.0 * 5.0;
                    // a circle looks bigger than lines of the same width
                    c + vec2(a.cos(), a.sin()) * s * 0.84
                })
                .collect();
            let end = *pts.last().unwrap_or(&c);
            painter.add(Shape::line(pts, st));
            painter.add(Shape::line(vec![end + vec2(-s * 0.45, -s * 0.15), end, end + vec2(s * 0.1, -s * 0.5)], st));
        }
        Glyph::Info => {
            painter.circle_stroke(c, s * 0.92, st);
            painter.circle_filled(c - vec2(0.0, s * 0.42), 1.2, color);
            painter.line_segment([c - vec2(0.0, s * 0.08), c + vec2(0.0, s * 0.5)], st);
        }
        Glyph::Search => {
            painter.circle_stroke(c - vec2(s * 0.25, s * 0.25), s * 0.65, st);
            painter.line_segment([c + vec2(s * 0.22, s * 0.22), c + vec2(s * 0.85, s * 0.85)], st);
        }
        Glyph::Sidebar => {
            let r = Rect::from_center_size(c, vec2(s * 1.9, s * 1.5));
            painter.rect_stroke(r, 2.5, st, eframe::egui::StrokeKind::Middle);
            let x = r.left() + r.width() * 0.36;
            painter.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], st);
        }
        Glyph::Sliders => {
            for (row, knob) in [(-0.7f32, 0.45f32), (0.0, -0.4), (0.7, 0.15)] {
                let y = c.y + row * s;
                painter.line_segment([pos2(c.x - s, y), pos2(c.x + s, y)], st);
                painter.circle_filled(pos2(c.x + knob * s, y), s * 0.26, color);
            }
        }
        Glyph::Cog => {
            // Teeth around a ring, like Rust's logo.
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let d = vec2(a.cos(), a.sin());
                painter.line_segment([c + d * s * 0.8, c + d * s * 1.15], Stroke::new(2.0, color));
            }
            painter.circle_stroke(c, s * 0.8, st);
            painter.circle_filled(c, s * 0.28, color);
        }
    }
}

/// A small filled triangle: pointing down when `down`, else up.
pub fn triangle(painter: &Painter, c: egui::Pos2, down: bool, color: Color32) {
    let (a, b, tip) =
        if down { (vec2(-4.0, -2.5), vec2(4.0, -2.5), vec2(0.0, 2.5)) } else { (vec2(-4.0, 2.5), vec2(4.0, 2.5), vec2(0.0, -2.5)) };
    painter.add(Shape::convex_polygon(vec![c + a, c + b, c + tip], color, Stroke::NONE));
}

/// A disclosure chevron: pointing right when closed, down when open.
pub fn chevron(painter: &Painter, c: egui::Pos2, open: bool, color: Color32) {
    let st = Stroke::new(1.6, color);
    let pts = if open {
        vec![c + vec2(-4.5, -2.0), c + vec2(0.0, 2.5), c + vec2(4.5, -2.0)]
    } else {
        vec![c + vec2(-2.0, -4.5), c + vec2(2.5, 0.0), c + vec2(-2.0, 4.5)]
    };
    painter.add(Shape::line(pts, st));
}
