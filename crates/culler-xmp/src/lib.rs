//! Reading and writing XMP sidecars.

#![forbid(unsafe_code)]

mod ns;
mod read;
mod write;

use std::collections::BTreeMap;
use std::fmt;

pub use read::{copyright_notice, keyword_list, merge, parse};
pub use write::{Change, apply};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rating {
    Rejected,
    /// `Stars(0)` is unrated.
    Stars(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Label {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
    Other(String),
}

/// A crop as stored in `crs:CropLeft` and friends: edges as fractions of the
/// image, `angle` in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub angle: f32,
}

/// The Camera Raw (`crs:`) settings of a photo.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Develop {
    pub crop: Option<Crop>,
    /// Single-valued settings, named without the `crs:` prefix.
    pub fields: BTreeMap<String, String>,
    /// Point lists such as `ToneCurvePV2012`, in file order.
    pub curves: BTreeMap<String, Vec<(f32, f32)>>,
    pub look_name: Option<String>,
    pub has_masks: bool,
    pub has_healing: bool,
    /// A Point Color adjustment that changes something.
    pub has_point_color: bool,
    /// An AI effect that is computed when the photo is rendered: Lens Blur.
    pub has_ai: bool,
}

impl Develop {
    /// The setting `name` as a number, such as `0.7` for `"+0.70"`.
    pub fn number(&self, name: &str) -> Option<f32> {
        read::number(self.fields.get(name)?)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct XmpData {
    pub rating: Option<Rating>,
    pub label: Option<Label>,
    /// The label property is present but empty: the user removed the label.
    pub label_cleared: bool,
    /// EXIF orientation, 1 to 8.
    pub orientation: Option<u8>,
    pub develop: Option<Develop>,
    /// The extension of the photo this sidecar belongs to.
    pub sidecar_for_extension: Option<String>,
    /// `dc:subject`: at most 1000 different ones of at most 256 characters,
    /// without surrounding spaces, in file order. Longer ones are cut.
    pub keywords: Vec<String>,
    /// `dc:rights` in its default language, at most 1000 characters of it.
    pub copyright: Option<String>,
    /// Lightroom has worked on the photo, according to the history or the tool
    /// that is named. After [`merge`] only the sidecar counts: a photo that
    /// Lightroom exported says the same, but need not be in its catalog.
    pub is_from_lightroom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmpError {
    Malformed(String),
    /// Not UTF-8, or declared to be something else.
    Encoding,
    /// The file is sound, but it stores something in a way that cannot be
    /// handled, or a requested value cannot be stored.
    Unsupported(String),
}

impl fmt::Display for XmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(detail) => write!(f, "malformed XMP: {detail}"),
            Self::Encoding => f.write_str("XMP is not encoded as UTF-8"),
            Self::Unsupported(detail) => write!(f, "unsupported XMP: {detail}"),
        }
    }
}

impl std::error::Error for XmpError {}
