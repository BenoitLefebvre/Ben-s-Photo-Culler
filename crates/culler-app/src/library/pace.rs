//! Measures how long somebody waits who goes through photos. To compare two
//! versions of the app, run each of these tests with them in turn, many times.

use std::path::PathBuf;
use std::time::{Duration, Instant};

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
            let mut is_done = true;
            for &(id, size) in wanted {
                let image = self.library.image(id, size, Look::Edited);
                is_done &= !matches!(image, ImageState::Loading);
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
