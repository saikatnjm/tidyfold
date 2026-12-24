//! The look: "paper & moss". A calm, quiet frame in light and dark, following the system,
//! with one moss accent. Every other colour is for telling file kinds apart.
use crate::kinds::Kind;
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, Vec2, Visuals};

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    /// Filled buttons and selection: readable with white text on top.
    pub accent_deep: Color32,
    pub accent_soft: Color32,
    pub folder: Color32,
    pub danger: Color32,
}

pub const LIGHT: Pal = Pal {
    bg: Color32::from_rgb(0xf5, 0xf6, 0xf2),
    panel: Color32::from_rgb(0xec, 0xee, 0xe7),
    card: Color32::from_rgb(0xff, 0xff, 0xff),
    hover: Color32::from_rgb(0xe3, 0xe6, 0xdc),
    line: Color32::from_rgb(0xda, 0xdf, 0xd2),
    text: Color32::from_rgb(0x23, 0x26, 0x1f),
    muted: Color32::from_rgb(0x6b, 0x70, 0x64),
    accent: Color32::from_rgb(0x5f, 0x7a, 0x1f),
    accent_deep: Color32::from_rgb(0x4e, 0x66, 0x18),
    accent_soft: Color32::from_rgb(0xe4, 0xeb, 0xd2),
    folder: Color32::from_rgb(0x8f, 0xaa, 0x45),
    danger: Color32::from_rgb(0xb9, 0x45, 0x3a),
};

pub const DARK: Pal = Pal {
    bg: Color32::from_rgb(0x1a, 0x1c, 0x18),
    panel: Color32::from_rgb(0x22, 0x25, 0x1f),
    card: Color32::from_rgb(0x2a, 0x2d, 0x26),
    hover: Color32::from_rgb(0x33, 0x37, 0x2e),
    line: Color32::from_rgb(0x36, 0x3a, 0x31),
    text: Color32::from_rgb(0xe6, 0xe9, 0xe0),
    muted: Color32::from_rgb(0x9a, 0xa0, 0x8f),
    accent: Color32::from_rgb(0xa8, 0xc8, 0x62),
    accent_deep: Color32::from_rgb(0x5f, 0x7a, 0x1f),
    accent_soft: Color32::from_rgb(0x2f, 0x3a, 0x1c),
    folder: Color32::from_rgb(0x98, 0xb5, 0x52),
    danger: Color32::from_rgb(0xe0, 0x6c, 0x5f),
};

pub fn pal(ctx: &egui::Context) -> Pal {
    if ctx.theme() == Theme::Dark {
        DARK
    } else {
        LIGHT
    }
}

/// The colour that marks a kind of file, in its icon and in the sidebar.
pub fn kind_color(kind: Kind) -> Color32 {
    match kind {
        Kind::Folder => LIGHT.folder,
        Kind::Image => Color32::from_rgb(0x3f, 0x93, 0xc9),
        Kind::Video => Color32::from_rgb(0xd0, 0x5a, 0x6e),
        Kind::Audio => Color32::from_rgb(0x8a, 0x6c, 0xd1),
        Kind::Document => Color32::from_rgb(0x4a, 0x78, 0xb8),
        Kind::Archive => Color32::from_rgb(0xa7, 0x7a, 0x4c),
        Kind::App => Color32::from_rgb(0x4f, 0x9a, 0x86),
        Kind::Code => Color32::from_rgb(0x6b, 0x72, 0x80),
        Kind::Other => Color32::from_rgb(0x8c, 0x87, 0x7e),
    }
}

pub fn visuals(p: Pal, dark: bool) -> Visuals {
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = p.panel;
    v.window_fill = p.card;
    v.extreme_bg_color = p.card;
    v.faint_bg_color = p.panel;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow.color = Color32::from_black_alpha(if dark { 110 } else { 38 });
    v.popup_shadow.color = Color32::from_black_alpha(if dark { 100 } else { 30 });
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(7);
        w.fg_stroke.color = p.text;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    v.widgets.noninteractive.fg_stroke.color = p.text;
    v.widgets.inactive.weak_bg_fill = p.hover;
    v.widgets.inactive.bg_fill = p.hover;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.weak_bg_fill = p.line;
    v.widgets.hovered.bg_fill = p.line;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.weak_bg_fill = p.accent_soft;
    v.widgets.active.bg_fill = p.accent_soft;
    v.widgets.open.weak_bg_fill = p.hover;
    v
}

/// Settings → Animations. Off: everything moves in one step.
pub static ANIMATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// An animation's length, or none when animations are off.
pub fn anim(secs: f32) -> f32 {
    if ANIMATE.load(std::sync::atomic::Ordering::Relaxed) {
        secs
    } else {
        0.0
    }
}

pub fn apply(ctx: &egui::Context) {
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::System);
    ctx.set_visuals_of(Theme::Light, visuals(LIGHT, false));
    ctx.set_visuals_of(Theme::Dark, visuals(DARK, true));
    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Heading, FontId::new(22.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();
    // Labels are not text to select, so no text cursor over them (see `cursor` for the rest).
    style.interaction.selectable_labels = false;
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(8.0, 6.0);
    s.button_padding = Vec2::new(10.0, 5.0);
    s.interact_size = Vec2::new(24.0, 28.0);
    s.window_margin = Margin::same(18);
    s.menu_margin = Margin::same(6);
    s.scroll.bar_width = 8.0;
    s.scroll.floating = true;
    ctx.set_style_of(Theme::Light, style.clone());
    ctx.set_style_of(Theme::Dark, style);
    // set_style_of keeps the visuals we set above only if they are applied after; do that again.
    ctx.set_visuals_of(Theme::Light, visuals(LIGHT, false));
    ctx.set_visuals_of(Theme::Dark, visuals(DARK, true));
}
