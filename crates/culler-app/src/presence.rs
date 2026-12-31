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

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError, unbounded};

use crate::tree::Wake;

const INTERVAL: Duration = Duration::from_secs(2);

/// Whether a folder, the first path, is there. `None` if that is not clear. The
/// second path is the volume that it is on. It may take long.
type Ask = Arc<dyn Fn(&Path, &Path) -> Option<bool> + Send + Sync>;

struct Watched {
    /// Ends the thread when dropped, once it has its answer.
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
    interval: Duration,
    wake: Wake,
    watched: HashMap<PathBuf, Watched>,
    /// What is known. It stays for when a folder is watched again.
    known: HashMap<PathBuf, bool>,
    news: Receiver<(PathBuf, Option<bool>)>,
    sender: Sender<(PathBuf, Option<bool>)>,
}

impl Presence {
    /// `wake` is called, from any thread, when there is something to `poll`.
    pub fn new(wake: Wake) -> Self {
        Self::with(Arc::new(is_there), INTERVAL, wake)
    }

    fn with(ask: Ask, interval: Duration, wake: Wake) -> Self {
        let (sender, news) = unbounded();
        Self {
            ask,
            interval,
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
        let (stop, stopped) = unbounded::<()>();
        let running = Arc::new(());
        let alive = Arc::downgrade(&running);
        let (ask, interval) = (Arc::clone(&self.ask), self.interval);
        let (sender, wake) = (self.sender.clone(), Arc::clone(&self.wake));
        let run = move || {
            let mut last = None;
            loop {
                let answer = ask(&folder, &volume);
                // It may be about the drive as it was before it left.
                if stopped.try_recv() == Err(TryRecvError::Disconnected) {
                    break;
                }
                if last != Some(answer) {
                    last = Some(answer);
                    let _ = sender.send((folder.clone(), answer));
                    wake();
                }
                if stopped.recv_timeout(interval) != Err(RecvTimeoutError::Timeout) {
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

    /// Takes in the answers. Returns the folders now known to be there, and
    /// whether each was missing before.
    pub fn poll(&mut self) -> Vec<(PathBuf, bool)> {
        let mut found = Vec::new();
        while let Ok((folder, answer)) = self.news.try_recv() {
            let before = match answer {
                Some(is_there) => self.known.insert(folder.clone(), is_there),
                None => self.known.remove(&folder),
            };
            if answer == Some(true) && before != Some(true) {
                found.push((folder, before == Some(false)));
            }
        }
        found
    }

    /// Whether `folder` is there, if that is known and it is watched now.
    pub fn of(&self, folder: &Path) -> Option<bool> {
        self.watched.get(folder)?.stop.as_ref()?;
        self.known.get(folder).copied()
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

fn is_there(folder: &Path, volume: &Path) -> Option<bool> {
    match fs::metadata(folder) {
        Ok(found) => Some(found.is_dir()),
        Err(error) if is_missing(error.kind()) => {
            // The list of volumes may not say yet that the drive is gone.
            let is_connected = fs::metadata(volume).is_ok();
            is_connected.then_some(false)
        }
        // It may be there, for all we know.
        Err(_) => None,
    }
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

    fn presence(ask: impl Fn(&Path, &Path) -> Option<bool> + Send + Sync + 'static) -> Presence {
        Presence::with(Arc::new(ask), SHORT, Arc::new(|| {}))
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
            Some(false)
        });
        let both = folders(&["/slow", "/fast"]);
        presence.watch(&both);
        until(&mut presence, |presence| {
            presence.poll();
            presence.of(Path::new("/fast")) == Some(false) && *asked.lock().unwrap() == 1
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
            presence.of(Path::new("/slow")) == Some(false)
        });
        assert!(*asked.lock().unwrap() > 1);
    }

    #[test]
    fn nobody_is_asked_about_folders_that_are_not_watched() {
        let asked = Arc::new(Mutex::new(0));
        let count = Arc::clone(&asked);
        let mut presence = presence(move |_, _| {
            *count.lock().unwrap() += 1;
            Some(true)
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
        assert_eq!(presence.of(Path::new("/a")), Some(true), "it is remembered");
    }

    #[test]
    fn only_what_is_certain_counts_as_missing() {
        let volume = tempfile::tempdir().unwrap();
        let folder = volume.path().join("a");
        let ask = || is_there(&folder, volume.path());
        assert_eq!(ask(), Some(false));
        fs::write(&folder, "").unwrap();
        assert_eq!(ask(), Some(false), "a file");
        assert_eq!(is_there(&folder.join("b"), volume.path()), Some(false));
        fs::remove_file(&folder).unwrap();
        fs::create_dir(&folder).unwrap();
        assert_eq!(ask(), Some(true));
        // Without its volume, the list of volumes will say why.
        let elsewhere = volume.path().join("no drive");
        assert_eq!(is_there(&elsewhere.join("a"), &elsewhere), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_may_not_be_read_is_not_missing() {
        use std::os::unix::fs::PermissionsExt;
        let volume = tempfile::tempdir().unwrap();
        let folder = volume.path().join("a");
        fs::create_dir_all(folder.join("b")).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(is_there(&folder, volume.path()), Some(true));
        assert_eq!(is_there(&folder.join("b"), volume.path()), None);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    }
}
