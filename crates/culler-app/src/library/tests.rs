use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use culler_core::Sidecar;
use culler_xmp::{Change, Rating, XmpData, parse};
use tempfile::TempDir;

use super::*;
use crate::jobs::{Job, Made, Source};
use crate::sidecars::SidecarEvent;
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
            Finished::Image { .. } => {}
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
                .change_images(|images| images.insert(key, Arc::clone(image), 1));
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
        },
        result: Ok(Made::Pixels {
            image,
            look: Look::Original,
        }),
        decoded: true,
    });
    assert_eq!(library.tools.images().held(), 0);
}
