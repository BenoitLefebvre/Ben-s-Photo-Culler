//! Color mode, keywords, copyright and capture time of photo files.

use culler_image::{ColorMode, DecoderPool, Metadata};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, RgbImage};
use std::io::Cursor;
use tempfile::TempDir;

/// The metadata of a file with these bytes.
fn read(name: &str, bytes: impl AsRef<[u8]>) -> Metadata {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).unwrap();
    let pool = DecoderPool::new(env!("CARGO_BIN_EXE_culler-decoder-test").into(), 1);
    pool.metadata(&path)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn encoded(format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    RgbImage::new(16, 8).write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn jpeg_of(color: ExtendedColorType, channels: usize) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut out)
        .write_image(&vec![90; 16 * 8 * channels], 16, 8, color)
        .unwrap();
    out
}

/// A TIFF structure of one directory. Tags must be in order.
fn tiff(entries: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend((entries.len() as u16).to_le_bytes());
    let mut far = Vec::new();
    let far_at = 8 + 2 + entries.len() * 12 + 4;
    for (tag, kind, value) in entries {
        let size = [0, 1, 1, 2, 4, 8, 1, 1][usize::from(*kind)];
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(((value.len() / size) as u32).to_le_bytes());
        if value.len() > 4 {
            out.extend(((far_at + far.len()) as u32).to_le_bytes());
            far.extend(value);
            far.resize(far.len().next_multiple_of(2), 0);
        } else {
            let mut value = value.clone();
            value.resize(4, 0);
            out.extend(value);
        }
    }
    out.extend([0; 4]);
    out.extend(far);
    out
}

fn text(value: &str) -> Vec<u8> {
    format!("{value}\0").into_bytes()
}

fn short(value: u16) -> Vec<u8> {
    value.to_le_bytes().to_vec()
}

/// A gray image as a TIFF file, with a color mode and further tags.
fn tiff_image(photometric: u16, further: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut entries = vec![
        (256, 3, short(1)),
        (257, 3, short(1)),
        (258, 3, short(8)),
        (259, 3, short(1)),
        (262, 3, short(photometric)),
        (273, 4, 8u32.to_le_bytes().to_vec()),
        (277, 3, short(1)),
        (278, 3, short(1)),
        (279, 4, 1u32.to_le_bytes().to_vec()),
    ];
    entries.extend_from_slice(further);
    tiff(&entries)
}

fn segment(marker: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let mut out = vec![0xFF, marker];
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
    out
}

/// A JPEG with these segments after its start.
fn jpeg_with(segments: &[Vec<u8>]) -> Vec<u8> {
    let jpeg = encoded(ImageFormat::Jpeg);
    [&jpeg[..2], &segments.concat(), &jpeg[2..]].concat()
}

fn exif_segment(exif: &[u8]) -> Vec<u8> {
    segment(0xE1, &[b"Exif\0\0", exif])
}

fn xmp(keyword: &str, copyright: &str) -> Vec<u8> {
    format!(
        r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:subject><rdf:Bag><rdf:li>{keyword}</rdf:li></rdf:Bag></dc:subject>
        <dc:rights><rdf:Alt><rdf:li xml:lang="x-default">{copyright}</rdf:li></rdf:Alt></dc:rights>
        </rdf:Description></rdf:RDF>"#
    )
    .into_bytes()
}

fn xmp_segment(xmp: &[u8]) -> Vec<u8> {
    segment(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0", xmp])
}

fn dataset(record: u8, number: u8, value: &[u8]) -> Vec<u8> {
    let len = (value.len() as u16).to_be_bytes();
    [&[0x1C, record, number], &len[..], value].concat()
}

fn iptc_keywords(keywords: &[&str]) -> Vec<u8> {
    let sets = keywords.iter().map(|k| dataset(2, 25, k.as_bytes()));
    [
        dataset(1, 90, b"\x1B%G"),
        dataset(2, 5, b"A title"),
        sets.collect::<Vec<_>>().concat(),
    ]
    .concat()
}

fn resource(id: u16, data: &[u8]) -> Vec<u8> {
    let mut out = b"8BIM".to_vec();
    out.extend(id.to_be_bytes());
    out.extend([0, 0]);
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out.resize(out.len().next_multiple_of(2), 0);
    out
}

fn iptc_segment(iptc: &[u8]) -> Vec<u8> {
    let resources = [resource(1005, &[0; 7]), resource(1028, iptc)].concat();
    segment(0xED, &[b"Photoshop 3.0\0", &resources])
}

fn psd(mode: u16, resources: &[u8]) -> Vec<u8> {
    let mut out = b"8BPS\0\x01\0\0\0\0\0\0\0\x04\0\0\0\x01\0\0\0\x01\0\x08".to_vec();
    out.extend(mode.to_be_bytes());
    out.extend([0; 4]);
    out.extend((resources.len() as u32).to_be_bytes());
    out.extend(resources);
    out.extend([0; 4 + 2 + 4]);
    out
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let content = [&kind[..], data].concat();
    let mut crc = u32::MAX;
    for &byte in &content {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 };
        }
    }
    let len = (data.len() as u32).to_be_bytes();
    [&len[..], &content, &(!crc).to_be_bytes()].concat()
}

