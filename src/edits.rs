//! Non-destructive edits, Picasa style: a short recipe stored in the library and applied when a
//! picture is shown or exported. The photo file itself is never written to.
use image::{imageops, RgbaImage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Color,
    Bw,
    Sepia,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits {
    /// Quarter turns clockwise, 0..=3.
    pub rot: u8,
    /// Left, top, right, bottom as 0..1 of the original (unrotated) picture.
    pub crop: Option<[f32; 4]>,
    /// "I'm Feeling Lucky": stretch each colour channel (fixes dull pictures and colour casts).
    pub auto: bool,
    /// Fill light, 0..=1: brightens shadows and midtones, keeps highlights.
    pub light: f32,
    pub tone: Tone,
}

impl Edits {
    pub fn is_empty(&self) -> bool {
        *self == Edits::default()
    }

    /// Applies the recipe: crop, rotate, auto fix, fill light, tone (in that order).
    pub fn apply(&self, mut img: RgbaImage) -> RgbaImage {
        if let Some([l, t, r, b]) = self.crop {
            let (w, h) = img.dimensions();
            let x = ((l * w as f32).round() as u32).min(w.saturating_sub(1));
            let y = ((t * h as f32).round() as u32).min(h.saturating_sub(1));
            let cw = (((r - l) * w as f32).round() as u32).clamp(1, w - x);
            let ch = (((b - t) * h as f32).round() as u32).clamp(1, h - y);
            img = imageops::crop_imm(&img, x, y, cw, ch).to_image();
        }
        img = match self.rot % 4 {
            1 => imageops::rotate90(&img),
            2 => imageops::rotate180(&img),
            3 => imageops::rotate270(&img),
            _ => img,
        };
        if self.auto {
            auto_levels(&mut img);
        }
        if self.light > 0.0 {
            fill_light(&mut img, self.light);
        }
        match self.tone {
            Tone::Color => {}
            Tone::Bw => {
                for p in img.pixels_mut() {
                    let l = luma(p.0);
                    p.0 = [l, l, l, p.0[3]];
                }
            }
            Tone::Sepia => {
                for p in img.pixels_mut() {
                    let [r, g, b, a] = p.0.map(f32::from);
                    let to = |v: f32| v.min(255.0) as u8;
                    p.0 = [
                        to(0.393 * r + 0.769 * g + 0.189 * b),
                        to(0.349 * r + 0.686 * g + 0.168 * b),
                        to(0.272 * r + 0.534 * g + 0.131 * b),
                        a as u8,
                    ];
                }
            }
        }
        img
    }
}

fn luma([r, g, b, _]: [u8; 4]) -> u8 {
    ((299 * r as u32 + 587 * g as u32 + 114 * b as u32) / 1000) as u8
}

/// Keeps a crop inside the picture, the right way round and at least 1% wide and tall.
pub fn clean_crop(c: [f32; 4]) -> [f32; 4] {
    let c = c.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
    let (mut l, mut r) = (c[0].min(c[2]), c[0].max(c[2]));
    let (mut t, mut b) = (c[1].min(c[3]), c[1].max(c[3]));
    if r - l < 0.01 {
        r = (l + 0.01).min(1.0);
        l = r - 0.01;
    }
    if b - t < 0.01 {
        b = (t + 0.01).min(1.0);
        t = b - 0.01;
    }
    [l, t, r, b]
}

/// A point on the original picture to where it lands after `rot` quarter turns clockwise.
fn rotate_point(x: f32, y: f32, rot: u8) -> (f32, f32) {
    match rot % 4 {
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        3 => (y, 1.0 - x),
        _ => (x, y),
    }
}

fn map_rect(r: [f32; 4], rot: u8) -> [f32; 4] {
    let (x0, y0) = rotate_point(r[0], r[1], rot);
    let (x1, y1) = rotate_point(r[2], r[3], rot);
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

/// A crop on the original picture, as seen on the rotated one.
pub fn rotate_rect(r: [f32; 4], rot: u8) -> [f32; 4] {
    map_rect(r, rot)
}

/// A rectangle drawn on the rotated picture, as a crop on the original.
pub fn unrotate_rect(r: [f32; 4], rot: u8) -> [f32; 4] {
    map_rect(r, (4 - rot % 4) % 4)
}

fn auto_levels(img: &mut RgbaImage) {
    let mut hist = [[0u32; 256]; 3];
    for p in img.pixels() {
        for c in 0..3 {
            hist[c][p.0[c] as usize] += 1;
        }
    }
    let cut = (img.width() * img.height()) / 200; // ignore the darkest and brightest 0.5%
    let mut luts = [[0u8; 256]; 3];
    for c in 0..3 {
        let (mut lo, mut hi, mut sum) = (0usize, 255usize, 0u32);
        for (i, n) in hist[c].iter().enumerate() {
            sum += n;
            if sum > cut {
                lo = i;
                break;
            }
        }
        sum = 0;
        for (i, n) in hist[c].iter().enumerate().rev() {
            sum += n;
            if sum > cut {
                hi = i;
                break;
            }
        }
        for (v, out) in luts[c].iter_mut().enumerate() {
            *out = if hi > lo + 16 {
                (((v as f32 - lo as f32) * 255.0 / (hi - lo) as f32).clamp(0.0, 255.0)) as u8
            } else {
                v as u8 // already uses the whole range (or is a flat picture): leave it
            };
        }
    }
    for p in img.pixels_mut() {
        for c in 0..3 {
            p.0[c] = luts[c][p.0[c] as usize];
        }
    }
}

fn fill_light(img: &mut RgbaImage, amount: f32) {
    let k = 1.0 + 1.5 * amount;
    let mut lut = [0u8; 256];
    for (v, out) in lut.iter_mut().enumerate() {
        let x = v as f32 / 255.0;
        *out = ((1.0 - (1.0 - x).powf(k)) * 255.0).round() as u8;
    }
    for p in img.pixels_mut() {
        for c in 0..3 {
            p.0[c] = lut[p.0[c] as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_of_rects_undoes_itself() {
        let r = [0.1, 0.2, 0.5, 0.6];
        for rot in 0..4 {
            let back = unrotate_rect(rotate_rect(r, rot), rot);
            for i in 0..4 {
                assert!((back[i] - r[i]).abs() < 1e-6, "rot {rot}");
            }
        }
        // the top-left corner ends up top-right after a clockwise turn
        assert_eq!(rotate_rect([0.0, 0.0, 0.5, 0.5], 1), [0.5, 0.0, 1.0, 0.5]);
    }

    #[test]
    fn apply_crops_then_rotates() {
        let img = RgbaImage::from_pixel(200, 100, image::Rgba([10, 20, 30, 255]));
        let e = Edits { rot: 1, crop: Some([0.0, 0.0, 0.5, 1.0]), ..Default::default() };
        assert_eq!(e.apply(img).dimensions(), (100, 100));
        let img = RgbaImage::from_pixel(200, 100, image::Rgba([10, 20, 30, 255]));
        assert_eq!(Edits { rot: 1, ..Default::default() }.apply(img).dimensions(), (100, 200));
    }

    #[test]
    fn crops_are_cleaned() {
        assert_eq!(clean_crop([0.9, 0.8, 0.1, 0.2]), [0.1, 0.2, 0.9, 0.8]);
        let c = clean_crop([1.0, 0.5, 1.0, 0.5]);
        assert!(c[2] - c[0] >= 0.0099 && c[2] <= 1.0);
    }

    #[test]
    fn tones_change_colour() {
        let img = RgbaImage::from_pixel(2, 2, image::Rgba([200, 50, 50, 255]));
        let bw = Edits { tone: Tone::Bw, ..Default::default() }.apply(img);
        let p = bw.get_pixel(0, 0).0;
        assert!(p[0] == p[1] && p[1] == p[2]);
    }
}
