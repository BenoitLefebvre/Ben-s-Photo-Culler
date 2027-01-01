mod sharpness;

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use culler_core::Sidecar;
use culler_xmp::{Change, Rating, XmpData, parse};
use tempfile::TempDir;

use super::*;
use crate::cache;
use crate::files::FileEvent;
use crate::jobs::{Facts, Job, Made, Origin, Recipe, Source};
use crate::moved::{Lot, Moved, Mover};
use crate::sidecars::{SaveStep, SidecarEvent, SidecarStore};
use crate::watch::Changes;

const LIMIT: Duration = Duration::from_secs(60);

fn rate(stars: u8) -> Change {
    Change {
        rating: Some(Rating::Stars(stars)),
        label: None,
    }
}

type MetadataResult = Result<(Arc<Metadata>, Option<XmpData>), Problem>;

/// A library whose finished work is applied only when the test says so.
struct ByHand {
    folder: TempDir,
    library: Library,
    /// Metadata that has been read, but not applied.
    kept: Vec<Finished>,
}

impl ByHand {
    /// Lists `count` photos and loads their sidecars. None has one.
    fn new(count: usize) -> Self {
        Self::with(count, |_| {})
    }

    /// The same, but `prepare` writes something into the folder before.
    fn with(count: usize, prepare: impl Fn(&Path)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        prepare(folder.path());
        for n in 0..count {
            fs::write(folder.path().join(format!("{n:04}.jpg")), "").unwrap();
        }
        let config = LibraryConfig::new("/does/not/exist".into());
        let mut library = Library::new(config, Arc::new(|| {}));
        library.open(folder.path().to_owned(), false);
        let kept = Vec::new();
        let mut this = Self {
            folder,
            library,
            kept,
        };
        this.until(|library| {
            let is_loaded = |state: &State| state.is_answered;
            library.states.len() == count && library.states.values().all(is_loaded)
        });
        this.until_kept(count);
        this
    }

    /// Applies one message, unless it is about metadata or an image.
    fn step(&mut self) {
        match self.library.finished.recv_timeout(LIMIT).expect("no news") {
            metadata @ Finished::Metadata { .. } => self.kept.push(metadata),
            Finished::Image { job, .. } => self.library.tools.queue.received(&job),
            other => {
                self.library.apply(other);
            }
        }
        self.library.ratings.load_more();
    }

    fn until(&mut self, is_so: impl Fn(&Library) -> bool) {
        while !is_so(&self.library) {
            self.step();
        }
    }

    fn until_kept(&mut self, count: usize) {
        while self.kept.len() < count {
            self.step();
        }
    }

    fn ids(&self) -> Vec<PhotoId> {
        self.library.photos.iter().map(|photo| photo.id).collect()
    }

    /// The results of the metadata jobs, but `result` instead of what they are.
    fn metadata(&mut self, result: &MetadataResult) -> Vec<Finished> {
        let kept = self.kept.drain(..).filter_map(|kept| match kept {
            Finished::Metadata { job, .. } => Some(job),
            _ => None,
        });
        let result = |job| Finished::Metadata {
            job,
            result: result.clone(),
        };
        kept.map(result).collect()
    }

    fn on_disk(&self, name: &str) -> Option<Rating> {
        let sidecar = self.folder.path().join(name).with_extension("xmp");
        parse(&fs::read(sidecar).ok()?).unwrap().rating
    }
}

#[test]
fn a_photo_can_be_read_before_its_sidecar() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("a.jpg"), "").unwrap();
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut library = Library::new(config, Arc::new(|| {}));
    library.open(folder.path().to_owned(), false);
    // Both arrive in any order, and are applied with the metadata first.
    let (mut job, mut sidecar) = (None, None);
    while job.is_none() || sidecar.is_none() {
        match library.finished.recv_timeout(LIMIT).expect("no news") {
            Finished::Metadata { job: asked, .. } => job = Some(asked),
            event @ Finished::Sidecar(_) => sidecar = Some(event),
            Finished::Folder { opened, found } => {
                library.apply(Finished::Folder { opened, found });
                library.ratings.load_more();
            }
            _ => {}
        }
    }
    let id = library.photos[0].id;
    assert!(!library.is_read(id));
    let result = Ok((Arc::default(), None));
    let job = job.unwrap();
    library.apply(Finished::Metadata { job, result });
    assert!(library.is_read(id));
    assert_eq!(
        library.sidecar(id),
        Sidecar::Awaited,
        "it may have keywords"
    );
    library.apply(sidecar.unwrap());
    assert_eq!(library.sidecar(id), Sidecar::Known);
}

#[test]
fn another_sidecar_is_still_to_be_read() {
    let mut by_hand = ByHand::new(1);
    let id = by_hand.ids()[0];
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    assert_eq!(by_hand.library.sidecar(id), Sidecar::Known);
    // It turns out to belong to a RAW file.
    let of_other = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
        xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
        xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
        photoshop:SidecarForExtension="CR3"/></rdf:RDF></x:xmpmeta>"#;
    fs::write(by_hand.folder.path().join("0000.xmp"), of_other).unwrap();
    let primary = by_hand.library.photos[0].primary.clone();
    by_hand.library.ratings.reload(&primary);
    by_hand.library.ratings.load_more();
    let mut was_unread = false;
    let own = by_hand.folder.path().join("0000.jpg.xmp");
    loop {
        let sidecar = by_hand.library.sidecar(id);
        assert_ne!(sidecar, Sidecar::Unreadable);
        assert!(by_hand.library.is_read(id), "the camera is still known");
        let has_moved = by_hand.library.photos[0].sidecar.path == own;
        if has_moved && sidecar == Sidecar::Known {
            break;
        }
        was_unread |= has_moved;
        by_hand.step();
    }
    assert!(was_unread);
}

