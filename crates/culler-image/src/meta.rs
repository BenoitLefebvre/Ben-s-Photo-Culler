//! What a photo says about itself: EXIF, camera details and embedded XMP.
//! Runs in the helper process.

use crate::block::{self, Part};
use crate::decode::{self, Kind, LARGE, raster_decoder, raster_error};
use crate::embedded::MAX_BLOCK;
use crate::{ColorMode, ImageError, Metadata, RawInfo, embedded, focus, iptc, tiff};
use image::{ImageDecoder, ImageFormat};
use nom_exif::{EntryValue, Exif, ExifTag, IfdIndex, IfdKind, MediaParser, MediaSource};
use std::fs::File;
use std::io::BufReader;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// Longer values are data for programs, not text for people.
const MAX_TAG_LEN: usize = 300;

/// What cameras write as the ISO value when it does not fit into the 16 bits of
/// its tag. The real one is elsewhere then.
const ISO_TOO_HIGH: f32 = 65535.0;

/// Gives whatever can be read, which for damaged photos may be only a part.
/// Fails if that is nothing at all.
pub(crate) fn metadata(path: &Path) -> Result<Metadata, ImageError> {
    let (mut kind, mut problem) = match decode::identify(path) {
        Ok(kind) => (Some(kind), None),
        // Files that cannot be opened. The others may still have EXIF.
        Err(ImageError::Io(err)) if err.raw_os_error().is_some() => return Err(err.into()),
        Err(err) => (None, Some(err)),
    };
    let exif = read_exif(path, kind.as_ref());
    let mut metadata = exif.as_ref().map(from_exif).unwrap_or_default();
    let mut color_mode = None;
    let mut iptc_block = None;
    let raw_color = |is_monochrome| {
        Some(if is_monochrome {
            ColorMode::Grayscale
        } else {
            ColorMode::Rgb
        })
    };
    let (size, xmp) = match &mut kind {
        None => (None, None),
        Some(Kind::Jpeg) => {
            let reader = BufReader::new(File::open(path)?);
            let header = decode::describe_jpeg(reader);
            color_mode = header.color_mode;
            let resources = header.resources.as_deref();
            iptc_block = resources.and_then(iptc::in_resources).map(<[u8]>::to_vec);
            let size = header.size.map_err(|err| problem = Some(err)).ok();
            (size, header.xmp)
        }
        Some(Kind::Heif(file)) => {
            color_mode = raw_color(file.is_grayscale());
            let (width, height) = file.size();
            // The size is that of the upright image.
            let is_turned = exif.as_ref().is_some_and(|e| orientation(e) >= 5);
            let size = if is_turned {
                (height, width)
            } else {
                (width, height)
            };
            (Some(size), file.xmp())
        }
        Some(Kind::Psd(psd)) => {
            color_mode = Some(psd.color_mode());
            iptc_block = psd.iptc.take();
            (Some((psd.width, psd.height)), psd.xmp.take())
        }
        Some(Kind::Raster(format)) => {
            let file = File::open(path)?;
            let tiff = match format {
                ImageFormat::Tiff => tiff::scan(&file).unwrap_or_default(),
                _ => tiff::Contents::default(),
            };
            color_mode = Some(decode::raster_color_mode(*format, &file, &tiff));
            iptc_block = tiff_iptc(path, &tiff);
            match raster_decoder(path, *format, LARGE) {
                Ok((decoder, embedded)) => (Some(decoder.dimensions()), embedded.xmp),
                Err(err) => {
                    problem = Some(raster_error(err));
                    (None, None)
                }
            }
        }
        Some(Kind::Raw(raw, contents)) => {
            iptc_block = tiff_iptc(path, contents);
            add_raw_info(&mut metadata, raw.info());
            color_mode = raw_color(raw.info().is_monochrome);
            let frame = raw.info().frame;
            (Some((frame.width, frame.height)), raw.xmp().ok().flatten())
        }
        Some(Kind::RejectedRaw(err, contents)) => {
            let err = std::mem::replace(err, ImageError::NoPreview);
            problem = Some(err);
            color_mode = raw_color(contents.is_monochrome);
            iptc_block = tiff_iptc(path, contents);
            (decode::rejected_raw_size(path, contents), None)
        }
    };
    metadata.dimensions = size
        .or_else(|| exif.as_ref().and_then(exif_size))
        .unwrap_or_default();
    metadata.orientation = match &kind {
        Some(Kind::Raw(raw, _)) => raw.info().orientation,
        _ => exif.as_ref().map_or(1, orientation),
    };
    metadata.embedded_xmp = xmp
        .map(trim_xmp)
        .filter(|x| !x.is_empty() && x.len() <= MAX_BLOCK);
    let is_raw = matches!(kind, Some(Kind::Raw(..) | Kind::RejectedRaw(..)));
    metadata.focus = focus::areas(
        path,
        kind.as_ref(),
        &metadata.camera,
        metadata.dimensions,
        is_raw,
    );
    metadata.color_mode = color_mode;
    // Others are left to the app, which reads every packet anyway.
    const MAX_PARSED: usize = 4 << 20;
    let xmp = metadata.embedded_xmp.as_ref();
    let xmp = xmp
        .filter(|xmp| xmp.len() <= MAX_PARSED)
        .and_then(|xmp| culler_xmp::parse(xmp).ok())
        .unwrap_or_default();
    metadata.keywords = xmp.keywords;
    if metadata.keywords.is_empty() {
        metadata.keywords = iptc_block
            .as_deref()
            .map(iptc::keywords)
            .unwrap_or_default();
    }
    let has_tag = |exif: &Exif| exif.get(ExifTag::Copyright).is_some();
    if metadata.copyright.is_none() && exif.as_ref().is_some_and(has_tag) {
        metadata.copyright = editors_copyright(path, kind.as_ref());
    }
    metadata.copyright = xmp.copyright.or(metadata.copyright);
    match problem {
        Some(err) if exif.is_none() && size.is_none() && metadata.embedded_xmp.is_none() => {
            Err(err)
        }
        _ => Ok(metadata),
    }
}

