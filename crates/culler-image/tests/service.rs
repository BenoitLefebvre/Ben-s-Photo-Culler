use culler_image::raw::RawFile;
use culler_image::{
    ColorShift, Curve, Decoded, DecoderPool, FileStamp, Frame, ImageError, KeepError, KeptRaw,
    LARGE_IMAGE, Modest, PixelBuf, Sensor, SensorBuf, Want, usual_bytes,
};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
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

/// What a decoder at `place` in a folder is told about plug-ins.
#[cfg(unix)]
fn plug_ins(place: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join(place);
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    let script = "#!/bin/sh\nprintf %s \"$LIBHEIF_PLUGIN_PATH\" > \"$0.told\"\n";
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
    let pool = DecoderPool::new(program.clone(), 1);
    assert!(pool.metadata(Path::new("a.heic")).is_err());
    std::fs::read_to_string(program.with_added_extension("told")).unwrap()
}

/// With the default, two Fujifilm RAW files read at once take about twice the time
/// and work.
#[cfg(unix)]
#[test]
fn helpers_are_told_how_threads_wait_for_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let program = script(dir.path(), "printf %s \"$KMP_LOCK_KIND\" > \"$0.told\"");
    let pool = DecoderPool::new(program.clone(), 1);
    assert!(pool.metadata(Path::new("a.raf")).is_err());
    let told = std::fs::read_to_string(program.with_added_extension("told")).unwrap();
    // What the user has set stays.
    let given = std::env::var("KMP_LOCK_KIND");
    assert_eq!(told, given.as_deref().unwrap_or("tas"));
}

/// Another version of that library may not know the value, and says so.
#[cfg(unix)]
#[test]
fn a_kind_of_waiting_that_is_not_known_does_no_harm() {
    let f = Fixture::new();
    let heard = f.dir.path().join("heard");
    let program = script(
        f.dir.path(),
        &format!(
            "KMP_LOCK_KIND=nonsense KMP_WARNINGS=1 exec '{HELPER}' 2>> '{}'",
            heard.display()
        ),
    );
    let pool = DecoderPool::new(program, 1);
    let bytes = Mosaic::new(200, 120).dng(|c, _, _| TENTHS[usize::from(c)]);
    let path = f.write("a.dng", bytes);
    // Twice, so that anything in the way of the first answer spoils the second.
    for _ in 0..2 {
        assert_tenths(&pool.sensor(&path, 50).unwrap());
    }
    // So it was read, and told where it does not get between the answers.
    let heard = std::fs::read_to_string(heard).unwrap();
    assert!(heard.contains("KMP_LOCK_KIND"), "{heard:?}");
}

#[cfg(unix)]
#[test]
fn only_a_decoder_in_a_bundle_is_kept_from_other_plug_ins() {
    let given = std::env::var("LIBHEIF_PLUGIN_PATH").unwrap_or_default();
    assert_eq!(plug_ins("debug/culler-decoder"), given);
    let expected = if given.is_empty() {
        "/var/empty"
    } else {
        &given
    };
    assert_eq!(plug_ins("A b.app/Contents/MacOS/culler-decoder"), expected);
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

    /// Adds a directory and gives its place. Tags must be in order. Those
    /// without a value are left out.
    fn directory(&mut self, entries: &[(u16, Value)]) -> u32 {
        let mut directory = vec![0; 2];
        let mut written = 0u16;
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
            if bytes.is_empty() {
                continue;
            }
            written += 1;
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
        directory[..2].copy_from_slice(&written.to_le_bytes());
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

/// Where the pixels start in files from `dng_start`.
const SENSOR_AT: u32 = 1 << 16;

/// A DNG file up to its pixels, which have 16 bits. `scale` is how much wider
/// and taller than stored they are.
fn dng_start(
    width: u32,
    height: u32,
    scale: [(u32, u32); 2],
    preview: Option<&RgbImage>,
) -> Vec<u8> {
    let mut tiff = TiffWriter::new();
    let mut inside = Vec::new();
    if let Some(preview) = preview {
        let jpeg = encoded(preview, ImageFormat::Jpeg);
        let at = tiff.data(&jpeg);
        inside.push(tiff.directory(&[
            (254, Value::Longs(&[1])),
            (256, Value::Longs(&[preview.width()])),
            (257, Value::Longs(&[preview.height()])),
            (258, Value::Shorts(&[8, 8, 8])),
            (259, Value::Shorts(&[7])),
            (262, Value::Shorts(&[6])),
            (273, Value::Longs(&[at])),
            (277, Value::Shorts(&[3])),
            (278, Value::Longs(&[preview.height()])),
            (279, Value::Longs(&[jpeg.len() as u32])),
        ]));
    }
    let first = tiff.directory(&[
        (254, Value::Longs(&[0])),
        (256, Value::Longs(&[width])),
        (257, Value::Longs(&[height])),
        (258, Value::Shorts(&[16])),
        (259, Value::Shorts(&[1])),
        (262, Value::Shorts(&[32803])),
        (271, Value::Text("Foo Cameras")),
        (272, Value::Text("X-1")),
        (273, Value::Longs(&[SENSOR_AT])),
        (274, Value::Shorts(&[1])),
        (277, Value::Shorts(&[1])),
        (278, Value::Longs(&[height])),
        (279, Value::Longs(&[width * height * 2])),
        (330, Value::Longs(&inside)),
        (33421, Value::Shorts(&[2, 2])),
        (33422, Value::Bytes(&[0, 1, 1, 2])),
        (50706, Value::Bytes(&[1, 4, 0, 0])),
        (50708, Value::Text("Foo X-1")),
        (50717, Value::Longs(&[65535])),
        (50718, Value::Ratios(&scale)),
    ]);
    let mut bytes = tiff.finish(first);
    assert!(bytes.len() <= SENSOR_AT as usize);
    bytes.resize(SENSOR_AT as usize, 0);
    bytes
}

/// A DNG file of even gray without a preview.
fn gray_dng(width: u32, height: u32, scale: [(u32, u32); 2]) -> Vec<u8> {
    let mut bytes = dng_start(width, height, scale, None);
    let gray = 8000u16.to_le_bytes();
    bytes.extend(gray.repeat((width * height) as usize));
    bytes
}

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 };
        }
    }
    !crc
}

/// Adds a chunk to a PNG, before its pixels.
fn with_png_chunk(png: &[u8], kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    const HEADER_END: usize = 33;
    let mut out = png[..HEADER_END].to_vec();
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let crc = crc(&out[start..]);
    out.extend(crc.to_be_bytes());
    out.extend(&png[HEADER_END..]);
    out
}

/// Packs codes of any number of bits, lowest bit first.
#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    waiting: u64,
    count: u32,
}

impl BitWriter {
    fn put(&mut self, value: u32, bits: u32) {
        self.waiting |= u64::from(value) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.waiting as u8);
            self.waiting >>= 8;
            self.count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.put(0, 7);
        self.out
    }
}

/// `1 + 258 * runs` zeros, compressed as in PNG.
fn compressed_zeros(runs: u32) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.put(0b011, 3); // the last block, with the standard codes
    bits.put(0b0000_1100, 8); // a zero
    for _ in 0..runs {
        bits.put(0b1010_0011, 8); // 258 more
        bits.put(0, 5); // of the byte before
    }
    bits.put(0, 7);
    let mut out = vec![0x78, 0x01];
    out.extend(bits.finish());
    let sum = (1 + 258 * runs) % 65521;
    out.extend((sum << 16 | 1).to_be_bytes());
    out
}

/// A GIF with a tiny screen and one evenly colored frame of any size.
fn gif_with_frame(width: u16, height: u16) -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend([16, 0, 16, 0, 0x80, 0, 0]);
    out.extend([200, 30, 30, 0, 0, 0]);
    out.extend([0x2C, 0, 0, 0, 0]);
    out.extend(width.to_le_bytes());
    out.extend(height.to_le_bytes());
    out.extend([0, 2]);
    let mut bits = BitWriter::default();
    let mut left = u32::from(width) * u32::from(height);
    bits.put(4, 3); // empty the table
    loop {
        bits.put(0, 3); // one pixel
        left -= 1;
        // Each code stands for one pixel more than the one before.
        for code in 6..4095u32 {
            if left > 0 {
                bits.put(code, u32::BITS - code.leading_zeros());
                left = left.saturating_sub(code - 4);
            }
        }
        if left == 0 {
            break;
        }
        bits.put(4, 12); // the table is full
    }
    for block in bits.finish().chunks(255) {
        out.push(block.len() as u8);
        out.extend(block);
    }
    out.extend([0, 0x3B]);
    out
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
    let crc = crc(&bytes[12..29]);
    bytes[29..33].copy_from_slice(&crc.to_be_bytes());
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

/// The same pictures as in the next test, which made these files. They show that
/// a libheif that cannot write reads them.
#[test]
fn ready_made_heic_and_avif_files_decode() {
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    for extension in ["heic", "avif"] {
        let plain = files.join(format!("plain.{extension}"));
        let decoded = pool().image(&plain, FULL).unwrap();
        assert_red_blue(extension, &decoded, (64, 40));
        let turned = files.join(format!("turned.{extension}"));
        let decoded = pool().image(&turned, FULL).unwrap();
        assert_eq!(decoded.orientation, 3, "{extension}");
        assert_near(pixel(&decoded.pixels, 61, 37), [184, 50, 42], 8);
        let metadata = pool().metadata(&turned).unwrap();
        assert_eq!(metadata.captured, Some(CAPTURED), "{extension}");
    }
}

/// `CULLER_PACKAGED` names the `culler-decoder` program of a finished package, and
/// `CULLER_PHOTOS` a folder in which the files stay, to open with the app.
#[test]
#[ignore = "needs CULLER_PACKAGED and CULLER_PHOTOS"]
fn the_packaged_helper_decodes_every_kind_of_file() {
    let given = |name| std::env::var_os(name).unwrap_or_else(|| panic!("{name} must be set"));
    let pool = DecoderPool::new(given("CULLER_PACKAGED").into(), 1);
    let photos = PathBuf::from(given("CULLER_PHOTOS"));
    let files = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let jpeg = encoded(&red_blue(64, 40), ImageFormat::Jpeg);
    std::fs::write(photos.join("plain.jpg"), jpeg).unwrap();
    for name in ["plain.heic", "plain.avif"] {
        std::fs::copy(files.join(name), photos.join(name)).unwrap();
    }
    for name in ["plain.jpg", "plain.heic", "plain.avif"] {
        let decoded = pool.image(&photos.join(name), FULL).unwrap();
        assert_red_blue(name, &decoded, (64, 40));
    }
    let raw = Mosaic::new(200, 120).dng(|c, _, _| TENTHS[usize::from(c)]);
    std::fs::write(photos.join("a.dng"), raw).unwrap();
    let raw = photos.join("a.dng");
    assert_tenths(&pool.sensor(&raw, 50).unwrap());
    assert_eq!(pool.image(&raw, FULL).unwrap().full_size, (200, 120));
}

/// Elsewhere, libheif is built without what writes files: see packaging/native.sh.
#[cfg(target_os = "macos")]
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

    // PSB, for very large images, has wider lengths.
    let mut large = psd(3, 8, 3, 0, &plain);
    large[5] = 2;
    large.splice(38..38, [0; 4]);
    let decoded = f.decode("large.psb", large, FULL);
    assert_eq!(decoded.full_size, (3, 2));
    assert_near(pixel(&decoded.pixels, 2, 1), [184, 50, 42], 2);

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

/// A request as the helper gets it, without permission for large images.
/// `code` is 0 for a preview, 1 for a full image, 2 for metadata and 4 for
/// sensor data.
fn request(path: &Path, code: u8, min_edge: u32) -> Vec<u8> {
    request_with(path, code, min_edge, false)
}

fn request_with(path: &Path, code: u8, min_edge: u32, allow_large: bool) -> Vec<u8> {
    #[cfg(unix)]
    let path = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
    #[cfg(windows)]
    let path: Vec<u8> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str())
        .flat_map(u16::to_le_bytes)
        .collect();
    // Images have a limit for those without permission as well.
    let limit = if code < 2 { &[u8::MAX; 8][..] } else { &[] };
    let length = path.len() + 14 + limit.len();
    let mut request = (length as u32).to_le_bytes().to_vec();
    request.extend(1u64.to_le_bytes());
    request.push(code);
    request.extend(min_edge.to_le_bytes());
    request.push(allow_large.into());
    request.extend(limit);
    request.extend(path);
    request
}

/// A request for every pixel in a part of a photo.
fn part_request(path: &Path, part: [u32; 4]) -> Vec<u8> {
    let mut more: Vec<u8> = part.iter().flat_map(|v| v.to_le_bytes()).collect();
    more.extend(WHITE.iter().flat_map(|v| v.to_le_bytes()));
    more.push(1);
    with_more(request_with(path, 5, 0, true), &more)
}

/// To keep a photo.
fn keep_request(path: &Path) -> Vec<u8> {
    let stamp = culler_image::FileStamp::of(path).unwrap();
    let time = stamp.modified.duration_since(std::time::UNIX_EPOCH);
    let time = time.unwrap();
    let mut more = stamp.size.to_le_bytes().to_vec();
    more.push(0);
    more.extend(time.as_secs().to_le_bytes());
    more.extend(time.subsec_nanos().to_le_bytes());
    with_more(request_with(path, 9, 0, false), &more)
}

