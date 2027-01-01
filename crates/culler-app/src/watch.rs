//! Lists the photos and folders in the open folder and reports changes to it.
//!
//! One thread for each open folder does all of this, so that a drive that no
//! longer answers holds up nothing but itself. It keeps the last listing and
//! reports only differences.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use crossbeam_channel::{RecvTimeoutError, Sender, unbounded};
use culler_core::{Photo, PhotoId, composed_path, file_name_key, scan};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::day::day_of;
use crate::moved::{Gate, Moved};
use crate::tree::folders_in;

/// How long a folder must be quiet before it is scanned again.
const QUIET: Duration = Duration::from_millis(300);
/// The longest a change waits, as while many files are being copied.
const LONGEST_WAIT: Duration = Duration::from_secs(2);
/// How often to check that the folder is there.
const CHECK: Duration = Duration::from_secs(2);

/// What is different from the last time. The photos have no ids yet.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Changes {
    /// Photos whose path is listed in another form than the app gave it. They come
    /// first: the rest names the paths as listed.
    pub moved: Vec<Moved>,
    /// JPEG and HEIF files that were photos of their own and now belong to a RAW that
    /// has come beside them. These are also `removed`, and the RAW is `added`.
    pub joined: Vec<(PathBuf, PathBuf)>,
    /// RAW files that are gone while a JPEG or HEIF of theirs has stayed, which is a
    /// photo of its own now. Also in `removed` and `added`.
    pub parted: Vec<(PathBuf, PathBuf)>,
    pub added: Vec<Photo>,
    pub changed: Vec<Photo>,
    pub removed: Vec<PathBuf>,
    /// The folders in it, the first time and whenever they have changed.
    pub folders: Option<Vec<PathBuf>>,
    /// Photos whose sidecar may have other content now.
    pub touched: Vec<PathBuf>,
    /// The folder was gone in between.
    pub returned: bool,
}

type Report = Box<dyn Fn(Result<Changes, String>) + Send>;

enum Message {
    Event(notify::Result<Event>),
    /// With what to do after the report.
    Rescan(Box<dyn FnOnce() + Send>),
    Stop,
}

/// Watches a folder until dropped.
pub(crate) struct Watch {
    messages: Sender<Message>,
}

impl Watch {
    /// Scans `folder` and calls `report` with everything in it, then with each
    /// change. An error says that the folder cannot be read, which is reported
    /// once, until it can be read again.
    ///
    /// What the app itself moves in the folder is found in `gate`. Without
    /// `events`, changes are found only when asked to `rescan`.
    pub fn start(
        folder: PathBuf,
        recursive: bool,
        events: bool,
        gate: Arc<Gate>,
        report: Report,
    ) -> Self {
        let (messages, received) = unbounded();
        let mut watcher = FolderWatcher {
            real_folder: folder.clone(),
            folder,
            recursive,
            events: events.then(|| messages.clone()),
            watcher: None,
            gate,
            report,
            is_listed: false,
            known: HashMap::new(),
            folders: Vec::new(),
            problem: None,
            news: News::default(),
        };
        thread::spawn(move || {
            watcher.scan();
            loop {
                let wait = watcher.news.wait().unwrap_or(CHECK);
                match received.recv_timeout(wait) {
                    Ok(Message::Event(event)) => watcher.news.add(event, &watcher.real_folder),
                    Ok(Message::Rescan(done)) => {
                        watcher.news.anything = true;
                        watcher.scan();
                        done();
                    }
                    Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {
                        let was_there = watcher.problem.is_none();
                        let is_due = watcher.news.wait().is_some();
                        if is_due || watcher.folder.is_dir() != was_there {
                            watcher.scan();
                        }
                    }
                }
            }
        });
        Self { messages }
    }

    /// Looks for changes, also those the system does not report.
    pub fn rescan(&self) {
        self.rescan_then(|| {});
    }

    /// The same, and calls `done` after the report, or without one if nothing is
    /// different.
    pub fn rescan_then(&self, done: impl FnOnce() + Send + 'static) {
        let _ = self.messages.send(Message::Rescan(Box::new(done)));
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Stop);
    }
}

