//! Measures what it takes to develop every pixel of a RAW photo: the time and the
//! most memory of each step. All of it happens in this process, one step after
//! another, so that they can be told apart. See `limits` for the samples and the
//! commands; here it is `library::every_pixel::of_a_cr3` and so on, with
//! `MallocLargeCache=0` as the helper has it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use culler_develop::{
    Geometry, Params, WhitePoint, develop_preview, develop_raw_in_steps, into_geometry,
    match_tones, sensor_part, uses_lens_profile,
};
use culler_image::raw::RawFile;
use culler_image::{DecoderPool, Frame, Sensor, SensorBuf, Want};
use culler_xmp::{Crop, Develop};

use crate::bench::sample;

/// How often everything is measured.
const ROUNDS: usize = 3;
/// Rows to sharpen at once, where that is not the whole picture.
const STRIP: usize = 512;
/// Rows of the pieces in which a whole photo is developed.
const PIECE: u32 = 1024;
/// What shows at 100% on a screen of a notebook, and on a large one.
const SCREENS: [(u32, u32); 2] = [(3456, 2160), (5120, 2880)];

fn path(name: &str) -> PathBuf {
    std::env::var_os(name).expect(name).into()
}

fn memory() -> u64 {
    sample().expect("this system does not tell").total
}

/// One step, each time it was done.
struct Step {
    name: String,
    times: Vec<Duration>,
    /// The most there was during it, and what was left after it.
    most: u64,
    left: u64,
}

struct Steps {
    steps: Vec<Step>,
    start: Instant,
    most: Arc<AtomicU64>,
    is_over: Arc<AtomicBool>,
    sampler: Option<JoinHandle<()>>,
}

impl Steps {
    fn new() -> Self {
        let (most, is_over) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (to, end) = (Arc::clone(&most), Arc::clone(&is_over));
        let sampler = thread::spawn(move || {
            while !end.load(Ordering::Relaxed) {
                to.fetch_max(memory(), Ordering::Relaxed);
                thread::sleep(Duration::from_millis(2));
            }
        });
        Self {
            steps: Vec::new(),
            start: Instant::now(),
            most,
            is_over,
            sampler: Some(sampler),
        }
    }

    fn begin(&mut self) {
        self.most.store(memory(), Ordering::Relaxed);
        self.start = Instant::now();
    }

    /// Ends a step, and begins the next.
    fn end(&mut self, name: &str) {
        let time = self.start.elapsed();
        let left = memory();
        let most = self.most.load(Ordering::Relaxed).max(left);
        let at = self.steps.iter().position(|step| step.name == name);
        let at = at.unwrap_or_else(|| {
            self.steps.push(Step {
                name: name.into(),
                times: Vec::new(),
                most: 0,
                left: 0,
            });
            self.steps.len() - 1
        });
        let step = &mut self.steps[at];
        step.times.push(time);
        step.most = step.most.max(most);
        step.left = step.left.max(left);
        self.begin();
    }

    fn report(mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        self.sampler.take().unwrap().join().unwrap();
        println!("  seconds: median (least to most) | most GB | GB left after it");
        for step in &mut self.steps {
            step.times.sort();
            let seconds = |at: usize| step.times[at].as_secs_f64();
            println!(
                "  {:52} {:6.2} ({:.2} to {:.2}) | {:.2} | {:.2}",
                step.name,
                seconds(step.times.len() / 2),
                seconds(0),
                seconds(step.times.len() - 1),
                step.most as f64 / 1e9,
                step.left as f64 / 1e9,
            );
        }
    }
}

/// A photo with its edits, but without their crop.
struct Photo {
    path: PathBuf,
    develop: Develop,
    /// Without pixels.
    sensor: Sensor,
}

impl Photo {
    /// The first sample of this kind that has edits.
    fn find(extension: &str) -> Self {
        let files = std::fs::read_dir(path("CULLER_SAMPLES")).unwrap();
        let mut files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
        files.sort();
        let is_it = |file: &Path| {
            let found = file.extension();
            found.is_some_and(|found| found.eq_ignore_ascii_case(extension))
        };
        let edited = files.iter().filter(|file| is_it(file)).find_map(|file| {
            let sidecar = std::fs::read(file.with_extension("xmp")).ok()?;
            let develop = culler_xmp::parse(&sidecar).ok()?.develop?;
            Some((file.clone(), develop))
        });
        let (path, develop) = edited.expect("no edited photo of this kind");
        let pool = DecoderPool::new(self::path("CULLER_DECODER"), 1);
        let sensor = pool.sensor_colors(&path).unwrap();
        Self {
            path,
            develop,
            sensor,
        }
    }

