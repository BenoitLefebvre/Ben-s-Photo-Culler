//! Ratings of photos that the app moves.
//!
//! While its files are on their way, no sidecar of a photo may be read or
//! written. So the photo is frozen first. What the user changes from then on is
//! kept as `later`. What was changed before still goes to the old place, and the
//! move has to wait for that.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use culler_core::{FileKind, Photo, kind_of};
use culler_xmp::Change;

use super::super::held::Held;
use super::super::track::{Given, Reason};
use super::{Before, Load, Ratings, Retry, Track, add, error_line, extensions, lose, unreadable};
use crate::moved::Moved;

impl Ratings {
    /// Changes from now on are shown and held, until `thaw`. Those from before
    /// are saved without waiting for the metadata.
    pub fn freeze(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_frozen = true;
            self.send(primary);
        }
    }

    /// Whether the files of a frozen photo can be moved: nothing from before is
    /// still to be saved, and its sidecar has been read, or cannot be. Only then
    /// is it known which one is its own.
    pub fn is_settled(&self, primary: &Path) -> bool {
        self.by_photo.get(primary).is_none_or(|track| {
            let is_read = matches!(track.load, Load::Loaded | Load::Failed);
            is_read && !track.is_held() && !track.is_sent()
        })
    }

    /// Saves what was held, where the sidecar is now.
    pub fn thaw(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        track.is_frozen = false;
        track.is_stale |= track.is_doubtful;
        let later = std::mem::take(&mut track.later);
        add(&mut track.held, &later);
        if track.is_stale {
            // What is known of the sidecar may be wrong. `tidy` has it read again,
            // and what is held waits for that.
        } else if track.is_held() {
            self.save_soon(primary);
        } else if track.load == Load::Failed {
            // A retry may have come and gone.
            self.load_again(primary);
        }
        self.use_left(primary);
        self.tidy(primary);
    }

    /// Prepares a lot for `relocate`.
    ///
    /// A photo that was at two places before a repair can have been rated at both. It
    /// is not certain which rating the user wants, so that of the original is given
    /// up, which the user is told.
    ///
    /// Returns the files that were listed beside their RAW and belong to it now. If
    /// that has a track after `relocate`, they are for `absorb`.
    pub fn sort_out(&self, moved: &mut Vec<Moved>) -> Vec<Moved> {
        let left: HashSet<PathBuf> = moved.iter().map(|moved| moved.from.clone()).collect();
        let is_pending = |main: &Path| self.get(main).is_some_and(Track::is_pending);
        for Moved { from, to } in &mut *moved {
            to.take_if(|to| {
                let was_there = !left.contains(&to.primary);
                was_there && is_pending(from) && is_pending(&to.primary)
            });
        }
        let is_joining = |moved: &mut Moved| {
            let raw = moved.to.as_ref().filter(|to| to.kind == FileKind::Raw);
            raw.is_some() && kind_of(&moved.from) != Some(FileKind::Raw)
        };
        moved.extract_if(.., is_joining).collect()
    }

    /// Follows photos to where they are now, with all that is known and held.
    /// They stay frozen. All moves of a lot have to come at once, since photos may
    /// have swapped their names. If it was the app that moved them, all their
    /// sidecars went along.
    pub fn relocate(&mut self, moved: &[Moved], by_app: bool) {
        let taken: Vec<_> = moved
            .iter()
            .map(|Moved { from, .. }| {
                let track = self.by_photo.remove(from);
                if let Some(track) = &track
                    && self.by_sidecar.get(&track.path).is_some_and(|p| p == from)
                {
                    self.by_sidecar.remove(&track.path);
                }
                (track, self.lost.remove(from))
            })
            .collect();
        for (Moved { from, to }, (track, lost)) in moved.iter().zip(taken) {
            let now = to.as_ref().map_or(from, |to| &to.primary);
            if let Some(lost) = lost {
                lose(&mut self.lost, now, &lost.change, &lost.reason, lost.given);
            }
            match (track, to) {
                (Some(mut track), Some(to)) => {
                    track.note_before(from);
                    let now = file_in(to, from).unwrap_or(from);
                    if by_app {
                        track.before.iter_mut().for_each(|b| b.follow(from, now));
                    }
                    if now != to.primary {
                        track.before.iter_mut().for_each(Before::join);
                    }
                    self.settle(track, to);
                }
                (Some(track), None) => {
                    self.give_up(from, &track);
                    self.hand_down(from, track);
                }
                (None, _) => {}
            }
        }
    }

    /// The photo `part` belongs to `raw` now, which has a track of its own. Its
    /// pending changes go there, unless that has some too: then it is not certain
    /// which the user wants.
    pub fn absorb(&mut self, part: &Path, raw: &Path, now: &Path) {
        let Some(mut track) = self.by_photo.remove(part) else {
            return;
        };
        if self.by_sidecar.get(&track.path).is_some_and(|p| p == part) {
            self.by_sidecar.remove(&track.path);
        }
        if let Some(left) = track.left.take() {
            let reason = "This was given before the app was cut off, and the file belongs to a \
                          RAW now.";
            self.refuse(part, &left.change(), reason);
        }
        track.note_before(part);
        for before in &mut track.before {
            before.follow(part, now);
            before.join();
        }
        let Some(known) = self.by_photo.get_mut(raw) else {
            self.give_up(part, &track);
            return;
        };
        known.add_before(std::mem::take(&mut track.before));
        if known.is_pending() && track.is_pending() {
            self.give_up(part, &track);
            self.reload(raw);
            return;
        }
        let change = track.pending();
        if change != Change::default() {
            known.taken_over = Some((now.to_owned(), change.clone()));
            if known.load == Load::Loaded {
                known.note_replaced(raw);
            }
            // That was given for the JPEG. With what the sidecar has to say for it: as a
            // rule it is the same file.
            self.add_bound(raw, &change, track.expected, Given::Unclear);
        }
        // Its sidecar is read again, to compare them, and since it can have changed.
        self.reload(raw);
    }

    fn settle(&mut self, mut track: Track, to: &Photo) {
        let primary = &to.primary;
        // Nothing should be on its way. If it is, its result will name the old
        // place, so it is sent again.
        track.hold_all(&to.sidecar.path);
        if let Some(noted) = &mut track.noted {
            noted.file = (to.size, to.modified);
        }
        if let Some(left) = &mut track.left {
            left.follow(to);
        }
        if let Some(known) = self.by_photo.get_mut(primary) {
            // The folder scan was faster. What was changed there is newer.
            known.is_frozen |= track.is_frozen;
            known.given = match (known.is_pending(), track.is_pending()) {
                (true, true) => known.given.with(track.given),
                (true, false) => known.given,
                (false, _) => track.given,
            };
            let mut older = track.held;
            add(&mut older, &track.later);
            for newer in [&known.sent, &known.held, &known.later] {
                older.rating = older.rating.filter(|_| newer.rating.is_none());
                older.label = older.label.filter(|_| newer.label.is_none());
            }
            // With what the sidecar has to say for it.
            if older.rating.is_some() {
                known.expected.rating = track.expected.rating;
            }
            if older.label.is_some() {
                known.expected.label = track.expected.label;
            }
            add(&mut known.held, &older);
            known.add_before(track.before);
            known.noted = known.noted.take().or(track.noted);
            known.left = known.left.take().or(track.left);
            known.update_shown();
            return;
        }
        (track.extension, track.extensions) = extensions(to);
        track.unreadable = unreadable(to);
        let sidecar = to.sidecar.path.clone();
        track.scanned.clone_from(&sidecar);
        track.path.clone_from(&sidecar);
        track.exists |= to.sidecar.exists;
        if track.load != Load::Loaded {
            // An answer or a retry would name the old place too.
            track.load = Load::Queued;
            track.retry = Retry::Unused;
            track.is_urgent = false;
            self.to_load.push_back(primary.clone());
        }
        self.by_photo.insert(primary.clone(), track);
        let displaced = self.by_sidecar.insert(sidecar, primary.clone());
        if let Some(other) = displaced.filter(|other| other != primary) {
            self.use_own_sidecar(&other);
        }
    }

    /// The photo `raw` is gone, and `part` of it is a photo of its own now, which may
    /// not have what is saved for `raw`.
    pub fn part(&mut self, raw: &Path, part: &Path) {
        if let Some(track) = self.by_photo.get_mut(raw) {
            track.heirs.push(part.to_owned());
        }
    }

    /// `track` is forgotten, and those that were a part of it are compared with it.
    pub(super) fn hand_down(&mut self, primary: &Path, mut track: Track) {
        if track.heirs.is_empty() {
            return;
        }
        track.note_before(primary);
        for before in &mut track.before {
            before.reason = Reason::Gone;
            before.pending = Change::default();
        }
        for heir in track.heirs {
            let before = track.before.clone();
            if let Some(known) = self.by_photo.get_mut(&heir) {
                known.add_before(before);
                self.compare(&heir);
            } else {
                self.inherited.entry(heir).or_default().extend(before);
            }
        }
    }

    /// Nobody knows where the photo is.
    fn give_up(&mut self, primary: &Path, track: &Track) {
        let mut change = track.left.as_ref().map(Held::change).unwrap_or_default();
        add(&mut change, &track.pending());
        if change != Change::default() {
            let reason = "The change was not saved, because the photo is not where it was.";
            lose(&mut self.lost, primary, &change, reason, None);
            self.news.errors.push(error_line(primary, reason));
            self.news.refused.push(primary.to_owned());
        }
    }
}

