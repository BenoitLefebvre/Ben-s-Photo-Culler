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
//! nothing can be taken back, so the metadata does not matter. Nor does it before
//! a photo is moved, see `moved`.
//!
//! If the metadata cannot be read now, the change is sent all the same, and what
//! was there before stays unknown. Undo then leaves the change, since anything
//! else would be a rating that nobody gave, until the photo can be read.

mod moved;

#[cfg(test)]
pub(crate) use moved::places_of_marks;
pub(super) use moved::{Follow, file_in, follow};

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crossbeam_channel::Sender;
use culler_core::{Photo, PhotoId, SharedSidecar, Values, file_name_key};
use culler_xmp::{Change, XmpData};

use super::held::{Held, Marks, Waiting};
use super::track::{
    Before, Embedded, Given, Load, Noted, Retry, Source, Track, add, label_in, remove_settled,
    replaces,
};
use crate::sidecars::{Expected, SidecarEvent, SidecarStore};

/// How many loads the store has at a time. Few enough that a photo the user is
/// waiting for soon has its turn, enough to keep the store busy between polls.
const LOADS: usize = 128;

/// Why a change is not tried again.
pub(super) const UNCLEAR: &str = "It is not certain any more which photo this was given for.";

/// A photo whose sidecar should be tried again, the number of this retry, and
/// the time from which to wait.
pub(super) type DueRetry = (PathBuf, u64, Instant);

/// A rating or label given by the user that is not on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct UnsavedChange {
    pub photo: PathBuf,
    pub change: Change,
    /// Why, as a text for the user. `None` if it is still to be saved.
    pub reason: Option<String>,
}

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
    /// By photo, what was given up and why, until the user has read it.
    lost: BTreeMap<PathBuf, Lost>,
    /// What photos that are not listed yet were a part of.
    inherited: HashMap<PathBuf, Vec<Before>>,
    /// Photos with other marks than before, and what to say about them.
    differences: Vec<(PathBuf, String)>,
    /// Some track may have `noted` or `left`.
    has_waiting: bool,
    news: News,
}

/// A change that was given up.
struct Lost {
    change: Change,
    reason: String,
    /// `None` if the app has refused it on purpose.
    given: Option<Given>,
}

