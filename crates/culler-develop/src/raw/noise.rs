//! Color noise: smooths colors but leaves brightness alone.
//!
//! Works on square roots of balanced camera color, where noise is about as
//! strong in dark areas as in bright ones. The distance of each channel from
//! the brightness goes through a guided filter that the brightness leads, so
//! colors stop at edges.

use super::camera::Balance;
use rayon::prelude::*;

/// The sensor data that the helper sends: 2000 is black, 62000 a full sensor.
/// Stands in for the same type of `culler-image` until that has it.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct SensorBuf {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u16>,
}

pub(crate) const SENSOR_BLACK: f32 = 2000.0;
pub(crate) const SENSOR_RANGE: f32 = 60000.0;

/// A part of a picture, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Part {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
}

/// Rows of balanced camera color, smoothed. Clipped highlights become neutral
/// first, or their color would spread around them. `reduced` is how many
/// sensor pixels each pixel spans. `part` must lie inside `src`; what is
/// around it counts, so parts fit together.
pub(crate) fn smooth_color(
    src: &SensorBuf,
    reduced: u32,
    balance: &Balance,
    part: Part,
) -> Vec<[f32; 3]> {
    smooth_in_strips(src, reduced, balance, part, STRIP)
}

/// Rows that one thread works on.
const STRIP: usize = 256;

fn smooth_in_strips(
    src: &SensorBuf,
    reduced: u32,
    balance: &Balance,
    part: Part,
    strip: usize,
) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; part.width * part.height];
    if out.is_empty() {
        return out;
    }
    let (width, height) = (src.width as usize, src.height as usize);
    assert!(
        part.left + part.width <= width && part.top + part.height <= height,
        "{part:?} is outside of {width} x {height}"
    );
    let source = Source::new(src, balance);
    let radius = radius(reduced);
    // Three times the noise. Without any, the smallest differences count.
    let edge = (3.0 * source.noise()).max(1e-9);
    out.par_chunks_mut(part.width * strip)
        .enumerate()
        .for_each(|(i, out)| {
            let top = part.top + i * strip;
            Window::new(&source, &part, radius).smooth(top, edge, out);
        });
    out
}

/// The radius of the filter in pixels, 12 on the sensor.
fn radius(reduced: u32) -> usize {
    ((12.0 / reduced.max(1) as f32).round() as usize).max(1)
}

/// The picture as square roots of balanced color.
struct Source<'a> {
    pixels: &'a [[u16; 3]],
    width: usize,
    height: usize,
    balance: &'a Balance,
}

/// Brightness, and how far red and blue are from it. Green is then half of
/// that away on the other side, as brightness is `(r + 2g + b) / 4`.
type Color = [f32; 3];

impl<'a> Source<'a> {
    fn new(src: &'a SensorBuf, balance: &'a Balance) -> Source<'a> {
        Source {
            pixels: src.rgb.as_chunks().0,
            width: src.width as usize,
            height: src.height as usize,
            balance,
        }
    }

    fn color(&self, x: usize, y: usize) -> Color {
        let pixel = self.pixels[y * self.width + x];
        let raw = pixel.map(|v| (f32::from(v) - SENSOR_BLACK) / SENSOR_RANGE);
        let [r, g, b] = self.balance.apply(raw).map(|v| v.abs().sqrt().copysign(v));
        let brightness = (r + 2.0 * g + b) / 4.0;
        [brightness, r - brightness, b - brightness]
    }

    /// Back to balanced color.
    fn pixel([brightness, red, blue]: Color) -> [f32; 3] {
        let roots = [red, -(red + blue) / 2.0, blue].map(|v| brightness + v);
        roots.map(|v| v * v.abs())
    }

    /// The variance of the noise in red and blue: how far pixels usually are
    /// from the mean of their neighbors, where edges are too few to matter.
    fn noise(&self) -> f64 {
        const EVERY: usize = 37;
        let samples: Vec<[f32; 2]> = (0..self.pixels.len().div_ceil(EVERY))
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i * EVERY % self.width, i * EVERY / self.width);
                let (mut sums, mut count) = ([0.0; 2], 0.0);
                for y in y.saturating_sub(1)..(y + 2).min(self.height) {
                    for x in x.saturating_sub(1)..(x + 2).min(self.width) {
                        let [_, red, blue] = self.color(x, y);
                        sums = [sums[0] + red, sums[1] + blue];
                        count += 1.0;
                    }
                }
                let [_, red, blue] = self.color(x, y);
                [
                    (red - sums[0] / count).abs(),
                    (blue - sums[1] / count).abs(),
                ]
            })
            .collect();
        let variance = |channel: usize| {
            let mut values: Vec<f32> = samples.iter().map(|s| s[channel]).collect();
            let middle = values.len() / 2;
            let (_, median, _) = values.select_nth_unstable_by(middle, f32::total_cmp);
            (f64::from(*median) / 0.6745).powi(2)
        };
        (variance(0) + variance(1)) / 2.0
    }
}

