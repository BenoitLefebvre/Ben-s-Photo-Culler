//! Compares how public RAW files are decoded and developed here with how a Mac does it.
//!
//! `packaging/public-raws.sh <folder>` fetches the files. Then
//! `CULLER_PUBLIC_RAWS=<folder> cargo test -p culler-develop --test public_raws --
//! --ignored --nocapture` checks them. After a change that is meant to change pictures,
//! CULLER_NEW_VALUES names a file for the new values, to replace `mac.txt` on a Mac.

use culler_develop::{
    Geometry, Params, develop_raw_and_brightness, noise_patches, sensor_edge, white_balance, whole,
};
use culler_image::{DecoderPool, FileStamp, Frame, KeptRaw, PixelBuf, SensorBuf, Want};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::path::{Path, PathBuf};

const FILES: &str = include_str!("public_raws/files.txt");
/// For each picture its file, which one it is, its size, the SHA-256 of all of its
/// numbers, and then for each field of a grid the pixel in its middle and the mean.
const EXPECTED: &str = include_str!("public_raws/mac.txt");
/// Fields across and down.
const GRID: (usize, usize) = (8, 6);
/// Means are kept in this part of a level.
const PART: f64 = 16.0;
const EDGE: u32 = 2560;

/// How far a picture of 8 bits may be from that of the Mac: a single pixel in levels, and
/// the mean of a field in `PART`s of one, so a sixteenth of a level. On the computers
/// of GitHub, Linux and Windows, no compared pixel and no mean differed at all.
///
/// Processors and their math libraries round differently. With a LibRaw that rounds as
/// on Intel, without fused multiplication, 0.002 % of the numbers of a full picture
/// changed, nearly all by 1, and nothing that is developed here. What is seen as another
/// color, a wrong black level for example, moves the means by whole levels.
const LIMIT: (u32, u32) = (1, 1);

/// The same for what the sensor measured, where a level is 1/65535. Those are averages
/// in double precision, so only one that lies between two levels can be rounded
/// otherwise.
const SENSOR_LIMIT: (u32, u32) = (1, 1);

#[derive(Debug, PartialEq)]
struct Values {
    size: String,
    hash: String,
    points: Vec<u32>,
    means: Vec<u32>,
}

impl Values {
    fn of((width, height): (u32, u32), rgb: &[u16]) -> Values {
        let (width, height) = (width as usize, height as usize);
        let pixels = rgb.as_chunks::<3>().0;
        assert_eq!(pixels.len(), width * height);
        let (mut points, mut means) = (Vec::new(), Vec::new());
        for (row, column) in (0..GRID.1).flat_map(|row| (0..GRID.0).map(move |it| (row, it))) {
            let (rows, columns) = (height / GRID.1, width / GRID.0);
            let (top, left) = (row * rows, column * columns);
            points.extend(pixels[(top + rows / 2) * width + left + columns / 2].map(u32::from));
            let mut sums = [0; 3];
            for line in pixels.chunks_exact(width).skip(top).take(rows) {
                for pixel in &line[left..][..columns] {
                    (0..3).for_each(|i| sums[i] += u64::from(pixel[i]));
                }
            }
            let mean = |sum| (sum as f64 / (rows * columns) as f64 * PART).round() as u32;
            means.extend(sums.map(mean));
        }
        let bytes: Vec<u8> = rgb.iter().flat_map(|value| value.to_le_bytes()).collect();
        Values {
            size: format!("{width}x{height}"),
            hash: hex(&Sha256::digest(bytes)),
            points,
            means,
        }
    }

    fn of_image(image: &PixelBuf) -> Values {
        // Once only, for a comparison of whole pictures: Canon developed,
        // Fujifilm close, Leica full.
        static NTH: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let nth = NTH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let (Some(folder), true) = (
            std::env::var_os("CULLER_PICTURES"),
            [2, 7, 13].contains(&nth),
        ) {
            let name = format!("{nth:02}-{}x{}.rgb", image.width, image.height);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(PathBuf::from(folder).join(name), &image.rgb).unwrap();
        }
        let rgb: Vec<u16> = image.rgb.iter().map(|&value| value.into()).collect();
        Self::of((image.width, image.height), &rgb)
    }

    fn of_sensor(image: &SensorBuf) -> Values {
        Self::of((image.width, image.height), &image.rgb)
    }

    fn line(&self, name: &str, picture: &str) -> String {
        let list = |values: &[u32]| {
            let values: Vec<_> = values.iter().map(|value| format!("{value:x}")).collect();
            values.join(",")
        };
        let (points, means) = (list(&self.points), list(&self.means));
        format!(
            "{name} {picture} {} {} {points} {means}",
            self.size, self.hash
        )
    }

