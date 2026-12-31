//! The CPU version of the develop step.
//!
//! The source already went through the camera's own tone curve, so sliders are
//! adjustments relative to it. White balance is a gain in linear light. The
//! tone curves work on the square root of linear light, close to how bright
//! a tone looks. All sliders rise from black to white, so they never change
//! the order of tones; only a point curve drawn that way can.

use crate::params::{Hsl, Parametric, Params, is_straight};
use culler_image::PixelBuf;
use rayon::prelude::*;

/// Luminance of linear Display P3.
const LUMA: [f32; 3] = [0.22897, 0.69174, 0.07929];

/// The camera's white balance, in Lightroom's units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhitePoint {
    pub kelvin: f32,
    pub tint: Option<f32>,
}

/// Applies the settings to a preview. `as_shot` is the camera's white balance;
/// without it, white balance changes are left out.
pub fn develop_preview(src: &PixelBuf, p: &Params, as_shot: Option<WhitePoint>) -> PixelBuf {
    if p.is_identity() || src.rgb.is_empty() {
        return src.clone();
    }
    let develop = Developer::new(p, as_shot);
    let area = AreaTone::new(src, p, &develop);
    let encode = encode_table();
    let width = src.width as usize;

    let mut rgb = vec![0; src.rgb.len()];
    rgb.par_chunks_exact_mut(width * 3)
        .zip(src.rgb.par_chunks_exact(width * 3))
        .enumerate()
        .for_each(|(y, (out, row))| {
            let gains = area.as_ref().map(|area| area.row(y));
            for (x, (out, pixel)) in out
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(row.as_chunks::<3>().0)
                .enumerate()
            {
                let mut c = develop.exposed(pixel);
                if let Some(gains) = &gains {
                    // Up to where the first channel is full: beyond that, the
                    // others would catch up and the color would fade.
                    let room = c[0].max(c[1]).max(c[2]).recip();
                    let gain = gains.at(x, root_luma(c)).min(room);
                    c = c.map(|v| (v * gain).min(1.0));
                }
                for (out, v) in out.iter_mut().zip(develop.finished(c)) {
                    *out = encode[(v * TABLE_SIZE as f32 + 0.5) as usize];
                }
            }
        });
    PixelBuf {
        width: src.width,
        height: src.height,
        rgb,
    }
}

/// Everything that depends on the settings but not on the picture. Colors
/// passed around are square roots of linear light, 0 to 1.
struct Developer {
    /// From stored levels, with the white balance applied.
    decode: [[f32; 256]; 3],
    exposure: Table,
    tone: Table,
    channels: Option<[Table; 3]>,
    color: Option<ColorEdit>,
}

impl Developer {
    fn new(p: &Params, as_shot: Option<WhitePoint>) -> Developer {
        let white = as_shot
            .filter(|w| w.kelvin.is_finite() && w.kelvin > 0.0)
            .map_or([1.0; 3], |w| white_balance(p, w));
        let gain = p.exposure.clamp(-5.0, 5.0).exp2();
        let curve = PointCurve::new(&p.curve);
        let contrast = unit(p.contrast);
        let (whites, blacks) = (unit(p.whites), unit(p.blacks));
        let has_channels = p.channel_curves.iter().any(|c| !is_straight(c));
        Developer {
            decode: white.map(|gain| {
                std::array::from_fn(|level| (decode(level as f32 / 255.0) * gain).sqrt().min(1.0))
            }),
            exposure: Table::new(|v| expose(v * v, gain).sqrt()),
            tone: Table::on_encoded(|v| {
                let v = v + contrast * v * (1.0 - v) * (2.0 * v - 1.0);
                let v = v + whites * v.powi(3) * (1.0 - v);
                let v = v + blacks * v * (1.0 - v).powi(4);
                curve.at(parametric(v, &p.parametric))
            }),
            channels: has_channels.then(|| {
                [0, 1, 2].map(|i| {
                    let curve = PointCurve::new(&p.channel_curves[i]);
                    Table::on_encoded(|v| curve.at(v))
                })
            }),
            color: ColorEdit::new(p),
        }
    }

    /// White balance and exposure.
    fn exposed(&self, pixel: &[u8; 3]) -> [f32; 3] {
        let c = [0, 1, 2].map(|i| self.decode[i][usize::from(pixel[i])]);
        self.exposure.apply(c)
    }

    /// Everything after the adjustments by area.
    fn finished(&self, c: [f32; 3]) -> [f32; 3] {
        let mut c = self.tone.apply(c);
        if let Some(tables) = &self.channels {
            c = [0, 1, 2].map(|i| tables[i].at(c[i]));
        }
        match &self.color {
            Some(color) => color.apply(c),
            None => c,
        }
    }
}

/// A -100 to 100 slider as -1 to 1.
pub(crate) fn unit(slider: f32) -> f32 {
    (slider / 100.0).clamp(-1.0, 1.0)
}

pub(crate) fn decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn encode(v: f32) -> f32 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// From the square root of linear light to stored levels.
pub(crate) fn encode_table() -> Vec<u8> {
    (0..=TABLE_SIZE)
        .map(|i| i as f32 / TABLE_SIZE as f32)
        .map(|v| (encode(v * v) * 255.0).round() as u8)
        .collect()
}

fn luma(c: [f32; 3]) -> f32 {
    c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]
}

fn root_luma(c: [f32; 3]) -> f32 {
    luma(c.map(|v| v * v)).sqrt()
}

pub(crate) const TABLE_SIZE: usize = 4096;

