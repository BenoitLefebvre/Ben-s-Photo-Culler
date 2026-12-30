//! Conversion to Display P3, the working color space, and white balance.

use crate::{Frame, LinearBuf, PixelBuf};
use moxcms::{
    CicpColorPrimaries, CicpProfile, CmsError, ColorProfile, DataColorSpace, Layout,
    MatrixCoefficients, TransferCharacteristics, TransformExecutor, TransformOptions,
};
use std::sync::Arc;

/// The color space of decoded RGB pixels.
pub(crate) enum Source {
    Srgb,
    AdobeRgb,
    /// An ICC profile stored in the file.
    Icc(Vec<u8>),
    /// A code from ISO 23091-2 for the primaries, with the sRGB curve.
    Primaries(u8),
}

impl Source {
    /// Files without a profile are taken as sRGB, as is usual.
    pub(crate) fn from_icc(icc: Option<Vec<u8>>) -> Self {
        icc.map_or(Self::Srgb, Self::Icc)
    }

    /// Profiles that are damaged, or not meant for RGB or gray pixels, count
    /// as sRGB.
    fn profile(&self) -> ColorProfile {
        let found = match self {
            Self::Srgb => None,
            Self::AdobeRgb => Some(ColorProfile::new_adobe_rgb()),
            Self::Icc(bytes) => ColorProfile::new_from_slice(bytes)
                .ok()
                .filter(|p| matches!(p.color_space, DataColorSpace::Rgb | DataColorSpace::Gray)),
            Self::Primaries(code) => CicpColorPrimaries::try_from(*code)
                .ok()
                .map(|color_primaries| {
                    ColorProfile::new_from_cicp(CicpProfile {
                        color_primaries,
                        transfer_characteristics: TransferCharacteristics::Srgb,
                        matrix_coefficients: MatrixCoefficients::Identity,
                        full_range: true,
                    })
                })
                // Unspecified primaries leave the profile incomplete.
                .filter(ColorProfile::is_matrix_shaper),
        };
        found.unwrap_or_else(ColorProfile::new_srgb)
    }
}

type Transform<V> = Arc<dyn TransformExecutor<V> + Send + Sync>;

/// A color value as files store it.
pub(crate) trait Sample: Copy + Default + Send + Sync {
    fn transform(from: &ColorProfile, layout: Layout) -> Result<Transform<Self>, CmsError>;
    /// The nearest 8-bit value.
    fn narrow(self) -> u8;
}

impl Sample for u8 {
    fn transform(from: &ColorProfile, layout: Layout) -> Result<Transform<Self>, CmsError> {
        let p3 = ColorProfile::new_display_p3();
        from.create_transform_8bit(layout, &p3, Layout::Rgb, TransformOptions::default())
    }

    fn narrow(self) -> u8 {
        self
    }
}

impl Sample for u16 {
    fn transform(from: &ColorProfile, layout: Layout) -> Result<Transform<Self>, CmsError> {
        let p3 = ColorProfile::new_display_p3();
        from.create_transform_16bit(layout, &p3, Layout::Rgb, TransformOptions::default())
    }

    fn narrow(self) -> u8 {
        ((u32::from(self) + 128) / 257) as u8
    }
}

/// Converts pixels to Display P3.
pub(crate) struct Converter<V> {
    /// Colors stay as they are without one: better slightly wrong than no photo.
    transform: Option<Transform<V>>,
    is_gray: bool,
}

impl<V: Sample> Converter<V> {
    pub(crate) fn new(source: &Source) -> Self {
        let make = |profile: &ColorProfile| {
            let is_gray = profile.color_space == DataColorSpace::Gray;
            let layout = if is_gray { Layout::Gray } else { Layout::Rgb };
            let transform = V::transform(profile, layout).ok()?;
            Some(Self {
                transform: Some(transform),
                is_gray,
            })
        };
        make(&source.profile())
            .or_else(|| make(&ColorProfile::new_srgb()))
            .unwrap_or(Self {
                transform: None,
                is_gray: false,
            })
    }

    fn convert(&self, rgb: &[V], out: &mut [V]) {
        let result = self.transform.as_ref().map(|transform| {
            if self.is_gray {
                // The three channels are equal.
                let gray: Vec<V> = rgb.iter().copied().step_by(3).collect();
                transform.transform(&gray, out)
            } else {
                transform.transform(rgb, out)
            }
        });
        if !matches!(result, Some(Ok(()))) {
            out.copy_from_slice(rgb);
        }
    }
}

