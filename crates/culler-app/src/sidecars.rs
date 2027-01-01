//! Loads sidecars and saves ratings and labels to them, in the background.

mod disk;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use culler_core::PhotoId;
use culler_xmp::{Change, Label, Rating, XmpData};

#[cfg(test)]
pub(crate) use disk::Step as SaveStep;
use disk::{Problem, Step, Written};

use crate::files::Seen;

/// Time limits, shorter or longer in tests.
#[derive(Clone, Copy)]
struct Limits {
    /// How long dropping the store waits without any save finishing, as on a
    /// drive that no longer answers.
    drop_stalled: Duration,
    /// How long dropping the store waits in all.
    drop_total: Duration,
    /// How long a sidecar must have been without a byte to count as empty.
    /// Until then, another app may be about to write it.
    empty_age: Duration,
}

const LIMITS: Limits = Limits {
    drop_stalled: Duration::from_secs(10),
    drop_total: Duration::from_secs(60),
    empty_age: Duration::from_secs(10),
};

/// What happened to the sidecar at `path`.
///
/// Every `save` returns a number, which rises across the store. The `change`
/// of an event is the newest change to this path that was settled, that is
/// saved or given up, when the event was sent. The event covers all changes to
/// the path up to that one. It is 0 if there was none.
///
/// # How to follow the events
///
/// For each path keep the values on screen, the *confirmed* values, and the
/// number of the newest change. A key press changes the values on screen,
/// calls `save` and keeps the returned number. An event is *outdated* if its
/// `change` is less than that number: the result of the newest change is
/// still to come.
///
/// At first nothing is confirmed. Call `load`, and do not `save` a rating or
/// label of the photo until the answer has arrived: only then is it known what
/// a failure has to go back to, and whose sidecar it is.
///
/// Then, in the order the events arrive:
///
/// - `Loaded`: the data is confirmed. Unless outdated, show it.
/// - `Saved`: nothing to change on screen. Keep the message of an earlier
///   failure visible until the user has read it.
/// - `Foreign`: nothing was written, because the sidecar belongs to another
///   photo by now. Every change to this path not reported yet is still to be
///   saved, to another sidecar. Do this even if outdated: the result of the
///   newer changes then concerns a path no longer in use.
/// - `Failed`: show the message even if outdated, since it is not repeated.
///   If there is `on_disk`, it is confirmed. Unless outdated, show the
///   confirmed values.
///
/// So an outdated event never changes what is on screen, but what it confirms
/// must be kept: a later `Failed` may have to go back to it.
///
/// Match events by path. Ids start again with every scan, so the `id`, which
/// is the one passed to `load` or to the latest `save`, may be out of date.
///
/// # What the store promises
///
/// - Changes to one path are saved in the order of the calls. The result is
///   sent once no newer change to that path is waiting, so several calls can
///   share one result.
/// - A success is `Loaded` with the new content, which includes changes by
///   other apps, directly followed by `Saved`.
/// - Before anything is replaced, the owner is checked on the very content that
///   is replaced. If it is another photo, the result is one `Foreign`, unless a
///   newer change to the path is waiting: then both are tried together.
/// - Nothing is written for a photo that is no longer there. That is a failure.
/// - A failure is one `Failed`. If the file cannot be read any more but was
///   read or saved since the last result, a `Loaded` with that content, and
///   the same number, comes directly before it.
/// - If an earlier change failed and a later one to another property was
///   saved, the result is `Failed`, and `on_disk` includes the later one.
/// - Each `load` is answered by `Loaded` or `Failed`. While a change to that
///   path is waiting, the answer waits too, so it is never older than a
///   result sent before it.
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarEvent {
    Loaded {
        path: PathBuf,
        id: PhotoId,
        change: u64,
        /// The content of the sidecar. It is empty if the file is missing, or
        /// has been without a byte for 10 seconds.
        data: XmpData,
        /// The state of the file with this content, if there is one.
        seen: Option<Seen>,
        /// For a save, what was in the sidecar before it. If several share this
        /// result, before the first, unless another app wrote to it in between:
        /// then that.
        before_save: Option<Box<XmpData>>,
    },
    /// Everything asked for is in the file.
    Saved {
        path: PathBuf,
        id: PhotoId,
        change: u64,
    },
    /// The sidecar belongs to another photo, so the changes are not in it.
    Foreign {
        path: PathBuf,
        id: PhotoId,
        change: u64,
    },
    /// The sidecar could not be read, or a change is not in the file.
    Failed {
        path: PathBuf,
        id: PhotoId,
        change: u64,
        /// A sentence for the user, naming the file.
        message: String,
        /// The content of the sidecar after the failure, or `None` if it
        /// cannot be read.
        on_disk: Option<XmpData>,
        /// As for `Loaded`.
        seen: Option<Seen>,
        /// The same, if there is `on_disk`.
        before_save: Option<Box<XmpData>>,
        /// What of the change was left out because the file did not say what was
        /// expected: see `save_if`. Nothing else has failed if `message` says so.
        overtaken: Change,
    },
}

/// What a sidecar has to say for a change to be made, for the rating, the label or
/// both, as a `Change` would say it. `None` is for whatever it says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Expected {
    pub rating: Option<Option<Rating>>,
    pub label: Option<Option<Option<Label>>>,
}