#[test]
fn color_mode_of_common_formats() {
    use ColorMode::{Cmyk, Grayscale, Indexed, Lab, Other, Rgb};
    let gray = jpeg_of(ExtendedColorType::L8, 1);
    // A second start-of-frame component count is all that tells CMYK apart.
    let mut cmyk = b"\xFF\xD8\xFF\xC0\0\x14\x08\0\x08\0\x10\x04".to_vec();
    for id in 1..=4 {
        cmyk.extend([id, 0x11, 0]);
    }
    cmyk.extend(b"\xFF\xDA\0\x0E\x04\x01\0\x02\0\x03\0\x04\0\0\x3F\0\0\0\xFF\xD9");
    let palette = [
        &b"\x89PNG\r\n\x1A\n"[..],
        &png_chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 3, 0, 0, 0]),
        &png_chunk(b"PLTE", &[1, 2, 3]),
        &png_chunk(b"IDAT", &[]),
    ]
    .concat();
    let mut gray_png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut gray_png)
        .write_image(&[7; 2], 1, 1, ExtendedColorType::La8)
        .unwrap();
    let files = [
        ("a.jpg", encoded(ImageFormat::Jpeg), Rgb),
        ("gray.jpg", gray, Grayscale),
        ("cmyk.jpg", cmyk, Cmyk),
        ("a.png", encoded(ImageFormat::Png), Rgb),
        ("gray.png", gray_png, Grayscale),
        ("palette.png", palette, Indexed),
        ("a.webp", encoded(ImageFormat::WebP), Rgb),
        ("a.bmp", encoded(ImageFormat::Bmp), Rgb),
        ("a.gif", encoded(ImageFormat::Gif), Indexed),
        ("a.tif", encoded(ImageFormat::Tiff), Rgb),
        ("gray0.tif", tiff_image(0, &[]), Grayscale),
        ("gray1.tif", tiff_image(1, &[]), Grayscale),
        ("palette.tif", tiff_image(3, &[]), Indexed),
        ("cmyk.tif", tiff_image(5, &[]), Cmyk),
        ("ycc.tif", tiff_image(6, &[]), Rgb),
        ("lab.tif", tiff_image(8, &[]), Lab),
        ("odd.tif", tiff_image(999, &[]), Other),
        ("gray.psd", psd(1, &[]), Grayscale),
        ("indexed.psd", psd(2, &[]), Indexed),
        ("rgb.psd", psd(3, &[]), Rgb),
        ("cmyk.psd", psd(4, &[]), Cmyk),
        ("duotone.psd", psd(8, &[]), Other),
        ("lab.psd", psd(9, &[]), Lab),
    ];
    for (name, bytes, mode) in files {
        assert_eq!(read(name, bytes).color_mode, Some(mode), "{name}");
    }
}

/// A DNG file of a few pixels, from a sensor with or without color filters.
fn dng(photometric: u16) -> Vec<u8> {
    dng_with(photometric, 1, &[])
}

fn dng_with(photometric: u16, compression: u16, further: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut entries = vec![
        (254, 4, vec![0; 4]),
        (256, 4, 64u32.to_le_bytes().to_vec()),
        (257, 4, 64u32.to_le_bytes().to_vec()),
        (258, 3, short(16)),
        (259, 3, short(compression)),
        (262, 3, short(photometric)),
        (271, 2, text("Foo Cameras")),
        (272, 2, text("X-1")),
        (273, 4, 1024u32.to_le_bytes().to_vec()),
        (274, 3, short(6)),
        (277, 3, short(1)),
        (278, 4, 64u32.to_le_bytes().to_vec()),
        (279, 4, (64u32 * 64 * 2).to_le_bytes().to_vec()),
    ];
    if photometric == 32803 {
        entries.push((33421, 3, [2, 0, 2, 0].to_vec()));
        entries.push((33422, 1, [0, 1, 1, 2].to_vec()));
    }
    entries.extend_from_slice(further);
    entries.push((50706, 1, vec![1, 4, 0, 0]));
    entries.push((50708, 2, text("Foo X-1")));
    let mut out = tiff(&entries);
    out.resize(1024 + 64 * 64 * 2, 40);
    out
}

