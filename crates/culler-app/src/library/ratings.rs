//! Which sidecar each photo has, what is in it, and what is still to be saved.
//!
//! This follows the contract on [`SidecarEvent`] for the photos of the open
//! folder. A photo whose change is not settled yet stays in here when another
//! folder is opened, so that the change is not lost.
//!
//! A change is `held` here until the photo's own value of what it changes is
//! known. For that, the sidecar must have been loaded and be the photo's own,
//! and if the sidecar does not say, the metadata of the photo must have been
//! read. Until then the change can be taken back without a trace. Only then is
//! it `sent` to the store. While the app ends, and for photos no longer listed,
//! nothing can be taken back, so the metadata does not matter.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crossbeam_channel::Sender;
use culler_core::{Photo, PhotoId};
use culler_xmp::{Change, XmpData};

use super::track::{Load, Retry, Track, Values, add};
use crate::sidecars::{SidecarEvent, SidecarStore};

/// How many loads the store has at a time. Few enough that a photo the user is
/// waiting for soon has its turn, enough to keep the store busy between polls.
const LOADS: usize = 128;

/// A photo whose sidecar should be tried again, the number of this retry, and
/// the time from which to wait.
pub(super) type DueRetry = (PathBuf, u64, Instant);

pub(super) struct Ratings {
    store: SidecarStore,
    by_photo: HashMap<PathBuf, Track>,
    /// The photo each sidecar in use belongs to.
    by_sidecar: HashMap<PathBuf, PathBuf>,
    /// For each sidecar saved to, the newest change that has a result.
    settled: HashMap<PathBuf, u64>,
    /// Photos whose sidecar is to be loaded, next first. One that is not
    /// `Queued` was loaded sooner.
    to_load: VecDeque<PathBuf>,
    /// Loads that the store has not answered.
    loading: usize,
    retries: Sender<DueRetry>,
    last_retry: u64,
    /// The app is about to end, so failed loads are tried again at once.
    is_closing: bool,
    news: News,
}

/// What is different since the last time it was taken.
#[derive(Default)]
pub(super) struct News {
    /// Photos to be looked at again.
    pub changed: Vec<PathBuf>,
    /// Photos whose last change was given up.
    pub refused: Vec<PathBuf>,
    /// What undo has to go back to, for photos changed before it was known.
    pub learned: Vec<(PathBuf, Values)>,
    /// Sentences for the user.
    pub errors: Vec<String>,
}

impl Ratings {
    pub fn new(store: SidecarStore, retries: Sender<DueRetry>) -> Self {
        Self {
            store,
            by_photo: HashMap::new(),
            by_sidecar: HashMap::new(),
            settled: HashMap::new(),
            to_load: VecDeque::new(),
            loading: 0,
            retries,
            last_retry: 0,
            is_closing: false,
            news: News::default(),
        }
    }

    pub fn get(&self, primary: &Path) -> Option<&Track> {
        self.by_photo.get(primary)
    }

    pub fn take_news(&mut self) -> News {
        std::mem::take(&mut self.news)
    }