/// The last few rows of a picture.
struct Rows<T> {
    width: usize,
    count: usize,
    values: Vec<T>,
}

impl<T: Clone + Default> Rows<T> {
    fn new(width: usize, count: usize) -> Rows<T> {
        Rows {
            width,
            count,
            values: vec![T::default(); width * count],
        }
    }

    fn row(&self, y: usize) -> &[T] {
        &self.values[y % self.count * self.width..][..self.width]
    }

    fn row_mut(&mut self, y: usize) -> &mut [T] {
        &mut self.values[y % self.count * self.width..][..self.width]
    }
}

/// Sums over the rows within the radius, for each column. Rows are added and
/// taken away again, for which only 64 bits are exact enough.
struct Sums<const N: usize> {
    columns: Vec<[f64; N]>,
    rows: usize,
}

impl<const N: usize> Sums<N> {
    fn new(width: usize) -> Sums<N> {
        Sums {
            columns: vec![[0.0; N]; width],
            rows: 0,
        }
    }

    fn add(&mut self, row: impl Iterator<Item = [f64; N]>) {
        self.rows += 1;
        for (sum, value) in self.columns.iter_mut().zip(row) {
            for (sum, value) in sum.iter_mut().zip(value) {
                *sum += value;
            }
        }
    }

    fn remove(&mut self, row: impl Iterator<Item = [f64; N]>) {
        self.rows -= 1;
        for (sum, value) in self.columns.iter_mut().zip(row) {
            for (sum, value) in sum.iter_mut().zip(value) {
                *sum -= value;
            }
        }
    }

    /// The mean of the square around each column, cut off at the borders.
    fn means(&self, radius: usize) -> impl Iterator<Item = [f64; N]> {
        let width = self.columns.len();
        let mut sum = [0.0; N];
        for column in &self.columns[..radius.min(width)] {
            sum = std::array::from_fn(|i| sum[i] + column[i]);
        }
        (0..width).map(move |x| {
            if let Some(column) = self.columns.get(x + radius) {
                sum = std::array::from_fn(|i| sum[i] + column[i]);
            }
            if x > radius {
                let column = &self.columns[x - radius - 1];
                sum = std::array::from_fn(|i| sum[i] - column[i]);
            }
            let columns = (x + radius + 1).min(width) - x.saturating_sub(radius);
            let count = (columns * self.rows) as f64;
            sum.map(|v| v / count)
        })
    }
}

/// Moves down over a strip. Holds only the rows that the filter reaches, which
/// takes far less memory than the strip.
struct Window<'a> {
    source: &'a Source<'a>,
    radius: usize,
    /// The columns to work on, and which of them are wanted.
    left: usize,
    wanted: std::ops::Range<usize>,
    colors: Rows<Color>,
    /// Brightness averaged over 3 x 3, which leads the filter.
    leads: Rows<f32>,
    color_sums: Sums<6>,
    /// Smoothed colors are `slope * lead + offset`: slopes, then offsets.
    lines: Rows<[f32; 4]>,
    line_sums: Sums<4>,
}

