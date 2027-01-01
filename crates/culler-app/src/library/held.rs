//! A note on the disk about ratings that wait for file work.
//!
//! While a photo is on its way, nothing can be saved beside it. Moving many photos
//! to another drive takes minutes, and what is rated meanwhile would be lost if the
//! app was killed or the power failed. So what has waited for some time is noted
//! in a file, and taken out once it is saved or the user was told of it.
//!
//! What the file still has at the next start is saved then, after the repair of the
//! file work. In doubt it is not, and the user is told:
//!
//! - The photo must be at its old place or where the work was to put it, with exactly
//!   the same size and date. Photos of a burst have names beside each other, often the
//!   same size, and dates less than a second apart. So a date that another drive has
//!   rounded does not count as the same, unless the app knows it from before the move.
//! - Its sidecar must still say what it said when the photo was rated. If it says
//!   what is noted, that has been saved already; anything else is newer.
//!
//! The search takes time, and the user can work on files meanwhile. So an answer that
//! was found before such work is not used. Where that has put the photos is known, and
//! they are looked for there. While work is going on, nothing is looked for.
//!
//! The file is read by a thread, and the app does not wait for it. What is done to the
//! photos until then is kept, and done to what the file has once that is known.
//!
//! The file is a copy for the case of a crash, which cannot always be written. So what
//! is given in this run stays with its photo in `Ratings`, where it counts as not saved
//! until it is saved or told. One thing is kept here instead, a rating given to a photo
//! on its way to the Trash, and only until `give_back_held` can hand it back.
//!
//! A thread of its own writes the file, also while the window draws nothing. A lock
//! beside it keeps a second instance of the app from taking the ratings of the
//! first one for those of a crash.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use culler_core::{Photo, PhotoId, composed_path, scan};
use culler_xmp::{Change, Label, Rating, XmpData};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::Library;
use super::ratings::file_in;
use super::track::{add, label_in};
use crate::files::{flush, is_in_trash, stamp};
use crate::jobs::{Finished, Outbox};
use crate::moved::Moved;
use crate::unsaved::marks_of;

/// What has not waited for this long is not noted.
const PATIENCE: Duration = Duration::from_secs(2);

/// What is due so soon after another is noted with it, such as many photos rated at once.
const TOGETHER: Duration = Duration::from_millis(200);

const VERSION: u32 = 1;

const LOST: &str = "Its photo was moved, and it is not certain which one that is.";

const GIVEN: &str = "This was given before the app was cut off. The photo was given another one \
                     since then, which stays.";

const UNCLEAR: &str = "When the app was started again, it was not clear which photo this was for.";

const ON_ITS_WAY: &str = "This was given while the photo was moved to the Trash, and the photo \
                          is not where the app has put it, or cannot be looked at.";

#[derive(Serialize, Deserialize)]
struct Content {
    version: u32,
    ratings: Vec<Held>,
}

