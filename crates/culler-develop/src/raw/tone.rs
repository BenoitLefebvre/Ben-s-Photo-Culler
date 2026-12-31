//! Tone and color in linear ProPhoto, after white balance.
//!
//! One curve takes light to encoded tones between black and white; the sliders
//! bend it. Shadows and highlights are a gain that follows the brightness of
//! the area around a pixel, so that detail keeps its contrast.

use super::camera::LUMA;
use crate::cpu::{ColorEdit, PointCurve, box_blur, decode, encode, parametric, unit};
use crate::params::{Params, is_straight};

/// Everything that depends on the settings but not on the picture.
pub(crate) struct Tone {
    gain_stops: f32,
    /// By area brightness after the gain, in stops.
    area_gain: Table,
    /// From linear to linear, all sliders and curves for the whole picture.
    curve: Table,
    channels: Option<[Table; 3]>,
    /// How far colors move away from gray. The second part is for vibrance
    /// and fades with how colorful they are already.
    strength: (f32, f32),
    mixer: Option<ColorEdit>,
}

impl Tone {
    /// `gain_stops` is the exposure plus the camera's offset. The caller
    /// applies it; here it only tells how bright an area is going to be.
    pub fn new(p: &Params, gain_stops: f32) -> Tone {
        let shadows = unit(p.shadows);
        let highlights = unit(p.highlights);
        let contrast = unit(p.contrast);
        let (whites, blacks) = (unit(p.whites), unit(p.blacks));
        // Only whites above 0 and blacks below were measured. The others are
        // as weak as they must be to keep tones in order.
        let whites = whites * if whites > 0.0 { 0.345 } else { 0.30 };
        let blacks = blacks * if blacks < 0.0 { 0.410 } else { 0.20 };
        let point_curve = PointCurve::new(&p.curve);
        let has_channels = p.channel_curves.iter().any(|c| !is_straight(c));
        let mixer_only = Params {
            hsl: p.hsl,
            ..Params::default()
        };
        Tone {
            gain_stops,
            area_gain: Table::new(|x| {
                let tone = base(x).min(1.0);
                1.231 * shadows * (1.0 - smooth(tone, 0.0, 1.09))
                    + 0.230 * highlights * smooth(tone, 0.493, 1.0)
            }),
            curve: Table::new(|x| {
                let mut y = base(x);
                if y < 1.0 {
                    y += 0.7 * contrast * y * (1.0 - y) * (2.0 * y - 1.0);
                }
                y += whites * y.min(1.0).powi(3);
                y += blacks * (1.0 - y).max(0.0).powi(4);
                let y = parametric(y.clamp(0.0, 1.0), &p.parametric);
                decode(point_curve.at(y).clamp(0.0, 1.0))
            }),
            channels: has_channels.then(|| {
                [0, 1, 2].map(|i| {
                    let curve = PointCurve::new(&p.channel_curves[i]);
                    Table::new(|x| decode(curve.at(encode(x.min(1.0))).clamp(0.0, 1.0)))
                })
            }),
            strength: (1.076 * (1.0 + unit(p.saturation)), 0.6 * unit(p.vibrance)),
            mixer: ColorEdit::new(&mixer_only),
        }
    }

    /// What shadows and highlights add to a pixel, in stops. `area` is the
    /// log2 of the brightness around it, before the gain.
    pub fn area_gain(&self, area: f32) -> f32 {
        self.area_gain.at(area + self.gain_stops)
    }

    /// Everything after the gains, from linear ProPhoto to linear ProPhoto
    /// between 0 and 1.
    pub fn finish(&self, rgb: [f32; 3]) -> [f32; 3] {
        // The curve is flat long before this, and infinity would spoil the sums.
        let rgb = rgb.map(|v| v.max(0.0).min(MAX_LOG.exp2()));
        let max = rgb[0].max(rgb[1]).max(rgb[2]);
        let min = rgb[0].min(rgb[1]).min(rgb[2]);
        let (new_max, new_min) = (self.curve.at(max.log2()), self.curve.at(min.log2()));
        // The curve works on the strongest and weakest channel. The middle one
        // stays in proportion, which preserves the hue.
        let scale = if max > min {
            (new_max - new_min) / (max - min)
        } else {
            0.0
        };
        let mut c = rgb.map(|v| new_min + (v - min) * scale);
        if let Some(tables) = &self.channels {
            c = [0, 1, 2].map(|i| tables[i].at(c[i].log2()));
        }
        c = self.saturated(c);
        if let Some(mixer) = &self.mixer {
            // It works on square roots of Display P3. Colors outside of that
            // could not be shown afterwards either.
            let p3 = times(&PROPHOTO_TO_P3, c).map(|v| v.clamp(0.0, 1.0).sqrt());
            c = times(&P3_TO_PROPHOTO, mixer.apply(p3).map(|v| v * v));
        }
        c.map(|v| v.clamp(0.0, 1.0))
    }

