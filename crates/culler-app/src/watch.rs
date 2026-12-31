//! Lists the photos and folders in the open folder and reports changes to it.
//!
//! One thread for each open folder does all of this, so that a drive that no
//! longer answers holds up nothing but itself. It keeps the last listing and
//! reports only differences.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use crossbeam_channel::{RecvTimeoutError, Sender, unbounded};
use culler_core::{Photo, PhotoId, file_name_key, scan};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::day::day_of;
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
    Rescan,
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
    pub fn start(folder: PathBuf, recursive: bool, report: Report) -> Self {
        Self::with_events(folder, recursive, true, report)
    }

    /// Without `events`, changes are found only when asked to `rescan`.
    fn with_events(folder: PathBuf, recursive: bool, events: bool, report: Report) -> Self {
        let (messages, received) = unbounded();
        let mut watcher = FolderWatcher {
            real_folder: folder.clone(),
            folder,
            recursive,
            events: events.then(|| messages.clone()),
            watcher: None,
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
                    Ok(Message::Rescan) => {
                        watcher.news.anything = true;
                        watcher.scan();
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
        let _ = self.messages.send(Message::Rescan);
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
        for photo in photos {
            let photo = Photo {
                id: PhotoId(0),
                ..photo
            };
            let before = old.remove(&photo.primary);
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
        changes.removed = old.into_keys().collect();
        changes
    }

    fn explain(&self, error: &std::io::Error) -> String {
        let name = self.folder.file_name().unwrap_or(self.folder.as_os_str());
        let name = name.to_string_lossy();
        if self.folder.is_dir() {
            format!("The folder “{name}” cannot be read: {error}.")
        } else {
            format!("The folder “{name}” is not available. Its drive may be disconnected.")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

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
        let watch = Watch::with_events(folder.path().to_owned(), false, events, report);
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
        let _watch = Watch::with_events(fixture.folder.path().to_owned(), true, false, report);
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
}
