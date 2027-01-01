//! Measures how long it takes until a RAW photo is sharp after zooming in, as the
//! app will do it, and the memory for that.
//!
//! `cargo run --release -p culler-develop --example measure_pieces <rounds> <photo>...`
//!
//! For each photo and zoom, on a view of 5120 x 2880 pixels, with pieces of 1024 and
//! 512 and with exactly what is seen: `ready` is unpacking, noise and tables, `first`
//! the time to the first pieces and `view` to all of them, both from the start; `column`
//! and `row` are one more of them after a pan. `overlapped` reads the next pieces while
//! the last ones are developed. `brightness` is measuring that again, for when the
//! smaller picture did not leave it. The number in brackets is the longest.
//!
//! Memory is what the system charges for, at most: this program, its helper, and both
//! at the same time. Nothing about a photo is printed but its camera.

use culler_develop::{
    Brightness, Geometry, Job, Noise, Params, Whole, develop_raw_and_brightness, noise_patches,
    sensor_edge, white_balance, whole,
};
use culler_image::{ColorShift, DecoderPool, FileStamp, Frame, KeptRaw, Sensor};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const VIEW: (u32, u32) = (5120, 2880);
const LARGE: u32 = 2560;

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
    let reduced = pool.sensor_for(path, edge, white, true).unwrap();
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
    println!("  brightness again {}", times(&mut again));
    let shift = &reduced.shift.clone();
    drop((large, reduced));
    // Without the helper that has read the photo.
    let pool = &DecoderPool::new(std::env::current_exe().unwrap(), 1);
    println!("  before: {} MB", memory().0);

    let stamp = FileStamp::of(path).unwrap();
    for (zoom, by, side) in [(0.51, 2), (0.71, 1), (1.0, 1)]
        .into_iter()
        .flat_map(|(zoom, by)| [1024, 512, 1].map(|side| (zoom, by, side)))
    {
        for overlaps in [false, true] {
            let mut kinds: [Vec<f64>; 5] = Default::default();
            let (mut jobs, mut pixels) = (0, 0);
            let memory = memory_while(|| {
                for _ in 0..rounds {
                    let start = Instant::now();
                    let since = |start: Instant| start.elapsed().as_secs_f64();
                    let kept = KeptRaw::new(pool, path.into(), stamp);
                    let about = kept.keep().unwrap();
                    let whole = whole(&about, &g, &p, true).unwrap();
                    let frames = noise_patches(about.full_size);
                    let noise = whole.noise(&kept.pieces(&frames, by, white, shift).unwrap());
                    let photo = Photo {
                        kept: &kept,
                        whole: &whole,
                        brightness: &brightness,
                        noise: &noise.unwrap(),
                        by,
                        shift,
                        overlaps,
                    };
                    kinds[0].push(since(start));
                    let shown = photo.view(zoom);
                    let mut first = None;
                    let parts = whole.jobs(shown, side, by);
                    photo.develop(&parts, || {
                        first.get_or_insert_with(|| since(start));
                    });
                    kinds[2].push(since(start));
                    kinds[1].push(first.unwrap());
                    jobs = parts.len();
                    pixels = parts
                        .iter()
                        .map(|job| job.part.width * job.part.height)
                        .sum();
                    if side > 1 {
                        let (left, top) = (shown.left.max(side), shown.top.max(side));
                        let column = Frame {
                            left: left / side * side - side,
                            width: side,
                            ..shown
                        };
                        let row = Frame {
                            top: top / side * side - side,
                            height: side,
                            ..shown
                        };
                        for (kind, shown) in [(3, column), (4, row)] {
                            let start = Instant::now();
                            photo.develop(&whole.jobs(shown, side, by), || {});
                            kinds[kind].push(since(start));
                        }
                    }
                }
            });
            let way = match side {
                1 => "exactly".into(),
                _ => format!("by {side}"),
            };
            let [ready, first, view, column, row] = kinds.each_mut().map(|kind| times(kind));
            println!(
                "  {:3.0}% {way}{}, {:.1} MP in {jobs} jobs: ready {ready}, first {first}, \
                 view {view}, column {column}, row {row}; \
                 memory {} + {} MB, together {}",
                zoom * 100.0,
                if overlaps { " overlapped" } else { "" },
                f64::from(pixels) / 1e6,
                memory.0,
                memory.1,
                memory.2
            );
        }
    }
}

