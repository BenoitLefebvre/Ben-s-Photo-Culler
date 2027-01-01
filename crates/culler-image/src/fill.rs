//! Fills in the two colors that each pixel of a sensor lacks.
//!
//! This code is our own. It was written from the description in D. Menon,
//! S. Andriani and G. Calvagno, "Demosaicing with directional filtering and a
//! posteriori decision", IEEE Transactions on Image Processing 16 (2007), pages
//! 132 to 141, and differs from it in what [`follow_edges`] says.

use crate::{NEARLY_FULL, SENSOR_BLACK, SENSOR_RANGE, clipped_level};
use std::sync::{Mutex, PoisonError};

/// How many pixels around it count for a pixel: 8 to fill it in, and 3 more for
/// clipped highlights around those. Even, so that squares of 2 x 2 stay whole.
pub(crate) const MARGIN: usize = 12;

/// What the sensor measured in a part of a photo and [`MARGIN`] pixels around it:
/// one balanced color for each pixel, 0 for black and 1 for a full sensor before
/// balancing. The part starts on even numbers.
pub(crate) struct Levels {
    /// With the margins.
    pub width: usize,
    pub values: Vec<f32>,
    /// 0 for red, 1 for green, 2 for blue: the first two pixels of the first row,
    /// then those of the second.
    pub colors: [u8; 4],
}

/// How many rows one thread works on at a time. Even, so that colors start alike in
/// each. Fewer where they are long, since a thread needs memory for all of them.
fn band(width: usize) -> usize {
    const ROWS: usize = 256;
    const LONG: usize = 3072;
    (ROWS * LONG / width.max(LONG)).next_multiple_of(2).max(64)
}

/// All colors of each pixel, without the margins, on the levels of
/// [`crate::SensorBuf`]. A pixel has the same ones in every part that shows it.
/// Clipped highlights are neutral for this white balance.
///
/// `out` has to have room for just that.
pub(crate) fn fill(levels: &mut Levels, multipliers: [f32; 3], threads: usize, out: &mut [u16]) {
    make_clipped_neutral(levels, multipliers);
    let width = levels.width - 2 * MARGIN;
    let height = levels.values.len() / levels.width - 2 * MARGIN;
    assert_eq!(out.len(), width * height * 3);
    let band = band(width);
    let bands = Mutex::new(out.chunks_mut(width * band * 3).enumerate());
    let next = || bands.lock().unwrap_or_else(PoisonError::into_inner).next();
    let work = || {
        while let Some((index, out)) = next() {
            let rows = out.len() / (width * 3) + 2 * MARGIN;
            let start = index * band * levels.width;
            let values = &levels.values[start..start + rows * levels.width];
            follow_edges(values, levels.width, levels.colors, multipliers, out);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads.min(height.div_ceil(band)) {
            scope.spawn(work);
        }
        work();
    });
}

