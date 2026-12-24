//! Photos that look alike: the same shot saved twice, resized, or taken in a burst. From
//! Photoloft's finder. Only reads files; what to remove is always the person's choice.
use crate::index::{self, FileRec};
use crate::{formats, thumbs};
use image::imageops::{self, FilterType};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

/// How many of the 64 bits of two look-alikes' fingerprints may differ.
const MAX_DISTANCE: u32 = 6;
/// Pictures flatter than this (blank pages, plain colours) can't be compared.
const MIN_CONTRAST: u8 = 24;

#[derive(Clone, Debug)]
pub struct Group {
    /// The best one first.
    pub files: Vec<FileRec>,
}

/// Looks for look-alikes; slow, so call it on its own thread. `done` counts the photos looked at.
/// None when stopped.
pub fn find(photos: &[FileRec], done: &AtomicUsize, stop: &AtomicBool) -> Option<Vec<Group>> {
    // A camera's RAW and JPEG of one shot look alike, and neither is a spare.
    let files: Vec<&FileRec> = photos.iter().filter(|f| formats::kind(&f.path) != formats::Kind::Raw).collect();
    let prints: Vec<OnceLock<Option<u64>>> = files.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    let Some(f) = files.get(n) else { break };
                    let _ = prints[n].set(print(f));
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let known: Vec<(usize, u64)> = prints.iter().enumerate().filter_map(|(i, p)| Some((i, (*p.get()?)?))).collect();
    let mut groups = Vec::new();
    for set in cluster(&known.iter().map(|k| k.1).collect::<Vec<_>>(), stop)? {
        let mut set: Vec<(usize, u64)> = set.into_iter().map(|i| known[i]).collect();
        let pixels: BTreeMap<usize, u64> = set.iter().map(|&(i, _)| (i, pixel_count(&files[i].path))).collect();
        // A looks like B and B like C, but A may not look like C: keep the ones close to the best.
        while set.len() > 1 {
            set.sort_by_cached_key(|&(i, _)| better(files[i], pixels[&i]));
            let best = set[0].1;
            let before = set.len();
            set.retain(|&(_, h)| (h ^ best).count_ones() <= MAX_DISTANCE);
            if set.len() == before {
                groups.push(Group { files: set.iter().map(|&(i, _)| files[i].clone()).collect() });
                break;
            }
        }
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.files.iter().skip(1).map(|f| f.size).sum::<u64>()));
    Some(groups)
}

/// Smaller is better: the most detail, then the one that looks like the original.
fn better(f: &FileRec, pixels: u64) -> impl Ord {
    (std::cmp::Reverse(pixels), index::original_rank(f))
}

fn pixel_count(path: &Path) -> u64 {
    let (w, h) = if formats::is_extra(path) {
        let d = formats::details(path);
        (d.width, d.height)
    } else {
        image::image_dimensions(path).unwrap_or((0, 0))
    };
    u64::from(w) * u64::from(h)
}

/// One bit for each pixel of a 9×8 copy that is brighter than the one to its right. From the
/// system's small picture when there is one: much faster than opening the photo.
fn print(f: &FileRec) -> Option<u64> {
    #[cfg(all(unix, not(target_os = "macos")))]
    let small = thumbs::shared_find(&f.path, f.modified, 0);
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let small: Option<image::DynamicImage> = None;
    let img = match small {
        Some(s) => s,
        None if formats::is_extra(&f.path) => formats::open(&f.path).ok()?,
        None => thumbs::upright(&f.path).ok()?,
    };
    let tiny = imageops::resize(&img.thumbnail(128, 128).to_luma8(), 9, 8, FilterType::Triangle);
    let (lo, hi) = tiny.pixels().fold((255, 0), |(lo, hi), p| (p.0[0].min(lo), p.0[0].max(hi)));
    if hi.saturating_sub(lo) < MIN_CONTRAST {
        return None;
    }
    let bit = |x, y| u64::from(tiny.get_pixel(x, y).0[0] > tiny.get_pixel(x + 1, y).0[0]);
    Some((0..8).flat_map(|y| (0..8).map(move |x| (x, y))).fold(0, |h, (x, y)| h << 1 | bit(x, y)))
}

/// Sets of two or more fingerprints linked by being close to one another.
fn cluster(prints: &[u64], stop: &AtomicBool) -> Option<Vec<Vec<usize>>> {
    fn root(up: &mut [usize], mut i: usize) -> usize {
        while up[i] != i {
            up[i] = up[up[i]];
            i = up[i];
        }
        i
    }
    let mut up: Vec<usize> = (0..prints.len()).collect();
    for i in 0..prints.len() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        for j in i + 1..prints.len() {
            if (prints[i] ^ prints[j]).count_ones() <= MAX_DISTANCE {
                let (a, b) = (root(&mut up, i), root(&mut up, j));
                up[b] = a;
            }
        }
    }
    let mut sets: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..prints.len() {
        sets.entry(root(&mut up, i)).or_default().push(i);
    }
    Some(sets.into_values().filter(|s| s.len() > 1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use image::{Rgb, RgbImage};

    #[test]
    fn finds_a_resized_copy_and_puts_the_big_one_first() {
        let d = crate::fsops::tests::scratch("alike");
        let scene = |w: u32, h: u32, flip: bool| {
            RgbImage::from_fn(w, h, |x, y| {
                let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
                let u = if flip { 1.0 - u } else { u };
                let k = ((u * 9.0).sin() * (v * 5.0).cos() * 110.0 + 128.0 + u * 20.0) as u8;
                Rgb([k, k / 2, 255 - k])
            })
        };
        let rec = |name: &str, img: RgbImage| {
            let path = d.join(name);
            img.save(&path).unwrap();
            FileRec { size: std::fs::metadata(&path).unwrap().len(), path, modified: 0, kind: Kind::Image }
        };
        let all =
            [rec("small.jpg", scene(160, 120, false)), rec("big.jpg", scene(640, 480, false)), rec("other.jpg", scene(640, 480, true)), {
                rec("blank.png", RgbImage::new(64, 64))
            }];
        let done = AtomicUsize::new(0);
        let g = find(&all, &done, &AtomicBool::new(false)).unwrap();
        assert_eq!(g.len(), 1);
        let names: Vec<_> = g[0].files.iter().map(|f| f.path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["big.jpg", "small.jpg"]);
        assert_eq!(done.load(Ordering::Relaxed), 4);
        assert!(find(&all, &done, &AtomicBool::new(true)).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
