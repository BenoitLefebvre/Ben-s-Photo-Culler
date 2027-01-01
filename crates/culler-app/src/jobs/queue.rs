//! The order in which jobs are done.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use culler_core::PhotoId;
use culler_image::LARGE_IMAGE;

use super::{Job, Look, Size, Source, TASKS, Task, estimate};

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

/// Rank, how slow it is and so how late within the rank, position within the
/// rank, step within the photo, order of arrival.
type Order = (Rank, u8, u32, u8, u64);
type JobKey = (PhotoId, Task);

/// How many photos that take much memory are worked on at once: as many as the
/// decoder allows. A worker with one more would only wait there, also when the
/// user has long gone on to another photo.
///
/// Developing a RAW always takes much. At `Size::Large` it counts as two, so
/// that it is done alone: two would go over the app's limit of 4 GB once the
/// images held in memory have reached theirs.
const LARGE_LIMIT: usize = 2;
/// How many photos are unpacked at once to be kept.
const MOST_KEEPING: usize = 2;

/// How many workers may do what nobody is waiting for.
struct Limits {
    /// All of it.
    ahead: usize,
    /// Measuring the sharpness. The others are free for what the user does next,
    /// since work that has begun is finished first.
    spare: usize,
}

/// The bytes for images held in memory and for all work together. The app is to
/// stay below 4 GB with its helpers. Of that, 1 GB goes to compressed images,
/// 0.5 GB to textures, 0.2 GB to the programs themselves, and 0.2 GB is spare.
const ROOM: usize = 2_100_000_000;
/// What work that does not fit otherwise may take of the spare part.
const SPARE: usize = 200_000_000;
/// What compressed images give way to, for an image with every pixel on screen that
/// does not fit otherwise.
const LENT: usize = 600_000_000;
/// All that images with every pixel can take on screen: those that are there, and
/// what it takes to decode one more.
pub(crate) const MOST_FOR_FULL: usize = ROOM + LENT;
/// The most bytes of images to hold while a RAW is developed at `Size::Large`.
const DEVELOPING_LIMIT: usize = 600_000_000;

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
    /// Photos that are visible only as thumbnails, next to the focused one.
    beside: HashMap<PhotoId, u32>,
    waiting: BTreeMap<Order, Waiting>,
    /// Where each job is in `waiting`.
    orders: HashMap<JobKey, Order>,
    /// Jobs started whose result the library does not have yet, by key and
    /// revision, and whether somebody waits for them.
    started: HashMap<(JobKey, u64), bool>,
    /// Photos of which something was read when their file was not the one listed.
    doubtful: HashSet<PhotoId>,
    /// Photos of which a job was started since the last `note_begun`, if any.
    begun: HashSet<PhotoId>,
    /// From which revision on the images of a photo can be kept, if not all.
    /// Stays when the photo is forgotten, as a job can still be at it.
    good_from: HashMap<PhotoId, u64>,
    arrivals: u64,
    /// Jobs being done that nobody was waiting for, and whether one of them
    /// takes much memory.
    ahead: usize,
    large_ahead: bool,
    /// All that are being done, and those of them that are `Place::Spare`.
    busy: usize,
    spare: usize,
    /// How much of `LARGE_LIMIT` they use.
    large: usize,
    /// Those that develop a RAW, and whether one does so at `Size::Large`.
    developing: usize,
    developing_large: bool,
    /// How many photos are being unpacked, and whether pieces are being made.
    keeping: usize,
    makes_pieces: bool,
    /// Whether work ahead of the user waits for pieces on screen.
    holds_ahead: bool,
    /// What each job being done takes.
    taken: Vec<Taken>,
    /// The bytes of images that must stay in memory.
    held: usize,
    closed: bool,
}

struct Taken {
    key: JobKey,
    revision: u64,
    bytes: usize,
    is_quick: bool,
}

struct Waiting {
    job: Job,
    wanted: bool,
    /// What it takes, by estimate.
    bytes: usize,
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
    /// Develops a RAW. `share` is what it uses of `LARGE_LIMIT`.
    Developing {
        is_ahead: bool,
        share: usize,
    },
    /// Like `Ahead`, but only while there is nothing else to do, and by few
    /// workers.
    Spare,
    /// Unpacks a RAW, in a helper of its own. It mostly waits for the drive and one
    /// processor.
    Keeping,
    /// Makes pieces of a RAW.
    Pieces,
}

impl Place {
    fn is_ahead(self) -> bool {
        match self {
            Self::Ahead | Self::LargeAhead | Self::Spare => true,
            Self::Now | Self::LargeNow | Self::Keeping | Self::Pieces => false,
            Self::Developing { is_ahead, .. } => is_ahead,
        }
    }

    /// Whether it develops a RAW at `Size::Large`, which is done alone.
    fn develops_large(self) -> bool {
        matches!(self, Self::Developing { share, .. } if share == LARGE_LIMIT)
    }

    /// What it uses of `LARGE_LIMIT`.
    fn share(self) -> usize {
        match self {
            Self::Now | Self::Ahead | Self::Spare | Self::Keeping => 0,
            Self::LargeNow | Self::LargeAhead | Self::Pieces => 1,
            Self::Developing { share, .. } => share,
        }
    }
}

impl Waiting {
    fn place(&self, is_ahead: bool) -> Place {
        match self.job.task {
            Task::Image(size, Look::Developed) => Place::Developing {
                is_ahead,
                share: if size == Size::Grid { 1 } else { LARGE_LIMIT },
            },
            Task::Image(Size::Full, _) if is_ahead => Place::LargeAhead,
            Task::Image(Size::Full, _) => Place::LargeNow,
            Task::Sharpness if self.job.needs <= LARGE_IMAGE => Place::Spare,
            Task::Keep => Place::Keeping,
            Task::Pieces => Place::Pieces,
            _ => match (self.job.needs > LARGE_IMAGE, is_ahead) {
                (true, true) => Place::LargeAhead,
                (true, false) => Place::LargeNow,
                (false, true) => Place::Ahead,
                (false, false) => Place::Now,
            },
        }
    }
}

impl State {
    /// The first job that can be done now.
    fn first_allowed(&self, limits: &Limits) -> Option<(Order, Place)> {
        let mut room = LARGE_LIMIT - self.large;
        let taken = self.held + self.work();
        let is_quick_free = !self.taken.iter().any(|taken| taken.is_quick);
        for (&order, waiting) in &self.waiting {
            if self.holds_ahead && self.is_ahead(order.0, &waiting.job) {
                continue;
            }
            if waiting.job.task == Task::Sharpness
                && (self.others() > 0 || self.spare >= limits.spare)
            {
                // It would slow down what is being done. Only more of these follow,
                // and what is to be done after them.
                return None;
            }
            let is_ahead = matches!(order.0, Rank::Near | Rank::Background);
            let place = waiting.place(is_ahead);
            if is_ahead && (self.ahead >= limits.ahead || (place.share() > 0 && self.large_ahead)) {
                continue;
            }
            if place.share() > room {
                // Smaller ones must not pass it, or it might wait forever.
                room = 0;
                continue;
            }
            let is_last = self.busy >= limits.ahead;
            if (place == Place::Keeping && (self.keeping >= MOST_KEEPING || is_last))
                || (place == Place::Pieces && self.makes_pieces)
            {
                continue;
            }
            if matches!(place, Place::Developing { .. } | Place::Pieces) && is_last {
                if is_ahead {
                    continue;
                }
                // Would take the last worker. That one waits for another to
                // finish instead of starting what comes after this.
                return None;
            }
            if order.0 == Rank::Near
                && waiting.job.task.is_full()
                && self.held + waiting.bytes > ROOM + SPARE
            {
                // It may never be looked at.
                continue;
            }
            if waiting.job.task == Task::Sharpness
                && place == Place::LargeAhead
                && self.held > DEVELOPING_LIMIT
                && self.held + waiting.bytes > ROOM + SPARE
            {
                // The memory is free again once other photos are looked at. With
                // little held, it is done even if it never fits.
                continue;
            }
            // The photo being viewed gets its quick images one by one even
            // beside work that leaves no room, or moving on would have to wait
            // for that. And what never fits is done alone.
            let is_urgent = order.0 == Rank::Focused && place.share() == 0 && is_quick_free;
            let is_sharp = order.0 <= Rank::Visible && waiting.job.task.is_full();
            let room = match is_sharp && self.held + waiting.bytes > ROOM {
                true => ROOM + LENT,
                false => ROOM,
            };
            if taken + waiting.bytes > room && self.busy > 0 && !is_urgent {
                // Smaller ones must not pass it either.
                return None;
            }
            return Some((order, place));
        }
        None
    }