/// Takes balanced colors down to where clipped highlights end, by the rule for
/// averaged ones: as far as the fullest color of a square of 2 x 2 is between
/// nearly full and full. Filling in comes after this, or the color of clipped
/// pixels would run into their neighbors. So that no rim shows, the effect of a
/// square fades out over the next two pixels.
fn make_clipped_neutral(levels: &mut Levels, multipliers: [f32; 3]) {
    /// Of a full square, by how far away a pixel is.
    const EFFECT: [f32; 3] = [1.0, 1.0, 0.5];
    let width = levels.width;
    let limit = clipped_level(multipliers);
    let (columns, rows) = (width / 2, levels.values.len() / width / 2);
    let colors = levels.colors.map(usize::from);
    let bright = colors.map(|c| NEARLY_FULL * multipliers[c]);
    let share = colors.map(|c| if c == 1 { 0.5 } else { 1.0 } / multipliers[c]);

    // How full each square is, for a row of them. `None` if none is.
    let fullness = |values: &[f32], row: usize| -> Option<Vec<f32>> {
        let (upper, lower) = values[2 * row * width..][..2 * width].split_at(width);
        let is_any = |line: &[f32], bright: &[f32]| {
            let mut pairs = line.as_chunks::<2>().0.iter();
            pairs.any(|pair| pair[0] >= bright[0] || pair[1] >= bright[1])
        };
        if !is_any(upper, &bright[..2]) && !is_any(lower, &bright[2..]) {
            return None;
        }
        let squares = upper
            .as_chunks::<2>()
            .0
            .iter()
            .zip(lower.as_chunks::<2>().0);
        let full = squares.map(|(a, b)| {
            let mut level = [0.0; 3];
            for (place, value) in [a[0], a[1], b[0], b[1]].into_iter().enumerate() {
                level[colors[place]] += value * share[place];
            }
            let most = level[0].max(level[1]).max(level[2]);
            ((most - NEARLY_FULL) / (1.0 - NEARLY_FULL)).clamp(0.0, 1.0)
        });
        Some(full.collect())
    };

    // Of three rows of squares, as they were before this.
    let mut near = [None, None, fullness(&levels.values, 0)];
    for row in 0..rows {
        near.rotate_left(1);
        near[2] = match row + 1 < rows {
            true => fullness(&levels.values, row + 1),
            false => None,
        };
        if near.iter().all(Option::is_none) {
            continue;
        }
        for (i, value) in levels.values[2 * row * width..][..2 * width]
            .iter_mut()
            .enumerate()
        {
            let (x, y) = (i % width, i / width);
            if *value <= limit || x / 2 >= columns {
                continue;
            }
            // How far the pixel is from the squares before, at and after its own.
            let far = |at: usize| [at % 2 + 1, 0, 2 - at % 2];
            let mut full = 0.0_f32;
            for (squares, down) in near.iter().zip(far(y)) {
                let Some(squares) = squares else { continue };
                for (k, across) in far(x).into_iter().enumerate() {
                    if let Some(square) = (x / 2 + k).checked_sub(1).and_then(|k| squares.get(k)) {
                        full = full.max(square * EFFECT[across.max(down)]);
                    }
                }
            }
            *value += (limit - *value) * full;
        }
    }
}

