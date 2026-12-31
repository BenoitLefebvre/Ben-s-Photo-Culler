//! Ratings given while photos are copied, or moved to another drive, which takes long:
//! also when the app is killed meanwhile.

use std::process::{self, Command};

use super::*;

const FOLDER: &str = "CULLER_TEST_HELD_FOLDER";
const WORK: &str = "CULLER_TEST_HELD_WORK";

const NOTE: &str = "held-ratings.json";

/// The work waits at the second photo, at this moment.
fn waits_at(at: Moment) -> (Box<Hook>, Stop) {
    let stop = Stop::default();
    let (waiting, count) = (stop.clone(), AtomicUsize::new(0));
    let hook = move |moment, _: &Path| {
        if moment == at && count.fetch_add(1, Ordering::SeqCst) == 1 {
            waiting.wait();
        }
        Ok(())
    };
    (Box::new(hook), stop)
}

impl Desk {
    /// The app is started again, and opens a folder.
    fn start_again(&mut self, folder: &str) {
        self.library.shutdown();
        let config = LibraryConfig::new("/does/not/exist".into());
        self.library = Library::new(config, Arc::new(|| {}));
        let hook = Box::new(|_, _: &Path| Ok(()));
        self.library.work_with(self.path("journal"), tools(hook));
        self.library.open(self.path(folder), false);
    }

    /// The rating of the photo that was made with this name, wherever it is. It must be
    /// there once.
    fn stars_of(&self, name: &str) -> Option<Rating> {
        let folders = ["in", "other drive"].map(|folder| self.path(folder));
        let folders = folders.iter().filter(|folder| folder.is_dir());
        let photos = folders.flat_map(|folder| culler_core::scan(folder, false).unwrap());
        let is_it = |photo: &Photo| {
            fs::read_to_string(&photo.primary).unwrap() == format!("photo {name}.cr3")
        };
        let found: Vec<Photo> = photos.filter(is_it).collect();
        assert_eq!(found.len(), 1, "{name}: {found:?}");
        rating_in(&found[0].sidecar.path)
    }

    fn note(&self) -> String {
        fs::read_to_string(self.path(NOTE)).unwrap_or_default()
    }

    /// Until nothing is left of the note.
    #[track_caller]
    fn note_is_gone(&mut self) {
        let note = self.path(NOTE);
        self.until(|library| {
            let is_over = library.pending_saves() == 0 && !note.exists();
            is_over.then_some(())
        });
    }

    /// Lets half a second pass, whatever still waits then.
    #[track_caller]
    fn wait_a_little(&mut self) {
        let since = Instant::now();
        self.until(|_| (since.elapsed() > Duration::from_millis(500)).then_some(()));
    }

    #[track_caller]
    fn quiet_now(&mut self) {
        self.wait_a_little();
        self.until(|library| (library.pending_saves() == 0).then_some(()));
    }

    fn errors_with(&self, name: &str) -> usize {
        let errors = self.library.errors().iter();
        errors.filter(|error| error.contains(name)).count()
    }
}

