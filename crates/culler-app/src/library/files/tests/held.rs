//! Ratings given while photos are copied, or moved to another drive, which takes long:
//! also when the app is killed meanwhile.

use std::process::{self, Command};

use culler_xmp::Label;

use super::*;
use crate::library::held::{self as note, Held};
use crate::sidecars::SaveStep;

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
        self.start_again_with(folder, None);
    }

    /// The search for the photos of the note finds each, but nobody hears of it until
    /// that is opened.
    fn start_again_held(&mut self, folder: &str) -> Stop {
        self.start_again_held_on(folder, Box::new(|_, _| Ok(())))
    }

    /// The same on a disk of this kind.
    fn start_again_held_on(&mut self, folder: &str, hook: Box<Hook>) -> Stop {
        let stop = Stop::default();
        self.stops.push(stop.clone());
        self.start_again_on(folder, Some(stop.clone()), hook);
        self.until(|_| stop.is_reached().then_some(()));
        self.until(|library| library.leftover().is_none().then_some(()));
        stop
    }

    fn start_again_with(&mut self, folder: &str, stop: Option<Stop>) {
        self.start_again_on(folder, stop, Box::new(|_, _| Ok(())));
    }

    fn start_again_on(&mut self, folder: &str, stop: Option<Stop>, hook: Box<Hook>) {
        self.library.shutdown();
        self.library.unsaved_are_noted();
        let config = LibraryConfig::new("/does/not/exist".into());
        self.library = Library::new(config, Arc::new(|| {}));
        self.library.work_with(self.path("journal"), tools(hook));
        if let Some(stop) = stop {
            let note = self.library.files.held_note.as_mut().unwrap();
            note.hold = Some(Arc::new(move || stop.wait()));
        }
        self.library.open(self.path(folder), false);
    }

    /// Those whose photos were made with these names have 4 stars, and the others none.
    #[track_caller]
    fn only_rated(&self, names: &[&str]) {
        for name in ["a", "b", "c", "d", "e", "f"] {
            let stars = names.contains(&name).then_some(Rating::Stars(4));
            assert_eq!(self.stars_of(name), stars, "{name}");
        }
        assert_eq!(self.library.errors(), [""; 0]);
        assert_eq!(self.library.unsaved(), []);
    }

    /// Gives photos in "in" other names, without their extension.
    #[track_caller]
    fn rename(&mut self, names: &[(&str, &str)]) {
        let new = names.iter();
        let new = new.map(|(old, new)| (self.id_in_list(&format!("in/{old}.cr3")), (*new).into()));
        let new: HashMap<PhotoId, String> = new.collect();
        let ids: Vec<PhotoId> = new.keys().copied().collect();
        let outcome = self.run(&ids, Order::Rename(new.into_iter().collect()));
        assert_eq!(outcome.failed, []);
    }

    fn id_in_list(&self, name: &str) -> PhotoId {
        let path = self.path(name);
        let mut photos = self.library.photos().iter();
        photos.find(|photo| photo.primary == path).unwrap().id
    }

    /// The rating of the photo that was made with this name, wherever it is. It must be
    /// there once.
    fn stars_of(&self, name: &str) -> Option<Rating> {
        let folders = ["in", "other drive", "Web"].map(|folder| self.path(folder));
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
    desk.library.unsaved_are_noted();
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
            assert_eq!(
                desk.stars_of(name),
                rate(4).rating,
                "{work}, {name}, {:?}",
                desk.library.errors()
            );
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
        for name in ["a", "b", "c"] {
            let sidecar = desk.path(&format!("out/{name}.xmp"));
            assert_eq!(rating_in(&sidecar), rate(4).rating, "{name}, {has_sidecar}");
        }
        assert_eq!(desk.library.errors(), [""; 0]);
        // The copies are complete, and can be taken back, after the rating.
        desk.undo();
        desk.until(|library| (library.pending_saves() == 0).then_some(()));
        desk.undo();
        assert_eq!(desk.names("out"), [""; 0]);
    }
}

/// The photo has no sidecar before, and all of it is copied when it gets one.
#[test]
fn a_rating_of_an_unrated_photo_after_its_file_was_copied_goes_along() {
    let (hook, stop) = waits_at(Moment::Copied);
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], hook);
    desk.stops.push(stop.clone());
    let ids = desk.listed(2);
    desk.start(&ids, desk.to_out(How::Copy), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    desk.until(|library| (library.pending_saves() == 0).then_some(()));
    stop.open();
    let outcome = desk.until(Library::take_outcome);
    assert_eq!((outcome.failed, outcome.done.len()), (vec![], 2));
    assert_eq!(desk.names("out"), ["a.cr3", "b.cr3", "b.xmp"]);
    assert_eq!(rating_in(&desk.path("out/b.xmp")), rate(4).rating);
    assert_eq!(rating_in(&desk.path("in/b.xmp")), rate(4).rating);
    assert_eq!(desk.names(".Trash"), [""; 0]);
}