impl Expected {
    /// `change` in two parts: what may be written over `found`, and what may not.
    fn split(&self, change: &Change, found: &XmpData) -> (Change, Change) {
        let (mut change, mut left_out) = (change.clone(), Change::default());
        if self.rating.is_some_and(|rating| rating != found.rating) {
            left_out.rating = change.rating.take();
        }
        let label = (found.label.is_some() || found.label_cleared).then(|| found.label.clone());
        if self
            .label
            .as_ref()
            .is_some_and(|expected| *expected != label)
        {
            left_out.label = change.label.take();
        }
        (change, left_out)
    }

    /// Only for what `change` changes.
    fn of(mut self, change: &Change) -> Self {
        self.rating = self.rating.filter(|_| change.rating.is_some());
        self.label = self.label.filter(|_| change.label.is_some());
        self
    }

    /// Both in one, where `newer` comes with the change `change`.
    fn merged(&self, newer: &Self, change: &Change) -> Self {
        Self {
            rating: match change.rating {
                Some(_) => newer.rating,
                None => self.rating,
            },
            label: match change.label {
                Some(_) => newer.label.clone(),
                None => self.label.clone(),
            },
        }
    }
}

/// The photo that a sidecar is to be saved for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// The photo's main file. Once it is gone from there, nothing is saved.
    pub photo: PathBuf,
    /// Of the photo's main file. A new sidecar is marked with it.
    pub extension: String,
    /// The extensions of all its files. A sidecar that names any other one is
    /// left alone. Empty if the name of the sidecar says whose it is, so that
    /// the content does not matter.
    pub accepted: Vec<String>,
    /// `NAME.xmp`, if nobody knows whose it is because it could not be read. While it
    /// is there, no new sidecar is made for the photo.
    pub unreadable: Option<PathBuf>,
}

impl Owner {
    /// Whether a sidecar with this content belongs to the photo.
    pub fn owns(&self, data: &XmpData) -> bool {
        let named = data.sidecar_for_extension.as_deref().unwrap_or_default();
        named.is_empty()
            || self.accepted.is_empty()
            || self.accepted.iter().any(|e| e.eq_ignore_ascii_case(named))
    }
}

/// Reads and writes sidecars on two threads of its own, one for each, so that
/// loading a folder never delays a save. `load` and `save` never wait for a
/// drive.
///
/// Create one store and keep it as long as the app runs: it can put changes to
/// one file in order only if they all go through it.
///
/// Always name a sidecar by the path the folder scan gave, never by another
/// spelling of it, such as other upper case, other accents or a way through a
/// link. The store would take it for another file.
///
/// # Dropping
///
/// Dropping the store blocks until the waiting saves are done. It gives up
/// after 10 seconds in which no save finished, and after 60 seconds in any
/// case. Saves still waiting then go on only while the process runs, and are
/// lost when it ends. To tell the user about them, call `flush` first, away
/// from the UI thread.
pub struct SidecarStore {
    shared: Arc<Shared>,
    limits: Limits,
}

impl SidecarStore {
    /// # Panics
    ///
    /// If `events` is a bounded channel: a full one would block the callers.
    pub fn new(events: Sender<SidecarEvent>) -> Self {
        Self::with_hook(events, LIMITS, |_, _| {})
    }

    #[cfg(test)]
    pub(crate) fn with_pause(
        events: Sender<SidecarEvent>,
        pause: impl Fn(Step, &Path) + Send + Sync + 'static,
    ) -> Self {
        Self::with_hook(events, LIMITS, pause)
    }

    fn with_hook(
        events: Sender<SidecarEvent>,
        limits: Limits,
        hook: impl Fn(Step, &Path) + Send + Sync + 'static,
    ) -> Self {
        assert!(events.capacity().is_none(), "the channel must be unbounded");
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            events,
            hook: Box::new(hook),
            empty_age: limits.empty_age,
        });
        for run in [Shared::write_sidecars, Shared::load_sidecars] {
            let shared = Arc::clone(&shared);
            thread::spawn(move || run(&shared));
        }
        Self { shared, limits }
    }

    /// Reads the sidecar at `path`.
    pub fn load(&self, id: PhotoId, path: PathBuf) {
        self.shared.lock().loads.push_back((id, path));
        self.shared.changed.notify_all();
    }

    /// Saves `change` to the sidecar at `path`, if it belongs to `owner`, and
    /// returns the number of the change.
    ///
    /// An empty change is ignored: nothing is written, no event is sent, and
    /// the number is that of the newest earlier change to the path, or 0.
    pub fn save(&self, id: PhotoId, path: PathBuf, owner: Owner, change: Change) -> u64 {
        self.save_if(id, path, owner, change, Expected::default())
    }

    /// The same, but each part of `change` is written only if the sidecar says what is
    /// `expected` for it at the moment it is replaced. If not, another app has changed
    /// it since, and the result is a `Failed` that names the part as `overtaken`. A
    /// newer change of the same part to this path is bound by its own `expected` alone.
    pub fn save_if(
        &self,
        id: PhotoId,
        path: PathBuf,
        owner: Owner,
        change: Change,
        expected: Expected,
    ) -> u64 {
        let expected = expected.of(&change);
        let mut state = self.shared.lock();
        if change == Change::default() {
            return state.newest_change(&path);
        }
        if state.loading.as_ref() == Some(&path) {
            state.loading = None;
        }
        state.last_change += 1;
        let number = state.last_change;
        if let Some(waiting) = state.saves.get_mut(&path) {
            waiting.id = id;
            waiting.number = number;
            waiting.owner = owner;
            waiting.expected = waiting.expected.merged(&expected, &change);
            waiting.change = merged(&waiting.change, &change);
        } else {
            state.queue.push_back(path.clone());
            state.saves.insert(
                path,
                Save {
                    id,
                    number,
                    owner,
                    change,
                    expected,
                    failed: None,
                    unreported: None,
                },
            );
        }
        drop(state);
        self.shared.changed.notify_all();
        number
    }

    /// Makes dropping the store not wait for the saves that are left, for when
    /// that was done already.
    pub fn stop_waiting(&mut self) {
        self.limits.drop_total = Duration::ZERO;
    }

    /// Waits until every save has succeeded or failed and its events are
    /// sent. Returns false if some are still waiting after `timeout`.
    pub fn flush(&self, timeout: Duration) -> bool {
        let state = self.shared.lock();
        let (state, _) = self
            .shared
            .changed
            .wait_timeout_while(state, timeout, |state| state.is_saving())
            .unwrap_or_else(PoisonError::into_inner);
        !state.is_saving()
    }
}