/// Whoever follows photos that the app has moved.
pub(crate) trait Follow {
    fn ratings(&mut self) -> &mut Ratings;
    fn relocate(&mut self, moved: &[Moved]);
    /// `from` was listed beside the RAW of `to`, which is listed too. It is at `now`.
    fn join(&mut self, from: &Path, to: &Photo, now: &Path);
}

/// Follows the photos of a lot. The combinations of file work use this too.
pub(crate) fn follow(who: &mut impl Follow, mut moved: Vec<Moved>) {
    let joining = who.ratings().sort_out(&mut moved);
    who.relocate(&moved);
    for Moved { from, to } in joining {
        match to {
            Some(to) if who.ratings().get(&to.primary).is_some() => {
                let now = file_in(&to, &from).unwrap_or(&from).to_owned();
                who.join(&from, &to, &now);
            }
            to => who.relocate(&[Moved { from, to }]),
        }
    }
}

/// The file of `photo` that was `from` before, by its type.
pub(in crate::library) fn file_in<'a>(photo: &'a Photo, from: &Path) -> Option<&'a Path> {
    let extension = |path: &Path| path.extension().unwrap_or_default().to_ascii_lowercase();
    let mut all = std::iter::once(&photo.primary).chain(&photo.paired);
    let found = all.find(|now| extension(now) == extension(from));
    found.map(PathBuf::as_path)
}

