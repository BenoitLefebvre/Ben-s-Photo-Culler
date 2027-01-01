//! Color noise: smooths colors but leaves brightness alone.
//!
//! Works on square roots of balanced camera color, where noise is about as
//! strong in dark areas as in bright ones. The distance of each channel from
//! the brightness goes through a guided filter with two leads: the brightness,
//! and that same distance averaged over a few pixels. So colors stop at edges,
//! also where both sides are equally bright.

use super::camera::Balance;
use culler_image::{SENSOR_BLACK, SENSOR_RANGE, SensorBuf};
use rayon::prelude::*;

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

/// The same for a part of a photo whose `noise`, as [`noise_of`] gives it, was
/// measured all over it.
pub(crate) fn smooth_color_beyond(
    src: &SensorBuf,
    reduced: u32,
    balance: &Balance,
    part: Part,
    noise: f64,
) -> Vec<[f32; 3]> {
    smooth(&Source::new(src, balance), reduced, part, STRIP, noise)
}

/// The noise in several parts of a photo together.
pub(crate) fn noise_of(parts: &[(&SensorBuf, Balance)], reduced: u32) -> f64 {
    let samples = parts
        .iter()
        .flat_map(|(src, balance)| Source::new(src, balance).samples(apart(reduced)));
    variance(&samples.collect::<Vec<_>>())
}

/// How far apart pixels are that say how much noise there is.
fn apart(reduced: u32) -> usize {
    if reduced == 1 { 2 } else { 1 }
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
    if part.width == 0 || part.height == 0 {
        return Vec::new();
    }
    let source = Source::new(src, balance);
    let noise = source.noise(apart(reduced));
    smooth(&source, reduced, part, strip, noise)
}

fn smooth(source: &Source, reduced: u32, part: Part, strip: usize, noise: f64) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; part.width * part.height];
    let (width, height) = (source.width, source.height);
    assert!(
        part.left + part.width <= width && part.top + part.height <= height,
        "{part:?} is outside of {width} x {height}"
    );
    let radius = radius(reduced);
    let near = near(reduced);
    // Three times the noise. Without any, the smallest differences count.
    let edge = (3.0 * noise).max(1e-9);
    out.par_chunks_mut(part.width * strip)
        .enumerate()
        .for_each(|(i, out)| {
            let top = part.top + i * strip;
            Window::new(source, &part, radius, near).smooth(top, edge, out);
        });
    out
}

/// The radius of the filter in pixels, 12 on the sensor.
fn radius(reduced: u32) -> usize {
    ((12.0 / reduced.max(1) as f32).round() as usize).max(1)
}