    /// Saturation and vibrance: scales the distance from gray.
    fn saturated(&self, c: [f32; 3]) -> [f32; 3] {
        let max = c[0].max(c[1]).max(c[2]);
        let min = c[0].min(c[1]).min(c[2]);
        if max <= min {
            return c;
        }
        let chroma = (max - min) / max;
        let strength = self.strength.0 * (1.0 + self.strength.1 * (1.0 - chroma));
        let gray = c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2];
        c.map(|v| (gray + (v - gray) * strength).max(0.0))
    }
}

const MIN_LOG: f32 = -14.0;
const MAX_LOG: f32 = 6.0;
const STEPS: usize = 1024;

/// A function of linear light, in equal steps of its log2.
struct Table(Vec<f32>);

impl Table {
    fn new(f: impl Fn(f32) -> f32) -> Table {
        let step = (MAX_LOG - MIN_LOG) / STEPS as f32;
        Table(
            (0..=STEPS)
                .map(|i| f((MIN_LOG + step * i as f32).exp2()))
                .collect(),
        )
    }

    fn at(&self, log: f32) -> f32 {
        let position = (log - MIN_LOG) / (MAX_LOG - MIN_LOG) * STEPS as f32;
        // In this order, a value that is not a number counts as black.
        let position = position.max(0.0).min(STEPS as f32);
        let i = (position as usize).min(STEPS - 1);
        let (low, high) = (self.0[i], self.0[i + 1]);
        low + (high - low) * (position - i as f32)
    }
}

type Matrix = [[f32; 3]; 3];

/// Linear, adapted from D50 to D65 with the Bradford method.
const PROPHOTO_TO_P3: Matrix = [
    [1.632_576, -0.379_772, -0.252_804],
    [-0.153_700, 1.166_703, -0.013_002],
    [0.010_393, -0.062_807, 1.052_414],
];

const P3_TO_PROPHOTO: Matrix = [
    [0.631_687, 0.213_930, 0.154_383],
    [0.083_204, 0.885_865, 0.030_931],
    [-0.001_273, 0.050_755, 0.950_518],
];