    fn sensor(&self, pixels: SensorBuf, part: Option<Frame>) -> Sensor {
        let size = (pixels.width, pixels.height);
        Sensor {
            pixels,
            origin: part.map_or((0, 0), |part| (part.left, part.top)),
            reduced: 1,
            // LibRaw can leave out a few at the edges.
            full_size: part.map_or(size, |_| self.sensor.full_size),
            ..self.sensor.clone()
        }
    }

    /// Gives the size of the result. `is_done` gets the name of each step.
    fn develop(
        &self,
        sensor: &Sensor,
        crop: Option<Crop>,
        rows: usize,
        is_done: &mut dyn FnMut(&'static str),
    ) -> Option<(u32, u32)> {
        let geometry = Geometry {
            // On its side, which takes one more step.
            orientation: 6,
            crop,
        };
        let params = Params::from_develop(&self.develop);
        let with_lens = uses_lens_profile(&self.develop);
        let image =
            develop_raw_in_steps(sensor, &geometry, &params, None, with_lens, rows, is_done);
        image.map(|image| (image.width, image.height))
    }
}

fn crop((width, height): (u32, u32), frame: Frame) -> Crop {
    let part = |at: u32, all: u32| at as f32 / all as f32;
    Crop {
        left: part(frame.left, width),
        top: part(frame.top, height),
        right: part(frame.left + frame.width, width),
        bottom: part(frame.top + frame.height, height),
        angle: 0.0,
    }
}

/// As much as a screen shows, from the middle of a photo.
fn middle((width, height): (u32, u32), screen: (u32, u32)) -> Frame {
    let (across, down) = (screen.0.min(width), screen.1.min(height));
    Frame {
        left: ((width - across) / 2) & !1,
        top: ((height - down) / 2) & !1,
        width: across,
        height: down,
    }
}

fn unpacked(photo: &Photo, steps: &mut Steps) -> RawFile {
    steps.begin();
    let mut raw = RawFile::open(&photo.path).unwrap();
    let tiny = Frame {
        left: 0,
        top: 0,
        width: 2,
        height: 2,
    };
    // Unpacks everything first.
    raw.piece(tiny, photo.sensor.multipliers, 1).unwrap();
    steps.end("read: unpack");
    raw
}

fn measure(extension: &str) {
    let photo = Photo::find(extension);
    let full = photo.sensor.full_size;
    let mut steps = Steps::new();
    let mut means = Vec::new();
    for _ in 0..ROUNDS {
        for quality in [0, 3] {
            let mut raw = unpacked(&photo, &mut steps);
            let developed = format!("read: LibRaw, user_qual {quality}");
            let developed_all = || steps.end(&developed);
            let pixels = raw.every_pixel(quality, [1.0; 3], developed_all);
            let pixels = pixels.unwrap();
            steps.end("read: copy LibRaw's result");
            drop(raw);
            means.push((developed, mean(&pixels)));
            // The work after it is the same for both.
            if quality == 0 {
                continue;
            }
            let sensor = photo.sensor(pixels, None);
            all_of(&photo, &mut steps, &sensor);
            for screen in SCREENS {
                let name = format!("{}x{} of the whole", screen.0, screen.1);
                let part = crop(sensor.full_size, middle(sensor.full_size, screen));
                steps.begin();
                let mut is_done = |step| steps.end(&format!("{name}: {step}"));
                let made = photo.develop(&sensor, Some(part), usize::MAX, &mut is_done);
                assert!(made.is_some());
            }
        }
        means.push(("own way".into(), own_reader(&photo, &mut steps)));
    }
    let (width, height) = full;
    println!(
        "{extension}, {width} x {height}, {:.1} GB before anything was read",
        memory() as f64 / 1e9
    );
    steps.report();
    println!("  mean levels, which should be about the same:");
    for (name, mean) in &means[..3] {
        println!("  {name}: {mean:.0?}");
    }
}

/// Of red, green and blue.
fn mean(pixels: &SensorBuf) -> [f64; 3] {
    let pixels = pixels.rgb.as_chunks::<3>().0;
    let mut sums = [0; 3];
    for pixel in pixels {
        sums = std::array::from_fn(|i| sums[i] + u64::from(pixel[i]));
    }
    sums.map(|sum| sum as f64 / pixels.len() as f64)
}

/// Develops the whole photo at once, and in pieces.
fn all_of(photo: &Photo, steps: &mut Steps, sensor: &Sensor) {
    let size = sensor.full_size;
    for (name, rows) in [("whole", usize::MAX), ("whole, sharpened in strips", STRIP)] {
        steps.begin();
        let mut is_done = |step| steps.end(&format!("{name}: {step}"));
        let made = photo.develop(sensor, None, rows, &mut is_done);
        assert_eq!(made, Some((size.1, size.0)), "the camera is not known");
    }
    steps.begin();
    for top in (0..size.1).step_by(PIECE as usize) {
        let frame = Frame {
            left: 0,
            top,
            width: size.0,
            height: PIECE.min(size.1 - top),
        };
        let made = photo.develop(sensor, Some(crop(size, frame)), usize::MAX, &mut |_| {});
        assert!(made.is_some());
    }
    steps.end("whole, in pieces: all steps, results not kept");
}

/// Reads with the app's own way to fill in colors, which serves small crops:
/// everything, whose mean levels it gives, and only what a screen shows.
fn own_reader(photo: &Photo, steps: &mut Steps) -> [f64; 3] {
    let full = photo.sensor.full_size;
    let multipliers = photo.sensor.multipliers;
    let mut raw = unpacked(photo, steps);
    steps.begin();
    let mut pixels = SensorBuf {
        width: full.0,
        height: full.1,
        rgb: Vec::new(),
    };
    for top in (0..full.1).step_by(PIECE as usize) {
        let strip = Frame {
            left: 0,
            top,
            width: full.0,
            height: PIECE.min(full.1 - top),
        };
        pixels
            .rgb
            .extend(raw.piece(strip, multipliers, 4).unwrap().rgb);
    }
    steps.end("read: own way, everything");
    let mean = mean(&pixels);
    drop(pixels);
    for screen in SCREENS {
        let name = format!("{}x{} read alone", screen.0, screen.1);
        let crop = crop(full, middle(full, screen));
        let geometry = Geometry {
            orientation: 1,
            crop: Some(crop),
        };
        // With what the filters reach around it.
        let part = sensor_part(full, &geometry, u32::MAX).expect("a small part");
        steps.begin();
        let pixels = raw.piece(part, multipliers, 4).unwrap();
        steps.end(&format!("{name}: read, once unpacked"));
        let sensor = photo.sensor(pixels, Some(part));
        let mut is_done = |step| steps.end(&format!("{name}: {step}"));
        let made = photo.develop(&sensor, Some(crop), usize::MAX, &mut is_done);
        assert!(made.is_some());
    }
    mean
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn of_a_cr3() {
    measure("cr3");
}

#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn of_a_raf() {
    measure("raf");
}

/// What the app does today for every pixel of a RAF, as `Tools::make` does it: all
/// that comes after the decoder is counted in `pace` as the rest.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
fn of_a_raf_as_today() {
    let photo = Photo::find("raf");
    let pool = DecoderPool::new(path("CULLER_DECODER"), 1);
    let params = Params::from_develop(&photo.develop);
    let mut steps = Steps::new();
    for _ in 0..ROUNDS {
        steps.begin();
        let mut decoded = pool.image(&photo.path, Want::Full).unwrap();
        steps.end("decoder");
        let small = Want::Preview { min_edge: 512 };
        let preview = pool.image(&photo.path, small).unwrap();
        steps.end("camera's small JPEG");
        assert!(match_tones(&mut decoded.pixels, &preview.pixels));
        steps.end("tones of the camera");
        let geometry = Geometry {
            orientation: decoded.orientation,
            crop: photo.develop.crop,
        };
        let picture = into_geometry(decoded.pixels, &geometry, None);
        steps.end("crop and turn");
        let white = decoded.as_shot_kelvin.map(|kelvin| WhitePoint {
            kelvin,
            tint: decoded.as_shot_tint,
        });
        let image = develop_preview(picture, &params, white);
        steps.end("edits");
        drop(image);
    }
    steps.report();
}
