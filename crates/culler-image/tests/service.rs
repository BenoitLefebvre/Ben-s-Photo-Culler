use culler_image::{Decoded, DecoderPool, ImageError, PixelBuf, Want};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const HELPER: &str = env!("CARGO_BIN_EXE_culler-decoder-test");
const FULL: Want = Want::Full;

fn pool() -> DecoderPool {
    DecoderPool::new(HELPER.into(), 1)
}

/// A temporary folder and a decoder.
struct Fixture {
    dir: TempDir,
    pool: DecoderPool,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            pool: pool(),
        }
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn decode(&self, name: &str, bytes: impl AsRef<[u8]>, want: Want) -> Decoded {
        let path = self.write(name, bytes);
        self.pool
            .image(&path, want)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }
}

/// Red on the left half, blue on the right.
fn red_blue(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, _| {
        Rgb(if x < width / 2 {
            [200, 30, 30]
        } else {
            [30, 30, 200]
        })
    })
}

fn encoded(image: &RgbImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn jpeg_with(image: &RgbImage, icc: Option<Vec<u8>>, exif: Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc).unwrap();
    }
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif).unwrap();
    }
    encoder
        .write_image(
            image,
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    out
}

/// EXIF with an orientation, a camera, and a capture time that has a time zone.
fn exif(orientation: u16) -> Vec<u8> {
    fn entry(tag: u16, kind: u16, count: u32, value: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(value);
        out
    }
    let o = orientation.to_le_bytes();
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend(4u16.to_le_bytes());
    out.extend(entry(0x010F, 2, 4, *b"Foo\0"));
    out.extend(entry(0x0110, 2, 4, *b"X-1\0"));
    out.extend(entry(0x0112, 3, 1, [o[0], o[1], 0, 0]));
    out.extend(entry(0x8769, 4, 1, 62u32.to_le_bytes()));
    out.extend(0u32.to_le_bytes());
    assert_eq!(out.len(), 62);
    out.extend(3u16.to_le_bytes());
    out.extend(entry(0x8827, 3, 1, [0x90, 1, 0, 0]));
    out.extend(entry(0x9003, 2, 20, 104u32.to_le_bytes()));
    out.extend(entry(0x9011, 2, 7, 124u32.to_le_bytes()));
    out.extend(0u32.to_le_bytes());
    assert_eq!(out.len(), 104);
    out.extend(b"2024:02:03 04:05:06\0");
    out.extend(b"-05:00\0");
    out
}

