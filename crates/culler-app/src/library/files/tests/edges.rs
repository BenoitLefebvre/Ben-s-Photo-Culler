//! Ratings while a photo gets another sidecar: its files are moved or put right,
//! or a RAW comes beside a JPEG.

use super::*;
use crate::library::track::Track;
use crate::sidecars::{SaveStep, SidecarStore};

fn sidecar(stars: u8, extension: &str) -> Vec<u8> {
    culler_xmp::apply(None, &rate(stars), "2026", extension).unwrap()
}

/// Fails from the `count`th name on, until `is_failing` is set to false.
fn fails_from(count: usize) -> (Box<Hook>, Arc<AtomicBool>, Stop) {
    let is_failing = Arc::new(AtomicBool::new(true));
    let repairing = Stop::default();
    let (fails, stop) = (Arc::clone(&is_failing), repairing.clone());
    let names = AtomicUsize::new(0);
    let hook = move |moment, _: &Path| {
        if !matches!(moment, Moment::BeforeName | Moment::Step) {
            return Ok(());
        }
        if !fails.load(Ordering::SeqCst) {
            stop.wait();
            return Ok(());
        }
        if moment == Moment::BeforeName {
            names.fetch_add(1, Ordering::SeqCst);
        }
        match names.load(Ordering::SeqCst) > count {
            true => Err(io::Error::other("failed")),
            false => Ok(()),
        }
    };
    (Box::new(hook), is_failing, repairing)
}

impl Desk {
    /// The app has another store, which waits at `step`.
    fn stop_store(&mut self, step: SaveStep) -> Stop {
        // The answers of the old one would be lost.
        self.until(|library| {
            let mut photos = library.photos.iter();
            let is_settled = |photo: &Photo| library.ratings.is_settled(&photo.primary);
            photos.all(is_settled).then_some(())
        });
        let saving = Stop::default();
        self.stops.push(saving.clone());
        let (sender, events) = crossbeam_channel::unbounded();
        let outbox = Arc::clone(&self.library.tools.outbox);
        std::thread::spawn(move || {
            for event in events {
                outbox.send(Finished::Sidecar(event));
            }
        });
        let stop = saving.clone();
        let pause = move |now, _: &Path| {
            if now == step {
                stop.wait();
            }
        };
        *self.library.ratings.store() = SidecarStore::with_pause(sender, pause);
        saving
    }

    fn id_of(&self, name: &str) -> PhotoId {
        let path = self.path(name);
        let mut photos = self.library.photos().iter();
        photos.find(|photo| photo.primary == path).unwrap().id
    }

    fn is_listed(&mut self, names: &[&str]) {
        let paths: Vec<_> = names.iter().map(|name| self.path(name)).collect();
        self.until(|library| {
            let photos = library.photos().iter().map(|photo| &photo.primary);
            let is_answered = library.states.values().all(|state| state.is_answered);
            (photos.eq(&paths) && is_answered).then_some(())
        });
    }

    fn all_saved(&mut self) {
        self.until(|library| (library.pending_saves() == 0).then_some(()));
    }

    /// The rating of the photo with this main file, as it is after a new start.
    fn rating_of(&self, name: &str) -> Option<Rating> {
        let path = self.path(name);
        let photos = culler_core::scan(path.parent().unwrap(), false).unwrap();
        let photo = photos.into_iter().find(|photo| photo.primary == path);
        rating_in(&photo.unwrap().sidecar.path)
    }
}

