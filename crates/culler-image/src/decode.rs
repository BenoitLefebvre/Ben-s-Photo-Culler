//! Turning a photo file of any kind into pixels. Runs in the helper process.

use crate::color::{self, Source};
use crate::psd::Psd;
use crate::raw::RawFile;
use crate::{Decoded, Frame, ImageError, LinearBuf, PixelBuf, Want, heif, meta};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::{ZByteReaderTrait, ZCursor};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::{DecoderOptions, JpegScale};

/// The most pixels an image may have. Several times more than any camera, yet
/// small enough for the memory of an ordinary computer.
const MAX_PIXELS: u64 = 400_000_000;

pub(crate) fn check_size(width: u32, height: u32) -> Result<(), ImageError> {
    match u64::from(width) * u64::from(height) {
        0 => Err(ImageError::Corrupt("the image has no pixels".into())),
        1..=MAX_PIXELS => Ok(()),
        _ => Err(ImageError::Unsupported(format!(
            "{width} x {height} pixels is too large"
        ))),
    }
}

/// What a file is, going by its content.
pub(crate) enum Kind {
    Jpeg,
    Heif,
    Psd,
    Raster(ImageFormat),
    Raw(Box<RawFile>),
}

pub(crate) fn identify(path: &Path) -> Result<Kind, ImageError> {
    let mut start = Vec::new();
    File::open(path)?.take(16).read_to_end(&mut start)?;
    Ok(match start.as_slice() {
        [0xFF, 0xD8, 0xFF, ..] => Kind::Jpeg,
        [0x89, b'P', b'N', b'G', ..] => Kind::Raster(ImageFormat::Png),
        [b'G', b'I', b'F', b'8', ..] => Kind::Raster(ImageFormat::Gif),
        [b'B', b'M', ..] => Kind::Raster(ImageFormat::Bmp),
        [b'8', b'B', b'P', b'S', ..] => Kind::Psd,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Kind::Raster(ImageFormat::WebP),
        // Canon CR3 files share this container.
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] if !brand.starts_with(b"crx ") => {
            Kind::Heif
        }
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => tiff_kind(path),
        _ => Kind::Raw(Box::new(RawFile::open(path)?)),
    })
}

/// Many RAW formats look like TIFF from the outside. LibRaw in turn takes some
/// plain TIFF files for RAW, so the name counts, and so does having a camera.
fn tiff_kind(path: &Path) -> Kind {
    let is_named_tiff = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"));
    if !is_named_tiff
        && let Ok(raw) = RawFile::open(path)
        && !raw.info().make.is_empty()
    {
        return Kind::Raw(Box::new(raw));
    }
    Kind::Raster(ImageFormat::Tiff)
}

pub(crate) fn image(path: &Path, want: Want) -> Result<Decoded, ImageError> {
    let min_edge = match want {
        Want::Preview { min_edge } => Some(min_edge),
        Want::Full => None,
    };
    let kind = identify(path)?;
    if let Kind::Raw(raw) = kind {
        return self::raw(*raw, min_edge);
    }
    let exif = meta::read_exif(path, &kind);
    let orientation = exif.as_ref().map_or(1, meta::orientation);
    let (pixels, full_size) = match kind {
        Kind::Jpeg => {
            let fallback = if exif.as_ref().is_some_and(meta::is_adobe_rgb) {
                Source::AdobeRgb
            } else {
                Source::Srgb
            };
            jpeg(&std::fs::read(path)?, min_edge, fallback)?
        }
        Kind::Heif => {
            let upright = heif::decode(&std::fs::read(path)?)?;
            reduced(unrotate(upright, orientation), min_edge)
        }
        Kind::Psd => {
            let bytes = std::fs::read(path)?;
            let psd = Psd::parse(&bytes)?;
            let source = Source::from_icc(psd.icc.map(<[u8]>::to_vec));
            let rgb = color::to_p3_from_16(&psd.rgb()?, &source);
            let (width, height) = (psd.width, psd.height);
            reduced(PixelBuf { width, height, rgb }, min_edge)
        }
        Kind::Raster(format) => reduced(raster(path, format)?, min_edge),
        Kind::Raw(_) => unreachable!("handled above"),
    };
    Ok(Decoded {
        pixels,
        full_size,
        orientation,
        as_shot_kelvin: None,
        from_preview: false,
    })
}

