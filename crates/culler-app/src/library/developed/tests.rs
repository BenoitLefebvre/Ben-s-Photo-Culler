//! What happens to a photo while it is developed. The stand-in for the decoder
//! holds the reading of sensor data for a large image until the test lets it go on.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use culler_core::PhotoId;
use culler_core::files::OnClash;
use culler_image::{
    ColorShift, Curve, Decoded, FileStamp, FocusArea, Frame, ImageError, KeepError, Measured,
    Metadata, Modest, PixelBuf, Sensor, SensorBuf, Sharpness, Want,
};
use culler_xmp::{Change, Rating};
use eframe::egui;
use tempfile::TempDir;

use std::collections::HashSet;

use super::*;
use crate::files::{How, Moment, Order, Tools, TrashCan};
use crate::jobs::{Decoder, Kept, Problem};
use crate::library::{Arc, ImageState, LibraryConfig};
use crate::textures::{Fine, Textures};

pub(in crate::library) const SIZE: (u32, u32) = (1200, 800);
pub(in crate::library) const LARGE: Size = Size::Large;
/// The most that is read for a thumbnail, which is not held.
const THUMBNAIL: u32 = 1000;

#[derive(Default)]
pub(in crate::library) struct Held {
    is_open: AtomicBool,
    /// The names of the photos that were read for a large image.
    read: Mutex<Vec<String>>,
    /// What was in the files of these photos.
    contents: Mutex<Vec<String>>,
    /// While set, such a file is not opened yet.
    holds_opening: AtomicBool,
    /// While set, measuring the sharpness waits.
    holds_measuring: AtomicBool,
    /// The names of the photos that were measured.
    measured: Mutex<Vec<String>>,
    /// What the helpers of photos that are looked at closely were asked for: to
    /// unpack one, or for parts in averages of so many. Each has its own number.
    pub closely: Mutex<Vec<(usize, Option<u32>)>>,
    /// Which parts, without the small ones for the noise.
    pub parts: Mutex<Vec<(usize, Frame)>>,
    /// While set, these helpers hang, until they are ended.
    pub holds_helpers: AtomicBool,
    /// The same only for those asked for a part, without the small ones.
    holds_parts: AtomicBool,
    /// How many hang now.
    hanging: AtomicUsize,
    /// How many of them read a part now, and how many did at once at most.
    reading: AtomicUsize,
    pub most_reading: AtomicUsize,
    /// Those of them that were ended.
    pub ended: Mutex<Vec<usize>>,
    /// What the next one asked says.
    pub trouble: Mutex<Option<KeepError>>,
    helpers: AtomicUsize,
    /// What was taken away from pieces that were read, and how often that was measured.
    pub shifts: Mutex<Vec<ColorShift>>,
    pub shifts_measured: AtomicUsize,
}

/// Gets brighter to the right, so that pieces in wrong places are found.
struct KeptStandIn {
    held: Arc<Held>,
    number: usize,
    /// How many bytes its file has: with more, all is a little brighter.
    size: u32,
}

impl KeptStandIn {
    fn note(&self, by: Option<u32>, is_part: bool) -> Result<(), KeepError> {
        if self.held.ended.lock().unwrap().contains(&self.number) {
            return Err(KeepError::Ended);
        }
        self.held.closely.lock().unwrap().push((self.number, by));
        let held = &self.held;
        let is_held = || {
            held.holds_helpers.load(Ordering::SeqCst)
                || is_part && held.holds_parts.load(Ordering::SeqCst)
        };
        let start = Instant::now();
        let _hanging = is_held().then(|| Counted::new(&held.hanging));
        while is_held() {
            if self.held.ended.lock().unwrap().contains(&self.number) {
                return Err(KeepError::Ended);
            }
            // So that a test in which the window waits for this fails, and ends.
            assert!(start.elapsed() < Duration::from_secs(30), "nobody let go");
            thread::sleep(Duration::from_millis(1));
        }
        self.held.trouble.lock().unwrap().take().map_or(Ok(()), Err)
    }
}

/// Counts as long as it is there.
struct Counted<'a>(&'a AtomicUsize);

