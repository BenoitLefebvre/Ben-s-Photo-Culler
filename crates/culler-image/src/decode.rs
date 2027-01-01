//! Turning a photo file of any kind into pixels. Runs in the helper process.

use crate::color::{self, Rows, Source};
use crate::embedded::{self, Embedded};
use crate::heif::HeifFile;
use crate::psd::PsdFile;
use crate::raw::RawFile;
use crate::tiff::{self, Contents};
use crate::{ColorMode, Decoded, Frame, ImageError, PixelBuf, RawInfo, Want, meta, pages};
use image::codecs::png::PngDecoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::os::unix::fs::FileExt;
use std::path::Path;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::{ZByteReaderTrait, ZCursor};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::{DecoderOptions, JpegScale};

pub(crate) mod gray;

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

/// Above this many bytes, an image counts as large, and only two of those are
/// decoded at once.
pub const LARGE: u64 = 300_000_000;
/// Above this many bytes, an image is not decoded at all.
pub(crate) const TOO_LARGE: u64 = 3_000_000_000;

/// Why decoding ended without an image.
#[derive(Debug)]
pub(crate) enum Stop {
    Failed(ImageError),
    /// It would take about so many bytes, which is more than allowed. Beyond
    /// `LARGE`, it needs the permission that large images need.
    Large(u64),
}

impl From<ImageError> for Stop {
    fn from(err: ImageError) -> Self {
        Self::Failed(err)
    }
}

impl From<std::io::Error> for Stop {
    fn from(err: std::io::Error) -> Self {
        Self::Failed(err.into())
    }
}

/// How much memory decoding may take.
pub(crate) struct Budget {
    pub allow_large: bool,
    /// The most without that, if it is less than `LARGE`.
    pub modest: u64,
}

impl Budget {
    /// The most that decoding may take.
    fn limit(&self) -> u64 {
        match self.allow_large {
            true => TOO_LARGE,
            false => self.modest.min(LARGE),
        }
    }

    /// For when a decoder itself finds that it needs more than the limit.
    pub(crate) fn exceeded(&self) -> Stop {
        if self.allow_large {
            ImageError::Unsupported("the image needs too much memory to decode".into()).into()
        } else {
            // More than that, but not how much.
            Stop::Large(LARGE + 1)
        }
    }

    /// `bytes` is an estimate of the most that decoding takes at one time.
    pub(crate) fn check(&self, bytes: u64) -> Result<(), Stop> {
        if bytes > TOO_LARGE {
            let gigabytes = bytes as f64 / 1e9;
            let text = format!("the image needs about {gigabytes:.1} GB of memory to decode");
            return Err(ImageError::Unsupported(text).into());
        }
        if bytes > self.limit() {
            return Err(Stop::Large(bytes));
        }
        Ok(())
    }
}

/// What a file is, going by its content.
pub(crate) enum Kind {
    Jpeg,
    Heif(HeifFile),
    Psd(PsdFile),
    Raster(ImageFormat),
    /// With the directories of the file, if it is built like TIFF.
    Raw(Box<RawFile>, Contents),
    /// Built like TIFF and surely RAW, but LibRaw does not accept it.
    RejectedRaw(ImageError, Contents),
}

pub(crate) fn identify(path: &Path) -> Result<Kind, ImageError> {
    let file = File::open(path)?;
    let mut start = Vec::new();
    (&file).take(16).read_to_end(&mut start)?;
    Ok(match start.as_slice() {
        [0xFF, 0xD8, 0xFF, ..] => Kind::Jpeg,
        [0x89, b'P', b'N', b'G', ..] => Kind::Raster(ImageFormat::Png),
        [b'G', b'I', b'F', b'8', ..] => Kind::Raster(ImageFormat::Gif),
        [b'B', b'M', ..] => Kind::Raster(ImageFormat::Bmp),
        [b'8', b'B', b'P', b'S', ..] => Kind::Psd(PsdFile::open(file)?),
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
            let mut file = file;
            file.rewind()?;
            Kind::Heif(HeifFile::open(file)?)
        }
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => tiff_kind(path, &file),
        _ => Kind::Raw(Box::new(RawFile::open(path)?), Contents::default()),
    })
}

