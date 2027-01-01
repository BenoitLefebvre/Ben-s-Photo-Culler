//! What the sensor of a camera measured, averaged to the size needed. Runs in
//! the helper process.

use crate::decode::{Budget, Kind, Stop, identify};
use crate::raw::{RawFile, aligned_bytes, part_bytes};
use crate::{ColorShift, Frame, ImageError, RawInfo};
use std::path::Path;
use std::time::SystemTime;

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

/// From here on, as a part of [`SENSOR_RANGE`], a channel may have lost some of
/// its light.
pub const NEARLY_FULL: f32 = 0.95;

/// Where clipped highlights end with this white balance. Full channels stop at
/// different levels once balanced, which would tint white areas. So all of them
/// end at the lowest of these levels, but never darker than half.
pub fn clipped_level([red, green, blue]: [f32; 3]) -> f32 {
    red.min(green).min(blue).clamp(0.5, 1.0)
}

/// The most pixels that can be asked for at once with every sensor pixel. A
/// whole photo would be too much.
pub const MAX_SENSOR_PART: u64 = 28_000_000;

/// How many threads fill in colors.
const THREADS: usize = 4;

/// How much sensor data to read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Extent {
    /// The whole photo, reduced as far as its long edge allows.
    Whole { min_edge: u32 },
    /// The same, with clipped highlights made neutral for a white balance.
    WholeFor {
        min_edge: u32,
        multipliers: [f32; 3],
        /// Whether red and blue are put back to where the lens should have drawn them.
        aligns: bool,
    },
    /// Every pixel in a part of the photo. Clipped highlights are neutral for the
    /// white balance.
    Part {
        part: Frame,
        multipliers: [f32; 3],
        aligns: bool,
    },
    /// No pixels, only what is said about them.
    Nothing,
}

impl Extent {
    /// Whether this is what was asked for.
    pub fn is_answer(&self, sensor: &Sensor) -> bool {
        let SensorBuf { width, height, .. } = sensor.pixels;
        let by = sensor.reduced;
        let aligns = match *self {
            Extent::WholeFor { aligns, .. } | Extent::Part { aligns, .. } => aligns,
            _ => false,
        };
        if !aligns && !sensor.shift.is_none() {
            return false;
        }
        match *self {
            Extent::Whole { .. } | Extent::WholeFor { .. } => {
                let (full_width, full_height) = sensor.full_size;
                by > 1
                    && sensor.origin == (0, 0)
                    && (width, height) == (full_width / by, full_height / by)
            }
            Extent::Part { part, .. } => {
                by == 1
                    && sensor.origin == (part.left, part.top)
                    && (width, height) == (part.width, part.height)
            }
            Extent::Nothing => by == 0,
        }
    }
}

/// The sensor data of a RAW photo, and what is needed to develop it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sensor {
    /// Unrotated and uncropped: the whole photo or a part of it.
    pub pixels: SensorBuf,
    /// Where the part starts in the photo, in sensor pixels. Even numbers, 0 for
    /// the whole.
    pub origin: (u32, u32),
    /// Sensor pixels per pixel along each edge, 1 or even. What does not fill
    /// a pixel at the right and the bottom is left out. 0 if there are no
    /// pixels, because only the rest was asked for.
    pub reduced: u32,
    /// The white balance for which clipped highlights are neutral already.
    /// `None` if that is still to be done.
    pub neutral_for: Option<[f32; 3]>,
    /// How far the lens shifts red and blue, as measured in the photo. The pixels are
    /// without that already.
    pub shift: ColorShift,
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
    mosaic_bytes(info) + 6 * area(frame.width / by, frame.height / by)
}

fn mosaic_bytes(info: &RawInfo) -> u64 {
    2 * u64::from(info.raw_width) * u64::from(info.raw_height)
}

/// Whether a part of a photo of this size can be read.
pub(crate) fn check_part(part: Frame, full_size: (u32, u32)) -> Result<(), ImageError> {
    let wrong = |what: &str| Err(ImageError::Unsupported(what.into()));
    if !part.is_inside(full_size) {
        return wrong("this is not a part of the photo");
    }
    if !part.left.is_multiple_of(2) || !part.top.is_multiple_of(2) {
        return wrong("a part must start on even numbers");
    }
    if u64::from(part.width) * u64::from(part.height) > MAX_SENSOR_PART {
        return wrong("this part of the photo is too large");
    }
    Ok(())
}

/// Everything that [`Sensor`] says except for the pixels.
fn about(info: &RawInfo) -> Result<Sensor, ImageError> {
    let multipliers = multipliers(info.as_shot_mul)
        .filter(|_| is_usable(&info.cam_xyz))
        .ok_or_else(|| ImageError::Unsupported("the camera's colors are not known".into()))?;
    Ok(Sensor {
        pixels: SensorBuf::default(),
        origin: (0, 0),
        reduced: 0,
        neutral_for: None,
        shift: ColorShift::default(),
        full_size: (info.frame.width, info.frame.height),
        orientation: info.orientation,
        multipliers,
        cam_xyz: info.cam_xyz,
        as_shot: info.as_shot_kelvin.zip(info.as_shot_tint),
        model: info.model.clone(),
        lens: info.lens.clone(),
    })
}

