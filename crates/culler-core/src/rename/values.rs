//! Turns what is known about a photo into the text of its new name.

use culler_xmp::Rating;

use super::pattern::{ClockPart, Format, Part, is_allowed};
use super::{RenameNotice, RenamePattern, RenameProblem, RenameValues, Variable};

/// A new name, or what kept it from being made.
pub(super) struct Rendered {
    /// `None` if a value is missing.
    pub name: Option<String>,
    pub problems: Vec<RenameProblem>,
    pub notices: Vec<RenameNotice>,
}

/// Fills in `pattern` for the photo called `current`, the one at `index` of the
/// batch. Characters of values that no file name may have become `replacement`,
/// if given.
pub(super) fn render(
    pattern: &RenamePattern,
    values: &RenameValues,
    current: &str,
    folder: Option<&str>,
    index: usize,
    replacement: Option<char>,
) -> Rendered {
    let replacement = replacement.filter(|&c| is_allowed(c));
    let clock = values.captured.and_then(Clock::new);
    let mut name = String::new();
    let mut problems = Vec::new();
    let mut notices = Vec::new();
    let mut replaced = Vec::new();
    let mut is_missing = false;
    for part in &pattern.parts {
        let (variable, format, fallback) = match part {
            Part::Text(text) => {
                name += text;
                continue;
            }
            Part::Value {
                variable,
                format,
                fallback,
            } => (*variable, format, fallback),
        };
        let value = match (variable, format) {
            (_, Format::Clock(parts)) => clock.as_ref().map(|clock| clock.text(parts)),
            (_, Format::Fraction(digits)) => values
                .captured_nanos
                .filter(|&nanos| nanos < 1_000_000_000)
                .map(|nanos| format!("{nanos:09}")[..*digits].to_owned()),
            (_, Format::Counter { start, digits }) => {
                let number = start + index as u64;
                let number = format!("{number:0digits$}");
                if number.len() > *digits {
                    let digits = number.len();
                    add(&mut notices, RenameNotice::CounterTooShort { digits });
                }
                Some(number)
            }
            (Variable::Name, _) => Some(current.to_owned()),
            (Variable::Original, _) => camera_part(current).map(str::to_owned),
            (Variable::Folder, _) => folder.map(str::to_owned),
            _ => plain(variable, values),
        };
        let Some(value) = value.or_else(|| fallback.clone()) else {
            is_missing = true;
            add(&mut problems, RenameProblem::Missing(variable));
            continue;
        };
        let mut characters = Vec::new();
        for character in value.chars() {
            if is_allowed(character) {
                name.push(character);
                continue;
            }
            name.push(replacement.unwrap_or(character));
            let list = if replacement.is_some() {
                &mut replaced
            } else {
                &mut characters
            };
            add(list, character);
        }
        if !characters.is_empty() {
            add(
                &mut problems,
                RenameProblem::NotAllowed {
                    variable,
                    characters,
                },
            );
        }
    }
    if clock.is_some_and(|clock| is_dated(pattern, &clock, current)) {
        notices.push(RenameNotice::AlreadyDated);
    }
    if let Some(by) = replacement.filter(|_| !replaced.is_empty()) {
        let characters = replaced;
        notices.push(RenameNotice::Replaced { characters, by });
    }
    Rendered {
        name: (!is_missing).then_some(name),
        problems,
        notices,
    }
}

fn add<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// A value that is the same in every pattern. `None` if it is unknown.
fn plain(variable: Variable, values: &RenameValues) -> Option<String> {
    let text = |text: &str| (!text.trim().is_empty()).then(|| text.to_owned());
    let positive = |number: Option<f32>| number.filter(|n| n.is_finite() && *n > 0.0);
    match variable {
        Variable::Camera => text(&values.camera),
        Variable::Lens => text(&values.lens),
        Variable::Iso => positive(values.iso).map(|iso| format!("{iso:.0}")),
        Variable::Aperture => positive(values.aperture).map(tenths),
        Variable::Shutter => positive(values.shutter).map(shutter),
        Variable::Focal => positive(values.focal).map(tenths),
        Variable::Rating => Some(match values.rating {
            None => "0".to_owned(),
            Some(Rating::Stars(stars)) => stars.to_string(),
            Some(Rating::Rejected) => "rejected".to_owned(),
        }),
        Variable::Label => text(values.label.as_deref()?),
        // These depend on more than the values.
        Variable::Date
        | Variable::Time
        | Variable::Fraction
        | Variable::Name
        | Variable::Original
        | Variable::Folder
        | Variable::Counter => None,
    }
}