/// Many RAW formats look like TIFF from the outside. LibRaw in turn takes some
/// plain TIFF files for RAW, so the name and what is inside count as well.
fn tiff_kind(path: &Path, file: &File) -> Kind {
    /// Extensions of RAW formats built like TIFF.
    const RAW: [&str; 24] = [
        "3fr", "arw", "cr2", "dcr", "dng", "erf", "fff", "gpr", "iiq", "k25", "kdc", "mef", "mos",
        "nef", "nrw", "orf", "pef", "ptx", "raw", "rw2", "rwl", "sr2", "srf", "srw",
    ];
    let is_named = |names: &[&str]| {
        path.extension()
            .is_some_and(|e| names.iter().any(|name| e.eq_ignore_ascii_case(name)))
    };
    let contents = tiff::scan(file).unwrap_or_default();
    let is_surely_raw = is_named(&RAW) || contents.is_raw();
    match RawFile::open(path) {
        Ok(raw)
            if is_surely_raw || (!is_named(&["tif", "tiff"]) && !raw.info().make.is_empty()) =>
        {
            Kind::Raw(Box::new(raw), contents)
        }
        Err(err) if is_surely_raw => Kind::RejectedRaw(err, contents),
        _ => Kind::Raster(ImageFormat::Tiff),
    }
}

pub(crate) fn image(path: &Path, want: Want, budget: &Budget) -> Result<Decoded, Stop> {
    let min_edge = match want {
        Want::Preview { min_edge } => Some(min_edge),
        Want::Full => None,
    };
    let kind = identify(path)?;
    if let Kind::Raw(raw, _) = kind {
        return self::raw(*raw, min_edge, budget);
    }
    let exif = meta::read_exif(path, Some(&kind));
    let orientation = exif.as_ref().map_or(1, meta::orientation);
    let is_adobe_rgb = exif.as_ref().is_some_and(meta::is_adobe_rgb);
    let mut from_preview = false;
    let (pixels, full_size) = match kind {
        Kind::Jpeg => {
            budget.check(std::fs::metadata(path)?.len())?;
            jpeg(&std::fs::read(path)?, min_edge, is_adobe_rgb, budget)?
        }
        Kind::Heif(mut file) => {
            let (width, height) = file.size();
            let upright = file.decode(min_edge, budget)?;
            // The size is that of the upright image.
            let full_size = if orientation >= 5 {
                (height, width)
            } else {
                (width, height)
            };
            (unrotate(upright, orientation), full_size)
        }
        Kind::Psd(psd) => {
            let full_size = (psd.width, psd.height);
            check_size(psd.width, psd.height)?;
            (
                psd.decode(reduction(full_size, min_edge), budget)?,
                full_size,
            )
        }
        Kind::Raster(format) => raster(path, format, min_edge, budget)?,
        Kind::RejectedRaw(err, contents) => {
            from_preview = true;
            let file = File::open(path)?;
            let previews = usable_previews(&file, &contents);
            let full_size = rejected_size(&contents, &previews);
            let previews = in_order_of_use(previews, min_edge);
            match decode_first(
                previews,
                Origin::File(&file),
                is_adobe_rgb,
                min_edge,
                budget,
            )? {
                Some(pixels) => (pixels, full_size),
                None => return Err(err.into()),
            }
        }
        Kind::Raw(..) => unreachable!("handled above"),
    };
    Ok(Decoded {
        pixels,
        full_size,
        orientation,
        as_shot_kelvin: None,
        as_shot_tint: None,
        from_preview,
    })
}

/// The most bytes that decoding takes for an ordinary photo of this size, with 8
/// bits for each color, that is neither a JPEG nor a RAW file. `min_edge` is that
/// of `Want::Preview`.
pub fn usual_bytes(size: (u32, u32), min_edge: Option<u32>) -> u64 {
    // HEIC with transparency takes the most: see `HeifFile::decode`.
    area(size) * 7 + result_bytes(size, reduction(size, min_edge)) * 2
}

/// Bytes of the result, `by` times smaller than the image.
pub(crate) fn result_bytes((width, height): (u32, u32), by: u32) -> u64 {
    area((width.div_ceil(by), height.div_ceil(by))) * 3
}

fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