impl Drop for SidecarStore {
    fn drop(&mut self) {
        let start = Instant::now();
        let mut state = self.shared.lock();
        state.closing = true;
        self.shared.changed.notify_all();
        while state.is_saving() {
            let finished = state.finished;
            let left = self.limits.drop_total.saturating_sub(start.elapsed());
            let (next, timeout) = self
                .shared
                .changed
                .wait_timeout_while(state, left.min(self.limits.drop_stalled), |state| {
                    state.is_saving() && state.finished == finished
                })
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            if timeout.timed_out() {
                break;
            }
        }
    }
}

type Hook = Box<dyn Fn(Step, &Path) + Send + Sync>;

struct Shared {
    /// Never held while a file is accessed. Events are sent under it, so that
    /// their order is the order of what they report.
    state: Mutex<State>,
    changed: Condvar,
    events: Sender<SidecarEvent>,
    hook: Hook,
    empty_age: Duration,
}

#[derive(Default)]
struct State {
    /// The keys of `saves`, oldest first.
    queue: VecDeque<PathBuf>,
    saves: HashMap<PathBuf, Save>,
    writing: Option<Writing>,
    /// The number of the last change to any path.
    last_change: u64,
    /// For each path, the newest change that was saved or given up.
    settled: HashMap<PathBuf, u64>,
    /// The number of writes done, successful or not.
    finished: u64,
    loads: VecDeque<(PhotoId, PathBuf)>,
    /// Loads of paths that are being saved.
    held_loads: Vec<(PhotoId, PathBuf)>,
    /// The file being read, unless a save has made the reading outdated.
    loading: Option<PathBuf>,
    closing: bool,
}

impl State {
    fn is_saving(&self) -> bool {
        self.writing.is_some() || !self.saves.is_empty()
    }

    /// The number of the newest change to `path` being written or waiting.
    fn unsettled_change(&self, path: &Path) -> Option<u64> {
        let waiting = self.saves.get(path).map(|save| save.number);
        let writing = self.writing.as_ref().filter(|w| w.path == path);
        waiting.or(writing.map(|w| w.number))
    }

    fn settled_change(&self, path: &Path) -> u64 {
        self.settled.get(path).copied().unwrap_or(0)
    }

    /// Queues the loads that waited for a save of `path`.
    fn resume_loads(&mut self, path: &Path) {
        let held = self.held_loads.extract_if(.., |(_, held)| held == path);
        let held: Vec<_> = held.collect();
        self.loads.extend(held);
    }

    fn newest_change(&self, path: &Path) -> u64 {
        self.unsettled_change(path)
            .unwrap_or_else(|| self.settled_change(path))
    }
}

/// The save in progress.
struct Writing {
    path: PathBuf,
    number: u64,
}

/// The changes to one path that wait to be saved.
struct Save {
    id: PhotoId,
    /// The number of the newest of them.
    number: u64,
    owner: Owner,
    change: Change,
    /// What the file has to say for it.
    expected: Expected,
    failed: Option<Failed>,
    /// The content of the file after the previous save, not yet reported.
    unreported: Option<Written>,
}

impl Written {
    /// With what was there before all of it, if `earlier` was not reported.
    fn after(mut self, earlier: Option<&Self>) -> Self {
        if let Some(earlier) = earlier.filter(|it| it.content.0 == self.before_save) {
            self.before_save = earlier.before_save.clone();
        }
        self
    }
}