/// A rating or label that waits, or that a run before this one has left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Held {
    /// Its main file, where it was last.
    pub photo: PathBuf,
    /// Where else it can be by now.
    pub places: Vec<PathBuf>,
    /// It is copied. Then the original can be there as well, and is the one that was
    /// rated. Only if it was certain that `photo` is the original.
    pub is_copied: bool,
    pub size: u64,
    /// In billionths of a second since 1970.
    modified: i64,
    /// What its sidecar said before. `None` if that was not known.
    pub before: Option<Marks>,
    marks: Marks,
    /// The number of the run in which it was given. Within one, there is only one for
    /// each photo. 0 if that is not known.
    #[serde(default)]
    pub run: u64,
    /// The user has left unfinished work on its files as it was. So it can also be where
    /// nobody knows, and what is found at one of several places can be its twin.
    #[serde(default)]
    is_given_up: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Marks {
    rating: Option<Stars>,
    label: Option<Color>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stars {
    Rejected,
    Stars(u8),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Color {
    /// The label was removed.
    Cleared,
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
    Other(String),
}

impl Marks {
    pub fn of(data: &XmpData) -> Self {
        Self::from(&Change {
            rating: data.rating,
            label: label_in(data),
        })
    }

    pub fn change(&self) -> Change {
        Change {
            rating: self.rating.map(|stars| match stars {
                Stars::Rejected => Rating::Rejected,
                Stars::Stars(stars) => Rating::Stars(stars),
            }),
            label: self.label.clone().map(|color| {
                Some(match color {
                    Color::Cleared => return None,
                    Color::Red => Label::Red,
                    Color::Yellow => Label::Yellow,
                    Color::Green => Label::Green,
                    Color::Blue => Label::Blue,
                    Color::Purple => Label::Purple,
                    Color::Other(name) => Label::Other(name),
                })
            }),
        }
    }
}

impl From<&Change> for Marks {
    fn from(change: &Change) -> Self {
        Self {
            rating: change.rating.map(|rating| match rating {
                Rating::Rejected => Stars::Rejected,
                Rating::Stars(stars) => Stars::Stars(stars),
            }),
            label: change.label.clone().map(|label| match label {
                None => Color::Cleared,
                Some(Label::Red) => Color::Red,
                Some(Label::Yellow) => Color::Yellow,
                Some(Label::Green) => Color::Green,
                Some(Label::Blue) => Color::Blue,
                Some(Label::Purple) => Color::Purple,
                Some(Label::Other(name)) => Color::Other(name),
            }),
        }
    }
}

impl Held {
    pub fn new(
        photo: &Path,
        (size, modified): (u64, SystemTime),
        before: Option<Marks>,
        change: &Change,
    ) -> Self {
        Self {
            photo: photo.to_owned(),
            places: Vec::new(),
            is_copied: false,
            size,
            modified: nanoseconds(modified),
            before,
            marks: Marks::from(change),
            run: 0,
            is_given_up: false,
        }
    }

    pub fn change(&self) -> Change {
        self.marks.change()
    }

    /// This and another one for the same photo. What was given later counts. Fails if
    /// it is not known which that is.
    pub fn with(self, other: Self) -> Result<Self, Box<[Self; 2]>> {
        let differs = |a: &Marks, b: &Marks| {
            a.rating.is_some() && b.rating.is_some() && a.rating != b.rating
                || a.label.is_some() && b.label.is_some() && a.label != b.label
        };
        if self.run == other.run && differs(&self.marks, &other.marks) {
            return Err(Box::new([self, other]));
        }
        let (older, newer) = match self.run <= other.run {
            true => (self, other),
            false => (other, self),
        };
        let mut change = older.change();
        add(&mut change, &newer.change());
        // For each of the two, what was there when it was given.
        let before = match (older.before, newer.before.clone()) {
            (Some(older), Some(mut before)) => {
                if newer.marks.rating.is_none() {
                    before.rating = older.rating;
                }
                if newer.marks.label.is_none() {
                    before.label = older.label;
                }
                Some(before)
            }
            (older, newer) => older.or(newer),
        };
        Ok(Self {
            before,
            marks: Marks::from(&change),
            is_given_up: older.is_given_up || newer.is_given_up,
            ..newer
        })
    }

    /// Takes out what the user has changed since. Returns what of that the user has to
    /// hear of: not the same once more, unless it can have been for another photo.
    pub fn take_outdated(&mut self, given: &Change) -> Change {
        let given = Marks::from(given);
        let is_certain = self.places.is_empty();
        let mut outdated = Marks::default();
        if given.rating.is_some() {
            outdated.rating = self.marks.rating.take();
            outdated
                .rating
                .take_if(|old| is_certain && given.rating == Some(*old));
        }
        if given.label.is_some() {
            outdated.label = self.marks.label.take();
            outdated
                .label
                .take_if(|old| is_certain && given.label.as_ref() == Some(old));
        }
        outdated.change()
    }

    pub fn is_empty(&self) -> bool {
        self.marks == Marks::default()
    }

    /// The size and date of its main file.
    pub fn file(&self) -> (u64, SystemTime) {
        (self.size, time(self.modified))
    }

    /// Its files are now those of `photo`.
    pub fn follow(&mut self, photo: &Photo) {
        self.photo.clone_from(&photo.primary);
        (self.size, self.modified) = (photo.size, nanoseconds(photo.modified));
        self.places.clear();
        self.is_copied = false;
        self.is_given_up = false;
    }

    /// Whether the file at `path` has its size and date.
    fn is_at(&self, path: &Path) -> io::Result<Option<u64>> {
        let found = stamp(path)?;
        let is_it = self.is_exactly(found.size, found.modified);
        Ok(is_it.then_some(found.number))
    }

    /// The only way to tell this photo from others. There is no tolerance: it would be
    /// the neighbor in a burst that fits.
    fn is_exactly(&self, size: u64, modified: SystemTime) -> bool {
        size == self.size && nanoseconds(modified) == self.modified
    }

    /// Whether both can be for the same file.
    fn can_be(&self, other: &Self) -> bool {
        let has = |path| other.all_places().any(|place| place == path);
        (self.size, self.modified) == (other.size, other.modified) && self.all_places().any(has)
    }

    /// Whether the photo is still at `path`.
    fn is_still_at(&self, path: &Path) -> bool {
        self.is_at(path).is_ok_and(|found| found.is_some())
    }

    /// Every place where it can be.
    fn all_places(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.photo).chain(&self.places)
    }

    /// Returns whether there is one.
    fn set_places(&mut self, places: impl IntoIterator<Item = PathBuf>) -> bool {
        let mut now: Vec<PathBuf> = Vec::new();
        for path in places {
            if !now.contains(&path) {
                now.push(path);
            }
        }
        if now.is_empty() {
            return false;
        }
        self.photo = now.remove(0);
        self.places = now;
        true
    }

    /// Finds the photo. This can take long on a drive that does not answer. Of those
    /// in `known`, it is known where all their files are.
    fn find(&self, known: &[Photo], folders: &mut Folders) -> Place {
        let mut found: Vec<(&PathBuf, u64)> = Vec::new();
        let mut is_away = false;
        for path in self.all_places() {
            match self.is_at(path) {
                // The same file can be found under two spellings of its name.
                Ok(Some(number)) if found.iter().all(|(_, other)| *other != number) => {
                    found.push((path, number));
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    is_away |= !path.parent().is_some_and(Path::is_dir);
                }
                Err(_) => is_away = true,
            }
        }
        let path = match found[..] {
            [] if is_away => return Place::Away,
            [] => return Place::Gone,
            [(path, _), ..] if self.is_copied && *path == self.photo => path,
            // It can be where nobody can look now, and this its twin.
            _ if is_away => return Place::Away,
            [(path, _)] => path,
            _ => return Place::Unclear,
        };
        if self.is_given_up && !self.places.is_empty() {
            return Place::Unclear;
        }
        let is_it = |photo: &Photo| self.is_exactly(photo.size, photo.modified);
        let mut known = known.iter();
        if let Some(photo) = known.find(|photo| photo.primary == *path && is_it(photo)) {
            return Place::At(Box::new(photo.clone()));
        }
        let folder = path.parent().unwrap_or(path);
        let photos = folders.entry(folder.to_owned()).or_insert_with(|| {
            let photos = scan(folder, false).ok()?.into_iter();
            // A drive can list accents in another form.
            Some(photos.map(|p| (composed_path(&p.primary), p)).collect())
        });
        match photos {
            None => Place::Away,
            Some(photos) => match photos.get(&composed_path(path)) {
                Some(photo) if is_it(photo) => Place::At(Box::new(photo.clone())),
                // It belongs to a RAW that was not there before, or was just replaced.
                _ => Place::Unclear,
            },
        }
    }
}

/// Where the photo of each is, by its main file. Those on a drive that does not answer
/// within `limit` are away.
pub(super) fn find_all(all: Vec<Held>, limit: Duration) -> HashMap<PathBuf, Place> {
    let mut places = HashMap::new();
    let mut by_folder: HashMap<_, Vec<Held>> = HashMap::new();
    for held in all {
        places.insert(held.photo.clone(), Place::Away);
        let folder = held.photo.parent().map(Path::to_owned);
        by_folder.entry(folder).or_default().push(held);
    }
    let (sender, found) = channel();
    for lot in by_folder.into_values() {
        let sender = sender.clone();
        thread::spawn(move || {
            let mut folders = Folders::new();
            for held in lot {
                let place = held.find(&[], &mut folders);
                let _ = sender.send((held.photo, place));
            }
        });
    }
    drop(sender);
    let deadline = Instant::now() + limit;
    places.extend(std::iter::from_fn(|| {
        let left = deadline.saturating_duration_since(Instant::now());
        found.recv_timeout(left).ok()
    }));
    places
}

/// Where the file at `path` comes to if these steps are taken in this order, and where it
/// was if they have been.
fn ways(path: &Path, steps: &[(PathBuf, PathBuf)]) -> Vec<PathBuf> {
    let mut ways = Vec::new();
    let mut now = composed_path(path);
    for (from, to) in steps {
        if composed_path(from) == now {
            now = composed_path(to);
            ways.push(to.clone());
        }
    }
    now = composed_path(path);
    for (from, to) in steps.iter().rev() {
        if composed_path(to) == now {
            now = composed_path(from);
            ways.push(from.clone());
        }
    }
    ways
}

/// The photos in each folder, or `None` if it cannot be read.
type Folders = HashMap<PathBuf, Option<HashMap<PathBuf, Photo>>>;

/// Where a photo of the note is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Place {
    At(Box<Photo>),
    /// A folder or drive is missing.
    Away,
    Gone,
    /// There are two, or it is not a photo of its own any more.
    Unclear,
}

