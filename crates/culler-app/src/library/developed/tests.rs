//! What happens to a photo while it is developed. The stand-in for the decoder
//! holds the reading of sensor data for a large image until the test lets it go on.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use culler_core::PhotoId;
use culler_core::files::OnClash;
use culler_image::{
    Decoded, Frame, ImageError, Metadata, Modest, PixelBuf, Sensor, SensorBuf, Want,
};
use tempfile::TempDir;

use super::*;
use crate::files::Order;
use crate::jobs::Decoder;
use crate::library::{Arc, ImageState, LibraryConfig};

const SIZE: (u32, u32) = (1200, 800);
const LARGE: Size = Size::Large;
/// The most that is read for a thumbnail, which is not held.
const THUMBNAIL: u32 = 1000;

#[derive(Default)]
struct Held {
    is_open: AtomicBool,
    /// The names of the photos that were read for a large image.
    read: Mutex<Vec<String>>,
}

impl Held {
    fn read(&self) -> Vec<String> {
        self.read.lock().unwrap().clone()
    }

    fn open(&self) {
        self.is_open.store(true, Ordering::SeqCst);
    }
}

fn sensor(level: u16) -> Sensor {
    let (width, height) = (SIZE.0 / 2, SIZE.1 / 2);
    Sensor {
        pixels: SensorBuf {
            width,
            height,
            rgb: vec![level; (width * height * 3) as usize],
        },
        origin: (0, 0),
        reduced: 2,
        neutral_for: None,
        full_size: SIZE,
        orientation: 1,
        multipliers: [1.89, 1.0, 1.535],
        cam_xyz: [
            [0.9396, -0.2598, -0.1207],
            [-0.4408, 1.2296, 0.2369],
            [-0.0505, 0.1575, 0.6077],
        ],
        as_shot: Some((5355.0, 4.8)),
        model: "EOS R5 Mark II".into(),
        lens: String::new(),
    }
}

impl Decoder for Arc<Held> {
    fn metadata(&self, _: &Path) -> Result<Metadata, ImageError> {
        Ok(Metadata {
            camera: "Canon EOS R5 Mark II".into(),
            dimensions: SIZE,
            ..Metadata::default()
        })
    }

    fn image(&self, _: &Path, _: Want) -> Result<Decoded, ImageError> {
        Ok(Decoded {
            pixels: PixelBuf {
                width: 600,
                height: 400,
                rgb: vec![40; 600 * 400 * 3],
            },
            full_size: SIZE,
            orientation: 1,
            as_shot_kelvin: None,
            as_shot_tint: None,
            from_preview: true,
        })
    }

    fn modest_image(&self, path: &Path, want: Want, _: u64) -> Result<Modest, ImageError> {
        self.image(path, want).map(Modest::Image)
    }

    fn sensor_colors(&self, _: &Path) -> Result<Sensor, ImageError> {
        Ok(sensor(0))
    }

    fn sensor_for(&self, path: &Path, edge: u32, neutral: [f32; 3]) -> Result<Sensor, ImageError> {
        if edge > THUMBNAIL {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            self.read.lock().unwrap().push(name);
            while !self.is_open.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(Sensor {
            neutral_for: Some(neutral),
            ..sensor(9000)
        })
    }

    fn sensor_part(&self, path: &Path, _: Frame) -> Result<Sensor, ImageError> {
        self.sensor_for(path, SIZE.0, [1.0; 3])
    }
}

fn sidecar(exposure: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
        xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
        xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:ProcessVersion="15.4"
        crs:HasSettings="True" crs:Exposure2012="{exposure}"/></rdf:RDF></x:xmpmeta>"#
    )
}

/// Edited photos, of which none has been asked for.
struct Bench {
    library: Library,
    held: Arc<Held>,
    folder: TempDir,
    _journal: TempDir,
}

impl Bench {
    fn new(names: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for name in names {
            fs::write(folder.path().join(name).with_extension("cr3"), name).unwrap();
            let xmp = folder.path().join(name).with_extension("xmp");
            fs::write(xmp, sidecar("+0.50")).unwrap();
        }
        let journal = tempfile::tempdir().unwrap();
        let held = Arc::new(Held::default());
        let config = LibraryConfig {
            journal: Some(journal.path().join("moves.jsonl")),
            ..LibraryConfig::new("/does/not/exist".into())
        };
        let decoder = Box::new(Arc::clone(&held));
        let mut library = Library::with_decoder(config, Arc::new(|| {}), decoder);
        library.open(folder.path().to_owned(), false);
        let mut this = Self {
            library,
            held,
            folder,
            _journal: journal,
        };
        this.until("the photos", |library| {
            library.photos().len() == names.len()
        });
        this
    }

