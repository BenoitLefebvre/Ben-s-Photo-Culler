//! With stand-ins for the Trash and for a disk on which things go wrong. The
//! rest is in `tests/library_files.rs`.

use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use culler_core::files::OnClash;
use culler_xmp::{Change, Rating, parse};
use tempfile::TempDir;

use super::*;
use crate::files::{How, Moment, Tools};
use crate::jobs::Finished;
use crate::library::LibraryConfig;
use crate::watch::Changes;

// It locks folders by the permissions of unix.
#[cfg(unix)]
mod burst;
mod edges;
mod held;

const LIMIT: Duration = Duration::from_secs(120);

/// A folder of photos, open in a library, and another folder beside it.
struct Desk {
    folder: TempDir,
    library: Library,
    /// Opened at the end.
    stops: Vec<Stop>,
}

type Hook = dyn Fn(Moment, &Path) -> io::Result<()> + Send + Sync;

/// What the Trash of the tests is called: the app knows a Trash by its name,
/// which is another one on Windows.
const TRASH: &str = if cfg!(windows) {
    "$Recycle.Bin"
} else {
    ".Trash"
};

/// A path as the app writes it into a note: as the system spells it, and as
/// JSON has it.
fn noted(name: &str) -> String {
    let name = name.replace(".Trash", TRASH);
    let name = name.replace('/', std::path::MAIN_SEPARATOR_STR);
    let text = serde_json::to_string(&name).unwrap();
    text.trim_matches('"').to_owned()
}

/// A Trash beside the folders.
fn trash(path: &Path) -> Result<PathBuf, String> {
    let trash = path.parent().unwrap().parent().unwrap().join(TRASH);
    fs::create_dir_all(&trash).unwrap();
    let mut to = trash.join(path.file_name().unwrap());
    while to.exists() {
        to.as_mut_os_string().push(" 2");
    }
    fs::rename(path, &to).map_err(|_| "It was refused.".to_owned())?;
    Ok(to)
}

fn tools(hook: Box<Hook>) -> Tools {
    Tools {
        trash: Box::new(|file| trash(file).map_err(Into::into)),
        hook,
    }
}

/// Where the thread waits, like a call to a drive that does not answer.
#[derive(Clone, Default)]
struct Stop(Arc<(AtomicBool, AtomicBool)>);

impl Stop {
    /// For the hook.
    fn wait(&self) {
        self.0.0.store(true, Ordering::SeqCst);
        while !self.0.1.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn is_reached(&self) -> bool {
        self.0.0.load(Ordering::SeqCst)
    }

    fn open(&self) {
        self.0.1.store(true, Ordering::SeqCst);
    }
}

/// Also when a test fails.
impl Drop for Desk {
    fn drop(&mut self) {
        self.stops.iter().for_each(Stop::open);
    }
}

impl Desk {
    fn new(names: &[&str]) -> Self {
        Self::with(names, Box::new(|_, _| Ok(())))
    }

    fn with(names: &[&str], hook: Box<Hook>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for sub in ["in", "out"] {
            fs::create_dir(folder.path().join(sub)).unwrap();
        }
        for name in names {
            let path = folder.path().join("in").join(name);
            fs::write(&path, format!("photo {name}")).unwrap();
            crate::access::date_now(path);
        }
        let config = LibraryConfig::new("/does/not/exist".into());
        let mut library = Library::new(config, Arc::new(|| {}));
        library.work_with(folder.path().join("journal"), tools(hook));
        library.open(folder.path().join("in"), false);
        let mut desk = Self {
            folder,
            library,
            stops: Vec::new(),
        };
        // A JPEG here is always one of a pair.
        let photos = names.iter().filter(|name| !name.ends_with(".jpg"));
        desk.listed(photos.count());
        desk
    }

    /// A path in the folder of the test, which names it as unix does and
    /// calls the Trash `.Trash`. Spelled as the system does it, since the app
    /// shows paths so.
    fn path(&self, name: &str) -> PathBuf {
        let parts = name.split('/').filter(|part| !part.is_empty());
        parts.fold(self.folder.path().to_owned(), |path, part| {
            path.join(if part == ".Trash" { TRASH } else { part })
        })
    }