impl<'a> Counted<'a> {
    fn new(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Kept for KeptStandIn {
    fn keep(&self) -> Result<Sensor, KeepError> {
        self.note(None, false)?;
        Ok(Sensor {
            pixels: SensorBuf::default(),
            reduced: 0,
            ..sensor(0)
        })
    }

    fn pieces(
        &self,
        frames: &[Frame],
        by: u32,
        multipliers: [f32; 3],
        shift: &ColorShift,
    ) -> Result<Vec<Sensor>, KeepError> {
        self.held.shifts.lock().unwrap().push(*shift);
        let now = self.held.reading.fetch_add(1, Ordering::SeqCst) + 1;
        self.held.most_reading.fetch_max(now, Ordering::SeqCst);
        if let [frame] = frames {
            self.held.parts.lock().unwrap().push((self.number, *frame));
        }
        let noted = self.note(Some(by), frames.len() == 1);
        self.held.reading.fetch_sub(1, Ordering::SeqCst);
        noted?;
        let read = |frame: &Frame| {
            let (width, height) = (frame.width / by, frame.height / by);
            let level =
                |at: u32| (4000 + 100 * self.size + 10 * (frame.left + at % width * by)) as u16;
            Sensor {
                pixels: SensorBuf {
                    width,
                    height,
                    rgb: (0..width * height).flat_map(|at| [level(at); 3]).collect(),
                },
                origin: (frame.left, frame.top),
                reduced: by,
                neutral_for: Some(multipliers),
                shift: *shift,
                ..sensor(0)
            }
        };
        Ok(frames.iter().map(read).collect())
    }

    fn color_shift(&self) -> Result<ColorShift, KeepError> {
        self.held.shifts_measured.fetch_add(1, Ordering::SeqCst);
        Ok(SHIFT)
    }

    fn end(&self) {
        self.held.ended.lock().unwrap().push(self.number);
    }

    fn moved_to(&self, _: PathBuf) {}
}

impl Held {
    pub fn read(&self) -> Vec<String> {
        self.read.lock().unwrap().clone()
    }

    pub fn open(&self) {
        self.is_open.store(true, Ordering::SeqCst);
        self.holds_opening.store(false, Ordering::SeqCst);
        self.holds_measuring.store(false, Ordering::SeqCst);
        self.holds_helpers.store(false, Ordering::SeqCst);
        self.holds_parts.store(false, Ordering::SeqCst);
    }

    /// Makes helpers hang that are asked for a part, or lets them go on.
    pub fn hold_parts(&self, holds: bool) {
        self.holds_parts.store(holds, Ordering::SeqCst);
    }

    /// How many helpers were begun and not ended.
    pub fn alive(&self) -> usize {
        let ended: HashSet<_> = self.ended.lock().unwrap().iter().copied().collect();
        self.helpers.load(Ordering::SeqCst) - ended.len()
    }

    /// How many helpers hang now.
    pub fn hanging(&self) -> usize {
        self.hanging.load(Ordering::SeqCst)
    }

    /// Makes helpers hang from now on, or lets them go on.
    pub fn hold_helpers(&self, holds: bool) {
        self.holds_helpers.store(holds, Ordering::SeqCst);
    }

    fn measured(&self) -> usize {
        self.measured.lock().unwrap().len()
    }
}

/// What the lens of all photos shifts.
pub(in crate::library) const SHIFT: ColorShift = ColorShift {
    red: Curve {
        factors: [2.0, 0.0, 0.0],
        end: 1.0,
    },
    blue: Curve {
        factors: [-1.0, 0.0, 0.0],
        end: 1.0,
    },
};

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
        shift: ColorShift::default(),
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
            focus: vec![FocusArea {
                x: 0.5,
                y: 0.5,
                width: 0.1,
                height: 0.1,
            }],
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

    fn sensor_for(
        &self,
        path: &Path,
        edge: u32,
        neutral: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        if edge > THUMBNAIL {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            self.read.lock().unwrap().push(name);
            while self.holds_opening.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
            let content = fs::read_to_string(path).unwrap_or_default();
            self.contents.lock().unwrap().push(content);
            while !self.is_open.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(Sensor {
            neutral_for: Some(neutral),
            shift: if aligns { SHIFT } else { ColorShift::default() },
            ..sensor(9000)
        })
    }

    fn sensor_part(
        &self,
        path: &Path,
        _: Frame,
        neutral: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        self.sensor_for(path, SIZE.0, neutral, aligns)
    }

    fn sharpness(&self, path: &Path) -> Result<Sharpness, ImageError> {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        self.measured.lock().unwrap().push(name);
        while self.holds_measuring.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(1));
        }
        Ok(Sharpness::Blurred)
    }

