//! The mouse pointer: the desktop's own pointer theme, and one rule for which pointer shows where.
//!
//! The rule, set once at the end of each frame so that no button can be forgotten:
//! a hand over anything that does something when clicked; the arrow over files (as in every file
//! manager), empty space and things switched off. Text boxes, grabbing and resizing choose their
//! own pointer, and that choice stays.
use eframe::egui::{self, CursorIcon, Id, Rect, Response, Vec2};

/// GNOME doesn't tell apps which pointer theme it uses, and without one they show another theme's:
/// the pointer changed its look on entering the window. So ask. Call this first in `main`, while
/// there is only one thread.
pub fn follow_desktop() {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
        if !set("WAYLAND_DISPLAY") || set("XCURSOR_THEME") {
            return;
        }
        let asked = std::process::Command::new("gsettings")
            .args(["list-recursively", "org.gnome.desktop.interface"])
            .stderr(std::process::Stdio::null())
            .output();
        let Ok(out) = asked else { return };
        let (theme, size) = read(&String::from_utf8_lossy(&out.stdout));
        if let Some(t) = theme {
            std::env::set_var("XCURSOR_THEME", t);
        }
        if let Some(s) = size.filter(|_| !set("XCURSOR_SIZE")) {
            std::env::set_var("XCURSOR_SIZE", s.to_string());
        }
    }
}

/// The theme's name and size in `gsettings list-recursively`'s answer.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn read(text: &str) -> (Option<String>, Option<u32>) {
    let value = |key: &str| {
        let mut lines = text.lines().filter_map(|l| l.split_once(' ')?.1.split_once(' '));
        lines.find(|(k, _)| *k == key).map(|(_, v)| v.trim())
    };
    let theme = value("cursor-theme").map(|v| v.trim_matches('\'')).filter(|v| !v.is_empty() && !v.contains(['/', '\\']));
    let size = value("cursor-size").and_then(|v| v.parse().ok()).filter(|s| (8..=512).contains(s));
    (theme.map(String::from), size)
}

fn arrow_id() -> Id {
    Id::unique("cursor-arrow")
}

/// Keeps the arrow over this one although it can be clicked: files, and space around things.
pub fn arrow(resp: &Response) {
    if resp.hovered() {
        resp.ctx.data_mut(|d| d.insert_temp(arrow_id(), Some(resp.id)));
    }
}

/// Call once at the end of every frame.
pub fn settle(ctx: &egui::Context) {
    let arrow = ctx.data_mut(|d| d.remove_temp::<Option<Id>>(arrow_id())).flatten();
    // Something else has chosen already, or files are being dragged (egui shows the closed hand).
    if ctx.output(|o| o.cursor_icon) != CursorIcon::Default || egui::DragAndDrop::has_any_payload(ctx) {
        return;
    }
    let hovered: Vec<Id> = ctx.interaction_snapshot(|s| s.hovered.iter().copied().collect());
    let window = ctx.content_rect().size();
    let hand = hovered.into_iter().filter(|id| Some(*id) != arrow).filter_map(|id| ctx.read_response(id)).any(|r| {
        // A dialog's own surface takes clicks, so that they don't reach what's under it.
        let surface = r.layer_id.id.with("move") == r.id;
        let slider = r.sense.senses_drag() && r.rect.height() <= 40.0;
        r.enabled() && (r.sense.senses_click() || slider) && !surface && is_thing(r.rect, r.sense.senses_drag(), window)
    });
    if hand {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
}

/// A button-like thing, rather than a scroll bar or a whole area that takes clicks.
fn is_thing(r: Rect, drags: bool, window: Vec2) -> bool {
    let (long, short) = (r.width().max(r.height()), r.width().min(r.height()));
    let scroll_bar = drags && short <= 14.0 && long > 3.0 * short;
    !scroll_bar && r.area() < window.x * window.y * 0.3
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2, Event, RawInput, Sense};

    #[test]
    fn reads_what_gnome_says() {
        let text = "org.gnome.desktop.interface cursor-blink true\norg.gnome.desktop.interface cursor-size 32\norg.gnome.desktop.interface cursor-theme 'McMojave-cursors'\n";
        assert_eq!(read(text), (Some("McMojave-cursors".into()), Some(32)));
        assert_eq!(read("org.gnome.desktop.interface cursor-theme ''\n"), (None, None));
        assert_eq!(read("rubbish"), (None, None));
    }

    /// The pointer shown with the mouse at `at`, for a small window of everything the app uses.
    fn pointer_at(at: egui::Pos2) -> CursorIcon {
        let ctx = egui::Context::default();
        let mut icon = CursorIcon::Default;
        for _ in 0..3 {
            let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
            let input = RawInput { screen_rect: Some(screen), events: vec![Event::PointerMoved(at)], ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let spot = |x: f32| Rect::from_min_size(pos2(x, 20.0), vec2(80.0, 30.0));
                let _ = ui.interact(screen, Id::unique("background"), Sense::click_and_drag());
                let _ = ui.put(spot(0.0), egui::Button::new("Go"));
                let _ = ui.interact(spot(100.0), Id::unique("own"), Sense::click());
                arrow(&ui.interact(spot(200.0), Id::unique("file"), Sense::click_and_drag()));
                ui.add_enabled_ui(false, |ui| ui.put(spot(300.0), egui::Button::new("Off")));
                let mut text = String::new();
                let _ = ui.put(spot(400.0), egui::TextEdit::singleline(&mut text));
                let mut n = 0.5;
                let _ = ui.put(spot(500.0), egui::Slider::new(&mut n, 0.0..=1.0).show_value(false));
                let bar = Rect::from_min_size(pos2(790.0, 0.0), vec2(8.0, 300.0));
                let _ = ui.interact(bar, Id::unique("bar"), Sense::click_and_drag());
                egui::Window::new("w").fixed_pos(pos2(100.0, 300.0)).title_bar(false).show(ui.ctx(), |ui| {
                    ui.set_min_size(vec2(200.0, 100.0));
                });
                settle(ui.ctx());
            });
            out.textures_delta.clear();
            icon = out.platform_output.cursor_icon;
        }
        icon
    }

    #[test]
    fn every_spot_has_the_right_pointer() {
        let row = |x: f32| pointer_at(pos2(x + 20.0, 35.0));
        assert_eq!(row(0.0), CursorIcon::PointingHand, "a button");
        assert_eq!(row(100.0), CursorIcon::PointingHand, "something clickable of our own");
        assert_eq!(row(200.0), CursorIcon::Default, "a file");
        assert_eq!(row(300.0), CursorIcon::Default, "a button that's off");
        assert_eq!(row(400.0), CursorIcon::Text, "a text box");
        assert_eq!(row(500.0), CursorIcon::PointingHand, "a slider");
        assert_eq!(pointer_at(pos2(794.0, 100.0)), CursorIcon::Default, "a scroll bar");
        assert_eq!(pointer_at(pos2(150.0, 350.0)), CursorIcon::Default, "a dialog's empty space");
        assert_eq!(pointer_at(pos2(400.0, 500.0)), CursorIcon::Default, "empty space");
    }
}