/// Decoded rows as they come out of a file.
pub(crate) struct Rows<'a, V> {
    pub data: &'a [V],
    /// Samples from one row to the next.
    pub stride: usize,
    /// Gray, gray and alpha, RGB, or RGB and alpha.
    pub channels: usize,
    pub width: u32,
    pub height: u32,
}

/// Turns rows of any kind into 8-bit Display P3, over mid-gray where they are
/// transparent, and `by` times smaller. Works on a few rows at a time, so that
/// a large image needs little more memory than its result.
pub(crate) struct Finisher<'a, V> {
    converter: &'a Converter<V>,
    by: usize,
    rgb: Vec<V>,
    converted: Vec<V>,
    narrow: Vec<u8>,
}

impl<'a, V: Sample> Finisher<'a, V> {
    pub(crate) fn new(converter: &'a Converter<V>, by: u32) -> Self {
        Self {
            converter,
            by: by as usize,
            rgb: Vec::new(),
            converted: Vec::new(),
            narrow: Vec::new(),
        }
    }

    /// `out` has room for the result, `rows` being a multiple of `by` rows
    /// except at the end of the image.
    pub(crate) fn finish(&mut self, rows: &Rows<V>, out: &mut [u8]) {
        let row_len = rows.width as usize * rows.channels;
        let each_row = || {
            rows.data
                .chunks(rows.stride)
                .take(rows.height as usize)
                .map(|row| &row[..row_len])
        };
        self.rgb.clear();
        for row in each_row() {
            match rows.channels {
                1 | 2 => {
                    let gray = row.chunks_exact(rows.channels);
                    self.rgb.extend(gray.flat_map(|p| [p[0]; 3]));
                }
                3 => self.rgb.extend_from_slice(row),
                _ => {
                    let pixels = row.chunks_exact(rows.channels);
                    self.rgb.extend(pixels.flat_map(|p| [p[0], p[1], p[2]]));
                }
            }
        }
        self.converted.resize(self.rgb.len(), V::default());
        self.converter.convert(&self.rgb, &mut self.converted);

        self.narrow.clear();
        let narrow = self.converted.iter().map(|v| v.narrow());
        self.narrow.extend(narrow);
        if matches!(rows.channels, 2 | 4) {
            let alpha = each_row()
                .flat_map(|row| row.chunks_exact(rows.channels))
                .map(|p| p[rows.channels - 1].narrow());
            blend_over_gray(&mut self.narrow, alpha);
        }
        if self.by == 1 {
            out.copy_from_slice(&self.narrow);
        } else {
            shrink(&self.narrow, rows.width as usize, self.by, out);
        }
    }
}

/// How many rows to finish at a time.
pub(crate) fn strip_rows(by: u32) -> u32 {
    by * 16_u32.div_ceil(by)
}

/// How much [`finish`] takes besides the image and its result, in bytes.
/// `depth` is the number of bytes in a sample.
pub(crate) fn working_bytes(width: u32, height: u32, depth: u32, by: u32) -> u64 {
    let strip = strip_rows(by);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let strips = height.div_ceil(strip).min(threads as u32);
    let rows = (u64::from(strip) * u64::from(strips)).min(height.into());
    // RGB before and after its conversion, and then in 8 bits.
    let row = u64::from(width) * 3 * u64::from(2 * depth + 1);
    row * rows
}

/// Finishes a whole image, using every core. See [`Finisher`].
pub(crate) fn finish<V: Sample>(rows: &Rows<V>, source: &Source, by: u32) -> PixelBuf {
    let (width, height) = (rows.width.div_ceil(by), rows.height.div_ceil(by));
    let mut rgb = vec![0; width as usize * height as usize * 3];
    let strip = strip_rows(by);
    let out_strip = (strip / by) as usize * width as usize * 3;
    let used = rows.stride * rows.height as usize;
    let data = &rows.data[..used.min(rows.data.len())];
    let mut strips: Vec<_> = data
        .chunks(rows.stride * strip as usize)
        .zip(rgb.chunks_mut(out_strip))
        .zip((0..rows.height).step_by(strip as usize))
        .collect();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let share = strips.len().div_ceil(threads).max(4);
    let converter = &Converter::new(source);
    std::thread::scope(|scope| {
        for strips in strips.chunks_mut(share) {
            scope.spawn(move || {
                let mut finisher = Finisher::new(converter, by);
                for ((data, out), top) in strips {
                    let strip = Rows {
                        data,
                        height: strip.min(rows.height - *top),
                        ..*rows
                    };
                    finisher.finish(&strip, out);
                }
            });
        }
    });
    PixelBuf { width, height, rgb }
}