    fn modest_sharpness(&self, path: &Path, _: u64) -> Result<Measured, ImageError> {
        self.sharpness(path).map(Measured::Sharpness)
    }

    fn kept(&self, _: &Path, stamp: FileStamp) -> Box<dyn Kept> {
        Box::new(KeptStandIn {
            size: stamp.size as u32,
            held: Arc::clone(self),
            number: self.helpers.fetch_add(1, Ordering::SeqCst),
        })
    }
}

pub(in crate::library) fn sidecar(exposure: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
        xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
        xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:ProcessVersion="15.4"
        crs:HasSettings="True" crs:Exposure2012="{exposure}"/></rdf:RDF></x:xmpmeta>"#
    )
}

/// Edited photos, of which none has been asked for.
pub(in crate::library) struct Bench {
    pub library: Library,
    pub held: Arc<Held>,
    pub folder: TempDir,
    _journal: TempDir,
}

/// Also when a test fails, or the threads would wait forever.
impl Drop for Bench {
    fn drop(&mut self) {
        self.held.open();
    }
}

impl Bench {
    pub fn new(names: &[&str]) -> Self {
        let files: Vec<_> = names.iter().map(|&name| (name, name, "+0.50")).collect();
        Self::with(&files)
    }

    /// With names, contents and exposures.
    pub fn with(files: &[(&str, &str, &str)]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for (name, content, exposure) in files {
            fs::write(folder.path().join(name).with_extension("cr3"), content).unwrap();
            let xmp = folder.path().join(name).with_extension("xmp");
            fs::write(xmp, sidecar(exposure)).unwrap();
        }
        let journal = tempfile::tempdir().unwrap();
        let held = Arc::new(Held::default());
        let trashed = journal.path().to_owned();
        let config = LibraryConfig {
            // Some tests count the helpers, and a computer with few processors
            // would have only two.
            workers: 8,
            journal: Some(journal.path().join("moves.jsonl")),
            trash: TrashCan::new(move |file| {
                let place = trashed.join(file.file_name().unwrap());
                fs::rename(file, &place).unwrap();
                Ok(place)
            }),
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
            library.photos().len() == files.len()
        });
        this
    }

    #[track_caller]
    pub fn until(&mut self, what: &str, mut is_so: impl FnMut(&mut Library) -> bool) {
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

    pub fn id(&self, name: &str) -> PhotoId {
        let mut photos = self.library.photos().iter();
        let is_it = |photo: &&Photo| photo.primary.file_stem().unwrap() == name;
        photos.find(is_it).expect("no such photo").id
    }

    /// Orders work on the files of a photo.
    #[track_caller]
    pub fn start(&mut self, id: PhotoId, order: Order) {
        self.library
            .prepare_files(&[id], order, OnClash::Skip)
            .unwrap();
        let mut prepared = None;
        self.until("plan", |library| {
            prepared = library.take_prepared();
            prepared.is_some()
        });
        self.library.run_files(prepared.unwrap().plan);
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
        // The last results arrive after the work has ended.
        self.until("end", |library| {
            let queue = &library.tools.queue;
            let is_coming = |size| {
                let task = Task::Image(size, Look::Developed);
                let mut photos = library.photos().iter();
                photos.any(|photo| queue.contains(photo.id, task))
            };
            !queue.is_busy() && ![Size::Grid, LARGE].into_iter().any(is_coming)
        });
    }
}

