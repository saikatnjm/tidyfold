//! Which app the whole computer uses for videos, folders and so on, and choosing another one.
//! Linux keeps this in `mimeapps.list`, changed through `xdg-mime`. Windows and macOS let no app
//! change it, so there this opens the system's own page, or says where it is.
use crate::theme::Pal;
use crate::widgets::{card, row};
use eframe::egui::{self, Button};
use std::sync::mpsc::{channel, Receiver};

/// A kind of file: its name, what the row says, and its types. The first type stands for all.
struct Sort {
    name: &'static str,
    hint: &'static str,
    types: &'static [&'static str],
    /// Our own program for it, offered even when its menu entry doesn't name the type.
    own: &'static str,
}

const VIDEOS: Sort = Sort {
    name: "Videos",
    hint: "The player a video opens in",
    types: &[
        "video/mp4",
        "video/x-matroska",
        "video/webm",
        "video/x-msvideo",
        "video/quicktime",
        "video/mpeg",
        "video/mp2t",
        "video/3gpp",
        "video/ogg",
        "video/x-flv",
        "video/x-ms-wmv",
    ],
    own: "tidyfold-movies.desktop",
};
const FOLDERS: Sort =
    Sort { name: "Folders", hint: "The file manager a folder opens in", types: &["inode/directory"], own: "tidyfold.desktop" };
const REST: [Sort; 4] = [
    Sort {
        name: "Pictures",
        hint: "Photos and drawings",
        types: &["image/jpeg", "image/png", "image/webp", "image/gif", "image/bmp", "image/tiff", "image/avif", "image/heif"],
        own: "",
    },
    Sort {
        name: "Music",
        hint: "Songs and recordings",
        types: &["audio/mpeg", "audio/flac", "audio/ogg", "audio/mp4", "audio/x-wav", "audio/x-vorbis+ogg", "audio/x-opus+ogg"],
        own: "",
    },
    Sort { name: "PDF", hint: "Documents to read", types: &["application/pdf"], own: "" },
    Sort { name: "Text", hint: "Plain text files", types: &["text/plain", "text/markdown"], own: "" },
];

/// What was found for one kind: the apps, as (entry, name), and the one in use.
struct Found {
    apps: Vec<(String, String)>,
    now: String,
}

#[derive(Default)]
pub struct Defaults {
    rx: Option<Receiver<Vec<Found>>>,
    found: Vec<Found>,
    asked: bool,
    error: String,
}

fn kinds(all: bool) -> impl Iterator<Item = &'static Sort> {
    [&VIDEOS, &FOLDERS].into_iter().chain(REST.iter().filter(move |_| all))
}

/// The person's own choice in `mimeapps.list`, if they made one.
fn chosen(list: &str, of: &str) -> Option<String> {
    let mut inside = false;
    for line in list.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Default Applications]";
        } else if let (true, Some((k, v))) = (inside, line.split_once('=')) {
            if k.trim() == of {
                return v.split(';').map(str::trim).find(|e| !e.is_empty()).map(str::to_string);
            }
        }
    }
    None
}

fn in_use(of: &str) -> String {
    // First the list itself: `xdg-mime` passes over an app whose menu entry doesn't name the type,
    // though the desktop does open it.
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map(std::path::PathBuf::from);
    let list = config.unwrap_or_else(|| crate::places::home().join(".config")).join("mimeapps.list");
    if let Some(e) = std::fs::read_to_string(list).ok().and_then(|t| chosen(&t, of)) {
        return e;
    }
    let out = std::process::Command::new("xdg-mime").args(["query", "default", of]).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// The apps that open each kind (blocking).
fn look(all: bool) -> Vec<Found> {
    let apps = crate::apps::list();
    let entry = |a: &crate::apps::AppInfo| a.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    kinds(all)
        .map(|k| {
            let fits = |a: &&crate::apps::AppInfo| entry(a) == k.own || a.mimes.iter().any(|m| m == k.types[0]);
            let mut v: Vec<(String, String)> = apps.iter().filter(fits).map(|a| (entry(a), a.name.clone())).collect();
            v.sort_by_key(|a| a.1.to_lowercase());
            Found { apps: v, now: in_use(k.types[0]) }
        })
        .collect()
}

/// Makes `entry` the app for a kind, and says if the system took it.
fn choose(kind: &Sort, entry: &str) -> bool {
    let done = std::process::Command::new("xdg-mime").arg("default").arg(entry).args(kind.types).status();
    done.is_ok_and(|s| s.success()) && in_use(kind.types[0]) == entry
}

impl Defaults {
    /// Looks again the next time it's shown: apps come and go while Settings is closed.
    pub fn forget(&mut self) {
        *self = Defaults::default();
    }

    /// The rows for Settings; `all`: more than videos and folders.
    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Pal, all: bool) {
        if cfg!(windows) {
            card(ui, p, |ui| {
                row(ui, p, true, "Default apps", "Windows lets only you change these, on its own page", |ui| {
                    if ui.button("Open Windows Settings").clicked() {
                        crate::widgets::open_path(std::path::Path::new("ms-settings:defaultapps"));
                    }
                });
            });
            return;
        }
        if cfg!(target_os = "macos") {
            card(ui, p, |ui| {
                row(ui, p, true, "In Finder: click a file, then File, Get Info", "Choose under “Open with”, then “Change All…”", |_| {});
            });
            return;
        }
        if !std::mem::replace(&mut self.asked, true) {
            let (tx, rx) = channel();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(look(all));
                ctx.request_repaint();
            });
            self.rx = Some(rx);
        }
        if let Some(f) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            (self.found, self.rx) = (f, None);
        }
        card(ui, p, |ui| {
            for (n, k) in kinds(all).enumerate() {
                row(ui, p, n == 0, k.name, k.hint, |ui| {
                    let Some(f) = self.found.get_mut(n) else {
                        ui.add(egui::Spinner::new().size(16.0));
                        return;
                    };
                    let name = f.apps.iter().find(|a| a.0 == f.now).map_or("Not chosen", |a| a.1.as_str());
                    let mut to = None;
                    ui.menu_button(format!("{name}  ▾"), |ui| {
                        if f.apps.is_empty() {
                            ui.label("No app for these is installed");
                        }
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            for (id, name) in &f.apps {
                                if ui.add(Button::selectable(*id == f.now, name)).clicked() {
                                    to = Some(id.clone());
                                    ui.close();
                                }
                            }
                        });
                    });
                    if let Some(id) = to {
                        self.error.clear();
                        if choose(k, &id) {
                            f.now = id;
                        } else {
                            self.error = format!("The system didn't take the change for {}.", k.name.to_lowercase());
                        }
                    }
                });
            }
        });
        ui.add_space(8.0);
        let (words, color) =
            if self.error.is_empty() { ("For the whole computer, not only here.", p.muted) } else { (self.error.as_str(), p.danger) };
        ui.label(egui::RichText::new(words).size(12.0).color(color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_chosen_app() {
        let list = "[Added Associations]\nvideo/mp4=a.desktop;\n\n[Default Applications]\nvideo/mp4 = b.desktop;c.desktop;\ntext/plain=\n";
        assert_eq!(chosen(list, "video/mp4").as_deref(), Some("b.desktop"));
        assert_eq!((chosen(list, "text/plain"), chosen(list, "video/webm")), (None, None));
    }
}