impl<'a> Window<'a> {
    fn new(source: &'a Source<'a>, part: &Part, radius: usize) -> Window<'a> {
        let margin = 2 * radius + 1;
        let left = part.left.saturating_sub(margin);
        let right = (part.left + part.width + margin).min(source.width);
        let (width, rows) = (right - left, 2 * radius + 2);
        Window {
            source,
            radius,
            left,
            wanted: part.left - left..part.left - left + part.width,
            // Leads look one row further down.
            colors: Rows::new(width, rows + 1),
            leads: Rows::new(width, rows),
            color_sums: Sums::new(width),
            lines: Rows::new(width, rows),
            line_sums: Sums::new(width),
        }
    }

    /// Fills `out` with the wanted columns of the rows from `top` on.
    fn smooth(mut self, top: usize, edge: f64, out: &mut [[f32; 3]]) {
        let (radius, height) = (self.radius, self.source.height);
        // The first rows that matter, and the next ones to work out.
        let first_line = top.saturating_sub(radius);
        let first_lead = first_line.saturating_sub(radius);
        let (mut line, mut lead) = (first_line, first_lead);
        let mut color = first_lead.saturating_sub(1);

        for (i, out) in out.chunks_exact_mut(self.wanted.len()).enumerate() {
            let y = top + i;
            while line < (y + radius + 1).min(height) {
                while lead < (line + radius + 1).min(height) {
                    while color < (lead + 2).min(height) {
                        self.read(color);
                        color += 1;
                    }
                    self.lead(lead);
                    self.color_sums
                        .add(products(&self.colors, &self.leads, lead));
                    lead += 1;
                }
                if line > first_lead + radius {
                    let gone = line - radius - 1;
                    self.color_sums
                        .remove(products(&self.colors, &self.leads, gone));
                }
                self.fit(line, edge);
                self.line_sums.add(widened(self.lines.row(line)));
                line += 1;
            }
            if y > first_line + radius {
                let gone = y - radius - 1;
                self.line_sums.remove(widened(self.lines.row(gone)));
            }

            let pixels = self.colors.row(y).iter().zip(self.leads.row(y));
            let lines = self.line_sums.means(radius);
            let wanted = pixels.zip(lines).skip(self.wanted.start);
            for (out, ((color, &lead), line)) in out.iter_mut().zip(wanted) {
                let [red, blue] = [0, 1].map(|i| (line[i] * f64::from(lead) + line[i + 2]) as f32);
                *out = Source::pixel([color[0], red, blue]);
            }
        }
    }

    fn read(&mut self, y: usize) {
        for (x, color) in self.colors.row_mut(y).iter_mut().enumerate() {
            *color = self.source.color(self.left + x, y);
        }
    }

    /// Averages brightness over 3 x 3 around row `y`.
    fn lead(&mut self, y: usize) {
        let rows = y.saturating_sub(1)..(y + 2).min(self.source.height);
        let width = self.colors.width;
        for x in 0..width {
            let columns = x.saturating_sub(1)..(x + 2).min(width);
            let count = rows.len() * columns.len();
            let sum: f32 = rows
                .clone()
                .flat_map(|y| &self.colors.row(y)[columns.clone()])
                .map(|color| color[0])
                .sum();
            self.leads.row_mut(y)[x] = sum / count as f32;
        }
    }

    /// Fits a line from lead to color around each pixel of row `y`.
    fn fit(&mut self, y: usize, edge: f64) {
        let means = self.color_sums.means(self.radius);
        for (line, means) in self.lines.row_mut(y).iter_mut().zip(means) {
            let [lead, square, red, blue, lead_red, lead_blue] = means;
            let variance = (square - lead * lead).max(0.0) + edge;
            let slopes = [
                (lead_red - lead * red) / variance,
                (lead_blue - lead * blue) / variance,
            ];
            let offsets = [red - slopes[0] * lead, blue - slopes[1] * lead];
            *line = [slopes[0], slopes[1], offsets[0], offsets[1]].map(|v| v as f32);
        }
    }
}

/// What [`Window::fit`] needs the means of.
fn products(colors: &Rows<Color>, leads: &Rows<f32>, y: usize) -> impl Iterator<Item = [f64; 6]> {
    colors
        .row(y)
        .iter()
        .zip(leads.row(y))
        .map(|(color, &lead)| {
            let [_, red, blue] = color.map(f64::from);
            let lead = f64::from(lead);
            [lead, lead * lead, red, blue, lead * red, lead * blue]
        })
}