fn tenths(number: f32) -> String {
    let text = format!("{number:.1}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_owned)
}

/// `1-250` for 1/250 s, since a name cannot have a slash. From 0.3 s on in
/// seconds, as cameras show it.
fn shutter(seconds: f32) -> String {
    if seconds < 0.295 {
        format!("1-{:.0}", 1.0 / seconds)
    } else {
        tenths(seconds)
    }
}

/// The part of `name` that a camera gave, for example `IMG_0001` of
/// `20260115_143005_IMG_0001`: four capital letters, digits or underscores with
/// a letter among them, then four digits, as the camera makers' standard (DCF)
/// says. It stands apart from what is around it. The last one if there are
/// several, `None` if there is none.
pub fn camera_part(name: &str) -> Option<&str> {
    let is_part = |start: usize| {
        let Some(part) = name.get(start..start + 8) else {
            return false;
        };
        let (free, number) = part.as_bytes().split_at(4);
        let is_apart = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        free.iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            && free.iter().any(u8::is_ascii_uppercase)
            && number.iter().all(u8::is_ascii_digit)
            && (free[0] == b'_' || is_apart(name[..start].chars().next_back()))
            && is_apart(name[start + 8..].chars().next())
    };
    let start = (0..name.len()).rev().find(|&start| is_part(start))?;
    Some(&name[start..start + 8])
}

/// Whether `current` begins with the date and time that `pattern` puts into the
/// name together with it, in the format of the pattern or a common one.
fn is_dated(pattern: &RenamePattern, clock: &Clock, current: &str) -> bool {
    let has_time = pattern.uses(Variable::Time);
    if !pattern.uses(Variable::Name) || !(has_time || pattern.uses(Variable::Date)) {
        return false;
    }
    use ClockPart::{Day, Hour, Minute, Month, Second, Year};
    let mut digits = clock.text(&[Year, Month, Day]);
    if has_time {
        digits += &clock.text(&[Hour, Minute, Second]);
    }
    let is_sign = |c: &char| matches!(c, '-' | '_' | '.' | ' ');
    let begins_with = current
        .chars()
        .take_while(|c| c.is_ascii_digit() || is_sign(c))
        .filter(char::is_ascii_digit);
    if begins_with.collect::<String>().starts_with(&digits) {
        return true;
    }

    let mut start = String::new();
    // As far as the last date or time.
    let mut length = 0;
    for part in &pattern.parts {
        match part {
            Part::Text(text) => start += text,
            Part::Value {
                format: Format::Clock(parts),
                ..
            } => {
                start += &clock.text(parts);
                length = start.len();
            }
            Part::Value { .. } => break,
        }
    }
    length > 0 && current.starts_with(&start[..length])
}

/// What the camera's clock showed.
#[derive(Clone, Copy)]
struct Clock {
    year: i64,
    month: i64,
    day: i64,
    second_of_day: i64,
}

impl Clock {
    /// `None` for years that no camera means.
    fn new(seconds: i64) -> Option<Self> {
        let second_of_day = seconds.rem_euclid(86_400);
        // Years start in March here, so that a leap day is the last of its year.
        // Days are counted from March 1 of the year 0, in eras of 400 years.
        let days = seconds.div_euclid(86_400) + 719_468;
        let era = days.div_euclid(146_097);
        let day_of_era = days.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_from_march = (5 * day_of_year + 2) / 153;
        let month = (month_from_march + 2) % 12 + 1;
        let year = era * 400 + year_of_era + i64::from(month <= 2);
        (1..=9999).contains(&year).then_some(Self {
            year,
            month,
            day: day_of_year - (153 * month_from_march + 2) / 5 + 1,
            second_of_day,
        })
    }

    fn text(&self, parts: &[ClockPart]) -> String {
        let text = |part: &ClockPart| match part {
            ClockPart::Year => format!("{:04}", self.year),
            ClockPart::ShortYear => format!("{:02}", self.year % 100),
            ClockPart::Month => format!("{:02}", self.month),
            ClockPart::Day => format!("{:02}", self.day),
            ClockPart::Hour => format!("{:02}", self.second_of_day / 3600),
            ClockPart::Minute => format!("{:02}", self.second_of_day / 60 % 60),
            ClockPart::Second => format!("{:02}", self.second_of_day % 60),
            ClockPart::Text(character) => character.to_string(),
        };
        parts.iter().map(text).collect()
    }
}
