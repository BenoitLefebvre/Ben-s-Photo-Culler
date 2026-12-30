//! What the worker threads have to do, and in what order.

mod render;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use crossbeam_channel::Sender;
use culler_core::PhotoId;
use culler_develop::Params;
use culler_image::{Metadata, PixelBuf};
use culler_xmp::{Develop, XmpData};

use crate::sidecars::SidecarEvent;
use crate::watch::Changes;

pub(crate) use render::{Tools, work};

/// How large an image is. The number of pixels is that of the longer side,
/// which is less only if the photo, once cropped, has no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Size {
    /// 512 pixels.
    Grid,
    /// 2560 pixels.
    Large,
    /// Every pixel of the photo. Never stored on disk.
    Full,
}

impl Size {
    pub(crate) fn max_edge(self) -> Option<u32> {
        match self {
            Self::Grid => Some(512),
            Self::Large => Some(2560),
            Self::Full => None,
        }
    }
}

/// Orientation and crop apply to both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Look {
    /// With the develop settings applied, as far as they are supported.
    Edited,
    /// The camera's picture.
    Original,
}

/// The photo file as the folder scan found it.
#[derive(Debug, PartialEq)]
pub(crate) struct Source {
    pub path: PathBuf,
    /// The open folder.
    pub root: Arc<Path>,
    pub size: u64,
    pub modified: SystemTime,
}

/// How to turn the decoded photo into the image to show.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Recipe {
    /// From the sidecar. `None` means that of the file.
    pub orientation: Option<u8>,
    pub develop: Option<Develop>,
    /// `None` if the edits change nothing but the crop.
    pub params: Option<Params>,
}