/// What the system reported since the last scan.
#[derive(Default)]
struct News {
    /// The times of the first and the last event.
    since: Option<(Instant, Instant)>,
    /// The sidecars among them, in the form in which names are compared.
    sidecars: HashSet<String>,
    /// Any sidecar may have changed.
    anything: bool,
}

impl News {
    /// `folder` is the watched one, in the form in which events name it.
    fn add(&mut self, event: notify::Result<Event>, folder: &Path) {
        match event {
            Ok(event) if event.need_rescan() => self.anything = true,
            Ok(event) => {
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let mut paths = event
                    .paths
                    .iter()
                    .filter(|p| !is_hidden(p, folder))
                    .peekable();
                if paths.peek().is_none() {
                    return;
                }
                self.sidecars.extend(
                    paths
                        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xmp")))
                        .map(|path| file_name_key(path)),
                );
            }
            // Something was missed.
            Err(_) => self.anything = true,
        }
        let now = Instant::now();
        let first = self.since.map_or(now, |(first, _)| first);
        self.since = Some((first, now));
    }

    /// How long until it is time to scan, if there was an event.
    fn wait(&self) -> Option<Duration> {
        let (first, last) = self.since?;
        let due = (last + QUIET).min(first + LONGEST_WAIT);
        Some(due.saturating_duration_since(Instant::now()))
    }

    fn concerns(&self, photo: &Photo) -> bool {
        if self.anything {
            return photo.sidecar.exists;
        }
        if self.sidecars.is_empty() {
            return false;
        }
        let sidecar = |name: Option<&OsStr>| {
            let mut name = name.unwrap_or_default().to_owned();
            name.push(".xmp");
            self.sidecars.contains(&file_name_key(Path::new(&name)))
        };
        sidecar(photo.primary.file_stem())
            || sidecar(photo.primary.file_name())
            || self.sidecars.contains(&file_name_key(&photo.sidecar.path))
    }
}

/// Whether a name below `folder` begins with a dot, as do those of the app's
/// temporary files.
fn is_hidden(path: &Path, folder: &Path) -> bool {
    let is_hidden = |name: &OsStr| name.as_encoded_bytes().starts_with(b".");
    match path.strip_prefix(folder) {
        Ok(below) => below.iter().any(is_hidden),
        Err(_) => path.file_name().is_some_and(is_hidden),
    }
}

struct FolderWatcher {
    folder: PathBuf,
    /// The same without links, as the system names it in events.
    real_folder: PathBuf,
    recursive: bool,
    /// Where events go, unless they are turned off.
    events: Option<Sender<Message>>,
    /// Empty if the system cannot watch this folder.
    watcher: Option<RecommendedWatcher>,
    gate: Arc<Gate>,
    report: Report,
    /// The first listing is reported even if it is empty.
    is_listed: bool,
    /// The last listing, by path.
    known: HashMap<PathBuf, Photo>,
    folders: Vec<PathBuf>,
    /// Why the folder cannot be read, as last reported.
    problem: Option<String>,
    news: News,
}

impl FolderWatcher {
    fn scan(&mut self) {
        // Until the end, also of the report: see `moved`.
        let gate = Arc::clone(&self.gate);
        gate.wait_for_lots_before();
        let mut lots = gate.hold();
        for lot in lots.drain(..) {
            self.follow(lot);
        }
        // Before the scan, so that nothing is missed in between.
        self.watch_if_needed();
        let mut listed = self.list();
        // The folder may have come back just after that.
        if self.watcher.is_none() && listed.is_ok() && self.watch_if_needed() {
            listed = self.list();
        }
        let news = std::mem::take(&mut self.news);
        match listed {
            Ok((photos, folders)) => {
                let mut changes = self.compare(photos, news);
                if folders != self.folders || !self.is_listed {
                    self.folders.clone_from(&folders);
                    changes.folders = Some(folders);
                }
                if changes != Changes::default() || !self.is_listed {
                    self.is_listed = true;
                    (self.report)(Ok(changes));
                }
            }
            Err(error) => {
                // The next one is watched anew: it may be another drive.
                self.watcher = None;
                let problem = self.explain(&error);
                if self.problem.as_ref() != Some(&problem) {
                    self.problem = Some(problem.clone());
                    (self.report)(Err(problem));
                }
            }
        }
    }