    #[track_caller]
    fn until<T>(&mut self, mut find: impl FnMut(&mut Library) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            self.library.poll();
            if let Some(found) = find(&mut self.library) {
                return found;
            }
            assert!(
                start.elapsed() < LIMIT,
                "waited too long: {:?}, {:?}, {:?}",
                self.library.errors(),
                self.library.notice(),
                self.library.file_progress()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[track_caller]
    fn listed(&mut self, count: usize) -> Vec<PhotoId> {
        self.until(|library| {
            let photos = library.photos();
            let is_answered = library.states.values().all(|state| state.is_answered);
            (photos.len() == count && is_answered)
                .then(|| photos.iter().map(|photo| photo.id).collect())
        })
    }

    /// Until all are known to be rejected.
    #[track_caller]
    fn rejected(&mut self, count: usize) -> Vec<PhotoId> {
        self.until(|library| {
            let photos = library.photos().iter();
            let rejected = photos.filter(|photo| photo.xmp.rating == Some(Rating::Rejected));
            let ids: Vec<PhotoId> = rejected.map(|photo| photo.id).collect();
            (ids.len() == count).then_some(ids)
        })
    }

    #[track_caller]
    fn start(&mut self, ids: &[PhotoId], order: Order, across: bool) {
        self.library
            .prepare_files(ids, order, OnClash::Skip)
            .unwrap();
        let prepared = self.until(Library::take_prepared);
        assert_eq!(prepared.problem, None);
        let mut plan = prepared.plan;
        if across {
            plan.work = Work::CopyThenRemove;
        }
        self.library.run_files(plan);
    }

    #[track_caller]
    fn run(&mut self, ids: &[PhotoId], order: Order) -> Outcome {
        self.start(ids, order, false);
        self.until(Library::take_outcome)
    }

    #[track_caller]
    fn undo(&mut self) {
        self.library.undo();
        self.idle();
    }

    #[track_caller]
    fn redo(&mut self) {
        self.library.redo();
        self.idle();
    }

    #[track_caller]
    fn idle(&mut self) {
        self.until(|library| (!library.is_working_on_files()).then_some(()));
    }

    fn to_out(&self, how: How) -> Order {
        Order::Transfer {
            to: self.path("out"),
            how,
        }
    }

    /// A move to a folder that counts as one on another drive.
    fn to_other_drive(&self) -> Order {
        let to = self.path("other drive");
        fs::create_dir_all(&to).unwrap();
        let how = How::Move;
        Order::Transfer { to, how }
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let entries = fs::read_dir(self.path(folder)).into_iter().flatten();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    }
}

fn rate(stars: u8) -> Change {
    Change {
        rating: Some(Rating::Stars(stars)),
        label: None,
    }
}

fn rating_in(path: &Path) -> Option<Rating> {
    parse(&fs::read(path).ok()?).ok()?.rating
}

#[test]
fn a_photo_comes_back_from_the_trash_with_its_id_and_its_history() {
    let mut desk = Desk::new(&["a.cr3", "b.cr3"]);
    let ids = desk.listed(2);
    desk.library.mark(&ids[..1], rate(2));
    desk.library.mark(&ids[..1], rate(3));
    assert_eq!(desk.run(&ids[..1], Order::Trash).failed, []);
    assert_eq!(desk.listed(1), ids[1..]);
    assert_eq!(desk.names(".Trash"), ["a.cr3", "a.xmp"]);
    desk.undo();
    assert_eq!(desk.listed(2), ids);
    assert_eq!(desk.names("in"), ["a.cr3", "a.xmp", "b.cr3"]);
    desk.redo();
    assert_eq!(desk.listed(1), ids[1..]);
    desk.undo();
    assert_eq!(desk.listed(2), ids);
    assert_eq!(desk.library.undo(), ids[..1]);
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    assert_eq!(rating_in(&desk.path("in/a.xmp")), Some(Rating::Stars(2)));
    assert!(
        desk.library.errors().is_empty(),
        "{:?}",
        desk.library.errors()
    );
}

#[test]
fn undoing_a_copy_puts_the_copies_in_the_trash() {
    let mut desk = Desk::new(&["a.cr3"]);
    let ids = desk.listed(1);
    desk.run(&ids, desk.to_out(How::Copy));
    assert_eq!(desk.names("out"), ["a.cr3"]);
    let out = desk.path("out");
    desk.library.open(out, false);
    desk.listed(1);
    // A copy that has got a rating of its own is not taken away.
    fs::write(desk.path("out/a.xmp"), "of another app").unwrap();
    desk.undo();
    assert_eq!(desk.names("out"), ["a.cr3", "a.xmp"]);
    assert_eq!(desk.library.errors().len(), 1);

    let mut desk = Desk::new(&["a.cr3"]);
    let ids = desk.listed(1);
    desk.run(&ids, desk.to_out(How::Copy));
    let out = desk.path("out");
    desk.library.open(out, false);
    let there = desk.listed(1);
    desk.undo();
    assert_eq!(desk.names("out"), Vec::<String>::new());
    assert_eq!(desk.names(".Trash"), ["a.cr3"]);
    assert_eq!(desk.names("in"), ["a.cr3"]);
    desk.listed(0);
    desk.redo();
    assert_eq!(desk.listed(1), there);
    assert_eq!(desk.names("out"), ["a.cr3"]);
}

/// Copied to another drive, but the original could not be removed.
#[test]
fn a_move_that_ended_as_a_copy_is_undone_as_one() {
    let hook = |moment, path: &Path| {
        if moment == Moment::BeforeRemove && path.ends_with("in/b.cr3") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], Box::new(hook));
    let ids = desk.listed(2);
    let order = desk.to_out(How::Copy);
    desk.library
        .prepare_files(&ids, order, OnClash::Skip)
        .unwrap();
    // As if `out` were on another drive: the thread finds out itself only with a
    // real one, so what it reports is made up here.
    let prepared = desk.until(Library::take_prepared);
    desk.library.run_files(prepared.plan);
    let mut outcome = desk.until(|library| {
        // In place of `finish_files`.
        library.take_outcome()
    });
    assert_eq!(outcome.done.len(), 2);
    let copied = outcome.done.pop().unwrap();
    fs::remove_file(desk.path("in/a.cr3")).unwrap();
    let number = desk.library.files.new_number();
    let photos = desk.library.photos().iter().map(|p| (p.id, p.clone()));
    let label = Label::of(Work::CopyThenRemove, outcome.done[0].unit.steps.iter());
    let job = Job::new(
        number,
        Purpose::Do,
        Work::CopyThenRemove,
        photos.collect(),
        &label,
    );
    desk.library.undo = Default::default();
    desk.library.undo.push_files(number);
    desk.library.files.job = Some(job);
    outcome.work = Work::CopyThenRemove;
    outcome.failed = vec![Skipped {
        photo: desk.path("in/b.cr3"),
        reason: "it was copied, but the original is still there".to_owned(),
    }];
    outcome.copied = vec![copied];
    desk.library.finish_files(outcome);
    let hint = desk.library.next_undo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { text, .. }) if text.starts_with("Copying 1 photo")),
        "{hint:?}"
    );
    desk.undo();
    assert_eq!(desk.names("out"), ["a.cr3"]);
    assert_eq!(desk.names("in"), ["b.cr3"]);
    let hint = desk.library.next_undo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { text, .. }) if text.starts_with("Moving 1 photo")),
        "{hint:?}"
    );
}

/// Photos that swap their names go together or not at all.
#[test]
fn a_swap_that_fails_leaves_both_photos_and_their_ratings() {
    let is_on = Arc::new(AtomicBool::new(false));
    let is_failing = Arc::clone(&is_on);
    let hook = move |moment, path: &Path| {
        let is_it = moment == Moment::BeforeName && path.ends_with("in/b.cr3");
        if is_it && is_failing.swap(false, Ordering::Relaxed) {
            return Err(io::Error::other("failed"));
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], Box::new(hook));
    let ids = desk.listed(2);
    is_on.store(true, Ordering::Relaxed);
    let names = [(ids[0], "b".to_owned()), (ids[1], "a".to_owned())];
    desk.start(&ids, Order::Rename(names.to_vec()), false);
    desk.library.mark(&ids, rate(4));
    let outcome = desk.until(Library::take_outcome);
    assert_eq!(outcome.failed.len(), 2);
    assert_eq!(desk.listed(2), ids);
    // Not held for good.
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    for name in ["a", "b"] {
        assert_eq!(
            fs::read_to_string(desk.path(&format!("in/{name}.cr3"))).unwrap(),
            format!("photo {name}.cr3")
        );
        let sidecar = desk.path(&format!("in/{name}.xmp"));
        assert_eq!(rating_in(&sidecar), Some(Rating::Stars(4)));
    }
    assert!(desk.library.errors()[0].starts_with("2 photos were not renamed"));
    assert_eq!(desk.library.next_undo(), Some(UndoHint::Marks));
}

