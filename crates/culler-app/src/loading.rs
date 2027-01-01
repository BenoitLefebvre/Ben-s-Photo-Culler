//! How far the wait for a sharp photo is, in percent. Most of it is a guess, from how
//! long the same has taken before: opening a file or decoding it tells nothing until it
//! is done. Where pieces arrive, they are counted.

use std::collections::HashMap;

use culler_core::{FileKind, PhotoId};

use crate::jobs::Area;
use crate::library::Look;

/// Shorter waits are not worth a mark that flickers. In seconds, as all times here.
const PATIENCE: f64 = 1.0 / 3.0;
/// How long a number stays at least.
const CALM: f64 = 0.25;
/// Where the number waits if it takes longer than usual.
const USUAL: f64 = 90.0;
/// More than this is not said before all is there.
const MOST: f64 = 99.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    /// The large image, as the camera or another app made it.
    Large,
    /// The large image of an edited RAW.
    Developed,
    /// A RAW is opened for its pieces.
    Opened,
    Piece,
    /// The image with every pixel.
    Whole,
}

/// What takes about as long each time, for each million pixels or each piece.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Work {
    pub step: Step,
    pub kind: FileKind,
    /// Empty if it is not a RAW: then it makes no difference.
    pub camera: String,
}

impl Work {
    /// Before the first one, on a Mac with an M4. `None` if it depends too much on how
    /// the file was saved.
    fn guess(&self) -> Option<f64> {
        let is_raw = self.kind == FileKind::Raw;
        let is_fuji = self.camera.to_lowercase().starts_with("fuji");
        Some(match (self.step, self.kind) {
            (Step::Developed, _) => 0.02,
            (Step::Opened, _) if is_fuji => 0.007,
            (Step::Opened, _) => 0.004,
            (Step::Piece, _) => 0.01,
            (Step::Large, _) if is_raw => 0.005,
            (Step::Whole, _) if is_raw => 0.03,
            (_, FileKind::Jpeg) => 0.01,
            (_, FileKind::Heif) => 0.02,
            _ => return None,
        })
    }
}

/// How long work has taken on this Mac, since the app was opened.
#[derive(Default)]
pub struct Times(HashMap<Work, f64>);

impl Times {
    fn of(&self, work: &Work) -> Option<f64> {
        self.0.get(work).copied().or_else(|| work.guess())
    }

    /// The last ones count most, as the Mac may have less to do now.
    fn learn(&mut self, work: Work, each: f64) {
        let before = self.0.get(&work).copied();
        let now = before.map_or(each, |before| (before + each) / 2.0);
        self.0.insert(work, now);
    }
}

/// Something to be done, and how much of it is there, in the same unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Need {
    pub work: Work,
    pub amount: f64,
    pub there: f64,
}

impl Need {
    fn is_done(&self) -> bool {
        self.there >= self.amount
    }
}

/// What is waited for. If it is something else, the number begins anew.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Target {
    pub photo: PhotoId,
    pub look: Look,
    /// Zoomed in, every pixel is needed.
    pub is_close: bool,
    /// The state of the photo, how many pixels are averaged, and which pieces.
    pub pieces: Option<(u64, u32, Area)>,
}

#[derive(Debug, Clone)]
pub(crate) struct Wanted {
    pub target: Target,
    /// Done side by side.
    pub first: Vec<Need>,
    /// Done when all of these are.
    pub then: Option<Need>,
    /// What is only for a closer look begins after this.
    pub rest: f64,
    /// Others are waited for besides, so the time it takes says nothing.
    pub is_one_of_many: bool,
}

/// What to say, and when to look again if nothing happens before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    /// It has taken long enough to be told.
    pub is_shown: bool,
    /// `None` if nobody can tell.
    pub percent: Option<u32>,
    pub again: Option<f64>,
}

/// For one photo on screen.
#[derive(Default)]
pub(crate) struct Loading(Option<Wait>);

struct Wait {
    target: Target,
    /// Since when anything was missing.
    since: f64,
    /// Since when this target is waited for, and how long that should take.
    began: f64,
    total: Option<f64>,
    /// How much of the last need was there then.
    there: f64,
    /// The number when more of it arrived. From then on, that is counted.
    counted_from: Option<f64>,
    percent: f64,
    /// What is on screen, and since when.
    said: Option<(u32, f64)>,
    started: Vec<Started>,
}