    #[track_caller]
    fn until(&mut self, what: &str, mut is_so: impl FnMut(&mut Library) -> bool) {
        let start = Instant::now();
        loop {
            self.library.poll();
            if is_so(&mut self.library) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "no {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn id(&self, name: &str) -> PhotoId {
        let mut photos = self.library.photos().iter();
        let is_it = |photo: &&Photo| photo.primary.file_stem().unwrap() == name;
        photos.find(is_it).expect("no such photo").id
    }

    /// Until the sensor data of the photo in the loupe is being read.
    #[track_caller]
    fn until_reading(&mut self, id: PhotoId) {
        let held = Arc::clone(&self.held);
        self.until("reading", |library| {
            look_at(library, id);
            !held.read().is_empty()
        });
    }

    /// Lets the reading go on, until nothing is left to do.
    #[track_caller]
    fn finish(&mut self) {
        self.held.open();
        self.until("end", |library| !library.is_busy());
        // Whatever was finished last.
        self.library.poll();
    }
}

fn look_at(library: &mut Library, id: PhotoId) -> Option<Arc<PixelBuf>> {
    library.set_priority(Some(id), &[], &[]);
    match library.image(id, LARGE, Look::Edited) {
        ImageState::Ready(image) => Some(image),
        _ => None,
    }
}

#[test]
fn every_pixel_does_not_wait_for_a_development_that_has_begun() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.until_reading(id);
    bench.library.await_full(true);
    bench.finish();
    assert!(!bench.library.is_developed(id, LARGE));
    assert_eq!(bench.library.photos()[0].problem, None);
    // It is only put off.
    bench.library.await_full(false);
    bench.until("developed image", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
}

#[test]
fn zooming_out_again_goes_on_with_the_development() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.until_reading(id);
    bench.library.await_full(true);
    bench.library.await_full(false);
    look_at(&mut bench.library, id);
    bench.finish();
    assert!(bench.library.is_developed(id, LARGE));
    assert_eq!(bench.held.read(), ["a"]);
}

/// In the grid, the details show only the focused photo, and may need its large
/// image.
#[test]
fn only_the_focused_photo_among_thumbnails_is_developed_large() {
    let mut bench = Bench::new(&["a", "b", "c"]);
    let ids = ["a", "b", "c"].map(|name| bench.id(name));
    let held = Arc::clone(&bench.held);
    for (at, &id) in ids.iter().enumerate() {
        bench.until("large image", |library| {
            library.set_priority(Some(id), &ids, &[]);
            library.image(id, LARGE, Look::Edited);
            let is_first_read = at > 0 || !held.read().is_empty();
            library.is_on_its_way(id, LARGE, Look::Developed) && is_first_read
        });
    }
    assert!(!bench.library.is_on_its_way(ids[1], LARGE, Look::Developed));
    bench.finish();
    let developed = ids.map(|id| bench.library.is_developed(id, LARGE));
    assert_eq!(developed, [false, false, true]);
    assert_eq!(bench.held.read(), ["a", "c"]);
}

#[test]
fn compared_photos_are_all_developed_large() {
    let mut bench = Bench::new(&["a", "b", "c"]);
    let ids = ["a", "b", "c"].map(|name| bench.id(name));
    bench.until("large images", |library| {
        library.set_compared(Some(ids[0]), &ids[1..], &ids[1..]);
        for id in ids {
            library.image(id, LARGE, Look::Edited);
        }
        let is_so = |&id: &PhotoId| library.is_on_its_way(id, LARGE, Look::Developed);
        ids.iter().all(is_so)
    });
    // None is asked for again.
    let others = [ids[0], ids[1]];
    bench.library.set_compared(Some(ids[2]), &others, &others);
    bench.finish();
    let developed = ids.map(|id| bench.library.is_developed(id, LARGE));
    assert_eq!(developed, [true; 3]);
}