pub(in crate::library) fn look_at(library: &mut Library, id: PhotoId) -> Option<Arc<PixelBuf>> {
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

/// They are among the thumbnails too, and the next to be looked at.
#[test]
fn neighbors_in_the_filmstrip_are_developed_large_too() {
    let mut bench = Bench::new(&["a", "b", "c", "d"]);
    let ids = ["a", "b", "c", "d"].map(|name| bench.id(name));
    let held = Arc::clone(&bench.held);
    let step = |library: &mut Library, at: usize| {
        let near: Vec<_> = (ids.iter().skip(at + 1).take(1))
            .chain(&ids[at.saturating_sub(1)..at])
            .copied()
            .collect();
        library.set_priority(Some(ids[at]), &ids, &near);
        [near, vec![ids[at]]].concat()
    };
    let look = |library: &mut Library, at: usize| {
        for id in step(library, at) {
            library.image(id, LARGE, Look::Edited);
        }
    };
    let on_their_way =
        |library: &Library| ids.map(|id| library.is_on_its_way(id, LARGE, Look::Developed));
    // `a` is being read before `b` is asked for. One that has begun stays on its way.
    bench.until("the first", |library| {
        step(library, 0);
        library.image(ids[0], LARGE, Look::Edited);
        held.read() == ["a"]
    });
    bench.until("the first two", |library| {
        look(library, 0);
        on_their_way(library)[..2] == [true; 2]
    });
    bench.until("the next", |library| {
        look(library, 1);
        on_their_way(library)[1..3] == [true; 2]
    });
    // `b` waits, and is a neighbor now. Nothing has asked for it again.
    step(&mut bench.library, 2);
    assert_eq!(on_their_way(&bench.library)[1..3], [true; 2]);
    // Further on it is not.
    step(&mut bench.library, 3);
    assert_eq!(on_their_way(&bench.library)[1..3], [false, true]);
    bench.held.open();
    bench.until("the last two", |library| {
        look(library, 3);
        ids[2..].iter().all(|&id| library.is_developed(id, LARGE))
    });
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

/// Only the sidecar changes, and the edits in it stay.
#[test]
fn a_rating_given_while_a_photo_is_developed_is_saved_and_starts_nothing_again() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.until_reading(id);
    let stars = Change {
        rating: Some(Rating::Stars(4)),
        ..Change::default()
    };
    bench.library.mark(&[id], stars);
    bench.until("saved rating", |library| {
        look_at(library, id);
        library.pending_saves() == 0
    });
    let sidecar = fs::read_to_string(bench.folder.path().join("a.xmp")).unwrap();
    assert!(sidecar.contains("xmp:Rating=\"4\""), "{sidecar}");
    // The app hears of its own change as of any other.
    bench.library.refocused();
    bench.held.open();
    bench.until("developed image", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
    bench.finish();
    assert_eq!(bench.held.read(), ["a"]);
    assert_eq!(bench.library.photos()[0].xmp.rating, Some(Rating::Stars(4)));
    assert_eq!(bench.library.photos()[0].problem, None);
}

#[test]
fn a_photo_moved_away_while_it_is_developed_leaves_nothing() {
    let mut bench = Bench::new(&["a", "b"]);
    let (id, other) = (bench.id("a"), bench.id("b"));
    let to = tempfile::tempdir().unwrap();
    bench.until_reading(id);
    let order = Order::Transfer {
        to: to.path().to_owned(),
        how: How::Move,
    };
    bench.start(id, order);
    bench.until("one photo less", |library| {
        library.photos().len() == 1 && library.take_outcome().is_some()
    });
    bench.finish();
    for name in ["a.cr3", "a.xmp"] {
        assert!(to.path().join(name).exists(), "{name}");
    }
    let key = |look| (id, LARGE, look);
    for look in [Look::Edited, Look::Developed] {
        assert_eq!(bench.library.tools.images().revision(key(look)), None);
    }
    // The next one is developed as ever.
    bench.until("the other", |library| {
        look_at(library, other);
        library.is_developed(other, LARGE)
    });
    assert_eq!(bench.library.photos()[0].problem, None);
}

/// It had its new name already when another of its files failed.
#[test]
fn a_photo_that_a_repair_takes_back_is_developed_where_it_is_then() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    // The last file.
    fs::write(bench.folder.path().join("a.cr3.dop"), "dop").unwrap();
    bench.library.refocused();
    let failures = AtomicUsize::new(0);
    let hook = move |moment, path: &Path| {
        let is_failing = match moment {
            Moment::BeforeName if path.ends_with("b.cr3.dop") => {
                failures.store(1, Ordering::SeqCst);
                true
            }
            // Putting it back at once fails too. The repair does it.
            Moment::Step => failures
                .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok(),
            _ => false,
        };
        match is_failing {
            true => Err(io::Error::other("failed")),
            false => Ok(()),
        }
    };
    let tools = Tools {
        trash: Box::new(|_| Err("not in a test".into())),
        hook: Box::new(hook),
    };
    let journal = bench._journal.path().join("moves.jsonl");
    bench.library.work_with(journal, tools);
    bench.until_reading(id);
    bench.start(id, Order::Rename(vec![(id, "b".to_owned())]));
    let mut outcome = None;
    bench.until("repair", |library| {
        outcome = outcome.take().or_else(|| library.take_outcome());
        outcome.is_some() && !library.is_working_on_files()
    });
    let outcome = outcome.unwrap();
    assert!(outcome.needs_repair, "{outcome:?}");
    bench.held.open();
    bench.until("developed image", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
    bench.finish();
    let photo = &bench.library.photos()[0];
    assert!(photo.primary.ends_with("a.cr3"));
    assert_eq!((photo.id, &photo.problem), (id, &None));
    for name in ["a.cr3", "a.xmp"] {
        assert!(bench.folder.path().join(name).exists(), "{name}");
    }
    assert!(look_at(&mut bench.library, id).is_some());
}

#[test]
fn the_sharpness_waits_for_a_development_and_is_measured_then() {
    let mut bench = Bench::new(&["a", "b", "c"]);
    let ids = ["a", "b", "c"].map(|name| bench.id(name));
    let held = Arc::clone(&bench.held);
    bench.until_reading(ids[0]);
    bench.library.measure_sharpness(true);
    bench.until("the thumbnails", |library| {
        look_at(library, ids[0]);
        let mut is_there = |id| {
            matches!(
                library.image(id, Size::Grid, Look::Edited),
                ImageState::Ready(_)
            )
        };
        ids.map(&mut is_there) == [true; 3]
    });
    assert_eq!(held.measured(), 0, "beside a development");
    assert!(ids.iter().all(|&id| bench.library.sharpness(id).is_none()));
    held.open();
    bench.until("the sharpness", |library| {
        look_at(library, ids[0]);
        ids.iter()
            .all(|&id| library.sharpness(id) == Some(Sharpness::Blurred))
    });
    bench.until("the developed image", |library| {
        library.is_developed(ids[0], LARGE)
    });
    assert_eq!(held.measured(), 3);
    assert_eq!(held.read(), ["a"]);
    bench.finish();
}

#[test]
fn a_photo_is_developed_while_another_is_measured() {
    let mut bench = Bench::new(&["a", "b", "c"]);
    let ids = ["a", "b", "c"].map(|name| bench.id(name));
    let held = Arc::clone(&bench.held);
    held.open();
    held.holds_measuring.store(true, Ordering::SeqCst);
    bench.library.measure_sharpness(true);
    bench.until("measuring", |_| held.measured() > 0);
    bench.until("the developed image", |library| {
        look_at(library, ids[1]);
        library.is_developed(ids[1], LARGE)
    });
    assert!(ids.iter().all(|&id| bench.library.sharpness(id).is_none()));
    held.open();
    bench.until("the sharpness", |library| {
        ids.iter()
            .all(|&id| library.sharpness(id) == Some(Sharpness::Blurred))
    });
    // Nothing counts as being done that has ended.
    bench.until("the next developed image", |library| {
        look_at(library, ids[2]);
        library.is_developed(ids[2], LARGE)
    });
    bench.finish();
    assert_eq!(held.measured(), 3);
}

impl Bench {
    pub(in crate::library) fn path(&self, name: &str) -> std::path::PathBuf {
        self.folder.path().join(name)
    }

    fn until_developed(&mut self, id: PhotoId) {
        self.until("developed image", |library| {
            look_at(library, id);
            library.is_developed(id, LARGE)
        });
    }

    /// Refreshes the folder and says how many photos were new, changed and gone.
    fn refreshed(&mut self) -> (usize, usize, usize) {
        // What is done because of the folder watch is over.
        self.library.refocused();
        assert!(self.library.read_again());
        let mut found = None;
        self.until("the end of the refresh", |library| {
            found = library.take_found();
            found.is_some()
        });
        let found = found.unwrap();
        (found.new, found.changed, found.gone)
    }

    #[track_caller]
    pub(in crate::library) fn holds_nothing_of(&self, id: PhotoId) {
        let images = self.library.tools.images();
        for size in [Size::Grid, LARGE] {
            for look in [Look::Edited, Look::Developed] {
                assert_eq!(images.revision((id, size, look)), None, "{size:?} {look:?}");
            }
        }
    }
}

#[test]
fn a_photo_trashed_while_it_is_developed_leaves_nothing() {
    let mut bench = Bench::new(&["a", "b"]);
    let id = bench.id("a");
    bench.until_reading(id);
    bench.start(id, Order::Trash);
    bench.until("one photo less", |library| {
        library.photos().len() == 1 && library.take_outcome().is_some()
    });
    bench.finish();
    bench.holds_nothing_of(id);
    let other = bench.id("b");
    bench.until_developed(other);
    assert_eq!(bench.library.photos()[0].problem, None);
}

/// Another app may have changed the edits without the folder watch telling.
#[test]
fn a_refresh_develops_again_what_has_other_edits_and_nothing_else() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.held.open();
    bench.until_developed(id);
    bench.finish();
    let before = look_at(&mut bench.library, id).unwrap();

    let revision = bench.library.states[&id].image_revision;
    assert_eq!(bench.refreshed(), (0, 0, 0));
    assert_eq!(bench.library.states[&id].image_revision, revision);
    bench.until_developed(id);
    bench.finish();
    let same = look_at(&mut bench.library, id).unwrap();
    assert!(Arc::ptr_eq(&before, &same));
    assert_eq!(bench.held.read(), ["a"]);

    fs::write(bench.path("a.xmp"), sidecar("-1.00")).unwrap();
    bench.library.read_again();
    bench.until("the darker image", |library| {
        let image = look_at(library, id);
        let is_darker = image.is_some_and(|image| image.rgb[1] + 10 < before.rgb[1]);
        is_darker && library.is_developed(id, LARGE)
    });
    bench.finish();
    assert_eq!(bench.held.read(), ["a", "a"]);

    // And a RAW that is another one now.
    let before = bench.library.states[&id].image_revision;
    fs::write(bench.path("a.cr3"), "another photo").unwrap();
    bench.library.read_again();
    bench.until("another photo", |library| {
        library.states[&id].image_revision > before
    });
    bench.until_developed(id);
    bench.finish();
    assert_eq!(bench.held.read(), ["a", "a", "a"]);
}

/// The JPEG was not developed, the two together are, and the JPEG alone is not again.
#[test]
fn a_raw_that_joins_its_jpeg_is_developed_until_it_goes() {
    let mut bench = Bench::new(&["b"]);
    bench.held.open();
    fs::write(bench.path("a.jpg"), "a").unwrap();
    fs::write(bench.path("a.xmp"), sidecar("+0.50")).unwrap();
    assert_eq!(bench.refreshed().2, 0);
    bench.until("two photos", |library| library.photos().len() == 2);
    let jpeg = bench.id("a");
    bench.until("the JPEG", |library| look_at(library, jpeg).is_some());
    assert!(!bench.library.awaits_developed(jpeg, LARGE));

    fs::write(bench.path("a.cr3"), "a").unwrap();
    bench.refreshed();
    bench.until("one photo of both", |library| {
        library.photos().len() == 2 && library.photos()[0].paired.len() == 1
    });
    // It is still the same photo, but not the same picture.
    let raw = bench.id("a");
    assert_eq!(raw, jpeg);
    assert!(!bench.library.is_developed(raw, LARGE));
    bench.until_developed(raw);
    bench.finish();

    fs::remove_file(bench.path("a.cr3")).unwrap();
    bench.refreshed();
    bench.until("the JPEG alone", |library| {
        library.photos().len() == 2 && library.photos()[0].paired.is_empty()
    });
    let alone = bench.id("a");
    bench.holds_nothing_of(raw);
    bench.until("the JPEG", |library| look_at(library, alone).is_some());
    bench.finish();
    assert!(!bench.library.is_developed(alone, LARGE));
}

/// Nobody was told of it, so a refresh has nothing to say of it either.
#[test]
fn a_failed_development_is_no_problem_of_the_photo() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.held.open();
    bench.until_developed(id);
    bench.finish();
    let failed = |look| {
        let problem = Problem::Passing("no".into());
        ((Size::Grid, look), problem)
    };
    let state = bench.library.states.get_mut(&id).unwrap();
    state.failed.extend([failed(Look::Developed)]);
    assert!(!state.has_own_problem());
    assert_eq!(bench.refreshed(), (0, 0, 0));
    let state = bench.library.states.get_mut(&id).unwrap();
    assert!(state.failed.is_empty(), "it is tried again");
    state.failed.extend([failed(Look::Edited)]);
    assert!(state.has_own_problem());
}