/// Work that goes on.
struct Started {
    work: Work,
    at: f64,
    there: f64,
}

impl Loading {
    /// To be called in each frame, also once all is there, or nothing is learned.
    /// `None` if nothing is waited for.
    pub fn update(
        &mut self,
        times: &mut Times,
        wanted: &Wanted,
        is_waiting: bool,
        now: f64,
    ) -> Option<Mark> {
        let (photo, look) = (wanted.target.photo, wanted.target.look);
        // What is known of another photo is of no use, and nobody saw the end of it.
        let before = self.0.take();
        let mut before =
            before.filter(|wait| (wait.target.photo, wait.target.look) == (photo, look));
        if let Some(wait) = &mut before {
            wait.learn(times, wanted, now);
        }
        if !is_waiting {
            return None;
        }
        let mut wait = match before {
            Some(wait) if wait.target == wanted.target => wait,
            before => Wait::new(before, wanted, now),
        };
        wait.start(wanted, now);
        if wait.total.is_none() {
            wait.total = wait.left(times, wanted, now);
            wait.began = now;
        }
        wait.advance(wanted, now);
        let mark = wait.mark(now);
        self.0 = Some(wait);
        Some(mark)
    }
}

impl Wait {
    /// Begins anew, but what goes on for the same photo is still known.
    fn new(before: Option<Self>, wanted: &Wanted, now: f64) -> Self {
        let (since, said, started) = before.map_or((now, None, Vec::new()), |wait| {
            (wait.since, wait.said, wait.started)
        });
        Self {
            target: wanted.target.clone(),
            since,
            began: now,
            total: None,
            there: wanted.then.as_ref().map_or(0.0, |need| need.there),
            counted_from: None,
            percent: 0.0,
            said,
            started,
        }
    }

    /// Notes how long it took what has ended, and forgets what is not wanted any more.
    fn learn(&mut self, times: &mut Times, wanted: &Wanted, now: f64) {
        let is_same = self.target == wanted.target;
        self.started.retain(|started| {
            let is_it = |need: &&Need| need.work == started.work;
            let first = wanted.first.iter().find(is_it);
            // Of another view, other pieces are missing.
            let then = wanted.then.as_ref().filter(is_it).filter(|_| is_same);
            let Some(need) = first.or(then) else {
                return false;
            };
            let (took, made) = (now - started.at, need.amount - started.there);
            if need.is_done() && !wanted.is_one_of_many && took > 0.0 && made > 0.0 {
                times.learn(started.work.clone(), took / made);
            }
            !need.is_done()
        });
    }

    /// Notes what has begun.
    fn start(&mut self, wanted: &Wanted, now: f64) {
        let is_next = wanted.first.iter().all(Need::is_done);
        let then = wanted.then.iter().filter(|_| is_next);
        for need in wanted.first.iter().chain(then) {
            let is_closer = !matches!(need.work.step, Step::Large | Step::Developed);
            let rest = if is_closer { wanted.rest } else { 0.0 };
            if !need.is_done() && self.started(need).is_none() {
                self.started.push(Started {
                    work: need.work.clone(),
                    at: now + rest,
                    there: need.there,
                });
            }
        }
    }

    fn started(&self, need: &Need) -> Option<&Started> {
        self.started.iter().find(|it| it.work == need.work)
    }

    /// How long all that is missing takes from now on. `None` if that is not known of
    /// some of it.
    fn left(&self, times: &Times, wanted: &Wanted, now: f64) -> Option<f64> {
        let left = |need: &Need| {
            if need.is_done() {
                return Some(0.0);
            }
            let all = times.of(&need.work)? * (need.amount - need.there);
            let over = self.started(need).map_or(0.0, |started| now - started.at);
            Some((all - over).max(0.0))
        };
        let mut longest = 0.0_f64;
        for need in &wanted.first {
            longest = longest.max(left(need)?);
        }
        let then = wanted.then.as_ref().map_or(Some(0.0), left)?;
        Some(longest + then)
    }