pub(crate) enum HeldEvent {
    /// What a run before this one has left. Comes once.
    Read {
        left: Vec<Held>,
        /// The last ones could not be noted, so these can be older ones.
        doubtful: Vec<Held>,
    },
    /// The note could not be read, and was put aside at this path.
    Unreadable(PathBuf),
    /// There is a note at this path, but it cannot be locked, and so is not read.
    Locked(PathBuf, String),
    /// Nothing can be noted now. Comes once.
    CannotNote(String),
    /// The answer to the search with this number.
    Found(u64, Place),
}

/// With the time from which it waits. `None` if it is to be noted at once.
pub(super) type Waiting = (Held, Option<Instant>);

enum Order {
    /// All that waits now.
    Set(Vec<Waiting>),
    /// The user knows of the doubtful ones.
    Told,
    Close,
}

/// Of a run before this one, and not found yet.
struct Left {
    held: Held,
    /// Where work of this run has put it, if it was the right one.
    known: Vec<Photo>,
    /// The number of the search for it that is going on.
    search: Option<u64>,
    /// What the last search has found, until all others that can be for the same photo
    /// are found too.
    answer: Option<Place>,
    /// Its folder or drive was missing at the last search.
    is_away: bool,
    /// This run has put it into the Trash, and undo can bring it back. That leaves a
    /// sidecar there that was not there before, so none is written meanwhile.
    is_in_trash: bool,
    /// It was given in this run, to a photo on its way to the Trash. No search is needed
    /// for it, and the note need not have it: see `give_back_held`.
    is_new: bool,
}

impl Left {
    fn new(held: Held) -> Self {
        Self {
            held,
            known: Vec::new(),
            search: None,
            answer: None,
            is_away: false,
            is_in_trash: false,
            is_new: false,
        }
    }

    fn given(held: Held) -> Self {
        Self {
            is_new: true,
            ..Self::new(held)
        }
    }
}

/// What happens before the note is read. It counts for what the note has, too.
enum Early {
    /// The user has changed this photo.
    Given(Box<Photo>, Change),
    /// With the size and date of each photo before that, by its main file.
    Moved(Vec<Moved>, HashMap<PathBuf, (u64, SystemTime)>),
    Renamed(PathBuf, PathBuf),
    Repairing(Vec<(PathBuf, PathBuf)>),
    GivenUp(Vec<PathBuf>),
}

pub(super) struct HeldNote {
    orders: Sender<Order>,
    thread: Option<JoinHandle<()>>,
    outbox: Arc<Outbox>,
    left: Vec<Left>,
    last_search: u64,
    /// Some of them are to be looked for as soon as that is possible.
    is_due: bool,
    /// What the user is told about those that are away.
    missing: Vec<String>,
    /// Called by each search before its answers.
    #[cfg(test)]
    pub(super) hold: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) is_read: bool,
    /// The number of this run, once the note is read: higher than all in it.
    run: u64,
    /// In this order. Nothing, once the note is read.
    early: Vec<Early>,
    /// What was set last. `None` before the first time: the file can have what is
    /// outdated before anything is set.
    last: Option<Vec<Waiting>>,
}

impl HeldNote {
    /// `file` is always the same one.
    pub fn open(file: PathBuf, outbox: Arc<Outbox>) -> Self {
        let (orders, received) = channel();
        let to = Arc::clone(&outbox);
        let work = move || Note::open(file, to).work(&received);
        let thread = thread::Builder::new().name("held ratings".to_owned());
        Self {
            orders,
            // Without it, nothing is noted.
            thread: thread.spawn(work).ok(),
            outbox,
            left: Vec::new(),
            last_search: 0,
            is_due: false,
            missing: Vec::new(),
            #[cfg(test)]
            hold: None,
            is_read: false,
            run: 0,
            early: Vec::new(),
            last: None,
        }
    }

    /// To be called with all that changes what the note says, before that is done.
    fn keep_early(&mut self, event: impl FnOnce() -> Early) {
        // Without a thread, it is never read.
        if !self.is_read && self.thread.is_some() {
            self.early.push(event());
        }
    }

    fn set(&mut self, waiting: Vec<Waiting>) {
        // Before that, nobody knows what the file has.
        if self.is_read && self.last.as_ref() != Some(&waiting) {
            self.last = Some(waiting.clone());
            let _ = self.orders.send(Order::Set(waiting));
        }
    }

    /// Finds the photos of a run before this one, but not those that `is_busy` says
    /// can be on their way. With `all`, also those that were away.
    fn look(&mut self, all: bool, is_busy: impl Fn(&Path) -> bool) {
        self.is_due = false;
        // One drive that does not answer must not keep the others waiting.
        let mut searches: HashMap<PathBuf, Vec<(u64, Held, Vec<Photo>)>> = HashMap::new();
        let is_next = |left: &&mut Left| {
            left.search.is_none()
                && left.answer.is_none()
                && !left.is_in_trash
                && !left.is_new
                && (all || !left.is_away)
        };
        for left in self.left.iter_mut().filter(is_next) {
            if left.held.all_places().any(|path| is_busy(path)) {
                self.is_due = true;
                continue;
            }
            self.last_search += 1;
            left.search = Some(self.last_search);
            let folder = left.held.photo.parent().unwrap_or(&left.held.photo);
            let search = (self.last_search, left.held.clone(), left.known.clone());
            searches.entry(folder.to_owned()).or_default().push(search);
        }
        for search in searches.into_values() {
            let outbox = Arc::clone(&self.outbox);
            #[cfg(test)]
            let hold = self.hold.clone();
            thread::spawn(move || {
                let mut folders = Folders::new();
                let answers = search.into_iter().map(|(number, held, known)| {
                    HeldEvent::Found(number, held.find(&known, &mut folders))
                });
                #[cfg(test)]
                let answers = {
                    let all: Vec<_> = answers.collect();
                    if let Some(hold) = hold {
                        hold();
                    }
                    all.into_iter()
                };
                for answer in answers {
                    outbox.send(Finished::Held(answer));
                }
            });
        }
    }

