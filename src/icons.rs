//! File and folder icons, drawn with shapes (no image files, no icon font).
use crate::kinds::Kind;
use crate::theme::{self, Pal};
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Painter, Rect, Shape, Stroke};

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

/// A small rounded square with a dot: the sidebar's marker for a place or category.
pub fn dot(painter: &Painter, center: egui::Pos2, color: Color32) {
    painter.rect_filled(Rect::from_center_size(center, vec2(14.0, 14.0)), CornerRadius::same(4), color.linear_multiply(0.22));
    painter.circle_filled(center, 3.5, color);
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
                painter.line_segment([pos2(c.x - s, y), pos2(c.x + s, y)], st);
            }
        }
        Glyph::Refresh => {
            let pts: Vec<_> = (0..=20)
                .map(|i| {
                    let a = 0.6 + i as f32 / 20.0 * 5.0;
                    c + vec2(a.cos(), a.sin()) * s
                })
                .collect();
            let end = *pts.last().unwrap_or(&c);
            painter.add(Shape::line(pts, st));
            painter.add(Shape::line(vec![end + vec2(-s * 0.45, -s * 0.15), end, end + vec2(s * 0.1, -s * 0.5)], st));
        }
        Glyph::Info => {
            painter.circle_stroke(c, s * 1.05, st);
            painter.circle_filled(c - vec2(0.0, s * 0.5), 1.4, color);
            painter.line_segment([c - vec2(0.0, s * 0.12), c + vec2(0.0, s * 0.6)], st);
        }
        Glyph::Search => {
            painter.circle_stroke(c - vec2(s * 0.25, s * 0.25), s * 0.65, st);
            painter.line_segment([c + vec2(s * 0.22, s * 0.22), c + vec2(s * 0.85, s * 0.85)], st);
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