/// Every pixel in a part of the photo that is kept.
fn piece_request(part: [u32; 4]) -> Vec<u8> {
    let mut more: Vec<u8> = part.iter().flat_map(|v| v.to_le_bytes()).collect();
    more.extend(WHITE.iter().flat_map(|v| v.to_le_bytes()));
    let shift = turning();
    for curve in [shift.red, shift.blue] {
        let numbers = curve.factors.into_iter().chain([curve.end]);
        more.extend(numbers.flat_map(f32::to_le_bytes));
    }
    with_more(request_with(Path::new(""), 10, 1, false), &more)
}

/// A request with something between its numbers and its path.
fn with_more(mut request: Vec<u8>, more: &[u8]) -> Vec<u8> {
    let length = (request.len() - 4 + more.len()) as u32;
    request[..4].copy_from_slice(&length.to_le_bytes());
    request.splice(18..18, more.iter().copied());
    request
}

/// The most memory, in MB, that a helper of its own takes for one request.
fn peak(f: &Fixture, path: &Path, code: u8) -> u64 {
    peak_of(f, &request(path, code, 512))
}

#[cfg(unix)]
fn peak_of(f: &Fixture, request: &[u8]) -> u64 {
    let input = f.write("request", request);
    // Linux counts the libraries as well.
    let option = if cfg!(target_os = "macos") {
        "-l"
    } else {
        "-v"
    };
    let output = Command::new("/usr/bin/time")
        .args([option, HELPER])
        .stdin(std::fs::File::open(input).unwrap())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr);
    let number = |line: &str| -> u64 {
        let word = line
            .split_whitespace()
            .find(|word| word.parse::<u64>().is_ok());
        word.unwrap().parse().unwrap()
    };
    let find = |name| text.lines().find(|line| line.contains(name)).map(number);
    if cfg!(target_os = "macos") {
        find("peak memory footprint").unwrap() / 1_000_000
    } else {
        find("Maximum resident set size").unwrap() / 1000
    }
}

#[cfg(windows)]
fn peak_of(f: &Fixture, request: &[u8]) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    let input = f.write("request", request);
    let mut child = Command::new(HELPER)
        .stdin(std::fs::File::open(input).unwrap())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child.wait().unwrap();
    // SAFETY: the handle stays open until `child` is dropped, and the buffer is as
    // large as it says.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = size_of_val(&counters) as u32;
        let result = GetProcessMemoryInfo(child.as_raw_handle(), &raw mut counters, size);
        assert_ne!(result, 0);
        counters.PeakPagefileUsage as u64 / 1_000_000
    }
}

/// Checks that neither a preview nor metadata takes much without permission.
#[track_caller]
fn assert_modest(f: &Fixture, path: &Path) {
    let peaks = [0, 2].map(|code| peak(f, path, code));
    println!("preview {} MB, metadata {} MB", peaks[0], peaks[1]);
    assert!(peaks.iter().all(|&mb| mb < 400), "{peaks:?} MB");
}

/// 42 bytes that promise 400 million rows.
#[test]
fn a_tiny_psd_of_many_rows_takes_little_memory() {
    let f = Fixture::new();
    let mut psd = b"8BPS\0\x01\0\0\0\0\0\0\0\x03".to_vec();
    psd.extend(400_000_000u32.to_be_bytes());
    psd.extend(1u32.to_be_bytes());
    psd.extend([0, 8, 0, 3]);
    psd.extend([0; 16]);
    assert_eq!(psd.len(), 42);
    let path = f.write("a.psd", psd);
    assert_modest(&f, &path);
    assert!(f.pool.image(&path, FULL).is_err());
}

#[test]
fn a_huge_color_profile_is_ignored() {
    let f = Fixture::new();
    let mut profile = b"p\0\0".to_vec();
    profile.extend(compressed_zeros(4_000_000));
    let png = encoded(&red_blue(16, 16), ImageFormat::Png);
    let path = f.write("a.png", with_png_chunk(&png, b"iCCP", &profile));
    assert_modest(&f, &path);
    let decoded = f.pool.image(&path, FULL).unwrap();
    assert_red_blue("a.png", &decoded, (16, 16));
}

/// A file of the given length that takes little space on disk.
fn sparse(f: &Fixture, name: &str, start: &[u8], len: u64) -> PathBuf {
    let path = f.write(name, start);
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_len(len).unwrap();
    path
}

#[test]
fn one_large_jpeg_named_by_many_directories_is_read_once() {
    const LEN: u32 = 100_000_000;
    let f = Fixture::new();
    let mut tiff = TiffWriter::new();
    let at = 1 << 16;
    // The lengths differ, so that the entries do too.
    let mut directories: Vec<_> = (0..29)
        .map(|i| tiff.directory(&[(513, Value::Longs(&[at])), (514, Value::Longs(&[LEN - i]))]))
        .collect();
    let more = directories.split_off(15);
    directories.push(tiff.directory(&[(330, Value::Longs(&more))]));
    let first = tiff.directory(&[
        (271, Value::Text("Foo Cameras")),
        (330, Value::Longs(&directories)),
    ]);
    let mut bytes = tiff.finish(first);
    bytes.resize(at as usize, 0);
    bytes.extend(encoded(&red_blue(900, 600), ImageFormat::Jpeg));
    let path = sparse(&f, "a.nef", &bytes, u64::from(at + LEN));
    assert_modest(&f, &path);
    let decoded = f.pool.image(&path, Want::Preview { min_edge: 512 });
    assert_red_blue("a.nef", &decoded.unwrap(), (900, 600));
}

#[test]
fn a_gif_frame_larger_than_its_screen_counts() {
    let f = Fixture::new();
    let gif = gif_with_frame(16_000, 16_000);
    assert!(gif.len() < 500_000);
    let path = f.write("a.gif", gif);
    assert_modest(&f, &path);
    // The same kind of file at a harmless size, to know that it is valid.
    let decoded = f.decode("b.gif", gif_with_frame(1600, 1600), FULL);
    assert_eq!(decoded.full_size, (16, 16));
    assert_near(pixel(&decoded.pixels, 9, 9), [184, 50, 42], 8);
}

/// The length counts before the file is read.
#[test]
fn a_huge_jpeg_file_takes_little_memory() {
    let f = Fixture::new();
    let jpeg = encoded(&red_blue(64, 40), ImageFormat::Jpeg);
    let path = sparse(&f, "a.jpg", &jpeg, 2_000_000_000);
    assert_modest(&f, &path);
}

#[test]
fn exif_named_by_many_entries_is_copied_once() {
    let f = Fixture::new();
    let mut tiff = TiffWriter::new();
    let long = vec![b'x'; 65_000];
    let long: Vec<_> = (0..20).map(|_| Value::Bytes(&long)).collect();
    let values = (40_000..).zip(long);
    let mut entries = vec![(0x8827, Value::Shorts(&[400]))];
    entries.extend(values);
    let exif = [tiff.directory(&entries)];
    let mut entries = vec![(272, Value::Text("Foo X-1"))];
    entries.extend((0..990).map(|_| (0x8769, Value::Longs(&exif))));
    let first = tiff.directory(&entries);
    let path = f.write("a.tif", tiff.finish(first));
    assert_modest(&f, &path);
    let metadata = f.pool.metadata(&path).unwrap();
    assert_eq!(metadata.camera, "Foo X-1");
    assert_eq!(metadata.iso, Some(400.0));
}

/// The decoder needs only a few of the chunks before the pixels.
#[test]
fn many_unknown_png_chunks_are_not_kept() {
    use std::io::{Seek, SeekFrom, Write};
    const LEN: u32 = 65_000;
    const COUNT: u64 = 9_000;
    const HEADER_END: u64 = 33;
    let f = Fixture::new();
    let png = encoded(&red_blue(64, 40), ImageFormat::Png);
    let (start, rest) = png.split_at(HEADER_END as usize);
    let step = u64::from(LEN) + 12;
    let end = HEADER_END + COUNT * step;
    let path = sparse(&f, "a.png", start, end);
    let mut file = std::fs::File::options().write(true).open(&path).unwrap();
    let mut header = LEN.to_be_bytes().to_vec();
    header.extend(b"teSt");
    for i in 0..COUNT {
        file.seek(SeekFrom::Start(HEADER_END + i * step)).unwrap();
        file.write_all(&header).unwrap();
    }
    file.seek(SeekFrom::Start(end)).unwrap();
    file.write_all(rest).unwrap();
    drop(file);
    assert_modest(&f, &path);
    let decoded = f.pool.image(&path, FULL).unwrap();
    assert_red_blue("a.png", &decoded, (64, 40));
}

/// Many programs put the directory of a TIFF after its pixels.
#[test]
fn a_large_tiff_takes_little_memory_until_permitted() {
    let f = Fixture::new();
    let (width, height) = (15_000, 15_000);
    let len = width * height * 3;
    let mut tiff = TiffWriter::new();
    let first = tiff.directory(&[
        (256, Value::Longs(&[width])),
        (257, Value::Longs(&[height])),
        (258, Value::Shorts(&[8, 8, 8])),
        (259, Value::Shorts(&[1])),
        (262, Value::Shorts(&[2])),
        (271, Value::Text("Foo")),
        (273, Value::Longs(&[8])),
        (277, Value::Shorts(&[3])),
        (278, Value::Longs(&[height])),
        (279, Value::Longs(&[len])),
    ]);
    // The bits per sample come just before the directory.
    let mut end = tiff.finish(first).split_off(8);
    let entry = end.windows(4).position(|w| w == [2, 1, 3, 0]).unwrap();
    end[entry + 8..entry + 12].copy_from_slice(&(8 + len).to_le_bytes());
    let mut header = b"II*\0".to_vec();
    header.extend((first + len).to_le_bytes());
    let path = sparse(&f, "a.tif", &header, u64::from(8 + len));
    let mut file = std::fs::File::options().append(true).open(&path).unwrap();
    std::io::Write::write_all(&mut file, &end).unwrap();
    assert_modest(&f, &path);
    let metadata = f.pool.metadata(&path).unwrap();
    assert_eq!(metadata.dimensions, (width, height));
    assert_eq!(metadata.camera, "Foo");
}

/// EXIF is copied out of TIFF files above a certain size.
#[test]
fn exif_is_read_from_large_tiff_files() {
    let f = Fixture::new();
    let image = red_blue(700, 700);
    let mut tiff = TiffWriter::new();
    let pixels = tiff.data(&image);
    let exif = tiff.directory(&[
        (0x8827, Value::Shorts(&[400])),
        (0x9003, Value::Text("2024:02:03 04:05:06")),
    ]);
    let first = tiff.directory(&[
        (256, Value::Longs(&[700])),
        (257, Value::Longs(&[700])),
        (258, Value::Shorts(&[8, 8, 8])),
        (259, Value::Shorts(&[1])),
        (262, Value::Shorts(&[2])),
        (272, Value::Text("Foo X-1")),
        (273, Value::Longs(&[pixels])),
        (274, Value::Shorts(&[6])),
        (277, Value::Shorts(&[3])),
        (278, Value::Longs(&[700])),
        (279, Value::Longs(&[700 * 700 * 3])),
        (0x8769, Value::Longs(&[exif])),
    ]);
    let decoded = f.decode("a.tif", tiff.finish(first), FULL);
    assert_eq!(decoded.orientation, 6);
    assert_red_blue("a.tif", &decoded, (700, 700));
    let metadata = f.pool.metadata(&f.dir.path().join("a.tif")).unwrap();
    assert_eq!(metadata.captured, Some(CAPTURED));
    assert_eq!(metadata.camera, "Foo X-1");
    assert_eq!(metadata.iso, Some(400.0));
}

/// A color profile and XMP come out of every format that can hold them.
#[test]
fn embedded_blocks_are_found_in_png_webp_and_tiff() {
    let f = Fixture::new();
    // Red and blue change places, which nothing else would do.
    let mut profile = moxcms::ColorProfile::new_srgb();
    std::mem::swap(&mut profile.red_colorant, &mut profile.blue_colorant);
    let icc = profile.encode().unwrap();
    let image = red_blue(64, 40);
    let xmp = b"<x:xmpmeta/>";
    let raw = |encoder: &mut dyn FnMut(&mut Vec<u8>)| {
        let mut out = Vec::new();
        encoder(&mut out);
        out
    };
    let png = raw(&mut |out| {
        let mut encoder = image::codecs::png::PngEncoder::new(out);
        encoder.set_icc_profile(icc.clone()).unwrap();
        encoder
            .write_image(&image, 64, 40, ExtendedColorType::Rgb8)
            .unwrap();
    });
    let mut text = b"XML:com.adobe.xmp\0\0\0\0\0".to_vec();
    text.extend(xmp);
    let png = with_png_chunk(&png, b"iTXt", &text);

    let mut webp = raw(&mut |out| {
        let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(out);
        encoder.set_icc_profile(icc.clone()).unwrap();
        encoder
            .write_image(&image, 64, 40, ExtendedColorType::Rgb8)
            .unwrap();
    });
    webp.extend(b"XMP ");
    webp.extend((xmp.len() as u32).to_le_bytes());
    webp.extend(xmp);
    let len = webp.len() as u32 - 8;
    webp[4..8].copy_from_slice(&len.to_le_bytes());

    let mut tiff = TiffWriter::new();
    let pixels = tiff.data(&image);
    let first = tiff.directory(&[
        (256, Value::Longs(&[64])),
        (257, Value::Longs(&[40])),
        (258, Value::Shorts(&[8, 8, 8])),
        (259, Value::Shorts(&[1])),
        (262, Value::Shorts(&[2])),
        (273, Value::Longs(&[pixels])),
        (277, Value::Shorts(&[3])),
        (278, Value::Longs(&[40])),
        (279, Value::Longs(&[64 * 40 * 3])),
        (700, Value::Bytes(xmp)),
        (34675, Value::Bytes(&icc)),
    ]);
    let tiff = tiff.finish(first);

    for (name, bytes) in [("a.png", png), ("a.webp", webp), ("a.tif", tiff)] {
        let decoded = f.decode(name, bytes, FULL);
        let left = pixel(&decoded.pixels, 2, 2);
        assert!(left[2] > left[0] + 50, "{name}: {left:?}");
        let metadata = f.pool.metadata(&f.dir.path().join(name)).unwrap();
        assert_eq!(metadata.embedded_xmp.as_deref(), Some(&xmp[..]), "{name}");
    }
}

