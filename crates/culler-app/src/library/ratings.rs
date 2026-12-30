//! Which sidecar each photo has, what is in it, and what is still to be saved.
//!
//! This follows the contract on [`SidecarEvent`] for the photos of the open
//! folder. A photo whose change is not settled yet stays in here when another
//! folder is opened, so that the change is not lost.
//!
//! A change is handed to the store only once the sidecar has been loaded and
//! turned out to be the photo's own. Until then it is `pending` here.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crossbeam_channel::Sender;
use culler_core::{Photo, PhotoId, file_name_key};
use culler_xmp::{Change, XmpData};

use crate::sidecars::{SidecarEvent, SidecarStore};

/// How many loads the store has at a time. Few enough that a photo the user is
/// waiting for soon has its turn, enough to keep the store busy between polls.
const LOADS: usize = 128;

pub(super) struct Ratings {
    store: SidecarStore,
    by_photo: HashMap<PathBuf, Track>,
    /// The photo each sidecar in use belongs to.
    by_sidecar: HashMap<PathBuf, PathBuf>,
    /// For each sidecar saved to, the newest change that is saved or failed.
    settled: HashMap<PathBuf, u64>,
    /// Photos whose sidecar is to be loaded, next first. One that is not
    /// `Queued` was loaded sooner.
    to_load: VecDeque<PathBuf>,
    /// Loads that the store has not answered.
    loading: usize,
    /// Gets each photo whose sidecar should be tried again a while after the
    /// time given.
    retries: Sender<(PathBuf, Instant)>,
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
    /// Sentences for the user.
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Load {
    Queued,
    Asked,
    Loaded,
    Failed,
}

/// After a failed load.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Retry {
    Unused,
    Scheduled,
    Used,
}

/// One photo and its sidecar.
pub(super) struct Track {
    id: PhotoId,
    /// False once the photo is gone from the open folder.
    is_listed: bool,
    /// Of the primary file.
    extension: String,
    /// Of all its files.
    extensions: Vec<String>,
    /// The sidecar according to the folder scan.
    scanned: PathBuf,
    /// The sidecar in use, which is another one if `scanned` turned out to
    /// belong to another file.
    pub path: PathBuf,
    /// Whether there is a file at `path`, as far as known.
    pub exists: bool,
    load: Load,
    retry: Retry,
    /// Moved to the front of the loads.
    is_urgent: bool,
    /// The sidecar has been loaded, or could not be. Before that, nothing is
    /// known about how the photo looks.
    pub is_answered: bool,
    /// What the sidecar holds, as far as the store has reported.
    confirmed: Option<XmpData>,
    /// What is on screen: `confirmed` with `pending`.
    pub shown: XmpData,
    /// Changes that are neither saved nor given up.
    pending: Change,
    /// The number of the last change handed to the store.
    newest: u64,
    /// To be loaded again once nothing is pending.
    is_stale: bool,
    /// Why the sidecar could not be read or saved.
    pub problem: Option<String>,
}

impl Track {
    fn is_pending(&self) -> bool {
        self.pending != Change::default()
    }

    /// Whether the content of the sidecar is about this photo. A sidecar with
    /// the full name of the photo always is.
    fn owns(&self, primary: &Path, data: &XmpData) -> bool {
        let stem = |path: &Path| file_name_key(Path::new(path.file_stem().unwrap_or_default()));
        let is_shared = stem(&self.path) == stem(primary);
        let owner = data.sidecar_for_extension.as_deref().unwrap_or_default();
        !is_shared
            || owner.is_empty()
            || self
                .extensions
                .iter()
                .any(|extension| extension.eq_ignore_ascii_case(owner))
    }

    fn give_up(&mut self) {
        self.pending = Change::default();
        self.shown = self.confirmed.clone().unwrap_or_default();
    }
}

