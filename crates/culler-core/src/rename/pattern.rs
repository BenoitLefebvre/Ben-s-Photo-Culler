//! The text of a rename pattern and what it means.

use std::fmt;

/// Formats for `{date}` to offer, the default first.
pub const DATE_FORMATS: [&str; 6] = [
    "YYYYMMDD",
    "YYYY-MM-DD",
    "YYYY_MM_DD",
    "YYMMDD",
    "DD-MM-YYYY",
    "YYYY",
];

/// Formats for `{time}` to offer, the default first.
pub const TIME_FORMATS: [&str; 4] = ["HHMMSS", "HH-MM-SS", "HHMM", "HH-MM"];

/// Something about a photo that a pattern can put in its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variable {
    Date,
    Time,
    /// The part of the capture time below a second.
    Fraction,
    /// The current name without extension.
    Name,
    /// The part of the current name that the camera gave: see
    /// [`camera_part`](crate::camera_part).
    Original,
    Camera,
    Lens,
    Iso,
    Aperture,
    Shutter,
    Focal,
    Rating,
    Label,
    Folder,
    Counter,
}

impl Variable {
    /// In the order in which to offer them.
    pub const ALL: [Self; 15] = [
        Self::Date,
        Self::Time,
        Self::Fraction,
        Self::Name,
        Self::Original,
        Self::Camera,
        Self::Lens,
        Self::Iso,
        Self::Aperture,
        Self::Shutter,
        Self::Focal,
        Self::Rating,
        Self::Label,
        Self::Folder,
        Self::Counter,
    ];

    /// The word between the braces.
    pub fn key(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Time => "time",
            Self::Fraction => "fraction",
            Self::Name => "name",
            Self::Original => "original",
            Self::Camera => "camera",
            Self::Lens => "lens",
            Self::Iso => "iso",
            Self::Aperture => "aperture",
            Self::Shutter => "shutter",
            Self::Focal => "focal",
            Self::Rating => "rating",
            Self::Label => "label",
            Self::Folder => "folder",
            Self::Counter => "counter",
        }
    }

    /// What it is called in the window.
    pub fn title(self) -> &'static str {
        match self {
            Self::Date => "capture date",
            Self::Time => "capture time",
            Self::Fraction => "fraction of a second",
            Self::Name => "current name",
            Self::Original => "camera's file name",
            Self::Camera => "camera",
            Self::Lens => "lens",
            Self::Iso => "ISO",
            Self::Aperture => "aperture",
            Self::Shutter => "shutter speed",
            Self::Focal => "focal length",
            Self::Rating => "rating",
            Self::Label => "label",
            Self::Folder => "folder name",
            Self::Counter => "counter",
        }
    }
}

/// Why a pattern cannot be used. `at` is the byte in its text where the
/// trouble starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternError {
    Empty,
    /// `{` without its `}`.
    NotClosed {
        at: usize,
    },
    /// `}` without its `{`.
    NotOpened {
        at: usize,
    },
    UnknownVariable {
        at: usize,
        name: String,
    },
    /// The text after the colon is no format of this variable.
    BadFormat {
        at: usize,
        variable: Variable,
        format: String,
    },
    /// A character of the pattern's own text that no file name may have.
    NotAllowed {
        at: usize,
        character: char,
    },
}

/// A character for a message: control characters by their number.
pub(super) fn shown(character: char) -> String {
    if character.is_control() {
        format!("U+{:04X}", u32::from(character))
    } else {
        format!("\"{character}\"")
    }
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Type a pattern for the new names."),
            Self::NotClosed { .. } => {
                f.write_str("A \"{\" has no \"}\" after it. For a brace in the name, type \"{{\".")
            }
            Self::NotOpened { .. } => {
                f.write_str("A \"}\" has no \"{\" before it. For a brace in the name, type \"}}\".")
            }
            Self::UnknownVariable { name, .. } => write!(f, "There is no variable {{{name}}}."),
            Self::BadFormat {
                variable, format, ..
            } => {
                let key = variable.key();
                write!(f, "{{{key}}} cannot use \"{format}\". ")?;
                match variable {
                    Variable::Date => {
                        f.write_str("Use YYYY or YY, MM and DD, for example {date:YYYY-MM-DD}.")
                    }
                    Variable::Time => {
                        f.write_str("Use HH, MM and SS, for example {time:HH-MM-SS}.")
                    }
                    Variable::Fraction => {
                        f.write_str("Give 1 to 6 digits, for example {fraction:3}.")
                    }
                    Variable::Counter => f.write_str(
                        "Give the first number with all its digits, for example {counter:0001}.",
                    ),
                    _ => write!(f, "Type {{{key}}} alone."),
                }
            }
            Self::NotAllowed { character, .. } => {
                write!(f, "{} is not allowed in file names.", shown(*character))
            }
        }
    }
}

