//! "What's taking up space": a map of a folder or drive where each box is as big as what it
//! holds. Click a box to look inside it. Counted in the background, one drive at a time.
use crate::kinds::{self, Kind};
use crate::theme::{self, Pal};
use crate::time;
use eframe::egui::{self, pos2, vec2, Align, Align2, Button, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

/// Files smaller than this are added up as "small files" instead of remembered one by one.
const SMALL: u64 = 1_000_000;
/// The most boxes drawn at once; the rest are added up.
const BOXES: usize = 60;

#[derive(Debug, Default)]
struct Node {
    name: std::ffi::OsString,
    size: u64,
    is_dir: bool,
    /// Biggest first.
    kids: Vec<Node>,
    /// The files too small for a box of their own.
    small: u64,
}

pub enum Ask {
    /// Show this file or folder in the file list.
    Reveal(PathBuf),
    Trash(PathBuf),
}

pub struct SpaceMap {
    root: PathBuf,
    tree: Option<Node>,
    /// The folders opened so far, by their place in each one's `kids`.
    inside: Vec<usize>,
    rx: Option<Receiver<Node>>,
    seen: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl Drop for SpaceMap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl SpaceMap {
    pub fn start(root: PathBuf, ctx: &egui::Context) -> SpaceMap {
        let (tx, rx) = channel();
        let (seen, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let (r, s, st, ctx) = (root.clone(), seen.clone(), stop.clone(), ctx.clone());
        std::thread::spawn(move || {
            let tree = scan(&r, &s, &st);
            let _ = tx.send(tree);
            ctx.request_repaint();
        });
        SpaceMap { root, tree: None, inside: Vec::new(), rx: Some(rx), seen, stop }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ready(&self) -> bool {
        self.rx.is_none()
    }

    /// One folder back out; false at the top.
    pub fn up(&mut self) -> bool {
        self.inside.pop().is_some()
    }

    /// Takes something that went to the Trash off the map.
    pub fn forget(&mut self, gone: &Path) {
        let Ok(rel) = gone.strip_prefix(&self.root) else { return };
        let parts: Vec<_> = rel.iter().collect();
        if let Some(t) = &mut self.tree {
            if cut(t, &parts).is_some() {
                self.inside.clear();
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, p: &Pal, busy: bool) -> Option<Ask> {
        if let Some(t) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.tree = Some(t);
            self.rx = None;
        }
        let Some(tree) = &self.tree else {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label(RichText::new(format!("Measuring… {} so far", time::size(self.seen.load(Ordering::Relaxed)))).color(p.muted));
            });
            return None;
        };
        let mut ask = None;
        // The way here, each step a button.
        let mut trail = vec![(crate::app::place_name(&self.root), self.root.clone())];
        let mut here = tree;
        for &i in &self.inside {
            let Some(k) = here.kids.get(i) else { break };
            let path = trail[trail.len() - 1].1.join(&k.name);
            trail.push((k.name.to_string_lossy().into_owned(), path));
            here = k;
        }
        let path = trail[trail.len() - 1].1.clone();
        let mut back_to = None;
        ui.horizontal(|ui| {
            for (i, (name, _)) in trail.iter().enumerate() {
                if i > 0 {
                    ui.label(RichText::new("›").color(p.muted));
                }
                let last = i + 1 == trail.len();
                let text = RichText::new(name).size(15.0).color(if last { p.text } else { p.muted });
                if ui.add(Button::new(if last { text.strong() } else { text }).frame(false)).clicked() && !last {
                    back_to = Some(i);
                }
            }
            ui.label(RichText::new(time::size(here.size)).color(p.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Show in folder view").clicked() {
                    ask = Some(Ask::Reveal(path.clone()));
                }
                ui.label(RichText::new("Click a box to look inside · right-click for more").size(12.0).color(p.muted));
            });
        });
        ui.add_space(8.0);
        let area = ui.available_rect_before_wrap();
        let area = Rect::from_min_max(area.min, area.max - vec2(0.0, 10.0));
        if here.size == 0 || area.height() < 40.0 {
            ui.painter().text(area.center(), Align2::CENTER_CENTER, "Nothing in here takes up space", FontId::proportional(15.0), p.muted);
        }
        let mut shown: Vec<(Option<usize>, u64)> =
            here.kids.iter().enumerate().take(BOXES).filter(|(_, k)| k.size > 0).map(|(i, k)| (Some(i), k.size)).collect();
        let rest = here.small + here.kids.iter().skip(BOXES).map(|k| k.size).sum::<u64>();
        if rest > 0 {
            shown.push((None, rest));
            shown.sort_by_key(|s| std::cmp::Reverse(s.1));
        }
        let mut go = None;
        for ((what, size), r) in shown.iter().zip(squares(&shown.iter().map(|s| s.1).collect::<Vec<_>>(), area)) {
            let r = r.shrink(1.5);
            let node = what.map(|i| &here.kids[i]);
            let full = node.map(|n| path.join(&n.name));
            let kind = match (node, &full) {
                (Some(n), Some(f)) => kinds::of(f, n.is_dir),
                _ => Kind::Other,
            };
            let resp = ui.interact(r, ui.scope_id().with(("box", what)), Sense::click());
            let color = if kind == Kind::Folder { p.accent } else { theme::kind_color(kind) };
            let strength = if resp.hovered() { 0.42 } else { 0.24 };
            ui.painter().rect(
                r,
                CornerRadius::same(6),
                color.gamma_multiply(strength),
                Stroke::new(1.0, color.gamma_multiply(0.6)),
                egui::StrokeKind::Inside,
            );
            let name = node.map_or_else(|| "Small files".to_string(), |n| n.name.to_string_lossy().into_owned());
            if r.width() > 54.0 && r.height() > 22.0 {
                let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), FontId::proportional(12.5), p.text);
                job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 14.0);
                let g = ui.painter().layout_job(job);
                ui.painter().galley(r.min + vec2(7.0, 5.0), g, p.text);
                if r.height() > 40.0 {
                    ui.painter().text(r.min + vec2(7.0, 22.0), Align2::LEFT_TOP, time::size(*size), FontId::proportional(11.5), p.muted);
                }
            }
            let share = *size as f64 / here.size.max(1) as f64 * 100.0;
            let resp = resp.on_hover_text(format!("{name}\n{} · {share:.0}% of this folder", time::size(*size)));
            let (Some(i), Some(n), Some(full)) = (what, node, full) else { continue };
            if resp.clicked() {
                if n.is_dir {
                    go = Some(*i);
                } else {
                    ask = Some(Ask::Reveal(full.clone()));
                }
            }
            resp.context_menu(|ui| {
                if ui.button("Show in folder view").clicked() {
                    ask = Some(Ask::Reveal(full.clone()));
                    ui.close();
                }
                if ui.add_enabled(!busy && can_go(&full), Button::new("Move to Trash")).clicked() {
                    ask = Some(Ask::Trash(full.clone()));
                    ui.close();
                }
            });
        }
        if let Some(i) = back_to {
            self.inside.truncate(i);
        }
        self.inside.extend(go);
        ask
    }
}