fn open(path: &Path) -> Result<Box<RawFile>, Stop> {
    match identify(path)? {
        Kind::Raw(raw, _) => Ok(raw),
        Kind::RejectedRaw(err, _) => Err(err.into()),
        _ => Err(ImageError::Unsupported("not a RAW photo".into()).into()),
    }
}

pub(crate) fn sensor(path: &Path, extent: Extent, budget: &Budget) -> Result<Sensor, Stop> {
    let mut raw = open(path)?;
    let info = raw.info().clone();
    let about = about(&info)?;
    let full_size = about.full_size;
    let mut neutral_for = None;
    let mut shift = ColorShift::default();
    let (pixels, origin, reduced) = match extent {
        Extent::Nothing => (SensorBuf::default(), (0, 0), 0),
        Extent::WholeFor {
            min_edge,
            multipliers,
            aligns,
        } => {
            let reduced = reduction(full_size, min_edge);
            let whole = Frame {
                left: 0,
                top: 0,
                width: full_size.0 - full_size.0 % reduced,
                height: full_size.1 - full_size.1 % reduced,
            };
            budget.check(working_bytes(&info, reduced) + aligned_bytes(whole, reduced))?;
            neutral_for = Some(multipliers);
            if aligns {
                shift = raw.color_shift(THREADS)?;
            }
            let pixels = raw.aligned(reduced, whole, multipliers, &shift, THREADS)?;
            (pixels, (0, 0), reduced)
        }
        Extent::Whole { min_edge } => {
            let reduced = reduction(full_size, min_edge);
            budget.check(working_bytes(&info, reduced))?;
            (raw.sensor(reduced)?, (0, 0), reduced)
        }
        Extent::Part {
            part,
            multipliers,
            aligns,
        } => {
            check_part(part, full_size)?;
            let more = if aligns { aligned_bytes(part, 1) } else { 0 };
            budget.check(mosaic_bytes(&info) + part_bytes(part) + more)?;
            neutral_for = Some(multipliers);
            if aligns {
                shift = raw.color_shift(THREADS)?;
            }
            let pixels = raw.aligned(1, part, multipliers, &shift, THREADS)?;
            (pixels, (part.left, part.top), 1)
        }
    };
    Ok(Sensor {
        pixels,
        origin,
        reduced,
        neutral_for,
        shift,
        ..about
    })
}

/// How a file was when the app looked at it last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileStamp {
    pub size: u64,
    pub modified: SystemTime,
}

