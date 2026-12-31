//! Measures the most memory that the app takes with full caches, in the states
//! in which it does the most.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use super::*;
use crate::bench::Sampler;

/// What the textures of photos and of folder icons may take, which are not there
/// without a window.
const TEXTURES: u64 = 464_000_000;
/// How often each sample is in the folder, so that there is work for a while.
const COPIES: usize = 4;

/// A library that shows copies of the samples, with full caches.
struct Full {
    library: Library,
    raws: Vec<PhotoId>,
    /// The three largest, next to each other.
    largest: Vec<PhotoId>,
    _folder: TempDir,
}

fn path(name: &str) -> PathBuf {
    std::env::var_os(name).expect(name).into()
}

fn copies() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    for file in fs::read_dir(path("CULLER_SAMPLES")).unwrap() {
        let file = file.unwrap().path();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        for copy in 0..COPIES {
            fs::copy(&file, folder.path().join(format!("{copy}{name}"))).unwrap();
        }
    }
    folder
}

fn until(library: &mut Library, mut is_so: impl FnMut(&mut Library) -> bool) {
    let start = Instant::now();
    loop {
        library.poll();
        if is_so(library) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(100), "too slow");
        thread::sleep(Duration::from_millis(5));
    }
}

impl Full {
    fn new() -> Self {
        let folder = copies();
        let mut library = Library::new(LibraryConfig::new(path("CULLER_DECODER")), Arc::new(|| {}));
        library.tools.cache.fill();
        library.open(folder.path().to_owned(), false);
        // Nothing is on screen yet.
        for photo in 0.. {
            let image = PixelBuf {
                rgb: vec![1; 10_000_000],
                ..PixelBuf::default()
            };
            let id = PhotoId(1_000_000 + photo);
            let before = library.tools.images().used();
            let key = (id, Size::Large, Look::Edited);
            library
                .tools
                .change_images(|images| images.insert(key, Arc::new(image), 0));
            if library.tools.images().used() == before {
                break;
            }
        }
        let mut full = Self {
            library,
            raws: Vec::new(),
            largest: Vec::new(),
            _folder: folder,
        };
        until(&mut full.library, |library| {
            library.is_listed()
                && library
                    .photos()
                    .iter()
                    .all(|photo| library.is_read(photo.id))
        });
        let mut photos: Vec<_> = full.library.photos().iter().collect();
        photos.sort_by_key(|photo| std::cmp::Reverse(fs::metadata(&photo.primary).unwrap().len()));
        full.raws = photos.iter().map(|photo| photo.id).collect();
        full.largest = full.raws[..3 * COPIES].to_vec();
        full
    }
}

fn is_there(library: &mut Library, id: PhotoId, size: Size, look: Look) -> bool {
    !matches!(library.image(id, size, look), ImageState::Loading)
}

/// The most that everything took during `work`.
fn most(name: &str, work: impl FnOnce(&mut Full)) -> u64 {
    let mut full = Full::new();
    let sampler = Sampler::start();
    let start = Instant::now();
    work(&mut full);
    let time = start.elapsed();
    let most = sampler.finish().expect("this system does not tell");
    let total = most.total + TEXTURES;
    println!(
        "{name}: {} MB with textures (app {}, helpers {}), {:.1?}; {:?} compressed, {} decoded",
        total / 1_000_000,
        most.app / 1_000_000,
        most.helpers / 1_000_000,
        time,
        full.library.compressed(),
        full.library.tools.images().used() / 1_000_000,
    );
    total
}

/// Steps through the photos in the loupe without waiting for any.
fn stepping(full: &mut Full) {
    let ids = full.raws.clone();
    for at in 1..ids.len() - 1 {
        let near = [ids[at + 1], ids[at - 1]];
        full.library.set_priority(Some(ids[at]), &[], &near);
        let end = Instant::now() + Duration::from_millis(100);
        until(&mut full.library, |library| {
            for id in [near[0], near[1], ids[at]] {
                is_there(library, id, Size::Large, Look::Edited);
            }
            Instant::now() > end
        });
    }
}

fn thumbnails(library: &mut Library, look: Look) {
    let ids: Vec<_> = library.photos().iter().map(|photo| photo.id).collect();
    library.set_priority(None, &ids, &[]);
    until(library, |library| {
        let waiting = |&&id: &&PhotoId| !is_there(library, id, Size::Grid, look);
        !ids.is_empty() && ids.iter().filter(waiting).count() == 0
    });
}

/// A folder of which nothing is known yet.
fn opening(full: &mut Full) {
    let folder = copies();
    full.library.open(folder.path().to_owned(), false);
    until(&mut full.library, |library| library.is_listed());
    thumbnails(&mut full.library, Look::Edited);
}

/// Asks for what the loupe shows with "Keep zoom". True once all is there.
fn look_closely(library: &mut Library, id: PhotoId, near: [PhotoId; 2], look: Look) -> bool {
    let mut is_done = true;
    for id in [near[0], near[1], id] {
        is_done &= is_there(library, id, Size::Large, look);
    }
    let is_sharp = is_there(library, id, Size::Full, Look::Edited);
    if is_sharp {
        for id in near {
            is_done &= is_there(library, id, Size::Full, Look::Edited);
        }
    }
    is_done && is_sharp
}

fn zoomed(full: &mut Full, look: Look) {
    let ids = full.largest.clone();
    for at in 1..4 {
        let near = [ids[at + 1], ids[at - 1]];
        full.library.set_priority(Some(ids[at]), &[], &near);
        until(&mut full.library, |library| {
            look_closely(library, ids[at], near, look)
        });
    }
}

/// The window is hidden while the images on screen are on their way.
fn hidden(full: &mut Full) {
    let ids = full.largest.clone();
    let near = [ids[2], ids[0]];
    full.library.set_priority(Some(ids[1]), &[], &near);
    for id in [ids[1], near[0], near[1]] {
        is_there(&mut full.library, id, Size::Large, Look::Developed);
        is_there(&mut full.library, id, Size::Full, Look::Edited);
    }
    thread::sleep(Duration::from_secs(40));
}

macro_rules! limits {
    ($($name:ident: $work:expr;)*) => {$(
        #[test]
        #[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
        fn $name() {
            assert!(most(stringify!($name), $work) < 4_000_000_000);
        }
    )*};
}

// To be run one at a time: the memory of all tests in one process adds up.
limits! {
    opening_a_folder: opening;
    stepping_through_photos: stepping;
    keeping_the_zoom: |full| zoomed(full, Look::Edited);
    developing_thumbnails: |full| thumbnails(&mut full.library, Look::Developed);
    developing_with_the_zoom_kept: |full| zoomed(full, Look::Developed);
    a_hidden_window: hidden;
}
