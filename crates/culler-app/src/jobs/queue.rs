//! The order in which jobs are done.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use culler_core::PhotoId;

use super::{Job, Size, Source, TASKS, Task};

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

/// How many photos that take much memory are worked on at once: as many as the
/// decoder allows. A worker with one more would only wait there, also when the
/// user has long gone on to another photo.
const LARGE_LIMIT: usize = 2;

/// How many workers may do what nobody is waiting for.
struct Limits {
    /// All of it.
    ahead: usize,
    /// Measuring the sharpness. The others are free for what the user does next,
    /// since work that has begun is finished first.
    spare: usize,
}

/// The jobs waiting to be done. Every image or metadata is in it at most once,
/// from the time it is asked for until the library has the result.
///
/// The lock is only ever held for a moment, never during work.
pub(crate) struct Queue {
    limits: Limits,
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
    /// Photos of which something was read when their file was not the one listed.
    doubtful: HashSet<PhotoId>,
    arrivals: u64,
    /// Jobs being done that nobody was waiting for, and whether one of them
    /// takes much memory.
    ahead: usize,
    large_ahead: bool,
    /// Those that somebody waits for and that take much memory.
    large_now: usize,
    /// Jobs being done as `Place::Spare`.
    spare: usize,
    /// All that are being done, except as `Place::Spare`.
    others: usize,
    closed: bool,
}

struct Waiting {
    job: Job,
    wanted: bool,
    /// It is known to take much memory.
    large: bool,
}

/// How a job counts while it is being done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// The user is waiting for it. Like `Ahead`, it must be put back if it
    /// takes much memory.
    Now,
    /// Done before anybody asks.
    Ahead,
    LargeAhead,
    /// The user is waiting for it, and it takes much memory.
    LargeNow,
    /// Like `Ahead`, but only while there is nothing else to do, and by few
    /// workers.
    Spare,
}

impl Place {
    fn is_ahead(self) -> bool {
        matches!(self, Self::Ahead | Self::LargeAhead | Self::Spare)
    }
}

impl State {
    /// The first job that can be done now.
    fn first_allowed(&self, limits: &Limits) -> Option<(Order, Place)> {
        let has_room = self.large_now + usize::from(self.large_ahead) < LARGE_LIMIT;
        for (&order, waiting) in &self.waiting {
            let is_large = waiting.large || matches!(waiting.job.task, Task::Image(Size::Full, _));
            match order.0 {
                // It would slow down what is being done. Only more of these follow.
                _ if waiting.job.task == Task::Sharpness
                    && (self.others > 0 || self.spare >= limits.spare) =>
                {
                    return None;
                }
                Rank::Focused | Rank::Visible | Rank::Asked if !is_large => {
                    return Some((order, Place::Now));
                }
                Rank::Focused | Rank::Visible | Rank::Asked if has_room => {
                    return Some((order, Place::LargeNow));
                }
                Rank::Focused | Rank::Visible | Rank::Asked => {}
                Rank::Near | Rank::Background if self.ahead >= limits.ahead => {}
                Rank::Background if waiting.job.task == Task::Sharpness && !is_large => {
                    return Some((order, Place::Spare));
                }
                Rank::Near | Rank::Background if !is_large => return Some((order, Place::Ahead)),
                Rank::Near | Rank::Background if has_room && !self.large_ahead => {
                    return Some((order, Place::LargeAhead));
                }
                Rank::Near | Rank::Background => {}
            }
        }
        None
    }

    fn enter(&mut self, place: Place) {
        self.ahead += usize::from(place.is_ahead());
        self.spare += usize::from(place == Place::Spare);
        self.others += usize::from(place != Place::Spare);
        self.large_ahead |= place == Place::LargeAhead;
        self.large_now += usize::from(place == Place::LargeNow);
    }

    fn leave(&mut self, place: Place) {
        self.ahead -= usize::from(place.is_ahead());
        self.spare -= usize::from(place == Place::Spare);
        self.others -= usize::from(place != Place::Spare);
        self.large_ahead &= place != Place::LargeAhead;
        self.large_now -= usize::from(place == Place::LargeNow);
    }