    /// Applies what the app has moved to the last listing.
    fn follow(&mut self, lot: Vec<Moved>) {
        // First all out, then all in, since photos may have swapped their names.
        let was_known = |Moved { from, to }| self.known.remove(&from).and(to);
        let still_known: Vec<Photo> = lot.into_iter().filter_map(was_known).collect();
        for photo in still_known {
            // Elsewhere it is not listed, and need not be reported as removed.
            let is_here = match self.recursive {
                true => photo.primary.starts_with(&self.folder),
                false => photo.primary.parent() == Some(&self.folder),
            };
            if is_here {
                let photo = Photo {
                    id: PhotoId(0),
                    ..photo
                };
                self.known.insert(photo.primary.clone(), photo);
            }
        }
    }

    /// The photos, and unless those in subfolders are among them, the folders.
    fn list(&self) -> std::io::Result<(Vec<Photo>, Vec<PathBuf>)> {
        let mut photos = scan(&self.folder, self.recursive)?;
        let folders = match self.recursive {
            true => Vec::new(),
            false => folders_in(&self.folder)?,
        };
        // A drive can go in the middle of a scan, which then finds less.
        std::fs::read_dir(&self.folder)?;
        for photo in &mut photos {
            photo.modified_day = day_of(photo.modified, &Local);
        }
        Ok((photos, folders))
    }

    /// Whether the folder is being watched now.
    fn watch_if_needed(&mut self) -> bool {
        if self.watcher.is_none() {
            self.watcher = self.watch();
            let real = self.folder.canonicalize();
            self.real_folder = real.unwrap_or_else(|_| self.folder.clone());
        }
        self.watcher.is_some()
    }

    fn watch(&self) -> Option<RecommendedWatcher> {
        let events = self.events.clone()?;
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = events.send(Message::Event(event));
        })
        .ok()?;
        let mode = if self.recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        watcher.watch(&self.folder, mode).ok()?;
        Some(watcher)
    }

    fn compare(&mut self, photos: Vec<Photo>, mut news: News) -> Changes {
        let mut changes = Changes {
            returned: self.problem.take().is_some(),
            ..Changes::default()
        };
        news.anything |= changes.returned;
        let mut old = std::mem::take(&mut self.known);
        let other_forms = other_forms(&old, &photos);
        for photo in photos {
            let photo = Photo {
                id: PhotoId(0),
                ..photo
            };
            let mut before = old.remove(&photo.primary);
            let other = other_forms.get(&photo.primary).cloned();
            if before.is_none()
                && let Some(other) = &other
            {
                before = old.remove(other);
                changes.moved.push(Moved {
                    from: other.clone(),
                    to: Some(photo.clone()),
                });
            }
            if before.is_none() {
                // They are left in `old`, so they are reported as removed too.
                let parts = photo.paired.iter().filter(|path| old.contains_key(*path));
                let joined = parts.map(|part| (part.clone(), photo.primary.clone()));
                changes.joined.extend(joined);
            }
            // A sidecar that is gone counts too.
            if before.as_ref().is_some_and(|before| news.concerns(before))
                || (before.is_some() && news.concerns(&photo))
            {
                changes.touched.push(photo.primary.clone());
            }
            match before {
                None => changes.added.push(photo.clone()),
                Some(before) if before != photo => changes.changed.push(photo.clone()),
                Some(_) => {}
            }
            self.known.insert(photo.primary.clone(), photo);
        }
        let added: HashSet<_> = changes.added.iter().map(|photo| &photo.primary).collect();
        for before in old.values() {
            let left = before.paired.iter().find(|part| added.contains(part));
            let parted = left.map(|part| (before.primary.clone(), part.clone()));
            changes.parted.extend(parted);
        }
        changes.removed = old.into_keys().collect();
        changes
    }

    fn explain(&self, error: &std::io::Error) -> String {
        let name = self.folder.file_name().unwrap_or(self.folder.as_os_str());
        let name = name.to_string_lossy();
        if self.folder.is_dir() {
            format!("The folder “{name}” cannot be read: {error}.")
        } else {
            format!("The folder “{name}” is not available.")
        }
    }
}