enum Value<'a> {
    Bytes(&'a [u8]),
    Text(&'a str),
    Shorts(&'a [u16]),
    Longs(&'a [u32]),
    Ratios(&'a [(u32, u32)]),
}

/// Writes TIFF files of any content, back to front.
struct TiffWriter(Vec<u8>);

impl TiffWriter {
    fn new() -> Self {
        Self(b"II*\0\0\0\0\0".to_vec())
    }

    /// Adds data and gives its place.
    fn data(&mut self, bytes: &[u8]) -> u32 {
        let at = self.0.len() as u32;
        self.0.extend(bytes);
        self.0.resize(self.0.len().next_multiple_of(2), 0);
        at
    }

    /// Adds a directory and gives its place. Tags must be in order.
    fn directory(&mut self, entries: &[(u16, Value)]) -> u32 {
        let mut directory = (entries.len() as u16).to_le_bytes().to_vec();
        for (tag, value) in entries {
            let (kind, size, mut bytes): (u16, usize, Vec<u8>) = match value {
                Value::Bytes(v) => (1, 1, v.to_vec()),
                Value::Text(v) => (2, 1, format!("{v}\0").into_bytes()),
                Value::Shorts(v) => (3, 2, v.iter().flat_map(|v| v.to_le_bytes()).collect()),
                Value::Longs(v) => (4, 4, v.iter().flat_map(|v| v.to_le_bytes()).collect()),
                Value::Ratios(v) => {
                    let numbers = v.iter().flat_map(|&(a, b)| [a, b]);
                    (5, 8, numbers.flat_map(u32::to_le_bytes).collect())
                }
            };
            let count = (bytes.len() / size) as u32;
            if bytes.len() > 4 {
                bytes = self.data(&bytes).to_le_bytes().to_vec();
            }
            bytes.resize(4, 0);
            directory.extend(tag.to_le_bytes());
            directory.extend(kind.to_le_bytes());
            directory.extend(count.to_le_bytes());
            directory.extend(bytes);
        }
        directory.extend([0; 4]);
        self.data(&directory)
    }

    fn finish(mut self, first_directory: u32) -> Vec<u8> {
        self.0[4..8].copy_from_slice(&first_directory.to_le_bytes());
        self.0
    }
}

/// A camera's file built like TIFF: a tiny plain image first, then sensor data
/// packed in a way that nothing can read, and perhaps a JPEG.
fn unreadable_raw(preview: Option<&RgbImage>) -> Vec<u8> {
    let mut tiff = TiffWriter::new();
    let sensor = tiff.data(&[0x55; 4000]);
    let mut inside = vec![tiff.directory(&[
        (256, Value::Longs(&[3000])),
        (257, Value::Longs(&[2000])),
        (258, Value::Shorts(&[14])),
        (259, Value::Shorts(&[61234])),
        (262, Value::Shorts(&[32803])),
        (273, Value::Longs(&[sensor])),
        (277, Value::Shorts(&[1])),
        (278, Value::Longs(&[2000])),
        (279, Value::Longs(&[4000])),
    ])];
    if let Some(preview) = preview {
        let jpeg = encoded(preview, ImageFormat::Jpeg);
        let at = tiff.data(&jpeg);
        inside.push(tiff.directory(&[
            (513, Value::Longs(&[at])),
            (514, Value::Longs(&[jpeg.len() as u32])),
        ]));
    }
    let tiny = tiff.data(&red_blue(16, 12));
    let first = tiff.directory(&[
        (256, Value::Longs(&[16])),
        (257, Value::Longs(&[12])),
        (258, Value::Shorts(&[8, 8, 8])),
        (259, Value::Shorts(&[1])),
        (262, Value::Shorts(&[2])),
        (271, Value::Text("Foo Cameras")),
        (272, Value::Text("X-1")),
        (273, Value::Longs(&[tiny])),
        (274, Value::Shorts(&[6])),
        (277, Value::Shorts(&[3])),
        (278, Value::Longs(&[12])),
        (279, Value::Longs(&[16 * 12 * 3])),
        (330, Value::Longs(&inside)),
    ]);
    tiff.finish(first)
}

/// A DNG file of even gray without a preview. `scale` is how much wider and
/// taller than stored its pixels are.
fn gray_dng(width: u32, height: u32, scale: [(u32, u32); 2]) -> Vec<u8> {
    let mut tiff = TiffWriter::new();
    let gray = 8000u16.to_le_bytes();
    let sensor = gray.repeat((width * height) as usize);
    let at = tiff.data(&sensor);
    let first = tiff.directory(&[
        (254, Value::Longs(&[0])),
        (256, Value::Longs(&[width])),
        (257, Value::Longs(&[height])),
        (258, Value::Shorts(&[16])),
        (259, Value::Shorts(&[1])),
        (262, Value::Shorts(&[32803])),
        (271, Value::Text("Foo Cameras")),
        (272, Value::Text("X-1")),
        (273, Value::Longs(&[at])),
        (274, Value::Shorts(&[1])),
        (277, Value::Shorts(&[1])),
        (278, Value::Longs(&[height])),
        (279, Value::Longs(&[sensor.len() as u32])),
        (33421, Value::Shorts(&[2, 2])),
        (33422, Value::Bytes(&[0, 1, 1, 2])),
        (50706, Value::Bytes(&[1, 4, 0, 0])),
        (50708, Value::Text("Foo X-1")),
        (50717, Value::Longs(&[65535])),
        (50718, Value::Ratios(&scale)),
    ]);
    tiff.finish(first)
}

/// The start of a PNG with 16-bit RGB or RGBA pixels, which are missing.
fn png_header(width: u32, height: u32, has_alpha: bool) -> Vec<u8> {
    let image = if has_alpha {
        image::DynamicImage::new_rgba16(1, 1)
    } else {
        image::DynamicImage::new_rgb16(1, 1)
    };
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    let mut bytes = out.into_inner();
    bytes[16..20].copy_from_slice(&width.to_be_bytes());
    bytes[20..24].copy_from_slice(&height.to_be_bytes());
    let mut crc = u32::MAX;
    for &byte in &bytes[12..29] {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 };
        }
    }
    bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
    bytes
}

/// 2024-02-03 04:05:06, as if it were UTC.
const CAPTURED: i64 = 1_706_933_106;

fn pixel(buf: &PixelBuf, x: u32, y: u32) -> [u8; 3] {
    let at = (y as usize * buf.width as usize + x as usize) * 3;
    buf.rgb[at..at + 3].try_into().unwrap()
}

#[track_caller]
fn assert_near(actual: [u8; 3], expected: [u8; 3], tolerance: u8) {
    let near = |(a, e): (&u8, &u8)| a.abs_diff(*e) <= tolerance;
    assert!(
        actual.iter().zip(&expected).all(near),
        "{actual:?} is not near {expected:?}"
    );
}

/// `red_blue` as it should come out: sRGB converted to Display P3.
#[track_caller]
fn assert_red_blue(name: &str, decoded: &Decoded, size: (u32, u32)) {
    let buf = &decoded.pixels;
    assert_eq!((buf.width, buf.height), size, "{name}");
    assert_eq!(buf.rgb.len(), (size.0 * size.1 * 3) as usize, "{name}");
    assert_near(pixel(buf, 2, 2), [184, 50, 42], 8);
    assert_near(pixel(buf, size.0 - 3, size.1 - 3), [30, 30, 192], 8);
}

#[test]
fn common_formats_decode() {
    let f = Fixture::new();
    for (name, format) in [
        ("a.jpg", ImageFormat::Jpeg),
        ("a.png", ImageFormat::Png),
        ("a.tif", ImageFormat::Tiff),
        ("a.webp", ImageFormat::WebP),
        ("a.gif", ImageFormat::Gif),
        ("a.bmp", ImageFormat::Bmp),
    ] {
        let decoded = f.decode(name, encoded(&red_blue(64, 40), format), FULL);
        assert_red_blue(name, &decoded, (64, 40));
        assert_eq!(decoded.full_size, (64, 40), "{name}");
        assert_eq!(decoded.orientation, 1, "{name}");
        assert_eq!(decoded.as_shot_kelvin, None, "{name}");
        assert_eq!(decoded.as_shot_tint, None, "{name}");
        assert!(!decoded.from_preview, "{name}");

        let metadata = f.pool.metadata(&f.dir.path().join(name)).unwrap();
        assert_eq!(metadata.dimensions, (64, 40), "{name}");
        assert_eq!(metadata.captured, None, "{name}");
    }
}

#[test]
fn content_decides_the_format_not_the_name() {
    let f = Fixture::new();
    let image = red_blue(32, 32);
    let png_as_jpg = f.decode("a.jpg", encoded(&image, ImageFormat::Png), FULL);
    assert_red_blue("png as jpg", &png_as_jpg, (32, 32));
    let jpeg_as_raw = f.decode("a.cr3", encoded(&image, ImageFormat::Jpeg), FULL);
    assert_red_blue("jpeg as cr3", &jpeg_as_raw, (32, 32));
    let tiff_as_png = f.decode("a.png", encoded(&image, ImageFormat::Tiff), FULL);
    assert_red_blue("tiff as png", &tiff_as_png, (32, 32));
}

#[test]
fn heic_and_avif_decode_upright_or_with_their_orientation() {
    use libheif_rs::{
        Channel, ColorSpace, CompressionFormat, EncoderQuality, HeifContext, LibHeif, RgbChroma,
    };
    let f = Fixture::new();
    let source = red_blue(64, 40);
    for (name, format) in [
        ("a.heic", CompressionFormat::Hevc),
        ("a.avif", CompressionFormat::Av1),
    ] {
        let mut image = libheif_rs::Image::new(64, 40, ColorSpace::Rgb(RgbChroma::Rgb)).unwrap();
        image.create_plane(Channel::Interleaved, 64, 40, 8).unwrap();
        let plane = image.planes_mut().interleaved.unwrap();
        for (row, from) in plane
            .data
            .chunks_mut(plane.stride)
            .zip(source.as_raw().chunks(64 * 3))
        {
            row[..from.len()].copy_from_slice(from);
        }
        let mut context = HeifContext::new().unwrap();
        let library = LibHeif::new();
        let mut encoder = library.encoder_for_format(format).unwrap();
        encoder.set_quality(EncoderQuality::Lossy(95)).unwrap();
        let mut handle = context.encode_image(&image, &mut encoder, None).unwrap();
        context.set_primary_image(&mut handle).unwrap();
        let plain = context.write_to_bytes().unwrap();
        assert_red_blue(name, &f.decode(name, plain, FULL), (64, 40));

        // The EXIF orientation does not rotate these formats, only their own
        // rotation does. Showing the pixels as told must give the stored image.
        context.add_exif_metadata(&handle, &exif(3)).unwrap();
        let decoded = f.decode(name, context.write_to_bytes().unwrap(), FULL);
        assert_eq!(decoded.orientation, 3, "{name}");
        assert_near(pixel(&decoded.pixels, 61, 37), [184, 50, 42], 8);
        let metadata = f.pool.metadata(&f.dir.path().join(name)).unwrap();
        assert_eq!(metadata.captured, Some(CAPTURED), "{name}");
        assert_eq!(metadata.dimensions, (64, 40), "{name}");
    }
}

/// A Photoshop file holding only a header and its flattened image.
fn psd(channels: u16, depth: u16, mode: u16, compression: u16, data: &[u8]) -> Vec<u8> {
    let mut out = b"8BPS\0\x01\0\0\0\0\0\0".to_vec();
    out.extend(channels.to_be_bytes());
    out.extend(2u32.to_be_bytes()); // height
    out.extend(3u32.to_be_bytes()); // width
    out.extend(depth.to_be_bytes());
    out.extend(mode.to_be_bytes());
    out.extend([0; 12]); // color table, resources and layers, all empty
    out.extend(compression.to_be_bytes());
    out.extend(data);
    out
}

#[test]
fn psd_uses_the_flattened_image() {
    let f = Fixture::new();
    let plain = [[200u8; 6], [30; 6], [30; 6]].concat();
    let decoded = f.decode("raw.psd", psd(3, 8, 3, 0, &plain), FULL);
    assert_eq!(decoded.full_size, (3, 2));
    assert_near(pixel(&decoded.pixels, 2, 1), [184, 50, 42], 2);

    // Six rows of two bytes each: a repeat of three.
    let mut packed = [0u8, 2].repeat(6);
    for value in [200u8, 200, 30, 30, 30, 30] {
        packed.extend([(-2i8) as u8, value]);
    }
    let decoded = f.decode("rle.psd", psd(3, 8, 3, 1, &packed), FULL);
    assert_near(pixel(&decoded.pixels, 2, 1), [184, 50, 42], 2);

    // The same with an EXIF block among its resources.
    let exif = exif(6);
    let mut resource = b"8BIM\x04\x22\0\0".to_vec();
    resource.extend((exif.len() as u32).to_be_bytes());
    resource.extend(&exif);
    resource.resize(resource.len().next_multiple_of(2), 0);
    let mut tagged = psd(3, 8, 3, 1, &packed);
    tagged.splice(30..34, (resource.len() as u32).to_be_bytes());
    tagged.splice(34..34, resource);
    let decoded = f.decode("exif.psd", tagged, FULL);
    assert_eq!(decoded.orientation, 6);
    assert_near(pixel(&decoded.pixels, 2, 1), [184, 50, 42], 2);
    let metadata = f.pool.metadata(&f.dir.path().join("exif.psd")).unwrap();
    assert_eq!(metadata.captured, Some(CAPTURED));

    let gray16 = [0x80, 0x80].repeat(6);
    let decoded = f.decode("gray.psd", psd(1, 16, 1, 0, &gray16), FULL);
    assert_near(pixel(&decoded.pixels, 0, 0), [128; 3], 2);

    let path = f.write("cut.psd", &psd(3, 8, 3, 0, &plain)[..40]);
    assert!(matches!(
        f.pool.image(&path, FULL),
        Err(ImageError::Corrupt(_))
    ));
}

#[test]
fn color_profiles_are_applied() {
    let f = Fixture::new();
    let image = RgbImage::from_pixel(32, 32, Rgb([60, 200, 60]));
    let decode = |name, icc| {
        let decoded = f.decode(name, jpeg_with(&image, icc, None), FULL);
        pixel(&decoded.pixels, 16, 16)
    };
    let untagged = decode("untagged.jpg", None);
    let srgb = moxcms::ColorProfile::new_srgb().encode().unwrap();
    let adobe = moxcms::ColorProfile::new_adobe_rgb().encode().unwrap();
    let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();

    assert_near(untagged, [104, 197, 82], 3);
    assert_near(decode("srgb.jpg", Some(srgb)), untagged, 1);
    assert_near(decode("p3.jpg", Some(p3)), [60, 200, 60], 3);
    let adobe = decode("adobe.jpg", Some(adobe));
    assert!(adobe[0] + 20 < untagged[0], "{adobe:?}");
}

/// Cameras set to Adobe RGB say so only in an EXIF sub-block.
#[test]
fn adobe_rgb_is_known_by_its_exif_mark() {
    fn block(entry: [u8; 12]) -> Vec<u8> {
        [&[1, 0][..], &entry, &[0; 4]].concat()
    }
    let mut mark = b"II*\0\x08\0\0\0".to_vec();
    mark.extend(block([0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0]));
    mark.extend(block([0x05, 0xA0, 4, 0, 1, 0, 0, 0, 44, 0, 0, 0]));
    mark.extend(block(*b"\x01\0\x02\0\x04\0\0\0R03\0"));
    let f = Fixture::new();
    let image = RgbImage::from_pixel(32, 32, Rgb([60, 200, 60]));
    let icc = moxcms::ColorProfile::new_adobe_rgb().encode().unwrap();
    let marked = f.decode("mark.jpg", jpeg_with(&image, None, Some(mark)), FULL);
    let tagged = f.decode("icc.jpg", jpeg_with(&image, Some(icc), None), FULL);
    assert_eq!(marked.pixels, tagged.pixels);
}

#[test]
fn deep_and_gray_images_decode() {
    let f = Fixture::new();
    let deep = image::ImageBuffer::from_pixel(20, 10, Rgb([0x8080u16, 0x8080, 0x8080]));
    let mut png = Cursor::new(Vec::new());
    deep.write_to(&mut png, ImageFormat::Png).unwrap();
    let decoded = f.decode("deep.png", png.into_inner(), FULL);
    assert_eq!(decoded.full_size, (20, 10));
    assert_near(pixel(&decoded.pixels, 5, 5), [128; 3], 1);

    let gray = image::GrayImage::from_pixel(20, 10, image::Luma([90]));
    for format in [ImageFormat::Png, ImageFormat::Jpeg] {
        let mut bytes = Cursor::new(Vec::new());
        gray.write_to(&mut bytes, format).unwrap();
        let decoded = f.decode("gray", bytes.into_inner(), FULL);
        assert_near(pixel(&decoded.pixels, 5, 5), [90; 3], 2);
    }
}

#[test]
fn transparency_is_shown_over_mid_gray() {
    let f = Fixture::new();
    let image = RgbaImage::from_fn(30, 10, |x, _| {
        Rgba([255, 255, 255, [0, 128, 255][x as usize / 10]])
    });
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png).unwrap();
    let decoded = f.decode("clear.png", png.into_inner(), FULL);
    assert_near(pixel(&decoded.pixels, 5, 5), [128; 3], 1);
    assert_near(pixel(&decoded.pixels, 15, 5), [192; 3], 1);
    assert_near(pixel(&decoded.pixels, 25, 5), [255; 3], 1);
}

#[test]
fn previews_are_reduced_but_never_below_the_wanted_size() {
    let f = Fixture::new();
    let image = red_blue(1000, 600);
    for (name, format) in [("a.jpg", ImageFormat::Jpeg), ("a.png", ImageFormat::Png)] {
        let bytes = encoded(&image, format);
        for min_edge in [100, 200, 300, 499] {
            let decoded = f.decode(name, &bytes, Want::Preview { min_edge });
            let (width, height) = (decoded.pixels.width, decoded.pixels.height);
            assert!(width >= min_edge, "{name} {min_edge}: {width}");
            assert!(width <= min_edge * 2, "{name} {min_edge}: {width}");
            assert_red_blue(name, &decoded, (width, height));
            assert_eq!(decoded.full_size, (1000, 600), "{name}");
        }
        for min_edge in [500, 1000, 5000] {
            let decoded = f.decode(name, &bytes, Want::Preview { min_edge });
            assert_eq!(decoded.pixels.width, 1000, "{name} {min_edge}");
        }
    }
}

#[test]
fn exif_is_read_and_pixels_stay_unrotated() {
    let f = Fixture::new();
    let bytes = jpeg_with(&red_blue(64, 40), None, Some(exif(6)));
    let decoded = f.decode("a.jpg", &bytes, FULL);
    assert_eq!(decoded.orientation, 6);
    assert_red_blue("a.jpg", &decoded, (64, 40));

    let metadata = f.pool.metadata(&f.dir.path().join("a.jpg")).unwrap();
    assert_eq!(metadata.captured, Some(CAPTURED));
    assert_eq!(metadata.camera, "Foo X-1");
    assert_eq!(metadata.iso, Some(400.0));
    assert_eq!(metadata.dimensions, (64, 40));
    assert_eq!(metadata.shutter, None);
    let orientation = ("Orientation".to_owned(), "6".to_owned());
    assert!(metadata.tags.contains(&orientation), "{:?}", metadata.tags);
    assert!(metadata.tags.is_sorted(), "{:?}", metadata.tags);
}

#[test]
fn embedded_xmp_is_extracted() {
    let f = Fixture::new();
    let xmp = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'/>";
    let jpeg = encoded(&red_blue(16, 16), ImageFormat::Jpeg);
    let mut segment = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    segment.extend(xmp);
    let mut bytes = jpeg[..2].to_vec();
    bytes.extend([0xFF, 0xE1]);
    bytes.extend((segment.len() as u16 + 2).to_be_bytes());
    bytes.extend(segment);
    bytes.extend(&jpeg[2..]);
    let metadata = f.pool.metadata(&f.write("a.jpg", bytes)).unwrap();
    assert_eq!(metadata.embedded_xmp.as_deref(), Some(&xmp[..]));

    let metadata = f.pool.metadata(&f.write("b.jpg", jpeg)).unwrap();
    assert_eq!(metadata.embedded_xmp, None);
}

#[test]
fn damaged_and_foreign_files_never_stop_the_service() {
    let mut f = Fixture::new();
    f.pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let jpeg = encoded(&red_blue(400, 300), ImageFormat::Jpeg);
    let png = encoded(&red_blue(400, 300), ImageFormat::Png);
    for cut in [2, 20, 300, jpeg.len() / 2, jpeg.len() - 10] {
        let path = f.write("cut.jpg", &jpeg[..cut.min(jpeg.len())]);
        if let Ok(decoded) = f.pool.image(&path, FULL) {
            assert_eq!(decoded.full_size, (400, 300));
        }
        let _ = f.pool.metadata(&path);
        let _ = f
            .pool
            .image(&f.write("cut.png", &png[..cut.min(png.len())]), FULL);
    }
    let text = f.write("notes.txt", "not a photo\n".repeat(100));
    assert!(matches!(
        f.pool.image(&text, FULL),
        Err(ImageError::Unsupported(_))
    ));
    assert!(f.pool.image(&f.write("empty.jpg", ""), FULL).is_err());
    let missing = f.pool.image(&f.dir.path().join("gone.jpg"), FULL);
    let Err(ImageError::Io(err)) = missing else {
        panic!("expected an I/O error, got {missing:?}");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    f.decode("good.jpg", &jpeg, FULL);
    assert_eq!(pids(f.dir.path()).len(), 1, "the helper was restarted");
}

/// A stand-in for the helper: a shell script.
fn script(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("helper.sh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The real helper with its test commands switched on. Each start adds its
/// process number to the file `pids`.
fn helper_with_test_commands(dir: &Path) -> PathBuf {
    let pids = dir.join("pids");
    let body = format!(
        "echo $$ >> '{}'\nCULLER_DECODER_TEST_COMMANDS=1 exec '{HELPER}'",
        pids.display()
    );
    script(dir, &body)
}

fn pids(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("pids")).unwrap();
    text.lines().map(str::to_owned).collect()
}

fn is_running(pid: &str) -> bool {
    let status = Command::new("kill").args(["-0", pid]).output().unwrap();
    status.status.success()
}

#[test]
fn a_crash_costs_one_file_only() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let good = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    pool.image(&good, FULL).unwrap();
    let crash = f.write("abort.test-command", "");
    assert_crash(pool.image(&crash, FULL));
    pool.image(&good, FULL).unwrap();
    pool.metadata(&good).unwrap();
    assert_eq!(pids(f.dir.path()).len(), 2);
}

#[track_caller]
fn assert_crash(result: Result<Decoded, ImageError>) {
    let Err(ImageError::Corrupt(why)) = result else {
        panic!("expected the file to be blamed, got {result:?}");
    };
    assert!(why.contains("signal: 6"), "{why}");
}

/// A helper that has not answered yet may be broken, so another is tried.
#[test]
fn a_crash_on_the_first_file_is_still_blamed_on_the_file() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let crash = f.write("abort.test-command", "");
    assert_crash(pool.image(&crash, FULL));
    // The one that was tried goes on to work.
    let good = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    pool.image(&good, FULL).unwrap();
    assert_eq!(pids(f.dir.path()).len(), 2);
}

#[test]
fn what_libraries_print_does_not_disturb_the_replies() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let png = encoded(&red_blue(16, 16), ImageFormat::Png);
    let photo = f.write("print.test-command", png);
    for _ in 0..2 {
        pool.image(&photo, FULL).unwrap();
    }
    assert_eq!(pids(f.dir.path()).len(), 1);
}

