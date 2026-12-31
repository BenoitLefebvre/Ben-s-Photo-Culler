//! What the sensor of a camera measured, averaged to the size needed. Runs in
//! the helper process.

use crate::decode::{Budget, Kind, Stop, identify};
use crate::{ImageError, RawInfo};
use std::path::Path;

/// 16-bit camera color: 2000 is black, 62000 the level at which the sensor is full.
///
/// Linear light in the camera's own colors, tightly packed. There is no white
/// balance yet. Noise can be below black, and some sensors read a little above
/// full.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SensorBuf {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u16>,
}

/// Black in a [`SensorBuf`].
pub const SENSOR_BLACK: f32 = 2000.0;
/// From black to full in a [`SensorBuf`].
pub const SENSOR_RANGE: f32 = 60000.0;

/// The sensor data of a RAW photo, and what is needed to develop it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sensor {
    /// The photo's frame, unrotated and uncropped.
    pub pixels: SensorBuf,
    /// Sensor pixels per pixel along each edge, 1 or even. What does not fill
    /// a pixel at the right and the bottom is left out.
    pub reduced: u32,
    /// Size of the full-resolution photo, as [`crate::Decoded::full_size`].
    pub full_size: (u32, u32),
    /// EXIF orientation, 1 to 8, still to be applied.
    pub orientation: u8,
    /// The camera's white balance for red, green and blue. Green is 1.
    pub multipliers: [f32; 3],
    /// XYZ (D65) to the camera's colors.
    pub cam_xyz: [[f32; 3]; 3],
    /// Color temperature in kelvin and tint chosen by the camera, estimated.
    pub as_shot: Option<(f32, f32)>,
    pub model: String,
    pub lens: String,
}

/// By how much to reduce a photo so that its long edge stays at `min_edge` or
/// more. At least 2, since a square of 2 x 2 is needed for all colors.
pub(crate) fn reduction((width, height): (u32, u32), min_edge: u32) -> u32 {
    let by = width.max(height) / min_edge.max(1);
    // A very narrow photo keeps at least one row.
    let even = by.min(width.min(height)) & !1;
    even.max(2)
}

/// An estimate of the most memory that reading takes: the whole mosaic and the
/// result.
fn working_bytes(info: &RawInfo, by: u32) -> u64 {
    let area = |width: u32, height: u32| u64::from(width) * u64::from(height);
    let frame = info.frame;
    2 * area(info.raw_width, info.raw_height) + 6 * area(frame.width / by, frame.height / by)
}

pub(crate) fn sensor(path: &Path, min_edge: u32, budget: &Budget) -> Result<Sensor, Stop> {
    let mut raw = match identify(path)? {
        Kind::Raw(raw, _) => raw,
        Kind::RejectedRaw(err, _) => return Err(err.into()),
        _ => return Err(ImageError::Unsupported("not a RAW photo".into()).into()),
    };
    let info = raw.info().clone();
    let full_size = (info.frame.width, info.frame.height);
    let multipliers = multipliers(info.as_shot_mul)
        .filter(|_| is_usable(&info.cam_xyz))
        .ok_or_else(|| ImageError::Unsupported("the camera's colors are not known".into()))?;
    let reduced = reduction(full_size, min_edge);
    budget.check(working_bytes(&info, reduced))?;
    Ok(Sensor {
        pixels: raw.sensor(reduced)?,
        reduced,
        full_size,
        orientation: info.orientation,
        multipliers,
        cam_xyz: info.cam_xyz,
        as_shot: info.as_shot_kelvin.zip(info.as_shot_tint),
        model: info.model,
        lens: info.lens,
    })
}

fn multipliers([red, green, blue, _]: [f32; 4]) -> Option<[f32; 3]> {
    let relative = [red / green, 1.0, blue / green];
    let is_usable = green > 0.0 && relative.iter().all(|m| m.is_finite() && *m > 0.0);
    is_usable.then_some(relative)
}

fn is_usable(cam_xyz: &[[f32; 3]; 3]) -> bool {
    let mut values = cam_xyz.iter().flatten();
    values.clone().all(|v| v.is_finite()) && values.any(|&v| v != 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;

    #[test]
    fn photos_are_reduced_by_even_numbers() {
        let canon = (8192, 5464);
        assert_eq!(reduction(canon, 512), 16);
        assert_eq!(reduction(canon, 2560), 2);
        assert_eq!(reduction(canon, 4096), 2);
        assert_eq!(reduction(canon, 5000), 2);
        assert_eq!(reduction((11648, 8736), 2560), 4);
        // On its side, and at the edge of a step.
        assert_eq!(reduction((5464, 8192), 2048), 4);
        assert_eq!(reduction((5464, 8192), 2049), 2);
        assert_eq!(reduction(canon, 1), 5464);
        assert_eq!(reduction(canon, 0), 5464);
        assert_eq!(reduction((10_000, 5), 10), 4);
        assert_eq!(reduction((1, 1), 512), 2);
    }

    #[test]
    fn memory_is_that_of_the_mosaic_and_the_result() {
        let info = |raw_width, raw_height, width, height| RawInfo {
            raw_width,
            raw_height,
            frame: Frame {
                left: 0,
                top: 0,
                width,
                height,
            },
            ..Default::default()
        };
        assert_eq!(working_bytes(&info(100, 50, 80, 40), 2), 10_000 + 4_800);
        assert_eq!(working_bytes(&info(100, 50, 80, 40), 4), 10_000 + 1_200);
        let modest = Budget { allow_large: false };
        let canon = working_bytes(&info(8480, 5650, 8192, 5464), 2);
        assert!(modest.check(canon).is_ok());
        let fujifilm = working_bytes(&info(11808, 8754, 11648, 8736), 2);
        assert!(matches!(modest.check(fujifilm), Err(Stop::Large)));
        let largest = info(65535, 65535, 65535, 65535);
        let result = Budget { allow_large: true }.check(working_bytes(&largest, 2));
        assert!(matches!(result, Err(Stop::Failed(_))));
    }

    #[test]
    fn multipliers_are_relative_to_green() {
        let canon = multipliers([1935.0, 1024.0, 1572.0, 1024.0]).unwrap();
        assert_eq!(canon, [1935.0 / 1024.0, 1.0, 1572.0 / 1024.0]);
        for unknown in [
            [0.0; 4],
            [2.0, 0.0, 2.0, 1.0],
            [2.0, 1.0, 0.0, 1.0],
            [-1.0, 1.0, 2.0, 1.0],
            [-1.0, -1.0, -1.0, -1.0],
            [f32::NAN, 1.0, 1.0, 1.0],
            [1.0, 1.0, f32::INFINITY, 1.0],
        ] {
            assert_eq!(multipliers(unknown), None, "{unknown:?}");
        }
        assert!(!is_usable(&[[0.0; 3]; 3]));
        assert!(!is_usable(&[[f32::NAN; 3]; 3]));
        assert!(is_usable(&[[0.1, -0.2, 0.0]; 3]));
    }
}