/// For listed photos that are new, the path under which they are known. Some
/// drives list accents in another form than the one in which a name was given.
fn other_forms(known: &HashMap<PathBuf, Photo>, listed: &[Photo]) -> HashMap<PathBuf, PathBuf> {
    let new = listed.iter().filter(|p| !known.contains_key(&p.primary));
    let new: Vec<_> = new.collect();
    if new.is_empty() {
        return HashMap::new();
    }
    let paths: HashSet<_> = listed.iter().map(|photo| &photo.primary).collect();
    let gone = known.values().filter(|p| !paths.contains(&p.primary));
    let gone: HashMap<_, _> = gone.map(|p| (composed_path(&p.primary), p)).collect();
    let mut forms = HashMap::new();
    for photo in new {
        // Another file with that name is a new photo.
        if let Some(old) = gone.get(&composed_path(&photo.primary))
            && (old.size, old.modified) == (photo.size, photo.modified)
        {
            forms.insert(photo.primary.clone(), old.primary.clone());
        }
    }
    forms
}

#[cfg(test)]
mod tests {
    use std::fs;

    /// Whether the watch on an open folder keeps other programs from giving
    /// the folder, or one above it, another name. Prints what Windows does.
    #[cfg(windows)]
    #[test]
    fn what_a_watched_folder_lets_others_do() {
        for recursive in [false, true] {
            let place = tempfile::tempdir().unwrap();
            let shoot = place.path().join("year").join("shoot");
            fs::create_dir_all(shoot.join("inner")).unwrap();
            fs::write(shoot.join("a.jpg"), "photo").unwrap();
            let mut watcher = notify::recommended_watcher(|_| {}).unwrap();
            let mode = match recursive {
                true => RecursiveMode::Recursive,
                false => RecursiveMode::NonRecursive,
            };
            watcher.watch(&shoot, mode).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            let tried = |from: PathBuf, to: PathBuf| {
                let result = fs::rename(&from, &to).map_err(|error| error.raw_os_error());
                if result.is_ok() {
                    fs::rename(&to, &from).unwrap();
                }
                result
            };
            let file = tried(shoot.join("a.jpg"), shoot.join("b.jpg"));
            let inner = tried(shoot.join("inner"), shoot.join("other"));
            let itself = tried(shoot.clone(), place.path().join("year").join("named"));
            let above = tried(place.path().join("year"), place.path().join("2027"));
            println!(
                "watched, recursive {recursive}: a file in it {file:?}, a folder in it \
                 {inner:?}, the folder {itself:?}, the folder above {above:?}"
            );
            drop(watcher);
            let after = tried(place.path().join("year"), place.path().join("2027"));
            println!("after the watch: the folder above {after:?}");
        }
    }

    use crossbeam_channel::Receiver;
    use tempfile::TempDir;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    struct Fixture {
        folder: TempDir,
        watch: Watch,
        reports: Receiver<Result<Changes, String>>,
    }