/// What is different since the last time it was taken.
#[derive(Default)]
pub(super) struct News {
    /// Photos to be looked at again.
    pub changed: Vec<PathBuf>,
    /// Photos whose sidecar was found to be not as the app left it, or could not be
    /// read before, or cannot now.
    pub reread: Vec<PathBuf>,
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
            lost: BTreeMap::new(),
            inherited: HashMap::new(),
            differences: Vec::new(),
            has_waiting: false,
            news: News::default(),
        }
    }

    pub fn get(&self, primary: &Path) -> Option<&Track> {
        self.by_photo.get(primary)
    }

    /// The main files of all, also of those that only have something to be saved.
    pub fn photos(&self) -> impl Iterator<Item = &PathBuf> {
        self.by_photo.keys()
    }

    pub fn take_news(&mut self) -> News {
        std::mem::take(&mut self.news)
    }

    /// Adds a photo of the folder scan, or updates it.
    pub fn list(&mut self, id: PhotoId, photo: &Photo) {
        let primary = &photo.primary;
        let (extension, extensions) = extensions(photo);
        let unreadable = unreadable(photo);
        let scanned = photo.sidecar.path.clone();
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.id = id;
            track.is_listed = true;
            track.is_gone = false;
            track.heirs.clear();
            let is_other = track.unreadable != unreadable;
            track.unreadable = unreadable;
            if track.path == scanned {
                track.exists = photo.sidecar.exists;
            }
            // Either can decide whose sidecar it is. Changes move along.
            if track.scanned != scanned || track.extensions != extensions {
                track.hold_all(&scanned);
                track.scanned = scanned;
                track.extensions = extensions;
                track.is_regrouped = true;
                self.reload(primary);
            } else if is_other {
                self.reload(primary);
            }
            return;
        }
        let mut track = Track::new(id, extension, extensions, scanned.clone());
        track.unreadable = unreadable;
        track.before = self.inherited.remove(primary).unwrap_or_default();
        self.by_photo.insert(primary.clone(), track);
        self.use_sidecar(primary, scanned);
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.exists = photo.sidecar.exists;
        }
        self.to_load.push_back(primary.clone());
    }

    /// Forgets a photo, once its changes are settled.
    /// `is_gone` if it is not in its folder any more.
    pub fn unlist(&mut self, primary: &Path, is_gone: bool) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_listed = false;
            track.is_gone = is_gone;
            self.send(primary);
            self.tidy(primary);
        }
    }

    pub fn unlist_all(&mut self) {
        let photos: Vec<_> = self.by_photo.keys().cloned().collect();
        for primary in photos {
            self.unlist(&primary, false);
        }
        self.inherited.clear();
    }

    /// Sets the XMP found in the photo itself, if any.
    pub fn set_embedded(&mut self, primary: &Path, embedded: Option<XmpData>) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.embedded = embedded;
            track.reading = Embedded::Read;
            self.send(primary);
            self.compare(primary);
        }
    }

    /// The photo cannot be read now, so changes should not wait for that.
    pub fn embedded_is_unreadable(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.reading = Embedded::Unreadable;
            self.send(primary);
        }
    }

    /// The photo is about to be read, for the first time or again.
    pub fn await_embedded(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.reading = Embedded::Awaited;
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
        // One of a folder that is not open any more is still compared.
        let is_needed = is_held || track.is_frozen || track.is_comparing() || track.left.is_some();
        if !track.is_listed && !is_needed {
            let path = track.path.clone();
            if self.by_sidecar.get(&path).is_some_and(|p| p == primary) {
                self.by_sidecar.remove(&path);
            }
            if let Some(track) = self.by_photo.remove(primary) {
                self.hand_down(primary, track);
            }
        } else if track.is_frozen {
            // The sidecar in use must stay known to whoever moves it. `thaw`
            // comes back here.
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
    /// changes not yet saved go there. This is the one place where a photo gets
    /// another sidecar while it stays where it is; see `relocate` for the others.
    fn use_sidecar(&mut self, primary: &Path, path: PathBuf) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if track.path != path {
            track.note_before(primary);
        }
        track.hold_all(&path);
        let old = std::mem::replace(&mut track.path, path.clone());
        track.load = Load::Queued;
        track.retry = Retry::Unused;
        track.is_urgent = false;
        track.exists = false;
        track.is_unreadable = false;
        track.earlier = track.confirmed.take().or(track.earlier.take());
        track.seen = None;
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
                track.is_urgent = false;
                track.load = Load::Asked;
                self.loading += 1;
                self.store.load(track.id, track.path.clone());
            }
        }
    }

    /// Shows a change by the user, and saves it as soon as that is allowed.
    /// `file` is the size and date of its main file.
    pub fn change(&mut self, primary: &Path, change: &Change, file: (u64, SystemTime)) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.note_change(change);
        }
        self.add_change(primary, change, Given::File(file.0, file.1));
    }

    fn add_change(&mut self, primary: &Path, change: &Change, given: Given) {
        self.add_bound(primary, change, Expected::default(), given);
    }

    /// Adds a change that is made only if the sidecar says what is `expected` when it
    /// is saved. A newer change is not bound by that.
    fn add_bound(&mut self, primary: &Path, change: &Change, expected: Expected, given: Given) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if *change != Change::default() {
            track.given = match track.is_pending() {
                true => track.given.with(given),
                false => given,
            };
        }
        if change.rating.is_some() {
            track.expected.rating = expected.rating;
        }
        if change.label.is_some() {
            track.expected.label = expected.label;
        }
        let before = track.current();
        if change.rating.is_some() && before.rating.is_none() {
            track.rating_before = Source::Sidecar;
        }
        if change.label.is_some() && before.label.is_none() {
            track.label_before = Source::Sidecar;
        }
        if track.is_frozen {
            add(&mut track.later, change);
            track.update_shown();
            return;
        }
        add(&mut track.held, change);
        track.update_shown();
        self.save_soon(primary);
    }

    /// Saves the held changes, or loads the sidecar for that.
    fn save_soon(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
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

    /// Takes back changes of the rating, the label or both, of which it is not
    /// known what was there before. That is possible only while they are held.
    /// Returns which had to stay.
    pub fn cancel(&mut self, primary: &Path, rating: bool, label: bool) -> (bool, bool) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return (false, false);
        };
        let keeps_rating = rating && track.rating_before != Source::Sidecar;
        let keeps_label = label && track.label_before != Source::Sidecar;
        if rating && !keeps_rating {
            track.held.rating = None;
            track.later.rating = None;
        }
        if label && !keeps_label {
            track.held.label = None;
            track.later.label = None;
        }
        track.update_shown();
        self.tidy(primary);
        (keeps_rating, keeps_label)
    }

    /// Hands the held changes to the store, if it is known what they replace.
    fn send(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if track.load != Load::Loaded {
            return;
        }
        let learned = track.learn();
        if learned != Values::default() {
            self.news.learned.push((primary.to_owned(), learned));
        }
        let on_disk = track.on_disk();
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
        let can_wait = track.is_listed
            && !track.is_frozen
            && !self.is_closing
            && track.reading != Embedded::Unreadable;
        if track.is_held() && (is_known || !can_wait) {
            track.note_sending();
            let change = std::mem::take(&mut track.held);
            add(&mut track.sent, &change);
            let owner = track.owner(primary);
            let (path, expected) = (track.path.clone(), track.expected.clone());
            track.newest = self.store.save_if(track.id, path, owner, change, expected);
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
            // Else its files may be on their way, and `thaw` tries again.
            if track.load == Load::Failed && (!track.is_frozen || track.is_held()) {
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
            SidecarEvent::Loaded {
                data,
                seen,
                before_save,
                ..
            } => {
                if !owner.owns(&data) {
                    self.use_own_sidecar(&primary);
                    self.note_foreign(&primary, &path, Some(&data));
                    return;
                }
                let before = track.confirmed.take().or(track.earlier.take());
                // What the app has written itself does not count.
                let found = before_save.as_deref().unwrap_or(&data);
                let is_other = before.map_or(track.is_unreadable, |before| before != *found);
                track.earlier = None;
                if is_other {
                    self.news.reread.push(primary.clone());
                }
                track.is_answered = true;
                track.is_unreadable = false;
                track.is_regrouped = false;
                track.problem = None;
                track.exists |= data != XmpData::default();
                track.confirmed = Some(data);
                track.seen = seen;
                track.update_shown();
                track.note_replaced(&primary);
                if is_answer && matches!(track.load, Load::Asked | Load::Failed) {
                    track.load = Load::Loaded;
                    track.retry = Retry::Unused;
                    // With a change from before the freeze, nothing was moved yet.
                    track.is_doubtful = track.is_frozen && !track.is_held();
                    self.send(&primary);
                }
            }
            SidecarEvent::Saved { .. } => {
                track.exists = true;
                if is_newest {
                    track.forget_expected();
                    let asked = std::mem::take(&mut track.sent);
                    track.update_shown();
                    if let Some(Lost { change: lost, .. }) = self.lost.get_mut(&primary) {
                        // Of `asked`, an earlier part may have failed.
                        let mut missing = asked.clone();
                        if let Some(on_disk) = &track.confirmed {
                            remove_settled(&mut missing, on_disk);
                        }
                        if asked.rating.is_some() && missing.rating.is_none() {
                            lost.rating = None;
                        }
                        if asked.label.is_some() && missing.label.is_none() {
                            lost.label = None;
                        }
                        if *lost == Change::default() {
                            self.lost.remove(&primary);
                        }
                    }
                }
            }
            SidecarEvent::Foreign { .. } => {
                if !is_moot {
                    self.use_own_sidecar(&primary);
                    self.note_foreign(&primary, &path, None);
                }
                return;
            }
            SidecarEvent::Failed {
                message,
                on_disk,
                seen,
                before_save,
                overtaken,
                ..
            } if !is_answer => {
                let before = track.confirmed.as_ref().or(track.earlier.as_ref());
                if before
                    .zip(before_save.as_deref())
                    .is_some_and(|(a, b)| a != b)
                {
                    self.news.reread.push(primary.clone());
                }
                if !is_moot {
                    let mut change = track.sent.clone();
                    if let Some(on_disk) = &on_disk {
                        remove_settled(&mut change, on_disk);
                    }
                    // Another app was faster. That is no fault of the file. What was
                    // left out is told, not what the user may have given since.
                    let mut old = overtaken.clone();
                    if let Some(on_disk) = &on_disk {
                        remove_settled(&mut old, on_disk);
                    }
                    if overtaken.rating.is_some() {
                        change.rating = None;
                    }
                    if overtaken.label.is_some() {
                        change.label = None;
                    }
                    tell(&mut self.news, &mut self.lost, &primary, &old, OVERTAKEN);
                    if change != Change::default() || overtaken == Change::default() {
                        self.news.errors.push(error_line(&primary, &message));
                        lose(
                            &mut self.lost,
                            &primary,
                            &change,
                            &message,
                            Some(track.given),
                        );
                        track.problem = Some(message);
                    }
                }
                if is_newest {
                    track.forget_expected();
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
                    track.seen = seen;
                }
                track.update_shown();
            }
            SidecarEvent::Failed { message, .. } => {
                if track.is_answered && track.problem.is_none() {
                    self.news.reread.push(primary.clone());
                }
                track.is_answered = true;
                track.is_unreadable = track.confirmed.is_none();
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
                        let change = std::mem::take(&mut track.held);
                        track.update_shown();
                        self.news.refused.push(primary.clone());
                        let error = format!("The change was not saved. {message}");
                        lose(&mut self.lost, &primary, &change, &error, Some(track.given));
                        self.news.errors.push(error_line(&primary, &error));
                    }
                    Retry::Scheduled(_) | Retry::Used => {}
                }
            }
        }
        self.give_up_left(&primary);
        self.use_left(&primary);
        self.compare(&primary);
        self.tidy(&primary);
    }

    /// The user has just changed this photo. If that waits for file work, it is for the
    /// note. `file` is the size and date of its main file.
    pub fn note_waiting(&mut self, primary: &Path, file: (u64, SystemTime)) {
        if let Some(track) = self.by_photo.get_mut(primary)
            && track.is_frozen
            && track.later != Change::default()
        {
            let before = track.settled_marks();
            let noted = track.noted.get_or_insert(Noted {
                since: Some(Instant::now()),
                file,
                before,
                run: None,
            });
            noted.run = None;
            self.has_waiting = true;
        }
    }

    /// All that is for the note, with the time from which it waits. `None` for what
    /// has been in it before.
    pub fn waiting(&mut self) -> Vec<Waiting> {
        let mut waiting = Vec::new();
        if !self.has_waiting {
            return waiting;
        }
        for (primary, track) in &mut self.by_photo {
            waiting.extend(track.left.clone().map(|left| (left, None)));
            let change = track.pending();
            // It is saved, or the user was told.
            track.noted.take_if(|_| change == Change::default());
            if let Some(noted) = &track.noted {
                let mut held = Held::new(primary, noted.file, noted.before.clone(), &change);
                held.run = noted.run.unwrap_or(0);
                waiting.push((held, noted.since));
            }
        }
        self.has_waiting = !waiting.is_empty();
        waiting
    }

    /// The app ends, and the user is told of what is not saved.
    pub fn forget_waiting(&mut self) {
        self.by_photo
            .values_mut()
            .for_each(|track| track.noted = None);
    }

    /// Saves what a run before this one has left for a photo, unless its sidecar has
    /// something newer.
    pub fn take_back(&mut self, id: PhotoId, photo: &Photo, mut left: Held) {
        let primary = &photo.primary;
        left.follow(photo);
        self.list_unlisted(id, photo);
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        let both = match track.left.take() {
            Some(known) => known.with(left),
            None => Ok(left),
        };
        match both {
            Ok(left) => track.left = Some(left),
            Err(both) => {
                let reason = "This was given before the app was cut off, and it is not known \
                              which one came later.";
                for held in *both {
                    self.refuse(primary, &held.change(), reason);
                }
                return;
            }
        }
        self.has_waiting = true;
        if track.load == Load::Failed {
            self.load_again(primary);
        } else {
            self.hurry(primary);
        }
        self.use_left(primary);
        self.tidy(primary);
    }

    /// Takes what a run before this one has left for photos in `folder` or below it.
    pub fn take_left_in(&mut self, folder: &Path) -> Vec<Held> {
        let all = self.by_photo.iter_mut();
        let all = all.filter(|(primary, _)| primary.starts_with(folder));
        all.filter_map(|(_, track)| track.left.take()).collect()
    }

    /// What the user has given to a photo on its way, if it is not to be saved there.
    pub fn take_waiting(&mut self, primary: &Path, file: (u64, SystemTime)) -> Option<Held> {
        let track = self.by_photo.get_mut(primary)?;
        if !track.is_frozen || track.is_sent() {
            return None;
        }
        let change = track.pending();
        if change == Change::default() {
            return None;
        }
        // Before that is taken away.
        let before = track.noted.take().and_then(|noted| noted.before);
        let before = before.or_else(|| track.confirmed_marks());
        (track.held, track.later) = (Change::default(), Change::default());
        track.update_shown();
        Some(Held::new(primary, file, before, &change))
    }

    /// What `take_waiting` has taken is for this photo again, which is where the app has
    /// put it. What was given since then is newer.
    pub fn give_back(&mut self, id: PhotoId, photo: &Photo, held: &Held) {
        let primary = &photo.primary;
        self.list_unlisted(id, photo);
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        let (mut change, newer) = (held.change(), track.pending());
        change.rating = change.rating.filter(|_| newer.rating.is_none());
        change.label = change.label.filter(|_| newer.label.is_none());
        let (size, modified) = held.file();
        self.add_change(primary, &change, Given::File(size, modified));
        self.note_waiting(primary, held.file());
    }

    /// The user has changed this photo. Returns what was left for it and is outdated now.
    pub fn take_outdated(&mut self, primary: &Path, change: &Change) -> Vec<(PathBuf, Change)> {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return Vec::new();
        };
        let outdated = track.left.as_mut().map(|left| left.take_outdated(change));
        track.left.take_if(|left| left.is_empty());
        let outdated = outdated.into_iter();
        outdated
            .map(|change| (primary.to_owned(), change))
            .collect()
    }

    pub fn take_left(&mut self, primary: &Path) -> Option<Held> {
        self.by_photo.get_mut(primary)?.left.take()
    }

    /// Changes the photo as a run before this one has left it, once it is known what
    /// its sidecar says.
    fn use_left(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if track.load != Load::Loaded || track.is_frozen || track.is_stale {
            return;
        }
        let Some(left) = track.left.take() else {
            return;
        };
        let now = Marks::of(&track.confirmed.clone().unwrap_or_default());
        // Without a sidecar, there is nothing newer.
        let before = left
            .before
            .clone()
            .or((now == Marks::default()).then(Marks::default));
        let before = before.map(|before| before.change());
        let (now, given, newer) = (now.change(), left.change(), track.pending());
        let (mut change, mut refused) = (Change::default(), Change::default());
        // What was given in this run counts, and what is there already is saved.
        if given.rating.is_some() && newer.rating.is_none() && given.rating != now.rating {
            let is_same = before.as_ref().is_some_and(|b| b.rating == now.rating);
            let to = if is_same { &mut change } else { &mut refused };
            to.rating = given.rating;
        }
        if given.label.is_some() && newer.label.is_none() && given.label != now.label {
            let is_same = before.as_ref().is_some_and(|b| b.label == now.label);
            let to = if is_same { &mut change } else { &mut refused };
            to.label.clone_from(&given.label);
        }
        if change != Change::default() {
            track.noted = Some(Noted {
                since: None,
                file: left.file(),
                before: left.before.clone(),
                run: Some(left.run),
            });
            // The sidecar was read some time ago. The save looks once more, at the
            // very content that it replaces.
            let expected = Expected {
                rating: change.rating.map(|_| now.rating),
                label: change.label.as_ref().map(|_| now.label.clone()),
            };
            self.add_bound(primary, &change, expected, Given::Earlier);
        }
        self.refuse(primary, &refused, OVERTAKEN);
    }

    /// The sidecar cannot be read, also not later.
    fn give_up_left(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary)
            && track.load == Load::Failed
            && track.retry == Retry::Used
            // Else the next start tries again.
            && !self.is_closing
            && let Some(left) = track.left.take()
        {
            let problem = track.problem.clone().unwrap_or_default();
            let reason = format!("This was given before the app was cut off. {problem}");
            self.refuse(primary, &left.change(), &reason);
        }
    }

    /// Tells the user that a change is not saved, and why.
    pub fn refuse(&mut self, primary: &Path, change: &Change, reason: &str) {
        tell(&mut self.news, &mut self.lost, primary, change, reason);
    }

    /// The sidecar at `path` is not that of this photo, and says `data`, if that is
    /// known. So another app may have replaced what the photo had there.
    fn note_foreign(&mut self, primary: &Path, path: &Path, data: Option<&XmpData>) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            let all = track.before.iter_mut();
            for before in all.filter(|before| before.sidecar == path) {
                before.is_there = data.is_some_and(|data| {
                    data.rating == before.rating && label_in(data) == before.label
                });
            }
        }
    }

    /// Compares what a photo has now with what was saved for it before, once both
    /// are certain.
    fn compare(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary)
            && !track.is_gone
            && !track.before.is_empty()
            && track.load == Load::Loaded
            && !track.is_frozen
            && !track.is_stale
            && !track.is_pending()
        {
            let sentences = track.compare(primary).into_iter();
            let sentences = sentences.map(|sentence| (primary.to_owned(), sentence));
            self.differences.extend(sentences);
        }
    }

    /// Whether there may soon be something for `take_differences`.
    pub fn is_comparing(&self) -> bool {
        self.by_photo.values().any(Track::is_comparing)
    }

    /// One text about all photos that have other marks than before, once there is
    /// nothing more to be compared soon.
    pub fn take_differences(&mut self) -> Option<String> {
        match self.is_comparing() {
            true => None,
            false => self.take_differences_so_far(),
        }
    }

    /// The same without those still to be compared.
    pub fn take_differences_so_far(&mut self) -> Option<String> {
        let (first, _) = self.differences.first()?;
        let (own, others): (Vec<_>, Vec<_>) =
            (self.differences.iter()).partition(|(photo, _)| photo == first);
        let others: HashSet<_> = others.into_iter().map(|(photo, _)| photo).collect();
        let mut text: Vec<_> = own.into_iter().map(|(_, text)| text.clone()).collect();
        match others.len() {
            0 => {}
            1 => text.push("The same goes for one more photo.".into()),
            count => text.push(format!(
                "The same goes for {} more photos.",
                crate::numbers::count(count)
            )),
        }
        self.differences.clear();
        Some(text.join(" "))
    }

    /// Whether a sidecar in the open folder is still to be read, for the first time
    /// or again.
    pub fn is_loading(&self) -> bool {
        let mut listed = self.by_photo.values().filter(|track| track.is_listed);
        listed.any(|track| track.is_stale || matches!(track.load, Load::Queued | Load::Asked))
    }

    /// The number of photos with changes that are neither saved nor given up.
    pub fn pending(&self) -> usize {
        self.by_photo.values().filter(|t| t.is_pending()).count()
    }

    /// Whether there are some in `folder` or below it.
    pub fn is_pending_in(&self, folder: &Path) -> bool {
        let mut pending = self.by_photo.iter().filter(|(_, track)| track.is_pending());
        pending.any(|(primary, _)| primary.starts_with(folder))
    }

    /// What is not on disk: changes given up, until `forget_lost`, and those
    /// still to be saved. Sorted by photo, each of which is in it once.
    pub fn unsaved(&self) -> Vec<UnsavedChange> {
        let lost = self.lost.iter().map(|(photo, lost)| {
            let reason = Some(lost.reason.clone());
            (photo, (lost.change.clone(), reason))
        });
        let mut all: BTreeMap<_, _> = lost.collect();
        for (photo, track) in self.by_photo.iter().filter(|(_, t)| t.is_pending()) {
            let (change, _) = all.entry(photo).or_default();
            add(change, &track.sent);
            add(change, &track.held);
            add(change, &track.later);
        }
        let all = all.into_iter();
        all.map(|(photo, (change, reason))| UnsavedChange {
            photo: photo.clone(),
            change,
            reason,
        })
        .collect()
    }

    /// The user has read what was lost.
    pub fn forget_lost(&mut self) {
        self.lost.clear();
    }

    /// What was given up and can be tried again, if its photo is still the same. The
    /// user is told why the rest is not, unless the app has said so when it refused it.
    pub fn lost(&mut self) -> Vec<Held> {
        let mut again = Vec::new();
        for (primary, lost) in &mut self.lost {
            let why = match lost.given {
                Some(Given::File(size, modified)) => {
                    again.push(Held::new(primary, (size, modified), None, &lost.change));
                    continue;
                }
                Some(Given::Earlier) => {
                    "This was given before the app was cut off. The sidecar can have something \
                     newer since then, so it is not tried again."
                }
                Some(Given::PartlyEarlier) => {
                    "Some of this was given before the app was cut off. The sidecar can have \
                     something newer since then, so it is not tried again."
                }
                Some(Given::Unclear) => UNCLEAR,
                None => continue,
            };
            // What was wrong stays. This can be asked for more than once.
            if !lost.reason.ends_with(why) {
                lost.reason = format!("{} {why}", lost.reason);
            }
        }
        again
    }

    /// Why what was given up is still not saved.
    pub fn keep_lost(&mut self, primary: &Path, reason: &str) {
        if let Some(lost) = self.lost.get_mut(primary) {
            reason.clone_into(&mut lost.reason);
        }
    }

    /// Adds a photo only for what is to be saved for it.
    fn list_unlisted(&mut self, id: PhotoId, photo: &Photo) {
        if !self.by_photo.contains_key(&photo.primary) {
            self.list(id, photo);
            if let Some(track) = self.by_photo.get_mut(&photo.primary) {
                track.is_listed = false;
            }
        }
    }

    /// Saves again what was given up for the photo that was found to be still the one it
    /// was given for. What was given since then stays.
    pub fn save_lost(&mut self, primary: &Path, id: PhotoId, photo: &Photo) {
        let Some(Lost {
            mut change, given, ..
        }) = self.lost.remove(primary)
        else {
            return;
        };
        // A drive can list accents in another form.
        let now = match self.by_photo.contains_key(primary) {
            true => primary,
            false => {
                self.list_unlisted(id, photo);
                &photo.primary
            }
        };
        let newer = self.by_photo.get(now).map(Track::pending);
        let newer = newer.unwrap_or_default();
        change.rating = change.rating.filter(|_| newer.rating.is_none());
        change.label = change.label.filter(|_| newer.label.is_none());
        self.add_change(now, &change, given.unwrap_or(Given::Unclear));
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

/// See `Owner::unreadable`.
fn unreadable(photo: &Photo) -> Option<PathBuf> {
    let SharedSidecar::Unreadable(path) = &photo.shared_sidecar else {
        return None;
    };
    let key = |path: &Path| file_name_key(&path.with_extension(""));
    let is_beside = path.parent() == photo.primary.parent() && key(path) == key(&photo.primary);
    // The photo can have got another name or place since the scan, as a rule
    // together with that file. If nothing is there, it does not count.
    Some(match is_beside {
        true => path.clone(),
        false => photo.primary.with_extension("xmp"),
    })
}

/// Of the main file of a photo, and of all its files.
fn extensions(photo: &Photo) -> (String, Vec<String>) {
    let extension = |path: &PathBuf| {
        let extension = path.extension().unwrap_or_default();
        extension.to_string_lossy().into_owned()
    };
    let all = std::iter::once(&photo.primary).chain(&photo.paired);
    (extension(&photo.primary), all.map(extension).collect())
}

/// `message` names only the sidecar, which may be in any folder, also one that
/// is no longer open.
fn error_line(primary: &Path, message: &str) -> String {
    format!("{}: {message}", primary.display())
}

/// Why a rating or label of a run before this one is not saved over what the sidecar
/// says by now.
const OVERTAKEN: &str = "This was given before the app was cut off. The sidecar has something \
                         else since then, which stays.";

fn tell(
    news: &mut News,
    lost: &mut BTreeMap<PathBuf, Lost>,
    primary: &Path,
    change: &Change,
    reason: &str,
) {
    if *change != Change::default() {
        let marks = crate::unsaved::marks_of(change);
        let line = error_line(primary, &format!("{marks}. {reason}"));
        news.errors.push(line);
        lose(lost, primary, change, reason, None);
    }
}

fn lose(
    lost: &mut BTreeMap<PathBuf, Lost>,
    photo: &Path,
    change: &Change,
    reason: &str,
    given: Option<Given>,
) {
    if *change != Change::default() {
        let lost = lost.entry(photo.to_owned()).or_insert_with(|| Lost {
            change: Change::default(),
            reason: String::new(),
            given,
        });
        lost.given = match replaces(change, &lost.change) {
            true => given,
            false => lost.given.zip(given).map(|(old, new)| old.with(new)),
        };
        add(&mut lost.change, change);
        reason.clone_into(&mut lost.reason);
    }
}

#[cfg(test)]
mod tests;