#[test]
fn edits_changed_while_a_photo_is_developed_are_the_ones_shown() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.until_reading(id);
    let before = bench.library.states[&id].image_revision;
    fs::write(bench.folder.path().join("a.xmp"), sidecar("-1.00")).unwrap();
    bench.library.refocused();
    bench.until("new edits", |library| {
        library.states[&id].image_revision > before
    });
    bench.held.open();
    let mut first = None;
    bench.until("developed image", |library| {
        first = look_at(library, id);
        library.is_developed(id, LARGE)
    });
    bench.finish();
    let last = look_at(&mut bench.library, id);
    assert!(first == last, "the one of the older edits was shown");
    let mut other = Bench::new(&["a"]);
    let id = other.id("a");
    other.held.open();
    other.until("developed image", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
    let brighter = look_at(&mut other.library, id).unwrap();
    assert!(brighter.rgb[1] > last.unwrap().rgb[1] + 10);
}

#[test]
fn a_photo_renamed_while_it_is_developed_is_developed_where_it_is_now() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.until_reading(id);
    let order = Order::Rename(vec![(id, "b".to_owned())]);
    bench
        .library
        .prepare_files(&[id], order, OnClash::Skip)
        .unwrap();
    let mut prepared = None;
    bench.until("plan", |library| {
        prepared = library.take_prepared();
        prepared.is_some()
    });
    bench.library.run_files(prepared.unwrap().plan);
    bench.until("new name", |library| {
        library.photos()[0].primary.ends_with("b.cr3")
    });
    bench.held.open();
    bench.until("developed image", |library| {
        assert!(look_at(library, id).is_some(), "an empty frame");
        library.is_developed(id, LARGE)
    });
    assert_eq!(bench.held.read(), ["a", "b"]);
    assert_eq!(bench.library.photos()[0].problem, None);
}

/// As when it goes to the Trash, which a test must not reach.
#[test]
fn a_photo_that_goes_while_it_is_developed_leaves_nothing() {
    let mut bench = Bench::new(&["a", "b"]);
    let (id, other) = (bench.id("a"), bench.id("b"));
    bench.until_reading(id);
    for name in ["a.cr3", "a.xmp"] {
        fs::remove_file(bench.folder.path().join(name)).unwrap();
    }
    bench.library.refocused();
    bench.until("one photo less", |library| library.photos().len() == 1);
    bench.finish();
    let key = |look| (id, LARGE, look);
    for look in [Look::Edited, Look::Developed] {
        assert_eq!(bench.library.tools.images().revision(key(look)), None);
    }
    assert_eq!(bench.library.photos()[0].id, other);
    assert_eq!(bench.library.photos()[0].problem, None);
}

#[test]
fn the_original_is_shown_while_a_photo_is_developed_and_afterwards() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.until_reading(id);
    let mut original = None;
    let mut look = |library: &mut Library| {
        library.set_priority(Some(id), &[], &[]);
        if let ImageState::Ready(image) = library.image(id, LARGE, Look::Original)
            && library.current_look(id, LARGE, Look::Original).is_some()
        {
            let before = original.get_or_insert(Arc::clone(&image));
            assert!(Arc::ptr_eq(before, &image));
            return true;
        }
        false
    };
    bench.until("original", &mut look);
    bench.held.open();
    bench.until("developed image", |library| {
        assert!(look(library));
        library.is_developed(id, LARGE)
    });
    // Back to the edits.
    assert!(look_at(&mut bench.library, id).is_some());
    assert_eq!(
        bench.library.current_look(id, LARGE, Look::Edited),
        Some(Look::Developed)
    );
    assert_eq!(bench.held.read(), ["a"]);
}

/// The new edits cannot be developed, so nothing else would take its place.
#[test]
fn the_developed_image_of_older_edits_is_given_back() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.held.open();
    bench.until("developed image", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
    bench.held.is_open.store(false, Ordering::SeqCst);
    let before = bench.library.states[&id].image_revision;
    fs::write(bench.folder.path().join("a.xmp"), sidecar("-1.00")).unwrap();
    bench.library.refocused();
    bench.until("new quick image", |library| {
        assert!(look_at(library, id).is_some(), "an empty frame");
        let quick = library.current_look(id, LARGE, Look::Edited);
        library.states[&id].image_revision > before && quick == Some(Look::Edited)
    });
    let key = (id, LARGE, Look::Developed);
    assert_eq!(bench.library.tools.images().revision(key), None);
    bench.held.open();
}