/// While every pixel of the photo in the filmstrip is awaited, no large image is
/// developed. The quick one has other colors than the thumbnail that is there.
#[test]
fn a_developed_thumbnail_waits_for_its_sharp_picture() {
    let mut bench = Bench::new(&["a", "b"]);
    let (id, viewed) = (bench.id("a"), bench.id("b"));
    bench.held.open();
    bench.until("the thumbnail", |library| {
        library.image(id, Size::Grid, Look::Edited);
        library.is_developed(id, Size::Grid)
    });
    bench.finish();
    bench.library.await_full(true);
    bench.library.set_priority(Some(viewed), &[id], &[]);
    bench.until("the quick image", |library| {
        library.image(id, LARGE, Look::Edited);
        library.current_image(id, LARGE, Look::Edited).is_some()
    });
    assert!(!bench.library.is_developed(id, LARGE));

    let ctx = egui::Context::default();
    let mut textures = Textures::default();
    let mut frame = |library: &mut Library| {
        textures.begin_frame(1000.0);
        textures.refine(&ctx, library, id, Look::Edited, Fine::Middle);
        textures.refined(library, id, Look::Edited, Fine::Middle)
    };
    for _ in 0..3 {
        assert!(frame(&mut bench.library).is_none(), "the camera's colors");
    }
    bench.library.await_full(false);
    bench.until("the sharp picture", |library| frame(library).is_some());
    assert!(bench.held.read().contains(&"a".to_owned()));
}

