//! Quitting while ratings are still being saved.

use std::time::{Duration, Instant};

/// How long to wait before asking: for each change, and at least and at most.
const SAVE_TIME: Duration = Duration::from_millis(50);
const LIMITS: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(60));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quit {
    #[default]
    No,
    /// Closes by itself when everything is saved. `errors` is how many there
    /// were at the start.
    Saving { until: Instant, errors: usize },
    /// The time ran out with changes left.
    AskUnsaved { errors: usize },
    /// Some changes could not be saved.
    AskFailed,
    /// The window may close.
    Now,
}

impl Quit {
    /// Starts to quit, or to wait again. `pending` changes are not saved yet.
    pub fn request(&mut self, pending: usize, errors: usize, now: Instant) {
        let errors = match *self {
            Self::Now => return,
            Self::Saving { .. } => return,
            Self::AskUnsaved { errors } => errors,
            Self::No | Self::AskFailed => errors,
        };
        let count = u32::try_from(pending).unwrap_or(u32::MAX);
        let limit = SAVE_TIME.saturating_mul(count).clamp(LIMITS.0, LIMITS.1);
        *self = Self::Saving {
            until: now + limit,
            errors,
        };
        self.update(pending, errors, now);
    }

    /// Goes on when the changes are saved or the time has run out.
    pub fn update(&mut self, pending: usize, errors: usize, now: Instant) {
        let (until, before) = match *self {
            Self::Saving { until, errors } => (Some(until), errors),
            Self::AskUnsaved { errors } => (None, errors),
            Self::No | Self::AskFailed | Self::Now => return,
        };
        if pending == 0 {
            *self = if errors > before {
                Self::AskFailed
            } else {
                Self::Now
            };
        } else if until.is_some_and(|until| now >= until) {
            *self = Self::AskUnsaved { errors: before };
        }
    }

    pub fn is_open(self) -> bool {
        !matches!(self, Self::No | Self::Now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn with_nothing_to_save_it_closes_at_once() {
        let mut quit = Quit::No;
        // An error that has been on screen before does not count.
        quit.request(0, 3, Instant::now());
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn it_waits_until_everything_is_saved() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(8, 0, now);
        assert!(quit.is_open());
        quit.update(1, 0, now + SECOND);
        assert!(matches!(quit, Quit::Saving { .. }));
        quit.update(0, 0, now + 2 * SECOND);
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn it_asks_when_a_save_failed() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(8, 1, now);
        quit.update(3, 2, now);
        assert!(matches!(quit, Quit::Saving { .. }), "the others go on");
        quit.update(0, 2, now);
        assert_eq!(quit, Quit::AskFailed);
    }

    #[test]
    fn it_asks_when_the_time_runs_out_and_can_go_on_waiting() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(1, 0, now);
        quit.update(1, 0, now + 4 * SECOND);
        assert!(matches!(quit, Quit::Saving { .. }));
        quit.update(1, 0, now + 5 * SECOND);
        assert_eq!(quit, Quit::AskUnsaved { errors: 0 });
        quit.request(1, 1, now + 6 * SECOND);
        quit.update(1, 1, now + 10 * SECOND);
        assert!(matches!(quit, Quit::Saving { errors: 0, .. }));
        // What is saved while the question is open answers it.
        quit.update(1, 0, now + 12 * SECOND);
        quit.update(0, 0, now + 13 * SECOND);
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn many_changes_get_more_time() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(400, 0, now);
        quit.update(1, 0, now + 19 * SECOND);
        assert!(matches!(quit, Quit::Saving { .. }));
        let mut quit = Quit::No;
        quit.request(100_000, 0, now);
        quit.update(1, 0, now + 60 * SECOND);
        assert!(matches!(quit, Quit::AskUnsaved { .. }));
    }
}
