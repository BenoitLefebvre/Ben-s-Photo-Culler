//! Corrections for cameras whose clock was wrong.
//!
//! The camera's own time is what the file says. The corrected time is always
//! worked out from that anew, so that no correction can be applied twice.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::CameraKey;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// Whole seconds to add to what a camera's clock said. Positive if the clock was
/// behind, so that its photos get a later time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Correction(i64);

impl Correction {
    pub const NONE: Self = Self(0);
    /// 100 years: a clock that was never set may begin anywhere.
    pub const MOST: i64 = 36_525 * DAY;

    /// `None` beyond `MOST`.
    pub fn from_seconds(seconds: i64) -> Option<Self> {
        (-Self::MOST..=Self::MOST)
            .contains(&seconds)
            .then_some(Self(seconds))
    }

    pub fn most(is_back: bool) -> Self {
        Self(if is_back { -Self::MOST } else { Self::MOST })
    }

    pub fn seconds(self) -> i64 {
        self.0
    }

    /// Its size in days, hours, minutes and seconds.
    pub fn parts(self) -> [i64; 4] {
        let size = self.0.abs();
        [
            size / DAY,
            size % DAY / HOUR,
            size % HOUR / MINUTE,
            size % MINUTE,
        ]
    }

    /// Each part may be larger than usual, such as 80 seconds. `None` beyond
    /// `MOST`.
    pub fn from_parts([days, hours, minutes, seconds]: [i64; 4], is_back: bool) -> Option<Self> {
        let size = days
            .checked_mul(DAY)?
            .checked_add(hours.checked_mul(HOUR)?)?
            .checked_add(minutes.checked_mul(MINUTE)?)?
            .checked_add(seconds)?;
        Self::from_seconds(if is_back { -size } else { size })
    }

    /// The right time, from what the camera's clock said.
    pub fn apply(self, own: i64) -> i64 {
        own.saturating_add(self.0)
    }

    /// Without a sign, such as "1 min 20 s".
    pub fn size(self) -> String {
        let [days, hours, minutes, seconds] = self.parts();
        let day = if days == 1 { "day" } else { "days" };
        let parts = [(days, day), (hours, "h"), (minutes, "min"), (seconds, "s")];
        let parts = parts.iter().filter(|(number, _)| *number > 0);
        let parts: Vec<_> = parts.map(|(n, unit)| format!("{n} {unit}")).collect();
        match parts.is_empty() {
            true => "0 s".into(),
            false => parts.join(" "),
        }
    }
}

/// With its sign, such as "+1 min 20 s".
impl fmt::Display for Correction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = match self.0 {
            1.. => "+",
            0 => "",
            _ => "-",
        };
        write!(f, "{sign}{}", self.size())
    }
}

/// When a photo was taken according to the clock of its camera, and what is
/// known to be wrong with that clock.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    pub camera: CameraKey,
    /// What the camera's clock said, in Unix seconds as if it were in UTC.
    pub own: Option<i64>,
    /// How far into that second, in billionths, if the file says so.
    pub nanos: Option<u32>,
    pub correction: Correction,
}

impl Reading {
    /// The corrected time.
    pub fn time(&self) -> Option<i64> {
        self.own.map(|own| self.correction.apply(own))
    }
}

/// Why two photos do not tell how far apart two clocks are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mismatch {
    SameCamera,
    /// The photo does not say what camera took it: the first one if true.
    NoCamera(bool),
    /// The photo does not say when it was taken: the first one if true.
    NoTime(bool),
    /// More than `Correction::MOST`.
    TooFarApart,
}

/// The correction for the camera of `other`, so that its photo gets the time of
/// the one taken at the same moment by the camera that is `right`. That one may
/// have a correction already, which then counts.
pub fn match_clock(right: &Reading, other: &Reading) -> Result<Correction, Mismatch> {
    for (photo, is_first) in [(right, true), (other, false)] {
        if photo.camera == CameraKey::default() {
            return Err(Mismatch::NoCamera(is_first));
        }
    }
    if right.camera == other.camera {
        return Err(Mismatch::SameCamera);
    }
    let time = right.time().ok_or(Mismatch::NoTime(true))?;
    let own = other.own.ok_or(Mismatch::NoTime(false))?;
    let mut seconds = time.saturating_sub(own);
    // To the nearest second, if both are known more exactly.
    if let Some((right, other)) = right.nanos.zip(other.nanos) {
        const HALF: i64 = 500_000_000;
        let rest = i64::from(right) - i64::from(other);
        seconds += i64::from(rest >= HALF) - i64::from(rest < -HALF);
    }
    Correction::from_seconds(seconds).ok_or(Mismatch::TooFarApart)
}