    /// Photos are about to be moved. What the search finds from now on can be wrong by
    /// the time it is heard of.
    fn stop_looking(&mut self) {
        for left in &mut self.left {
            let (search, answer) = (left.search.take(), left.answer.take());
            if search.is_some() || answer.is_some() {
                left.is_away = false;
                self.is_due = true;
            }
        }
    }

    /// Follows the photos that the app has moved, all at once, as they can have swapped
    /// their names. `before` tells the size and date of a photo before that. Returns
    /// those that are lost.
    fn follow(
        &mut self,
        moved: &[Moved],
        before: impl Fn(&Path) -> Option<(u64, SystemTime)>,
    ) -> Vec<Held> {
        if moved.is_empty() {
            return Vec::new();
        }
        let moves: HashMap<PathBuf, _> = moved
            .iter()
            .map(|Moved { from, to }| {
                let to = to.as_ref();
                let now = to.map(|to| (file_in(to, from).unwrap_or(&to.primary), to));
                (composed_path(from), (from, now))
            })
            .collect();
        if self.left.is_empty() {
            return Vec::new();
        }
        self.stop_looking();
        let arrived: HashMap<PathBuf, _> = moves
            .values()
            .filter_map(|way| Some((composed_path(way.1.as_ref()?.0), way)))
            .collect();
        let mut lost = Vec::new();
        self.left.retain_mut(|left| {
            let is_changed = |path: &PathBuf| {
                let path = composed_path(path);
                moves.contains_key(&path) || arrived.contains_key(&path)
            };
            if !left.held.all_places().any(is_changed) {
                return true;
            }
            left.is_away = false;
            left.known.retain(|photo| !is_changed(&photo.primary));
            let held = &left.held;
            // Whether it was this photo that has moved, by what it was before. In the same
            // folder, that is what it is now.
            let is_it = |from: &Path, now: &Path, photo: &Photo| match before(from) {
                Some((size, modified)) => held.is_exactly(size, modified),
                None => {
                    from.parent() == now.parent() && held.is_exactly(photo.size, photo.modified)
                }
            };
            // Where it can be now, and its date there if that is another one.
            let (mut places, mut dates) = (Vec::new(), Vec::new());
            // Whether it is in the Trash by this run: it has stayed there, or has just come.
            let mut is_sent = false;
            for path in held.all_places() {
                let composed = composed_path(path);
                // What has come to a place where nothing was can be it, too.
                let way = moves.get(&composed);
                let Some((from, now)) = way.or_else(|| arrived.get(&composed).copied()) else {
                    is_sent |= left.is_in_trash && is_in_trash(path);
                    places.push(path.clone());
                    continue;
                };
                // What was not this photo before cannot be it now, even if it has its date.
                let Some((now, photo)) = now.filter(|(now, photo)| is_it(from, now, photo)) else {
                    continue;
                };
                if places.iter().any(|place| place == now) {
                    continue;
                }
                is_sent |= is_in_trash(now);
                places.push(now.to_path_buf());
                if photo.primary == *now {
                    left.known.push(photo.clone());
                    if !held.is_exactly(photo.size, photo.modified) {
                        dates.push((photo.size, nanoseconds(photo.modified)));
                    }
                }
            }
            let is_found = match (&places[..], &dates[..]) {
                (_, []) => true,
                // With another date, it must be certain that it is this one.
                ([_], [date]) => {
                    (left.held.size, left.held.modified) = *date;
                    true
                }
                _ => false,
            };
            let is_found = is_found && left.held.set_places(places);
            // Another one can have got its place.
            left.held.is_copied = false;
            // Not for a place there that the note only takes for possible: that is looked at.
            left.is_in_trash = is_sent;
            if !is_found {
                lost.push(left.held.clone());
            }
            is_found
        });
        self.is_due = true;
        self.tell_missing();
        lost
    }

    /// A repair is about to take these steps back, or to go on with them. It does not say
    /// which, so each photo can be wherever they lead it. Not where they lead another
    /// one: that can be its twin.
    fn widen(&mut self, steps: &[(PathBuf, PathBuf)]) {
        self.stop_looking();
        for left in &mut self.left {
            let places: Vec<_> = left.held.all_places().cloned().collect();
            let others: Vec<_> = places.iter().flat_map(|path| ways(path, steps)).collect();
            if !others.is_empty() {
                left.held.set_places(places.into_iter().chain(others));
                left.known.clear();
            }
        }
    }

    /// The user leaves unfinished work on the files of these photos as it is.
    fn give_up(&mut self, photos: &[PathBuf]) {
        for Left { held, .. } in &mut self.left {
            let is_one = held.all_places().any(|path| photos.contains(path));
            held.is_given_up |= is_one;
        }
    }

    /// The user has changed this photo, so what is left for it is outdated. Returns what
    /// that was. It can also be for another photo of which nothing else is known than that
    /// it may be this one.
    fn take_outdated(&mut self, photo: &Photo, change: &Change) -> Vec<(PathBuf, Change)> {
        if !self.is_read {
            self.keep_early(|| Early::Given(Box::new(photo.clone()), change.clone()));
            return Vec::new();
        }
        let mut outdated = Vec::new();
        self.left.retain_mut(|Left { held, is_new, .. }| {
            let is_it = held.is_exactly(photo.size, photo.modified)
                && held.all_places().any(|path| *path == photo.primary);
            if is_it {
                let old = held.take_outdated(change);
                // The user has just replaced what was given in this run.
                if !*is_new {
                    outdated.push((held.photo.clone(), old));
                }
            }
            !held.is_empty()
        });
        self.tell_missing();
        outdated
    }

