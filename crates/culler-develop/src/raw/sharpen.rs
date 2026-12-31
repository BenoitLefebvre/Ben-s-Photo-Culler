//! Sharpening, as the sidecar asks for it.
//!
//! The picture is compared with a blurred one, and what differs is added once
//! more. Only brightness is sharpened: all channels of a pixel change by the
//! same amount, so colors get no fringes.

use crate::params::Sharpening;
use culler_image::PixelBuf;
use rayon::prelude::*;

/// How much is added at an amount of 40, of what a blur of the given radius
/// takes away. Measured on one half of the exports and checked on the other.
const STRENGTH: f32 = 1.45;

/// Levels per pixel that make an edge, which is sharpened in full. How much of
/// that flatter areas get is up to the detail setting.
const EDGE: f32 = 3.0;

/// Levels per pixel that masking at 100 wants for the full effect. It
/// begins at half of that.
const MASKED: f32 = 6.0;

/// How the picture came about, in pixels of the sensor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Scale {
    /// The width of one pixel of the picture.
    pub pixel: f32,
    /// The width of the squares that were averaged when reading.
    pub averaged: u32,
}

/// Sharpens a picture as if that had been done at full size, and the picture
/// made smaller afterwards.
///
/// Works on `strip` rows at a time, for which it needs four numbers of 32 bits
/// for each pixel. The result is the same for any number.
pub(crate) fn sharpen(image: &mut PixelBuf, s: &Sharpening, scale: Scale, strip: usize) {
    // `max` and `min` turn what is not a number into a limit.
    let within = |v: f32, low: f32, high: f32| v.max(low).min(high);
    let amount = within(s.amount, 0.0, 150.0);
    let width = image.width as usize;
    if amount == 0.0 || width == 0 || image.rgb.len() < width * 3 {
        return;
    }
    let strength = STRENGTH * amount / 40.0;
    let pixel = within(scale.pixel, 1.0, 1000.0);
    let radius = within(s.radius, 0.5, 3.0) / pixel;
    let detail = within(s.detail, 0.0, 100.0);
    let most = 10.0 * (detail / 25.0).exp();
    let masking = within(s.masking, 0.0, 100.0);

    // Averages over squares blur too, by about this much.
    let square = scale.averaged as f32 / pixel;
    let averaged = (scale.averaged > 1).then(|| bell(f64::from(square * square / 12.0)));
    let kernels = Kernels {
        blurred: bell(f64::from(radius * radius)),
        averaged,
        calm: bell(CALM),
    };
    let restored = (amount / 40.0).min(1.0);
    let in_flat_areas = (detail / 100.0).powf(0.75);

    let line = width * 3;
    let rows = image.rgb.len() / line;
    let reach = kernels.reach();
    // Rows are changed in place, but the next ones need them as they were.
    let mut above: Vec<u8> = Vec::new();
    let mut top = 0;
    while top < rows {
        let end = top.saturating_add(strip.max(reach)).min(rows);
        let below = (end + reach).min(rows);
        let first = above.len() / line;
        let light: Vec<f32> = above
            .par_chunks_exact(3)
            .chain(image.rgb[top * line..below * line].par_chunks_exact(3))
            .map(|p| 0.23 * f32::from(p[0]) + 0.69 * f32::from(p[1]) + 0.08 * f32::from(p[2]))
            .collect();
        let blurred = blur(&light, width, &kernels.blurred);
        let averaged = kernels.averaged.as_ref();
        let averaged = averaged.map(|weights| blur(&light, width, weights));
        let calm = blur(&light, width, &kernels.calm);
        let last = light.len() / width - 1;
        if end < rows {
            above = image.rgb[(end - reach) * line..end * line].to_vec();
        }

        let changed = &mut image.rgb[top * line..end * line];
        let changed = changed.par_chunks_exact_mut(line).enumerate();
        changed.for_each(|(y, row)| {
            let y = first + y;
            for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let i = y * width + x;
                let mut more = strength * (light[i] - blurred[i]);
                if let Some(averaged) = &averaged {
                    more += restored * (light[i] - averaged[i]);
                }
                // The strongest edges are held back: they would get bright and
                // dark lines.
                more /= 1.0 + more.abs() / most;
                let across = calm[y * width + (x + 1).min(width - 1)]
                    - calm[y * width + x.saturating_sub(1)];
                let down =
                    calm[(y + 1).min(last) * width + x] - calm[y.saturating_sub(1) * width + x];
                let steep = across.hypot(down) / 2.0;
                more *= in_flat_areas + (1.0 - in_flat_areas) * (steep / EDGE).min(1.0);
                if masking > 0.0 {
                    let full = masking / 100.0 * MASKED;
                    more *= (2.0 * steep / full - 1.0).clamp(0.0, 1.0);
                }
                let more = more.round();
                *pixel = pixel.map(|v| (f32::from(v) + more) as u8);
            }
        });
        top = end;
    }
}