/// Two photos have one sidecar, so they are copied together.
#[test]
fn a_rating_during_a_copy_of_photos_with_one_sidecar_goes_along() {
    for at in [Moment::Step, Moment::Copied] {
        let (hook, stop) = waits_at(at);
        let mut desk = Desk::with(&[], hook);
        desk.stops.push(stop.clone());
        for name in ["a.cr3", "a.nef"] {
            fs::write(desk.path("in").join(name), format!("photo {name}")).unwrap();
        }
        // It names neither of them.
        let shared = culler_xmp::apply(None, &rate(1), "2026", "ARW").unwrap();
        fs::write(desk.path("in/a.xmp"), shared).unwrap();
        desk.library.refocused();
        let ids = desk.listed(2);
        let order = desk.to_out(How::Copy);
        desk.library
            .prepare_files(&ids, order, OnClash::Skip)
            .unwrap();
        let prepared = desk.until(Library::take_prepared);
        assert_eq!(prepared.plan.units.len(), 1, "{prepared:?}");
        assert_eq!(prepared.plan.units[0].photos.len(), 2);
        desk.library.run_files(prepared.plan);
        desk.until(|_| stop.is_reached().then_some(()));
        desk.library.mark(&ids, rate(4));
        desk.until(|library| (library.pending_saves() == 0).then_some(()));
        stop.open();
        let outcome = desk.until(Library::take_outcome);
        assert_eq!((outcome.failed, outcome.done.len()), (vec![], 1));
        assert_eq!(desk.names("out"), desk.names("in"));
        for name in desk.names("in") {
            let [from, to] = ["in", "out"].map(|folder| desk.path(folder).join(&name));
            assert_eq!(fs::read(from).unwrap(), fs::read(to).unwrap(), "{name}");
        }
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

/// While the photos of the note are looked for, the user gives them other names.
#[test]
fn a_rating_of_a_crash_follows_its_photo_to_another_name() {
    for names in [
        &[("e", "f"), ("f", "e")][..],
        &[("d", "e"), ("e", "f"), ("f", "g")][..],
    ] {
        let mut desk = killed("move");
        let stop = desk.start_again_held("in");
        desk.listed(5);
        desk.rename(names);
        stop.open();
        desk.note_is_gone();
        desk.quiet_now();
        println!("{names:?}: {:?}", desk.names("in"));
        desk.only_rated(&["b", "c", "d", "e"]);
    }
}

/// The user does the same again right after the start.
#[test]
fn a_rating_of_a_crash_follows_when_the_move_is_repeated_at_once() {
    let mut desk = killed("move");
    let stop = desk.start_again_held("in");
    let ids = desk.listed(5);
    let outcome = desk.run(&ids, desk.to_other_drive());
    assert_eq!((outcome.done.len(), outcome.failed), (5, vec![]));
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    desk.only_rated(&["b", "c", "d", "e"]);
    assert_eq!(desk.names("in"), [""; 0]);
}

/// The answer is there, but the photo is on its way when it is heard of.
#[test]
fn an_answer_about_a_photo_on_its_way_waits_for_the_end() {
    let mut desk = killed("move");
    let search = desk.start_again_held("in");
    let ids = desk.listed(5);
    let mover = desk.library.freeze(&[desk.path("in/e.cr3")]);
    search.open();
    desk.quiet_now();
    assert!(desk.note().contains("e.cr3"));
    assert!(!desk.path("in/e.xmp").exists());
    drop(mover);
    desk.note_is_gone();
    desk.only_rated(&["b", "c", "d", "e"]);
    assert_eq!(desk.listed(5), ids);
}

#[test]
fn a_rating_of_a_crash_follows_its_folder_to_another_name() {
    let mut desk = killed("move");
    let stop = desk.start_again_held("out");
    let named = Order::NameFolder {
        folder: desk.path("in"),
        name: "Web".into(),
    };
    desk.library.prepare_folder(named).unwrap();
    let prepared = desk.until(Library::take_prepared_folder);
    assert_eq!(prepared.problem, None);
    desk.library.run_files(prepared.plan);
    desk.idle();
    assert!(desk.path("Web").exists());
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    desk.only_rated(&["b", "c", "d", "e"]);
}

#[test]
fn a_rating_of_a_crash_follows_its_photo_to_the_trash_and_back() {
    for is_early in [false, true] {
        let mut desk = killed("move");
        let stop = desk.start_again_held("in");
        desk.listed(5);
        let ids = ["c", "e"].map(|name| desk.id_in_list(&format!("in/{name}.cr3")));
        assert_eq!(desk.run(&ids, Order::Trash).failed, []);
        if is_early {
            stop.open();
            desk.quiet_now();
            // It would stay there.
            assert!(!desk.path(".Trash/c.xmp").exists());
            assert!(desk.note().contains(".Trash/c.cr3"));
        }
        desk.undo();
        stop.open();
        desk.note_is_gone();
        desk.quiet_now();
        println!(
            "{is_early}: {:?}, {:?}",
            desk.names("in"),
            desk.library.notice()
        );
        desk.only_rated(&["b", "c", "d", "e"]);
    }
}

/// Another app puts a photo with the same name, size and nearly the same date there.
#[test]
fn an_answer_is_not_used_if_the_photo_was_replaced_since() {
    let mut desk = killed("move");
    let stop = desk.start_again_held("in");
    fs::rename(desk.path("in/f.cr3"), desk.path("in/e.cr3")).unwrap();
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.stars_of("f"), None);
    assert_eq!(desk.errors_with("e.cr3"), 1, "{:?}", desk.library.errors());
}

/// The last rating cannot be noted, and the one before it is not taken for it.
#[test]
fn an_older_rating_does_not_stay_in_the_note_when_the_disk_is_full() {
    let (hook, stop) = waits_at(Moment::Copied);
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], hook);
    desk.stops.push(stop.clone());
    let ids = desk.listed(3);
    desk.start(&ids, desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    let note = desk.path(NOTE);
    desk.until(|_| note.exists().then_some(()));
    fs::write(desk.path("disk is full"), "").unwrap();
    desk.library.mark(&ids[2..], rate(5));
    desk.until(|library| (!library.errors().is_empty()).then_some(()));
    assert!(!note.exists());
    // Told once.
    desk.library.mark(&ids[2..], rate(3));
    desk.wait_a_little();
    let errors = desk.library.errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("the disk is full"), "{errors:?}");
    // What a crash would leave now is told, but not used.
    let folder = tempfile::tempdir().unwrap();
    let doubtful = "held-ratings.doubtful.json";
    fs::copy(desk.path(doubtful), folder.path().join(doubtful)).unwrap();
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut next = Library::new(config, Arc::new(|| {}));
    let journal = folder.path().join("journal");
    next.work_with(journal, tools(Box::new(|_, _: &Path| Ok(()))));
    let start = Instant::now();
    while next.errors().is_empty() || folder.path().join(doubtful).exists() {
        assert!(start.elapsed() < LIMIT);
        next.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    let unsaved: Vec<_> = next.unsaved().into_iter().map(|u| u.change).collect();
    assert_eq!(unsaved, [rate(4), rate(4)]);
    // With room again, all goes on as before.
    fs::remove_file(desk.path("disk is full")).unwrap();
    desk.until(|_| note.exists().then_some(()));
    let doubtful = desk.path(doubtful);
    desk.until(|_| (!doubtful.exists()).then_some(()));
    stop.open();
    desk.idle();
    desk.note_is_gone();
    assert_eq!(desk.stars_of("b"), rate(4).rating);
    assert_eq!(desk.stars_of("c"), rate(3).rating);
}

#[test]
fn ratings_whose_folder_is_gone_can_be_forgotten() {
    let mut desk = killed("move");
    fs::rename(desk.path("in"), desk.path("elsewhere")).unwrap();
    fs::remove_dir_all(desk.path("other drive")).unwrap();
    desk.start_again("out");
    desk.until(|library| library.leftover().map(|_| ()));
    desk.library.forget_leftover();
    for is_first in [true, false] {
        if !is_first {
            desk.start_again("out");
        }
        desk.until(|library| (library.missing_ratings().len() == 4).then_some(()));
        let lines = desk.library.missing_ratings();
        assert!(lines[1].contains("in/c.cr3: 4 stars"), "{lines:?}");
    }
    desk.library.forget_missing_ratings();
    assert_eq!(desk.library.missing_ratings(), [""; 0]);
    desk.note_is_gone();
    desk.start_again("out");
    desk.quiet_now();
    assert_eq!(desk.library.missing_ratings(), [""; 0]);
}