    /// Of those that are found, all that can be for the photo of one of them. Waits for
    /// the others that can be.
    fn take_found(&mut self) -> Vec<Left> {
        let is_waiting = |left: &Left| {
            let mut all = self.left.iter();
            let is_due = |left: &Left| {
                left.answer.is_none() && !left.is_away && !left.is_in_trash && !left.is_new
            };
            all.any(|other| is_due(other) && other.held.can_be(&left.held))
        };
        let mut found = self.left.iter().filter(|left| left.answer.is_some());
        let Some(first) = found.find(|left| !is_waiting(left)) else {
            return Vec::new();
        };
        let first = (first.held.clone(), first.answer.clone());
        let Some(Place::At(photo)) = &first.1 else {
            let is_it = |left: &mut Left| left.held == first.0;
            return self.left.extract_if(.., is_it).take(1).collect();
        };
        let (path, run) = (&photo.primary, first.0.run);
        let is_of = |left: &mut Left| {
            let is_there = matches!(&left.answer, Some(Place::At(p)) if p.primary == *path);
            // Two of one run are for two photos.
            is_there || left.held.run != run && left.held.can_be(&first.0)
        };
        self.left.extract_if(.., is_of).collect()
    }

    fn rename_folder(&mut self, from: &Path, to: &Path) {
        let renamed = |path: &Path| match path.strip_prefix(from) {
            Ok(below) => to.join(below),
            Err(_) => path.to_owned(),
        };
        self.stop_looking();
        for left in &mut self.left {
            let is_below = left.held.all_places().any(|path| path.starts_with(from));
            if !is_below {
                continue;
            }
            left.known.clear();
            left.is_away = false;
            let places: Vec<_> = left.held.all_places().map(|path| renamed(path)).collect();
            left.held.set_places(places);
        }
        self.is_due = true;
        self.tell_missing();
    }

    fn tell_missing(&mut self) {
        let missing = self.left.iter().filter(|left| left.is_away);
        self.missing = missing
            .map(|left| {
                let marks = marks_of(&left.held.change());
                format!("{}: {marks}", left.held.photo.display())
            })
            .collect();
    }