    /// Whether nobody looks at the result yet. In the filmstrip, the next photo is on
    /// screen as a thumbnail only.
    fn is_ahead(&self, rank: Rank, job: &Job) -> bool {
        let is_large = matches!(job.task, Task::Image(Size::Large | Size::Full, _));
        matches!(rank, Rank::Near | Rank::Background)
            || is_large && self.beside.contains_key(&job.photo)
    }

    /// How many are being done, except as `Place::Spare`.
    fn others(&self) -> usize {
        self.busy - self.spare
    }

    /// Ends the count of one start of this job. There can be two, if the result
    /// of the first is of no use to somebody who asked later.
    fn give_back(&mut self, job: &Job) {
        let key = (job.photo, job.task);
        let is_it = |taken: &Taken| (taken.key, taken.revision) == (key, job.revision);
        if let Some(at) = self.taken.iter().position(is_it) {
            self.taken.swap_remove(at);
        }
    }

    /// Nobody waits any more for these jobs that have begun, if they develop a RAW.
    fn give_up_developing(&mut self, is_it: impl Fn(&JobKey, u64) -> bool) {
        for ((key, revision), is_wanted) in &mut self.started {
            *is_wanted &= !key.1.is_developing() || !is_it(key, *revision);
        }
    }

    /// The bytes that all work takes.
    fn work(&self) -> usize {
        self.taken.iter().map(|taken| taken.bytes).sum()
    }

    fn enter(&mut self, place: Place) {
        self.busy += 1;
        self.spare += usize::from(place == Place::Spare);
        self.large += place.share();
        self.developing += usize::from(matches!(place, Place::Developing { .. }));
        self.developing_large |= place.develops_large();
        self.keeping += usize::from(place == Place::Keeping);
        self.makes_pieces |= place == Place::Pieces;
        self.ahead += usize::from(place.is_ahead());
        self.large_ahead |= place.is_ahead() && place.share() > 0;
    }

    fn leave(&mut self, place: Place) {
        self.busy -= 1;
        self.spare -= usize::from(place == Place::Spare);
        self.large -= place.share();
        self.developing -= usize::from(matches!(place, Place::Developing { .. }));
        self.developing_large &= !place.develops_large();
        self.keeping -= usize::from(place == Place::Keeping);
        self.makes_pieces &= place != Place::Pieces;
        self.ahead -= usize::from(place.is_ahead());
        self.large_ahead &= !(place.is_ahead() && place.share() > 0);
    }

    fn insert(&mut self, mut new: Waiting) {
        new.bytes = estimate::bytes(&new.job);
        let Waiting { job, wanted, .. } = &new;
        let wanted = *wanted;
        let (rank, position) = match self.ranks.get(&job.photo) {
            // Not even of the photo on screen before anything else.
            _ if job.task == Task::Sharpness => (Rank::Background, 2),
            Some(&place) => match (self.beside.get(&job.photo), job.task) {
                // It may never be looked at so closely.
                (Some(&position), Task::Image(Size::Full, _) | Task::Keep | Task::Pieces) => {
                    (Rank::Near, position)
                }
                // Before the thumbnails: it is looked at next, and gives one too.
                (Some(&position), Task::Image(Size::Large, Look::Developed)) => {
                    (Rank::Visible, position)
                }
                _ => place,
            },
            None if wanted => (Rank::Asked, 0),
            // All metadata first, since sorting needs the capture times.
            None => (Rank::Background, u32::from(job.task != Task::Metadata)),
        };
        self.arrivals += 1;
        let delay = match rank {
            Rank::Focused => 0,
            // Before the rest of the folder is developed, which takes far longer.
            _ if job.task == Task::Sharpness => 1,
            _ if job.task.is_developing() => 2,
            // Every photo on screen is there before one of them gets every pixel.
            Rank::Visible if job.task.is_full() || job.task == Task::Keep => 1,
            // Each needs its large image first.
            _ if job.task == Task::Pieces => 3,
            _ => 0,
        };
        let order = (rank, delay, position, job.task.step(), self.arrivals);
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
    pub fn put(&self, mut job: Job, wanted: bool) {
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
            // Else more is known now about what it takes.
            && old.job.dimensions == job.dimensions
        {
            return;
        }
        // What is developed of the photo as it was is of no use any more.
        state.give_up_developing(|other, revision| *other == key && revision < job.revision);
        let old = state.remove(&key);
        let same = old.as_ref().filter(|old| old.job.revision == job.revision);
        job.needs = same.map_or(job.needs, |old| old.job.needs);
        state.insert(Waiting {
            job,
            wanted: wanted || old.as_ref().is_some_and(|old| old.wanted),
            bytes: 0,
        });
        drop(state);
        self.changed.notify_one();
    }

    /// Sets which photos come first. What was wanted of other photos no longer
    /// is, until it is `put` again.
    pub fn prioritize(&self, focused: Option<PhotoId>, visible: &[PhotoId], near: &[PhotoId]) {
        let mut ranks = HashMap::new();
        let mut beside = HashMap::new();
        let focused = focused.as_slice();
        // The first places are for those beside the focused photo.
        let first_visible = near.len() as u32;
        for (rank, photos, first) in [
            (Rank::Focused, focused, 0),
            (Rank::Visible, visible, first_visible),
            (Rank::Near, near, 0),
        ] {
            for (position, &photo) in (first..).zip(photos) {
                let place = *ranks.entry(photo).or_insert((rank, position));
                if rank == Rank::Near && place.0 == Rank::Visible {
                    beside.insert(photo, position);
                }
            }
        }
        let mut state = self.lock();
        // Developing takes long enough to stop halfway.
        for (((photo, task), _), is_wanted) in &mut state.started {
            *is_wanted &= !task.is_developing() || ranks.contains_key(photo);
        }
        state.beside = beside;
        let old = std::mem::replace(&mut state.ranks, ranks);
        let asked = (Rank::Asked, 0, 0, 0, 0)..(Rank::Background, 0, 0, 0, 0);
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

    /// Whether work ahead of the user is to wait, since pieces on screen are missing.
    /// What has begun goes on.
    pub fn hold_ahead(&self, holds: bool) {
        let was_held = std::mem::replace(&mut self.lock().holds_ahead, holds);
        if was_held && !holds {
            self.changed.notify_all();
        }
    }

    pub fn holds_ahead(&self) -> bool {
        self.lock().holds_ahead
    }

    /// Waits for the next job. `None` means that there will be no more. Call
    /// `done` or `put_back` after it.
    ///
    /// Work ahead of the user leaves one worker free, if there are several, and
    /// only one worker at a time does such work on a photo that takes much
    /// memory. So one of two such photos can still be started for the user,
    /// except while a RAW is developed at `Size::Large`, which is done alone. That
    /// gives way to the photo being viewed once it is read. Of those that take
    /// much, no more are given than the decoder does at once. Developing a RAW
    /// leaves one worker free as well, even if the user waits for it.
    ///
    /// All of it together, with the images that must stay, keeps within `ROOM`, or
    /// `LENT` more for what is on screen with every pixel.
    pub fn next(&self) -> Option<(Job, Place)> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some((order, place)) = state.first_allowed(&self.limits)
                && let Some(waiting) = state.waiting.remove(&order)
            {
                let Waiting {
                    job, wanted, bytes, ..
                } = waiting;
                let key = (job.photo, job.task);
                state.orders.remove(&key);
                state.started.insert((key, job.revision), wanted);
                state.begun.insert(job.photo);
                state.enter(place);
                let taken = Taken {
                    key,
                    revision: job.revision,
                    bytes,
                    is_quick: place.share() == 0 && !matches!(place, Place::Spare | Place::Keeping),
                };
                state.taken.push(taken);
                if place.share() > 0 || state.first_allowed(&self.limits).is_some() {
                    // There may be room for one more, or others may have waited
                    // for this to go first.
                    self.changed.notify_all();
                }
                return Some((job, place));
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// How many bytes of images can be held beside the work being done, and how
    /// many at the very most, for those that are better kept.
    pub fn room_for_images(&self) -> (usize, usize) {
        let state = self.lock();
        let work = state.work();
        let room = ROOM.saturating_sub(work);
        let most = (ROOM + SPARE).saturating_sub(work);
        match state.developing_large {
            true => (room.min(DEVELOPING_LIMIT), most),
            false => (room, most),
        }
    }

    /// How many bytes compressed images have to give up for now, and whether that
    /// is for an image with every pixel.
    pub fn lent(&self) -> (usize, bool) {
        let state = self.lock();
        let bytes = (state.held + state.work()).saturating_sub(ROOM).min(LENT);
        (bytes, state.taken.iter().any(|taken| taken.key.1.is_full()))
    }

    /// Says how many bytes of images must stay in memory. Work has to do with
    /// the rest.
    pub fn set_held(&self, bytes: usize) {
        let mut state = self.lock();
        let has_more_room = bytes < std::mem::replace(&mut state.held, bytes);
        drop(state);
        if has_more_room {
            self.changed.notify_all();
        }
    }

    /// Ends a job that `next` gave.
    pub fn done(&self, job: &Job, place: Place) {
        let mut state = self.lock();
        state.leave(place);
        state.give_back(job);
        // The worker itself looks for more, and there is room for only one, unless
        // all were waiting for this to end.
        if place != Place::Spare && state.others() == 0 {
            drop(state);
            self.changed.notify_all();
        }
    }

    /// Returns a job that was not finished: one given as `Place::Now`,
    /// `Ahead` or `Spare` that turned out to take more memory, or one that develops
    /// a RAW and `is_in_the_way`. It is given again when its turn comes and there
    /// is room, unless the user has gone on to other photos. The photo being
    /// viewed always goes before it, so it cannot come back without need.
    pub fn put_back(&self, job: Job, place: Place) {
        let mut state = self.lock();
        state.leave(place);
        let key = (job.photo, job.task);
        state.give_back(&job);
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
                bytes: 0,
            });
        }
        if place != Place::Spare && state.others() == 0 {
            drop(state);
            self.changed.notify_all();
        }
    }