fn times(m: &Matrix, v: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn smooth(e: f32, a: f32, b: f32) -> f32 {
    let t = ((e - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Log2, with very dark and very bright limited to what makes a difference.
fn log_brightness(v: f32) -> f32 {
    v.max(2.0_f32.powi(-13)).min(MAX_LOG.exp2()).log2()
}

/// Lightroom's look without any edits: encoded tones up to 1.2, white at 1.
fn base(x: f32) -> f32 {
    let film = |x: f32| (1.0 + (x / 0.18).powf(-1.793)).powf(-0.831);
    let white = film(0.18 * 5.868_f32.exp2());
    (encode(film(x) / white) + 0.043).min(1.2)
}

/// Brightness of the area around each pixel of a small copy, log2. It comes
/// from a guided filter: smooth, yet it follows strong edges, so there are no
/// halos.
pub(crate) struct Area {
    /// Pixels per cell.
    cell: usize,
    /// Of the picture, in pixels.
    size: (usize, usize),
    /// Cells in a row.
    columns: usize,
    /// Area brightness is `slope * pixel brightness + offset`, all log2.
    cells: Vec<(f32, f32)>,
}

impl Area {
    /// `brightness` is linear, row by row. More than 512 pixels along the
    /// longer side are averaged down to that.
    pub fn new(brightness: &[f32], width: usize) -> Area {
        /// Cells along the longer side.
        const CELLS: usize = 512;
        /// Radius of an area, as a part of the longer side.
        const RADIUS: f32 = 0.02;
        /// Differences well above the root of this, in stops, are edges.
        const EDGE: f32 = 0.25;

        let height = brightness.len().checked_div(width).unwrap_or(0);
        if height == 0 {
            return Area {
                cell: 1,
                size: (1, 1),
                columns: 1,
                cells: vec![(1.0, 0.0)],
            };
        }
        let cell = width.max(height).div_ceil(CELLS);
        let (columns, rows) = (width.div_ceil(cell), height.div_ceil(cell));
        let logs: Vec<f32> = (0..rows * columns)
            .map(|i| {
                let (left, top) = (i % columns * cell, i / columns * cell);
                let (right, bottom) = ((left + cell).min(width), (top + cell).min(height));
                let sum: f32 = (top..bottom)
                    .flat_map(|y| &brightness[y * width..][left..right])
                    .map(|&v| log_brightness(v))
                    .sum();
                sum / ((right - left) * (bottom - top)) as f32
            })
            .collect();

        let radius = ((columns.max(rows) as f32 * RADIUS).round() as usize).max(1);
        let blur = |values: &[f32]| box_blur(values, columns, radius);
        let mean = blur(&logs);
        let squares: Vec<f32> = logs.iter().map(|v| v * v).collect();
        let (slopes, offsets): (Vec<f32>, Vec<f32>) = blur(&squares)
            .iter()
            .zip(&mean)
            .map(|(square, mean)| {
                let variance = (square - mean * mean).max(0.0);
                let slope = variance / (variance + EDGE);
                (slope, mean * (1.0 - slope))
            })
            .unzip();
        Area {
            cell,
            size: (width, height),
            columns,
            cells: blur(&slopes).into_iter().zip(blur(&offsets)).collect(),
        }
    }

    /// Around a pixel whose own linear brightness is `own`. `u` and `v` are
    /// its place as fractions of the width and height.
    pub fn at(&self, u: f32, v: f32, own: f32) -> f32 {
        // The two cells whose centers surround the place, and how far it is
        // from the first to the second.
        let between = |part: f32, size: usize, count: usize| {
            let position = part * size as f32 / self.cell as f32 - 0.5;
            let position = position.max(0.0).min((count - 1) as f32);
            let first = position as usize;
            (first, (first + 1).min(count - 1), position - first as f32)
        };
        let (left, right, across) = between(u, self.size.0, self.columns);
        let (top, bottom, down) = between(v, self.size.1, self.cells.len() / self.columns);
        let mix =
            |a: (f32, f32), b: (f32, f32), t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let row = |y: usize| {
            let cells = &self.cells[y * self.columns..];
            mix(cells[left], cells[right], across)
        };
        let (slope, offset) = mix(row(top), row(bottom), down);
        slope * log_brightness(own) + offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{Hsl, Parametric};
    use crate::raw::camera::{Camera, CameraColor, camera};
    use crate::raw::noise::{Part, SENSOR_BLACK, SENSOR_RANGE, SensorBuf, smooth_color};

    type Field = fn(&mut Params) -> &mut f32;

    const TONES: [(&str, Field); 6] = [
        ("contrast", |p| &mut p.contrast),
        ("highlights", |p| &mut p.highlights),
        ("shadows", |p| &mut p.shadows),
        ("whites", |p| &mut p.whites),
        ("blacks", |p| &mut p.blacks),
        ("lights", |p| &mut p.parametric.lights),
    ];

    fn set(field: Field, value: f32) -> Params {
        let mut p = Params::default();
        *field(&mut p) = value;
        p
    }

    fn brightness(c: [f32; 3]) -> f32 {
        c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]
    }

    /// A picture of one color, through both gains and the rest.
    fn develop(rgb: [f32; 3], p: &Params, gain_stops: f32) -> [f32; 3] {
        develop_in(brightness(rgb), rgb, p, gain_stops)
    }

    /// The same, with the brightness of the area given.
    fn develop_in(own: f32, rgb: [f32; 3], p: &Params, gain_stops: f32) -> [f32; 3] {
        let tone = Tone::new(p, gain_stops);
        let around = Area::new(&[own], 1).at(0.5, 0.5, own);
        let gain = (gain_stops + tone.area_gain(around)).exp2();
        tone.finish(rgb.map(|v| v * gain))
    }

    fn gray(level: f32, p: &Params) -> f32 {
        develop([level; 3], p, 0.0)[1]
    }

    fn chroma(c: [f32; 3]) -> f32 {
        let max = c[0].max(c[1]).max(c[2]);
        (max - c[0].min(c[1]).min(c[2])) / max
    }

    #[test]
    fn the_base_curve_has_the_measured_tones() {
        let expected = [
            (-8.0_f32, 0.046),
            (-6.0, 0.069),
            (-4.0, 0.176),
            (-2.0, 0.422),
            (0.0, 0.818),
            (1.0, 0.955),
            (2.0, 1.0),
        ];
        for (stops, tone) in expected {
            let light = 0.18 * stops.exp2();
            let found = base(light).min(1.0);
            assert!((found - tone).abs() < 0.002, "{found} at {stops}");
            let found = encode(gray(light, &Params::default()));
            assert!((found - tone).abs() < 0.002, "{found} at {stops}, whole");
        }
        assert!(base(0.0) >= 0.0 && base(1e6) <= 1.2);
    }

    /// The levels come from the study's own program, without light in the
    /// corners. They also check the colors of the camera
    /// and the order of the steps.
    #[test]
    fn levels_match_the_study() {
        const UNCORRECTED: Matrix = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let canon = (
            camera("EOS R5 Mark II").unwrap(),
            [1935.0 / 1024.0, 1.0, 1572.0 / 1024.0],
            [
                [0.9396, -0.2598, -0.1207],
                [-0.4408, 1.2296, 0.2369],
                [-0.0505, 0.1575, 0.6077],
            ],
        );
        let fuji = (
            camera("GFX100S II").unwrap(),
            [577.0 / 302.0, 1.0, 548.0 / 302.0],
            [
                [1.2806, -0.5779, -0.1110],
                [-0.3546, 1.1507, 0.2318],
                [-0.0177, 0.0996, 0.5715],
            ],
        );
        let gray = |multipliers: [f32; 3], level: f32| multipliers.map(|m| level / m);
        let (a, b) = ([0.05, 0.12, 0.10], [0.10, 0.08, 0.03]);
        let edits = [
            Params::default(),
            set(|p| &mut p.exposure, 1.0),
            set(|p| &mut p.shadows, 100.0),
            Params {
                exposure: 0.7,
                contrast: 6.0,
                highlights: -70.0,
                shadows: 50.0,
                whites: 20.0,
                blacks: -20.0,
                vibrance: 15.0,
                saturation: -3.0,
                ..Params::default()
            },
        ];
        #[rustfmt::skip]
        let expected = [
            (&canon, gray(canon.1, 0.02), [[46; 3], [72; 3], [77; 3], [75; 3]]),
            (&canon, gray(canon.1, 0.18), [[170; 3], [219; 3], [192; 3], [216; 3]]),
            (&canon, a, [[112, 132, 164], [166, 184, 215], [147, 167, 200], [163, 184, 222]]),
            (&canon, b, [[192, 115, 57], [249, 156, 95], [231, 142, 79], [254, 156, 86]]),
            (&fuji, gray(fuji.1, 0.18), [[137; 3], [190; 3], [170; 3], [189; 3]]),
            (&fuji, a, [[76, 94, 145], [121, 140, 199], [115, 134, 193], [122, 145, 211]]),
            (&fuji, b, [[152, 86, 63], [211, 126, 98], [204, 120, 93], [223, 129, 97]]),
        ];
        for (&(camera, multipliers, matrix), pixel, levels) in expected {
            let color = CameraColor::new(camera, multipliers, matrix, None, None);
            // The study measured areas before the camera's correction.
            let plain = Camera {
                correction: UNCORRECTED,
                ..*camera
            };
            let plain = CameraColor::new(&plain, multipliers, matrix, None, None);
            let level = |v: f32| (v * SENSOR_RANGE + SENSOR_BLACK).round() as u16;
            let src = SensorBuf {
                width: 8,
                height: 8,
                rgb: pixel.map(level).repeat(64),
            };
            let part = Part {
                left: 3,
                top: 3,
                width: 1,
                height: 1,
            };
            let pixel = smooth_color(&src, 2, color.balance(), part)[0];
            let own = brightness(plain.apply(pixel));
            for (p, levels) in edits.iter().zip(levels) {
                let c = develop_in(own, color.apply(pixel), p, p.exposure + camera.offset);
                let p3 = times(&PROPHOTO_TO_P3, c).map(|v| encode(v.clamp(0.0, 1.0)) * 255.0);
                for (found, level) in p3.iter().zip(levels) {
                    let off = (found - level as f32).abs();
                    assert!(off < 1.0, "{p3:?} for {levels:?}");
                }
            }
        }
    }

    /// A gray ramp from 2^-12 to 2^2, encoded, after checking its order.
    fn ordered_ramp(p: &Params) -> Vec<f32> {
        let tone = Tone::new(p, 0.0);
        let ramp: Vec<f32> = (0..512)
            .map(|i| -12.0 + 14.0 * i as f32 / 511.0)
            .map(|log| tone.finish([(log + tone.area_gain(log)).exp2(); 3])[1])
            .map(encode)
            .collect();
        assert!(ramp.windows(2).all(|w| w[0] <= w[1]), "{p:?}");
        ramp
    }

    #[test]
    fn tones_keep_their_order_at_the_extremes() {
        // Every slider at an end or untouched.
        for combination in 0..3_usize.pow(TONES.len() as u32) {
            let mut p = Params::default();
            for (i, (_, field)) in TONES.iter().enumerate() {
                let choice = combination / 3_usize.pow(i as u32) % 3;
                *field(&mut p) = [0.0, -100.0, 100.0][choice];
            }
            let ramp = ordered_ramp(&p);
            // Not all one tone either.
            assert!(ramp[511] - ramp[0] > 0.3, "{p:?}");
        }
    }

    #[test]
    fn curves_keep_the_order_of_tones() {
        let curves = [
            vec![],
            // Soft, steep in the middle, and faded.
            vec![(0.0, 0.0), (64.0, 50.0), (190.0, 205.0), (255.0, 255.0)],
            vec![(0.0, 0.0), (120.0, 5.0), (135.0, 250.0), (255.0, 255.0)],
            vec![(0.0, 40.0), (128.0, 128.0), (255.0, 215.0)],
        ];
        // The parametric sliders at their ends, and the others all down, up,
        // or untouched.
        for ends in 0..16 {
            let end = |i: usize| if ends >> i & 1 == 0 { -100.0 } else { 100.0 };
            for others in [0.0, -100.0, 100.0] {
                for curve in &curves {
                    let mut p = Params {
                        parametric: Parametric {
                            shadows: end(0),
                            darks: end(1),
                            lights: end(2),
                            highlights: end(3),
                            ..Parametric::default()
                        },
                        curve: curve.clone(),
                        ..Params::default()
                    };
                    for (_, field) in &TONES[..5] {
                        *field(&mut p) = others;
                    }
                    let ramp = ordered_ramp(&p);
                    assert!(ramp[511] > ramp[0], "{p:?}");
                }
            }
        }
        // Each parametric slider alone.
        for field in [
            (|p| &mut p.parametric.shadows) as Field,
            |p| &mut p.parametric.darks,
            |p| &mut p.parametric.highlights,
        ] {
            for value in [-100.0, 100.0] {
                let ramp = ordered_ramp(&set(field, value));
                assert!(ramp[511] - ramp[0] > 0.3, "{value}");
            }
        }
    }

    #[test]
    fn gray_stays_gray() {
        let mut p = set(|p| &mut p.saturation, 100.0);
        p.vibrance = 100.0;
        p.contrast = 40.0;
        p.hsl = [Hsl {
            hue: 100.0,
            saturation: 100.0,
            luminance: 100.0,
        }; 8];
        for p in [Params::default(), p] {
            for i in 0..100 {
                let c = develop([(-14.0 + 0.2 * i as f32).exp2(); 3], &p, 0.0);
                assert!(c.iter().all(|v| (v - c[0]).abs() < 1e-4), "{c:?}");
            }
        }
    }

    #[test]
    fn no_saturation_gives_gray() {
        let p = set(|p| &mut p.saturation, -100.0);
        for color in [[0.3, 0.1, 0.05], [0.0, 0.4, 0.9], [2.0, 0.0, 0.0]] {
            let c = develop(color, &p, 0.0);
            assert!(c.iter().all(|v| (v - c[0]).abs() < 1e-4), "{c:?}");
        }
    }

    #[test]
    fn tone_sliders_move_brightness_in_their_direction() {
        let none = Params::default();
        let (dark, bright) = (0.01, 0.2);
        for (name, field) in TONES {
            let level = if ["shadows", "blacks"].contains(&name) {
                dark
            } else {
                bright
            };
            let (less, more) = (set(field, -60.0), set(field, 60.0));
            let steps = [&less, &none, &more].map(|p| gray(level, p));
            assert!(steps.is_sorted_by(|a, b| a < b), "{name}: {steps:?}");
        }
        // Contrast works the other way in dark tones.
        let more = set(|p| &mut p.contrast, 60.0);
        assert!(gray(dark, &more) < gray(dark, &none));
        // Highlights leave dark tones alone.
        let less = set(|p| &mut p.highlights, -100.0);
        assert_eq!(gray(dark, &less), gray(dark, &none));
    }

    #[test]
    fn color_sliders_move_color_in_their_direction() {
        let (pale, strong) = ([0.10, 0.08, 0.07], [0.10, 0.03, 0.01]);
        let change = |p: &Params, c| {
            chroma(develop(c, p, 0.0)) / chroma(develop(c, &Params::default(), 0.0))
        };
        for field in [
            (|p| &mut p.saturation) as Field,
            |p| &mut p.vibrance,
            |p| &mut p.hsl[0].saturation,
        ] {
            // The mixer's orange is needed too, as skin lies between.
            let with = |v| {
                let mut p = set(field, v);
                p.hsl[1].saturation = p.hsl[0].saturation;
                p
            };
            assert!(change(&with(40.0), pale) > 1.02);
            assert!(change(&with(-40.0), pale) < 0.98);
        }
        let vibrance = set(|p| &mut p.vibrance, 60.0);
        assert!(change(&vibrance, pale) > change(&vibrance, strong) + 0.05);
    }

    #[test]
    fn the_mixer_works_on_its_own_colors_only() {
        let (red, blue) = ([0.12, 0.05, 0.03], [0.02, 0.05, 0.15]);
        let none = Params::default();
        let mut p = Params::default();
        p.hsl[0].luminance = -80.0;
        p.hsl[1].luminance = -80.0;
        let level = |c, p: &Params| brightness(develop(c, p, 0.0));
        assert!(level(red, &p) < 0.8 * level(red, &none));
        // As shown: the mixer drops what Display P3 cannot hold.
        let shown =
            |p: &Params| times(&PROPHOTO_TO_P3, develop(blue, p, 0.0)).map(|v| v.clamp(0.0, 1.0));
        let (a, b) = (shown(&p), shown(&none));
        for (a, b) in a.iter().zip(b) {
            assert!((a - b).abs() < 1e-3, "{a} {b}");
        }
        let mut p = Params::default();
        p.hsl[0].hue = 100.0;
        p.hsl[1].hue = 100.0;
        let yellower = develop(red, &p, 0.0);
        let before = develop(red, &none, 0.0);
        assert!(yellower[1] / yellower[0] > 1.1 * before[1] / before[0]);
    }

    #[test]
    fn curves_act() {
        let light = 0.18 * 0.25;
        let before = encode(gray(light, &Params::default()));
        let p = Params {
            parametric: Parametric {
                darks: 80.0,
                ..Parametric::default()
            },
            ..Params::default()
        };
        assert!(encode(gray(light, &p)) > before + 0.05);
        // A straight line from half to full.
        let p = Params {
            curve: vec![(0.0, 127.5), (255.0, 255.0)],
            ..Params::default()
        };
        let after = encode(gray(light, &p));
        assert!((after - (0.5 + before / 2.0)).abs() < 0.002, "{after}");
        let mut p = Params::default();
        p.channel_curves[2] = vec![(0.0, 0.0), (255.0, 127.5)];
        let c = develop([light; 3], &p, 0.0).map(encode);
        assert!((c[2] - before / 2.0).abs() < 0.03, "{c:?}");
        assert!(c[0] > c[2] + 0.1 && (c[0] - c[1]).abs() < 0.05, "{c:?}");
    }

    #[test]
    fn edges_have_no_halo() {
        let (width, height) = (400, 300);
        // Edges of 1, 2, 3, about 5 and about 8 stops.
        for (dark, bright) in [
            (0.05, 0.1),
            (0.05, 0.2),
            (0.05, 0.4),
            (0.01, 0.3),
            (0.003, 0.8),
        ] {
            let own = |x: usize, y: usize| {
                let is_inside = (120..280).contains(&x) && (70..230).contains(&y);
                if is_inside { bright } else { dark }
            };
            let picture: Vec<f32> = (0..width * height)
                .map(|i| own(i % width, i / width))
                .collect();
            let area = Area::new(&picture, width);
            let tone = Tone::new(&set(|p| &mut p.shadows, 100.0), 0.0);
            let level = |x: usize, y: usize| {
                let (u, v) = ((x as f32 + 0.5) / 400.0, (y as f32 + 0.5) / 300.0);
                let gain = tone.area_gain(area.at(u, v, own(x, y))).exp2();
                own(x, y) * gain
            };
            // 3 percent of the width is 12 pixels.
            for (near, far) in [
                (level(120 - 13, 150), level(5, 150)),
                (level(120 + 12, 150), level(200, 150)),
                (level(200, 70 - 13), level(200, 5)),
                (level(280 + 12, 150), level(395, 150)),
            ] {
                assert!(
                    (near / far - 1.0).abs() < 0.02,
                    "{near} {far} for {dark} to {bright}"
                );
            }
        }
    }

    #[test]
    fn areas_are_smooth_but_follow_edges() {
        // Fine detail: every other pixel a third of a stop brighter.
        let picture: Vec<f32> = (0..200 * 200)
            .map(|i| {
                if (i % 200 + i / 200) % 2 == 0 {
                    0.05
                } else {
                    0.0625
                }
            })
            .collect();
        let area = Area::new(&picture, 200);
        let (a, b) = (area.at(0.5, 0.5, 0.05), area.at(0.5, 0.5, 0.0625));
        assert!(b - a < 0.15 * (0.0625_f32 / 0.05).log2(), "{a} {b}");
        assert!((a - 0.0559_f32.log2()).abs() < 0.02, "{a}");
    }

    #[test]
    fn areas_work_in_every_size() {
        let level = 0.1_f32;
        for (width, height) in [
            (1, 1),
            (1, 9),
            (9, 1),
            (3, 700),
            (700, 1),
            (1300, 2),
            (513, 512),
        ] {
            let area = Area::new(&vec![level; width * height], width);
            for (u, v) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (-3.0, 7.0)] {
                let around = area.at(u, v, level);
                assert!(
                    (around - level.log2()).abs() < 1e-3,
                    "{around} in {width}x{height}"
                );
            }
        }
        // A bright right third stays where it is when averaged down.
        let picture: Vec<f32> = (0..1200 * 600)
            .map(|i| if i % 1200 >= 800 { 0.8 } else { 0.01 })
            .collect();
        let area = Area::new(&picture, 1200);
        for (u, level) in [(0.6, 0.01_f32), (0.73, 0.8)] {
            let around = area.at(u, 0.5, level);
            assert!((around - level.log2()).abs() < 0.1, "{around} at {u}");
        }
        assert!(Area::new(&[], 0).at(0.5, 0.5, 0.1).is_finite());
    }

    #[test]
    fn strange_values_stay_in_range() {
        let odd = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            -1.0,
            0.0,
            1e-30,
            0.2,
            80.0,
        ];
        let mut all = set(|p| &mut p.saturation, 1e9);
        all.vibrance = 100.0;
        all.shadows = 1e9;
        all.highlights = -1e9;
        all.hsl[3].hue = 1e9;
        all.channel_curves[0] = vec![(-1e9, 1e9), (1e9, -1e9)];
        for (p, stops) in [(Params::default(), 0.0), (all.clone(), 1e9), (all, -1e9)] {
            let tone = Tone::new(&p, stops);
            for r in odd {
                assert!(tone.area_gain(r).abs() < 2.0, "{r}");
                for g in odd {
                    for b in odd {
                        let c = tone.finish([r, g, b]);
                        assert!(c.iter().all(|v| (0.0..=1.0).contains(v)), "{c:?}");
                    }
                }
            }
        }
        let area = Area::new(&odd, 3);
        for own in odd {
            assert!(area.at(0.5, 0.5, own).is_finite());
            assert!(area.at(f32::NAN, own, own).is_finite());
        }
    }
}