/// A change of one correction. `None` is no correction of this folder's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockStep {
    pub folder: PathBuf,
    pub camera: CameraKey,
    pub before: Option<Correction>,
    pub after: Option<Correction>,
}

/// The corrections made so far. Each counts for one camera, in one folder and
/// the folders inside it, unless one of those has its own.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Clocks {
    /// No map in it is empty.
    by_camera: HashMap<CameraKey, HashMap<PathBuf, Correction>>,
}

impl Clocks {
    /// The correction that counts for photos directly in `folder`, and the
    /// folder where it was made.
    pub fn nearest(&self, folder: &Path, camera: &CameraKey) -> Option<(&Path, Correction)> {
        let folders = self.by_camera.get(camera)?;
        folder.ancestors().find_map(|folder| {
            let (folder, correction) = folders.get_key_value(folder)?;
            Some((folder.as_path(), *correction))
        })
    }

    /// The same, or none.
    pub fn correction(&self, folder: &Path, camera: &CameraKey) -> Correction {
        let nearest = self.nearest(folder, camera);
        nearest.map_or(Correction::NONE, |(_, correction)| correction)
    }

    /// Makes `correction` count in `folder`. Returns what that changed, if
    /// anything.
    pub fn set(
        &mut self,
        folder: &Path,
        camera: &CameraKey,
        correction: Correction,
    ) -> Option<ClockStep> {
        // Nothing can be known about a clock of who knows what.
        if *camera == CameraKey::default() || self.correction(folder, camera) == correction {
            return None;
        }
        let outer = folder.parent().map(|outer| self.correction(outer, camera));
        let before = self.own(folder, camera);
        // What the folder outside says needs no saying again.
        let after = (outer.unwrap_or_default() != correction).then_some(correction);
        self.put(folder, camera, after);
        Some(ClockStep {
            folder: folder.to_owned(),
            camera: camera.clone(),
            before,
            after,
        })
    }

    /// What was made in exactly this folder.
    fn own(&self, folder: &Path, camera: &CameraKey) -> Option<Correction> {
        self.by_camera.get(camera)?.get(folder).copied()
    }

    /// Makes the correction of exactly this folder what it was before or after a
    /// change.
    pub fn put(&mut self, folder: &Path, camera: &CameraKey, correction: Option<Correction>) {
        let folders = self.by_camera.entry(camera.clone()).or_default();
        match correction {
            Some(correction) => folders.insert(folder.to_owned(), correction),
            None => folders.remove(folder),
        };
        if folders.is_empty() {
            self.by_camera.remove(camera);
        }
    }

    /// Makes what counts in the folder `from`, and in those inside it, count in
    /// `to`. For when it has got another name.
    pub fn rename_folder(&mut self, from: &Path, to: &Path) {
        for folders in self.by_camera.values_mut() {
            let inside = folders.keys().filter(|folder| folder.starts_with(from));
            for folder in inside.cloned().collect::<Vec<_>>() {
                let below = folder.strip_prefix(from).unwrap_or(Path::new(""));
                // Joining an empty path would add a slash.
                let now = to.components().chain(below.components()).collect();
                if let Some(correction) = folders.remove(&folder) {
                    folders.insert(now, correction);
                }
            }
        }
    }

