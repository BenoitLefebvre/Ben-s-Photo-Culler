//! Giving a photo developed from the RAW the tones of the camera's own picture.

use culler_image::PixelBuf;
use rayon::prelude::*;

/// Weights of a brightness made from stored levels.
const LUMA: [f32; 3] = [0.23, 0.69, 0.08];
/// Below this many pixels on its longer side, a preview may be nothing more
/// than a stamp with bars at its edges.
const LEAST: u32 = 320;
/// By how much the shapes may differ.
const SHAPE: f32 = 0.05;
/// Where the pixels, from dark to bright, are divided to compare the parts.
/// Finer at the ends, where curves bend most.
const PARTS: [f32; 24] = [
    0.0, 0.004, 0.015, 0.035, 0.065, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55, 0.6,
    0.65, 0.7, 0.75, 0.8, 0.86, 0.92, 0.97, 1.0,
];
/// The least distance between two points of a curve, in levels.
const APART: f32 = 5.0;
/// The most that levels may be pulled apart.
const STEEPEST: f32 = 4.0;
/// How far the curve of a channel may be from the one for brightness, in
/// levels. So gray gets no tint where one color fills the picture.
const TINT: f32 = 2.0;

/// Gives `full`, developed from the RAW, the brightness and contrast of
/// `preview`, the camera's own picture of the same photo. Each channel gets one
/// smooth rising curve, so brighter stays brighter everywhere. Returns false
/// and changes nothing if the preview is of no use for that.
pub fn match_tones(full: &mut PixelBuf, preview: &PixelBuf) -> bool {
    let Some(curves) = curves(full, preview) else {
        return false;
    };
    let width = full.width as usize * 3;
    let rows = full.rgb.par_chunks_exact_mut(width).enumerate();
    rows.for_each(|(y, row)| {
        for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let grain = grain(x, y);
            for (value, curve) in pixel.iter_mut().zip(&curves) {
                let level = usize::from(*value);
                *value = (curve.levels[level] + grain * curve.grain[level]).round() as u8;
            }
        }
    });
    true
}

/// What becomes of each level.
struct Curve {
    levels: [f32; 256],
    /// How much to vary it from pixel to pixel. Where levels are pulled apart,
    /// smooth areas would show steps.
    grain: [f32; 256],
}

impl Curve {
    fn new(levels: [f32; 256]) -> Self {
        let mut grain = [0.0; 256];
        for level in 1..255 {
            let steep = (levels[level + 1] - levels[level - 1]) / 2.0;
            let room = levels[level].min(255.0 - levels[level]) * 2.0;
            grain[level] = (steep * (steep - 1.0).clamp(0.0, 1.0)).min(room);
        }
        Self { levels, grain }
    }
}

