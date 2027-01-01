//! What the values of the filter are called.

use chrono::DateTime;
use culler_core::{ColorMode, Filter, Section, Sharpness, Value};

use crate::theme;

/// What `value` is called.
pub fn name(section: Section, value: &Value) -> String {
    let text = match value {
        Value::Label(label) => theme::label_name(label),
        Value::Stars(1) => "1 star",
        Value::Stars(stars) => return format!("{stars} stars"),
        Value::Rejected => "Rejected",
        Value::AllRaw => "All RAW photos",
        Value::Type(kind) => kind,
        Value::Edited => "Edited",
        Value::NotEdited => "Not edited",
        Value::Sharpness(sharpness) => match sharpness {
            Sharpness::Sharp => "Sharp",
            Sharpness::Blurred => "Blurred",
            Sharpness::NotSure => "Not sure",
        },
        Value::Day(day) => return date(*day),
        Value::Landscape => "Landscape",
        Value::Portrait => "Portrait",
        Value::Square => "Square",
        Value::Ratio(long, short) => return format!("{long}:{short}"),
        Value::OtherRatio => "Other",
        Value::Color(mode) => match mode {
            ColorMode::Rgb => "RGB",
            ColorMode::Grayscale => "Grayscale",
            ColorMode::Cmyk => "CMYK",
            ColorMode::Lab => "Lab",
            ColorMode::Indexed => "Indexed",
            ColorMode::Other => "Other",
        },
        // A copyright notice can have several lines.
        Value::Name(name) => return name.text().split_whitespace().collect::<Vec<_>>().join(" "),
        Value::Iso(iso) => return iso.to_string(),
        Value::Aperture(aperture) => return aperture.to_string(),
        Value::Shutter(shutter) => return shutter.to_string(),
        Value::FocalRange(0, to) => return format!("Under {} mm", to + 1),
        Value::FocalRange(from, u32::MAX) => return format!("{from} mm and longer"),
        Value::FocalRange(from, to) => return format!("{from} to {to} mm"),
        Value::Focal(length) => return format!("{length} mm"),
        Value::Unknown => "Unknown",
        Value::Missing => match section {
            Section::Labels => "No label",
            Section::Ratings => "No rating",
            Section::Keywords => "No keywords",
            Section::Copyright => "No copyright",
            Section::DateCreated | Section::DateModified => "No date",
            _ => "Unknown",
        },
    };
    text.to_owned()
}

fn date(day: i64) -> String {
    let start = day.checked_mul(24 * 60 * 60);
    let start = start.and_then(|seconds| DateTime::from_timestamp(seconds, 0));
    start.map_or_else(
        || "Unknown".into(),
        |day| day.format("%Y-%m-%d").to_string(),
    )
}

/// Everything that is checked, such as `5 stars, 3 stars  ·  Red`.
pub fn summary(filter: &Filter) -> String {
    let parts = Section::ALL.into_iter().filter_map(|section| {
        let checked = filter.checked(section);
        let names: Vec<_> = checked.iter().map(|value| name(section, value)).collect();
        let names = (!names.is_empty()).then(|| names.join(", "))?;
        // Where the values do not say what they are about.
        let has_missing = checked.contains(&&Value::Missing);
        let others = [&Value::OtherRatio, &Value::Color(ColorMode::Other)];
        let has_other = others.iter().any(|other| checked.contains(other));
        let is_unclear = match section {
            // "No keywords" by itself is clear.
            Section::Keywords | Section::Copyright => !(has_missing && checked.len() == 1),
            Section::Iso | Section::DateCreated | Section::DateModified => true,
            Section::Labels | Section::Ratings => false,
            Section::Sharpness => checked.contains(&&Value::Sharpness(Sharpness::NotSure)),
            _ => has_missing || has_other,
        };
        let title = match section == Section::Keywords && filter.all_keywords && checked.len() > 1 {
            true => "All keywords",
            false => section.title(),
        };
        Some(match is_unclear {
            true => format!("{title}: {names}"),
            false => names,
        })
    });
    parts.collect::<Vec<_>>().join("  ·  ")
}

#[cfg(test)]
mod tests {
    use culler_core::{Aperture, Focal, Name, Shutter};
    use culler_image::Metadata;
    use eframe::egui::{CentralPanel, Context, RawInput, Shape};

    use super::super::super::display;
    use super::*;

    /// What the camera display draws.
    fn drawn(context: &Context, metadata: &Metadata) -> Vec<Shape> {
        let mut output = context.run_ui(RawInput::default(), |ui| {
            CentralPanel::default().show(ui, |ui| display::show(ui, Some(metadata), false));
        });
        output.textures_delta.clear();
        output.shapes.into_iter().map(|shape| shape.shape).collect()
    }

    /// Checks that values are one option if and only if they look the same.
    fn agree(values: &[f32], option: fn(f32) -> Option<String>, set: fn(f32) -> Metadata) {
        let context = Context::default();
        // The first frame has no fonts yet.
        drawn(&context, &Metadata::default());
        let seen: Vec<_> = values
            .iter()
            .map(|&value| (value, option(value), drawn(&context, &set(value))))
            .collect();
        for (a, a_option, a_shapes) in &seen {
            for (b, b_option, b_shapes) in &seen {
                let (one, same) = (a_option == b_option, a_shapes == b_shapes);
                assert_eq!(one, same, "{a} as {a_option:?}, {b} as {b_option:?}");
            }
        }
    }