struct Photo<'a> {
    kept: &'a KeptRaw,
    whole: &'a Whole,
    brightness: &'a Brightness,
    noise: &'a Noise,
    by: u32,
    shift: &'a ColorShift,
    overlaps: bool,
}

impl Photo<'_> {
    /// What the middle of the photo shows.
    fn view(&self, zoom: f64) -> Frame {
        let size = self.whole.size(self.by);
        let span = |length: u32, view: u32| {
            let shown = f64::from(view) / zoom / f64::from(self.by);
            let shown = (shown as u32).min(length);
            ((length - shown) / 2, shown)
        };
        let ((left, width), (top, height)) = (span(size.0, VIEW.0), span(size.1, VIEW.1));
        Frame {
            left,
            top,
            width,
            height,
        }
    }

    fn develop(&self, jobs: &[Job], mut is_shown: impl FnMut()) {
        let read = |part: Frame| -> Sensor {
            let place = self.whole.sensor_frame(part, self.by).unwrap();
            let white = self.whole.multipliers();
            self.kept.piece(place, self.by, white, self.shift).unwrap()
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
                let read = &read;
                scope.spawn(move || {
                    for &Job { part, .. } in jobs {
                        sender.send((read(part), part)).unwrap();
                    }
                });
                for (sensor, part) in sensors {
                    show(sensor, part);
                }
            });
        } else {
            for &Job { part, .. } in jobs {
                show(read(part), part);
            }
        }
    }
}

/// The middle one and the longest.
fn times(seconds: &mut [f64]) -> String {
    seconds.sort_by(f64::total_cmp);
    let Some(longest) = seconds.last() else {
        return "-".into();
    };
    format!("{:.2} ({longest:.2}) s", seconds[seconds.len() / 2])
}

/// The most megabytes that this program had, its helpers, and all of them at once.
fn memory_while(work: impl FnOnce()) -> (u64, u64, u64) {
    let is_done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let most = scope.spawn(|| {
            let mut most = (0, 0, 0);
            while !is_done.load(Ordering::Relaxed) {
                let (app, helpers) = memory();
                most.0 = app.max(most.0);
                most.1 = helpers.max(most.1);
                most.2 = (app + helpers).max(most.2);
                std::thread::sleep(Duration::from_millis(3));
            }
            most
        });
        work();
        is_done.store(true, Ordering::Relaxed);
        most.join().unwrap()
    })
}

#[cfg(target_os = "macos")]
fn memory() -> (u64, u64) {
    let own = std::process::id() as i32;
    let mut children = [0_i32; 64];
    // SAFETY: the system writes at most as many bytes as it is told there are.
    let count = unsafe {
        let size = size_of_val(&children) as i32;
        libc::proc_listchildpids(own, children.as_mut_ptr().cast(), size)
    };
    let count = usize::try_from(count).unwrap_or(0);
    let helpers = children.iter().take(count).map(|&pid| footprint(pid));
    (footprint(own) / 1_000_000, helpers.sum::<u64>() / 1_000_000)
}

/// What the system charges a process for, also what it has compressed.
#[cfg(target_os = "macos")]
fn footprint(process: i32) -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: this flavor writes one `rusage_info_v2`, and all zeros are a valid one.
    unsafe {
        let place = usage.as_mut_ptr().cast();
        let result = libc::proc_pid_rusage(process, libc::RUSAGE_INFO_V2, place);
        if result == 0 {
            usage.assume_init().ri_phys_footprint
        } else {
            0
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn memory() -> (u64, u64) {
    (0, 0)
}