#[test]
fn a_retry_does_not_make_a_sidecar_unknown_again() {
    let sidecar = |folder: &Path| folder.join("0000.xmp");
    let mut by_hand = ByHand::with(1, |folder| {
        fs::write(sidecar(folder), "<x:xmpmeta").unwrap();
    });
    let ids = by_hand.ids();
    let primary = by_hand.library.photos[0].primary.clone();
    let unreadable = |library: &Library| library.sidecar(ids[0]) == Sidecar::Unreadable;
    assert!(unreadable(&by_hand.library));
    by_hand.library.mark(&ids, rate(3));
    assert!(unreadable(&by_hand.library), "while it is asked again");
    while by_hand.library.ratings.get(&primary).unwrap().is_held() {
        assert!(unreadable(&by_hand.library));
        by_hand.step();
    }
    assert!(unreadable(&by_hand.library));
    let empty = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"/>"#;
    fs::write(sidecar(by_hand.folder.path()), empty).unwrap();
    by_hand.library.ratings.reload(&primary);
    by_hand.library.ratings.load_more();
    by_hand.until(|library| library.sidecar(ids[0]) == Sidecar::Known);
}

#[test]
fn one_poll_applies_only_so_much_and_asks_for_another() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    let wake = move || {
        counter.fetch_add(1, Ordering::SeqCst);
    };
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut library = Library::new(config, Arc::new(wake));
    for _ in 0..POLL_COUNT * 2 {
        let nothing = Finished::RetrySidecar(PathBuf::new(), 0);
        library.tools.outbox.send(nothing);
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    library.poll();
    assert!(library.finished.len() >= POLL_COUNT);
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    while !library.finished.is_empty() {
        library.poll();
    }
    library.poll();
    let count = wakes.load(Ordering::SeqCst);
    library.poll();
    assert_eq!(wakes.load(Ordering::SeqCst), count, "nothing is left");
}

#[test]
fn a_folder_is_listed_once_its_own_photos_are_known() {
    let folder = tempfile::tempdir().unwrap();
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut library = Library::new(config, Arc::new(|| {}));
    assert!(!library.is_listed(), "no folder is open");
    for _ in 0..2 {
        library.open(folder.path().to_owned(), false);
        // Late news of the folder before, which count as a change.
        let late = SidecarEvent::Saved {
            path: PathBuf::from("/before/a.xmp"),
            id: PhotoId(0),
            change: 1,
        };
        library.apply(Finished::Sidecar(late));
        library.apply(Finished::Folder {
            opened: library.opened - 1,
            found: Ok(Changes::default()),
        });
        library.apply(Finished::Folder {
            opened: library.opened,
            found: Err("It is gone.".into()),
        });
        assert!(!library.is_listed());
        library.apply(library.finished.recv_timeout(LIMIT).unwrap());
        assert!(library.is_listed());
    }
}

#[test]
fn marks_on_a_whole_folder_walk_the_history_once_at_most() {
    const COUNT: usize = 200;
    let mut by_hand = ByHand::new(COUNT);
    let ids = by_hand.ids();
    let library = &mut by_hand.library;
    // Nothing becomes known by any of these.
    library.mark(&ids, rate(3));
    library.mark(&ids, rate(4));
    library.undo();
    library.undo();
    library.redo();
    assert_eq!(library.history_updates, 0);
    let metadata = by_hand.metadata(&Ok((Arc::default(), None)));
    let library = &mut by_hand.library;
    for result in metadata {
        library.tools.outbox.send(result);
    }
    let mut polls = 0;
    while library
        .photos
        .iter()
        .any(|p| library.states[&p.id].read.is_none())
    {
        library.poll();
        polls += 1;
    }
    assert!(
        (1..=polls).contains(&library.history_updates),
        "{}",
        library.history_updates
    );
    let updates = library.history_updates;
    library.undo();
    library.redo();
    assert_eq!(library.history_updates, updates);
    library.undo();
    assert!(
        library
            .photos
            .iter()
            .all(|p| p.xmp.rating == Some(Rating::Stars(0)))
    );
}

#[test]
fn undo_writes_no_rating_that_nobody_gave() {
    let reason = || "why".to_owned();
    let problems = [
        Problem::Decoder(reason()),
        Problem::Passing(reason()),
        Problem::Away,
    ];
    for (problem, is_reloading) in problems.iter().flat_map(|p| [(p, false), (p, true)]) {
        let mut by_hand = ByHand::new(1);
        let ids = by_hand.ids();
        by_hand.library.mark(&ids, rate(5));
        by_hand.library.mark(&ids, rate(4));
        for result in by_hand.metadata(&Err(problem.clone())) {
            by_hand.library.apply(result);
        }
        by_hand.until(|library| library.pending_saves() == 0);
        assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(4)));
        if is_reloading {
            // Then a change is held although the one before it is saved.
            let primary = by_hand.library.photos[0].primary.clone();
            by_hand.library.ratings.reload(&primary);
        }
        by_hand.library.undo();
        by_hand.library.undo();
        by_hand.until(|library| library.pending_saves() == 0);
        let five = Some(Rating::Stars(5));
        assert_eq!(by_hand.on_disk("0000.jpg"), five, "{problem:?}");
        assert_eq!(by_hand.library.photos[0].xmp.rating, five);
    }
}

const FACTS: Facts = Facts {
    origin: Origin::File,
    marks: None,
    brightness: None,
    shift: None,
};

