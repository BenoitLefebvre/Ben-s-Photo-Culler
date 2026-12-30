//! Loads sidecars and saves ratings and labels to them, in the background.

mod disk;

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;
use culler_core::PhotoId;
use culler_xmp::{Change, XmpData};

use disk::Problem;

/// How long to wait at the end for a save that makes no progress, as on a
/// drive that no longer answers.
const STALL_LIMIT: Duration = Duration::from_secs(10);

/// What happened to a sidecar.
///
/// To follow the events, keep two things for each photo: the values on screen
/// and the *confirmed* values. A key press changes the first and calls
/// `save`. Then handle the events in the order they arrive:
///
/// - `Loaded`: replace both by the data.
/// - `Saved`: clear any earlier error of the photo.
/// - `Failed`: show the message. With `on_disk`, replace both by it. Without,
///   go back to the confirmed values.
///
/// The store promises:
///
/// - Changes to one path are saved in the order of the calls. The result is
///   reported only once no newer change to that path is waiting, so several
///   calls can share one result, and a result never undoes a change that was
///   already waiting when it was sent.
/// - A success is `Loaded` with the new content, which includes changes by
///   other apps, directly followed by `Saved`. A failure is one `Failed`.
/// - If an earlier change failed and a later one to another property was
///   saved, the result is `Failed`, and `on_disk` includes the later one.
/// - A change made between the sending and the handling of an event can be
///   replaced on screen by that event. The change is still saved, and its own
///   result then shows the right values again.
/// - Each `load` is answered by `Loaded` or `Failed`. While a change to that
///   path is waiting, the answer waits too, so it is never older than a save
///   reported before it.
///
/// The id is the one passed to `load`, or to the latest `save` of the path.
/// Ids start again with every scan: ignore events of an earlier scan, for
/// example by giving each scan its own store and channel.
#[derive(Debug, Clone, PartialEq)]
pub enum SidecarEvent {
    /// The content of the sidecar. A missing sidecar is empty.
    Loaded(PhotoId, XmpData),
    /// Everything asked for is in the file.
    Saved(PhotoId),
    /// The sidecar could not be read, or a change is not in the file.
    Failed {
        id: PhotoId,
        /// A sentence for the user, naming the file.
        message: String,
        /// The content of the sidecar after the failure, or `None` if it
        /// cannot be read.
        on_disk: Option<XmpData>,
    },
}

/// Reads and writes sidecars on two threads of its own, one for each, so that
/// loading a folder never delays a save. No method but `flush` waits for a
/// drive.
///
/// Dropping the store finishes the waiting saves, unless the drive stops
/// answering.
pub struct SidecarStore {
    shared: Arc<Shared>,
    stall_limit: Duration,
}

impl SidecarStore {
    /// # Panics
    ///
    /// If `events` is a bounded channel: a full one would block the callers.
    pub fn new(events: Sender<SidecarEvent>) -> Self {
        Self::with_hook(events, STALL_LIMIT, |_, _| {})
    }

