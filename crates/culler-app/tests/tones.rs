//! Photos developed from the RAW look like the camera's own picture.

#[path = "support/raw.rs"]
mod raw;
mod support;

use culler_develop::match_tones;
use culler_image::{DecoderPool, Want};
use support::*;

/// The picture of a sensor with soft tones, and a preview brighter than it.
fn file() -> Vec<u8> {
    let light = |x: f32, y: f32| 0.05 + 0.5 * x * (0.5 + 0.5 * y);
    let preview = RgbImage::from_fn(1500, 1000, |x, y| {
        let v = light(x as f32 / 1500.0, y as f32 / 1000.0).powf(0.25);
        Rgb([(v * 255.0) as u8; 3])
    });
    let level = |x: u32, y: u32| (light(x as f32 / 3000.0, y as f32 / 2000.0) * 65535.0) as u16;
    raw::dng((3000, 2000), level, &jpeg(&preview, None), (1500, 1000))
}

fn mean(image: &PixelBuf) -> f64 {
    let sum: u64 = image.rgb.iter().map(|&v| u64::from(v)).sum();
    sum as f64 / image.rgb.len() as f64
}

#[test]
fn every_pixel_of_a_raw_has_the_tones_of_the_smaller_image() {
    let fixture = Fixture::new();
    fixture.write("a.dng", file());
    fixture.write("b.dng", file());
    fixture.write(
        "b.xmp",
        sidecar(r#"crs:ProcessVersion="15.4" crs:Exposure2012="-0.50""#),
    );
    let mut app = fixture.open();
    let ids = app.loaded(2);
    for id in ids {
        app.library.set_priority(Some(id), &[], &[]);
        for look in [Look::Original, Look::Edited] {
            let large = app.image(id, Size::Large, look);
            let full = app.image(id, Size::Full, look);
            assert_eq!((shape(&large), shape(&full)), ((1500, 1000), (3000, 2000)));
            let (large, full) = (mean(&large), mean(&full));
            assert!((large - full).abs() < 3.0, "{look:?}: {large} {full}");
        }
    }
}

/// An image as fewer, larger pixels, each the mean of those it stands for.
fn smaller(image: &PixelBuf, width: usize, height: usize) -> Vec<[f64; 3]> {
    let (full_width, full_height) = (image.width as usize, image.height as usize);
    let mut means = Vec::new();
    for y in 0..height {
        let rows = y * full_height / height..(y + 1) * full_height / height;
        for x in 0..width {
            let columns = x * full_width / width..(x + 1) * full_width / width;
            let mut sum = [0_u64; 3];
            for row in rows.clone() {
                let line = &image.rgb[row * full_width * 3..][..full_width * 3];
                for pixel in &line.as_chunks::<3>().0[columns.clone()] {
                    for (sum, value) in sum.iter_mut().zip(pixel) {
                        *sum += u64::from(*value);
                    }
                }
            }
            let count = (rows.len() * columns.len()) as f64;
            means.push(sum.map(|sum| sum as f64 / count));
        }
    }
    means
}

/// Mean brightness, and mean and near-worst color difference (CIE 1976) to
/// `other`.
fn compare(image: &[[f64; 3]], other: &[[f64; 3]]) -> (f64, f64, f64) {
    let lab = |pixel: &[f64; 3]| {
        let [r, g, b] = pixel.map(|v| {
            let v = v / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        // Display P3 to XYZ, relative to its white.
        let x = (0.48657 * r + 0.26567 * g + 0.19822 * b) / 0.95046;
        let y = 0.22897 * r + 0.69174 * g + 0.07929 * b;
        let z = (0.04511 * g + 1.04394 * b) / 1.08906;
        let f = |v: f64| {
            if v > 0.008856 {
                v.cbrt()
            } else {
                7.787 * v + 16.0 / 116.0
            }
        };
        [
            116.0 * f(y) - 16.0,
            500.0 * (f(x) - f(y)),
            200.0 * (f(y) - f(z)),
        ]
    };
    let mean =
        |image: &[[f64; 3]]| image.iter().map(|p| lab(p)[0]).sum::<f64>() / image.len() as f64;
    let mut far: Vec<f64> = image
        .iter()
        .zip(other)
        .map(|(a, b)| {
            let (a, b) = (lab(a), lab(b));
            (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
        })
        .collect();
    far.sort_by(f64::total_cmp);
    let average = far.iter().sum::<f64>() / far.len() as f64;
    (mean(image), average, far[far.len() * 95 / 100])
}

fn as_picture(image: &[[f64; 3]], width: usize) -> RgbImage {
    let height = image.len() / width;
    RgbImage::from_fn(width as u32, height as u32, |x, y| {
        Rgb(image[y as usize * width + x as usize].map(|v| v.round() as u8))
    })
}

/// The camera's picture, and the RAW before and after. Prints how far each is
/// from the first, and puts the three side by side.
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES, and writes to CULLER_FRAMES"]
fn tones_of_real_photos() {
    let folder = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
    let frames = folder("CULLER_FRAMES");
    fs::create_dir_all(&frames).unwrap();
    let mut paths: Vec<_> = fs::read_dir(folder("CULLER_SAMPLES"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "RAF" || e == "CR3"))
        .collect();
    paths.sort();
    let pool = DecoderPool::new(DECODER.into(), 2);
    for (number, path) in paths.iter().enumerate() {
        let kind = path.extension().unwrap().to_str().unwrap();
        let large = pool.image(path, Want::Preview { min_edge: 2560 }).unwrap();
        let mut full = pool.image(path, Want::Full).unwrap();
        if full.from_preview {
            println!("{number} {kind}: every pixel is from the camera's picture");
            continue;
        }
        let (width, height) = match large.pixels.width > large.pixels.height {
            true => (600, 400),
            false => (400, 600),
        };
        let camera = smaller(&large.pixels, width, height);
        let before = smaller(&full.pixels, width, height);
        let start = Instant::now();
        let preview = pool.image(path, Want::Preview { min_edge: 512 }).unwrap();
        let decoded = start.elapsed();
        assert!(match_tones(&mut full.pixels, &preview.pixels));
        let took = start.elapsed() - decoded;
        let after = smaller(&full.pixels, width, height);
        let (light, ..) = compare(&camera, &camera);
        println!(
            "{number} {kind}: L* {light:.1}; before {:.1?}, after {:.1?} (L*, mean dE, 95% dE); \
             preview {}x{} {decoded:.0?}, matching {took:.0?}",
            compare(&before, &camera),
            compare(&after, &camera),
            preview.pixels.width,
            preview.pixels.height
        );
        let mut sheet = RgbImage::new(width as u32 * 3, height as u32);
        for (place, image) in [&camera, &before, &after].into_iter().enumerate() {
            let at = (place * width) as i64;
            image::imageops::replace(&mut sheet, &as_picture(image, width), at, 0);
        }
        sheet
            .save(frames.join(format!("tones-{number:02}-{kind}.png")))
            .unwrap();
    }
}