/// In a view with all three photos zoomed in, and with images of another one.
#[test]
fn room_for_developing_is_not_made_on_screen() {
    let mut by_hand = ByHand::new(4);
    let ids = by_hand.ids();
    let library = &mut by_hand.library;
    // No workers, so that the test says how long something is developed.
    library.tools.queue.close();
    library.tools = Arc::new(Tools {
        queue: Queue::new(8),
        decoder: Box::new(DecoderPool::new("/does/not/exist".into(), 1)),
        cache: Cache::new(1),
        outbox: Arc::clone(&library.tools.outbox),
        images: Mutex::new(Memory::new(1_500_000_000)),
        closeups: Closeups::default(),
    });
    library.set_priority(Some(ids[0]), &ids[1..2], &ids[2..3]);
    // Each counts, but the test itself needs the memory only once.
    let image = |megabytes: usize| {
        Arc::new(PixelBuf {
            rgb: vec![0; megabytes * 1_000_000],
            ..PixelBuf::default()
        })
    };
    let (big, small) = (image(300), image(10));
    let images = [
        (ids[0], Size::Full, &big),
        (ids[0], Size::Large, &small),
        (ids[1], Size::Grid, &small),
        (ids[2], Size::Full, &big),
        (ids[2], Size::Large, &small),
        // Used last, but not to be seen.
        (ids[3], Size::Large, &big),
    ];
    let kept_while = |developing: Option<Size>| {
        // As each frame does.
        for (id, size, _) in &images {
            let _ = library.tools.images().ask((*id, *size, Look::Original));
        }
        for (id, size, image) in &images {
            let key = (*id, *size, Look::Original);
            library
                .tools
                .change_images(|images| images.insert(key, Arc::clone(image), FACTS, 1));
        }
        let place = developing.map(|size| {
            let source = Source {
                path: PathBuf::new(),
                root: Path::new("").into(),
                is_recursive: false,
                size: 0,
                modified: SystemTime::UNIX_EPOCH,
            };
            let job = Job {
                photo: ids[0],
                task: Task::Image(size, Look::Developed),
                revision: 1,
                fill: false,
                source: Arc::new(source),
                recipe: Arc::default(),
                dimensions: None,
                needs: 0,
            };
            library.tools.queue.put(job, true);
            let (job, place) = library.tools.next().unwrap();
            library.tools.queue.received(&job);
            (job, place)
        });
        let kept = images.map(|(id, size, _)| {
            let key = (id, size, Look::Original);
            library.tools.images().get(key).is_some()
        });
        if let Some((job, place)) = place {
            library.tools.queue.done(&job, place);
        }
        kept
    };
    // Those next to it are asked for in every frame too.
    let large = [true, true, true, true, true, false];
    assert_eq!(kept_while(Some(Size::Large)), large);
    assert_eq!(kept_while(Some(Size::Grid)), [true; 6]);
    assert_eq!(kept_while(None), [true; 6]);
}

/// The decoder of this library does not work, so each try ends at once.
#[test]
fn thumbnails_that_gave_way_are_made_again_once() {
    let mut by_hand = ByHand::new(2);
    let ids: [PhotoId; 2] = by_hand.ids().try_into().unwrap();
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    let image = PixelBuf {
        width: 1,
        height: 1,
        rgb: vec![100; 3],
    };
    let library = &mut by_hand.library;
    for id in &ids {
        library.states.get_mut(id).unwrap().is_filled = true;
    }
    // Only the first one has an image to lose.
    let source = Arc::clone(&library.states[&ids[0]].source);
    let key = cache::key(&source, &Recipe::default(), Size::Grid, Look::Original);
    library
        .tools
        .cache
        .store(key, &image, &FACTS, &source, true);
    let filled = |library: &Library| ids.map(|id| library.states[&id].is_filled);
    library.tools.cache.give_way(|| (usize::MAX, true));
    assert_eq!(library.tools.cache.usage().0, 0);
    library.tools.cache.give_way(|| (0, false));
    library.refill();
    assert_eq!(filled(library), [false, true]);
    library.states.get_mut(&ids[0]).unwrap().is_filled = true;
    library.refill();
    assert_eq!(filled(library), [true, true], "it goes round in circles");
}

/// What the queue may finish in another order than usual.
#[test]
fn a_quick_image_and_a_failure_do_not_count_once_a_photo_is_developed() {
    let mut by_hand = ByHand::new(1);
    let id = by_hand.ids()[0];
    let library = &mut by_hand.library;
    let recipe = Recipe {
        params: Some(culler_develop::Params::default()),
        ..Recipe::default()
    };
    library.states.get_mut(&id).unwrap().recipe = Arc::new(recipe);
    let state = &library.states[&id];
    let (revision, source) = (state.image_revision, Arc::clone(&state.source));
    let recipe = Arc::clone(&state.recipe);
    let finished = |look, result| Finished::Image {
        job: Job {
            photo: id,
            task: Task::Image(Size::Large, look),
            revision,
            fill: false,
            source: Arc::clone(&source),
            recipe: Arc::clone(&recipe),
            dimensions: None,
            needs: 0,
        },
        result,
        decoded: true,
    };
    let made = |look| {
        Ok(Made::Pixels {
            image: Arc::new(PixelBuf::default()),
            facts: FACTS,
            look,
        })
    };
    // The quick one is still to come.
    let failure = Err(Problem::Photo("damaged".into()));
    library.apply(finished(Look::Developed, failure));
    assert_eq!(library.photos[0].problem, None);
    library.apply(finished(Look::Developed, made(Look::Developed)));
    library.apply(finished(Look::Edited, made(Look::Edited)));
    let images = library.tools.images();
    assert_eq!(images.revision((id, Size::Large, Look::Edited)), None);
    let developed = images.revision((id, Size::Large, Look::Developed));
    assert_eq!(developed, Some(revision));
}

#[test]
fn compared_photos_keep_every_pixel_if_there_is_room_for_them() {
    let mut by_hand = ByHand::new(3);
    let ids = by_hand.ids();
    let library = &mut by_hand.library;
    let key = |id| (id, Size::Full, Look::Original);
    let image = Arc::new(PixelBuf {
        rgb: vec![0; 300],
        ..PixelBuf::default()
    });
    // They are on screen, so they stay even if there is no room at all.
    library.set_compared(Some(ids[0]), &ids[1..], &ids[1..2]);
    library.tools.change_images(|images| {
        for &id in &ids {
            images.ask(key(id));
            images.insert(key(id), Arc::clone(&image), FACTS, 1);
        }
        images.set_limits(0, 0);
    });
    library.set_compared(Some(ids[0]), &ids[1..], &ids[1..2]);
    let mut images = library.tools.images();
    let kept = ids.iter().map(|&id| images.get(key(id)).is_some());
    assert_eq!(kept.collect::<Vec<_>>(), [true, true, false]);
}

#[test]
fn an_image_that_has_arrived_is_no_longer_on_its_way() {
    let folder = tempfile::tempdir().unwrap();
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut library = Library::new(config, Arc::new(|| {}));
    library.open(folder.path().to_owned(), false);
    let image = Arc::new(PixelBuf {
        rgb: vec![0; 300],
        ..PixelBuf::default()
    });
    library.tools.change_images(|images| images.expect(300));
    assert_eq!(library.tools.images().held(), 300);
    // Also if the photo is gone.
    library.apply(Finished::Image {
        job: Job {
            photo: PhotoId(7),
            task: Task::Image(Size::Full, Look::Original),
            revision: 1,
            fill: false,
            source: Arc::new(Source {
                path: PathBuf::new(),
                root: Path::new("").into(),
                is_recursive: false,
                size: 0,
                modified: SystemTime::UNIX_EPOCH,
            }),
            recipe: Arc::default(),
            dimensions: None,
            needs: 0,
        },
        result: Ok(Made::Pixels {
            image,
            facts: FACTS,
            look: Look::Original,
        }),
        decoded: true,
    });
    assert_eq!(library.tools.images().held(), 0);
}