/// The names of two photos are exchanged, and that is taken back. One is read when the
/// other has its name, and that ends only when all is as before.
#[test]
fn an_exchange_that_is_taken_back_leaves_no_picture_of_the_other_photo() {
    let mut bench = Bench::with(&[("a", "a", "+0.50"), ("b", "other", "+0.50")]);
    let id = bench.id("a");
    bench.until("all thumbnails", |library| {
        let mut states = library.states.values();
        states.all(|state| state.read.is_some() && state.is_filled && state.is_developed_filled)
            && !library.tools.queue.is_busy()
    });
    // It is developed once the quick image is there.
    bench.library.await_full(true);
    bench.until("the quick image", |library| look_at(library, id).is_some());
    let (is_exchanged, goes_on) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
    let (reached, waits_for) = (Arc::clone(&is_exchanged), Arc::clone(&goes_on));
    let file = bench.path("a.cr3");
    let hook = move |moment, _: &Path| {
        let has_other = || fs::read(&file).is_ok_and(|content| content == b"other");
        if moment != Moment::Step || reached.load(Ordering::SeqCst) || !has_other() {
            return Ok(());
        }
        reached.store(true, Ordering::SeqCst);
        let start = Instant::now();
        while !waits_for.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(60) {
            thread::sleep(Duration::from_millis(1));
        }
        Err(io::Error::other("failed"))
    };
    let tools = Tools {
        trash: Box::new(|_| Err("not in a test".into())),
        hook: Box::new(hook),
    };
    let journal = bench._journal.path().join("moves.jsonl");
    bench.library.work_with(journal, tools);
    let ids = [id, bench.id("b")];
    let names = vec![(ids[0], "b".to_owned()), (ids[1], "a".to_owned())];
    bench
        .library
        .prepare_files(&ids, Order::Rename(names), OnClash::Skip)
        .unwrap();
    bench.until("the exchange", |library| {
        if let Some(prepared) = library.take_prepared() {
            library.run_files(prepared.plan);
        }
        is_exchanged.load(Ordering::SeqCst)
    });
    bench.library.await_full(false);
    bench.until_reading(id);
    goes_on.store(true, Ordering::SeqCst);
    let mut outcome = None;
    bench.until("the end of the work", |library| {
        outcome = outcome.take().or_else(|| library.take_outcome());
        outcome.is_some() && !library.is_working_on_files() && library.frozen.is_empty()
    });
    let outcome = outcome.unwrap();
    assert_eq!((outcome.failed.len(), outcome.needs_repair), (2, false));
    assert_eq!(fs::read(bench.path("a.cr3")).unwrap(), b"a");
    bench.held.open();
    bench.until_developed(id);
    bench.finish();
    // That of the other photo is not used, and not kept either.
    assert_eq!(bench.held.read(), ["a", "a"]);
    assert_eq!(bench.library.photos()[0].problem, None);
}