/// The IPTC block of a file built like TIFF.
fn tiff_iptc(path: &Path, contents: &tiff::Contents) -> Option<Vec<u8>> {
    let (at, len) = contents.iptc?;
    embedded::read_block(&File::open(path).ok()?, at, len)
}

/// The copyright notice of the editor, which comes after a zero and a blank
/// one of the photographer. The EXIF library stops at the zero.
fn editors_copyright(path: &Path, kind: Option<&Kind>) -> Option<String> {
    let block = block::find(path, kind, Part::Main)?;
    let entry = block.find(block.directory, ExifTag::Copyright.code().into())?;
    let value = block.value(&entry)?;
    let editor = value.split(|&b| b == 0).nth(1)?;
    culler_xmp::copyright_notice(&iptc::text(editor))
}

/// The size of the photo according to its EXIF.
fn exif_size(exif: &Exif) -> Option<(u32, u32)> {
    let get = |tag| {
        let value = exif.get(tag)?.try_as_integer()?;
        u32::try_from(value).ok().filter(|&v| v > 0)
    };
    let pair = |width, height| Some((get(width)?, get(height)?));
    pair(ExifTag::ExifImageWidth, ExifTag::ExifImageHeight)
        .or_else(|| pair(ExifTag::ImageWidth, ExifTag::ImageHeight))
}

/// Cameras pad the packet with zeros.
fn trim_xmp(mut xmp: Vec<u8>) -> Vec<u8> {
    let end = xmp.iter().rposition(|&b| b != 0).map_or(0, |at| at + 1);
    xmp.truncate(end);
    xmp
}