impl Ratings {
    pub fn new(store: SidecarStore, retries: Sender<(PathBuf, Instant)>) -> Self {
        Self {
            store,
            by_photo: HashMap::new(),
            by_sidecar: HashMap::new(),
            settled: HashMap::new(),
            to_load: VecDeque::new(),
            loading: 0,
            retries,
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
            track.extensions = extensions;
            if track.path == scanned {
                track.exists = photo.sidecar.exists;
            }
            if track.scanned != scanned {
                track.scanned = scanned;
                self.reload(primary);
            }
            return;
        }
        let track = Track {
            id,
            is_listed: true,
            extension: extension(primary),
            extensions,
            scanned: scanned.clone(),
            path: PathBuf::new(),
            exists: false,
            load: Load::Queued,
            retry: Retry::Unused,
            is_urgent: false,
            is_answered: false,
            confirmed: None,
            shown: XmpData::default(),
            pending: Change::default(),
            newest: 0,
            is_stale: false,
            problem: None,
        };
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
            self.tidy(primary);
        }
    }

    pub fn unlist_all(&mut self) {
        let photos: Vec<_> = self.by_photo.keys().cloned().collect();
        for primary in photos {
            self.unlist(&primary);
        }
    }

    /// Reads the sidecar again, starting from the one the scan found.
    pub fn reload(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        track.is_stale = true;
        if track.is_pending() && track.load == Load::Failed {
            self.load_again(primary);
        } else {
            self.tidy(primary);
        }
    }

    /// Does what had to wait until no change was pending.
    fn tidy(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        if track.is_pending() {
            return;
        }
        if !track.is_listed {
            let path = track.path.clone();
            self.by_photo.remove(primary);
            if self.by_sidecar.get(&path).is_some_and(|p| p == primary) {
                self.by_sidecar.remove(&path);
            }
        } else if std::mem::take(&mut track.is_stale) {
            track.load = Load::Queued;
            track.retry = Retry::Unused;
            let scanned = track.scanned.clone();
            if track.path != scanned {
                self.use_sidecar(primary, scanned);
            }
            self.to_load.push_back(primary.to_owned());
        }
    }

    /// Makes `path` the sidecar of a photo. Its content is then unknown.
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
        track.newest = 0;
        if self.by_sidecar.get(&old).is_some_and(|p| p == primary) {
            self.by_sidecar.remove(&old);
        }
        let displaced = self.by_sidecar.insert(path, primary.to_owned());
        if let Some(other) = displaced.filter(|other| other != primary) {
            self.use_own_sidecar(&other);
        }
    }

    /// Switches a photo to `NAME.EXT.xmp`, because `NAME.xmp` is another's.
    /// Changes not yet saved go there.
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
        apply(&mut track.shown, change);
        if change.rating.is_some() {
            track.pending.rating = change.rating;
        }
        if change.label.is_some() {
            track.pending.label.clone_from(&change.label);
        }
        match track.load {
            Load::Loaded => {
                let (path, extension) = (track.path.clone(), track.extension.clone());
                track.newest = self.store.save(track.id, path, extension, change.clone());
            }
            Load::Failed => {
                if track.retry == Retry::Used {
                    track.retry = Retry::Unused;
                }
                self.load_again(primary);
            }
            Load::Queued | Load::Asked => self.hurry(primary),
        }
    }

    fn load_again(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.load = Load::Queued;
            self.hurry(primary);
        }
    }

    /// The time of a retry has come.
    pub fn retry(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary)
            && track.retry == Retry::Scheduled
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
        | SidecarEvent::Failed { path, change, .. }) = &event;
        let (path, change) = (path.clone(), *change);
        // The answer to a load has the number of a change reported before. The
        // `Loaded` of a save does not settle it yet: `Saved` or `Failed` follows.
        let is_answer = change <= self.settled.get(&path).copied().unwrap_or(0);
        if is_answer {
            self.loading = self.loading.saturating_sub(1);
        } else if !matches!(event, SidecarEvent::Loaded { .. }) {
            self.settled.insert(path.clone(), change);
        }
        let primary = self.by_sidecar.get(&path).cloned();
        let track = primary.as_ref().and_then(|p| self.by_photo.get_mut(p));
        let (Some(primary), Some(track)) = (primary, track) else {
            if let SidecarEvent::Failed { message, .. } = event
                && !is_answer
            {
                self.news.errors.push(message);
            }
            return;
        };
        self.news.changed.push(primary.clone());
        let is_outdated = change < track.newest;
        match event {
            SidecarEvent::Loaded { data, .. } => {
                if !track.owns(&primary, &data) {
                    self.use_own_sidecar(&primary);
                    return;
                }
                track.is_answered = true;
                track.problem = None;
                track.exists |= data != XmpData::default();
                track.confirmed = Some(data.clone());
                if is_answer && matches!(track.load, Load::Asked | Load::Failed) {
                    track.load = Load::Loaded;
                    track.retry = Retry::Unused;
                    track.shown = data;
                    if track.is_pending() {
                        apply(&mut track.shown, &track.pending);
                        let (path, extension) = (path, track.extension.clone());
                        let pending = track.pending.clone();
                        track.newest = self.store.save(track.id, path, extension, pending);
                    }
                } else if !is_outdated && !(is_answer && track.is_pending()) {
                    track.shown = data;
                }
            }
            SidecarEvent::Saved { .. } => {
                track.exists = true;
                if !is_outdated {
                    track.pending = Change::default();
                }
            }
            SidecarEvent::Failed {
                message, on_disk, ..
            } if !is_answer => {
                self.news.errors.push(message.clone());
                track.problem = Some(message);
                if let Some(data) = on_disk {
                    if !track.owns(&primary, &data) {
                        // The change failed, so only newer ones move along.
                        if !is_outdated {
                            track.give_up();
                            self.news.refused.push(primary.clone());
                        }
                        self.use_own_sidecar(&primary);
                        return;
                    }
                    track.confirmed = Some(data);
                }
                if !is_outdated {
                    track.give_up();
                    self.news.refused.push(primary.clone());
                }
            }
            SidecarEvent::Failed { message, .. } => {
                track.is_answered = true;
                if track.load != Load::Queued {
                    track.load = Load::Failed;
                }
                track.problem = Some(message.clone());
                match track.retry {
                    Retry::Unused | Retry::Scheduled if self.is_closing => {
                        track.retry = Retry::Used;
                        if track.is_pending() {
                            self.load_again(&primary);
                        }
                    }
                    Retry::Unused => {
                        track.retry = Retry::Scheduled;
                        let _ = self.retries.send((primary.clone(), Instant::now()));
                    }
                    Retry::Used if track.is_pending() => {
                        track.give_up();
                        self.news.refused.push(primary.clone());
                        let error = format!("The change was not saved. {message}");
                        self.news.errors.push(error);
                    }
                    Retry::Scheduled | Retry::Used => {}
                }
            }
        }
        self.tidy(&primary);
    }

    /// The number of photos with changes that are neither saved nor given up.
    pub fn pending(&self) -> usize {
        self.by_photo.values().filter(|t| t.is_pending()).count()
    }

    /// Makes the last attempts now, for changes that wait for a retry.
    pub fn close(&mut self) {
        self.is_closing = true;
        let waiting = self.by_photo.iter().filter(|(_, t)| t.is_pending());
        let waiting: Vec<_> = waiting.map(|(primary, _)| primary.clone()).collect();
        for primary in waiting {
            self.hurry(&primary);
            self.retry(&primary);
        }
    }

    pub fn store(&self) -> &SidecarStore {
        &self.store
    }
}

