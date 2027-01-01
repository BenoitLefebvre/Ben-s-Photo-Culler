//! Finds out whether the favorites are still there, again and again.
//!
//! Each has a thread of its own, which waits for one answer before it asks
//! again. So a drive that does not answer is asked once, and holds up nothing.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError, bounded, unbounded};

use crate::platform;
use crate::tree::Wake;

/// How often to ask about a folder that is missing.
const SHORT_INTERVAL: Duration = Duration::from_secs(2);
/// And about one that is there. If its drive leaves, `ask_now` is called.
const LONG_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    There,
    /// The drive is there, and the folder is not.
    Missing,
    NoDrive,
    /// It cannot be looked at. It may be there, for all we know.
    Refused,
}

impl Answer {
    pub fn is_missing(self) -> bool {
        matches!(self, Self::Missing | Self::NoDrive)
    }
}

/// Looks for a folder, the first path. The second is the volume that it is on.
/// It may take long.
type Ask = Arc<dyn Fn(&Path, &Path) -> Answer + Send + Sync>;

struct Watched {
    /// Makes the thread ask at once. Ends it when dropped, once it has its
    /// answer.
    stop: Option<Sender<()>>,
    /// Gone when the thread has ended.
    alive: Weak<()>,
}

impl Watched {
    fn is_running(&self) -> bool {
        self.stop.is_some() || self.alive.strong_count() > 0
    }
}

pub(crate) struct Presence {
    ask: Ask,
    /// For folders that are missing, and for others.
    intervals: [Duration; 2],
    wake: Wake,
    watched: HashMap<PathBuf, Watched>,
    /// What is known. It stays for when a folder is watched again.
    known: HashMap<PathBuf, Answer>,
    news: Receiver<(PathBuf, Answer)>,
    sender: Sender<(PathBuf, Answer)>,
}

impl Presence {
    /// `wake` is called, from any thread, when there is something to `poll`.
    pub fn new(wake: Wake) -> Self {
        Self::with(Arc::new(look), [SHORT_INTERVAL, LONG_INTERVAL], wake)
    }

    fn with(ask: Ask, intervals: [Duration; 2], wake: Wake) -> Self {
        let (sender, news) = unbounded();
        Self {
            ask,
            intervals,
            wake,
            watched: HashMap::new(),
            known: HashMap::new(),
            news,
            sender,
        }
    }

    /// Watches these folders and no others. With each is the volume it is on.
    pub fn watch(&mut self, folders: &[(PathBuf, PathBuf)]) {
        for (path, watched) in &mut self.watched {
            if !folders.iter().any(|(folder, _)| folder == path) {
                watched.stop = None;
            }
        }
        self.watched.retain(|_, watched| watched.is_running());
        for (folder, volume) in folders {
            let is_running = self.watched.get(folder).is_some_and(Watched::is_running);
            // One that still waits for an answer is not joined by another. It
            // wakes the window when it ends.
            if !is_running {
                let watched = self.start(folder.clone(), volume.clone());
                self.watched.insert(folder.clone(), watched);
            }
        }
    }

