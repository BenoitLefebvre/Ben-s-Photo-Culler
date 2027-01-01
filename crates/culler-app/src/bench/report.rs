//! What was measured, as text and as JSON. Neither names a photo or the folder.

use std::fmt::{self, Display, Formatter};
use std::time::Duration;

use serde::Serialize;

/// Everything is `None` that there was no time or no photo for. All times
/// without a unit in their name are in seconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    /// `None` if the folder took longer than all the time there was.
    pub photos: Option<usize>,
    /// From opening the folder until its photos were known.
    pub list_seconds: Option<f64>,
    pub first_images: FirstImages,
    /// While going through the grid, from the end of the listing on.
    pub images_per_second: Option<f64>,
    /// How many thumbnails there were in the end.
    pub grid_images: usize,
    /// How many photos could not be shown.
    pub not_shown: usize,
    /// How long the next photo took in the loupe, after it was loaded ahead.
    pub loupe_ahead: Option<Times>,
    /// The same for a photo that nothing was prepared for.
    pub loupe_not_ahead: Option<Times>,
    pub memory: Option<Memory>,
    /// The time was over before all photos were loaded.
    pub stopped_early: bool,
    pub seconds: f64,
    /// Of a program built for development, which is many times slower.
    pub is_debug_build: bool,
}

/// The first page of the grid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct FirstImages {
    /// 50, or all if there are fewer photos.
    pub wanted: usize,
    /// How many were there, or turned out not to be possible.
    pub done: usize,
    /// From opening the folder until all were done.
    pub seconds: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Times {
    pub photos: usize,
    pub median_ms: f64,
    pub slowest_ms: f64,
}

impl Times {
    pub(super) fn of(mut times: Vec<Duration>) -> Option<Self> {
        times.sort_unstable();
        let ms = |time: &Duration| round(time.as_secs_f64() * 1000.0, 10.0);
        Some(Self {
            photos: times.len(),
            median_ms: ms(times.get(times.len() / 2)?),
            slowest_ms: ms(times.last()?),
        })
    }
}

/// Bytes, at the moment when the app and its helpers took most together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Memory {
    pub total: u64,
    pub app: u64,
    pub helpers: u64,
}

pub(super) fn round(value: f64, parts: f64) -> f64 {
    (value * parts).round() / parts
}

impl Display for Report {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        const NONE: &str = "not measured";
        let or_none = |text: Option<String>| text.unwrap_or_else(|| NONE.into());
        let time = |times: &Option<Times>| {
            or_none(times.map(|times| {
                let Times {
                    photos,
                    median_ms,
                    slowest_ms,
                } = times;
                format!("{median_ms} ms (slowest of {photos}: {slowest_ms} ms)")
            }))
        };
        let list = match (self.photos, self.list_seconds) {
            (Some(0), _) => "no photos (folders inside are left out)".into(),
            (Some(photos), Some(seconds)) => format!("{photos} found in {seconds:.2} s"),
            _ => "not complete".into(),
        };
        let FirstImages {
            wanted,
            done,
            seconds,
        } = self.first_images;
        let first = match seconds {
            Some(seconds) => format!("{done} of {wanted} after {seconds:.2} s"),
            None if wanted > 0 => format!("{done} of {wanted}"),
            None => NONE.into(),
        };
        let memory = self.memory.map(|memory| {
            let [total, app, helpers] =
                [memory.total, memory.app, memory.helpers].map(|bytes| bytes as f64 / 1e9);
            format!("{total:.2} GB (app {app:.2} GB, helpers {helpers:.2} GB)")
        });
        let rate = self.images_per_second.map(|rate| format!("{rate:.1}"));
        writeln!(f, "Photo list             {list}")?;
        writeln!(f, "First images           {first}")?;
        writeln!(f, "Images per second      {}", or_none(rate))?;
        writeln!(f, "Next photo in the loupe")?;
        writeln!(f, "  loaded ahead         {}", time(&self.loupe_ahead))?;
        writeln!(f, "  not loaded ahead     {}", time(&self.loupe_not_ahead))?;
        writeln!(f, "Most memory            {}", or_none(memory))?;
        writeln!(f)?;
        if self.stopped_early {
            let loaded = self.grid_images + self.not_shown;
            let of = self.photos.map_or_else(
                || ", before the photo list was complete".to_owned(),
                |photos| format!(", with {loaded} of {photos} photos loaded"),
            );
            let seconds = plural(self.seconds.round() as usize, "second");
            writeln!(f, "Stopped after {seconds}{of}.")?;
        }
        if self.not_shown > 0 {
            let photos = plural(self.not_shown, "photo");
            writeln!(f, "{photos} could not be shown.")?;
        }
        if self.is_debug_build {
            writeln!(f, "This is a debug build, which is many times slower.")?;
        }
        write!(f, "{HOW_TO_COMPARE}")
    }
}