#[test]
fn after_a_panic_the_files_are_put_right_and_all_goes_on() {
    let is_on = Arc::new(AtomicBool::new(false));
    let is_failing = Arc::clone(&is_on);
    let hook = move |moment, path: &Path| {
        let is_it = moment == Moment::BeforeName && path.ends_with("out/b.cr3");
        assert!(
            !(is_it && is_failing.swap(false, Ordering::Relaxed)),
            "on purpose"
        );
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], Box::new(hook));
    let ids = desk.listed(3);
    desk.library.mark(&ids, rate(1));
    is_on.store(true, Ordering::Relaxed);
    let outcome = desk.run(&ids, desk.to_out(How::Move));
    assert!(outcome.needs_repair);
    assert_eq!(outcome.done.len(), 1);
    // One is there and two are here, each with its sidecar.
    desk.listed(2);
    desk.until(|library| {
        let is_over = matches!(library.files.repair, Repair::Over);
        (is_over && library.notice().is_some()).then_some(())
    });
    assert_eq!(desk.library.leftover(), None);
    assert_eq!(desk.names("in"), ["b.cr3", "b.xmp", "c.cr3", "c.xmp"]);
    assert_eq!(desk.names("out"), ["a.cr3", "a.xmp"]);
    let errors = desk.library.errors();
    assert!(
        errors.iter().any(|error| error.contains("internal error")),
        "{errors:?}"
    );
    let left = desk.listed(2);
    desk.library.mark(&left, rate(5));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    for name in ["in/b.xmp", "in/c.xmp"] {
        assert_eq!(rating_in(&desk.path(name)), Some(Rating::Stars(5)));
    }
    assert_eq!(desk.run(&left, desk.to_out(How::Move)).failed, []);
    desk.undo();
    // The rating, then the first move.
    desk.undo();
    desk.undo();
    assert_eq!(desk.names("in").len(), 6);
}