    /// Whether anything is waiting or being done.
    pub fn is_busy(&self) -> bool {
        let state = self.lock();
        state.busy > 0 || !state.waiting.is_empty()
    }

    /// The largest size at which a RAW is being developed.
    #[cfg(test)]
    pub fn developing(&self) -> Option<Size> {
        let state = self.lock();
        match state.developing {
            0 => None,
            _ if state.developing_large => Some(Size::Large),
            _ => Some(Size::Grid),
        }
    }

    /// Whether the photo that the user looks at waits, and is another one than
    /// that of `job`. Unpacking it does not count, which runs beside all others.
    pub fn is_in_the_way(&self, job: &Job) -> bool {
        let state = self.lock();
        let mut waiting = state.waiting.iter();
        let first = waiting.find(|(_, waiting)| waiting.job.task != Task::Keep);
        first.is_some_and(|(order, first)| order.0 == Rank::Focused && first.job.photo != job.photo)
    }

    /// Whether the large image of another photo on screen waits or is being made.
    /// That gives way to all work for the photo with the focus, and would have to
    /// begin again.
    pub fn others_wait(&self, photo: PhotoId) -> bool {
        let state = self.lock();
        let is_on_screen = |photo: &PhotoId| {
            let place = state.ranks.get(photo);
            place.is_some_and(|(rank, _)| *rank <= Rank::Visible)
        };
        let waiting = state.orders.keys();
        let mut jobs = waiting.chain(state.started.keys().map(|(key, _)| key));
        jobs.any(|(other, task)| {
            *other != photo && matches!(task, Task::Image(Size::Large, _)) && is_on_screen(other)
        })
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

    /// Notes from now on which of these photos are being read.
    pub fn note_begun(&self, photos: &HashSet<PhotoId>) {
        let mut state = self.lock();
        let being_read = state.started.keys().map(|((photo, _), _)| *photo);
        let being_read: HashSet<_> = being_read.collect();
        let is_noted = |photo: &PhotoId| being_read.contains(photo) || !photos.contains(photo);
        state.begun.retain(is_noted);
    }

    /// Doubts what was read of a photo since `note_begun`: the file of another one
    /// had its name for a moment, which a look before and after can miss.
    pub fn doubt_begun(&self, photo: PhotoId) {
        let mut state = self.lock();
        if state.begun.contains(&photo) {
            state.doubtful.insert(photo);
        }
    }

    /// What jobs before this revision make of the photo is not to be kept.
    pub fn keep_from(&self, photo: PhotoId, revision: u64) {
        self.lock().good_from.insert(photo, revision);
    }

    /// Whether what the job made can be kept, see `keep_from`.
    pub fn can_keep(&self, job: &Job) -> bool {
        let state = self.lock();
        let from = state.good_from.get(&job.photo);
        from.is_none_or(|from| job.revision >= *from)
    }

    /// Drops the waiting jobs of one photo. Developing it ends once the RAW is read.
    pub fn forget(&self, photo: PhotoId) {
        let mut state = self.lock();
        state.give_up_developing(|(other, _), _| *other == photo);
        for task in TASKS {
            state.remove(&(photo, task));
        }
        state.doubtful.remove(&photo);
        state.begun.remove(&photo);
        drop(state);
        // Others may have waited for these to go first.
        self.changed.notify_all();
    }

    /// Drops the waiting jobs that develop a RAW at `Size::Large`, but not those of
    /// `kept`. One that has begun ends once the RAW is read, unless it is `put`
    /// again before. It would hold up every image with all pixels.
    pub fn drop_large_developing(&self, kept: &[PhotoId]) {
        let task = Task::Image(Size::Large, Look::Developed);
        let is_it = |(photo, other): &JobKey| *other == task && !kept.contains(photo);
        let mut state = self.lock();
        for ((key, _), is_wanted) in &mut state.started {
            *is_wanted &= !is_it(key);
        }
        self.drop_waiting(state, is_it);
    }

    /// Drops the waiting jobs of this kind.
    pub fn drop_task(&self, task: Task) {
        self.drop_waiting(self.lock(), |(_, other)| *other == task);
    }

    fn drop_waiting(&self, mut state: MutexGuard<State>, is_it: impl Fn(&JobKey) -> bool) {
        let keys = state.orders.keys().copied();
        let keys: Vec<_> = keys.filter(is_it).collect();
        for key in &keys {
            state.remove(key);
        }
        drop(state);
        // Others may have waited for these to go first.
        if !keys.is_empty() {
            self.changed.notify_all();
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
            busy: state.busy,
            spare: state.spare,
            large: state.large,
            developing: state.developing,
            developing_large: state.developing_large,
            keeping: state.keeping,
            makes_pieces: state.makes_pieces,
            taken: std::mem::take(&mut state.taken),
            held: state.held,
            ..State::default()
        };
        drop(state);
        self.changed.notify_all();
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

    use crate::jobs::Source;

    use super::*;

    const GRID: Task = Task::Image(Size::Grid, Look::Original);
    const LARGE: Task = Task::Image(Size::Large, Look::Original);
    const FULL: Task = Task::Image(Size::Full, Look::Original);
    const RAW_GRID: Task = Task::Image(Size::Grid, Look::Developed);
    const RAW_LARGE: Task = Task::Image(Size::Large, Look::Developed);

    fn job(photo: u32, task: Task) -> Job {
        Job {
            photo: PhotoId(photo),
            task,
            revision: 1,
            fill: matches!(task, GRID | RAW_GRID | Task::Metadata | Task::Sharpness),
            source: Arc::new(Source {
                path: PathBuf::new(),
                root: Path::new("").into(),
                is_recursive: false,
                size: 0,
                modified: SystemTime::UNIX_EPOCH,
            }),
            recipe: Arc::default(),
            dimensions: None,
            needs: 0,
        }
    }

    /// The job once the decoder has said that it takes much.
    fn refused(job: Job) -> Job {
        Job {
            needs: LARGE_IMAGE + 1,
            ..job
        }
    }

    fn ids(photos: &[u32]) -> Vec<PhotoId> {
        photos.iter().map(|&photo| PhotoId(photo)).collect()
    }

    /// The next job, which then no longer counts against the limits.
    fn start(queue: &Queue) -> Job {
        let (job, place) = queue.next().unwrap();
        queue.done(&job, place);
        job
    }

    /// Ends some job of this kind. Its bytes no longer count, nor do those of the
    /// others, which matters only to tests that call `done`.
    fn end(queue: &Queue, place: Place) {
        let mut state = queue.lock();
        state.leave(place);
        state.taken.clear();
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
        let (one, first) = queue.next().unwrap();
        assert_eq!(first, Place::Spare);
        queue.put(job(7, GRID), true);
        let (grid, now) = queue.next().unwrap();
        assert_eq!((grid.task, now), (GRID, Place::Now));
        assert_eq!(next(&queue), None, "it would slow that down");
        // All workers go on once it is done, and not only the one that did it.
        std::thread::scope(|scope| {
            let other = scope.spawn(|| queue.next().unwrap().1);
            queue.done(&grid, now);
            assert_eq!(other.join().unwrap(), Place::Spare);
        });
        queue.done(&one, first);
        let (large, place) = queue.next().unwrap();
        queue.put_back(refused(large), place);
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
            let mut last = None;
            for _ in 0..expected {
                let (job, place) = queue.next().unwrap();
                assert_eq!(place, Place::Spare);
                last = Some(job);
            }
            assert_eq!(next(&queue), None, "{workers}");
            // The others are there for the rest, also for what is only ahead.
            if workers > 2 {
                queue.put(job(20, GRID), false);
                let (grid, place) = queue.next().unwrap();
                assert_eq!(place, Place::Ahead);
                queue.done(&grid, place);
            }
            queue.done(&last.unwrap(), Place::Spare);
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
        let (small, _) = queue.next().unwrap();
        queue.put_back(refused(large), place);
        assert_eq!(queue.next().unwrap().1, Place::Spare);
        let next = |queue: &Queue| queue.lock().first_allowed(&queue.limits);
        assert_eq!(next(&queue), None);
        queue.done(&small, Place::Spare);
        assert_eq!(queue.next().unwrap().1, Place::LargeAhead);
        queue.put(job(3, Task::Sharpness), false);
        assert_eq!(next(&queue), None, "two are being measured");
    }

    fn assert_all_ended(queue: &Queue) {
        let state = queue.lock();
        let counts = [state.busy, state.spare, state.ahead, state.large];
        assert_eq!(counts, [0; 4]);
        assert_eq!((state.developing, state.work()), (0, 0));
        assert!(!state.large_ahead && !state.developing_large);
    }

    /// The large image has the brightness that pieces need.
    #[test]
    fn a_photo_is_unpacked_beside_its_large_image_and_gets_pieces_after_it() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &[], &[]);
        for task in [Task::Pieces, Task::Keep, RAW_LARGE] {
            queue.put(job(1, task), true);
        }
        let first = take_all(&queue);
        let tasks: Vec<_> = first.iter().map(|(job, _)| job.task).collect();
        assert_eq!(tasks, [Task::Keep, RAW_LARGE]);
        for (job, place) in &first {
            queue.done(job, *place);
        }
        let next = take_all(&queue);
        assert_eq!(next[0].0.task, Task::Pieces);
        queue.done(&next[0].0, next[0].1);
        assert_all_ended(&queue);
    }

