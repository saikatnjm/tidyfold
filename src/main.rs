//! Tidyfold: a small, native file manager with a Clean screen, drawn with egui (no WebView).
//! Browse folders and categories, free up space, and never delete anything for good.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod ahead;
mod alike;
mod app;
mod apps;
mod archive;
mod clean;
mod cursor;
mod defaults;
mod edits;
mod films;
mod fonts;
mod formats;
mod fsops;
mod hood;
mod icons;
mod index;
mod info;
mod junk;
mod kinds;
mod library;
mod live;
mod mcp;
mod mpv;
mod photos;
mod places;
mod player;
mod posters;
mod preview;
mod ratings;
mod raw;
mod safe_ui;
mod search;
mod server;
mod settings;
mod shelf;
mod spacemap;
mod subs;
mod system_thumbs;
mod theme;
mod thumbs;
mod time;
mod trash;
mod update;
mod vault;
mod viewer;
mod watch;
mod widgets;

use eframe::egui;

pub const APP_NAME: &str = "Tidyfold";
/// The program's own name, and its settings file: the other program here, Tidyfold Movies (see
/// `movies.rs`), shares the code and has its own.
pub const PROGRAM: &str = "tidyfold";
pub const SETTINGS_FILE: &str = "settings.conf";

const SIGNATURE: &str = r#"
  ___      _ _         _
 / __| __ _(_) |____ _| |_
 \__ \/ _` | | / / _` |  _|
 |___/\__,_|_|_\_\__,_|\__|

        .-"""-.
       /  o o  \      Tidyfold - your files, tidy and findable.
       \   ^   /      (the sloth found 4 copies of the same meme. it kept all of them. for safety.)
        '-...-'
       /|     |\
  Built by Saikat · https://saikatroy.netlify.app/ · https://buymeacoffee.com/njmsaikat · https://github.com/saikatnjm
"#;

/// The window and taskbar icon: the same picture as the app menu's, built into the program.
fn icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../packaging/icons/tidyfold.png")).map(|i| i.into_rgba8());
    match img {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

fn main() -> eframe::Result {
    let _ = hood::START.set(std::time::Instant::now());
    hood::hold_less_memory();
    if std::env::args().any(|a| a == "--version") {
        println!("tidyfold {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // Its output belongs to the AI app: nothing but answers may be printed.
    if std::env::args().nth(1).is_some_and(|a| a == "--mcp") {
        mcp::serve();
        return Ok(());
    }
    println!("{SIGNATURE}");
    cursor::follow_desktop();
    let size = settings::Settings::load().window.map_or([1180.0, 760.0], |(w, h)| [w as f32, h as f32]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(size)
            .with_min_inner_size([720.0, 460.0])
            .with_title(APP_NAME)
            .with_app_id("tidyfold")
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            fonts::install(&cc.egui_ctx);
            time::warm_up();
            Ok(Box::new(app::App::new(cc)))
        }),
    )
}