/// A decoder for an image that the `image` crate handles.
pub(crate) fn raster_decoder(
    path: &Path,
    format: ImageFormat,
) -> Result<impl ImageDecoder, ImageError> {
    let mut reader = ImageReader::with_format(BufReader::new(File::open(path)?), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 8);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(raster_error)?;
    let (width, height) = decoder.dimensions();
    check_size(width, height)?;
    Ok(decoder)
}

fn raster_error(err: image::ImageError) -> ImageError {
    match err {
        image::ImageError::IoError(err) if err.kind() != std::io::ErrorKind::UnexpectedEof => {
            ImageError::Io(err)
        }
        image::ImageError::Unsupported(_) | image::ImageError::Limits(_) => {
            ImageError::Unsupported(err.to_string())
        }
        _ => ImageError::Corrupt(err.to_string()),
    }
}

fn raster(path: &Path, format: ImageFormat) -> Result<PixelBuf, ImageError> {
    let mut decoder = raster_decoder(path, format)?;
    let source = Source::from_icc(decoder.icc_profile().ok().flatten());
    let image = DynamicImage::from_decoder(decoder).map_err(raster_error)?;
    let (width, height) = (image.width(), image.height());
    let has_alpha = image.color().has_alpha();
    let is_deep = image.color().bytes_per_pixel() / image.color().channel_count() > 1;
    let (rgb, alpha) = match (is_deep, has_alpha) {
        (false, false) => (color::to_p3(&image.into_rgb8(), &source), None),
        (true, false) => (color::to_p3_from_16(&image.into_rgb16(), &source), None),
        (false, true) => {
            let (rgb, alpha) = split_alpha(&image.into_rgba8());
            (color::to_p3(&rgb, &source), Some(alpha))
        }
        (true, true) => {
            let (rgb, alpha) = split_alpha(&image.into_rgba16());
            let alpha = alpha.into_iter().map(color::narrow).collect();
            (color::to_p3_from_16(&rgb, &source), Some(alpha))
        }
    };
    let mut pixels = PixelBuf { width, height, rgb };
    if let Some(alpha) = alpha {
        blend_over_gray(&mut pixels, &alpha);
    }
    Ok(pixels)
}

fn split_alpha<V: Copy>(rgba: &[V]) -> (Vec<V>, Vec<V>) {
    let pixels = rgba.as_chunks::<4>().0.iter();
    let rgb = pixels.clone().flat_map(|p| [p[0], p[1], p[2]]).collect();
    (rgb, pixels.map(|p| p[3]).collect())
}

pub(crate) fn blend_over_gray(pixels: &mut PixelBuf, alpha: &[u8]) {
    const GRAY: u32 = 128;
    for (pixel, &alpha) in pixels.rgb.as_chunks_mut::<3>().0.iter_mut().zip(alpha) {
        let alpha = u32::from(alpha);
        for value in pixel {
            *value = ((u32::from(*value) * alpha + GRAY * (255 - alpha) + 127) / 255) as u8;
        }
    }
}

/// Shrinks an image to about `min_edge`, as JPEG previews are by their own
/// decoder, and gives its size before that.
fn reduced(pixels: PixelBuf, min_edge: Option<u32>) -> (PixelBuf, (u32, u32)) {
    let full_size = (pixels.width, pixels.height);
    let long_edge = pixels.width.max(pixels.height);
    match min_edge.map(|min_edge| min_edge.max(1)) {
        Some(min_edge) if long_edge > min_edge.saturating_mul(2) => {
            (shrink(&pixels, long_edge / min_edge), full_size)
        }
        _ => (pixels, full_size),
    }
}

/// Averages squares of `by` pixels. Smaller ones at the edges count too.
fn shrink(pixels: &PixelBuf, by: u32) -> PixelBuf {
    let (width, height) = (pixels.width.div_ceil(by), pixels.height.div_ceil(by));
    let row_len = pixels.width as usize * 3;
    let by = by as usize;
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for rows in pixels.rgb.chunks(row_len * by) {
        for left in (0..row_len).step_by(by * 3) {
            let right = (left + by * 3).min(row_len);
            let mut sums = [0u64; 3];
            for row in rows.chunks_exact(row_len) {
                for pixel in row[left..right].as_chunks::<3>().0.iter() {
                    for (sum, &value) in sums.iter_mut().zip(pixel) {
                        *sum += u64::from(value);
                    }
                }
            }
            let count = (rows.len() / row_len * (right - left) / 3) as u64;
            rgb.extend(sums.map(|sum| ((sum + count / 2) / count) as u8));
        }
    }
    PixelBuf { width, height, rgb }
}

