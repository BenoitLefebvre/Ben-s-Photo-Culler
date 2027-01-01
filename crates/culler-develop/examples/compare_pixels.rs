//! Compares ways to fill in the colors that a pixel of the sensor lacks: that of
//! the app, LibRaw's usual one, and one that follows edges.
//!
//! `cargo run --release -p culler-develop --example compare_pixels <mode> <out> [index]`
//!
//! `list` counts the photos in `CULLER_SAMPLES` and `CULLER_EXPORTS`. `pixels`
//! writes photo `index` developed with every pixel, as bytes. `truth` takes the
//! photo reduced, where every pixel has all colors, leaves one of them, and says
//! how far each way is from what was there. `exports` compares with Lightroom.
//! `whole` develops it in pieces, and says how far their brightness is from that
//! of the picture of 2560 pixels, and how long they take. `levels` writes the
//! sharpest piece with every pixel, and the same place with half of them. `crops`
//! says whether the crop of the sidecar is read with every pixel for the normal
//! view, and writes that view with both readers; left, top, right and bottom of
//! another crop can follow. `mosaic` writes squares of 2 x 2 of the sensor, in
//! which red and blue are half a pixel away from green.

#[path = "../tests/support/compare.rs"]
#[allow(dead_code)]
mod compare;
#[path = "../tests/support/detail.rs"]
mod detail;

use compare::{P3_TO_XYZ, ciede2000, to_lab};
use culler_develop::{
    Geometry, Params, develop_raw, develop_raw_and_brightness, noise_patches, sensor_edge,
    sensor_part, uses_lens_profile, white_balance, whole,
};
use culler_image::raw::RawFile;
use culler_image::{DecoderPool, Frame, PixelBuf, Sensor, SensorBuf};
use culler_xmp::Develop;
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
        "whole" => whole_photo(photo, &about),
        "levels" => levels(photo, &about, out),
        "crops" => crops(photo, &about, out, &rest[2..]),
        "mosaic" => mosaic(photo, &about, out),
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
    let mut file = RawFile::open(raw).unwrap();
    let mut edges = SensorBuf {
        width: own.width,
        height: own.height,
        rgb: Vec::new(),
    };
    let start = Instant::now();
    for top in (0..own.height).step_by(1024) {
        let strip = Frame {
            top,
            height: 1024.min(own.height - top),
            ..whole
        };
        edges
            .rgb
            .extend(file.piece(strip, multipliers, 4).unwrap().rgb);
    }
    eprintln!("{:.2} s for all pixels", start.elapsed().as_secs_f64());
    [own, libraw, edges]
}

fn pixels(photo: &Photo, about: &Sensor, out: &Path) {
    for (name, pixels) in WAYS.iter().zip(read(&photo.raw, about.multipliers)) {
        let image = develop(photo, about, pixels, false);
        let file = format!("{name}-{}x{}.rgb", image.width, image.height);
        std::fs::write(out.join(file), image.rgb).unwrap();
    }
}

