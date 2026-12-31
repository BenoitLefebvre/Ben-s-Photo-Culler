//! Quitting while files are being moved or ratings are still being saved.

use std::time::{Duration, Instant};

/// How long to wait before asking: for each change, and at least and at most.
const SAVE_TIME: Duration = Duration::from_millis(50);
const LIMITS: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(60));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quit {
    #[default]
    No,
    /// Files are being moved. Is that to be stopped? `errors` is how many there
    /// were at the start, here and below.
    AskFiles { errors: usize },
    /// Goes on by itself when no more files are being moved.
    Files { errors: usize },
    /// Closes by itself when everything is saved.
    Saving { until: Instant, errors: usize },
    /// The time ran out with changes left.
    AskUnsaved { errors: usize },
    /// Some changes could not be saved, or some photos not be moved.
    AskFailed,
    /// The window may close.
    Now,
}

/// What there is to wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Left {
    pub is_moving_files: bool,
    /// Changes that are not saved yet.
    pub pending: usize,
    /// All that went wrong so far.
    pub errors: usize,
}

impl Quit {
    /// Starts to quit, or to wait again.
    pub fn request(&mut self, left: Left, now: Instant) {
        let errors = match *self {
            Self::Now | Self::Saving { .. } | Self::AskFiles { .. } | Self::Files { .. } => return,
            Self::AskUnsaved { errors } => errors,
            Self::No | Self::AskFailed => left.errors,
        };
        if left.is_moving_files {
            *self = Self::AskFiles { errors };
        } else {
            self.save(errors, left, now);
        }
    }

    fn save(&mut self, errors: usize, left: Left, now: Instant) {
        let count = u32::try_from(left.pending).unwrap_or(u32::MAX);
        let limit = SAVE_TIME.saturating_mul(count).clamp(LIMITS.0, LIMITS.1);
        *self = Self::Saving {
            until: now + limit,
            errors,
        };
        self.update(left, now);
    }

    /// Waits for the files. Those who want them to stop say so to the library.
    pub fn wait_for_files(&mut self) {
        if let Self::AskFiles { errors } = *self {
            *self = Self::Files { errors };
        }
    }

    /// Goes on when what it waits for is done or the time has run out.
    pub fn update(&mut self, left: Left, now: Instant) {
        let (until, before) = match *self {
            Self::AskFiles { errors } | Self::Files { errors } => {
                if !left.is_moving_files {
                    self.save(errors, left, now);
                }
                return;
            }
            Self::Saving { until, errors } => (Some(until), errors),
            Self::AskUnsaved { errors } => (None, errors),
            Self::No | Self::AskFailed | Self::Now => return,
        };
        if left.pending == 0 {
            *self = if left.errors > before {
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

    fn left(pending: usize, errors: usize) -> Left {
        Left {
            is_moving_files: false,
            pending,
            errors,
        }
    }

    fn moving(pending: usize, errors: usize) -> Left {
        Left {
            is_moving_files: true,
            ..left(pending, errors)
        }
    }

    #[test]
    fn with_nothing_to_save_it_closes_at_once() {
        let mut quit = Quit::No;
        // An error that has been on screen before does not count.
        quit.request(left(0, 3), Instant::now());
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn it_waits_until_everything_is_saved() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(left(8, 0), now);
        assert!(quit.is_open());
        quit.update(left(1, 0), now + SECOND);
        assert!(matches!(quit, Quit::Saving { .. }));
        quit.update(left(0, 0), now + 2 * SECOND);
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn it_asks_when_a_save_failed() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(left(8, 1), now);
        quit.update(left(3, 2), now);
        assert!(matches!(quit, Quit::Saving { .. }), "the others go on");
        quit.update(left(0, 2), now);
        assert_eq!(quit, Quit::AskFailed);
    }

    #[test]
    fn it_asks_when_the_time_runs_out_and_can_go_on_waiting() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(left(1, 0), now);
        quit.update(left(1, 0), now + 4 * SECOND);
        assert!(matches!(quit, Quit::Saving { .. }));
        quit.update(left(1, 0), now + 5 * SECOND);
        assert_eq!(quit, Quit::AskUnsaved { errors: 0 });
        quit.request(left(1, 1), now + 6 * SECOND);
        quit.update(left(1, 1), now + 10 * SECOND);
        assert!(matches!(quit, Quit::Saving { errors: 0, .. }));
        // What is saved while the question is open answers it.
        quit.update(left(1, 0), now + 12 * SECOND);
        quit.update(left(0, 0), now + 13 * SECOND);
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn many_changes_get_more_time() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(left(400, 0), now);
        quit.update(left(1, 0), now + 19 * SECOND);
        assert!(matches!(quit, Quit::Saving { .. }));
        let mut quit = Quit::No;
        quit.request(left(100_000, 0), now);
        quit.update(left(1, 0), now + 60 * SECOND);
        assert!(matches!(quit, Quit::AskUnsaved { .. }));
    }

    #[test]
    fn it_asks_while_files_are_moved_and_then_saves() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(moving(3, 1), now);
        assert_eq!(quit, Quit::AskFiles { errors: 1 });
        quit.wait_for_files();
        // However long it takes.
        quit.update(moving(3, 1), now + 1000 * SECOND);
        assert_eq!(quit, Quit::Files { errors: 1 });
        quit.request(moving(3, 1), now + 1000 * SECOND);
        assert_eq!(quit, Quit::Files { errors: 1 }, "asked again");
        quit.update(left(3, 1), now + 1000 * SECOND);
        assert!(matches!(quit, Quit::Saving { errors: 1, .. }));
        quit.update(left(0, 1), now + 1001 * SECOND);
        assert_eq!(quit, Quit::Now);
    }

    #[test]
    fn files_that_were_not_moved_are_told_first() {
        let now = Instant::now();
        let mut quit = Quit::No;
        quit.request(moving(0, 1), now);
        quit.update(left(0, 2), now);
        assert_eq!(quit, Quit::AskFailed);
    }
}