#[test]
fn a_lock_that_cannot_be_opened_is_told_and_the_note_stays() {
    let mut desk = killed("move");
    let lock = desk.path("held-ratings.lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    let before = desk.note();
    desk.start_again("in");
    desk.quiet_now();
    assert_eq!(desk.errors_with(NOTE), 1, "{:?}", desk.library.errors());
    assert_eq!(desk.note(), before);
    fs::remove_dir(&lock).unwrap();
    desk.start_again("in");
    desk.note_is_gone();
    desk.only_rated(&["b", "c", "d", "e"]);
}

/// A RAW comes beside a JPEG that is about to be moved, and then the JPEG stays.
#[test]
fn a_rating_handed_to_a_raw_on_its_way_is_noted() {
    let mut desk = Desk::new(&[]);
    fs::write(desk.path("in/a.jpg"), "photo a.jpg").unwrap();
    desk.library.refocused();
    let ids = desk.listed(1);
    let of_jpeg = desk.library.freeze(&[desk.path("in/a.jpg")]);
    desk.library.mark(&ids, rate(4));
    fs::write(desk.path("in/a.cr3"), "photo a.cr3").unwrap();
    let of_raw = desk.library.freeze(&[desk.path("in/a.cr3")]);
    desk.library.refocused();
    let raw = desk.path("in/a.cr3");
    desk.until(|library| {
        library
            .photos()
            .iter()
            .any(|p| p.primary == raw)
            .then_some(())
    });
    drop(of_jpeg);
    desk.until_noted("a.cr3");
    drop(of_raw);
    desk.note_is_gone();
    assert_eq!(
        rating_in(&desk.library.photos()[0].sidecar.path),
        rate(4).rating
    );
}

impl Desk {
    #[track_caller]
    fn until_noted(&mut self, name: &str) {
        let note = self.path(NOTE);
        self.until(|_| {
            let text = fs::read_to_string(&note).unwrap_or_default();
            text.contains(name).then_some(())
        });
    }
}

/// The app ends before the rating can be saved. It is in the note of this run until it
/// is in the one that the user reads.
#[test]
fn a_rating_that_cannot_be_saved_at_the_end_is_always_in_one_of_the_notes() {
    let (hook, stop) = waits_at(Moment::Copied);
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], hook);
    desk.stops.push(stop.clone());
    let ids = desk.listed(2);
    desk.library.shutdown_limits = (Duration::from_millis(100), Duration::from_millis(100));
    desk.start(&ids, desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    assert!(!desk.library.shutdown());
    let start = Instant::now();
    let noted = || fs::read_to_string(desk.path(NOTE)).unwrap_or_default();
    while !noted().contains("b.cr3") {
        assert!(start.elapsed() < LIMIT, "it is not noted");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(desk.library.unsaved().len(), 1);
    desk.library.unsaved_are_noted();
    assert!(!desk.path(NOTE).exists());
    stop.open();
}

/// Photos in "in", all with the same size, and what a run that was cut off has noted.
/// The photos are where a repair has put them, and have dates so many seconds after the
/// first. They are called by their last letter.
fn left_behind(photos: &[(&str, &str, u64)], rated: &[(&str, &[&str], u64, Change, u64)]) -> Desk {
    let mut desk = Desk::new(&[]);
    for (place, name, seconds) in photos {
        let path = desk.path(place);
        fs::write(&path, format!("photo {name}.cr3")).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(date(*seconds)).unwrap();
    }
    desk.library.shutdown();
    desk.library.unsaved_are_noted();
    let held = rated.iter().map(|(place, others, seconds, change, run)| {
        let size = "photo a.cr3".len() as u64;
        let before = Some(note::Marks::default());
        let mut held = Held::new(&desk.path(place), (size, date(*seconds)), before, change);
        held.places = others.iter().map(|place| desk.path(place)).collect();
        held.run = *run;
        held
    });
    note::write(&desk.path(NOTE), &held.collect::<Vec<_>>()).unwrap();
    desk
}

fn date(seconds: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds)
}

/// The photos a and b of a burst were to be called b and c when the app was cut off, and
/// a had just been rated. Then they are moved before it is found.
#[test]
fn a_rating_of_a_crash_goes_to_no_neighbor_in_a_burst() {
    for is_rounding in [false, true] {
        for seconds in [0, 1, 2, 3600] {
            let photos = [("in/b.cr3", "a", 1), ("in/c.cr3", "b", 1 + seconds)];
            let rated = ("in/a.cr3", &["in/b.cr3"][..], 1, rate(4), 1);
            let mut desk = left_behind(&photos, &[rated]);
            if is_rounding {
                fs::write(desk.path("drive rounds"), "").unwrap();
            }
            let stop = desk.start_again_held("in");
            let ids = desk.listed(2);
            let outcome = desk.run(&ids, desk.to_other_drive());
            assert_eq!(outcome.failed, []);
            stop.open();
            desk.note_is_gone();
            desk.quiet_now();
            let case = format!("{is_rounding}, {seconds}");
            assert_eq!(desk.stars_of("b"), None, "{case}");
            // With another date, it is not certain that it was the one at "b".
            let (stars, told) = if is_rounding {
                (None, 1)
            } else {
                (rate(4).rating, 0)
            };
            assert_eq!(desk.stars_of("a"), stars, "{case}");
            assert_eq!(desk.library.unsaved().len(), told, "{case}");
        }
    }
}

/// The same, but the files are still as before the rename, and only b is moved.
#[test]
fn a_rating_of_a_crash_stays_when_only_the_neighbor_moves() {
    for is_rounding in [false, true] {
        let photos = [("in/a.cr3", "a", 1), ("in/b.cr3", "b", 2)];
        let rated = ("in/a.cr3", &["in/b.cr3"][..], 1, rate(4), 1);
        let mut desk = left_behind(&photos, &[rated]);
        if is_rounding {
            fs::write(desk.path("drive rounds"), "").unwrap();
        }
        let stop = desk.start_again_held("in");
        let ids = desk.listed(2);
        assert_eq!(desk.run(&ids[1..], desk.to_other_drive()).failed, []);
        stop.open();
        desk.note_is_gone();
        desk.quiet_now();
        assert_eq!(desk.stars_of("a"), rate(4).rating);
        assert_eq!(desk.stars_of("b"), None);
        assert_eq!(desk.library.unsaved(), []);
    }
}

/// A drive has rounded its date. If it is certain which photo it was before, it gets its
/// rating.
#[test]
fn a_rating_of_a_crash_follows_to_a_drive_that_rounds() {
    let photos = [("in/a.cr3", "a", 1), ("in/b.cr3", "b", 2)];
    let rated = ("in/a.cr3", &["other drive/a.cr3"][..], 1, rate(4), 1);
    let mut desk = left_behind(&photos, &[rated]);
    fs::write(desk.path("drive rounds"), "").unwrap();
    let stop = desk.start_again_held("in");
    let ids = desk.listed(2);
    assert_eq!(desk.run(&ids, desk.to_other_drive()).failed, []);
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.stars_of("a"), rate(4).rating);
    assert_eq!(desk.stars_of("b"), None);
    assert_eq!(desk.library.unsaved(), []);
}

/// The app was cut off twice before a rating could be saved.
#[test]
fn of_two_ratings_of_two_crashes_the_newer_one_counts() {
    for (runs, stars) in [((1, 2), Some(5)), ((2, 1), Some(4)), ((0, 0), None)] {
        for is_first in [true, false] {
            let photos = [("in/a.cr3", "a", 1)];
            let mut rated = vec![
                ("in/a.cr3", &[][..], 1, rate(4), runs.0),
                ("out/a.cr3", &["in/a.cr3"][..], 1, rate(5), runs.1),
            ];
            if !is_first {
                rated.reverse();
            }
            let mut desk = left_behind(&photos, &rated);
            desk.start_again("in");
            desk.note_is_gone();
            desk.quiet_now();
            assert_eq!(desk.stars_of("a"), stars.map(Rating::Stars), "{runs:?}");
            let told: Vec<_> = desk
                .library
                .errors()
                .iter()
                .filter(|e| e.contains("stars"))
                .collect();
            assert_eq!(told.len(), if stars.is_none() { 2 } else { 0 }, "{told:?}");
        }
    }
}

