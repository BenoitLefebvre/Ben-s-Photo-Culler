//! Decoding photo files into pixels and metadata. All C libraries are confined
//! to this crate, and [`DecoderPool`] runs them in helper processes.

use std::fmt;

mod block;
mod client;
mod color;
mod decode;
mod embedded;
mod fill;
mod focus;
#[doc(hidden)]
pub mod fringes;
mod heif;
mod helper;
mod iptc;
mod kept;
#[cfg(target_os = "linux")]
mod linux;
mod meta;
mod pages;
mod protocol;
mod psd;
pub mod raw;
mod read_at;
mod sensor;
mod sharpness;
mod shift;
mod tiff;
#[cfg(windows)]
mod windows;

pub use client::{DecoderPool, Measured, Modest};
pub use decode::{LARGE as LARGE_IMAGE, gray::ENOUGH as SHARPNESS_EDGE, usual_bytes};
pub use helper::helper_main;
pub use kept::{KeepError, KeptRaw};
pub use pages::{returnable, returnable_size};
pub use sensor::{
    FileStamp, MAX_PIECE, MAX_SENSOR_PART, NEARLY_FULL, SENSOR_BLACK, SENSOR_RANGE, Sensor,
    SensorBuf, clipped_level,
};
pub use sharpness::{GrayPicture, Sharpness, sharpness};
pub use shift::{ColorShift, Curve};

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
    /// The camera's clock reading in Unix seconds, as if the clock were in
    /// UTC. 0 if unknown.
    pub captured_unix: i64,
    /// White balance multipliers chosen by the camera, in the sensor's channel order.
    pub as_shot_mul: [f32; 4],
    /// Color temperature those multipliers stand for, estimated.
    pub as_shot_kelvin: Option<f32>,
    /// The tint, on Adobe's scale.
    pub as_shot_tint: Option<f32>,
    /// XYZ (D65) to the sensor's colors; zeros if unknown.
    pub cam_xyz: [[f32; 3]; 3],
    /// Previews without a color profile are in Adobe RGB, not sRGB.
    pub adobe_rgb: bool,
    /// The part of the image that the camera calls the photo.
    pub frame: Frame,
    /// The sensor has no color filters.
    pub is_monochrome: bool,
    /// Size of the stored sensor data, with the parts that see no light.
    pub raw_width: u32,
    pub raw_height: u32,
}

/// A rectangle inside a decoded RAW image, in full-resolution pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Frame {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

impl Frame {
    /// Whether it has pixels and all of them are in an image of this size.
    pub fn is_inside(&self, (width, height): (u32, u32)) -> bool {
        let fits = |start: u32, length: u32, limit: u32| {
            length > 0 && start.checked_add(length).is_some_and(|end| end <= limit)
        };
        fits(self.left, self.width, width) && fits(self.top, self.height, height)
    }
}

/// How much of a photo to decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    /// Something quick whose long edge is at least `min_edge` pixels, or the
    /// largest there is.
    Preview { min_edge: u32 },
    /// Every pixel.
    Full,
}

/// A decoded photo.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    /// Display P3, as stored in the file: not rotated and not cropped.
    pub pixels: PixelBuf,
    /// Size of the full-resolution photo, unrotated. Sidecar crops are
    /// fractions of this frame.
    pub full_size: (u32, u32),
    /// EXIF orientation, 1 to 8, still to be applied to `pixels`.
    pub orientation: u8,
    /// Color temperature chosen by the camera, estimated. RAW files only.
    pub as_shot_kelvin: Option<f32>,
    /// Tint chosen by the camera on Adobe's scale, estimated. RAW files only.
    pub as_shot_tint: Option<f32>,
    /// The pixels are a JPEG that the camera put inside a RAW file.
    pub from_preview: bool,
}

/// An area where the camera focused, as fractions of the whole photo before
/// any crop and rotation, like [`Metadata::dimensions`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FocusArea {
    /// The center, from the left and the top, 0 to 1.
    pub x: f32,
    pub y: f32,
    /// 0 if the camera records only a point.
    pub width: f32,
    pub height: f32,
}

/// How the colors of a file are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ColorMode {
    /// RAW files too, unless their sensor has no color filters.
    Rgb,
    Grayscale,
    Cmyk,
    Lab,
    /// A palette, as in GIF files.
    Indexed,
    /// Bitmap, duotone, multichannel and anything unusual.
    Other,
}

/// What a photo says about itself.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Metadata {
    /// The camera's clock reading in Unix seconds, as if the clock were in UTC.
    pub captured: Option<i64>,
    /// How far into that second, in billionths. `None` if the file does not
    /// say, which is not the same as 0.
    pub captured_nanos: Option<u32>,
    pub camera: String,
    pub lens: String,
    pub iso: Option<f32>,
    /// Exposure time in seconds.
    pub shutter: Option<f32>,
    pub aperture: Option<f32>,
    /// Focal length in millimetres.
    pub focal: Option<f32>,
    pub exposure_bias: Option<f32>,
    pub flash: Option<bool>,
    pub white_balance: Option<String>,
    /// Latitude and longitude in degrees, north and east positive.
    pub gps: Option<(f64, f64)>,
    /// Same as [`Decoded::full_size`]. (0, 0) if unknown.
    pub dimensions: (u32, u32),
    /// Same as [`Decoded::orientation`].
    pub orientation: u8,
    /// Every named EXIF tag with its value as text.
    pub tags: Vec<(String, String)>,
    pub embedded_xmp: Option<Vec<u8>>,
    /// `None` if the file is too damaged to tell.
    pub color_mode: Option<ColorMode>,
    /// The file's own, from its XMP or else its IPTC block. A sidecar's come
    /// before these. Limited as [`culler_xmp::XmpData::keywords`].
    pub keywords: Vec<String>,
    /// The file's own, from its XMP or else its EXIF.
    pub copyright: Option<String>,
    /// Where the camera focused. Empty if the file does not record it, or if
    /// its camera's way of doing so is not known.
    pub focus: Vec<FocusArea>,
}

impl Metadata {
    /// The camera body's own number, which tells two of one model apart.
    pub fn serial_number(&self) -> Option<&str> {
        let mut tags = self.tags.iter();
        let (_, number) = tags.find(|(name, _)| name == "CameraSerialNumber")?;
        Some(number)
    }
}

#[derive(Debug)]
pub enum ImageError {
    Unsupported(String),
    Corrupt(String),
    Io(std::io::Error),
    NoPreview,
    /// The decoder failed on this file. Another try may go better.
    Crashed(String),
    /// The decoder itself does not work. This says nothing about the photo.
    Decoder(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(why) => write!(f, "unsupported file: {why}"),
            Self::Corrupt(why) => write!(f, "damaged file: {why}"),
            Self::Io(err) => write!(f, "could not read file: {err}"),
            Self::Crashed(why) => write!(f, "the decoder failed on this file: {why}"),
            Self::Decoder(why) => write!(f, "the photo decoder does not work: {why}"),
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