/// Earlier changes to the path that could not be saved, not yet reported.
struct Failed {
    change: Change,
    message: String,
    /// The part of `change` that was left out because of what the file said.
    overtaken: Change,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, event: SidecarEvent) {
        // Without a receiver nobody is interested; saving goes on.
        let _ = self.events.send(event);
    }

    fn write_sidecars(&self) {
        let mut state = self.lock();
        loop {
            let next = state.queue.pop_front();
            let Some((path, save)) = next.and_then(|path| state.saves.remove_entry(&path)) else {
                if state.closing {
                    return;
                }
                state = self.wait(state);
                continue;
            };
            state.writing = Some(Writing {
                path: path.clone(),
                number: save.number,
            });
            drop(state);

            let hook = |step| (self.hook)(step, &path);
            let result = guarded(|| {
                let change = (&save.change, &save.expected);
                disk::save(&path, &save.owner, change, self.empty_age, &hook)
            });
            if matches!(result, Err(Problem::Foreign)) {
                state = self.lock();
                self.leave_alone(&mut state, path, save);
                continue;
            }
            let (on_disk, failed) = match result {
                Ok((written, left_out)) => {
                    let failed = save.failed.and_then(|f| f.without(&save.change));
                    let failed = match (failed, left_out == Change::default()) {
                        (failed, true) => failed,
                        (Some(earlier), false) => Some(Failed {
                            change: merged(&earlier.change, &left_out),
                            message: earlier.message,
                            overtaken: merged(&earlier.overtaken, &left_out),
                        }),
                        (None, false) => Some(Failed {
                            change: left_out.clone(),
                            message: message(
                                "The change to",
                                &path,
                                "was not saved",
                                &Problem::Overtaken,
                            ),
                            overtaken: left_out,
                        }),
                    };
                    (Some(written), failed)
                }
                Err(problem) => {
                    // What another app was faster than keeps that reason, unless a
                    // newer change of the same part has failed now.
                    let earlier = save.failed.unwrap_or_else(|| Failed {
                        change: Change::default(),
                        message: String::new(),
                        overtaken: Change::default(),
                    });
                    let mut overtaken = earlier.overtaken;
                    overtaken.rating = overtaken.rating.filter(|_| save.change.rating.is_none());
                    overtaken.label = overtaken.label.filter(|_| save.change.label.is_none());
                    let failed = Failed {
                        change: merged(&earlier.change, &save.change),
                        message: message(
                            "The change to",
                            match &problem {
                                Problem::Shared(shared, _) => shared,
                                _ => &path,
                            },
                            "was not saved",
                            &problem,
                        ),
                        overtaken,
                    };
                    let content = guarded(|| disk::read(&path, self.empty_age)).ok();
                    // This save has changed nothing of it.
                    let on_disk = content.map(|content| Written {
                        before_save: content.0.clone(),
                        content,
                    });
                    (on_disk, Some(failed))
                }
            };
            let on_disk = on_disk.map(|it| it.after(save.unreported.as_ref()));

            state = self.lock();
            state.writing = None;
            state.finished += 1;
            state.settled.insert(path.clone(), save.number);
            if let Some(newer) = state.saves.get_mut(&path) {
                newer.failed = failed;
                newer.unreported = on_disk.or(save.unreported);
            } else {
                self.report(
                    &path,
                    save.id,
                    save.number,
                    on_disk,
                    save.unreported,
                    failed,
                );
                state.resume_loads(&path);
            }
            self.changed.notify_all();
        }
    }

    /// Ends a save that found another photo's sidecar.
    fn leave_alone(&self, state: &mut State, path: PathBuf, save: Save) {
        state.writing = None;
        state.finished += 1;
        if let Some(newer) = state.saves.get_mut(&path) {
            newer.expected = save.expected.merged(&newer.expected, &newer.change);
            newer.change = merged(&save.change, &newer.change);
            newer.failed = save.failed;
            newer.unreported = save.unreported;
        } else {
            state.settled.insert(path.clone(), save.number);
            self.send(SidecarEvent::Foreign {
                path: path.clone(),
                id: save.id,
                change: save.number,
            });
            state.resume_loads(&path);
        }
        self.changed.notify_all();
    }

    /// Sends the result of all changes to `path` up to number `change`.
    fn report(
        &self,
        path: &Path,
        id: PhotoId,
        change: u64,
        on_disk: Option<Written>,
        unreported: Option<Written>,
        failed: Option<Failed>,
    ) {
        let path = path.to_owned();
        let loaded = |written: Written| SidecarEvent::Loaded {
            path: path.clone(),
            id,
            change,
            data: written.content.0,
            seen: written.content.1,
            before_save: Some(Box::new(written.before_save)),
        };
        if let Some(Failed {
            message, overtaken, ..
        }) = failed
        {
            if on_disk.is_none()
                && let Some(data) = unreported
            {
                self.send(loaded(data));
            }
            let (content, before_save) = on_disk
                .map(|it| (it.content, Box::new(it.before_save)))
                .unzip();
            let (on_disk, seen) = content.unzip();
            self.send(SidecarEvent::Failed {
                path,
                id,
                change,
                message,
                on_disk,
                seen: seen.flatten(),
                before_save,
                overtaken,
            });
        } else {
            if let Some(data) = on_disk {
                self.send(loaded(data));
            }
            self.send(SidecarEvent::Saved { path, id, change });
        }
    }

    fn load_sidecars(&self) {
        let mut state = self.lock();
        loop {
            if state.closing {
                return;
            }
            let Some((id, path)) = state.loads.pop_front() else {
                state = self.wait(state);
                continue;
            };
            if state.unsettled_change(&path).is_some() {
                state.held_loads.push((id, path));
                continue;
            }
            state.loading = Some(path.clone());
            drop(state);

            let hook = |step| (self.hook)(step, &path);
            let result = guarded(|| disk::load(&path, self.empty_age, &hook));

            state = self.lock();
            if state.loading.take().is_none() {
                // A save came in between, so read again after it.
                state.loads.push_front((id, path));
                continue;
            }
            let change = state.settled_change(&path);
            self.send(match result {
                Ok((data, seen)) => SidecarEvent::Loaded {
                    path,
                    id,
                    change,
                    data,
                    seen,
                    before_save: None,
                },
                Err(problem) => SidecarEvent::Failed {
                    message: message("", &path, "could not be read", &problem),
                    path,
                    id,
                    change,
                    on_disk: None,
                    seen: None,
                    before_save: None,
                    overtaken: Change::default(),
                },
            });
        }
    }
}