const HOW_TO_COMPARE: &str = "\
Compare only like with like: a first run reads the photos from the drive, and a
repeated one is faster because the system still has them in memory.
The memory is without the window and what it keeps on the graphics chip.";

fn plural(number: usize, noun: &str) -> String {
    let ending = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{ending}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Report {
        Report {
            photos: Some(6447),
            list_seconds: Some(0.42),
            first_images: FirstImages {
                wanted: 50,
                done: 50,
                seconds: Some(2.5),
            },
            images_per_second: Some(48.3),
            grid_images: 2100,
            not_shown: 2,
            loupe_ahead: Times::of([5, 9, 6].map(Duration::from_millis).to_vec()),
            loupe_not_ahead: Times::of([150, 900].map(Duration::from_millis).to_vec()),
            memory: Some(Memory {
                total: 2_340_000_000,
                app: 1_300_000_000,
                helpers: 1_040_000_000,
            }),
            stopped_early: true,
            seconds: 60.0,
            is_debug_build: false,
        }
    }

    #[test]
    fn the_text_is_short_and_plain() {
        let expected = "\
Photo list             6447 found in 0.42 s
First images           50 of 50 after 2.50 s
Images per second      48.3
Next photo in the loupe
  loaded ahead         6 ms (slowest of 3: 9 ms)
  not loaded ahead     900 ms (slowest of 2: 900 ms)
Most memory            2.34 GB (app 1.30 GB, helpers 1.04 GB)

Stopped after 60 seconds, with 2102 of 6447 photos loaded.
2 photos could not be shown.
Compare only like with like: a first run reads the photos from the drive, and a
repeated one is faster because the system still has them in memory.
The memory is without the window and what it keeps on the graphics chip.";
        assert_eq!(full().to_string(), expected);
    }

    #[test]
    fn what_is_missing_is_said() {
        let report = Report {
            seconds: 60.0,
            stopped_early: true,
            is_debug_build: true,
            ..Report::default()
        };
        let text = report.to_string();
        assert!(
            text.contains("Photo list             not complete"),
            "{text}"
        );
        assert!(
            text.contains("Most memory            not measured"),
            "{text}"
        );
        assert!(text.contains("Stopped after 60 seconds"), "{text}");
        assert!(text.contains("debug build"), "{text}");

        let partial = Report {
            first_images: FirstImages {
                wanted: 50,
                done: 12,
                seconds: None,
            },
            ..full()
        };
        let text = partial.to_string();
        assert!(text.contains("First images           12 of 50\n"), "{text}");

        let empty = Report {
            photos: Some(0),
            list_seconds: Some(0.01),
            ..Report::default()
        };
        let text = empty.to_string();
        assert!(text.contains("no photos"), "{text}");
        assert!(!text.contains("Stopped"), "{text}");
    }

    #[test]
    fn the_middle_time_is_not_moved_by_a_slow_one() {
        let times = [4, 1000, 2, 3, 1].map(Duration::from_millis);
        let times = Times::of(times.to_vec()).unwrap();
        assert_eq!((times.photos, times.median_ms), (5, 3.0));
        assert_eq!(times.slowest_ms, 1000.0);
        assert_eq!(Times::of(Vec::new()), None);
    }
}