    fn insert(&mut self, new: Waiting) {
        let Waiting { job, wanted, .. } = &new;
        let wanted = *wanted;
        let (rank, position) = match self.ranks.get(&job.photo) {
            // Not even of the photo on screen before anything else.
            _ if job.task == Task::Sharpness => (Rank::Background, 2),
            Some(&place) => place,
            None if wanted => (Rank::Asked, 0),
            // All metadata first, since sorting needs the capture times.
            None => (Rank::Background, u32::from(job.task != Task::Metadata)),
        };
        self.arrivals += 1;
        let order = (rank, position, job.task.step(), self.arrivals);
        self.orders.insert((job.photo, job.task), order);
        self.waiting.insert(order, new);
    }

    fn remove(&mut self, key: &JobKey) -> Option<Waiting> {
        let order = self.orders.remove(key)?;
        self.waiting.remove(&order)
    }
}

impl Queue {
    pub fn new(workers: usize) -> Self {
        Self {
            limits: Limits {
                ahead: workers.saturating_sub(1).max(1),
                spare: workers.div_ceil(3),
            },
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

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
        state.insert(Waiting {
            job,
            wanted: wanted || old.as_ref().is_some_and(|old| old.wanted),
            large: old.is_some_and(|old| old.large),
        });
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
            if let Some(old) = state.remove(&key)
                && (is_listed || old.job.fill)
            {
                state.insert(Waiting {
                    wanted: old.wanted && is_listed,
                    ..old
                });
            }
        }
        drop(state);
        // What could only wait before may be allowed now.
        self.changed.notify_all();
    }