/// The same, but the exchange begins and is taken back while the photo is being read, so
/// that its file is the right one before and after.
#[test]
fn an_exchange_during_the_reading_leaves_no_picture_of_the_other_photo() {
    let mut bench = Bench::with(&[("a", "a", "+0.50"), ("b", "other", "+0.50")]);
    let id = bench.id("a");
    bench.until("all thumbnails", |library| {
        let mut states = library.states.values();
        states.all(|state| state.read.is_some() && state.is_filled && state.is_developed_filled)
            && !library.tools.queue.is_busy()
    });
    // It is developed once the quick image is there.
    bench.library.await_full(true);
    bench.until("the quick image", |library| look_at(library, id).is_some());
    bench.held.holds_opening.store(true, Ordering::SeqCst);
    bench.library.await_full(false);
    bench.until_reading(id);
    let (is_exchanged, goes_on) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
    let (reached, waits_for) = (Arc::clone(&is_exchanged), Arc::clone(&goes_on));
    let file = bench.path("a.cr3");
    let hook = move |moment, _: &Path| {
        let has_other = || fs::read(&file).is_ok_and(|content| content == b"other");
        if moment != Moment::Step || reached.load(Ordering::SeqCst) || !has_other() {
            return Ok(());
        }
        reached.store(true, Ordering::SeqCst);
        let start = Instant::now();
        while !waits_for.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(60) {
            thread::sleep(Duration::from_millis(1));
        }
        Err(io::Error::other("failed"))
    };
    let tools = Tools {
        trash: Box::new(|_| Err("not in a test".into())),
        hook: Box::new(hook),
    };
    let journal = bench._journal.path().join("moves.jsonl");
    bench.library.work_with(journal, tools);
    let ids = [id, bench.id("b")];
    let names = vec![(ids[0], "b".to_owned()), (ids[1], "a".to_owned())];
    bench
        .library
        .prepare_files(&ids, Order::Rename(names), OnClash::Skip)
        .unwrap();
    bench.until("the exchange", |library| {
        if let Some(prepared) = library.take_prepared() {
            library.run_files(prepared.plan);
        }
        is_exchanged.load(Ordering::SeqCst)
    });
    let held = Arc::clone(&bench.held);
    held.holds_opening.store(false, Ordering::SeqCst);
    bench.until("the other file", |_| {
        !held.contents.lock().unwrap().is_empty()
    });
    goes_on.store(true, Ordering::SeqCst);
    let mut outcome = None;
    bench.until("the end of the work", |library| {
        outcome = outcome.take().or_else(|| library.take_outcome());
        outcome.is_some() && !library.is_working_on_files() && library.frozen.is_empty()
    });
    let outcome = outcome.unwrap();
    assert_eq!((outcome.failed.len(), outcome.needs_repair), (2, false));
    assert_eq!(fs::read(bench.path("a.cr3")).unwrap(), b"a");
    bench.held.open();
    bench.until_developed(id);
    bench.finish();
    assert_eq!(*held.contents.lock().unwrap(), ["other", "a"]);
    assert_eq!(bench.library.photos()[0].problem, None);
}