/// The first two photos swap their names. No file does.
fn swap(by_hand: &mut ByHand) {
    let [a, b] = [0, 1].map(|n| by_hand.library.photos[n].clone());
    let moved = |from: &Photo, to: &Photo| Moved {
        from: from.primary.clone(),
        to: Some(Photo {
            sidecar: to.sidecar.clone(),
            primary: to.primary.clone(),
            ..from.clone()
        }),
    };
    by_hand.lot(vec![moved(&a, &b), moved(&b, &a)]);
}

impl ByHand {
    /// Tells the library of a lot in the open folder.
    fn lot(&mut self, moved: Vec<Moved>) {
        let gate = Arc::clone(&lock(&self.library.shared).gate);
        let mover = self.library.last_mover;
        let kept = Vec::new();
        self.library.apply(Finished::Moved {
            mover,
            gate,
            moved,
            kept,
        });
    }

    fn paths(&self) -> Vec<PathBuf> {
        let photos = self.library.photos.iter();
        photos.map(|photo| photo.primary.clone()).collect()
    }

    /// All photos.
    fn freeze(&mut self) -> Mover {
        self.library.freeze(&self.paths())
    }

    /// Opens a folder, waits until all in it is loaded, and applies metadata
    /// without a rating.
    fn open(&mut self, folder: &Path, count: usize) {
        self.kept.clear();
        self.library.open(folder.to_owned(), false);
        self.until(|library| {
            let is_loaded = |state: &State| state.is_answered;
            library.states.len() == count && library.states.values().all(is_loaded)
        });
        self.until_kept(count);
        for result in self.metadata(&Ok((Arc::default(), None))) {
            self.library.apply(result);
        }
    }

    /// Until then, answers every request for metadata.
    fn until_saved(&mut self) {
        while self.library.pending_saves() > 0 {
            self.step();
            for result in self.metadata(&Ok((Arc::default(), None))) {
                self.library.apply(result);
            }
        }
    }

    /// Whether a rating of the first photo waits for the end of a move, instead
    /// of being saved.
    fn holds(&mut self, stars: u8) -> bool {
        let ids = self.ids();
        self.library.mark(&ids[..1], rate(stars));
        let path = &self.library.photos[0].primary;
        let track = self.library.ratings.get(path).unwrap();
        assert_eq!(self.library.pending_saves(), 1);
        !track.is_sent()
    }

    /// The first photo with another name.
    fn renamed(&self, name: &str) -> Moved {
        let photo = self.library.photos[0].clone();
        let from = photo.primary.clone();
        let to = Photo {
            primary: self.folder.path().join(name),
            ..photo
        };
        Moved { from, to: Some(to) }
    }
}

#[test]
fn results_from_where_a_photo_was_do_not_count() {
    let mut by_hand = ByHand::new(2);
    let ids = by_hand.ids();
    let results = by_hand.metadata(&Ok((Arc::default(), None)));
    let image = |id| {
        let state = &by_hand.library.states[&id];
        Finished::Image {
            job: Job {
                photo: id,
                task: Task::Image(Size::Grid, Look::Edited),
                revision: state.image_revision,
                fill: true,
                source: Arc::clone(&state.source),
                recipe: Arc::clone(&state.recipe),
                dimensions: None,
                needs: 0,
            },
            result: Ok(Made::Unseen),
            decoded: true,
        }
    };
    let images = ids.iter().map(|id| image(*id)).collect::<Vec<_>>();
    swap(&mut by_hand);
    for result in results.into_iter().chain(images) {
        by_hand.library.apply(result);
    }
    for id in &ids {
        assert!(!by_hand.library.is_read(*id));
        assert!(!by_hand.library.states[id].is_filled);
    }
    // Asked for again, at the new place.
    by_hand.until_kept(2);
    for kept in &by_hand.kept {
        let Finished::Metadata { job, .. } = kept else {
            continue;
        };
        let index = by_hand.library.index[&job.photo];
        assert_eq!(job.source.path, by_hand.library.photos[index].primary);
    }
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    assert!(ids.iter().all(|id| by_hand.library.is_read(*id)));
}

#[test]
fn a_photo_that_was_not_moved_after_all_is_read_again_if_in_doubt() {
    let mut by_hand = ByHand::new(2);
    let ids = by_hand.ids();
    let mover = by_hand.freeze();
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    by_hand.library.tools.queue.doubt(ids[0]);
    drop(mover);
    by_hand.until(|library| library.frozen.is_empty());
    // Until then, the earlier metadata stays.
    let is_current = ids
        .iter()
        .map(|id| by_hand.library.states[id].read.is_some());
    assert_eq!(is_current.collect::<Vec<_>>(), [false, true]);
}

