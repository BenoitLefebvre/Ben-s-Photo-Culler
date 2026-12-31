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
//! - The photo must be at its old place or where the work was to put it, with the
//!   same size and date.
//! - Its sidecar must still say what it said when the photo was rated. If it says
//!   what is noted, that has been saved already; anything else is newer.
//!
//! The search takes time, and the user can work on files meanwhile. So an answer that
//! was found before such work is not used. Where that has put the photos is known, and
//! they are looked for there. While work is going on, nothing is looked for.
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
use crate::files::is_in_trash;
use crate::files::{flush, is_same_time, stamp};
use crate::jobs::{Finished, Outbox};
use crate::moved::Moved;
use crate::unsaved::marks_of;

/// What has not waited for this long is not noted.
const PATIENCE: Duration = Duration::from_secs(2);

/// What is due so soon after another is noted with it, such as many photos rated at once.
const TOGETHER: Duration = Duration::from_millis(200);

const VERSION: u32 = 1;

const UNCLEAR: &str = "When the app was started again, it was not clear which photo this was for.";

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
    /// It is copied to another drive, which can round its date. Then the original can
    /// be there as well, and is the one that was rated.
    pub is_copied: bool,
    pub size: u64,
    /// In billionths of a second since 1970.
    modified: i64,
    /// What its sidecar said before. `None` if that was not known.
    pub before: Option<Marks>,
    marks: Marks,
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
        }
    }

    pub fn change(&self) -> Change {
        self.marks.change()
    }

    /// This, and what was noted later for the same photo.
    pub fn with(self, newer: Self) -> Self {
        let mut change = self.change();
        add(&mut change, &newer.change());
        Self {
            before: self.before,
            marks: Marks::from(&change),
            ..newer
        }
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
    }

    /// Whether the file at `path` has its size and date.
    fn is_at(&self, path: &Path) -> io::Result<Option<u64>> {
        let found = stamp(path)?;
        let is_same = if self.is_copied && path != self.photo {
            is_same_time(Some(time(self.modified)), Some(found.modified))
        } else {
            nanoseconds(found.modified) == self.modified
        };
        Ok((found.size == self.size && is_same).then_some(found.number))
    }

    /// Whether the photo is still at `path`.
    fn is_still_at(&self, path: &Path) -> bool {
        self.is_at(path).is_ok_and(|found| found.is_some())
    }

    /// Every place where it can be.
    fn all_places(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.photo).chain(&self.places)
    }

    /// Changes every place where it can be. Returns whether there is one left.
    fn change_places(&mut self, change: impl Fn(&Path) -> Option<PathBuf>) -> bool {
        let mut now: Vec<PathBuf> = Vec::new();
        for path in self.all_places().filter_map(|path| change(path)) {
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
            [(path, _)] => path,
            [(path, _), ..] if self.is_copied && *path == self.photo => path,
            _ => return Place::Unclear,
        };
        if let Some(photo) = known.iter().find(|photo| photo.primary == *path) {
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
                Some(photo) => Place::At(Box::new(photo.clone())),
                // It belongs to a RAW that was not there before.
                None => Place::Unclear,
            },
        }
    }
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
    /// Its folder or drive was missing at the last search.
    is_away: bool,
    /// This run has put it into the Trash, and undo can bring it back. That leaves a
    /// sidecar there that was not there before, so none is written meanwhile.
    is_in_trash: bool,
}