/// 162 megapixels would take more than 3 GB.
#[test]
fn a_raw_too_large_to_develop_shows_its_preview() {
    let f = Fixture::new();
    let (width, height) = (13_000, 12_500);
    let len = u64::from(SENSOR_AT + width * height * 2);
    let square = [(1, 1), (1, 1)];
    let start = dng_start(width, height, square, Some(&red_blue(936, 900)));
    let path = sparse(&f, "a.dng", &start, len);
    let decoded = f.pool.image(&path, FULL).unwrap();
    assert!(decoded.from_preview);
    assert_eq!(decoded.full_size, (width, height));
    assert_red_blue("a.dng", &decoded, (936, 900));

    let start = dng_start(width, height, square, None);
    let path = sparse(&f, "b.dng", &start, len);
    let result = f.pool.image(&path, FULL);
    let Err(ImageError::Unsupported(why)) = result else {
        panic!("expected it to be refused, got {result:?}");
    };
    assert!(why.contains("GB of memory"), "{why}");
}

/// A stand-in for the helper: a shell script.
#[cfg(unix)]
fn script(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("helper.sh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The real helper with its test commands switched on. Each start adds its
/// process number to the file `pids`.
#[cfg(unix)]
fn helper_with_test_commands(dir: &Path) -> PathBuf {
    let pids = dir.join("pids");
    let body = format!(
        "echo $$ >> '{}'\nCULLER_DECODER_TEST_COMMANDS=1 exec '{HELPER}'",
        pids.display()
    );
    script(dir, &body)
}

#[cfg(windows)]
fn helper_with_test_commands(dir: &Path) -> PathBuf {
    stand_in(dir, "helper")
}

/// The helper as something else: see `culler-decoder-test.rs`.
#[cfg(windows)]
fn stand_in(dir: &Path, role: &str) -> PathBuf {
    let path = dir.join(format!("{role}.exe"));
    if !path.exists() {
        std::fs::copy(HELPER, &path).unwrap();
        std::fs::write(path.with_added_extension("role"), role).unwrap();
    }
    path
}

fn pids(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("pids")).unwrap();
    text.lines().map(str::to_owned).collect()
}

fn is_running(pid: &str) -> bool {
    if cfg!(windows) {
        let filter = format!("PID eq {pid}");
        let list = Command::new("tasklist")
            .args(["/nh", "/fi", &filter])
            .output()
            .unwrap();
        return String::from_utf8_lossy(&list.stdout).contains(pid);
    }
    let status = Command::new("kill").args(["-0", pid]).output().unwrap();
    status.status.success()
}

#[track_caller]
fn wait_for_end(pid: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_running(pid) {
        assert!(Instant::now() < deadline, "the helper is still running");
        std::thread::sleep(Duration::from_millis(20));
    }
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
    let Err(ImageError::Crashed(why)) = result else {
        panic!("expected the file to be blamed, got {result:?}");
    };
    let end = if cfg!(windows) {
        "exit code: 0xc0000409"
    } else {
        "signal: 6"
    };
    assert!(why.contains(end), "{why}");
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

/// For files that take far more memory than they should by the estimate.
#[test]
fn a_helper_that_takes_too_much_memory_ends() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let photo = encoded(&red_blue(16, 16), ImageFormat::Png);
    let fill = f.write("fill.test-command", &photo);
    // 1.5 GB are fine with permission. They do not count for the photos that
    // follow, because those get a new helper.
    pool.image(&fill, FULL).unwrap();
    wait_for_end(&pids(f.dir.path())[0]);
    let good = f.write("a.png", &photo);
    for _ in 0..3 {
        pool.metadata(&good).unwrap();
        std::thread::sleep(Duration::from_millis(150));
    }
    assert_eq!(pids(f.dir.path()).len(), 2);
    // Without permission they are not, and it is not tried again.
    let result = pool.image(&fill, Want::Preview { min_edge: 8 });
    let Err(ImageError::Unsupported(why)) = result else {
        panic!("expected it to be refused, got {result:?}");
    };
    assert!(why.contains("too large to open"), "{why}");
    assert_eq!(pids(f.dir.path()).len(), 2);
    pool.metadata(&good).unwrap();
    assert_eq!(pids(f.dir.path()).len(), 3);
}

/// Such memory may lie where the one before was, which must not hide it.
#[test]
fn memory_that_a_library_frees_and_takes_again_counts() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let photo = encoded(&red_blue(16, 16), ImageFormat::Png);
    let free = f.write("free.test-command", &photo);
    let again = f.write("again.test-command", &photo);
    // What was freed goes back to the system, so the helper stays.
    for _ in 0..3 {
        pool.image(&free, FULL).unwrap();
    }
    assert_eq!(pids(f.dir.path()).len(), 1);
    pool.image(&again, FULL).unwrap();
    wait_for_end(&pids(f.dir.path())[0]);
}

/// The memory of an image that was sent does not go back to the system.
#[test]
fn a_large_reply_does_not_count_for_the_next_photo() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    // Damaged photos are shown as far as they go, at their full size.
    let mut jpeg = encoded(&red_blue(64, 40), ImageFormat::Jpeg);
    let size = jpeg.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap() + 5;
    jpeg[size..size + 2].copy_from_slice(&15_000u16.to_be_bytes());
    jpeg[size + 2..size + 4].copy_from_slice(&15_000u16.to_be_bytes());
    let large = pool.image(&f.write("a.jpg", jpeg), FULL).unwrap();
    assert_eq!(large.pixels.rgb.len(), 675_000_000);
    drop(large);
    // This one takes 400 MB for a while, which is allowed.
    let photo = encoded(&red_blue(16, 16), ImageFormat::Png);
    let slow = f.write("slow.test-command", photo);
    pool.image(&slow, Want::Preview { min_edge: 8 }).unwrap();
    assert_eq!(pids(f.dir.path()).len(), 2);
}

