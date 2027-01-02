//! The look: four colour palettes, each in light and dark, following the system brightness.
//! "Moss" is the original paper & moss; every other colour is for telling file kinds apart.
use crate::kinds::Kind;
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, Vec2, Visuals};
use std::sync::atomic::{AtomicU8, Ordering};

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

/// The colour palette, independent of light and dark.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Palette {
    #[default]
    Blue,
    Ubuntu,
    FolderFox,
    Moss,
}

impl Palette {
    pub const ALL: [Palette; 4] = [Palette::Blue, Palette::Ubuntu, Palette::FolderFox, Palette::Moss];

    /// The name in Settings.
    pub fn name(self) -> &'static str {
        match self {
            Palette::Blue => "Blue",
            Palette::Ubuntu => "Ubuntu",
            Palette::FolderFox => "FolderFox",
            Palette::Moss => "Moss",
        }
    }

    /// The name in settings.conf.
    pub fn key(self) -> &'static str {
        match self {
            Palette::Blue => "blue",
            Palette::Ubuntu => "ubuntu",
            Palette::FolderFox => "folderfox",
            Palette::Moss => "moss",
        }
    }

    pub fn parse(text: &str) -> Palette {
        Self::ALL.into_iter().find(|p| p.key().eq_ignore_ascii_case(text.trim())).unwrap_or_default()
    }

    fn index(self) -> u8 {
        match self {
            Palette::Blue => 0,
            Palette::Ubuntu => 1,
            Palette::FolderFox => 2,
            Palette::Moss => 3,
        }
    }

    fn from_index(i: u8) -> Palette {
        *Self::ALL.get(i as usize).unwrap_or(&Palette::Blue)
    }

    pub fn pal(self, dark: bool) -> Pal {
        match (self, dark) {
            (Palette::Blue, false) => BLUE_LIGHT,
            (Palette::Blue, true) => BLUE_DARK,
            (Palette::Ubuntu, false) => UBUNTU_LIGHT,
            (Palette::Ubuntu, true) => UBUNTU_DARK,
            (Palette::FolderFox, false) => FOLDERFOX_LIGHT,
            (Palette::FolderFox, true) => FOLDERFOX_DARK,
            (Palette::Moss, false) => MOSS_LIGHT,
            (Palette::Moss, true) => MOSS_DARK,
        }
    }

    /// The colour that marks folders, the same in both brightness modes.
    pub fn folder(self) -> Color32 {
        match self {
            Palette::Blue => Color32::from_rgb(0x5b, 0x8f, 0xd9),
            Palette::Ubuntu => Color32::from_rgb(0xe9, 0x54, 0x20),
            Palette::FolderFox => Color32::from_rgb(0xe5, 0x71, 0x4a),
            Palette::Moss => MOSS_LIGHT.folder,
        }
    }
}

const BLUE_LIGHT: Pal = Pal {
    bg: Color32::from_rgb(0xf4, 0xf6, 0xfa),
    panel: Color32::from_rgb(0xea, 0xee, 0xf5),
    card: Color32::from_rgb(0xff, 0xff, 0xff),
    hover: Color32::from_rgb(0xe2, 0xe8, 0xf2),
    line: Color32::from_rgb(0xd5, 0xdd, 0xea),
    text: Color32::from_rgb(0x1b, 0x22, 0x30),
    muted: Color32::from_rgb(0x60, 0x6c, 0x80),
    accent: Color32::from_rgb(0x2f, 0x6f, 0xd0),
    accent_deep: Color32::from_rgb(0x24, 0x59, 0xa8),
    accent_soft: Color32::from_rgb(0xdc, 0xe7, 0xf8),
    folder: Color32::from_rgb(0x5b, 0x8f, 0xd9),
    danger: Color32::from_rgb(0xb9, 0x45, 0x3a),
};

const BLUE_DARK: Pal = Pal {
    bg: Color32::from_rgb(0x16, 0x1a, 0x22),
    panel: Color32::from_rgb(0x1d, 0x23, 0x2e),
    card: Color32::from_rgb(0x25, 0x2c, 0x39),
    hover: Color32::from_rgb(0x2e, 0x36, 0x46),
    line: Color32::from_rgb(0x34, 0x3d, 0x4f),
    text: Color32::from_rgb(0xe6, 0xeb, 0xf4),
    muted: Color32::from_rgb(0x9a, 0xa7, 0xbb),
    accent: Color32::from_rgb(0x6f, 0xa8, 0xff),
    accent_deep: Color32::from_rgb(0x2a, 0x5f, 0xa8),
    accent_soft: Color32::from_rgb(0x24, 0x34, 0x4f),
    folder: Color32::from_rgb(0x6f, 0xa0, 0xe8),
    danger: Color32::from_rgb(0xe0, 0x6c, 0x5f),
};