    /// `values`, and what is just below and above.
    fn around(values: &[f32]) -> Vec<f32> {
        let near = |value: &f32| [value.next_down(), *value, value.next_up()];
        values.iter().flat_map(near).collect()
    }

    #[test]
    fn what_the_camera_display_writes_the_same_way_is_one_option() {
        // Nearly 0 would be F0 there and unknown here.
        let mut apertures = around(&[
            0.945, 0.95, 0.955, 1.0, 1.25, 1.35, 1.8, 2.0, 2.8, 2.828_427, 2.85, 9.0, 9.94, 9.95,
            10.0, 10.5, 11.0, 11.3, 11.5, 22.0, 999.0,
        ]);
        apertures.push(0.0);
        agree(
            &apertures,
            |value| Aperture::new(value).map(|aperture| aperture.to_string()),
            |value| Metadata {
                aperture: Some(value),
                ..Metadata::default()
            },
        );
        let speeds = [
            0.0,
            1.0 / 8000.0,
            1.0 / 200.5,
            1.0 / 200.0,
            1.0 / 199.8,
            0.2,
            0.25,
            0.26,
            0.3,
            0.35,
            0.8,
            1.0,
            1.05,
            2.5,
            9.95,
            10.0,
            10.45,
            10.5,
            30.0,
            30.2,
            125.0,
            9_999.5,
            10_800.0,
            3.6e6,
        ];
        agree(
            &around(&speeds),
            |value| Shutter::new(value).map(|shutter| shutter.to_string()),
            |value| Metadata {
                shutter: Some(value),
                ..Metadata::default()
            },
        );
        let lengths = [
            0.0, 0.05, 4.25, 23.44, 23.45, 23.5, 23.55, 24.0, 50.0, 99.94, 99.95, 100.0, 149.5,
            149.6, 1200.0, 99_999.0,
        ];
        agree(
            &around(&lengths),
            |value| Focal::new(value).map(|focal| focal.to_string()),
            |value| Metadata {
                focal: Some(value),
                ..Metadata::default()
            },
        );
    }

    #[test]
    fn the_summary_says_what_every_value_is_about() {
        let mut filter = Filter::default();
        for (section, value) in [
            (Section::Iso, Value::Iso(1600)),
            (Section::Iso, Value::Iso(400)),
            (Section::Ratings, Value::Stars(1)),
            (Section::Ratings, Value::Stars(5)),
            (Section::Labels, Value::Missing),
            (Section::Camera, Value::Name(Name::new("Canon EOS R5"))),
            (Section::Lens, Value::Missing),
            (Section::DateModified, Value::Day(20_454)),
        ] {
            filter.toggle(section, value);
        }
        let expected = "No label  ·  5 stars, 1 star  ·  Date modified: 2026-01-01  ·  \
                        Canon EOS R5  ·  Lens: Unknown  ·  ISO: 400, 1600";
        assert_eq!(summary(&filter), expected);
        assert_eq!(summary(&Filter::default()), "");

        let mut filter = Filter::default();
        let bulb = Value::Shutter(Shutter::Bulb);
        for (section, value) in [
            (Section::Focal, Value::FocalRange(400, u32::MAX)),
            (Section::Focal, Value::FocalRange(0, 23)),
            (Section::Focal, Value::FocalRange(24, 49)),
            (Section::Focal, Value::Focal(85)),
            (Section::Shutter, bulb),
            (Section::Aperture, Value::Missing),
        ] {
            filter.toggle(section, value);
        }
        let expected = "Aperture: Unknown  ·  Bulb  ·  \
                        Under 24 mm, 24 to 49 mm, 400 mm and longer, 85 mm";
        assert_eq!(summary(&filter), expected);

        let mut filter = Filter::default();
        filter.all_keywords = true;
        let keyword = |text: &str| Value::Name(Name::new(text));
        filter.toggle(Section::Keywords, keyword("cake"));
        filter.toggle(Section::Copyright, Value::Missing);
        filter.toggle(Section::ColorMode, Value::Color(ColorMode::Rgb));
        assert_eq!(summary(&filter), "RGB  ·  Keywords: cake  ·  No copyright");
        for sharpness in [Sharpness::Sharp, Sharpness::NotSure] {
            filter.toggle(Section::Sharpness, Value::Sharpness(sharpness));
        }
        filter.toggle(Section::Keywords, keyword("Dance"));
        filter.toggle(Section::Copyright, keyword("(c) 2026\nSomeone"));
        filter.toggle(Section::ColorMode, Value::Color(ColorMode::Other));
        let expected = "Sharpness: Sharp, Not sure  ·  Color mode: RGB, Other  ·  All keywords: cake, Dance  ·  \
                        Copyright: (c) 2026 Someone, No copyright";
        assert_eq!(summary(&filter), expected);
    }
}