#[test]
fn a_helper_that_never_answers_is_found_out_early() {
    let f = Fixture::new();
    #[cfg(unix)]
    let helper = script(f.dir.path(), "exec sleep 60");
    #[cfg(windows)]
    let helper = stand_in(f.dir.path(), "sleep");
    let pool = DecoderPool::new(helper, 1).with_start_limit(Duration::from_millis(300));
    let photo = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    let started = Instant::now();
    assert_decoder_blamed("sleep", pool.image(&photo, FULL));
    assert_decoder_blamed("sleep", pool.metadata(&photo));
    assert!(started.elapsed() < Duration::from_secs(3));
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
#[cfg(unix)]
#[test]
fn a_stuck_helper_ends_with_its_parent() {
    let f = Fixture::new();
    let path = f.write("hang.test-command", "");
    let request = f.write("request", request(&path, 1, 0));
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
    wait_for_end(&pid);
}

/// As above. The app is ended without a chance to do anything.
#[cfg(windows)]
#[test]
fn a_stuck_helper_ends_with_its_parent() {
    let f = Fixture::new();
    let path = f.write("hang.test-command", "");
    let mut parent = Command::new(helper_with_test_commands(f.dir.path()))
        .arg(path)
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let pid = pids(f.dir.path()).remove(0);
    assert!(is_running(&pid), "the helper did not hang");
    parent.kill().unwrap();
    parent.wait().unwrap();
    wait_for_end(&pid);
}

#[test]
fn a_helper_that_died_while_idle_is_replaced() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let good = f.write("a.png", encoded(&red_blue(16, 16), ImageFormat::Png));
    pool.image(&good, FULL).unwrap();
    kill(&pids(f.dir.path())[0]);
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
    wait_for_end(&pids(f.dir.path())[0]);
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
fn a_raw_preview_made_at_half_size_takes_a_permit() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 4)
        .with_time_limit(Duration::from_secs(2));
    let hang = f.write("hang.test-command", "");
    let square = [(1, 1), (1, 1)];
    let without = f.write("a.dng", gray_dng(200, 120, square));
    let mut with = dng_start(200, 120, square, Some(&red_blue(100, 60)));
    with.resize(with.len() + 200 * 120 * 2, 0);
    let with = f.write("b.dng", with);
    let want = Want::Preview { min_edge: 64 };
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| pool.image(&hang, FULL));
        }
        std::thread::sleep(Duration::from_secs(1));
        let started = Instant::now();
        assert!(pool.image(&with, want).unwrap().from_preview);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(!pool.image(&without, want).unwrap().from_preview);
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
    // Text, a length of 4 GB, an endless stream, an early exit.
    #[cfg(windows)]
    let bodies = ["text", "long", "zeros", "exit"];
    #[cfg(unix)]
    let bodies = [
        "read -r _ < /dev/null; echo 'hello, this is not a reply at all'; exec sleep 60",
        r"printf '\377\377\377\377\377\377\377\377'; exec sleep 60",
        "exec cat /dev/zero",
        "exit 0",
    ];
    for body in bodies {
        #[cfg(windows)]
        let helper = stand_in(f.dir.path(), body);
        #[cfg(unix)]
        let helper = script(f.dir.path(), body);
        let pool = DecoderPool::new(helper, 1).with_time_limit(Duration::from_secs(5));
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
        assert_eq!(metadata.orientation, decoded.orientation, "{name}");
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

#[test]
fn a_modest_request_leaves_large_photos_alone() {
    let f = Fixture::new();
    let jpeg = encoded(&red_blue(64, 40), ImageFormat::Jpeg);
    let want = Want::Preview { min_edge: 32 };
    let small = f.write("small.jpg", &jpeg);
    let image = f.pool.modest_image(&small, want, u64::MAX).unwrap();
    assert!(matches!(image, Modest::Image(_)));
    // The length of the file counts too.
    let large = sparse(&f, "large.jpg", &jpeg, 310_000_000);
    let answer = f.pool.modest_image(&large, want, u64::MAX).unwrap();
    assert_eq!(answer, Modest::Needs(310_000_000));
    assert_eq!(f.pool.image(&large, want).unwrap().full_size, (64, 40));
    // The caller can ask for less.
    let bytes = jpeg.len() as u64;
    let answer = f.pool.modest_image(&small, want, bytes).unwrap();
    let Modest::Needs(needs) = answer else {
        panic!("expected it to be refused");
    };
    assert!(needs > bytes);
    let image = f.pool.modest_image(&small, want, needs).unwrap();
    assert!(matches!(image, Modest::Image(_)));
}

#[cfg(target_os = "macos")]
fn heic(image: &RgbImage) -> Vec<u8> {
    use libheif_rs::{
        Channel, ColorSpace, CompressionFormat, EncoderQuality, HeifContext, LibHeif, RgbChroma,
    };
    let (width, height) = image.dimensions();
    let mut pixels =
        libheif_rs::Image::new(width, height, ColorSpace::Rgb(RgbChroma::Rgb)).unwrap();
    pixels
        .create_plane(Channel::Interleaved, width, height, 8)
        .unwrap();
    let plane = pixels.planes_mut().interleaved.unwrap();
    let rows = image.as_raw().chunks(width as usize * 3);
    for (row, from) in plane.data.chunks_mut(plane.stride).zip(rows) {
        row[..from.len()].copy_from_slice(from);
    }
    let mut context = HeifContext::new().unwrap();
    let library = LibHeif::new();
    let mut encoder = library.encoder_for_format(CompressionFormat::Hevc).unwrap();
    encoder.set_quality(EncoderQuality::Lossy(50)).unwrap();
    let mut handle = context.encode_image(&pixels, &mut encoder, None).unwrap();
    context.set_primary_image(&mut handle).unwrap();
    context.write_to_bytes().unwrap()
}

#[test]
fn ordinary_photos_take_no_more_than_usual() {
    let f = Fixture::new();
    let size = (6000, 4000);
    let image = red_blue(size.0, size.1);
    let deep = image::DynamicImage::ImageRgb8(image.clone()).into_rgb16();
    let mut tiff_16 = Cursor::new(Vec::new());
    deep.write_to(&mut tiff_16, ImageFormat::Tiff).unwrap();
    let edge = 512;
    let want = Want::Preview { min_edge: edge };
    let usual = usual_bytes(size, Some(edge));
    let ask = |name: &str, bytes: Vec<u8>, most| {
        let path = f.write(name, bytes);
        f.pool.modest_image(&path, want, most).unwrap()
    };
    for (name, bytes) in [
        #[cfg(target_os = "macos")]
        ("a.heic", heic(&image)),
        ("a.tif", encoded(&image, ImageFormat::Tiff)),
        ("a.png", encoded(&image, ImageFormat::Png)),
        ("a.bmp", encoded(&image, ImageFormat::Bmp)),
        ("a.webp", encoded(&image, ImageFormat::WebP)),
    ] {
        let answer = ask(name, bytes, usual);
        assert!(matches!(answer, Modest::Image(_)), "{name}");
    }
    // One with more bits says what it needs, and that is enough.
    let bytes = tiff_16.into_inner();
    let Modest::Needs(needs) = ask("deep.tif", bytes.clone(), usual) else {
        panic!("expected it to be refused");
    };
    assert!((usual..LARGE_IMAGE).contains(&needs), "{needs}");
    assert!(matches!(ask("deep.tif", bytes, needs), Modest::Image(_)));
}

/// A DNG file with a mosaic, whose colors and levels are all known. It names a
/// camera that LibRaw has a color matrix for, since it ignores the file's own.
struct Mosaic {
    /// Of the stored data.
    size: (u32, u32),
    /// Left, top, width and height of the part that sees light.
    active: (u32, u32, u32, u32),
    /// The photo's frame inside `active`.
    crop: (u32, u32, u32, u32),
    /// The colors of the 2 x 2 pattern at the corner of `active`.
    pattern: [u8; 4],
    /// Rows, columns and values that repeat from the corner of `active`.
    black: (u16, u16, Vec<u32>),
    white: u32,
}

impl Mosaic {
    fn new(width: u32, height: u32) -> Self {
        Self {
            size: (width, height),
            active: (0, 0, width, height),
            crop: (0, 0, width, height),
            pattern: [0, 1, 1, 2],
            black: (1, 1, vec![1000]),
            white: 13_000,
        }
    }

    /// The file up to its pixels.
    fn start(&self) -> Vec<u8> {
        let (width, height) = self.size;
        let (left, top, active_width, active_height) = self.active;
        let (crop_left, crop_top, crop_width, crop_height) = self.crop;
        let mut tiff = TiffWriter::new();
        let one = (1, 1);
        let none = (0, 1);
        let first = tiff.directory(&[
            (254, Value::Longs(&[0])),
            (256, Value::Longs(&[width])),
            (257, Value::Longs(&[height])),
            (258, Value::Shorts(&[16])),
            (259, Value::Shorts(&[1])),
            (262, Value::Shorts(&[32803])),
            (271, Value::Text("Canon")),
            (272, Value::Text("EOS 5D")),
            (273, Value::Longs(&[SENSOR_AT])),
            (274, Value::Shorts(&[6])),
            (277, Value::Shorts(&[1])),
            (278, Value::Longs(&[height])),
            (279, Value::Longs(&[width * height * 2])),
            (33421, Value::Shorts(&[2, 2])),
            (33422, Value::Bytes(&self.pattern)),
            (50706, Value::Bytes(&[1, 4, 0, 0])),
            (50708, Value::Text("Canon EOS 5D")),
            (50713, Value::Shorts(&[self.black.0, self.black.1])),
            (50714, Value::Longs(&self.black.2)),
            (50717, Value::Longs(&[self.white])),
            (50719, Value::Longs(&[crop_left, crop_top])),
            (50720, Value::Longs(&[crop_width, crop_height])),
            (
                50721,
                Value::Ratios(&[one, none, none, none, one, none, none, none, one]),
            ),
            (50728, Value::Ratios(&[(1, 2), one, (2, 3)])),
            (50778, Value::Shorts(&[21])),
            (
                50829,
                Value::Longs(&[top, left, top + active_height, left + active_width]),
            ),
        ]);
        let mut bytes = tiff.finish(first);
        assert!(bytes.len() <= SENSOR_AT as usize);
        bytes.resize(SENSOR_AT as usize, 0);
        bytes
    }

    /// `value` gets the color and the place inside `active`, and gives how far
    /// above black the sensor's reading is.
    fn dng(&self, value: impl Fn(u8, u32, u32) -> i32) -> Vec<u8> {
        let (width, height) = self.size;
        let (left, top, active_width, active_height) = self.active;
        let mut bytes = self.start();
        let (rows, columns) = (u32::from(self.black.0), u32::from(self.black.1));
        for y in 0..height {
            for x in 0..width {
                let is_active = (left..left + active_width).contains(&x)
                    && (top..top + active_height).contains(&y);
                let reading = if is_active {
                    let (x, y) = (x - left, y - top);
                    let color = self.pattern[(y % 2 * 2 + x % 2) as usize];
                    let black = self.black.2[(y % rows * columns + x % columns) as usize];
                    black.wrapping_add_signed(value(color, x, y))
                } else {
                    // Would show if it got into the photo.
                    60_000
                };
                bytes.extend((reading as u16).to_le_bytes());
            }
        }
        bytes
    }
}

fn sensor_of(f: &Fixture, bytes: &[u8], min_edge: u32) -> Sensor {
    let path = f.write("a.dng", bytes);
    f.pool.sensor(&path, min_edge).unwrap()
}

/// 12,000 above black is full, so 1,200 is a tenth: 6,000 above 2,000.
const TENTHS: [i32; 3] = [1200, 2400, 3600];

#[track_caller]
fn assert_tenths(sensor: &Sensor) {
    let pixels = sensor.pixels.rgb.as_chunks::<3>().0;
    assert!(!pixels.is_empty());
    let wrong = pixels.iter().find(|&&p| p != [8000, 14_000, 20_000]);
    assert_eq!(wrong, None);
}

#[test]
fn sensor_data_is_averaged_per_color() {
    let f = Fixture::new();
    let mosaic = Mosaic::new(200, 120);
    let sensor = sensor_of(&f, &mosaic.dng(|c, _, _| TENTHS[usize::from(c)]), 50);
    assert_eq!((sensor.pixels.width, sensor.pixels.height), (50, 30));
    assert_eq!((sensor.reduced, sensor.full_size), (4, (200, 120)));
    assert_eq!(sensor.orientation, 6);
    assert_eq!(sensor.multipliers, [2.0, 1.0, 1.5]);
    assert_ne!(sensor.cam_xyz, [[0.0; 3]; 3]);
    assert!(sensor.as_shot.is_some());
    assert_eq!(sensor.model, "EOS 5D");
    assert_tenths(&sensor);

    // A slope along x: each square has the average of its own pixels.
    let sensor = sensor_of(&f, &mosaic.dng(|_, x, _| x as i32 / 2 * 12), 100);
    assert_eq!(sensor.reduced, 2);
    let row: Vec<u16> = sensor.pixels.rgb[..300].to_vec();
    let expected = (0..100).flat_map(|x| [2000 + x * 60; 3]);
    assert_eq!(row, expected.collect::<Vec<u16>>());
}

#[test]
fn sensor_levels_go_past_black_and_white() {
    let f = Fixture::new();
    let mosaic = Mosaic::new(64, 64);
    for (above_black, expected) in [
        (0, 2000),
        (-200, 1000),
        (-900, 0),
        (12_000, 62_000),
        (12_600, 65_000),
        (20_000, 65_535),
    ] {
        let sensor = sensor_of(&f, &mosaic.dng(|_, _, _| above_black), 32);
        assert!(
            sensor.pixels.rgb.iter().all(|&v| v == expected),
            "{above_black}: {:?}",
            &sensor.pixels.rgb[..3]
        );
    }
}

/// Clipped highlights, and what is close to them, end up as if each square of
/// 2 x 2 sensor pixels had been made neutral on its own.
#[test]
fn clipped_highlights_are_neutral_before_they_are_averaged() {
    let f = Fixture::new();
    let mosaic = Mosaic {
        active: (3, 5, 90, 70),
        crop: (1, 2, 80, 64),
        pattern: [1, 2, 0, 1],
        // Differs within the squares.
        black: (4, 2, vec![1000, 1010, 990, 1200, 1005, 1000, 1100, 1000]),
        ..Mosaic::new(100, 80)
    };
    // Spots from dark to a little above full, many of them close to it.
    let level = |c: u8, x: u32, y: u32| {
        let spot = (x / 3 * 31 + y / 5 * 17) % 11;
        match spot {
            0..4 => 12_000 + spot as i32 * 100,
            4..8 => 11_000 + spot as i32 * 120 - i32::from(c) * 300,
            _ => spot as i32 * 200 + i32::from(c) * 90,
        }
    };
    let path = f.write("a.dng", mosaic.dng(level));
    let cells = f.pool.sensor(&path, 40).unwrap();
    assert_eq!((cells.reduced, cells.neutral_for), (2, None));
    for multipliers in [[2.0, 1.0, 1.5], [0.8, 1.0, 2.2], [0.3, 1.0, 3.0]] {
        let limit = multipliers.iter().copied().fold(1.0, f64::min).max(0.5);
        // By how much that changes a square.
        let change = |pixel: &[u16; 3]| {
            let raw = pixel.map(|v| (f64::from(v) - 2000.0) / 60_000.0);
            let most = raw.iter().copied().fold(0.0, f64::max);
            let full = ((most - 0.95) / 0.05).clamp(0.0, 1.0);
            [0, 1, 2].map(|i| {
                let balanced = raw[i] * multipliers[i];
                (balanced.min(limit) - balanced) * full / multipliers[i]
            })
        };
        // As they are measured. The reader then moves red and blue a little.
        let mut raw = RawFile::open(&path).unwrap();
        let pixels = raw.sensor_for(4, multipliers.map(|m| m as f32)).unwrap();
        let sensor = f
            .pool
            .sensor_for(&path, 20, multipliers.map(|m| m as f32), false)
            .unwrap();
        assert_eq!(sensor.reduced, 4);
        assert_eq!(sensor.neutral_for, Some(multipliers.map(|m| m as f32)));
        assert_ne!(sensor.pixels, pixels);
        let sensor = Sensor { pixels, ..sensor };
        let plain = f.pool.sensor(&path, 20).unwrap();
        assert_ne!(sensor.pixels.rgb, plain.pixels.rgb);
        let from = cells.pixels.rgb.as_chunks::<3>().0;
        let width = cells.pixels.width as usize;
        for (i, pixel) in sensor.pixels.rgb.as_chunks::<3>().0.iter().enumerate() {
            let across = sensor.pixels.width as usize;
            let (x, y) = (i % across * 2, i / across * 2);
            let four = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .map(|(dx, dy)| change(&from[(y + dy) * width + x + dx]));
            for c in 0..3 {
                let mean = four.iter().map(|p| p[c]).sum::<f64>() / 4.0;
                let expected = f64::from(plain.pixels.rgb[i * 3 + c]) + mean * 60_000.0;
                let off = f64::from(pixel[c]) - expected;
                // `cells` is rounded, and what is close to full depends on it
                // twenty times as much.
                assert!(off.abs() < 6.0, "{multipliers:?} {i} {c}: {off}");
            }
        }
    }
    for wrong in [0.0, -1.0, f32::NAN] {
        assert!(
            f.pool
                .sensor_for(&path, 20, [1.0, wrong, 1.0], false)
                .is_err()
        );
    }
}

#[test]
fn colors_come_without_pixels() {
    let f = Fixture::new();
    let mosaic = Mosaic::new(200, 120);
    let path = f.write("a.dng", mosaic.dng(|_, _, _| 5));
    let all = f.pool.sensor(&path, 50).unwrap();
    let colors = f.pool.sensor_colors(&path).unwrap();
    let expected = Sensor {
        pixels: Default::default(),
        reduced: 0,
        ..all
    };
    assert_eq!(colors, expected);
}

/// The frame can start on any color, and the sensor on any other.
#[test]
fn sensor_colors_follow_the_pattern_and_the_frame() {
    let f = Fixture::new();
    let mut corners = std::collections::BTreeSet::new();
    for pattern in [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]] {
        for (left, top) in [(0, 0), (7, 8), (8, 7), (5, 3)] {
            for (crop_left, crop_top) in [(0, 0), (3, 2), (2, 3), (1, 1)] {
                let mosaic = Mosaic {
                    active: (left, top, 90, 70),
                    crop: (crop_left, crop_top, 81, 63),
                    pattern,
                    ..Mosaic::new(110, 88)
                };
                let bytes = mosaic.dng(|c, _, _| TENTHS[usize::from(c)]);
                let sensor = sensor_of(&f, &bytes, 40);
                let (width, height) = sensor.full_size;
                let size = (sensor.pixels.width, sensor.pixels.height);
                assert_eq!(size, (width / 2, height / 2));
                // LibRaw moves some frames to the next whole pattern.
                assert!((80..=81).contains(&width) && (62..=63).contains(&height));
                let raw = culler_image::raw::RawFile::open(&f.dir.path().join("a.dng"));
                let frame = raw.unwrap().info().frame;
                corners.insert((frame.left % 2, frame.top % 2));
                assert_tenths(&sensor);
            }
        }
    }
    println!("corners of the frame: {corners:?}");
    assert!(corners.len() > 1, "{corners:?}");
}

