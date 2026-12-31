//! Compares ways to fill in the colors that a pixel of the sensor lacks: that of
//! the app, LibRaw's usual one, and one that follows edges.
//!
//! `cargo run --release -p culler-develop --example compare_pixels <mode> <out> [index]`
//!
//! `list` counts the photos in `CULLER_SAMPLES` and `CULLER_EXPORTS`. `pixels`
//! writes photo `index` developed with every pixel, as bytes. `truth` takes the
//! photo reduced, where every pixel has all colors, leaves one of them, and says
//! how far each way is from what was there. `exports` compares with Lightroom.

#[path = "../tests/support/compare.rs"]
#[allow(dead_code)]
mod compare;
#[path = "../tests/support/detail.rs"]
mod detail;
#[path = "../tests/support/fill.rs"]
mod fill;

use compare::{P3_TO_XYZ, ciede2000, to_lab};
use culler_develop::{Geometry, Params, develop_raw, uses_lens_profile};
use culler_image::raw::RawFile;
use culler_image::{DecoderPool, Frame, PixelBuf, SENSOR_BLACK, SENSOR_RANGE, Sensor, SensorBuf};
use culler_xmp::Develop;
use fill::Mosaic;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::time::Instant;

struct Photo {
    raw: PathBuf,
    develop: Develop,
    export: Option<PathBuf>,
    orientation: Option<u8>,
}

fn photos() -> Vec<Photo> {
    let mut photos = Vec::new();
    for folder in ["CULLER_SAMPLES", "CULLER_EXPORTS"] {
        let folder = std::env::var_os(folder).expect("CULLER_SAMPLES and CULLER_EXPORTS");
        let files = std::fs::read_dir(folder).unwrap();
        let mut files: Vec<PathBuf> = files.map(|file| file.unwrap().path()).collect();
        files.sort();
        for raw in &files {
            let kind = raw.extension().unwrap_or_default().to_ascii_lowercase();
            if kind != "cr3" && kind != "raf" {
                continue;
            }
            let sidecar = std::fs::read(raw.with_extension("xmp")).ok();
            let xmp = sidecar.and_then(|sidecar| culler_xmp::parse(&sidecar).ok());
            let export = raw.with_extension("lightroom.jpg");
            photos.push(Photo {
                raw: raw.clone(),
                orientation: xmp.as_ref().and_then(|xmp| xmp.orientation),
                develop: xmp.and_then(|xmp| xmp.develop).unwrap_or_default(),
                export: export.exists().then_some(export),
            });
        }
    }
    photos
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [mode, rest @ ..] = &args[..] else {
        // The pool starts this program as its helper, without arguments.
        culler_image::helper_main()
    };
    let photos = photos();
    if mode == "list" {
        println!("{}", photos.len());
        return;
    }
    let photo = &photos[rest[1].parse::<usize>().unwrap()];
    let out = Path::new(&rest[0]);
    let pool = DecoderPool::new(std::env::current_exe().unwrap(), 1);
    let about = pool.sensor_colors(&photo.raw).unwrap();
    drop(pool);
    match mode.as_str() {
        "pixels" => pixels(photo, &about, out),
        "exports" => exports(photo, &about),
        "truth" => {
            for by in [2, 4] {
                truth(photo, &about, by, out);
            }
        }
        _ => panic!("what is {mode}?"),
    }
}

fn develop(photo: &Photo, about: &Sensor, pixels: SensorBuf, for_export: bool) -> PixelBuf {
    let geometry = Geometry {
        orientation: if for_export {
            photo.orientation.unwrap_or(about.orientation)
        } else {
            1
        },
        crop: photo.develop.crop.filter(|_| for_export),
    };
    let sensor = Sensor {
        full_size: (pixels.width, pixels.height),
        pixels,
        origin: (0, 0),
        reduced: 1,
        ..about.clone()
    };
    let params = Params::from_develop(&photo.develop);
    let with_lens = uses_lens_profile(&photo.develop);
    let edge = for_export.then_some(2500);
    develop_raw(&sensor, &geometry, &params, edge, with_lens).expect("a known camera")
}

const WAYS: [&str; 3] = ["own", "libraw-balanced", "edges"];