/// The app can be gone without closing the helper's input: here the input is a
/// file, and a shell stands in for the app.
#[test]
fn a_stuck_helper_ends_with_its_parent() {
    let f = Fixture::new();
    let path = f.write("hang.test-command", "");
    let path = path.to_str().unwrap();
    let mut request = (path.len() as u32 + 14).to_le_bytes().to_vec();
    request.extend(1u64.to_le_bytes());
    request.extend([1, 0, 0, 0, 0, 1]);
    request.extend(path.as_bytes());
    let request = f.write("request", request);
    let body = format!(
        "'{}' < '{}' > /dev/null &\nread -r _",
        helper_with_test_commands(f.dir.path()).display(),
        request.display()
    );
    let mut parent = Command::new("sh")
        .args(["-c", &body])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let pid = pids(f.dir.path()).remove(0);
    assert!(is_running(&pid), "the helper did not hang");
    drop(parent.stdin.take());
    parent.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_running(&pid) {
        assert!(Instant::now() < deadline, "the helper is still running");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_helper_that_died_while_idle_is_replaced() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let good = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    pool.image(&good, FULL).unwrap();
    let pid = &pids(f.dir.path())[0];
    assert!(
        Command::new("kill")
            .args(["-9", pid])
            .status()
            .unwrap()
            .success()
    );
    std::thread::sleep(Duration::from_millis(200));
    pool.image(&good, FULL).unwrap();
}

#[test]
fn test_commands_are_ignored_in_normal_use() {
    let f = Fixture::new();
    let decoded = f.decode(
        "abort.test-command",
        encoded(&red_blue(16, 16), ImageFormat::Png),
        FULL,
    );
    assert_eq!(decoded.full_size, (16, 16));
}

#[test]
fn a_request_over_the_time_limit_kills_its_helper() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1)
        .with_time_limit(Duration::from_secs(2));
    let hang = f.write("hang.test-command", "");
    let started = Instant::now();
    let Err(ImageError::Io(err)) = pool.image(&hang, FULL) else {
        panic!("expected a timeout");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_running(&pids(f.dir.path())[0]) {
        assert!(Instant::now() < deadline, "the helper is still running");
        std::thread::sleep(Duration::from_millis(20));
    }
    let good = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    pool.image(&good, FULL).unwrap();
}