/// Black that differs from place to place, in patterns that need not fit the
/// squares nor the colors.
#[test]
fn every_place_has_its_own_black() {
    let f = Fixture::new();
    for (rows, columns) in [(1, 1), (2, 2), (4, 4), (3, 5), (1, 2), (8, 1)] {
        let count = u32::from(rows * columns);
        let mosaic = Mosaic {
            active: (6, 4, 90, 70),
            crop: (4, 2, 80, 60),
            black: (rows, columns, (0..count).map(|i| 900 + i).collect()),
            white: 60_000,
            ..Mosaic::new(110, 88)
        };
        let bytes = mosaic.dng(|_, _, _| 0);
        let sensor = sensor_of(&f, &bytes, 40);
        let (low, high) = (
            sensor.pixels.rgb.iter().min().unwrap(),
            sensor.pixels.rgb.iter().max().unwrap(),
        );
        assert_eq!((low, high), (&2000, &2000), "{rows} x {columns}");
    }
}

/// The filters give flat colors and slopes back exactly, up to the edges.
#[test]
fn a_part_has_every_pixel_and_all_colors() {
    let f = Fixture::new();
    let part = |left, top, width, height| Frame {
        left,
        top,
        width,
        height,
    };
    for pattern in [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]] {
        for (rows, columns) in [(1, 1), (3, 5)] {
            let count = u32::from(rows * columns);
            let mosaic = Mosaic {
                active: (7, 8, 90, 70),
                crop: (2, 2, 80, 60),
                black: (rows, columns, vec![1000; count as usize]),
                pattern,
                ..Mosaic::new(110, 88)
            };
            let path = f.write("a.dng", mosaic.dng(|c, _, _| TENTHS[usize::from(c)]));
            for box_ in [
                part(0, 0, 80, 60),
                part(0, 0, 1, 1),
                part(78, 58, 2, 2),
                part(0, 20, 7, 40),
                part(74, 0, 6, 33),
                part(30, 18, 21, 5),
            ] {
                let sensor = f.pool.sensor_part(&path, box_, WHITE, false).unwrap();
                assert_eq!((sensor.reduced, sensor.neutral_for), (1, Some(WHITE)));
                assert_eq!(sensor.full_size, (80, 60));
                assert_eq!(sensor.origin, (box_.left, box_.top));
                let size = (sensor.pixels.width, sensor.pixels.height);
                assert_eq!(size, (box_.width, box_.height));
                assert_tenths(&sensor);
            }
        }
    }
}

/// Balanced gray that rises along x and y: straight lines stay straight, and
/// each pixel is where it was.
#[test]
fn a_part_shows_what_is_at_its_place() {
    let f = Fixture::new();
    // The camera's white balance is 2, 1 and 1.5.
    let gray = |x: u32, y: u32| (x * 24 + y * 48) as i32;
    let mosaic = Mosaic::new(120, 80);
    let bytes = mosaic.dng(|c, x, y| gray(x, y) * [3, 6, 4][usize::from(c)] / 6);
    let path = f.write("a.dng", &bytes);
    let all = Frame {
        left: 0,
        top: 0,
        width: 120,
        height: 80,
    };
    let whole = f.pool.sensor_part(&path, all, WHITE, false).unwrap();
    for (i, pixel) in whole.pixels.rgb.as_chunks::<3>().0.iter().enumerate() {
        let (x, y) = (i as u32 % 120, i as u32 / 120);
        // Nearer to the edge of the sensor, there is less to go by.
        if (3..117).contains(&x) && (3..77).contains(&y) {
            let expected = gray(x, y) as f32 * 5.0;
            for (value, balance) in pixel.iter().zip([2.0, 1.0, 1.5]) {
                let found = (f32::from(*value) - 2000.0) * balance;
                assert!((found - expected).abs() < 8.0, "{pixel:?} at {x}, {y}");
            }
        }
    }
    // Any part is cut out of the whole, also at the borders.
    for (left, top, width, height) in [(0, 0, 9, 9), (110, 70, 10, 10), (40, 0, 33, 80)] {
        let part = Frame {
            left,
            top,
            width,
            height,
        };
        let found = f
            .pool
            .sensor_part(&path, part, WHITE, false)
            .unwrap()
            .pixels
            .rgb;
        let expected: Vec<u16> = (top..top + height)
            .flat_map(|y| {
                let start = ((y * 120 + left) * 3) as usize;
                &whole.pixels.rgb[start..start + width as usize * 3]
            })
            .copied()
            .collect();
        assert!(found == expected, "{part:?}");
    }
}

/// The frame can start on any color, and pixels past its edges are taken from
/// inside.
#[test]
fn a_piece_has_the_colors_of_the_whole_up_to_the_edges() {
    let f = Fixture::new();
    let mut corners = std::collections::BTreeSet::new();
    for pattern in [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]] {
        for crop in [(2, 2, 80, 60), (3, 2, 81, 63), (1, 1, 79, 61), (2, 5, 9, 7)] {
            let count = 15;
            let mosaic = Mosaic {
                active: (6, 8, 90, 70),
                crop,
                black: (3, 5, (0..count).map(|i| 1000 + i).collect()),
                white: 60_000,
                pattern,
                ..Mosaic::new(110, 88)
            };
            // Flat colors, but spots where there is another one.
            let flat = |c: u8, _, _| TENTHS[usize::from(c)];
            let spots = |c: u8, x: u32, y: u32| {
                let is_spot = (x * 7 + y * 13) % 31 < 9;
                TENTHS[usize::from(c)] * if is_spot { 9 } else { 1 }
            };
            for (name, bytes) in [("flat", mosaic.dng(flat)), ("spots", mosaic.dng(spots))] {
                let path = f.write("a.dng", bytes);
                let mut raw = culler_image::raw::RawFile::open(&path).unwrap();
                let frame = raw.info().frame;
                corners.insert((frame.left % 2, frame.top % 2));
                let (across, down) = (frame.width, frame.height);
                let all = Frame {
                    left: 0,
                    top: 0,
                    ..frame
                };
                let whole = raw.piece(all, [2.0, 1.0, 1.5], 2).unwrap();
                assert_eq!((whole.width, whole.height), (across, down));
                if name == "flat" {
                    let expected =
                        [1200.0, 2400.0, 3600.0].map(|v: f32| v / 58_993.0 * 60_000.0 + 2000.0);
                    for pixel in whole.rgb.as_chunks::<3>().0 {
                        for c in 0..3 {
                            assert!((f32::from(pixel[c]) - expected[c]).abs() < 3.0, "{pixel:?}");
                        }
                    }
                }
                for (left, top) in [(0, 0), ((across / 2) & !1, 0), (4, (down / 2) & !1)] {
                    let part = Frame {
                        left,
                        top,
                        width: across - left,
                        height: down - top,
                    };
                    let found = raw.piece(part, [2.0, 1.0, 1.5], 1).unwrap();
                    let rows = found.rgb.chunks_exact(part.width as usize * 3);
                    for (y, row) in rows.enumerate() {
                        let start = ((top as usize + y) * across as usize + left as usize) * 3;
                        assert!(
                            row == &whole.rgb[start..][..row.len()],
                            "{name} {part:?} {y}"
                        );
                    }
                }
            }
        }
    }
    assert!(corners.len() > 1, "{corners:?}");
}

/// Zooming in must not change the color of lamps and skies.
#[test]
fn clipped_highlights_of_a_piece_have_the_colors_of_the_reduced_photo() {
    let f = Fixture::new();
    let mosaic = Mosaic::new(240, 160);
    let whites = [
        [2.0_f32, 1.0, 1.5],
        [1.3, 1.0, 2.8],
        [2.8, 1.0, 1.2],
        [0.8, 1.0, 2.2],
    ];
    // White, orange and blue, and how much darker a single square may be: a lamp of
    // one color loses it over two more pixels, so it depends on how far that color is
    // above the level where clipped highlights end.
    let lamps = [
        ([1.0_f32; 3], false),
        ([1.0, 0.5, 0.15], true),
        ([0.2, 0.5, 1.0], true),
    ];
    for (multipliers, (color, has_color)) in
        (whites.into_iter()).flat_map(|white| lamps.map(|lamp| (white, lamp)))
    {
        // A lamp on dark ground, and a sky that is blue until it is clipped.
        let level = |c: u8, x: u32, y: u32| {
            let far = (x as f32 - 60.0).hypot(y as f32 - 80.0);
            let lamp = 0.02 + 4.0 / (1.0 + ((far - 16.0) * 0.3).exp());
            // Blue goes from 0.8 of what the sensor can tell to 1.2.
            let blue = multipliers[2] * (0.4 + x as f32 / 300.0);
            let sky = blue * [0.6, 0.8, 1.0][usize::from(c)];
            let light = if x < 120 {
                lamp * color[usize::from(c)]
            } else {
                sky
            };
            ((light / multipliers[usize::from(c)]).min(1.0) * 12_000.0) as i32
        };
        let path = f.write("a.dng", mosaic.dng(level));
        let mut raw = culler_image::raw::RawFile::open(&path).unwrap();
        let all = Frame {
            left: 0,
            top: 0,
            width: 240,
            height: 160,
        };
        let piece = raw.piece(all, multipliers, 1).unwrap();
        let reduced = raw.sensor_for(4, multipliers).unwrap();
        let mut lamp = [0.0; 3];
        for (i, expected) in reduced.rgb.as_chunks::<3>().0.iter().enumerate() {
            let (left, top) = (i % 60 * 4, i / 60 * 4);
            // The edge between the two pictures is sharper than any lens.
            if (112..128).contains(&left) {
                continue;
            }
            for c in 0..3 {
                let mean = |is_counted: fn(usize) -> bool| {
                    let places = (0..16).filter(|k| is_counted(k % 2 + k / 4 % 2));
                    let values = places.map(|k| {
                        let at = ((top + k / 4) * 240 + left + k % 4) * 3 + c;
                        f32::from(piece.rgb[at])
                    });
                    let values: Vec<f32> = values.collect();
                    let mean = values.iter().sum::<f32>() / values.len() as f32;
                    (mean - f32::from(expected[c])) * multipliers[c] / 60_000.0
                };
                // Of the pixels that measured this color, as in the reduced photo.
                let off = mean([|n| n == 0, |n| n == 1, |n| n == 2][c]);
                let excess = multipliers[c] - culler_image::clipped_level(multipliers);
                let most_below = if has_color {
                    0.05 + 0.55 * excess
                } else {
                    0.12
                };
                // Next to full squares, a piece is a little closer to white. That only
                // takes light away, so no color comes in.
                let is_near = match left < 120 {
                    true => (-most_below..0.005).contains(&off),
                    false => off.abs() < 0.03,
                };
                assert!(is_near, "{multipliers:?} {color:?} {left} {top} {c}: {off}");
                if left < 120 {
                    lamp[c] += mean(|_| true) / (28.0 * 40.0);
                }
            }
        }
        assert!(
            lamp.iter()
                .all(|off| off.abs() < if has_color { 0.02 } else { 0.005 }),
            "{multipliers:?} {color:?}: {lamp:?}"
        );
    }
}

#[test]
fn parts_that_make_no_sense_are_errors_and_harm_nothing() {
    let f = Fixture::new();
    let bytes = Mosaic::new(64, 48).dng(|c, _, _| TENTHS[usize::from(c)]);
    let path = f.write("a.dng", &bytes);
    let read = |left, top, width, height| {
        let part = Frame {
            left,
            top,
            width,
            height,
        };
        f.pool.sensor_part(&path, part, WHITE, false)
    };
    for (left, top, width, height) in [
        (64, 0, 2, 2),
        (0, 48, 2, 2),
        (60, 0, 6, 2),
        (0, 40, 2, 10),
        (0, 0, 0, 5),
        (0, 0, 5, 0),
        (1, 0, 8, 8),
        (0, 1, 8, 8),
        (0, 0, u32::MAX, u32::MAX),
        (u32::MAX - 1, u32::MAX - 1, 2, 2),
    ] {
        let result = read(left, top, width, height);
        assert!(result.is_err(), "{left} {top} {width} {height}");
    }
    assert_tenths(&read(0, 0, 64, 48).unwrap());

    let flat = Mosaic {
        black: (1, 1, vec![13_000]),
        ..Mosaic::new(64, 64)
    };
    let path = f.write("b.dng", flat.dng(|_, _, _| 0));
    let part = Frame {
        left: 0,
        top: 0,
        width: 4,
        height: 4,
    };
    assert!(f.pool.sensor_part(&path, part, WHITE, false).is_err());
    let jpeg = f.write("c.jpg", encoded(&red_blue(64, 40), ImageFormat::Jpeg));
    assert!(f.pool.sensor_part(&jpeg, part, WHITE, false).is_err());
}