/// Each look at the file of such a photo can have found the right one all the same.
#[test]
fn what_was_read_while_work_failed_is_read_again_and_its_images_go() {
    let mut by_hand = ByHand::new(3);
    let ids: [PhotoId; 3] = by_hand.ids().try_into().unwrap();
    // The first one was read before, and the others are being read.
    let results = by_hand.metadata(&Ok((Arc::default(), None))).into_iter();
    let is_first =
        |result: &Finished| matches!(result, Finished::Metadata { job, .. } if job.photo == ids[0]);
    let (before, during): (Vec<_>, Vec<_>) = results.partition(is_first);
    for result in before {
        by_hand.library.apply(result);
    }
    let images =
        [Look::Original, Look::Edited, Look::Developed].map(|look| Task::Image(Size::Grid, look));
    by_hand.until(|library| {
        let mut tasks = images.iter().chain(&[Task::Metadata, Task::Sharpness]);
        !tasks.any(|&task| library.tools.queue.contains(ids[0], task))
    });
    let library = &mut by_hand.library;
    let paths: Vec<_> = library.photos.iter().map(|p| p.primary.clone()).collect();
    let mover = library.freeze(&paths);
    for result in during {
        library.apply(result);
    }
    let image = PixelBuf {
        width: 1,
        height: 1,
        rgb: vec![100; 3],
    };
    let keys = ids.map(|id| {
        let source = Arc::clone(&library.states[&id].source);
        let key = cache::key(&source, &Recipe::default(), Size::Grid, Look::Original);
        let cache = &library.tools.cache;
        cache.store(key, &image, &FACTS, &source, true);
        key
    });
    // The work on the last one did not fail.
    library.apply_file_event(FileEvent::UnitFailed {
        photos: paths[..2].to_vec(),
        reason: "failed".to_owned(),
    });
    drop(mover);
    by_hand.until(|library| library.frozen.is_empty());
    let library = &by_hand.library;
    let is_read = ids.map(|id| library.states[&id].read.is_some());
    assert_eq!(is_read, [true, false, true]);
    let is_kept = keys.map(|key| library.tools.cache.load(&key).is_some());
    assert_eq!(is_kept, [true, false, true]);
}

/// As one that was read while it was still being copied.
#[test]
fn a_doubt_ends_when_the_photo_is_read_again_because_it_changed() {
    let mut by_hand = ByHand::new(1);
    let id = by_hand.ids()[0];
    by_hand.library.tools.queue.doubt(id);
    let mut found = by_hand.library.photos[0].clone();
    found.size += 1;
    by_hand.library.update(id, found);
    assert!(!by_hand.library.tools.queue.is_doubtful(id));
}

/// What a scan finds then can be the photo that has the name for a moment.
#[test]
fn a_doubt_stays_when_a_photo_changes_while_it_moves() {
    let mut by_hand = ByHand::new(1);
    let id = by_hand.ids()[0];
    let _mover = by_hand.freeze();
    by_hand.library.tools.queue.doubt(id);
    let mut found = by_hand.library.photos[0].clone();
    found.size += 1;
    by_hand.library.update(id, found);
    assert!(by_hand.library.tools.queue.is_doubtful(id));
}

#[test]
fn what_was_read_in_doubt_does_not_count_while_a_photo_moves() {
    let mut by_hand = ByHand::new(1);
    let ids = by_hand.ids();
    let mover = by_hand.freeze();
    by_hand.library.tools.queue.doubt(ids[0]);
    // It has the rating of the photo that took the name.
    let embedded = XmpData {
        rating: Some(Rating::Stars(1)),
        ..XmpData::default()
    };
    for result in by_hand.metadata(&Ok((Arc::default(), Some(embedded)))) {
        by_hand.library.apply(result);
    }
    assert!(!by_hand.library.is_read(ids[0]));
    assert_eq!(by_hand.library.photos[0].xmp.rating, None);
    // It is read again when the moves are over.
    drop(mover);
    by_hand.until_kept(1);
}

#[test]
fn a_photo_that_changed_just_before_it_moved_is_read_again() {
    let mut by_hand = ByHand::new(1);
    let id = by_hand.ids()[0];
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    let same = by_hand.renamed("b.jpg");
    by_hand.lot(vec![same]);
    assert!(by_hand.library.states[&id].read.is_some());
    let mut changed = by_hand.renamed("c.jpg");
    changed.to.as_mut().unwrap().size += 1;
    by_hand.lot(vec![changed]);
    assert!(by_hand.library.states[&id].read.is_none());
}

#[test]
fn images_of_every_look_follow_a_photo_that_moves() {
    let mut by_hand = ByHand::new(1);
    let id = by_hand.ids()[0];
    let image = PixelBuf {
        width: 1,
        height: 1,
        rgb: vec![100; 3],
    };
    let keys = |library: &Library| {
        let state = &library.states[&id];
        let key = |look| cache::key(&state.source, &state.recipe, Size::Large, look);
        [Look::Edited, Look::Original, Look::Developed].map(key)
    };
    let source = Arc::clone(&by_hand.library.states[&id].source);
    for key in keys(&by_hand.library) {
        let cache = &by_hand.library.tools.cache;
        cache.store(key, &image, &FACTS, &source, true);
    }
    let moved = by_hand.renamed("b.jpg");
    by_hand.lot(vec![moved]);
    let cache = &by_hand.library.tools.cache;
    assert_eq!(
        keys(&by_hand.library).map(|key| cache.touch(&key)),
        [true; 3]
    );
}

#[test]
fn many_lots_are_sorted_once() {
    let mut by_hand = ByHand::new(3);
    let ids = by_hand.ids();
    let sorts = by_hand.library.sorts;
    let mover = by_hand.library.freeze(&[]);
    for (n, name) in ["z.jpg", "y.jpg"].into_iter().enumerate() {
        let photo = by_hand.library.photos[n].clone();
        let to = Photo {
            primary: by_hand.folder.path().join(name),
            ..photo.clone()
        };
        let unit = |lot: &mut Lot| lot.unit(&[], || vec![(photo.primary, Some(to))]);
        mover.run(unit).unwrap();
    }
    // One leaves the folder.
    let photo = by_hand.library.photos[2].clone();
    let to = Photo {
        primary: "/elsewhere/a.jpg".into(),
        ..photo.clone()
    };
    let unit = |lot: &mut Lot| lot.unit(&[], || vec![(photo.primary, Some(to))]);
    mover.run(unit).unwrap();
    by_hand.library.poll();
    assert_eq!(by_hand.ids(), [ids[1], ids[0]]);
    assert_eq!(by_hand.library.index.len(), 2);
    assert_eq!(by_hand.library.index[&ids[0]], 1);
    assert_eq!(by_hand.library.sorts, sorts + 1);
}

#[test]
fn a_lot_from_before_the_folder_was_opened_makes_it_scan_again() {
    let mut by_hand = ByHand::with(1, |folder| {
        fs::write(folder.join("0000.xmp"), "").unwrap();
    });
    by_hand.library.apply(Finished::Moved {
        mover: 1,
        gate: Arc::default(),
        moved: Vec::new(),
        kept: Vec::new(),
    });
    // A scan that was asked for reads all sidecars again. Nothing else has
    // happened in the folder.
    loop {
        let news = by_hand.library.finished.recv_timeout(LIMIT);
        if let Finished::Folder { found, .. } = news.expect("no scan") {
            assert_eq!(found.unwrap().touched.len(), 1);
            return;
        }
    }
}