/// The EXIF in a file, if it has any that can be read. `kind` is what the file
/// is, if known.
pub(crate) fn read_exif(path: &Path, kind: Option<&Kind>) -> Option<Exif> {
    /// The parser wants more bytes at once than the smallest files have,
    /// unless it gets the whole file.
    const SMALL_FILE: u64 = 1 << 20;

    let mut parser = MediaParser::new();
    let read = || std::fs::read(path).ok();
    let bytes = match kind {
        Some(Kind::Psd(psd)) => Some(psd.exif.clone()?),
        Some(Kind::Heif(file)) => Some(file.exif()?),
        _ if std::fs::metadata(path).ok()?.len() < SMALL_FILE => Some(read()?),
        _ => {
            let file = File::open(path).ok()?;
            let mut start = [0; 4];
            file.read_exact_at(&mut start, 0).ok()?;
            let is_tiff = matches!(&start, b"II*\0" | b"MM\0*");
            is_tiff.then(|| tiff::exif_only(&file)).flatten()
        }
    };
    let iter = match bytes {
        Some(bytes) => parser.parse_exif(MediaSource::from_memory(bytes).ok()?),
        None => parser.parse_exif(MediaSource::open(path).ok()?),
    };
    let exif: Exif = iter.ok()?.into();
    let has_entries = exif.entries().next().is_some();
    has_entries.then_some(exif)
}

/// EXIF orientation, 1 to 8. 1 if missing or nonsense.
pub(crate) fn orientation(exif: &Exif) -> u8 {
    exif.get(ExifTag::Orientation)
        .and_then(|v| v.try_as_integer())
        .and_then(|v| u8::try_from(v).ok())
        .filter(|v| (1..=8).contains(v))
        .unwrap_or(1)
}

/// How cameras mark Adobe RGB files, which often have no color profile.
pub(crate) fn is_adobe_rgb(exif: &Exif) -> bool {
    exif.get_by_code_in(IfdIndex::MAIN, IfdKind::Interop, 1)
        .and_then(|v| v.as_str())
        .is_some_and(|v| v.starts_with("R03"))
}

fn from_exif(exif: &Exif) -> Metadata {
    let number = |tag| exif.get(tag).and_then(|v| v.try_as_float());
    let float = |tag| number(tag).map(|v| v as f32);
    let positive = |tag| float(tag).filter(|&v| v > 0.0);
    let text = |tag| {
        exif.get(tag)
            .and_then(|v| v.as_str())
            .map(clean)
            .unwrap_or_default()
    };
    // The time zone is left out on purpose, see `Metadata::captured`.
    let dates = [
        (ExifTag::DateTimeOriginal, ExifTag::SubSecTimeOriginal),
        (ExifTag::CreateDate, ExifTag::SubSecTimeDigitized),
    ];
    let captured = dates
        .into_iter()
        .find_map(|(date, fraction)| Some((exif.get(date)?.as_datetime()?, fraction)))
        .map(|(time, fraction)| (time.into_naive().and_utc().timestamp(), fraction));
    let captured_nanos = captured.and_then(|(_, fraction)| nanos(&text(fraction)));
    let gps = exif
        .gps_info()
        .and_then(|gps| Some((gps.latitude_decimal()?, gps.longitude_decimal()?)));
    let white_balance = match number(ExifTag::WhiteBalanceMode) {
        Some(0.0) => Some("Auto".to_owned()),
        Some(1.0) => Some("Manual".to_owned()),
        _ => None,
    };
    let mut tags: Vec<_> = exif
        .entries()
        .filter(|entry| entry.ifd() == IfdIndex::MAIN)
        .filter_map(|entry| {
            let name = entry.tag().tag()?.to_string();
            let value = clean(&value_text(entry.value()));
            (!value.is_empty() && value.len() <= MAX_TAG_LEN).then_some((name, value))
        })
        .collect();
    tags.sort();
    Metadata {
        captured: captured.map(|(seconds, _)| seconds),
        captured_nanos,
        camera: camera_name(&text(ExifTag::Make), &text(ExifTag::Model)),
        lens: text(ExifTag::LensModel),
        iso: iso(exif),
        shutter: positive(ExifTag::ExposureTime),
        aperture: positive(ExifTag::FNumber),
        focal: positive(ExifTag::FocalLength),
        exposure_bias: float(ExifTag::ExposureBiasValue),
        // The lowest bit says whether it fired.
        flash: number(ExifTag::Flash).map(|v| v as u32 & 1 == 1),
        white_balance,
        gps,
        dimensions: (0, 0),
        orientation: 1,
        tags,
        embedded_xmp: None,
        color_mode: None,
        keywords: Vec::new(),
        focus: Vec::new(),
        copyright: culler_xmp::copyright_notice(&text(ExifTag::Copyright)),
    }
}