/// Converts tightly packed 8-bit RGB without a second copy of the image.
pub(crate) fn convert_in_place(rgb: &mut [u8], source: &Source) {
    const RUN: usize = 3 << 16;
    let converter = &Converter::<u8>::new(source);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let share = rgb.len().div_ceil(RUN).div_ceil(threads).max(4) * RUN;
    std::thread::scope(|scope| {
        for part in rgb.chunks_mut(share) {
            scope.spawn(move || {
                let mut before = Vec::with_capacity(RUN);
                for run in part.chunks_mut(RUN) {
                    before.clear();
                    before.extend_from_slice(run);
                    converter.convert(&before, run);
                }
            });
        }
    });
}

fn blend_over_gray(rgb: &mut [u8], alpha: impl Iterator<Item = u8>) {
    const GRAY: u32 = 128;
    for (pixel, alpha) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(alpha) {
        let alpha = u32::from(alpha);
        for value in pixel {
            *value = ((u32::from(*value) * alpha + GRAY * (255 - alpha) + 127) / 255) as u8;
        }
    }
}

/// Averages squares of `by` pixels. Smaller ones at the edges count too.
fn shrink(rgb: &[u8], width: usize, by: usize, out: &mut [u8]) {
    let row_len = width * 3;
    let mut out = out.as_chunks_mut::<3>().0.iter_mut();
    for rows in rgb.chunks(row_len * by) {
        for left in (0..row_len).step_by(by * 3) {
            let right = (left + by * 3).min(row_len);
            let mut sums = [0u64; 3];
            for row in rows.chunks_exact(row_len) {
                for pixel in row[left..right].as_chunks::<3>().0 {
                    for (sum, &value) in sums.iter_mut().zip(pixel) {
                        *sum += u64::from(value);
                    }
                }
            }
            let count = (rows.len() / row_len * (right - left) / 3) as u64;
            if let Some(out) = out.next() {
                *out = sums.map(|sum| ((sum + count / 2) / count) as u8);
            }
        }
    }
}

/// Develops the part of a linear image inside `frame` for display, with the
/// plain sRGB curve.
pub(crate) fn linear_to_p3(linear: &LinearBuf, frame: Frame) -> PixelBuf {
    // Linear sRGB to linear Display P3. No coefficient is negative and each
    // row adds up to 1, so results stay in range.
    const MATRIX: [[f32; 3]; 3] = [
        [0.822_462, 0.177_538, 0.0],
        [0.033_194, 0.966_806, 0.0],
        [0.017_083, 0.072_397, 0.910_520],
    ];
    let curve: &Vec<u8> = &(0..=u16::MAX)
        .map(|v| {
            let v = f32::from(v) / 65535.0;
            let encoded = if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            (encoded * 255.0).round() as u8
        })
        .collect();
    let (width, height) = (frame.width as usize, frame.height as usize);
    let mut rgb = vec![0; width * height * 3];
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let share = height.div_ceil(threads).max(1);
    let stride = linear.width as usize * 3;
    let left = frame.left as usize * 3;
    let rows = &linear.rgb[frame.top as usize * stride..];
    std::thread::scope(|scope| {
        for (from, to) in rows
            .chunks(share * stride)
            .zip(rgb.chunks_mut(share * width * 3))
        {
            scope.spawn(move || {
                for (from, to) in from.chunks(stride).zip(to.chunks_mut(width * 3)) {
                    let from = from[left..].as_chunks::<3>().0;
                    for (from, to) in from.iter().zip(to.as_chunks_mut::<3>().0) {
                        let from = from.map(f32::from);
                        for (to, row) in to.iter_mut().zip(&MATRIX) {
                            let value = from[0] * row[0] + from[1] * row[1] + from[2] * row[2];
                            *to = curve[(value + 0.5) as u16 as usize];
                        }
                    }
                }
            });
        }
    });
    PixelBuf {
        width: frame.width,
        height: frame.height,
        rgb,
    }
}

