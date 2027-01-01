//! How strong fine detail is in a picture, beside Lightroom's export.

use crate::compare::{P3_TO_XYZ, SRGB_TO_XYZ, to_lab};
use culler_image::PixelBuf;

/// The strength of detail: how far lightness usually is from the lightness
/// around it, for details of 1 to 2, 2 to 4 and 4 to 8 pixels.
pub type Bands = [f64; 3];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Detail {
    /// Along edges, then the strongest 1 percent there: outlines show here.
    pub edges: Bands,
    pub outlines: Bands,
    /// Where nothing is to be seen but grain.
    pub flat: Bands,
}

/// Lightness, and the same blurred more and more.
struct Plane {
    width: usize,
    height: usize,
    levels: [Vec<f32>; 4],
}

impl Plane {
    fn new(width: usize, height: usize, lightness: Vec<f32>) -> Plane {
        let blurred = [1.0, 2.0, 4.0].map(|sigma| blur(&lightness, width, sigma));
        let [a, b, c] = blurred;
        Plane {
            width,
            height,
            levels: [lightness, a, b, c],
        }
    }

    fn band(&self, i: usize, at: usize) -> f64 {
        f64::from(self.levels[i][at] - self.levels[i + 1][at])
    }

    /// How steep the picture is, without its grain.
    fn slope(&self, x: usize, y: usize) -> f32 {
        let at = |x: usize, y: usize| self.levels[2][y * self.width + x];
        ((at(x + 1, y) - at(x - 1, y)) / 2.0).hypot((at(x, y + 1) - at(x, y - 1)) / 2.0)
    }
}

/// Square blocks that are compared where they show the same.
const BLOCK: usize = 64;
/// How far lens corrections move them at most, in fours of pixels.
const REACH: i64 = 12;

/// The detail of our Display P3 picture and of an sRGB export of the same size,
/// both measured in the same places.
pub fn detail(ours: &PixelBuf, export: &PixelBuf) -> [Detail; 2] {
    assert_eq!((ours.width, ours.height), (export.width, export.height));
    let (width, height) = (ours.width as usize, ours.height as usize);
    let plane = |image: &PixelBuf, to_xyz| {
        let pixels = image.rgb.as_chunks::<3>().0;
        let lightness = pixels.iter().map(|&p| to_lab(p, to_xyz)[0] as f32);
        Plane::new(width, height, lightness.collect())
    };
    let planes = [plane(ours, &P3_TO_XYZ), plane(export, &SRGB_TO_XYZ)];

    let mut edges = [const { [const { Vec::new() }; 3] }; 2];
    let mut flat = [[0.0; 3]; 2];
    let mut flat_count = 0.0;
    for top in (BLOCK..height.saturating_sub(2 * BLOCK)).step_by(BLOCK) {
        for left in (BLOCK..width.saturating_sub(2 * BLOCK)).step_by(BLOCK) {
            // A signature, as in `compare`.
            if top + BLOCK > height * 86 / 100
                && left + BLOCK > width * 33 / 100
                && left < width * 67 / 100
            {
                continue;
            }
            let (dx, dy) = shift(&planes, left, top);
            // Slopes of the export decide, so both have the same places.
            let slopes: Vec<f32> = (0..BLOCK * BLOCK)
                .map(|i| planes[1].slope(left + i % BLOCK, top + i / BLOCK))
                .collect();
            let is_flat = slopes.iter().all(|&s| s < 0.8);
            for (i, slope) in slopes.iter().enumerate() {
                if !is_flat && *slope < 4.0 {
                    continue;
                }
                let (x, y) = (left + i % BLOCK, top + i / BLOCK);
                let ours = (y as i64 + dy) as usize * width + (x as i64 + dx) as usize;
                for (plane, at) in [(0, ours), (1, y * width + x)] {
                    for band in 0..3 {
                        let value = planes[plane].band(band, at);
                        if is_flat {
                            flat[plane][band] += value * value;
                        } else {
                            edges[plane][band].push(value.abs());
                        }
                    }
                }
                flat_count += f64::from(u8::from(is_flat));
            }
        }
    }
    [0, 1].map(|plane| {
        let of = |f: &dyn Fn(&[f64]) -> f64| [0, 1, 2].map(|band| f(&edges[plane][band]));
        Detail {
            edges: of(&|v| (v.iter().map(|v| v * v).sum::<f64>() / v.len() as f64).sqrt()),
            outlines: of(&|v| {
                let mut v = v.to_vec();
                v.sort_by(f64::total_cmp);
                v.get(v.len() * 99 / 100).copied().unwrap_or(f64::NAN)
            }),
            flat: flat[plane].map(|sum| (sum / flat_count).sqrt()),
        }
    })
}

/// Where ours shows what the export has in this block: first roughly on the
/// blurred pictures, then to the pixel.
fn shift(planes: &[Plane; 2], left: usize, top: usize) -> (i64, i64) {
    let [ours, export] = planes;
    let (width, height) = (ours.width as i64, ours.height as i64);
    let off = |level: usize, step: usize, dx: i64, dy: i64| {
        let (mut sum, mut squares, mut count) = (0.0, 0.0, 0.0);
        for y in (top..top + BLOCK).step_by(step) {
            for x in (left..left + BLOCK).step_by(step) {
                let (ox, oy) = (x as i64 + dx, y as i64 + dy);
                if !(1..width - 1).contains(&ox) || !(1..height - 1).contains(&oy) {
                    return f64::INFINITY;
                }
                let there = export.levels[level][y * export.width + x];
                let here = ours.levels[level][oy as usize * ours.width + ox as usize];
                let difference = f64::from(here - there);
                sum += difference;
                squares += difference * difference;
                count += 1.0;
            }
        }
        // The variance, so that a lighter picture does not matter.
        squares / count - (sum / count) * (sum / count)
    };
    let best = |candidates: &mut dyn Iterator<Item = (i64, i64)>, level, step| {
        let scored = candidates.map(|(dx, dy)| (off(level, step, dx, dy), dx, dy));
        let best = scored.min_by(|a, b| a.0.total_cmp(&b.0));
        best.map_or((0, 0), |(_, dx, dy)| (dx, dy))
    };
    let square = |r: i64| (-r..=r).flat_map(move |y| (-r..=r).map(move |x| (x, y)));
    let (dx, dy) = best(&mut square(REACH).map(|(x, y)| (4 * x, 4 * y)), 3, 4);
    best(&mut square(4).map(|(x, y)| (dx + x, dy + y)), 1, 2)
}

/// A Gaussian blur; edge pixels continue beyond the borders.
fn blur(values: &[f32], width: usize, sigma: f32) -> Vec<f32> {
    let radius = (3.0 * sigma).ceil() as i64;
    let weights: Vec<f32> = (-radius..=radius)
        .map(|i| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let height = values.len() / width;
    let along = |values: &[f32], horizontal: bool| -> Vec<f32> {
        (0..values.len())
            .map(|at| {
                let (x, y) = ((at % width) as i64, (at / width) as i64);
                let sum: f32 = (-radius..=radius)
                    .zip(&weights)
                    .map(|(i, weight)| {
                        let (x, y) = if horizontal { (x + i, y) } else { (x, y + i) };
                        let x = x.clamp(0, width as i64 - 1) as usize;
                        let y = y.clamp(0, height as i64 - 1) as usize;
                        values[y * width + x] * weight
                    })
                    .sum();
                sum / total
            })
            .collect()
    };
    along(&along(values, true), false)
}