/// Fills green in twice, along rows and along columns, and judges afterwards which
/// one is right: the one with which the other colors, less green, change less
/// around the pixel. Red and blue follow through their difference to green.
///
/// Unlike in the paper, both are mixed by how sure that is, since choosing one
/// makes patterns out of noise. And green stays between its two neighbors, which
/// keeps noise and bright rims from growing.
fn follow_edges(v: &[f32], width: usize, colors: [u8; 4], multipliers: [f32; 3], out: &mut [u16]) {
    let height = v.len() / width;
    let color = |x: usize, y: usize| usize::from(colors[(y & 1) * 2 + (x & 1)]);
    // The first column from `from` on, in row `y`, that is not green.
    let first = |from: usize, y: usize| from + usize::from(color(from, y) == 1);
    let steps = [1, width];

    // The measured color less green, at red and blue pixels.
    let less = steps.map(|step| {
        let mut less = vec![0.0_f32; v.len()];
        for y in 2..height - 2 {
            for x in (first(2, y)..width - 2).step_by(2) {
                let i = y * width + x;
                let (a, b) = (v[i - step], v[i + step]);
                let bend = 2.0 * v[i] - v[i - 2 * step] - v[i + 2 * step];
                let green = (a + b) / 2.0 + bend / 4.0;
                less[i] = v[i] - green.max(a.min(b)).min(a.max(b));
            }
        }
        less
    });
    // How much that changes around each pixel, in its own direction.
    let around = [0, 1].map(|way| {
        let (step, less) = (steps[way], &less[way]);
        let mut change = vec![0.0_f32; v.len()];
        let pairs = less.iter().zip(&less[2 * step..]);
        for (change, (a, b)) in change[step..].iter_mut().zip(pairs) {
            *change = (a - b).abs();
        }
        let along = five(&change, 1);
        drop(change);
        five(&along, width)
    });
    // What the way along rows counts, of 1.
    let part: Vec<f32> = (around[0].iter().zip(&around[1]))
        .map(|(row, column)| {
            let (row, column) = ((row + 1e-6).powi(2), (column + 1e-6).powi(2));
            column / (row + column)
        })
        .collect();
    drop(around);
    let mix = |i: usize, row: f32, column: f32| part[i] * row + (1.0 - part[i]) * column;

    // Red and blue, less green.
    let mut apart = [vec![0.0_f32; v.len()], vec![0.0_f32; v.len()]];
    for y in 5..height - 5 {
        let x = first(5, y);
        let apart = &mut apart[color(x, y) / 2];
        for x in (x..width - 5).step_by(2) {
            let i = y * width + x;
            apart[i] = mix(i, less[0][i], less[1][i]);
        }
    }
    // Red at blue pixels and the other way round, along the calmer diagonal.
    for y in 7..height - 7 {
        let x = first(7, y);
        let [red, blue] = &mut apart;
        let (own, other) = match color(x, y) {
            0 => (red, blue),
            _ => (blue, red),
        };
        for x in (x..width - 7).step_by(2) {
            let i = y * width + x;
            let change = |step: usize| {
                (other[i - step] - other[i + step]).abs()
                    + (2.0 * own[i] - own[i - 2 * step] - own[i + 2 * step]).abs()
            };
            let mean = |step: usize| (other[i - step] + other[i + step]) / 2.0;
            let (falls, rises) = (width + 1, width - 1);
            let [fall, rise] = [falls, rises].map(|step| (change(step) + 1e-5).powi(2));
            let falling = rise / (fall + rise);
            other[i] = falling * mean(falls) + (1.0 - falling) * mean(rises);
        }
    }

    let scale = multipliers.map(|m| SENSOR_RANGE / m);
    let inside = width - 2 * MARGIN;
    for (y, out) in out.chunks_exact_mut(inside * 3).enumerate() {
        let y = y + MARGIN;
        for (x, out) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let x = x + MARGIN;
            let i = y * width + x;
            let own = color(x, y);
            let mut pixel;
            if own == 1 {
                let [red, blue] = [0, 1].map(|c| {
                    let a = &apart[c];
                    let row = (a[i - 1] + a[i + 1]) / 2.0;
                    let column = (a[i - width] + a[i + width]) / 2.0;
                    v[i] + mix(i, row, column)
                });
                pixel = [red, v[i], blue];
            } else {
                let green = v[i] - apart[own / 2][i];
                pixel = [green + apart[0][i], green, green + apart[1][i]];
                // Without what rounding does to it.
                pixel[own] = v[i];
            }
            for ((out, value), scale) in out.iter_mut().zip(pixel).zip(scale) {
                // What is below 0 or above the largest number becomes that.
                *out = (value * scale + SENSOR_BLACK + 0.5) as u16;
            }
        }
    }
}