impl std::error::Error for PatternError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    Text(String),
    Value {
        variable: Variable,
        format: Format,
        /// Used for photos without this value.
        fallback: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Format {
    Plain,
    Clock(Vec<ClockPart>),
    /// How many digits of the fraction.
    Fraction(usize),
    Counter {
        start: u64,
        digits: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClockPart {
    Year,
    ShortYear,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Text(char),
}

/// A pattern for new names, such as `{date}_{time}_{name}`.
///
/// - `{date}`, `{time}` and so on: see [`Variable`]. Case does not matter.
/// - `{date:YYYY-MM-DD}`, `{time:HH-MM}`: a format. `YYYY`, `YY`, `MM`, `DD` and
///   `HH`, `MM`, `SS`, with any signs between them.
/// - `{fraction:3}`: the first 1 to 6 digits of the fraction, 2 if not given.
/// - `{counter:0100}`: starts at 100 and has at least four digits. `{counter}`
///   is `{counter:0001}`. Numbers that need more digits get them.
/// - `{label|none}`: the text after the bar is used for photos without the value.
///   It may be empty.
/// - `{{` and `}}`: braces.
///
/// [`text`](Self::text) is what to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePattern {
    text: String,
    pub(super) parts: Vec<Part>,
}

impl RenamePattern {
    pub fn parse(text: &str) -> Result<Self, PatternError> {
        if text.trim().is_empty() {
            return Err(PatternError::Empty);
        }
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut at = 0;
        while let Some(character) = text[at..].chars().next() {
            let rest = &text[at..];
            if rest.starts_with("{{") || rest.starts_with("}}") {
                literal.push(character);
                at += 2;
            } else if character == '{' {
                let end = rest.find('}').ok_or(PatternError::NotClosed { at })?;
                let inside = &rest[1..end];
                if inside.contains('{') {
                    return Err(PatternError::NotClosed { at });
                }
                if !literal.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut literal)));
                }
                parts.push(parse_variable(inside, at)?);
                at += end + 1;
            } else if character == '}' {
                return Err(PatternError::NotOpened { at });
            } else {
                check(character, at)?;
                literal.push(character);
                at += character.len_utf8();
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Text(literal));
        }
        Ok(Self {
            text: text.to_owned(),
            parts,
        })
    }

    /// The pattern as it was typed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text of the pattern with `format` for every `variable` in it. `None`
    /// if it has none.
    pub fn with_format(&self, variable: Variable, format: &str) -> Option<String> {
        let mut text = String::new();
        let mut has_it = false;
        let mut rest = self.text.as_str();
        while let Some(first) = rest.chars().next() {
            let is_brace = rest.starts_with("{{") || rest.starts_with("}}");
            let length = match rest.find('}') {
                _ if is_brace => 2,
                Some(end) if first == '{' => end + 1,
                _ => first.len_utf8(),
            };
            let (part, after) = rest.split_at(length);
            rest = after;
            let inside = part.strip_prefix('{').and_then(|it| it.strip_suffix('}'));
            let value = inside.unwrap_or_default();
            let (value, fallback) = value.split_at(value.find('|').unwrap_or(value.len()));
            let name = value.split(':').next().unwrap_or_default();
            if !is_brace && name.trim().eq_ignore_ascii_case(variable.key()) {
                text += &format!("{{{name}:{format}{fallback}}}");
                has_it = true;
            } else {
                text += part;
            }
        }
        has_it.then_some(text)
    }

    pub fn uses(&self, variable: Variable) -> bool {
        let is_it = |part: &Part| matches!(part, Part::Value { variable: v, .. } if *v == variable);
        self.parts.iter().any(is_it)
    }
}

