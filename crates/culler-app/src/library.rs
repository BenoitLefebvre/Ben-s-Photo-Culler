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
//! - Workers take jobs from the queue. They read metadata, decode and develop,
//!   and keep the images compressed in memory, where they look first.
//! - One thread per open folder scans and watches it. It keeps the last listing
//!   and reports differences.
//! - Another writes the note about ratings that wait for file work, see `held`.
//! - The sidecar store has two threads. Another passes its events on, and one
//!   more counts down to retries.
//! - Another moves, copies, renames and trashes files, see `files`. That thread
//!   and the scan take turns, see the `moved` module of the crate.
//!
//! All of them report through one channel, which `poll` empties for a few
//! milliseconds at most. The only locks shared with the window's thread are
//! those of the queue, of the sidecar store and of the compressed images, and
//! none is held during work.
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
//!
//! An edited RAW is made twice: quickly, and once more by developing it. See
//! `developed`.

mod again;
mod apply;
mod clocks;
mod developed;
mod files;
mod folders;
mod framing;
mod held;
mod marks;
pub(crate) mod memory;
mod moved;
mod pieces;
mod ratings;
mod rejects;
mod sharpness;
mod shown;
mod track;

#[cfg(test)]
pub(crate) use ratings::places_of_marks;

use std::collections::{HashMap, HashSet};
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use culler_core::{Clocks, Photo, PhotoId, UndoStack, Values};
use culler_image::{DecoderPool, Metadata, PixelBuf};

use crate::cache::Cache;
use crate::files::{FileWorker, TrashCan};
use crate::jobs::{Closeups, Decoder, Finished, Outbox, Problem, Queue, Task, Tools, Wish, work};
pub use crate::jobs::{Look, Origin, Size};
use crate::moved::{Shared, lock};
use crate::sidecars::SidecarStore;
use crate::watch::Watch;
use again::Again;
pub use again::Found;
use apply::{State, Tries};
pub use clocks::{CameraPhotos, Forecast};
use files::FileWork;
pub use files::{FileProgress, PUT_RIGHT_FIRST, STILL_MOVING, UndoHint};
pub use folders::FolderChange;
pub use framing::Focus;
pub(crate) use held::HeldEvent;
pub(crate) use held::reason as io_reason;
use held::{Place, find_all};
use memory::{Dropped, ImageKey, Memory};
pub(crate) use moved::Places;
pub(crate) use pieces::Close;
pub use ratings::UnsavedChange;
use ratings::{DueRetry, Ratings};

/// The most that one `poll` applies, by number and by time.
const POLL_COUNT: usize = 500;
const POLL_TIME: Duration = Duration::from_millis(4);

/// How long `shutdown` waits for each save, within its limits.
const SAVE_TIME: Duration = Duration::from_millis(50);

/// How often `shutdown` looks whether the work on files has ended.
const END_LOOK: Duration = Duration::from_millis(5);
/// How long to look for the photos of ratings that are tried again at the end.
const FIND_TIME: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct LibraryConfig {
    /// The `culler-decoder` program.
    pub decoder: PathBuf,
    /// The most bytes of compressed images to hold in memory. 1 GB by default.
    pub compressed_limit: usize,
    /// The most bytes of pixels to hold in memory. 1.5 GB by default.
    pub memory_limit: usize,
    /// How many photos to work on at once. By default, two less than there are
    /// processors, but at least two.
    pub workers: usize,
    /// How long after a sidecar could not be read to try once more. 10 seconds
    /// by default, after which an emptied sidecar counts as empty.
    pub sidecar_retry: Duration,
    /// How long `shutdown` waits for saves, at least and at most. 5 and 60
    /// seconds by default.
    pub shutdown_limits: (Duration, Duration),
    /// The file in which work on files is noted, so that it can be put right
    /// after a crash: always the same one. `None` by default, and then no file is
    /// ever moved.
    pub journal: Option<PathBuf>,
    pub trash: TrashCan,
    /// Whether the system reports changes to the open folder. It does not on many
    /// network drives, and tests can do without as well. True by default.
    pub has_folder_events: bool,
}

