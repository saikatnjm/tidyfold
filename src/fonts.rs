//! Letters the bundled font lacks (Bangla, Hindi, Chinese, Arabic, Thai, symbols…) would show as
//! empty boxes in file names. When egui meets one, it asks here, and the system's own font for
//! that script is borrowed: only when a name needs it, so the window stays small otherwise.
//!
//! - Linux and BSD: fontconfig (`fc-match`) names the best installed font for the character.
//! - Windows and macOS: the font each system ships for that script.
use eframe::egui::epaint::text::{FallbackRequest, FontData, FontInsert};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// Installs the provider. Call once at start.
pub fn install(ctx: &eframe::egui::Context) {
    ctx.add_font_provider(std::sync::Arc::new(Borrowed::default()));
}

#[derive(Default)]
struct Borrowed {
    /// Fonts already handed to egui, per family (each family keeps its own fallback list, so
    /// the text preview's monospace needs the Bangla font too).
    given: Mutex<HashSet<(String, PathBuf, u32)>>,
}

impl eframe::egui::epaint::text::FontProvider for Borrowed {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let c = request.cluster.chars().next()?;
        let family = format!("{:?}", request.family);
        for (path, index) in candidates(c) {
            let key = (family.clone(), path.clone(), index);
            if self.given.lock().unwrap_or_else(|e| e.into_inner()).contains(&key) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            // egui asks once per letter: offer only a font that has it, so the next candidate
            // gets its turn instead of the letter staying a box.
            if !has_char(&bytes, index, c) {
                continue;
            }
            self.given.lock().unwrap_or_else(|e| e.into_inner()).insert(key);
            let mut data = FontData::from_owned(bytes);
            data.index = index;
            return Some(FontInsert { name: format!("system:{}#{index}", path.display()), data, families: Vec::new() });
        }
        None
    }
}

fn has_char(bytes: &[u8], index: u32, c: char) -> bool {
    use skrifa::MetadataProvider;
    skrifa::FontRef::from_index(bytes, index).is_ok_and(|f| f.charmap().map(c).is_some())
}

/// Font files that may have `c`, best first, with the face index inside the file.
fn candidates(c: char) -> Vec<(PathBuf, u32)> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // `fc-match` always answers with something; a font that lacks the letter is skipped
        // later, as egui asks again and it has been given already.
        let out = std::process::Command::new("fc-match")
            .args(["-f", "%{file}|%{index}", &format!(":charset={:x}", c as u32)])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .unwrap_or_default();
        let mut found = Vec::new();
        if let Some((file, index)) = out.trim().split_once('|') {
            if !file.is_empty() {
                found.push((PathBuf::from(file), index.parse().unwrap_or(0)));
            }
        }
        found
    }
    #[cfg(windows)]
    {
        let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
        by_script(c, WINDOWS).iter().map(|f| (dir.join(f), 0)).collect()
    }
    #[cfg(target_os = "macos")]
    {
        by_script(c, MAC).iter().map(|f| (PathBuf::from(f), 0)).collect()
    }
}

/// Which script a character belongs to, coarsely, for picking a font by name.
#[derive(Clone, Copy, PartialEq, Debug)]
#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
enum Script {
    Indic,
    Cjk,
    Hangul,
    Arabic,
    Thai,
    Other,
}

#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
fn script(c: char) -> Script {
    match c as u32 {
        0x0900..=0x0DFF => Script::Indic, // Devanagari, Bangla, Gurmukhi, Gujarati, Tamil…
        0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => Script::Arabic,
        0x0E00..=0x0E7F => Script::Thai,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF => Script::Hangul,
        0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FFFF => Script::Cjk,
        _ => Script::Other,
    }
}

#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
fn by_script(c: char, table: &[(Script, &'static [&'static str])]) -> &'static [&'static str] {
    let s = script(c);
    table.iter().find(|(k, _)| *k == s).or_else(|| table.iter().find(|(k, _)| *k == Script::Other)).map_or(&[], |(_, f)| f)
}

#[cfg(windows)]
const WINDOWS: &[(Script, &[&str])] = &[
    (Script::Indic, &["Nirmala.ttf", "Nirmala.ttc", "Vrinda.ttf", "Mangal.ttf"]),
    (Script::Cjk, &["msyh.ttc", "msgothic.ttc", "simsun.ttc"]),
    (Script::Hangul, &["malgun.ttf"]),
    (Script::Arabic, &["segoeui.ttf"]),
    (Script::Thai, &["LeelawUI.ttf", "leelawui.ttf", "tahoma.ttf"]),
    (Script::Other, &["seguisym.ttf", "segoeui.ttf", "seguiemj.ttf", "Nirmala.ttf", "msyh.ttc"]),
];

#[cfg(target_os = "macos")]
const MAC: &[(Script, &[&str])] = &[
    (
        Script::Indic,
        &[
            "/System/Library/Fonts/KohinoorBangla.ttc",
            "/System/Library/Fonts/Kohinoor.ttc",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ],
    ),
    (
        Script::Cjk,
        &[
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ],
    ),
    (Script::Hangul, &["/System/Library/Fonts/AppleSDGothicNeo.ttc", "/System/Library/Fonts/Supplemental/AppleGothic.ttf"]),
    (Script::Arabic, &["/System/Library/Fonts/GeezaPro.ttc", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf"]),
    (Script::Thai, &["/System/Library/Fonts/Thonburi.ttc", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf"]),
    (Script::Other, &["/System/Library/Fonts/Apple Symbols.ttf", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts() {
        assert_eq!(script('ব'), Script::Indic);
        assert_eq!(script('中'), Script::Cjk);
        assert_eq!(script('한'), Script::Hangul);
        assert_eq!(script('ع'), Script::Arabic);
        assert_eq!(script('→'), Script::Other);
    }
}