/// Between -0.5 and 0.5, spread evenly over any few neighbors and always the
/// same for a pixel.
fn grain(x: usize, y: usize) -> f32 {
    // Repeats, so that the numbers stay small enough to be exact.
    let (x, y) = ((x % 1024) as f32, (y % 1024) as f32);
    (52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract() - 0.5
}

fn curves(full: &PixelBuf, preview: &PixelBuf) -> Option<[Curve; 3]> {
    let is_empty = |image: &PixelBuf| image.width == 0 || image.height == 0;
    if is_empty(full) || is_empty(preview) || preview.width.max(preview.height) < LEAST {
        return None;
    }
    let shape = |image: &PixelBuf| image.width as f32 / image.height as f32;
    if (shape(full) / shape(preview) - 1.0).abs() > SHAPE {
        return None;
    }
    let (full, preview) = (reduced(full), reduced(preview));
    let sorted = |colors: &[[f32; 3]], value: &dyn Fn(&[f32; 3]) -> f32| {
        let mut values: Vec<f32> = colors.iter().map(value).collect();
        values.sort_by(f32::total_cmp);
        values
    };
    let curve = |value: &dyn Fn(&[f32; 3]) -> f32| {
        let points = points(&sorted(&full, value), &sorted(&preview, value));
        (!points.is_empty()).then(|| through(points))
    };
    let luma = |c: &[f32; 3]| c.iter().zip(LUMA).map(|(v, weight)| v * weight).sum();
    let common = curve(&luma)?;
    let channel = |index: usize| {
        let own = curve(&|c| c[index]).unwrap_or(common);
        let mut levels = common;
        // Both rise, so what lies between them does too.
        for (level, own) in levels.iter_mut().zip(own) {
            *level = own.clamp(*level - TINT, *level + TINT).clamp(0.0, 255.0);
        }
        // Black and white have no color at all.
        levels[0] = common[0];
        levels[255] = 255.0;
        Curve::new(levels)
    };
    Some([channel(0), channel(1), channel(2)])
}

/// The picture in about 256 by 256 parts, without its noise and fine detail,
/// which are not the same in both pictures.
fn reduced(image: &PixelBuf) -> Vec<[f32; 3]> {
    const SIDE: usize = 256;
    /// How many pixels to look at in each direction, for each part.
    const LOOKS: usize = 8;
    let (width, height) = (image.width as usize, image.height as usize);
    let (across, down) = (width.min(SIDE), height.min(SIDE));
    let place = |part: usize, look: usize, parts: usize, length: usize| {
        (part * LOOKS + look) * length / (parts * LOOKS)
    };
    let part = |at: usize| {
        let (column, row) = (at % across, at / across);
        let mut sum = [0_u32; 3];
        for y in 0..LOOKS {
            let line = &image.rgb[place(row, y, down, height) * width * 3..][..width * 3];
            for x in 0..LOOKS {
                let pixel = &line[place(column, x, across, width) * 3..][..3];
                for (sum, value) in sum.iter_mut().zip(pixel) {
                    *sum += u32::from(*value);
                }
            }
        }
        sum.map(|sum| sum as f32 / (LOOKS * LOOKS) as f32)
    };
    (0..across * down).into_par_iter().map(part).collect()
}

/// Which level becomes which: the means of equally large parts of both
/// pictures, from dark to bright.
fn points(full: &[f32], preview: &[f32]) -> Vec<(f32, f32)> {
    let mean = |values: &[f32], from: f32, to: f32| {
        let at = |part: f32| (part * values.len() as f32) as usize;
        let start = at(from).min(values.len() - 1);
        let values = &values[start..at(to).max(start + 1)];
        values.iter().sum::<f32>() / values.len() as f32
    };
    // Each with its weight.
    let mut points: Vec<(f32, f32, f32)> = Vec::new();
    for part in PARTS.windows(2) {
        let (from, to) = (part[0], part[1]);
        let (x, y) = (mean(full, from, to), mean(preview, from, to));
        // Where the sensor saw nothing but black or white, there is no telling.
        if !(1.5..=253.0).contains(&x) {
            continue;
        }
        let weight = to - from;
        match points.last_mut() {
            Some((last, value, total)) if x - *last < APART => {
                let share = weight / (*total + weight);
                *last += (x - *last) * share;
                *value += (y - *value) * share;
                *total += weight;
            }
            _ => points.push((x, y, weight)),
        }
    }
    points.into_iter().map(|(x, y, _)| (x, y)).collect()
}

/// A smooth curve that never falls, through `points` or close to them.
fn through(mut points: Vec<(f32, f32)>) -> [f32; 256] {
    // From the middle outward, so that what is most of the picture fits best.
    let middle = points.len() / 2;
    for i in middle + 1..points.len() {
        let (before, value) = points[i - 1];
        points[i].1 = points[i].1.min(value + STEEPEST * (points[i].0 - before));
    }
    for i in (0..middle).rev() {
        let (after, value) = points[i + 1];
        points[i].1 = points[i].1.max(value - STEEPEST * (after - points[i].0));
    }
    // Down to black as steeply as it begins, but white stays white: areas that
    // are too bright must not turn gray.
    let (x, y) = points[0];
    let steep = points
        .get(1)
        .map_or(y / x, |next| (next.1 - y) / (next.0 - x));
    points.insert(0, (0.0, (y - x * steep.max(1.0)).max(0.0)));
    points.push((255.0, 255.0));

    let rise = |i: usize| (points[i + 1].1 - points[i].1) / (points[i + 1].0 - points[i].0);
    // How steep it is at each point, so that it does not swing beyond any.
    let slopes: Vec<f32> = (0..points.len())
        .map(|i| match i {
            0 => rise(0),
            i if i + 1 == points.len() => rise(i - 1),
            i => {
                let (a, b) = (rise(i - 1), rise(i));
                if a > 0.0 && b > 0.0 {
                    2.0 * a * b / (a + b)
                } else {
                    0.0
                }
            }
        })
        .collect();
    let mut at = 0;
    let levels: [f32; 256] = std::array::from_fn(|level| {
        let x = level as f32;
        while x > points[at + 1].0 {
            at += 1;
        }
        let ((x0, y0), (x1, y1)) = (points[at], points[at + 1]);
        let width = x1 - x0;
        let t = (x - x0) / width;
        let (left, right) = (1.0 - t, t);
        y0 * left * left * (1.0 + 2.0 * t)
            + y1 * right * right * (3.0 - 2.0 * t)
            + slopes[at] * width * t * left * left
            - slopes[at + 1] * width * t * t * left
    });
    // The mean of the neighbors, of fewer near the ends, which stay in place.
    let smooth = |levels: [f32; 256]| -> [f32; 256] {
        std::array::from_fn(|at| {
            let reach = at.min(255 - at).min(6);
            let near = &levels[at - reach..=at + reach];
            (near.iter().sum::<f32>() / near.len() as f32).clamp(0.0, 255.0)
        })
    };
    smooth(smooth(levels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, pixel: impl Fn(f32, f32) -> [f32; 3]) -> PixelBuf {
        let mut rgb = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let color = pixel(x as f32 / width as f32, y as f32 / height as f32);
                rgb.extend(color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
            }
        }
        PixelBuf { width, height, rgb }
    }

    /// Soft tones of every brightness, with some color.
    fn scene(x: f32, y: f32) -> [f32; 3] {
        let light = 0.05 + 0.6 * x * (0.4 + 0.6 * y);
        let warm = 0.05 * (6.0 * y).sin();
        [light + warm * light, light, light - warm * light]
    }

    /// What a camera does to it: brighter, with more contrast.
    fn camera(v: f32) -> f32 {
        let v = v.powf(0.7);
        v + 0.3 * v * (1.0 - v) * (2.0 * v - 1.0)
    }

    fn difference(a: &PixelBuf, b: &PixelBuf) -> f32 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let sum: u32 = a
            .rgb
            .iter()
            .zip(&b.rgb)
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum();
        sum as f32 / a.rgb.len() as f32
    }

    #[test]
    fn the_tones_become_those_of_the_preview() {
        let mut full = picture(1500, 1000, scene);
        let expected = picture(1500, 1000, |x, y| scene(x, y).map(camera));
        let preview = picture(750, 500, |x, y| scene(x, y).map(camera));
        assert!(difference(&full, &expected) > 15.0);
        assert!(match_tones(&mut full, &preview));
        let left = difference(&full, &expected);
        assert!(left < 1.5, "{left}");
    }

    #[test]
    fn a_slightly_different_frame_changes_nothing_much() {
        let mut full = picture(1500, 1000, scene);
        let expected = picture(1500, 1000, |x, y| scene(x, y).map(camera));
        let inside = |v: f32| 0.01 + 0.98 * v;
        let preview = picture(808, 540, |x, y| scene(inside(x), inside(y)).map(camera));
        assert!(match_tones(&mut full, &preview));
        let left = difference(&full, &expected);
        assert!(left < 3.0, "{left}");
    }

    #[test]
    fn smooth_areas_stay_smooth_and_brighter_stays_brighter() {
        // Much brighter in the camera's picture, so levels are pulled apart.
        let strong = |v: f32| v.powf(0.45);
        let gray = |x: f32, _: f32| [0.02 + 0.3 * x; 3];
        let mut full = picture(3000, 600, gray);
        let preview = picture(750, 150, |x, y| gray(x, y).map(strong));
        assert!(match_tones(&mut full, &preview));
        // Levels left out would show as steps.
        let mut counts = [0_u32; 256];
        full.rgb.iter().for_each(|&v| counts[usize::from(v)] += 1);
        let middle = 60..125;
        assert!(counts[middle].iter().all(|&n| n > 0), "{counts:?}");
        // The mean of each 10 columns. One level of the RAW picture may become
        // more than two, but no jump.
        let width = full.width as usize;
        let mean = |at: usize| {
            let rows = full.rgb.as_chunks::<3>().0.chunks_exact(width);
            let sum: u32 = rows
                .flat_map(|row| &row[at..at + 10])
                .map(|p| u32::from(p[1]))
                .sum();
            sum as f32 / (10 * full.height) as f32
        };
        let means: Vec<_> = (0..300).map(|i| mean(i * 10)).collect();
        for pair in means.windows(2) {
            let step = pair[1] - pair[0];
            assert!((-0.3..2.6).contains(&step), "{step} {pair:?}");
        }
        assert!(means[299] - means[0] > 60.0);
    }

    #[test]
    fn gray_stays_gray_in_a_colorful_picture() {
        // Mostly a green wall, which the camera makes stronger than the gray.
        let wall = |x: f32, y: f32, camera: bool| {
            let light = 0.2 + 0.5 * y;
            match (x < 0.2, camera) {
                (true, false) => [light; 3],
                (true, true) => [light.powf(0.8); 3],
                (false, false) => [light * 0.5, light, light * 0.6],
                (false, true) => [light * 0.3, light.powf(0.8), light * 0.45],
            }
        };
        let mut full = picture(1200, 800, |x, y| wall(x, y, false));
        let preview = picture(600, 400, |x, y| wall(x, y, true));
        assert!(match_tones(&mut full, &preview));
        for row in full.rgb.as_chunks::<3>().0.as_chunks::<1200>().0 {
            for [r, g, b] in &row[..200] {
                let spread = r.max(g).max(b) - r.min(g).min(b);
                assert!(spread <= 5, "{r} {g} {b}");
            }
        }
    }

    #[test]
    fn flat_and_clipped_pictures_keep_their_ends() {
        let mut full = picture(900, 600, |_, _| [0.45; 3]);
        let preview = picture(900, 600, |_, _| [0.55; 3]);
        assert!(match_tones(&mut full, &preview));
        assert!(
            full.rgb.iter().all(|&v| v.abs_diff(140) <= 1),
            "{}",
            full.rgb[0]
        );

        // Half of it black and white.
        let clipped = |x: f32| ((x - 0.25) * 2.0).clamp(0.0, 1.0);
        let mut full = picture(1200, 800, |x, _| [clipped(x); 3]);
        let preview = picture(600, 400, |x, _| [0.04 + 0.92 * clipped(x).powf(0.8); 3]);
        assert!(match_tones(&mut full, &preview));
        assert!(full.rgb[0] <= 16);
        assert_eq!(full.rgb[1199 * 3], 255);
        assert!(full.rgb[600 * 3] > 135);

        for value in [0.0, 1.0] {
            let mut full = picture(900, 600, |_, _| [value; 3]);
            let before = full.clone();
            match_tones(&mut full, &before);
            assert_eq!(full, before);
        }
    }

    #[test]
    fn a_preview_that_cannot_be_trusted_is_left_alone() {
        let before = picture(1500, 1000, scene);
        let mut full = before.clone();
        let bright = |x: f32, y: f32| scene(x, y).map(camera);
        // Tiny, of another shape, and nothing at all.
        for preview in [
            picture(160, 120, bright),
            picture(160, 107, bright),
            picture(900, 900, bright),
            PixelBuf::default(),
        ] {
            assert!(!match_tones(&mut full, &preview));
            assert_eq!(full, before);
        }
        let mut none = PixelBuf::default();
        assert!(!match_tones(&mut none, &before));
    }
}