/// Rearranges an upright image so that applying `orientation` gives it back.
fn unrotate(upright: PixelBuf, orientation: u8) -> PixelBuf {
    if !(2..=8).contains(&orientation) {
        return upright;
    }
    let (shown_width, shown_height) = (upright.width as usize, upright.height as usize);
    let (width, height) = if orientation >= 5 {
        (shown_height, shown_width)
    } else {
        (shown_width, shown_height)
    };
    let mut rgb = vec![0; upright.rgb.len()];
    let mut from = upright.rgb.as_chunks::<3>().0.iter();
    for y in 0..shown_height {
        for x in 0..shown_width {
            // Where the pixel shown at (x, y) is stored.
            let (sx, sy) = match orientation {
                2 => (width - 1 - x, y),
                3 => (width - 1 - x, height - 1 - y),
                4 => (x, height - 1 - y),
                5 => (y, x),
                6 => (y, height - 1 - x),
                7 => (width - 1 - y, height - 1 - x),
                _ => (width - 1 - y, x),
            };
            let at = (sy * width + sx) * 3;
            rgb[at..at + 3].copy_from_slice(from.next().expect("one pixel for each place"));
        }
    }
    PixelBuf {
        width: width as u32,
        height: height as u32,
        rgb,
    }
}

fn jpeg_options() -> DecoderOptions {
    DecoderOptions::default()
        .set_max_width(u16::MAX.into())
        .set_max_height(u16::MAX.into())
        // Show what there is of a damaged photo.
        .set_strict_mode(false)
        .jpeg_set_out_colorspace(ColorSpace::RGB)
}

fn jpeg_error(err: impl std::fmt::Display) -> ImageError {
    ImageError::Corrupt(err.to_string())
}

/// A JPEG decoder that has read everything before the pixels, and its size.
pub(crate) fn jpeg_header<T: ZByteReaderTrait>(
    reader: T,
) -> Result<(JpegDecoder<T>, (u32, u32)), ImageError> {
    let mut decoder = JpegDecoder::new_with_options(reader, jpeg_options());
    decoder.decode_headers().map_err(jpeg_error)?;
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| jpeg_error("the JPEG has no size"))?;
    let (width, height) = (width as u32, height as u32);
    check_size(width, height)?;
    Ok((decoder, (width, height)))
}

/// Decodes a JPEG, at reduced size if it is more than twice `min_edge`. Also
/// gives its full size. `fallback` applies if it has no color profile.
fn jpeg(
    bytes: &[u8],
    min_edge: Option<u32>,
    fallback: Source,
) -> Result<(PixelBuf, (u32, u32)), ImageError> {
    let (mut decoder, full_size) = jpeg_header(ZCursor::new(bytes))?;
    let scale = min_edge.and_then(|min_edge| jpeg_scale(full_size, min_edge));
    if scale.is_some() {
        decoder.set_options(jpeg_options().jpeg_set_scale(scale));
    }
    let rgb = decoder.decode().map_err(jpeg_error)?;
    let (width, height) = decoder
        .output_dimensions()
        .ok_or_else(|| jpeg_error("the JPEG has no size"))?;
    if rgb.len() != width * height * 3 {
        return Err(jpeg_error("the JPEG has an unexpected number of pixels"));
    }
    let source = decoder.icc_profile().map_or(fallback, Source::Icc);
    let pixels = PixelBuf {
        width: width as u32,
        height: height as u32,
        rgb: color::to_p3(&rgb, &source),
    };
    Ok((pixels, full_size))
}

/// The smallest scale that keeps the long edge at `min_edge` or more.
fn jpeg_scale((width, height): (u32, u32), min_edge: u32) -> Option<JpegScale> {
    let long_edge = width.max(height) as usize;
    let min_edge = min_edge as usize;
    if long_edge <= min_edge.saturating_mul(2) {
        return None;
    }
    [
        JpegScale::Eighth,
        JpegScale::Quarter,
        JpegScale::ThreeEighths,
        JpegScale::Half,
    ]
    .into_iter()
    .find(|s| (long_edge * s.numerator()).div_ceil(s.denominator()) >= min_edge)
}