/// A function from 0..1 to 0..1.
struct Table(Vec<f32>);

impl Table {
    fn new(f: impl Fn(f32) -> f32) -> Table {
        // One more entry than needed, so that interpolating at 1 stays inside.
        let input = |i: usize| (i as f32 / TABLE_SIZE as f32).min(1.0);
        Table(
            (0..=TABLE_SIZE + 1)
                .map(|i| f(input(i)).clamp(0.0, 1.0))
                .collect(),
        )
    }

    /// A curve defined on sRGB encoded values, as Lightroom's are.
    fn on_encoded(f: impl Fn(f32) -> f32) -> Table {
        Table::new(|v| decode(f(encode(v * v)).clamp(0.0, 1.0)).sqrt())
    }

    fn at(&self, v: f32) -> f32 {
        let position = v * TABLE_SIZE as f32;
        let i = position as usize;
        let (low, high) = (self.0[i], self.0[i + 1]);
        low + (high - low) * (position - i as f32)
    }

    /// Applies the curve to the strongest and weakest channel and keeps the
    /// middle one in proportion, which preserves the hue.
    fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let max = c[0].max(c[1]).max(c[2]);
        let min = c[0].min(c[1]).min(c[2]);
        let new_max = self.at(max);
        if max == min {
            return [new_max; 3];
        }
        let new_min = self.at(min);
        let scale = (new_max - new_min) / (max - min);
        c.map(|v| (new_min + (v - min) * scale).clamp(0.0, 1.0))
    }
}

/// Multiplies linear light by `gain` up to a middle tone, then bends towards
/// white so that highlights are neither clipped nor turned gray.
fn expose(v: f32, gain: f32) -> f32 {
    const BEND: f32 = 0.4;
    if gain == 1.0 {
        return v;
    }
    let white = gain.min(1.0).powf(0.3);
    let (from, to) = (BEND * gain.recip().min(1.0), BEND * gain.min(1.0));
    if v <= from {
        return v * gain;
    }
    let t = (v - from) / (1.0 - from);
    let slope = gain * (1.0 - from) / (white - to);
    to + (white - to) * slope * t / (1.0 + (slope - 1.0) * t)
}

/// The four regions of the parametric curve. Each reaches over its
/// neighbor, as in Lightroom.
pub(crate) fn parametric(v: f32, p: &Parametric) -> f32 {
    let mut splits = p.splits.map(|s| (s / 100.0).clamp(0.01, 0.99));
    splits.sort_by(f32::total_cmp);
    [
        (p.shadows, 0.0, splits[1]),
        (p.darks, 0.0, splits[2]),
        (p.lights, splits[0], 1.0),
        (p.highlights, splits[1], 1.0),
    ]
    .into_iter()
    .fold(v, |v, (amount, start, end)| {
        let t = ((v - start) / (end - start)).clamp(0.0, 1.0);
        // The slope of this bump stays below 1, so the curve keeps rising.
        v + unit(amount) * 0.3 * (end - start) * 16.0 * (t * (1.0 - t)).powi(2)
    })
}

/// A smooth curve through points that never overshoots them. With fewer than
/// two points it is a straight line.
pub(crate) struct PointCurve {
    /// Position, value and slope.
    knots: Vec<(f32, f32, f32)>,
}

impl PointCurve {
    pub(crate) fn new(points: &[(f32, f32)]) -> PointCurve {
        let mut points: Vec<_> = points
            .iter()
            .map(|(x, y)| ((x / 255.0).clamp(0.0, 1.0), (y / 255.0).clamp(0.0, 1.0)))
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        points.dedup_by_key(|p| p.0);
        if points.len() < 2 {
            points.clear();
        }
        let slopes: Vec<f32> = points
            .windows(2)
            .map(|w| (w[1].1 - w[0].1) / (w[1].0 - w[0].0))
            .collect();
        let slope_at = |i: usize| match (i.checked_sub(1).map(|i| slopes[i]), slopes.get(i)) {
            // The harmonic mean, or flat where the curve turns around.
            (Some(a), Some(&b)) if a * b > 0.0 => 2.0 * a * b / (a + b),
            (Some(_), Some(_)) | (None, None) => 0.0,
            (Some(a), None) => a,
            (None, Some(&b)) => b,
        };
        let knots = points
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| (x, y, slope_at(i)))
            .collect();
        PointCurve { knots }
    }

    pub(crate) fn at(&self, v: f32) -> f32 {
        let next = self.knots.partition_point(|k| k.0 <= v);
        let (a, b) = match (next.checked_sub(1), self.knots.get(next)) {
            (Some(i), Some(b)) => (self.knots[i], b),
            (None, Some(first)) => return first.1,
            (Some(i), None) => return self.knots[i].1,
            (None, None) => return v,
        };
        let width = b.0 - a.0;
        let t = (v - a.0) / width;
        let (t2, t3) = (t * t, t * t * t);
        a.1 * (2.0 * t3 - 3.0 * t2 + 1.0)
            + a.2 * width * (t3 - 2.0 * t2 + t)
            + b.1 * (3.0 * t2 - 2.0 * t3)
            + b.2 * width * (t3 - t2)
    }
}

/// Lightroom writes +10 for its daylight presets. This stands in for an
/// as-shot tint that is not known.
const USUAL_TINT: f32 = 10.0;

