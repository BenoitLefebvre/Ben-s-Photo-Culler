//! HEIC and AVIF files, read through libheif.

use crate::color::{self, Rows, Source};
use crate::decode::{Budget, LARGE, Stop, TOO_LARGE, check_size, reduction, result_bytes};
use crate::embedded::MAX_BLOCK;
use crate::{ImageError, PixelBuf};
use libheif_rs::{
    ColorSpace, DecodingOptions, HeifContext, HeifError, HeifErrorCode, HeifErrorSubCode,
    ImageHandle, LibHeif, RgbChroma, StreamReader,
};
use std::fs::File;
use std::io::BufReader;

/// An open file. Its pixels are read only when decoded.
pub(crate) struct HeifFile {
    handle: ImageHandle,
    /// The handle reads through this, so it comes second and is dropped last.
    context: HeifContext<'static>,
}

fn heif_error(err: HeifError) -> ImageError {
    match err.code {
        HeifErrorCode::UnsupportedFileType | HeifErrorCode::UnsupportedFeature => {
            ImageError::Unsupported(err.to_string())
        }
        _ => ImageError::Corrupt(err.to_string()),
    }
}

impl HeifFile {
    pub(crate) fn open(file: File) -> Result<Self, ImageError> {
        let len = file.metadata()?.len();
        let reader = StreamReader::new(BufReader::new(file), len);
        let mut context = HeifContext::new().map_err(heif_error)?;
        let mut limits = context.security_limits();
        limits.set_max_color_profile_size(MAX_BLOCK as u32);
        limits.set_max_total_memory(LARGE);
        context.set_security_limits(&limits).map_err(heif_error)?;
        context.read_reader(Box::new(reader)).map_err(heif_error)?;
        let handle = context.primary_image_handle().map_err(heif_error)?;
        Ok(Self { handle, context })
    }

    /// Size of the image as it is meant to be seen.
    pub(crate) fn size(&self) -> (u32, u32) {
        (self.handle.width(), self.handle.height())
    }

    pub(crate) fn is_grayscale(&self) -> bool {
        matches!(
            self.handle.preferred_decoding_colorspace(),
            Ok(ColorSpace::Monochrome)
        )
    }

    /// The EXIF block, as a TIFF structure.
    pub(crate) fn exif(&self) -> Option<Vec<u8>> {
        let items = self.handle.all_metadata();
        let exif = items.into_iter().find(|m| m.item_type.0 == *b"Exif")?;
        // The first four bytes say how far away it starts.
        let (distance, rest) = exif.raw_data.split_first_chunk()?;
        let start = usize::try_from(u32::from_be_bytes(*distance)).ok()?;
        rest.get(start..).map(<[u8]>::to_vec)
    }

    pub(crate) fn xmp(&self) -> Option<Vec<u8>> {
        let items = self.handle.all_metadata();
        items
            .into_iter()
            .find(|m| m.content_type == "application/rdf+xml")
            .map(|m| m.raw_data)
    }

    fn source(&self) -> Source {
        if let Some(icc) = self.handle.color_profile_raw() {
            return Source::Icc(icc.data);
        }
        // The transfer curve is taken as sRGB even if the file says otherwise:
        // HDR curves would come out nearly black.
        self.handle
            .color_profile_nclx()
            .map_or(Source::Srgb, |nclx| {
                Source::Primaries(nclx.color_primaries() as u8)
            })
    }

    /// The image as it is meant to be seen: libheif applies the rotation,
    /// mirroring and crop that these formats have of their own.
    pub(crate) fn decode(
        &mut self,
        min_edge: Option<u32>,
        budget: &Budget,
    ) -> Result<PixelBuf, Stop> {
        let (width, height) = self.size();
        check_size(width, height)?;
        let has_alpha = self.handle.has_alpha_channel();
        let (chroma, channels) = if has_alpha {
            (RgbChroma::Rgba, 4)
        } else {
            (RgbChroma::Rgb, 3)
        };
        let by = reduction((width, height), min_edge);
        let area = u64::from(width) * u64::from(height);
        // Three planes, their conversion to RGB, and the result, which may be
        // rotated into another copy.
        let plane_bytes = u64::from(self.handle.luma_bits_per_pixel().div_ceil(8));
        let result = result_bytes((width, height), by);
        budget.check(area * (3 * plane_bytes + channels as u64) + result * 2)?;
        if budget.allow_large {
            let mut limits = self.context.security_limits();
            limits.set_max_total_memory(TOO_LARGE);
            self.context
                .set_security_limits(&limits)
                .map_err(heif_error)?;
        }

        let mut options = DecodingOptions::new()
            .ok_or_else(|| ImageError::Io(std::io::ErrorKind::OutOfMemory.into()))?;
        options.set_convert_hdr_to_8bit(true);
        let image = LibHeif::new()
            .decode(&self.handle, ColorSpace::Rgb(chroma), Some(options))
            .map_err(|err| match err.sub_code {
                HeifErrorSubCode::SecurityLimitExceeded => budget.exceeded(),
                _ => heif_error(err).into(),
            })?;
        let plane = image
            .planes()
            .interleaved
            .ok_or_else(|| ImageError::Corrupt("the image has no pixels".into()))?;
        check_size(plane.width, plane.height)?;
        let rows = Rows {
            data: plane.data,
            stride: plane.stride,
            channels,
            width: plane.width,
            height: plane.height,
        };
        Ok(color::finish(&rows, &self.source(), by))
    }
}