#[test]
fn a_photo_waits_for_the_mover_before() {
    let mut by_hand = ByHand::new(1);
    let ids = by_hand.ids();
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    let first = by_hand.freeze();
    let second = by_hand.freeze();
    assert!(by_hand.library.settled(&first));
    assert!(!by_hand.library.settled(&second));
    by_hand.library.mark(&ids, rate(4));
    drop(first);
    by_hand.until(|library| library.settled(&second));
    // What was changed since waits for the second one too.
    assert_eq!(by_hand.on_disk("0000.jpg"), None);
    assert_eq!(by_hand.library.pending_saves(), 1);
    drop(second);
    by_hand.until(|library| library.pending_saves() == 0);
    assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(4)));
}

#[test]
fn a_photo_waits_for_the_mover_before_also_when_listed_again() {
    let mut by_hand = ByHand::new(1);
    let folder = by_hand.folder.path().to_owned();
    let first = by_hand.freeze();
    by_hand.open(&folder, 1);
    let second = by_hand.freeze();
    assert!(!by_hand.library.settled(&second));
    drop(first);
    by_hand.until(|library| library.settled(&second));
    assert!(by_hand.holds(4));
    drop(second);
    by_hand.until(|library| library.pending_saves() == 0);
    assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(4)));
}

#[test]
fn a_photo_can_be_frozen_while_another_folder_is_open() {
    let mut by_hand = ByHand::new(1);
    let folder = by_hand.folder.path().to_owned();
    let elsewhere = tempfile::tempdir().unwrap();
    let paths = by_hand.paths();
    by_hand.open(elsewhere.path(), 0);
    let mover = by_hand.library.freeze(&paths);
    assert!(by_hand.library.settled(&mover));
    by_hand.open(&folder, 1);
    assert!(by_hand.library.settled(&mover));
    assert!(by_hand.holds(4));
    let moved = by_hand.renamed("b.jpg");
    fs::rename(&moved.from, folder.join("b.jpg")).unwrap();
    let mut to = moved.to.unwrap();
    to.sidecar.path = folder.join("b.xmp");
    let photo = vec![(moved.from, Some(to))];
    mover.run(|lot| lot.unit(&[&paths[0]], || photo)).unwrap();
    by_hand.until_saved();
    assert_eq!(by_hand.on_disk("b.jpg"), Some(Rating::Stars(4)));
    assert_eq!(by_hand.on_disk("0000.jpg"), None);
}

#[test]
fn what_was_read_in_doubt_does_not_count_also_when_listed_again() {
    let mut by_hand = ByHand::new(1);
    let folder = by_hand.folder.path().to_owned();
    let mover = by_hand.freeze();
    by_hand.kept.clear();
    by_hand.library.open(folder, false);
    by_hand.until_kept(1);
    let id = by_hand.ids()[0];
    by_hand.library.tools.queue.doubt(id);
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    assert!(!by_hand.library.is_read(id));
    drop(mover);
    by_hand.until_kept(1);
}

#[test]
fn a_new_folder_does_not_wait_for_the_scan_of_the_one_before() {
    let mut by_hand = ByHand::with(1, |folder| {
        fs::create_dir(folder.join("sub")).unwrap();
        fs::write(folder.join("sub/a.jpg"), "").unwrap();
    });
    let gate = Arc::clone(&lock(&by_hand.library.shared).gate);
    // As a scan does that takes long.
    let scan = gate.hold();
    let folder = by_hand.folder.path().join("sub");
    by_hand.open(&folder, 1);
    drop(scan);
}

/// Two photos with 1 and 2 stars in their sidecars. The folder is listed, but
/// no sidecar is asked for yet.
fn just_listed(freeze: impl FnOnce(&mut ByHand)) -> ByHand {
    let mut by_hand = ByHand::with(2, |folder| {
        for (name, stars) in [("0000.xmp", 1), ("0001.xmp", 2)] {
            let sidecar = culler_xmp::apply(None, &rate(stars), "2026", "JPG").unwrap();
            fs::write(folder.join(name), sidecar).unwrap();
        }
    });
    let folder = by_hand.folder.path().to_owned();
    let elsewhere = tempfile::tempdir().unwrap();
    by_hand.open(elsewhere.path(), 0);
    freeze(&mut by_hand);
    by_hand.kept.clear();
    by_hand.library.open(folder, false);
    while by_hand.library.photos.is_empty() {
        let news = by_hand.library.finished.recv_timeout(LIMIT).unwrap();
        by_hand.library.apply(news);
    }
    by_hand
}

/// The photos swap their names, and each sidecar is first read in the middle of
/// that, so that it is the one of the other photo. `before` and `after` run
/// before and after the answer.
fn swap_while_loading(before: impl Fn(&mut ByHand), after: impl Fn(&mut ByHand)) -> ByHand {
    let mut mover = None;
    let mut by_hand = just_listed(|by_hand| {
        let paths = [0, 1].map(|n| by_hand.folder.path().join(format!("{n:04}.jpg")));
        let frozen = by_hand.library.freeze(&paths);
        assert!(by_hand.library.settled(&frozen));
        mover = Some(frozen);
    });
    let mover = mover.unwrap();
    let paths = by_hand.paths();
    let photos = by_hand.library.photos.clone();
    let moved = |from: usize, to: usize| {
        let to = Photo {
            primary: photos[to].primary.clone(),
            sidecar: photos[to].sidecar.clone(),
            ..photos[from].clone()
        };
        (photos[from].primary.clone(), Some(to))
    };
    let aside = by_hand.folder.path().join("aside");
    let (reached, moments) = crossbeam_channel::unbounded();
    let (go_on, orders) = crossbeam_channel::unbounded::<()>();
    let pause = || {
        reached.send(()).unwrap();
        orders.recv().unwrap();
    };
    let swap = || {
        for extension in ["xmp", "jpg"] {
            let [a, b] = [0, 1].map(|n: usize| paths[n].with_extension(extension));
            fs::rename(&a, &aside).unwrap();
            if extension == "jpg" {
                pause();
            }
            fs::rename(&b, &a).unwrap();
            fs::rename(&aside, &b).unwrap();
        }
        pause();
        vec![moved(0, 1), moved(1, 0)]
    };
    let unit = |lot: &mut Lot| lot.unit(&[&paths[0], &paths[1]], swap);
    std::thread::scope(|scope| {
        // As the app does it: within the lot, which no scan can look into. One
        // that did would take the first photo for deleted.
        let work = scope.spawn(|| mover.run(unit).unwrap());
        moments.recv_timeout(LIMIT).unwrap();
        by_hand.library.watch.as_ref().unwrap().rescan();
        std::thread::sleep(Duration::from_millis(20));
        go_on.send(()).unwrap();
        moments.recv_timeout(LIMIT).unwrap();
        before(&mut by_hand);
        by_hand.library.ratings.load_more();
        by_hand.until(|library| library.states.values().all(|state| state.is_answered));
        after(&mut by_hand);
        go_on.send(()).unwrap();
        work.join().unwrap();
    });
    drop(mover);
    by_hand.until(|library| library.frozen.is_empty());
    by_hand.until_saved();
    by_hand
}

