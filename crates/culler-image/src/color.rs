//! Conversion to Display P3, the working color space, and white balance.

use crate::{LinearBuf, PixelBuf};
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

/// Converts tightly packed RGB pixels to Display P3.
pub(crate) fn to_p3(rgb: &[u8], source: &Source) -> Vec<u8> {
    convert(rgb, source, |profile, layout| {
        let p3 = ColorProfile::new_display_p3();
        profile.create_transform_8bit(layout, &p3, Layout::Rgb, TransformOptions::default())
    })
}

/// The same for 16-bit pixels, giving 8-bit ones.
pub(crate) fn to_p3_from_16(rgb: &[u16], source: &Source) -> Vec<u8> {
    let deep = convert(rgb, source, |profile, layout| {
        let p3 = ColorProfile::new_display_p3();
        profile.create_transform_16bit(layout, &p3, Layout::Rgb, TransformOptions::default())
    });
    deep.into_iter().map(narrow).collect()
}

/// The nearest 8-bit value.
pub(crate) fn narrow(value: u16) -> u8 {
    ((u32::from(value) + 128) / 257) as u8
}

fn convert<V: Copy + Default + Send + Sync>(
    rgb: &[V],
    source: &Source,
    transform: impl Fn(&ColorProfile, Layout) -> Result<Transform<V>, CmsError>,
) -> Vec<V> {
    let profile = source.profile();
    let is_gray = profile.color_space == DataColorSpace::Gray;
    let layout = if is_gray { Layout::Gray } else { Layout::Rgb };
    let mut out = vec![V::default(); rgb.len()];
    let result = transform(&profile, layout).and_then(|transform| {
        in_parallel(rgb, &mut out, |from, to| {
            if is_gray {
                // The three channels are equal.
                let gray: Vec<V> = from.iter().copied().step_by(3).collect();
                transform.transform(&gray, to)
            } else {
                transform.transform(from, to)
            }
        })
    });
    match (result, source) {
        (Ok(()), _) => out,
        // Better slightly wrong colors than no photo.
        (Err(_), Source::Srgb) => rgb.to_vec(),
        (Err(_), _) => convert(rgb, &Source::Srgb, transform),
    }
}

/// Runs `work` on matching runs of RGB pixels, using every core for large images.
fn in_parallel<A: Sync, B: Send, E: Send>(
    from: &[A],
    to: &mut [B],
    work: impl Fn(&[A], &mut [B]) -> Result<(), E> + Sync,
) -> Result<(), E> {
    const SMALLEST_RUN: usize = 1 << 18;
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let run = (from.len() / 3).div_ceil(threads).max(SMALLEST_RUN) * 3;
    std::thread::scope(|scope| {
        let jobs: Vec<_> = from
            .chunks(run)
            .zip(to.chunks_mut(run))
            .map(|(from, to)| scope.spawn(|| work(from, to)))
            .collect();
        jobs.into_iter()
            .try_for_each(|job| job.join().expect("a color conversion thread panicked"))
    })
}

/// Develops linear pixels for display with the plain sRGB curve.
pub(crate) fn linear_to_p3(linear: &LinearBuf) -> PixelBuf {
    // Linear sRGB to linear Display P3. No coefficient is negative and each
    // row adds up to 1, so results stay in range.
    const MATRIX: [[f32; 3]; 3] = [
        [0.822_462, 0.177_538, 0.0],
        [0.033_194, 0.966_806, 0.0],
        [0.017_083, 0.072_397, 0.910_520],
    ];
    let curve: Vec<u8> = (0..=u16::MAX)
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
    let mut rgb = vec![0; linear.rgb.len()];
    let result = in_parallel(&linear.rgb, &mut rgb, |from, to| {
        for (from, to) in from
            .as_chunks::<3>()
            .0
            .iter()
            .zip(to.as_chunks_mut::<3>().0.iter_mut())
        {
            let from = [from[0], from[1], from[2]].map(f32::from);
            for (to, row) in to.iter_mut().zip(&MATRIX) {
                let value = from[0] * row[0] + from[1] * row[1] + from[2] * row[2];
                *to = curve[(value + 0.5) as u16 as usize];
            }
        }
        Ok::<(), std::convert::Infallible>(())
    });
    let Ok(()) = result;
    PixelBuf {
        width: linear.width,
        height: linear.height,
        rgb,
    }
}

/// The color temperature that a camera's white balance multipliers stand for.
/// `cam_xyz` takes XYZ to the sensor's colors.
///
/// It is an estimate, usually within a few percent of what Adobe software
/// shows: LibRaw has one matrix per camera where Adobe blends two.
pub(crate) fn kelvin(multipliers: [f32; 4], cam_xyz: [[f32; 3]; 3]) -> Option<f32> {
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
    // McCamy's formula.
    let n = (x - 0.3320) / (0.1858 - y);
    let kelvin = 449.0 * n.powi(3) + 3525.0 * n.powi(2) + 6823.3 * n + 5520.33;
    (1000.0..=50_000.0)
        .contains(&kelvin)
        .then_some(kelvin as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_balance_becomes_a_temperature() {
        // Canon EOS R5 Mark II. The camera itself calls this 5212 K.
        let matrix = [
            [0.9396, -0.2598, -0.1207],
            [-0.4408, 1.2296, 0.2369],
            [-0.0505, 0.1575, 0.6077],
        ];
        let daylight = kelvin([1935.0, 1024.0, 1572.0, 1024.0], matrix).unwrap();
        assert!((daylight - 5212.0).abs() < 300.0, "{daylight}");
        let tungsten = kelvin([1357.0, 1024.0, 2356.0, 1024.0], matrix).unwrap();
        assert!((tungsten - 3200.0).abs() < 300.0, "{tungsten}");
        assert_eq!(kelvin([0.0; 4], matrix), None);
        assert_eq!(kelvin([1.0; 4], [[0.0; 3]; 3]), None);
    }

    #[test]
    fn linear_pixels_get_the_display_curve() {
        let linear = LinearBuf {
            width: 3,
            height: 1,
            rgb: vec![0, 0, 0, 14_000, 14_000, 14_000, 65535, 65535, 65535],
        };
        let p3 = linear_to_p3(&linear);
        assert_eq!(p3.rgb, [0, 0, 0, 127, 127, 127, 255, 255, 255]);
    }

    #[test]
    fn gray_and_unusable_profiles_still_convert() {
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