#[test]
fn levels_that_make_no_sense_are_errors() {
    let f = Fixture::new();
    // LibRaw makes a float of the last one and a whole number again. On Intel, where
    // that gives 0, the damaged file is shown, all white.
    let blacks = [13_000, 60_000, u32::MAX];
    let known = if cfg!(target_arch = "x86_64") { 2 } else { 3 };
    for black in blacks.into_iter().take(known) {
        let mosaic = Mosaic {
            black: (1, 1, vec![black]),
            ..Mosaic::new(64, 64)
        };
        let path = f.write("a.dng", mosaic.dng(|_, _, _| 0));
        let result = f.pool.sensor(&path, 32);
        assert!(result.is_err(), "{black}: {result:?}");
    }
    assert_tenths(&sensor_of(
        &f,
        &Mosaic::new(64, 64).dng(|c, _, _| TENTHS[usize::from(c)]),
        32,
    ));
}

#[test]
fn only_photos_with_a_mosaic_have_sensor_data() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let jpeg = encoded(&red_blue(64, 40), ImageFormat::Jpeg);
    let square = [(1, 1), (1, 1)];
    for path in [
        f.write("a.jpg", jpeg),
        // No white balance or color matrix, so its colors are unknown.
        f.write("a.dng", gray_dng(200, 120, square)),
        f.write("b.dng", gray_dng(200, 120, [(2, 1), (1, 1)])),
    ] {
        let result = pool.sensor(&path, 32);
        assert!(
            matches!(result, Err(ImageError::Unsupported(_))),
            "{path:?}: {result:?}"
        );
    }
    assert_eq!(pids(f.dir.path()).len(), 1);
}

#[test]
fn a_cut_short_raw_has_no_sensor_data_and_harms_nothing() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let bytes = Mosaic::new(200, 120).dng(|c, _, _| TENTHS[usize::from(c)]);
    let good = f.write("good.dng", &bytes);
    for keep in [bytes.len() - 2000, SENSOR_AT as usize + 10, 700, 40] {
        let cut = f.write("cut.dng", &bytes[..keep]);
        assert!(pool.sensor(&cut, 50).is_err(), "{keep}");
        assert_tenths(&pool.sensor(&good, 50).unwrap());
    }
    assert_eq!(pids(f.dir.path()).len(), 1);

    let crash = f.write("abort.test-command", "");
    let result = pool.sensor(&crash, 50);
    assert!(matches!(result, Err(ImageError::Crashed(_))), "{result:?}");
    assert_tenths(&pool.sensor(&good, 50).unwrap());
}

#[test]
fn sensor_data_of_large_photos_takes_a_permit() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 4)
        .with_time_limit(Duration::from_secs(4));
    let hang = f.write("hang.test-command", "");
    let bytes = Mosaic::new(200, 120).dng(|c, _, _| TENTHS[usize::from(c)]);
    let small = f.write("small.dng", bytes);
    // More than 300 MB for its mosaic, or so it says. That the pixels are
    // missing shows only once it is let in.
    let large = Mosaic {
        size: (13_000, 12_500),
        active: (0, 0, 13_000, 12_500),
        crop: (0, 0, 13_000, 12_500),
        ..Mosaic::new(0, 0)
    };
    let large = f.write("large.dng", large.start());
    // Both permits are taken until the time limit.
    let finished = Mutex::new(Vec::new());
    let note = |what| finished.lock().unwrap().push(what);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                pool.image(&hang, FULL).unwrap_err();
                note("permit");
            });
        }
        std::thread::sleep(Duration::from_secs(1));
        scope.spawn(|| {
            pool.sensor(&large, 500).unwrap_err();
            note("large");
        });
        assert_tenths(&pool.sensor(&small, 50).unwrap());
        note("small");
    });
    let finished = finished.into_inner().unwrap();
    assert_eq!(finished[0], "small", "{finished:?}");
    assert_eq!(finished[1], "permit", "{finished:?}");
}

