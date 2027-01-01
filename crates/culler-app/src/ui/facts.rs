//! What is known about a photo, as text for people.

use std::time::SystemTime;

use chrono::{DateTime, Local};
use culler_core::{Correction, Photo};
use culler_develop::{LENS_CORRECTIONS, Params, SHARPENING, not_shown, only_aligns_colors};
use culler_image::Metadata;
use culler_xmp::Develop;

use crate::zoom::Framing;

/// A name and a value. Values that are not known have no row.
pub type Row = (&'static str, String);

const TIME: &str = "%-d %b %Y, %H:%M:%S";

/// Tags that `about_photo` or the camera display say in a better way.
const SAID: [&str; 14] = [
    "Make",
    "Model",
    "LensModel",
    "FocalLength",
    "FNumber",
    "ExposureTime",
    "ISOSpeedRatings",
    "ExposureBiasValue",
    "Flash",
    "WhiteBalanceMode",
    "DateTimeOriginal",
    "ExifImageWidth",
    "ExifImageHeight",
    "Orientation",
];

pub fn about_file(photo: &Photo, framing: Option<&Framing>) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(folder) = photo.primary.parent() {
        rows.push(("Folder", folder.display().to_string()));
    }
    if !photo.paired.is_empty() {
        let names: Vec<_> = photo.paired.iter().map(|p| crate::tree::name(p)).collect();
        rows.push(("Together with", names.join(", ")));
    }
    let size = match photo.paired_size {
        0 => bytes(photo.size),
        paired => format!(
            "{} (RAW\u{a0}{})",
            bytes(photo.size + paired),
            bytes(photo.size)
        ),
    };
    rows.push(("Size", size));
    if let Some(framing) = framing {
        let (shown, stored) = (framing.shown_size(), framing.stored);
        rows.push(("Dimensions", dimensions(shown)));
        let is_whole = [stored, (stored.1, stored.0)].contains(&shown);
        if !is_whole {
            rows.push(("Before crop", dimensions(stored)));
        }
    }
    rows.extend(photo.created.map(|time| ("Created", local_time(time))));
    rows.push(("Modified", local_time(photo.modified)));
    rows
}

/// A capture time, which has no time zone.
pub fn taken(seconds: i64) -> String {
    let time = DateTime::from_timestamp(seconds, 0);
    time.map_or_else(String::new, |time| time.format(TIME).to_string())
}

/// All but the camera, the lens and the exposure, which are on the camera
/// display. The camera's clock may have a correction.
pub fn about_photo(metadata: &Metadata, correction: Correction) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut add = |name, value: Option<String>| {
        let value = value.filter(|value| !value.trim().is_empty());
        rows.extend(value.map(|value| (name, value)));
    };
    // The camera's own clock, whatever time zone that was in.
    let own = metadata.captured;
    match correction {
        Correction::NONE => add("Taken", own.map(taken)),
        _ => {
            let right = own.map(|own| taken(correction.apply(own)));
            add("Taken", right.map(|it| format!("{it} (corrected)")));
            add("Camera's clock", own.map(taken));
            add("Correction", own.map(|_| correction.to_string()));
        }
    }
    add("Exposure comp.", metadata.exposure_bias.map(exposure));
    let flash = |fired| if fired { "Fired" } else { "Did not fire" };
    add("Flash", metadata.flash.map(|fired| flash(fired).to_owned()));
    add("White balance", metadata.white_balance.clone());
    add("GPS", metadata.gps.map(position));
    rows
}

/// All EXIF tags that have no row of their own, except serial numbers: they
/// tell whose camera it is, and the details may be seen or copied by others.
pub fn other_tags(metadata: &Metadata) -> Vec<&(String, String)> {
    let is_serial = |name: &str| name.to_ascii_lowercase().contains("serialnumber");
    let tags = metadata.tags.iter();
    tags.filter(|(name, _)| !SAID.contains(&name.as_str()) && !is_serial(name))
        .collect()
}