    fn start(&self, folder: PathBuf, volume: PathBuf) -> Watched {
        let (stop, stopped) = bounded::<()>(1);
        let running = Arc::new(());
        let alive = Arc::downgrade(&running);
        let (ask, intervals) = (Arc::clone(&self.ask), self.intervals);
        let (sender, wake) = (self.sender.clone(), Arc::clone(&self.wake));
        let run = move || {
            let mut last = None;
            loop {
                let answer = ask(&folder, &volume);
                let is_due = !stopped.is_empty();
                stopped.try_iter().for_each(drop);
                // The answer may be about the drive as it was before it left.
                if stopped.try_recv() == Err(TryRecvError::Disconnected) {
                    break;
                }
                if last != Some(answer) {
                    last = Some(answer);
                    let _ = sender.send((folder.clone(), answer));
                    wake();
                }
                let [short, long] = intervals;
                let wait = if answer.is_missing() { short } else { long };
                if !is_due && stopped.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected) {
                    break;
                }
            }
            drop(running);
            wake();
        };
        // If there can be no more threads, the next frame tries again.
        let is_started = thread::Builder::new().spawn(run).is_ok();
        Watched {
            stop: is_started.then_some(stop),
            alive,
        }
    }

    /// Takes in the answers. Returns the folders that are not missing now,
    /// and whether each was before.
    pub fn poll(&mut self) -> Vec<(PathBuf, bool)> {
        let mut found = Vec::new();
        while let Ok((folder, answer)) = self.news.try_recv() {
            let before = self.known.insert(folder.clone(), answer);
            if !answer.is_missing() {
                found.push((folder, before.is_some_and(Answer::is_missing)));
            }
        }
        found
    }

    /// What is known of `folder`, if it is watched now.
    pub fn of(&self, folder: &Path) -> Option<Answer> {
        self.watched.get(folder)?.stop.as_ref()?;
        self.known.get(folder).copied()
    }

    /// Asks about the folders for which `is_due` holds without waiting.
    pub fn ask_now(&self, is_due: impl Fn(&Path) -> bool) {
        let due = self.watched.iter().filter(|(folder, _)| is_due(folder));
        for stop in due.filter_map(|(_, watched)| watched.stop.as_ref()) {
            // If it is full, that has been said already.
            let _ = stop.try_send(());
        }
    }

    /// Forgets what is known of the folders for which `is_other` holds, and asks
    /// anew if they are still to be watched.
    pub fn forget(&mut self, is_other: impl Fn(&Path) -> bool) {
        self.known.retain(|folder, _| !is_other(folder));
        for (folder, watched) in &mut self.watched {
            if is_other(folder) {
                watched.stop = None;
            }
        }
    }
}

fn look(folder: &Path, volume: &Path) -> Answer {
    match fs::metadata(folder) {
        Ok(_) if folder == volume && is_leftover(volume) => Answer::NoDrive,
        Ok(found) if found.is_dir() => Answer::There,
        Ok(_) => Answer::Missing,
        Err(error) if is_missing(error.kind()) || is_not_ready(&error) => {
            // The list of volumes may not say yet that the drive is gone.
            let has_drive = fs::metadata(volume).is_ok() && !is_leftover(volume);
            [Answer::NoDrive, Answer::Missing][usize::from(has_drive)]
        }
        Err(_) => Answer::Refused,
    }
}

/// Whether `volume` is only the empty place of a drive, which can stay behind
/// when the drive was not ejected.
fn is_leftover(volume: &Path) -> bool {
    #[cfg(target_os = "macos")]
    let is_volume = volume.parent() == Some(Path::new(crate::tree::VOLUMES));
    // The other systems take the place away with the drive.
    #[cfg(not(target_os = "macos"))]
    let is_volume = false;
    is_volume && platform::is_plain_folder(volume)
}

/// Windows keeps the letter of a card reader without a card, and says this of
/// it.
fn is_not_ready(error: &std::io::Error) -> bool {
    const NOT_READY: i32 = 21;
    cfg!(windows) && error.raw_os_error() == Some(NOT_READY)
}