/// Reads what is between the braces that open at `at`.
fn parse_variable(inside: &str, at: usize) -> Result<Part, PatternError> {
    let (value, fallback) = match inside.split_once('|') {
        Some((value, fallback)) => (value, Some(fallback)),
        None => (inside, None),
    };
    for (offset, character) in fallback.unwrap_or_default().char_indices() {
        check(character, at + 1 + value.len() + 1 + offset)?;
    }
    let (name, format) = match value.split_once(':') {
        Some((name, format)) => (name, Some(format)),
        None => (value, None),
    };
    let variable = Variable::ALL
        .into_iter()
        .find(|variable| variable.key().eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| PatternError::UnknownVariable {
            at,
            name: name.to_owned(),
        })?;
    if let Some(format) = format {
        for (offset, character) in format.char_indices() {
            check(character, at + 1 + name.len() + 1 + offset)?;
        }
    }
    let parsed = match (variable, format) {
        (Variable::Date, format) => clock(format.unwrap_or(DATE_FORMATS[0]), date_part),
        (Variable::Time, format) => clock(format.unwrap_or(TIME_FORMATS[0]), time_part),
        (Variable::Fraction, format) => fraction(format.unwrap_or("2")),
        (Variable::Counter, format) => counter(format.unwrap_or("0001")),
        (_, None) => Some(Format::Plain),
        (_, Some(_)) => None,
    };
    Ok(Part::Value {
        variable,
        format: parsed.ok_or_else(|| PatternError::BadFormat {
            at,
            variable,
            format: format.unwrap_or_default().to_owned(),
        })?,
        fallback: fallback.map(str::to_owned),
    })
}

fn fraction(format: &str) -> Option<Format> {
    let digits = format.parse().ok()?;
    (1..=6)
        .contains(&digits)
        .then_some(Format::Fraction(digits))
}

fn counter(format: &str) -> Option<Format> {
    let is_number = format.bytes().all(|b| b.is_ascii_digit());
    // Leaves room to count on.
    (is_number && format.len() <= 12).then_some(Format::Counter {
        start: format.parse().ok()?,
        digits: format.len(),
    })
}