/// The user gives a photo a label and takes that away again while the older one is
/// still looked for. Then the sidecar says what it said at first.
#[test]
fn a_rating_of_a_crash_does_not_come_back_over_what_was_done_since() {
    let label = |label| Change {
        rating: None,
        label: Some(label),
    };
    let rated = ("in/a.cr3", &[][..], 1, label(Some(Label::Red)), 1);
    let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
    let stop = desk.start_again_held("in");
    let ids = desk.listed(1);
    for change in [Some(Label::Blue), None] {
        desk.library.mark(&ids, label(change));
        desk.until(|library| (library.pending_saves() == 0).then_some(()));
    }
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.library.photos()[0].xmp.label, None);
    assert_eq!(desk.errors_with("Red"), 1, "{:?}", desk.library.errors());
}

/// The disk was full, but in the end all is saved. The next start has nothing to tell.
#[test]
fn nothing_is_told_of_ratings_that_could_not_be_noted_but_were_saved() {
    let (hook, stop) = waits_at(Moment::Copied);
    let mut desk = Desk::with(&["a.cr3", "b.cr3", "c.cr3"], hook);
    desk.stops.push(stop.clone());
    let ids = desk.listed(3);
    desk.start(&ids, desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    let note = desk.path(NOTE);
    desk.until(|_| note.exists().then_some(()));
    fs::write(desk.path("disk is full"), "").unwrap();
    desk.library.mark(&ids[2..], rate(5));
    let doubtful = desk.path("held-ratings.doubtful.json");
    desk.until(|_| doubtful.exists().then_some(()));
    stop.open();
    desk.idle();
    desk.note_is_gone();
    desk.until(|_| (!doubtful.exists()).then_some(()));
    desk.start_again("other drive");
    desk.quiet_now();
    assert_eq!(desk.library.errors(), [""; 0]);
    assert_eq!(desk.library.unsaved(), []);
    assert_eq!(desk.stars_of("c"), rate(5).rating);
}

/// A photo is rated on its way to the Trash, and then brought back.
#[test]
fn a_rating_given_on_the_way_to_the_trash_comes_back_with_the_photo() {
    for is_ended in [false, true] {
        let (hook, stop) = waits_at(Moment::Step);
        let mut desk = Desk::with(&["a.cr3", "b.cr3"], hook);
        desk.stops.push(stop.clone());
        let ids = desk.listed(2);
        desk.start(&ids, Order::Trash, false);
        desk.until(|_| stop.is_reached().then_some(()));
        desk.library.mark(&ids[1..], rate(4));
        stop.open();
        desk.idle();
        if is_ended {
            desk.start_again("in");
            desk.note_is_gone();
            assert_eq!(rating_in(&desk.path(".Trash/b.xmp")), rate(4).rating);
            continue;
        }
        // First the rating, which is not in the list any more.
        desk.undo();
        desk.undo();
        desk.listed(2);
        desk.note_is_gone();
        desk.quiet_now();
        assert_eq!(rating_in(&desk.path("in/b.xmp")), rate(4).rating);
        assert_eq!(desk.names(".Trash"), [""; 0]);
    }
}

/// Nothing but the place tells these two apart, and the rating that was left can be for
/// either. The user gives the same one to b: that says nothing about a.
#[test]
fn the_same_rating_for_a_twin_does_not_hide_the_one_that_was_left() {
    let photos = [("in/a.cr3", "a", 1), ("in/b.cr3", "b", 1)];
    let rated = ("in/a.cr3", &["in/b.cr3"][..], 1, rate(4), 1);
    let mut desk = left_behind(&photos, &[rated]);
    let stop = desk.start_again_held("in");
    let ids = desk.listed(2);
    desk.library.mark(&ids[1..], rate(4));
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.stars_of("b"), rate(4).rating);
    assert_eq!(desk.stars_of("a"), None);
    assert_eq!(desk.library.unsaved().len(), 1);
}

/// a was being moved to another drive, where it is now. Its twin b gets its old name
/// before it is found, and must not pass for the original.
#[test]
fn a_twin_with_the_old_name_is_not_the_original_of_a_copy() {
    let photos = [("in/b.cr3", "b", 1)];
    let places = ["other drive/a.cr3", "in/b.cr3"];
    let rated = ("in/a.cr3", &places[..], 1, rate(4), 1);
    let mut desk = left_behind(&photos, &[rated]);
    let copy = desk.path("other drive/a.cr3");
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::write(&copy, "photo a.cr3").unwrap();
    let file = fs::File::options().write(true).open(copy).unwrap();
    file.set_modified(date(1)).unwrap();
    let note = fs::read_to_string(desk.path(NOTE)).unwrap();
    let copied = note.replace("\"is_copied\": false", "\"is_copied\": true");
    assert_ne!(copied, note);
    fs::write(desk.path(NOTE), copied).unwrap();
    let stop = desk.start_again_held("in");
    let ids = desk.listed(1);
    let order = Order::Rename(vec![(ids[0], "a".to_owned())]);
    assert_eq!(desk.run(&ids, order).failed, []);
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(rating_in(&desk.path("in/a.xmp")), None);
    assert_eq!(desk.library.unsaved().len(), 1);
}

/// Another instance has the lock, and has put ratings aside. That is its own affair.
#[test]
fn what_another_instance_has_put_aside_stays() {
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], Box::new(|_, _: &Path| Ok(())));
    desk.library.shutdown();
    desk.library.unsaved_are_noted();
    let lock = fs::File::create(desk.path("held-ratings.lock")).unwrap();
    lock.lock().unwrap();
    let doubtful = desk.path("held-ratings.doubtful.json");
    let other = Held::new(&desk.path("out/x.cr3"), (1, date(1)), None, &rate(1));
    note::write(&doubtful, &[other]).unwrap();
    assert!(doubtful.exists());
    let config = LibraryConfig::new("/does/not/exist".into());
    desk.library = Library::new(config, Arc::new(|| {}));
    let (hook, stop) = waits_at(Moment::Copied);
    desk.stops.push(stop.clone());
    desk.library.work_with(desk.path("journal"), tools(hook));
    desk.library.open(desk.path("in"), false);
    let ids = desk.listed(2);
    desk.until(|library| {
        let note = library.files.held_note.as_ref().unwrap();
        note.is_read.then_some(())
    });
    desk.start(&ids, desk.to_other_drive(), false);
    desk.until(|_| stop.is_reached().then_some(()));
    desk.library.mark(&ids[1..], rate(4));
    desk.library.poll();
    stop.open();
    desk.idle();
    desk.quiet_now();
    // Its thread has done all once it has ended.
    desk.library.shutdown();
    desk.library.unsaved_are_noted();
    assert_eq!(desk.stars_of("b"), rate(4).rating);
    assert!(doubtful.exists());
}