/// Every pixel in each of the `WAYS`.
fn read(raw: &Path, multipliers: [f32; 3]) -> [SensorBuf; 3] {
    let mut file = RawFile::open(raw).unwrap();
    let frame = file.info().frame;
    let whole = Frame {
        left: 0,
        top: 0,
        ..frame
    };
    let own = file.sensor_part(whole, multipliers).unwrap();
    let mut file = RawFile::open(raw).unwrap();
    let libraw = file.every_pixel(3, multipliers, || {}).unwrap();
    let mosaic = mosaic(&own, &libraw, multipliers);
    let start = Instant::now();
    for _ in 0..4 {
        std::hint::black_box(fill::one(&mosaic, 256, 256));
    }
    let piece = start.elapsed() / 4;
    eprintln!(
        "{:.1} ms for a piece on one core",
        piece.as_secs_f64() * 1000.0
    );
    let rgb = fill::fill(&mosaic).into_iter().flat_map(|pixel| {
        [0, 1, 2].map(|c| {
            let level = pixel[c] / multipliers[c] * SENSOR_RANGE + SENSOR_BLACK;
            (level + 0.5).clamp(0.0, 65535.0) as u16
        })
    });
    let edges = SensorBuf {
        width: own.width,
        height: own.height,
        rgb: rgb.collect(),
    };
    [own, libraw, edges]
}

/// Takes the measured color of each pixel. Where red is shows in what both ways
/// leave alone.
fn mosaic(own: &SensorBuf, other: &SensorBuf, multipliers: [f32; 3]) -> Mosaic {
    assert_eq!((own.width, own.height), (other.width, other.height));
    let (width, height) = (own.width as usize, own.height as usize);
    let (a, b) = (own.rgb.as_chunks::<3>().0, other.rgb.as_chunks::<3>().0);
    let apart = |place: (usize, usize), color: usize| {
        let (mut sum, mut count) = (0.0, 0.0);
        for y in (place.1..height).step_by(38) {
            for x in (place.0..width).step_by(22) {
                let i = y * width + x;
                // LibRaw cuts off what is below black.
                if a[i][color] > 2000 {
                    sum += (f64::from(a[i][color]) - f64::from(b[i][color])).abs();
                    count += 1.0;
                }
            }
        }
        sum / count
    };
    let places = [(0, 0), (1, 0), (0, 1), (1, 1)];
    let best = places.map(|place| (apart(place, 0), place));
    let red = best.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    assert!(red.0 < 4.0, "the ways do not fit together: {best:?}");
    let mut mosaic = Mosaic {
        width,
        height,
        values: Vec::new(),
        red: red.1,
    };
    let values = a.par_iter().enumerate().map(|(i, pixel)| {
        let color = mosaic.color(i % width, i / width);
        (f32::from(pixel[color]) - SENSOR_BLACK) / SENSOR_RANGE * multipliers[color]
    });
    mosaic.values = values.collect();
    mosaic
}

fn pixels(photo: &Photo, about: &Sensor, out: &Path) {
    for (name, pixels) in WAYS.iter().zip(read(&photo.raw, about.multipliers)) {
        let image = develop(photo, about, pixels, false);
        let file = format!("{name}-{}x{}.rgb", image.width, image.height);
        std::fs::write(out.join(file), image.rgb).unwrap();
    }
}

/// The detail at edges as a part of that of the export, and the grain.
fn exports(photo: &Photo, about: &Sensor) {
    let Some(export) = &photo.export else {
        return;
    };
    let export = image::open(export).unwrap().into_rgb8();
    let export = PixelBuf {
        width: export.width(),
        height: export.height(),
        rgb: export.into_raw(),
    };
    for (name, pixels) in WAYS.iter().zip(read(&photo.raw, about.multipliers)) {
        let image = develop(photo, about, pixels, true);
        let [ours, theirs] = detail::detail(&image, &export);
        let part = |a: detail::Bands, b: detail::Bands| [0, 1, 2].map(|i| a[i] / b[i]);
        println!(
            "{} {name}: edges {:.3?} outlines {:.3?} flat {:.3?}",
            about.model,
            part(ours.edges, theirs.edges),
            part(ours.outlines, theirs.outlines),
            part(ours.flat, theirs.flat)
        );
    }
}