fn clock(format: &str, part: fn(&str) -> Option<ClockPart>) -> Option<Format> {
    let mut parts = Vec::new();
    let mut rest = format;
    while let Some(first) = rest.chars().next() {
        if !first.is_alphanumeric() {
            parts.push(ClockPart::Text(first));
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let end = rest.find(|c: char| !c.eq_ignore_ascii_case(&first));
        let (run, after) = rest.split_at(end.unwrap_or(rest.len()));
        parts.push(part(&run.to_ascii_uppercase())?);
        rest = after;
    }
    let has_value = parts.iter().any(|part| !matches!(part, ClockPart::Text(_)));
    has_value.then_some(Format::Clock(parts))
}

fn date_part(letters: &str) -> Option<ClockPart> {
    Some(match letters {
        "YYYY" => ClockPart::Year,
        "YY" => ClockPart::ShortYear,
        "MM" => ClockPart::Month,
        "DD" => ClockPart::Day,
        _ => return None,
    })
}

fn time_part(letters: &str) -> Option<ClockPart> {
    Some(match letters {
        "HH" => ClockPart::Hour,
        "MM" => ClockPart::Minute,
        "SS" => ClockPart::Second,
        _ => return None,
    })
}

fn check(character: char, at: usize) -> Result<(), PatternError> {
    if is_allowed(character) {
        Ok(())
    } else {
        Err(PatternError::NotAllowed { at, character })
    }
}

/// Whether macOS, exFAT and Windows shares all take it in a file name.
pub(super) fn is_allowed(character: char) -> bool {
    !character.is_control()
        && !matches!(
            character,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(text: &str) -> PatternError {
        RenamePattern::parse(text).expect_err(text)
    }

    #[test]
    fn a_pattern_is_text_and_variables() {
        let pattern = RenamePattern::parse("a{{b}}{Name}{date:yy-MM}{counter:0100|x}").unwrap();
        assert_eq!(pattern.text(), "a{{b}}{Name}{date:yy-MM}{counter:0100|x}");
        let value = |variable, format, fallback: Option<&str>| Part::Value {
            variable,
            format,
            fallback: fallback.map(str::to_owned),
        };
        let date = [ClockPart::ShortYear, ClockPart::Text('-'), ClockPart::Month];
        let counter = Format::Counter {
            start: 100,
            digits: 4,
        };
        assert_eq!(
            pattern.parts,
            [
                Part::Text("a{b}".into()),
                value(Variable::Name, Format::Plain, None),
                value(Variable::Date, Format::Clock(date.into()), None),
                value(Variable::Counter, counter, Some("x")),
            ]
        );
        assert!(pattern.uses(Variable::Date));
        assert!(!pattern.uses(Variable::Time));
    }

    #[test]
    fn a_format_takes_the_place_of_the_one_in_the_pattern() {
        for (text, variable, format, expected) in [
            (
                "{date}_{time}",
                Variable::Date,
                "YYMMDD",
                Some("{date:YYMMDD}_{time}"),
            ),
            (
                "x{Date:YYYY|no}{date}",
                Variable::Date,
                "DD",
                Some("x{Date:DD|no}{date:DD}"),
            ),
            (
                "{{date}}_{counter:7}é",
                Variable::Counter,
                "01",
                Some("{{date}}_{counter:01}é"),
            ),
            ("{{date}}_{name}", Variable::Date, "DD", None),
        ] {
            let pattern = RenamePattern::parse(text).unwrap();
            let changed = pattern.with_format(variable, format);
            assert_eq!(changed.as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn every_variable_and_offered_format_can_be_used() {
        for variable in Variable::ALL {
            let pattern = RenamePattern::parse(&format!("{{{}}}", variable.key())).unwrap();
            assert!(pattern.uses(variable), "{variable:?}");
        }
        for format in DATE_FORMATS {
            assert!(
                RenamePattern::parse(&format!("{{date:{format}}}")).is_ok(),
                "{format}"
            );
        }
        for format in TIME_FORMATS {
            assert!(
                RenamePattern::parse(&format!("{{time:{format}}}")).is_ok(),
                "{format}"
            );
        }
    }

    #[test]
    fn mistakes_are_named_with_their_place() {
        assert_eq!(error(" "), PatternError::Empty);
        assert_eq!(error("\u{e9}{name"), PatternError::NotClosed { at: 2 });
        assert_eq!(error("{date{name}"), PatternError::NotClosed { at: 0 });
        assert_eq!(error("a}"), PatternError::NotOpened { at: 1 });
        let unknown = |at, name: &str| PatternError::UnknownVariable {
            at,
            name: name.into(),
        };
        assert_eq!(error("a{nam}"), unknown(1, "nam"));
        assert_eq!(error("{}"), unknown(0, ""));
        assert_eq!(
            error("a/b"),
            PatternError::NotAllowed {
                at: 1,
                character: '/'
            }
        );
        assert_eq!(
            error("{time:HH:MM}"),
            PatternError::NotAllowed {
                at: 8,
                character: ':'
            }
        );
        assert_eq!(
            error("{label|a?}"),
            PatternError::NotAllowed {
                at: 8,
                character: '?'
            }
        );
    }

    #[test]
    fn a_format_must_suit_its_variable() {
        for (variable, format) in [
            (Variable::Date, "HH"),
            (Variable::Date, "YYY"),
            (Variable::Date, "-"),
            (Variable::Date, ""),
            (Variable::Time, "YYYY"),
            (Variable::Time, "HHhMM"),
            (Variable::Fraction, "0"),
            (Variable::Fraction, "7"),
            (Variable::Counter, ""),
            (Variable::Counter, "+1"),
            (Variable::Counter, "0000000000001"),
            (Variable::Name, "3"),
        ] {
            let text = format!("{{{}:{format}}}", variable.key());
            let format = format.to_owned();
            assert_eq!(
                error(&text),
                PatternError::BadFormat {
                    at: 0,
                    variable,
                    format
                }
            );
        }
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(error("{nam}").to_string(), "There is no variable {nam}.");
        assert_eq!(
            error("{counter:x}").to_string(),
            "{counter} cannot use \"x\". Give the first number with all its digits, \
             for example {counter:0001}."
        );
        assert_eq!(
            error("a\tb").to_string(),
            "U+0009 is not allowed in file names."
        );
    }
}