/// The variance of the blur without the finest grain, which tells edges from
/// flat areas.
const CALM: f64 = 2.25;

/// The weights of each blur, as [`bell`] gives them.
struct Kernels {
    blurred: Vec<f32>,
    averaged: Option<Vec<f32>>,
    calm: Vec<f32>,
}

impl Kernels {
    /// How many rows further up and down count for a pixel.
    fn reach(&self) -> usize {
        let averaged = self.averaged.as_ref().map_or(0, Vec::len);
        // The slope of the calm picture takes one more.
        self.blurred.len().max(averaged).max(self.calm.len() + 1)
    }
}

/// Blurs with the weights of [`bell`]. Pixels at the borders continue beyond them.
fn blur(values: &[f32], width: usize, weights: &[f32]) -> Vec<f32> {
    let rows = values.len() / width;
    let mut across = vec![0.0; values.len()];
    across
        .par_chunks_exact_mut(width)
        .zip(values.par_chunks_exact(width))
        .for_each(|(out, row)| {
            for (x, out) in out.iter_mut().enumerate() {
                let near = weights.iter().enumerate().skip(1);
                *out = near.fold(weights[0] * row[x], |sum, (k, weight)| {
                    let (left, right) = (x.saturating_sub(k), (x + k).min(width - 1));
                    sum + weight * (row[left] + row[right])
                });
            }
        });
    let mut out = vec![0.0; values.len()];
    out.par_chunks_exact_mut(width)
        .enumerate()
        .for_each(|(y, out)| {
            let row = |y: usize| &across[y * width..][..width];
            for (out, v) in out.iter_mut().zip(row(y)) {
                *out = weights[0] * v;
            }
            for (k, weight) in weights.iter().enumerate().skip(1) {
                let (above, below) = (row(y.saturating_sub(k)), row((y + k).min(rows - 1)));
                for ((out, a), b) in out.iter_mut().zip(above).zip(below) {
                    *out += weight * (a + b);
                }
            }
        });
    out
}