#[test]
fn at_most_two_full_images_decode_at_once() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 4)
        .with_time_limit(Duration::from_secs(2));
    let hang = f.write("hang.test-command", "");
    let good = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    let large = f.write("large.png", png_header(10_000, 10_000, false));
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| pool.image(&hang, FULL));
        }
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(pids(f.dir.path()).len(), 2);
        // Previews do not wait for them.
        let started = Instant::now();
        pool.image(&good, Want::Preview { min_edge: 8 }).unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
        // Those of large images do, but without keeping a helper busy.
        pool.image(&large, Want::Preview { min_edge: 8 })
            .unwrap_err();
        assert!(started.elapsed() > Duration::from_millis(500));
    });
}

#[test]
fn images_that_need_too_much_memory_are_refused() {
    let f = Fixture::new();
    let path = f.write("huge.png", png_header(20_000, 20_000, true));
    for want in [FULL, Want::Preview { min_edge: 512 }] {
        let result = f.pool.image(&path, want);
        let Err(ImageError::Unsupported(why)) = result else {
            panic!("expected it to be refused, got {result:?}");
        };
        assert!(why.contains("GB of memory"), "{why}");
    }
    assert_eq!(f.pool.metadata(&path).unwrap().dimensions, (20_000, 20_000));
}

#[test]
fn metadata_survives_an_unreadable_image() {
    let f = Fixture::new();
    // Over the limit for pixels, but the header is fine.
    let path = f.write("huge.png", png_header(30_000, 30_000, false));
    assert!(matches!(
        f.pool.image(&path, FULL),
        Err(ImageError::Unsupported(_))
    ));
    assert_eq!(f.pool.metadata(&path).unwrap().dimensions, (30_000, 30_000));

    // EXIF and then nothing.
    let whole = jpeg_with(&red_blue(64, 40), None, Some(exif(6)));
    let after_exif = whole.windows(2).position(|w| w == [0xFF, 0xDB]).unwrap();
    let path = f.write("cut.jpg", &whole[..after_exif]);
    assert!(f.pool.image(&path, FULL).is_err());
    let metadata = f.pool.metadata(&path).unwrap();
    assert_eq!(metadata.camera, "Foo X-1");
    assert_eq!(metadata.captured, Some(CAPTURED));
    assert_eq!(metadata.dimensions, (0, 0));

    // Nothing at all.
    let path = f.write("none.jpg", [0xFF, 0xD8, 0xFF, 0xE0]);
    assert!(f.pool.metadata(&path).is_err());
}