impl Left {
    fn new(held: Held) -> Self {
        Self {
            held,
            known: Vec::new(),
            search: None,
            is_away: false,
            is_in_trash: false,
        }
    }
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
    /// What was set last.
    last: Vec<Waiting>,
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
            last: Vec::new(),
        }
    }

    fn set(&mut self, waiting: Vec<Waiting>) {
        // Before that, nobody knows what the file has.
        if self.is_read && waiting != self.last {
            self.last.clone_from(&waiting);
            let _ = self.orders.send(Order::Set(waiting));
        }
    }

    /// Finds the photos of a run before this one, but not those that `is_busy` says
    /// can be on their way. With `all`, also those that were away.
    fn look(&mut self, all: bool, is_busy: impl Fn(&Path) -> bool) {
        self.is_due = false;
        // One drive that does not answer must not keep the others waiting.
        let mut searches: HashMap<PathBuf, Vec<(u64, Held, Vec<Photo>)>> = HashMap::new();
        let is_next =
            |left: &&mut Left| left.search.is_none() && !left.is_in_trash && (all || !left.is_away);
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
            if left.search.take().is_some() {
                left.is_away = false;
                self.is_due = true;
            }
        }
    }

    /// Follows the photos that the app has moved, all at once, as they can have swapped
    /// their names. Returns those of which nobody knows where they are.
    fn follow(&mut self, moved: &[Moved]) -> Vec<Held> {
        if self.left.is_empty() || moved.is_empty() {
            return Vec::new();
        }
        self.stop_looking();
        let places: HashMap<PathBuf, _> = moved
            .iter()
            .map(|Moved { from, to }| {
                let to = to.as_ref();
                let now = to.map(|to| (file_in(to, from).unwrap_or(&to.primary), to));
                (composed_path(from), now)
            })
            .collect();
        let mut lost = Vec::new();
        self.left.retain_mut(|left| {
            let held = &mut left.held;
            let ways = held
                .all_places()
                .map(|path| places.get(&composed_path(path)));
            let ways: Vec<_> = ways.flatten().flatten().collect();
            left.is_away &= ways.is_empty();
            for (now, photo) in ways {
                if photo.primary != *now {
                    continue;
                }
                let is_it = photo.size == held.size
                    && is_same_time(Some(time(held.modified)), Some(photo.modified));
                if is_it {
                    // Another drive can have rounded it.
                    held.modified = nanoseconds(photo.modified);
                }
                left.known.push((*photo).clone());
            }
            let is_somewhere = held.change_places(|path| match places.get(&composed_path(path)) {
                Some(now) => now.map(|(now, _)| now.to_owned()),
                None => Some(path.to_owned()),
            });
            left.is_in_trash = held.all_places().any(|path| is_in_trash(path));
            if !is_somewhere {
                lost.push(held.clone());
            }
            is_somewhere
        });
        self.is_due = true;
        self.tell_missing();
        lost
    }

    fn rename_folder(&mut self, from: &Path, to: &Path) {
        self.stop_looking();
        for left in &mut self.left {
            left.known.clear();
            left.is_away &= !left.held.all_places().any(|path| path.starts_with(from));
            left.held.change_places(|path| {
                let below = path.strip_prefix(from);
                Some(below.map_or(path.to_owned(), |below| to.join(below)))
            });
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
        };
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
            let is_aside = fs::rename(&self.file, &doubtful).is_ok();
            self.has_doubtful |= is_aside;
            if is_aside || fs::remove_file(&self.file).is_ok() {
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
                PATIENCE.saturating_sub(since.elapsed())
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
fn reason(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "the disk is full".to_owned(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            "the app may not write there".to_owned()
        }
        _ => error.to_string(),
    }
}

/// Replaces the file as a whole, or removes it if there is nothing to note.
fn write(file: &Path, held: &[Held]) -> io::Result<()> {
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
    new.persist(file)?;
    flush_folder(folder);
    Ok(())
}

/// Else a power cut can bring the last content of the note back. Not every drive can
/// do it, and the note is good without it.
fn flush_folder(folder: &Path) {
    let _ = File::open(folder).and_then(|folder| flush(&folder));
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
    Ok(match file.try_lock() {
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
                held.is_copied |= is_copied;
            }
            waiting.push((held, None));
        }
        for (mut held, since) in self.ratings.waiting() {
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
        for held in note.follow(moved) {
            let reason = "Nobody knows where the photo is.";
            self.ratings.refuse(&held.photo, &held.change(), reason);
        }
    }

    pub(super) fn follow_held_in(&mut self, from: &Path, to: &Path) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        // Also those whose sidecars were just about to be read.
        let left = self.ratings.take_left_in(from);
        note.left.extend(left.into_iter().map(Left::new));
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
                note.left = left.into_iter().map(Left::new).collect();
                for held in &doubtful {
                    let reason = "This was given before the app was cut off. It may not be the \
                                  last one, since that could not be noted.";
                    self.ratings.refuse(&held.photo, &held.change(), reason);
                }
                if !doubtful.is_empty() {
                    let _ = note.orders.send(Order::Told);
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
                let mut all = note.left.iter();
                // Else files were moved since then.
                if let Some(index) = all.position(|left| left.search == Some(number)) {
                    let left = note.left.remove(index);
                    self.take_back_held(left, place);
                    self.apply_sidecar_news();
                    self.ratings.load_more();
                }
            }
        }
        self.note_held();
    }

    fn take_back_held(&mut self, mut left: Left, place: Place) {
        left.search = None;
        let held = &left.held;
        let reason = match place {
            Place::At(photo) => {
                let primary = &photo.primary;
                let is_listed = self
                    .ids
                    .get(primary)
                    .is_some_and(|id| self.index.contains_key(id));
                let is_part =
                    !is_listed && (self.photos.iter()).any(|photo| photo.paired.contains(primary));
                if is_part {
                    UNCLEAR
                } else if self.frozen.contains_key(primary) || !held.is_still_at(primary) {
                    // It is on its way, or has just left.
                    return self.look_again(left);
                } else {
                    let next_id = &mut self.next_id;
                    let id = *self.ids.entry(primary.clone()).or_insert_with(|| {
                        *next_id += 1;
                        PhotoId(*next_id - 1)
                    });
                    self.ratings.take_back(id, &photo, left.held);
                    return self.tell_missing();
                }
            }
            // An app may not look there without the user's leave.
            Place::Away if is_in_trash(&held.photo) => "The photo is in the Trash.",
            Place::Away => {
                left.is_away = true;
                if let Some(note) = &mut self.files.held_note {
                    note.left.push(left);
                }
                return self.tell_missing();
            }
            Place::Gone => "The photo was not found when the app was started again.",
            Place::Unclear => UNCLEAR,
        };
        self.ratings.refuse(&held.photo, &held.change(), reason);
        self.tell_missing();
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
