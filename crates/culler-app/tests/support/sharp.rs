//! Photos made up to be sharp or blurred where the camera focused.

use super::*;

pub const EOS: &str = "Canon EOS R5";
/// As small as the pictures that Canon puts into RAW files.
pub const SIZE: (u32, u32) = (1620, 1080);

/// A JPEG of light discs, with edges as wide as `blur` says, in pixels: 0.3 is
/// sharp, 0.8 is not sure, and 3 is blurred.
pub fn discs(blur: f32) -> Vec<u8> {
    let middle = (SIZE.0 as i16, SIZE.1 as i16);
    let exif = focus_exif(EOS, 1, SIZE, &[(middle.0 / 9, middle.1 / 9, 0, 0)]);
    jpeg(&picture(blur), Some(exif))
}

/// The same from a camera that does not say where it focused.
pub fn without_focus(blur: f32) -> Vec<u8> {
    jpeg(&picture(blur), Some(camera_exif("X-1", "", 100)))
}

fn picture(blur: f32) -> RgbImage {
    const EVERY: f32 = 36.0;
    RgbImage::from_fn(SIZE.0, SIZE.1, |x, y| {
        let from_center = |at: u32| at as f32 % EVERY - EVERY / 2.0;
        let distance = from_center(x).hypot(from_center(y));
        // Close to the edge that a Gaussian leaves.
        let part = 0.5 + 0.5 * ((EVERY / 3.0 - distance) / (blur * 1.25)).tanh();
        let light = 60.0 + 130.0 * part;
        Rgb([light as u8, (light * 0.95) as u8, (light * 0.85) as u8])
    })
}
