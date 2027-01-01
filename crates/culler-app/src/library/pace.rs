//! Measures how long somebody waits who goes through photos. To compare two
//! versions of the app, run each of these tests with them in turn, many times,
//! with nothing else to do for the computer. See `limits` for the samples and the
//! commands; here it is `library::pace::zooming_in` and so on.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use culler_core::FileKind;
use culler_image::{
    Decoded, DecoderPool, FileStamp, Frame, ImageError, Measured, Metadata, Modest, Sensor,
    Sharpness, Want,
};
use eframe::egui::{Rect, pos2, vec2};

use super::*;
use crate::jobs::{Decoder, Kept};

/// How often each sample is in the folder.
const COPIES: usize = 4;
/// A screen full of thumbnails.
const PAGE: usize = 40;

fn path(name: &str) -> PathBuf {
    std::env::var_os(name).expect(name).into()
}

struct Viewer {
    library: Library,
}

impl Viewer {
    fn ids(&self, is_wanted: impl Fn(&Photo) -> bool) -> Vec<PhotoId> {
        let photos = self.library.photos().iter();
        let photos = photos.filter(|photo| is_wanted(photo));
        photos.map(|photo| photo.id).collect()
    }

    /// Looks until the images are there, and says how long that took.
    fn wait(&mut self, wanted: &[(PhotoId, Size)]) -> Duration {
        let start = Instant::now();
        loop {
            self.library.poll();
            // As the window does.
            let awaits = wanted.iter().any(|&(id, size)| {
                size == Size::Full && self.library.is_full_missing(id, Look::Edited)
            });
            self.library.await_full(awaits);
            let mut is_done = true;
            for &(id, size) in wanted {
                let image = self.library.image(id, size, Look::Edited);
                match image {
                    ImageState::Ready(_) => {}
                    ImageState::Loading => is_done = false,
                    other => panic!("{size:?}: {other:?}"),
                }
            }
            if is_done && !wanted.is_empty() {
                return start.elapsed();
            }
            assert!(start.elapsed() < Duration::from_secs(60), "too slow");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// A viewer who has just opened a folder and sees the first thumbnails, and how
/// long that took.
fn open() -> (Viewer, tempfile::TempDir, Duration) {
    let cfg = LibraryConfig::new(path("CULLER_DECODER"));
    let pool = DecoderPool::new(cfg.decoder.clone(), cfg.workers);
    open_with(cfg, Box::new(pool))
}

fn open_with(
    cfg: LibraryConfig,
    decoder: Box<dyn Decoder>,
) -> (Viewer, tempfile::TempDir, Duration) {
    let folder = tempfile::tempdir().unwrap();
    for file in std::fs::read_dir(path("CULLER_SAMPLES")).unwrap() {
        let file = file.unwrap().path();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        for copy in 0..COPIES {
            std::fs::copy(&file, folder.path().join(format!("{copy}{name}"))).unwrap();
        }
    }
    let library = Library::with_decoder(cfg, Arc::new(|| {}), decoder);
    let mut viewer = Viewer { library };
    let start = Instant::now();
    viewer.library.open(folder.path().to_owned(), false);
    while !viewer.library.is_listed() {
        viewer.library.poll();
        thread::sleep(Duration::from_millis(1));
    }
    let ids = viewer.ids(|_| true);
    let page: Vec<_> = ids[..PAGE].iter().map(|&id| (id, Size::Grid)).collect();
    viewer
        .library
        .set_priority(None, &ids[..PAGE], &ids[PAGE..]);
    viewer.wait(&page);
    (viewer, folder, start.elapsed())
}

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort();
    println!(
        "{name} {:.1} ms",
        times[times.len() / 2].as_secs_f64() * 1000.0
    );
}

fn is_raf(photo: &Photo) -> bool {
    let extension = photo.primary.extension();
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("raf"))
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn first_page() {
    report("first page", vec![open().2]);
}

/// How long after an edited RAW has been opened its quick image is there, and how
/// long after that it has been developed. The rest of the folder is being worked
/// on.
fn develop(name: &str, is_wanted: impl Fn(&Photo) -> bool) {
    let (mut viewer, _folder, _) = open();
    let mut ids = viewer.ids(|photo| is_wanted(photo) && photo.kind == FileKind::Raw);
    // The first ones may have been developed for the grid.
    ids.reverse();
    let (mut quick, mut developed) = (Vec::new(), Vec::new());
    for id in ids {
        if developed.len() == 6 {
            break;
        }
        viewer.library.set_priority(Some(id), &[], &[]);
        let start = Instant::now();
        let first = viewer.wait(&[(id, Size::Large)]);
        if !viewer.library.awaits_developed(id, Size::Large) {
            continue;
        }
        while viewer.library.awaits_developed(id, Size::Large) {
            viewer.wait(&[(id, Size::Large)]);
            assert!(start.elapsed() < Duration::from_secs(120), "too slow");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(viewer.library.is_developed(id, Size::Large));
        quick.push(first);
        developed.push(start.elapsed());
    }
    report(&format!("{name}, quick"), quick);
    report(&format!("{name}, developed"), developed);
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn developing() {
    develop("edited RAW", |photo| !is_raf(photo));
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn developing_the_largest() {
    develop("largest edited RAW", is_raf);
}

/// From opening a folder until all its thumbnails are there, and until all that can
/// be are developed.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn a_whole_folder() {
    let (mut viewer, _folder, page) = open();
    let start = Instant::now();
    let ids = viewer.ids(|_| true);
    let all: Vec<_> = ids.iter().map(|&id| (id, Size::Grid)).collect();
    let quick = viewer.wait(&all);
    let awaits = |viewer: &Viewer| {
        let mut ids = ids.iter();
        ids.any(|&id| viewer.library.awaits_developed(id, Size::Grid))
    };
    while awaits(&viewer) {
        viewer.wait(&all);
        assert!(start.elapsed() < Duration::from_secs(300), "too slow");
        thread::sleep(Duration::from_millis(1));
    }
    report("whole folder, thumbnails", vec![page + quick]);
    report("whole folder, developed", vec![page + start.elapsed()]);
}

/// Goes to photos that nothing was prepared for, and from there to the next.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn stepping() {
    let (mut viewer, _folder, _) = open();
    let ids = viewer.ids(|_| true);
    let (mut far, mut next) = (Vec::new(), Vec::new());
    for at in (1..ids.len() - 2).step_by(4) {
        for (at, times) in [(at, &mut far), (at + 1, &mut next)] {
            let near = [ids[at + 1], ids[at - 1]];
            viewer.library.set_priority(Some(ids[at]), &[], &near);
            let start = Instant::now();
            for id in near {
                viewer.library.image(id, Size::Large, Look::Edited);
            }
            viewer.wait(&[(ids[at], Size::Large)]);
            times.push(start.elapsed());
            viewer.wait(&near.map(|id| (id, Size::Large)));
        }
    }
    report("far photo", far);
    report("next photo", next);
}

fn zoom(name: &str, count: usize, is_wanted: impl Fn(&Photo) -> bool) {
    let (mut viewer, _folder, _) = open();
    let ids = viewer.ids(is_wanted);
    let mut times = Vec::new();
    for &id in &ids[..count] {
        viewer.library.set_priority(Some(id), &[], &[]);
        viewer.wait(&[(id, Size::Large)]);
        times.push(viewer.wait(&[(id, Size::Full)]));
    }
    report(name, times);
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_in() {
    zoom("zoom", 6, |photo| !is_raf(photo));
}

/// All of these must be developed.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_into_the_largest() {
    zoom("zoom largest", 1, is_raf);
}

/// Zooms in as somebody does who has just seen the photo: its development has
/// begun, `after` that time.
fn zoom_while_developing(name: &str, after: Duration, is_wanted: impl Fn(&Photo) -> bool) {
    let (mut viewer, _folder, _) = open();
    let mut ids = viewer.ids(|photo| is_wanted(photo) && photo.kind == FileKind::Raw);
    ids.reverse();
    let mut times = Vec::new();
    for id in ids {
        if times.len() == 6 {
            break;
        }
        viewer.library.set_priority(Some(id), &[], &[]);
        viewer.wait(&[(id, Size::Large)]);
        let end = Instant::now() + after;
        while Instant::now() < end {
            viewer.wait(&[(id, Size::Large)]);
            thread::sleep(Duration::from_millis(1));
        }
        let task = Task::Image(Size::Large, Look::Developed);
        if viewer.library.tools.queue.contains(id, task) {
            times.push(viewer.wait(&[(id, Size::Full)]));
        }
    }
    report(name, times);
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_in_while_developing() {
    let after = Duration::from_millis(100);
    zoom_while_developing("zoom while developing", after, |photo| !is_raf(photo));
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_into_the_largest_while_developing() {
    let after = Duration::from_millis(300);
    zoom_while_developing("zoom largest while developing", after, is_raf);
}

/// As with "Keep zoom": the neighbors have their large images, and get their full
/// ones after each photo. Both caches are full.
fn zoom_beside_others(name: &str, count: usize, is_wanted: impl Fn(&Photo) -> bool) {
    let (mut viewer, _folder, _) = open();
    let ids = viewer.ids(is_wanted);
    viewer.library.fill_caches();
    let mut times = Vec::new();
    // None is next to one seen before.
    for at in (1..).step_by(3).take(count) {
        let near = [ids[at + 1], ids[at - 1]];
        viewer.library.set_priority(Some(ids[at]), &[], &near);
        viewer.wait(&[ids[at], near[0], near[1]].map(|id| (id, Size::Large)));
        times.push(viewer.wait(&[(ids[at], Size::Full)]));
        viewer.wait(&near.map(|id| (id, Size::Full)));
    }
    report(name, times);
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_in_with_full_caches() {
    zoom_beside_others("zoom with full caches", 6, |photo| !is_raf(photo));
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_into_the_largest_with_full_caches() {
    zoom_beside_others("zoom largest with full caches", 1, is_raf);
}

/// What the workers asked the decoder for, from when to when.
type Calls = Arc<Mutex<Vec<(String, Instant, Option<Instant>)>>>;

/// From zooming into an edited photo until the first pieces are there, and until all
/// are. The large image is there before, as if it was looked at for a moment.
fn zoom_into_pieces(name: &str, is_wanted: impl Fn(&Photo) -> bool) {
    /// In physical pixels.
    const VIEW: (f32, f32) = (2560.0, 1440.0);
    let (mut viewer, _folder, _) = open();
    let ids = viewer.ids(is_wanted);
    for factor in [0.51_f32, 0.71, 1.0] {
        let (mut first, mut all) = (Vec::new(), Vec::new());
        for &id in ids.iter().step_by(COPIES) {
            if !viewer.library.has_pieces(id, Look::Edited) {
                continue;
            }
            viewer.library.set_priority(Some(id), &[], &[]);
            viewer.wait(&[(id, Size::Large)]);
            let start = Instant::now();
            while !viewer.library.is_developed(id, Size::Large) {
                viewer.library.image(id, Size::Large, Look::Edited);
                viewer.library.poll();
                assert!(start.elapsed() < Duration::from_secs(60), "not developed");
                thread::sleep(Duration::from_millis(1));
            }
            let framing = viewer.library.framing(id).expect("no size");
            let (width, height) = framing.shown_size();
            let seen = vec2(
                VIEW.0 / factor / width as f32,
                VIEW.1 / factor / height as f32,
            );
            let seen = Rect::from_center_size(pos2(0.5, 0.5), seen.min(vec2(1.0, 1.0)));
            let by = if factor > 0.7 { 1 } else { 2 };
            let (start, mut is_first) = (Instant::now(), true);
            loop {
                viewer.library.poll();
                let close = viewer.library.pieces(id, seen, by, true);
                assert_eq!(close.shortcoming, None);
                if is_first && !close.pieces.is_empty() {
                    first.push(start.elapsed());
                    is_first = false;
                }
                if close.is_complete {
                    all.push(start.elapsed());
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(60), "too slow");
                thread::sleep(Duration::from_millis(1));
            }
            viewer.library.end_closeups();
            viewer
                .library
                .change_images(|images| images.retain_pieces(|_| false));
        }
        let percent = factor * 100.0;
        report(&format!("{name} at {percent:.0}%, first"), first);
        report(&format!("{name} at {percent:.0}%, all"), all);
    }
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn zooming_into_edited_photos() {
    zoom_into_pieces("pieces of CR3", |photo| !is_raf(photo));
    zoom_into_pieces("pieces of RAF", is_raf);
}

/// With "Keep zoom", as the window does it: the view of the next photo is made once
/// that on screen rests. How long a pan takes that begins just before that, and how
/// long the next photo, if the user goes there as soon as it is being unpacked.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn going_on_with_the_zoom_kept() {
    /// In physical pixels, at 100%.
    const VIEW: (f32, f32) = (5120.0, 2880.0);
    let (mut viewer, _folder, _) = open();
    let ids = viewer.ids(is_raf);
    let (mut whole, mut pan, mut early) = (Vec::new(), Vec::new(), Vec::new());
    // None is next to one seen before.
    for at in (1..ids.len() - 1).step_by(3) {
        let (id, next) = (ids[at], ids[at + 1]);
        let mut look = |id: PhotoId,
                        next: PhotoId,
                        (left, top): (f32, f32),
                        until: &dyn Fn(&Library) -> bool| {
            let start = Instant::now();
            loop {
                let library = &mut viewer.library;
                library.poll();
                library.set_priority(Some(id), &[], &[next]);
                for id in [id, next] {
                    library.image(id, Size::Large, Look::Edited);
                }
                let mut is_whole = false;
                let are_large = [id, next]
                    .iter()
                    .all(|&id| library.is_developed(id, Size::Large));
                if are_large {
                    let (width, height) = library.framing(id).expect("no size").shown_size();
                    let size = vec2(VIEW.0 / width as f32, VIEW.1 / height as f32);
                    let size = size.min(vec2(1.0, 1.0));
                    let seen = Rect::from_min_size(pos2(left, top), size);
                    let close = library.pieces(id, seen, 1, true);
                    is_whole = close.is_complete;
                    if close.is_settled {
                        library.pieces_ahead(next, seen, 1);
                    }
                }
                if is_whole && until(library) {
                    return start.elapsed();
                }
                assert!(start.elapsed() < Duration::from_secs(60), "too slow");
                thread::sleep(Duration::from_millis(1));
            }
        };
        // With the large images and unpacking, which is measured elsewhere.
        look(id, next, (0.1, 0.2), &|_| true);
        whole.push(look(id, next, (0.5, 0.2), &|_| true));
        pan.push(look(id, next, (0.5, 0.35), &|_| true));
        look(id, next, (0.5, 0.35), &|library| {
            library.tools.closeups.get(next).is_some()
        });
        early.push(look(next, id, (0.5, 0.35), &|_| true));
        viewer.library.end_closeups();
    }
    report("zoom kept, most of a view further", whole);
    report("zoom kept, a pan right after that", pan);
    report("zoom kept, next photo while it is unpacked", early);
}

/// The usual decoder, which notes what it is asked for.
struct Noting {
    pool: DecoderPool,
    calls: Calls,
}

impl Noting {
    fn note<T>(&self, what: String, work: impl FnOnce(&DecoderPool) -> T) -> T {
        let at = {
            let mut calls = self.calls.lock().unwrap();
            calls.push((what, Instant::now(), None));
            calls.len() - 1
        };
        let result = work(&self.pool);
        self.calls.lock().unwrap()[at].2 = Some(Instant::now());
        result
    }
}

impl Decoder for Noting {
    fn metadata(&self, path: &Path) -> Result<Metadata, ImageError> {
        self.note("metadata".into(), |pool| pool.metadata(path))
    }

    fn image(&self, path: &Path, want: Want) -> Result<Decoded, ImageError> {
        self.note(format!("{want:?}"), |pool| pool.image(path, want))
    }

    fn modest_image(&self, path: &Path, want: Want, most: u64) -> Result<Modest, ImageError> {
        self.note(format!("{want:?}"), |pool| {
            pool.modest_image(path, want, most)
        })
    }

    fn sensor_colors(&self, path: &Path) -> Result<Sensor, ImageError> {
        self.note("sensor, colors".into(), |pool| pool.sensor_colors(path))
    }

    fn sensor_for(
        &self,
        path: &Path,
        min_edge: u32,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        self.note(format!("sensor for {min_edge}"), |pool| {
            pool.sensor_for(path, min_edge, multipliers, aligns)
        })
    }

    fn sensor_part(
        &self,
        path: &Path,
        part: Frame,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        self.note("sensor, a part".into(), |pool| {
            pool.sensor_part(path, part, multipliers, aligns)
        })
    }

    fn sharpness(&self, path: &Path) -> Result<Sharpness, ImageError> {
        self.note("sharpness".into(), |pool| pool.sharpness(path))
    }

    fn modest_sharpness(&self, path: &Path, most: u64) -> Result<Measured, ImageError> {
        self.note("sharpness".into(), |pool| pool.modest_sharpness(path, most))
    }

    fn kept(&self, path: &Path, stamp: FileStamp) -> Box<dyn Kept> {
        Decoder::kept(&self.pool, path, stamp)
    }
}

/// Where the time goes until every pixel of one of the largest is there: from
/// asking for it to the decoder being asked, which is waiting for other work and
/// for memory, then the decoder, then the rest. Also how long the decoder takes
/// with nothing beside it, and what else it did meanwhile.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn parts_of_zooming_into_the_largest() {
    let cfg = LibraryConfig::new(path("CULLER_DECODER"));
    let new_pool = || DecoderPool::new(cfg.decoder.clone(), cfg.workers);
    let samples = std::fs::read_dir(path("CULLER_SAMPLES")).unwrap();
    let mut samples: Vec<_> = samples.map(|file| file.unwrap().path()).collect();
    samples.retain(|file| {
        let extension = file.extension();
        extension.is_some_and(|extension| extension.eq_ignore_ascii_case("raf"))
    });
    let pool = new_pool();
    let mut alone = Vec::new();
    for file in &samples {
        let start = Instant::now();
        let image = pool.image(file, Want::Full).unwrap();
        alone.push(start.elapsed());
        assert!(!image.from_preview, "this has a JPEG with every pixel");
    }
    drop(pool);
    report("decoder alone", alone);

    let calls = Calls::default();
    let noting = Noting {
        pool: new_pool(),
        calls: Arc::clone(&calls),
    };
    let (mut viewer, _folder, _) = open_with(cfg, Box::new(noting));
    let ids = viewer.ids(is_raf);
    let (mut waiting, mut decoding, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    // Once each, whether they are in the order of their names or of their times.
    for &id in ids.iter().step_by(COPIES) {
        viewer.library.set_priority(Some(id), &[], &[]);
        viewer.wait(&[(id, Size::Large)]);
        let asked = Instant::now();
        viewer.wait(&[(id, Size::Full)]);
        let ready = Instant::now();
        let calls = calls.lock().unwrap().clone();
        let full = calls
            .iter()
            .rev()
            .find(|(what, begun, _)| what == "Full" && *begun >= asked);
        let &(_, begun, ended) = full.expect("nothing was decoded");
        let ended = ended.expect("it is still being decoded");
        waiting.push(begun - asked);
        decoding.push(ended - begun);
        rest.push(ready - ended);
        let seconds = |time: Instant| match time.checked_duration_since(asked) {
            Some(after) => after.as_secs_f64(),
            None => -(asked - time).as_secs_f64(),
        };
        println!(
            "asked at 0, decoder asked at {:.2}, done at {:.2}, shown at {:.2} s. Beside it:",
            seconds(begun),
            seconds(ended),
            seconds(ready)
        );
        for (what, from, to) in &calls {
            if to.is_none_or(|to| to > asked) && *from < ended && *from != begun {
                let to = to.map_or(f64::INFINITY, seconds);
                println!("  {what}: {:.2} to {to:.2}", seconds(*from));
            }
        }
    }
    report("waiting", waiting);
    report("decoder", decoding);
    report("rest", rest);
}