/// Sums of five neighbors, `step` apart.
fn five(values: &[f32], step: usize) -> Vec<f32> {
    let mut out = vec![0.0; values.len()];
    let count = values.len() - 4 * step;
    for (k, out) in out[2 * step..][..count].iter_mut().enumerate() {
        *out = values[k]
            + values[k + step]
            + values[k + 2 * step]
            + values[k + 3 * step]
            + values[k + 4 * step];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUTS: [[u8; 4]; 4] = [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]];

    /// A picture filled in. `value` gives the levels before balancing, for a color
    /// and a place, which can be in the margins.
    fn balanced(
        (width, height): (usize, usize),
        colors: [u8; 4],
        multipliers: [f32; 3],
        value: impl Fn(usize, i32, i32) -> f32,
    ) -> Vec<[u16; 3]> {
        let across = width + 2 * MARGIN;
        let values = (0..across * (height + 2 * MARGIN)).map(|i| {
            let (x, y) = (i % across, i / across);
            let color = usize::from(colors[(y & 1) * 2 + (x & 1)]);
            let (x, y) = (x as i32 - MARGIN as i32, y as i32 - MARGIN as i32);
            value(color, x, y) * multipliers[color]
        });
        let mut levels = Levels {
            width: across,
            values: values.collect(),
            colors,
        };
        let mut out = vec![0; width * height * 3];
        fill(&mut levels, multipliers, 2, &mut out);
        out.as_chunks::<3>().0.to_vec()
    }

    fn filled(
        size: (usize, usize),
        colors: [u8; 4],
        value: impl Fn(usize, i32, i32) -> f32,
    ) -> Vec<[u16; 3]> {
        balanced(size, colors, [1.0; 3], value)
    }

    /// From 0 to 1, without a pattern.
    fn noise(x: i32, y: i32) -> f32 {
        let mixed = (x.wrapping_mul(374_761_393)).wrapping_add(y.wrapping_mul(668_265_263));
        let mixed = (mixed ^ (mixed >> 13)).wrapping_mul(1_274_126_177);
        ((mixed ^ (mixed >> 16)) & 1023) as f32 / 1023.0
    }

    #[test]
    fn flat_colors_and_slopes_stay_exact() {
        for colors in LAYOUTS {
            let flat = filled((33, 21), colors, |c, _, _| [0.1, 0.2, 0.3][c]);
            assert!(flat.iter().all(|&p| p == [8000, 14_000, 20_000]));
            let slope = |x: i32, y: i32| 0.2 + x as f32 * 0.004 + y as f32 * 0.006;
            let found = filled((40, 30), colors, |_, x, y| slope(x, y));
            for (i, pixel) in found.iter().enumerate() {
                let expected = slope(i as i32 % 40, i as i32 / 40) * 60_000.0 + 2000.0;
                for value in pixel {
                    assert!((f32::from(*value) - expected).abs() <= 1.0, "{pixel:?} {i}");
                }
            }
        }
    }

    /// Fine gray lines, as hair is: along each one, brightness must not change.
    #[test]
    fn thin_lines_have_no_dots() {
        // 1 pixel wide, 3 apart.
        let level = |across: i32| 0.1 + 0.3 * f32::from(across.rem_euclid(3) == 0);
        for colors in LAYOUTS {
            for (name, step, found) in [
                ("row", (1, 0), filled((40, 40), colors, |_, _, y| level(y))),
                (
                    "column",
                    (0, 1),
                    filled((40, 40), colors, |_, x, _| level(x)),
                ),
            ] {
                let mut most = 0;
                for y in 0..39 {
                    for x in 0..39 {
                        let (a, b) = (found[y * 40 + x], found[(y + step.1) * 40 + x + step.0]);
                        most = (0..3).fold(most, |most, c| most.max(a[c].abs_diff(b[c])));
                    }
                }
                // The lines are 18,000 brighter than what is between them.
                assert!(most < 1800, "{name} {colors:?}: {most}");
            }
        }
    }

    #[test]
    fn a_diagonal_edge_has_no_stairs() {
        // Soft, as a lens draws it.
        let level = |x: i32, y: i32| 0.1 + 0.6 / (1.0 + (-(x - y) as f32).exp());
        for colors in LAYOUTS {
            let found = filled((40, 40), colors, |_, x, y| level(x, y));
            for y in 0..39 {
                for x in 0..39 {
                    let (a, b) = (found[y * 40 + x], found[(y + 1) * 40 + x + 1]);
                    for c in 0..3 {
                        let apart = a[c].abs_diff(b[c]);
                        assert!(apart < 1500, "{colors:?} {x} {y}: {apart}");
                    }
                }
            }
        }
    }

    #[test]
    fn measured_colors_stay_and_green_is_between_its_neighbors() {
        let value = |x: i32, y: i32| noise(x, y) * 0.9;
        let level = |x: i32, y: i32| (value(x, y) * 60_000.0 + 2000.5) as u16;
        for colors in LAYOUTS {
            let found = filled((50, 40), colors, |_, x, y| value(x, y));
            for (i, pixel) in found.iter().enumerate() {
                let (x, y) = (i as i32 % 50, i as i32 / 50);
                let own = usize::from(colors[((i / 50) & 1) * 2 + (i % 50) % 2]);
                assert_eq!(pixel[own], level(x, y));
                let near = [(-1, 0), (1, 0), (0, -1), (0, 1)].map(|(a, b)| level(x + a, y + b));
                let (low, high) = (near.iter().min().unwrap(), near.iter().max().unwrap());
                let is_between = *low - 1 <= pixel[1] && pixel[1] <= *high + 1;
                assert!(own == 1 || is_between, "{pixel:?} {near:?}");
            }
        }
    }

    /// The same bits, with highlights that are clipped too.
    #[test]
    fn a_part_is_the_same_as_in_the_whole() {
        let size = (300, band(300) + 90);
        let multipliers = [2.0, 1.0, 1.5];
        for colors in LAYOUTS {
            let at = |left: usize, top: usize| {
                move |c: usize, x: i32, y: i32| {
                    let (x, y) = (x + left as i32, y + top as i32);
                    // Areas of it are full.
                    let area = noise(x.div_euclid(16), y.div_euclid(16)) * 1.4;
                    (area + noise(x, y) * 0.2 - c as f32 * 0.1).clamp(-0.01, 1.01)
                }
            };
            let whole = balanced(size, colors, multipliers, at(0, 0));
            for (left, top, width, height) in [
                (0, 0, 1, 1),
                (2, 4, 31, 40),
                (100, 202, 77, 144),
                (6, 250, 294, 13),
            ] {
                let found = balanced((width, height), colors, multipliers, at(left, top));
                for (y, row) in found.chunks_exact(width).enumerate() {
                    let expected = &whole[(y + top) * size.0 + left..][..width];
                    assert!(row == expected, "{colors:?} {left} {top}, row {y}");
                }
            }
        }
    }

    const BALANCES: [[f32; 3]; 4] = [
        [2.0, 1.0, 1.5],
        [1.3, 1.0, 2.8],
        [2.8, 1.0, 1.2],
        [0.8, 1.0, 2.2],
    ];

    /// Balanced colors as parts of where clipped areas end.
    fn seen(pixel: [u16; 3], multipliers: [f32; 3]) -> [f32; 3] {
        let limit = clipped_level(multipliers);
        [0, 1, 2].map(|c| (f32::from(pixel[c]) - 2000.0) / 60_000.0 * multipliers[c] / limit)
    }

    #[test]
    fn a_white_lamp_on_dark_ground_has_no_colored_rim() {
        for colors in LAYOUTS {
            for multipliers in BALANCES {
                // Far brighter than the sensor can tell, and out of focus.
                let light = |x: i32, y: i32| {
                    let far = ((x - 30) as f32).hypot((y - 30) as f32);
                    0.02 + 4.0 / (1.0 + ((far - 12.0) * 1.2).exp())
                };
                let sensor = |c: usize, x: i32, y: i32| (light(x, y) / multipliers[c]).min(1.0);
                let found = balanced((60, 60), colors, multipliers, sensor);
                assert!((seen(found[30 * 60 + 30], multipliers)[1] - 1.0).abs() < 0.001);
                for (i, &pixel) in found.iter().enumerate() {
                    let [red, green, blue] = seen(pixel, multipliers);
                    let most = red.max(green).max(blue);
                    let apart = most - red.min(green).min(blue);
                    let at = (i % 60, i / 60);
                    assert!(apart < 0.08, "{multipliers:?} {at:?}: {red} {green} {blue}");
                }
            }
        }
    }

    /// A sky that gets brighter to one side, blue at first. Where it is clipped it
    /// is white, and on the way there it only gets paler.
    #[test]
    fn a_sky_clips_without_a_line() {
        for colors in LAYOUTS {
            for multipliers in BALANCES {
                let sensor = |c: usize, x: i32, _: i32| {
                    let light = 0.3 + x as f32 * 0.01;
                    (light * [0.6, 0.8, 1.0][c] / multipliers[c]).min(1.0)
                };
                let found = balanced((400, 9), colors, multipliers, sensor);
                let row = &found[4 * 400..][..400];
                let paleness = |pixel: [u16; 3]| {
                    let [red, green, blue] = seen(pixel, multipliers);
                    red.min(green).min(blue) / red.max(green).max(blue)
                };
                assert!(paleness(row[399]) > 0.999);
                for (x, pair) in row.windows(2).enumerate() {
                    let change = paleness(pair[1]) - paleness(pair[0]);
                    assert!(change > -0.02, "{multipliers:?} {x}: {change}");
                    assert!(change < 0.1, "{multipliers:?} {x}: {change}");
                }
            }
        }
    }
}