fn iso(exif: &Exif) -> Option<f32> {
    /// Recommended exposure index, ISO speed, standard output sensitivity.
    const OTHERS: [u16; 3] = [0x8832, 0x8833, 0x8831];

    let float = |v: &EntryValue| v.try_as_float().map(|v| v as f32);
    let iso = exif
        .get(ExifTag::ISOSpeedRatings)
        .and_then(float)
        .filter(|&v| v > 0.0)?;
    if iso != ISO_TOO_HIGH {
        return Some(iso);
    }
    OTHERS
        .into_iter()
        .filter_map(|code| float(exif.get_by_code_in(IfdIndex::MAIN, IfdKind::Exif, code)?))
        .find(|&v| v > ISO_TOO_HIGH)
}

/// The digits after the decimal point of a second, as billionths.
fn nanos(digits: &str) -> Option<u32> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    format!("{:0<9.9}", digits).parse().ok()
}

/// A tag's value for people to read.
fn value_text(value: &EntryValue) -> String {
    fn join<T>(values: &[T], text: impl Fn(&T) -> String) -> String {
        values.iter().map(text).collect::<Vec<_>>().join(", ")
    }
    fn fraction(top: f64, bottom: f64) -> String {
        if bottom == 0.0 {
            "unknown".to_owned()
        } else if top == 1.0 && bottom > 1.0 {
            format!("1/{bottom}") // exposure times
        } else {
            let rounded = (top / bottom * 10_000.0).round() / 10_000.0;
            rounded.to_string()
        }
    }
    let unsigned = |v: &nom_exif::URational| fraction(v.numerator().into(), v.denominator().into());
    let signed = |v: &nom_exif::IRational| fraction(v.numerator().into(), v.denominator().into());
    match value {
        EntryValue::URational(v) => unsigned(v),
        EntryValue::IRational(v) => signed(v),
        EntryValue::URationalArray(v) => join(v, unsigned),
        EntryValue::IRationalArray(v) => join(v, signed),
        EntryValue::U8Array(v) => join(v, u8::to_string),
        EntryValue::U16Array(v) => join(v, u16::to_string),
        EntryValue::U32Array(v) => join(v, u32::to_string),
        EntryValue::Undefined(_) => value.to_string().trim_matches('"').to_owned(),
        _ => value.to_string(),
    }
}

/// Fills gaps with what LibRaw found, which covers formats whose EXIF could
/// not be read.
fn add_raw_info(metadata: &mut Metadata, info: &RawInfo) {
    let positive = |v: f32| (v > 0.0).then_some(v);
    metadata.captured = metadata
        .captured
        .or((info.captured_unix != 0).then_some(info.captured_unix));
    // LibRaw spells makers the usual way: Fujifilm, not FUJIFILM.
    metadata.camera = camera_name(&info.make, &info.model);
    if metadata.lens.is_empty() {
        metadata.lens.clone_from(&info.lens);
    }
    let is_too_high = |(name, value): &(String, String)| {
        name == "ISOSpeedRatings" && value.parse() == Ok(ISO_TOO_HIGH)
    };
    let least = match metadata.tags.iter().any(is_too_high) {
        true => ISO_TOO_HIGH,
        false => 0.0,
    };
    let raw_iso = Some(info.iso).filter(|&v| v > least && v != ISO_TOO_HIGH);
    metadata.iso = metadata.iso.or(raw_iso);
    metadata.shutter = metadata.shutter.or(positive(info.shutter));
    metadata.aperture = metadata.aperture.or(positive(info.aperture));
    metadata.focal = metadata.focal.or(positive(info.focal));
}

fn clean(text: &str) -> String {
    text.trim_matches(|c: char| c == '\0' || c.is_whitespace())
        .to_owned()
}

/// Maker and model, without repeating a maker that the model starts with.
fn camera_name(make: &str, model: &str) -> String {
    let maker = make.split_whitespace().next().unwrap_or_default();
    let is_repeated = model
        .get(..maker.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(maker));
    if is_repeated {
        model.to_owned()
    } else {
        clean(&format!("{make} {model}"))
    }
}