/// The edits that the picture shows, and the names of those that it does not. One
/// that `is_developed` from the RAW is sharpened too, and has no colored edges.
pub fn edits(develop: &Develop, is_developed: bool) -> (Vec<Row>, Vec<&'static str>) {
    let params = Params::from_develop(develop);
    let mut rows = Vec::new();
    let mut add = |name, value: f32, digits: usize| {
        if value != 0.0 {
            rows.push((name, format!("{value:+.digits$}")));
        }
    };
    add("Exposure", params.exposure, 2);
    add("Contrast", params.contrast, 0);
    add("Highlights", params.highlights, 0);
    add("Shadows", params.shadows, 0);
    add("Whites", params.whites, 0);
    add("Blacks", params.blacks, 0);
    add("Vibrance", params.vibrance, 0);
    add("Saturation", params.saturation, 0);
    if let Some(kelvin) = params.temperature {
        rows.push(("Temperature", format!("{kelvin:.0} K")));
    }
    if let Some(tint) = params.tint {
        rows.push(("Tint", format!("{tint:+.0}")));
    }
    let neutral = Params::from_develop(&Develop::default());
    let has_curve = params.parametric != neutral.parametric
        || params.curve != neutral.curve
        || params.channel_curves != neutral.channel_curves;
    if has_curve {
        rows.push(("Tone curve", "Changed".into()));
    }
    if params.hsl != neutral.hsl {
        rows.push(("Color mix", "Changed".into()));
    }
    if let Some(crop) = develop.crop {
        let text = match crop.angle {
            0.0 => "Yes".to_owned(),
            angle => format!("Yes, turned by {angle:.1}°"),
        };
        rows.push(("Crop", text));
    }
    let mut hidden = not_shown(develop);
    let is_shown = |name| match name {
        SHARPENING => true,
        LENS_CORRECTIONS => only_aligns_colors(develop),
        _ => false,
    };
    hidden.retain(|&name| !(is_developed && is_shown(name)));
    (rows, hidden)
}

fn exposure(value: f32) -> String {
    match (value * 10.0).round() / 10.0 {
        0.0 => "0 EV".into(),
        value => format!("{value:+} EV"),
    }
}

fn position((latitude, longitude): (f64, f64)) -> String {
    let north = if latitude < 0.0 { "S" } else { "N" };
    let east = if longitude < 0.0 { "W" } else { "E" };
    let (latitude, longitude) = (latitude.abs(), longitude.abs());
    format!("{latitude:.5}° {north}, {longitude:.5}° {east}")
}

/// As Finder counts them.
pub fn bytes(count: u64) -> String {
    let count = count as f64;
    match count {
        0.0..1e3 => format!("{count} bytes"),
        1e3..1e6 => format!("{:.0} KB", count / 1e3),
        1e6..1e9 => format!("{:.1} MB", count / 1e6),
        _ => format!("{:.2} GB", count / 1e9),
    }
}

fn dimensions((width, height): (u32, u32)) -> String {
    let millions = f64::from(width) * f64::from(height) / 1e6;
    match millions {
        0.1.. => format!("{width} × {height} ({millions:.1}\u{a0}MP)"),
        _ => format!("{width} × {height}"),
    }
}

fn local_time(time: SystemTime) -> String {
    DateTime::<Local>::from(time).format(TIME).to_string()
}

#[cfg(test)]
mod tests {
    use culler_xmp::Crop;

    use super::*;

    #[test]
    fn numbers_are_short() {
        assert_eq!(exposure(-0.333), "-0.3 EV");
        assert_eq!(exposure(1.0), "+1 EV");
        assert_eq!(exposure(0.0), "0 EV");
        assert_eq!(exposure(-0.01), "0 EV");
        assert_eq!(bytes(999), "999 bytes");
        assert_eq!(bytes(29_747_882), "29.7 MB");
        assert_eq!(dimensions((8192, 5464)), "8192 × 5464 (44.8\u{a0}MP)");
        assert_eq!(dimensions((60, 40)), "60 × 40");
        assert_eq!(position((-33.5, 151.25)), "33.50000° S, 151.25000° E");
    }