/// The user rates a photo and starts the repair right after, which moves another
/// photo to its place.
#[test]
fn a_repair_waits_for_a_rating_given_just_before() {
    for step in [SaveStep::BeforeCommit, SaveStep::AfterLoad] {
        let (hook, is_failing, repairing) = fails_from(2);
        let mut desk = Desk::with(&["a.cr3", "b.cr3"], hook);
        desk.stops.push(repairing.clone());
        let ids = desk.listed(2);
        let order = Order::Rename(ids.iter().copied().zip(["b".into(), "a".into()]).collect());
        desk.start(&ids, order, false);
        desk.until(|library| library.leftover().map(|_| ()));
        is_failing.store(false, Ordering::SeqCst);

        let ids = desk.listed(2);
        let saving = desk.stop_store(step);
        let photo = desk.library.photos[0].primary.clone();
        let content = fs::read_to_string(&photo).unwrap();
        if step == SaveStep::AfterLoad {
            desk.library.ratings.reload(&photo);
            desk.library.ratings.load_more();
            desk.until(|_| saving.is_reached().then_some(()));
        }
        desk.library.mark(&ids[..1], rate(4));
        desk.until(|_| saving.is_reached().then_some(()));
        desk.library.repair_files();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(200) {
            desk.library.poll();
            assert!(!repairing.is_reached(), "it did not wait, {step:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
        saving.open();
        repairing.open();
        desk.all_saved();
        desk.until(|library| library.leftover().is_none().then_some(()));
        desk.until(|library| library.frozen.is_empty().then_some(()));
        for name in ["in/a.cr3", "in/b.cr3"] {
            let is_rated = fs::read_to_string(desk.path(name)).unwrap() == content;
            assert_eq!(desk.rating_of(name).is_some(), is_rated, "{name}, {step:?}");
        }
        assert!(
            !desk
                .names("in")
                .iter()
                .any(|name| name.contains("(renaming)"))
        );
    }
}

/// Wherever the rename of a pair was cut off: what is listed is rated while the
/// repair brings the pair together.
#[test]
fn a_rating_of_half_a_pair_goes_to_the_pair_or_is_refused() {
    let (mut given, mut refused) = (0, 0);
    for count in 0..8 {
        for is_both in [false, true] {
            let (hook, is_failing, repairing) = fails_from(count);
            let mut desk = Desk::with(&["a.cr3", "a.jpg"], hook);
            desk.stops.push(repairing.clone());
            fs::write(desk.path("in/a.xmp"), sidecar(1, "CR3")).unwrap();
            desk.library.refocused();
            desk.until(|library| {
                let one = library.photos()[0].xmp.rating == Some(Rating::Stars(1));
                one.then_some(())
            });
            let ids = desk.listed(1);
            desk.start(&ids, Order::Rename([(ids[0], "b".into())].into()), false);
            desk.until(Library::take_outcome);
            if desk.library.leftover().is_none() {
                desk.library.poll();
            }
            let has_jpeg = |library: &mut Library| {
                let is_jpeg = |photo: &Photo| photo.primary.extension().unwrap() == "jpg";
                let jpeg = library.photos().iter().find(|photo| is_jpeg(photo));
                jpeg.map(|photo| photo.id)
            };
            let has_two = desk.names("in").iter().any(|name| name == "b.cr3")
                != desk.names("in").iter().any(|name| name == "b.jpg");
            if !has_two {
                continue;
            }
            desk.until(|library| library.leftover().map(|_| ()));
            desk.library.refocused();
            let jpeg = desk.until(has_jpeg);
            desk.listed(2);
            desk.until(|library| {
                let mut photos = library.photos.iter();
                let is_settled = |photo: &Photo| library.ratings.is_settled(&photo.primary);
                photos.all(is_settled).then_some(())
            });
            desk.until(|library| library.frozen.is_empty().then_some(()));
            is_failing.store(false, Ordering::SeqCst);
            desk.library.repair_files();
            desk.until(|_| repairing.is_reached().then_some(()));
            if is_both {
                let ids: Vec<_> = desk.library.photos().iter().map(|photo| photo.id).collect();
                let raw = ids.into_iter().find(|id| *id != jpeg).unwrap();
                desk.library.mark(&[raw], rate(3));
            }
            desk.library.mark(&[jpeg], rate(4));
            repairing.open();
            desk.until(|library| library.leftover().is_none().then_some(()));
            desk.all_saved();
            let main = if desk.path("in/a.cr3").exists() {
                "in/a.cr3"
            } else {
                "in/b.cr3"
            };
            desk.is_listed(&[main]);
            let rating = desk.rating_of(main);
            let is_told = desk
                .library
                .unsaved()
                .iter()
                .any(|lost| lost.change == rate(4))
                && !desk.library.errors().is_empty();
            let expected = if is_both { 3 } else { 4 };
            assert_eq!(
                rating,
                Some(Rating::Stars(expected)),
                "{count}, {:?}",
                desk.library.errors()
            );
            assert_eq!(is_told, is_both, "{count}, {:?}", desk.library.errors());
            assert_eq!(desk.library.photos()[0].xmp.rating, rating);
            given += usize::from(!is_both);
            refused += usize::from(is_both);
        }
    }
    assert!(given >= 1 && refused >= 1, "{given}, {refused}");
}

/// While many JPEGs are moved out of a folder, a card is copied into it.
#[test]
fn a_raw_that_comes_while_its_jpeg_waits_to_be_moved_stays_in_the_list() {
    for (is_moved, is_rated) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("{is_moved}, {is_rated}");
        let mut desk = Desk::new(&["a.jpg"]);
        desk.is_listed(&["in/a.jpg"]);
        let photo = desk.library.photos()[0].clone();
        let mover = desk.library.freeze(std::slice::from_ref(&photo.primary));
        if is_rated {
            desk.library.mark(&[photo.id], rate(4));
        }
        fs::write(desk.path("in/a.cr3"), "raw").unwrap();
        desk.library.refocused();
        desk.is_listed(&["in/a.cr3"]);
        if is_moved {
            let mut to = photo.clone();
            to.primary = desk.path("out/a.jpg");
            to.sidecar.path = desk.path("out/a.xmp");
            let result = mover.run(|lot| {
                lot.unit(&[&photo.primary], || {
                    fs::rename(&photo.primary, &to.primary).unwrap();
                    vec![(photo.primary.clone(), Some(to))]
                });
            });
            result.unwrap();
        }
        drop(mover);
        desk.until(|library| library.frozen.is_empty().then_some(()));
        desk.library.refocused();
        desk.all_saved();
        desk.is_listed(&["in/a.cr3"]);
        let expected = is_rated.then_some(Rating::Stars(4));
        let has = if is_moved { "out/a.jpg" } else { "in/a.cr3" };
        assert_eq!(desk.rating_of(has), expected, "{case}");
        if is_moved {
            assert_eq!(desk.rating_of("in/a.cr3"), None, "{case}");
        }
        assert_eq!(desk.library.errors(), [""; 0], "{case}");
    }
}

#[test]
fn a_raw_that_comes_with_another_rating_than_its_jpeg_says_so() {
    let mut desk = Desk::new(&["a.jpg"]);
    fs::write(desk.path("in/a.xmp"), sidecar(1, "CR3")).unwrap();
    desk.library.refocused();
    desk.is_listed(&["in/a.jpg"]);
    let id = desk.id_of("in/a.jpg");
    desk.library.mark(&[id], rate(5));
    desk.all_saved();
    assert_eq!(
        rating_in(&desk.path("in/a.jpg.xmp")),
        Some(Rating::Stars(5))
    );
    fs::write(desk.path("in/a.cr3"), "raw").unwrap();
    desk.library.refocused();
    desk.is_listed(&["in/a.cr3"]);
    desk.until(|library| (library.photos()[0].xmp.rating == rate(1).rating).then_some(()));
    let errors = desk.library.errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    for part in ["a.cr3", "1 star", "a.jpg", "5 stars", "a.jpg.xmp"] {
        assert!(errors[0].contains(part), "{errors:?}");
    }
}

/// A drive can list accents in another form than the note about the work has.
#[test]
fn a_repair_finds_the_rated_photo_under_a_name_in_another_form() {
    let (composed, decomposed) = ("\u{e9}", "e\u{301}");
    let (hook, _, _) = fails_from(1);
    let names = [format!("{composed}.cr3"), format!("{composed}.jpg")];
    let mut desk = Desk::with(&[&names[0], &names[1]], hook);
    let ids = desk.listed(1);
    desk.start(&ids, Order::Rename([(ids[0], "b".into())].into()), false);
    desk.until(|library| library.leftover().map(|_| ()));
    desk.library.refocused();
    let journal = desk.path("journal");
    // As if the app was started again.
    desk.library.shutdown();
    let note = fs::read_to_string(&journal).unwrap();
    assert!(note.contains(composed));
    fs::write(&journal, note.replace(composed, decomposed)).unwrap();
    let (hook, is_failing, repairing) = fails_from(0);
    desk.stops.push(repairing.clone());
    let config = LibraryConfig::new("/does/not/exist".into());
    desk.library = Library::new(config, Arc::new(|| {}));
    desk.library.work_with(journal, tools(hook));
    desk.library.open(desk.path("in"), false);
    desk.until(|library| library.leftover().map(|_| ()));
    desk.listed(2);
    is_failing.store(false, Ordering::SeqCst);
    desk.library.repair_files();
    desk.until(|_| repairing.is_reached().then_some(()));
    let photos = desk.library.photos().iter();
    let left = photos.filter(|photo| photo.primary.to_str().unwrap().contains(composed));
    let left: Vec<_> = left.map(|photo| photo.primary.clone()).collect();
    assert_eq!(left.len(), 1, "{:?}", desk.names("in"));
    assert!(desk.library.is_to_move(&left[0]));
    repairing.open();
    desk.until(|library| library.leftover().is_none().then_some(()));
    desk.listed(1);
    let is_pending = |track: &Track| track.is_pending();
    assert!(!desk.library.ratings.get(&left[0]).is_some_and(is_pending));
}

/// How far a rating is when its photo gets another sidecar.
#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// The sidecar is still being read.
    Held,
    /// It is being written.
    Sent,
    Saved,
    /// The sidecar cannot be read.
    Failed,
    /// The folder is gone, and is back afterwards.
    Away,
    /// Given while the photo waits to be moved or is being moved.
    Frozen,
}

