//! Posters for the film library: the picture that lies beside a film on its server, made small
//! and kept on disk. Only what's on screen is fetched, the newest request first.
use crate::kinds::{self, Kind};
use crate::server::{self, Item, Server};
use eframe::egui::{self, ColorImage, TextureHandle};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

/// Sharp at card size on most screens, about 350 KB each while shown.
const WIDTH: u32 = 240;
const HEIGHT: u32 = 360;
/// In memory: a few screens full.
const KEEP: usize = 90;
/// On disk, at about 15 KB each.
const KEEP_FILES: usize = 4000;
const WORKERS: usize = 3;

type Job = (Server, String);

#[derive(Default)]
struct Queue {
    jobs: Mutex<Option<Vec<Job>>>,
    ready: Condvar,
}

pub struct Posters {
    dir: PathBuf,
    /// By the film's folder; None: it has no picture. With the frame it was last drawn in.
    ready: HashMap<String, (Option<TextureHandle>, u64)>,
    pending: HashSet<String>,
    queue: Arc<Queue>,
    tx: Sender<(String, Option<ColorImage>)>,
    rx: Receiver<(String, Option<ColorImage>)>,
    started: bool,
    /// Turned off in Settings: nothing is fetched or shown.
    pub off: bool,
}

impl Posters {
    pub fn new(dir: PathBuf) -> Posters {
        let (tx, rx) = channel();
        let queue = Arc::new(Queue { jobs: Mutex::new(Some(Vec::new())), ..Default::default() });
        Posters { dir, ready: HashMap::new(), pending: HashSet::new(), queue, tx, rx, started: false, off: false }
    }

    /// Once a frame, before drawing: takes in what has come, and forgets requests from the last
    /// frame that nobody started on, so scrolling past a thousand films asks for few.
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(jobs) = self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            for (_, url) in jobs.drain(..) {
                self.pending.remove(&url);
            }
        }
        let now = ctx.cumulative_frame_nr();
        while let Ok((url, img)) = self.rx.try_recv() {
            self.pending.remove(&url);
            let tex = img.map(|i| ctx.load_texture("film-poster", i, egui::TextureOptions::LINEAR));
            self.ready.insert(url, (tex, now));
        }
        let shown = self.ready.values().filter(|(t, _)| t.is_some()).count();
        if shown > KEEP {
            let mut ages: Vec<u64> = self.ready.values().filter(|(t, _)| t.is_some()).map(|(_, at)| *at).collect();
            ages.sort_unstable();
            let oldest = ages[shown - KEEP];
            // What was on screen a moment ago stays, however many there are.
            self.ready.retain(|_, (t, at)| t.is_none() || *at >= oldest || *at + 2 >= now);
        }
    }

    /// The picture in the folder at `url`, or None while it's on its way or if there is none.
    pub fn get(&mut self, ctx: &egui::Context, server: &Server, url: &str) -> Option<&TextureHandle> {
        if self.off {
            return None;
        }
        if !self.ready.contains_key(url) {
            if self.pending.insert(url.to_string()) {
                self.start(ctx);
                if let Some(jobs) = self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    jobs.push((server.clone(), url.to_string()));
                }
                self.queue.ready.notify_one();
            }
            return None;
        }
        let (tex, at) = self.ready.get_mut(url)?;
        *at = ctx.cumulative_frame_nr();
        tex.as_ref()
    }

    /// Nothing is on its way (for screenshots).
    pub fn settled(&self) -> bool {
        self.pending.is_empty()
    }

    fn start(&mut self, ctx: &egui::Context) {
        if std::mem::replace(&mut self.started, true) {
            return;
        }
        for n in 0..WORKERS {
            let (queue, tx, ctx, dir) = (self.queue.clone(), self.tx.clone(), ctx.clone(), self.dir.clone());
            std::thread::spawn(move || {
                if n == 0 {
                    prune(&dir);
                }
                loop {
                    let mut jobs = queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    let (server, url) = loop {
                        match jobs.as_mut().map(Vec::pop) {
                            None => return,
                            Some(Some(j)) => break j,
                            Some(None) => jobs = queue.ready.wait(jobs).unwrap_or_else(|e| e.into_inner()),
                        }
                    };
                    drop(jobs);
                    let img = load(&dir, &server, &url);
                    if tx.send((url, img)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
    }
}

impl Drop for Posters {
    fn drop(&mut self) {
        *self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.queue.ready.notify_all();
    }
}

fn color(img: &image::RgbImage) -> ColorImage {
    ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw())
}

fn load(dir: &Path, server: &Server, url: &str) -> Option<ColorImage> {
    let file = dir.join(format!("{:016x}.jpg", crate::films::fnv(url)));
    if let Ok(img) = std::fs::read(&file).map_err(|_| ()).and_then(|b| image::load_from_memory(&b).map_err(|_| ())) {
        return Some(color(&img.to_rgb8()));
    }
    let bytes = server::get(server, &pick(&server::list(server, url).ok()?)?, 12)?;
    let mut read = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(200 * 1024 * 1024);
    read.limits(limits);
    let img = read.decode().ok()?.thumbnail(WIDTH, HEIGHT).to_rgb8();
    let mut out = Vec::new();
    let done = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82).encode_image(&img);
    if done.is_ok() {
        let _ = std::fs::create_dir_all(dir);
        let tmp = file.with_extension(format!("{:?}.tmp", std::thread::current().id()));
        let _ = std::fs::write(&tmp, out).and_then(|()| std::fs::rename(&tmp, &file));
    }
    Some(color(&img))
}

/// The smallest picture that is still a picture: servers keep a poster and a big background.
fn pick(items: &[Item]) -> Option<String> {
    let all =
        items.iter().filter(|i| !i.dir && kinds::of(Path::new(&i.name), false) == Kind::Image && i.size.is_none_or(|s| s < 8_000_000));
    all.min_by_key(|i| (i.size.is_some_and(|s| s < 6000), i.size.unwrap_or(u64::MAX))).map(|i| i.url.clone())
}

/// Keeps the newest files only.
fn prune(dir: &Path) {
    let Ok(all) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = all.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    files.retain(|(_, p)| p.extension().is_some_and(|e| e == "jpg" || e == "tmp"));
    if files.len() > KEEP_FILES {
        files.sort_unstable();
        for (_, f) in &files[..files.len() - KEEP_FILES * 3 / 4] {
            let _ = std::fs::remove_file(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_poster() {
        let i = |name: &str, size| Item { name: name.into(), url: name.into(), dir: false, size, added: 0 };
        assert_eq!(
            pick(&[i("big.jpg", Some(400_000)), i("a.jpg", Some(50_000)), i("dot.png", Some(90)), i("f.mkv", Some(9))]).as_deref(),
            Some("a.jpg")
        );
        assert_eq!(pick(&[i("f.mkv", Some(9))]), None);
    }
}