    fn advance(&mut self, wanted: &Wanted, now: f64) {
        let Some(total) = self.total else { return };
        let of_time = (now - self.began) / total.max(0.05) * USUAL;
        let arrived = wanted.then.as_ref().map_or(0.0, |need| {
            (need.there - self.there) / (need.amount - self.there).max(1.0)
        });
        if arrived > 0.0 && self.counted_from.is_none() {
            self.counted_from = Some(self.percent.max(of_time.min(USUAL)));
        }
        let percent = match self.counted_from {
            Some(from) => (from + (100.0 - from) * arrived).min(MOST),
            None => of_time.min(USUAL),
        };
        self.percent = self.percent.max(percent);
    }

    fn mark(&mut self, now: f64) -> Mark {
        let patience = PATIENCE - (now - self.since);
        if patience > 0.0 {
            return Mark {
                is_shown: false,
                percent: None,
                again: Some(patience),
            };
        }
        let mut mark = Mark {
            is_shown: true,
            percent: None,
            again: None,
        };
        if self.total.is_none() {
            return mark;
        }
        // Just below a whole number only by rounding, it is one.
        let percent = (self.percent + 1e-6).floor() as u32;
        let held = self
            .said
            .filter(|&(said, since)| said != percent && now - since < CALM);
        if let Some((said, since)) = held {
            mark.percent = Some(said);
            mark.again = Some(CALM - (now - since));
            return mark;
        }
        if self.said.is_none_or(|(said, _)| said != percent) {
            self.said = Some((percent, now));
        }
        mark.percent = Some(percent);
        // Else only something that arrives changes it, and that wakes the window.
        let moves = self.counted_from.is_none() && self.percent < USUAL;
        mark.again = moves.then_some(CALM);
        mark
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Rect, pos2};

    use super::*;

    fn work(step: Step) -> Work {
        Work {
            step,
            kind: FileKind::Raw,
            camera: "Canon EOS R5".into(),
        }
    }

    fn need(step: Step, amount: f64, there: f64) -> Need {
        Need {
            work: work(step),
            amount,
            there,
        }
    }

    fn target(photo: u32, left: f32) -> Target {
        let visible = Rect::from_min_max(pos2(left, 0.0), pos2(left + 0.3, 0.5));
        Target {
            photo: PhotoId(photo),
            look: Look::Edited,
            is_close: true,
            pieces: Some((1, 1, Area::of((8000, 5000), visible, 0))),
        }
    }

    /// Opened or not, and so many of 20 pieces.
    fn close(photo: u32, is_open: bool, pieces: u32) -> Wanted {
        let opened = if is_open { 50.0 } else { 0.0 };
        Wanted {
            target: target(photo, 0.0),
            first: vec![
                need(Step::Developed, 50.0, 50.0),
                need(Step::Opened, 50.0, opened),
            ],
            then: Some(need(Step::Piece, 20.0, pieces.into())),
            rest: 0.0,
            is_one_of_many: false,
        }
    }

    /// One second to open, and one for 20 pieces.
    fn known() -> Times {
        let mut times = Times::default();
        times.learn(work(Step::Opened), 0.02);
        times.learn(work(Step::Piece), 0.05);
        times.learn(work(Step::Whole), 0.04);
        times
    }

    fn percent(mark: Option<Mark>) -> u32 {
        let mark = mark.expect("nothing is waited for");
        assert!(mark.is_shown);
        mark.percent.expect("no number")
    }

    #[test]
    fn a_short_wait_is_not_told() {
        let (mut loading, mut times) = (Loading::default(), known());
        let wanted = close(1, false, 0);
        let mark = loading.update(&mut times, &wanted, true, 5.0).unwrap();
        assert!(!mark.is_shown);
        assert!((mark.again.unwrap() - PATIENCE).abs() < 0.001);
        let mark = loading.update(&mut times, &wanted, true, 5.3).unwrap();
        assert!(!mark.is_shown);
        assert_eq!(percent(loading.update(&mut times, &wanted, true, 5.5)), 22);
        assert_eq!(loading.update(&mut times, &wanted, false, 5.6), None);
        // The next wait is a new one.
        let mark = loading.update(&mut times, &wanted, true, 9.0).unwrap();
        assert!(!mark.is_shown);
    }