    #[test]
    fn a_file_has_its_dates_and_the_size_of_all_its_files() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.cr3"), vec![0; 3_000_000]).unwrap();
        let photo = || culler_core::scan(folder.path(), false).unwrap().remove(0);
        let value = |photo: &Photo, name| {
            let rows = about_file(photo, None);
            let row = rows.into_iter().find(|(other, _)| *other == name);
            row.map(|(_, value)| value)
        };
        assert_eq!(value(&photo(), "Size").unwrap(), "3.0 MB");
        std::fs::write(folder.path().join("a.jpg"), vec![0; 1_500_000]).unwrap();
        let mut photo = photo();
        assert_eq!(value(&photo, "Size").unwrap(), "4.5 MB (RAW\u{a0}3.0 MB)");
        let created = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        photo.created = Some(created);
        assert_eq!(value(&photo, "Created"), Some(local_time(created)));
        photo.created = None;
        assert_eq!(value(&photo, "Created"), None);
    }

    #[test]
    fn what_is_not_known_has_no_row() {
        assert_eq!(about_photo(&Metadata::default(), Correction::NONE), []);
        let metadata = Metadata {
            captured: Some(1_767_225_600),
            camera: "Canon EOS R5".into(),
            aperture: Some(2.8),
            iso: Some(12800.0),
            flash: Some(false),
            ..Metadata::default()
        };
        let rows = about_photo(&metadata, Correction::NONE);
        // The camera display has the others.
        let expected = [("Taken", "1 Jan 2026, 00:00:00"), ("Flash", "Did not fire")];
        assert_eq!(rows, expected.map(|(name, value)| (name, value.to_owned())));
    }

    #[test]
    fn a_corrected_time_is_marked_and_beside_the_time_of_the_camera() {
        let mut metadata = Metadata {
            captured: Some(1_767_225_590),
            ..Metadata::default()
        };
        // The camera was 80 seconds behind.
        let correction = Correction::from_seconds(80).unwrap();
        let expected = [
            ("Taken", "1 Jan 2026, 00:01:10 (corrected)"),
            ("Camera's clock", "31 Dec 2025, 23:59:50"),
            ("Correction", "+1 min 20 s"),
        ];
        let rows = about_photo(&metadata, correction);
        assert_eq!(rows, expected.map(|(name, value)| (name, value.to_owned())));
        metadata.captured = None;
        assert_eq!(about_photo(&metadata, correction), []);
    }

    #[test]
    fn serial_numbers_are_never_listed() {
        let tags = [
            ("CameraSerialNumber", "000111222333"),
            ("LensSerialNumber", "0000444555"),
            ("BODYSERIALNUMBER", "000666777"),
            ("lensserialnumber", "000888999"),
            ("Software", "Firmware 1.0"),
        ];
        let metadata = Metadata {
            tags: tags.map(|(name, value)| (name.into(), value.into())).into(),
            ..Metadata::default()
        };
        let listed = other_tags(&metadata);
        assert_eq!(
            listed,
            [&("Software".to_owned(), "Firmware 1.0".to_owned())]
        );
        assert_eq!(about_photo(&metadata, Correction::NONE), []);
    }

    #[test]
    fn edits_are_listed_with_those_not_shown() {
        let mut develop = Develop {
            crop: Some(Crop {
                left: 0.1,
                top: 0.1,
                right: 0.9,
                bottom: 0.9,
                angle: -1.25,
            }),
            has_masks: true,
            ..Develop::default()
        };
        for (name, value) in [
            ("ProcessVersion", "15.4"),
            ("Exposure2012", "+0.60"),
            ("Shadows2012", "-20"),
            ("Sharpness", "60"),
        ] {
            develop.fields.insert(name.into(), value.into());
        }
        let (rows, hidden) = edits(&develop, false);
        let expected = [
            ("Exposure", "+0.60"),
            ("Shadows", "-20"),
            ("Crop", "Yes, turned by -1.2°"),
        ];
        assert_eq!(rows, expected.map(|(name, value)| (name, value.to_owned())));
        assert_eq!(hidden, ["Masks", "Sharpening"]);
        // Only what is developed from the RAW is sharpened.
        assert_eq!(edits(&develop, true), (rows, vec!["Masks"]));
    }

    #[test]
    fn lens_corrections_are_not_shown_unless_it_is_only_that_of_colored_edges() {
        let hidden = |settings: &[(&str, &str)], is_developed| {
            let fields = settings.iter();
            let fields = fields.map(|(name, value)| (name.to_string(), value.to_string()));
            let develop = Develop {
                fields: fields.collect(),
                ..Develop::default()
            };
            edits(&develop, is_developed).1
        };
        let edges = ("AutoLateralCA", "1");
        assert_eq!(hidden(&[edges], false), ["Lens corrections"]);
        assert!(hidden(&[edges], true).is_empty());
        for (name, value) in [("DefringePurpleAmount", "3"), ("VignetteAmount", "20")] {
            let more = (name, value);
            assert_eq!(hidden(&[edges, more], true), ["Lens corrections"]);
            assert_eq!(hidden(&[more], true), ["Lens corrections"]);
        }
        // What is off in Lightroom is not missing.
        assert!(hidden(&[edges, ("VignetteAmount", "0")], true).is_empty());
    }
}