const STATES: [State; 6] = [
    State::Held,
    State::Sent,
    State::Saved,
    State::Failed,
    State::Away,
    State::Frozen,
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    RawComes,
    /// Its sidecar was there before.
    RatedRawComes,
    /// Beside a JPEG and a HEIF.
    RawJoinsTwo,
    /// Its JPEG stays.
    RawGoes,
    JpegGoes,
    Renamed,
    Moved,
    /// The rename fails on the way and is put back.
    PutBack,
    /// It could not be put back, and the user starts the repair.
    Repaired,
}

const EVENTS: [Event; 9] = [
    Event::RawComes,
    Event::RatedRawComes,
    Event::RawJoinsTwo,
    Event::RawGoes,
    Event::JpegGoes,
    Event::Renamed,
    Event::Moved,
    Event::PutBack,
    Event::Repaired,
];

/// What became of a rating of 4 stars.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    /// The photo has it, also after a new start.
    Kept,
    Told,
    Silent,
}

fn end_of(state: State, event: Event) -> End {
    let case = format!("{state:?}, {event:?}");
    let files: &[&str] = match event {
        Event::RawComes | Event::RatedRawComes | Event::RawJoinsTwo => &["a.jpg"],
        _ => &["a.cr3", "a.jpg"],
    };
    let is_run = matches!(event, Event::Renamed | Event::Moved | Event::PutBack);
    // So many names are given before it fails, and the RAW is among them.
    let count = match state {
        State::Failed => 2,
        _ => 1,
    };
    let (is_failing, is_stopping) = (
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
    );
    let working = Stop::default();
    let (fails, stops, stop) = (
        Arc::clone(&is_failing),
        Arc::clone(&is_stopping),
        working.clone(),
    );
    let names = AtomicUsize::new(0);
    let hook = move |moment, _: &Path| {
        if !matches!(moment, Moment::BeforeName | Moment::Step) {
            return Ok(());
        }
        if stops.load(Ordering::SeqCst) {
            stop.wait();
        }
        let is_name = moment == Moment::BeforeName;
        let number = names.fetch_add(usize::from(is_name), Ordering::SeqCst);
        let fails = fails.load(Ordering::SeqCst);
        match event {
            Event::PutBack if is_name && number == count => Err(io::Error::other("failed")),
            Event::Repaired if fails && number >= count => Err(io::Error::other("failed")),
            _ => Ok(()),
        }
    };
    let mut desk = Desk::with(files, Box::new(hook));
    desk.stops.push(working.clone());
    if event == Event::RawJoinsTwo {
        fs::write(desk.path("in/a.heic"), "photo").unwrap();
    }
    match (state, event) {
        (State::Failed, _) => fs::write(desk.path("in/a.xmp"), "<x:xmpmeta").unwrap(),
        (_, Event::RatedRawComes) => fs::write(desk.path("in/a.xmp"), sidecar(1, "CR3")).unwrap(),
        _ => {}
    }
    desk.library.refocused();
    let count = if event == Event::RawJoinsTwo { 2 } else { 1 };
    desk.listed(count);
    if event == Event::Repaired {
        let ids = desk.listed(1);
        desk.start(&ids, Order::Rename([(ids[0], "b".into())].into()), false);
        desk.until(|library| library.leftover().map(|_| ()));
        desk.listed(2);
        desk.until(|library| library.frozen.is_empty().then_some(()));
        is_failing.store(false, Ordering::SeqCst);
    }
    let saving = match state {
        State::Held => Some(desk.stop_store(SaveStep::AfterLoad)),
        State::Sent => Some(desk.stop_store(SaveStep::BeforeCommit)),
        _ => None,
    };
    let photos = desk.library.photos().to_vec();
    // With a pair in two places, each of its files in turn would do; the JPEG is the
    // one that disappears.
    let photo = photos.last().unwrap().clone();
    if state == State::Held {
        desk.library.ratings.reload(&photo.primary);
        desk.library.ratings.load_more();
    }
    let mover = (state == State::Frozen && !is_run && event != Event::Repaired)
        .then(|| desk.library.freeze(std::slice::from_ref(&photo.primary)));
    if state == State::Away {
        fs::rename(desk.path("in"), desk.path("gone")).unwrap();
        desk.library.refocused();
    }
    if state != State::Frozen || mover.is_some() {
        desk.library.mark(&[photo.id], rate(4));
    }
    match state {
        State::Saved => desk.all_saved(),
        State::Held | State::Sent => {
            let saving = saving.clone().unwrap();
            desk.until(|_| saving.is_reached().then_some(()));
        }
        _ => {}
    }
    let folder = if state == State::Away { "gone" } else { "in" };
    match event {
        Event::RawComes | Event::RatedRawComes | Event::RawJoinsTwo => {
            fs::write(desk.path(folder).join("a.cr3"), "raw").unwrap();
        }
        Event::RawGoes => fs::remove_file(desk.path(folder).join("a.cr3")).unwrap(),
        Event::JpegGoes => fs::remove_file(desk.path(folder).join("a.jpg")).unwrap(),
        _ => {}
    }
    if state == State::Away {
        fs::rename(desk.path("gone"), desk.path("in")).unwrap();
    }
    if is_run {
        is_stopping.store(state == State::Frozen, Ordering::SeqCst);
        let ids = [photo.id];
        let order = match event {
            Event::Moved => desk.to_out(How::Move),
            _ => Order::Rename([(photo.id, "b".into())].into()),
        };
        // With the folder just back, it may not work yet, which is told.
        if desk
            .library
            .prepare_files(&ids, order, OnClash::Skip)
            .is_ok()
        {
            let prepared = desk.until(Library::take_prepared);
            if prepared.problem.is_none() && !prepared.plan.units.is_empty() {
                desk.library.run_files(prepared.plan);
                if state == State::Frozen {
                    desk.until(|_| working.is_reached().then_some(()));
                    desk.library.mark(&ids, rate(4));
                }
            }
        }
    } else if event == Event::Repaired {
        is_stopping.store(state == State::Frozen, Ordering::SeqCst);
        desk.library.repair_files();
        if state == State::Frozen {
            desk.until(|_| working.is_reached().then_some(()));
            desk.library.mark(&[photo.id], rate(4));
        }
    } else {
        desk.library.refocused();
        // The scan is over while the rating is still on its way.
        let there: Vec<_> = culler_core::scan(&desk.path("in"), false).unwrap();
        let there: Vec<_> = there.into_iter().map(|photo| photo.primary).collect();
        desk.until(|library| {
            let photos = library.photos().iter().map(|photo| &photo.primary);
            photos.eq(&there).then_some(())
        });
    }
    if let Some(saving) = saving {
        saving.open();
    }
    working.open();
    drop(mover);
    desk.until(|library| {
        let is_over = !library.is_working_on_files() && library.leftover().is_none();
        (is_over && library.frozen.is_empty() && library.pending_saves() == 0).then_some(())
    });
    desk.library.refocused();
    let is_here = event != Event::Moved || !desk.path("out/a.cr3").exists();
    let folder = desk.path(if is_here { "in" } else { "out" });
    let start = Instant::now();
    loop {
        desk.library.poll();
        let photos = culler_core::scan(&folder, false).unwrap();
        let four = rate(4).rating;
        let is_saved = photos
            .iter()
            .any(|photo| rating_in(&photo.sidecar.path) == four);
        let mut shown = desk.library.photos().iter();
        if is_saved && (!is_here || shown.any(|photo| photo.xmp.rating == four)) {
            return End::Kept;
        }
        let is_quiet = desk.library.photos().len() == if is_here { photos.len() } else { 0 }
            && start.elapsed() > Duration::from_millis(500);
        let mut shown = desk.library.photos().iter();
        // The list says what is in the sidecars. The scan does not look whether that
        // of a single photo is for another file.
        let is_right = event == Event::RawGoes
            || desk.library.photos().iter().all(|photo| {
                let mut there = photos.iter();
                let there = there.find(|there| there.primary == photo.primary);
                there.is_some_and(|there| {
                    let is_same = photo.sidecar.path == there.sidecar.path;
                    is_same && photo.xmp.rating == rating_in(&there.sidecar.path)
                })
            });
        let is_told = desk
            .library
            .unsaved()
            .iter()
            .any(|lost| lost.change == rate(4))
            || desk
                .library
                .errors()
                .iter()
                .any(|line| line.contains("4 stars") || line.contains("“a.cr3” is gone"))
            || shown.any(|photo| photo.sidecar_problem.is_some());
        if is_quiet && is_told && is_right {
            return End::Told;
        }
        if start.elapsed() > Duration::from_secs(4) {
            println!(
                "{case}: {:?}, {:?}, {:?}",
                desk.names("in"),
                desk.library.errors(),
                desk.library.notice()
            );
            return End::Silent;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Every state that a rating can be in, with every way in which the sidecar of its
/// photo can change.
#[test]
fn no_rating_is_lost_without_a_word_when_its_photo_gets_another_sidecar() {
    let mut silent = Vec::new();
    for event in EVENTS {
        let ends = STATES.map(|state| (state, end_of(state, event)));
        println!("{event:?}: {ends:?}");
        silent.extend(
            ends.iter()
                .filter(|(_, end)| *end == End::Silent)
                .map(|(state, _)| (*state, event)),
        );
    }
    assert_eq!(silent, []);
}