    #[test]
    fn it_follows_the_usual_time_and_waits_if_that_is_over() {
        let (mut loading, mut times) = (Loading::default(), known());
        let wanted = close(1, false, 0);
        loading.update(&mut times, &wanted, true, 0.0);
        let mut before = 0;
        for frame in 4..400 {
            let now = f64::from(frame) * 0.1;
            let mark = loading.update(&mut times, &wanted, true, now);
            let percent = percent(mark);
            assert!(percent >= before);
            before = percent;
            if now > 2.5 {
                assert_eq!(percent, 90);
                // Nothing changes by itself any more.
                assert_eq!(mark.unwrap().again, None);
            }
        }
    }

    #[test]
    fn pieces_are_counted_once_they_arrive() {
        let (mut loading, mut times) = (Loading::default(), known());
        loading.update(&mut times, &close(1, false, 0), true, 0.0);
        loading.update(&mut times, &close(1, true, 0), true, 0.5);
        let mut at =
            |pieces, now| percent(loading.update(&mut times, &close(1, true, pieces), true, now));
        let start = at(0, 1.0);
        assert_eq!(start, 45);
        assert_eq!(at(10, 1.3), 79);
        // Time alone moves nothing now.
        assert_eq!(at(10, 30.0), 79);
        assert_eq!(at(19, 31.0), 97);
        assert_eq!(at(20, 32.0), 99, "not before it is on screen");
    }

    #[test]
    fn only_what_is_missing_counts_for_a_moved_view() {
        let (mut loading, mut times) = (Loading::default(), known());
        loading.update(&mut times, &close(1, true, 0), true, 0.0);
        assert!(percent(loading.update(&mut times, &close(1, true, 15), true, 0.6)) > 75);
        let moved = |pieces| Wanted {
            target: target(1, 0.5),
            ..close(1, true, pieces)
        };
        // It is still the same wait, so the mark does not go.
        assert_eq!(
            percent(loading.update(&mut times, &moved(10), true, 1.0)),
            0
        );
        let half = percent(loading.update(&mut times, &moved(15), true, 1.3));
        assert!((76..79).contains(&half), "{half}");
    }

    #[test]
    fn a_moved_view_knows_how_long_the_file_is_being_opened() {
        let (mut loading, mut times) = (Loading::default(), known());
        loading.update(&mut times, &close(1, false, 0), true, 0.0);
        let moved = Wanted {
            target: target(1, 0.5),
            ..close(1, false, 0)
        };
        loading.update(&mut times, &moved, true, 0.9);
        // 1.1 s are left, and half of them over.
        assert_eq!(percent(loading.update(&mut times, &moved, true, 1.45)), 45);
    }

    #[test]
    fn it_changes_only_a_few_times_a_second() {
        let (mut loading, mut times) = (Loading::default(), known());
        let wanted = close(1, false, 0);
        let mut said = Vec::new();
        for frame in 0..120 {
            let now = f64::from(frame) / 60.0;
            let mark = loading.update(&mut times, &wanted, true, now).unwrap();
            assert!(mark.again.is_none_or(|again| again > 0.0 && again < 0.4));
            if mark.is_shown {
                said.push(mark.percent);
            }
        }
        said.dedup();
        assert!((5..=8).contains(&said.len()), "{said:?}");
    }

    #[test]
    fn a_number_held_back_is_said_later() {
        let (mut loading, mut times) = (Loading::default(), known());
        loading.update(&mut times, &close(1, true, 0), true, 0.0);
        loading.update(&mut times, &close(1, true, 5), true, 0.5);
        let mark = loading.update(&mut times, &close(1, true, 10), true, 0.6);
        assert!((mark.unwrap().again.unwrap() - 0.15).abs() < 0.001);
        let later = loading.update(&mut times, &close(1, true, 10), true, 0.76);
        assert!(percent(later) > percent(mark));
        assert_eq!(later.unwrap().again, None);
    }

    /// Opens photo `id` in `open` seconds, and then makes its pieces in `pieces`.
    fn watch(times: &mut Times, id: u32, start: f64, open: f64, pieces: f64) {
        let mut loading = Loading::default();
        loading.update(times, &close(id, false, 0), true, start);
        loading.update(times, &close(id, true, 0), true, start + open);
        let end = start + open + pieces;
        assert_eq!(
            loading.update(times, &close(id, true, 20), false, end),
            None
        );
    }

