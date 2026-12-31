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
//! A thread of its own writes the file, also while the window draws nothing. A lock
//! beside it keeps a second instance of the app from taking the ratings of the
//! first one for those of a crash.

use std::collections::HashSet;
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
use super::track::{add, label_in};
use crate::files::{is_same_time, stamp};
use crate::jobs::{Finished, Outbox};
use crate::unsaved::marks_of;

/// What has not waited for this long is not noted.
const PATIENCE: Duration = Duration::from_secs(2);

/// What is due so soon after another is noted with it, such as many photos rated at once.
const TOGETHER: Duration = Duration::from_millis(200);

const VERSION: u32 = 1;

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

    /// Finds the photo. This can take long on a drive that does not answer.
    fn find(&self) -> Place {
        let mut found: Vec<(&PathBuf, u64)> = Vec::new();
        let mut is_away = false;
        for path in std::iter::once(&self.photo).chain(&self.places) {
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
        let folder = path.parent().unwrap_or(path);
        let Ok(photos) = scan(folder, false) else {
            return Place::Away;
        };
        // A drive can list accents in another form.
        let key = composed_path(path);
        let is_it = |photo: &Photo| composed_path(&photo.primary) == key;
        match photos.into_iter().find(is_it) {
            Some(photo) => Place::At(Box::new(photo)),
            // It belongs to a RAW that was not there before.
            None => Place::Unclear,
        }
    }
}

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
    Read(Vec<Held>),
    /// The note could not be read, and was put aside at this path.
    Unreadable(PathBuf),
    /// The answer to `look`.
    Found(Vec<(Held, Place)>),
}

/// With the time from which it waits. `None` if it is to be noted at once.
pub(super) type Waiting = (Held, Option<Instant>);

enum Order {
    /// All that waits now.
    Set(Vec<Waiting>),
    Close,
}

pub(super) struct HeldNote {
    orders: Sender<Order>,
    thread: Option<JoinHandle<()>>,
    outbox: Arc<Outbox>,
    /// Of a run before this one, and not found yet.
    left: Vec<Held>,
    /// The same, while they are looked for.
    looking: Vec<Held>,
    pub(super) is_read: bool,
    /// What was set last.
    last: Vec<Waiting>,
    /// Photos of which the user knows that they are missing.
    told: HashSet<PathBuf>,
}

impl HeldNote {
    /// `file` is always the same one.
    pub fn open(file: PathBuf, outbox: Arc<Outbox>) -> Self {
        let (orders, received) = channel();
        let to = Arc::clone(&outbox);
        let work = move || Note::open(file, &to).work(&received);
        let thread = thread::Builder::new().name("held ratings".to_owned());
        Self {
            orders,
            // Without it, nothing is noted.
            thread: thread.spawn(work).ok(),
            outbox,
            left: Vec::new(),
            looking: Vec::new(),
            is_read: false,
            last: Vec::new(),
            told: HashSet::new(),
        }
    }

    fn set(&mut self, waiting: Vec<Waiting>) {
        // Before that, nobody knows what the file has.
        if self.is_read && waiting != self.last {
            self.last.clone_from(&waiting);
            let _ = self.orders.send(Order::Set(waiting));
        }
    }

    /// Finds the photos of a run before this one, but not those in `busy`.
    fn look(&mut self, busy: &[PathBuf]) {
        let is_free = |held: &mut Held| {
            let mut places = std::iter::once(&held.photo).chain(&held.places);
            !places.any(|place| busy.contains(place))
        };
        let free: Vec<_> = self.left.extract_if(.., is_free).collect();
        if free.is_empty() {
            return;
        }
        self.looking.extend(free.iter().cloned());
        let outbox = Arc::clone(&self.outbox);
        // A drive that does not answer must not keep others from being noted.
        thread::spawn(move || {
            let find = |held: Held| {
                let place = held.find();
                (held, place)
            };
            let found = free.into_iter().map(find).collect();
            outbox.send(Finished::Held(HeldEvent::Found(found)));
        });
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
}

impl Note {
    fn open(file: PathBuf, outbox: &Outbox) -> Self {
        let mut note = Self {
            file,
            lock: None,
            written: Vec::new(),
        };
        let start = Instant::now();
        // The app can be started again before the last one has quite ended.
        while note.file.exists() && !note.take_lock() && start.elapsed() < PATIENCE {
            thread::sleep(Duration::from_millis(20));
        }
        if note.lock.is_some() {
            match note.read() {
                Ok(held) => note.written = held,
                Err(_) => {
                    let aside = note.file.with_extension("unreadable.json");
                    let _ = fs::rename(&note.file, &aside);
                    outbox.send(Finished::Held(HeldEvent::Unreadable(aside)));
                }
            }
        }
        let held = note.written.clone();
        outbox.send(Finished::Held(HeldEvent::Read(held)));
        note
    }

