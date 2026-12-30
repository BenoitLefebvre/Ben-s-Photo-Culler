//! Decoding photo files into pixels. All C libraries are confined to this crate.

use std::fmt;

pub mod raw;

/// Tightly packed 8-bit RGB pixels.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PixelBuf {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Tightly packed 16-bit RGB pixels: linear light, sRGB primaries, D65 white.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinearBuf {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u16>,
}

/// One preview embedded in a RAW file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThumbInfo {
    /// Position in the file's preview list, to pass to [`raw::RawFile::thumb`].
    pub index: i32,
    /// Width and height are 0 when the file does not list them, as for the
    /// full-size preview in Canon CR3 files.
    pub width: u32,
    pub height: u32,
    pub is_jpeg: bool,
}

/// What a RAW file says about itself, available without decoding it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawInfo {
    /// Size of the unrotated full-resolution image.
    pub width: u32,
    pub height: u32,
    /// EXIF orientation, 1 to 8.
    pub orientation: u8,
    pub thumbs: Vec<ThumbInfo>,
    pub make: String,
    pub model: String,
    pub lens: String,
    pub iso: f32,
    /// Exposure time in seconds.
    pub shutter: f32,
    pub aperture: f32,
    /// Focal length in millimetres.
    pub focal: f32,
    /// The camera's clock reading, interpreted in this computer's time zone.
    pub captured_unix: i64,
    /// White balance multipliers chosen by the camera, in the sensor's channel order.
    pub as_shot_mul: [f32; 4],
}

#[derive(Debug)]
pub enum ImageError {
    Unsupported(String),
    Corrupt(String),
    Io(std::io::Error),
    NoPreview,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(why) => write!(f, "unsupported file: {why}"),
            Self::Corrupt(why) => write!(f, "damaged file: {why}"),
            Self::Io(err) => write!(f, "could not read file: {err}"),
            Self::NoPreview => write!(f, "no embedded preview"),
        }
    }
}

impl std::error::Error for ImageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ImageError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}
