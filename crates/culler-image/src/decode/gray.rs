//! The brightness of a photo, large enough to judge how sharp it is and no
//! larger, since every photo of a folder is asked for it.

use super::{
    Budget, Kind, Origin, Preview, Stop, area, check_size, identify, image, in_order_of_use,
    jpeg_error, jpeg_options, preview_bytes, previews, read_jpeg_header, usable_previews,
};
use crate::sharpness::SMALLEST;
use crate::{GrayPicture, PixelBuf, Want};
use std::fs::File;
use std::path::Path;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::JpegScale;

/// More pixels than this tell no more. JPEG files up to half as much again are
/// decoded as they are.
pub const ENOUGH: u32 = 4000;

/// As stored in the file, not rotated. `None` for a RAW file without a camera
/// picture that is large enough: developing it would take too long.
pub(crate) fn gray(path: &Path, budget: &Budget) -> Result<Option<GrayPicture>, Stop> {
    match identify(path)? {
        Kind::Jpeg => {
            budget.check(std::fs::metadata(path)?.len())?;
            jpeg(&std::fs::read(path)?, budget).map(Some)
        }
        Kind::Raw(mut raw, _) => {
            let mut found = previews(&mut raw, false);
            // As for images: it takes megabytes to read one that is not listed.
            if !found.iter().any(is_enough) {
                found = previews(&mut raw, true);
            }
            first(found, Origin::Raw(&mut raw), budget)
        }
        Kind::RejectedRaw(_, contents) => {
            let file = File::open(path)?;
            first(
                usable_previews(&file, &contents),
                Origin::File(&file),
                budget,
            )
        }
        Kind::Heif(_) | Kind::Psd(_) | Kind::Raster(_) => {
            let want = Want::Preview { min_edge: ENOUGH };
            Ok(Some(without_color(&image(path, want, budget)?.pixels)))
        }
    }
}

fn is_enough(preview: &Preview) -> bool {
    preview.long_edge() >= SMALLEST
}

/// Decodes the smallest preview that is large enough and not damaged.
fn first(
    mut previews: Vec<Preview>,
    mut origin: Origin,
    budget: &Budget,
) -> Result<Option<GrayPicture>, Stop> {
    previews.retain(is_enough);
    for preview in in_order_of_use(previews, Some(SMALLEST)) {
        let Some(bytes) = preview_bytes(&preview, &mut origin, budget)? else {
            continue;
        };
        match jpeg(&bytes, budget) {
            Ok(picture) => return Ok(Some(picture)),
            Err(Stop::Large(bytes)) => return Err(Stop::Large(bytes)),
            Err(Stop::Failed(_)) => {}
        }
    }
    Ok(None)
}

fn jpeg(bytes: &[u8], budget: &Budget) -> Result<GrayPicture, Stop> {
    let options = jpeg_options().jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let full_size = read_jpeg_header(&mut decoder)?;
    check_size(full_size.0, full_size.1)?;
    if let Some(scale) = scale(full_size.0.max(full_size.1)) {
        decoder.set_options(options.jpeg_set_scale(Some(scale)));
    }
    let size = decoder.output_dimensions();
    let (width, height) = size.ok_or_else(|| jpeg_error("the JPEG has no size"))?;
    let (width, height) = (width as u32, height as u32);
    // See the decoding of images.
    let coefficients = match decoder.buffers_all_coefficients() {
        Some(true) => area(full_size) * 6,
        _ => 0,
    };
    budget.check(bytes.len() as u64 + area((width, height)) + coefficients)?;
    let gray = decoder.decode().map_err(jpeg_error)?;
    if gray.len() as u64 != area((width, height)) {
        return Err(jpeg_error("the JPEG has an unexpected number of pixels").into());
    }
    Ok(GrayPicture {
        width,
        height,
        gray,
    })
}

fn scale(long_edge: u32) -> Option<JpegScale> {
    const MOST: u32 = ENOUGH / 2 * 3;
    [
        (1, None),
        (2, Some(JpegScale::Half)),
        (4, Some(JpegScale::Quarter)),
    ]
    .into_iter()
    .find(|(by, _)| long_edge.div_ceil(*by) <= MOST)
    .map_or(Some(JpegScale::Eighth), |(_, scale)| scale)
}

fn without_color(pixels: &PixelBuf) -> GrayPicture {
    let light = |&[r, g, b]: &[u8; 3]| {
        let sum = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
        ((sum + 500) / 1000) as u8
    };
    GrayPicture {
        width: pixels.width,
        height: pixels.height,
        gray: pixels.rgb.as_chunks::<3>().0.iter().map(light).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_jpeg_is_decoded_smaller() {
        for (long_edge, expected) in [
            (1620, None),
            (4000, None),
            (6000, None),
            (6001, Some(JpegScale::Half)),
            (8192, Some(JpegScale::Half)),
            (12_001, Some(JpegScale::Quarter)),
            (60_000, Some(JpegScale::Eighth)),
        ] {
            let found = scale(long_edge);
            assert_eq!(format!("{found:?}"), format!("{expected:?}"), "{long_edge}");
        }
    }

    #[test]
    fn green_is_brighter_than_blue() {
        let pixels = PixelBuf {
            width: 4,
            height: 1,
            rgb: [[255; 3], [0, 255, 0], [0, 0, 255], [0; 3]].concat(),
        };
        assert_eq!(without_color(&pixels).gray, [255, 150, 29, 0]);
    }
}