    /// Waits until the file is as it was set last, but not for ever.
    fn close(&mut self, limit: Duration) {
        let _ = self.orders.send(Order::Close);
        let start = Instant::now();
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && start.elapsed() < limit {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The file, for its thread.
struct Note {
    file: PathBuf,
    /// Locked from when there is something in the file until this ends. `None` before
    /// that, and if another instance has it: then nothing is noted.
    lock: Option<File>,
    written: Vec<Held>,
    /// There is one that was put aside.
    has_doubtful: bool,
    /// The user knows that nothing can be noted.
    is_told: bool,
    outbox: Arc<Outbox>,
    patience: Duration,
}

impl Note {
    fn open(file: PathBuf, outbox: Arc<Outbox>) -> Self {
        let mut note = Self {
            file,
            lock: None,
            written: Vec::new(),
            has_doubtful: false,
            is_told: false,
            outbox,
            patience: PATIENCE,
        };
        #[cfg(test)]
        if note.file.with_file_name("no patience").exists() {
            note.patience = Duration::ZERO;
        }
        note.has_doubtful = note.doubtful().exists();
        let start = Instant::now();
        while note.file.exists() || note.has_doubtful {
            match note.take_lock() {
                // The app can be started again before the last one has quite ended.
                Ok(false) if start.elapsed() < PATIENCE => {
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(_) => break,
                Err(error) => {
                    let event = HeldEvent::Locked(note.file.clone(), reason(&error));
                    note.tell(event);
                    break;
                }
            }
        }
        let mut doubtful = Vec::new();
        if note.lock.is_some() {
            note.written = note.read_or_put_aside(&note.file);
            doubtful = note.read_or_put_aside(&note.doubtful());
        }
        let left = note.written.clone();
        note.tell(HeldEvent::Read { left, doubtful });
        note
    }

    fn tell(&self, event: HeldEvent) {
        self.outbox.send(Finished::Held(event));
    }

    /// Where the note goes if the last ratings cannot be added to it.
    fn doubtful(&self) -> PathBuf {
        self.file.with_extension("doubtful.json")
    }

    /// Whether this instance has the lock now. `Err` if nobody can have it.
    fn take_lock(&mut self) -> io::Result<bool> {
        if self.lock.is_none() {
            self.lock = lock(&self.file.with_extension("lock"))?;
        }
        Ok(self.lock.is_some())
    }

    /// Whether the file may be written now. Not if another instance has it, or has
    /// left something in it since this one was started: the next start reads that.
    fn may_write(&mut self) -> io::Result<bool> {
        if self.lock.is_some() {
            return Ok(true);
        }
        if self.take_lock()? && (self.file.exists() || self.doubtful().exists()) {
            self.lock = None;
        }
        Ok(self.lock.is_some())
    }

    fn read_or_put_aside(&self, file: &Path) -> Vec<Held> {
        read(file).unwrap_or_else(|_| {
            let aside = file.with_extension("unreadable.json");
            let _ = fs::rename(file, &aside);
            self.tell(HeldEvent::Unreadable(aside));
            Vec::new()
        })
    }

    /// Nothing can be written now. What the file has must not count as the last
    /// ratings, and it can be renamed also on a full disk.
    fn give_up(&mut self, error: &io::Error, due: &[Held]) {
        if self.written.iter().any(|held| !due.contains(held)) {
            let doubtful = self.doubtful();
            // If not even that can be done, the file stays: it says too much then, which
            // the next start tells, but nothing is lost.
            if fs::rename(&self.file, &doubtful).is_ok() {
                self.has_doubtful = true;
                self.written.clear();
            }
        }
        if !std::mem::replace(&mut self.is_told, true) {
            self.tell(HeldEvent::CannotNote(reason(error)));
        }
    }

    fn work(mut self, orders: &Receiver<Order>) {
        // Until the first order, the file stays as it is.
        let mut waiting: Option<Vec<Waiting>> = None;
        loop {
            let next = waiting.as_ref().and_then(|w| self.write_due(w));
            let order = match next {
                Some(rest) => orders.recv_timeout(rest),
                None => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match order {
                Ok(Order::Set(now)) => waiting = Some(now),
                Ok(Order::Told) => self.forget_doubtful(),
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Order::Close) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Brings the file up to date. Returns the time until more of it is due.
    fn write_due(&mut self, waiting: &[Waiting]) -> Option<Duration> {
        let is_written = |held: &Held| {
            let mut written = self.written.iter();
            written.any(|other| other.photo == held.photo)
        };
        let rest = |since: &Option<Instant>| {
            since.map_or(Duration::ZERO, |since| {
                self.patience.saturating_sub(since.elapsed())
            })
        };
        let is_any_due = waiting.iter().any(|(_, since)| rest(since).is_zero());
        let limit = if is_any_due { TOGETHER } else { Duration::ZERO };
        let is_due = |(held, since): &&Waiting| rest(since) <= limit || is_written(held);
        let (due, later): (Vec<_>, Vec<_>) = waiting.iter().partition(is_due);
        let due: Vec<Held> = due.into_iter().map(|(held, _)| held.clone()).collect();
        let next = later.into_iter().map(|(_, since)| rest(since)).min();
        if due != self.written {
            let written = match self.may_write() {
                // Another app has it.
                Ok(false) => return Some(PATIENCE),
                Ok(true) => write(&self.file, &due),
                Err(error) => Err(error),
            };
            if let Err(error) = written {
                self.give_up(&error, &due);
                return Some(next.unwrap_or(PATIENCE).min(PATIENCE));
            }
            self.written = due;
            self.forget_doubtful();
        }
        if waiting.is_empty() && self.lock.is_some() {
            // All is saved that could not be noted.
            self.forget_doubtful();
        }
        next
    }

    fn forget_doubtful(&mut self) {
        if self.has_doubtful && fs::remove_file(self.doubtful()).is_ok() {
            self.has_doubtful = false;
        }
    }
}

fn read(file: &Path) -> io::Result<Vec<Held>> {
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let content: Content = serde_json::from_slice(&text)?;
    if content.version != VERSION {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(content.ratings)
}

/// For a message.
pub(crate) fn reason(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "the disk is full".to_owned(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "the app may not write there".to_owned()
        }
        _ => error.to_string(),
    }
}

/// Replaces the file as a whole, or removes it if there is nothing to note.
pub(super) fn write(file: &Path, held: &[Held]) -> io::Result<()> {
    let folder = file.parent().unwrap_or(file);
    if held.is_empty() {
        return match fs::remove_file(file) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            Ok(()) => {
                flush_folder(folder);
                Ok(())
            }
        };
    }
    // A stand-in for a full disk.
    #[cfg(test)]
    if folder.join("disk is full").exists() {
        return Err(ErrorKind::StorageFull.into());
    }
    fs::create_dir_all(folder)?;
    let mut new = NamedTempFile::new_in(folder)?;
    let content = Content {
        version: VERSION,
        ratings: held.to_vec(),
    };
    new.write_all(&serde_json::to_vec_pretty(&content)?)?;
    flush(new.as_file())?;
    crate::platform::file::put_in_place(new, file)?;
    flush_folder(folder);
    Ok(())
}

/// Else a power cut can bring the last content of the note back. Not every drive can
/// do it, and the note is good without it.
fn flush_folder(folder: &Path) {
    let _ = crate::platform::file::open_folder(folder).and_then(|folder| flush(&folder));
}

/// `None` if another instance has the lock.
fn lock(path: &Path) -> io::Result<Option<File>> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    Ok(match crate::platform::file::try_lock(&file) {
        Err(fs::TryLockError::WouldBlock) => None,
        // A drive without locks.
        Ok(()) | Err(fs::TryLockError::Error(_)) => Some(file),
    })
}

fn nanoseconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |n| -n),
    }
}

fn time(nanoseconds: i64) -> SystemTime {
    let apart = Duration::from_nanos(nanoseconds.unsigned_abs());
    match nanoseconds >= 0 {
        true => UNIX_EPOCH + apart,
        false => UNIX_EPOCH - apart,
    }
}

impl Library {
    /// Has what waits for file work noted. Costs nothing if that is nothing.
    pub(super) fn note_held(&mut self) {
        self.give_back_held();
        let Some(note) = &self.files.held_note else {
            return;
        };
        if note.is_due {
            self.look_for_some_held(false);
        }
        let Some(note) = &self.files.held_note else {
            return;
        };
        let mut waiting: Vec<Waiting> = Vec::new();
        for left in &note.left {
            let mut held = left.held.clone();
            // Work going on can put it there.
            for path in left.held.all_places() {
                let (places, is_copied) = self.files.places_of(path);
                held.places.extend(places);
                held.is_copied |= is_copied && left.held.places.is_empty();
            }
            waiting.push((held, None));
        }
        let run = note.run;
        for (mut held, since) in self.ratings.waiting() {
            if held.run == 0 {
                held.run = run;
            }
            (held.places, held.is_copied) = self.files.places_of(&held.photo);
            waiting.push((held, since));
        }
        if self.is_closed {
            // There is no later.
            for (_, since) in &mut waiting {
                *since = None;
            }
        }
        // Of two for one photo, the older one stays first.
        waiting.sort_by(|(a, _), (b, _)| a.photo.cmp(&b.photo));
        if let Some(note) = &mut self.files.held_note {
            note.set(waiting);
        }
    }

    /// Looks for the photos that a run before this one has left with ratings. Not
    /// before its file work is put right, and not while files are moved.
    pub(super) fn look_for_held(&mut self) {
        self.look_for_some_held(true);
    }

    fn look_for_some_held(&mut self, all: bool) {
        let is_possible = self.files.is_repair_over() && !self.is_working_on_files();
        let leftover = match self.leftover() {
            Some(_) => self.leftover_photos().to_vec(),
            None => Vec::new(),
        };
        let is_busy = |path: &Path| {
            self.frozen.contains_key(path) || leftover.iter().any(|other| other == path)
        };
        // Taken out, since that looks into the rest of the library.
        let Some(mut note) = self.files.held_note.take_if(|_| !self.is_closed) else {
            return;
        };
        if is_possible {
            note.look(all, is_busy);
        } else {
            note.is_due = !note.left.is_empty();
        }
        self.files.held_note = Some(note);
    }

    /// To be called before photos are moved, or their folders.
    pub(super) fn stop_looking_for_held(&mut self) {
        if let Some(note) = &mut self.files.held_note {
            note.stop_looking();
        }
    }

    /// The app has moved photos. These can be those of ratings that are still to be
    /// given to them.
    pub(super) fn follow_held(&mut self, moved: &[Moved]) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        // Also those whose sidecars were just about to be read.
        let left = moved
            .iter()
            .filter_map(|it| self.ratings.take_left(&it.from));
        note.left.extend(left.map(Left::new));
        // As long as the list has the photos where they were.
        let before = |path: &Path| {
            let index = self.ids.get(path).and_then(|id| self.index.get(id));
            if let Some(photo) = index.and_then(|index| self.photos.get(*index)) {
                return Some((photo.size, photo.modified));
            }
            let path = composed_path(path);
            let known = self.files.before_move.get(&path);
            known
                .or_else(|| self.files.before_repair.get(&path))
                .copied()
        };
        // If undo brings a photo back from the Trash, a sidecar that it has got only there
        // would stay there. At the end of the app, nothing is undone any more.
        for Moved { from, to } in moved {
            let file = before(from);
            if let Some(file) =
                file.filter(|_| to.as_ref().is_some_and(|to| is_in_trash(&to.primary)))
                && !self.is_closed
                && let Some(mut held) = self.ratings.take_waiting(from, file)
            {
                held.run = note.run;
                note.left.push(Left::given(held));
            }
        }
        note.keep_early(|| {
            let files = moved
                .iter()
                .filter_map(|it| Some((&it.from, before(&it.from)?)));
            let files = files.map(|(from, file)| (from.clone(), file));
            Early::Moved(moved.to_vec(), files.collect())
        });
        for held in note.follow(moved, before) {
            self.ratings.refuse(&held.photo, &held.change(), LOST);
        }
    }

    /// The user leaves the unfinished work as it is.
    pub(super) fn give_up_held(&mut self) {
        if let Some(note) = &mut self.files.held_note {
            let photos = self.files.leftover_photos.as_slice();
            note.keep_early(|| Early::GivenUp(photos.to_vec()));
            note.give_up(photos);
        }
        self.note_held();
    }

    /// A repair is about to move the files of these photos.
    pub(super) fn repair_held(&mut self, steps: &[(PathBuf, PathBuf)]) {
        if let Some(note) = &mut self.files.held_note {
            note.keep_early(|| Early::Repairing(steps.to_vec()));
            note.widen(steps);
        }
    }

    /// The user has changed a photo, so what an earlier run has left for it is outdated.
    /// Also if it looks the same as before: that is without what was left.
    pub(super) fn note_given(&mut self, photo: &Photo, change: &Change) {
        let mut outdated = self.ratings.take_outdated(&photo.primary, change);
        if let Some(note) = &mut self.files.held_note {
            outdated.extend(note.take_outdated(photo, change));
        }
        for (path, change) in outdated {
            self.ratings.refuse(&path, &change, GIVEN);
        }
    }

    pub(super) fn follow_held_in(&mut self, from: &Path, to: &Path) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        // Also those whose sidecars were just about to be read.
        let left = self.ratings.take_left_in(from);
        note.left.extend(left.into_iter().map(Left::new));
        note.keep_early(|| Early::Renamed(from.to_owned(), to.to_owned()));
        note.rename_folder(from, to);
    }