/// Not the home folder, anything above it, or one of its own folders: those are never clutter.
fn can_go(path: &Path) -> bool {
    let home = crate::places::home();
    path.starts_with(&home) && path != home && !crate::places::Std::ALL.iter().any(|s| s.path().starts_with(path))
}

/// Removes the thing at `parts` from the tree and its size from every folder above it.
fn cut(at: &mut Node, parts: &[&std::ffi::OsStr]) -> Option<u64> {
    let (first, rest) = parts.split_first()?;
    let i = at.kids.iter().position(|k| k.name == **first)?;
    let size = if rest.is_empty() { at.kids.remove(i).size } else { cut(&mut at.kids[i], rest)? };
    at.size = at.size.saturating_sub(size);
    at.kids.sort_by_key(|k| std::cmp::Reverse(k.size));
    Some(size)
}

/// Measures everything under `root` on the same drive. Links aren't followed, and a file with
/// several names (hard links) counts once.
fn scan(root: &Path, seen: &AtomicU64, stop: &AtomicBool) -> Node {
    let mut linked = std::collections::HashSet::new();
    let drive = std::fs::metadata(root).ok().and_then(|m| device(&m));
    let mut top = Node { name: root.as_os_str().to_owned(), is_dir: true, ..Default::default() };
    fill(&mut top, root, drive, &mut linked, seen, stop, 0);
    top
}

fn fill(
    node: &mut Node,
    dir: &Path,
    drive: Option<u64>,
    linked: &mut std::collections::HashSet<(u64, u64)>,
    seen: &AtomicU64,
    stop: &AtomicBool,
    depth: usize,
) {
    // Deeper than any real folder goes: don't run out of stack on a strange one.
    if depth > 200 {
        return;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            if device(&m) != drive {
                continue; // another drive, or /proc and the like
            }
            let mut kid = Node { name: e.file_name(), is_dir: true, ..Default::default() };
            fill(&mut kid, &e.path(), drive, linked, seen, stop, depth + 1);
            node.size += kid.size;
            // Thousands of tiny folders would only fill memory: nobody can see their boxes.
            if kid.size >= SMALL {
                node.kids.push(kid);
            } else {
                node.small += kid.size;
            }
        } else {
            let size = on_disk(&m, linked);
            seen.fetch_add(size, Ordering::Relaxed);
            node.size += size;
            if size >= SMALL {
                node.kids.push(Node { name: e.file_name(), size, ..Default::default() });
            } else {
                node.small += size;
            }
        }
    }
    node.kids.sort_by_key(|k| std::cmp::Reverse(k.size));
    node.kids.shrink_to_fit();
}