/// By how much to shrink an image other than a JPEG, so that its long edge
/// stays at `min_edge` or more. Like JPEG, only from more than twice that.
pub(crate) fn reduction((width, height): (u32, u32), min_edge: Option<u32>) -> u32 {
    let long_edge = width.max(height);
    match min_edge.map(|min_edge| min_edge.max(1)) {
        Some(min_edge) if long_edge > min_edge.saturating_mul(2) => long_edge / min_edge,
        _ => 1,
    }
}

/// A decoder for an image that the `image` crate handles, and what else is in
/// the file. The decoder keeps what it needs for its work below `max_bytes`,
/// but the image itself is up to the caller.
pub(crate) fn raster_decoder(
    path: &Path,
    format: ImageFormat,
    max_bytes: u64,
) -> Result<(Box<dyn ImageDecoder>, Embedded), image::ImageError> {
    let file = File::open(path)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(max_bytes);
    if format == ImageFormat::Png {
        let (png, embedded) = embedded::png(file)?;
        return Ok((Box::new(PngDecoder::with_limits(png, limits)?), embedded));
    }
    let mut embedded = match format {
        ImageFormat::WebP => embedded::webp(&file),
        ImageFormat::Tiff => {
            let contents = tiff::scan(&file)?;
            let read = |place: Option<(u64, u64)>| {
                let (at, len) = place?;
                embedded::read_block(&file, at, len)
            };
            Embedded {
                icc: read(contents.icc),
                xmp: read(contents.xmp),
            }
        }
        _ => Embedded::default(),
    };
    let mut reader = ImageReader::with_format(BufReader::new(file), format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    if format == ImageFormat::Gif {
        // Limited to 50 MB by the decoder.
        embedded.icc = decoder.icc_profile().ok().flatten();
        embedded.xmp = decoder.xmp_metadata().ok().flatten();
        embedded.icc.take_if(|icc| icc.len() > embedded::MAX_BLOCK);
    }
    Ok((Box::new(decoder), embedded))
}

/// How an image that the `image` crate handles stores its colors.
pub(crate) fn raster_color_mode(format: ImageFormat, file: &File, tiff: &Contents) -> ColorMode {
    match format {
        ImageFormat::Gif => ColorMode::Indexed,
        ImageFormat::Png => {
            let mut color_type = [2];
            let _ = file.read_exact_at(&mut color_type, 25);
            match color_type[0] {
                0 | 4 => ColorMode::Grayscale,
                3 => ColorMode::Indexed,
                _ => ColorMode::Rgb,
            }
        }
        ImageFormat::Tiff => match tiff.photometric {
            Some(0 | 1) => ColorMode::Grayscale,
            Some(2 | 6) => ColorMode::Rgb,
            Some(3) => ColorMode::Indexed,
            Some(5) => ColorMode::Cmyk,
            Some(8..=10) => ColorMode::Lab,
            _ => ColorMode::Other,
        },
        _ => ColorMode::Rgb,
    }
}

pub(crate) fn raster_error(err: image::ImageError) -> ImageError {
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

fn raster(
    path: &Path,
    format: ImageFormat,
    min_edge: Option<u32>,
    budget: &Budget,
) -> Result<(PixelBuf, (u32, u32)), Stop> {
    let stop = |err| match err {
        image::ImageError::Limits(_) => budget.exceeded(),
        err => raster_error(err).into(),
    };
    let (decoder, embedded) = raster_decoder(path, format, budget.limit()).map_err(stop)?;
    let full_size = decoder.dimensions();
    check_size(full_size.0, full_size.1)?;
    let by = reduction(full_size, min_edge);
    let decoded = decoder.total_bytes();
    // What decoders hold besides the image: some until they are done, and WebP
    // for longer.
    let (passing, lasting) = match format {
        ImageFormat::Png | ImageFormat::Bmp => (0, 0),
        ImageFormat::WebP => (0, decoded / 2),
        // The frame has its own size. It is read as numbers of colors and, if
        // it does not fill the screen, turned into a second image.
        ImageFormat::Gif => {
            let frame = embedded::gif_frame(File::open(path)?).unwrap_or_default();
            let copy = if frame == full_size { 0 } else { 4 };
            (area(frame) * (1 + copy), 0)
        }
        _ => (decoded, 0),
    };
    // Colors in floating point are turned into 16-bit ones first.
    let color = decoder.color_type();
    let depth = u32::from(color.bytes_per_pixel() / color.channel_count());
    let is_float = depth == 4;
    let converted = if is_float { decoded / 2 } else { 0 };
    let result = result_bytes(full_size, by);
    let strips = color::working_bytes(full_size.0, full_size.1, depth.min(2), by);
    let highest = passing.max(converted + strips + result) + lasting;
    budget.check(decoded.saturating_add(highest))?;

    let source = Source::from_icc(embedded.icc);
    let image = DynamicImage::from_decoder(decoder).map_err(stop)?;
    let pixels = match image {
        DynamicImage::ImageLuma8(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageLumaA8(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageRgb8(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageRgba8(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageLuma16(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageLumaA16(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageRgb16(i) => finish(&i, full_size, &source, by),
        DynamicImage::ImageRgba16(i) => finish(&i, full_size, &source, by),
        other => finish(&other.into_rgba16(), full_size, &source, by),
    };
    Ok((pixels, full_size))
}

fn finish<V: color::Sample>(
    data: &[V],
    (width, height): (u32, u32),
    source: &Source,
    by: u32,
) -> PixelBuf {
    let stride = data.len() / height as usize;
    let rows = Rows {
        data,
        stride,
        channels: stride / width as usize,
        width,
        height,
    };
    color::finish(&rows, source, by)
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

/// Reads everything before the pixels, and gives the size.
fn read_jpeg_header<T: ZByteReaderTrait>(
    decoder: &mut JpegDecoder<T>,
) -> Result<(u32, u32), ImageError> {
    decoder.decode_headers().map_err(jpeg_error)?;
    let size = decoder.dimensions();
    let (width, height) = size.ok_or_else(|| jpeg_error("the JPEG has no size"))?;
    Ok((width as u32, height as u32))
}

/// What the start of a JPEG tells. Either can be there without the other.
pub(crate) struct JpegHeader {
    pub size: Result<(u32, u32), ImageError>,
    pub xmp: Option<Vec<u8>>,
    pub color_mode: Option<ColorMode>,
    /// Photoshop's resources.
    pub resources: Option<Vec<u8>>,
}

pub(crate) fn describe_jpeg<T: ZByteReaderTrait>(reader: T) -> JpegHeader {
    let mut decoder = JpegDecoder::new_with_options(reader, jpeg_options());
    let size = read_jpeg_header(&mut decoder);
    JpegHeader {
        size,
        xmp: decoder.xmp().cloned(),
        color_mode: decoder.input_colorspace().map(|colors| match colors {
            ColorSpace::Luma => ColorMode::Grayscale,
            ColorSpace::CMYK | ColorSpace::YCCK => ColorMode::Cmyk,
            ColorSpace::RGB | ColorSpace::YCbCr => ColorMode::Rgb,
            _ => ColorMode::Other,
        }),
        resources: decoder.iptc().cloned(),
    }
}

/// Decodes a JPEG, at reduced size if it is more than twice `min_edge`. Also
/// gives its full size. `is_adobe_rgb` counts if it has no color profile.
fn jpeg(
    bytes: &[u8],
    min_edge: Option<u32>,
    is_adobe_rgb: bool,
    budget: &Budget,
) -> Result<(PixelBuf, (u32, u32)), Stop> {
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), jpeg_options());
    let full_size = read_jpeg_header(&mut decoder)?;
    check_size(full_size.0, full_size.1)?;
    let scale = min_edge.and_then(|min_edge| jpeg_scale(full_size, min_edge));
    if scale.is_some() {
        decoder.set_options(jpeg_options().jpeg_set_scale(scale));
    }
    let (width, height) = decoder
        .output_dimensions()
        .ok_or_else(|| jpeg_error("the JPEG has no size"))?;
    let (width, height) = (width as u32, height as u32);
    // The decoder goes row by row, unless the JPEG is progressive: then it holds
    // every coefficient at full size, two bytes each.
    let coefficients = if decoder.buffers_all_coefficients() == Some(true) {
        area(full_size) * 6
    } else {
        0
    };
    budget.check(bytes.len() as u64 + area((width, height)) * 3 + coefficients)?;

    let len = area((width, height)) * 3;
    if decoder.output_buffer_size().map(|size| size as u64) != Some(len) {
        return Err(jpeg_error("the JPEG has an unexpected number of pixels").into());
    }
    let mut rgb = pages::zeroed(len as usize);
    decoder.decode_into(&mut rgb).map_err(jpeg_error)?;
    let source = match decoder.icc_profile() {
        Some(icc) => Source::Icc(icc),
        None if is_adobe_rgb => Source::AdobeRgb,
        None => Source::Srgb,
    };
    drop(decoder);
    color::convert_in_place(&mut rgb, &source);
    Ok((PixelBuf { width, height, rgb }, full_size))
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
    width: u32,
    height: u32,
    jpeg: Jpeg,
}

enum Jpeg {
    /// Its start and length in the file.
    Place(u64, usize),
    /// Its place in LibRaw's list.
    Index(i32),
}

/// Where to read previews from.
enum Origin<'a> {
    File(&'a File),
    Raw(&'a mut RawFile),
}

impl Preview {
    fn long_edge(&self) -> u32 {
        self.width.max(self.height)
    }

    /// `start` is the JPEG, or as much of it as has the size.
    fn measured(start: &[u8], jpeg: Jpeg) -> Option<Self> {
        let (width, height) = describe_jpeg(ZCursor::new(start)).size.ok()?;
        Some(Self {
            width,
            height,
            jpeg,
        })
    }

    fn has_shape(&self, (width, height): (u32, u32)) -> bool {
        let shape = |w: u32, h: u32| f64::from(w) / f64::from(h);
        let ratio = shape(self.width, self.height) / shape(width, height);
        (0.98..1.02).contains(&ratio)
    }
}

/// The JPEGs in a RAW file, smallest first. Those whose size the file does not
/// list are left out, or with `read_unlisted` read in full to find it.
fn previews(raw: &mut RawFile, read_unlisted: bool) -> Vec<Preview> {
    let mut found = Vec::new();
    for thumb in raw.info().thumbs.clone() {
        if !thumb.is_jpeg {
            continue;
        }
        if thumb.width != 0 && thumb.height != 0 {
            found.push(Preview {
                width: thumb.width,
                height: thumb.height,
                jpeg: Jpeg::Index(thumb.index),
            });
        } else if read_unlisted {
            // Read again if used, so that only one is held at a time.
            let bytes = raw.thumb(thumb.index).ok();
            let measure = |bytes: Vec<u8>| Preview::measured(&bytes, Jpeg::Index(thumb.index));
            found.extend(bytes.and_then(measure));
        }
    }
    // Some small previews have black bars to fill another shape.
    let Frame { width, height, .. } = raw.info().frame;
    if found.iter().any(|p| p.has_shape((width, height))) {
        found.retain(|p| p.has_shape((width, height)));
    }
    found.sort_by_key(Preview::long_edge);
    found
}

/// The JPEGs in a RAW file that LibRaw does not accept, smallest first. Tiny
/// ones do not count: they would pass for a complete but tiny photo.
fn usable_previews(file: &File, contents: &Contents) -> Vec<Preview> {
    const MIN_EDGE: u32 = 500;
    /// Enough for everything before the pixels.
    const MAX_HEADER: usize = 1 << 20;
    let measure = |&(at, len): &(u64, usize)| {
        let mut start = vec![0; len.min(MAX_HEADER)];
        file.read_exact_at(&mut start, at).ok()?;
        Preview::measured(&start, Jpeg::Place(at, len))
    };
    let mut found: Vec<_> = contents
        .jpegs
        .iter()
        .filter_map(measure)
        .filter(|p| p.long_edge() >= MIN_EDGE)
        .collect();
    found.sort_by_key(Preview::long_edge);
    found
}

/// The full size of a RAW photo that LibRaw does not accept. The sensor data
/// has a slightly larger size than the photo, but nothing better is known.
fn rejected_size(contents: &Contents, previews: &[Preview]) -> (u32, u32) {
    match (contents.raw_size, previews.last()) {
        (Some(size), Some(largest)) if !largest.has_shape(size) => (largest.width, largest.height),
        (Some(size), _) => size,
        (None, Some(largest)) => (largest.width, largest.height),
        (None, None) => (0, 0),
    }
}

/// The same, for the metadata.
pub(crate) fn rejected_raw_size(path: &Path, contents: &Contents) -> Option<(u32, u32)> {
    let previews = usable_previews(&File::open(path).ok()?, contents);
    Some(rejected_size(contents, &previews)).filter(|&size| area(size) > 0)
}

/// Puts the smallest preview that is large enough first, or the largest, and
/// after it those to use if it is damaged.
fn in_order_of_use(previews: Vec<Preview>, min_edge: Option<u32>) -> Vec<Preview> {
    let min_edge = min_edge.unwrap_or(u32::MAX);
    let (mut order, mut too_small): (Vec<_>, Vec<_>) = previews
        .into_iter()
        .partition(|p| p.long_edge() >= min_edge);
    too_small.reverse();
    order.append(&mut too_small);
    order
}

/// `None` if it cannot be read.
fn preview_bytes(
    preview: &Preview,
    origin: &mut Origin,
    budget: &Budget,
) -> Result<Option<Vec<u8>>, Stop> {
    Ok(match (&preview.jpeg, origin) {
        (&Jpeg::Place(at, len), Origin::File(file)) => {
            budget.check(len as u64)?;
            let mut bytes = vec![0; len];
            file.read_exact_at(&mut bytes, at).map(|()| bytes).ok()
        }
        (&Jpeg::Index(index), Origin::Raw(raw)) => raw.thumb(index).ok(),
        _ => None,
    })
}

/// Decodes the first preview that is not damaged.
fn decode_first(
    previews: Vec<Preview>,
    mut origin: Origin,
    is_adobe_rgb: bool,
    min_edge: Option<u32>,
    budget: &Budget,
) -> Result<Option<PixelBuf>, Stop> {
    for preview in previews {
        let Some(bytes) = preview_bytes(&preview, &mut origin, budget)? else {
            continue;
        };
        match jpeg(&bytes, min_edge, is_adobe_rgb, budget) {
            Ok((pixels, _)) => return Ok(Some(pixels)),
            Err(Stop::Large(bytes)) => return Err(Stop::Large(bytes)),
            Err(Stop::Failed(_)) => {}
        }
    }
    Ok(None)
}

fn raw(mut raw: RawFile, min_edge: Option<u32>, budget: &Budget) -> Result<Decoded, Stop> {
    let info = raw.info().clone();
    let full_size = (info.frame.width, info.frame.height);
    let decoded = |pixels, from_preview| Decoded {
        pixels,
        full_size,
        orientation: info.orientation,
        as_shot_kelvin: info.as_shot_kelvin,
        as_shot_tint: info.as_shot_tint,
        from_preview,
    };

    let mut found = previews(&mut raw, false);
    if let Some(min_edge) = min_edge {
        // Reading an unlisted preview takes megabytes, so only if needed.
        if found.iter().all(|p| p.long_edge() < min_edge) {
            found = previews(&mut raw, true);
        }
        found = in_order_of_use(found, Some(min_edge));
    } else {
        // The camera's own JPEG, if it is as large as the RAW image.
        found = previews(&mut raw, true);
        found.retain(|p| (p.width, p.height) == full_size);
    }
    let is_adobe_rgb = info.adobe_rgb;
    if let Some(pixels) =
        decode_first(found, Origin::Raw(&mut raw), is_adobe_rgb, min_edge, budget)?
    {
        return Ok(decoded(pixels, true));
    }

    let is_half = min_edge.is_some();
    // LibRaw 0.22 was measured at 6.3 and, with what is made here, 13.9. The
    // second counts as more, so that beyond the largest sensors, with 151
    // megapixels, photos are refused: they would leave no room for the app.
    let bytes_per_pixel = if is_half { 7 } else { 19 };
    let bytes = area((info.width, info.height)) * bytes_per_pixel;
    let developed = match budget.check(bytes) {
        // Half-size decoding is slow and uses every core, whatever its size.
        Ok(()) | Err(Stop::Large(_)) if !budget.allow_large => {
            return Err(Stop::Large(bytes.max(LARGE + 1)));
        }
        Ok(()) => raw.decode_p3(is_half, |size| frame_in(size, &info, is_half)),
        Err(Stop::Large(bytes)) => return Err(Stop::Large(bytes)),
        Err(Stop::Failed(err)) => Err(err),
    };
    match developed {
        Ok(pixels) => Ok(decoded(pixels, false)),
        // Damaged sensor data, a kind that LibRaw cannot decode, or too much.
        Err(err) => {
            let found = in_order_of_use(previews(&mut raw, true), min_edge);
            decode_first(found, Origin::Raw(&mut raw), is_adobe_rgb, min_edge, budget)?
                .map(|pixels| decoded(pixels, true))
                .ok_or(Stop::Failed(err))
        }
    }
}

/// The photo's frame in a decoded RAW image, which may be at half size.
fn frame_in((image_width, image_height): (u32, u32), info: &RawInfo, is_half: bool) -> Frame {
    let by = if is_half { 2 } else { 1 };
    let Frame {
        left,
        top,
        width,
        height,
    } = info.frame;
    let is_everything = (width, height) == (info.width, info.height);
    let expected = (info.width.div_ceil(by), info.height.div_ceil(by));
    if is_everything || (image_width, image_height) != expected {
        return Frame {
            left: 0,
            top: 0,
            width: image_width,
            height: image_height,
        };
    }
    let (left, top) = (left / by, top / by);
    Frame {
        left,
        top,
        width: width.div_ceil(by).min(image_width - left),
        height: height.div_ceil(by).min(image_height - top),
    }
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
    fn the_frame_is_found_at_both_sizes() {
        let frame = |left, top, width, height| Frame {
            left,
            top,
            width,
            height,
        };
        let mut info = RawInfo {
            width: 11,
            height: 9,
            frame: frame(3, 2, 7, 6),
            ..Default::default()
        };
        assert_eq!(frame_in((11, 9), &info, false), info.frame);
        assert_eq!(frame_in((6, 5), &info, true), frame(1, 1, 4, 3));
        // Everything, even where halving rounds differently.
        info.frame = frame(0, 0, 11, 9);
        assert_eq!(frame_in((5, 4), &info, true), frame(0, 0, 5, 4));
    }

    /// LibRaw's own copy of the image is the measure.
    #[test]
    #[ignore = "needs CULLER_SAMPLES"]
    fn a_raw_image_taken_row_by_row_is_the_same() {
        let folder = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES");
        let mut extensions = std::collections::HashSet::new();
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            let extension = path.extension().unwrap().to_ascii_lowercase();
            if extension == "xmp" || !extensions.insert(extension) {
                continue;
            }
            let mut raw = RawFile::open(&path).unwrap();
            let info = raw.info().clone();
            for is_half in [true, false] {
                let linear = raw.decode(is_half).unwrap();
                let frame = frame_in((linear.width, linear.height), &info, is_half);
                let expected = color::linear_to_p3(&linear, frame);
                drop(linear);
                let found = raw.decode_p3(is_half, |size| frame_in(size, &info, is_half));
                assert!(found.unwrap() == expected);
            }
        }
        assert!(extensions.len() > 1);
    }

    #[test]
    fn budgets_sort_images_by_size() {
        let ask_for = |modest, allow_large, bytes| {
            Budget {
                allow_large,
                modest,
            }
            .check(bytes)
        };
        assert!(ask_for(20_000_000, false, 20_000_000).is_ok());
        assert!(matches!(
            ask_for(20_000_000, false, 20_000_001),
            Err(Stop::Large(20_000_001))
        ));
        assert!(ask_for(20_000_000, true, 20_000_001).is_ok());
        let ask = |allow_large, bytes| ask_for(u64::MAX, allow_large, bytes);
        assert!(ask(false, 300_000_000).is_ok());
        assert!(matches!(
            ask(false, 300_000_001),
            Err(Stop::Large(300_000_001))
        ));
        assert!(ask(true, 3_000_000_000).is_ok());
        for allow_large in [false, true] {
            let result = ask(allow_large, 3_000_000_001);
            let Err(Stop::Failed(ImageError::Unsupported(text))) = result else {
                panic!("expected it to be refused");
            };
            assert!(text.contains("3.0 GB"), "{text}");
        }
    }
}