fn widened(lines: &[[f32; 4]]) -> impl Iterator<Item = [f64; 4]> {
    lines.iter().map(|line| line.map(f64::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BALANCE: [f32; 3] = [1.9, 1.0, 1.5];

    fn balance() -> Balance {
        Balance::new(BALANCE)
    }

    /// Repeatable noise with a spread of 1.
    struct Noise(u64);

    impl Noise {
        fn uniform(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((self.0 >> 40) as f32 + 0.5) / (1_u64 << 24) as f32
        }

        fn next(&mut self) -> f32 {
            let (a, b) = (self.uniform(), self.uniform());
            (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
        }
    }

    /// A picture from square roots of balanced color, with noise in each.
    fn picture(
        width: usize,
        height: usize,
        noise: f32,
        color: impl Fn(usize, usize) -> [f32; 3],
    ) -> SensorBuf {
        let mut random = Noise(7);
        let rgb = (0..width * height)
            .flat_map(|i| {
                let root = color(i % width, i / width).map(|v| v + noise * random.next());
                [0, 1, 2].map(|c| {
                    let v = root[c] * root[c].abs() / BALANCE[c];
                    (v * SENSOR_RANGE + SENSOR_BLACK).round() as u16
                })
            })
            .collect();
        SensorBuf {
            width: width as u32,
            height: height as u32,
            rgb,
        }
    }

    fn whole(src: &SensorBuf) -> Part {
        Part {
            left: 0,
            top: 0,
            width: src.width as usize,
            height: src.height as usize,
        }
    }

    /// Balanced, but not smoothed.
    fn plain(src: &SensorBuf) -> Vec<[f32; 3]> {
        let pixels = src.rgb.as_chunks::<3>().0.iter();
        pixels
            .map(|p| {
                [0, 1, 2].map(|i| (f32::from(p[i]) - SENSOR_BLACK) / SENSOR_RANGE * BALANCE[i])
            })
            .collect()
    }

    /// Brightness, and red and blue minus it, of square roots.
    fn parts(pixel: &[f32; 3]) -> [f32; 3] {
        let [r, g, b] = [0, 1, 2].map(|i| {
            let v = pixel[i];
            v.signum() * v.abs().sqrt()
        });
        let y = (r + 2.0 * g + b) / 4.0;
        [y, r - y, b - y]
    }

    fn spread(values: impl Iterator<Item = f32> + Clone) -> f32 {
        let count = values.clone().count() as f32;
        let mean = values.clone().sum::<f32>() / count;
        (values.map(|v| (v - mean).powi(2)).sum::<f32>() / count).sqrt()
    }

    fn largest_difference(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
        assert_eq!(a.len(), b.len());
        let pairs = a.as_flattened().iter().zip(b.as_flattened());
        pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    }

    /// Edges, slopes and noise.
    fn busy(width: usize, height: usize, noise: f32) -> SensorBuf {
        picture(width, height, noise, |x, y| {
            let slope = 0.3 + 0.3 * x as f32 / width as f32;
            match (x / 23 + y / 31) % 3 {
                0 => [slope, 0.2, 0.3],
                1 => [slope; 3],
                _ => [0.05, slope, 0.6],
            }
        })
    }

    #[test]
    fn color_noise_fades_and_brightness_stays() {
        for reduced in [2, 4, 8] {
            let src = picture(120, 90, 0.02, |_, _| [0.4; 3]);
            let before: Vec<_> = plain(&src).iter().map(parts).collect();
            let after: Vec<_> = smooth_color(&src, reduced, &balance(), whole(&src))
                .iter()
                .map(parts)
                .collect();
            for channel in [1, 2] {
                let of = |p: &[[f32; 3]]| spread(p.iter().map(|p| p[channel]));
                let (before, after) = (of(&before), of(&after));
                assert!(before > 0.015 && after < before / 3.0, "{before} {after}");
            }
            for (a, b) in before.iter().zip(&after) {
                assert!((a[0] - b[0]).abs() < 1e-3, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_picture_without_noise_stays() {
        let src = picture(150, 100, 0.0, |x, y| {
            let v = 0.2 + 0.6 * x as f32 / 150.0 + 0.1 * y as f32 / 100.0;
            [v, 0.8 * v, 0.6 * v]
        });
        let after = smooth_color(&src, 2, &balance(), whole(&src));
        let off = largest_difference(&plain(&src), &after);
        assert!(off < 1e-3, "{off}");
    }

    #[test]
    fn colors_stay_on_their_side_of_an_edge() {
        let (red, gray) = ([0.6, 0.25, 0.2], [0.5; 3]);
        let src = picture(160, 80, 0.02, |x, _| if x < 80 { red } else { gray });
        let after = smooth_color(&src, 2, &balance(), whole(&src));
        let radius = 6;
        let side = |root: [f32; 3]| parts(&root.map(|v| v * v));
        for (i, pixel) in after.iter().enumerate() {
            let x = i % 160;
            let expected = if x < 80 { side(red) } else { side(gray) };
            if x + 2 * radius < 80 || x >= 80 + 2 * radius {
                let found = parts(pixel);
                for c in [1, 2] {
                    assert!((found[c] - expected[c]).abs() < 0.01, "{found:?} at {x}");
                }
            }
        }
    }

    #[test]
    fn strips_do_not_show() {
        for noise in [0.0, 0.02] {
            let src = busy(90, 300, noise);
            for reduced in [1, 4] {
                let smooth =
                    |strip| smooth_in_strips(&src, reduced, &balance(), whole(&src), strip);
                let one = smooth(300);
                for strip in [1, 7, 64, 256, 299] {
                    let off = largest_difference(&one, &smooth(strip));
                    assert!(off < 1e-5, "{off} with strips of {strip}");
                }
            }
        }
    }

    #[test]
    fn a_part_is_the_same_as_in_the_whole() {
        let src = busy(140, 330, 0.02);
        let all = smooth_color(&src, 2, &balance(), whole(&src));
        for (left, top, width, height) in [
            (0, 0, 1, 1),
            (139, 329, 1, 1),
            (37, 41, 60, 280),
            (5, 0, 135, 9),
            (0, 320, 140, 10),
        ] {
            let part = Part {
                left,
                top,
                width,
                height,
            };
            let cut: Vec<_> = (top..top + height)
                .flat_map(|y| &all[y * 140 + left..][..width])
                .copied()
                .collect();
            let off = largest_difference(&cut, &smooth_color(&src, 2, &balance(), part));
            assert!(off < 1e-5, "{off} in {part:?}");
        }
    }

    /// Smoothing must not spread the magenta of clipped white.
    #[test]
    fn gray_beside_clipped_white_stays_gray() {
        let canon = [1935.0 / 1024.0, 1.0, 1572.0 / 1024.0];
        let fuji = [577.0 / 302.0, 1.0, 548.0 / 302.0];
        for multipliers in [canon, fuji] {
            let level = |v: f32| (v * SENSOR_RANGE + SENSOR_BLACK).round() as u16;
            let src = SensorBuf {
                width: 80,
                height: 40,
                rgb: (0..80 * 40)
                    .flat_map(|i| match i % 80 {
                        0..40 => [level(1.0); 3],
                        _ => multipliers.map(|m| level(0.3 / m)),
                    })
                    .collect(),
            };
            let balance = Balance::new(multipliers);
            let after = smooth_color(&src, 2, &balance, whole(&src));
            for (i, pixel) in after.iter().enumerate() {
                let expected = if i % 80 < 40 { 1.0 } else { 0.3 };
                for v in pixel {
                    let off = (v - expected).abs();
                    assert!(off < 1e-3, "{pixel:?} for {expected} at {}", i % 80);
                }
            }
        }
    }

    /// Against the plain formula, worked out pixel by pixel.
    #[test]
    fn the_window_follows_the_formula() {
        let (width, height) = (41, 37);
        let src = busy(width, height, 0.02);
        let after = smooth_color(&src, 3, &balance(), whole(&src));
        let colors: Vec<_> = plain(&src)
            .iter()
            .map(|p| parts(p).map(f64::from))
            .collect();
        let mean = |values: &[f64], radius: usize| -> Vec<f64> {
            (0..values.len())
                .map(|i| {
                    let (x, y) = (i % width, i / width);
                    let (mut sum, mut count) = (0.0, 0.0);
                    for y in y.saturating_sub(radius)..(y + radius + 1).min(height) {
                        for x in x.saturating_sub(radius)..(x + radius + 1).min(width) {
                            sum += values[y * width + x];
                            count += 1.0;
                        }
                    }
                    sum / count
                })
                .collect()
        };
        let channel = |i: usize| -> Vec<f64> { colors.iter().map(|c| c[i]).collect() };
        let times =
            |a: &[f64], b: &[f64]| -> Vec<f64> { a.iter().zip(b).map(|(a, b)| a * b).collect() };
        let noise = |c: &[f64]| {
            let near = mean(c, 1);
            let mut off: Vec<f64> = (0..c.len())
                .step_by(37)
                .map(|i| (c[i] - near[i]).abs())
                .collect();
            off.sort_by(f64::total_cmp);
            (off[off.len() / 2] / 0.6745).powi(2)
        };
        let (red, blue) = (channel(1), channel(2));
        let edge = 3.0 * (noise(&red) + noise(&blue)) / 2.0;
        let lead = mean(&channel(0), 1);
        let around = mean(&lead, 4);
        let squares = mean(&times(&lead, &lead), 4);
        for (i, color) in [(1, red), (2, blue)] {
            let own = mean(&color, 4);
            let both = mean(&times(&lead, &color), 4);
            let slopes: Vec<f64> = (0..own.len())
                .map(|j| {
                    (both[j] - around[j] * own[j]) / (squares[j] - around[j] * around[j] + edge)
                })
                .collect();
            let offsets: Vec<f64> = (0..own.len())
                .map(|j| own[j] - slopes[j] * around[j])
                .collect();
            let (slopes, offsets) = (mean(&slopes, 4), mean(&offsets, 4));
            for (j, pixel) in after.iter().enumerate() {
                let expected = slopes[j] * lead[j] + offsets[j];
                let found = f64::from(parts(pixel)[i]);
                assert!((found - expected).abs() < 1e-4, "{found} {expected} at {j}");
            }
        }
    }

    #[test]
    fn tiny_pictures_and_strange_values_work() {
        for (width, height) in [(1, 1), (1, 40), (40, 1), (2, 3), (5, 5), (37, 2)] {
            let src = picture(width, height, 0.0, |_, _| [0.5, 0.4, 0.3]);
            let after = smooth_color(&src, 1, &balance(), whole(&src));
            let off = largest_difference(&plain(&src), &after);
            assert!(off < 1e-4, "{off} in {width} x {height}");
        }
        let odd = [
            0, 65535, 2000, 1999, 62000, 0, 65535, 0, 65535, 3, 2001, 60000,
        ];
        let src = SensorBuf {
            width: 2,
            height: 2,
            rgb: odd.to_vec(),
        };
        for multipliers in [BALANCE, [f32::NAN, 0.0, -1.0], [1e-3, 1.0, 50.0]] {
            let after = smooth_color(&src, 0, &Balance::new(multipliers), whole(&src));
            assert!(after.as_flattened().iter().all(|v| v.is_finite()));
        }
        let nothing = Part {
            left: 3,
            top: 3,
            width: 0,
            height: 5,
        };
        assert!(smooth_color(&src, 2, &balance(), nothing).is_empty());
        let empty = SensorBuf::default();
        assert!(smooth_color(&empty, 2, &balance(), whole(&empty)).is_empty());
    }

    #[test]
    fn little_memory_is_needed() {
        let src = SensorBuf {
            width: 5824,
            height: 1,
            rgb: vec![0; 5824 * 3],
        };
        let balance = balance();
        let source = Source::new(&src, &balance);
        for reduced in [1, 2, 8] {
            let window = Window::new(&source, &whole(&src), radius(reduced));
            let bytes = size_of_val(&window.colors.values[..])
                + size_of_val(&window.leads.values[..])
                + size_of_val(&window.lines.values[..])
                + size_of_val(&window.color_sums.columns[..])
                + size_of_val(&window.line_sums.columns[..]);
            assert!(10 * bytes <= 64_000_000, "{bytes} for one thread");
        }
        // Measuring the noise comes first and takes two sets of samples.
        let samples = 5824 * 4368 / 37;
        assert!(samples * (size_of::<[f32; 2]>() + size_of::<f32>()) <= 64_000_000);
    }
}
