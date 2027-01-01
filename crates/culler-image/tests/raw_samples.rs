use culler_image::ImageError;
use culler_image::raw::RawFile;
use culler_image::{Curve, Frame};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Held while decoding. LibRaw already uses every core for one decode; several
/// at once in one process are many times slower and take gigabytes of memory.
fn take_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every sample with one of these extensions. Panics if there are none, so a
/// missing sample folder can never look like a pass.
fn samples(extension: &str) -> Vec<PathBuf> {
    let dir = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES must name a folder");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("CULLER_SAMPLES must be readable")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no {extension} files in CULLER_SAMPLES");
    found
}

fn check_all(extension: &str) {
    let _turn = take_turn();
    for path in samples(extension) {
        let name = path.display();
        let mut raw = RawFile::open(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let info = raw.info().clone();
        assert!(info.width > 5000, "{name}: width {}", info.width);
        assert!(!info.make.is_empty(), "{name}: no make");
        assert!(!info.model.is_empty(), "{name}: no model");
        assert!((1..=8).contains(&info.orientation), "{name}: orientation");

        let large = info
            .thumbs
            .iter()
            .find(|t| t.is_jpeg && t.width.max(t.height) >= 1600)
            .unwrap_or_else(|| panic!("{name}: no large JPEG in {:?}", info.thumbs));
        let jpeg = raw.thumb(large.index).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]), "{name}: not a JPEG");

        let half = raw.decode(true).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(half.width, info.width.div_ceil(2), "{name}");
        assert_eq!(half.height, info.height.div_ceil(2), "{name}");
        assert_eq!(
            half.rgb.len(),
            half.width as usize * half.height as usize * 3
        );
        let mean = half.rgb.iter().map(|&v| u64::from(v)).sum::<u64>() / half.rgb.len() as u64;
        assert!(mean > 0 && mean < 65535, "{name}: mean {mean}");
    }
}

