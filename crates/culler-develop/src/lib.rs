//! Turning edit settings into pixels.
//!
//! Pixels in and out are 8-bit Display P3 with the sRGB transfer curve. Call
//! [`apply_geometry`] first, then [`develop_preview`], so that fewer pixels
//! are developed. [`develop_raw`] starts from sensor data instead, and does
//! all of it.

#![forbid(unsafe_code)]

mod cpu;
mod exposure;
mod geometry;
mod params;
mod raw;
mod tones;

pub use cpu::{WhitePoint, develop_preview};
pub use exposure::{Clip, ClipMask, Histogram, clip_mask, histogram};
pub use geometry::{Geometry, apply_geometry, into_geometry, map_area, map_point, output_size};
pub use params::{
    Badge, Hsl, LENS_CORRECTIONS, Parametric, Params, SHARPENING, Sharpening, badge, not_shown,
    only_aligns_colors,
};
pub use raw::{
    Brightness, Camera, Job, LensLight, Noise, Whole, aligns_colors, camera, corner_light,
    develop_raw, develop_raw_and_brightness, develop_raw_in_steps, is_developed, noise_patches,
    sensor_edge, sensor_part, uses_lens_profile, white_balance, whole,
};
pub use tones::match_tones;