#[test]
fn a_raw_file_is_rgb_unless_its_sensor_is_monochrome() {
    assert_eq!(read("a.dng", dng(32803)).color_mode, Some(ColorMode::Rgb));
    let gray = Some(ColorMode::Grayscale);
    assert_eq!(read("b.dng", dng(34892)).color_mode, gray);
    // The same when nothing can develop it.
    let unreadable = dng_with(34892, 61234, &[]);
    assert_eq!(read("c.dng", unreadable).color_mode, gray);
}

#[test]
fn the_orientation_is_that_of_the_image() {
    let turned = exif_segment(&tiff(&[(274, 3, short(6))]));
    assert_eq!(read("a.jpg", jpeg_with(&[turned])).orientation, 6);
    assert_eq!(read("b.jpg", encoded(ImageFormat::Jpeg)).orientation, 1);
    assert_eq!(read("c.dng", dng(32803)).orientation, 6);
    // One that only LibRaw can read, because of an unusual start.
    let mut unusual = dng(32803);
    unusual[2..4].copy_from_slice(b"RO");
    let metadata = read("d.orf", unusual);
    assert!(metadata.tags.is_empty(), "{:?}", metadata.tags);
    assert_eq!(metadata.orientation, 6);
}

#[test]
fn embedded_xmp_comes_before_exif_and_iptc() {
    let exif = tiff(&[(0x8298, 2, text("From EXIF"))]);
    let iptc = iptc_keywords(&["from iptc", "Été", "from iptc"]);
    let all = [
        exif_segment(&exif),
        xmp_segment(&xmp("from xmp", "From XMP")),
        iptc_segment(&iptc),
    ];
    let metadata = read("a.jpg", jpeg_with(&all));
    assert_eq!(metadata.keywords, ["from xmp"]);
    assert_eq!(metadata.copyright.as_deref(), Some("From XMP"));

    // XMP without them, or damaged XMP, hides nothing.
    for xmp in [&b"<x/>"[..], b"<x"] {
        let segments = [all[0].clone(), xmp_segment(xmp), all[2].clone()];
        let metadata = read("a.jpg", jpeg_with(&segments));
        assert_eq!(metadata.keywords, ["from iptc", "Été"]);
        assert_eq!(metadata.copyright.as_deref(), Some("From EXIF"));
    }
    let none = read("a.jpg", encoded(ImageFormat::Jpeg));
    assert_eq!((none.keywords.len(), none.copyright), (0, None));
}

#[test]
fn iptc_is_found_in_tiff_and_photoshop_files() {
    let iptc = iptc_keywords(&["one", "two"]);
    let file = tiff_image(1, &[(33723, 7, iptc.clone())]);
    assert_eq!(read("a.tif", file).keywords, ["one", "two"]);
    // Many programs give its length in units of four bytes.
    let mut padded = iptc.clone();
    padded.resize(padded.len().next_multiple_of(4), 0);
    let file = tiff_image(1, &[(33723, 4, padded)]);
    assert_eq!(read("b.tif", file).keywords, ["one", "two"]);
    let file = psd(3, &resource(1028, &iptc));
    assert_eq!(read("a.psd", file).keywords, ["one", "two"]);
}

#[test]
fn old_iptc_is_read_as_latin_and_damage_ends_it() {
    let latin = dataset(2, 25, b"caf\xE9");
    let read_iptc = |iptc: &[u8]| read("a.jpg", jpeg_with(&[iptc_segment(iptc)])).keywords;
    assert_eq!(read_iptc(&latin), ["café"]);
    let good = dataset(2, 25, b"good");
    // A length past the end, a length of a length, and a wrong mark.
    for bad in [
        &b"\x1C\x02\x19\x7F\xFFx"[..],
        b"\x1C\x02\x19\xFF\xFFx",
        b"\x1C\x02\x19\x80\x04\xFF\xFF\xFF\xFFx",
        b"nonsense",
        b"\x1C\x02",
    ] {
        assert_eq!(read_iptc(&[&good, bad].concat()), ["good"], "{bad:?}");
    }
    for cut in 0..latin.len() {
        read_iptc(&latin[..cut]);
    }
}

