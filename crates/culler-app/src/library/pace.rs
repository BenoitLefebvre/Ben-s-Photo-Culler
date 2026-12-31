//! Measures how long somebody waits who goes through photos. To compare two
//! versions of the app, run each of these tests with them in turn, many times,
//! with nothing else to do for the computer. See `limits` for the samples and the
//! commands; here it is `library::pace::zooming_in` and so on.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use culler_core::FileKind;

use super::*;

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
    let folder = tempfile::tempdir().unwrap();
    for file in std::fs::read_dir(path("CULLER_SAMPLES")).unwrap() {
        let file = file.unwrap().path();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        for copy in 0..COPIES {
            std::fs::copy(&file, folder.path().join(format!("{copy}{name}"))).unwrap();
        }
    }
    let library = Library::new(LibraryConfig::new(path("CULLER_DECODER")), Arc::new(|| {}));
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