    fn take_lock(&mut self) -> bool {
        if self.lock.is_none() {
            self.lock = lock(&self.file.with_extension("lock")).ok().flatten();
        }
        self.lock.is_some()
    }

    /// Whether the file may be written now. Not if another instance has it, or has
    /// left something in it since this one was started: the next start reads that.
    fn may_write(&mut self) -> bool {
        if self.lock.is_some() {
            return true;
        }
        if !self.take_lock() {
            return false;
        }
        if self.file.exists() {
            self.lock = None;
        }
        self.lock.is_some()
    }

    fn read(&self) -> io::Result<Vec<Held>> {
        let text = match fs::read(&self.file) {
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
            if !self.may_write() {
                return Some(PATIENCE);
            }
            match write(&self.file, &due) {
                Ok(()) => self.written = due,
                // Such as a full drive.
                Err(_) => return Some(next.unwrap_or(PATIENCE).min(PATIENCE)),
            }
        }
        next
    }
}

/// Replaces the file as a whole, or removes it if there is nothing to note.
fn write(file: &Path, held: &[Held]) -> io::Result<()> {
    if held.is_empty() {
        return match fs::remove_file(file) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let folder = file.parent().unwrap_or(file);
    fs::create_dir_all(folder)?;
    let mut new = NamedTempFile::new_in(folder)?;
    let content = Content {
        version: VERSION,
        ratings: held.to_vec(),
    };
    new.write_all(&serde_json::to_vec_pretty(&content)?)?;
    new.as_file().sync_all()?;
    new.persist(file)?;
    Ok(())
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
        let left = note.left.iter().chain(&note.looking);
        let mut waiting: Vec<Waiting> = left.map(|held| (held.clone(), None)).collect();
        for (mut held, since) in self.ratings.waiting() {
            (held.places, held.is_copied) = self.files.places_of(&held.photo);
            waiting.push((held, since));
        }
        // Of two for one photo, the older one stays first.
        waiting.sort_by(|(a, _), (b, _)| a.photo.cmp(&b.photo));
        if let Some(note) = &mut self.files.held_note {
            note.set(waiting);
        }
    }

    /// Looks for the photos that a run before this one has left with ratings. Not
    /// before its file work is put right.
    pub(super) fn look_for_held(&mut self) {
        if !self.files.is_repair_over() || self.is_closed {
            return;
        }
        let busy = match self.leftover() {
            Some(_) => self.leftover_photos().to_vec(),
            None => Vec::new(),
        };
        if let Some(note) = &mut self.files.held_note {
            note.look(&busy);
        }
    }

    pub(super) fn apply_held(&mut self, event: HeldEvent) {
        let Some(note) = &mut self.files.held_note else {
            return;
        };
        match event {
            HeldEvent::Read(left) => {
                note.is_read = true;
                note.left = left;
                self.look_for_held();
            }
            HeldEvent::Unreadable(file) => self.errors.push(format!(
                "Ratings may be missing that were given just before the app was cut off: the \
                 note about them cannot be read. It is now “{}”.",
                file.display()
            )),
            HeldEvent::Found(found) => {
                note.looking
                    .retain(|held| !found.iter().any(|(other, _)| other == held));
                for (held, place) in found {
                    self.take_back_held(held, place);
                }
                self.apply_sidecar_news();
                self.ratings.load_more();
            }
        }
        self.note_held();
    }

    fn take_back_held(&mut self, held: Held, place: Place) {
        let reason = match place {
            Place::At(photo) => {
                let next_id = &mut self.next_id;
                let id = *self.ids.entry(photo.primary.clone()).or_insert_with(|| {
                    *next_id += 1;
                    PhotoId(*next_id - 1)
                });
                return self.ratings.take_back(id, &photo, held);
            }
            Place::Away => {
                let Some(note) = &mut self.files.held_note else {
                    return;
                };
                if note.told.insert(held.photo.clone()) {
                    self.errors.push(format!(
                        "{}: {} is not saved yet, since the drive or folder is missing. It was \
                         given before the app was cut off. The app keeps it, and saves it once \
                         the photo is there.",
                        held.photo.display(),
                        marks_of(&held.change()),
                    ));
                }
                return note.left.push(held);
            }
            Place::Gone => "The photo was not found when the app was started again.",
            Place::Unclear => {
                "When the app was started again, it was not clear which photo this was for."
            }
        };
        self.ratings.refuse(&held.photo, &held.change(), reason);
    }

    /// The last ratings are saved, or are for the other note, which the user reads.
    pub(super) fn close_held(&mut self) {
        self.ratings.forget_waiting();
        self.note_held();
        if let Some(note) = &mut self.files.held_note {
            note.close(PATIENCE);
        }
    }
}