/// Pieces against the picture that is shown before them.
fn whole_photo(photo: &Photo, about: &Sensor) {
    const EDGE: u32 = 2560;
    const SIDE: u32 = 1024;
    let own = Params::from_develop(&photo.develop);
    let strong = Params {
        exposure: own.exposure + 0.5,
        shadows: 90.0,
        highlights: -90.0,
        ..own.clone()
    };
    let full = about.full_size;
    let wide = 4000.0 / full.0.max(full.1) as f32;
    let middle = culler_xmp::Crop {
        left: 0.5 - wide / 2.0,
        top: 0.5 - wide / 2.0,
        right: 0.5 + wide / 2.0,
        bottom: 0.5 + wide / 2.0,
        angle: 0.0,
    };
    let mut file = RawFile::open(&photo.raw).unwrap();
    for (name, params, crop) in [
        ("own", own, None),
        ("strong", strong.clone(), None),
        ("strong crop", strong, Some(middle)),
    ] {
        let g = Geometry {
            orientation: about.orientation,
            crop,
        };
        let white = white_balance(about, &params).unwrap();
        let with_lens = uses_lens_profile(&photo.develop);
        let sensor = |pixels: SensorBuf, origin: (u32, u32), reduced: u32| Sensor {
            pixels,
            origin,
            reduced,
            neutral_for: Some(white),
            ..about.clone()
        };
        let large = match sensor_part(full, &g, EDGE) {
            Some(part) => {
                let pixels = file.sensor_part(part, white).unwrap();
                sensor(pixels, (part.left, part.top), 1)
            }
            None => {
                let edge = sensor_edge(full, &g, EDGE);
                let long = full.0.max(full.1);
                let by = [8, 6, 4].into_iter().find(|by| long / by >= edge);
                let by = by.unwrap_or(2);
                sensor(file.sensor_for(by, white).unwrap(), (0, 0), by)
            }
        };
        let by = large.reduced;
        let made = develop_raw_and_brightness(&large, &g, &params, Some(EDGE), with_lens);
        let (large, brightness) = made.unwrap();

        let start = Instant::now();
        let mut patches = Vec::new();
        for place in noise_patches(full) {
            let pixels = file.piece(place, white, 1).unwrap();
            patches.push(sensor(pixels, (place.left, place.top), 1));
        }
        let for_patches = start.elapsed().as_secs_f64();
        let start = Instant::now();
        let whole = whole(about, &g, &params, with_lens).unwrap();
        let noise = whole.noise(&patches).unwrap();
        let for_whole = start.elapsed().as_secs_f64();

        let size = whole.size(1);
        let (mut sums, mut count, mut worst) = ([0.0; 3], 0.0, 0.0_f64);
        let (mut reading, mut developing) = (Vec::new(), Vec::new());
        for top in (0..size.1).step_by(SIDE as usize) {
            for left in (0..size.0).step_by(SIDE as usize) {
                let part = Frame {
                    left,
                    top,
                    width: SIDE.min(size.0 - left),
                    height: SIDE.min(size.1 - top),
                };
                let place = whole.sensor_frame(part, 1).unwrap();
                let start = Instant::now();
                let pixels = file.piece(place, white, 1).unwrap();
                reading.push(start.elapsed().as_secs_f64());
                let start = Instant::now();
                let read = sensor(pixels, (place.left, place.top), 1);
                let image = whole.develop(&brightness, &noise, &read, part).unwrap();
                developing.push(start.elapsed().as_secs_f64());
                let ours = mean(&image, [0.0, 0.0, 1.0, 1.0]);
                let place = |v: u32, of: u32| f64::from(v) / f64::from(of);
                let theirs = mean(
                    &large,
                    [
                        place(left, size.0),
                        place(top, size.1),
                        place(left + part.width, size.0),
                        place(top + part.height, size.1),
                    ],
                );
                let weight = f64::from(part.width) * f64::from(part.height);
                count += weight;
                for c in 0..3 {
                    sums[c] += (ours[c] - theirs[c]) * weight;
                    if part.width.min(part.height) == SIDE {
                        worst = worst.max((ours[c] - theirs[c]).abs());
                    }
                }
            }
        }
        for times in [&mut reading, &mut developing] {
            times.sort_by(f64::total_cmp);
        }
        println!(
            "{} {name}, by {by}: levels apart {:.2?}, in one piece {worst:.2}; patches {:.0} ms, whole {:.0} ms, a piece {:.0} + {:.0} ms",
            about.model,
            sums.map(|sum| sum / count),
            for_patches * 1000.0,
            for_whole * 1000.0,
            reading[reading.len() / 2] * 1000.0,
            developing[developing.len() / 2] * 1000.0
        );
    }
}

fn crops(photo: &Photo, about: &Sensor, out: &Path, edges: &[String]) {
    const EDGE: u32 = 2560;
    const ROUNDS: usize = 3;
    let full = about.full_size;
    let params = Params::from_develop(&photo.develop);
    let white = white_balance(about, &params).unwrap();
    let with_lens = uses_lens_profile(&photo.develop);
    let g = Geometry {
        orientation: photo.orientation.unwrap_or(about.orientation),
        crop: match edges
            .iter()
            .map(|edge| edge.parse().unwrap())
            .collect::<Vec<f32>>()[..]
        {
            [left, top, right, bottom] => Some(culler_xmp::Crop {
                left,
                top,
                right,
                bottom,
                angle: 0.0,
            }),
            _ => photo.develop.crop,
        },
    };
    let size = whole(about, &g, &params, with_lens).unwrap().size(1);
    let thumbnail = sensor_part(full, &g, 512).is_some();
    let Some(part) = sensor_part(full, &g, EDGE) else {
        println!("{}: {size:?} reduced", about.model);
        return;
    };
    let mut file = RawFile::open(&photo.raw).unwrap();
    // Unpacks it, which both need.
    file.sensor_for(8, white).unwrap();
    let mut made = Vec::new();
    for is_new in [false, true] {
        let (mut reading, mut developing) = (Vec::new(), Vec::new());
        let mut image = None;
        for _ in 0..ROUNDS {
            let start = Instant::now();
            let pixels = match is_new {
                true => file.piece(part, white, 4),
                false => file.sensor_part(part, about.multipliers),
            };
            let sensor = Sensor {
                pixels: pixels.unwrap(),
                origin: (part.left, part.top),
                reduced: 1,
                neutral_for: is_new.then_some(white),
                ..about.clone()
            };
            reading.push(start.elapsed().as_secs_f64());
            let start = Instant::now();
            image = develop_raw(&sensor, &g, &params, Some(EDGE), with_lens);
            developing.push(start.elapsed().as_secs_f64());
        }
        reading.sort_by(f64::total_cmp);
        developing.sort_by(f64::total_cmp);
        let image = image.unwrap();
        let name = if is_new { "new" } else { "now" };
        let file = format!("crop-{name}-{}x{}.rgb", image.width, image.height);
        std::fs::write(out.join(file), &image.rgb).unwrap();
        made.push((reading[ROUNDS / 2], developing[ROUNDS / 2], image));
    }
    let [(now_read, now_made, now), (new_read, new_made, new)] = &made[..] else {
        unreachable!();
    };
    let all = [0.0, 0.0, 1.0, 1.0];
    let (a, b) = (mean(now, all), mean(new, all));
    println!(
        "{}: {size:?} every pixel, thumbnail {thumbnail}, {:.1} MP; reading {now_read:.2} -> \
         {new_read:.2} s, developing {now_made:.2} -> {new_made:.2} s; mean {a:.2?} -> {b:.2?}",
        about.model,
        f64::from(part.width) * f64::from(part.height) / 1e6,
    );
}