/// The white balance that a camera's multipliers stand for, as temperature in
/// kelvin and tint on Adobe's scale. `cam_xyz` takes XYZ to the sensor's colors.
///
/// Both are estimates: LibRaw has one matrix per camera where Adobe blends two.
pub(crate) fn white_balance(multipliers: [f32; 4], cam_xyz: [[f32; 3]; 3]) -> Option<(f32, f32)> {
    let m = cam_xyz.map(|row| row.map(f64::from));
    // A neutral surface as the sensor sees it, before white balance.
    let mut neutral = [0.0; 3];
    for (value, &multiplier) in neutral.iter_mut().zip(&multipliers) {
        if multiplier <= 0.0 {
            return None;
        }
        *value = 1.0 / f64::from(multiplier);
    }
    // Solve m * xyz = neutral by Cramer's rule. The common divisor cancels out
    // in the chromaticity.
    let determinant = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let xyz = [0, 1, 2].map(|column| {
        let mut replaced = m;
        for (row, value) in replaced.iter_mut().zip(neutral) {
            row[column] = value;
        }
        determinant(replaced)
    });
    let sum: f64 = xyz.iter().sum();
    let (x, y) = (xyz[0] / sum, xyz[1] / sum);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let (kelvin, tint) = temperature_and_tint(x, y);
    (1700.0..=50_000.0)
        .contains(&kelvin)
        .then_some((kelvin as f32, tint as f32))
}