    /// Ratings of a run that was cut off, each with its photo, for which a folder or
    /// drive is missing. They are saved once it is there.
    pub fn missing_ratings(&self) -> &[String] {
        let note = self.files.held_note.as_ref();
        note.map_or(&[], |note| &note.missing)
    }

    /// Only for a user who has read them and says so.
    pub fn forget_missing_ratings(&mut self) {
        if let Some(note) = &mut self.files.held_note {
            note.left.retain(|left| !left.is_away);
            note.tell_missing();
        }
        self.note_held();
    }

    pub(super) fn apply_held(&mut self, event: HeldEvent) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        match event {
            HeldEvent::Read { left, doubtful } => {
                note.is_read = true;
                let runs = left.iter().chain(&doubtful).map(|held| held.run);
                note.run = runs.max().unwrap_or(0) + 1;
                // What was given in this run until now is not in the file.
                let mut given_now = std::mem::take(&mut note.left);
                for left in &mut given_now {
                    left.held.run = note.run;
                }
                note.left = left.into_iter().map(Left::new).collect();
                for held in &doubtful {
                    let reason = "This was given before the app was cut off. It may not be the \
                                  last one, since that could not be noted.";
                    self.ratings.refuse(&held.photo, &held.change(), reason);
                }
                if !doubtful.is_empty() {
                    let _ = note.orders.send(Order::Told);
                }
                for event in std::mem::take(&mut note.early) {
                    self.apply_early(event);
                }
                if let Some(note) = &mut self.files.held_note {
                    note.left.extend(given_now);
                }
                self.apply_sidecar_news();
                self.look_for_held();
            }
            HeldEvent::Unreadable(file) => self.errors.push(format!(
                "Ratings may be missing that were given just before the app was cut off: the \
                 note about them cannot be read. It is now “{}”.",
                file.display()
            )),
            HeldEvent::Locked(file, reason) => self.errors.push(format!(
                "Ratings may be missing that were given just before the app was cut off. They \
                 are in the note “{}”, which cannot be opened now: {reason}. The next start \
                 tries again.",
                file.display()
            )),
            HeldEvent::CannotNote(reason) => self.errors.push(format!(
                "Ratings given to photos on their way are saved once they are there. If the app \
                 is cut off before that, they are lost, because they cannot be noted now: \
                 {reason}."
            )),
            HeldEvent::Found(number, place) => {
                let mut all = note.left.iter_mut();
                // Else files were moved since then.
                if let Some(left) = all.find(|left| left.search == Some(number)) {
                    left.search = None;
                    left.answer = Some(place);
                    self.use_found();
                }
            }
        }
        self.note_held();
    }

    /// Does to what the note has what was done before it was read.
    fn apply_early(&mut self, event: Early) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        match event {
            Early::Given(photo, change) => self.note_given(&photo, &change),
            Early::Moved(moved, files) => {
                for held in note.follow(&moved, |path| files.get(path).copied()) {
                    self.ratings.refuse(&held.photo, &held.change(), LOST);
                }
            }
            Early::Renamed(from, to) => note.rename_folder(&from, &to),
            Early::Repairing(steps) => note.widen(&steps),
            Early::GivenUp(photos) => note.give_up(&photos),
        }
    }

    fn use_found(&mut self) {
        loop {
            let note = self.files.held_note.as_mut();
            let found = note.map(HeldNote::take_found).unwrap_or_default();
            if found.is_empty() {
                break;
            }
            self.take_back_held(found);
        }
        self.tell_missing();
        self.apply_sidecar_news();
        self.ratings.load_more();
    }

    /// Takes back what is for one photo.
    fn take_back_held(&mut self, mut found: Vec<Left>) {
        let is_one = found.len() == 1;
        let mut places = Vec::new();
        for left in &mut found {
            places.push(left.answer.take());
        }
        let reason = match places.first() {
            Some(Some(Place::At(photo))) => {
                let path = &photo.primary;
                let is_same = |place: &Option<Place>| matches!(place, Some(Place::At(p)) if p.primary == *path);
                if places.iter().all(is_same) {
                    return self.take_back_at(photo, found);
                }
                UNCLEAR
            }
            _ if !is_one => UNCLEAR,
            // An app may not look there without the user's leave.
            Some(Some(Place::Away)) if found.iter().any(|left| is_in_trash(&left.held.photo)) => {
                crate::words::own("The photo is in the Trash.")
            }
            Some(Some(Place::Away))
                if found
                    .iter()
                    .any(|left| left.held.places.iter().any(|path| is_in_trash(path))) =>
            {
                crate::words::own("The photo can be in the Trash, where the app cannot look.")
            }
            Some(Some(Place::Away)) => {
                found.iter_mut().for_each(|left| left.is_away = true);
                if let Some(note) = &mut self.files.held_note {
                    note.left.extend(found);
                }
                return;
            }
            Some(Some(Place::Gone)) => "The photo was not found when the app was started again.",
            _ => UNCLEAR,
        };
        self.refuse_held(found.into_iter().map(|left| left.held), reason);
    }

    fn refuse_held(&mut self, all: impl IntoIterator<Item = Held>, reason: &str) {
        for held in all {
            self.ratings.refuse(&held.photo, &held.change(), reason);
        }
    }

    fn take_back_at(&mut self, photo: &Photo, found: Vec<Left>) {
        let primary = &photo.primary;
        let listed = self.ids.get(primary);
        let is_listed = listed.is_some_and(|id| self.index.contains_key(id));
        let is_part =
            !is_listed && (self.photos.iter()).any(|photo| photo.paired.contains(primary));
        if is_part {
            return self.refuse_held(found.into_iter().map(|left| left.held), UNCLEAR);
        }
        let is_there = |left: &Left| left.held.is_still_at(primary);
        if self.frozen.contains_key(primary) || !found.iter().all(is_there) {
            // It is on its way, or has just left.
            return found.into_iter().for_each(|left| self.look_again(left));
        }
        let mut runs: Vec<u64> = found.iter().map(|left| left.held.run).collect();
        runs.sort_unstable();
        if runs.windows(2).any(|runs| runs[0] == runs[1]) {
            // They are for two photos, or nobody knows which was first.
            return self.refuse_held(found.into_iter().map(|left| left.held), UNCLEAR);
        }
        let mut all = found.into_iter().map(|left| left.held);
        let Some(mut held) = all.next() else {
            return;
        };
        for other in all {
            held = match held.with(other) {
                Ok(both) => both,
                Err(both) => return self.refuse_held(*both, UNCLEAR),
            };
        }
        let id = self.id_of(primary);
        self.ratings.take_back(id, photo, held);
    }

    /// What was given to a photo on its way to the Trash is to be saved like all else
    /// again: once undo has brought the photo back, or when the app ends and nothing can
    /// be undone any more. Until then it waits in the note, but does not depend on it.
    /// What cannot be is told, and is in `unsaved` then.
    pub(super) fn give_back_held(&mut self) {
        let is_over = self.is_closed && !self.is_ending_files();
        let frozen = &self.frozen;
        let is_ready = |left: &mut Left| {
            left.is_new
                && (is_over || !left.is_in_trash)
                && !left.held.all_places().any(|path| frozen.contains_key(path))
        };
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        if !note.left.iter().any(|left| left.is_new) {
            return;
        }
        let ready: Vec<Left> = note.left.extract_if(.., is_ready).collect();
        for Left { held, known, .. } in ready {
            // Only where the app itself has put the photo, and only if it is still that one.
            let is_it = |photo: &&Photo| {
                photo.primary == held.photo && held.is_exactly(photo.size, photo.modified)
            };
            let is_certain = held.places.is_empty() && held.is_still_at(&held.photo);
            let Some(photo) = known.iter().find(is_it).filter(|_| is_certain) else {
                self.ratings
                    .refuse(&held.photo, &held.change(), crate::words::own(ON_ITS_WAY));
                continue;
            };
            let id = self.id_of(&photo.primary);
            self.ratings.give_back(id, photo, &held);
            self.refresh(id);
        }
        self.apply_sidecar_news();
        self.ratings.load_more();
    }

    /// The app ends. What `give_back_held` could not take is told.
    pub(super) fn tell_held_of_this_run(&mut self) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        let rest: Vec<Left> = note.left.extract_if(.., |left| left.is_new).collect();
        for Left { held, .. } in &rest {
            self.ratings
                .refuse(&held.photo, &held.change(), crate::words::own(ON_ITS_WAY));
        }
        self.apply_sidecar_news();
    }

    pub(super) fn id_of(&mut self, primary: &Path) -> PhotoId {
        let next_id = &mut self.next_id;
        *self.ids.entry(primary.to_owned()).or_insert_with(|| {
            *next_id += 1;
            PhotoId(*next_id - 1)
        })
    }

    fn look_again(&mut self, left: Left) {
        if let Some(note) = &mut self.files.held_note {
            note.left.push(left);
            note.is_due = true;
        }
    }

    fn tell_missing(&mut self) {
        if let Some(note) = &mut self.files.held_note {
            note.tell_missing();
        }
    }

    /// The last ratings are saved, or are in the other note, which the user reads.
    pub(super) fn close_held(&mut self) {
        self.ratings.forget_waiting();
        self.note_held();
        if let Some(note) = &mut self.files.held_note {
            note.close(PATIENCE);
        }
    }
}