    fn watched(files: &[&str], events: bool) -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        for name in files {
            fs::write(folder.path().join(name), "1").unwrap();
        }
        let (sender, reports) = unbounded();
        let report = Box::new(move |found| {
            let _ = sender.send(found);
        });
        let watch = Watch::start(
            folder.path().to_owned(),
            false,
            events,
            Arc::default(),
            report,
        );
        Fixture {
            folder,
            watch,
            reports,
        }
    }

    impl Fixture {
        fn write(&self, name: &str, content: &str) {
            fs::write(self.folder.path().join(name), content).unwrap();
        }

        fn next(&self) -> Result<Changes, String> {
            self.reports.recv_timeout(LIMIT).expect("no report")
        }

        fn changes(&self) -> Changes {
            self.next().unwrap()
        }
    }

    fn names<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Vec<&'a str> {
        paths
            .into_iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap())
            .collect()
    }

    fn photo_names(photos: &[Photo]) -> Vec<&str> {
        names(photos.iter().map(|photo| &photo.primary))
    }

    #[test]
    fn differences_are_reported() {
        let fixture = watched(&["a.jpg", "b.jpg"], false);
        assert_eq!(photo_names(&fixture.changes().added), ["a.jpg", "b.jpg"]);
        fixture.write("a.jpg", "longer");
        fixture.write("c.jpg", "1");
        fs::remove_file(fixture.folder.path().join("b.jpg")).unwrap();
        fixture.watch.rescan();
        let changes = fixture.changes();
        assert_eq!(photo_names(&changes.added), ["c.jpg"]);
        assert_eq!(photo_names(&changes.changed), ["a.jpg"]);
        assert_eq!(names(&changes.removed), ["b.jpg"]);
        assert!(!changes.returned);
    }

    #[test]
    fn who_asks_is_told_when_it_is_done_even_if_nothing_is_different() {
        let fixture = watched(&["a.jpg"], false);
        fixture.changes();
        let (sender, done) = unbounded();
        let ask = || {
            let (sender, reports) = (sender.clone(), fixture.reports.clone());
            fixture.watch.rescan_then(move || {
                let _ = sender.send(reports.len());
            });
            done.recv_timeout(LIMIT).expect("no answer")
        };
        assert_eq!(ask(), 0);
        fixture.write("b.jpg", "1");
        assert_eq!(ask(), 1, "after the report");
        assert_eq!(photo_names(&fixture.changes().added), ["b.jpg"]);
        fs::remove_dir_all(fixture.folder.path()).unwrap();
        assert_eq!(ask(), 1);
        assert!(fixture.next().is_err());
        assert_eq!(ask(), 0, "the same problem is reported once");
    }

    #[test]
    fn photos_come_with_their_local_day() {
        let fixture = watched(&["a.jpg"], false);
        let photo = fixture.changes().added.remove(0);
        assert_eq!(photo.modified_day, day_of(photo.modified, &Local));
        assert!(photo.modified_day > 20_000);
        // Also when the file has changed since.
        let file = fs::File::options().write(true).open(&photo.primary);
        let earlier = photo.modified - 10 * Duration::from_secs(24 * 60 * 60);
        file.unwrap().set_modified(earlier).unwrap();
        fixture.watch.rescan();
        let changed = fixture.changes().changed.remove(0);
        assert_eq!(changed.modified_day, day_of(earlier, &Local));
    }

    #[test]
    fn folders_that_come_and_go_are_reported() {
        let fixture = watched(&["a.jpg"], true);
        assert_eq!(fixture.changes().folders, Some(Vec::new()));
        let path = |name: &str| fixture.folder.path().join(name);
        for name in ["b", "a", ".hidden"] {
            fs::create_dir(path(name)).unwrap();
        }
        let next = || {
            loop {
                if let Some(folders) = fixture.changes().folders {
                    return folders;
                }
            }
        };
        let mut folders = next();
        while folders.len() < 2 {
            folders = next();
        }
        assert_eq!(folders, [path("a"), path("b")]);
        fs::remove_dir(path("a")).unwrap();
        assert_eq!(next(), [path("b")]);
        // With their photos in the list, they are not needed.
        let (sender, reports) = unbounded();
        let report = Box::new(move |found| {
            let _ = sender.send(found);
        });
        let _watch = Watch::start(
            fixture.folder.path().to_owned(),
            true,
            false,
            Arc::default(),
            report,
        );
        let changes: Changes = reports.recv_timeout(LIMIT).unwrap().unwrap();
        assert_eq!(
            (changes.added.len(), changes.folders),
            (1, Some(Vec::new()))
        );
    }

    #[test]
    fn an_empty_folder_is_reported_too() {
        let nothing = Changes {
            folders: Some(Vec::new()),
            ..Changes::default()
        };
        assert_eq!(watched(&[], false).changes(), nothing);
    }

    #[test]
    fn a_rescan_reloads_every_sidecar_there_is() {
        let fixture = watched(&["a.jpg", "a.xmp", "b.jpg"], false);
        fixture.changes();
        fixture.watch.rescan();
        assert_eq!(names(&fixture.changes().touched), ["a.jpg"]);
    }

    #[test]
    fn events_name_the_photos_whose_sidecar_changed() {
        let fixture = watched(&["É.jpg", "b.jpg", "c.jpg", "c.jpg.xmp"], true);
        fixture.changes();
        // In the other form in which accents can be stored.
        fixture.write("E\u{301}.xmp", "1");
        fixture.write("c.jpg.xmp", "2");
        let mut touched = Vec::new();
        while touched.len() < 2 {
            touched.extend(fixture.changes().touched);
        }
        let mut touched = names(&touched);
        touched.sort_unstable();
        touched.dedup();
        assert_eq!(touched, ["c.jpg", "É.jpg"]);
    }

    #[test]
    fn hidden_files_are_no_news() {
        let changed = |path: &str| {
            let mut news = News::default();
            let kind = EventKind::Modify(notify::event::ModifyKind::Any);
            news.add(
                Ok(Event::new(kind).add_path(path.into())),
                Path::new("/p/.x/shoot"),
            );
            news.wait().is_some()
        };
        assert!(!changed("/p/.x/shoot/.a.xmp.x1Y2z3.culler-tmp"));
        assert!(!changed("/p/.x/shoot/._a.CR3"));
        assert!(!changed("/p/.x/shoot/.hidden/a.CR3"));
        assert!(!changed("/p/.x/shoot/day/.hidden/deep/a.xmp"));
        assert!(changed("/p/.x/shoot/a.xmp"));
        assert!(changed("/p/.x/shoot/day/a.CR3"));
        assert!(changed("/elsewhere/.x/a.CR3"));
    }

    #[test]
    fn a_steady_stream_of_events_does_not_put_off_the_scan() {
        let now = Instant::now();
        let news = News {
            since: Some((now - LONGEST_WAIT, now)),
            ..News::default()
        };
        assert_eq!(news.wait(), Some(Duration::ZERO));
    }

    #[test]
    fn a_folder_that_goes_and_returns_is_reported_once_each() {
        let fixture = watched(&["a.jpg", "a.xmp"], true);
        fixture.changes();
        let folder = fixture.folder.path();
        let elsewhere = folder.with_extension("elsewhere");
        fs::rename(folder, &elsewhere).unwrap();
        fixture.next().unwrap_err();
        fixture.watch.rescan();
        fs::rename(&elsewhere, folder).unwrap();
        let changes = fixture.changes();
        assert!(changes.returned);
        assert_eq!(names(&changes.touched), ["a.jpg"]);
        assert!(changes.added.is_empty() && changes.removed.is_empty());
        // The new watcher works.
        fixture.write("b.jpg", "1");
        while !photo_names(&fixture.changes().added).contains(&"b.jpg") {}
    }

    /// Like `watched`, without events, and with the gate for those who move
    /// photos.
    fn gated(files: &[&str]) -> (Fixture, Arc<Gate>) {
        let folder = tempfile::tempdir().unwrap();
        for name in files {
            fs::write(folder.path().join(name), "1").unwrap();
        }
        let (sender, reports) = unbounded();
        let gate = Arc::new(Gate::default());
        let held = Arc::clone(&gate);
        let report = Box::new(move |found| {
            // Else a lot could begin between a listing and its report.
            assert!(held.is_held(), "the scan let go too early");
            let _ = sender.send(found);
        });
        let path = folder.path().to_owned();
        let watch = Watch::start(path, false, false, Arc::clone(&gate), report);
        let fixture = Fixture {
            folder,
            watch,
            reports,
        };
        fixture.changes();
        (fixture, gate)
    }

    impl Fixture {
        fn path(&self, name: &str) -> PathBuf {
            self.folder.path().join(name)
        }

        fn rename(&self, from: &str, to: &str) {
            fs::rename(self.path(from), self.path(to)).unwrap();
        }

        /// The move of a photo that is at `to` by now.
        fn moved(&self, from: &str, to: &str) -> Moved {
            let photos = scan(self.folder.path(), false).unwrap();
            let path = self.path(to);
            let mut to = photos.into_iter().find(|photo| photo.primary == path);
            if let Some(to) = &mut to {
                to.modified_day = day_of(to.modified, &Local);
            }
            Moved {
                from: self.path(from),
                to,
            }
        }

        /// The next report, which has at least one new photo of another app.
        fn rescan(&self) -> Changes {
            self.write("other.jpg", "1");
            self.watch.rescan();
            self.changes()
        }
    }

    #[test]
    fn a_scan_waits_for_the_end_of_a_lot() {
        let (fixture, gate) = gated(&["a.jpg", "a.xmp"]);
        let mut moves = gate.hold();
        fixture.rename("a.xmp", "b.xmp");
        fixture.watch.rescan();
        let early = fixture.reports.recv_timeout(Duration::from_millis(500));
        assert!(early.is_err(), "{early:?}");
        fixture.rename("a.jpg", "b.jpg");
        moves.push(vec![fixture.moved("a.jpg", "b.jpg")]);
        drop(moves);
        let changes = fixture.changes();
        let expected = Changes {
            touched: vec![fixture.path("b.jpg")],
            ..Changes::default()
        };
        assert_eq!(changes, expected);
    }

    #[test]
    fn photos_the_app_has_moved_are_no_news() {
        let (fixture, gate) = gated(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
        fixture.write("b.jpg", "longer");
        fixture.rescan();
        fs::remove_file(fixture.path("other.jpg")).unwrap();
        fixture.watch.rescan();
        fixture.changes();
        // Two swap their names, then one of them gets a third.
        fixture.rename("a.jpg", "aside");
        fixture.rename("b.jpg", "a.jpg");
        fixture.rename("aside", "b.jpg");
        let swap = vec![
            fixture.moved("a.jpg", "b.jpg"),
            fixture.moved("b.jpg", "a.jpg"),
        ];
        fixture.rename("b.jpg", "e.jpg");
        let after = vec![fixture.moved("b.jpg", "e.jpg")];
        // Another leaves the folder.
        let elsewhere = tempfile::tempdir().unwrap();
        fs::rename(fixture.path("d.jpg"), elsewhere.path().join("d.jpg")).unwrap();
        let mut out = fixture.moved("d.jpg", "c.jpg");
        out.to.as_mut().unwrap().primary = elsewhere.path().join("d.jpg");
        gate.hold().extend([swap, after, vec![out]]);
        let changes = fixture.rescan();
        assert_eq!(photo_names(&changes.added), ["other.jpg"]);
        assert_eq!((changes.changed, changes.removed), (vec![], vec![]));
        assert_eq!(changes.moved, []);
    }

    #[test]
    fn a_photo_that_comes_from_elsewhere_is_new() {
        let (fixture, gate) = gated(&["a.jpg"]);
        fixture.write("b.jpg", "1");
        gate.hold().push(vec![fixture.moved("/x/b.jpg", "b.jpg")]);
        fixture.watch.rescan();
        assert_eq!(photo_names(&fixture.changes().added), ["b.jpg"]);
    }

    #[test]
    fn a_name_listed_with_other_accents_is_the_same_photo() {
        let (composed, decomposed) = ("\u{e9}.jpg", "e\u{301}.jpg");
        let (fixture, gate) = gated(&["a.jpg"]);
        fixture.rename("a.jpg", decomposed);
        let mut moved = fixture.moved("a.jpg", decomposed);
        moved.to.as_mut().unwrap().primary = fixture.path(composed);
        gate.hold().push(vec![moved]);
        fixture.watch.rescan();
        let changes = fixture.changes();
        assert_eq!((changes.added, changes.removed), (vec![], vec![]));
        assert_eq!(changes.moved.len(), 1);
        assert_eq!(changes.moved[0].from, fixture.path(composed));
        let to = changes.moved[0].to.as_ref().unwrap();
        assert_eq!(to.primary, fixture.path(decomposed));
        // From now on it is known as listed.
        let changes = fixture.rescan();
        assert_eq!(photo_names(&changes.added), ["other.jpg"]);
        assert_eq!((changes.moved, changes.removed), (vec![], vec![]));
    }

    #[test]
    fn what_another_app_renames_is_removed_and_added() {
        let (fixture, _gate) = gated(&["a.jpg", "b.jpg"]);
        fixture.rename("a.jpg", "A.jpg");
        fixture.rename("b.jpg", "c.jpg");
        fixture.watch.rescan();
        let changes = fixture.changes();
        assert_eq!(photo_names(&changes.added), ["A.jpg", "c.jpg"]);
        assert_eq!(changes.removed.len(), 2);
    }
}