#[cfg(unix)]
fn device(m: &std::fs::Metadata) -> Option<u64> {
    Some(std::os::unix::fs::MetadataExt::dev(m))
}

#[cfg(not(unix))]
fn device(_m: &std::fs::Metadata) -> Option<u64> {
    None
}

/// The space a file really takes: a half-empty disk image is smaller than it says.
fn on_disk(m: &std::fs::Metadata, linked: &mut std::collections::HashSet<(u64, u64)>) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() > 1 && !linked.insert((m.dev(), m.ino())) {
            return 0;
        }
        m.blocks() * 512
    }
    #[cfg(not(unix))]
    {
        let _ = linked;
        m.len()
    }
}

/// Lays `sizes` (biggest first) out in `area`, each box as large as its share and as square as it
/// can be (the "squarified treemap" of Bruls, Huizing and van Wijk).
fn squares(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let total: f64 = sizes.iter().map(|&s| s as f64).sum();
    let mut out = Vec::with_capacity(sizes.len());
    if total <= 0.0 || area.width() <= 0.0 || area.height() <= 0.0 {
        return vec![Rect::from_min_size(area.min, egui::Vec2::ZERO); sizes.len()];
    }
    let scale = area.width() as f64 * area.height() as f64 / total;
    let parts: Vec<f64> = sizes.iter().map(|&s| s as f64 * scale).collect();
    let mut left = area;
    let mut i = 0;
    while i < parts.len() {
        let side = left.width().min(left.height()).max(0.001) as f64;
        // The longest-to-shortest side of the worst box if parts i..j share one row.
        let worst = |j: usize| {
            let sum: f64 = parts[i..j].iter().sum();
            let thick = sum / side;
            parts[i..j].iter().map(|a| (a / thick / thick).max(thick * thick / a.max(1e-9))).fold(0.0, f64::max)
        };
        let mut j = i + 1;
        while j < parts.len() && worst(j + 1) <= worst(j) {
            j += 1;
        }
        let thick = (parts[i..j].iter().sum::<f64>() / side) as f32;
        let wide = left.width() >= left.height();
        let mut at = left.min;
        for a in &parts[i..j] {
            let long = (a / thick.max(1e-6) as f64) as f32;
            let size = if wide { vec2(thick, long) } else { vec2(long, thick) };
            out.push(Rect::from_min_size(at, size));
            if wide {
                at.y += long;
            } else {
                at.x += long;
            }
        }
        left.min = if wide { pos2(left.min.x + thick, left.min.y) } else { pos2(left.min.x, left.min.y + thick) };
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_fill_the_area_and_keep_their_shares() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 400.0));
        let sizes = [6_000u64, 6_000, 4_000, 3_000, 2_000, 2_000, 1_000];
        let boxes = squares(&sizes, area);
        let total: u64 = sizes.iter().sum();
        for (s, r) in sizes.iter().zip(&boxes) {
            let want = *s as f32 / total as f32 * area.area();
            assert!((r.area() - want).abs() < want * 0.01, "{s}: {} for {want}", r.area());
            assert!(area.expand(0.1).contains_rect(*r));
            assert!(r.width() / r.height() < 5.0 && r.height() / r.width() < 5.0, "too thin: {r:?}");
        }
        for (i, a) in boxes.iter().enumerate() {
            assert!(boxes[i + 1..].iter().all(|b| a.shrink(0.1).intersect(b.shrink(0.1)).is_negative()), "boxes overlap");
        }
        assert!(squares(&[], area).is_empty());
        assert_eq!(squares(&[0, 0], area).len(), 2);
    }

    #[test]
    fn measures_and_forgets() {
        let d = crate::fsops::tests::scratch("map");
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/b/big"), vec![1; 3_000_000]).unwrap();
        std::fs::write(d.join("tiny"), "x").unwrap();
        #[cfg(unix)]
        std::fs::hard_link(d.join("a/b/big"), d.join("same")).unwrap();
        let tree = scan(&d, &Default::default(), &Default::default());
        assert!((3_000_000..3_200_000).contains(&tree.size), "the hard link counts once: {}", tree.size);
        let mut tree = tree;
        if tree.kids[0].name == "a" {
            assert!(cut(&mut tree, &["a".as_ref(), "b".as_ref()]).is_some());
            assert!(tree.size < 100_000);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