#[cfg(test)]
mod tests {
    use super::{add_raw_info, camera_name, from_exif, value_text};
    use crate::{Metadata, RawInfo};
    use nom_exif::{EntryValue, Exif, IRational, MediaParser, MediaSource, URational};

    /// The metadata of EXIF with an ISO value of 16 bits, and with others.
    fn with_iso(iso: u16, further: &[(u16, u32)]) -> Metadata {
        let mut bytes = b"II*\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
        bytes.extend((1 + further.len() as u16).to_le_bytes());
        bytes.extend(b"\x27\x88\x03\0\x01\0\0\0");
        bytes.extend(u32::from(iso).to_le_bytes());
        for (tag, value) in further {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(b"\x04\0\x01\0\0\0");
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0; 4]);
        let source = MediaSource::from_memory(bytes).unwrap();
        let exif: Exif = MediaParser::new().parse_exif(source).unwrap().into();
        from_exif(&exif)
    }

    #[test]
    fn a_high_iso_value_comes_from_the_tags_that_have_room_for_it() {
        assert_eq!(with_iso(400, &[]).iso, Some(400.0));
        assert_eq!(with_iso(400, &[(0x8832, 102_400)]).iso, Some(400.0));
        assert_eq!(with_iso(65534, &[]).iso, Some(65534.0));
        for tag in [0x8831, 0x8832, 0x8833] {
            let metadata = with_iso(65535, &[(tag, 102_400)]);
            assert_eq!(metadata.iso, Some(102_400.0), "{tag:x}");
        }
        // The recommended one is what the camera was set to.
        let both = [(0x8831, 80_000), (0x8832, 102_400), (0x8833, 90_000)];
        assert_eq!(with_iso(65535, &both).iso, Some(102_400.0));
        assert_eq!(with_iso(65535, &[]).iso, None);
        assert_eq!(with_iso(65535, &[(0x8832, 65535)]).iso, None);
        assert_eq!(with_iso(65535, &[(0x8832, 0)]).iso, None);
    }

    #[test]
    fn a_high_iso_value_can_come_from_the_raw_file() {
        let filled = |mut metadata: Metadata, iso: f32| {
            let info = RawInfo {
                iso,
                ..RawInfo::default()
            };
            add_raw_info(&mut metadata, &info);
            metadata.iso
        };
        let unknown = || with_iso(65535, &[]);
        assert_eq!(filled(unknown(), 204_800.0), Some(204_800.0));
        assert_eq!(filled(unknown(), 65535.0), None);
        assert_eq!(filled(unknown(), 100.0), None);
        assert_eq!(filled(Metadata::default(), 65535.0), None);
        assert_eq!(filled(Metadata::default(), 100.0), Some(100.0));
        let known = with_iso(65535, &[(0x8832, 102_400)]);
        assert_eq!(filled(known, 65535.0), Some(102_400.0));
    }

    #[test]
    fn tag_values_are_readable() {
        let text = |v| value_text(&v);
        assert_eq!(
            text(EntryValue::URational(URational::new(1, 1000))),
            "1/1000"
        );
        assert_eq!(text(EntryValue::URational(URational::new(28, 10))), "2.8");
        assert_eq!(
            text(EntryValue::IRational(IRational::new(-1, 3))),
            "-0.3333"
        );
        assert_eq!(text(EntryValue::URational(URational::new(0, 0))), "unknown");
        assert_eq!(text(EntryValue::U16Array(vec![8, 8, 8])), "8, 8, 8");
        assert_eq!(text(EntryValue::Undefined(b"0231".to_vec())), "0231");
    }

    #[test]
    fn camera_names_do_not_repeat_the_maker() {
        assert_eq!(camera_name("Canon", "Canon EOS R5"), "Canon EOS R5");
        assert_eq!(camera_name("NIKON CORPORATION", "NIKON Z 9"), "NIKON Z 9");
        assert_eq!(camera_name("Fujifilm", "GFX100S II"), "Fujifilm GFX100S II");
        assert_eq!(camera_name("", "X"), "X");
        assert_eq!(camera_name("Leica", ""), "Leica");
        assert_eq!(camera_name("", ""), "");
    }
}