    /// Adds a photo of the folder scan, or updates it.
    pub fn list(&mut self, id: PhotoId, photo: &Photo) {
        let primary = &photo.primary;
        let extension = |path: &PathBuf| {
            let extension = path.extension().unwrap_or_default();
            extension.to_string_lossy().into_owned()
        };
        let extensions = std::iter::once(primary).chain(&photo.paired);
        let extensions: Vec<_> = extensions.map(extension).collect();
        let scanned = photo.sidecar.path.clone();
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.id = id;
            track.is_listed = true;
            if track.path == scanned {
                track.exists = photo.sidecar.exists;
            }
            // Either can decide whose sidecar it is. Changes move along.
            if track.scanned != scanned || track.extensions != extensions {
                track.scanned = scanned;
                track.extensions = extensions;
                track.hold_all();
                self.reload(primary);
            }
            return;
        }
        let track = Track::new(id, extension(primary), extensions, scanned.clone());
        self.by_photo.insert(primary.clone(), track);
        self.use_sidecar(primary, scanned);
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.exists = photo.sidecar.exists;
        }
        self.to_load.push_back(primary.clone());
    }

    /// Forgets a photo, once its changes are settled.
    pub fn unlist(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_listed = false;
            self.send(primary);
            self.tidy(primary);
        }
    }

    pub fn unlist_all(&mut self) {
        let photos: Vec<_> = self.by_photo.keys().cloned().collect();
        for primary in photos {
            self.unlist(&primary);
        }
    }

    /// Sets the XMP found in the photo itself, if any.
    pub fn set_embedded(&mut self, primary: &Path, embedded: Option<XmpData>) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.embedded = embedded;
            self.embedded_is_final(primary);
        }
    }

    /// The photo cannot be read now, so changes should not wait for that.
    pub fn embedded_is_final(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_read = true;
            self.send(primary);
        }
    }

    /// The photo is about to be read, for the first time or again.
    pub fn await_embedded(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_read = false;
        }
    }

    /// Reads the sidecar again, starting from the one the scan found.
    pub fn reload(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_stale = true;
            self.tidy(primary);
        }
    }

    /// Reads those sidecars again that could not be read or saved.
    pub fn reload_failed(&mut self) {
        let failed = self.by_photo.iter().filter(|(_, t)| t.problem.is_some());
        let failed: Vec<_> = failed.map(|(primary, _)| primary.clone()).collect();
        for primary in failed {
            self.reload(&primary);
        }
    }

    /// Does what had to wait until the store had settled every change.
    fn tidy(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if track.is_sent() {
            return;
        }
        let is_held = track.is_held();
        if !track.is_listed && !is_held {
            let path = track.path.clone();
            self.by_photo.remove(primary);
            if self.by_sidecar.get(&path).is_some_and(|p| p == primary) {
                self.by_sidecar.remove(&path);
            }
        } else if std::mem::take(&mut track.is_stale) {
            track.load = Load::Queued;
            track.retry = Retry::Unused;
            track.is_urgent = false;
            let scanned = track.scanned.clone();
            if track.path != scanned {
                self.use_sidecar(primary, scanned);
            }
            if is_held {
                self.hurry(primary);
            } else {
                self.to_load.push_back(primary.to_owned());
            }
        }
    }

    /// Makes `path` the sidecar of a photo. Its content is then unknown, and
    /// changes not yet saved go there.
    fn use_sidecar(&mut self, primary: &Path, path: PathBuf) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        let old = std::mem::replace(&mut track.path, path.clone());
        track.load = Load::Queued;
        track.retry = Retry::Unused;
        track.is_urgent = false;
        track.exists = false;
        track.confirmed = None;
        track.hold_all();
        if self.by_sidecar.get(&old).is_some_and(|p| p == primary) {
            self.by_sidecar.remove(&old);
        }
        let displaced = self.by_sidecar.insert(path, primary.to_owned());
        if let Some(other) = displaced.filter(|other| other != primary) {
            self.use_own_sidecar(&other);
        }
    }

    /// Switches a photo to `NAME.EXT.xmp`, because `NAME.xmp` is another's.
    fn use_own_sidecar(&mut self, primary: &Path) {
        let named = |end: &str| {
            let mut name = primary.as_os_str().to_owned();
            name.push(end);
            PathBuf::from(name)
        };
        let mut path = named(".xmp");
        // As in the folder scan, if another photo has even that.
        let mut number = 2;
        while self.by_sidecar.get(&path).is_some_and(|p| p != primary) {
            path = named(&format!(".{number}.xmp"));
            number += 1;
        }
        self.use_sidecar(primary, path);
        self.to_load.push_front(primary.to_owned());
    }

    /// Loads the sidecar of this photo before others.
    pub fn hurry(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary)
            && track.load == Load::Queued
            && !track.is_urgent
        {
            track.is_urgent = true;
            self.to_load.push_front(primary.to_owned());
        }
    }

    /// Gives the store more to load, if it is running out.
    pub fn load_more(&mut self) {
        while self.loading < LOADS
            && let Some(primary) = self.to_load.pop_front()
        {
            if let Some(track) = self.by_photo.get_mut(&primary)
                && track.load == Load::Queued
            {
                track.load = Load::Asked;
                track.is_urgent = false;
                self.loading += 1;
                self.store.load(track.id, track.path.clone());
            }
        }
    }

    /// Shows a change by the user, and saves it as soon as that is allowed.
    pub fn change(&mut self, primary: &Path, change: &Change) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        let before = track.current();
        track.is_unsure |= (change.rating.is_some() && before.rating.is_none())
            || (change.label.is_some() && before.label.is_none());
        add(&mut track.held, change);
        track.update_shown();
        if track.load == Load::Loaded {
            self.send(primary);
            return;
        }
        // This change is given up only after a retry of its own.
        track.retry = Retry::Unused;
        if track.load == Load::Failed {
            self.load_again(primary);
        } else {
            self.hurry(primary);
        }
    }

    /// Takes back changes that are still held.
    pub fn cancel(&mut self, primary: &Path, rating: bool, label: bool) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if rating {
            track.held.rating = None;
        }
        if label {
            track.held.label = None;
        }
        track.update_shown();
        self.tidy(primary);
    }

    /// Hands the held changes to the store, if it is known what they replace.
    fn send(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if track.load != Load::Loaded {
            return;
        }
        let on_disk = track.on_disk();
        if track.is_unsure {
            track.is_unsure = on_disk.rating.is_none() || on_disk.label.is_none();
            let learned = (primary.to_owned(), on_disk.clone());
            self.news.learned.push(learned);
        }
        // What was no change after all is not saved.
        if track.sent.rating.is_none() && track.held.rating == on_disk.rating {
            track.held.rating = None;
        }
        if track.sent.label.is_none() && track.held.label == on_disk.label {
            track.held.label = None;
        }
        track.update_shown();
        let is_known = (track.held.rating.is_none() || on_disk.rating.is_some())
            && (track.held.label.is_none() || on_disk.label.is_some());
        let can_be_undone = track.is_listed && !self.is_closing;
        if track.is_held() && (is_known || !can_be_undone) {
            let change = std::mem::take(&mut track.held);
            add(&mut track.sent, &change);
            let owner = track.owner(primary);
            track.newest = self.store.save(track.id, track.path.clone(), owner, change);
        }
    }

    fn load_again(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.load = Load::Queued;
            self.hurry(primary);
        }
    }

    /// The time of a retry has come.
    pub fn retry(&mut self, primary: &Path, number: u64) {
        if let Some(track) = self.by_photo.get_mut(primary)
            && track.retry == Retry::Scheduled(number)
        {
            track.retry = Retry::Used;
            if track.load == Load::Failed {
                self.load_again(primary);
            }
        }
    }

    pub fn handle(&mut self, event: SidecarEvent) {
        let (SidecarEvent::Loaded { path, change, .. }
        | SidecarEvent::Saved { path, change, .. }
        | SidecarEvent::Foreign { path, change, .. }
        | SidecarEvent::Failed { path, change, .. }) = &event;
        let (path, change) = (path.clone(), *change);
        // The answer to a load has the number of a change reported before. The
        // `Loaded` of a save does not settle it yet: another event follows.
        let is_answer = change <= self.settled.get(&path).copied().unwrap_or(0);
        if is_answer {
            self.loading = self.loading.saturating_sub(1);
        } else if !matches!(event, SidecarEvent::Loaded { .. }) {
            self.settled.insert(path.clone(), change);
        }
        let primary = self.by_sidecar.get(&path).cloned();
        let track = primary.as_ref().and_then(|p| self.by_photo.get_mut(p));
        let (Some(primary), Some(track)) = (primary, track) else {
            return;
        };
        self.news.changed.push(primary.clone());
        let owner = track.owner(&primary);
        // A higher number is that of a change that was taken back since, to be
        // sent again.
        let is_newest = change == track.newest;
        let is_moot = change > track.newest;
        match event {
            SidecarEvent::Loaded { data, .. } => {
                if !owner.owns(&data) {
                    self.use_own_sidecar(&primary);
                    return;
                }
                track.is_answered = true;
                track.problem = None;
                track.exists |= data != XmpData::default();
                track.confirmed = Some(data);
                track.update_shown();
                if is_answer && matches!(track.load, Load::Asked | Load::Failed) {
                    track.load = Load::Loaded;
                    track.retry = Retry::Unused;
                    self.send(&primary);
                }
            }
            SidecarEvent::Saved { .. } => {
                track.exists = true;
                if is_newest {
                    track.sent = Change::default();
                    track.update_shown();
                }
            }
            SidecarEvent::Foreign { .. } => {
                if !is_moot {
                    self.use_own_sidecar(&primary);
                }
                return;
            }
            SidecarEvent::Failed {
                message, on_disk, ..
            } if !is_answer => {
                if !is_moot {
                    self.news.errors.push(message.clone());
                    track.problem = Some(message);
                }
                if is_newest {
                    track.sent = Change::default();
                    self.news.refused.push(primary.clone());
                }
                if let Some(data) = on_disk {
                    if !owner.owns(&data) {
                        // The change failed, so only newer ones move along.
                        self.use_own_sidecar(&primary);
                        return;
                    }
                    track.confirmed = Some(data);
                }
                track.update_shown();
            }
            SidecarEvent::Failed { message, .. } => {
                track.is_answered = true;
                if track.load != Load::Queued {
                    track.load = Load::Failed;
                }
                track.problem = Some(message.clone());
                match track.retry {
                    Retry::Unused | Retry::Scheduled(_) if self.is_closing => {
                        track.retry = Retry::Used;
                        if track.is_held() {
                            self.load_again(&primary);
                        }
                    }
                    Retry::Unused => {
                        self.last_retry += 1;
                        track.retry = Retry::Scheduled(self.last_retry);
                        let due = (primary.clone(), self.last_retry, Instant::now());
                        let _ = self.retries.send(due);
                    }
                    Retry::Used if track.is_held() => {
                        track.held = Change::default();
                        track.update_shown();
                        self.news.refused.push(primary.clone());
                        let error = format!("The change was not saved. {message}");
                        self.news.errors.push(error);
                    }
                    Retry::Scheduled(_) | Retry::Used => {}
                }
            }
        }
        self.tidy(&primary);
    }

    /// The number of photos with changes that are neither saved nor given up.
    pub fn pending(&self) -> usize {
        self.by_photo.values().filter(|t| t.is_pending()).count()
    }

    /// Makes the last attempts now, for changes that wait for something.
    pub fn close(&mut self) {
        self.is_closing = true;
        let waiting = self.by_photo.iter().filter(|(_, t)| t.is_held());
        let waiting: Vec<_> = waiting.map(|(primary, _)| primary.clone()).collect();
        for primary in waiting {
            self.send(&primary);
            self.hurry(&primary);
            if let Some(Retry::Scheduled(number)) = self.get(&primary).map(|t| t.retry) {
                self.retry(&primary, number);
            }
        }
    }

    pub fn store(&mut self) -> &mut SidecarStore {
        &mut self.store
    }
}

#[cfg(test)]
mod tests;