fn check_full_after_half(extension: &str) {
    let _turn = take_turn();
    let path = &samples(extension)[0];
    let mut raw = RawFile::open(path).unwrap();
    raw.decode(true).unwrap();
    let full = raw.decode(false).unwrap();
    assert_eq!(full.width, raw.info().width);
    assert_eq!(full.height, raw.info().height);
    assert_eq!(
        full.rgb.len(),
        full.width as usize * full.height as usize * 3
    );
    assert!(full.rgb.iter().any(|&v| v > 0));
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn cr3_samples_open_and_decode() {
    check_all("cr3");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn raf_samples_open_and_decode() {
    check_all("raf");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn one_file_decodes_at_half_then_full_size() {
    check_full_after_half("cr3");
    check_full_after_half("raf");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn unlisted_thumb_is_no_preview() {
    let mut raw = RawFile::open(&samples("cr3")[0]).unwrap();
    assert!(matches!(raw.thumb(-1), Err(ImageError::NoPreview)));
    assert!(matches!(raw.thumb(999), Err(ImageError::NoPreview)));
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn thumbs_can_be_read_after_decoding() {
    let _turn = take_turn();
    for extension in ["cr3", "raf"] {
        let mut raw = RawFile::open(&samples(extension)[0]).unwrap();
        let indexes: Vec<i32> = raw.info().thumbs.iter().map(|t| t.index).collect();
        let before: Vec<_> = indexes.iter().map(|&i| raw.thumb(i).unwrap()).collect();
        let decoded = raw.decode(true).unwrap();
        let after: Vec<_> = indexes.iter().map(|&i| raw.thumb(i).unwrap()).collect();
        assert!(before == after, "{extension}");
        assert!(raw.decode(true).unwrap() == decoded, "{extension}");
    }
}

/// As when a photo is still being copied into the folder.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn cut_short_files_are_errors_not_garbage() {
    let _turn = take_turn();
    let dir = tempfile::tempdir().unwrap();
    for extension in ["cr3", "raf"] {
        let mut bytes = std::fs::read(&samples(extension)[0]).unwrap();
        bytes.truncate(bytes.len() / 10 * 9);
        let path = dir.path().join("cut").with_extension(extension);
        std::fs::write(&path, bytes).unwrap();
        let mut raw = RawFile::open(&path).unwrap();
        for attempt in 0..2 {
            let result = raw.decode(true);
            assert!(result.is_err(), "{extension}, attempt {attempt}");
        }
        // The previews come before the sensor data and are intact.
        let first = raw.info().thumbs[1].index;
        assert!(raw.thumb(first).is_ok(), "{extension}");
        assert!(raw.decode(true).is_err(), "{extension}");
        assert!(raw.sensor(8).is_err(), "{extension}");
        assert!(raw.sensor(8).is_err(), "{extension}, again");
        assert!(raw.xmp().unwrap().is_some(), "{extension}");
    }
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn sensor_data_agrees_at_two_sizes() {
    let _turn = take_turn();
    for path in ["cr3", "raf"].into_iter().flat_map(samples) {
        let mut raw = RawFile::open(&path).unwrap();
        let fine = raw.sensor(4).unwrap();
        let coarse = raw.sensor(8).unwrap();
        let frame = raw.info().frame;
        let size = (coarse.width, coarse.height);
        assert_eq!(size, (frame.width / 8, frame.height / 8));
        let at = |x: usize, y: usize, c: usize| {
            u32::from(fine.rgb[(y * fine.width as usize + x) * 3 + c])
        };
        let mut largest = 0;
        for (i, &value) in coarse.rgb.iter().enumerate() {
            let (place, c) = (i / 3, i % 3);
            let (x, y) = (place % size.0 as usize * 2, place / size.0 as usize * 2);
            let four = [
                at(x, y, c),
                at(x + 1, y, c),
                at(x, y + 1, c),
                at(x + 1, y + 1, c),
            ];
            // Clamped values cannot be averaged again.
            if four.iter().all(|&v| v > 0 && v < 65535) {
                let mean = four.iter().sum::<u32>() as f64 / 4.0;
                largest = largest.max((mean - f64::from(value)).abs().ceil() as u32);
            }
        }
        assert!(largest <= 2, "off by {largest}");
    }
}

/// Every pixel and averages of 2 x 2 must have the same levels.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn a_part_with_every_pixel_agrees_with_half_the_size() {
    let _turn = take_turn();
    for path in ["cr3", "raf"].into_iter().flat_map(samples) {
        let mut raw = RawFile::open(&path).unwrap();
        let half = raw.sensor(2).unwrap();
        let [red, green, blue, _] = raw.info().as_shot_mul;
        let part = Frame {
            left: 2000,
            top: 1500,
            width: 2048,
            height: 1536,
        };
        let balance = [red / green, 1.0, blue / green];
        let fine = raw.piece(part, balance, 4).unwrap();
        for c in 0..3 {
            let mut off = Vec::new();
            let (mut sum, mut expected) = (0.0, 0.0);
            for y in 0..768_usize {
                for x in 0..1024_usize {
                    let at = |x: usize, y: usize| f64::from(fine.rgb[(y * 2048 + x) * 3 + c]);
                    let (left, top) = (2 * x, 2 * y);
                    let mean = (at(left, top)
                        + at(left + 1, top)
                        + at(left, top + 1)
                        + at(left + 1, top + 1))
                        / 4.0;
                    let place = (y + 750) * half.width as usize + x + 1000;
                    let coarse = f64::from(half.rgb[place * 3 + c]);
                    sum += mean - 2000.0;
                    expected += coarse - 2000.0;
                    off.push((mean - coarse).abs());
                }
            }
            off.sort_by(f64::total_cmp);
            println!(
                "color {c}: {:.4}, usually {:.0} off",
                sum / expected,
                off[off.len() / 2]
            );
            assert!((sum / expected - 1.0).abs() < 0.005, "color {c}");
        }
    }
}

/// Reading the sensor data and developing do not disturb each other, though
/// LibRaw subtracts black from its own copy when it develops.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn sensor_data_is_the_same_after_developing() {
    let _turn = take_turn();
    for extension in ["cr3", "raf"] {
        let mut raw = RawFile::open(&samples(extension)[0]).unwrap();
        let before = raw.sensor(8).unwrap();
        let developed = raw.decode(true).unwrap();
        assert!(raw.sensor(8).unwrap() == before, "{extension}");
        assert!(raw.decode(true).unwrap() == developed, "{extension}");
        // Black is at 2000: not still there, and not taken off twice.
        let darkest = *before.rgb.iter().min().unwrap();
        println!("{extension}: darkest {darkest}");
        assert!((1500..6000).contains(&darkest), "{extension}: {darkest}");
    }
}

/// Brightness, averaged over squares of a size that need not be whole.
struct Gray {
    width: usize,
    height: usize,
    values: Vec<f64>,
}

impl Gray {
    fn new(width: usize, height: usize, value: impl Fn(usize, usize) -> f64) -> Self {
        let at = |i| value(i % width, i / width);
        let values = (0..width * height).map(at).collect();
        Self {
            width,
            height,
            values,
        }
    }

    /// Part of the image at reduced size, one output pixel for each `by`
    /// input pixels, starting at (`left`, `top`).
    fn sample(&self, left: f64, top: f64, by: f64, width: usize, height: usize) -> Gray {
        let steps = by.ceil() as usize;
        let point = |x: f64, y: f64| {
            let (x, y) = (x.max(0.0), y.max(0.0));
            let (x0, y0) = (x as usize, y as usize);
            let (fx, fy) = (x.fract(), y.fract());
            let get = |x: usize, y: usize| {
                self.values[y.min(self.height - 1) * self.width + x.min(self.width - 1)]
            };
            (get(x0, y0) * (1.0 - fx) + get(x0 + 1, y0) * fx) * (1.0 - fy)
                + (get(x0, y0 + 1) * (1.0 - fx) + get(x0 + 1, y0 + 1) * fx) * fy
        };
        Gray::new(width, height, |x, y| {
            let mut sum = 0.0;
            for i in 0..steps {
                for j in 0..steps {
                    let offset = |n: usize, k: usize| {
                        (n as f64 + (k as f64 + 0.5) / steps as f64) * by - 0.5
                    };
                    sum += point(left + offset(x, i), top + offset(y, j));
                }
            }
            sum / (steps * steps) as f64
        })
    }

    /// How alike two images are, from -1 to 1. Changes between neighbors are
    /// compared, so that brightness and contrast hardly matter.
    fn likeness(&self, other: &Gray) -> f64 {
        let changes = |g: &Gray| -> Vec<f64> {
            let mut out = Vec::new();
            for y in 1..g.height {
                for x in 1..g.width {
                    let at = y * g.width + x;
                    out.push(g.values[at] - g.values[at - 1]);
                    out.push(g.values[at] - g.values[at - g.width]);
                }
            }
            out
        };
        let (a, b) = (changes(self), changes(other));
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
        dot(&a, &b) / (dot(&a, &a) * dot(&b, &b)).sqrt()
    }
}

/// How far the camera's JPEG is from the frame in the decoded image, in pixels
/// of the full-size image, measured at the center of the photo.
fn frame_offset(path: &std::path::Path) -> (f64, f64, f64) {
    let mut raw = RawFile::open(path).unwrap();
    let frame = raw.info().frame;
    let largest = raw.info().thumbs.last().unwrap().index;
    let jpeg = image::load_from_memory(&raw.thumb(largest).unwrap())
        .unwrap()
        .into_luma8();
    let full = raw.decode(false).unwrap();
    // A square root stands in for the display curve.
    let full = Gray::new(full.width as usize, full.height as usize, |x, y| {
        let at = (y * full.width as usize + x) * 3;
        f64::from(full.rgb[at + 1]).sqrt()
    });
    let jpeg = Gray::new(jpeg.width() as usize, jpeg.height() as usize, |x, y| {
        f64::from(jpeg.get_pixel(x as u32, y as u32).0[0])
    });
    let ratio = f64::from(frame.width) / jpeg.width as f64;

    const SIZE: usize = 400;
    let by = 4.0_f64.max(ratio);
    let place = |full: u32| (f64::from(full) - SIZE as f64 * by) / 2.0;
    let (left, top) = (place(frame.width), place(frame.height));
    let wanted = jpeg.sample(left / ratio, top / ratio, by / ratio, SIZE, SIZE);
    let score = |dx: f64, dy: f64| {
        let left = f64::from(frame.left) + left + dx;
        let top = f64::from(frame.top) + top + dy;
        full.sample(left, top, by, SIZE, SIZE).likeness(&wanted)
    };
    let mut best = (0.0, 0.0, score(0.0, 0.0));
    for step in [8.0, 4.0, 2.0, 1.0, 0.5, 0.25] {
        loop {
            let (x, y, _) = best;
            let next = [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)]
                .map(|(dx, dy)| (x + dx, y + dy, score(x + dx, y + dy)))
                .into_iter()
                .max_by(|a, b| a.2.total_cmp(&b.2))
                .unwrap();
            if next.2 <= best.2 {
                break;
            }
            best = next;
        }
    }
    best
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn the_frame_lines_up_with_the_camera_jpeg() {
    let _turn = take_turn();
    for (extension, size) in [("cr3", (8192, 5464)), ("raf", (11648, 8736))] {
        let path = &samples(extension)[0];
        let frame = RawFile::open(path).unwrap().info().frame;
        assert_eq!((frame.width, frame.height), size, "{extension}");
        let (dx, dy, likeness) = frame_offset(path);
        println!("{extension}: {frame:?} is off by {dx}, {dy}; likeness {likeness:.3}");
        assert!(likeness > 0.5, "{extension}: {likeness}");
        assert!(
            dx.abs() <= 2.0 && dy.abs() <= 2.0,
            "{extension}: {dx}, {dy}"
        );
    }
}

#[test]
fn text_and_empty_files_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("text.cr3");
    std::fs::write(&text, "this is not a photo\n".repeat(500)).unwrap();
    let empty = dir.path().join("empty.cr3");
    std::fs::write(&empty, "").unwrap();

    assert!(matches!(
        RawFile::open(&text),
        Err(ImageError::Unsupported(_))
    ));
    assert!(RawFile::open(&empty).is_err());
}

#[test]
fn missing_file_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let Err(ImageError::Io(err)) = RawFile::open(&dir.path().join("gone.cr3")) else {
        panic!("expected an I/O error");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

/// How far tiles beyond 0.3 of the way to the corners usually are from `curve`.
fn usually_left(tiles: &[culler_image::fringes::Tile], color: usize, curve: &Curve) -> f32 {
    let outer = tiles.iter().filter(|tile| tile.distance > 0.3);
    let off =
        outer.filter_map(|tile| Some((tile.shifts[color]?.0 - curve.at(tile.distance)).abs()));
    let mut off: Vec<f32> = off.collect();
    off.sort_by(f32::total_cmp);
    off.get(off.len() / 2).copied().unwrap_or(0.0)
}

/// The Fujifilm samples are from a lens that shifts colors a lot, and the Canon ones
/// from lenses that hardly do. No photo gets worse.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn color_shifts_of_samples_are_found() {
    let _turn = take_turn();
    for extension in ["cr3", "raf"] {
        for (number, path) in (1..).zip(samples(extension)) {
            let mut raw = RawFile::open(&path).unwrap();
            let shift = raw.color_shift(4).unwrap();
            let tiles = raw.color_tiles(4).unwrap();
            for (color, curve) in [shift.red, shift.blue].iter().enumerate() {
                let before = usually_left(&tiles, color, &Curve::default());
                let after = usually_left(&tiles, color, curve);
                println!("{extension} {number}, color {color}: {before:.2} {after:.2}");
                assert!(after <= before);
                let most = if extension == "raf" { 0.35 } else { 0.7 };
                assert!(after <= most, "{extension} {number}: {before} {after}");
            }
        }
    }
}