/// Not while files are moved, but before.
#[test]
fn after_a_panic_outside_of_all_photos_nothing_is_held() {
    let is_on = Arc::new(AtomicBool::new(false));
    let is_failing = Arc::clone(&is_on);
    let hook = move |moment, _: &Path| {
        let is_it = moment == Moment::Noting && is_failing.swap(false, Ordering::Relaxed);
        assert!(!is_it, "on purpose");
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3"], Box::new(hook));
    let ids = desk.listed(1);
    is_on.store(true, Ordering::Relaxed);
    desk.start(&ids, desk.to_out(How::Move), false);
    desk.library.mark(&ids, rate(3));
    let outcome = desk.until(Library::take_outcome);
    assert_eq!((outcome.done.len(), outcome.failed.len()), (0, 1));
    assert!(desk.library.errors()[0].contains("internal error"));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    let sidecar = desk.path("in/a.xmp");
    assert_eq!(rating_in(&sidecar), Some(Rating::Stars(3)));
    assert_eq!(desk.run(&ids, desk.to_out(How::Move)).failed, []);
    assert_eq!(desk.names("out"), ["a.cr3", "a.xmp"]);
}

/// The drive of `out` goes away in the middle of a photo.
#[test]
fn a_drive_that_goes_away_is_told_and_put_right_when_it_is_back() {
    let is_on = Arc::new(AtomicBool::new(false));
    let is_failing = Arc::clone(&is_on);
    let hook = move |moment, path: &Path| {
        let is_it = moment == Moment::BeforeName && path.ends_with("out/a.cr3");
        if is_it && is_failing.swap(false, Ordering::Relaxed) {
            let out = path.parent().unwrap();
            fs::rename(out, out.with_file_name("unplugged")).unwrap();
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], Box::new(hook));
    let all = desk.listed(3);
    let ids = all[..2].to_vec();
    desk.library.mark(&ids, rate(2));
    desk.library.mark(&all[2..], rate(1));
    desk.library.mark(&all[2..], rate(2));
    is_on.store(true, Ordering::Relaxed);
    let outcome = desk.run(&ids, desk.to_out(How::Move));
    assert_eq!(outcome.done.len(), 0);
    let lines = desk.until(|library| library.leftover().map(<[String]>::to_vec));
    let text = lines.join(" ");
    let out = desk.path("out").display().to_string();
    assert!(text.contains(&out) && text.contains("a.cr3"), "{text}");
    assert!(desk.library.errors().contains(&lines[0]));
    let order = desk.to_out(How::Move);
    assert!(
        desk.library
            .prepare_files(&ids, order, OnClash::Skip)
            .is_err()
    );
    // Undo of a rating is not held up.
    assert_eq!(desk.library.undo(), all[2..]);

    fs::rename(desk.path("unplugged"), desk.path("out")).unwrap();
    desk.until(|library| library.leftover().is_none().then_some(()));
    assert_eq!(desk.names("out"), Vec::<String>::new());
    assert_eq!(
        desk.names("in")
            .iter()
            .filter(|n| n.ends_with(".cr3"))
            .count(),
        3
    );
    let errors = desk.library.errors();
    assert!(
        errors.iter().all(|error| !lines.contains(error)),
        "{errors:?}"
    );
    let ids = desk.listed(3);
    assert_eq!(desk.run(&ids, desk.to_out(How::Move)).failed, []);
    for (name, stars) in [("a", 2), ("b", 2), ("c", 1)] {
        let sidecar = desk.path(&format!("out/{name}.xmp"));
        assert_eq!(rating_in(&sidecar), Some(Rating::Stars(stars)));
    }
}

#[test]
fn a_long_ring_cannot_be_stopped_and_says_so() {
    const COUNT: usize = 100;
    let names: Vec<String> = (0..COUNT).map(|n| format!("p{n:02}.cr3")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut desk = Desk::new(&names);
    let ids = desk.listed(COUNT);
    let new = ids.iter().enumerate();
    let new = new.map(|(n, id)| (*id, format!("p{:02}", (n + 1) % COUNT)));
    desk.start(&ids, Order::Rename(new.collect()), false);
    let progress = |library: &Library| library.file_progress().unwrap();
    assert!(progress(&desk.library).can_stop);
    let library = &mut desk.library;
    library.apply_file_event(FileEvent::Together { done: 50, all: 100 });
    assert!(!progress(library).can_stop);
    assert_eq!(progress(library).photos, (COUNT / 2, COUNT));
    desk.library.stop_files();
    desk.idle();
    assert_eq!(desk.names("in").len(), COUNT);
}

/// exFAT lists accents in another form than the app has given them. The scan
/// finds that out a moment after a rename, when the next work may have begun.
#[test]
fn a_photo_whose_name_is_read_in_another_form_during_the_work_is_followed() {
    let mut desk = Desk::new(&["\u{e9}.cr3"]);
    let ids = desk.listed(1);
    desk.library.mark(&ids, rate(1));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    let main = desk.path("in/\u{e9}.cr3");
    // The work waits for this one.
    let first = desk.library.freeze(std::slice::from_ref(&main));
    desk.library.mark(&ids, rate(4));
    desk.start(&ids, desk.to_out(How::Move), false);
    desk.until(|library| library.files.job.as_ref()?.waiting.as_ref().map(|_| ()));
    let mut listed = desk.library.photos()[0].clone();
    listed.primary = desk.path("in/e\u{301}.cr3");
    listed.sidecar.path = desk.path("in/e\u{301}.xmp");
    let moved = Moved {
        from: main,
        to: Some(listed),
    };
    desk.library.apply(Finished::Folder {
        opened: desk.library.opened,
        found: Ok(Changes {
            moved: vec![moved],
            ..Changes::default()
        }),
    });
    drop(first);
    let outcome = desk.until(Library::take_outcome);
    assert_eq!(outcome.failed, []);
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    assert_eq!(desk.names("in"), Vec::<String>::new());
    let sidecar = desk.path("out/\u{e9}.xmp");
    assert_eq!(rating_in(&sidecar), Some(Rating::Stars(4)));
    desk.undo();
    assert_eq!(desk.listed(1), ids);
}

/// The RAW and the PSD have one name. Adobe's programs read only the short name
/// of the sidecar, so it has to come back with that.
#[test]
fn a_sidecar_written_since_goes_back_to_its_photo_under_the_same_name() {
    let mut desk = Desk::new(&["a.cr3", "a.psd"]);
    let sidecar = |stars: u8| {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
             xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
             xmlns:xmp="http://ns.adobe.com/xap/1.0/"
             xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
             xmp:Rating="{stars}" photoshop:SidecarForExtension="CR3"/></rdf:RDF></x:xmpmeta>"#
        )
    };
    fs::write(desk.path("in/a.xmp"), sidecar(2)).unwrap();
    desk.library.refocused();
    let raw = desk.until(|library| {
        let mut photos = library.photos().iter();
        let photo = photos.find(|photo| photo.primary.ends_with("a.cr3"))?;
        (photo.sidecar.exists && photo.xmp.rating == Some(Rating::Stars(2))).then_some(photo.id)
    });
    assert_eq!(desk.run(&[raw], desk.to_out(How::Move)).failed, []);
    assert_eq!(desk.names("out"), ["a.cr3", "a.xmp"]);
    fs::write(desk.path("out/a.xmp"), sidecar(4)).unwrap();
    desk.undo();
    assert!(
        desk.library.errors().is_empty(),
        "{:?}",
        desk.library.errors()
    );
    assert_eq!(desk.names("in"), ["a.cr3", "a.psd", "a.xmp"]);
    assert_eq!(rating_in(&desk.path("in/a.xmp")), Some(Rating::Stars(4)));
}

#[test]
fn a_sidecar_that_cannot_be_read_goes_back_with_its_photo() {
    let mut desk = Desk::new(&["a.cr3", "b.cr3"]);
    let ids = desk.listed(2);
    desk.library.mark(&ids, rate(1));
    let names = [(ids[0], "n".to_owned()), (ids[1], "m".to_owned())];
    assert_eq!(desk.run(&ids, Order::Rename(names.to_vec())).failed, []);
    fs::write(desk.path("in/n.xmp"), "nonsense").unwrap();
    desk.undo();
    // Not read, so left out of what undo knows; it goes along all the same.
    assert_eq!(desk.names("in"), ["a.cr3", "a.xmp", "b.cr3", "b.xmp"]);
    assert_eq!(
        fs::read_to_string(desk.path("in/a.xmp")).unwrap(),
        "nonsense"
    );
}

/// Prints how long the window's thread is busy with 6,000 photos.
#[test]
#[ignore = "only measures"]
fn renames_of_6000_photos_take() {
    const COUNT: usize = 6_000;
    let names: Vec<String> = (0..COUNT).map(|n| format!("p{n:04}.cr3")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut desk = Desk::new(&names);
    let ids = desk.listed(COUNT);
    desk.library.mark(&ids, rate(1));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    let new: Vec<_> = ids
        .iter()
        .map(|id| (*id, format!("new-{}", id.0)))
        .collect();
    let mut longest = Duration::ZERO;
    let timed = |what: &str, work: &mut dyn FnMut()| {
        let start = Instant::now();
        work();
        println!("  on the window's thread, {what}: {:?}", start.elapsed());
    };
    let library = &mut desk.library;
    let start = Instant::now();
    timed("prepare", &mut || {
        let order = Order::Rename(new.clone());
        library.prepare_files(&ids, order, OnClash::Skip).unwrap();
    });
    let mut prepared = None;
    let mut polls = |library: &mut Library, is_over: &mut dyn FnMut(&mut Library) -> bool| {
        loop {
            let start = Instant::now();
            library.poll();
            longest = longest.max(start.elapsed());
            if is_over(library) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    polls(library, &mut |library| {
        prepared = library.take_prepared();
        prepared.is_some()
    });
    println!("planned: {:?}", start.elapsed());
    let mut plan = prepared.map(|prepared| prepared.plan);
    let start = Instant::now();
    timed("run", &mut || library.run_files(plan.take().unwrap()));
    let mut is_first = true;
    polls(library, &mut |library| {
        let is_over = !library.is_working_on_files();
        let has_begun = is_over || library.file_progress().is_some_and(|p| p.photos.0 > 0);
        if has_begun && std::mem::take(&mut is_first) {
            println!("first photos: {:?}", start.elapsed());
        }
        is_over
    });
    println!("renamed: {:?}", start.elapsed());
    let start = Instant::now();
    timed("undo", &mut || drop(library.undo()));
    polls(library, &mut |library| !library.is_working_on_files());
    println!("undone: {:?}", start.elapsed());
    println!("longest poll: {longest:?}");
    assert!(library.errors().is_empty());
}

/// The last photo is not part of the work.
#[test]
fn the_app_can_end_while_a_drive_does_not_answer() {
    let stop = Stop::default();
    let at = stop.clone();
    let hook = move |moment, _: &Path| {
        if moment == Moment::Copied {
            at.wait();
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], Box::new(hook));
    desk.stops.push(stop.clone());
    let ids = desk.listed(3);
    desk.start(&ids[..2], desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids, rate(4));
    let limits = (Duration::from_millis(500), Duration::from_millis(500));
    desk.library.shutdown_limits = limits;
    let start = Instant::now();
    assert!(!desk.library.shutdown());
    assert!(start.elapsed() < Duration::from_secs(20));
    assert_eq!(rating_in(&desk.path("in/c.xmp")), Some(Rating::Stars(4)));
    // These are for the note, as nobody knows where the photos will be.
    let unsaved = desk.library.unsaved();
    let unsaved: Vec<_> = unsaved.into_iter().map(|u| (u.photo, u.change)).collect();
    let held = ["in/a.cr3", "in/b.cr3"].map(|name| (desk.path(name), rate(4)));
    assert_eq!(unsaved, held);
    assert!(desk.path("journal").exists());
    assert_eq!(desk.names("in"), ["a.cr3", "b.cr3", "c.cr3", "c.xmp"]);
}

#[test]
fn the_app_can_end_while_the_look_for_earlier_work_gets_no_answer() {
    let mut desk = Desk::new(&["a.cr3"]);
    let ids = desk.listed(1);
    let stop = Stop::default();
    let at = stop.clone();
    let hook = move |moment, _: &Path| {
        if moment == Moment::Look {
            at.wait();
        }
        Ok(())
    };
    let journal = desk.path("journal");
    desk.library.work_with(journal, tools(Box::new(hook)));
    desk.stops.push(stop.clone());
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids, rate(4));
    let limits = (Duration::from_millis(500), Duration::from_millis(500));
    desk.library.shutdown_limits = limits;
    assert!(desk.library.shutdown(), "all ratings are saved");
    assert_eq!(rating_in(&desk.path("in/a.xmp")), Some(Rating::Stars(4)));
}

/// The rest would take far longer than there is time.
#[test]
fn ending_the_app_ends_the_work_before_the_ratings_are_saved() {
    let names: Vec<String> = (0..100).map(|n| format!("{n:03}.cr3")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let hook = |moment, _: &Path| {
        if moment == Moment::Copied {
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    };
    let mut desk = Desk::with(&names, Box::new(hook));
    let ids = desk.listed(100);
    desk.start(&ids, desk.to_out(How::Copy), false);
    desk.until(|library| (library.file_progress()?.photos.0 > 0).then_some(()));
    desk.library.mark(&ids[99..], rate(4));
    let limits = (Duration::from_secs(5), Duration::from_secs(5));
    desk.library.shutdown_limits = limits;
    assert!(desk.library.shutdown());
    assert!(!desk.library.is_working_on_files());
    assert_eq!(rating_in(&desk.path("in/099.xmp")), Some(Rating::Stars(4)));
}

/// Another file takes the place of the first one before the second fails.
#[test]
fn what_could_not_be_repaired_is_told_at_each_start_until_it_is_dismissed() {
    let first = std::sync::Mutex::new(None);
    let hook = move |moment, path: &Path| {
        if moment != Moment::BeforeName {
            return Ok(());
        }
        let mut first = first.lock().unwrap();
        let old = |to: &PathBuf| {
            let input = to.parent().unwrap().with_file_name("in");
            input.join(to.file_name().unwrap())
        };
        if let Some(first) = &*first {
            fs::write(old(first), "another").unwrap();
            return Err(io::Error::other("failed"));
        }
        *first = Some(path.to_owned());
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "a.jpg", "b.cr3"], Box::new(hook));
    let ids = desk.listed(2);
    desk.start(&ids[..1], desk.to_out(How::Move), false);
    assert!(desk.until(Library::take_outcome).needs_repair);
    let lines = desk.until(|library| library.leftover().map(<[String]>::to_vec));
    assert!(lines[0].replace('\\', "/").contains("out/a."), "{lines:?}");
    let before = (desk.names("in"), desk.names("out"));

    // The app starts, and ends before anybody has read it.
    let journal = desk.path("journal");
    let plain = || tools(Box::new(|_, _| Ok(())));
    desk.library.work_with(journal.clone(), plain());
    desk.library.shutdown();
    assert!(journal.exists());

    let mut desk = {
        let mut library = Library::new(
            LibraryConfig::new("/does/not/exist".into()),
            Arc::new(|| {}),
        );
        library.work_with(journal.clone(), plain());
        library.open(desk.path("in"), false);
        Desk {
            folder: std::mem::replace(&mut desk.folder, tempfile::tempdir().unwrap()),
            library,
            stops: Vec::new(),
        }
    };
    let told = desk.until(|library| library.leftover().map(<[String]>::to_vec));
    assert!(told[0].replace('\\', "/").contains("out/a."), "{told:?}");
    assert!(desk.library.errors().contains(&told[0]));
    desk.library.forget_leftover();
    desk.until(|library| library.leftover().is_none().then_some(()));
    assert!(!journal.exists());
    assert_eq!(desk.library.errors(), Vec::<String>::new());
    assert_eq!((desk.names("in"), desk.names("out")), before);
    let id = desk.until(|library| {
        let mut photos = library.photos().iter();
        Some(photos.find(|photo| photo.primary.ends_with("b.cr3"))?.id)
    });
    assert_eq!(desk.run(&[id], Order::Trash).failed, []);
}

/// Else it would make a sidecar at a place that the photo is about to leave.
#[test]
fn a_rating_waits_for_the_repair() {
    let (moving, first, second) = (Stop::default(), Stop::default(), Stop::default());
    let stops = [moving.clone(), first.clone(), second.clone()];
    // How often a file was about to be moved after the second one had failed.
    let tries = AtomicUsize::new(0);
    let hook = move |moment, _: &Path| {
        let failed = || Err(io::Error::other("failed"));
        match moment {
            Moment::BeforeName if !moving.is_reached() => moving.wait(),
            Moment::BeforeName if tries.load(Ordering::SeqCst) == 0 => {
                tries.store(1, Ordering::SeqCst);
                return failed();
            }
            Moment::Step if tries.load(Ordering::SeqCst) > 0 => {
                match tries.fetch_add(1, Ordering::SeqCst) {
                    // Putting it back at once.
                    1 => return failed(),
                    // The repair.
                    2 => {
                        first.wait();
                        return failed();
                    }
                    3 => second.wait(),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "a.jpg"], Box::new(hook));
    desk.stops.extend(stops.clone());
    let [moving, first, second] = stops;
    let ids = desk.listed(1);
    let sidecar = desk.path("in/a.xmp");
    desk.start(&ids, desk.to_out(How::Move), false);
    desk.until(|_| moving.is_reached().then_some(()));
    desk.library.mark(&ids, rate(3));
    moving.open();
    // Time enough to save it.
    let look = |desk: &mut Desk, stop: &Stop| {
        desk.until(|_| stop.is_reached().then_some(()));
        let start = Instant::now();
        desk.until(|_| (start.elapsed() > Duration::from_millis(300)).then_some(()));
        assert_eq!(desk.library.pending_saves(), 1);
        assert!(!sidecar.exists());
        stop.open();
    };
    look(&mut desk, &first);
    // It has failed, and the photo is still in two places. What was held is
    // saved, which this test undoes.
    desk.until(|library| library.leftover().map(|_| ()));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    fs::remove_file(desk.path("in/a.xmp")).unwrap();
    desk.library.repair_files();
    desk.until(|_| second.is_reached().then_some(()));
    let ids = desk.listed(1);
    desk.library.mark(&ids, rate(5));
    look(&mut desk, &second);
    desk.until(|library| library.leftover().is_none().then_some(()));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    assert_eq!(desk.names("in"), ["a.cr3", "a.jpg", "a.xmp"]);
    assert_eq!(desk.names("out"), Vec::<String>::new());
    assert_eq!(rating_in(&desk.path("in/a.xmp")), Some(Rating::Stars(5)));
}

/// The photo had moved already when its last file failed. The rating waits until
/// the repair has taken it back.
#[test]
fn a_held_rating_follows_a_photo_that_the_repair_takes_back() {
    let (moving, repairing) = (Stop::default(), Stop::default());
    let stops = [moving.clone(), repairing.clone()];
    let tries = AtomicUsize::new(0);
    let hook = move |moment, path: &Path| {
        let failed = || Err(io::Error::other("failed"));
        match moment {
            Moment::BeforeName if path.ends_with("out/a.cr3") => moving.wait(),
            Moment::BeforeName if path.ends_with("out/a.cr3.dop") => {
                tries.store(1, Ordering::SeqCst);
                return failed();
            }
            Moment::Step if tries.load(Ordering::SeqCst) > 0 => {
                match tries.fetch_add(1, Ordering::SeqCst) {
                    // Putting it back at once.
                    1 => return failed(),
                    2 => repairing.wait(),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3"], Box::new(hook));
    desk.stops.extend(stops.clone());
    let [moving, repairing] = stops;
    fs::write(desk.path("in/a.cr3.dop"), "dop").unwrap();
    let ids = desk.listed(1);
    desk.start(&ids, desk.to_out(How::Move), false);
    desk.until(|_| moving.is_reached().then_some(()));
    desk.library.mark(&ids, rate(3));
    moving.open();
    desk.until(|_| repairing.is_reached().then_some(()));
    let start = Instant::now();
    desk.until(|_| (start.elapsed() > Duration::from_millis(300)).then_some(()));
    assert_eq!(desk.names("out"), ["a.cr3"], "nothing is saved there");
    assert_eq!(desk.library.pending_saves(), 1);
    repairing.open();
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    assert_eq!(desk.names("in"), ["a.cr3", "a.cr3.dop", "a.xmp"]);
    assert_eq!(desk.names("out"), Vec::<String>::new());
    assert_eq!(rating_in(&desk.path("in/a.xmp")), Some(Rating::Stars(3)));
    assert_eq!(desk.library.unsaved(), []);
    assert_eq!(desk.library.leftover(), None);
}

/// All places that were told, as names in the folder of the test.
fn told(desk: &mut Desk) -> Vec<Vec<(String, String)>> {
    let folder = desk.folder.path().to_owned();
    // As unix writes it, which is how the tests name files.
    let name = |path: PathBuf| {
        let name = path.strip_prefix(&folder).unwrap().display().to_string();
        name.replace('\\', "/")
    };
    let lots = desk.library.take_places().into_iter();
    lots.map(|lot| {
        let mut lot: Vec<_> = (lot.into_iter())
            .map(|(from, to)| (name(from), to.map(name).unwrap_or_default()))
            .collect();
        lot.sort();
        lot
    })
    .filter(|lot| !lot.is_empty())
    .collect()
}

/// What waits for these photos goes on right after that, so it has to be told
/// before. They had exchanged their names in part. A rating given meanwhile goes
/// along, also to the photo at the name in between.
#[test]
fn all_follows_the_photos_that_a_repair_by_hand_moves() {
    let is_failing = Arc::new(AtomicBool::new(false));
    let repairing = Stop::default();
    let (fails, stop) = (Arc::clone(&is_failing), repairing.clone());
    let is_by_hand = Arc::new(AtomicBool::new(false));
    let by_hand = Arc::clone(&is_by_hand);
    let names = AtomicUsize::new(0);
    let hook = move |moment, _: &Path| {
        // The last of the three moves.
        if moment == Moment::BeforeName && names.fetch_add(1, Ordering::SeqCst) == 2 {
            fails.store(true, Ordering::SeqCst);
        }
        if fails.load(Ordering::SeqCst) && matches!(moment, Moment::BeforeName | Moment::Step) {
            return Err(io::Error::other("failed"));
        }
        if by_hand.load(Ordering::SeqCst) && moment == Moment::Step {
            stop.wait();
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], Box::new(hook));
    desk.stops.push(repairing.clone());
    let ids = desk.listed(2);
    let order = Order::Rename(ids.iter().copied().zip(["b".into(), "a".into()]).collect());
    desk.start(&ids, order, false);
    desk.until(|library| library.leftover().map(|_| ()));
    assert_ne!(desk.names("in"), ["a.cr3", "b.cr3"], "one is in between");
    told(&mut desk);

    is_failing.store(false, Ordering::SeqCst);
    is_by_hand.store(true, Ordering::SeqCst);
    desk.library.repair_files();
    desk.until(|_| repairing.is_reached().then_some(()));
    let photo = desk.path("in/a.cr3");
    assert!(desk.library.is_to_move(&photo));
    assert_eq!(told(&mut desk), [[]; 0]);
    let ids = desk.listed(2);
    let mut expected = Vec::new();
    for (id, stars) in ids.iter().zip([3, 4]) {
        let photo = desk.library.photos().iter().find(|photo| photo.id == *id);
        let content = fs::read_to_string(&photo.unwrap().primary).unwrap();
        desk.library.mark(&[*id], rate(stars));
        expected.push((content, *id, stars));
    }
    repairing.open();
    desk.until(|library| (!library.is_to_move(&photo)).then_some(()));
    let lots = told(&mut desk);
    assert_eq!(lots.len(), 1, "{lots:?}");
    // The one that was at the place of the other is told to be at its own.
    let is_there = |from: &str, to: &str| lots[0].contains(&(from.into(), to.into()));
    assert!(is_there("in/a.cr3", "in/b.cr3") || is_there("in/b.cr3", "in/a.cr3"));
    for name in ["a.cr3", "b.cr3"] {
        let content = fs::read_to_string(desk.path("in").join(name)).unwrap();
        assert_eq!(content, format!("photo {name}"));
    }
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    assert_eq!(desk.library.unsaved(), []);
    desk.library.watch.as_ref().unwrap().rescan();
    for (content, id, stars) in expected {
        let name = content.strip_prefix("photo ").unwrap();
        let sidecar = desk.path("in").join(name).with_extension("xmp");
        assert_eq!(rating_in(&sidecar), Some(Rating::Stars(stars)), "{name}");
        desk.until(|library| {
            let photo = library.photos().iter().find(|photo| photo.id == id)?;
            (photo.primary.ends_with(name) && photo.xmp.rating == Some(Rating::Stars(stars)))
                .then_some(())
        });
    }
}

/// The app is closed during the repair, and the ratings are still held.
#[test]
fn a_rating_given_during_a_repair_follows_the_photo_also_when_the_app_ends() {
    let repairing = Stop::default();
    let (stop, names) = (repairing.clone(), AtomicUsize::new(0));
    let by_hand = Arc::new(AtomicBool::new(false));
    let is_by_hand = Arc::clone(&by_hand);
    let hook = move |moment, _: &Path| {
        if !matches!(moment, Moment::BeforeName | Moment::Step) {
            return Ok(());
        }
        if is_by_hand.load(Ordering::SeqCst) {
            stop.wait();
            return Ok(());
        }
        let is_begun = moment == Moment::BeforeName && names.fetch_add(1, Ordering::SeqCst) < 2;
        match is_begun || names.load(Ordering::SeqCst) < 3 {
            true => Ok(()),
            false => Err(io::Error::other("failed")),
        }
    };
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], Box::new(hook));
    desk.stops.push(repairing.clone());
    let ids = desk.listed(2);
    let order = Order::Rename(ids.iter().copied().zip(["b".into(), "a".into()]).collect());
    desk.start(&ids, order, false);
    desk.until(|library| library.leftover().map(|_| ()));
    by_hand.store(true, Ordering::SeqCst);
    desk.library.repair_files();
    desk.until(|_| repairing.is_reached().then_some(()));
    let mut expected = Vec::new();
    for (id, stars) in desk.listed(2).into_iter().zip([3, 4]) {
        let photo = desk.library.photos().iter().find(|photo| photo.id == id);
        expected.push((fs::read_to_string(&photo.unwrap().primary).unwrap(), stars));
        desk.library.mark(&[id], rate(stars));
    }
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            repairing.open();
        });
        assert!(desk.library.shutdown());
    });
    for (content, stars) in expected {
        let name = content.strip_prefix("photo ").unwrap();
        let sidecar = desk.path("in").join(name).with_extension("xmp");
        assert_eq!(rating_in(&sidecar), Some(Rating::Stars(stars)), "{name}");
    }
}

#[test]
fn a_folder_is_shown_without_a_thread_for_files_and_after_a_panic_in_it() {
    let mut desk = Desk::new(&["a.cr3"]);
    desk.library.files = FileWork::new(
        Some(FileWorker::without_thread()),
        None,
        &desk.library.tools.outbox,
    );
    desk.library.open(desk.path("in"), false);
    let ids = desk.listed(1);
    let order = desk.to_out(How::Move);
    let refused = desk.library.prepare_files(&ids, order, OnClash::Skip);
    assert!(refused.is_err());

    let hook = |moment, _: &Path| {
        assert_ne!(moment, Moment::Look, "on purpose");
        Ok(())
    };
    let journal = desk.path("journal");
    desk.library.work_with(journal, tools(Box::new(hook)));
    desk.library.open(desk.path("in"), false);
    desk.listed(1);
}

/// The sidecar is made after the photo was listed, and the folder is not scanned
/// between the two.
#[test]
fn a_photo_from_the_trash_has_all_its_files_and_its_rating_at_once() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    let ids = desk.listed(1);
    desk.library.mark(&ids, rate(3));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    let before = desk.library.photos()[0].clone();
    assert_eq!(desk.run(&ids, Order::Trash).failed, []);
    let past = desk.library.files.past.values().next().unwrap();
    let photo = &past.photos[&ids[0]];
    let there = |name: &str| desk.path(".Trash").join(name);
    assert_eq!(photo.primary, there("a.cr3"));
    assert_eq!(photo.paired, [there("a.jpg")]);
    assert_eq!(photo.sidecar.path, there("a.xmp"));
    assert!(photo.sidecar.exists);
    desk.undo();
    desk.listed(1);
    let photo = desk.library.photos()[0].clone();
    assert_eq!((photo.id, &photo.primary), (ids[0], &before.primary));
    assert_eq!(photo.paired, before.paired);
    assert!(photo.sidecar.exists);
    desk.until(|library| (library.photos()[0].xmp.rating == Some(Rating::Stars(3))).then_some(()));
}

/// As above, without what the library is told of each move.
#[test]
fn the_steps_alone_say_where_all_files_of_a_photo_are() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    fs::write(desk.path("in/a.xmp"), "").unwrap();
    let ids = desk.listed(1);
    let outcome = desk.run(&ids, Order::Trash);
    let photo = Photo {
        primary: desk.path("in/a.cr3"),
        paired: vec![desk.path("in/a.jpg")],
        sidecar: culler_core::SidecarPath {
            path: desk.path("in/a.xmp"),
            exists: false,
        },
        ..desk.library.files.past.values().next().unwrap().photos[&ids[0]].clone()
    };
    let label = Label::of(Work::Trash, std::iter::empty());
    let photos = HashMap::from([(ids[0], photo)]);
    let job = Job::new(1, Purpose::Do, Work::Trash, photos, &label);
    let past = Past::new(Work::Trash, outcome.done, &job, label);
    let photo = &past.photos[&ids[0]];
    let there = |name: &str| desk.path(".Trash").join(name);
    assert_eq!(photo.primary, there("a.cr3"));
    assert_eq!(photo.paired, [there("a.jpg")]);
    assert_eq!(photo.sidecar.path, there("a.xmp"));
    assert!(photo.sidecar.exists);
}

#[test]
fn large_numbers_are_written_as_everywhere() {
    assert_eq!(photos(1_500), "1,500 photos");
    assert_eq!(photos(1), "1 photo");
}

#[test]
fn a_folder_and_photos_can_be_asked_about_at_once() {
    let mut desk = Desk::new(&["a.nef"]);
    let ids = desk.listed(1);
    let rename = Order::Rename(vec![(ids[0], "b".into())]);
    let new = Order::NewFolder {
        parent: desk.path("in"),
    };
    desk.library
        .prepare_files(&ids, rename, OnClash::Skip)
        .unwrap();
    desk.library.prepare_folder(new).unwrap();
    let folder = desk.until(Library::take_prepared_folder);
    let photos = desk.until(Library::take_prepared);
    desk.library.run_files(folder.plan);
    desk.until(|library| library.take_outcome());
    let made = desk.path("in/New folder");
    let changes = desk.library.take_folder_changes();
    assert_eq!(changes, [FolderChange::Made(made.clone())]);
    // The photos asked about are still known.
    desk.library.run_files(photos.plan);
    let outcome = desk.until(|library| library.take_outcome());
    assert_eq!(outcome.done.len(), 1, "{:?}", outcome.failed);
    assert!(desk.path("in/b.nef").exists() && made.is_dir());
    assert_eq!(desk.library.photos()[0].id, ids[0]);
}

#[test]
fn a_name_that_was_taken_meanwhile_leaves_the_folder_as_it_is() {
    let hook = |moment, to: &Path| match moment {
        Moment::BeforeName => fs::create_dir(to),
        _ => Ok(()),
    };
    let mut desk = Desk::with(&[], Box::new(hook));
    let folder = desk.path("in/New folder");
    let new = Order::NewFolder {
        parent: desk.path("in"),
    };
    let named = Order::NameFolder {
        folder: folder.clone(),
        name: "Web".into(),
    };
    for order in [new, named] {
        desk.library.prepare_folder(order).unwrap();
        let prepared = desk.until(Library::take_prepared_folder);
        desk.library.run_files(prepared.plan);
        desk.until(|library| library.take_outcome());
    }
    let line = "“New folder” was not named: the name is taken.";
    assert_eq!(desk.library.errors(), [line]);
    let changes = desk.library.take_folder_changes();
    assert_eq!(changes, [FolderChange::Made(folder.clone())]);
    // It can still be taken back.
    desk.library.undo();
    desk.until(|library| (!library.is_working_on_files()).then_some(()));
    assert!(!folder.exists() && desk.path("in/Web").is_dir());
    let changes = desk.library.take_folder_changes();
    assert_eq!(changes, [FolderChange::Removed(folder)]);
}

/// The app cannot know of a change by another app at once. As soon as it does,
/// none of these is needed.
#[test]
fn a_reject_that_another_app_has_just_changed_stays() {
    for (is_after, name) in [(false, "b"), (true, "b"), (false, "a"), (true, "a")] {
        let changed = Arc::<Mutex<Option<PathBuf>>>::default();
        let now = Arc::clone(&changed);
        let hook = move |moment, path: &Path| {
            if moment == Moment::Step
                && path.ends_with("0.cr3")
                && let Some(sidecar) = now.lock().unwrap().take()
            {
                unreject(&sidecar);
            }
            Ok(())
        };
        let mut desk = Desk::with(&["0.cr3", "a.cr3", "a.jpg", "b.cr3"], Box::new(hook));
        for name in ["0", "a", "b"] {
            fs::write(desk.path(&format!("in/{name}.xmp")), REJECTED).unwrap();
        }
        let ids = desk.rejected(3);
        let sidecar = desk.path(&format!("in/{name}.xmp"));
        desk.library
            .prepare_files(&ids, Order::TrashRejects, OnClash::Skip)
            .unwrap();
        let prepared = desk.until(Library::take_prepared);
        match is_after {
            true => *changed.lock().unwrap() = Some(sidecar.clone()),
            false => unreject(&sidecar),
        }
        desk.library.run_files(prepared.plan);
        let outcome = desk.until(Library::take_outcome);
        assert_eq!(outcome.done.len(), 2, "{:?}", outcome.failed);
        let main = desk.path(&format!("in/{name}.cr3"));
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].photo, main);
        assert!(main.exists() && sidecar.exists());
        assert_eq!(desk.path("in/a.jpg").exists(), name == "a");
        let line =
            format!("“{name}.cr3” was not moved to the Trash: it was changed by another app.");
        assert_eq!(desk.library.errors(), [line]);
        // The app looks at it again without being told.
        desk.until(|library| {
            let photo = &library.photos().first()?;
            (photo.xmp.rating == Some(Rating::Stars(3))).then_some(())
        });
    }
}