/// Gains in linear light that move the white balance from as-shot to the
/// chosen one, keeping the brightness of gray.
fn white_balance(p: &Params, as_shot: WhitePoint) -> [f32; 3] {
    let as_shot_tint = as_shot.tint.filter(|t| t.is_finite()).unwrap_or(USUAL_TINT);
    let from = light(as_shot.kelvin, as_shot_tint);
    let to = light(
        p.temperature.unwrap_or(as_shot.kelvin),
        p.tint.unwrap_or(as_shot_tint),
    );
    let gains = [0, 1, 2].map(|i| from[i] / to[i]);
    let level = luma(gains);
    gains.map(|g| g / level)
}

/// The color of the light that a temperature and tint describe, in linear
/// Display P3.
fn light(kelvin: f32, tint: f32) -> [f32; 3] {
    let (x, z) = light_xz(kelvin, tint);
    [
        2.493_497 * x - 0.931_383_6 - 0.402_710_8 * z,
        -0.829_489 * x + 1.762_664 + 0.023_624_7 * z,
        0.035_845_8 * x - 0.076_172_4 + 0.956_884_5 * z,
    ]
    // Candle light has next to no blue.
    .map(|v| v.max(0.05))
}

/// The same light as X and Z in CIE XYZ, for a Y of 1. Temperature and tint
/// are limited to what Lightroom offers.
pub(crate) fn light_xz(kelvin: f32, tint: f32) -> (f32, f32) {
    // Krystek's approximation of black body light in CIE 1960 (u, v).
    let black_body = |t: f32| {
        let u = (0.860_117_76 + 1.541_182_5e-4 * t + 1.286_412e-7 * t * t)
            / (1.0 + 8.424_202e-4 * t + 7.081_451_6e-7 * t * t);
        let v = (0.317_398_73 + 4.228_062_5e-5 * t + 4.204_817e-8 * t * t)
            / (1.0 - 2.897_418_2e-5 * t + 1.614_560_5e-7 * t * t);
        (u, v)
    };
    let kelvin = kelvin.clamp(2000.0, 50000.0);
    let (u, v) = black_body(kelvin);
    // Tint moves at a right angle to the line of black bodies, 3000 steps to
    // one unit. A higher tint means greener light, so a more magenta picture.
    let (u2, v2) = black_body(kelvin * 1.01);
    let (du, dv) = (u2 - u, v2 - v);
    let offset = tint.clamp(-150.0, 150.0) / 3000.0 / du.hypot(dv);
    let (u, v) = (u + dv * offset, v - du * offset);

    let scale = 2.0 * u - 8.0 * v + 4.0;
    let (x, y) = (3.0 * u / scale, 2.0 * v / scale);
    (x / y, (1.0 - x - y) / y)
}

/// Highlights and shadows. They follow the brightness of the area around a
/// pixel instead of the pixel itself, so detail keeps its contrast. The area
/// brightness comes from a guided filter on a small copy of the picture: it
/// is smooth, yet follows strong edges, so there are no halos.
struct AreaTone {
    /// Pixels per grid cell.
    cell: usize,
    grid: Grid,
    /// By area brightness: what to multiply square roots of light by.
    gain: Table,
}

/// The largest gain that shadows and highlights can give.
const MAX_GAIN: f32 = 4.0;

/// Area brightness is `slope * pixel brightness + offset`, per grid cell.
struct Grid {
    width: usize,
    cells: Vec<(f32, f32)>,
}

impl AreaTone {
    /// `None` if neither slider is used.
    fn new(src: &PixelBuf, p: &Params, develop: &Developer) -> Option<AreaTone> {
        /// Cells along the longer side. Fixed, so that thumbnails and large
        /// views of a photo look alike.
        const CELLS: usize = 256;
        /// Radius of an area, as a part of the longer side.
        const RADIUS: f32 = 0.02;
        /// Differences in brightness well above the root of this are edges.
        const EDGE: f32 = 0.004;

        let (shadows, highlights) = (unit(p.shadows), unit(p.highlights));
        if shadows == 0.0 && highlights == 0.0 {
            return None;
        }
        let (width, height) = (src.width as usize, src.height as usize);
        let pixels = src.rgb.as_chunks::<3>().0;
        let cell = width.max(height).div_ceil(CELLS);
        let grid_width = width.div_ceil(cell);
        // A few samples per cell are enough.
        let step = cell.div_ceil(4);
        let brightness: Vec<f32> = (0..height.div_ceil(cell) * grid_width)
            .into_par_iter()
            .map(|i| {
                let (left, top) = (i % grid_width * cell, i / grid_width * cell);
                let (mut sum, mut count) = (0.0, 0.0);
                for y in (top..(top + cell).min(height)).step_by(step) {
                    for x in (left..(left + cell).min(width)).step_by(step) {
                        sum += root_luma(develop.exposed(&pixels[y * width + x]));
                        count += 1.0;
                    }
                }
                sum / count
            })
            .collect();

        let long = width.max(height).div_ceil(cell);
        let radius = ((long as f32 * RADIUS).round() as usize).max(1);
        let blur = |values: &[f32]| box_blur(values, grid_width, radius);
        let mean = blur(&brightness);
        let squares: Vec<f32> = brightness.iter().map(|v| v * v).collect();
        let (slopes, offsets): (Vec<f32>, Vec<f32>) = blur(&squares)
            .iter()
            .zip(&mean)
            .map(|(square, mean)| {
                let variance = (square - mean * mean).max(0.0);
                let slope = variance / (variance + EDGE);
                (slope, mean * (1.0 - slope))
            })
            .unzip();
        let cells = blur(&slopes).into_iter().zip(blur(&offsets)).collect();
        Some(AreaTone {
            cell,
            grid: Grid {
                width: grid_width,
                cells,
            },
            gain: Table::new(|v| area_gain(v, shadows, highlights) / MAX_GAIN),
        })
    }

