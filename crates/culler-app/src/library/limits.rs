//! Measures the most memory that the app takes with full caches, in the states
//! in which it does the most. `CULLER_SAMPLES` is a folder with photos of the
//! usual kinds, among them three RAW files from Fujifilm's large sensors, each
//! with edits in a sidecar. `CULLER_DECODER` is a release build of the helper.
//!
//! Run one test at a time, with a release build, since the memory of all tests in
//! one process adds up:
//!
//! ```sh
//! cargo build --release -p culler-app --bin culler-decoder
//! CULLER_SAMPLES=… CULLER_DECODER=…/release/culler-decoder cargo test --release \
//!     -p culler-app --lib library::limits::keeping_the_zoom -- \
//!     --exact --ignored --nocapture
//! ```

use std::fs;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use culler_core::FileKind;
use eframe::egui::{Rect, pos2, vec2};
use tempfile::TempDir;

use super::*;
use crate::bench::{self, sample};
use crate::jobs::{Facts, Made};

/// What the textures of photos and of folder icons may take, which are not there
/// without a window.
const TEXTURES: u64 = 464_000_000;
/// How often each sample is in the folder, so that there is work for a while.
const COPIES: usize = 4;
/// As many thumbnails as the filmstrip asks for at once in a wide window.
const STRIP: usize = 30;

/// A library that shows copies of the samples, with full caches.
struct Full {
    library: Library,
    raws: Vec<PhotoId>,
    /// The three largest, next to each other.
    largest: Vec<PhotoId>,
    /// Thumbnails that are shown beside the photo in the loupe.
    strip: Vec<PhotoId>,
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
        assert!(start.elapsed() < Duration::from_secs(400), "too slow");
        thread::sleep(Duration::from_millis(5));
    }
}

impl Library {
    /// Fills both caches, as if with images of other photos.
    pub(super) fn fill_caches(&mut self) {
        self.tools.cache.fill();
        for photo in 0.. {
            let image = PixelBuf {
                rgb: vec![1; 10_000_000],
                ..PixelBuf::default()
            };
            let id = PhotoId(1_000_000 + photo);
            let before = self.tools.images().used();
            let key = (id, Size::Large, Look::Edited);
            let facts = Facts {
                origin: Origin::File,
                marks: None,
                brightness: None,
                shift: None,
            };
            self.tools
                .change_images(|images| images.insert(key, Arc::new(image), facts, 0));
            if self.tools.images().used() == before {
                break;
            }
        }
    }
}

impl Full {
    fn new() -> Self {
        let folder = copies();
        let mut library = Library::new(LibraryConfig::new(path("CULLER_DECODER")), Arc::new(|| {}));
        library.open(folder.path().to_owned(), false);
        let mut full = Self {
            library,
            raws: Vec::new(),
            largest: Vec::new(),
            strip: Vec::new(),
            _folder: folder,
        };
        until(&mut full.library, |library| {
            library.is_listed()
                && library
                    .photos()
                    .iter()
                    .all(|photo| library.is_read(photo.id))
        });
        // Not sooner: the list drops images of photos that are not in it.
        full.library.fill_caches();
        let mut photos: Vec<_> = full.library.photos().iter().collect();
        photos.sort_by_key(|photo| std::cmp::Reverse(fs::metadata(&photo.primary).unwrap().len()));
        full.raws = photos.iter().map(|photo| photo.id).collect();
        full.largest = full.raws[..3 * COPIES].to_vec();
        for id in &full.largest {
            let metadata = full.library.metadata(*id).expect("no metadata");
            let (width, height) = metadata.dimensions;
            let is_edited = full.library.states[id].recipe.params.is_some();
            assert!(
                width * height > 100_000_000 && is_edited,
                "the three largest samples must have 100 megapixels and edits"
            );
        }
        full
    }
}

/// Whether an image is there, for `Look::Developed` the one developed from the RAW
/// if there will be one. What cannot be made would take no memory.
fn is_there(library: &mut Library, id: PhotoId, size: Size, look: Look) -> bool {
    match library.image(id, size, look) {
        ImageState::Ready(_) => look != Look::Developed || !library.awaits_developed(id, size),
        ImageState::Loading => false,
        other => panic!("{size:?} {look:?}: {other:?}"),
    }
}