#[test]
fn rejects_that_the_app_has_saved_or_moved_itself_go() {
    let mut desk = Desk::new(&["a.cr3", "b.cr3"]);
    let ids = desk.listed(2);
    let reject = Change {
        rating: Some(Rating::Rejected),
        label: None,
    };
    desk.library.mark(&ids, reject.clone());
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    let names = vec![(ids[0], "c".to_owned())];
    assert_eq!(desk.run(&ids, Order::Rename(names)).failed, []);
    assert_eq!(desk.run(&ids, Order::TrashRejects).failed, []);
    assert_eq!(desk.names("in"), [""; 0]);
    // And again after they came back.
    desk.undo();
    let ids = desk.rejected(2);
    assert_eq!(desk.run(&ids, Order::TrashRejects).failed, []);
}

#[test]
fn a_reject_that_is_rated_after_the_order_stays() {
    let mut desk = Desk::new(&["a.cr3", "b.cr3"]);
    for name in ["a", "b"] {
        fs::write(desk.path(&format!("in/{name}.xmp")), REJECTED).unwrap();
    }
    let ids = desk.rejected(2);
    desk.library
        .prepare_files(&ids, Order::TrashRejects, OnClash::Skip)
        .unwrap();
    let plan = desk.until(Library::take_prepared).plan;
    desk.library.run_files(plan);
    let main = desk.library.photos()[0].primary.clone();
    desk.library.mark(&ids[..1], rate(4));
    let outcome = desk.until(Library::take_outcome);
    assert_eq!((outcome.done.len(), outcome.failed.len()), (1, 1));
    assert_eq!(outcome.failed[0].photo, main);
    assert!(main.exists());
}