impl Failed {
    /// What is still missing after `saved` has been saved.
    fn without(mut self, saved: &Change) -> Option<Self> {
        if saved.rating.is_some() {
            self.change.rating = None;
        }
        if saved.label.is_some() {
            self.change.label = None;
        }
        self.overtaken.rating = self
            .overtaken
            .rating
            .filter(|_| self.change.rating.is_some());
        self.overtaken.label = self.overtaken.label.filter(|_| self.change.label.is_some());
        (self.change != Change::default()).then_some(self)
    }
}

/// Both changes in one. Where they differ, `newer` counts.
fn merged(older: &Change, newer: &Change) -> Change {
    Change {
        rating: newer.rating.or(older.rating),
        label: newer.label.clone().or_else(|| older.label.clone()),
    }
}

/// Turns a panic into a failure of this one file. Without this, the thread
/// would end and later saves would wait forever.
fn guarded<T>(work: impl FnOnce() -> Result<T, Problem>) -> Result<T, Problem> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or(Err(Problem::Internal))
}

/// The bytes of a sidecar, if they can be read and are not too many for one.
pub(crate) fn bytes_of(path: &Path) -> Option<Vec<u8>> {
    disk::read_all(&File::open(path).ok()?).ok()
}

fn message(before: &str, path: &Path, after: &str, problem: &Problem) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let sentence = format!("{before} “{name}” {after}: {}.", problem.reason());
    sentence.trim_start().to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crossbeam_channel::{Receiver, bounded, unbounded};
    use culler_xmp::{Label, Rating};
    use tempfile::TempDir;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);
    const PATIENT: Limits = Limits {
        drop_stalled: LIMIT,
        drop_total: LIMIT,
        empty_age: LIMIT,
    };
    const ID: PhotoId = PhotoId(1);

    fn owner() -> Owner {
        Owner {
            // Any file that is there. The folders of the tests stay easy to count.
            photo: concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").into(),
            extension: "CR3".into(),
            accepted: vec!["CR3".into(), "jpg".into()],
            unreadable: None,
        }
    }

    /// A sidecar of one star that belongs to a file with this extension.
    fn owned_by(extension: &str) -> Vec<u8> {
        culler_xmp::apply(None, &rate(1), "2026", extension).unwrap()
    }

    fn rate(stars: u8) -> Change {
        Change {
            rating: Some(Rating::Stars(stars)),
            label: None,
        }
    }

    fn set_label(label: Label) -> Change {
        Change {
            rating: None,
            label: Some(Some(label)),
        }
    }

    /// A store that stops at each `step` on `A.xmp` until told to go on.
    struct Paused {
        folder: PathBuf,
        store: SidecarStore,
        events: Receiver<SidecarEvent>,
        reached: Receiver<()>,
        resume: Sender<()>,
    }

    impl Paused {
        fn new(folder: &TempDir, step: Step, limits: Limits) -> Self {
            let (sender, events) = unbounded();
            let (arrive, reached) = unbounded();
            let (resume, resumed) = unbounded();
            let hook = move |at, path: &Path| {
                if at == step && path.ends_with("A.xmp") {
                    let _ = arrive.send(());
                    // An error means the test is over.
                    let _ = resumed.recv();
                }
            };
            Self {
                folder: folder.path().to_owned(),
                store: SidecarStore::with_hook(sender, limits, hook),
                events,
                reached,
                resume,
            }
        }

        fn at_commit(folder: &TempDir) -> Self {
            Self::new(folder, Step::BeforeCommit, PATIENT)
        }

        fn path(&self) -> PathBuf {
            self.folder.join("A.xmp")
        }

        fn save(&self, change: Change) -> u64 {
            self.store.save(ID, self.path(), owner(), change)
        }

        fn await_step(&self) {
            self.reached.recv_timeout(LIMIT).expect("step not reached");
        }

        fn go_on(&self) {
            self.resume.send(()).unwrap();
        }

        /// Makes the save that is paused fail.
        fn break_save(&self) {
            for entry in fs::read_dir(&self.folder).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|e| e == "culler-tmp") {
                    fs::remove_file(path).unwrap();
                }
            }
        }

        fn next(&self) -> SidecarEvent {
            self.events.recv_timeout(LIMIT).expect("no event")
        }

        #[track_caller]
        fn loaded(&self, expected_id: PhotoId, expected_change: u64) -> XmpData {
            match self.next() {
                SidecarEvent::Loaded {
                    path,
                    id,
                    change,
                    data,
                    ..
                } => {
                    assert_eq!((id, change), (expected_id, expected_change));
                    assert_eq!(path.parent(), Some(self.folder.as_path()));
                    data
                }
                other => panic!("expected values, got {other:?}"),
            }
        }

        #[track_caller]
        fn saved(&self, change: u64) -> XmpData {
            let data = self.loaded(ID, change);
            let path = self.path();
            assert_eq!(
                self.next(),
                SidecarEvent::Saved {
                    path,
                    id: ID,
                    change
                }
            );
            data
        }

        #[track_caller]
        fn failed(&self, expected_change: u64) -> Option<XmpData> {
            match self.next() {
                SidecarEvent::Failed {
                    path,
                    id: ID,
                    change,
                    on_disk,
                    ..
                } => {
                    assert_eq!((path, change), (self.path(), expected_change));
                    on_disk
                }
                other => panic!("expected a failure, got {other:?}"),
            }
        }
    }

    /// Another app has rated the photo, and the change is for a sidecar without a
    /// rating. A label that comes with it is not held up.
    #[test]
    fn a_change_that_another_app_was_faster_than_is_reported_as_overtaken() {
        let folder = tempfile::tempdir().unwrap();
        let (sender, events) = unbounded();
        let store = SidecarStore::new(sender);
        let path = folder.path().join("A.xmp");
        fs::write(
            &path,
            culler_xmp::apply(None, &rate(2), "2026", "CR3").unwrap(),
        )
        .unwrap();
        let unrated = Expected {
            rating: Some(None),
            label: None,
        };
        let both = merged(&rate(5), &set_label(Label::Red));
        store.save_if(ID, path.clone(), owner(), both, unrated);
        let event = events.recv_timeout(LIMIT).unwrap();
        let SidecarEvent::Failed {
            on_disk, overtaken, ..
        } = event
        else {
            panic!("expected a failure, got {event:?}")
        };
        assert_eq!(overtaken, rate(5));
        let on_disk = on_disk.unwrap();
        assert_eq!(on_disk.rating, Some(Rating::Stars(2)));
        assert_eq!(on_disk.label, Some(Label::Red));
    }

    /// The label that came with the overtaken rating is changed again, and that fails.
    #[test]
    fn what_was_overtaken_is_still_named_when_a_later_save_fails() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        fs::write(
            p.path(),
            culler_xmp::apply(None, &rate(2), "2026", "CR3").unwrap(),
        )
        .unwrap();
        let unrated = Expected {
            rating: Some(None),
            label: None,
        };
        let both = merged(&rate(5), &set_label(Label::Red));
        p.store.save_if(ID, p.path(), owner(), both, unrated);
        p.await_step();
        let newest = p.save(set_label(Label::Blue));
        p.go_on();
        p.await_step();
        p.break_save();
        p.go_on();
        let event = p.next();
        let SidecarEvent::Failed {
            change, overtaken, ..
        } = event
        else {
            panic!("expected a failure, got {event:?}")
        };
        assert_eq!((change, overtaken), (newest, rate(5)));
    }

    /// The user rates the photo again while the bound change waits.
    #[test]
    fn a_newer_change_is_not_bound_by_what_an_older_one_expected() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        fs::write(
            p.path(),
            culler_xmp::apply(None, &rate(2), "2026", "CR3").unwrap(),
        )
        .unwrap();
        p.save(set_label(Label::Red));
        p.await_step();
        let unrated = Expected {
            rating: Some(None),
            label: None,
        };
        p.store.save_if(ID, p.path(), owner(), rate(5), unrated);
        let newest = p.save(rate(4));
        p.go_on();
        p.await_step();
        p.go_on();
        assert_eq!(p.saved(newest).rating, Some(Rating::Stars(4)));
    }

    #[test]
    fn a_failure_is_forgotten_when_a_newer_change_replaces_it() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        assert_eq!(p.save(rate(3)), 1);
        p.await_step();
        assert_eq!(p.save(rate(4)), 2);
        p.break_save();
        p.go_on();
        p.await_step();
        assert!(p.events.is_empty());
        p.go_on();
        assert_eq!(p.saved(2).rating, Some(Rating::Stars(4)));
    }

    #[test]
    fn a_failure_is_reported_after_a_newer_change_of_another_property() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        p.save(rate(3));
        p.await_step();
        p.save(set_label(Label::Red));
        p.break_save();
        p.go_on();
        p.await_step();
        assert!(p.events.is_empty());
        p.go_on();
        let on_disk = p.failed(2).unwrap();
        assert_eq!((on_disk.rating, on_disk.label), (None, Some(Label::Red)));
        assert!(p.store.flush(LIMIT));
        assert!(p.events.is_empty());
    }

    #[test]
    fn repeated_failures_are_reported_once() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        p.save(rate(3));
        p.await_step();
        p.save(set_label(Label::Red));
        p.break_save();
        p.go_on();
        p.await_step();
        p.break_save();
        p.go_on();
        assert_eq!(p.failed(2), Some(XmpData::default()));
        assert!(p.store.flush(LIMIT));
        assert!(p.events.is_empty());
    }

    /// Otherwise the screen would go back to the time before the rating.
    #[cfg(not(windows))]
    // a drive that goes away is played by renaming its folder, which Windows refuses while a file in it is open
    #[test]
    fn a_saved_rating_is_reported_before_a_failure_without_content() {
        let root = tempfile::tempdir().unwrap();
        let shoot = root.path().join("shoot");
        fs::create_dir(&shoot).unwrap();
        let mut p = Paused::at_commit(&root);
        p.folder = shoot.clone();
        p.save(rate(3));
        p.await_step();
        p.save(set_label(Label::Red));
        p.go_on();
        // The rating is saved, and the label is about to be.
        p.await_step();
        assert!(p.events.is_empty());
        fs::rename(&shoot, root.path().join("moved")).unwrap();
        p.go_on();
        let data = p.loaded(ID, 2);
        assert_eq!((data.rating, data.label), (Some(Rating::Stars(3)), None));
        assert_eq!(p.failed(2), None);
        assert!(!shoot.exists());
    }

    #[test]
    fn a_result_says_what_was_there_before_the_app_wrote() {
        for is_changed in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            let p = Paused::at_commit(&folder);
            let labeled = |label| culler_xmp::apply(None, &set_label(label), "2026", "CR3");
            let (first, other) = (
                labeled(Label::Blue).unwrap(),
                labeled(Label::Green).unwrap(),
            );
            fs::write(p.path(), &first).unwrap();
            p.save(rate(3));
            p.await_step();
            // Both share one result.
            p.save(rate(4));
            p.go_on();
            p.await_step();
            if is_changed {
                fs::write(p.path(), &other).unwrap();
                p.go_on();
                p.await_step();
            }
            p.go_on();
            let SidecarEvent::Loaded {
                data, before_save, ..
            } = p.next()
            else {
                panic!("no values");
            };
            assert_eq!(data.rating, Some(Rating::Stars(4)));
            let before = if is_changed { &other } else { &first };
            assert_eq!(
                before_save.as_deref(),
                Some(&culler_xmp::parse(before).unwrap())
            );
        }
    }

    /// Such as two running copies of the app.
    #[test]
    fn two_writers_keep_out_of_each_others_way() {
        for existed in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let (one, two) = (Paused::at_commit(&folder), Paused::at_commit(&folder));
            let path = one.path();
            if existed {
                let bytes = culler_xmp::apply(None, &rate(1), "2026", "CR3").unwrap();
                fs::write(&path, bytes).unwrap();
            }
            one.save(rate(3));
            one.await_step();
            two.save(set_label(Label::Red));
            two.await_step();

            one.go_on();
            let data = one.saved(1);
            assert_eq!((data.rating, &data.label), (Some(Rating::Stars(3)), &None));
            assert_eq!(disk::read(&path, LIMIT).unwrap().0, data);

            // The second finds the file changed and starts again.
            two.go_on();
            two.await_step();
            assert_eq!(disk::read(&path, LIMIT).unwrap().0, data);
            two.go_on();
            let data = two.saved(1);
            assert_eq!(data.rating, Some(Rating::Stars(3)));
            assert_eq!(data.label, Some(Label::Red));
            assert_eq!(disk::read(&path, LIMIT).unwrap().0, data);
            assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn flush_reports_saves_that_are_still_waiting() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        assert!(p.store.flush(Duration::ZERO));
        p.save(rate(3));
        p.await_step();
        assert!(!p.store.flush(Duration::from_millis(10)));
        p.go_on();
        assert!(p.store.flush(LIMIT));
        // The events were sent before the flush returned.
        assert_eq!(p.events.len(), 2);
    }

    #[test]
    fn dropping_the_store_does_not_wait_forever() {
        let short = Duration::from_millis(10);
        for (drop_stalled, drop_total) in [(short, LIMIT), (LIMIT, short)] {
            let folder = tempfile::tempdir().unwrap();
            let p = Paused::new(
                &folder,
                Step::BeforeCommit,
                Limits {
                    drop_stalled,
                    drop_total,
                    empty_age: LIMIT,
                },
            );
            p.save(rate(3));
            p.await_step();
            let start = Instant::now();
            drop(p.store);
            assert!(start.elapsed() < LIMIT);
            // Let the thread finish before the folder is deleted.
            p.resume.send(()).unwrap();
            let mut events = p.events.iter();
            assert!(events.any(|e| matches!(e, SidecarEvent::Saved { .. })));
        }
    }

    #[test]
    fn a_load_during_a_save_reports_the_saved_values() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        p.save(rate(3));
        p.await_step();
        p.store.load(PhotoId(2), p.path());
        // Loads are done in order, so the first has been looked at after this.
        p.store.load(PhotoId(3), p.folder.join("B.xmp"));
        assert_eq!(p.loaded(PhotoId(3), 0), XmpData::default());
        p.go_on();
        let data = p.saved(1);
        assert_eq!(data.rating, Some(Rating::Stars(3)));
        // It carries the number of the change it includes.
        assert_eq!(p.loaded(PhotoId(2), 1), data);
    }

    #[test]
    fn a_save_during_a_load_makes_it_read_again() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::new(&folder, Step::AfterLoad, PATIENT);
        p.store.load(PhotoId(2), p.path());
        p.await_step();
        // The loading thread is busy, and saving goes on.
        p.save(rate(3));
        let data = p.saved(1);
        assert_eq!(data.rating, Some(Rating::Stars(3)));
        p.go_on();
        p.await_step();
        p.go_on();
        assert_eq!(p.loaded(PhotoId(2), 1), data);
    }

    #[test]
    fn numbers_rise_across_paths_and_an_empty_change_takes_none() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::at_commit(&folder);
        let other = |change| {
            let path = p.folder.join("B.xmp");
            p.store.save(PhotoId(2), path, owner(), change)
        };
        assert_eq!(p.save(Change::default()), 0);
        assert_eq!(p.save(rate(3)), 1);
        p.await_step();
        assert_eq!(other(rate(3)), 2);
        assert_eq!(p.save(Change::default()), 1);
        assert_eq!(p.save(rate(4)), 3);
        assert_eq!(p.save(Change::default()), 3);
        p.go_on();
        p.await_step();
        p.go_on();
        assert!(p.store.flush(LIMIT));
        assert_eq!(p.save(Change::default()), 3);
        assert_eq!(other(Change::default()), 2);
    }

    #[test]
    fn a_panic_fails_one_save_only() {
        let (sender, events) = unbounded();
        let first = AtomicBool::new(true);
        let store = SidecarStore::with_hook(sender, PATIENT, move |step, _| {
            let fail = step == Step::BeforeCommit && first.swap(false, Ordering::SeqCst);
            assert!(!fail, "expected by the test");
        });
        let folder = tempfile::tempdir().unwrap();
        let save = |stars| {
            store.save(ID, folder.path().join("A.xmp"), owner(), rate(stars));
            assert!(store.flush(LIMIT));
        };
        save(3);
        let event = events.try_recv().unwrap();
        assert!(matches!(event, SidecarEvent::Failed { .. }), "{event:?}");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
        save(4);
        assert!(matches!(events.try_recv(), Ok(SidecarEvent::Loaded { .. })));
    }

    #[test]
    #[should_panic(expected = "the channel must be unbounded")]
    fn refuses_a_bounded_channel() {
        SidecarStore::new(bounded(1).0);
    }

    #[test]
    fn reports_a_sidecar_that_was_just_emptied() {
        let folder = tempfile::tempdir().unwrap();
        let (sender, events) = unbounded();
        let store = SidecarStore::with_hook(sender, PATIENT, |_, _| {});
        let path = folder.path().join("A.xmp");
        fs::write(&path, "").unwrap();
        store.load(ID, path.clone());
        let loading = events.recv_timeout(LIMIT).unwrap();
        store.save(ID, path.clone(), owner(), rate(3));
        let saving = events.recv_timeout(LIMIT).unwrap();
        let reason = "the file was just emptied, and another app may be saving it.";
        for (event, start) in [
            (loading, "“A.xmp” could not be read: "),
            (saving, "The change to “A.xmp” was not saved: "),
        ] {
            let SidecarEvent::Failed {
                message, on_disk, ..
            } = event
            else {
                panic!("expected a failure, got {event:?}")
            };
            assert_eq!(message, format!("{start}{reason}"));
            assert_eq!(on_disk, None);
        }
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    }

    #[test]
    fn a_sidecar_of_another_photo_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::new(&folder, Step::BeforeApply, PATIENT);
        fs::write(p.path(), owned_by("CR3")).unwrap();
        p.store.load(ID, p.path());
        p.loaded(ID, 0);
        // It changes hands after the save has begun, so that is tried again.
        let foreign = owned_by("PSD");
        p.save(rate(3));
        p.await_step();
        fs::write(p.path(), &foreign).unwrap();
        p.go_on();
        p.await_step();
        p.go_on();
        let (path, id) = (p.path(), ID);
        let expected = SidecarEvent::Foreign {
            path,
            id,
            change: 1,
        };
        assert_eq!(p.next(), expected);
        assert!(p.store.flush(LIMIT));
        assert!(p.events.is_empty());
        assert_eq!(fs::read(p.path()).unwrap(), foreign);
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn several_changes_to_a_foreign_sidecar_have_one_result() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::new(&folder, Step::BeforeApply, PATIENT);
        let foreign = owned_by("PSD");
        fs::write(p.path(), &foreign).unwrap();
        p.save(rate(3));
        p.await_step();
        p.save(set_label(Label::Red));
        p.save(rate(4));
        // A load waits for all of them.
        p.store.load(PhotoId(2), p.path());
        p.go_on();
        p.await_step();
        assert!(p.events.is_empty());
        assert!(!p.store.flush(Duration::ZERO));
        p.go_on();
        let event = p.next();
        assert!(matches!(event, SidecarEvent::Foreign { change: 3, .. }));
        assert_eq!(p.loaded(PhotoId(2), 3).rating, Some(Rating::Stars(1)));
        assert!(p.store.flush(LIMIT));
        assert_eq!(fs::read(p.path()).unwrap(), foreign);
    }

    #[test]
    fn a_change_refused_as_foreign_is_saved_with_the_next_one() {
        let folder = tempfile::tempdir().unwrap();
        let p = Paused::new(&folder, Step::BeforeApply, PATIENT);
        fs::write(p.path(), owned_by("PSD")).unwrap();
        p.save(rate(3));
        p.await_step();
        p.save(set_label(Label::Red));
        p.go_on();
        p.await_step();
        // It is the photo's own again.
        fs::write(p.path(), owned_by("JPG")).unwrap();
        p.go_on();
        p.await_step();
        p.go_on();
        let data = p.saved(2);
        let expected = (Some(Rating::Stars(3)), Some(Label::Red));
        assert_eq!((data.rating, data.label), expected);
    }

    #[test]
    fn the_name_of_a_sidecar_can_decide_alone() {
        let named = owned_by("PSD");
        let data = culler_xmp::parse(&named).unwrap();
        assert!(!owner().owns(&data));
        let any = Owner {
            accepted: Vec::new(),
            ..owner()
        };
        assert!(any.owns(&data));
        assert!(owner().owns(&XmpData::default()));
    }

    #[test]
    fn a_store_told_so_is_dropped_at_once() {
        let folder = tempfile::tempdir().unwrap();
        let mut p = Paused::at_commit(&folder);
        p.save(rate(3));
        p.await_step();
        p.store.stop_waiting();
        let start = Instant::now();
        drop(p.store);
        assert!(start.elapsed() < LIMIT);
        p.resume.send(()).unwrap();
        let mut events = p.events.iter();
        assert!(events.any(|e| matches!(e, SidecarEvent::Saved { .. })));
    }
}