    #[test]
    fn of_four_photos_two_are_unpacked_and_one_gets_pieces_at_a_time() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2, 3, 4]), &[]);
        for task in [Task::Keep, Task::Pieces] {
            for photo in 1..5 {
                queue.put(job(photo, task), true);
            }
        }
        let taken = take_all(&queue);
        let of = |task| -> Vec<_> {
            let found = taken.iter().filter(|(job, _)| job.task == task);
            found.map(|(job, _)| job.photo.0).collect()
        };
        assert_eq!(of(Task::Keep), [1, 2]);
        assert_eq!(of(Task::Pieces), [1]);
        // What they count stays when another folder is opened.
        queue.clear();
        queue.put(job(7, Task::Keep), true);
        queue.put(job(7, Task::Pieces), true);
        assert!(take_all(&queue).is_empty());
        for (job, place) in &taken {
            queue.done(job, *place);
        }
        assert_eq!(take_all(&queue).len(), 2);
    }

    #[test]
    fn what_is_around_waits_for_others_on_screen() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2]), &ids(&[3]));
        queue.put(job(1, RAW_LARGE), true);
        queue.put(job(2, RAW_GRID), true);
        queue.put(job(3, RAW_LARGE), true);
        assert!(!queue.others_wait(PhotoId(1)));
        queue.put(job(2, RAW_LARGE), true);
        assert!(queue.others_wait(PhotoId(1)));
        assert!(queue.others_wait(PhotoId(4)));
        // Nor does it make the other one begin again.
        queue.drop_task(RAW_GRID);
        queue.drop_task(RAW_LARGE);
        queue.put(job(2, RAW_LARGE), true);
        assert_eq!(queue.next().unwrap().0.photo, PhotoId(2));
        assert!(queue.others_wait(PhotoId(1)));
    }

    #[test]
    fn looking_closely_leaves_a_worker_for_the_next_photo() {
        for task in [Task::Keep, Task::Pieces] {
            let queue = Queue::new(2);
            queue.prioritize(Some(PhotoId(1)), &[], &[]);
            queue.put(job(1, GRID), true);
            let busy = take_all(&queue);
            queue.put(job(1, task), true);
            assert!(take_all(&queue).is_empty(), "{task:?}");
            queue.put(job(1, LARGE), true);
            assert_eq!(queue.next().unwrap().0.task, LARGE);
            queue.done(&busy[0].0, busy[0].1);
        }
    }

    /// Measuring takes a moment for each photo, developing a second and more.
    #[test]
    fn the_folder_is_measured_before_it_is_developed() {
        for workers in [1, 2, 3, 8] {
            let queue = Queue::new(workers);
            for photo in 0..4 {
                queue.put(job(photo, RAW_GRID), false);
                queue.put(job(photo, Task::Sharpness), false);
            }
            let mut done = Vec::new();
            loop {
                let mut taken = take_all(&queue);
                assert!(taken.len() <= workers);
                if taken.is_empty() {
                    break;
                }
                done.extend(taken.iter().map(|(job, _)| job.task));
                let (job, place) = taken.pop().unwrap();
                for (job, place) in &taken {
                    queue.done(job, *place);
                }
                queue.done(&job, place);
            }
            let expected = [[Task::Sharpness; 4], [RAW_GRID; 4]].concat();
            assert_eq!(done, expected, "{workers}");
            assert_all_ended(&queue);
        }
    }

    /// That runs beside a large image, which would begin again for nothing.
    #[test]
    fn a_photo_to_be_unpacked_is_in_nobodys_way() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2]), &[]);
        queue.put(job(1, Task::Keep), true);
        assert!(!queue.is_in_the_way(&job(2, RAW_LARGE)));
        queue.put(job(1, RAW_LARGE), true);
        assert!(queue.is_in_the_way(&job(2, RAW_LARGE)));
        assert!(!queue.is_in_the_way(&job(1, RAW_LARGE)));
    }

    /// Else the photo that is looked at closely would take much longer.
    #[test]
    fn work_ahead_waits_for_pieces_on_screen() {
        let queue = Queue::new(8);
        // As in the filmstrip, where 2 is a thumbnail and the next photo.
        queue.prioritize(Some(PhotoId(1)), &ids(&[2, 3]), &ids(&[2, 4]));
        queue.hold_ahead(true);
        for photo in 1..=5 {
            queue.put(job(photo, RAW_GRID), false);
        }
        for photo in [2, 4] {
            queue.put(job(photo, RAW_LARGE), true);
            queue.put(job(photo, LARGE), true);
        }
        queue.put(job(5, Task::Sharpness), false);
        queue.put(job(1, Task::Pieces), true);
        let mut done = Vec::new();
        loop {
            let taken = take_all(&queue);
            if taken.is_empty() {
                break;
            }
            for (job, place) in &taken {
                done.push((job.photo.0, job.task));
                queue.done(job, *place);
            }
        }
        done.sort_by_key(|(photo, _)| *photo);
        let expected = [
            (1, RAW_GRID),
            (1, Task::Pieces),
            (2, RAW_GRID),
            (3, RAW_GRID),
        ];
        assert_eq!(done.len(), 4, "{done:?}");
        assert!(expected.iter().all(|one| done.contains(one)), "{done:?}");

        // A worker that waits learns that it may go on.
        std::thread::scope(|scope| {
            let next = scope.spawn(|| queue.next().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert!(!next.is_finished());
            queue.hold_ahead(false);
            let (job, place) = next.join().unwrap();
            queue.done(&job, place);
        });
        loop {
            let taken = take_all(&queue);
            if taken.is_empty() {
                break;
            }
            for (job, place) in &taken {
                queue.done(job, *place);
            }
        }
        assert!(!queue.is_busy());
    }

    #[test]
    fn nothing_is_measured_while_a_photo_is_developed() {
        for (task, is_wanted) in [(RAW_GRID, false), (RAW_GRID, true), (RAW_LARGE, true)] {
            let queue = Queue::new(8);
            if is_wanted {
                queue.prioritize(Some(PhotoId(9)), &[], &[]);
            }
            queue.put(job(9, task), is_wanted);
            let developing = take_all(&queue);
            queue.put(job(1, Task::Sharpness), false);
            queue.put(job(2, RAW_GRID), false);
            assert!(take_all(&queue).is_empty(), "{task:?}");
            queue.done(&developing[0].0, developing[0].1);
            // What is measured does not keep the next from being developed.
            let next = take_all(&queue);
            let tasks: Vec<_> = next.iter().map(|(job, _)| job.task).collect();
            assert_eq!(tasks, [Task::Sharpness, RAW_GRID]);
            // What somebody waits for does not wait for the measuring.
            queue.prioritize(Some(PhotoId(3)), &[], &[]);
            queue.put(job(3, RAW_GRID), true);
            assert_eq!(photos(&take_all(&queue)), [3]);
        }
    }

    #[test]
    fn measuring_goes_on_one_by_one_beside_a_photo_that_leaves_no_room() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &[], &ids(&[2]));
        queue.set_held(ROOM + SPARE);
        // That of the neighbor has no room at all.
        queue.put(sized(2, FULL, 102), true);
        for photo in 3..6 {
            queue.put(sized(photo, Task::Sharpness, 45), false);
        }
        for photo in 3..6 {
            let one = take_all(&queue);
            assert_eq!(photos(&one), [photo]);
            // The photo being viewed does not wait for that.
            queue.put(sized(1, LARGE, 45), true);
            let quick = take_all(&queue);
            assert_eq!(photos(&quick), [1]);
            queue.done(&quick[0].0, quick[0].1);
            queue.received(&quick[0].0);
            queue.done(&one[0].0, one[0].1);
        }
        assert!(take_all(&queue).is_empty());
        assert_all_ended(&queue);
    }

    #[test]
    fn measuring_that_takes_much_waits_for_the_memory() {
        let queue = Queue::new(8);
        let large = |photo, needs| Job {
            needs,
            ..job(photo, Task::Sharpness)
        };
        queue.set_held(ROOM);
        queue.put(large(1, LARGE_IMAGE + 1), false);
        // More than there is room for at any time.
        queue.put(large(2, ROOM as u64), false);
        queue.put(job(3, Task::Sharpness), false);
        let mut measured = Vec::new();
        for (held, expected) in [
            (ROOM, vec![3]),
            (ROOM + SPARE - LARGE_IMAGE as usize, vec![]),
            (ROOM - LARGE_IMAGE as usize, vec![1]),
            (DEVELOPING_LIMIT + 1, vec![]),
            (DEVELOPING_LIMIT, vec![2]),
        ] {
            queue.set_held(held);
            let taken = take_all(&queue);
            assert_eq!(photos(&taken), expected, "{held}");
            for (job, place) in &taken {
                queue.done(job, *place);
                queue.received(job);
            }
            measured.extend(taken);
        }
        assert_eq!(measured.len(), 3);
        assert_all_ended(&queue);
    }

    #[test]
    fn developing_begins_at_once_when_nobody_wants_to_know_the_sharpness_any_more() {
        let queue = Arc::new(Queue::new(3));
        queue.put(job(1, Task::Sharpness), false);
        queue.put(job(2, Task::Sharpness), false);
        queue.put(job(3, RAW_GRID), false);
        let (one, place) = queue.next().unwrap();
        let (sender, found) = std::sync::mpsc::channel();
        let idle = Arc::clone(&queue);
        std::thread::spawn(move || sender.send(idle.next().unwrap().0.task));
        let wait = std::time::Duration::from_millis;
        assert!(found.recv_timeout(wait(200)).is_err());
        queue.drop_task(Task::Sharpness);
        assert_eq!(found.recv_timeout(wait(20_000)), Ok(RAW_GRID));
        queue.done(&one, place);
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
        end(&queue, Place::Ahead);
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
            queue.put_back(refused(large), Place::Ahead);
        }
        assert_eq!(queue.next().unwrap().0.photo, PhotoId(4), "the small one");
        let (first, place) = queue.next().unwrap();
        assert_eq!((first.photo, place), (PhotoId(1), Place::LargeAhead));
        assert_eq!(queue.lock().first_allowed(&queue.limits), None);
        queue.prioritize(Some(PhotoId(3)), &[], &[]);
        let (focused, place) = queue.next().unwrap();
        assert_eq!((focused.photo, place), (PhotoId(3), Place::LargeNow));
        end(&queue, Place::LargeAhead);
        let (second, place) = queue.next().unwrap();
        assert_eq!((second.photo, place), (PhotoId(2), Place::LargeAhead));
    }

    #[test]
    fn passing_large_photos_leaves_workers_for_the_last_one() {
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
        end(&queue, place);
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
            queue.put_back(refused(large), place);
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
        queue.put_back(refused(other), other_place);
        queue.put_back(refused(grid), place);
        // Every photo gets a thumbnail in the end.
        assert_eq!(order(&queue), [(3, GRID)]);
    }

    #[test]
    fn a_job_put_back_is_still_wanted_unless_out_of_date() {
        let queue = Queue::new(8);
        queue.put(job(1, GRID), false);
        let (large, _) = queue.next().unwrap();
        queue.put(job(1, GRID), true);
        queue.put_back(refused(large), Place::Ahead);
        let (large, place) = queue.next().unwrap();
        assert!(queue.is_wanted(&large));
        end(&queue, place);

        queue.put(job(2, GRID), false);
        let (old, _) = queue.next().unwrap();
        queue.put(
            Job {
                revision: 2,
                ..job(2, GRID)
            },
            false,
        );
        queue.put_back(refused(old), Place::Ahead);
        assert_eq!(start(&queue).revision, 2);
        assert_eq!(order(&queue), []);

        queue.put(job(3, GRID), false);
        let (old, _) = queue.next().unwrap();
        queue.clear();
        queue.put_back(refused(old), Place::Ahead);
        assert_eq!(order(&queue), []);
        assert_eq!(queue.lock().ahead, 0);
    }

    /// Takes the next job if one can be done now.
    fn take(queue: &Queue) -> Option<(u32, Task, Place)> {
        queue.lock().first_allowed(&queue.limits)?;
        let (job, place) = queue.next()?;
        Some((job.photo.0, job.task, place))
    }

    #[test]
    fn photos_on_screen_are_developed_once_all_have_a_quick_image() {
        let queue = Queue::new(3);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2, 1, 3]), &ids(&[4]));
        for photo in 1..5 {
            for task in [RAW_LARGE, RAW_GRID, FULL, Task::Metadata, LARGE, GRID] {
                queue.put(job(photo, task), true);
            }
        }
        let expected = [
            // The photo being viewed goes first with everything.
            (1, GRID),
            (1, LARGE),
            (1, Task::Metadata),
            // Zooming in does not wait until the photo is developed.
            (1, FULL),
            (1, RAW_LARGE),
            (1, RAW_GRID),
            (2, GRID),
            (2, LARGE),
            (2, Task::Metadata),
            (3, GRID),
            (3, LARGE),
            (3, Task::Metadata),
            (2, FULL),
            (3, FULL),
            (2, RAW_LARGE),
            (2, RAW_GRID),
            (3, RAW_LARGE),
            (3, RAW_GRID),
            (4, GRID),
            (4, LARGE),
            (4, Task::Metadata),
            (4, FULL),
            (4, RAW_LARGE),
            (4, RAW_GRID),
        ];
        assert_eq!(order(&queue), expected);
    }

    #[test]
    fn the_rest_of_the_folder_is_developed_last() {
        let queue = Queue::new(3);
        for photo in 1..3 {
            for task in [RAW_GRID, GRID, Task::Metadata] {
                queue.put(job(photo, task), false);
            }
        }
        let expected = [
            (1, Task::Metadata),
            (2, Task::Metadata),
            (1, GRID),
            (2, GRID),
            (1, RAW_GRID),
            (2, RAW_GRID),
        ];
        assert_eq!(order(&queue), expected);
    }

    #[test]
    fn two_small_photos_are_developed_at_once_but_only_one_large() {
        let queue = Queue::new(8);
        queue.prioritize(None, &ids(&[1, 2, 3, 4, 5]), &[]);
        for photo in 1..4 {
            queue.put(job(photo, RAW_GRID), true);
        }
        let (_, _, first) = take(&queue).unwrap();
        let (_, _, second) = take(&queue).unwrap();
        assert_eq!(take(&queue), None);
        // The large one waits for both, and those after it do not pass it.
        queue.prioritize(Some(PhotoId(4)), &ids(&[1, 2, 3, 4, 5]), &[]);
        queue.put(job(4, RAW_LARGE), true);
        queue.put(job(5, RAW_LARGE), true);
        end(&queue, first);
        assert_eq!(take(&queue), None);
        end(&queue, second);
        let (photo, task, large) = take(&queue).unwrap();
        assert_eq!((photo, task), (4, RAW_LARGE));
        assert_eq!(queue.developing(), Some(Size::Large));
        assert_eq!(take(&queue), None);
        // Quick work goes on beside it.
        queue.put(job(5, LARGE), true);
        assert_eq!(take(&queue).unwrap(), (5, LARGE, Place::Now));
        end(&queue, large);
        assert_eq!(queue.developing(), None);
        assert_eq!(take(&queue).unwrap().0, 3);
        assert_eq!(take(&queue), None);
    }

    /// Together they would take too much memory.
    #[test]
    fn a_large_photo_is_not_developed_beside_every_pixel_of_another() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2]), &[]);
        queue.put(job(1, FULL), true);
        let (_, _, full) = take(&queue).unwrap();
        queue.put(job(1, RAW_LARGE), true);
        assert_eq!(take(&queue), None);
        end(&queue, full);
        let (_, task, place) = take(&queue).unwrap();
        assert_eq!(task, RAW_LARGE);
        queue.put(job(1, FULL), true);
        queue.put(job(2, FULL), true);
        assert_eq!(take(&queue).map(|job| job.1), None);
        end(&queue, place);
        assert_eq!(take(&queue).unwrap().1, FULL);
    }

    #[test]
    fn developing_ahead_leaves_room_for_the_user() {
        let queue = Queue::new(8);
        for photo in 1..4 {
            queue.put(job(photo, RAW_GRID), false);
        }
        assert_eq!(queue.developing(), None);
        let (photo, _, place) = take(&queue).unwrap();
        assert_eq!(photo, 1);
        assert_eq!(queue.developing(), Some(Size::Grid));
        assert_eq!(take(&queue), None);
        queue.prioritize(None, &ids(&[3]), &[]);
        assert_eq!(take(&queue).unwrap().0, 3);
        end(&queue, place);
        assert_eq!(take(&queue).unwrap().0, 2);
    }

    #[test]
    fn developing_never_takes_the_last_worker() {
        let queue = Queue::new(3);
        queue.prioritize(None, &ids(&[1, 2, 3, 4]), &[]);
        let mut busy = Vec::new();
        for photo in 1..3 {
            queue.put(job(photo, GRID), true);
            busy.push(take(&queue).unwrap().2);
        }
        queue.prioritize(Some(PhotoId(3)), &ids(&[1, 2, 3, 4]), &[]);
        queue.put(job(3, RAW_LARGE), true);
        // It would never get its turn if this one went before it.
        queue.put(job(4, GRID), true);
        assert_eq!(take(&queue), None);
        queue.put(job(3, GRID), true);
        let (photo, task, place) = take(&queue).unwrap();
        assert_eq!((photo, task), (3, GRID));
        end(&queue, place);
        std::thread::scope(|scope| {
            // Waits, although there is something to do.
            let idle = scope.spawn(|| queue.next().unwrap().0);
            end(&queue, busy.pop().unwrap());
            let (first, _) = queue.next().unwrap();
            let second = idle.join().unwrap();
            let mut both = [(first.photo.0, first.task), (second.photo.0, second.task)];
            both.sort_by_key(|(photo, _)| *photo);
            assert_eq!(both, [(3, RAW_LARGE), (4, GRID)]);
        });
        // A single worker has to do everything.
        let queue = Queue::new(1);
        queue.put(job(1, RAW_GRID), false);
        assert!(take(&queue).is_some());
    }

    #[test]
    fn a_photo_is_not_developed_once_it_has_left_the_screen() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &[], &ids(&[2]));
        for photo in 1..3 {
            queue.put(job(photo, RAW_LARGE), true);
        }
        let (started, place) = queue.next().unwrap();
        assert!(queue.is_waited_for(&started));
        queue.prioritize(Some(PhotoId(2)), &[], &ids(&[1]));
        assert!(queue.is_waited_for(&started));
        queue.prioritize(Some(PhotoId(3)), &[], &[]);
        assert!(!queue.is_waited_for(&started));
        queue.put(job(1, RAW_LARGE), true);
        assert!(queue.is_waited_for(&started), "it is back");
        end(&queue, place);
        queue.received(&started);
        assert_eq!(order(&queue), []);
    }

    #[test]
    fn a_photo_no_longer_developed_is_done_later_or_asked_for_again() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(2)), &[], &ids(&[1]));
        queue.put(job(1, RAW_LARGE), true);
        let (started, place) = queue.next().unwrap();
        queue.put(job(2, FULL), true);
        queue.put_back(refused(started), place);
        assert_eq!(order(&queue), [(2, FULL), (1, RAW_LARGE)]);

        // Left just before it is put back.
        queue.put(job(3, RAW_LARGE), true);
        let (left, place) = queue.next().unwrap();
        queue.prioritize(Some(PhotoId(4)), &[], &[]);
        queue.put_back(refused(left), place);
        assert_eq!(order(&queue), []);
        queue.prioritize(Some(PhotoId(3)), &[], &[]);
        queue.put(job(3, RAW_LARGE), true);
        assert_eq!(order(&queue), [(3, RAW_LARGE)]);
    }

    #[test]
    fn a_worker_is_woken_when_what_held_it_up_is_forgotten() {
        let queue = Arc::new(Queue::new(2));
        queue.prioritize(Some(PhotoId(1)), &ids(&[2, 3]), &[]);
        queue.put(job(3, GRID), true);
        let _busy = take(&queue).unwrap();
        // It may not take the last worker, and nothing may pass it.
        queue.put(job(1, RAW_LARGE), true);
        queue.put(job(2, GRID), true);
        let (sender, found) = std::sync::mpsc::channel();
        let idle = Arc::clone(&queue);
        std::thread::spawn(move || sender.send(idle.next().map(|(job, _)| job.photo)));
        let wait = std::time::Duration::from_millis;
        assert!(found.recv_timeout(wait(200)).is_err());
        queue.forget(PhotoId(1));
        assert_eq!(found.recv_timeout(wait(20_000)), Ok(Some(PhotoId(2))));
    }

    /// Of a RAW photo with this many megapixels.
    fn sized(photo: u32, task: Task, megapixels: u32) -> Job {
        let plain = job(photo, task);
        Job {
            source: Arc::new(Source {
                path: "a.raf".into(),
                root: Arc::clone(&plain.source.root),
                ..*plain.source
            }),
            dimensions: Some((megapixels * 1000, 1000)),
            ..plain
        }
    }

    #[test]
    fn nobody_waits_for_what_is_developed_of_a_photo_that_is_gone_or_changed() {
        for task in [
            Task::Image(Size::Large, Look::Developed),
            Task::Image(Size::Grid, Look::Developed),
        ] {
            let queue = Queue::new(8);
            let started = |photo| {
                queue.put(job(photo, task), true);
                let all = take_all(&queue);
                assert_eq!(photos(&all), [photo]);
                all.into_iter().next().unwrap()
            };
            let (gone, place) = started(1);
            queue.forget(PhotoId(2));
            assert!(queue.is_waited_for(&gone));
            queue.forget(gone.photo);
            assert!(!queue.is_waited_for(&gone));
            queue.done(&gone, place);

            let (before, place) = started(2);
            let mut now = job(2, task);
            now.revision = before.revision + 1;
            queue.put(now.clone(), true);
            assert!(!queue.is_waited_for(&before));
            queue.done(&before, place);
            let all = take_all(&queue);
            assert!(queue.is_waited_for(&all[0].0));
            assert_eq!(all[0].0.revision, now.revision);
        }
    }

    /// Takes all that can be done now.
    fn take_all(queue: &Queue) -> Vec<(Job, Place)> {
        let is_free = || queue.lock().first_allowed(&queue.limits).is_some();
        std::iter::from_fn(|| is_free().then(|| queue.next().unwrap())).collect()
    }

    fn photos(taken: &[(Job, Place)]) -> Vec<u32> {
        taken.iter().map(|(job, _)| job.photo.0).collect()
    }

    #[test]
    fn work_and_images_stay_within_their_room() {
        let queue = Queue::new(8);
        queue.prioritize(None, &ids(&[1, 2, 3]), &[]);
        for photo in 1..4 {
            queue.put(sized(photo, FULL, 50), true);
        }
        let two = take_all(&queue);
        assert_eq!(photos(&two), [1, 2]);
        assert!(queue.lock().work() < ROOM);
        assert_eq!(queue.room_for_images().0, ROOM - 2 * 50_000_000 * 14);
        for (job, place) in &two {
            queue.done(job, *place);
        }
        assert_eq!(queue.room_for_images(), (ROOM, ROOM + SPARE));
        queue.clear();
        // The largest fit only one by one.
        for photo in 1..4 {
            queue.put(sized(photo, FULL, 102), true);
        }
        let one = take_all(&queue);
        assert_eq!(photos(&one), [1]);
        queue.done(&one[0].0, one[0].1);
        assert_eq!(photos(&take_all(&queue)), [2]);
    }

    #[test]
    fn work_waits_for_images_that_must_stay() {
        let queue = Arc::new(Queue::new(8));
        queue.prioritize(Some(PhotoId(1)), &[], &ids(&[2]));
        queue.set_held(700_000_000);
        queue.put(job(9, GRID), false);
        let small = take_all(&queue);
        queue.put(sized(2, FULL, 102), true);
        queue.put(job(8, GRID), false);
        assert!(take_all(&queue).is_empty(), "nothing smaller passes");
        // A sleeping worker is woken when an image goes.
        let (sender, found) = std::sync::mpsc::channel();
        let idle = Arc::clone(&queue);
        std::thread::spawn(move || sender.send(idle.next().unwrap()));
        let wait = std::time::Duration::from_millis;
        assert!(found.recv_timeout(wait(200)).is_err());
        queue.set_held(400_000_000);
        let (first, place) = found.recv_timeout(wait(20_000)).expect("not woken");
        assert_eq!(first.photo, PhotoId(2));
        queue.done(&first, place);
        let (job, place) = &small[0];
        queue.done(job, *place);
        // What never fits is done alone.
        queue.set_held(2 * ROOM);
        queue.clear();
        queue.put(sized(1, FULL, 200), true);
        queue.put(sized(1, GRID, 200), true);
        assert_eq!(take_all(&queue).len(), 1);
    }

    #[test]
    fn moving_on_does_not_wait_for_room() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &[], &[]);
        queue.set_held(800_000_000);
        queue.put(sized(1, FULL, 102), true);
        assert_eq!(take_all(&queue).len(), 1);
        queue.prioritize(Some(PhotoId(2)), &[], &ids(&[3]));
        for photo in [2, 3] {
            queue.put(sized(photo, LARGE, 102), true);
        }
        queue.put(sized(2, GRID, 102), true);
        // One at a time, or they would add up while somebody steps along.
        let first = take_all(&queue);
        assert_eq!((photos(&first), first[0].0.task), (vec![2], GRID));
        queue.done(&first[0].0, first[0].1);
        let second = take_all(&queue);
        assert_eq!((photos(&second), second[0].0.task), (vec![2], LARGE));
    }

    #[test]
    fn a_large_photo_being_developed_leaves_less_room_for_images() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &[], &[]);
        queue.put(sized(1, RAW_LARGE, 45), true);
        let (job, place) = queue.next().unwrap();
        assert_eq!(queue.room_for_images().0, DEVELOPING_LIMIT);
        queue.done(&job, place);
        assert_eq!(queue.room_for_images(), (ROOM, ROOM + SPARE));
    }

    #[test]
    fn a_full_image_that_never_fits_is_made_only_for_what_is_on_screen() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &[], &ids(&[2]));
        queue.set_held(1_000_000_000);
        for photo in [1, 2] {
            queue.put(sized(photo, FULL, 102), true);
        }
        let first = take_all(&queue);
        assert_eq!(photos(&first), [1]);
        queue.done(&first[0].0, first[0].1);
        assert!(take_all(&queue).is_empty());
        queue.set_held(800_000_000);
        assert_eq!(photos(&take_all(&queue)), [2]);
    }

    #[test]
    fn compressed_images_give_way_for_every_pixel_of_what_is_on_screen() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2, 3, 4]), &[]);
        // Three of them are there.
        let held = 3 * 305_000_000;
        queue.set_held(held);
        queue.put(job(2, GRID), true);
        assert_eq!(photos(&take_all(&queue)), [2]);
        assert_eq!(queue.lent(), (0, false));
        queue.put(sized(4, FULL, 102), true);
        assert_eq!(photos(&take_all(&queue)), [4]);
        let more = held + queue.lock().work() - ROOM;
        assert!((1..LENT).contains(&more));
        assert_eq!(queue.lent(), (more, true));
    }

    /// Else a thumbnail that takes this much would push out others, and they it,
    /// without end.
    #[test]
    fn room_lent_to_a_thumbnail_is_not_for_every_pixel() {
        let queue = Queue::new(8);
        queue.set_held(ROOM - 100_000_000);
        let mut large = job(1, GRID);
        large.needs = 400_000_000;
        queue.put(large, false);
        assert_eq!(photos(&take_all(&queue)), [1]);
        let (bytes, is_for_full) = queue.lent();
        assert!(bytes > 0 && !is_for_full);
    }

    /// In the filmstrip, the photos next to the large one are on screen as well, but
    /// only as thumbnails.
    #[test]
    fn every_pixel_of_a_neighbor_in_the_filmstrip_is_only_ahead() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[0, 1, 2, 3]), &ids(&[2, 0]));
        for photo in 0..4 {
            for task in [FULL, RAW_LARGE, RAW_GRID, LARGE, GRID] {
                queue.put(sized(photo, task, 102), true);
            }
        }
        // The larger images only of the three that need them.
        for task in [FULL, RAW_LARGE, LARGE] {
            queue.lock().remove(&(PhotoId(3), task));
        }
        let expected = [
            (1, GRID),
            (1, LARGE),
            (1, FULL),
            (1, RAW_LARGE),
            (1, RAW_GRID),
            (0, GRID),
            (0, LARGE),
            (2, GRID),
            (2, LARGE),
            (3, GRID),
            // These are looked at next.
            (2, RAW_LARGE),
            (0, RAW_LARGE),
            (0, RAW_GRID),
            (2, RAW_GRID),
            (3, RAW_GRID),
            (2, FULL),
            (0, FULL),
        ];
        assert_eq!(order(&queue), expected);
        // As in the loupe, they are not made if they would have to go again.
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[0, 1, 2, 3]), &ids(&[2, 0]));
        queue.set_held(1_000_000_000);
        queue.put(sized(2, FULL, 102), true);
        assert!(take_all(&queue).is_empty());
        queue.prioritize(Some(PhotoId(2)), &ids(&[0, 1, 2, 3]), &ids(&[3, 1]));
        queue.put(sized(2, FULL, 102), true);
        assert_eq!(photos(&take_all(&queue)), [2]);
    }

    #[test]
    fn no_photo_on_screen_waits_for_every_pixel_of_another() {
        let queue = Queue::new(8);
        queue.prioritize(Some(PhotoId(1)), &ids(&[2, 3]), &[]);
        for photo in 1..4 {
            queue.put(sized(photo, FULL, 102), true);
            queue.put(sized(photo, LARGE, 102), true);
        }
        let order = [(); 6].map(|()| {
            let job = start(&queue);
            (job.photo.0, job.task)
        });
        let expected = [(1, LARGE), (1, FULL), (2, LARGE), (3, LARGE), (2, FULL)];
        assert_eq!(order[..5], expected);
    }

    #[test]
    fn a_job_counts_for_what_it_takes_once_the_size_is_known() {
        let queue = Queue::new(8);
        let unknown = Job {
            dimensions: None,
            ..sized(1, FULL, 102)
        };
        queue.put(unknown, true);
        queue.put(sized(1, FULL, 102), false);
        take_all(&queue);
        assert_eq!(queue.lock().work(), 102_000_000 * 14);
    }

    #[test]
    fn a_folder_of_heic_files_is_made_several_at_a_time() {
        let queue = Queue::new(8);
        for photo in 0..9 {
            let mut job = job(photo, GRID);
            Arc::get_mut(&mut job.source).unwrap().path = "a.heic".into();
            job.dimensions = Some((6000, 4000));
            if photo == 0 {
                // As for one with 10 bits for each color.
                queue.put(job, false);
                let (mut job, place) = queue.next().unwrap();
                job.needs = 220_000_000;
                queue.put_back(job, place);
                // Asked for again, that is not forgotten.
                let again = queue.lock().waiting.values().next().unwrap().job.clone();
                queue.put(Job { needs: 0, ..again }, true);
            } else {
                queue.put(job, false);
            }
        }
        // One worker stays free, except for what somebody waits for.
        let all = take_all(&queue);
        assert_eq!(all.len(), 8);
        assert!(all.iter().all(|(_, place)| place.share() == 0));
        assert_eq!(all[0].0.needs, 220_000_000);
    }

    /// The first is of no use to the one who asks later, so there are two.
    #[test]
    fn the_same_job_can_be_under_way_twice() {
        let queue = Queue::new(8);
        let mut taken = Vec::new();
        for _ in 0..2 {
            queue.put(sized(1, GRID, 45), true);
            let (job, place) = queue.next().unwrap();
            queue.received(&job);
            taken.push((job, place));
        }
        let both = queue.lock().work();
        queue.done(&taken[0].0, taken[0].1);
        assert_eq!(queue.lock().work(), both / 2);
        queue.done(&taken[1].0, taken[1].1);
        assert_eq!(queue.lock().work(), 0);
    }
}
