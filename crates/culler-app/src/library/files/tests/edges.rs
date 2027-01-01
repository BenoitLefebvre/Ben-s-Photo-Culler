//! Ratings while a photo gets another sidecar: its files are moved or put right,
//! or a RAW comes beside a JPEG.

use super::*;
use culler_xmp::Label;

use crate::library::track::Track;
use crate::sidecars::{SaveStep, SidecarStore};

pub(super) fn sidecar(stars: u8, extension: &str) -> Vec<u8> {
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
        self.stop_store_at(step, |_| true)
    }

    /// The same, but only for sidecars that `is_it` is true for.
    pub(super) fn stop_store_at(
        &mut self,
        step: SaveStep,
        is_it: impl Fn(&Path) -> bool + Send + Sync + 'static,
    ) -> Stop {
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
        let pause = move |now, path: &Path| {
            if now == step && is_it(path) {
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
        for (is_both, has_sidecar) in [(false, true), (true, true), (false, false), (true, false)] {
            let (hook, is_failing, repairing) = fails_from(count);
            let mut desk = Desk::with(&["a.cr3", "a.jpg"], hook);
            desk.stops.push(repairing.clone());
            if has_sidecar {
                fs::write(desk.path("in/a.xmp"), sidecar(1, "CR3")).unwrap();
            }
            desk.library.refocused();
            desk.until(|library| {
                let stars = has_sidecar.then_some(Rating::Stars(1));
                let photo = library.photos().first()?;
                (photo.xmp.rating == stars).then_some(())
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
#[cfg(target_os = "macos")] // only its drives take both forms of an accent as one name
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

const EVENTS: [Event; 8] = [
    Event::RawComes,
    Event::RawJoinsTwo,
    Event::RawGoes,
    Event::JpegGoes,
    Event::Renamed,
    Event::Moved,
    Event::PutBack,
    Event::Repaired,
];

/// What `a.xmp` says at the start: 1 star, for a file of this type.
#[derive(Debug, Clone, Copy, PartialEq)]
enum First {
    Nothing,
    Jpeg,
    Raw,
}

/// What became of a rating of 4 stars.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    /// The photo has it, also after a new start.
    Kept,
    Told,
    Silent,
}

fn end_of(first: First, state: State, event: Event) -> End {
    let case = format!("{first:?}, {state:?}, {event:?}");
    let files: &[&str] = match event {
        Event::RawComes | Event::RawJoinsTwo => &["a.jpg"],
        _ => &["a.cr3", "a.jpg"],
    };
    let is_run = matches!(event, Event::Renamed | Event::Moved | Event::PutBack);
    // So many names are given before it fails, and the RAW is among them.
    let has_sidecar = first != First::Nothing || state == State::Failed;
    let count = if has_sidecar { 2 } else { 1 };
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
    let content = match (state, first) {
        (State::Failed, _) => Some(b"<x:xmpmeta".to_vec()),
        (_, First::Nothing) => None,
        (_, First::Jpeg) => Some(sidecar(1, "JPG")),
        (_, First::Raw) => Some(sidecar(1, "CR3")),
    };
    if let Some(content) = content {
        fs::write(desk.path("in/a.xmp"), content).unwrap();
    }
    desk.library.refocused();
    let count = if event == Event::RawJoinsTwo { 2 } else { 1 };
    desk.listed(count);
    desk.quiet();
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
    let earlier = match (first, event) {
        // The photo is the RAW by then, with what that had.
        (First::Raw, Event::RawComes) => rate(1).rating,
        _ => photo.xmp.rating,
    };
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
        Event::RawComes | Event::RawJoinsTwo => {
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
    let end = desk.end(event);
    if is_run && end == End::Kept {
        // Its sidecar has gone along, so there is nothing to tell.
        let errors = desk.library.errors();
        assert!(
            !errors.iter().any(|line| line.contains(" had ")),
            "{case}: {errors:?}"
        );
    }
    if end == End::Silent {
        println!(
            "{case}: {:?}, {:?}, {:?}",
            desk.names("in"),
            desk.library.errors(),
            desk.library.notice()
        );
    }
    if end == End::Kept && !desk.undo_and_redo(&case, earlier) {
        return End::Silent;
    }
    end
}

/// What a new start shows for a photo of a scan, which does not look whether the
/// sidecar is for another file.
fn rating_after_start(photo: &Photo) -> Option<Rating> {
    let path = &photo.sidecar.path;
    let data = fs::read(path)
        .ok()
        .and_then(|data| culler_xmp::parse(&data).ok());
    let named = data.and_then(|data| data.sidecar_for_extension);
    let mut files = std::iter::once(&photo.primary).chain(&photo.paired);
    let is_own = named.is_none_or(|named| {
        files.any(|file| file.extension().unwrap().eq_ignore_ascii_case(&named))
    });
    if is_own {
        return rating_in(path);
    }
    let mut name = photo.primary.clone().into_os_string();
    name.push(".xmp");
    rating_in(Path::new(&name))
}

impl Desk {
    /// Nothing is to be read, saved or moved for half a second.
    fn quiet(&mut self) {
        let mut since = Instant::now();
        self.until(|library| {
            let mut photos = library.photos.iter();
            let is_settled = photos.all(|photo| library.ratings.is_settled(&photo.primary));
            let is_busy = library.is_working_on_files() || library.pending_saves() > 0;
            if !is_settled || is_busy {
                since = Instant::now();
            }
            (since.elapsed() > Duration::from_millis(500)).then_some(())
        });
    }

    /// Whether a photo has these stars, in the list and after a new start.
    fn has(&self, rating: Option<Rating>) -> bool {
        let is_out = self.path("out/a.cr3").exists();
        let folder = self.path(if is_out { "out" } else { "in" });
        let photos = culler_core::scan(&folder, false).unwrap();
        let mut saved = photos.iter().map(rating_after_start);
        let mut shown = self.library.photos().iter().map(|photo| photo.xmp.rating);
        let is_same = |now: Option<Rating>| {
            now.unwrap_or(Rating::Stars(0)) == rating.unwrap_or(Rating::Stars(0))
        };
        saved.any(is_same) && (is_out || shown.any(is_same))
    }

    /// What became of the 4 stars, once nothing changes any more.
    fn end(&mut self, event: Event) -> End {
        self.quiet();
        let photos = culler_core::scan(&self.path("in"), false).unwrap();
        let is_right = self.library.photos().iter().all(|photo| {
            let there = photos.iter().find(|there| there.primary == photo.primary);
            there.is_some_and(|there| photo.xmp.rating == rating_after_start(there))
        });
        assert_eq!(self.library.photos().len(), photos.len(), "{event:?}");
        if self.has(rate(4).rating) {
            return End::Kept;
        }
        let library = &self.library;
        let is_told = library.unsaved().iter().any(|lost| lost.change == rate(4))
            || library
                .errors()
                .iter()
                .any(|line| self.finds_four_stars(line))
            || (library.photos().iter()).any(|photo| photo.sidecar_problem.is_some());
        match is_told && is_right {
            true => End::Told,
            false => End::Silent,
        }
    }

    /// Whether a message says of a sidecar that 4 stars are still in it, and they are.
    fn finds_four_stars(&self, line: &str) -> bool {
        line.split("had ").skip(1).any(|had| {
            let Some((marks, place)) = had.split_once(", still to be found in “") else {
                return false;
            };
            let name = place.split('”').next().unwrap();
            let mut folders = vec!["in", "out"];
            if self.library.photos().is_empty() {
                // It has gone there with its photo.
                folders.push(".Trash");
            }
            let mut paths = folders.iter().map(|folder| self.path(folder).join(name));
            let is_there = paths.any(|path| rating_in(&path) == rate(4).rating);
            marks.starts_with("4 stars") && is_there
        })
    }

    /// Takes back the 4 stars, and gives them again. Work on files done since then
    /// comes first. Returns whether both did that or a message says why not.
    fn undo_and_redo(&mut self, case: &str, earlier: Option<Rating>) -> bool {
        let mut is_told = false;
        let mut files = 0;
        while let Some(culler_core::Entry::Files(_)) = self.library.undo.next_undo() {
            self.library.undo();
            self.quiet();
            files += 1;
            if files > 1 {
                println!("{case}: {:?}", self.library.notice());
                return self.library.notice().is_some();
            }
        }
        self.library.undo();
        is_told |= self.library.notice().is_some();
        self.quiet();
        is_told |= self
            .library
            .errors()
            .iter()
            .any(|line| line.contains("1 star "));
        let now: Vec<_> = self
            .library
            .photos()
            .iter()
            .map(|photo| photo.xmp.rating)
            .collect();
        let is_back = is_told || self.has(earlier);
        if !is_back {
            println!(
                "undo, {case}: {now:?} for {earlier:?}, {:?}",
                self.library.errors()
            );
        }
        self.library.redo();
        let is_told = self.library.notice().is_some();
        self.quiet();
        let is_again = is_told || self.has(rate(4).rating);
        if !is_again {
            println!("redo, {case}");
        }
        is_back && is_again
    }
}

/// Every state that a rating can be in, with every way in which the sidecar of its
/// photo can change.
fn check_all(first: First) {
    let mut silent = Vec::new();
    for event in EVENTS {
        let states = STATES.iter().copied();
        // One that cannot be read says nothing.
        let states = states.filter(|state| *state != State::Failed || first == First::Nothing);
        let ends: Vec<_> = states
            .map(|state| (state, end_of(first, state, event)))
            .collect();
        println!("{first:?}, {event:?}: {ends:?}");
        let lost = ends.iter().filter(|(_, end)| *end == End::Silent);
        silent.extend(lost.map(|(state, _)| (*state, event)));
    }
    assert_eq!(silent, []);
}

#[test]
fn no_rating_is_lost_without_a_word_when_its_photo_gets_another_sidecar() {
    check_all(First::Nothing);
}

#[test]
fn no_rating_is_lost_without_a_word_when_the_first_sidecar_names_the_jpeg() {
    check_all(First::Jpeg);
}

#[test]
fn no_rating_is_lost_without_a_word_when_the_first_sidecar_names_the_raw() {
    check_all(First::Raw);
}

impl Desk {
    /// Waits until the only photo has this rating, and returns the only message.
    fn only_error(&mut self, rating: Option<Rating>) -> String {
        self.quiet();
        assert_eq!(self.library.photos()[0].xmp.rating, rating);
        let errors = self.library.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        errors[0].clone()
    }
}

fn names_all(error: &str, parts: &[&str]) {
    for part in parts {
        assert!(error.contains(part), "{part}: {error}");
    }
}

/// `a.xmp` names the JPEG, and the RAW has used it as long as they were a pair.
#[test]
fn a_raw_whose_jpeg_goes_says_that_its_rating_stays_behind() {
    let mut desk = Desk::new(&["a.jpg"]);
    desk.is_listed(&["in/a.jpg"]);
    let id = desk.id_of("in/a.jpg");
    desk.library.mark(&[id], rate(4));
    desk.all_saved();
    fs::write(desk.path("in/a.cr3"), "raw").unwrap();
    desk.library.refocused();
    desk.is_listed(&["in/a.cr3"]);
    desk.quiet();
    assert_eq!(desk.library.photos()[0].xmp.rating, rate(4).rating);
    assert_eq!(desk.library.errors(), [""; 0]);
    fs::remove_file(desk.path("in/a.jpg")).unwrap();
    desk.library.refocused();
    let error = desk.only_error(None);
    names_all(&error, &["“a.cr3”", "no stars", "4 stars", "“a.xmp”"]);
}

#[test]
fn a_raw_whose_jpeg_comes_back_says_that_its_rating_is_in_another_sidecar() {
    let mut desk = Desk::new(&["a.cr3"]);
    fs::write(desk.path("in/a.xmp"), sidecar(1, "JPG")).unwrap();
    desk.library.refocused();
    desk.is_listed(&["in/a.cr3"]);
    let id = desk.id_of("in/a.cr3");
    desk.library.mark(&[id], rate(4));
    desk.all_saved();
    assert_eq!(rating_in(&desk.path("in/a.cr3.xmp")), rate(4).rating);
    fs::write(desk.path("in/a.jpg"), "photo").unwrap();
    desk.library.refocused();
    let error = desk.only_error(rate(1).rating);
    names_all(&error, &["“a.cr3”", "1 star ", "4 stars", "“a.cr3.xmp”"]);
}

#[test]
fn many_photos_with_other_ratings_give_one_message() {
    let names: Vec<_> = (0..40).map(|number| format!("{number:02}.cr3")).collect();
    let mut desk = Desk::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for name in &names {
        let stem = desk.path("in").join(name);
        fs::write(stem.with_extension("xmp"), sidecar(1, "JPG")).unwrap();
    }
    desk.library.refocused();
    desk.listed(40);
    let ids: Vec<_> = desk.library.photos().iter().map(|photo| photo.id).collect();
    desk.library.mark(&ids, rate(4));
    desk.all_saved();
    for name in &names {
        let jpeg = desk.path("in").join(name).with_extension("jpg");
        fs::write(jpeg, "photo").unwrap();
    }
    desk.library.refocused();
    let error = desk.only_error(rate(1).rating);
    names_all(
        &error,
        &["1 star ", "4 stars", ".cr3.xmp", "39 more photos"],
    );
}

/// Both halves of a pair were rated and saved, and only one of them had been moved.
#[test]
fn a_repair_of_a_pair_with_two_ratings_says_which_it_has() {
    let mut orders = Vec::new();
    for (count, first) in [(1, None), (2, Some("CR3")), (2, Some("JPG"))] {
        let (hook, is_failing, repairing) = fails_from(count);
        let mut desk = Desk::with(&["a.cr3", "a.jpg"], hook);
        desk.stops.push(repairing.clone());
        if let Some(extension) = first {
            fs::write(desk.path("in/a.xmp"), sidecar(1, extension)).unwrap();
        }
        desk.library.refocused();
        let ids = desk.listed(1);
        desk.quiet();
        desk.start(&ids, Order::Rename([(ids[0], "b".into())].into()), false);
        desk.until(|library| library.leftover().map(|_| ()));
        desk.library.refocused();
        desk.until(|library| (library.photos().len() == 2).then_some(()));
        desk.until(|library| library.frozen.is_empty().then_some(()));
        let is_raw = |photo: &&Photo| photo.primary.extension().unwrap() == "cr3";
        orders.push(desk.names("in").contains(&"b.jpg".into()));
        let photos = desk.library.photos().to_vec();
        let raw = photos.iter().find(is_raw).unwrap().id;
        let jpeg = photos.iter().find(|photo| !is_raw(photo)).unwrap().id;
        desk.library.mark(&[raw], rate(3));
        desk.library.mark(&[jpeg], rate(4));
        desk.all_saved();
        is_failing.store(false, Ordering::SeqCst);
        repairing.open();
        desk.library.repair_files();
        desk.quiet();
        let errors = desk.library.errors().to_vec();
        let case = format!("{first:?}, {:?}, {errors:?}", desk.names("in"));
        // A new sidecar where one is to be moved to: then the files stay in two places.
        let is_refused = desk.library.leftover().is_some();
        let photos = desk.library.photos();
        assert_eq!(photos.len(), if is_refused { 2 } else { 1 }, "{case}");
        for photo in photos {
            assert_eq!(photo.xmp.rating, rating_in(&photo.sidecar.path), "{case}");
        }
        for given in [3, 4] {
            let mut photos = photos.iter();
            let is_kept = photos.any(|photo| photo.xmp.rating == rate(given).rating);
            let text = format!("{given} stars");
            let is_told = errors.iter().any(|line| line.contains(&text));
            assert!(is_kept || is_told, "{given}, {case}");
        }
        println!("{case}");
    }
    assert!(
        orders.contains(&true) && orders.contains(&false),
        "{orders:?}"
    );
}

/// The RAW was rated and saved. A newer rating of the JPEG goes over that.
#[test]
fn a_raw_that_gets_the_newer_rating_of_its_jpeg_says_what_it_had() {
    let mut desk = Desk::new(&["a.jpg"]);
    fs::write(desk.path("in/a.xmp"), sidecar(2, "CR3")).unwrap();
    desk.library.refocused();
    desk.is_listed(&["in/a.jpg"]);
    let photo = desk.library.photos()[0].clone();
    let mover = desk.library.freeze(std::slice::from_ref(&photo.primary));
    desk.library.mark(&[photo.id], rate(4));
    fs::write(desk.path("in/a.cr3"), "raw").unwrap();
    desk.library.refocused();
    desk.is_listed(&["in/a.cr3"]);
    drop(mover);
    desk.until(|library| library.frozen.is_empty().then_some(()));
    let error = desk.only_error(rate(4).rating);
    assert_eq!(rating_in(&desk.path("in/a.xmp")), rate(4).rating);
    names_all(&error, &["“a.cr3”", "4 stars", "2 stars", "“a.jpg”"]);
}

impl Desk {
    /// A pair with 4 stars in a sidecar that names the JPEG, which goes. Returns when
    /// the list has that, but the other sidecar of the RAW is not read yet.
    fn jpeg_has_gone(&mut self) -> PhotoId {
        fs::write(self.path("in/a.xmp"), sidecar(4, "JPG")).unwrap();
        self.library.refocused();
        self.quiet();
        assert_eq!(self.library.photos()[0].xmp.rating, rate(4).rating);
        fs::remove_file(self.path("in/a.jpg")).unwrap();
        self.library.refocused();
        self.until(|library| library.photos()[0].paired.is_empty().then_some(()));
        assert_eq!(self.library.errors(), [""; 0]);
        self.library.photos()[0].id
    }
}

const LEFT_BEHIND: [&str; 4] = [
    "“a.cr3”",
    "no stars",
    "4 stars",
    "still to be found in “a.xmp”",
];

#[test]
fn a_rating_left_behind_is_told_also_in_another_folder() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    desk.jpeg_has_gone();
    let out = desk.path("out");
    desk.library.open(out, false);
    let error = desk.until(|library| library.errors().first().cloned());
    names_all(&error, &LEFT_BEHIND);
    // Nothing of the folder before stays.
    desk.until(|library| library.ratings.photos().next().is_none().then_some(()));
}

#[test]
fn a_photo_that_is_gone_is_not_compared() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    desk.jpeg_has_gone();
    fs::remove_file(desk.path("in/a.cr3")).unwrap();
    desk.library.ratings.unlist(&desk.path("in/a.cr3"), true);
    desk.library.refocused();
    desk.is_listed(&[]);
    desk.quiet();
    assert_eq!(desk.library.errors(), [""; 0]);
    assert!(desk.library.ratings.photos().next().is_none());
}

#[test]
fn a_rating_left_behind_is_told_also_when_the_app_closes() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    desk.jpeg_has_gone();
    assert!(desk.library.shutdown());
    let told = desk.library.told_at_end().to_vec();
    assert_eq!(told.len(), 1, "{told:?}");
    names_all(&told[0], &LEFT_BEHIND);
}

/// The other comparison waits for a drive that never answers.
#[test]
fn a_rating_left_behind_is_told_at_the_end_although_another_is_not_compared() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg", "b.cr3", "b.jpg"]);
    for name in ["in/a.xmp", "in/b.xmp"] {
        fs::write(desk.path(name), sidecar(4, "JPG")).unwrap();
    }
    desk.library.refocused();
    desk.quiet();
    let stop = {
        // Either can be read first.
        let count = AtomicUsize::new(0);
        desk.stop_store_at(SaveStep::AfterLoad, move |path| {
            let is_own = path.to_str().unwrap().ends_with(".cr3.xmp");
            is_own && count.fetch_add(1, Ordering::SeqCst) == 1
        })
    };
    for name in ["in/a.jpg", "in/b.jpg"] {
        fs::remove_file(desk.path(name)).unwrap();
    }
    desk.library.refocused();
    desk.until(|_| stop.is_reached().then_some(()));
    let photos = ["a", "b"].map(|name| (name, desk.path(&format!("in/{name}.cr3"))));
    let first = desk.until(|library| {
        let mut photos = photos.iter();
        let read = photos.find(|(_, photo)| library.ratings.is_settled(photo));
        read.map(|(name, _)| *name)
    });
    assert_eq!(desk.library.errors(), [""; 0]);
    let limits = (Duration::from_millis(500), Duration::from_millis(500));
    desk.library.shutdown_limits = limits;
    desk.library.shutdown();
    let told = desk.library.told_at_end().to_vec();
    assert_eq!(told.len(), 1, "{told:?}");
    let (photo, sidecar) = (format!("“{first}.cr3”"), format!("“{first}.xmp”"));
    names_all(&told[0], &[&photo, "no stars", "4 stars", &sidecar]);
}

/// The user has changed the rating, so a message would tell nothing new.
#[test]
fn a_rating_given_before_the_other_sidecar_is_read_gives_no_message() {
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    let id = desk.jpeg_has_gone();
    let (photo, own) = (desk.path("in/a.cr3"), desk.path("in/a.cr3.xmp"));
    desk.until(|library| (library.ratings.get(&photo)?.path == own).then_some(()));
    desk.library.mark(&[id], rate(2));
    desk.quiet();
    assert_eq!(rating_in(&desk.path("in/a.cr3.xmp")), rate(2).rating);
    assert_eq!(desk.library.errors(), [""; 0]);
}

#[test]
fn a_label_that_was_removed_and_is_back_says_so() {
    let label = |label: Option<Label>| Change {
        rating: None,
        label: Some(label),
    };
    let mut desk = Desk::new(&["a.cr3", "a.jpg"]);
    let red = culler_xmp::apply(None, &label(Some(Label::Red)), "2026", "CR3").unwrap();
    fs::write(desk.path("in/a.cr3.xmp"), red).unwrap();
    fs::write(desk.path("in/a.xmp"), sidecar(4, "JPG")).unwrap();
    desk.library.refocused();
    desk.quiet();
    let id = desk.id_of("in/a.cr3");
    desk.library.mark(&[id], rate(0));
    desk.library.mark(&[id], label(Some(Label::Blue)));
    desk.all_saved();
    desk.library.mark(&[id], label(None));
    desk.all_saved();
    fs::remove_file(desk.path("in/a.jpg")).unwrap();
    desk.library.refocused();
    let error = desk.only_error(None);
    assert_eq!(desk.library.photos()[0].xmp.label, Some(Label::Red));
    names_all(&error, &["“a.cr3”", "Red", "no label", "“a.xmp”"]);
}

/// Fails from the step with this number on.
struct Steps {
    /// `usize::MAX` for none.
    failing: AtomicUsize,
    count: AtomicUsize,
}

impl Steps {
    fn new() -> (Arc<Self>, Box<Hook>) {
        let steps = Arc::new(Self {
            failing: AtomicUsize::new(usize::MAX),
            count: AtomicUsize::new(0),
        });
        let now = Arc::clone(&steps);
        let hook = move |moment, _: &Path| {
            if moment != Moment::Step {
                return Ok(());
            }
            let number = now.count.fetch_add(1, Ordering::SeqCst);
            match number >= now.failing.load(Ordering::SeqCst) {
                true => Err(io::Error::other("failed")),
                false => Ok(()),
            }
        };
        (steps, Box::new(hook))
    }

    fn fail_from(&self, number: usize) {
        self.count.store(0, Ordering::SeqCst);
        self.failing.store(number, Ordering::SeqCst);
    }
}

impl Desk {
    /// The file that must hold the 4 stars is the sidecar of the photo in the list, or
    /// if there is none, of the photo in the Trash. With its files in two places, it can
    /// also be the sidecar that the message about them names. Else a message says where
    /// they are, or that they are not saved.
    fn check_four(&mut self, case: &str) {
        self.quiet();
        let is_listed = self.has(rate(4).rating);
        let photos = culler_core::scan(&self.path(".Trash"), false).unwrap_or_default();
        let is_in_trash = self.library.photos().is_empty()
            && (photos.iter()).any(|photo| rating_after_start(photo) == rate(4).rating);
        // With its files in two places, it is the sidecar that the message names.
        let left = self.library.leftover().unwrap_or_default().join(" ");
        let is_named = ["in/a.xmp", ".Trash/a.xmp"].iter().any(|name| {
            let path = self.path(name);
            left.contains(&format!("a.xmp is at {}", path.display()))
                && rating_in(&path) == rate(4).rating
        });
        // For when undo brings it back, or for the next start.
        let note = || fs::read_to_string(self.path("held-ratings.json")).unwrap_or_default();
        let trashed = noted(".Trash/a.cr3");
        let is_noted = || note().contains(&trashed) && note().contains(r#""stars": 4"#);
        let start = Instant::now();
        while self.library.photos().is_empty()
            && !is_in_trash
            && !is_noted()
            && start.elapsed() < Duration::from_secs(1)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let library = &self.library;
        let is_unsaved = library.unsaved().iter().any(|lost| lost.change == rate(4));
        let is_told = library
            .errors()
            .iter()
            .any(|line| self.finds_four_stars(line));
        assert!(
            is_listed || is_in_trash || is_noted() || is_named || is_unsaved || is_told,
            "{case}: {:?}, {:?}, {:?}, {:?}",
            self.names("in"),
            self.names(".Trash"),
            library.errors(),
            library.notice()
        );
    }
}

/// The Trash and its undo fail after some of the files, and the repair follows. The
/// photo is rated before all that, or what is left of it in between.
fn check_halves(first: First) {
    let mut halves = 0;
    for failing in 0..4 {
        for (is_undo, is_between) in [(false, false), (true, false), (false, true), (true, true)] {
            let case = format!("{first:?}, {failing}, {is_undo}, {is_between}");
            let (steps, hook) = Steps::new();
            let mut desk = Desk::with(&["a.cr3", "a.jpg"], hook);
            if first != First::Nothing {
                let extension = if first == First::Jpeg { "JPG" } else { "CR3" };
                fs::write(desk.path("in/a.xmp"), sidecar(1, extension)).unwrap();
            }
            desk.library.refocused();
            desk.listed(1);
            desk.quiet();
            let ids = desk.listed(1);
            if !is_between {
                desk.library.mark(&ids, rate(4));
            }
            if is_undo {
                desk.run(&ids, Order::Trash);
                assert_eq!(desk.names("in"), [""; 0], "{case}");
            }
            steps.fail_from(failing);
            if is_undo {
                desk.undo();
            } else {
                desk.run(&ids, Order::Trash);
            }
            desk.library.refocused();
            desk.quiet();
            let left = desk
                .names("in")
                .iter()
                .filter(|name| !name.ends_with("xmp"))
                .count();
            halves += usize::from(left == 1);
            let photos: Vec<_> = desk.library.photos().iter().map(|photo| photo.id).collect();
            let is_rated = !is_between || !photos.is_empty();
            if is_between {
                desk.library.mark(&photos, rate(4));
                desk.all_saved();
            }
            if is_rated {
                desk.check_four(&case);
            }
            steps.fail_from(usize::MAX);
            desk.library.refocused();
            desk.library.repair_files();
            desk.quiet();
            if is_rated {
                desk.check_four(&format!("{case}, repaired"));
            }
            if !is_undo && desk.names("in").is_empty() {
                desk.undo();
                desk.library.refocused();
                desk.quiet();
                desk.listed(1);
                if is_rated {
                    desk.check_four(&format!("{case}, undone"));
                }
            }
        }
    }
    assert!(halves > 0);
}

#[test]
fn a_pair_that_goes_half_to_the_trash_or_half_back_keeps_its_rating() {
    check_halves(First::Nothing);
}

#[test]
fn a_pair_whose_sidecar_names_the_jpeg_keeps_its_rating_in_the_trash() {
    check_halves(First::Jpeg);
}

#[test]
fn a_pair_whose_sidecar_names_the_raw_keeps_its_rating_in_the_trash() {
    check_halves(First::Raw);
}

/// The photo is rated while its files are on the way to the Trash and back.
#[test]
fn a_rating_given_on_the_way_to_the_trash_or_back_is_kept_or_told() {
    for is_undo in [false, true] {
        for is_half in [false, true] {
            let stop = Stop::default();
            let is_on = Arc::new(AtomicBool::new(false));
            let (waits, on) = (stop.clone(), Arc::clone(&is_on));
            let steps = AtomicUsize::new(0);
            let hook = move |moment, _: &Path| {
                if moment == Moment::Step && on.load(Ordering::SeqCst) {
                    let number = steps.fetch_add(1, Ordering::SeqCst);
                    if number == 1 {
                        waits.wait();
                        if is_half {
                            return Err(io::Error::other("failed"));
                        }
                    }
                }
                Ok(())
            };
            let mut desk = Desk::with(&["a.cr3", "a.jpg"], Box::new(hook));
            desk.stops.push(stop.clone());
            let ids = desk.listed(1);
            if is_undo {
                desk.run(&ids, Order::Trash);
            }
            is_on.store(true, Ordering::SeqCst);
            if is_undo {
                desk.library.undo();
            } else {
                desk.start(&ids, Order::Trash, false);
            }
            desk.until(|_| stop.is_reached().then_some(()));
            let listed: Vec<_> = desk.library.photos().iter().map(|photo| photo.id).collect();
            desk.library.mark(&listed, rate(4));
            stop.open();
            desk.idle();
            desk.library.refocused();
            if !listed.is_empty() {
                desk.check_four(&format!("{is_undo}, {is_half}"));
            }
        }
    }
}

/// An order to move photos comes while the repair waits for a rating or goes on.
#[test]
fn a_photo_that_is_dropped_on_a_folder_during_a_repair_keeps_its_rating() {
    for is_early in [false, true] {
        let (hook, is_failing, repairing) = fails_from(1);
        let mut desk = Desk::with(&["a.cr3", "a.jpg", "c.cr3"], hook);
        desk.stops.push(repairing.clone());
        let ids = desk.listed(2);
        desk.start(
            &ids[..1],
            Order::Rename([(ids[0], "b".into())].into()),
            false,
        );
        desk.until(|library| library.leftover().map(|_| ()));
        desk.library.refocused();
        desk.until(|library| (library.photos().len() == 3).then_some(()));
        desk.quiet();
        is_failing.store(false, Ordering::SeqCst);
        let ids: Vec<_> = desk.library.photos().iter().map(|photo| photo.id).collect();
        if is_early {
            desk.library.mark(&ids, rate(4));
        }
        desk.library.repair_files();
        if !is_early {
            desk.until(|_| repairing.is_reached().then_some(()));
            desk.library.mark(&ids, rate(4));
        }
        let out = desk.to_out(How::Move);
        let refused = desk.library.prepare_files(&ids, out, OnClash::Skip);
        assert!(
            refused
                .unwrap_err()
                .starts_with(crate::library::PUT_RIGHT_FIRST)
        );
        repairing.open();
        desk.quiet();
        let is_solved = desk.library.leftover().is_none();
        if is_solved {
            let ids: Vec<_> = desk.library.photos().iter().map(|photo| photo.id).collect();
            assert_eq!(ids.len(), 2);
            let outcome = desk.run(&ids, desk.to_out(How::Move));
            assert_eq!(outcome.failed, []);
            desk.quiet();
        }
        let folder = desk.path(if is_solved { "out" } else { "in" });
        for photo in culler_core::scan(&folder, false).unwrap() {
            let rating = rating_after_start(&photo);
            let is_told = desk
                .library
                .unsaved()
                .iter()
                .any(|lost| lost.change == rate(4));
            assert!(
                rating == rate(4).rating || is_told,
                "{is_early}, {photo:?}: {:?}",
                desk.library.errors()
            );
        }
    }
}

/// The Finder or another app has the files.
#[test]
fn a_repair_waits_for_photos_that_are_dragged_out() {
    let (hook, is_failing, repairing) = fails_from(1);
    let mut desk = Desk::with(&["a.cr3", "a.jpg"], hook);
    desk.stops.push(repairing.clone());
    let ids = desk.listed(1);
    desk.start(&ids, Order::Rename([(ids[0], "b".into())].into()), false);
    desk.until(|library| library.leftover().map(|_| ()));
    desk.library.refocused();
    desk.listed(2);
    desk.quiet();
    is_failing.store(false, Ordering::SeqCst);
    let file = desk.library.photos()[0].primary.clone();
    desk.library.keep_in_place(vec![[file].into()]);
    desk.library.repair_files();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(300) {
        desk.library.poll();
        assert!(!repairing.is_reached(), "it did not wait");
        std::thread::sleep(Duration::from_millis(1));
    }
    desk.library.keep_in_place(Vec::new());
    repairing.open();
    desk.until(|library| library.leftover().is_none().then_some(()));
    desk.listed(1);
}

/// Nobody says any more when the other app is done with them.
#[test]
fn the_app_ends_at_once_while_a_repair_waits_for_another_app() {
    let (hook, is_failing, repairing) = fails_from(1);
    let mut desk = Desk::with(&["a.cr3", "a.jpg"], hook);
    desk.stops.push(repairing.clone());
    let ids = desk.listed(1);
    desk.start(&ids, Order::Rename([(ids[0], "b".into())].into()), false);
    desk.until(|library| library.leftover().map(|_| ()));
    desk.library.refocused();
    desk.listed(2);
    desk.quiet();
    is_failing.store(false, Ordering::SeqCst);
    let before = desk.names("in");
    let file = desk.library.photos()[0].primary.clone();
    desk.library.keep_in_place(vec![[file].into()]);
    desk.library.repair_files();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(300) {
        desk.library.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    desk.library.shutdown_limits = (Duration::from_secs(20), Duration::from_secs(20));
    let start = Instant::now();
    desk.library.shutdown();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(!repairing.is_reached());
    assert_eq!(desk.names("in"), before);
    assert!(desk.path("journal").exists());
}

/// A JPEG goes to where the RAW of the same name is. Each keeps its own rating.
#[test]
fn a_jpeg_moved_beside_its_raw_and_back_keeps_its_rating() {
    for on_clash in [OnClash::Skip, OnClash::Suffix] {
        let mut desk = Desk::new(&[]);
        fs::write(desk.path("in/a.jpg"), "photo a.jpg").unwrap();
        fs::write(desk.path("in/a.xmp"), sidecar(4, "JPG")).unwrap();
        fs::write(desk.path("out/a.cr3"), "photo a.cr3").unwrap();
        fs::write(desk.path("out/a.xmp"), sidecar(2, "CR3")).unwrap();
        desk.library.refocused();
        let ids = desk.listed(1);
        desk.quiet();
        let order = desk.to_out(How::Move);
        desk.library.prepare_files(&ids, order, on_clash).unwrap();
        let prepared = desk.until(Library::take_prepared);
        let is_moved = !prepared.plan.units.is_empty();
        assert_eq!(is_moved, on_clash == OnClash::Suffix, "{prepared:?}");
        if is_moved {
            desk.library.run_files(prepared.plan);
            desk.until(Library::take_outcome);
            assert_eq!(desk.names("in"), [""; 0]);
            let photos = culler_core::scan(&desk.path("out"), false).unwrap();
            assert_eq!(photos.len(), 2, "{photos:?}");
            for photo in photos {
                let is_raw = fs::read_to_string(&photo.primary).unwrap() == "photo a.cr3";
                let stars = if is_raw { 2 } else { 4 };
                assert_eq!(rating_after_start(&photo), rate(stars).rating);
            }
            desk.undo();
        }
        desk.library.refocused();
        desk.listed(1);
        desk.quiet();
        assert_eq!(desk.names("in"), ["a.jpg", "a.xmp"]);
        assert_eq!(desk.names("out"), ["a.cr3", "a.xmp"]);
        assert_eq!(desk.rating_of("in/a.jpg"), rate(4).rating);
        assert_eq!(desk.rating_of("out/a.cr3"), rate(2).rating);
        assert_eq!(desk.library.photos()[0].xmp.rating, rate(4).rating);
        assert_eq!(desk.library.errors(), [""; 0]);
    }
}

/// The list still has the photo at its old place.
#[test]
fn a_rating_right_after_its_folder_got_its_name_is_kept_or_told() {
    for follows in [false, true] {
        let mut desk = Desk::new(&[]);
        let folder = desk.path("in/New folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a.cr3"), "photo").unwrap();
        desk.library.open(desk.path("in"), true);
        let ids = desk.listed(1);
        desk.quiet();
        let named = Order::NameFolder {
            folder: folder.clone(),
            name: "Web".into(),
        };
        desk.library.prepare_folder(named).unwrap();
        let prepared = desk.until(Library::take_prepared_folder);
        desk.library.run_files(prepared.plan);
        // Without a look at the folder in between.
        desk.until(|library| (!library.is_working_on_files()).then_some(()));
        if follows {
            for change in desk.library.take_folder_changes() {
                desk.library.follow_folder(&change);
            }
        }
        desk.library.mark(&ids, rate(4));
        desk.library.refocused();
        desk.is_listed(&["in/Web/a.cr3"]);
        desk.quiet();
        let rating = desk.rating_of("in/Web/a.cr3");
        let is_told = desk.library.unsaved().iter().any(|it| it.change == rate(4))
            && !desk.library.errors().is_empty();
        println!("{follows}: {rating:?}, {:?}", desk.library.errors());
        assert!(rating == rate(4).rating || is_told, "{follows}");
        assert_eq!(desk.library.photos()[0].xmp.rating, rating, "{follows}");
        assert!(!folder.exists(), "{follows}");
    }
}

/// A folder that was just made gets its name while a rating of a photo that was put
/// into it is still to be saved. Then both are undone.
#[test]
fn a_rating_in_a_folder_that_gets_its_name_is_kept_or_told() {
    for step in [
        None,
        Some(SaveStep::BeforeCommit),
        Some(SaveStep::AfterLoad),
    ] {
        let mut desk = Desk::new(&[]);
        let folder = desk.path("in/New folder");
        let made = Order::NewFolder {
            parent: desk.path("in"),
        };
        desk.library.prepare_folder(made).unwrap();
        let prepared = desk.until(Library::take_prepared_folder);
        desk.library.run_files(prepared.plan);
        desk.until(Library::take_outcome);
        fs::write(folder.join("a.cr3"), "photo").unwrap();
        desk.library.open(desk.path("in"), true);
        let ids = desk.listed(1);
        desk.quiet();
        let saving = step.map(|step| desk.stop_store(step));
        if step == Some(SaveStep::AfterLoad) {
            let photo = desk.library.photos()[0].primary.clone();
            desk.library.ratings.reload(&photo);
            desk.library.ratings.load_more();
        }
        desk.library.mark(&ids, rate(4));
        let named = Order::NameFolder {
            folder: folder.clone(),
            name: "Web".into(),
        };
        desk.library.prepare_folder(named).unwrap();
        let prepared = desk.until(Library::take_prepared_folder);
        desk.library.run_files(prepared.plan);
        desk.until(Library::take_outcome);
        for change in desk.library.take_folder_changes() {
            desk.library.follow_folder(&change);
        }
        if let Some(saving) = saving {
            saving.open();
        }
        // Windows gives a folder no other name while a file in it is open,
        // as the one of the save that waits. The app says so, the photo and
        // its rating stay, and the name is given once the save is done.
        let refused = "“New folder” was not named: the file or its folder is read-only or locked.";
        if cfg!(windows) && desk.library.errors().iter().any(|error| error == refused) {
            assert!(step.is_some());
            desk.library.refocused();
            desk.is_listed(&["in/New folder/a.cr3"]);
            desk.quiet();
            assert_eq!(fs::read(folder.join("a.cr3")).unwrap(), b"photo");
            assert_eq!(desk.rating_of("in/New folder/a.cr3"), rate(4).rating);
            desk.library.dismiss_errors();
            let named = Order::NameFolder {
                folder: folder.clone(),
                name: "Web".into(),
            };
            desk.library.prepare_folder(named).unwrap();
            let prepared = desk.until(Library::take_prepared_folder);
            desk.library.run_files(prepared.plan);
            desk.until(Library::take_outcome);
            for change in desk.library.take_folder_changes() {
                desk.library.follow_folder(&change);
            }
            assert_eq!(desk.library.errors(), Vec::<String>::new());
        }
        desk.library.refocused();
        desk.is_listed(&["in/Web/a.cr3"]);
        desk.quiet();
        let is_told = |desk: &Desk| desk.library.unsaved().iter().any(|it| it.change == rate(4));
        let rating = desk.rating_of("in/Web/a.cr3");
        println!("{step:?}: {rating:?}, {:?}", desk.library.errors());
        assert!(rating == rate(4).rating || is_told(&desk), "{step:?}");
        assert_eq!(desk.library.photos()[0].xmp.rating, rating, "{step:?}");
        let is_in_folder =
            |desk: &Desk| desk.path("in/Web/a.cr3").exists() || folder.join("a.cr3").exists();
        desk.undo();
        desk.library.refocused();
        desk.listed(1);
        assert!(is_in_folder(&desk), "{step:?}");
    }
}