#[test]
fn a_raw_file_that_cannot_be_read_does_not_pass_for_a_tiny_photo() {
    let f = Fixture::new();
    let without = unreadable_raw(None);
    let small = unreadable_raw(Some(&red_blue(160, 106)));
    let large = unreadable_raw(Some(&red_blue(900, 600)));
    // The same goes for one with an unhelpful name, by what is inside.
    for name in ["a.nef", "a.tif", "a"] {
        for bytes in [&without, &small] {
            let path = f.write(name, bytes);
            for want in [FULL, Want::Preview { min_edge: 8 }] {
                let result = f.pool.image(&path, want);
                assert!(result.is_err(), "{name}: {result:?}");
            }
            let metadata = f.pool.metadata(&path).unwrap();
            assert_eq!(metadata.camera, "Foo Cameras X-1", "{name}");
        }
        let path = f.write(name, &large);
        for want in [FULL, Want::Preview { min_edge: 512 }] {
            let decoded = f.pool.image(&path, want).unwrap();
            assert!(decoded.from_preview, "{name}");
            assert_red_blue(name, &decoded, (900, 600));
            assert_eq!(decoded.full_size, (3000, 2000), "{name}");
            assert_eq!(decoded.orientation, 6, "{name}");
        }
        let metadata = f.pool.metadata(&path).unwrap();
        assert_eq!(metadata.dimensions, (3000, 2000), "{name}");
    }
    // A plain TIFF with a RAW name cannot be told from a damaged RAW.
    let tiff = encoded(&red_blue(64, 40), ImageFormat::Tiff);
    assert!(f.pool.image(&f.write("b.nef", tiff), FULL).is_err());
}