    /// Every correction with its folder and camera, always in the same order.
    pub fn all(&self) -> Vec<(&Path, &CameraKey, Correction)> {
        let all = self.by_camera.iter().flat_map(|(camera, folders)| {
            let folders = folders.iter();
            folders.map(move |(folder, correction)| (folder.as_path(), camera, *correction))
        });
        let mut all: Vec<_> = all.collect();
        all.sort_by(|a, b| (a.0, a.1.text()).cmp(&(b.0, b.1.text())));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_correction_goes_with_the_folder() {
        let camera = CameraKey::new("X", None);
        let hour = Correction::from_seconds(3600).unwrap();
        let mut clocks = Clocks::default();
        for folder in ["/a/new", "/a/new/x", "/a/new 2"] {
            clocks.put(Path::new(folder), &camera, Some(hour));
        }
        clocks.rename_folder(Path::new("/a/new"), Path::new("/a/b"));
        let folders: Vec<_> = clocks.all().iter().map(|(folder, ..)| *folder).collect();
        assert_eq!(folders, ["/a/b", "/a/b/x", "/a/new 2"].map(Path::new));
        assert_eq!(clocks.correction(Path::new("/a/b"), &camera), hour);
    }
    use crate::{PhotoId, RenamePattern, RenamePhoto, RenameValues, plan_names};

    fn fujifilm() -> CameraKey {
        CameraKey::new("X-T5", Some("4711"))
    }

    fn canon() -> CameraKey {
        CameraKey::new("Canon EOS R5", Some("0815"))
    }

    fn plus(seconds: i64) -> Correction {
        Correction::from_seconds(seconds).unwrap()
    }

    fn reading(camera: CameraKey, own: i64) -> Reading {
        Reading {
            camera,
            own: Some(own),
            ..Reading::default()
        }
    }

    /// 2026-01-31 23:59:00
    const LAST_MINUTE: i64 = 1_769_903_940;

    /// The file name that a photo of this time gets, such as 20260131_235900.
    fn name(captured: i64) -> String {
        let photo = RenamePhoto {
            id: PhotoId(0),
            file: "shoot/a.raf".into(),
            companions: Vec::new(),
            values: RenameValues {
                captured: Some(captured),
                ..RenameValues::default()
            },
        };
        let folders = HashMap::from([("shoot".into(), vec!["a.raf".into()])]);
        let pattern = RenamePattern::parse("{date}_{time}").unwrap();
        let renamed = plan_names(&pattern, &[photo], &folders, None).photos;
        renamed[0].name.clone().unwrap()
    }

    #[test]
    fn a_clock_that_is_behind_gives_its_photos_a_later_time() {
        assert_eq!(name(LAST_MINUTE), "20260131_235900");
        // The Fujifilm is 80 seconds behind, so its photos get 80 seconds more:
        // over midnight, and into the next month.
        assert_eq!(name(plus(80).apply(LAST_MINUTE)), "20260201_000020");
        // One that is ahead: less.
        assert_eq!(name(plus(-80).apply(LAST_MINUTE)), "20260131_235740");
        let midnight = LAST_MINUTE + 60;
        assert_eq!(name(plus(-1).apply(midnight)), "20260131_235959");
        // Daylight saving, and a date that was set wrong.
        assert_eq!(name(plus(3600).apply(LAST_MINUTE)), "20260201_005900");
        assert_eq!(name(plus(-31 * DAY).apply(LAST_MINUTE)), "20251231_235900");
        // Before 1970, as from a clock that was never set.
        assert_eq!(plus(-80).apply(20), -60);
    }

    #[test]
    fn a_correction_is_the_same_in_words_and_parts() {
        for (seconds, text, parts) in [
            (0, "0 s", [0, 0, 0, 0]),
            (80, "+1 min 20 s", [0, 0, 1, 20]),
            (-80, "-1 min 20 s", [0, 0, 1, 20]),
            (3600, "+1 h", [0, 1, 0, 0]),
            (-DAY, "-1 day", [1, 0, 0, 0]),
            (2 * DAY + 3 * HOUR + 4, "+2 days 3 h 4 s", [2, 3, 0, 4]),
        ] {
            let correction = plus(seconds);
            assert_eq!(correction.to_string(), text);
            assert_eq!(correction.parts(), parts);
            let back = Correction::from_parts(parts, seconds < 0);
            assert_eq!(back, Some(correction));
        }
        assert_eq!(plus(-80).size(), "1 min 20 s");
        // As somebody may type it.
        assert_eq!(Correction::from_parts([0, 0, 0, 80], false), Some(plus(80)));
        assert_eq!(Correction::from_parts([36_525, 0, 0, 1], true), None);
        assert_eq!(Correction::from_parts([i64::MAX, 0, 0, 0], false), None);
        assert_eq!(Correction::from_seconds(i64::MIN), None);
    }

    #[test]
    fn two_photos_of_one_moment_tell_the_correction_of_either_camera() {
        // The same moment: 12:00:00 on the Canon, 80 seconds less on the
        // Fujifilm.
        let canon = reading(canon(), 43_200);
        let fujifilm = reading(fujifilm(), 43_120);
        // The Canon is right, so the Fujifilm is behind and gets more.
        assert_eq!(match_clock(&canon, &fujifilm), Ok(plus(80)));
        assert_eq!(plus(80).apply(43_120), 43_200);
        // The Fujifilm is right, so the Canon is ahead and gets less.
        assert_eq!(match_clock(&fujifilm, &canon), Ok(plus(-80)));
        assert_eq!(plus(-80).apply(43_200), 43_120);
    }

    #[test]
    fn matching_starts_from_the_corrected_time_of_the_right_camera_only() {
        let canon = Reading {
            correction: plus(3600),
            ..reading(canon(), 43_200)
        };
        // It had a wrong correction, which is replaced and not added to.
        let fujifilm = Reading {
            correction: plus(1000),
            ..reading(fujifilm(), 43_120)
        };
        let correction = match_clock(&canon, &fujifilm).unwrap();
        assert_eq!(correction, plus(3680));
        let again = Reading {
            correction,
            ..fujifilm
        };
        assert_eq!(again.time(), canon.time());
        assert_eq!(match_clock(&canon, &again), Ok(plus(3680)));
    }

    #[test]
    fn fractions_of_a_second_round_the_correction() {
        let at = |camera, own, tenths: u32| Reading {
            nanos: Some(tenths * 100_000_000),
            ..reading(camera, own)
        };
        for (right, other, expected) in [
            // Taken 0.3 seconds apart, with clocks 80 seconds apart.
            ((100, 9), (21, 2), 80),
            ((101, 2), (20, 9), 80),
            ((100, 5), (20, 5), 80),
            ((100, 5), (20, 0), 81),
            ((100, 0), (20, 6), 79),
        ] {
            let right = at(canon(), right.0, right.1);
            let mut other = at(fujifilm(), other.0, other.1);
            assert_eq!(match_clock(&right, &other), Ok(plus(expected)));
            // If one camera does not say, whole seconds have to do.
            other.nanos = None;
            let whole = right.own.unwrap() - other.own.unwrap();
            assert_eq!(match_clock(&right, &other), Ok(plus(whole)));
        }
    }

    #[test]
    fn photos_that_tell_nothing_are_refused_with_the_reason() {
        let good = reading(canon(), 0);
        let timeless = Reading {
            own: None,
            ..reading(fujifilm(), 0)
        };
        let nameless = reading(CameraKey::new(" ", None), 0);
        let later = reading(canon(), 500);
        assert_eq!(match_clock(&good, &later), Err(Mismatch::SameCamera));
        assert_eq!(match_clock(&good, &timeless), Err(Mismatch::NoTime(false)));
        assert_eq!(match_clock(&timeless, &good), Err(Mismatch::NoTime(true)));
        assert_eq!(
            match_clock(&good, &nameless),
            Err(Mismatch::NoCamera(false))
        );
        assert_eq!(match_clock(&nameless, &good), Err(Mismatch::NoCamera(true)));
        assert_eq!(
            match_clock(&nameless, &nameless),
            Err(Mismatch::NoCamera(true))
        );
        let ancient = reading(fujifilm(), -Correction::MOST - 1);
        assert_eq!(match_clock(&good, &ancient), Err(Mismatch::TooFarApart));
        // Two bodies of one model that do not say which is which.
        let without = |own| reading(CameraKey::new("X100", None), own);
        assert_eq!(
            match_clock(&without(0), &without(80)),
            Err(Mismatch::SameCamera)
        );
    }

    #[test]
    fn two_bodies_of_one_model_have_a_correction_each() {
        let other = CameraKey::new("X-T5", Some("4712"));
        let without = CameraKey::new("X-T5", None);
        let folder = Path::new("/p");
        let mut clocks = Clocks::default();
        clocks.set(folder, &fujifilm(), plus(80));
        assert_eq!(clocks.correction(folder, &fujifilm()), plus(80));
        assert_eq!(clocks.correction(folder, &other), Correction::NONE);
        assert_eq!(clocks.correction(folder, &without), Correction::NONE);
        let result = match_clock(&reading(fujifilm(), 80), &reading(other, 0));
        assert_eq!(result, Ok(plus(80)));
    }

    #[test]
    fn a_photo_without_a_time_or_a_camera_stays_as_it_is() {
        let mut clocks = Clocks::default();
        let unknown = CameraKey::default();
        assert_eq!(clocks.set(Path::new("/p"), &unknown, plus(80)), None);
        assert_eq!(clocks, Clocks::default());
        // Nor does it get the correction of a camera that is known.
        clocks.set(Path::new("/p"), &fujifilm(), plus(80));
        assert_eq!(clocks.set(Path::new("/p/a"), &unknown, plus(80)), None);
        assert_eq!(clocks.all(), [(Path::new("/p"), &fujifilm(), plus(80))]);
        for folder in ["/p", "/p/a"] {
            let correction = clocks.correction(Path::new(folder), &unknown);
            assert_eq!(correction, Correction::NONE);
        }
        // A camera is no time, however its clock is corrected.
        let timeless = Reading {
            camera: fujifilm(),
            correction: clocks.correction(Path::new("/p"), &fujifilm()),
            ..Reading::default()
        };
        assert_eq!(timeless.correction, plus(80));
        assert_eq!(timeless.time(), None);
        let good = reading(canon(), 0);
        assert_eq!(match_clock(&good, &timeless), Err(Mismatch::NoTime(false)));
    }

    #[test]
    fn the_correction_of_the_nearest_folder_counts() {
        let camera = fujifilm();
        let mut clocks = Clocks::default();
        clocks.set(Path::new("/p/wedding"), &camera, plus(80));
        let of = |clocks: &Clocks, folder: &str| clocks.correction(Path::new(folder), &camera);
        assert_eq!(of(&clocks, "/p/wedding"), plus(80));
        assert_eq!(of(&clocks, "/p/wedding/church/a"), plus(80));
        assert_eq!(of(&clocks, "/p"), Correction::NONE);
        assert_eq!(of(&clocks, "/p/wedding 2"), Correction::NONE);
        // The clock was set right before the evening.
        clocks.set(Path::new("/p/wedding/evening"), &camera, Correction::NONE);
        assert_eq!(of(&clocks, "/p/wedding/evening/a"), Correction::NONE);
        assert_eq!(of(&clocks, "/p/wedding/church"), plus(80));
        let nearest = clocks.nearest(Path::new("/p/wedding/church"), &camera);
        assert_eq!(nearest, Some((Path::new("/p/wedding"), plus(80))));
        assert_eq!(clocks.all().len(), 2);
    }

    #[test]
    fn a_correction_like_that_of_the_folder_outside_is_not_kept() {
        let camera = fujifilm();
        let (outer, inner) = (Path::new("/p"), Path::new("/p/a"));
        let mut clocks = Clocks::default();
        clocks.set(outer, &camera, plus(80));
        assert_eq!(clocks.set(inner, &camera, plus(80)), None);
        clocks.set(inner, &camera, plus(10));
        let step = clocks.set(inner, &camera, plus(80)).unwrap();
        assert_eq!((step.before, step.after), (Some(plus(10)), None));
        assert_eq!(clocks.all(), [(outer, &camera, plus(80))]);
        clocks.set(outer, &camera, Correction::NONE);
        assert_eq!(clocks, Clocks::default());
    }

    #[test]
    fn a_change_can_be_taken_back_and_done_again() {
        let camera = fujifilm();
        let folder = Path::new("/p");
        let mut clocks = Clocks::default();
        let first = clocks.set(folder, &camera, plus(80)).unwrap();
        let second = clocks.set(folder, &camera, plus(90)).unwrap();
        assert_eq!(
            (second.before, second.after),
            (Some(plus(80)), Some(plus(90)))
        );
        clocks.put(folder, &camera, second.before);
        assert_eq!(clocks.correction(folder, &camera), plus(80));
        clocks.put(folder, &camera, first.before);
        assert_eq!(clocks, Clocks::default());
        clocks.put(folder, &camera, first.after);
        assert_eq!(clocks.correction(folder, &camera), plus(80));
    }
}