/// A JPEG inside a RAW file.
struct Preview {
    index: i32,
    width: u32,
    height: u32,
    /// Present if the size had to be read from it.
    jpeg: Option<Vec<u8>>,
}

impl Preview {
    fn long_edge(&self) -> u32 {
        self.width.max(self.height)
    }

    fn decode(self, raw: &mut RawFile, min_edge: Option<u32>) -> Result<PixelBuf, ImageError> {
        let bytes = match self.jpeg {
            Some(bytes) => bytes,
            None => raw.thumb(self.index)?,
        };
        let fallback = if raw.info().adobe_rgb {
            Source::AdobeRgb
        } else {
            Source::Srgb
        };
        Ok(jpeg(&bytes, min_edge, fallback)?.0)
    }
}

/// The JPEGs in a RAW file, smallest first. Those whose size the file does not
/// list are left out, or with `read_unlisted` read in full to find it.
fn previews(raw: &mut RawFile, read_unlisted: bool) -> Vec<Preview> {
    let mut found = Vec::new();
    for thumb in raw.info().thumbs.clone() {
        let mut preview = Preview {
            index: thumb.index,
            width: thumb.width,
            height: thumb.height,
            jpeg: None,
        };
        if !thumb.is_jpeg {
            continue;
        }
        if thumb.width == 0 || thumb.height == 0 {
            if !read_unlisted {
                continue;
            }
            let Ok(bytes) = raw.thumb(thumb.index) else {
                continue;
            };
            let Ok((_, size)) = jpeg_header(ZCursor::new(&bytes)) else {
                continue;
            };
            (preview.width, preview.height) = size;
            preview.jpeg = Some(bytes);
        }
        found.push(preview);
    }
    // Some small previews have black bars to fill another shape.
    let Frame { width, height, .. } = raw.info().frame;
    let shape = f64::from(width) / f64::from(height);
    let has_shape = |p: &Preview| {
        let ratio = f64::from(p.width) / f64::from(p.height) / shape;
        (0.98..1.02).contains(&ratio)
    };
    if found.iter().any(has_shape) {
        found.retain(has_shape);
    }
    found.sort_by_key(Preview::long_edge);
    found
}

fn raw(mut raw: RawFile, min_edge: Option<u32>) -> Result<Decoded, ImageError> {
    let info = raw.info();
    let frame = info.frame;
    let (orientation, as_shot_kelvin) = (info.orientation, info.as_shot_kelvin);
    let decoded = |pixels, full_size, from_preview| Decoded {
        pixels,
        full_size,
        orientation,
        as_shot_kelvin,
        from_preview,
    };
    let full_size = (frame.width, frame.height);

    if let Some(pixels) = match min_edge {
        Some(min_edge) => raw_preview(&mut raw, min_edge),
        None => camera_jpeg(&mut raw, full_size),
    } {
        return Ok(decoded(pixels, full_size, true));
    }
    match raw.decode(min_edge.is_some()) {
        Ok(linear) => {
            let (linear, full_size) = trim(linear, raw.info(), min_edge.is_some());
            Ok(decoded(color::linear_to_p3(&linear), full_size, false))
        }
        // Damaged sensor data, or a kind that LibRaw cannot decode.
        Err(err) => previews(&mut raw, true)
            .into_iter()
            .rev()
            .find_map(|preview| preview.decode(&mut raw, min_edge).ok())
            .map(|pixels| decoded(pixels, full_size, true))
            .ok_or(err),
    }
}

/// The smallest preview that is large enough, or the largest. Damaged ones are
/// passed over.
fn raw_preview(raw: &mut RawFile, min_edge: u32) -> Option<PixelBuf> {
    let is_enough = |p: &Preview| p.long_edge() >= min_edge;
    // Reading an unlisted preview takes megabytes, so look at the listed first.
    let mut found = previews(raw, false);
    if !found.iter().any(is_enough) {
        found = previews(raw, true);
    }
    let (enough, mut too_small): (Vec<_>, Vec<_>) = found.into_iter().partition(is_enough);
    too_small.reverse();
    enough
        .into_iter()
        .chain(too_small)
        .find_map(|preview| preview.decode(raw, Some(min_edge)).ok())
}