/// The part of one of the largest photos on a screen of 5120 x 2880 pixels, with
/// every pixel.
const SEEN: Rect = Rect {
    min: pos2(0.28, 0.33),
    max: pos2(0.72, 0.66),
};

/// Whether all pixels that are seen of a photo are there: as pieces of an edited RAW,
/// else in an image with all of them.
fn is_sharp(library: &mut Library, id: PhotoId, look: Look, seen: Rect) -> bool {
    is_sharp_and_settled(library, id, look, seen).0
}

/// The same, and whether it is time for the neighbors.
fn is_sharp_and_settled(
    library: &mut Library,
    id: PhotoId,
    look: Look,
    seen: Rect,
) -> (bool, bool) {
    if !library.has_pieces(id, look) {
        let is_there = is_there(library, id, Size::Full, look);
        return (is_there, is_there);
    }
    let close = library.pieces(id, seen, 1, true);
    assert_eq!(close.shortcoming, None);
    (close.is_complete, close.is_settled)
}

/// Whether the window would hold back the large images of others for this one.
fn awaits_full(library: &Library, id: PhotoId, look: Look) -> bool {
    !library.has_pieces(id, look) && library.is_full_missing(id, look)
}

/// The most that everything took during `work`.
fn most(name: &str, work: impl FnOnce(&mut Full)) -> u64 {
    let mut full = Full::new();
    let (images, compressed) = {
        let tools = &full.library.tools;
        (tools.images().used(), tools.cache.usage().1)
    };
    assert!(
        images > 1_400_000_000 && compressed > 900_000_000,
        "the caches are not full: {images} and {compressed} bytes"
    );
    let is_done = AtomicBool::new(false);
    let tools = Arc::clone(&full.library.tools);
    let start = Instant::now();
    let (memory, held, used) = thread::scope(|scope| {
        let sampler = scope.spawn(|| {
            let mut most = None;
            while !is_done.load(Ordering::Relaxed) {
                let now = sample().expect("this system does not tell");
                if most
                    .as_ref()
                    .is_none_or(|(most, ..): &(bench::Memory, _, _)| now.total > most.total)
                {
                    let images = tools.images();
                    most = Some((now, images.held(), images.used()));
                }
                thread::sleep(Duration::from_millis(10));
            }
            most.expect("the work took no time")
        });
        // Also if it panics, or this would wait forever.
        let done = std::panic::catch_unwind(AssertUnwindSafe(|| work(&mut full)));
        is_done.store(true, Ordering::Relaxed);
        done.unwrap();
        sampler.join().unwrap()
    });
    let total = memory.total + TEXTURES;
    let megabytes = |bytes: u64| bytes / 1_000_000;
    println!(
        "{name}: {} MB with textures (app {}, of that images {} and those that must stay {}; \
         helpers {}), {:.1?}",
        megabytes(total),
        megabytes(memory.app),
        megabytes(used as u64),
        megabytes(held as u64),
        megabytes(memory.helpers),
        start.elapsed(),
    );
    total
}

/// Steps through the photos in the loupe without waiting for any.
fn stepping(full: &mut Full) {
    let ids = full.raws.clone();
    for at in 1..ids.len() - 1 {
        let near = [ids[at + 1], ids[at - 1]];
        let end = Instant::now() + Duration::from_millis(100);
        until(&mut full.library, |library| {
            library.set_priority(Some(ids[at]), &[], &near);
            for id in [near[0], near[1], ids[at]] {
                is_there(library, id, Size::Large, Look::Edited);
            }
            Instant::now() > end
        });
    }
}