/// Every CR3 and RAF sample.
fn raw_samples() -> Vec<PathBuf> {
    let is_raw = |path: &PathBuf| {
        let extension = path.extension().unwrap_or_default();
        ["cr3", "raf"]
            .iter()
            .any(|e| extension.eq_ignore_ascii_case(e))
    };
    let found: Vec<_> = samples().into_iter().filter(is_raw).collect();
    assert!(!found.is_empty(), "no RAW files in CULLER_SAMPLES");
    found
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn sensor_samples_have_the_size_and_colors_of_the_photo() {
    let pool = pool();
    for (place, path) in raw_samples().iter().enumerate() {
        let full_size = pool.metadata(path).unwrap().dimensions;
        for min_edge in [512, 2560] {
            let started = Instant::now();
            let sensor = pool.sensor(path, min_edge).unwrap();
            let time = started.elapsed();
            let by = sensor.reduced;
            assert_eq!(sensor.full_size, full_size, "photo {place}");
            let size = (sensor.pixels.width, sensor.pixels.height);
            assert_eq!(size, (full_size.0 / by, full_size.1 / by), "photo {place}");
            assert!(size.0.max(size.1) >= min_edge, "photo {place}");
            assert_eq!(sensor.multipliers[1], 1.0, "photo {place}");
            assert!(sensor.multipliers[0] > 1.0 && sensor.multipliers[2] > 1.0);
            assert!(sensor.as_shot.is_some() && !sensor.lens.is_empty());
            println!("photo {place}, 1/{by}: {time:.2?}");
        }
    }
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn reading_sensor_data_takes_modest_memory() {
    let f = Fixture::new();
    for (place, path) in raw_samples().iter().enumerate() {
        // The first gives half the size for every camera here.
        for min_edge in [4096, 2560, 512] {
            let peak = peak_of(&f, &request_with(path, 4, min_edge, true));
            println!("photo {place}, {min_edge}: {peak} MB");
            assert!((50..450).contains(&peak), "photo {place}: {peak} MB");
        }
        // Every pixel of the largest crop that needs them.
        let down = f.pool.metadata(path).unwrap().dimensions.1;
        let part = [1000, 1000, 5200, 5380.min(down - 1000)];
        let peak = peak_of(&f, &part_request(path, part));
        println!("photo {place}, a part: {peak} MB");
        // The app plans with more, see `jobs/estimate.rs` there.
        assert!((50..490).contains(&peak), "photo {place}: {peak} MB");
    }
}

/// Panning up or down needs a low, wide part.
#[test]
fn wide_parts_take_little_more_memory_than_narrow_ones() {
    let f = Fixture::new();
    let take = |width: u32, height: u32| {
        let mosaic = Mosaic::new(width, height);
        let path = f.write("a.dng", mosaic.dng(|_, _, _| 2000));
        let mut requests = keep_request(&path);
        requests.extend(piece_request([0, 0, width, height]));
        peak_of(&f, &requests)
    };
    let (narrow, wide) = (take(2048, 4096), take(8192, 1024));
    println!("narrow {narrow} MB, wide {wide} MB");
    assert!(wide < narrow + 50, "narrow {narrow} MB, wide {wide} MB");
    assert!(wide < 250, "{wide} MB");
}

const WHITE: [f32; 3] = [2.0, 1.0, 1.5];

/// A mosaic with a different reading at each place, and a pattern in its black.
fn varied() -> Vec<u8> {
    let mosaic = Mosaic {
        size: (240, 170),
        active: (6, 8, 220, 150),
        crop: (3, 2, 210, 141),
        black: (3, 5, (0..15).map(|i| 1000 + 8 * i).collect()),
        ..Mosaic::new(240, 170)
    };
    // Some of it is clipped.
    mosaic.dng(|c, x, y| ((x * 97 + y * 61) % 12_500) as i32 + i32::from(c) * 200)
}

fn kept(pool: &DecoderPool, path: &Path) -> KeptRaw {
    KeptRaw::new(pool, path.into(), FileStamp::of(path).unwrap())
}

const PLACE: Frame = Frame {
    left: 8,
    top: 4,
    width: 100,
    height: 60,
};

fn assert_failed(result: Result<Sensor, KeepError>, is_right: fn(&ImageError) -> bool) {
    match result {
        Err(KeepError::Failed(err)) if is_right(&err) => {}
        _ => panic!("{result:?}"),
    }
}

#[test]
fn a_kept_photo_gives_pieces_without_its_file() {
    let f = Fixture::new();
    let path = f.write("a.dng", varied());
    let kept = kept(&f.pool, &path);
    let about = kept.keep().unwrap();
    assert_eq!(about, f.pool.sensor_colors(&path).unwrap());
    let piece = kept.piece(PLACE, 1, WHITE, &STILL).unwrap();
    let mut raw = culler_image::raw::RawFile::open(&path).unwrap();
    assert_eq!(piece.pixels, raw.piece(PLACE, WHITE, 1).unwrap());
    assert_eq!((piece.origin, piece.reduced), ((8, 4), 1));
    assert_eq!(piece.neutral_for, Some(WHITE));

    // Reduced pieces are parts of the reduced photo.
    for by in [2, 4] {
        let Frame { width, height, .. } = raw.info().frame;
        let all = Frame {
            left: 0,
            top: 0,
            width: width - width % by,
            height: height - height % by,
        };
        let all = raw.aligned(by, all, WHITE, &STILL, 1).unwrap();
        let reduced = kept.piece(PLACE, by, WHITE, &STILL).unwrap();
        assert_eq!((reduced.origin, reduced.reduced), ((8, 4), by));
        assert_eq!(reduced.pixels.width, 100 / by);
        let rows = reduced.pixels.rgb.chunks_exact(300 / by as usize);
        for (y, row) in (4 / by..).zip(rows) {
            let start = ((y * all.width + 8 / by) * 3) as usize;
            assert_eq!(row, &all.rgb[start..start + row.len()], "{by}: {y}");
        }
    }

    // The file does not matter any more.
    let moved = f.dir.path().join("b.dng");
    std::fs::rename(&path, &moved).unwrap();
    assert_eq!(kept.piece(PLACE, 1, WHITE, &STILL).unwrap(), piece);
    f.write("a.dng", "another file");
    assert_eq!(kept.piece(PLACE, 1, WHITE, &STILL).unwrap(), piece);
    std::fs::remove_file(&moved).unwrap();
    let frames = [PLACE, Frame { left: 10, ..PLACE }];
    let several = kept.pieces(&frames, 1, WHITE, &STILL).unwrap();
    assert_eq!(several[0], piece);
    assert_eq!(several[1].origin, (10, 4));

    // What makes no sense is refused, and harms nothing.
    let is_refused = |err: &ImageError| matches!(err, ImageError::Unsupported(_));
    for (frame, by) in [
        (Frame { left: 9, ..PLACE }, 1),
        (Frame { left: 200, ..PLACE }, 1),
        (
            Frame {
                width: 101,
                ..PLACE
            },
            2,
        ),
        (PLACE, 3),
        (PLACE, 0),
    ] {
        assert_failed(kept.piece(frame, by, WHITE, &STILL), is_refused);
    }
    assert_failed(kept.piece(PLACE, 1, [0.0, 1.0, 1.0], &STILL), is_refused);
    assert_eq!(kept.piece(PLACE, 1, WHITE, &STILL).unwrap(), piece);
}

#[cfg(target_os = "macos")]
fn is_open(pid: &str, path: &Path) -> bool {
    let output = Command::new("/usr/sbin/lsof").args(["-p", pid]).output();
    let files = String::from_utf8_lossy(&output.unwrap().stdout).into_owned();
    assert!(files.contains("culler-decoder"), "{files}");
    files.contains(path.file_name().unwrap().to_str().unwrap())
}

#[cfg(target_os = "linux")]
fn is_open(pid: &str, path: &Path) -> bool {
    let files = std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap();
    let mut files = files.map(|file| std::fs::read_link(file.unwrap().path()));
    files.any(|file| file.is_ok_and(|file| file == path))
}

/// Nobody else may have it open for this to work.
#[cfg(windows)]
fn is_open(_: &str, path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    let mut alone = std::fs::File::options();
    alone.read(true).share_mode(0).open(path).is_err()
}

/// Or a drive could not be ejected while one of its photos is looked at.
fn assert_closed_once_kept(path: &Path) {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let kept = kept(&pool, path);
    kept.keep().unwrap();
    assert!(!is_open(&pids(f.dir.path())[0], path), "it is still open");
    kept.piece(PLACE, 1, WHITE, &STILL).unwrap();
}

#[test]
fn the_file_of_a_kept_photo_is_closed() {
    let f = Fixture::new();
    assert_closed_once_kept(&f.write("a.dng", varied()));
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn the_files_of_kept_samples_are_closed() {
    for extension in ["cr3", "raf"] {
        assert_closed_once_kept(&one_sample(extension));
    }
}

#[test]
fn a_kept_photo_does_not_occupy_the_pool() {
    let f = Fixture::new();
    let path = f.write("a.dng", varied());
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let kept = kept(&pool, &path);
    kept.keep().unwrap();
    pool.metadata(&path).unwrap();
    pool.metadata(&path).unwrap();
    kept.piece(PLACE, 1, WHITE, &STILL).unwrap();
    let pids = pids(f.dir.path());
    assert_eq!(pids.len(), 2);
    drop(kept);
    wait_for_end(&pids[0]);
    assert!(is_running(&pids[1]));
}

fn kill(pid: &str) {
    let status = if cfg!(windows) {
        Command::new("taskkill").args(["/f", "/pid", pid]).status()
    } else {
        Command::new("kill").args(["-9", pid]).status()
    };
    let status = status.unwrap();
    assert!(status.success());
    // Its number stays until the app looks at it.
    std::thread::sleep(Duration::from_millis(200));
}

#[test]
fn a_changed_file_is_not_kept() {
    let f = Fixture::new();
    let path = f.write("a.dng", varied());
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let first = kept(&pool, &path);
    let piece = first.piece(PLACE, 1, WHITE, &STILL).unwrap();
    // Replaced, and the helper crashes: the new file is not taken for the old one.
    let mut other = varied();
    other.push(0);
    f.write("a.dng", other);
    assert_eq!(first.piece(PLACE, 1, WHITE, &STILL).unwrap(), piece);
    kill(&pids(f.dir.path())[0]);
    let result = first.piece(PLACE, 1, WHITE, &STILL);
    assert!(matches!(result, Err(KeepError::Changed)), "{result:?}");
    // Also if only the time differs.
    let second = kept(&pool, &path);
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    let day = Duration::from_secs(24 * 60 * 60);
    file.set_modified(second.stamp().modified - day).unwrap();
    assert!(matches!(second.keep(), Err(KeepError::Changed)));
    // It is looked at again each time, so nothing is lost for good.
    file.set_modified(second.stamp().modified).unwrap();
    second.keep().unwrap();
}

#[test]
fn a_kept_helper_that_ends_is_started_once_more() {
    let f = Fixture::new();
    let path = f.write("a.dng", varied());
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let kept = kept(&pool, &path);
    let piece = kept.piece(PLACE, 1, WHITE, &STILL).unwrap();
    // The photo was moved meanwhile, which only matters now.
    let moved = f.dir.path().join("b.dng");
    std::fs::rename(&path, &moved).unwrap();
    kill(&pids(f.dir.path())[0]);
    let is_gone = |err: &ImageError| matches!(err, ImageError::Io(err) if err.kind() == std::io::ErrorKind::NotFound);
    assert_failed(kept.piece(PLACE, 1, WHITE, &STILL), is_gone);
    // That is no crash: once the file is found, it goes on.
    kept.moved_to(moved);
    assert_eq!(kept.piece(PLACE, 1, WHITE, &STILL).unwrap(), piece);
    let before = pids(f.dir.path());
    kill(before.last().unwrap());
    for _ in 0..3 {
        let is_crash = |err: &ImageError| matches!(err, ImageError::Crashed(_));
        assert_failed(kept.piece(PLACE, 1, WHITE, &STILL), is_crash);
    }
    assert_eq!(pids(f.dir.path()), before);
}

#[test]
fn a_piece_that_crashes_or_hangs_is_tried_twice() {
    for name in ["piece-abort", "piece-hang"] {
        let f = Fixture::new();
        let path = f.write(&format!("{name}.test-command"), varied());
        let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1)
            .with_time_limit(Duration::from_secs(2));
        let kept = kept(&pool, &path);
        kept.keep().unwrap();
        for _ in 0..2 {
            assert_failed(kept.piece(PLACE, 1, WHITE, &STILL), |err| {
                matches!(err, ImageError::Crashed(_) | ImageError::Io(_))
            });
        }
        let pids = pids(f.dir.path());
        assert_eq!(pids.len(), 2, "{name}");
        pids.iter().for_each(|pid| wait_for_end(pid));
    }
}

/// What took too much memory does not do so a second time, and does no harm to
/// what comes after it.
#[test]
fn a_piece_that_takes_too_much_memory_is_not_tried_again() {
    let f = Fixture::new();
    let path = f.write("piece-fill.test-command", varied());
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let kept = kept(&pool, &path);
    // Only pieces with every pixel do it.
    let good = kept.piece(PLACE, 2, WHITE, &STILL).unwrap();
    for count in 1..=3 {
        let is_too_large = |err: &ImageError| matches!(err, ImageError::Unsupported(why) if why.contains("too large"));
        assert_failed(kept.piece(PLACE, 1, WHITE, &STILL), is_too_large);
        let pids = pids(f.dir.path());
        assert_eq!(pids.len(), count);
        wait_for_end(&pids[count - 1]);
        assert_eq!(kept.piece(PLACE, 2, WHITE, &STILL).unwrap(), good);
    }
}

#[test]
fn damaged_and_foreign_files_are_not_kept() {
    let f = Fixture::new();
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    let bytes = varied();
    let png = encoded(&red_blue(16, 16), ImageFormat::Png);
    for (name, bytes) in [
        ("cut.dng", &bytes[..bytes.len() / 2]),
        ("a.png", &png),
        ("empty.cr3", &[]),
    ] {
        let kept = kept(&pool, &f.write(name, bytes));
        assert!(matches!(kept.keep(), Err(KeepError::Failed(_))), "{name}");
        // So the file is closed, while `kept` is still there.
        wait_for_end(pids(f.dir.path()).last().unwrap());
    }
    std::fs::remove_file(f.dir.path().join("pids")).unwrap();
    let path = f.write("abort.test-command", &bytes);
    assert_failed(kept(&pool, &path).keep(), |err| {
        matches!(err, ImageError::Crashed(_))
    });
    assert_eq!(pids(f.dir.path()).len(), 2);
}

/// The user goes on while the helper hangs: nobody is held up, nothing is left,
/// and nothing is started again.
#[test]
fn ending_does_not_wait_for_what_hangs() {
    for name in ["hang", "piece-hang"] {
        let f = Fixture::new();
        let path = f.write(&format!("{name}.test-command"), varied());
        let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
        let kept = kept(&pool, &path);
        std::thread::scope(|scope| {
            // The second waits for the first.
            let ask = || (kept.piece(PLACE, 1, WHITE, &STILL), Instant::now());
            let waiting = [scope.spawn(ask), scope.spawn(ask)];
            std::thread::sleep(Duration::from_millis(1500));
            let start = Instant::now();
            kept.end();
            let took = start.elapsed();
            assert!(took < Duration::from_millis(50), "{took:?}");
            for thread in waiting {
                let (result, at) = thread.join().unwrap();
                assert!(matches!(result, Err(KeepError::Ended)), "{result:?}");
                // 0.1 seconds, and some for a busy Mac.
                let took = at.saturating_duration_since(start);
                assert!(took < Duration::from_millis(500), "{name}: {took:?}");
            }
        });
        assert!(matches!(kept.keep(), Err(KeepError::Ended)));
        let pids = pids(f.dir.path());
        assert_eq!(pids.len(), 1, "{name}");
        wait_for_end(&pids[0]);
    }
}

/// Also when it comes while the helper is only being started.
#[test]
fn ending_at_any_moment_leaves_no_helper() {
    let f = Fixture::new();
    let path = f.write("a.dng", varied());
    let pool = DecoderPool::new(helper_with_test_commands(f.dir.path()), 1);
    for wait in 0..12 {
        let kept = kept(&pool, &path);
        std::thread::scope(|scope| {
            let thread = scope.spawn(|| kept.piece(PLACE, 1, WHITE, &STILL));
            std::thread::sleep(Duration::from_millis(wait * 5));
            kept.end();
            let result = thread.join().unwrap();
            assert!(
                matches!(result, Ok(_) | Err(KeepError::Ended)),
                "{result:?}"
            );
        });
        // Kept until here, so that it is not its end that ends the helper.
        std::thread::sleep(Duration::from_millis(100));
        if f.dir.path().join("pids").exists() {
            pids(f.dir.path()).iter().for_each(|pid| wait_for_end(pid));
        }
    }
}

/// Without a shift.
const STILL: ColorShift = ColorShift {
    red: FLAT,
    blue: FLAT,
};
const FLAT: Curve = Curve {
    factors: [0.0; 3],
    end: 0.0,
};

const PATTERNS: [[u8; 4]; 4] = [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]];

/// A whole photo with red and blue where green is.
fn aligned(raw: &mut RawFile, by: u32, shift: &ColorShift) -> SensorBuf {
    let Frame { width, height, .. } = raw.info().frame;
    let all = Frame {
        left: 0,
        top: 0,
        width: width - width % by,
        height: height - height % by,
    };
    raw.aligned(by, all, [1.0; 3], shift, 2).unwrap()
}

/// The pixels that are not at an edge, with their place.
fn inner(image: &SensorBuf, margin: u32) -> impl Iterator<Item = (u32, u32, [u16; 3])> {
    let (width, height) = (image.width, image.height);
    let pixels = image.rgb.as_chunks::<3>().0.iter().enumerate();
    let placed = pixels.map(move |(i, &pixel)| (i as u32 % width, i as u32 / width, pixel));
    placed.filter(move |&(x, y, _)| {
        (margin..width - margin).contains(&x) && (margin..height - margin).contains(&y)
    })
}

/// In averages, the red pixels of a mosaic lie half a pixel to one side of the green
/// ones, and the blue ones to the other. Gray must be gray in spite of that.
#[test]
fn averages_have_all_colors_at_one_place() {
    let f = Fixture::new();
    for pattern in PATTERNS {
        let mosaic = Mosaic {
            pattern,
            ..Mosaic::new(240, 160)
        };
        let wave = |_, x: u32, y: u32| {
            (6000.0 + 2500.0 * ((x as f32 * 0.14).sin() + (y as f32 * 0.12).sin())) as i32
        };
        let path = f.write("a.dng", mosaic.dng(wave));
        let mut raw = RawFile::open(&path).unwrap();
        for by in [2, 4] {
            let found = aligned(&mut raw, by, &ColorShift::default());
            let before = raw.sensor_for(by, [1.0; 3]).unwrap();
            let apart = |image: &SensorBuf| {
                let each = inner(image, 4).flat_map(|(_, _, [red, green, blue])| {
                    [red.abs_diff(green), blue.abs_diff(green)]
                });
                each.max().unwrap()
            };
            assert!(apart(&before) > 1500, "{}", apart(&before));
            assert!(apart(&found) < 150, "{pattern:?} {by}: {}", apart(&found));
            let greens = |image: &SensorBuf| image.rgb.iter().skip(1).step_by(3).copied().collect();
            let (now, then): (Vec<u16>, Vec<u16>) = (greens(&found), greens(&before));
            assert!(now == then, "green was moved");
        }
    }
}

/// A number from 0 to 1 for a whole place, without a pattern.
fn random(x: i32, y: i32) -> f32 {
    let mixed = (x.wrapping_mul(374_761_393)).wrapping_add(y.wrapping_mul(668_265_263));
    let mixed = (mixed ^ (mixed >> 13)).wrapping_mul(1_274_126_177);
    ((mixed ^ (mixed >> 16)) & 1023) as f32 / 1023.0
}

/// Gray spots of about this many pixels, with soft edges, from 0 to 1.
fn spots(x: f32, y: f32, size: f32) -> f32 {
    let (x, y) = (x / size, y / size);
    let (left, top) = (x.floor(), y.floor());
    let soft = |t: f32| t * t * (3.0 - 2.0 * t);
    let (u, v) = (soft(x - left), soft(y - top));
    let at = |dx: i32, dy: i32| random(left as i32 + dx, top as i32 + dy);
    (at(0, 0) * (1.0 - u) + at(1, 0) * u) * (1.0 - v) + (at(0, 1) * (1.0 - u) + at(1, 1) * u) * v
}

/// Large enough that the shift hardly changes within a tile.
const PHOTO: (u32, u32) = (3000, 2000);

fn curve(factors: [f32; 3]) -> Curve {
    Curve { factors, end: 1.0 }
}

/// Like that of a fast lens: it rises, turns, and changes its sign near the corners.
fn turning() -> ColorShift {
    ColorShift {
        red: curve([3.4, -0.7, -3.0]),
        blue: curve([-2.2, 0.45, 2.0]),
    }
}

/// A photo of `scene`, which gives the level of a color at a place between pixels, by
/// a lens that shifts red and blue.
fn shot(
    f: &Fixture,
    (width, height): (u32, u32),
    pattern: [u8; 4],
    lens: &ColorShift,
    scene: impl Fn(u8, f32, f32) -> f32,
) -> RawFile {
    let mosaic = Mosaic {
        pattern,
        ..Mosaic::new(width, height)
    };
    let (across, down) = (width as f32 / 2.0, height as f32 / 2.0);
    let corner = across.hypot(down);
    let level = |color: u8, x: u32, y: u32| {
        let (x, y) = (x as f32 + 0.5 - across, y as f32 + 0.5 - down);
        let far = x.hypot(y);
        let shift = match color {
            0 => lens.red.at(far / corner),
            2 => lens.blue.at(far / corner),
            _ => 0.0,
        };
        let part = shift / far.max(0.5);
        (scene(color, x - x * part, y - y * part) * 12_000.0) as i32
    };
    RawFile::open(&f.write("shot.dng", mosaic.dng(level))).unwrap()
}

fn gray(_: u8, x: f32, y: f32) -> f32 {
    0.1 + 0.6 * spots(x, y, 7.0)
}

/// How far red and blue are from green in a picture of something gray, on average.
fn colored(image: &SensorBuf) -> f64 {
    let (mut sum, mut count) = (0.0, 0.0);
    for (.., [red, green, blue]) in inner(image, 8) {
        sum += f64::from(red.abs_diff(green)) + f64::from(blue.abs_diff(green));
        count += 2.0;
    }
    sum / count
}

#[track_caller]
fn assert_close(found: &ColorShift, lens: &ColorShift) {
    for (found, lens) in [(&found.red, &lens.red), (&found.blue, &lens.blue)] {
        // Further out, there are hardly any tiles.
        for r in [0.2_f32, 0.35, 0.5, 0.65, 0.8] {
            let off = found.at(r) - lens.at(r);
            assert!(off.abs() < 0.1, "{off} at {r}: {found:?} {lens:?}");
        }
    }
}

#[test]
fn the_shift_of_a_lens_is_found_and_taken_away() {
    let f = Fixture::new();
    let straight = ColorShift {
        red: curve([2.5, 0.0, 0.0]),
        blue: curve([-1.5, 0.0, 0.0]),
    };
    for (pattern, lens) in [(PATTERNS[0], turning()), (PATTERNS[3], straight)] {
        let mut raw = shot(&f, PHOTO, pattern, &lens, gray);
        let found = raw.color_shift(2).unwrap();
        assert_close(&found, &lens);
        assert_eq!(found, raw.color_shift(1).unwrap());
        for by in [1, 2] {
            let before = colored(&aligned(&mut raw, by, &ColorShift::default()));
            let after = colored(&aligned(&mut raw, by, &found));
            println!("{pattern:?} {by}: {before:.0} {after:.0}");
            assert!(after < before * 0.35, "{by}: {before} {after}");
        }
        let after = colored(&aligned(&mut raw, 1, &found));
        // Without the lens, there is as little as that.
        let mut clean = shot(&f, PHOTO, pattern, &ColorShift::default(), gray);
        assert_eq!(clean.color_shift(2).unwrap(), ColorShift::default());
        let best = colored(&aligned(&mut clean, 1, &ColorShift::default()));
        println!("as good as {best:.0}, {after:.0}");
    }
}

/// Edges that were clean get no color: without a shift, nothing is moved.
#[test]
fn nothing_is_found_where_there_is_no_shift() {
    let f = Fixture::new();
    let none = ColorShift::default();
    let noise = |color: u8, x: f32, y: f32| {
        let seed = i32::from(color) * 7919;
        0.3 + 0.1 * random(x.floor() as i32 + seed, y.floor() as i32)
    };
    let sky = |color: u8, _: f32, y: f32| [0.2, 0.4, 0.6][usize::from(color)] + y * 1e-5;
    let blurred = |_: u8, x: f32, y: f32| 0.1 + 0.6 * spots(x, y, 300.0);
    // Each has a thin red line on its left, and only in one part of the photo.
    let stripes = |color: u8, x: f32, y: f32| {
        if x < 500.0 || y.abs() > 500.0 {
            return 0.3;
        }
        let at = (x + y * 0.3).rem_euclid(24.0);
        let edge = if color == 0 { 2.0 } else { 0.0 };
        0.2 + 0.4
            * (((at + edge - 6.0) / 2.0).clamp(0.0, 1.0) - ((at - 16.0) / 2.0).clamp(0.0, 1.0))
    };
    // A real photo has other things as well, which are as they should be.
    let with_more = |color: u8, x: f32, y: f32| {
        if x < 500.0 || y.abs() > 500.0 {
            gray(color, x, y)
        } else {
            stripes(color, x, y)
        }
    };
    type Scene<'a> = &'a dyn Fn(u8, f32, f32) -> f32;
    let scenes: [(&str, Scene); 6] = [
        ("noise", &noise),
        ("sky", &sky),
        ("blurred", &blurred),
        ("stripes", &stripes),
        ("stripes and more", &with_more),
        ("black", &|_, _, _| 0.0),
    ];
    for (name, scene) in scenes {
        let mut raw = shot(&f, PHOTO, PATTERNS[0], &none, scene);
        assert_eq!(raw.color_shift(2).unwrap(), none, "{name}");
    }
    // Nor is there one for a photo with too little in it.
    let mut small = shot(&f, (300, 200), PATTERNS[0], &turning(), gray);
    assert_eq!(small.color_shift(2).unwrap(), none);
}

/// Things with a red edge on one side, in one half of a photo that is otherwise as it
/// should be, are no shift of the lens.
#[test]
fn a_shift_on_one_side_of_the_photo_is_none() {
    let f = Fixture::new();
    let none = ColorShift::default();
    for side in [1.0_f32, -1.0] {
        let scene = |color: u8, x: f32, y: f32| {
            let (x, y) = (x * side, y * side);
            if x > 0.0 {
                gray(color, if color == 0 { x + 1.5 } else { x }, y)
            } else if x < -700.0 && y > 400.0 {
                gray(color, x, y)
            } else {
                0.3
            }
        };
        let mut raw = shot(&f, PHOTO, PATTERNS[0], &none, scene);
        assert_eq!(raw.color_shift(2).unwrap(), none, "{side}");
    }
}

/// A flower that fills the photo has next to nothing in the other colors. Nothing is
/// found in it that the lens has not done.
#[test]
fn a_photo_of_one_strong_color_gets_no_false_shift() {
    let f = Fixture::new();
    let none = ColorShift::default();
    for strong in [0, 1, 2] {
        // The others have a little of it, and structures of their own.
        let scene = |color: u8, x: f32, y: f32| {
            if color == strong {
                gray(color, x, y)
            } else {
                let own = f32::from(color) * 900.0;
                0.01 + 0.03 * spots(x, y, 7.0) + 0.02 * spots(x + own, y - own, 7.0)
            }
        };
        let mut raw = shot(&f, PHOTO, PATTERNS[0], &none, scene);
        assert_eq!(raw.color_shift(2).unwrap(), none, "{strong}");
        let lens = turning();
        let mut raw = shot(&f, PHOTO, PATTERNS[0], &lens, scene);
        let found = raw.color_shift(2).unwrap();
        println!("{strong}: {found:?}");
        for (found, lens) in [(&found.red, &lens.red), (&found.blue, &lens.blue)] {
            for r in [0.35_f32, 0.5, 0.65, 0.8] {
                let off = (found.at(r) - lens.at(r)).abs();
                assert!(off < 0.2 || *found == none.red, "{strong}: {off} at {r}");
            }
        }
    }
}

/// Grain is not shifted by the lens. It stays nearly as strong as it was, and gets only
/// a little more colored: moved like the rest, it would have 2.5 times as much color.
#[test]
fn grain_stays_as_it_is() {
    let f = Fixture::new();
    let grain = |_: u8, x: f32, y: f32| {
        let at = |seed: i32| random(x.round() as i32 + seed, y.round() as i32 - seed);
        0.3 + 0.03 * (at(0) + at(5000) + at(9000) - 1.5)
    };
    let mut raw = shot(&f, (600, 400), PATTERNS[0], &ColorShift::default(), grain);
    // The same all over the photo.
    let strong = ColorShift {
        red: curve([2.3, 0.0, 0.0]),
        blue: curve([-1.2, 0.0, 0.0]),
    };
    let measure = |image: &SensorBuf| {
        let mean = |value: fn([f64; 3]) -> f64| {
            let all: Vec<f64> = inner(image, 8)
                .map(|(.., pixel)| value(pixel.map(f64::from)))
                .collect();
            let steps = all.windows(2).map(|two| (two[0] - two[1]).abs());
            steps.sum::<f64>() / all.len() as f64
        };
        let color = mean(|[r, g, _]| r - g) + mean(|[_, g, b]| b - g);
        (mean(|[r, g, b]| 0.25 * r + 0.65 * g + 0.1 * b), color)
    };
    let (light, color) = measure(&aligned(&mut raw, 1, &ColorShift::default()));
    let (light_now, color_now) = measure(&aligned(&mut raw, 1, &strong));
    println!("light {light:.0} {light_now:.0}, color {color:.0} {color_now:.0}");
    assert!(
        (0.8..1.1).contains(&(light_now / light)),
        "{light} {light_now}"
    );
    assert!(color_now < color * 1.6, "{color} {color_now}");
}

/// Else there would be lines between the pieces.
#[test]
fn a_part_without_the_shift_is_cut_out_of_the_whole() {
    let f = Fixture::new();
    for pattern in PATTERNS {
        let mut raw = shot(&f, (610, 402), pattern, &turning(), gray);
        for by in [1, 2, 4] {
            let whole = aligned(&mut raw, by, &turning());
            let (width, height) = (610 / by, 402 / by);
            assert_eq!((whole.width, whole.height), (width, height));
            for (left, top, across, down) in [
                (0, 0, 9, 9),
                (2, 4, 31, 70),
                (120, 64, 30, 33),
                (width / 2 * 2 - 10, height / 2 * 2 - 8, 6, 8),
                (40, 0, 4, height),
            ] {
                let part = Frame {
                    left: left * by,
                    top: top * by,
                    width: across * by,
                    height: down * by,
                };
                let found = raw.aligned(by, part, [1.0; 3], &turning(), 3).unwrap();
                for (y, row) in found.rgb.chunks_exact(across as usize * 3).enumerate() {
                    let start = ((top as usize + y) * width as usize + left as usize) * 3;
                    assert!(row == &whole.rgb[start..][..row.len()], "{by} {part:?} {y}");
                }
            }
        }
    }
    // Without a shift, every pixel is as it is read.
    let mut raw = shot(&f, (610, 402), PATTERNS[0], &turning(), gray);
    let all = Frame {
        left: 0,
        top: 0,
        width: 610,
        height: 402,
    };
    let plain = raw.piece(all, [1.0; 3], 2).unwrap();
    assert!(aligned(&mut raw, 1, &ColorShift::default()) == plain);
}

/// A lamp that fills the sensor, on black: no colored rim is made, and the one that the
/// lens has made gets smaller.
#[test]
fn a_lamp_gets_no_colored_rim() {
    let f = Fixture::new();
    let lamps = |_: u8, x: f32, y: f32| {
        let (x, y) = (x.rem_euclid(80.0) - 40.0, y.rem_euclid(80.0) - 40.0);
        0.01 + 2.0 * ((16.0 - x.hypot(y)) / 4.0).clamp(0.0, 1.0)
    };
    let full = |color: u8, x: f32, y: f32| lamps(color, x, y).min(1.0);
    let rim = |image: &SensorBuf| {
        let pixels = inner(image, 12);
        let over = pixels.map(|(.., [red, green, blue])| {
            let most = i64::from(red).max(i64::from(blue));
            (most - i64::from(green)).max(0)
        });
        let (most, sum) = over.fold((0, 0), |(most, sum), over| (over.max(most), sum + over));
        (most, sum / i64::from(image.width * image.height))
    };
    let lens = turning();
    let mut raw = shot(&f, (1200, 800), PATTERNS[0], &lens, full);
    let rims = [1, 2].map(|by| {
        let now = rim(&aligned(&mut raw, by, &ColorShift::default()));
        (by, now, rim(&aligned(&mut raw, by, &lens)))
    });
    let mut clean = shot(&f, (1200, 800), PATTERNS[1], &ColorShift::default(), full);
    for (by, now, after) in rims {
        let clean = rim(&aligned(&mut clean, by, &ColorShift::default()));
        println!("{by}: {now:?}, {after:?}, without a shift {clean:?}");
        assert!(after.0 < now.0 * 3 / 5, "{by}: {now:?} {after:?}");
        assert!(after.1 < now.1 * 3 / 5, "{by}: {now:?} {after:?}");
        // Nearly as little as without a lens: 162 and 12 with every pixel.
        assert!(after.1 < clean.1 + 200, "{by}: {after:?} {clean:?}");
    }
}

/// The app gets the measured shift with the large picture, and gives it back for each
/// piece of the photo that is kept. That one can be measured too, and is the same.
#[test]
fn a_kept_photo_has_the_shift_of_the_large_one() {
    let f = Fixture::new();
    let lens = turning();
    drop(shot(&f, PHOTO, PATTERNS[0], &lens, gray));
    let path = f.dir.path().join("shot.dng");
    let plain = f.pool.sensor_for(&path, 1200, WHITE, false).unwrap();
    assert_eq!(plain.shift, STILL);
    let large = f.pool.sensor_for(&path, 1200, WHITE, true).unwrap();
    assert_close(&large.shift, &lens);
    assert!(colored(&large.pixels) < colored(&plain.pixels) * 0.35);
    let corner = Frame {
        left: 100,
        top: 40,
        width: 400,
        height: 300,
    };
    let part = f.pool.sensor_part(&path, corner, WHITE, true).unwrap();
    assert_eq!(part.shift, large.shift);

    let kept = kept(&f.pool, &path);
    assert_eq!(kept.keep().unwrap().shift, STILL, "that would take time");
    assert_eq!(kept.color_shift().unwrap(), large.shift);
    assert!(kept.piece(corner, 1, WHITE, &large.shift).unwrap() == part);
    for (from, shift) in [(&large, &large.shift), (&plain, &STILL)] {
        let piece = kept.piece(corner, 2, WHITE, shift).unwrap();
        assert_eq!(piece.shift, *shift);
        for (y, row) in (20..).zip(piece.pixels.rgb.as_chunks::<600>().0) {
            let start = (y * from.pixels.width as usize + 50) * 3;
            assert!(row[..] == from.pixels.rgb[start..][..600], "{y}");
        }
    }
}
