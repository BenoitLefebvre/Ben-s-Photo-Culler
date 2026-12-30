//! HEIC and AVIF files, read through libheif.

use crate::color::{self, Source};
use crate::decode::{blend_over_gray, check_size};
use crate::{ImageError, PixelBuf};
use libheif_rs::{
    ColorSpace, DecodingOptions, HeifContext, HeifError, HeifErrorCode, ImageHandle, LibHeif,
    RgbChroma,
};

fn heif_error(err: HeifError) -> ImageError {
    match err.code {
        HeifErrorCode::UnsupportedFileType | HeifErrorCode::UnsupportedFeature => {
            ImageError::Unsupported(err.to_string())
        }
        _ => ImageError::Corrupt(err.to_string()),
    }
}

fn source(handle: &ImageHandle) -> Source {
    if let Some(icc) = handle.color_profile_raw() {
        return Source::Icc(icc.data);
    }
    // The transfer curve is taken as sRGB even if the file says otherwise:
    // HDR curves would come out nearly black.
    handle.color_profile_nclx().map_or(Source::Srgb, |nclx| {
        Source::Primaries(nclx.color_primaries() as u8)
    })
}

/// The image as it is meant to be seen: libheif applies the rotation, mirroring
/// and crop that these formats have of their own.
pub(crate) fn decode(bytes: &[u8]) -> Result<PixelBuf, ImageError> {
    let context = HeifContext::read_from_bytes(bytes).map_err(heif_error)?;
    let handle = context.primary_image_handle().map_err(heif_error)?;
    check_size(handle.width(), handle.height())?;
    let has_alpha = handle.has_alpha_channel();
    let (chroma, channels) = if has_alpha {
        (RgbChroma::Rgba, 4)
    } else {
        (RgbChroma::Rgb, 3)
    };
    let mut options = DecodingOptions::new()
        .ok_or_else(|| ImageError::Io(std::io::ErrorKind::OutOfMemory.into()))?;
    options.set_convert_hdr_to_8bit(true);
    let image = LibHeif::new()
        .decode(&handle, ColorSpace::Rgb(chroma), Some(options))
        .map_err(heif_error)?;
    let plane = image
        .planes()
        .interleaved
        .ok_or_else(|| ImageError::Corrupt("the image has no pixels".into()))?;
    let (width, height) = (plane.width, plane.height);
    check_size(width, height)?;

    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    let mut alpha = Vec::new();
    for row in plane.data.chunks(plane.stride).take(height as usize) {
        let row = &row[..width as usize * channels];
        if has_alpha {
            for pixel in row.as_chunks::<4>().0.iter() {
                rgb.extend_from_slice(&pixel[..3]);
                alpha.push(pixel[3]);
            }
        } else {
            rgb.extend_from_slice(row);
        }
    }
    let rgb = color::to_p3(&rgb, &source(&handle));
    let mut pixels = PixelBuf { width, height, rgb };
    if has_alpha {
        blend_over_gray(&mut pixels, &alpha);
    }
    Ok(pixels)
}

/// What a file holds besides pixels.
pub(crate) struct Description {
    /// Size of the image as it is meant to be seen.
    pub size: (u32, u32),
    /// A TIFF structure, as in other EXIF blocks.
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
}

pub(crate) fn describe(bytes: &[u8]) -> Result<Description, ImageError> {
    let context = HeifContext::read_from_bytes(bytes).map_err(heif_error)?;
    let handle = context.primary_image_handle().map_err(heif_error)?;
    let mut found = Description {
        size: (handle.width(), handle.height()),
        exif: None,
        xmp: None,
    };
    for item in handle.all_metadata() {
        if item.item_type.0 == *b"Exif" {
            found.exif = tiff_part(&item.raw_data).map(<[u8]>::to_vec);
        } else if item.content_type == "application/rdf+xml" {
            found.xmp = Some(item.raw_data);
        }
    }
    Ok(found)
}

/// Skips to the TIFF structure, whose distance the first four bytes give.
fn tiff_part(exif: &[u8]) -> Option<&[u8]> {
    let (distance, rest) = exif.split_first_chunk()?;
    rest.get(usize::try_from(u32::from_be_bytes(*distance)).ok()?..)
}