fn thumbnails(library: &mut Library, look: Look) {
    let ids: Vec<_> = library.photos().iter().map(|photo| photo.id).collect();
    until(library, |library| {
        library.set_priority(None, &ids, &[]);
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

/// Shows a photo in the loupe as "Keep zoom" does, until its pixels are all there.
/// If it `waits`, its neighbors have to be ready too, and all of them developed.
fn look_closely(full: &mut Full, at: usize, look: Look, waits: bool) {
    let id = full.largest[at];
    let near = [full.largest[at + 1], full.largest[at - 1]];
    until(&mut full.library, |library| {
        let is_missing = awaits_full(library, id, look);
        library.await_full(is_missing);
        library.set_priority(Some(id), &full.strip, &near);
        let fitted = match look {
            Look::Original => look,
            _ => Look::Developed,
        };
        let mut is_ready = true;
        for id in [near[0], near[1], id] {
            is_ready &= is_there(library, id, Size::Large, fitted);
        }
        for &id in &full.strip {
            is_ready &= is_there(library, id, Size::Grid, fitted);
        }
        let (is_sharp, is_settled) = is_sharp_and_settled(library, id, look, SEEN);
        if is_ready && is_settled {
            for id in near {
                is_ready &= match library.has_pieces(id, look) {
                    true => library.pieces_ahead(id, SEEN, 1),
                    false => is_there(library, id, Size::Full, look),
                };
            }
        }
        is_sharp && (is_ready && is_settled || !waits)
    });
}

/// Goes to the photo after the next one as soon as the next one is being unpacked.
fn jumping(full: &mut Full) {
    for at in [1, 3, 5] {
        look_closely(full, at, Look::Edited, false);
        let (id, next) = (full.largest[at], full.largest[at + 1]);
        let near = [next, full.largest[at - 1]];
        let mut has_begun = false;
        until(&mut full.library, |library| {
            library.set_priority(Some(id), &[], &near);
            for id in [near[0], near[1], id] {
                is_there(library, id, Size::Large, Look::Developed);
            }
            let (_, is_settled) = is_sharp_and_settled(library, id, Look::Edited, SEEN);
            let is_made = is_settled && library.pieces_ahead(next, SEEN, 1);
            has_begun |= library.tools.closeups.has_ahead();
            is_made || has_begun
        });
        assert!(has_begun, "the next photo was not begun ahead");
    }
}

fn zoomed(full: &mut Full, waits: bool) {
    for at in 1..4 {
        look_closely(full, at, Look::Edited, waits);
    }
}

/// Moves over an edited photo, at each place until that and what is around is there.
fn panning(full: &mut Full) {
    look_closely(full, 1, Look::Edited, true);
    let id = full.largest[1];
    for step in 0..12_u8 {
        let by = vec2(f32::from(step) * 0.05 - 0.28, 0.0);
        let end = Instant::now() + Duration::from_millis(500);
        until(&mut full.library, |library| {
            library.set_priority(Some(id), &[], &[]);
            is_sharp(library, id, Look::Edited, SEEN.translate(by)) && Instant::now() > end
        });
    }
}

impl Full {
    /// Shows the filmstrip, which begins with the largest photos.
    fn show_strip(&mut self) {
        self.strip = self.raws.iter().copied().take(STRIP).collect();
    }
}

fn zoomed_in_the_strip(full: &mut Full) {
    full.show_strip();
    zoomed(full, true);
}

/// Steps through the filmstrip with "Keep zoom": first without waiting for any photo,
/// and then from each as soon as its own pixels are there.
fn stepping_zoomed_in_the_strip(full: &mut Full) {
    full.show_strip();
    let ids = full.largest.clone();
    for at in 1..ids.len() - 1 {
        let near = [ids[at + 1], ids[at - 1]];
        let end = Instant::now() + Duration::from_millis(300);
        until(&mut full.library, |library| {
            let is_missing = awaits_full(library, ids[at], Look::Edited);
            library.await_full(is_missing);
            library.set_priority(Some(ids[at]), &full.strip, &near);
            for id in [near[0], near[1], ids[at]] {
                is_there(library, id, Size::Large, Look::Edited);
            }
            for &id in &full.strip {
                is_there(library, id, Size::Grid, Look::Edited);
            }
            is_sharp(library, ids[at], Look::Edited, SEEN);
            Instant::now() > end
        });
    }
    for at in 1..ids.len() - 1 {
        look_closely(full, at, Look::Edited, false);
    }
}

/// Four photos side by side with every pixel.
fn comparing(full: &mut Full, looks: &[Look]) {
    let ids = full.largest[..4].to_vec();
    for &look in looks {
        until(&mut full.library, |library| {
            let awaits = ids.iter().any(|&id| awaits_full(library, id, look));
            library.await_full(awaits);
            library.set_compared(
                Some(ids[1]),
                &[ids[0], ids[2], ids[3]],
                &[ids[0], ids[2], ids[3]],
            );
            let missing = ids.iter().filter(|&&id| {
                let fitted = match look {
                    Look::Original => look,
                    _ => Look::Developed,
                };
                let is_large = is_there(library, id, Size::Large, fitted);
                !(is_large & is_sharp(library, id, look, SEEN))
            });
            missing.count() == 0
        });
    }
}

/// The same while the filter wants to know how sharp all photos are.
fn comparing_and_measuring(full: &mut Full) {
    full.library.measure_sharpness(true);
    comparing(full, &[Look::Edited]);
    // Large pictures of other kinds may have to wait for the memory.
    let ids: Vec<_> = full
        .library
        .photos()
        .iter()
        .filter(|photo| matches!(photo.kind, FileKind::Raw | FileKind::Jpeg))
        .map(|photo| photo.id)
        .collect();
    until(&mut full.library, |library| {
        ids.iter().all(|&id| library.sharpness(id).is_some())
    });
    let states = &full.library.states;
    let is_measured = |id: &&PhotoId| matches!(states[id].sharpness, Some(Ok(_)));
    let measured = ids.iter().filter(is_measured).count();
    assert!(measured > 0, "no sample has a focus point");
}

/// To see what the edits do.
fn switching(full: &mut Full) {
    for look in [Look::Edited, Look::Original, Look::Edited, Look::Original] {
        look_closely(full, 1, look, true);
    }
}

/// From the zoomed loupe back to the thumbnails, which are then developed.
fn back(full: &mut Full) {
    switching(full);
    full.library.await_full(false);
    for look in [Look::Edited, Look::Developed] {
        thumbnails(&mut full.library, look);
    }
}

/// The window is hidden while the images on screen are on their way.
fn hidden(full: &mut Full) {
    let ids = full.largest.clone();
    let near = [ids[2], ids[0]];
    full.library.set_priority(Some(ids[1]), &[], &near);
    // Only what has a quick image is developed.
    until(&mut full.library, |library| {
        library.await_full(true);
        let missing = ids[..3]
            .iter()
            .filter(|&&id| !is_there(library, id, Size::Large, Look::Edited));
        missing.count() == 0
    });
    full.library.await_full(false);
    let before = full.library.tools.images().held();
    let mut wanted = HashSet::new();
    for id in [ids[1], near[0], near[1]] {
        for (size, look) in [(Size::Large, Look::Developed), (Size::Full, Look::Edited)] {
            assert!(!is_there(&mut full.library, id, size, look));
            wanted.insert((id, Task::Image(size, look)));
        }
    }
    let start = Instant::now();
    while full.library.tools.queue.is_busy() {
        assert!(start.elapsed() < Duration::from_secs(100), "too slow");
        thread::sleep(Duration::from_millis(50));
    }
    // Nobody has taken them yet, but they count.
    let held = full.library.tools.images().held();
    let mut bytes = 0;
    for finished in full.library.finished.try_iter() {
        if let Finished::Image { job, result, .. } = finished
            && let Ok(Made::Pixels { image, facts, .. }) = result
        {
            bytes += facts.bytes_with(&image);
            wanted.remove(&(job.photo, job.task));
        }
    }
    assert!(wanted.is_empty(), "not made: {wanted:?}");
    assert_eq!(held, before + bytes);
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

limits! {
    opening_a_folder: opening;
    stepping_through_photos: stepping;
    keeping_the_zoom: |full| zoomed(full, false);
    developing_thumbnails: |full| thumbnails(&mut full.library, Look::Developed);
    developing_with_the_zoom_kept: |full| zoomed(full, true);
    switching_the_look_with_the_zoom_kept: switching;
    zooming_in_the_filmstrip: zoomed_in_the_strip;
    stepping_through_the_filmstrip_with_the_zoom_kept: stepping_zoomed_in_the_strip;
    back_to_the_grid: back;
    a_hidden_window: hidden;
    moving_over_an_edited_photo: panning;
    jumping_over_a_neighbor: jumping;
    comparing_four: |full| comparing(full, &[Look::Edited]);
    comparing_four_while_the_sharpness_is_measured: comparing_and_measuring;
    switching_the_look_of_four: |full| {
        comparing(full, &[Look::Edited, Look::Original, Look::Edited, Look::Original]);
    };
}