impl FileStamp {
    pub fn of(path: &Path) -> std::io::Result<FileStamp> {
        let metadata = std::fs::metadata(path)?;
        Ok(FileStamp {
            size: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

/// A part of a photo that is kept in memory: every sensor pixel, or averages of
/// `by` x `by` with an even `by`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Piece {
    pub by: u32,
    /// In sensor pixels, and in multiples of `by`, or of 2 if that is 1.
    pub frame: Frame,
    /// The white balance for which clipped highlights are neutral.
    pub multipliers: [f32; 3],
    /// What was measured in the photo, see [`Sensor::shift`].
    pub shift: ColorShift,
}

/// The most pixels that a piece may have. More is asked for in several.
pub const MAX_PIECE: u64 = 16_000_000;

/// The sensor data of one photo in memory, with its file closed.
pub(crate) struct Kept {
    raw: Box<RawFile>,
    pub about: Sensor,
}

impl Kept {
    /// `None` if the file is not, or no longer, as `stamp` says.
    pub fn new(path: &Path, stamp: &FileStamp) -> Result<Option<Kept>, ImageError> {
        /// More than any camera's. The rest of what the helper may take is for
        /// pieces.
        const MOST: u64 = 500_000_000;
        if FileStamp::of(path)? != *stamp {
            return Ok(None);
        }
        let refused = |stop| match stop {
            Stop::Failed(err) => err,
            Stop::Large(_) => ImageError::Unsupported("the photo is too large".into()),
        };
        let mut raw = open(path).map_err(refused)?;
        if mosaic_bytes(raw.info()) > MOST {
            return Err(refused(Stop::Large(0)));
        }
        let about = about(raw.info())?;
        raw.keep()?;
        if FileStamp::of(path)? != *stamp {
            return Ok(None);
        }
        Ok(Some(Kept { raw, about }))
    }

    pub fn piece(&mut self, piece: &Piece) -> Result<Sensor, ImageError> {
        let Piece {
            by,
            frame,
            multipliers,
            shift,
        } = *piece;
        check_piece(piece, self.about.full_size)?;
        let pixels = (self.raw).aligned(by, frame, multipliers, &shift, THREADS)?;
        Ok(Sensor {
            pixels,
            origin: (frame.left, frame.top),
            reduced: by,
            neutral_for: Some(multipliers),
            shift,
            ..self.about.clone()
        })
    }

    /// What is known about the photo, with how far its lens shifts colors.
    pub fn with_shift(&mut self) -> Result<Sensor, ImageError> {
        Ok(Sensor {
            shift: self.raw.color_shift(THREADS)?,
            ..self.about.clone()
        })
    }
}

/// Whether a photo of this size has such a piece, and it is not too large.
pub(crate) fn check_piece(piece: &Piece, full_size: (u32, u32)) -> Result<(), ImageError> {
    let wrong = |what: &str| Err(ImageError::Unsupported(what.into()));
    let Piece { by, frame, .. } = *piece;
    if !frame.is_inside(full_size) {
        return wrong("this is not a part of the photo");
    }
    let is_whole = |number: u32| number.is_multiple_of(by);
    let is_even = frame.left.is_multiple_of(2) && frame.top.is_multiple_of(2);
    let is_sound = match by {
        1 => is_even,
        _ => {
            by != 0
                && by.is_multiple_of(2)
                && [frame.left, frame.top, frame.width, frame.height]
                    .into_iter()
                    .all(is_whole)
        }
    };
    if !is_sound {
        return wrong("a piece must consist of whole squares");
    }
    if u64::from(frame.width / by) * u64::from(frame.height / by) > MAX_PIECE {
        return wrong("this piece of the photo is too large");
    }
    Ok(())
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
    fn a_whole_photo_can_be_had_in_averages_of_4() {
        let largest = (11648, 8736);
        for (by, is_allowed) in [(1, false), (2, false), (4, true)] {
            let piece = Piece {
                by,
                frame: Frame {
                    left: 0,
                    top: 0,
                    width: largest.0,
                    height: largest.1,
                },
                multipliers: [1.0; 3],
                shift: ColorShift::default(),
            };
            assert_eq!(check_piece(&piece, largest).is_ok(), is_allowed, "{by}");
        }
    }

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
        let modest = Budget {
            allow_large: false,
            modest: u64::MAX,
        };
        let canon = working_bytes(&info(8480, 5650, 8192, 5464), 2);
        assert!(modest.check(canon).is_ok());
        let fujifilm = working_bytes(&info(11808, 8754, 11648, 8736), 2);
        assert!(matches!(modest.check(fujifilm), Err(Stop::Large(_))));
        let largest = info(65535, 65535, 65535, 65535);
        let result = Budget {
            allow_large: true,
            modest: 0,
        }
        .check(working_bytes(&largest, 2));
        assert!(matches!(result, Err(Stop::Failed(_))));
    }

    #[test]
    fn parts_must_lie_in_the_photo() {
        let full = (11_648, 8_736);
        let check = |left, top, width, height| {
            let part = Frame {
                left,
                top,
                width,
                height,
            };
            check_part(part, full).is_ok()
        };
        assert!(check(0, 0, 1, 1) && check(11_646, 8_734, 2, 2));
        assert!(check(6_528, 5_320, 5_120, 3_416));
        // Past an edge, also where the sum would wrap around.
        assert!(!check(11_648, 0, 1, 1) && !check(0, 8_736, 1, 1));
        assert!(!check(6_530, 0, 5_120, 10) && !check(0, 5_322, 10, 3_416));
        assert!(!check(u32::MAX - 1, 0, 4, 4) && !check(0, 2, 4, u32::MAX));
        assert!(!check(0, 0, 0, 4) && !check(0, 0, 4, 0));
        assert!(!check(1, 0, 4, 4) && !check(0, 1, 4, 4));
        assert!(!check(0, 0, 11_648, 8_736) && check(0, 0, 5_000, 5_600));
    }

    #[test]
    fn pieces_consist_of_whole_squares() {
        let full = (11_648, 8_736);
        let check = |by, left, top, width, height| {
            let piece = Piece {
                by,
                frame: Frame {
                    left,
                    top,
                    width,
                    height,
                },
                multipliers: [1.0; 3],
                shift: ColorShift::default(),
            };
            check_piece(&piece, full).is_ok()
        };
        assert!(check(1, 2, 4, 5, 7) && check(2, 2, 4, 6, 8) && check(4, 4, 8, 4, 12));
        assert!(!check(1, 1, 4, 5, 7) && !check(2, 2, 4, 5, 8) && !check(4, 2, 8, 4, 4));
        assert!(!check(0, 0, 0, 4, 4) && !check(3, 0, 0, 6, 6));
        // Past an edge, nothing, and too much.
        assert!(!check(2, 11_646, 0, 4, 4) && !check(2, u32::MAX - 1, 0, 4, 4));
        assert!(!check(2, 0, 0, 0, 4) && !check(4, 0, 0, 4, 0));
        assert!(check(1, 0, 0, 4_000, 4_000) && !check(1, 0, 0, 4_002, 4_000));
        assert!(check(2, 0, 0, 8_000, 8_000) && !check(2, 0, 0, 11_648, 8_736));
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