fn apply(data: &mut XmpData, change: &Change) {
    if let Some(rating) = change.rating {
        data.rating = Some(rating);
    }
    if let Some(label) = &change.label {
        data.label.clone_from(label);
        data.label_cleared = label.is_none();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use crossbeam_channel::{Receiver, unbounded};
    use culler_core::scan;
    use culler_xmp::Rating;
    use tempfile::TempDir;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    struct Fixture {
        folder: TempDir,
        ratings: Ratings,
        events: Receiver<SidecarEvent>,
        photos: Vec<PathBuf>,
        _retries: Receiver<(PathBuf, Instant)>,
    }

    fn listed(count: usize) -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        for n in 0..count {
            fs::write(folder.path().join(format!("{n:03}.jpg")), "").unwrap();
        }
        let (sender, events) = unbounded();
        let (retries, _retries) = unbounded();
        let mut ratings = Ratings::new(SidecarStore::new(sender), retries);
        let photos = scan(folder.path(), false).unwrap();
        for photo in &photos {
            ratings.list(photo.id, photo);
        }
        Fixture {
            folder,
            ratings,
            events,
            photos: photos.into_iter().map(|photo| photo.primary).collect(),
            _retries,
        }
    }

    impl Fixture {
        fn next(&self) -> SidecarEvent {
            self.events.recv_timeout(LIMIT).expect("no event")
        }

        fn rate(&mut self, stars: u8) {
            let change = Change {
                rating: Some(Rating::Stars(stars)),
                label: None,
            };
            self.ratings.change(&self.photos[0], &change);
        }

        fn shown(&self) -> Option<Rating> {
            self.ratings.get(&self.photos[0]).unwrap().shown.rating
        }
    }

    #[test]
    fn an_outdated_result_is_what_a_failure_goes_back_to() {
        let mut fixture = listed(1);
        fixture.ratings.load_more();
        let loaded = fixture.next();
        fixture.ratings.handle(loaded);
        fixture.rate(3);
        let first = [fixture.next(), fixture.next()];
        let mode = fs::Permissions::from_mode(0o555);
        fs::set_permissions(fixture.folder.path(), mode).unwrap();
        fixture.rate(5);
        let failed = fixture.next();
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(fixture.folder.path(), mode).unwrap();
        for event in first {
            fixture.ratings.handle(event);
            assert_eq!(fixture.shown(), Some(Rating::Stars(5)));
        }
        assert_eq!(fixture.ratings.pending(), 1);
        fixture.ratings.handle(failed);
        assert_eq!(fixture.shown(), Some(Rating::Stars(3)));
        assert_eq!(fixture.ratings.pending(), 0);
        let news = fixture.ratings.take_news();
        assert_eq!(news.errors.len(), 1);
        assert_eq!(news.refused, fixture.photos);
    }

    #[test]
    fn an_outdated_failure_still_shows_its_message() {
        let mut fixture = listed(1);
        fixture.ratings.load_more();
        let loaded = fixture.next();
        fixture.ratings.handle(loaded);
        fixture.rate(3);
        fixture.rate(4);
        let path = fixture
            .ratings
            .get(&fixture.photos[0])
            .unwrap()
            .path
            .clone();
        fixture.ratings.handle(SidecarEvent::Failed {
            path,
            id: PhotoId(0),
            change: 1,
            message: "Why.".into(),
            on_disk: None,
        });
        assert_eq!(fixture.shown(), Some(Rating::Stars(4)));
        let news = fixture.ratings.take_news();
        assert_eq!(news.errors, ["Why."]);
        assert!(news.refused.is_empty());
    }

    #[test]
    fn nothing_is_saved_before_the_sidecar_is_loaded() {
        let mut fixture = listed(1);
        fixture.rate(3);
        assert_eq!(fixture.shown(), Some(Rating::Stars(3)));
        assert!(fixture.ratings.store().flush(Duration::ZERO), "a save");
        fixture.ratings.load_more();
        let loaded = fixture.next();
        assert!(matches!(loaded, SidecarEvent::Loaded { change: 0, .. }));
        fixture.ratings.handle(loaded);
        for _ in 0..2 {
            let event = fixture.next();
            fixture.ratings.handle(event);
        }
        assert_eq!(fixture.ratings.pending(), 0);
        assert!(fixture.photos[0].with_extension("xmp").exists());
    }

    #[test]
    fn an_urgent_photo_does_not_wait_for_the_whole_folder() {
        let mut fixture = listed(LOADS * 2);
        let last = fixture.photos.last().unwrap().clone();
        fixture.ratings.load_more();
        fixture.ratings.hurry(&last);
        let mut answered = 0;
        while !fixture.ratings.get(&last).unwrap().is_answered {
            let event = fixture.next();
            fixture.ratings.handle(event);
            fixture.ratings.load_more();
            answered += 1;
        }
        assert_eq!(answered, LOADS + 1);
    }
}
