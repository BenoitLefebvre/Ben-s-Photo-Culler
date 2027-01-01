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

/// The same, taken so many milliseconds after the start of the minute.
pub fn taken(millis: u32, blur: f32) -> Vec<u8> {
    let size = (SIZE.0 as i16, SIZE.1 as i16);
    let exif = exif::Exif::at(millis).focus(size, [size.0 / 9, size.1 / 9, 0, 0]);
    jpeg(&picture(blur), Some(exif.bytes()))
}

/// The same with another blur around the focus point, which is at `place` of the
/// picture as stored, and turned as `orientation` says.
pub fn turned(orientation: u8, place: (f32, f32), at_focus: f32, elsewhere: f32) -> Vec<u8> {
    const REACH: f32 = 220.0;
    let (width, height) = (SIZE.0 as f32, SIZE.1 as f32);
    let from_middle = ((place.0 - 0.5) * width, (0.5 - place.1) * height);
    let area = (60, 60, from_middle.0 as i16, from_middle.1 as i16);
    let mut image = picture(elsewhere);
    let subject = picture(at_focus);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let from_focus = (x as f32 - place.0 * width).hypot(y as f32 - place.1 * height);
        if from_focus < REACH {
            *pixel = *subject.get_pixel(x, y);
        }
    }
    jpeg(&image, Some(focus_exif(EOS, orientation, SIZE, &[area])))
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