/// All of them are in the lot that is being moved, and the ratings are not saved
/// before that ends.
#[test]
fn a_reject_that_is_rated_while_others_go_stays_until_its_turn() {
    let stop = Stop::default();
    let wait = stop.clone();
    let hook = move |moment, path: &Path| {
        if moment == Moment::Step && path.ends_with("0.cr3") {
            wait.wait();
        }
        Ok(())
    };
    let names = ["0.cr3", "a.cr3", "b.cr3", "c.cr3", "d.cr3"];
    let mut desk = Desk::with(&names, Box::new(hook));
    desk.stops.push(stop.clone());
    for name in ["0", "a", "b", "c", "d"] {
        fs::write(desk.path(&format!("in/{name}.xmp")), REJECTED).unwrap();
    }
    let ids = desk.rejected(5);
    desk.library
        .prepare_files(&ids, Order::TrashRejects, OnClash::Skip)
        .unwrap();
    let plan = desk.until(Library::take_prepared).plan;
    desk.library.run_files(plan);
    desk.until(|_| stop.is_reached().then_some(()));
    let reject = Change {
        rating: Some(Rating::Rejected),
        label: None,
    };
    let label = Change {
        rating: None,
        label: Some(Some(culler_xmp::Label::Red)),
    };
    // The first one has begun to go.
    desk.library.mark(&[ids[0], ids[1], ids[2]], rate(4));
    desk.library.mark(&[ids[2]], reject);
    desk.library.mark(&[ids[3]], label);
    stop.open();
    let outcome = desk.until(Library::take_outcome);
    assert_eq!(outcome.done.len(), 4, "{:?}", outcome.failed);
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].photo, desk.path("in/a.cr3"));
    assert_eq!(outcome.failed[0].reason, "it is not rejected any more");
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    assert_eq!(desk.names("in"), ["a.cr3", "a.xmp"]);
    let saved = fs::read_to_string(desk.path("in/a.xmp")).unwrap();
    assert!(saved.contains("Rating=\"4\""), "{saved}");
}

/// Who goes on to another folder has still said yes to these.
#[test]
fn rejects_go_when_their_folder_was_closed() {
    let mut desk = Desk::new(&["a.cr3"]);
    fs::write(desk.path("in/a.xmp"), REJECTED).unwrap();
    let ids = desk.rejected(1);
    desk.library
        .prepare_files(&ids, Order::TrashRejects, OnClash::Skip)
        .unwrap();
    let plan = desk.until(Library::take_prepared).plan;
    desk.library.run_files(plan);
    desk.library.open(desk.path("out"), false);
    let outcome = desk.until(Library::take_outcome);
    assert_eq!(outcome.failed, []);
    assert_eq!(desk.names("in"), [""; 0]);
}

const REJECTED: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="-1"/></rdf:RDF></x:xmpmeta>"#;

/// In place, and with the same size.
fn unreject(sidecar: &Path) {
    let after = REJECTED.replace("\"-1\"", "\" 3\"");
    assert_eq!(after.len(), REJECTED.len());
    fs::write(sidecar, after).unwrap();
}