/// Robertson's method, as in Adobe's published DNG code: each line of the table
/// is a temperature in millions / kelvin, a point on the curve of glowing
/// bodies in the CIE 1960 diagram, and the slope of the line of equal
/// temperature through it. Tint is the distance from the curve.
fn temperature_and_tint(x: f64, y: f64) -> (f64, f64) {
    const TINT_SCALE: f64 = -3000.0;
    const LINES: [(f64, f64, f64, f64); 31] = [
        (0.0, 0.18006, 0.26352, -0.24341),
        (10.0, 0.18066, 0.26589, -0.25479),
        (20.0, 0.18133, 0.26846, -0.26876),
        (30.0, 0.18208, 0.27119, -0.28539),
        (40.0, 0.18293, 0.27407, -0.3047),
        (50.0, 0.18388, 0.27709, -0.32675),
        (60.0, 0.18494, 0.28021, -0.35156),
        (70.0, 0.18611, 0.28342, -0.37915),
        (80.0, 0.1874, 0.28668, -0.40955),
        (90.0, 0.1888, 0.28997, -0.44278),
        (100.0, 0.19032, 0.29326, -0.47888),
        (125.0, 0.19462, 0.30141, -0.58204),
        (150.0, 0.19962, 0.30921, -0.70471),
        (175.0, 0.20525, 0.31647, -0.84901),
        (200.0, 0.21142, 0.32312, -1.0182),
        (225.0, 0.21807, 0.32909, -1.2168),
        (250.0, 0.22511, 0.33439, -1.4512),
        (275.0, 0.23247, 0.33904, -1.7298),
        (300.0, 0.2401, 0.34308, -2.0637),
        (325.0, 0.24792, 0.34655, -2.4681),
        (350.0, 0.25591, 0.34951, -2.9641),
        (375.0, 0.264, 0.352, -3.5814),
        (400.0, 0.27218, 0.35407, -4.3633),
        (425.0, 0.28039, 0.35577, -5.3762),
        (450.0, 0.28863, 0.35714, -6.7262),
        (475.0, 0.29685, 0.35823, -8.5955),
        (500.0, 0.30505, 0.35907, -11.324),
        (525.0, 0.3132, 0.35968, -15.628),
        (550.0, 0.32129, 0.36011, -23.325),
        (575.0, 0.32931, 0.36038, -40.77),
        (600.0, 0.33724, 0.36051, -116.45),
    ];
    let scale = 1.5 - x + 6.0 * y;
    let (u, v) = (2.0 * x / scale, 3.0 * y / scale);
    // Direction of each line, and how far the point is to one side of it.
    let side = |line: &(f64, f64, f64, f64)| {
        let length = 1.0_f64.hypot(line.3);
        let (du, dv) = (1.0 / length, line.3 / length);
        ((v - line.2) * du - (u - line.1) * dv, du, dv)
    };
    // The point lies between the first line it is not past and the one before.
    let after = LINES
        .iter()
        .skip(1)
        .position(|line| side(line).0 <= 0.0)
        .map_or(LINES.len() - 1, |at| at + 1);
    let (a, b) = (&LINES[after - 1], &LINES[after]);
    let ((past, du_a, dv_a), (short, du_b, dv_b)) = (side(a), side(b));
    let (past, short) = (past.max(0.0), (-short).max(0.0));
    let part = if past + short > 0.0 {
        past / (past + short)
    } else {
        0.0
    };
    let between = |a: f64, b: f64| a + (b - a) * part;
    let (du, dv) = (between(du_a, du_b), between(dv_a, dv_b));
    let distance = ((u - between(a.1, b.1)) * du + (v - between(a.2, b.2)) * dv) / du.hypot(dv);
    (1.0e6 / between(a.0, b.0), distance * TINT_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_balance_becomes_temperature_and_tint() {
        // Canon EOS R5 Mark II. The camera itself calls these 5212 K and 3200 K.
        let matrix = [
            [0.9396, -0.2598, -0.1207],
            [-0.4408, 1.2296, 0.2369],
            [-0.0505, 0.1575, 0.6077],
        ];
        let (kelvin, tint) = white_balance([1935.0, 1024.0, 1572.0, 1024.0], matrix).unwrap();
        assert!((kelvin - 5355.0).abs() < 5.0, "{kelvin}");
        assert!((tint - 4.8).abs() < 0.2, "{tint}");
        let (kelvin, _) = white_balance([1357.0, 1024.0, 2356.0, 1024.0], matrix).unwrap();
        assert!((kelvin - 3338.0).abs() < 5.0, "{kelvin}");
        assert_eq!(white_balance([0.0; 4], matrix), None);
        assert_eq!(white_balance([1.0; 4], [[0.0; 3]; 3]), None);
    }

    #[test]
    fn standard_lights_have_their_known_temperatures() {
        // Tints follow from how far daylight is from the curve.
        for (x, y, kelvin, tint) in [
            (0.44757, 0.40745, 2856.0, 0.0), // A, a glowing body
            (0.34567, 0.35850, 5003.0, 9.0), // D50
            (0.31271, 0.32902, 6504.0, 9.7), // D65
        ] {
            let (k, t) = temperature_and_tint(x, y);
            assert!((k - kelvin).abs() < 15.0, "{k} for {kelvin}");
            assert!((t - tint).abs() < 1.0, "{t} for {tint} at {kelvin}");
        }
    }

    #[test]
    fn linear_pixels_get_the_display_curve() {
        let linear = LinearBuf {
            width: 3,
            height: 1,
            rgb: vec![0, 0, 0, 14_000, 14_000, 14_000, 65535, 65535, 65535],
        };
        let frame = |left, width| Frame {
            left,
            top: 0,
            width,
            height: 1,
        };
        let p3 = linear_to_p3(&linear, frame(0, 3));
        assert_eq!(p3.rgb, [0, 0, 0, 127, 127, 127, 255, 255, 255]);
        let p3 = linear_to_p3(&linear, frame(1, 1));
        assert_eq!(p3.rgb, [127, 127, 127]);
    }

    /// Strips and threads must not show, whatever the size and layout.
    #[test]
    fn large_images_are_finished_like_small_ones() {
        let (width, height, stride) = (7, 1003, 30);
        let data: Vec<u16> = (0..stride * height).map(|i| (i * 7919) as u16).collect();
        for by in [1, 3, 100] {
            let rows = |top: usize, height: usize| Rows {
                data: &data[top * stride..],
                stride,
                channels: 4,
                width,
                height: height as u32,
            };
            let whole = finish(&rows(0, height), &Source::Srgb, by);
            assert_eq!(whole.width, width.div_ceil(by));
            let mut parts = Vec::new();
            let step = 100_usize.next_multiple_of(by as usize);
            for top in (0..height).step_by(step) {
                let part = rows(top, (height - top).min(step));
                parts.extend(finish(&part, &Source::Srgb, by).rgb);
            }
            assert!(whole.rgb == parts, "by {by}");
        }
    }

    #[test]
    fn shrink_averages_and_keeps_the_edges() {
        let gray = |values: &[u8]| -> Vec<u8> { values.iter().flat_map(|&v| [v; 3]).collect() };
        let mut out = vec![0; 12];
        let nine = gray(&[0, 10, 50, 20, 30, 70, 90, 110, 200]);
        shrink(&nine, 3, 2, &mut out);
        assert_eq!(out, gray(&[15, 60, 100, 200]));
    }

    #[test]
    fn gray_and_unusable_profiles_still_convert() {
        fn to_p3(rgb: &[u8; 3], source: &Source) -> [u8; 3] {
            let mut rgb = *rgb;
            convert_in_place(&mut rgb, source);
            rgb
        }
        let gray = ColorProfile::new_gray_with_gamma(1.0).encode().unwrap();
        let bright = to_p3(&[60, 60, 60], &Source::Icc(gray));
        assert!(bright[0] > 120, "{bright:?}");
        assert_eq!(to_p3(&[60, 60, 60], &Source::Icc(vec![1, 2, 3])), [60; 3]);
        // Display P3 as HEIC and AVIF files name it.
        let p3 = to_p3(&[60, 200, 60], &Source::Primaries(12));
        assert!(
            p3[0].abs_diff(60) <= 1 && p3[1].abs_diff(200) <= 1,
            "{p3:?}"
        );
    }
}