/// Not a test of its own: the process that is killed. Does nothing if the variables
/// are not set.
#[test]
fn child() {
    let Some(folder) = std::env::var_os(FOLDER) else {
        return;
    };
    let folder = PathBuf::from(folder);
    let work = std::env::var(WORK).unwrap();
    let is_copy = work == "copy";
    let at = match work.as_str() {
        "placed" => Moment::BeforeRemove,
        _ => Moment::Copied,
    };
    let (hook, stop) = waits_at(at);
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut library = Library::new(config, Arc::new(|| {}));
    library.work_with(folder.join("journal"), tools(hook));
    library.open(folder.join("in"), false);
    let start = Instant::now();
    let until = |library: &mut Library, is_done: &dyn Fn(&mut Library) -> bool| {
        while !is_done(library) {
            assert!(start.elapsed() < LIMIT, "{:?}", library.errors());
            library.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    until(&mut library, &|library| {
        library.photos().len() == 6 && library.states.values().all(|state| state.is_answered)
    });
    let ids: Vec<PhotoId> = library.photos().iter().map(|photo| photo.id).collect();
    let order = Order::Transfer {
        to: folder.join("other drive"),
        how: if is_copy { How::Copy } else { How::Move },
    };
    library.prepare_files(&ids, order, OnClash::Skip).unwrap();
    until(&mut library, &|library| {
        library.take_prepared().is_some_and(|prepared| {
            library.run_files(prepared.plan);
            true
        })
    });
    until(&mut library, &|_| stop.is_reached());
    // Later, nobody looks for what the thread of the note says.
    until(&mut library, &|library| {
        library.files.held_note.as_ref().unwrap().is_read
    });
    // The first is done, the second on its way, and the others wait. If they are
    // moved, the first is in another folder by now. The last one is not rated.
    library.mark(&ids[usize::from(!is_copy)..5], rate(4));
    if is_copy {
        until(&mut library, &|library| library.pending_saves() == 0);
    } else {
        // Nobody asks the library for anything meanwhile.
        let note = folder.join(NOTE);
        let is_noted = |name| {
            let note = fs::read_to_string(&note).unwrap_or_default();
            note.contains(name)
        };
        while !["b.cr3", "c.cr3", "d.cr3", "e.cr3"]
            .into_iter()
            .all(is_noted)
        {
            assert!(start.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(library.pending_saves(), 4);
    }
    process::abort();
}

/// Six photos, a to f, of which the app has rated all but the last with 4 stars, and
/// but the first if they are moved, when it is killed.
fn killed(work: &str) -> Desk {
    let names = ["a", "b", "c", "d", "e", "f"].map(|name| format!("{name}.cr3"));
    let desk = Desk::new(&names.each_ref().map(String::as_str));
    fs::create_dir(desk.path("other drive")).unwrap();
    // Its note must not be locked.
    let mut desk = desk;
    desk.library.shutdown();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "library::files::tests::held::child",
            "--test-threads=1",
        ])
        .env(FOLDER, desk.folder.path())
        .env(WORK, work)
        .output()
        .unwrap();
    let signal = std::os::unix::process::ExitStatusExt::signal(&output.status);
    assert_eq!(signal, Some(6), "{output:?}");
    desk
}

#[test]
fn ratings_given_while_photos_are_copied_are_saved_at_once() {
    let mut desk = killed("copy");
    assert!(!desk.path(NOTE).exists());
    for name in ["a", "b", "c", "d", "e"] {
        let sidecar = desk.path(&format!("in/{name}.xmp"));
        assert_eq!(rating_in(&sidecar), rate(4).rating, "{name}");
    }
    desk.start_again("in");
    desk.listed(6);
    desk.until(|library| library.leftover().is_none().then_some(()));
    assert_eq!(desk.library.photos()[5].xmp.rating, None);
    assert_eq!(desk.library.errors(), [""; 0]);
}

/// Killed at two moments: while the second photo is copied, and when its copy is there
/// but the original is as well.
#[test]
fn ratings_given_during_a_move_to_another_drive_survive_a_crash() {
    for work in ["move", "placed"] {
        let mut desk = killed(work);
        for name in ["b", "c", "d", "e"] {
            assert!(!desk.path(&format!("in/{name}.xmp")).exists(), "{name}");
        }
        desk.start_again("in");
        desk.note_is_gone();
        for name in ["b", "c", "d", "e"] {
            assert_eq!(desk.stars_of(name), rate(4).rating, "{work}, {name}");
        }
        for name in ["a", "f"] {
            assert_eq!(desk.stars_of(name), None, "{work}, {name}");
        }
        assert_eq!(desk.library.unsaved(), []);
        // Not a second time: what the user does now stays.
        desk.library.refocused();
        desk.quiet_now();
        let id = desk.library.photos().last().unwrap().id;
        desk.library.mark(&[id], rate(1));
        desk.until(|library| (library.pending_saves() == 0).then_some(()));
        desk.start_again("in");
        desk.quiet_now();
        assert_eq!(
            desk.library.photos().last().unwrap().xmp.rating,
            rate(1).rating
        );
        assert_eq!(desk.library.errors(), [""; 0], "{work}");
    }
}

#[test]
fn a_rating_of_a_crash_goes_over_nothing_newer_and_to_no_other_photo() {
    let mut desk = killed("move");
    let sidecar = |stars| culler_xmp::apply(None, &rate(stars), "2026", "CR3").unwrap();
    // Another app has rated one since then, and one is saved already.
    fs::write(desk.path("in/c.xmp"), sidecar(2)).unwrap();
    fs::write(desk.path("in/d.xmp"), sidecar(4)).unwrap();
    // Another photo has its name, with the same size.
    fs::write(desk.path("in/e.cr3"), "photo x.cr3").unwrap();
    desk.start_again("in");
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.stars_of("b"), rate(4).rating);
    assert_eq!(desk.stars_of("c"), rate(2).rating);
    assert_eq!(desk.stars_of("d"), rate(4).rating);
    assert_eq!(desk.stars_of("x"), None);
    let errors = desk.library.errors();
    assert_eq!(desk.errors_with("c.cr3"), 1, "{errors:?}");
    assert_eq!(desk.errors_with("e.cr3"), 1, "{errors:?}");
    assert_eq!(errors.len(), 2, "{errors:?}");
    let unsaved = desk.library.unsaved();
    let unsaved: Vec<_> = unsaved.into_iter().map(|u| (u.photo, u.change)).collect();
    let told = ["in/c.cr3", "in/e.cr3"].map(|name| (desk.path(name), rate(4)));
    assert_eq!(unsaved, told);
}

/// The drive of the originals is not there at the next start.
#[test]
fn a_rating_of_a_crash_waits_for_its_drive() {
    let mut desk = killed("move");
    // The repair of the photo on its way needs nothing of that drive but this.
    fs::rename(desk.path("in"), desk.path("unplugged")).unwrap();
    desk.start_again("out");
    desk.quiet_now();
    assert!(desk.note().contains("c.cr3"), "{}", desk.note());
    // Another start without the drive changes nothing.
    desk.start_again("out");
    desk.quiet_now();
    assert!(desk.note().contains("c.cr3"), "{}", desk.note());
    fs::rename(desk.path("unplugged"), desk.path("in")).unwrap();
    desk.library.open(desk.path("in"), false);
    desk.library.repair_files();
    desk.note_is_gone();
    for name in ["b", "c", "d", "e"] {
        assert_eq!(desk.stars_of(name), rate(4).rating, "{name}");
    }
    assert_eq!(desk.stars_of("f"), None);
}

/// The target drive goes away while a photo on its way there has a new rating.
#[test]
fn a_rating_outlives_that_the_other_drive_goes_away_during_a_move() {
    let (hook, stop) = waits_at(Moment::Copied);
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], hook);
    desk.stops.push(stop.clone());
    let ids = desk.listed(3);
    desk.start(&ids, desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    let other = desk.path("other drive");
    fs::rename(&other, desk.path("unplugged")).unwrap();
    stop.open();
    desk.idle();
    desk.library.refocused();
    desk.wait_a_little();
    fs::rename(desk.path("unplugged"), &other).unwrap();
    desk.library.refocused();
    desk.library.repair_files();
    desk.until(|library| library.leftover().is_none().then_some(()));
    desk.note_is_gone();
    for name in ["b", "c"] {
        assert_eq!(desk.stars_of(name), rate(4).rating, "{name}");
    }
    assert_eq!(desk.stars_of("a"), None);
    assert_eq!(desk.library.unsaved(), []);
}