    /// Waits for the next job. `None` means that there will be no more. Call
    /// `done` or `put_back` after it.
    ///
    /// Work ahead of the user leaves one worker free, if there are several, and
    /// only one worker at a time does such work on a photo that takes much
    /// memory. Of those that take much, no more are given than the decoder does
    /// at once.
    pub fn next(&self) -> Option<(Job, Place)> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some((order, place)) = state.first_allowed(&self.limits)
                && let Some(Waiting { job, wanted, .. }) = state.waiting.remove(&order)
            {
                let key = (job.photo, job.task);
                state.orders.remove(&key);
                state.started.insert((key, job.revision), wanted);
                state.enter(place);
                return Some((job, place));
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Ends a job that `next` gave.
    pub fn done(&self, place: Place) {
        let mut state = self.lock();
        state.leave(place);
        // The worker itself looks for more, and there is room for only one, unless
        // all were waiting for this to end.
        if place != Place::Spare && state.others == 0 {
            drop(state);
            self.changed.notify_all();
        }
    }

    /// Returns a job, given as `Place::Now`, `Ahead` or `Spare`, that turned out to
    /// take much memory. It is given again when there is room for that, unless
    /// the user has gone on to other photos.
    pub fn put_back(&self, job: Job, place: Place) {
        let mut state = self.lock();
        state.leave(place);
        let key = (job.photo, job.task);
        // As in `prioritize`, what the user has left is no longer wanted.
        let is_left = !state.ranks.is_empty() && !state.ranks.contains_key(&job.photo);
        // If neither is true, it is out of date.
        if let Some(wanted) = state.started.remove(&(key, job.revision))
            && !state.orders.contains_key(&key)
            && (!is_left || job.fill)
        {
            let wanted = wanted && !is_left;
            state.insert(Waiting {
                job,
                wanted,
                large: true,
            });
        }
        if place != Place::Spare && state.others == 0 {
            drop(state);
            self.changed.notify_all();
        }
    }

    /// Whether a job is waiting or being done, for any revision.
    pub fn contains(&self, photo: PhotoId, task: Task) -> bool {
        let state = self.lock();
        let key = (photo, task);
        state.orders.contains_key(&key) || state.started.keys().any(|(other, _)| *other == key)
    }

    /// Whether somebody waits for the result of a job that is being done.
    pub fn is_waited_for(&self, job: &Job) -> bool {
        let key = ((job.photo, job.task), job.revision);
        self.lock().started.get(&key).copied().unwrap_or(false)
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

    /// The waiting jobs of a photo that was moved will read it where it is now.
    pub fn relocate(&self, photo: PhotoId, source: &Arc<Source>) {
        let mut state = self.lock();
        for task in TASKS {
            let order = state.orders.get(&(photo, task)).copied();
            if let Some(waiting) = order.and_then(|order| state.waiting.get_mut(&order)) {
                waiting.job.source = Arc::clone(source);
            }
        }
    }

    /// The result of a job may be that of another file, or of none. To be called
    /// before the library gets it.
    pub fn doubt(&self, photo: PhotoId) {
        self.lock().doubtful.insert(photo);
    }

    pub fn is_doubtful(&self, photo: PhotoId) -> bool {
        self.lock().doubtful.contains(&photo)
    }

    /// Whether there was a `doubt` since the last time.
    pub fn take_doubt(&self, photo: PhotoId) -> bool {
        self.lock().doubtful.remove(&photo)
    }

    /// Drops the waiting jobs of one photo.
    pub fn forget(&self, photo: PhotoId) {
        let mut state = self.lock();
        for task in TASKS {
            state.remove(&(photo, task));
        }
        state.doubtful.remove(&photo);
    }

    /// Drops the waiting jobs of this kind.
    pub fn drop_task(&self, task: Task) {
        let mut state = self.lock();
        let keys = state.orders.keys().copied();
        let keys: Vec<_> = keys.filter(|(_, other)| *other == task).collect();
        for key in keys {
            state.remove(&key);
        }
    }

    /// Drops every waiting job.
    pub fn clear(&self) {
        let mut state = self.lock();
        *state = State {
            closed: state.closed,
            arrivals: state.arrivals,
            ahead: state.ahead,
            large_ahead: state.large_ahead,
            large_now: state.large_now,
            spare: state.spare,
            others: state.others,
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
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::SystemTime;

    use crate::jobs::{Look, Source};

    use super::*;

    const GRID: Task = Task::Image(Size::Grid, Look::Original);
    const LARGE: Task = Task::Image(Size::Large, Look::Original);

    fn job(photo: u32, task: Task) -> Job {
        Job {
            photo: PhotoId(photo),
            task,
            revision: 1,
            fill: matches!(task, GRID | Task::Metadata | Task::Sharpness),
            source: Arc::new(Source {
                path: PathBuf::new(),
                root: Path::new("").into(),
                is_recursive: false,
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

    /// The next job, which then no longer counts against the limits.
    fn start(queue: &Queue) -> Job {
        let (job, place) = queue.next().unwrap();
        queue.done(place);
        job
    }

    /// Everything waiting, in the order in which it would be done.
    fn order(queue: &Queue) -> Vec<(u32, Task)> {
        let waiting = queue.lock().waiting.len();
        (0..waiting)
            .map(|_| start(queue))
            .map(|job| (job.photo.0, job.task))
            .collect()
    }

    #[test]
    fn photos_come_in_the_order_of_their_importance() {
        let queue = Queue::new(3);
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
    fn the_sharpness_is_measured_when_all_else_is_done() {
        let queue = Queue::new(3);
        for photo in 0..3 {
            queue.put(job(photo, Task::Sharpness), false);
        }
        queue.prioritize(Some(PhotoId(2)), &ids(&[2, 1]), &[]);
        for photo in 0..3 {
            queue.put(job(photo, GRID), false);
        }
        queue.put(job(0, Task::Metadata), false);
        queue.put(job(2, LARGE), true);
        let mut order = order(&queue);
        let last = order.split_off(5);
        assert!(order.iter().all(|(_, task)| *task != Task::Sharpness));
        assert!(last.iter().all(|(_, task)| *task == Task::Sharpness));
        assert_eq!(last.len(), 3);
    }

    #[test]
    fn nothing_is_measured_while_other_work_is_being_done() {
        let queue = Queue::new(6);
        for photo in 0..5 {
            queue.put(job(photo, Task::Sharpness), false);
        }
        let next = |queue: &Queue| queue.lock().first_allowed(&queue.limits);
        let (_, first) = queue.next().unwrap();
        assert_eq!(first, Place::Spare);
        queue.put(job(7, GRID), true);
        let (grid, now) = queue.next().unwrap();
        assert_eq!((grid.task, now), (GRID, Place::Now));
        assert_eq!(next(&queue), None, "it would slow that down");
        // All workers go on once it is done, and not only the one that did it.
        std::thread::scope(|scope| {
            let other = scope.spawn(|| queue.next().unwrap().1);
            queue.done(now);
            assert_eq!(other.join().unwrap(), Place::Spare);
        });
        queue.done(first);
        let (large, place) = queue.next().unwrap();
        queue.put_back(large, place);
        assert_eq!(queue.next().unwrap().1, Place::Spare);
        queue.clear();
        assert_eq!(queue.lock().ahead, 2);
    }

    #[test]
    fn a_third_of_the_workers_measures() {
        for (workers, expected) in [(1, 1), (2, 1), (3, 1), (6, 2), (8, 3), (9, 3)] {
            let queue = Queue::new(workers);
            for photo in 0..10 {
                queue.put(job(photo, Task::Sharpness), false);
            }
            let next = |queue: &Queue| queue.lock().first_allowed(&queue.limits);
            for _ in 0..expected {
                assert_eq!(queue.next().unwrap().1, Place::Spare);
            }
            assert_eq!(next(&queue), None, "{workers}");
            // The others are there for the rest, also for what is only ahead.
            if workers > 2 {
                queue.put(job(20, GRID), false);
                let (_, place) = queue.next().unwrap();
                assert_eq!(place, Place::Ahead);
                queue.done(place);
            }
            queue.done(Place::Spare);
            assert_eq!(queue.next().unwrap().1, Place::Spare);
            queue.clear();
            queue.put(job(30, Task::Sharpness), false);
            assert_eq!(next(&queue), None, "{workers}, those begun still count");
        }
    }

    #[test]
    fn a_large_photo_is_measured_as_one_of_that_third() {
        let queue = Queue::new(6);
        for photo in 0..3 {
            queue.put(job(photo, Task::Sharpness), false);
        }
        let (large, place) = queue.next().unwrap();
        assert_eq!(queue.next().unwrap().1, Place::Spare);
        queue.put_back(large, place);
        assert_eq!(queue.next().unwrap().1, Place::Spare);
        let next = |queue: &Queue| queue.lock().first_allowed(&queue.limits);
        assert_eq!(next(&queue), None);
        queue.done(Place::Spare);
        assert_eq!(queue.next().unwrap().1, Place::LargeAhead);
        queue.put(job(3, Task::Sharpness), false);
        assert_eq!(next(&queue), None, "two are being measured");
    }

    #[test]
    fn one_kind_of_work_can_be_dropped() {
        let queue = Queue::new(3);
        for photo in 0..3 {
            queue.put(job(photo, Task::Sharpness), false);
            queue.put(job(photo, Task::Metadata), false);
        }
        queue.drop_task(Task::Sharpness);
        let expected = [0, 1, 2].map(|photo| (photo, Task::Metadata));
        assert_eq!(order(&queue), expected);
    }

    #[test]
    fn what_is_no_longer_wanted_is_dropped_or_left_for_last() {
        let queue = Queue::new(3);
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
        let queue = Queue::new(3);
        queue.put(job(1, GRID), false);
        queue.put(job(1, GRID), true);
        let first = start(&queue);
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
        let queue = Queue::new(3);
        queue.put(job(1, GRID), false);
        let started = start(&queue);
        queue.put(job(1, GRID), true);
        assert!(queue.is_wanted(&started));

        queue.put(job(2, GRID), false);
        let started = start(&queue);
        assert!(!queue.is_wanted(&started));
        // Its result has no pixels, so it has to be done again.
        queue.put(job(2, GRID), true);
        assert_eq!(order(&queue), [(2, GRID)]);
    }

    #[test]
    fn a_newer_revision_replaces_a_waiting_job() {
        let queue = Queue::new(3);
        let newer = |photo| Job {
            revision: 2,
            ..job(photo, GRID)
        };
        queue.put(job(1, GRID), true);
        queue.put(newer(1), false);
        let started = start(&queue);
        assert_eq!(started.revision, 2);
        assert!(queue.is_wanted(&started));

        queue.put(job(2, GRID), true);
        start(&queue);
        queue.put(newer(2), true);
        assert_eq!(start(&queue).revision, 2);
        assert_eq!(order(&queue), []);
    }

    #[test]
    fn work_ahead_leaves_a_worker_for_what_is_on_screen() {
        let queue = Queue::new(3);
        for photo in 1..5 {
            queue.put(job(photo, GRID), false);
        }
        queue.prioritize(None, &[], &ids(&[2]));
        let (near, place) = queue.next().unwrap();
        assert_eq!((near.photo, place), (PhotoId(2), Place::Ahead));
        assert_eq!(queue.next().unwrap().1, Place::Ahead);
        assert_eq!(queue.lock().first_allowed(&queue.limits), None);
        // A free worker is woken when a waiting photo gets on screen.
        std::thread::scope(|scope| {
            let third = scope.spawn(|| queue.next().unwrap());
            queue.prioritize(Some(PhotoId(4)), &[], &[]);
            let (job, place) = third.join().unwrap();
            assert_eq!((job.photo, place), (PhotoId(4), Place::Now));
        });
        queue.done(Place::Ahead);
        assert_eq!(queue.next().unwrap().0.photo, PhotoId(3));
        // A single worker has to do everything.
        let queue = Queue::new(1);
        queue.put(job(1, GRID), false);
        assert_eq!(queue.next().unwrap().1, Place::Ahead);
    }

    #[test]
    fn large_photos_ahead_are_done_one_at_a_time() {
        let queue = Queue::new(8);
        for photo in 1..5 {
            queue.put(job(photo, GRID), false);
        }
        for _ in 1..4 {
            let (large, place) = queue.next().unwrap();
            assert_eq!(place, Place::Ahead);
            queue.put_back(large, Place::Ahead);
        }
        assert_eq!(queue.next().unwrap().0.photo, PhotoId(4), "the small one");
        let (first, place) = queue.next().unwrap();
        assert_eq!((first.photo, place), (PhotoId(1), Place::LargeAhead));
        assert_eq!(queue.lock().first_allowed(&queue.limits), None);
        queue.prioritize(Some(PhotoId(3)), &[], &[]);
        let (focused, place) = queue.next().unwrap();
        assert_eq!((focused.photo, place), (PhotoId(3), Place::LargeNow));
        queue.done(Place::LargeAhead);
        let (second, place) = queue.next().unwrap();
        assert_eq!((second.photo, place), (PhotoId(2), Place::LargeAhead));
    }

    #[test]
    fn passing_large_photos_leaves_workers_for_the_last_one() {
        const FULL: Task = Task::Image(Size::Full, Look::Original);
        let workers = 8;
        let queue = Queue::new(workers);
        let mut busy = Vec::new();
        for photo in 1..9 {
            queue.prioritize(Some(PhotoId(photo)), &[], &ids(&[photo + 1]));
            queue.put(job(photo, FULL), true);
            if queue.lock().first_allowed(&queue.limits).is_some() {
                busy.push(queue.next().unwrap());
            }
        }
        // As many as the decoder does at once. More would only wait there.
        assert_eq!(busy.len(), 2);
        queue.put(job(8, LARGE), true);
        assert_eq!(start(&queue).task, LARGE);
        let (_, place) = busy.remove(0);
        queue.done(place);
        let (next, _) = queue.next().unwrap();
        assert_eq!((next.photo, next.task), (PhotoId(8), FULL));
        assert_eq!(order(&queue), [], "the others are not wanted any more");
    }

    #[test]
    fn a_photo_found_to_be_large_waits_its_turn_and_is_dropped_when_left() {
        let queue = Queue::new(8);
        for photo in 1..4 {
            queue.prioritize(Some(PhotoId(photo)), &[], &[]);
            queue.put(job(photo, LARGE), true);
            let (large, place) = queue.next().unwrap();
            queue.put_back(large, place);
        }
        let (last, place) = queue.next().unwrap();
        assert_eq!((last.photo, place), (PhotoId(3), Place::LargeNow));
        // Left while a worker found out.
        queue.put(job(3, GRID), true);
        let (grid, place) = queue.next().unwrap();
        queue.prioritize(Some(PhotoId(4)), &[], &[]);
        queue.put(job(4, LARGE), true);
        let (other, other_place) = queue.next().unwrap();
        queue.prioritize(Some(PhotoId(5)), &[], &[]);
        queue.put_back(other, other_place);
        queue.put_back(grid, place);
        // Every photo gets a thumbnail in the end.
        assert_eq!(order(&queue), [(3, GRID)]);
    }

    #[test]
    fn a_job_put_back_is_still_wanted_unless_out_of_date() {
        let queue = Queue::new(8);
        queue.put(job(1, GRID), false);
        let (large, _) = queue.next().unwrap();
        queue.put(job(1, GRID), true);
        queue.put_back(large, Place::Ahead);
        let (large, place) = queue.next().unwrap();
        assert!(queue.is_wanted(&large));
        queue.done(place);

        queue.put(job(2, GRID), false);
        let (old, _) = queue.next().unwrap();
        queue.put(
            Job {
                revision: 2,
                ..job(2, GRID)
            },
            false,
        );
        queue.put_back(old, Place::Ahead);
        assert_eq!(start(&queue).revision, 2);
        assert_eq!(order(&queue), []);

        queue.put(job(3, GRID), false);
        let (old, _) = queue.next().unwrap();
        queue.clear();
        queue.put_back(old, Place::Ahead);
        assert_eq!(order(&queue), []);
        assert_eq!(queue.lock().ahead, 0);
    }
}