fn is_missing(error: ErrorKind) -> bool {
    matches!(error, ErrorKind::NotFound | ErrorKind::NotADirectory)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    const SHORT: Duration = Duration::from_millis(5);

    #[cfg(windows)]
    #[test]
    fn a_reader_without_its_card_is_no_drive_that_refuses() {
        assert!(is_not_ready(&std::io::Error::from_raw_os_error(21)));
        assert!(!is_not_ready(&std::io::Error::from_raw_os_error(5)));
    }

    fn presence(ask: impl Fn(&Path, &Path) -> Answer + Send + Sync + 'static) -> Presence {
        Presence::with(Arc::new(ask), [SHORT; 2], Arc::new(|| {}))
    }

    fn folders(names: &[&str]) -> Vec<(PathBuf, PathBuf)> {
        let folders = names.iter().map(|name| (PathBuf::from(name), "/".into()));
        folders.collect()
    }

    #[track_caller]
    fn until(presence: &mut Presence, mut is_done: impl FnMut(&mut Presence) -> bool) {
        let start = Instant::now();
        while !is_done(presence) {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(SHORT);
        }
    }

    #[test]
    fn a_drive_that_does_not_answer_is_asked_once() {
        let (gate, closed) = unbounded::<()>();
        let asked = Arc::new(Mutex::new(0));
        let count = Arc::clone(&asked);
        let mut presence = presence(move |folder, _| {
            if folder == Path::new("/slow") {
                *count.lock().unwrap() += 1;
                let _ = closed.recv();
            }
            Answer::Missing
        });
        let both = folders(&["/slow", "/fast"]);
        presence.watch(&both);
        until(&mut presence, |presence| {
            presence.poll();
            presence.of(Path::new("/fast")) == Some(Answer::Missing) && *asked.lock().unwrap() == 1
        });
        // Not even if it leaves and returns, or another tab is shown meanwhile.
        for _ in 0..20 {
            presence.forget(|_| true);
            presence.watch(&[]);
            presence.watch(&both);
            thread::sleep(SHORT);
        }
        assert_eq!(*asked.lock().unwrap(), 1);
        presence.poll();
        assert_eq!(presence.of(Path::new("/slow")), None);
        // Once it answers, it is asked anew.
        drop(gate);
        until(&mut presence, |presence| {
            presence.watch(&both);
            presence.poll();
            presence.of(Path::new("/slow")) == Some(Answer::Missing)
        });
        assert!(*asked.lock().unwrap() > 1);
    }

    #[test]
    fn nobody_is_asked_about_folders_that_are_not_watched() {
        let asked = Arc::new(Mutex::new(0));
        let count = Arc::clone(&asked);
        let mut presence = presence(move |_, _| {
            *count.lock().unwrap() += 1;
            Answer::There
        });
        presence.watch(&folders(&["/a"]));
        until(&mut presence, |presence| {
            presence.poll() == [("/a".into(), false)]
        });
        presence.watch(&[]);
        until(&mut presence, |presence| {
            presence.watch(&[]);
            presence.watched.is_empty()
        });
        let before = *asked.lock().unwrap();
        thread::sleep(10 * SHORT);
        assert_eq!(*asked.lock().unwrap(), before);
        assert_eq!(presence.of(Path::new("/a")), None);
        presence.watch(&folders(&["/a"]));
        assert_eq!(
            presence.of(Path::new("/a")),
            Some(Answer::There),
            "it is remembered"
        );
    }

    #[test]
    fn only_a_missing_folder_is_asked_about_often() {
        let asked = Arc::new(Mutex::new([0, 0]));
        let count = Arc::clone(&asked);
        let ask = move |folder: &Path, _: &Path| {
            let is_there = folder == Path::new("/there");
            count.lock().unwrap()[usize::from(is_there)] += 1;
            [Answer::Missing, Answer::There][usize::from(is_there)]
        };
        let long = Duration::from_secs(3600);
        let mut presence = Presence::with(Arc::new(ask), [SHORT, long], Arc::new(|| {}));
        presence.watch(&folders(&["/there", "/missing"]));
        until(&mut presence, |_| asked.lock().unwrap()[0] > 5);
        until(&mut presence, |_| asked.lock().unwrap()[1] == 1);
        // Unless there is a reason to.
        presence.ask_now(|folder| folder == Path::new("/missing"));
        thread::sleep(10 * SHORT);
        assert_eq!(asked.lock().unwrap()[1], 1);
        presence.ask_now(|_| true);
        until(&mut presence, |_| asked.lock().unwrap()[1] == 2);
    }

    #[test]
    fn only_what_is_certain_counts_as_missing() {
        let volume = tempfile::tempdir().unwrap();
        let folder = volume.path().join("a");
        let ask = || look(&folder, volume.path());
        assert_eq!(ask(), Answer::Missing);
        fs::write(&folder, "").unwrap();
        assert_eq!(ask(), Answer::Missing, "a file");
        assert_eq!(look(&folder.join("b"), volume.path()), Answer::Missing);
        fs::remove_file(&folder).unwrap();
        fs::create_dir(&folder).unwrap();
        assert_eq!(ask(), Answer::There);
        // Without its volume, the list of volumes will say why.
        let elsewhere = volume.path().join("no drive");
        assert_eq!(look(&elsewhere.join("a"), &elsewhere), Answer::NoDrive);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_may_not_be_read_is_not_missing() {
        let volume = tempfile::tempdir().unwrap();
        let folder = volume.path().join("a");
        fs::create_dir_all(folder.join("b")).unwrap();
        crate::access::set_access(&folder, 0o000);
        assert_eq!(look(&folder, volume.path()), Answer::There);
        assert_eq!(look(&folder.join("b"), volume.path()), Answer::Refused);
        crate::access::set_access(&folder, 0o755);
    }
}