/// Some sensors have pixels that are not square. The size is that of the image
/// as it comes out.
#[test]
fn sizes_agree_for_stretched_raw_images() {
    let f = Fixture::new();
    for (scale, size) in [
        ([(1, 1), (1, 1)], (200, 120)),
        ([(2, 1), (1, 1)], (400, 120)),
        ([(1, 1), (3, 2)], (200, 180)),
        // LibRaw lets a difference this small pass.
        ([(1003, 1000), (1, 1)], (200, 120)),
    ] {
        let path = f.write("a.dng", gray_dng(200, 120, scale));
        let decoded = f.pool.image(&path, FULL).unwrap();
        assert_eq!(decoded.full_size, size);
        assert_eq!((decoded.pixels.width, decoded.pixels.height), size);
        assert!(!decoded.from_preview);
        assert_eq!(f.pool.metadata(&path).unwrap().dimensions, size);
        // Without a preview in the file, one is made at half size.
        let half = f.pool.image(&path, Want::Preview { min_edge: 64 }).unwrap();
        assert_eq!(half.full_size, size);
        assert_eq!(half.pixels.width, size.0.div_ceil(2));
        assert!(!half.from_preview);
    }
}

#[test]
fn a_decoder_that_never_works_is_not_blamed_on_the_photo() {
    let f = Fixture::new();
    let photo = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    for body in [
        // Text, a length of 4 GB, an endless stream, an early exit.
        "read -r _ < /dev/null; echo 'hello, this is not a reply at all'; exec sleep 60",
        r"printf '\377\377\377\377\377\377\377\377'; exec sleep 60",
        "exec cat /dev/zero",
        "exit 0",
    ] {
        let pool =
            DecoderPool::new(script(f.dir.path(), body), 1).with_time_limit(Duration::from_secs(5));
        let started = Instant::now();
        assert_decoder_blamed(body, pool.image(&photo, FULL));
        assert!(started.elapsed() < Duration::from_secs(4), "{body}");
    }
    let missing = DecoderPool::new(f.dir.path().join("none"), 1);
    // Twice, since the first failure must give the worker back.
    for _ in 0..2 {
        assert_decoder_blamed("none", missing.image(&photo, FULL));
        assert_decoder_blamed("none", missing.metadata(&photo));
    }
}