    fn row(&self, y: usize) -> AreaRow<'_> {
        let width = self.grid.width;
        let rows = self.grid.cells.len() / width;
        let (top, bottom, t) = self.between(y, rows);
        let cells = (0..width)
            .map(|x| {
                mix(
                    self.grid.cells[top * width + x],
                    self.grid.cells[bottom * width + x],
                    t,
                )
            })
            .collect();
        AreaRow { area: self, cells }
    }

    /// The two cells whose centres surround a pixel, and how far it is from
    /// the first to the second.
    fn between(&self, pixel: usize, count: usize) -> (usize, usize, f32) {
        let position = (pixel as f32 + 0.5) / self.cell as f32 - 0.5;
        let position = position.clamp(0.0, (count - 1) as f32);
        let first = position as usize;
        (first, (first + 1).min(count - 1), position - first as f32)
    }
}

/// The grid, interpolated for one row of pixels.
struct AreaRow<'a> {
    area: &'a AreaTone,
    cells: Vec<(f32, f32)>,
}

impl AreaRow<'_> {
    fn at(&self, x: usize, brightness: f32) -> f32 {
        let (left, right, t) = self.area.between(x, self.cells.len());
        let (slope, offset) = mix(self.cells[left], self.cells[right], t);
        let around = (slope * brightness + offset).clamp(0.0, 1.0);
        self.area.gain.at(around) * MAX_GAIN
    }
}