/// A photo had no label when it was given one, and the app was cut off. Then the user
/// says that it is to have none, which shows nothing new.
#[test]
fn a_label_that_was_left_does_not_come_back_over_none() {
    let label = |label| Change {
        rating: None,
        label: Some(label),
    };
    let rated = ("in/a.cr3", &[][..], 1, label(Some(Label::Red)), 1);
    let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
    let stop = desk.start_again_held("in");
    let ids = desk.listed(1);
    desk.library.mark(&ids, label(None));
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.library.photos()[0].xmp.label, None);
    assert_eq!(desk.errors_with("Red"), 1, "{:?}", desk.library.errors());
}

/// The note was written before the move that was cut off, so it does not know all
/// places. The repair does.
#[test]
fn a_rating_of_a_crash_is_looked_for_where_the_repair_can_put_the_photo() {
    let photos = [("in/b.cr3", "a", 1)];
    let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&photos, &[rated]);
    let stop = desk.start_again_held("in");
    desk.listed(1);
    let step = ["in/a.cr3", "in/b.cr3"].map(|place| desk.path(place));
    desk.library.repair_held(&[step.into()]);
    desk.library.look_for_held();
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.stars_of("a"), rate(4).rating);
    assert_eq!(desk.library.unsaved(), []);
}

/// The photo is missing, and the user leaves the unfinished work as it is. That only its
/// twin is found says nothing then.
#[test]
fn a_rating_goes_to_no_twin_when_a_repair_is_given_up() {
    // The photo is in the Trash, and its sidecar not yet.
    let stop = Stop::default();
    let waits = stop.clone();
    let hook = move |moment, path: &Path| {
        if moment == Moment::Step && path.ends_with("a.xmp") {
            waits.wait();
        }
        Ok(())
    };
    let mut desk = Desk::with(&["a.cr3"], Box::new(hook));
    fs::write(desk.path("in/a.xmp"), edges::sidecar(1, "CR3")).unwrap();
    desk.library.refocused();
    desk.listed(1);
    desk.quiet_now();
    desk.stops.push(stop.clone());
    let ids = desk.listed(1);
    desk.start(&ids, Order::Trash, false);
    desk.until(|_| stop.is_reached().then_some(()));
    let journal = fs::read(desk.path("journal")).unwrap();
    stop.open();
    desk.idle();
    desk.library.shutdown();
    desk.library.unsaved_are_noted();
    fs::write(desk.path("journal"), journal).unwrap();
    fs::rename(desk.path(".Trash/a.xmp"), desk.path("in/a.xmp")).unwrap();
    fs::remove_file(desk.path(".Trash/a.cr3")).unwrap();
    let twin = desk.path(".Trash/b.cr3");
    fs::write(&twin, "photo b.cr3").unwrap();
    let file = fs::File::options().write(true).open(&twin).unwrap();
    file.set_modified(date(1)).unwrap();
    let before = Some(note::Marks::default());
    let mut held = Held::new(&desk.path("in/a.cr3"), (11, date(1)), before, &rate(4));
    held.places = vec![twin];
    note::write(&desk.path(NOTE), &[held]).unwrap();
    desk.start_again("in");
    desk.until(|library| library.leftover().is_some().then_some(()));
    desk.library.forget_leftover();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(rating_in(&desk.path(".Trash/b.xmp")), None);
    assert_eq!(desk.library.unsaved().len(), 1);
}

/// Both were on their way to the Trash, and the place of a there was not noted any more.
/// The place of its twin is none of its own.
#[test]
fn a_repair_makes_no_place_of_one_photo_that_of_another() {
    let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/c.cr3", "c", 1)], &[rated]);
    let stop = desk.start_again_held("in");
    desk.listed(1);
    let step = ["in/b.cr3", "in/c.cr3"].map(|place| desk.path(place));
    desk.library.repair_held(&[step.into()]);
    desk.library.look_for_held();
    stop.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(desk.stars_of("c"), None);
    assert_eq!(desk.library.unsaved().len(), 1);
}

/// The app with the photos a and b is started once `first` is done. Work on their files
/// waits at the second one.
fn started_after<T>(first: impl FnOnce(&Desk) -> T) -> (Desk, Stop, T) {
    let mut desk = Desk::with(&["a.cr3", "b.cr3"], Box::new(|_, _: &Path| Ok(())));
    desk.library.shutdown();
    desk.library.unsaved_are_noted();
    let made = first(&desk);
    let config = LibraryConfig::new("/does/not/exist".into());
    desk.library = Library::new(config, Arc::new(|| {}));
    let (hook, stop) = waits_at(Moment::Step);
    desk.stops.push(stop.clone());
    desk.library.work_with(desk.path("journal"), tools(hook));
    desk.library.open(desk.path("in"), false);
    (desk, stop, made)
}

/// As another instance of the app has it.
fn locked(desk: &Desk) -> fs::File {
    let lock = fs::File::create(desk.path("held-ratings.lock")).unwrap();
    lock.lock().unwrap();
    lock
}

impl Desk {
    /// Both photos go to the Trash, and b gets 4 stars on its way.
    #[track_caller]
    fn rate_on_the_way_to_the_trash(&mut self, stop: &Stop) {
        let ids = self.listed(2);
        self.start(&ids, Order::Trash, false);
        self.until(|_| stop.is_reached().then_some(()));
        self.library.mark(&ids[1..], rate(4));
        stop.open();
        self.idle();
    }

    fn is_note_read(&self) -> bool {
        self.library.files.held_note.as_ref().unwrap().is_read
    }
}

/// Nothing can be noted: another instance has the lock, or the disk is full. What was
/// given on the way to the Trash is saved there when the app ends.
#[test]
fn a_rating_given_on_the_way_to_the_trash_does_not_depend_on_the_note() {
    for is_locked in [true, false] {
        let (mut desk, stop, _lock) = started_after(|desk| {
            if is_locked {
                return Some(locked(desk));
            }
            fs::write(desk.path("disk is full"), "").unwrap();
            None
        });
        desk.rate_on_the_way_to_the_trash(&stop);
        desk.wait_a_little();
        assert!(!desk.path(NOTE).exists());
        let is_saved = desk.library.shutdown();
        assert_eq!(desk.library.unsaved(), [], "{is_locked}");
        assert!(is_saved, "{is_locked}: {:?}", desk.library.errors());
        let saved = rating_in(&desk.path(".Trash/b.xmp"));
        assert_eq!(saved, rate(4).rating, "{is_locked}");
    }
}