    #[test]
    fn it_learns_from_the_last_photos() {
        let mut times = Times::default();
        watch(&mut times, 1, 0.0, 4.0, 4.0);
        let mut loading = Loading::default();
        loading.update(&mut times, &close(2, false, 0), true, 100.0);
        let mark = loading.update(&mut times, &close(2, false, 0), true, 104.0);
        assert_eq!(percent(mark), 45);
        // Another camera has times of its own.
        let mut other = close(3, false, 0);
        for need in other.first.iter_mut().chain(&mut other.then) {
            need.work.camera = "Canon EOS R6".into();
        }
        let mut loading = Loading::default();
        loading.update(&mut times, &other, true, 200.0);
        let mark = loading.update(&mut times, &other, true, 204.0);
        assert_eq!(percent(mark), 90);
        // The last one counts half.
        watch(&mut times, 4, 300.0, 2.0, 2.0);
        assert!((times.of(&work(Step::Opened)).unwrap() - 0.06).abs() < 0.001);
        assert!((times.of(&work(Step::Piece)).unwrap() - 0.15).abs() < 0.001);
    }

    #[test]
    fn nothing_is_learned_from_what_did_not_end() {
        let mut times = known();
        let before = times.0.clone();
        let mut loading = Loading::default();
        loading.update(&mut times, &close(1, false, 0), true, 0.0);
        // A message took its place.
        loading.update(&mut times, &close(1, false, 0), false, 0.1);
        loading.update(&mut times, &close(1, true, 0), true, 50.0);
        // The next photo, of which all is there.
        loading.update(&mut times, &close(2, true, 20), false, 50.1);
        // Zoomed out while pieces were made.
        loading.update(&mut times, &close(3, true, 0), true, 60.0);
        let mut out = close(3, true, 20);
        out.target.pieces = None;
        loading.update(&mut times, &out, false, 60.1);
        // Side by side with others.
        for (is_open, pieces, now) in [(false, 0, 70.0), (true, 0, 79.0), (true, 20, 99.0)] {
            let mut one = close(4, is_open, pieces);
            one.is_one_of_many = true;
            loading.update(&mut times, &one, pieces == 0, now);
        }
        assert_eq!(times.0, before);
    }

    #[test]
    fn what_begins_later_is_not_counted_before() {
        let (mut loading, mut times) = (Loading::default(), known());
        let whole = |rest, there| Wanted {
            target: target(1, 0.0),
            first: Vec::new(),
            then: Some(need(Step::Whole, 50.0, there)),
            rest,
            is_one_of_many: false,
        };
        loading.update(&mut times, &whole(0.5, 0.0), true, 0.0);
        let mark = loading.update(&mut times, &whole(0.0, 0.0), true, 1.25);
        assert_eq!(percent(mark), 45);
        loading.update(&mut times, &whole(0.0, 50.0), false, 2.5);
        // It took 2 s, as before.
        assert!((times.of(&work(Step::Whole)).unwrap() - 0.04).abs() < 0.001);
    }

    #[test]
    fn without_any_idea_there_is_no_number() {
        let (mut loading, mut times) = (Loading::default(), Times::default());
        let mut wanted = Wanted {
            target: target(1, 0.0),
            first: Vec::new(),
            then: Some(need(Step::Whole, 50.0, 0.0)),
            rest: 0.0,
            is_one_of_many: false,
        };
        wanted.then.as_mut().unwrap().work.kind = FileKind::Psd;
        loading.update(&mut times, &wanted, true, 0.0);
        let mark = loading.update(&mut times, &wanted, true, 1.0).unwrap();
        assert_eq!(
            (mark.is_shown, mark.percent, mark.again),
            (true, None, None)
        );
        wanted.then.as_mut().unwrap().there = 50.0;
        loading.update(&mut times, &wanted, false, 2.0);
        // Now there is one.
        let wait = |there| Wanted {
            target: target(2, 0.0),
            then: wanted.then.clone().map(|need| Need { there, ..need }),
            ..wanted.clone()
        };
        loading.update(&mut times, &wait(0.0), true, 10.0);
        assert_eq!(
            percent(loading.update(&mut times, &wait(0.0), true, 11.0)),
            45
        );
    }
}