    fn expected(name: &str, picture: &str) -> Option<Values> {
        let start = format!("{name} {picture} ");
        let line = EXPECTED
            .lines()
            .find_map(|line| line.strip_prefix(&start))?;
        let [size, hash, points, means] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{name} {picture}: not four values");
        };
        let list = |text: &str| {
            let values = text
                .split(',')
                .map(|it| u32::from_str_radix(it, 16).unwrap());
            values.collect()
        };
        Some(Values {
            size: size.into(),
            hash: hash.into(),
            points: list(points),
            means: list(means),
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").unwrap();
        text
    })
}

fn most(a: &[u32], b: &[u32]) -> u32 {
    assert_eq!(a.len(), b.len());
    let differences = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b));
    differences.max().unwrap()
}

/// What the photo looks like in each way in which the app shows it.
fn pictures(pool: &DecoderPool, path: &Path) -> Vec<(&'static str, Values)> {
    let preview = pool.image(path, Want::Preview { min_edge: EDGE }).unwrap();
    let full = pool.image(path, Want::Full).unwrap();
    let mut all = vec![
        ("preview", Values::of_image(&preview.pixels)),
        ("full", Values::of_image(&full.pixels)),
    ];
    drop((preview, full));
    let sensor = pool.sensor(path, EDGE).unwrap();
    all.push(("sensor", Values::of_sensor(&sensor.pixels)));
    drop(sensor);

    let about = pool.sensor_colors(path).unwrap();
    let params = Params::default();
    let Some(white) = white_balance(&about, &params) else {
        return all;
    };
    let geometry = Geometry {
        orientation: about.orientation,
        crop: None,
    };
    let edge = sensor_edge(about.full_size, &geometry, EDGE);
    let reduced = pool.sensor_for(path, edge, white, true).unwrap();
    let made = develop_raw_and_brightness(&reduced, &geometry, &params, Some(EDGE), true);
    let (image, brightness) = made.unwrap();
    all.push(("developed", Values::of_image(&image)));

    // What is seen of the middle after zooming in.
    let stamp = FileStamp::of(path).unwrap();
    let kept = KeptRaw::new(pool, path.into(), stamp);
    let whole = whole(&about, &geometry, &params, true).unwrap();
    let patches = kept.pieces(&noise_patches(about.full_size), 1, white, &reduced.shift);
    let noise = whole.noise(&patches.unwrap()).unwrap();
    let (width, height) = whole.size(1);
    let shown = Frame {
        left: width / 2048 * 1024,
        top: height / 2048 * 1024,
        width: 1024,
        height: 1024,
    };
    let job = &whole.jobs(shown, 1024, 1)[0];
    let place = whole.sensor_frame(job.part, 1).unwrap();
    let piece = kept.piece(place, 1, whole.multipliers(), &reduced.shift);
    let image = whole.develop(&brightness, &noise, &piece.unwrap(), job.part);
    all.push(("close", Values::of_image(&image.unwrap())));
    all
}

#[test]
#[ignore = "needs CULLER_PUBLIC_RAWS"]
fn public_files_look_as_on_a_mac() {
    let folder = std::env::var_os("CULLER_PUBLIC_RAWS").map(PathBuf::from);
    let folder = folder.expect("CULLER_PUBLIC_RAWS must name a folder");
    let pool = DecoderPool::new(env!("CARGO_BIN_EXE_culler-decoder-develop").into(), 1);
    let (mut new, mut wrong) = (String::new(), Vec::new());
    let files = FILES.lines().filter(|line| !line.starts_with('#'));
    for line in files {
        let [name, sum, ..] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("not a file: {line}");
        };
        let path = folder.join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(hex(&Sha256::digest(bytes)), sum, "{name} is another file");
        for (picture, values) in pictures(&pool, &path) {
            writeln!(new, "{}", values.line(name, picture)).unwrap();
            let Some(expected) = Values::expected(name, picture) else {
                wrong.push(format!("{name}, {picture}: no values"));
                continue;
            };
            if values.size != expected.size {
                wrong.push(format!("{name}, {picture}: {}", values.size));
                continue;
            }
            let point = most(&values.points, &expected.points);
            let mean = most(&values.means, &expected.means);
            let is_same = values.hash == expected.hash;
            // The Mac's whole picture is not known here, only its hash: how many
            // of its numbers differ cannot be counted, only those written down.
            let other = |a: &[u32], b: &[u32]| a.iter().zip(b).filter(|(a, b)| a != b).count();
            let found = format!(
                "{name}, {picture}, {}: {}, a pixel by {point}, a mean by {:.2}, other in {} \
                 of {} pixel values and {} of {} means",
                values.size,
                if is_same { "the same" } else { "different" },
                f64::from(mean) / PART,
                other(&values.points, &expected.points),
                values.points.len(),
                other(&values.means, &expected.means),
                values.means.len()
            );
            println!("{found}");
            let limit = if picture == "sensor" {
                SENSOR_LIMIT
            } else {
                LIMIT
            };
            if point > limit.0 || mean > limit.1 {
                wrong.push(found);
            }
        }
    }
    if let Some(path) = std::env::var_os("CULLER_NEW_VALUES") {
        std::fs::write(path, new).unwrap();
        return;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