/// The app is started before the last one has quite ended, and hears of the note only
/// after a photo was rated on its way to the Trash.
#[test]
fn a_rating_given_on_the_way_to_the_trash_stays_when_the_note_is_read_late() {
    for is_undone in [false, true] {
        let (mut desk, stop, lock) = started_after(|desk| {
            fs::write(desk.path(NOTE), r#"{"version":1,"ratings":[]}"#).unwrap();
            locked(desk)
        });
        desk.rate_on_the_way_to_the_trash(&stop);
        assert!(!desk.is_note_read(), "too slow for this test");
        drop(lock);
        desk.until(|library| {
            let note = library.files.held_note.as_ref().unwrap();
            note.is_read.then_some(())
        });
        desk.until_noted(".Trash/b.cr3");
        assert!(desk.note().contains("\"run\": 1"), "{}", desk.note());
        if is_undone {
            desk.undo();
            desk.undo();
            desk.listed(2);
            desk.note_is_gone();
            desk.quiet_now();
            assert_eq!(rating_in(&desk.path("in/b.xmp")), rate(4).rating);
            assert_eq!(desk.names(".Trash"), [""; 0]);
        }
        assert!(desk.library.shutdown(), "{is_undone}");
        assert_eq!(desk.library.unsaved(), [], "{is_undone}");
        let place = if is_undone { "in" } else { ".Trash" };
        let saved = rating_in(&desk.path(place).join("b.xmp"));
        assert_eq!(saved, rate(4).rating, "{is_undone}");
    }
}

/// The photo comes back from the Trash, and the app ends before its rating is saved.
#[test]
fn a_rating_given_on_the_way_to_the_trash_counts_as_unsaved_once_the_photo_is_back() {
    let (mut desk, stop, _) = started_after(|_| ());
    // No search is needed to know which photo it is, and none gives an answer here.
    let search = Stop::default();
    desk.stops.push(search.clone());
    let note = desk.library.files.held_note.as_mut().unwrap();
    note.hold = Some(Arc::new(move || search.wait()));
    desk.rate_on_the_way_to_the_trash(&stop);
    desk.undo();
    desk.library.undo();
    desk.until(|library| {
        let is_back = library.photos().len() == 2 && !library.is_working_on_files();
        is_back.then_some(())
    });
    assert!(desk.library.shutdown());
    assert_eq!(desk.library.unsaved(), []);
    assert_eq!(rating_in(&desk.path("in/b.xmp")), rate(4).rating);
}

/// Another app has taken the photo out of the Trash. Then its rating cannot be saved, and
/// the app does not end as if it was.
#[test]
fn a_rating_given_on_the_way_to_the_trash_is_told_if_its_photo_is_gone_at_the_end() {
    let (mut desk, stop, _) = started_after(|_| ());
    desk.rate_on_the_way_to_the_trash(&stop);
    fs::remove_file(desk.path(".Trash/b.cr3")).unwrap();
    assert!(!desk.library.shutdown());
    let unsaved: Vec<_> = desk
        .library
        .unsaved()
        .into_iter()
        .map(|u| u.change)
        .collect();
    assert_eq!(unsaved, [rate(4)]);
    assert!(!desk.path(".Trash/b.xmp").exists());
    desk.library.unsaved_are_noted();
    assert!(!desk.path(NOTE).exists());
}

/// The same, but the thread of the file work ends at another moment, so that the rating
/// is given up by the note itself and not where the end of the app asks for it.
#[test]
fn a_rating_given_up_at_the_end_counts_whoever_gives_it_up() {
    let (mut desk, stop, _) = started_after(|_| ());
    desk.rate_on_the_way_to_the_trash(&stop);
    fs::remove_file(desk.path(".Trash/b.cr3")).unwrap();
    desk.library.is_closed = true;
    desk.library.close_files();
    while desk.library.is_ending_files() {
        std::thread::sleep(Duration::from_millis(1));
    }
    desk.library.note_held();
    assert_eq!(desk.library.unsaved().len(), 1);
    assert!(!desk.library.shutdown());
}

/// What was not saved earlier and is still told is not saved at the end either. Once
/// the user has dismissed it, the end is not held against it.
#[test]
fn what_the_user_has_dismissed_does_not_count_at_the_end() {
    for is_dismissed in [false, true] {
        let (mut desk, stop, _) = started_after(|_| ());
        desk.rate_on_the_way_to_the_trash(&stop);
        let change = rate(4);
        let reason = "It was not saved.";
        desk.library
            .ratings
            .refuse(&desk.path("in/c.cr3"), &change, reason);
        if is_dismissed {
            desk.library.dismiss_errors();
        }
        assert_eq!(desk.library.shutdown(), is_dismissed);
        assert_eq!(desk.library.unsaved().len(), usize::from(!is_dismissed));
        assert_eq!(rating_in(&desk.path(".Trash/b.xmp")), rate(4).rating);
    }
}

/// a was rated and can be at two places by now. One of them cannot be looked at, and at
/// the other is its twin b, which was never rated.
#[test]
fn a_twin_does_not_pass_for_a_photo_that_can_be_where_nobody_can_look() {
    use std::os::unix::fs::PermissionsExt;

    for away in [".Trash", "unplugged"] {
        let place = format!("{away}/a.cr3");
        let rated = (place.as_str(), &["in/b.cr3"][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/b.cr3", "b", 1)], &[rated]);
        let trash = desk.path(".Trash");
        if away == ".Trash" {
            fs::create_dir(&trash).unwrap();
            fs::write(desk.path(&place), "photo a.cr3").unwrap();
            let file = fs::File::options().write(true).open(desk.path(&place));
            file.unwrap().set_modified(date(1)).unwrap();
            fs::set_permissions(&trash, fs::Permissions::from_mode(0o000)).unwrap();
        }
        desk.start_again("in");
        desk.listed(1);
        let sidecar = desk.path("in/b.xmp");
        desk.until(|library| {
            let is_told = !library.unsaved().is_empty() || !library.missing_ratings().is_empty();
            (is_told || sidecar.exists()).then_some(())
        });
        desk.quiet_now();
        if away == ".Trash" {
            fs::set_permissions(&trash, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(desk.stars_of("b"), None, "{away}");
        let told = (
            desk.library.unsaved().len(),
            desk.library.missing_ratings().len(),
        );
        let expected = if away == ".Trash" { (1, 0) } else { (0, 1) };
        assert_eq!(told, expected, "{away}");
    }
}

/// The app is started before the last one has quite ended. The photo of its note gets
/// another name, or its folder does, before the note is read.
#[test]
fn what_is_done_before_the_note_is_read_counts_for_what_it_has() {
    for is_folder in [false, true] {
        let rated = ("in/b.cr3", &[][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/b.cr3", "b", 1)], &[rated]);
        let lock = locked(&desk);
        if is_folder {
            desk.start_again("out");
            let named = Order::NameFolder {
                folder: desk.path("in"),
                name: "Web".into(),
            };
            desk.library.prepare_folder(named).unwrap();
            let prepared = desk.until(Library::take_prepared_folder);
            assert_eq!(prepared.problem, None);
            desk.library.run_files(prepared.plan);
            desk.idle();
        } else {
            desk.start_again("in");
            desk.listed(1);
            desk.rename(&[("b", "c")]);
        }
        assert!(!desk.is_note_read(), "too slow for this test");
        drop(lock);
        let sidecar = desk.path(if is_folder { "Web/b.xmp" } else { "in/c.xmp" });
        desk.until(|library| {
            let is_told = !library.unsaved().is_empty() || !library.missing_ratings().is_empty();
            (is_told || sidecar.exists()).then_some(())
        });
        desk.quiet_now();
        assert_eq!(desk.stars_of("b"), rate(4).rating, "{is_folder}");
        assert_eq!(desk.library.unsaved(), [], "{is_folder}");
        assert_eq!(desk.library.missing_ratings(), [""; 0], "{is_folder}");
    }
}

/// The user rates the photo of the note before that is read. So nothing of the note is
/// left to wait, and it must not stay as it is for the next start.
#[test]
fn a_note_that_is_outdated_when_it_is_read_does_not_stay() {
    let rated = ("in/b.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/b.cr3", "b", 1)], &[rated]);
    let lock = locked(&desk);
    desk.start_again("in");
    let ids = desk.listed(1);
    desk.library.mark(&ids, rate(5));
    assert!(!desk.is_note_read(), "too slow for this test");
    drop(lock);
    desk.until(|library| {
        let note = library.files.held_note.as_ref().unwrap();
        note.is_read.then_some(())
    });
    desk.quiet_now();
    desk.wait_a_little();
    assert!(!desk.path(NOTE).exists(), "{}", desk.note());
    assert_eq!(desk.stars_of("b"), rate(5).rating);
    assert_eq!(desk.errors_with("b.cr3"), 1, "{:?}", desk.library.errors());
}

/// The rating could not be saved after the crash. By the end of the app it could be, but
/// another app has given a newer one meanwhile. What is given in this run is then not
/// tried again either, as both are told together.
#[test]
fn a_rating_of_a_crash_is_not_tried_again_at_the_end() {
    use std::os::unix::fs::PermissionsExt;
    for has_label in [false, true] {
        let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
        let folder = desk.path("in");
        let allow = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        allow(0o555);
        desk.start_again("in");
        desk.until(|library| (!library.errors().is_empty()).then_some(()));
        if has_label {
            let ids = desk.listed(1);
            let label = Some(Some(Label::Red));
            desk.library.mark(
                &ids,
                Change {
                    rating: None,
                    label,
                },
            );
            desk.until(|library| (library.errors().len() == 2).then_some(()));
        }
        desk.library.shutdown();
        allow(0o755);
        fs::write(desk.path("in/a.xmp"), super::edges::sidecar(2, "CR3")).unwrap();
        for _ in 0..2 {
            desk.library.save_again();
            assert_eq!(rating_in(&desk.path("in/a.xmp")), Some(Rating::Stars(2)));
            let unsaved = desk.library.unsaved();
            assert_eq!(unsaved.len(), 1);
            assert_eq!(unsaved[0].change.rating, rate(4).rating);
            assert_eq!(unsaved[0].change.label.is_some(), has_label);
            let reason = unsaved[0].reason.as_deref().unwrap();
            let why = match has_label {
                true => "Some of this was given before the app was cut off.",
                false => "This was given before the app was cut off.",
            };
            // And what was wrong, each once.
            for part in [why, "was not saved: "] {
                assert_eq!(reason.matches(part).count(), 1, "{reason}");
            }
        }
    }
}

/// Then nothing of the earlier run is left.
#[test]
fn a_rating_given_instead_of_that_of_a_crash_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
    let folder = desk.path("in");
    let allow = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o555);
    desk.start_again("in");
    desk.until(|library| (!library.errors().is_empty()).then_some(()));
    let ids = desk.listed(1);
    desk.library.mark(&ids, rate(3));
    desk.until(|library| (library.errors().len() == 2).then_some(()));
    desk.library.shutdown();
    allow(0o755);
    desk.library.save_again();
    assert_eq!(desk.library.unsaved(), []);
    assert_eq!(rating_in(&desk.path("in/a.xmp")), rate(3).rating);
}

/// The app is started before the last one has quite ended. A repair moves the photo of
/// its note before the note is read: it was called b and is now c.
#[test]
fn a_repair_before_the_note_is_read_counts_for_what_it_has() {
    let rated = ("in/b.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/c.cr3", "b", 1)], &[rated]);
    let lock = locked(&desk);
    desk.start_again("in");
    desk.listed(1);
    let step = (desk.path("in/b.cr3"), desk.path("in/c.cr3"));
    desk.library.repair_held(&[step]);
    assert!(!desk.is_note_read(), "too slow for this test");
    drop(lock);
    let sidecar = desk.path("in/c.xmp");
    desk.until(|library| {
        let is_told = !library.unsaved().is_empty() || !library.missing_ratings().is_empty();
        (is_told || sidecar.exists()).then_some(())
    });
    desk.quiet_now();
    assert_eq!(rating_in(&sidecar), rate(4).rating);
    assert_eq!(desk.library.unsaved(), []);
}

/// The same for unfinished work that the user leaves as it is before the note is read.
/// The photo of the note can be at two places then, so its rating is told and not saved.
#[test]
fn work_left_as_it_is_before_the_note_is_read_counts_for_what_it_has() {
    for is_left in [false, true] {
        let rated = ("in/a.cr3", &["in/b.cr3"][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/b.cr3", "a", 1)], &[rated]);
        let lock = locked(&desk);
        desk.start_again("in");
        desk.listed(1);
        if is_left {
            desk.library.files.leftover_photos = vec![desk.path("in/a.cr3")];
            desk.library.give_up_held();
        }
        assert!(!desk.is_note_read(), "too slow for this test");
        drop(lock);
        let sidecar = desk.path("in/b.xmp");
        desk.until(|library| (!library.unsaved().is_empty() || sidecar.exists()).then_some(()));
        desk.quiet_now();
        assert_eq!(sidecar.exists(), !is_left);
        assert_eq!(desk.library.unsaved().len(), usize::from(is_left));
    }
}

/// a was copied to another drive and rated when the app was cut off. The other drive is
/// away at the next start. The original is certain all the same.
#[test]
fn the_original_of_a_copy_gets_its_rating_while_the_other_drive_is_away() {
    let rated = ("in/a.cr3", &["unplugged/a.cr3"][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
    let note = desk.note();
    let copied = note.replace("\"is_copied\": false", "\"is_copied\": true");
    assert_ne!(copied, note);
    fs::write(desk.path(NOTE), copied).unwrap();
    desk.start_again("in");
    desk.listed(1);
    let sidecar = desk.path("in/a.xmp");
    desk.until(|library| {
        let is_told = !library.unsaved().is_empty() || !library.missing_ratings().is_empty();
        (is_told || sidecar.exists()).then_some(())
    });
    desk.quiet_now();
    assert_eq!(rating_in(&sidecar), rate(4).rating);
    assert_eq!(desk.library.missing_ratings(), [""; 0]);
}

/// The disk is full, and the note cannot be put aside either. Then it stays: the next
/// start tells what it has, which is more than it should, but nothing is lost.
#[test]
fn a_note_that_cannot_be_put_aside_is_not_removed() {
    let rated = ("unplugged/b.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
    desk.start_again("in");
    desk.until(|library| (!library.missing_ratings().is_empty()).then_some(()));
    // Nothing can get this name.
    let doubtful = desk.path("held-ratings.doubtful.json");
    fs::create_dir(&doubtful).unwrap();
    fs::write(doubtful.join("in the way"), "").unwrap();
    fs::write(desk.path("disk is full"), "").unwrap();
    // What is noted changes, here by a repair that can have moved the photo.
    let step = (desk.path("unplugged/b.cr3"), desk.path("unplugged/c.cr3"));
    desk.library.repair_held(&[step]);
    desk.library.note_held();
    desk.until(|library| (!library.errors().is_empty()).then_some(()));
    desk.wait_a_little();
    assert!(desk.note().contains("b.cr3"), "{}", desk.note());
}

/// The rating of a run that was cut off waits for a drive. Meanwhile another app changes
/// the sidecar of the photo, and nothing tells the app of it. If that is another rating,
/// it stays and the user is told. Another label does not stand in the way.
#[test]
fn a_rating_of_a_crash_does_not_replace_what_another_app_gave_meanwhile() {
    for is_rating in [true, false] {
        let rated = ("in/b.cr3", &["unplugged/b.cr3"][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/b.cr3", "b", 1)], &[rated]);
        desk.start_again("in");
        desk.listed(1);
        desk.until(|library| (!library.missing_ratings().is_empty()).then_some(()));
        desk.quiet_now();
        let by_another_app = match is_rating {
            true => rate(2),
            false => Change {
                rating: None,
                label: Some(Some(Label::Green)),
            },
        };
        let sidecar = desk.path("in/b.xmp");
        let content = culler_xmp::apply(None, &by_another_app, "2026", "CR3").unwrap();
        fs::write(&sidecar, content).unwrap();
        // The app goes by what it has read before.
        let track = desk.library.ratings.get(&desk.path("in/b.cr3")).unwrap();
        assert_eq!(track.confirmed, Some(culler_xmp::XmpData::default()));
        fs::create_dir(desk.path("unplugged")).unwrap();
        desk.library.look_for_held();
        desk.until(|library| {
            let is_saved = rating_in(&sidecar) == rate(4).rating;
            (is_saved || !library.unsaved().is_empty()).then_some(())
        });
        desk.quiet_now();
        let unsaved = desk.library.unsaved();
        let unsaved: Vec<_> = unsaved.into_iter().map(|u| (u.photo, u.change)).collect();
        let now = parse(&fs::read(&sidecar).unwrap()).unwrap();
        if is_rating {
            assert_eq!(now.rating, rate(2).rating);
            assert_eq!(unsaved, [(desk.path("in/b.cr3"), rate(4))]);
            let errors = desk.library.errors();
            assert!(
                errors[0].contains("4 stars. This was given before"),
                "{errors:?}"
            );
        } else {
            assert_eq!(
                (now.rating, now.label),
                (rate(4).rating, Some(Label::Green))
            );
            assert_eq!(unsaved, []);
        }
        desk.note_is_gone();
    }
}

/// The rating of a run that was cut off is still being saved when the time at the end is
/// over. While the user reads that, another app can give the photo another one.
#[test]
fn a_rating_of_a_crash_goes_over_nothing_newer_when_it_is_tried_again_at_the_end() {
    for is_overtaken in [true, false] {
        let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
        let search = desk.start_again_held("in");
        desk.listed(1);
        let saving = desk.stop_store_at(SaveStep::BeforeApply, |_| true);
        search.open();
        desk.until(|_| saving.is_reached().then_some(()));
        let short = Duration::from_millis(100);
        desk.library.shutdown_limits = (short, short);
        assert!(!desk.library.shutdown());
        assert_eq!(desk.library.unsaved().len(), 1);
        let sidecar = desk.path("in/a.xmp");
        assert!(!sidecar.exists());
        if is_overtaken {
            fs::write(&sidecar, super::edges::sidecar(2, "CR3")).unwrap();
        }
        saving.open();
        desk.library.shutdown_limits = (LIMIT, LIMIT);
        assert_eq!(desk.library.save_again(), !is_overtaken);
        let unsaved = desk.library.unsaved();
        if is_overtaken {
            assert_eq!(rating_in(&sidecar), rate(2).rating);
            assert_eq!(unsaved.len(), 1);
            assert_eq!(unsaved[0].change, rate(4));
            let reason = unsaved[0].reason.as_deref().unwrap();
            assert!(reason.contains("has something else since then"), "{reason}");
        } else {
            assert_eq!(rating_in(&sidecar), rate(4).rating);
            assert_eq!(unsaved, []);
        }
    }
}

/// A refresh comes while the rating of a run that was cut off is being saved. What another
/// app has changed just before is known only from the save that it was too fast for.
#[test]
fn a_refresh_counts_the_change_that_was_faster_than_a_rating_of_a_crash() {
    for is_faster in [true, false] {
        let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
        let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
        let search = desk.start_again_held("in");
        desk.listed(1);
        let saving = desk.stop_store_at(SaveStep::BeforeApply, |_| true);
        search.open();
        desk.until(|_| saving.is_reached().then_some(()));
        let sidecar = desk.path("in/a.xmp");
        if is_faster {
            fs::write(&sidecar, super::edges::sidecar(2, "CR3")).unwrap();
        }
        assert!(desk.library.read_again());
        saving.open();
        let found = desk.until(|library| library.take_found());
        desk.quiet_now();
        let expected = if is_faster { rate(2) } else { rate(4) };
        assert_eq!(rating_in(&sidecar), expected.rating);
        assert_eq!(desk.library.unsaved().len(), usize::from(is_faster));
        assert_eq!(found.changed, usize::from(is_faster));
    }
}

/// Another app rates a photo at the moment in which it gets another name, so it keeps
/// the old one. The app has not read that rating: a refresh ordered meanwhile does, and
/// what a run before this one has left does not go over it.
#[test]
fn a_rating_that_stops_a_rename_is_found_by_a_refresh_and_stays() {
    let rated = ("in/a.cr3", &[][..], 1, rate(4), 1);
    let mut desk = left_behind(&[("in/a.cr3", "a", 1)], &[rated]);
    let sidecar = desk.path("in/a.xmp");
    let moving = Stop::default();
    desk.stops.push(moving.clone());
    let (by_another_app, stop) = (sidecar.clone(), moving.clone());
    let hook = move |moment, path: &Path| {
        if moment == Moment::Step && path.ends_with("in/a.cr3") {
            fs::write(&by_another_app, super::edges::sidecar(2, "CR3"))?;
            stop.wait();
        }
        Ok(())
    };
    let search = desk.start_again_held_on("in", Box::new(hook));
    let id = desk.listed(1)[0];
    assert_eq!(desk.library.photos()[0].xmp.rating, None);
    desk.start(&[id], Order::Rename(vec![(id, "n".to_owned())]), false);
    desk.until(|_| moving.is_reached().then_some(()));
    assert!(desk.library.read_again());
    moving.open();
    let outcome = desk.until(Library::take_outcome);
    assert_eq!(outcome.failed.len(), 1, "{outcome:?}");
    assert!(!outcome.needs_repair);
    assert_eq!(desk.names("in"), ["a.cr3", "a.xmp"]);
    let found = desk.until(Library::take_found);
    assert_eq!((found.new, found.changed, found.gone), (0, 1, 0));
    assert_eq!(desk.library.photos()[0].xmp.rating, rate(2).rating);
    // Nothing more comes of it, also not by the folder watch.
    assert!(desk.library.read_again());
    assert_eq!(desk.until(Library::take_found).changed, 0);

    search.open();
    desk.note_is_gone();
    desk.quiet_now();
    assert_eq!(rating_in(&sidecar), rate(2).rating);
    let photo = &desk.library.photos()[0];
    assert_eq!((photo.id, photo.xmp.rating), (id, rate(2).rating));
    let unsaved = desk.library.unsaved();
    assert_eq!(unsaved.len(), 1, "{unsaved:?}");
    assert_eq!(unsaved[0].change, rate(4));
}
