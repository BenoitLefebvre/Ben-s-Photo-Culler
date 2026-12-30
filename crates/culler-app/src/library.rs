//! Everything about the open folder: its photos, their images, and the changes
//! the user makes to them.
//!
//! [`Library`] is meant for the thread that draws the window. None of its
//! methods reads a file, decodes or waits for work, except `shutdown`.
//!
//! # Use by the window
//!
//! In every frame: call `poll`, then `set_priority` with what is on screen,
//! then `image` for each image to draw. An image that is not there yet is
//! `Loading`, and asking for it again costs nothing. `wake` is called, from any
//! thread, when there is something to `poll`: it should ask for a new frame.
//!
//! # Threads
//!
//! - The window's thread owns all state in here: the photos, the images in
//!   memory, undo, and which sidecar belongs to whom.
//! - Workers take jobs from the queue. They read metadata, look into the disk
//!   cache, decode and develop.
//! - One thread per open folder scans and watches it. It keeps the last listing
//!   and reports differences.
//! - The sidecar store has two threads. Another passes its events on, and one
//!   more counts down to retries.
//!
//! All of them report through one channel, which `poll` empties for a few
//! milliseconds at most. The only locks shared with the window's thread are
//! those of the queue and of the sidecar store, and neither is held during work.
//!
//! # Results that are out of date
//!
//! Ids are never used twice, not even in another folder, so a result for a
//! photo that is gone finds nothing. Each photo has two revisions, numbers that
//! are never used twice either. That of the file changes with its size or
//! modification time; that of the image also changes with the orientation, crop
//! and develop settings. A job carries the revision it was made for, and its
//! result only counts if that is still the current one. Until then, the image
//! of the earlier revision stays on screen. Reports about a folder carry the
//! number of the `open` they belong to. For sidecars, see `ratings` and
//! [`SidecarEvent`](crate::sidecars::SidecarEvent).
//!
//! # What an image waits for
//!
//! First for the sidecar, so that no photo shows without its crop. Edits can
//! also be embedded in the photo, except in RAW files other than DNG. So the
//! others wait for the metadata too, unless the sidecar has edits.

mod apply;
mod memory;
mod ratings;

use std::collections::HashMap;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use culler_core::{Edit, Marks, Photo, PhotoId, UndoStack};
use culler_image::{DecoderPool, Metadata, PixelBuf};
use culler_xmp::{Change, Rating, XmpData};

use crate::cache::Cache;
use crate::jobs::{Finished, Outbox, Problem, Queue, Task, Tools, work};
pub use crate::jobs::{Look, Size};
use crate::sidecars::SidecarStore;
use crate::watch::Watch;
use apply::State;
use memory::Memory;
use ratings::Ratings;

/// The most that one `poll` applies, by number and by time.
const POLL_COUNT: usize = 500;
const POLL_TIME: Duration = Duration::from_millis(4);

/// How long `shutdown` waits for saves: for each, and in all.
const SAVE_TIME: Duration = Duration::from_millis(50);
const SHUTDOWN_TIME: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(60));

#[derive(Debug, Clone)]
pub struct LibraryConfig {
    /// The `culler-decoder` program.
    pub decoder: PathBuf,
    /// Where rendered images are stored. Nothing else should be in it.
    pub cache_folder: PathBuf,
    /// The most bytes to store there. 10 GB by default.
    pub cache_limit: u64,
    /// The most bytes of pixels to hold in memory. 1.5 GB by default.
    pub memory_limit: usize,
    /// How many photos to work on at once. By default, two less than there are
    /// processors, but at least two.
    pub workers: usize,
    /// How long after a sidecar could not be read to try once more. 10 seconds
    /// by default, after which an emptied sidecar counts as empty.
    pub sidecar_retry: Duration,
}

