//! Developing a RAW photo from what its sensor measured.
//!
//! The values and formulas come from comparing RAW photos with their exports
//! from Lightroom. They hold only for the cameras listed in [`camera`].

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "nothing develops RAW photos yet")
)]
mod camera;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "nothing develops RAW photos yet")
)]
mod noise;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "nothing develops RAW photos yet")
)]
mod tone;

pub use camera::{Camera, LensLight, camera, corner_light, is_developed};