const UBUNTU_LIGHT: Pal = Pal {
    bg: Color32::from_rgb(0xf6, 0xf5, 0xf4),
    panel: Color32::from_rgb(0xeb, 0xeb, 0xeb),
    card: Color32::from_rgb(0xff, 0xff, 0xff),
    hover: Color32::from_rgb(0xe0, 0xe0, 0xe0),
    line: Color32::from_rgb(0xcd, 0xcd, 0xcd),
    text: Color32::from_rgb(0x1e, 0x1e, 0x1e),
    muted: Color32::from_rgb(0x5c, 0x5c, 0x5c),
    accent: Color32::from_rgb(0xe9, 0x54, 0x20),
    accent_deep: Color32::from_rgb(0xc3, 0x41, 0x13),
    accent_soft: Color32::from_rgb(0xfb, 0xe0, 0xd5),
    folder: Color32::from_rgb(0xe8, 0x70, 0x3a),
    danger: Color32::from_rgb(0xc0, 0x1c, 0x28),
};

const UBUNTU_DARK: Pal = Pal {
    bg: Color32::from_rgb(0x1e, 0x1e, 0x1e),
    panel: Color32::from_rgb(0x27, 0x27, 0x27),
    card: Color32::from_rgb(0x30, 0x30, 0x30),
    hover: Color32::from_rgb(0x39, 0x39, 0x39),
    line: Color32::from_rgb(0x45, 0x45, 0x45),
    text: Color32::from_rgb(0xf7, 0xf7, 0xf7),
    muted: Color32::from_rgb(0xb5, 0xb5, 0xb5),
    accent: Color32::from_rgb(0xf3, 0x73, 0x29),
    accent_deep: Color32::from_rgb(0xc3, 0x41, 0x13),
    accent_soft: Color32::from_rgb(0x4a, 0x2a, 0x1e),
    folder: Color32::from_rgb(0xf3, 0x73, 0x29),
    danger: Color32::from_rgb(0xe6, 0x6d, 0x6d),
};

const FOLDERFOX_LIGHT: Pal = Pal {
    bg: Color32::from_rgb(0xf7, 0xf5, 0xf2),
    panel: Color32::from_rgb(0xef, 0xec, 0xe7),
    card: Color32::from_rgb(0xff, 0xff, 0xff),
    hover: Color32::from_rgb(0xea, 0xe5, 0xde),
    line: Color32::from_rgb(0xd8, 0xd2, 0xc9),
    text: Color32::from_rgb(0x1d, 0x1a, 0x17),
    muted: Color32::from_rgb(0x5e, 0x58, 0x52),
    accent: Color32::from_rgb(0xad, 0x40, 0x1b),
    accent_deep: Color32::from_rgb(0x96, 0x38, 0x1a),
    accent_soft: Color32::from_rgb(0xf4, 0xdd, 0xd3),
    folder: Color32::from_rgb(0xe5, 0x71, 0x4a),
    danger: Color32::from_rgb(0xb8, 0x2e, 0x2e),
};

const FOLDERFOX_DARK: Pal = Pal {
    bg: Color32::from_rgb(0x12, 0x11, 0x10),
    panel: Color32::from_rgb(0x1c, 0x1a, 0x18),
    card: Color32::from_rgb(0x25, 0x22, 0x20),
    hover: Color32::from_rgb(0x23, 0x20, 0x1e),
    line: Color32::from_rgb(0x32, 0x2e, 0x2b),
    text: Color32::from_rgb(0xec, 0xea, 0xe6),
    muted: Color32::from_rgb(0xa3, 0x9e, 0x99),
    accent: Color32::from_rgb(0xe5, 0x71, 0x4a),
    accent_deep: Color32::from_rgb(0xa8, 0x41, 0x1c),
    accent_soft: Color32::from_rgb(0x38, 0x25, 0x1e),
    folder: Color32::from_rgb(0xe5, 0x71, 0x4a),
    danger: Color32::from_rgb(0xf0, 0x8b, 0x8b),
};

const MOSS_LIGHT: Pal = Pal {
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

const MOSS_DARK: Pal = Pal {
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

static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// Changes the palette and says whether it actually changed.
pub fn set_palette(palette: Palette) -> bool {
    let i = palette.index();
    ACTIVE.swap(i, Ordering::Relaxed) != i
}

pub fn palette() -> Palette {
    Palette::from_index(ACTIVE.load(Ordering::Relaxed))
}

pub fn pal(ctx: &egui::Context) -> Pal {
    pal_for(ctx.theme() == Theme::Dark)
}

/// The current palette in light or dark.
pub fn pal_for(dark: bool) -> Pal {
    palette().pal(dark)
}

/// The colour that marks a kind of file, in its icon and in the sidebar.
pub fn kind_color(kind: Kind) -> Color32 {
    match kind {
        Kind::Folder => palette().folder(),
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
    let (light, dark) = (pal_for(false), pal_for(true));
    ctx.set_visuals_of(Theme::Light, visuals(light, false));
    ctx.set_visuals_of(Theme::Dark, visuals(dark, true));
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
    ctx.set_visuals_of(Theme::Light, visuals(light, false));
    ctx.set_visuals_of(Theme::Dark, visuals(dark, true));
}