impl LibraryConfig {
    pub fn new(decoder: PathBuf) -> Self {
        let processors = thread::available_parallelism().map_or(1, NonZero::get);
        Self {
            decoder,
            compressed_limit: 1_000_000_000,
            memory_limit: 1_500_000_000,
            workers: processors.saturating_sub(2).max(2),
            sidecar_retry: Duration::from_secs(10),
            shutdown_limits: (Duration::from_secs(5), Duration::from_secs(60)),
            journal: None,
            trash: TrashCan::default(),
            has_folder_events: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImageState {
    /// There is none, and none is on its way: the photo is not in the folder,
    /// or the decoder does not work, as `decoder_fault` then says.
    Missing,
    Loading,
    Ready(Arc<PixelBuf>),
    /// Why there is none, as a text for the user.
    Failed(String),
}

pub struct Library {
    tools: Arc<Tools>,
    finished: Receiver<Finished>,
    /// Images to be freed.
    trash: Sender<Vec<Dropped>>,
    watch: Option<Watch>,
    has_folder_events: bool,
    /// With the thread that moves photos.
    shared: Shared,
    /// The main files of photos that wait for being moved, and the numbers of the
    /// movers, the one whose turn it is first. They may be of a folder that is no
    /// longer open. When it is opened again, they get new ids, so this goes by
    /// path.
    frozen: HashMap<PathBuf, Vec<u64>>,
    /// Frozen photos that a scan has found under another path since, by the path
    /// that their mover knows.
    respelled: HashMap<PathBuf, PathBuf>,
    /// Photos that wait for their mover and belong to a RAW by now, with its path. If
    /// they stay, their ratings are for that.
    joined: HashMap<PathBuf, PathBuf>,
    /// Where photos have gone since that was last asked for.
    places: Vec<Places>,
    /// Photos that are part of another one now, with that, since it was last asked for.
    heirs: Vec<(PhotoId, PhotoId)>,
    /// Main files that other apps are getting now. They stay where they are.
    in_use: Vec<Arc<[PathBuf]>>,
    last_mover: u64,
    /// The list has to be put in order, see `finish_list`.
    is_unsorted: bool,
    /// How often a folder was opened.
    opened: u64,
    root: Arc<Path>,
    is_recursive: bool,
    photos: Vec<Photo>,
    /// Where each photo is in `photos`.
    index: HashMap<PhotoId, usize>,
    states: HashMap<PhotoId, State>,
    /// Every photo seen in the open folder, also those gone since.
    ids: HashMap<PathBuf, PhotoId>,
    next_id: u32,
    last_revision: u64,
    /// See `measure_sharpness`.
    measures_sharpness: bool,
    ratings: Ratings,
    undo: UndoStack,
    /// Corrections for cameras, of all folders.
    clocks: Clocks,
    files: FileWork,
    /// What undo is still to be told, see `update_history`.
    learned: HashMap<PhotoId, Values>,
    refused: HashSet<PhotoId>,
    /// The last arguments of `set_priority`.
    focused: Option<PhotoId>,
    visible: Vec<PhotoId>,
    near: Vec<PhotoId>,
    /// See `await_full`.
    awaits_full: bool,
    errors: Vec<String>,
    /// The folders in the open one.
    folders: Arc<[PathBuf]>,
    notice: Option<String>,
    is_listed: bool,
    folder_fault: Option<String>,
    /// While `read_again` has not ended, and what it found.
    again: Option<Again>,
    found: Option<Found>,
    decoder_fault: Option<String>,
    shutdown_limits: (Duration, Duration),
    is_closed: bool,
    /// Messages that came while it ended, for the next start.
    told_at_end: Vec<String>,
    #[cfg(test)]
    history_updates: usize,
    #[cfg(test)]
    sorts: usize,
    /// The view of a neighbor for which there was no room, and when that was.
    no_room_ahead: Option<(PhotoId, Wish, Instant)>,
}

impl Library {
    pub fn new(cfg: LibraryConfig, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let decoder = DecoderPool::new(cfg.decoder.clone(), cfg.workers.max(1));
        Self::with_decoder(cfg, wake, Box::new(decoder))
    }

    fn with_decoder(
        cfg: LibraryConfig,
        wake: Arc<dyn Fn() + Send + Sync>,
        decoder: Box<dyn Decoder>,
    ) -> Self {
        let (sender, finished) = unbounded();
        let outbox = Arc::new(Outbox::new(sender, wake));
        let workers = cfg.workers.max(1);
        let tools = Arc::new(Tools {
            queue: Queue::new(workers),
            decoder,
            cache: Cache::new(cfg.compressed_limit),
            images: Mutex::new(Memory::new(cfg.memory_limit)),
            closeups: Closeups::default(),
            outbox: Arc::clone(&outbox),
        });
        for _ in 0..workers {
            let tools = Arc::clone(&tools);
            thread::spawn(move || work(&tools));
        }

        let to = Arc::clone(&outbox);
        let note = cfg.journal.clone();
        let trash = cfg.trash;
        let worker = cfg.journal.map(|journal| {
            let events = move |event| to.send(Finished::Files(event));
            FileWorker::with_tools(
                journal,
                Box::new(events),
                crate::files::Tools::with_trash(trash),
            )
        });

        let (sender, events) = unbounded();
        let store = SidecarStore::new(sender);
        let to = Arc::clone(&outbox);
        thread::spawn(move || {
            for event in events {
                to.send(Finished::Sidecar(event));
            }
        });
        let (trash, dropped) = unbounded();
        thread::spawn(move || dropped.iter().for_each(drop::<Vec<Dropped>>));
        let (retries, due) = unbounded::<DueRetry>();
        thread::spawn(move || {
            // All wait equally long, so they are due in the order they come.
            for (path, number, time) in due {
                thread::sleep(cfg.sidecar_retry.saturating_sub(time.elapsed()));
                outbox.send(Finished::RetrySidecar(path, number));
            }
        });

        let files = FileWork::new(worker, note, &tools.outbox);
        Self {
            tools,
            finished,
            trash,
            watch: None,
            has_folder_events: cfg.has_folder_events,
            shared: Shared::default(),
            frozen: HashMap::new(),
            respelled: HashMap::new(),
            joined: HashMap::new(),
            places: Vec::new(),
            heirs: Vec::new(),
            in_use: Vec::new(),
            last_mover: 0,
            is_unsorted: false,
            opened: 0,
            root: Path::new("").into(),
            is_recursive: false,
            photos: Vec::new(),
            index: HashMap::new(),
            states: HashMap::new(),
            ids: HashMap::new(),
            next_id: 0,
            last_revision: 0,
            measures_sharpness: false,
            ratings: Ratings::new(store, retries),
            undo: UndoStack::default(),
            clocks: Clocks::default(),
            files,
            learned: HashMap::new(),
            refused: HashSet::new(),
            focused: None,
            visible: Vec::new(),
            near: Vec::new(),
            awaits_full: false,
            errors: Vec::new(),
            folders: Arc::default(),
            notice: None,
            is_listed: false,
            folder_fault: None,
            again: None,
            found: None,
            no_room_ahead: None,
            decoder_fault: None,
            shutdown_limits: cfg.shutdown_limits,
            is_closed: false,
            told_at_end: Vec::new(),
            #[cfg(test)]
            history_updates: 0,
            #[cfg(test)]
            sorts: 0,
        }
    }

    /// Shows another folder, or the same one from the start. Its photos appear
    /// after a later `poll`, with new ids. Changes made before are still saved.
    pub fn open(&mut self, folder: PathBuf, recursive: bool) {
        self.tools.closeups.end_all();
        self.tools.queue.clear();
        self.ratings.unlist_all();
        self.photos.clear();
        self.index.clear();
        self.states.clear();
        self.ids.clear();
        self.change_images(|images| {
            images.retain(|_| false);
            images.retain_pieces(|_| false);
        });
        self.undo.forget_marks();
        self.ratings.take_news();
        self.learned.clear();
        self.refused.clear();
        self.folders = Arc::default();
        self.is_listed = false;
        self.notice = None;
        self.focused = None;
        self.visible.clear();
        self.near.clear();
        self.awaits_full = false;
        self.folder_fault = None;
        self.again = None;
        self.found = None;
        self.decoder_fault = None;
        self.opened += 1;
        self.root = folder.as_path().into();
        self.is_recursive = recursive;
        self.watch = None;
        if !self.is_being_repaired() {
            self.start_watch();
        }
        // Perhaps their drive is back.
        self.look_for_held();
    }

    /// Scans the open folder, for the first time.
    fn start_watch(&mut self) {
        let folder = self.root.to_path_buf();
        let recursive = self.is_recursive;
        let (opened, outbox) = (self.opened, Arc::clone(&self.tools.outbox));
        let report = move |found| outbox.send(Finished::Folder { opened, found });
        let gate = lock(&self.shared).open(|mover| self.moves_in(mover, &folder));
        let events = self.has_folder_events;
        let watch = Watch::start(folder, recursive, events, gate, Box::new(report));
        self.watch = Some(watch);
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
        self.settle_files();
        self.finish_list();
        self.refill();
        self.update_history();
        if !self.finished.is_empty() {
            self.tools.outbox.wake();
        }
        self.ratings.load_more();
        self.note_held();
        if let Some(text) = self.ratings.take_differences() {
            self.errors.push(text);
            has_changed = true;
        }
        self.step_again();
        has_changed
    }

    /// The photos of the folder, sorted by path.
    pub fn photos(&self) -> &[Photo] {
        &self.photos
    }

    /// The folders directly in the open one, in name order. None if the photos in
    /// them are among `photos`. It is the same `Arc` until they change.
    pub fn folders(&self) -> &Arc<[PathBuf]> {
        &self.folders
    }

    /// Empty until read, and for photos that have none.
    pub fn metadata(&self, id: PhotoId) -> Option<Arc<Metadata>> {
        self.states.get(&id)?.metadata.clone()
    }

    /// The image of a photo, which is requested if it is not in memory. While a
    /// changed photo is rendered again, this is still the earlier image. An edited
    /// RAW is shown with its edits applied to the camera's picture until it has
    /// been developed, which this asks for as well.
    pub fn image(&mut self, id: PhotoId, size: Size, look: Look) -> ImageState {
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return ImageState::Missing;
        };
        let revision = state.image_revision;
        if size == Size::Full {
            // Every pixel of it takes as much memory as the unpacked photo.
            self.tools.closeups.end(id);
        }
        let look = match state.look(look) {
            Look::Developed => Look::Edited,
            look => look,
        };
        let mut found: Vec<_> = (self.looks(id, size, look).iter())
            .filter_map(|&look| self.shown_image((id, size, look)))
            .collect();
        if let Some(at) = found.iter().position(|(_, shown)| *shown == revision) {
            let image = found.swap_remove(at).0;
            if look == Look::Edited {
                self.request_developed(id, index, size);
            }
            return ImageState::Ready(image);
        }
        // The one shown last.
        let mut image = found.into_iter().max_by_key(|(_, shown)| *shown);
        if image.is_none() {
            // Edits that came or went may have changed which look is stored.
            let others: &[_] = match look {
                Look::Original => &[Look::Developed, Look::Edited],
                _ => &[Look::Original],
            };
            let earlier = {
                let images = self.tools.images();
                let keys = others.iter().map(|&look| (id, size, look));
                keys.filter_map(|key| Some((images.revision(key)?, key)))
                    .filter(|(shown, _)| *shown != revision)
                    .max_by_key(|(shown, _)| *shown)
            };
            image = earlier.and_then(|(_, key)| self.shown_image(key));
        }
        let missing = match self.states[&id].failed.get(&(size, look)) {
            Some(Problem::Photo(reason) | Problem::Passing(reason)) => {
                return ImageState::Failed(reason.clone());
            }
            Some(Problem::Away) => {
                let fault = self.folder_fault.clone();
                ImageState::Failed(fault.unwrap_or_else(|| "the folder is not available".into()))
            }
            Some(Problem::Decoder(_)) => ImageState::Missing,
            None if look == Look::Edited && self.keeps_developed(id, size) => {
                self.request(id, index, Task::Image(size, Look::Developed), true);
                ImageState::Loading
            }
            None => {
                self.request(id, index, Task::Image(size, look), true);
                ImageState::Loading
            }
        };
        image.map_or(missing, |(image, _)| ImageState::Ready(image))
    }

    /// Adds or removes images. Another thread frees them: that takes milliseconds,
    /// and this one draws.
    fn change_images(&self, change: impl FnOnce(&mut Memory)) {
        let dropped = self.tools.exchange_images(change);
        if !dropped.is_empty() {
            let _ = self.trash.send(dropped);
        }
    }

    /// An image from memory, which then stays there for now.
    fn shown_image(&self, key: ImageKey) -> Option<(Arc<PixelBuf>, u64)> {
        let mut images = self.tools.images();
        if images.ask(key) {
            self.tools.queue.set_held(images.held());
        }
        images.get(key)
    }

    /// Says what the user is looking at. Work is done in this order: `focused`,
    /// `visible`, `near`, photos asked for otherwise, the rest of the folder.
    /// What was asked for before and is in none of the lists is dropped, so
    /// call this before `image`. Full images are kept only of `focused` and
    /// `near` photos, and those of `near` ones only if there is room.
    ///
    /// In the filmstrip, the photos next to the focused one are both `visible`, as
    /// thumbnails, and `near`, which counts for their larger images.
    pub fn set_priority(
        &mut self,
        focused: Option<PhotoId>,
        visible: &[PhotoId],
        near: &[PhotoId],
    ) {
        // Among thumbnails, only the details of the focused photo may need it, and
        // in the filmstrip its neighbors.
        if self.show(focused, visible, near, near, &[]) && !visible.is_empty() {
            let beside = near.iter().filter(|id| visible.contains(id));
            let kept: Vec<_> = beside.chain(&focused).copied().collect();
            self.tools.queue.drop_large_developing(&kept);
        }
    }

    /// The same for photos that are on screen together. Those that are `sharp`,
    /// among the `others`, keep their full images like the focused one.
    pub fn set_compared(
        &mut self,
        focused: Option<PhotoId>,
        others: &[PhotoId],
        sharp: &[PhotoId],
    ) {
        self.show(focused, others, &[], sharp, sharp);
    }

    /// Pieces are made only of `focused` and the photos `closely` looked at. Returns
    /// whether this is news.
    fn show(
        &mut self,
        focused: Option<PhotoId>,
        visible: &[PhotoId],
        near: &[PhotoId],
        with_full: &[PhotoId],
        closely: &[PhotoId],
    ) -> bool {
        let is_same = (focused, visible, near) == (self.focused, &self.visible[..], &self.near[..]);
        // Before the queue learns of it, so that it knows how much room there is.
        self.change_images(|images| {
            images.begin_frame();
            images.retain(|(id, size, _)| {
                size != Size::Full || focused == Some(id) || with_full.contains(&id)
            });
            if !is_same {
                let on_screen = focused.iter().chain(visible).copied();
                images.set_shown(on_screen, near.iter().copied());
            }
        });
        let closely: Vec<_> = focused.iter().chain(closely).copied().collect();
        self.tools.closeups.leave_all_but(&closely);
        let ahead: Vec<_> = closely.iter().chain(near).copied().collect();
        self.tools.closeups.end_ahead(&ahead);
        self.tools.hold_work_ahead();
        if is_same {
            return false;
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
        true
    }

    /// How many bytes of images are kept in memory.
    pub fn memory_limit(&self) -> usize {
        self.tools.images().most()
    }

    /// Ratings and labels that could not be saved, and photos that could not be
    /// moved, oldest first. They stay until `dismiss_errors`.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// To be called when the user has read the errors.
    pub fn dismiss_errors(&mut self) {
        self.errors.clear();
        self.ratings.forget_lost();
    }

    /// Every photo with a rating or label that is not on disk: those of `errors`,
    /// unless saved since, and those still to be saved. Each is in it once, also
    /// if its folder is no longer open.
    pub fn unsaved(&self) -> Vec<UnsavedChange> {
        self.ratings.unsaved()
    }

    /// What the user should know about the last `mark`, `undo` or `redo`, until
    /// the next one or `dismiss_notice`.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Tells the user something in the same place.
    pub(crate) fn notify(&mut self, text: String) {
        self.notice = Some(text);
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    /// Whether the photos of the folder opened last are known, even if there are
    /// none.
    pub fn is_listed(&self) -> bool {
        self.is_listed
    }

    /// What is wrong with the folder as a whole, as long as it is: it is gone or
    /// cannot be read.
    pub fn folder_fault(&self) -> Option<&str> {
        self.folder_fault.as_deref()
    }

    /// Why no photo can be decoded, as long as that is so.
    pub fn decoder_fault(&self) -> Option<&str> {
        self.decoder_fault.as_deref()
    }

    /// How many photos are completely loaded, of how many. That is, the sidecar
    /// and the metadata have been read, and the thumbnail has been made, unless
    /// there was no room to keep it.
    pub fn progress(&self) -> (usize, usize) {
        let is_done = |s: &&State| s.is_answered && s.read.is_some() && s.is_filled;
        let done = self.states.values().filter(is_done).count();
        (done, self.photos.len())
    }

    /// To be called when the window comes to the front. Looks for changes that
    /// the system did not report, as on network drives, and tries again what
    /// failed: sidecars, all photos if the decoder did not work, and once each
    /// photo that it crashed on or took too long for.
    pub fn refocused(&mut self) {
        if let Some(watch) = &self.watch {
            watch.rescan();
        }
        self.catch_up(Tries::Once);
    }

    /// Tries again what failed.
    fn catch_up(&mut self, tries: Tries) {
        if self.leftover().is_some() {
            self.repair_files();
        }
        self.ratings.reload_failed();
        self.ratings.load_more();
        self.retry_failed(tries);
        self.look_for_held();
    }

    /// On how many photos the last changes are not on disk yet, including those
    /// that wait for the sidecar or the metadata to be read.
    pub fn pending_saves(&self) -> usize {
        self.ratings.pending()
    }

    /// Whether the last changes of this photo are not on disk yet.
    pub(crate) fn is_saving(&self, primary: &Path) -> bool {
        let track = self.ratings.get(primary);
        track.is_some_and(|track| track.is_pending())
    }

    /// The same for any photo in `folder` or below it.
    pub(crate) fn is_saving_in(&self, folder: &Path) -> bool {
        self.ratings.is_pending_in(folder)
    }

    /// How many images are kept compressed, and their bytes. For tests and
    /// measurements.
    #[doc(hidden)]
    pub fn compressed(&self) -> (usize, usize) {
        self.tools.cache.usage()
    }

    /// Ends the work, that on files after the photo it is at, and waits for that and
    /// until the changes are saved, and compared where a photo has another sidecar, for 5 to 60 seconds in all, depending on
    /// how many changes there are. Returns whether all of them were saved. If
    /// not, `errors` says why, unless the time ran out. Work on files that has
    /// not ended by then, since a drive does not answer, is left as it is: its
    /// journal says where the files are, and `unsaved` has the changes to these
    /// photos.
    ///
    /// This is final: no more images are made, and the library is only good for
    /// `errors` and being dropped. It blocks, so the window should first go on
    /// polling until `pending_saves` is 0, or ask the user whether to give up,
    /// and call this last. Dropping the library afterwards does not wait again;
    /// what is not saved by then is saved only if the app lives long enough.
    pub fn shutdown(&mut self) -> bool {
        let all_saved = self.save_all();
        self.ratings.store().stop_waiting();
        all_saved
    }

    /// Tries once more what `shutdown` could not save, for as long, and returns the
    /// same. Only for photos that are still exactly those the ratings were given for, and
    /// not what the user has to decide, such as where a sidecar has something newer.
    pub fn save_again(&mut self) -> bool {
        for (primary, place) in find_all(self.ratings.lost(), FIND_TIME) {
            let reason = match place {
                Place::At(photo) => {
                    let id = self.id_of(&photo.primary);
                    self.ratings.save_lost(&primary, id, &photo);
                    continue;
                }
                Place::Away => "Its folder or drive could not be reached in time.",
                Place::Gone => {
                    "The photo was moved, renamed or deleted, or it was changed or is another one \
                     by now."
                }
                Place::Unclear => ratings::UNCLEAR,
            };
            self.ratings.keep_lost(&primary, reason);
        }
        self.shutdown()
    }

    /// The user can read of what is in `unsaved` at the next start. Only then, and
    /// after `shutdown`, it may leave the app's own note, or else a crash in between
    /// would lose it.
    pub fn unsaved_are_noted(&mut self) {
        self.close_held();
    }

    /// What the user should know of but was told only by `shutdown`. A rating that
    /// was not saved is in `unsaved` instead.
    pub fn told_at_end(&self) -> &[String] {
        &self.told_at_end
    }

    fn save_all(&mut self) -> bool {
        self.is_closed = true;
        self.tools.closeups.end_all();
        self.close_files();
        // It may wait for another app, which is not heard of any more.
        self.settle_repair();
        self.watch = None;
        self.tools.queue.close();
        let count = u32::try_from(self.ratings.pending()).unwrap_or(u32::MAX);
        let limit = SAVE_TIME.saturating_mul(count);
        let limit = limit.clamp(self.shutdown_limits.0, self.shutdown_limits.1);
        let deadline = Instant::now() + limit;
        let mut all_saved = true;
        self.ratings.close();
        loop {
            // Asked before the events are taken, as none comes after its end.
            let is_working = self.is_ending_files();
            if !is_working {
                self.leave_files();
            }
            // First what is there already, so that `pending` is up to date.
            for finished in self.finished.try_iter().collect::<Vec<_>>() {
                all_saved &= self.apply_last(finished);
            }
            self.ratings.load_more();
            self.note_held();
            let is_saving = self.ratings.pending() > 0;
            if !is_saving && !is_working && !self.ratings.is_comparing() {
                break;
            }
            // The end of the work itself does not wake this.
            let next = match is_working {
                true => deadline.min(Instant::now() + END_LOOK),
                false => deadline,
            };
            match self.finished.recv_deadline(next) {
                Ok(finished) => all_saved &= self.apply_last(finished),
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(_) => break,
            }
        }
        self.leave_files();
        // Also one whose photo is still on its way.
        self.give_back_held();
        self.tell_held_of_this_run();
        self.note_held();
        // Asked only now, so that it does not matter who has given one up, or when: also
        // what was told before and not dismissed is not saved.
        all_saved &= self.ratings.unsaved().is_empty();
        if let Some(text) = self.ratings.take_differences_so_far() {
            self.errors.push(text.clone());
            self.told_at_end.push(text);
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

#[cfg(test)]
mod every_pixel;
#[cfg(test)]
mod limits;
#[cfg(test)]
mod pace;
#[cfg(test)]
mod tests;