/// The radius of the averages that lead the filter: 1, or as much of the sensor
/// if every pixel was read. Only one of four measured red and one blue then, and
/// with fewer of them their noise would lead the filter.
fn near(reduced: u32) -> usize {
    if reduced == 1 { 3 } else { 1 }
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
    ///
    /// Interpolated pixels resemble their neighbors, which hides much of the
    /// noise. Those 2 `apart` were on the same color of the mosaic and do not.
    fn noise(&self, apart: usize) -> f64 {
        variance(&self.samples(apart))
    }

    fn samples(&self, apart: usize) -> Vec<[f32; 2]> {
        const EVERY: usize = 37;
        let around = |at: usize, size: usize| {
            let first = at.checked_sub(apart).unwrap_or(at);
            (first..size.min(at + apart + 1)).step_by(apart)
        };
        (0..self.pixels.len().div_ceil(EVERY))
            .into_par_iter()
            .map(|i| {
                let (x, y) = (i * EVERY % self.width, i * EVERY / self.width);
                let (mut sums, mut count) = ([0.0; 2], 0.0);
                for y in around(y, self.height) {
                    for x in around(x, self.width) {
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
            .collect()
    }
}

/// From how far samples are from the mean of their neighbors.
fn variance(samples: &[[f32; 2]]) -> f64 {
    let of = |channel: usize| {
        let mut values: Vec<f32> = samples.iter().map(|s| s[channel]).collect();
        let middle = values.len() / 2;
        let (_, median, _) = values.select_nth_unstable_by(middle, f32::total_cmp);
        (f64::from(*median) / 0.6745).powi(2)
    };
    (of(0) + of(1)) / 2.0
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

/// A smoothed color is `[0] * brightness + [1] * itself + [2]`, both averaged
/// over the nearest pixels.
type Plane = [f32; 3];

/// Moves down over a strip. Holds only the rows that the filter reaches, which
/// takes far less memory than the strip.
struct Window<'a> {
    source: &'a Source<'a>,
    radius: usize,
    near: usize,
    /// The columns to work on, and which of them are wanted.
    left: usize,
    wanted: std::ops::Range<usize>,
    colors: Rows<Color>,
    /// Colors averaged over the nearest pixels, which lead the filter.
    leads: Rows<Color>,
    /// Sums of a few rows of colors, for [`Self::lead`].
    columns: Vec<Color>,
    color_sums: Sums<14>,
    /// How red and blue follow from their leads.
    planes: Rows<[Plane; 2]>,
    plane_sums: Sums<6>,
}

impl<'a> Window<'a> {
    fn new(source: &'a Source<'a>, part: &Part, radius: usize, near: usize) -> Window<'a> {
        let margin = 2 * radius + near;
        let left = part.left.saturating_sub(margin);
        let right = (part.left + part.width + margin).min(source.width);
        let (width, rows) = (right - left, 2 * radius + 2);
        Window {
            source,
            radius,
            near,
            left,
            wanted: part.left - left..part.left - left + part.width,
            // Leads look further down and up.
            colors: Rows::new(width, rows + near),
            leads: Rows::new(width, rows),
            columns: vec![[0.0; 3]; width],
            color_sums: Sums::new(width),
            planes: Rows::new(width, rows),
            plane_sums: Sums::new(width),
        }
    }

    /// Fills `out` with the wanted columns of the rows from `top` on.
    fn smooth(mut self, top: usize, edge: f64, out: &mut [[f32; 3]]) {
        let (radius, height) = (self.radius, self.source.height);
        // The first rows that matter, and the next ones to work out.
        let first_line = top.saturating_sub(radius);
        let first_lead = first_line.saturating_sub(radius);
        let (mut line, mut lead) = (first_line, first_lead);
        let mut color = first_lead.saturating_sub(self.near);

        for (i, out) in out.chunks_exact_mut(self.wanted.len()).enumerate() {
            let y = top + i;
            while line < (y + radius + 1).min(height) {
                while lead < (line + radius + 1).min(height) {
                    while color < (lead + self.near + 1).min(height) {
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
                self.plane_sums.add(widened(self.planes.row(line)));
                line += 1;
            }
            if y > first_line + radius {
                let gone = y - radius - 1;
                self.plane_sums.remove(widened(self.planes.row(gone)));
            }

            let pixels = self.colors.row(y).iter().zip(self.leads.row(y));
            let planes = self.plane_sums.means(radius);
            let wanted = pixels.zip(planes).skip(self.wanted.start);
            for (out, ((color, lead), plane)) in out.iter_mut().zip(wanted) {
                let lead = lead.map(f64::from);
                let [red, blue] = [0, 1].map(|i| {
                    let plane = &plane[3 * i..];
                    (plane[0] * lead[0] + plane[1] * lead[1 + i] + plane[2]) as f32
                });
                *out = Source::pixel([color[0], red, blue]);
            }
        }
    }

    fn read(&mut self, y: usize) {
        for (x, color) in self.colors.row_mut(y).iter_mut().enumerate() {
            *color = self.source.color(self.left + x, y);
        }
    }

    /// Averages colors over the nearest pixels, for row `y`.
    fn lead(&mut self, y: usize) {
        let near = self.near;
        let rows = y.saturating_sub(near)..(y + near + 1).min(self.source.height);
        self.columns.fill([0.0; 3]);
        for y in rows.clone() {
            for (sum, color) in self.columns.iter_mut().zip(self.colors.row(y)) {
                *sum = [0, 1, 2].map(|i| sum[i] + color[i]);
            }
        }
        let width = self.columns.len();
        for (x, lead) in self.leads.row_mut(y).iter_mut().enumerate() {
            let columns = x.saturating_sub(near)..(x + near + 1).min(width);
            let count = (rows.len() * columns.len()) as f32;
            let mut sum = [0.0; 3];
            for column in &self.columns[columns] {
                sum = [0, 1, 2].map(|i| sum[i] + column[i]);
            }
            *lead = sum.map(|v| v / count);
        }
    }

    /// Fits a plane from the leads to each color around each pixel of row `y`.
    fn fit(&mut self, y: usize, edge: f64) {
        let means = self.color_sums.means(self.radius);
        for (planes, means) in self.planes.row_mut(y).iter_mut().zip(means) {
            let [light, light_light, ..] = means;
            let a = (light_light - light * light).max(0.0) + edge;
            *planes = [0, 1].map(|i| {
                let [color, own, own_own, own_color, light_own, light_color] =
                    std::array::from_fn(|j| means[2 + 6 * i + j]);
                let b = light_own - light * own;
                let c = (own_own - own * own).max(0.0) + edge;
                let to_light = light_color - light * color;
                let to_own = own_color - own * color;
                // At least the square of `edge`, but for rounding.
                let determinant = (a * c - b * b).max(edge * edge);
                let first = (c * to_light - b * to_own) / determinant;
                let second = (a * to_own - b * to_light) / determinant;
                [first, second, color - first * light - second * own].map(|v| v as f32)
            });
        }
    }
}

/// What [`Window::fit`] needs the means of: brightness and its square, then
/// for red and for blue the color, its lead, and products of these.
fn products(
    colors: &Rows<Color>,
    leads: &Rows<Color>,
    y: usize,
) -> impl Iterator<Item = [f64; 14]> {
    let pixels = colors.row(y).iter().zip(leads.row(y));
    pixels.map(|(color, lead)| {
        let (color, lead) = (color.map(f64::from), lead.map(f64::from));
        let light = lead[0];
        let of = |i: usize| {
            let (color, own) = (color[i], lead[i]);
            [
                color,
                own,
                own * own,
                own * color,
                light * own,
                light * color,
            ]
        };
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (of(1), of(2));
        [light, light * light, a, b, c, d, e, f, g, h, i, j, k, l]
    })
}

fn widened(planes: &[[Plane; 2]]) -> impl Iterator<Item = [f64; 6]> {
    let planes = planes.as_flattened().as_flattened().as_chunks::<6>().0;
    planes.iter().map(|plane| plane.map(f64::from))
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

    /// Neighbors that share most of their noise, as after interpolation.
    #[test]
    fn noise_is_found_and_smoothed_in_interpolated_pixels() {
        let raw = picture(400, 300, 0.02, |_, _| [0.4; 3]);
        let balance = balance();
        // Each color is measured at one pixel of four, and means fill the gaps.
        let mut src = raw.clone();
        for y in 0..300 {
            for x in 0..400 {
                for c in [0, 2] {
                    let (dx, dy) = (x % 2, y % 2);
                    let sum: u32 = [(0, 0), (dx, 0), (0, dy), (dx, dy)]
                        .iter()
                        .map(|(ax, ay)| {
                            let x = (x - dx + 2 * ax).min(398);
                            let y = (y - dy + 2 * ay).min(298);
                            u32::from(raw.rgb[(y * 400 + x) * 3 + c])
                        })
                        .sum();
                    src.rgb[(y * 400 + x) * 3 + c] = (sum / 4) as u16;
                }
            }
        }
        let source = Source::new(&src, &balance);
        let (near, apart) = (source.noise(1).sqrt(), source.noise(2).sqrt());
        // How far the pixels really are from their color, which is gray.
        let variance = |c: usize| {
            let colors = (0..400 * 300).map(|i| source.color(i % 400, i / 400)[c]);
            f64::from(spread(colors)).powi(2)
        };
        let truth = ((variance(1) + variance(2)) / 2.0).sqrt();
        assert!(near < 0.8 * truth, "{near} of {truth}");
        assert!((0.8..1.2).contains(&(apart / truth)), "{apart} of {truth}");

        // And it goes away, although neighbors are alike.
        let after = smooth_color(&src, 1, &balance, whole(&src));
        for channel in [1, 2] {
            let left = f64::from(spread(after.iter().map(|p| parts(p)[channel])));
            assert!(left < 0.08 * truth, "{left} of {truth}");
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

    /// Red and blue of the same brightness: only the colors show the edge.
    #[test]
    fn colors_do_not_bleed_over_an_edge_of_equal_brightness() {
        let pairs = [
            ([0.6, 0.2, 0.2], [0.2, 0.2, 0.6]),
            ([0.55, 0.2, 0.2], [0.15, 0.25, 0.45]),
        ];
        for (left, right) in pairs {
            let src = picture(160, 400, 0.02, |x, _| if x < 80 { left } else { right });
            for reduced in [1, 2, 4] {
                let after = smooth_color(&src, reduced, &balance(), whole(&src));
                let side = |root: [f32; 3]| parts(&root.map(|v| v * v));
                for channel in [1, 2] {
                    let (from, to) = (side(left)[channel], side(right)[channel]);
                    // From the second pixel on, or as far on the sensor.
                    let blurred = if reduced == 1 { 3 } else { 1 };
                    for x in (40..80 - blurred).chain(80 + blurred..120) {
                        let column = after.iter().skip(x).step_by(160);
                        let mean = column.map(|p| parts(p)[channel]).sum::<f32>() / 400.0;
                        let expected = if x < 80 { from } else { to };
                        let wrong = ((mean - expected) / (to - from)).abs();
                        assert!(wrong < 0.05, "{wrong} of the step at {x}, {reduced}");
                    }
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
        let light = mean(&channel(0), 1);
        let covariance = |a: &[f64], b: &[f64]| -> Vec<f64> {
            let (both, a, b) = (mean(&times(a, b), 4), mean(a, 4), mean(b, 4));
            (0..a.len()).map(|j| both[j] - a[j] * b[j]).collect()
        };
        for (i, color) in [(1, red), (2, blue)] {
            let own = mean(&color, 1);
            let (a, b) = (covariance(&light, &light), covariance(&light, &own));
            let c = covariance(&own, &own);
            let (p, q) = (covariance(&light, &color), covariance(&own, &color));
            let around = [mean(&light, 4), mean(&own, 4), mean(&color, 4)];
            let mut planes = [const { Vec::new() }; 3];
            for j in 0..color.len() {
                let (a, b, c) = (a[j] + edge, b[j], c[j] + edge);
                let first = (c * p[j] - b * q[j]) / (a * c - b * b);
                let second = (a * q[j] - b * p[j]) / (a * c - b * b);
                planes[0].push(first);
                planes[1].push(second);
                planes[2].push(around[2][j] - first * around[0][j] - second * around[1][j]);
            }
            let planes = planes.map(|v| mean(&v, 4));
            for (j, pixel) in after.iter().enumerate() {
                let expected = planes[0][j] * light[j] + planes[1][j] * own[j] + planes[2][j];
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
        let balance = balance();
        // Every sensor pixel is only read for crops that are not much longer
        // than 5120 of them. Their filter is wider, so it may take more.
        for (reduced, width, limit) in [
            (1, 5170, 80_000_000),
            (2, 5824, 64_000_000),
            (8, 5824, 64_000_000),
        ] {
            let src = SensorBuf {
                width,
                height: 1,
                rgb: vec![0; width as usize * 3],
            };
            let source = Source::new(&src, &balance);
            let window = Window::new(&source, &whole(&src), radius(reduced), near(reduced));
            let bytes = size_of_val(&window.colors.values[..])
                + size_of_val(&window.leads.values[..])
                + size_of_val(&window.columns[..])
                + size_of_val(&window.planes.values[..])
                + size_of_val(&window.color_sums.columns[..])
                + size_of_val(&window.plane_sums.columns[..]);
            assert!(10 * bytes <= limit, "{bytes} for one thread");
        }
        // Measuring the noise comes first and takes two sets of samples.
        let samples = 5824 * 4368 / 37;
        assert!(samples * (size_of::<[f32; 2]>() + size_of::<f32>()) <= 64_000_000);
    }

    /// A few small parts of a photo say how much noise all of it has.
    #[test]
    #[ignore = "needs CULLER_SAMPLES"]
    fn patches_know_the_noise_of_a_photo() {
        use culler_image::{Frame, raw::RawFile};
        let folder = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES");
        let mut count = 0;
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            let kind = path.extension().unwrap_or_default().to_ascii_lowercase();
            if kind != "cr3" && kind != "raf" {
                continue;
            }
            count += 1;
            let mut raw = RawFile::open(&path).unwrap();
            let [red, green, blue, _] = raw.info().as_shot_mul;
            let white = [red / green, 1.0, blue / green];
            let balance = || Balance::new(white).after(Some(white));
            let frame = raw.info().frame;
            let full = (frame.width, frame.height);
            let places = crate::noise_patches(full);
            let mut read = |place: Frame| raw.piece(place, white, 4).unwrap();
            let patches: Vec<_> = places.into_iter().map(&mut read).collect();
            let patches: Vec<_> = patches.iter().map(|src| (src, balance())).collect();
            let found = noise_of(&patches, 1).sqrt();
            // All of it, in strips.
            let strips = (0..full.1 / 1024).map(|i| Frame {
                left: 0,
                top: i * 1024,
                width: full.0,
                height: 1024,
            });
            let strips: Vec<_> = strips.map(read).collect();
            let strips: Vec<_> = strips.iter().map(|src| (src, balance())).collect();
            let all = noise_of(&strips, 1).sqrt();
            println!("{count}: {found:.5} of {all:.5}, {:.3}", found / all);
            assert!((found / all - 1.0).abs() < 0.05);
        }
        assert!(count > 0);
    }
}
