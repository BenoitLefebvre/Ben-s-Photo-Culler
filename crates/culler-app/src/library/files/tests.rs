//! With stand-ins for the Trash and for a disk on which things go wrong. The
//! rest is in `tests/library_files.rs`.

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use culler_core::files::OnClash;
use culler_xmp::{Change, Rating, parse};
use tempfile::TempDir;

use super::*;
use crate::files::{How, Moment, Tools};
use crate::jobs::Finished;
use crate::library::LibraryConfig;
use crate::watch::Changes;

const LIMIT: Duration = Duration::from_secs(120);

/// A folder of photos, open in a library, and another folder beside it.
struct Desk {
    folder: TempDir,
    library: Library,
}

type Hook = dyn Fn(Moment, &Path) -> io::Result<()> + Send + Sync;

/// A Trash beside the folders.
fn trash(path: &Path) -> Result<PathBuf, String> {
    let trash = path.parent().unwrap().parent().unwrap().join(".Trash");
    fs::create_dir_all(&trash).unwrap();
    let mut to = trash.join(path.file_name().unwrap());
    while to.exists() {
        to.as_mut_os_string().push(" 2");
    }
    fs::rename(path, &to).map_err(|_| "It was refused.".to_owned())?;
    Ok(to)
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
            fs::write(folder.path().join("in").join(name), format!("photo {name}")).unwrap();
        }
        let config = LibraryConfig::new("/does/not/exist".into());
        let mut library = Library::new(config, Arc::new(|| {}));
        let to = Arc::clone(&library.tools.outbox);
        let worker = FileWorker::with_tools(
            folder.path().join("journal"),
            Box::new(move |event| to.send(Finished::Files(event))),
            Tools {
                trash: Box::new(trash),
                hook,
            },
        );
        library.files = FileWork::new(Some(worker), None);
        library.open(folder.path().join("in"), false);
        let mut desk = Self { folder, library };
        desk.listed(names.len());
        desk
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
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
