//! Measures how long it takes until a RAW photo is sharp after zooming in, as the
//! app will do it, and the memory for that.
//!
//! `cargo run --release -p culler-develop --example measure_pieces <rounds> <photo>...`
//!
//! For each photo and zoom, on a view of 5120 x 2880 pixels: `ready` is unpacking,
//! noise and tables, `first` the time to the first pieces and `view` to all of them,
//! both from the start; `pan` is one more column of pieces. `whole` is measuring the brightness again, for when the
//! smaller picture did not leave it. `overlapped` reads the next pieces while the last
//! ones are developed. The number in brackets is the longest. Memory is what the program and its helper
//! have in use at most. Nothing about a photo is printed but its camera.

use culler_develop::{
    Brightness, Geometry, Noise, Params, Whole, develop_raw_and_brightness, noise_patches,
    sensor_edge, white_balance, whole,
};
use culler_image::{DecoderPool, FileStamp, Frame, KeptRaw, Sensor};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const VIEW: (u32, u32) = (5120, 2880);
const SIDE: u32 = 1024;
const LARGE: u32 = 2560;
/// Pieces are asked for in jobs of so many pixels at most.
const JOB: u32 = 8_000_000;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [rounds, photos @ ..] = &args[..] else {
        // The pool starts this program as its helper, without arguments.
        culler_image::helper_main()
    };
    let rounds: usize = rounds.parse().expect("how many rounds");
    let pool = DecoderPool::new(std::env::current_exe().unwrap(), 1);
    for photo in photos {
        measure(&pool, Path::new(photo), rounds);
    }
}

fn measure(pool: &DecoderPool, path: &Path, rounds: usize) {
    let about = pool.sensor_colors(path).unwrap();
    let g = Geometry {
        orientation: about.orientation,
        crop: None,
    };
    let p = Params::default();
    let white = white_balance(&about, &p).expect("a known camera");
    let edge = sensor_edge(about.full_size, &g, LARGE);
    let reduced = pool.sensor_for(path, edge, white).unwrap();
    let made = develop_raw_and_brightness(&reduced, &g, &p, Some(LARGE), true);
    let (large, brightness) = made.unwrap();
    println!(
        "{}, {} MP, brightness {:.1} MB",
        about.model,
        about.full_size.0 / 1000 * about.full_size.1 / 1000,
        brightness.bytes() as f64 / 1e6
    );
    let mut again: Vec<f64> = (0..rounds)
        .map(|_| {
            let whole = whole(&about, &g, &p, true).unwrap();
            let start = Instant::now();
            std::hint::black_box(whole.brightness(&reduced, LARGE).unwrap());
            start.elapsed().as_secs_f64()
        })
        .collect();
    println!("  whole {}", times(&mut again));
    drop((large, reduced));

    let stamp = FileStamp::of(path).unwrap();
    let cases = [(0.51, 2), (0.71, 1), (1.0, 1)];
    for (zoom, by, overlaps) in cases
        .into_iter()
        .flat_map(|(zoom, by)| [(zoom, by, false), (zoom, by, true)])
    {
        let mut kinds: [Vec<f64>; 4] = Default::default();
        let (mut count, mut jobs) = (0, 0);
        let (app, helper) = memory_while(|| {
            for _ in 0..rounds {
                let start = Instant::now();
                let kept = KeptRaw::new(pool, path.into(), stamp);
                let about = kept.keep().unwrap();
                let whole = whole(&about, &g, &p, true).unwrap();
                let frames = noise_patches(about.full_size);
                let noise = whole.noise(&kept.pieces(&frames, by, white).unwrap());
                let photo = Photo {
                    kept: &kept,
                    whole: &whole,
                    brightness: &brightness,
                    noise: &noise.unwrap(),
                    by,
                    overlaps,
                };
                kinds[0].push(start.elapsed().as_secs_f64());
                let (columns, rows) = photo.pieces_in_view(zoom);
                let mut first = None;
                let made = photo.develop(columns, rows, || {
                    first.get_or_insert_with(|| start.elapsed().as_secs_f64());
                });
                kinds[2].push(start.elapsed().as_secs_f64());
                kinds[1].push(first.unwrap());
                (count, jobs) = made;
                let start = Instant::now();
                photo.develop((columns.0.max(1) - 1, columns.0.max(1)), rows, || {});
                kinds[3].push(start.elapsed().as_secs_f64());
            }
        });
        let [ready, first, view, pan] = &mut kinds;
        println!(
            "  {:3.0}%{}, {count} pieces in {jobs} jobs: ready {}, first {}, view {}, pan {}; memory {app} + {helper} MB",
            zoom * 100.0,
            if overlaps { " overlapped" } else { "" },
            times(ready),
            times(first),
            times(view),
            times(pan)
        );
    }
}

