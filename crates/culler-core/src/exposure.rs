//! Aperture, shutter speed and focal length as they are written: two values that
//! look the same are the same.
//!
//! The filter and the camera display of the app both use these.

use std::cmp::Ordering;
use std::fmt;

/// What is above `greatest` or not above zero is not an answer. Nor is NaN.
fn known(value: f32, greatest: f32) -> Option<f32> {
    (value > 0.0 && value <= greatest).then_some(value)
}

/// `F2.8`, `F11`, or `F0.95` for the fastest lenses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Aperture {
    hundredths: u32,
}

impl Aperture {
    pub fn new(number: f32) -> Option<Self> {
        let number = known(number, 999.0)?;
        // As text is rounded, which `f64` leaves exact.
        let round = |times: f64| (f64::from(number) * times).round_ties_even() as u32;
        let hundredths = match number {
            ..0.995 => (number * 100.0).round() as u32,
            ..9.95 => round(10.0) * 10,
            _ => round(1.0) * 100,
        };
        (hundredths > 0).then_some(Self { hundredths })
    }
}

impl fmt::Display for Aperture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let number = self.hundredths as f32 / 100.0;
        match self.hundredths {
            ..100 => write!(f, "F{number}"),
            100..1000 => write!(f, "F{number:.1}"),
            _ => write!(f, "F{number:.0}"),
        }
    }
}

/// How long the shutter was open. From fast to slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutter {
    /// This part of a second.
    OneOver(u32),
    /// Tenths of a second.
    Tenths(u32),
    Hours(u32),
    /// As long as the button was held, and how long is not known.
    Bulb,
}

impl Shutter {
    /// Longer times are written in seconds.
    pub const LONGEST_FRACTION: f32 = 0.26;

    /// From the time, or if there is none, from the EXIF `tags`.
    pub fn read(seconds: Option<f32>, tags: &[(String, String)]) -> Option<Self> {
        // Not in the standard, but Canon writes 9 for bulb.
        let is_bulb = |(name, value): &(String, String)| name == "ExposureProgram" && value == "9";
        let time = seconds.and_then(Self::new);
        time.or_else(|| tags.iter().any(is_bulb).then_some(Self::Bulb))
    }

    /// As cameras do, fractions only below 0.3 s, and tenths only below 10 s.
    pub fn new(seconds: f32) -> Option<Self> {
        let seconds = known(seconds, 3.6e6)?;
        if seconds < Self::LONGEST_FRACTION {
            let part = (1.0 / seconds).round();
            return (part < 1e6).then_some(Self::OneOver(part as u32));
        }
        let tenths = (seconds * 10.0).round();
        Some(match tenths {
            ..100.0 => Self::Tenths(tenths as u32),
            ..99_995.0 => Self::Tenths((tenths / 10.0).round() as u32 * 10),
            _ => Self::Hours((seconds / 3600.0).round() as u32),
        })
    }
}

impl Ord for Shutter {
    fn cmp(&self, other: &Self) -> Ordering {
        let place = |shutter: &Self| match *shutter {
            Self::OneOver(part) => (0, u32::MAX - part),
            Self::Tenths(tenths) => (1, tenths),
            Self::Hours(hours) => (2, hours),
            Self::Bulb => (3, 0),
        };
        place(self).cmp(&place(other))
    }
}

impl PartialOrd for Shutter {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `1/200`, `2.5 s`, `30 s`, `3 h` or `Bulb`.
impl fmt::Display for Shutter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OneOver(part) => write!(f, "1/{part}"),
            Self::Tenths(tenths) => write!(f, "{} s", *tenths as f32 / 10.0),
            Self::Hours(hours) => write!(f, "{hours} h"),
            Self::Bulb => f.write_str("Bulb"),
        }
    }
}

/// The real focal length, without the crop factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Focal {
    tenths: u32,
}

impl Focal {
    pub fn new(millimeters: f32) -> Option<Self> {
        let millimeters = known(millimeters, 99_999.0)?;
        let tenths = match millimeters {
            ..99.95 => (millimeters * 10.0).round() as u32,
            _ => millimeters.round() as u32 * 10,
        };
        (tenths > 0).then_some(Self { tenths })
    }

    /// Rounded from what is written, so that 23.46, which is written as 23.5, is
    /// 24 like all others that are.
    pub fn whole(self) -> u32 {
        (self.tenths + 5) / 10
    }
}

/// `23.5`, `50`: in millimeters, without the unit.
impl fmt::Display for Focal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.tenths as f32 / 10.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: [f32; 5] = [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

    fn written<T: ToString>(new: fn(f32) -> Option<T>, values: &[f32]) -> Vec<String> {
        let text = |value: &f32| new(*value).map_or("-".to_owned(), |value| value.to_string());
        values.iter().map(text).collect()
    }

    #[test]
    fn apertures_have_a_decimal_below_ten() {
        let values = [
            0.95, 0.9, 1.0, 1.99, 2.0, 2.8, 2.828_427, 9.94, 9.96, 11.0, 11.3, 10.5,
        ];
        let expected = [
            "F0.95", "F0.9", "F1.0", "F2.0", "F2.0", "F2.8", "F2.8", "F9.9", "F10", "F11", "F11",
            "F10",
        ];
        assert_eq!(written(Aperture::new, &values), expected);
        assert_eq!(written(Aperture::new, &NOTHING), ["-"; 5]);
    }

    #[test]
    fn shutter_speeds_are_fractions_or_seconds() {
        let values = [
            1.0 / 8000.0,
            1.0 / 199.8,
            0.005,
            0.25,
            0.3,
            0.8,
            1.0,
            2.5,
            30.2,
            125.0,
            10_800.0,
        ];
        let expected = [
            "1/8000", "1/200", "1/200", "1/4", "0.3 s", "0.8 s", "1 s", "2.5 s", "30 s", "125 s",
            "3 h",
        ];
        assert_eq!(written(Shutter::new, &values), expected);
        assert_eq!(written(Shutter::new, &NOTHING), ["-"; 5]);
        let mut sorted: Vec<_> = values.iter().filter_map(|v| Shutter::new(*v)).collect();
        sorted.push(Shutter::Bulb);
        assert!(sorted.is_sorted(), "{sorted:?}");
    }

    #[test]
    fn focal_lengths_are_rounded_from_what_is_written() {
        let values = [23.46, 23.5, 23.54, 23.44, 4.25, 50.0, 99.96, 149.6];
        let expected = ["23.5", "23.5", "23.5", "23.4", "4.3", "50", "100", "150"];
        assert_eq!(written(Focal::new, &values), expected);
        let whole = values.map(|value| Focal::new(value).unwrap().whole());
        assert_eq!(whole, [24, 24, 24, 23, 4, 50, 100, 150]);
        assert_eq!(written(Focal::new, &NOTHING), ["-"; 5]);
    }
}