impl Recipe {
    pub fn new(orientation: Option<u8>, develop: Option<Develop>) -> Self {
        let params = develop.as_ref().map(Params::from_develop);
        Self {
            orientation,
            develop,
            params: params.filter(|params| !params.is_identity()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Task {
    Metadata,
    Image(Size, Look),
}

const TASKS: [Task; 7] = [
    Task::Image(Size::Grid, Look::Edited),
    Task::Image(Size::Grid, Look::Original),
    Task::Image(Size::Large, Look::Edited),
    Task::Image(Size::Large, Look::Original),
    Task::Metadata,
    Task::Image(Size::Full, Look::Edited),
    Task::Image(Size::Full, Look::Original),
];

impl Task {
    /// Quick work of one photo comes first.
    fn step(self) -> u8 {
        match self {
            Self::Image(Size::Grid, _) => 0,
            Self::Image(Size::Large, _) => 1,
            Self::Metadata => 2,
            Self::Image(Size::Full, _) => 3,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Job {
    pub photo: PhotoId,
    pub task: Task,
    /// Which state of the photo this is for. See the `library` module.
    pub revision: u64,
    /// Worth doing even if nobody waits for it.
    pub fill: bool,
    pub source: Arc<Source>,
    pub recipe: Arc<Recipe>,
    /// Of the whole photo, if known.
    pub dimensions: Option<(u32, u32)>,
}

/// Why a job gave no result.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Problem {
    /// Something about this photo, as a sentence for the user.
    Photo(String),
    /// The decoder does not work. This says nothing about the photo.
    Decoder(String),
    /// The whole folder is gone. Try again once it is back.
    Away,
}

/// What other threads tell the library.
pub(crate) enum Finished {
    Metadata {
        job: Job,
        /// With the embedded XMP, if it can be read.
        result: Result<(Arc<Metadata>, Option<XmpData>), Problem>,
    },
    Image {
        job: Job,
        /// Without pixels if nobody was waiting for them.
        result: Result<Option<Arc<PixelBuf>>, Problem>,
        /// The decoder was used, so it works.
        decoded: bool,
    },
    Folder {
        /// Which `open` this belongs to.
        opened: u64,
        found: Result<Changes, String>,
    },
    Sidecar(SidecarEvent),
    /// It is time to load the sidecar of the photo at this path once more.
    RetrySidecar(PathBuf),
}

/// Sends to the library, and wakes the window if it does not know yet that
/// something is waiting.
pub(crate) struct Outbox {
    sender: Sender<Finished>,
    awake: AtomicBool,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Outbox {
    pub fn new(sender: Sender<Finished>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            sender,
            awake: AtomicBool::new(false),
            wake,
        }
    }

    pub fn send(&self, finished: Finished) {
        // Without a receiver the library is gone, and so is the window.
        if self.sender.send(finished).is_ok() {
            self.wake();
        }
    }

    pub fn wake(&self) {
        if !self.awake.swap(true, Ordering::SeqCst) {
            (self.wake)();
        }
    }

    /// To be called before looking for messages: later ones wake again.
    pub fn rearm(&self) {
        self.awake.store(false, Ordering::SeqCst);
    }
}

/// Lower is sooner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Focused,
    Visible,
    Near,
    /// Waited for, although the photo is none of the above.
    Asked,
    Background,
}

/// Rank, position within it, step within the photo, order of arrival.
type Order = (Rank, u32, u8, u64);
type JobKey = (PhotoId, Task);

/// The jobs waiting to be done. Every image or metadata is in it at most once,
/// from the time it is asked for until the library has the result.
///
/// The lock is only ever held for a moment, never during work.
#[derive(Default)]
pub(crate) struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    ranks: HashMap<PhotoId, (Rank, u32)>,
    waiting: BTreeMap<Order, Waiting>,
    /// Where each job is in `waiting`.
    orders: HashMap<JobKey, Order>,
    /// Jobs started whose result the library does not have yet, by key and
    /// revision, and whether somebody waits for them.
    started: HashMap<(JobKey, u64), bool>,
    arrivals: u64,
    closed: bool,
}

struct Waiting {
    job: Job,
    wanted: bool,
}

impl State {
    fn insert(&mut self, job: Job, wanted: bool) {
        let (rank, position) = match self.ranks.get(&job.photo) {
            Some(&place) => place,
            None if wanted => (Rank::Asked, 0),
            // All metadata first, since sorting needs the capture times.
            None => (Rank::Background, u32::from(job.task != Task::Metadata)),
        };
        self.arrivals += 1;
        let order = (rank, position, job.task.step(), self.arrivals);
        self.orders.insert((job.photo, job.task), order);
        self.waiting.insert(order, Waiting { job, wanted });
    }

    fn remove(&mut self, key: &JobKey) -> Option<Waiting> {
        let order = self.orders.remove(key)?;
        self.waiting.remove(&order)
    }
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a job, unless it is waiting or being done already. `wanted` says
    /// whether somebody waits for the result; if not, it may come without the
    /// pixels. A job for another revision of the photo is replaced.
    pub fn put(&self, job: Job, wanted: bool) {
        let mut state = self.lock();
        let key = (job.photo, job.task);
        if let Some(is_wanted) = state.started.get_mut(&(key, job.revision)) {
            *is_wanted |= wanted;
            return;
        }
        let order = state.orders.get(&key).copied();
        if let Some(old) = order.and_then(|order| state.waiting.get(&order))
            && old.job.revision == job.revision
            && old.wanted >= wanted
        {
            return;
        }
        let old = state.remove(&key);
        let wanted = wanted || old.is_some_and(|old| old.wanted);
        state.insert(job, wanted);
        drop(state);
        self.changed.notify_one();
    }

    /// Sets which photos come first. What was wanted of other photos no longer
    /// is, until it is `put` again.
    pub fn prioritize(&self, focused: Option<PhotoId>, visible: &[PhotoId], near: &[PhotoId]) {
        let mut ranks = HashMap::new();
        let focused = focused.as_slice();
        for (rank, photos) in [
            (Rank::Focused, focused),
            (Rank::Visible, visible),
            (Rank::Near, near),
        ] {
            for (position, &photo) in (0..).zip(photos) {
                ranks.entry(photo).or_insert((rank, position));
            }
        }
        let mut state = self.lock();
        let old = std::mem::replace(&mut state.ranks, ranks);
        let asked = (Rank::Asked, 0, 0, 0)..(Rank::Background, 0, 0, 0);
        let mut moving: Vec<JobKey> = state
            .waiting
            .range(asked)
            .map(|(_, waiting)| (waiting.job.photo, waiting.job.task))
            .collect();
        let photos = old.keys().chain(state.ranks.keys());
        moving.extend(photos.flat_map(|&photo| TASKS.map(|task| (photo, task))));
        for key in moving {
            let is_listed = state.ranks.contains_key(&key.0);
            if let Some(Waiting { job, wanted }) = state.remove(&key)
                && (is_listed || job.fill)
            {
                state.insert(job, wanted && is_listed);
            }
        }
    }

    /// Waits for the next job. `None` means that there will be no more.
    pub fn next(&self) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some((_, Waiting { job, wanted })) = state.waiting.pop_first() {
                let key = (job.photo, job.task);
                state.orders.remove(&key);
                state.started.insert((key, job.revision), wanted);
                return Some(job);
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether somebody waits for the result of a job just done. If so, the
    /// library must call `received` once it has it.
    pub fn is_wanted(&self, job: &Job) -> bool {
        let mut state = self.lock();
        let key = ((job.photo, job.task), job.revision);
        let is_wanted = state.started.get(&key).copied().unwrap_or(false);
        if !is_wanted {
            state.started.remove(&key);
        }
        is_wanted
    }

    pub fn received(&self, job: &Job) {
        let key = ((job.photo, job.task), job.revision);
        self.lock().started.remove(&key);
    }

    /// Drops the waiting jobs of one photo.
    pub fn forget(&self, photo: PhotoId) {
        let mut state = self.lock();
        for task in TASKS {
            state.remove(&(photo, task));
        }
    }

    /// Drops every waiting job.
    pub fn clear(&self) {
        let mut state = self.lock();
        *state = State {
            closed: state.closed,
            arrivals: state.arrivals,
            ..State::default()
        };
    }

    /// Sends the workers home.
    pub fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    const GRID: Task = Task::Image(Size::Grid, Look::Original);
    const LARGE: Task = Task::Image(Size::Large, Look::Original);

    fn job(photo: u32, task: Task) -> Job {
        Job {
            photo: PhotoId(photo),
            task,
            revision: 1,
            fill: matches!(task, GRID | Task::Metadata),
            source: Arc::new(Source {
                path: PathBuf::new(),
                root: Path::new("").into(),
                size: 0,
                modified: SystemTime::UNIX_EPOCH,
            }),
            recipe: Arc::default(),
            dimensions: None,
        }
    }

    fn ids(photos: &[u32]) -> Vec<PhotoId> {
        photos.iter().map(|&photo| PhotoId(photo)).collect()
    }

    /// Everything waiting, in the order in which it would be done.
    fn order(queue: &Queue) -> Vec<(u32, Task)> {
        let waiting = queue.lock().waiting.len();
        (0..waiting)
            .map(|_| queue.next().unwrap())
            .map(|job| (job.photo.0, job.task))
            .collect()
    }

    #[test]
    fn photos_come_in_the_order_of_their_importance() {
        let queue = Queue::default();
        for photo in 0..7 {
            queue.put(job(photo, GRID), false);
            queue.put(job(photo, Task::Metadata), false);
        }
        queue.prioritize(Some(PhotoId(4)), &ids(&[5, 4, 2]), &ids(&[3]));
        queue.put(job(6, GRID), true);
        let expected = [
            (4, GRID),
            (4, Task::Metadata),
            (5, GRID),
            (5, Task::Metadata),
            (2, GRID),
            (2, Task::Metadata),
            (3, GRID),
            (3, Task::Metadata),
            (6, GRID),
            (0, Task::Metadata),
            (1, Task::Metadata),
            (6, Task::Metadata),
            (0, GRID),
            (1, GRID),
        ];
        assert_eq!(order(&queue), expected);
    }

    #[test]
    fn what_is_no_longer_wanted_is_dropped_or_left_for_last() {
        let queue = Queue::default();
        queue.prioritize(None, &ids(&[1]), &[]);
        for task in [GRID, LARGE] {
            queue.put(job(1, task), true);
            queue.put(job(2, task), true);
        }
        queue.put(job(3, Task::Metadata), false);
        queue.prioritize(None, &ids(&[4]), &[]);
        let expected = [(3, Task::Metadata), (2, GRID), (1, GRID)];
        let mut found = order(&queue);
        found[1..].sort_by_key(|(photo, _)| std::cmp::Reverse(*photo));
        assert_eq!(found, expected);
    }

    #[test]
    fn a_job_is_done_once_until_its_result_has_arrived() {
        let queue = Queue::default();
        queue.put(job(1, GRID), false);
        queue.put(job(1, GRID), true);
        let first = queue.next().unwrap();
        queue.put(job(1, GRID), true);
        assert!(queue.is_wanted(&first));
        queue.put(job(1, GRID), true);
        assert_eq!(order(&queue), []);
        queue.received(&first);
        queue.put(job(1, GRID), true);
        assert_eq!(order(&queue), [(1, GRID)]);
    }

    #[test]
    fn a_background_job_becomes_wanted_while_it_is_being_done() {
        let queue = Queue::default();
        queue.put(job(1, GRID), false);
        let started = queue.next().unwrap();
        queue.put(job(1, GRID), true);
        assert!(queue.is_wanted(&started));

        queue.put(job(2, GRID), false);
        let started = queue.next().unwrap();
        assert!(!queue.is_wanted(&started));
        // Its result has no pixels, so it has to be done again.
        queue.put(job(2, GRID), true);
        assert_eq!(order(&queue), [(2, GRID)]);
    }

    #[test]
    fn a_newer_revision_replaces_a_waiting_job() {
        let queue = Queue::default();
        let newer = |photo| Job {
            revision: 2,
            ..job(photo, GRID)
        };
        queue.put(job(1, GRID), true);
        queue.put(newer(1), false);
        let started = queue.next().unwrap();
        assert_eq!(started.revision, 2);
        assert!(queue.is_wanted(&started));

        queue.put(job(2, GRID), true);
        queue.next().unwrap();
        queue.put(newer(2), true);
        assert_eq!(queue.next().unwrap().revision, 2);
        assert_eq!(order(&queue), []);
    }

    #[test]
    fn many_messages_wake_the_window_once() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let (sender, receiver) = crossbeam_channel::unbounded();
        let wake = move || {
            counter.fetch_add(1, Ordering::SeqCst);
        };
        let outbox = Outbox::new(sender, Arc::new(wake));
        for _ in 0..1000 {
            outbox.send(Finished::RetrySidecar(PathBuf::new()));
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        outbox.rearm();
        assert_eq!(receiver.try_iter().count(), 1000);
        outbox.send(Finished::RetrySidecar(PathBuf::new()));
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }
}