/// The camera's own JPEG if it is as large as the RAW image.
fn camera_jpeg(raw: &mut RawFile, full_size: (u32, u32)) -> Option<PixelBuf> {
    previews(raw, true)
        .into_iter()
        .filter(|p| (p.width, p.height) == full_size)
        .find_map(|preview| preview.decode(raw, None).ok())
}

/// Cuts a decoded RAW image to the photo's frame, and gives the full size of
/// what is left.
fn trim(linear: LinearBuf, info: &crate::RawInfo, is_half: bool) -> (LinearBuf, (u32, u32)) {
    let by = if is_half { 2 } else { 1 };
    if (linear.width, linear.height) != (info.width.div_ceil(by), info.height.div_ceil(by)) {
        // LibRaw reshaped the image, as for sensors with diagonal pixels, so
        // the frame does not apply.
        let full_size = (linear.width * by, linear.height * by);
        return (linear, full_size);
    }
    let Frame {
        left,
        top,
        width,
        height,
    } = info.frame;
    let (left, top) = (left / by, top / by);
    let (out_width, out_height) = (width.div_ceil(by), height.div_ceil(by));
    let (out_width, out_height) = (
        out_width.min(linear.width - left),
        out_height.min(linear.height - top),
    );
    let mut rgb = Vec::with_capacity(out_width as usize * out_height as usize * 3);
    for row in linear
        .rgb
        .chunks_exact(linear.width as usize * 3)
        .skip(top as usize)
        .take(out_height as usize)
    {
        rgb.extend_from_slice(&row[left as usize * 3..(left + out_width) as usize * 3]);
    }
    let trimmed = LinearBuf {
        width: out_width,
        height: out_height,
        rgb,
    };
    (trimmed, (width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One byte per pixel, repeated for each channel.
    fn buf(width: u32, height: u32, values: &[u8]) -> PixelBuf {
        let rgb = values.iter().flat_map(|&v| [v; 3]).collect();
        PixelBuf { width, height, rgb }
    }

    #[test]
    fn unrotate_undoes_each_orientation() {
        // How each orientation shows the stored image `1 2 3 / 4 5 6`.
        let shown: [(u32, u32, [u8; 6]); 8] = [
            (3, 2, [1, 2, 3, 4, 5, 6]),
            (3, 2, [3, 2, 1, 6, 5, 4]),
            (3, 2, [6, 5, 4, 3, 2, 1]),
            (3, 2, [4, 5, 6, 1, 2, 3]),
            (2, 3, [1, 4, 2, 5, 3, 6]),
            (2, 3, [4, 1, 5, 2, 6, 3]),
            (2, 3, [6, 3, 5, 2, 4, 1]),
            (2, 3, [3, 6, 2, 5, 1, 4]),
        ];
        for (orientation, (width, height, values)) in (1..).zip(shown) {
            let stored = unrotate(buf(width, height, &values), orientation);
            assert_eq!(stored, buf(3, 2, &[1, 2, 3, 4, 5, 6]), "{orientation}");
        }
    }

    #[test]
    fn shrink_averages_and_keeps_the_edges() {
        let small = shrink(&buf(3, 3, &[0, 10, 50, 20, 30, 70, 90, 110, 200]), 2);
        assert_eq!(small, buf(2, 2, &[15, 60, 100, 200]));
    }

    #[test]
    fn trim_keeps_only_the_frame() {
        let info = crate::RawInfo {
            width: 4,
            height: 3,
            frame: Frame {
                left: 1,
                top: 1,
                width: 2,
                height: 2,
            },
            ..Default::default()
        };
        let linear = |width, height, values: &[u16]| LinearBuf {
            width,
            height,
            rgb: values.iter().flat_map(|&v| [v; 3]).collect(),
        };
        let full = linear(4, 3, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        let expected = linear(2, 2, &[5, 6, 9, 10]);
        assert_eq!(trim(full, &info, false), (expected, (2, 2)));
        let half = linear(2, 2, &[1, 2, 3, 4]);
        assert_eq!(trim(half, &info, true), (linear(1, 1, &[1]), (2, 2)));
        let reshaped = linear(3, 1, &[1, 2, 3]);
        assert_eq!(trim(reshaped.clone(), &info, false), (reshaped, (3, 1)));
    }
}