#[test]
fn a_sidecar_read_in_the_middle_of_a_move_is_read_again() {
    let by_hand = swap_while_loading(
        |_| {},
        |by_hand| {
            assert_eq!(by_hand.library.photos[0].xmp.rating, Some(Rating::Stars(2)));
            // That is what the other sidecar says, but not its own.
            let ids = by_hand.ids();
            by_hand.library.mark(&ids[..1], rate(2));
        },
    );
    assert_eq!(by_hand.on_disk("0001.jpg"), Some(Rating::Stars(2)));
    assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(2)));
}

fn rate_first(by_hand: &mut ByHand) {
    let ids = by_hand.ids();
    by_hand.library.mark(&ids[..1], rate(5));
}

#[track_caller]
fn assert_undo_finds_one_star(mut by_hand: ByHand, name: &str) {
    assert_eq!(by_hand.on_disk(name), Some(Rating::Stars(5)));
    // As `poll` does.
    by_hand.library.update_history();
    let next = by_hand.library.undo.next_undo().cloned();
    let listed: Vec<_> = (by_hand.library.photos.iter())
        .map(|photo| (photo.id, photo.primary.clone(), photo.xmp.rating))
        .collect();
    let changed = by_hand.library.undo();
    by_hand.until_saved();
    assert_eq!(by_hand.library.notice(), None);
    let now = by_hand.on_disk(name);
    let one = Some(Rating::Stars(1));
    assert_eq!(now, one, "changed {changed:?} by {next:?} of {listed:?}");
}

#[test]
fn undo_does_not_go_back_to_the_rating_of_another_photo() {
    let by_hand = swap_while_loading(rate_first, |_| {});
    assert_undo_finds_one_star(by_hand, "0001.jpg");
}

#[test]
fn metadata_does_not_make_undo_trust_a_sidecar_in_doubt() {
    let by_hand = swap_while_loading(
        |_| {},
        |by_hand| {
            rate_first(by_hand);
            let primary = by_hand.library.photos[0].primary.clone();
            by_hand.library.ratings.set_embedded(&primary, None);
            by_hand.library.apply_sidecar_news();
        },
    );
    assert_undo_finds_one_star(by_hand, "0001.jpg");
}

#[test]
fn undo_knows_the_rating_from_before_one_given_just_before_a_move() {
    let mut by_hand = just_listed(|_| {});
    rate_first(&mut by_hand);
    let paths = by_hand.paths();
    let mover = by_hand.library.freeze(&paths);
    assert!(!by_hand.library.settled(&mover));
    while !by_hand.library.settled(&mover) {
        by_hand.step();
    }
    drop(mover);
    by_hand.until(|library| library.frozen.is_empty());
    by_hand.until_saved();
    assert_undo_finds_one_star(by_hand, "0000.jpg");
}

/// Where undo comes while the rating before it is being saved.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stopped {
    Never,
    HasRead,
    IsReplacing,
}

/// Rates a photo and takes that back while the save is `stopped`, after `seen` of
/// its events. All files get the same time, as on a drive with coarse ones, and
/// have the same size.
fn undo_during_a_save(stopped: Stopped, seen: usize, is_read: bool, has_sidecar: bool) {
    let case = format!("{stopped:?}, {seen}, {is_read}, {has_sidecar}");
    let before = if has_sidecar { 1 } else { 0 };
    let mut by_hand = ByHand::with(1, |folder| {
        if has_sidecar {
            let sidecar = culler_xmp::apply(None, &rate(1), "2026", "JPG").unwrap();
            fs::write(folder.join("0000.xmp"), sidecar).unwrap();
        }
    });
    let (sender, events) = crossbeam_channel::unbounded();
    let outbox = Arc::clone(&by_hand.library.tools.outbox);
    std::thread::spawn(move || {
        for event in events {
            outbox.send(Finished::Sidecar(event));
        }
    });
    let (reached, moments) = crossbeam_channel::unbounded();
    let (go_on, orders) = crossbeam_channel::unbounded::<()>();
    let pause = move |step, path: &Path| {
        let is_replacing = match step {
            SaveStep::BeforeApply => false,
            SaveStep::BeforeCommit => true,
            SaveStep::AfterLoad => return,
        };
        for entry in fs::read_dir(path.parent().unwrap()).unwrap().flatten() {
            let name = entry.file_name();
            if is_replacing && name.to_string_lossy().ends_with(".culler-tmp") {
                let file = fs::File::options().write(true).open(entry.path()).unwrap();
                let time = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
                file.set_modified(time).unwrap();
            }
        }
        let now = match is_replacing {
            false => Stopped::HasRead,
            true => Stopped::IsReplacing,
        };
        if stopped == now {
            let _ = reached.send(());
            // Goes on by itself once the test has let go.
            let _ = orders.recv();
        }
    };
    *by_hand.library.ratings.store() = SidecarStore::with_pause(sender, pause);
    let no_metadata = Ok((Arc::default(), None));
    if is_read {
        for result in by_hand.metadata(&no_metadata) {
            by_hand.library.apply(result);
        }
    }
    let ids = by_hand.ids();
    by_hand.library.mark(&ids, rate(5));
    let is_sent = is_read || has_sidecar;
    if is_sent && stopped != Stopped::Never {
        moments.recv_timeout(LIMIT).expect("no save");
    } else if is_sent {
        for _ in 0..seen {
            by_hand.step();
        }
    }
    by_hand.library.update_history();
    assert_eq!(by_hand.library.undo(), ids, "{case}");
    let shown = by_hand.library.photos[0].xmp.rating;
    assert_eq!(shown.map_or(0, stars), before, "{case}");
    drop(go_on);
    by_hand.until_saved();
    assert_eq!(by_hand.library.notice(), None, "{case}");
    let shown = by_hand.library.photos[0].xmp.rating;
    assert_eq!(shown.map_or(0, stars), before, "{case}");
    let on_disk = by_hand.on_disk("0000.jpg");
    assert_eq!(on_disk.map_or(0, stars), before, "{case}");
}