struct Photo<'a> {
    kept: &'a KeptRaw,
    whole: &'a Whole,
    brightness: &'a Brightness,
    noise: &'a Noise,
    by: u32,
    overlaps: bool,
}

impl Photo<'_> {
    /// Columns and rows of the pieces that the middle of the photo needs.
    fn pieces_in_view(&self, zoom: f64) -> ((u32, u32), (u32, u32)) {
        let size = self.whole.size(self.by);
        let span = |length: u32, view: u32| {
            let shown = f64::from(view) / zoom / f64::from(self.by);
            let shown = (shown as u32).min(length);
            let start = (length - shown) / 2;
            (start / SIDE, (start + shown).div_ceil(SIDE))
        };
        (span(size.0, VIEW.0), span(size.1, VIEW.1))
    }

    /// Develops them, a few columns at a time. Gives the numbers of pieces and jobs.
    fn develop(
        &self,
        columns: (u32, u32),
        rows: (u32, u32),
        mut is_shown: impl FnMut(),
    ) -> (u32, u32) {
        let size = self.whole.size(self.by);
        let height = (rows.1 * SIDE).min(size.1) - rows.0 * SIDE;
        let at_once = (JOB / (height * SIDE)).max(1);
        let parts: Vec<Frame> = (columns.0..columns.1)
            .step_by(at_once as usize)
            .map(|left| {
                let right = (left + at_once).min(columns.1);
                Frame {
                    left: left * SIDE,
                    top: rows.0 * SIDE,
                    width: (right * SIDE).min(size.0) - left * SIDE,
                    height,
                }
            })
            .collect();
        let read = |part: Frame| -> Sensor {
            let place = self.whole.sensor_frame(part, self.by).unwrap();
            let white = self.whole.multipliers();
            self.kept.piece(place, self.by, white).unwrap()
        };
        let mut show = |sensor: Sensor, part: Frame| {
            let image = self
                .whole
                .develop(self.brightness, self.noise, &sensor, part);
            std::hint::black_box(image.unwrap());
            is_shown();
        };
        if self.overlaps {
            std::thread::scope(|scope| {
                // Hands over only what is waited for, so there are never more than two.
                let (sender, sensors) = std::sync::mpsc::sync_channel(0);
                let (read, parts) = (&read, &parts);
                scope.spawn(move || {
                    for &part in parts {
                        sender.send((read(part), part)).unwrap();
                    }
                });
                for (sensor, part) in sensors {
                    show(sensor, part);
                }
            });
        } else {
            for &part in &parts {
                show(read(part), part);
            }
        }
        let jobs = parts.len() as u32;
        ((columns.1 - columns.0) * (rows.1 - rows.0), jobs)
    }
}

/// The middle one and the longest.
fn times(seconds: &mut [f64]) -> String {
    seconds.sort_by(f64::total_cmp);
    let longest = seconds.last().unwrap();
    format!("{:.2} ({longest:.2}) s", seconds[seconds.len() / 2])
}

/// The most megabytes that this program and all its helpers together had.
fn memory_while(work: impl FnOnce()) -> (u64, u64) {
    let is_done = AtomicBool::new(false);
    let most = Mutex::new((0, 0));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !is_done.load(Ordering::Relaxed) {
                let (app, helpers) = memory();
                let mut most = most.lock().unwrap();
                *most = (most.0.max(app), most.1.max(helpers));
                drop(most);
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        work();
        is_done.store(true, Ordering::Relaxed);
    });
    most.into_inner().unwrap()
}

fn memory() -> (u64, u64) {
    let own = std::process::id().to_string();
    let list = Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss=,comm="])
        .output();
    let list = String::from_utf8_lossy(&list.unwrap().stdout).into_owned();
    let (mut app, mut helpers) = (0, 0);
    for line in list.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [pid, parent, size, name, ..] = fields[..] else {
            continue;
        };
        let size: u64 = size.parse().unwrap_or(0);
        if pid == own {
            app = size;
        } else if parent == own && name.ends_with("measure_pieces") {
            helpers += size;
        }
    }
    (app / 1024, helpers / 1024)
}