fn truth(photo: &Photo, about: &Sensor, by: u32, out: &Path) {
    let full = RawFile::open(&photo.raw).unwrap().sensor(by).unwrap();
    let (width, height) = (full.width & !1, full.height & !1);
    // LibRaw leaves pixels at the edges out if they do not fill its pattern.
    let (width, height) = (width - width % 4, height - height % 4);
    let row = full.width as usize * 3;
    let truth = SensorBuf {
        width,
        height,
        rgb: full
            .rgb
            .chunks_exact(row)
            .take(height as usize)
            .flat_map(|row| &row[..width as usize * 3])
            .copied()
            .collect(),
    };
    let dng = out.join("made-up.dng");
    std::fs::write(&dng, dng_of(&truth, about)).unwrap();
    let made = read(&dng, about.multipliers);
    std::fs::remove_file(&dng).unwrap();
    let wanted = develop(photo, about, truth, false);
    let lab = |image: &PixelBuf| -> Vec<[f64; 3]> {
        let pixels = image.rgb.as_chunks::<3>().0;
        pixels.par_iter().map(|&p| to_lab(p, &P3_TO_XYZ)).collect()
    };
    let wanted = lab(&wanted);
    let across = width as usize;
    let is_edge = |i: usize| {
        let at = |i: usize| wanted.get(i).map_or(0.0, |lab| lab[0]);
        let left = at(i.wrapping_sub(1));
        (at(i + 1) - left).hypot(at(i + across) - at(i.wrapping_sub(across))) / 2.0 > 6.0
    };
    let edges: Vec<bool> = (0..wanted.len()).into_par_iter().map(is_edge).collect();
    for (name, pixels) in WAYS.iter().zip(made) {
        let image = lab(&develop(photo, about, pixels, false));
        let pairs = image.par_iter().zip(&wanted).zip(&edges);
        // How far away: all of it, only lightness, only color. Everywhere and at
        // edges.
        let zero = || ([0.0; 6], [0_u64; 2]);
        let (sums, counts) = pairs
            .fold(zero, |(mut sums, mut counts), ((a, b), &is_edge)| {
                let off = [
                    ciede2000(*a, *b),
                    (a[0] - b[0]).abs(),
                    (a[1] - b[1]).hypot(a[2] - b[2]),
                ];
                for (group, counts_here) in [true, is_edge].into_iter().enumerate() {
                    if counts_here {
                        for i in 0..3 {
                            sums[group * 3 + i] += off[i];
                        }
                        counts[group] += 1;
                    }
                }
                (sums, counts)
            })
            .reduce(zero, |(a, n), (b, m)| {
                (
                    std::array::from_fn(|i| a[i] + b[i]),
                    [n[0] + m[0], n[1] + m[1]],
                )
            });
        let mean = |i: usize| sums[i] / counts[i / 3].max(1) as f64;
        println!(
            "{} by {by} {name}: all {:.3} {:.3} {:.3} edges {:.3} {:.3} {:.3} ({:.1}%)",
            about.model,
            mean(0),
            mean(1),
            mean(2),
            mean(3),
            mean(4),
            mean(5),
            100.0 * counts[1] as f64 / counts[0] as f64
        );
    }
}

/// A RAW file that has one color of each pixel, red first.
fn dng_of(pixels: &SensorBuf, about: &Sensor) -> Vec<u8> {
    let (width, height) = (pixels.width, pixels.height);
    let words =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let halves =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let ratios = |values: &[f32]| -> Vec<u8> {
        let values = values.iter().map(|v| (v * 10_000.0).round() as i32);
        values
            .flat_map(|v| [v.to_le_bytes(), 10_000_i32.to_le_bytes()])
            .flatten()
            .collect()
    };
    const AT: u32 = 4096;
    let neutral = about.multipliers.map(|m| 1.0 / m);
    let entries: Vec<(u16, u16, Vec<u8>)> = vec![
        (254, 4, words(&[0])),
        (256, 4, words(&[width])),
        (257, 4, words(&[height])),
        (258, 3, halves(&[16])),
        (259, 3, halves(&[1])),
        (262, 3, halves(&[32803])),
        (271, 2, b"Foo Cameras\0".to_vec()),
        (272, 2, b"X-1\0".to_vec()),
        (273, 4, words(&[AT])),
        (274, 3, halves(&[1])),
        (277, 3, halves(&[1])),
        (278, 4, words(&[height])),
        (279, 4, words(&[width * height * 2])),
        (33421, 3, halves(&[2, 2])),
        (33422, 1, vec![0, 1, 1, 2]),
        (50706, 1, vec![1, 4, 0, 0]),
        (50708, 2, b"Foo Cameras X-1\0".to_vec()),
        (50714, 4, words(&[2000])),
        (50717, 4, words(&[62000])),
        (50721, 10, ratios(about.cam_xyz.as_flattened())),
        (50728, 5, ratios(&neutral)),
        (50778, 3, halves(&[21])),
    ];
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend((entries.len() as u16).to_le_bytes());
    let mut values = Vec::new();
    let values_at = 8 + 2 + entries.len() * 12 + 4;
    for (tag, kind, bytes) in &entries {
        let size = [0, 1, 1, 2, 4, 8, 0, 0, 0, 0, 8][usize::from(*kind)];
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(((bytes.len() / size) as u32).to_le_bytes());
        let mut value = bytes.clone();
        if value.len() > 4 {
            value = words(&[(values_at + values.len()) as u32]);
            values.extend(bytes);
            values.resize(values.len().next_multiple_of(2), 0);
        }
        value.resize(4, 0);
        out.extend(value);
    }
    out.extend([0; 4]);
    out.extend(values);
    assert!(out.len() <= AT as usize);
    out.resize(AT as usize, 0);
    let pixels = pixels.rgb.as_chunks::<3>().0;
    out.extend(pixels.iter().enumerate().flat_map(|(i, pixel)| {
        let (x, y) = (i % width as usize, i / width as usize);
        pixel[(x & 1) + (y & 1)].to_le_bytes()
    }));
    out
}
