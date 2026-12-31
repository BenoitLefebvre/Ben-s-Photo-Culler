//! What the values of the filter are called.

use chrono::DateTime;
use culler_core::{ColorMode, Filter, Section, Value};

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
    use culler_core::Name;

    use super::*;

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
        filter.all_keywords = true;
        let keyword = |text: &str| Value::Name(Name::new(text));
        filter.toggle(Section::Keywords, keyword("cake"));
        filter.toggle(Section::Copyright, Value::Missing);
        filter.toggle(Section::ColorMode, Value::Color(ColorMode::Rgb));
        assert_eq!(summary(&filter), "RGB  ·  Keywords: cake  ·  No copyright");
        filter.toggle(Section::Keywords, keyword("Dance"));
        filter.toggle(Section::Copyright, keyword("(c) 2026\nSomeone"));
        filter.toggle(Section::ColorMode, Value::Color(ColorMode::Other));
        let expected = "Color mode: RGB, Other  ·  All keywords: cake, Dance  ·  \
                        Copyright: (c) 2026 Someone, No copyright";
        assert_eq!(summary(&filter), expected);
    }
}