/// It goes along if the photo is still to be copied. While it is copied, it is saved
/// all the same, and the copy gets it too.
#[test]
fn a_rating_during_a_copy_is_saved_and_goes_along() {
    for has_sidecar in [false, true] {
        let (hook, stop) = waits_at(Moment::Step);
        let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], hook);
        desk.stops.push(stop.clone());
        let ids = desk.listed(3);
        if has_sidecar {
            desk.library.mark(&ids, rate(1));
            desk.until(|library| (library.pending_saves() == 0).then_some(()));
        }
        desk.start(&ids, desk.to_out(How::Copy), false);
        desk.until(|_| stop.is_reached().then_some(()));
        desk.library.mark(&ids, rate(4));
        desk.until(|library| (library.pending_saves() == 0).then_some(()));
        for name in ["a", "b", "c"] {
            let sidecar = desk.path(&format!("in/{name}.xmp"));
            assert_eq!(rating_in(&sidecar), rate(4).rating, "{name}");
        }
        stop.open();
        let outcome = desk.until(Library::take_outcome);
        assert_eq!(outcome.failed, []);
        assert_eq!(outcome.done.len(), 3);
        assert_eq!(rating_in(&desk.path("out/c.xmp")), rate(4).rating);
        // Its photo was copied before that.
        println!("{has_sidecar}: {:?}", desk.names("out"));
        assert_eq!(desk.library.errors(), [""; 0]);
        // The copies are complete, and can be taken back, after the rating.
        desk.undo();
        desk.until(|library| (library.pending_saves() == 0).then_some(()));
        desk.undo();
        assert_eq!(desk.names("out"), [""; 0]);
    }
}

/// The app was started twice. The second one takes nothing for left by a crash, and
/// changes nothing in the note of the first.
#[test]
fn a_second_app_leaves_the_note_of_the_first_alone() {
    let (hook, stop) = waits_at(Moment::Copied);
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], hook);
    desk.stops.push(stop.clone());
    assert!(!desk.path("held-ratings.lock").exists(), "nothing to note");
    let ids = desk.listed(3);
    desk.start(&ids, desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    let note = desk.path(NOTE);
    desk.until(|_| note.exists().then_some(()));
    let before = desk.note();
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut second = Library::new(config, Arc::new(|| {}));
    second.files = FileWork::new(
        Some(FileWorker::without_thread()),
        Some(desk.path("journal")),
        &second.tools.outbox,
    );
    let start = Instant::now();
    while !second.files.held_note.as_ref().unwrap().is_read {
        assert!(start.elapsed() < LIMIT);
        second.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    second.files.held_note = None;
    assert_eq!(second.errors(), [""; 0]);
    assert_eq!(desk.note(), before);
    stop.open();
    desk.idle();
    desk.note_is_gone();
    for name in ["b", "c"] {
        assert_eq!(desk.stars_of(name), rate(4).rating, "{name}");
    }
}