fn mix(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// What shadows and highlights do to an area of brightness `v`, as a factor.
fn area_gain(v: f32, shadows: f32, highlights: f32) -> f32 {
    /// Below this, brightness counts as black.
    const BLACK: f32 = 1e-3;
    let v = v.max(BLACK);
    let encoded = encode(v * v);
    // Both bumps have slopes below 1, so tones keep their order. Black and
    // white stay where they are.
    let t = (encoded / 0.65).min(1.0);
    let reach = if shadows > 0.0 { 0.12 } else { 0.08 };
    let lifted = encoded + shadows * reach * 6.75 * t * (1.0 - t).powi(2);
    let t = ((lifted - 0.4) / 0.6).max(0.0);
    let reach = if highlights > 0.0 { 0.12 } else { 0.11 };
    let toned = lifted + highlights * reach * 17.54 * t.powi(3) * (1.0 - t).max(0.0).powf(1.5);
    decode(toned).sqrt() / v
}

/// The mean of the square around each cell, cut off at the borders.
pub(crate) fn box_blur(values: &[f32], width: usize, radius: usize) -> Vec<f32> {
    let across: Vec<f32> = values
        .chunks_exact(width)
        .flat_map(|row| running_mean(row.iter().copied(), radius))
        .collect();
    let columns: Vec<Vec<f32>> = (0..width)
        .map(|x| running_mean(across.iter().skip(x).step_by(width).copied(), radius))
        .collect();
    (0..values.len())
        .map(|i| columns[i % width][i / width])
        .collect()
}

fn running_mean(values: impl Iterator<Item = f32>, radius: usize) -> Vec<f32> {
    let mut sums = vec![0.0_f64];
    for value in values {
        sums.push(sums[sums.len() - 1] + f64::from(value));
    }
    let count = sums.len() - 1;
    (0..count)
        .map(|i| {
            let (from, to) = (i.saturating_sub(radius), (i + radius + 1).min(count));
            ((sums[to] - sums[from]) / (to - from) as f64) as f32
        })
        .collect()
}

/// Vibrance, saturation and the color mixer.
pub(crate) struct ColorEdit {
    saturation: f32,
    vibrance: f32,
    mixer: Option<[Hsl; 8]>,
}

impl ColorEdit {
    pub(crate) fn new(p: &Params) -> Option<ColorEdit> {
        let mixer = p.hsl.map(|h| Hsl {
            hue: unit(h.hue),
            saturation: unit(h.saturation),
            luminance: unit(h.luminance),
        });
        let edit = ColorEdit {
            saturation: unit(p.saturation),
            vibrance: unit(p.vibrance),
            mixer: (mixer != [Hsl::default(); 8]).then_some(mixer),
        };
        let is_used = edit.saturation != 0.0 || edit.vibrance != 0.0 || edit.mixer.is_some();
        is_used.then_some(edit)
    }

    pub(crate) fn apply(&self, mut c: [f32; 3]) -> [f32; 3] {
        let max = c[0].max(c[1]).max(c[2]);
        let min = c[0].min(c[1]).min(c[2]);
        if max == min {
            return c;
        }
        let colorful = 1.0 - min / max;
        let mut strength =
            (1.0 + self.saturation) * (1.0 + self.vibrance * (1.0 - colorful) * (1.0 - colorful));
        let mut brightness = 1.0;
        let mut y = luma(c.map(|v| v * v));
        if let Some(mixer) = &self.mixer {
            let hue = hue(c, max, min);
            let change = mixer_at(mixer, hue);
            c = with_hue(hue + change.hue * 30.0, max, min);
            // Turning the hue changes the brightness; undo that.
            brightness = y / luma(c.map(|v| v * v));
            // Nearly gray pixels have no reliable hue.
            brightness *= (change.luminance * (2.0 * colorful).min(1.0)).exp2();
            strength *= 1.0 + change.saturation;
        }
        let mut linear = c.map(|v| v * v);
        if brightness != 1.0 {
            // Up to where the first channel is full.
            brightness = brightness.min((max * max).recip().max(1.0));
            linear = linear.map(|v| v * brightness);
            y = luma(linear);
        }
        saturate(linear, y, strength).map(f32::sqrt)
    }
}

/// Scales the distance from gray, but no further than the first channel to
/// reach 0 or 1, which would shift the hue.
fn saturate(linear: [f32; 3], y: f32, strength: f32) -> [f32; 3] {
    let max = linear[0].max(linear[1]).max(linear[2]);
    let min = linear[0].min(linear[1]).min(linear[2]);
    let mut strength = strength;
    if strength > 1.0 {
        let room = (y / (y - min).max(1e-6)).min((1.0 - y) / (max - y).max(1e-6));
        strength = strength.min(room.max(1.0));
    }
    linear.map(|v| (y + (v - y) * strength).clamp(0.0, 1.0))
}

/// The hue in degrees.
fn hue(c: [f32; 3], max: f32, min: f32) -> f32 {
    let range = max - min;
    let [r, g, b] = c;
    let sixth = if max == r {
        (g - b) / range
    } else if max == g {
        (b - r) / range + 2.0
    } else {
        (r - g) / range + 4.0
    };
    (sixth * 60.0).rem_euclid(360.0)
}

/// The color with this hue in degrees whose channels span `min` to `max`.
fn with_hue(hue: f32, max: f32, min: f32) -> [f32; 3] {
    let sixth = hue.rem_euclid(360.0) / 60.0;
    [5.0, 3.0, 1.0].map(|shift: f32| {
        let k = (sixth + shift) % 6.0;
        max - (max - min) * k.min(4.0 - k).clamp(0.0, 1.0)
    })
}

/// The mixer settings for a hue, blended between the two nearest colors.
fn mixer_at(mixer: &[Hsl; 8], hue: f32) -> Hsl {
    const CENTRES: [f32; 9] = [0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 275.0, 315.0, 360.0];
    let i = (CENTRES.partition_point(|&c| c <= hue).max(1) - 1).min(7);
    let t = (hue - CENTRES[i]) / (CENTRES[i + 1] - CENTRES[i]);
    let (a, b) = (&mixer[i], &mixer[(i + 1) % 8]);
    let blend = |a: f32, b: f32| a + (b - a) * t;
    Hsl {
        hue: blend(a.hue, b.hue),
        saturation: blend(a.saturation, b.saturation),
        luminance: blend(a.luminance, b.luminance),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{Hsl, Parametric};

    const SKIN: [u8; 3] = [200, 150, 125];

    fn flat(color: [u8; 3]) -> PixelBuf {
        PixelBuf {
            width: 24,
            height: 16,
            rgb: color.repeat(24 * 16),
        }
    }

    /// Every gray level, left to right.
    fn ramp() -> PixelBuf {
        let row: Vec<u8> = (0..=255).flat_map(|v| [v; 3]).collect();
        PixelBuf {
            width: 256,
            height: 16,
            rgb: row.repeat(16),
        }
    }

    fn develop(src: &PixelBuf, p: &Params) -> PixelBuf {
        let out = develop_preview(src, p, None);
        assert_eq!((out.width, out.height), (src.width, src.height));
        assert_eq!(out.rgb.len(), src.rgb.len());
        out
    }

    fn color(src: [u8; 3], p: &Params) -> [u8; 3] {
        develop(&flat(src), p).rgb[..3].try_into().unwrap()
    }

    fn at_kelvin(kelvin: f32) -> Option<WhitePoint> {
        Some(WhitePoint { kelvin, tint: None })
    }

    fn color_at(src: [u8; 3], p: &Params, as_shot: Option<WhitePoint>) -> [f32; 3] {
        let out = develop_preview(&flat(src), p, as_shot);
        [0, 1, 2].map(|i| f32::from(out.rgb[i]))
    }

    fn mean(image: &PixelBuf) -> f64 {
        image.rgb.iter().map(|&v| f64::from(v)).sum::<f64>() / image.rgb.len() as f64
    }

    fn linear(level: u8) -> f32 {
        let v = f32::from(level) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    /// Difference between the strongest and weakest channel.
    fn chroma(c: [u8; 3]) -> u8 {
        c.iter().max().unwrap() - c.iter().min().unwrap()
    }

    fn set(field: fn(&mut Params) -> &mut f32, value: f32) -> Params {
        let mut p = Params::default();
        *field(&mut p) = value;
        p
    }

    type Field = fn(&mut Params) -> &mut f32;

    const TONE: [(&str, Field, f32); 10] = [
        ("exposure", |p| &mut p.exposure, 5.0),
        ("highlights", |p| &mut p.highlights, 100.0),
        ("shadows", |p| &mut p.shadows, 100.0),
        ("whites", |p| &mut p.whites, 100.0),
        ("blacks", |p| &mut p.blacks, 100.0),
        ("curve shadows", |p| &mut p.parametric.shadows, 100.0),
        ("curve darks", |p| &mut p.parametric.darks, 100.0),
        ("curve lights", |p| &mut p.parametric.lights, 100.0),
        ("curve highlights", |p| &mut p.parametric.highlights, 100.0),
        ("contrast", |p| &mut p.contrast, 100.0),
    ];

    #[test]
    fn identity_returns_the_input() {
        let src = ramp();
        assert_eq!(develop(&src, &Params::default()), src);
        // Through the whole pipeline: a tint alone is skipped when the as-shot
        // white balance is unknown, and this saturation is negligible.
        let almost = Params {
            tint: Some(20.0),
            saturation: 0.001,
            ..Params::default()
        };
        for src in [src, flat(SKIN), flat([3, 200, 90])] {
            let out = develop(&src, &almost);
            let close = src
                .rgb
                .iter()
                .zip(&out.rgb)
                .all(|(a, b)| a.abs_diff(*b) <= 1);
            assert!(close);
        }
    }

    #[test]
    fn one_stop_doubles_middle_gray() {
        let out = color([118; 3], &set(|p| &mut p.exposure, 1.0));
        let ratio = linear(out[0]) / linear(118);
        assert!((ratio - 2.0).abs() < 0.1, "{ratio}");
        let out = color([118; 3], &set(|p| &mut p.exposure, -1.0));
        let ratio = linear(out[0]) / linear(118);
        assert!((ratio - 0.5).abs() < 0.025, "{ratio}");
    }

    #[test]
    fn tone_sliders_move_brightness_their_way() {
        let src = ramp();
        for (name, field, _) in &TONE[..9] {
            let up = mean(&develop(&src, &set(*field, 1.0)));
            let more = mean(&develop(
                &src,
                &set(
                    *field,
                    50.0_f32.min(if *name == "exposure" { 2.0 } else { 50.0 }),
                ),
            ));
            let down = mean(&develop(&src, &set(*field, -1.0)));
            let less = mean(&develop(
                &src,
                &set(*field, if *name == "exposure" { -2.0 } else { -50.0 }),
            ));
            let base = mean(&src);
            assert!(less < down && down <= base, "{name}: {less} {down} {base}");
            assert!(more > up && up >= base, "{name}: {more} {up} {base}");
            assert!(
                more - base > 2.0 && base - less > 2.0,
                "{name}: {less} {more}"
            );
        }
    }

    #[test]
    fn contrast_spreads_the_tones() {
        let more = set(|p| &mut p.contrast, 50.0);
        assert!(color([60; 3], &more)[0] < 58 && color([200; 3], &more)[0] > 202);
        let less = set(|p| &mut p.contrast, -50.0);
        assert!(color([60; 3], &less)[0] > 62 && color([200; 3], &less)[0] < 198);
    }

    #[test]
    fn sliders_work_in_their_own_range() {
        let change = |field, value, level: u8| {
            i32::from(color([level; 3], &set(field, value))[0]) - i32::from(level)
        };
        let highlights: Field = |p| &mut p.highlights;
        assert!(change(highlights, -55.0, 200) < -10);
        assert!(change(highlights, -55.0, 40) == 0);
        let shadows: Field = |p| &mut p.shadows;
        assert!(change(shadows, 50.0, 50) > 10);
        assert!(change(shadows, 50.0, 200) == 0);
        let whites: Field = |p| &mut p.whites;
        assert!(change(whites, 50.0, 200) > 3 * change(whites, 50.0, 60));
        let blacks: Field = |p| &mut p.blacks;
        assert!(-change(blacks, -50.0, 40) > 3 * -change(blacks, -50.0, 180));
    }

    #[test]
    fn black_and_white_stay_put_in_ordinary_edits() {
        let p = Params {
            exposure: 0.7,
            contrast: 7.0,
            highlights: -55.0,
            shadows: 50.0,
            whites: 40.0,
            blacks: -15.0,
            ..Params::default()
        };
        let out = develop(&ramp(), &p);
        assert_eq!(out.rgb[0], 0);
        assert!(out.rgb[255 * 3] >= 253);
    }

    #[test]
    fn gray_stays_gray() {
        for (name, field, extreme) in TONE {
            for value in [-extreme, -extreme / 3.0, extreme / 3.0, extreme] {
                let out = develop(&ramp(), &set(field, value));
                let gray = out.rgb.chunks(3).all(|p| p[0] == p[1] && p[1] == p[2]);
                assert!(gray, "{name} {value}");
            }
        }
        let p = Params {
            vibrance: 100.0,
            saturation: 100.0,
            hsl: [Hsl {
                hue: 100.0,
                saturation: 100.0,
                luminance: 100.0,
            }; 8],
            ..Params::default()
        };
        assert_eq!(develop(&ramp(), &p), ramp());
    }

    fn assert_monotonic(p: &Params) {
        let out = develop(&ramp(), p);
        for row in out.rgb.chunks(256 * 3) {
            let levels: Vec<u8> = row.chunks(3).map(|p| p[0]).collect();
            assert!(levels.is_sorted(), "{p:?}: {levels:?}");
        }
    }

    #[test]
    fn output_is_monotonic_at_the_extremes() {
        for (_, field, extreme) in TONE {
            assert_monotonic(&set(field, extreme));
            assert_monotonic(&set(field, -extreme));
        }
        // Every combination of the ten sliders at one end or the other.
        for bits in 0..1 << TONE.len() {
            let mut p = Params::default();
            for (i, (_, field, extreme)) in TONE.iter().enumerate() {
                *field(&mut p) = if bits >> i & 1 == 1 {
                    *extreme
                } else {
                    -extreme
                };
            }
            p.exposure /= 5.0;
            assert_monotonic(&p);
        }
        let steep = Params {
            curve: vec![(0.0, 0.0), (100.0, 20.0), (110.0, 230.0), (255.0, 255.0)],
            ..Params::default()
        };
        assert_monotonic(&steep);
    }

    #[test]
    fn values_beyond_a_slider_are_limited() {
        for (_, field, extreme) in TONE {
            let limit = develop(&ramp(), &set(field, extreme));
            assert_eq!(develop(&ramp(), &set(field, extreme * 50.0)), limit);
        }
    }

    /// Shadows and highlights work on areas, so an edge between a dark and a
    /// bright area must not glow.
    #[test]
    fn no_halo_at_a_strong_edge() {
        let (width, height) = (400, 120);
        let row: Vec<u8> = (0..width)
            .flat_map(|x| [if x < width / 2 { 40 } else { 215 }; 3])
            .collect();
        let src = PixelBuf {
            width: width as u32,
            height,
            rgb: row.repeat(height as usize),
        };
        let p = Params {
            shadows: 60.0,
            highlights: -60.0,
            ..Params::default()
        };
        let out = develop(&src, &p);
        let level = |x: usize| out.rgb[(60 * width + x) * 3];
        assert!(
            level(5) > 50 && level(395) < 205,
            "{} {}",
            level(5),
            level(395)
        );
        for x in 0..200 {
            assert!(
                level(x).abs_diff(level(5)) <= 6,
                "{x}: {} {}",
                level(x),
                level(5)
            );
            assert!(
                level(399 - x).abs_diff(level(395)) <= 6,
                "{x}: {}",
                level(399 - x)
            );
        }
    }

    /// Fine detail keeps its contrast when the area around it is brightened.
    #[test]
    fn shadows_do_not_flatten_detail() {
        let mut src = flat([0; 3]);
        for (i, p) in src.rgb.chunks_mut(3).enumerate() {
            p.fill(if (i % 24 + i / 24) % 2 == 0 { 70 } else { 80 });
        }
        let out = develop(&src, &set(|p| &mut p.shadows, 60.0));
        let (a, b) = (out.rgb[8 * 24 * 3], out.rgb[8 * 24 * 3 + 3]);
        assert!(a > 78, "{a}");
        assert!(b - a >= 10, "{a} {b}");
    }

    #[test]
    fn saturation_moves_color_its_way() {
        let base = chroma(SKIN);
        let at = |v| chroma(color(SKIN, &set(|p| &mut p.saturation, v)));
        assert!(at(-100.0) <= 1, "{}", at(-100.0));
        assert!(at(-20.0) < base && base < at(20.0) && at(20.0) < at(100.0));
        let at = |v| chroma(color(SKIN, &set(|p| &mut p.vibrance, v)));
        assert!(at(-20.0) < base && base < at(20.0) && at(20.0) < at(100.0));
    }

    #[test]
    fn vibrance_favors_muted_colors() {
        let gain = |c: [u8; 3]| {
            let out = color(c, &set(|p| &mut p.vibrance, 50.0));
            f32::from(chroma(out)) / f32::from(chroma(c))
        };
        let (muted, vivid) = (gain([110, 130, 150]), gain([40, 90, 220]));
        assert!(muted > 1.15 && muted > vivid + 0.1, "{muted} {vivid}");
    }

    #[test]
    fn white_balance_is_relative_to_as_shot() {
        let gray = [128; 3];
        let to = |kelvin, tint| Params {
            temperature: Some(kelvin),
            tint: Some(tint),
            ..Params::default()
        };
        let warm = color_at(gray, &to(7000.0, 10.0), at_kelvin(5250.0));
        assert!(warm[0] > 132.0 && warm[2] < 122.0, "{warm:?}");
        let cool = color_at(gray, &to(4000.0, 10.0), at_kelvin(5250.0));
        assert!(cool[0] < 122.0 && cool[2] > 134.0, "{cool:?}");
        let magenta = color_at(gray, &to(5250.0, 40.0), at_kelvin(5250.0));
        assert!(magenta[1] < magenta[0] - 4.0 && magenta[1] < magenta[2] - 4.0);
        for c in [warm, cool, magenta] {
            let luma = 0.23 * c[0] + 0.69 * c[1] + 0.08 * c[2];
            assert!((luma - 128.0).abs() < 4.0, "{c:?}");
        }
        for unknown in [None, at_kelvin(0.0), at_kelvin(f32::NAN)] {
            assert_eq!(color_at(gray, &to(7000.0, 10.0), unknown), [128.0; 3]);
        }
        // The ends of the sliders give usable colors.
        for (kelvin, tint) in [
            (2000.0, -150.0),
            (2000.0, 150.0),
            (50000.0, -150.0),
            (50000.0, 150.0),
        ] {
            let c = color_at(gray, &to(kelvin, tint), at_kelvin(5250.0));
            assert!(c.iter().all(|v| *v > 10.0), "{kelvin} {tint}: {c:?}");
        }
    }

    #[test]
    fn white_balance_at_as_shot_changes_nothing() {
        for tint in [10.0, 23.0, 38.0] {
            let as_shot = Some(WhitePoint {
                kelvin: 5350.0,
                tint: Some(tint),
            });
            let same = Params {
                temperature: Some(5350.0),
                tint: Some(tint),
                ..Params::default()
            };
            for src in [ramp(), flat(SKIN), flat([3, 200, 90])] {
                let out = develop_preview(&src, &same, as_shot);
                let close = src
                    .rgb
                    .iter()
                    .zip(&out.rgb)
                    .all(|(a, b)| a.abs_diff(*b) <= 1);
                assert!(close, "{tint}");
            }
        }
    }

    #[test]
    fn tint_is_relative_to_as_shot_tint() {
        let as_shot = Some(WhitePoint {
            kelvin: 5350.0,
            tint: Some(38.0),
        });
        let green_excess = |tint| {
            let p = Params {
                tint: Some(tint),
                ..Params::default()
            };
            let c = color_at([128; 3], &p, as_shot);
            c[1] - (c[0] + c[2]) / 2.0
        };
        // Above the as-shot tint is magenta, below it green, even where both
        // are above the usual tint.
        assert!(green_excess(60.0) < -3.0, "{}", green_excess(60.0));
        assert!(green_excess(20.0) > 3.0, "{}", green_excess(20.0));
    }

    #[test]
    fn an_unknown_as_shot_tint_stands_for_the_usual_one() {
        let p = Params {
            temperature: Some(7000.0),
            tint: Some(25.0),
            ..Params::default()
        };
        let usual = Some(WhitePoint {
            kelvin: 5250.0,
            tint: Some(10.0),
        });
        let want = color_at(SKIN, &p, usual);
        assert_eq!(color_at(SKIN, &p, at_kelvin(5250.0)), want);
        let broken = Some(WhitePoint {
            kelvin: 5250.0,
            tint: Some(f32::NAN),
        });
        assert_eq!(color_at(SKIN, &p, broken), want);
    }

    #[test]
    fn point_curves_are_followed() {
        let invert = vec![(0.0, 255.0), (255.0, 0.0)];
        let p = Params {
            curve: vec![(0.0, 20.0), (128.0, 150.0), (255.0, 240.0)],
            ..Params::default()
        };
        for (level, want) in [(0, 20), (128, 150), (255, 240)] {
            let got = color([level; 3], &p)[0];
            assert!(got.abs_diff(want) <= 1, "{level}: {got}");
        }
        let p = Params {
            channel_curves: [vec![], vec![], invert],
            ..Params::default()
        };
        let out = color([60, 60, 60], &p);
        assert!(out[0].abs_diff(60) <= 1 && out[1].abs_diff(60) <= 1);
        assert!(out[2].abs_diff(195) <= 1, "{out:?}");
    }

    #[test]
    fn single_point_curve_is_a_straight_line() {
        for curve in [vec![(90.0, 40.0)], vec![(90.0, 40.0), (90.0, 80.0)]] {
            // Contrast, so that the settings as a whole are not skipped.
            let contrast = set(|p| &mut p.contrast, 20.0);
            let p = Params {
                curve,
                ..contrast.clone()
            };
            assert_eq!(develop(&ramp(), &p), develop(&ramp(), &contrast));
        }
    }

    #[test]
    fn shadows_keep_saturated_colors() {
        let ratios = |c: [u8; 3]| [0, 1].map(|i| linear(c[i]) / linear(c[2]));
        for source in [[60, 90, 255], [30, 40, 180]] {
            let out = color(source, &set(|p| &mut p.shadows, 100.0));
            assert!(out[2] >= source[2], "{out:?}");
            for (was, is) in ratios(source).into_iter().zip(ratios(out)) {
                assert!((is / was - 1.0).abs() < 0.08, "{source:?}: {out:?}");
            }
        }
    }

    #[test]
    fn parametric_splits_move_the_regions() {
        let brightened = |splits| {
            let p = Params {
                parametric: Parametric {
                    shadows: 50.0,
                    splits,
                    ..Parametric::default()
                },
                ..Params::default()
            };
            color([120; 3], &p)[0]
        };
        assert!(brightened([40.0, 70.0, 85.0]) > brightened([15.0, 30.0, 60.0]) + 3);
    }

    #[test]
    fn color_mixer_changes_only_its_color() {
        let blue = [60, 90, 200];
        let only = |hsl| {
            let mut p = Params::default();
            p.hsl[5] = hsl;
            p
        };
        let gray = only(Hsl {
            saturation: -100.0,
            ..Hsl::default()
        });
        assert!(chroma(color(blue, &gray)) < 40);
        assert!(
            color(SKIN, &gray)
                .iter()
                .zip(SKIN)
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );

        let dark = only(Hsl {
            luminance: -60.0,
            ..Hsl::default()
        });
        assert!(color(blue, &dark)[2] < 180);
        assert!(
            color(SKIN, &dark)
                .iter()
                .zip(SKIN)
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );

        // Up from blue is purple, down is aqua.
        let hue = |hue| {
            color(
                blue,
                &only(Hsl {
                    hue,
                    ..Hsl::default()
                }),
            )
        };
        assert!(hue(60.0)[0] > blue[0] + 10 && hue(-60.0)[1] > blue[1] + 10);
    }

    #[test]
    fn empty_image_stays_empty() {
        let p = set(|p| &mut p.shadows, 50.0);
        assert_eq!(develop(&PixelBuf::default(), &p), PixelBuf::default());
    }

    /// Fixed numbers, from before RAW photos used the same light.
    #[test]
    fn the_light_of_a_white_balance_stays() {
        let expected = [
            (1000.0, 0.0, [2.187_376_5, 0.709_145_8, 0.108_503_16]),
            (2000.0, 10.0, [2.174_099, 0.718_721, 0.063_308_42]),
            (3000.0, -20.0, [1.643_146_5, 0.852_517_1, 0.429_355_14]),
            (5273.0, 23.0, [1.069_614_8, 1.005_385_2, 0.751_973_6]),
            (9000.0, 200.0, [0.388_058_9, 1.212_175, 0.916_117_37]),
            (60000.0, -150.0, [1.495_827, 0.709_933_46, 2.098_773_5]),
        ];
        for (kelvin, tint, expected) in expected {
            for (found, expected) in light(kelvin, tint).iter().zip(expected) {
                let off: f32 = found - expected;
                assert!(off.abs() < 2e-6, "{found} for {expected} at {kelvin}");
            }
        }
    }
}