    fn with_hook(
        events: Sender<SidecarEvent>,
        stall_limit: Duration,
        hook: impl Fn(Step, &Path) + Send + Sync + 'static,
    ) -> Self {
        assert!(events.capacity().is_none(), "the channel must be unbounded");
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            events,
            hook: Box::new(hook),
        });
        for run in [Shared::write_sidecars, Shared::load_sidecars] {
            let shared = Arc::clone(&shared);
            thread::spawn(move || run(&shared));
        }
        Self {
            shared,
            stall_limit,
        }
    }

    /// Reads the sidecar at `path`.
    pub fn load(&self, id: PhotoId, path: PathBuf) {
        self.shared.lock().loads.push_back((id, path));
        self.shared.changed.notify_all();
    }

    /// Saves `change` to the sidecar at `path`, which must be the photo's own.
    /// A new sidecar is marked as belonging to a file with this `extension`.
    ///
    /// An empty change is ignored: nothing is written and no event is sent.
    pub fn save(&self, id: PhotoId, path: PathBuf, extension: String, change: Change) {
        if change == Change::default() {
            return;
        }
        let mut state = self.shared.lock();
        if state.loading.as_ref() == Some(&path) {
            state.loading = None;
        }
        if let Some(waiting) = state.saves.get_mut(&path) {
            waiting.id = id;
            waiting.extension = extension;
            waiting.change = merged(&waiting.change, &change);
        } else {
            state.queue.push_back(path.clone());
            state.saves.insert(
                path,
                Save {
                    id,
                    extension,
                    change,
                    failed: None,
                },
            );
        }
        drop(state);
        self.shared.changed.notify_all();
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
        let mut state = self.shared.lock();
        state.closing = true;
        self.shared.changed.notify_all();
        while state.is_saving() {
            let finished = state.finished;
            let (next, timeout) = self
                .shared
                .changed
                .wait_timeout_while(state, self.stall_limit, |state| {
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

/// Moments at which the tests step in.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    /// A save has everything ready but the replacement of the file.
    BeforeCommit,
    /// A load has read the file but not reported it.
    AfterRead,
}

type Hook = Box<dyn Fn(Step, &Path) + Send + Sync>;

struct Shared {
    /// Never held while a file is accessed. Events are sent under it, so that
    /// their order is the order of what they report.
    state: Mutex<State>,
    changed: Condvar,
    events: Sender<SidecarEvent>,
    hook: Hook,
}

#[derive(Default)]
struct State {
    /// The keys of `saves`, oldest first.
    queue: VecDeque<PathBuf>,
    saves: HashMap<PathBuf, Save>,
    writing: Option<PathBuf>,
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
}

/// The changes to one path that wait to be saved.
struct Save {
    id: PhotoId,
    extension: String,
    change: Change,
    failed: Option<Failed>,
}

/// Earlier changes to the path that could not be saved, not yet reported.
struct Failed {
    change: Change,
    message: String,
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
            state.writing = Some(path.clone());
            drop(state);

            let result = guarded(|| {
                disk::save(&path, &save.extension, &save.change, &|| {
                    (self.hook)(Step::BeforeCommit, &path);
                })
            });
            let (on_disk, failed) = match result {
                Ok(data) => {
                    let failed = save.failed.and_then(|f| f.without(&save.change));
                    (Some(data), failed)
                }
                Err(problem) => {
                    let failed = Failed {
                        change: match save.failed {
                            Some(earlier) => merged(&earlier.change, &save.change),
                            None => save.change,
                        },
                        message: message("The change to", &path, "was not saved", &problem),
                    };
                    (guarded(|| disk::read(&path)).ok(), Some(failed))
                }
            };

            state = self.lock();
            state.writing = None;
            state.finished += 1;
            if let Some(newer) = state.saves.get_mut(&path) {
                newer.failed = failed;
            } else {
                self.report(save.id, on_disk, failed);
                let held = state.held_loads.extract_if(.., |(_, held)| *held == path);
                let held: Vec<_> = held.collect();
                state.loads.extend(held);
            }
            self.changed.notify_all();
        }
    }

    fn report(&self, id: PhotoId, on_disk: Option<XmpData>, failed: Option<Failed>) {
        if let Some(Failed { message, .. }) = failed {
            self.send(SidecarEvent::Failed {
                id,
                message,
                on_disk,
            });
        } else {
            if let Some(data) = on_disk {
                self.send(SidecarEvent::Loaded(id, data));
            }
            self.send(SidecarEvent::Saved(id));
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
            if state.writing.as_ref() == Some(&path) || state.saves.contains_key(&path) {
                state.held_loads.push((id, path));
                continue;
            }
            state.loading = Some(path.clone());
            drop(state);

            let result = guarded(|| disk::read(&path));
            (self.hook)(Step::AfterRead, &path);

            state = self.lock();
            if state.loading.take().is_none() {
                // A save came in between, so read again after it.
                state.loads.push_front((id, path));
                continue;
            }
            self.send(match result {
                Ok(data) => SidecarEvent::Loaded(id, data),
                Err(problem) => SidecarEvent::Failed {
                    id,
                    message: message("", &path, "could not be read", &problem),
                    on_disk: None,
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

fn message(before: &str, path: &Path, after: &str, problem: &Problem) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let sentence = format!("{before} “{name}” {after}: {}.", problem.reason());
    sentence.trim_start().to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crossbeam_channel::{Receiver, unbounded};
    use culler_xmp::{Label, Rating};
    use tempfile::TempDir;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);
    const ID: PhotoId = PhotoId(1);

    /// A store that stops at each `step` on `A.xmp` until told to go on.
    struct Paused {
        folder: TempDir,
        store: SidecarStore,
        events: Receiver<SidecarEvent>,
        reached: Receiver<()>,
        resume: Sender<()>,
    }

    impl Paused {
        fn new(step: Step, stall_limit: Duration) -> Self {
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
                folder: tempfile::tempdir().unwrap(),
                store: SidecarStore::with_hook(sender, stall_limit, hook),
                events,
                reached,
                resume,
            }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.folder.path().join(name)
        }

        fn rate(&self, name: &str, stars: u8) {
            let change = Change {
                rating: Some(Rating::Stars(stars)),
                label: None,
            };
            self.store.save(ID, self.path(name), "CR3".into(), change);
        }

        fn label(&self, name: &str, label: Label) {
            let change = Change {
                rating: None,
                label: Some(Some(label)),
            };
            self.store.save(ID, self.path(name), "CR3".into(), change);
        }

        fn await_step(&self) {
            self.reached.recv_timeout(LIMIT).expect("step not reached");
        }

        fn go_on(&self) {
            self.resume.send(()).unwrap();
        }

        /// Makes the save that is paused fail.
        fn break_save(&self) {
            fs::remove_file(self.path(".A.xmp.culler-tmp")).unwrap();
        }

        fn next(&self) -> SidecarEvent {
            self.events.recv_timeout(LIMIT).expect("no event")
        }

        #[track_caller]
        fn loaded(&self) -> XmpData {
            match self.next() {
                SidecarEvent::Loaded(_, data) => data,
                other => panic!("expected values, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_failure_is_forgotten_when_a_newer_change_replaces_it() {
        let p = Paused::new(Step::BeforeCommit, LIMIT);
        p.rate("A.xmp", 3);
        p.await_step();
        p.rate("A.xmp", 4);
        p.break_save();
        p.go_on();
        p.await_step();
        assert!(p.events.is_empty());
        p.go_on();
        assert_eq!(p.loaded().rating, Some(Rating::Stars(4)));
        assert_eq!(p.next(), SidecarEvent::Saved(ID));
    }

    #[test]
    fn a_failure_is_reported_after_a_newer_change_of_another_property() {
        let p = Paused::new(Step::BeforeCommit, LIMIT);
        p.rate("A.xmp", 3);
        p.await_step();
        p.label("A.xmp", Label::Red);
        p.break_save();
        p.go_on();
        p.await_step();
        assert!(p.events.is_empty());
        p.go_on();
        let SidecarEvent::Failed { on_disk, .. } = p.next() else {
            panic!("the rating is lost silently")
        };
        let on_disk = on_disk.unwrap();
        assert_eq!((on_disk.rating, on_disk.label), (None, Some(Label::Red)));
        assert!(p.store.flush(LIMIT));
        assert!(p.events.is_empty());
    }

    #[test]
    fn repeated_failures_are_reported_once() {
        let p = Paused::new(Step::BeforeCommit, LIMIT);
        p.rate("A.xmp", 3);
        p.await_step();
        p.label("A.xmp", Label::Red);
        p.break_save();
        p.go_on();
        p.await_step();
        p.break_save();
        p.go_on();
        let SidecarEvent::Failed { on_disk, .. } = p.next() else {
            panic!("expected a failure")
        };
        assert_eq!(on_disk, Some(XmpData::default()));
        assert!(p.store.flush(LIMIT));
        assert!(p.events.is_empty());
    }

    #[test]
    fn flush_reports_saves_that_are_still_waiting() {
        let p = Paused::new(Step::BeforeCommit, LIMIT);
        assert!(p.store.flush(Duration::ZERO));
        p.rate("A.xmp", 3);
        p.await_step();
        assert!(!p.store.flush(Duration::from_millis(10)));
        p.go_on();
        assert!(p.store.flush(LIMIT));
        // The events were sent before the flush returned.
        assert_eq!(p.events.len(), 2);
    }

    #[test]
    fn dropping_the_store_gives_up_on_a_drive_that_does_not_answer() {
        let p = Paused::new(Step::BeforeCommit, Duration::from_millis(10));
        p.rate("A.xmp", 3);
        p.await_step();
        drop(p.store);
        // Let the thread finish before the folder is deleted.
        p.resume.send(()).unwrap();
        let done = p.events.iter().any(|e| e == SidecarEvent::Saved(ID));
        assert!(done);
    }

    #[test]
    fn a_load_during_a_save_reports_the_saved_values() {
        let p = Paused::new(Step::BeforeCommit, LIMIT);
        p.rate("A.xmp", 3);
        p.await_step();
        p.store.load(PhotoId(2), p.path("A.xmp"));
        // Loads are done in order, so the first has been looked at after this.
        p.store.load(PhotoId(3), p.path("B.xmp"));
        assert_eq!(
            p.next(),
            SidecarEvent::Loaded(PhotoId(3), XmpData::default())
        );
        p.go_on();
        let data = p.loaded();
        assert_eq!(data.rating, Some(Rating::Stars(3)));
        assert_eq!(p.next(), SidecarEvent::Saved(ID));
        assert_eq!(p.next(), SidecarEvent::Loaded(PhotoId(2), data));
    }

    #[test]
    fn a_save_during_a_load_makes_it_read_again() {
        let p = Paused::new(Step::AfterRead, LIMIT);
        p.store.load(PhotoId(2), p.path("A.xmp"));
        p.await_step();
        // The loading thread is busy, and saving goes on.
        p.rate("A.xmp", 3);
        let data = p.loaded();
        assert_eq!(data.rating, Some(Rating::Stars(3)));
        assert_eq!(p.next(), SidecarEvent::Saved(ID));
        p.go_on();
        p.await_step();
        p.go_on();
        assert_eq!(p.next(), SidecarEvent::Loaded(PhotoId(2), data));
    }

    #[test]
    fn a_panic_fails_one_save_only() {
        let (sender, events) = unbounded();
        let first = AtomicBool::new(true);
        let store = SidecarStore::with_hook(sender, LIMIT, move |_, _| {
            assert!(!first.swap(false, Ordering::SeqCst), "expected by the test");
        });
        let folder = tempfile::tempdir().unwrap();
        let rate = |stars| {
            let change = Change {
                rating: Some(Rating::Stars(stars)),
                label: None,
            };
            store.save(ID, folder.path().join("A.xmp"), "CR3".into(), change);
            assert!(store.flush(LIMIT));
        };
        rate(3);
        let event = events.try_recv().unwrap();
        assert!(matches!(event, SidecarEvent::Failed { .. }), "{event:?}");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
        rate(4);
        assert!(matches!(events.try_recv(), Ok(SidecarEvent::Loaded(..))));
    }
}