/// The weights of a pixel and its neighbors to one side, for a blur of this
/// variance in pixels: the bell curve for whole steps, whose variance is exact
/// however small it is. The values of a usual one would do nothing below about 0.1.
fn bell(variance: f64) -> Vec<f32> {
    // Modified Bessel functions as their series.
    let weight = |k: u32| {
        let half = variance / 2.0;
        let mut term = (-variance).exp() * (1..=k).map(|i| half / f64::from(i)).product::<f64>();
        let mut sum = term;
        for m in 1..40_u32 {
            term *= half * half / f64::from(m * (m + k));
            sum += term;
        }
        sum
    };
    let mut weights = vec![weight(0)];
    let mut total = weights[0];
    for k in 1..20 {
        if total > 0.998 {
            break;
        }
        let next = weight(k);
        total += 2.0 * next;
        weights.push(next);
    }
    weights.iter().map(|w| (w / total) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Scale = Scale {
        pixel: 1.0,
        averaged: 1,
    };

    fn image(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 3]) -> PixelBuf {
        PixelBuf {
            width,
            height,
            rgb: (0..width * height)
                .flat_map(|i| color(i % width, i / width))
                .collect(),
        }
    }

    fn sharpened(image: &PixelBuf, s: Sharpening, scale: Scale) -> PixelBuf {
        let mut out = image.clone();
        sharpen(&mut out, &s, scale, usize::MAX);
        out
    }

    /// A soft edge from dark to light in the middle.
    fn edge() -> PixelBuf {
        image(60, 20, |x, _| {
            [match x {
                0..28 => 80,
                28 => 95,
                29 => 125,
                30 => 155,
                _ => 170,
            }; 3]
        })
    }

    fn row(image: &PixelBuf) -> Vec<i32> {
        let width = image.width as usize;
        let row = &image.rgb.as_chunks::<3>().0[10 * width..][..width];
        row.iter().map(|p| i32::from(p[0])).collect()
    }

    /// The steepest step, and how far the edge goes past its two sides.
    fn step_and_lines(image: &PixelBuf) -> (i32, i32) {
        let row = row(image);
        let step = row.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        let past = (row.iter().max().unwrap() - 170).max(80 - row.iter().min().unwrap());
        (step, past)
    }

    /// Repeatable, between 0 and 1.
    fn random(x: u32, y: u32) -> f32 {
        let v = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263);
        let v = (v ^ (v >> 13)).wrapping_mul(1_274_126_177);
        ((v ^ (v >> 16)) & 0xffff) as f32 / 65535.0
    }

    #[test]
    fn an_amount_of_0_changes_nothing() {
        let busy = image(70, 50, |x, y| [x as u8 * 3, y as u8 * 5, (x * y) as u8]);
        for (radius, detail, masking) in [(1.0, 25.0, 0.0), (3.0, 100.0, 100.0)] {
            let s = Sharpening {
                amount: 0.0,
                radius,
                detail,
                masking,
            };
            assert!(sharpened(&busy, s, FULL) == busy);
        }
    }

    #[test]
    fn flat_areas_keep_their_level() {
        for level in [0, 3, 128, 255] {
            let flat = image(40, 30, |_, _| [level, 128, 40]);
            for averaged in [1, 4] {
                let scale = Scale {
                    pixel: 4.0,
                    averaged,
                };
                assert!(sharpened(&flat, Sharpening::default(), scale) == flat);
            }
        }
        // Grain gets stronger, but not lighter or darker.
        let grain = image(200, 200, |x, y| [100 + (random(x, y) * 30.0) as u8; 3]);
        let mean = |i: &PixelBuf| i.rgb.iter().map(|&v| f64::from(v)).sum::<f64>() / 120_000.0;
        let after = sharpened(&grain, Sharpening::default(), FULL);
        assert!((mean(&after) - mean(&grain)).abs() < 0.1);
        assert!(after != grain);
    }

    #[test]
    fn an_edge_gets_steeper_without_strong_lines() {
        let (before, _) = step_and_lines(&edge());
        let (after, past) = step_and_lines(&sharpened(&edge(), Sharpening::default(), FULL));
        assert!(after >= before + 5, "{before} {after}");
        assert!((1..=15).contains(&past), "{past}");
        // Not even with everything at its most, at a hard edge.
        let hard = image(60, 20, |x, _| [if x < 30 { 80 } else { 170 }; 3]);
        let most = Sharpening {
            amount: 150.0,
            radius: 3.0,
            ..Sharpening::default()
        };
        let (_, past) = step_and_lines(&sharpened(&hard, most, FULL));
        assert!(past <= 28, "{past}");
    }

    #[test]
    fn each_setting_acts_in_its_direction() {
        let at = |amount, radius, detail| Sharpening {
            amount,
            radius,
            detail,
            masking: 0.0,
        };
        let edge = edge();
        let step = |s| step_and_lines(&sharpened(&edge, s, FULL)).0;
        assert!(step(at(20.0, 1.0, 25.0)) < step(at(40.0, 1.0, 25.0)));
        assert!(step(at(40.0, 1.0, 25.0)) < step(at(80.0, 1.0, 25.0)));
        // A larger radius reaches further from the edge.
        let changed = |s| {
            let after = row(&sharpened(&edge, s, FULL));
            let pairs = after.iter().zip(row(&edge));
            pairs.filter(|(a, b)| (**a - b).abs() >= 2).count()
        };
        assert!(changed(at(40.0, 0.5, 25.0)) < changed(at(40.0, 1.5, 25.0)));
        assert!(changed(at(40.0, 1.5, 25.0)) < changed(at(40.0, 3.0, 25.0)));
        // More detail holds back less at strong edges.
        let past = |s| step_and_lines(&sharpened(&edge, s, FULL)).1;
        assert!(past(at(100.0, 1.0, 0.0)) < past(at(100.0, 1.0, 50.0)));
        assert!(past(at(100.0, 1.0, 50.0)) < past(at(100.0, 1.0, 100.0)));
    }

    /// Low values sharpen edges, high ones grain and texture as well.
    #[test]
    fn detail_brings_out_grain() {
        let grain = image(120, 60, |x, y| [(100.0 + 16.0 * random(x, y)) as u8; 3]);
        let changes = |detail| {
            let s = Sharpening {
                detail,
                ..Sharpening::default()
            };
            let after = sharpened(&grain, s, FULL);
            let pairs = after.rgb.iter().zip(&grain.rgb);
            pairs.map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / 21600.0
        };
        let (none, usual, most) = (changes(0.0), changes(25.0), changes(100.0));
        assert!(most > 3.0, "{most}");
        assert!((0.3..0.7).contains(&(usual / most)), "{usual} {most}");
        assert!(none < 0.7 * usual, "{none} {usual}");
    }

    #[test]
    fn masking_leaves_flat_areas_alone() {
        // Faint grain with an edge in the middle.
        let src = image(120, 60, |x, y| {
            let side = if x < 60 { 80.0 } else { 170.0 };
            [(side + 4.0 * random(x, y)) as u8; 3]
        });
        let changes = |masking, columns: std::ops::Range<u32>| {
            let s = Sharpening {
                masking,
                ..Sharpening::default()
            };
            let after = sharpened(&src, s, FULL);
            let pairs = after.rgb.iter().zip(&src.rgb).enumerate();
            let there = pairs.filter(|(i, _)| columns.contains(&(*i as u32 / 3 % 120)));
            there
                .map(|(_, (a, b))| u32::from(a.abs_diff(*b)))
                .sum::<u32>()
        };
        assert!(changes(0.0, 5..50) > 1000);
        assert!(changes(20.0, 5..50) < changes(0.0, 5..50));
        assert_eq!(changes(100.0, 5..50), 0);
        // The edge is sharpened all the same.
        assert!(changes(100.0, 58..62) * 10 > changes(0.0, 58..62) * 8);
    }

    #[test]
    fn colors_get_no_fringes() {
        let src = image(60, 20, |x, _| match x {
            0..29 => [150, 90, 80],
            29 => [130, 130, 110],
            _ => [90, 170, 140],
        });
        let after = sharpened(&src, Sharpening::default(), FULL);
        assert!(after != src);
        let (after, src) = (after.rgb.as_chunks::<3>().0, src.rgb.as_chunks::<3>().0);
        for (a, b) in after.iter().zip(src) {
            let apart = |p: &[u8; 3]| [0, 1].map(|i| i32::from(p[i]) - i32::from(p[i + 1]));
            assert_eq!(apart(a), apart(b));
        }
        // Red and blue of the same brightness: there is nothing to sharpen.
        let equal = image(
            60,
            20,
            |x, _| {
                if x < 30 { [180, 60, 60] } else { [60, 84, 200] }
            },
        );
        let after = sharpened(&equal, Sharpening::default(), FULL);
        let pairs = after.rgb.iter().zip(&equal.rgb);
        assert!(pairs.map(|(a, b)| a.abs_diff(*b)).max() <= Some(2));
    }

    /// What is sharpened small looks like what was sharpened large.
    #[test]
    fn a_smaller_picture_is_sharpened_like_a_large_one() {
        // How much stronger stripes 8 pixels wide get.
        let strength = |pixel, averaged| {
            let waves = image(160, 40, |x, _| {
                let wave = (x as f32 * std::f32::consts::TAU / 8.0).sin();
                [(128.0 + 40.0 * wave).round() as u8; 3]
            });
            let scale = Scale { pixel, averaged };
            let s = Sharpening {
                detail: 100.0,
                ..Sharpening::default()
            };
            let row = row(&sharpened(&waves, s, scale));
            let row = &row[40..120];
            f64::from(row.iter().max().unwrap() - row.iter().min().unwrap()) / 80.0
        };
        // What a blur of 1 on the sensor takes from them.
        let expected = |pixel: f64| {
            let left = (-2.0 * (std::f64::consts::PI / 8.0 / pixel).powi(2)).exp();
            1.0 + f64::from(STRENGTH) * (1.0 - left)
        };
        for pixel in [1.0, 1.4, 2.0, 4.0] {
            let found = strength(pixel, 1);
            let expected = expected(f64::from(pixel));
            assert!(
                (found - expected).abs() < 0.05,
                "{found} {expected} at {pixel}"
            );
        }
        // Averages take away a little, which comes back.
        assert!(strength(4.0, 4) > strength(4.0, 1) + 0.01);
        assert!(strength(4.0, 4) < strength(4.0, 1) + 0.08);
    }

    #[test]
    fn a_part_is_sharpened_like_the_whole() {
        let color = |x, y| [(random(x, y) * 255.0) as u8, (x * 2) as u8, (y * 3) as u8];
        let s = Sharpening {
            masking: 30.0,
            ..Sharpening::default()
        };
        let whole = sharpened(&image(90, 80, color), s, FULL);
        let part = sharpened(&image(60, 50, |x, y| color(x + 20, y + 10)), s, FULL);
        let at =
            |i: &PixelBuf, x: usize, y: usize| i.rgb.as_chunks::<3>().0[y * i.width as usize + x];
        assert!(whole != image(90, 80, color));
        for y in 12..38 {
            for x in 12..48 {
                assert_eq!(at(&part, x, y), at(&whole, x + 20, y + 10));
            }
        }
    }

    /// Bit by bit, or a picture would show where its strips meet.
    #[test]
    fn strips_give_the_same_picture() {
        let src = image(40, 150, |x, y| {
            [(random(x, y) * 255.0) as u8, (x * 6) as u8, y as u8]
        });
        let large = Sharpening {
            radius: 3.0,
            masking: 30.0,
            ..Sharpening::default()
        };
        let small = Scale {
            pixel: 2.0,
            averaged: 4,
        };
        for (s, scale) in [(large, FULL), (Sharpening::default(), small)] {
            let whole = sharpened(&src, s, scale);
            assert!(whole != src);
            for strip in [0, 1, 20, 37, 75, 149, 150, 151] {
                let mut out = src.clone();
                sharpen(&mut out, &s, scale, strip);
                assert!(out == whole, "{strip}");
            }
        }
    }

    #[test]
    fn tiny_pictures_and_strange_values_work() {
        let values = [f32::NAN, f32::INFINITY, -1e9, 0.0, 1e9];
        for (width, height) in [(1, 1), (1, 30), (30, 1), (2, 2)] {
            let src = image(width, height, |x, y| [(x * 90) as u8, (y * 90) as u8, 7]);
            for v in values {
                let s = Sharpening {
                    amount: v,
                    radius: v,
                    detail: v,
                    masking: v,
                };
                assert_eq!(sharpened(&src, s, FULL).rgb.len(), src.rgb.len());
                let scale = Scale {
                    pixel: v,
                    averaged: 2,
                };
                sharpened(&src, Sharpening::default(), scale);
            }
        }
        sharpen(
            &mut PixelBuf::default(),
            &Sharpening::default(),
            FULL,
            usize::MAX,
        );
    }
}