#[test]
fn long_and_many_values_of_a_file_are_cut() {
    let many: Vec<String> = (0..3000).map(|n| format!("k{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let long = "x".repeat(5000);
    let segments = [
        exif_segment(&tiff(&[(0x8298, 2, text(&long))])),
        iptc_segment(&iptc_keywords(&many)),
    ];
    let metadata = read("a.jpg", jpeg_with(&segments));
    assert_eq!(metadata.keywords.len(), 1000);
    assert_eq!(metadata.copyright, Some("x".repeat(1000)));
}

#[test]
fn a_blank_exif_copyright_is_none() {
    for blank in ["", "   ", "\0", " \0 "] {
        let exif = exif_segment(&tiff(&[(0x8298, 2, text(blank)), (0x8769, 4, vec![0; 4])]));
        assert_eq!(read("a.jpg", jpeg_with(&[exif])).copyright, None);
    }
    // The photographer's, which the editor's may follow.
    for (value, expected) in [
        ("A\0B", Some("A")),
        (" \0B", Some("B")),
        (" \0 \u{e9}  ", Some("\u{e9}")),
        (" \0 \0C", None),
    ] {
        let exif = tiff(&[(0x8298, 2, text(value))]);
        let copyright = |name, bytes| read(name, bytes).copyright;
        let jpeg = jpeg_with(&[exif_segment(&exif)]);
        assert_eq!(copyright("a.jpg", jpeg).as_deref(), expected, "{value:?}");
        let tiff = tiff_image(1, &[(0x8298, 2, text(value))]);
        assert_eq!(copyright("a.tif", tiff).as_deref(), expected, "{value:?}");
        let psd = psd(3, &resource(1058, &exif));
        assert_eq!(copyright("a.psd", psd).as_deref(), expected, "{value:?}");
    }
}

#[test]
fn iptc_is_found_in_raw_files_built_like_tiff() {
    let iptc = iptc_keywords(&["one", "two"]);
    for (name, compression) in [("a.dng", 1), ("unreadable.dng", 61234)] {
        let file = dng_with(32803, compression, &[(33723, 7, iptc.clone())]);
        assert_eq!(read(name, file).keywords, ["one", "two"], "{name}");
    }
}

#[test]
fn a_serial_number_is_that_of_the_camera_and_not_of_the_lens() {
    let exif = tiff(&[(0xA431, 2, text("12345 ")), (0xA435, 2, text("999"))]);
    let metadata = read("a.jpg", jpeg_with(&[exif_segment(&exif)]));
    assert_eq!(metadata.serial_number(), Some("12345"));
    assert_eq!(read("b.jpg", jpeg_with(&[])).serial_number(), None);
}

#[test]
fn capture_time_has_its_fraction_if_the_file_says_it() {
    let nanos = |date_tag: u16, fraction_tag: u16, fraction: &str| {
        let inner_at = 8 + 2 + 12 + 4;
        // A directory of its own, moved to where the first one ends.
        let mut inner = tiff(&[
            (date_tag, 2, text("2024:02:03 04:05:06")),
            (fraction_tag, 2, text(fraction)),
        ]);
        inner.drain(..8);
        for entry in inner[2..26].as_chunks_mut::<12>().0 {
            let len = u32::from_le_bytes(entry[4..8].try_into().unwrap());
            if len > 4 {
                let at = u32::from_le_bytes(entry[8..].try_into().unwrap());
                entry[8..].copy_from_slice(&(at - 8 + inner_at).to_le_bytes());
            }
        }
        let mut exif = tiff(&[(0x8769, 4, inner_at.to_le_bytes().to_vec())]);
        exif.extend(inner);
        let metadata = read("a.jpg", jpeg_with(&[exif_segment(&exif)]));
        assert_eq!(metadata.captured, Some(1_706_933_106));
        metadata.captured_nanos
    };
    let (date, fraction) = (0x9003, 0x9291);
    for (text, expected) in [
        ("38", Some(380_000_000)),
        ("03", Some(30_000_000)),
        ("7", Some(700_000_000)),
        ("00", Some(0)),
        ("123456 ", Some(123_456_000)),
        ("1234567899", Some(123_456_789)),
        ("", None),
        ("  ", None),
        ("-1", None),
        ("3x", None),
    ] {
        assert_eq!(nanos(date, fraction, text), expected, "{text:?}");
    }
    // Each date has a fraction of its own.
    let (digitized, its_fraction) = (0x9004, 0x9292);
    assert_eq!(nanos(digitized, its_fraction, "5"), Some(500_000_000));
    assert_eq!(nanos(digitized, fraction, "5"), None);
    assert_eq!(nanos(date, its_fraction, "5"), None);
}