fn stars(rating: Rating) -> u8 {
    match rating {
        Rating::Stars(stars) => stars,
        other => panic!("{other:?}"),
    }
}

#[test]
fn undo_counts_at_every_moment_of_the_save_before() {
    for is_read in [false, true] {
        for has_sidecar in [false, true] {
            for seen in 0..=2 {
                undo_during_a_save(Stopped::Never, seen, is_read, has_sidecar);
            }
            undo_during_a_save(Stopped::HasRead, 0, is_read, has_sidecar);
            undo_during_a_save(Stopped::IsReplacing, 0, is_read, has_sidecar);
        }
    }
}

/// Else the user would take the rating for undone.
#[test]
fn undo_says_so_if_the_photo_is_not_in_the_list() {
    let mut by_hand = ByHand::new(2);
    for result in by_hand.metadata(&Ok((Arc::default(), None))) {
        by_hand.library.apply(result);
    }
    let ids = by_hand.ids();
    by_hand.library.mark(&ids[..1], rate(5));
    by_hand.until_saved();
    // As an app does that saves in two steps, or the user in the Finder.
    let [photo, aside] = ["0000.jpg", "aside"].map(|name| by_hand.folder.path().join(name));
    fs::rename(&photo, &aside).unwrap();
    by_hand.library.watch.as_ref().unwrap().rescan();
    by_hand.until(|library| library.states.len() == 1);
    assert_eq!(by_hand.library.undo(), []);
    let gone = "“0000.jpg” is not in the list any more, so its rating was not changed.";
    assert_eq!(by_hand.library.notice(), Some(gone));
    assert_eq!(by_hand.library.redo(), []);
    assert_eq!(by_hand.library.notice(), Some(gone));
    // It is back, and nothing is forgotten.
    fs::rename(&aside, &photo).unwrap();
    by_hand.library.watch.as_ref().unwrap().rescan();
    by_hand.until(|library| library.states.len() == 2);
    assert_eq!(by_hand.library.undo(), ids[..1]);
    assert_eq!(by_hand.library.notice(), None);
    by_hand.until_saved();
    assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(0)));
}

/// While a card is being copied, the RAW can come after its JPEG was rated, also
/// while that is being saved.
#[test]
fn undo_reaches_a_jpeg_whose_raw_has_come_since() {
    for is_saved in [true, false] {
        let mut by_hand = ByHand::new(1);
        for result in by_hand.metadata(&Ok((Arc::default(), None))) {
            by_hand.library.apply(result);
        }
        let ids = by_hand.ids();
        by_hand.library.mark(&ids, rate(5));
        if is_saved {
            by_hand.until_saved();
        }
        let raw = by_hand.folder.path().join("0000.cr3");
        fs::write(&raw, "").unwrap();
        by_hand.library.watch.as_ref().unwrap().rescan();
        by_hand.until(|library| library.photos[0].primary == raw);
        assert_eq!(by_hand.ids(), ids);
        by_hand.until_saved();
        assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(5)));
        assert_eq!(by_hand.library.photos[0].xmp.rating, Some(Rating::Stars(5)));
        by_hand.library.update_history();
        assert_eq!(by_hand.library.undo(), ids);
        by_hand.until_saved();
        assert_eq!(by_hand.on_disk("0000.jpg"), Some(Rating::Stars(0)));
        assert!(!by_hand.folder.path().join("0000.jpg.xmp").exists());
    }
}

#[test]
fn a_photo_that_is_gone_is_not_counted_as_changed() {
    let unreadable = |folder: &Path, is_so: bool| {
        let mode = if is_so { 0o000 } else { 0o644 };
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        fs::set_permissions(folder.join("0000.xmp"), mode).unwrap();
    };
    let mut by_hand = ByHand::with(2, |folder| {
        let text = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
            xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
            xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="2"/></rdf:RDF></x:xmpmeta>"#;
        fs::write(folder.join("0000.xmp"), text).unwrap();
        unreadable(folder, true);
    });
    let gone = by_hand.ids()[0];
    by_hand.library.mark(&[gone], rate(4));
    fs::remove_file(by_hand.folder.path().join("0000.jpg")).unwrap();
    by_hand.library.refocused();
    by_hand.until(|library| library.photos.len() == 1);
    assert_eq!(by_hand.library.pending_saves(), 1, "its rating is kept");

    unreadable(by_hand.folder.path(), false);
    assert!(by_hand.library.read_again());
    // The sidecar is read before the scan has ended.
    let (mut is_read, mut scanned) = (false, None);
    while !is_read || scanned.is_none() {
        match by_hand
            .library
            .finished
            .recv_timeout(LIMIT)
            .expect("no news")
        {
            end @ Finished::Scanned { .. } => scanned = Some(end),
            other => {
                is_read |= matches!(&other, Finished::Sidecar(SidecarEvent::Loaded { .. }));
                by_hand.library.apply(other);
            }
        }
        by_hand.library.ratings.load_more();
    }
    by_hand.library.apply(scanned.unwrap());
    while by_hand.library.is_reading_again() {
        by_hand.library.poll();
    }
    assert_eq!(by_hand.library.take_found(), Some(Found::default()));
}