fn mosaic(photo: &Photo, about: &Sensor, out: &Path) {
    let params = Params::from_develop(&photo.develop);
    let white = white_balance(about, &params).unwrap();
    let pixels = RawFile::open(&photo.raw).unwrap().sensor(2).unwrap();
    let file = format!("mosaic-{}x{}.u16", pixels.width, pixels.height);
    std::fs::write(out.join(file), bytemuck::cast_slice(&pixels.rgb)).unwrap();
    println!("{} {white:?} {}", about.model, about.lens);
}

fn levels(photo: &Photo, about: &Sensor, out: &Path) {
    const SIDE: u32 = 1024;
    let params = Params::from_develop(&photo.develop);
    let g = Geometry {
        orientation: 1,
        crop: None,
    };
    let mut file = RawFile::open(&photo.raw).unwrap();
    let white = white_balance(about, &params).unwrap();
    let whole = whole(about, &g, &params, uses_lens_profile(&photo.develop)).unwrap();
    let mut read = |place: Frame, by: u32| Sensor {
        pixels: match by {
            1 => file.piece(place, white, 4).unwrap(),
            _ => file.sensor_for_part(by, place, white).unwrap(),
        },
        origin: (place.left, place.top),
        reduced: by,
        neutral_for: Some(white),
        ..about.clone()
    };
    let (width, height) = about.full_size;
    let all = Frame {
        left: 0,
        top: 0,
        width: width / 4 * 4,
        height: height / 4 * 4,
    };
    let brightness = whole.brightness(&read(all, 4), 2560).unwrap();
    let mut piece = |left: u32, top: u32, by: u32| {
        let patches: Vec<Sensor> = noise_patches(about.full_size)
            .into_iter()
            .map(|place| read(place, by))
            .collect();
        let noise = whole.noise(&patches).unwrap();
        let part = Frame {
            left: left / by,
            top: top / by,
            width: SIDE / by,
            height: SIDE / by,
        };
        let sensor = read(whole.sensor_frame(part, by).unwrap(), by);
        whole.develop(&brightness, &noise, &sensor, part).unwrap()
    };
    // Of green in means of 4 x 4, or noise would count.
    let detail = |image: &PixelBuf| -> u32 {
        let across = (SIDE / 4) as usize;
        let mut small = vec![0_u32; across * across];
        for (i, pixel) in image.rgb.as_chunks::<3>().0.iter().enumerate() {
            let (x, y) = (i % SIDE as usize, i / SIDE as usize);
            small[y / 4 * across + x / 4] += u32::from(pixel[1]);
        }
        let steps = small.windows(2).map(|v| v[0].abs_diff(v[1]) / 16);
        steps.filter(|&step| step > 30).sum()
    };
    let places = (0..height / SIDE).flat_map(|y| (0..width / SIDE).map(move |x| (x, y)));
    let made = places.map(|(x, y)| (x * SIDE, y * SIDE, piece(x * SIDE, y * SIDE, 1)));
    let (left, top, fine) = made.max_by_key(|(_, _, image)| detail(image)).unwrap();
    for (name, image) in [("fine", fine), ("half", piece(left, top, 2))] {
        std::fs::write(out.join(format!("level-{name}.rgb")), image.rgb).unwrap();
    }
}

/// The mean of each color in an area, given in parts of the width and height.
fn mean(image: &PixelBuf, [left, top, right, bottom]: [f64; 4]) -> [f64; 3] {
    let at = |v: f64, of: u32| (v * f64::from(of)).round() as usize;
    let (left, right) = (at(left, image.width), at(right, image.width));
    let rows = image.rgb.chunks_exact(image.width as usize * 3);
    let (mut sums, mut count) = ([0_u64; 3], 0_u64);
    for row in rows
        .take(at(bottom, image.height))
        .skip(at(top, image.height))
    {
        for pixel in &row.as_chunks::<3>().0[left..right] {
            for c in 0..3 {
                sums[c] += u64::from(pixel[c]);
            }
            count += 1;
        }
    }
    sums.map(|sum| sum as f64 / count.max(1) as f64)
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