impl Before {
    /// The app has moved `from`, with its sidecars, to `now`.
    fn follow(&mut self, from: &Path, now: &Path) {
        let name = |path: &Path| path.file_name().unwrap_or_default().display().to_string();
        let sidecar = name(&self.sidecar);
        if self.sidecar.parent() != from.parent() {
            return;
        }
        if let Some(end) = sidecar.strip_prefix(&name(from)) {
            self.sidecar = now.with_file_name(name(now) + end);
        } else if self.sidecar == from.with_extension("xmp") {
            self.sidecar = now.with_extension("xmp");
        }
        if self.photo == from {
            self.photo = now.to_owned();
        }
    }

    /// Its photo has become a part of another.
    fn join(&mut self) {
        if self.reason == Reason::Itself {
            self.reason = Reason::Joined;
        }
    }
}

#[cfg(test)]
impl Follow for Ratings {
    fn ratings(&mut self) -> &mut Ratings {
        self
    }

    fn relocate(&mut self, moved: &[Moved]) {
        Ratings::relocate(self, moved, true);
    }

    fn join(&mut self, from: &Path, to: &Photo, now: &Path) {
        let id = self.get(&to.primary).unwrap().id;
        self.list(id, to);
        self.absorb(from, &to.primary, now);
    }
}

/// For the combinations of file work: where the marks of these photos, given during
/// a repair, are saved after it has `moved` some. By the places in `listed`, the main
/// file and the sidecar. The others are refused with a message.
#[cfg(test)]
pub(crate) fn places_of_marks(
    listed: &[Photo],
    is_marked: impl Fn(usize) -> bool,
    moved: Vec<(PathBuf, Option<Photo>)>,
) -> Vec<(usize, PathBuf, PathBuf)> {
    use culler_core::PhotoId;
    use culler_xmp::Label;

    use crate::sidecars::SidecarStore;

    let store = SidecarStore::new(crossbeam_channel::unbounded().0);
    let mut ratings = Ratings::new(store, crossbeam_channel::unbounded().0);
    let mut ids = 0..;
    let mut id = || PhotoId(ids.next().unwrap());
    for photo in listed {
        ratings.list(id(), photo);
        ratings.freeze(&photo.primary);
    }
    for (number, photo) in listed.iter().enumerate().filter(|(n, _)| is_marked(*n)) {
        let label = Some(Some(Label::Other(number.to_string())));
        ratings.change(
            &photo.primary,
            &Change {
                rating: None,
                label,
            },
            (photo.size, photo.modified),
        );
    }
    let moved = moved.into_iter().map(|(from, to)| Moved { from, to });
    follow(&mut ratings, moved.collect());
    let marked = ratings.by_photo.iter().filter_map(|(primary, track)| {
        let label = track.later.label.clone().or(track.held.label.clone())?;
        let Some(Label::Other(number)) = label else {
            return None;
        };
        // One that is read again starts from what the scan has found.
        let sidecar = if track.is_stale {
            &track.scanned
        } else {
            &track.path
        };
        Some((number.parse().unwrap(), primary.clone(), sidecar.clone()))
    });
    let marked: Vec<(usize, PathBuf, PathBuf)> = marked.collect();
    for number in (0..listed.len()).filter(|number| is_marked(*number)) {
        let label = Some(Some(Label::Other(number.to_string())));
        let is_saved = marked.iter().any(|(saved, ..)| *saved == number);
        let is_refused = ratings.lost.values().any(|lost| lost.change.label == label);
        assert!(is_saved != is_refused, "{number}: {is_saved}, {is_refused}");
    }
    assert!(ratings.news.errors.len() >= ratings.lost.len());
    marked
}