/// As while it is still being copied here. It is read again when the folder watch finds
/// it changed, and not each time it was another file after reading.
#[test]
fn a_file_that_is_being_written_is_not_read_again_and_again() {
    let mut bench = Bench::new(&["a"]);
    let id = bench.id("a");
    bench.held.open();
    let (path, is_over) = (bench.path("a.cr3"), Arc::<AtomicBool>::default());
    let writes = Arc::<AtomicUsize>::default();
    let (ends, written) = (Arc::clone(&is_over), Arc::clone(&writes));
    let writer = thread::spawn(move || {
        let mut file = fs::File::options().append(true).open(path).unwrap();
        while !ends.load(Ordering::SeqCst) {
            io::Write::write_all(&mut file, b"more").unwrap();
            written.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(2));
        }
    });
    let held = Arc::clone(&bench.held);
    // The app has a new one each time the watch finds the file changed.
    let mut revisions = HashSet::new();
    let mut look = |library: &mut Library| {
        look_at(library, id);
        assert_eq!(library.photos()[0].problem, None);
        revisions.insert(library.states[&id].file_revision);
        let count = held.read().len();
        assert!(count <= revisions.len(), "{count} times");
    };
    bench.until("developed image", |library| {
        look(library);
        library.is_developed(id, LARGE)
    });
    // That stays so while the file goes on growing.
    let before = writes.load(Ordering::SeqCst);
    bench.until("more of the file", |library| {
        look(library);
        writes.load(Ordering::SeqCst) > before + 200
    });
    is_over.store(true, Ordering::SeqCst);
    writer.join().unwrap();
    // The last look at the folder is at the whole file.
    let size = fs::metadata(bench.path("a.cr3")).unwrap().len();
    bench.until("all of it", |library| library.photos()[0].size == size);
    bench.until_developed(id);
    assert_eq!(bench.library.photos()[0].problem, None);
}