impl LibraryConfig {
    pub fn new(decoder: PathBuf, cache_folder: PathBuf) -> Self {
        let processors = thread::available_parallelism().map_or(1, NonZero::get);
        Self {
            decoder,
            cache_folder,
            cache_limit: 10_000_000_000,
            memory_limit: 1_500_000_000,
            workers: processors.saturating_sub(2).max(2),
            sidecar_retry: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImageState {
    /// There is none, and none is on its way: the photo is not in the folder,
    /// or the decoder does not work, as `fault` then says.
    Missing,
    Loading,
    Ready(Arc<PixelBuf>),
    /// Why there is none, as a text for the user.
    Failed(String),
}

pub struct Library {
    tools: Arc<Tools>,
    finished: Receiver<Finished>,
    watch: Option<Watch>,
    /// How often a folder was opened.
    opened: u64,
    root: Arc<Path>,
    photos: Vec<Photo>,
    /// Where each photo is in `photos`.
    index: HashMap<PhotoId, usize>,
    states: HashMap<PhotoId, State>,
    /// Every photo seen in the open folder, also those gone since.
    ids: HashMap<PathBuf, PhotoId>,
    next_id: u32,
    last_revision: u64,
    memory: Memory,
    ratings: Ratings,
    undo: UndoStack,
    /// The last arguments of `set_priority`.
    focused: Option<PhotoId>,
    visible: Vec<PhotoId>,
    near: Vec<PhotoId>,
    errors: Vec<String>,
    folder_fault: Option<String>,
    decoder_fault: Option<String>,
    is_closed: bool,
}

impl Library {
    pub fn new(cfg: LibraryConfig, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (sender, finished) = unbounded();
        let outbox = Arc::new(Outbox::new(sender, wake));
        let workers = cfg.workers.max(1);
        let tools = Arc::new(Tools {
            queue: Queue::default(),
            decoder: DecoderPool::new(cfg.decoder, workers),
            cache: Cache::new(cfg.cache_folder, cfg.cache_limit),
            outbox: Arc::clone(&outbox),
        });
        for _ in 0..workers {
            let tools = Arc::clone(&tools);
            thread::spawn(move || work(&tools));
        }

        let (sender, events) = unbounded();
        let store = SidecarStore::new(sender);
        let to = Arc::clone(&outbox);
        thread::spawn(move || {
            for event in events {
                to.send(Finished::Sidecar(event));
            }
        });
        let (retries, due) = unbounded::<(PathBuf, Instant)>();
        thread::spawn(move || {
            // All wait equally long, so they are due in the order they come.
            for (path, time) in due {
                thread::sleep(cfg.sidecar_retry.saturating_sub(time.elapsed()));
                outbox.send(Finished::RetrySidecar(path));
            }
        });

        Self {
            tools,
            finished,
            watch: None,
            opened: 0,
            root: Path::new("").into(),
            photos: Vec::new(),
            index: HashMap::new(),
            states: HashMap::new(),
            ids: HashMap::new(),
            next_id: 0,
            last_revision: 0,
            memory: Memory::new(cfg.memory_limit),
            ratings: Ratings::new(store, retries),
            undo: UndoStack::default(),
            focused: None,
            visible: Vec::new(),
            near: Vec::new(),
            errors: Vec::new(),
            folder_fault: None,
            decoder_fault: None,
            is_closed: false,
        }
    }

    /// Shows another folder, or the same one from the start. Its photos appear
    /// after a later `poll`, with new ids. Changes made before are still saved.
    pub fn open(&mut self, folder: PathBuf, recursive: bool) {
        self.tools.queue.clear();
        self.ratings.unlist_all();
        self.photos.clear();
        self.index.clear();
        self.states.clear();
        self.ids.clear();
        self.memory.retain(|_| false);
        self.undo = UndoStack::default();
        self.focused = None;
        self.visible.clear();
        self.near.clear();
        self.folder_fault = None;
        self.decoder_fault = None;
        self.opened += 1;
        self.root = folder.as_path().into();
        let (opened, outbox) = (self.opened, Arc::clone(&self.tools.outbox));
        let report = move |found| outbox.send(Finished::Folder { opened, found });
        self.watch = Some(Watch::start(folder, recursive, Box::new(report)));
    }

    /// Applies finished work, for a few milliseconds at most. If more is left,
    /// `wake` is called again. True if anything changed.
    pub fn poll(&mut self) -> bool {
        self.tools.outbox.rearm();
        let start = Instant::now();
        let mut has_changed = false;
        for _ in 0..POLL_COUNT {
            let Ok(finished) = self.finished.try_recv() else {
                break;
            };
            has_changed |= self.apply(finished);
            if start.elapsed() > POLL_TIME {
                break;
            }
        }
        if !self.finished.is_empty() {
            self.tools.outbox.wake();
        }
        self.ratings.load_more();
        has_changed
    }

    /// The photos of the folder, sorted by path.
    pub fn photos(&self) -> &[Photo] {
        &self.photos
    }

    /// Empty until read, and for photos that have none.
    pub fn metadata(&self, id: PhotoId) -> Option<Arc<Metadata>> {
        self.states.get(&id)?.metadata.clone()
    }

    /// The image of a photo, which is requested if it is not in memory. While a
    /// changed photo is rendered again, this is still the earlier image.
    pub fn image(&mut self, id: PhotoId, size: Size, look: Look) -> ImageState {
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return ImageState::Missing;
        };
        let look = state.look(look);
        let mut image = self.memory.get((id, size, look));
        if let Some((image, revision)) = &image
            && *revision == state.image_revision
        {
            return ImageState::Ready(Arc::clone(image));
        }
        if image.is_none() {
            // Edits that came or went may have changed which look is stored.
            let other = match look {
                Look::Edited => Look::Original,
                Look::Original => Look::Edited,
            };
            let earlier = self.memory.get((id, size, other));
            image = earlier.filter(|(_, revision)| *revision != state.image_revision);
        }
        let missing = match state.failed.get(&(size, look)) {
            Some(Problem::Photo(reason)) => return ImageState::Failed(reason.clone()),
            Some(Problem::Away) => {
                let fault = self.folder_fault.clone();
                ImageState::Failed(fault.unwrap_or_else(|| "the folder is not available".into()))
            }
            Some(Problem::Decoder(_)) => ImageState::Missing,
            None => {
                self.request(id, index, Task::Image(size, look), true);
                ImageState::Loading
            }
        };
        image.map_or(missing, |(image, _)| ImageState::Ready(image))
    }

    /// Says what the user is looking at. Work is done in this order: `focused`,
    /// `visible`, `near`, photos asked for otherwise, the rest of the folder.
    /// What was asked for before and is in none of the lists is dropped, so
    /// call this before `image`. Full images are kept only of `focused` and
    /// `near` photos.
    pub fn set_priority(
        &mut self,
        focused: Option<PhotoId>,
        visible: &[PhotoId],
        near: &[PhotoId],
    ) {
        self.memory.retain(|(id, size, _)| {
            size != Size::Full || focused == Some(id) || near.contains(&id)
        });
        if (focused, visible, near) == (self.focused, &self.visible[..], &self.near[..]) {
            return;
        }
        self.focused = focused;
        self.visible = visible.to_vec();
        self.near = near.to_vec();
        self.tools.queue.prioritize(focused, visible, near);
        // Each goes before the previous one, so the first comes last.
        for id in near
            .iter()
            .rev()
            .chain(visible.iter().rev())
            .chain(&focused)
        {
            if let Some(&index) = self.index.get(id) {
                self.ratings.hurry(&self.photos[index].primary);
            }
        }
        self.ratings.load_more();
    }

    /// Rates or labels photos. This shows at once and is saved in the
    /// background.
    pub fn mark(&mut self, ids: &[PhotoId], change: Change) {
        let mut edit = Edit::default();
        for &id in ids {
            let Some(&index) = self.index.get(&id) else {
                continue;
            };
            let before = marks(&self.photos[index].xmp);
            let after = Marks {
                rating: change.rating.unwrap_or(before.rating),
                label: change.label.clone().unwrap_or_else(|| before.label.clone()),
            };
            if let Some(change) = difference(&before, &after) {
                self.write(id, index, &change);
                edit.items.push((id, before, after));
            }
        }
        self.undo.push(edit);
        self.ratings.load_more();
    }

    /// Takes back the last `mark`, on every photo it changed.
    pub fn undo(&mut self) {
        if let Some(edit) = self.undo.undo() {
            for (id, before, after) in edit.items {
                self.change_back(id, &after, &before);
            }
        }
    }

    pub fn redo(&mut self) {
        if let Some(edit) = self.undo.redo() {
            for (id, before, after) in edit.items {
                self.change_back(id, &before, &after);
            }
        }
    }

    fn change_back(&mut self, id: PhotoId, from: &Marks, to: &Marks) {
        if let Some(&index) = self.index.get(&id)
            && let Some(change) = difference(from, to)
        {
            self.write(id, index, &change);
        }
    }

    fn write(&mut self, id: PhotoId, index: usize, change: &Change) {
        self.ratings.change(&self.photos[index].primary, change);
        self.refresh(id);
    }

    /// Ratings and labels that could not be saved, oldest first. They stay
    /// until `dismiss_errors`.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// To be called when the user has read the errors.
    pub fn dismiss_errors(&mut self) {
        self.errors.clear();
    }

    /// What is wrong with the folder as a whole, as long as it is: it is gone,
    /// or the decoder does not work.
    pub fn fault(&self) -> Option<&str> {
        self.folder_fault
            .as_deref()
            .or(self.decoder_fault.as_deref())
    }

    /// How many photos are completely loaded, of how many. That is, the sidecar
    /// and the metadata have been read, and the thumbnail is in the disk cache.
    pub fn progress(&self) -> (usize, usize) {
        let is_done = |s: &&State| s.is_answered && s.read.is_some() && s.is_filled;
        let done = self.states.values().filter(is_done).count();
        (done, self.photos.len())
    }

    /// To be called when the window comes to the front. Looks for changes that
    /// the system did not report, as on network drives, and tries again what
    /// failed for lack of a working decoder.
    pub fn refocused(&mut self) {
        if let Some(watch) = &self.watch {
            watch.rescan();
        }
        self.retry_failed();
    }

    /// Ends the work and waits until the changes are saved, for 5 to 60
    /// seconds, depending on how many there are. Returns whether all of them
    /// were. If not, `errors` says why, unless the time ran out.
    ///
    /// If the time ran out, dropping the library afterwards waits once more, as
    /// described at [`SidecarStore`].
    pub fn shutdown(&mut self) -> bool {
        self.is_closed = true;
        self.watch = None;
        self.tools.queue.close();
        let count = u32::try_from(self.ratings.pending()).unwrap_or(u32::MAX);
        let limit = SAVE_TIME.saturating_mul(count);
        let limit = limit.clamp(SHUTDOWN_TIME.0, SHUTDOWN_TIME.1);
        let deadline = Instant::now() + limit;
        let mut all_saved = true;
        self.ratings.close();
        loop {
            // First what is there already, so that `pending` is up to date.
            for finished in self.finished.try_iter().collect::<Vec<_>>() {
                all_saved &= self.apply_last(finished);
            }
            self.ratings.load_more();
            if self.ratings.pending() == 0 {
                break;
            }
            match self.finished.recv_deadline(deadline) {
                Ok(finished) => all_saved &= self.apply_last(finished),
                Err(_) => return false,
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        self.ratings.store().flush(left) && all_saved
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if !self.is_closed {
            self.shutdown();
        }
    }
}

fn marks(xmp: &XmpData) -> Marks {
    Marks {
        rating: xmp.rating.unwrap_or(Rating::Stars(0)),
        label: xmp.label.clone(),
    }
}

/// The change that leads `from` one `to` the other, if they differ.
fn difference(from: &Marks, to: &Marks) -> Option<Change> {
    let change = Change {
        rating: (from.rating != to.rating).then_some(to.rating),
        label: (from.label != to.label).then(|| to.label.clone()),
    };
    (change != Change::default()).then_some(change)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn one_poll_applies_only_so_much_and_asks_for_another() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let wake = move || {
            counter.fetch_add(1, Ordering::SeqCst);
        };
        let config = LibraryConfig::new("/does/not/exist".into(), "/does/not/exist".into());
        let mut library = Library::new(config, Arc::new(wake));
        for _ in 0..POLL_COUNT * 2 {
            let nothing = Finished::RetrySidecar(PathBuf::new());
            library.tools.outbox.send(nothing);
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        library.poll();
        assert!(library.finished.len() >= POLL_COUNT);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        while !library.finished.is_empty() {
            library.poll();
        }
        library.poll();
        let count = wakes.load(Ordering::SeqCst);
        library.poll();
        assert_eq!(wakes.load(Ordering::SeqCst), count, "nothing is left");
    }
}