#[track_caller]
fn assert_decoder_blamed<T: std::fmt::Debug>(name: &str, result: Result<T, ImageError>) {
    let Err(err @ ImageError::Decoder(_)) = result else {
        panic!("{name}: expected the decoder to be blamed, got {result:?}");
    };
    let text = err.to_string();
    assert!(text.contains("decoder"), "{text}");
    assert!(!text.contains("a.png"), "{text}");
}

#[test]
fn many_threads_share_a_few_helpers() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 3);
    std::thread::scope(|scope| {
        for i in 0..12u32 {
            let (pool, f) = (&pool, &f);
            scope.spawn(move || {
                let bytes = encoded(&red_blue(20 + i, 10), ImageFormat::Png);
                let path = f.write(&format!("{i}.png"), bytes);
                for _ in 0..5 {
                    let decoded = pool.image(&path, FULL).unwrap();
                    assert_eq!(decoded.full_size, (20 + i, 10));
                }
            });
        }
    });
    let started = pids(f.dir.path());
    assert!(started.len() <= 3, "{started:?}");
    drop(pool);
    let deadline = Instant::now() + Duration::from_secs(5);
    while started.iter().any(|pid| is_running(pid)) {
        assert!(Instant::now() < deadline, "helpers outlived the pool");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn samples() -> Vec<PathBuf> {
    let dir = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES must name a folder");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("CULLER_SAMPLES must be readable")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e != "xmp"))
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no photos in CULLER_SAMPLES");
    found
}

fn one_sample(extension: &str) -> PathBuf {
    samples()
        .into_iter()
        .find(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .unwrap_or_else(|| panic!("no {extension} file in CULLER_SAMPLES"))
}

/// The value of an attribute in the sidecar beside a sample.
fn sidecar_value(photo: &Path, attribute: &str) -> Option<String> {
    let text = std::fs::read_to_string(photo.with_extension("xmp")).ok()?;
    let (_, rest) = text.split_once(&format!("{attribute}=\""))?;
    Some(rest.split_once('"')?.0.to_owned())
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn every_sample_gives_a_preview_and_metadata() {
    let pool = pool();
    let mut sidecars = 0;
    for path in samples() {
        let name = path.display();
        let want = Want::Preview { min_edge: 512 };
        let started = Instant::now();
        let decoded = pool
            .image(&path, want)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let image_time = started.elapsed();
        let (width, height) = (decoded.pixels.width, decoded.pixels.height);
        assert!((512..=1024).contains(&width), "{name}: {width}x{height}");
        let (full_width, full_height) = decoded.full_size;
        let aspect = f64::from(width) / f64::from(height);
        let full_aspect = f64::from(full_width) / f64::from(full_height);
        assert!((aspect / full_aspect - 1.0).abs() < 0.01, "{name}");
        assert!(decoded.from_preview, "{name}");

        let started = Instant::now();
        let metadata = pool.metadata(&path).unwrap();
        println!(
            "{} {width}x{height}: preview {image_time:.1?}, metadata {:.1?}, {:?} K, tint {:?}",
            metadata.camera,
            started.elapsed(),
            decoded.as_shot_kelvin,
            decoded.as_shot_tint
        );
        assert!(metadata.captured.is_some(), "{name}");
        // LibRaw's clock is the stand-in for formats without readable EXIF.
        let raw = culler_image::raw::RawFile::open(&path).unwrap();
        assert_eq!(metadata.captured, Some(raw.info().captured_unix), "{name}");
        assert!(metadata.camera.contains(' '), "{name}: {}", metadata.camera);
        assert!(!metadata.lens.is_empty(), "{name}");
        assert!(metadata.iso.is_some_and(|v| v >= 50.0), "{name}");
        assert!(metadata.shutter.is_some(), "{name}");
        assert!(metadata.aperture.is_some(), "{name}");
        assert!(metadata.focal.is_some(), "{name}");
        assert!(metadata.flash.is_some(), "{name}");
        assert_eq!(metadata.dimensions, decoded.full_size, "{name}");
        assert!(metadata.embedded_xmp.is_some(), "{name}");
        assert!(metadata.tags.len() > 20, "{name}");

        // Compared with what Adobe software wrote about the same photo.
        let Some(width) = sidecar_value(&path, "tiff:ImageWidth") else {
            continue;
        };
        sidecars += 1;
        let height = sidecar_value(&path, "tiff:ImageLength").unwrap();
        assert_eq!(width, full_width.to_string(), "{name}");
        assert_eq!(height, full_height.to_string(), "{name}");
        let orientation = sidecar_value(&path, "tiff:Orientation").unwrap();
        assert_eq!(orientation, decoded.orientation.to_string(), "{name}");
        let kelvin: f32 = sidecar_value(&path, "crs:Temperature")
            .unwrap()
            .parse()
            .unwrap();
        let ours = decoded.as_shot_kelvin.unwrap();
        assert!((ours / kelvin - 1.0).abs() < 0.1, "{name}: {ours} K");
        let tint = sidecar_value(&path, "crs:Tint").unwrap();
        let tint: f32 = tint.parse().unwrap();
        let ours = decoded.as_shot_tint.unwrap();
        println!("  sidecar {kelvin} K, tint {tint}");
        assert!((ours - tint).abs() < 5.0, "{name}: tint {ours}");
    }
    assert!(sidecars > 0, "no sample has a sidecar");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn full_images_have_the_size_of_the_crop_frame() {
    let pool = pool();
    // This camera stores a full-size JPEG, which is used as it is.
    let decoded = pool.image(&one_sample("cr3"), FULL).unwrap();
    let size = (decoded.pixels.width, decoded.pixels.height);
    assert_eq!(size, (8192, 5464));
    assert_eq!(decoded.full_size, size);
    assert!(decoded.from_preview);
    // This one does not.
    let decoded = pool.image(&one_sample("raf"), FULL).unwrap();
    let size = (decoded.pixels.width, decoded.pixels.height);
    assert_eq!(size, (11648, 8736));
    assert_eq!(decoded.full_size, size);
    assert!(!decoded.from_preview);
    assert_eq!(decoded.orientation, 8);
    let mean = decoded
        .pixels
        .rgb
        .iter()
        .map(|&v| u64::from(v))
        .sum::<u64>()
        / decoded.pixels.rgb.len() as u64;
    assert!((20..200).contains(&mean), "mean {mean}");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn damaged_raw_falls_back_to_its_largest_preview() {
    let f = Fixture::new();
    let mut bytes = std::fs::read(one_sample("raf")).unwrap();
    // The sensor data is at the end of the file.
    let keep = bytes.len() / 10 * 9;
    bytes.truncate(keep);
    let decoded = f.decode("cut.raf", &bytes, FULL);
    assert!(decoded.from_preview);
    assert_eq!(decoded.pixels.width, 4000);
    assert_eq!(decoded.full_size, (11648, 8736));
}
