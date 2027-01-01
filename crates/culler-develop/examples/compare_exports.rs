//! Puts Lightroom's export, the developed RAW photo and today's quick version
//! of each photo in `CULLER_EXPORTS` side by side, in this order, and writes a
//! table of scores. All pictures are sRGB and say so.
//!
//! `cargo run --release -p culler-develop --example compare_exports <out folder>`
//!
//! With `C6=0.5,0.12` and the like after the folder, it writes a part of these
//! photos instead, at 100 percent of the export and starting at this place.

#[path = "../tests/support/compare.rs"]
mod compare;
#[path = "../tests/support/shots.rs"]
mod shots;

use compare::{Score, compare};
use culler_develop::apply_geometry;
use culler_image::{DecoderPool, PixelBuf, Want};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{ImageEncoder, RgbImage, imageops::overlay};
use std::fmt::Write;
use std::fs::File;
use std::path::PathBuf;

/// Pixels along the longer side of each picture.
const EDGE: u32 = 1200;
/// Pixels between two pictures.
const GAP: u32 = 12;
/// Width and height of a part at 100 percent.
const PART: (u32, u32) = (700, 800);

fn main() {
    let Some(folder) = std::env::args_os().nth(1).map(PathBuf::from) else {
        // The pool starts this program as its helper, without arguments.
        culler_image::helper_main()
    };
    std::fs::create_dir_all(&folder).unwrap();
    let pool = DecoderPool::new(std::env::current_exe().unwrap(), 1);
    let shots = shots::shots();
    let parts: Vec<String> = std::env::args().skip(2).collect();
    if !parts.is_empty() {
        for part in &parts {
            write_part(&pool, &shots, part, &folder);
        }
        return;
    }
    let mut table = String::from(
        "Errors are CIEDE2000: half and 95 percent of the photo stay below them.\n\n\
         | | New: half / 95% | Lightness | Cast | Saturation | Quick: half / 95% |\n\
         |---|---|---|---|---|---|\n",
    );
    for (shot, label) in shots.iter().zip(shots::labels(&shots)) {
        let export = shot.export();
        let (quick, full_size) = shot.quick(&pool, Want::Preview { min_edge: 4000 }, 2500);
        let new = shot.develop(&shot.sensor(&pool, full_size, 2500), 2500);
        let (score, quick_score) = (compare(&new, &export), compare(&quick, &export));
        table += &row(&label, &score, &quick_score);
        let path = folder.join(format!("{label}.jpg"));
        let sheet = side_by_side([&export, &new, &quick]);
        let encoder = JpegEncoder::new_with_quality(File::create(path).unwrap(), 90);
        write(&sheet, encoder, shot.export_profile());
    }
    print!("{table}");
    std::fs::write(folder.join("scores.md"), table).unwrap();
}

fn write(picture: &RgbImage, mut encoder: impl ImageEncoder, srgb: Vec<u8>) {
    encoder.set_icc_profile(srgb).unwrap();
    let (width, height) = picture.dimensions();
    let color = image::ExtendedColorType::Rgb8;
    encoder.write_image(picture, width, height, color).unwrap();
}

/// `part` is like `C6=0.5,0.12`.
fn write_part(pool: &DecoderPool, shots: &[shots::Shot], part: &str, folder: &std::path::Path) {
    let (label, place) = part.split_once('=').expect("LABEL=LEFT,TOP");
    let (left, top) = place.split_once(',').expect("LABEL=LEFT,TOP");
    let index = shots::labels(shots).iter().position(|l| l == label);
    let shot = &shots[index.expect("a photo of this label")];
    let export = shot.export();
    let edge = export.width.max(export.height);
    let (quick, full_size) = shot.quick(pool, shot.enough(pool, edge), edge);
    let new = shot.develop(&shot.sensor(pool, full_size, edge), edge);
    let start = |place: &str, size: u32| (place.parse::<f64>().unwrap() * f64::from(size)) as i64;
    let (x, y) = (start(left, export.width), start(top, export.height));
    let mut sheet = RgbImage::new(3 * PART.0 + 2 * GAP, PART.1);
    for (i, picture) in (0..).zip([export, to_srgb(new), to_srgb(quick)]) {
        let picture = RgbImage::from_raw(picture.width, picture.height, picture.rgb).unwrap();
        let part = image::imageops::crop_imm(&picture, x as u32, y as u32, PART.0, PART.1);
        overlay(&mut sheet, &part.to_image(), i * i64::from(PART.0 + GAP), 0);
    }
    let file = File::create(folder.join(format!("real-crop-{label}-srgb.png"))).unwrap();
    write(&sheet, PngEncoder::new(file), shot.export_profile());
}

fn row(label: &str, new: &Score, quick: &Score) -> String {
    let mut row = String::new();
    writeln!(
        row,
        "| {label} | {:.1} / {:.1} | {:+.1} | {:.1} | {:+.0}% | {:.1} / {:.1} |",
        new.median, new.p95, new.brightness, new.cast, new.saturation, quick.median, quick.p95
    )
    .unwrap();
    row
}

/// Next to each other, or below if they are wide. The export is sRGB and the
/// others are Display P3, so those are written as sRGB too.
fn side_by_side(pictures: [&PixelBuf; 3]) -> RgbImage {
    let upright = culler_develop::Geometry {
        orientation: 1,
        crop: None,
    };
    let [export, new, quick] = pictures.map(|p| apply_geometry(p, &upright, Some(EDGE)));
    let pictures = [export, to_srgb(new), to_srgb(quick)]
        .map(|p| RgbImage::from_raw(p.width, p.height, p.rgb).unwrap());
    let (width, height) = pictures[0].dimensions();
    let is_wide = width > height;
    let (step_x, step_y) = if is_wide {
        (0, height + GAP)
    } else {
        (width + GAP, 0)
    };
    let mut sheet = RgbImage::new(width + 2 * step_x, height + 2 * step_y);
    for (i, picture) in (0..).zip(&pictures) {
        overlay(
            &mut sheet,
            picture,
            i * i64::from(step_x),
            i * i64::from(step_y),
        );
    }
    sheet
}

fn to_srgb(mut picture: PixelBuf) -> PixelBuf {
    const P3_TO_SRGB: [[f32; 3]; 3] = [
        [1.224_94, -0.224_94, 0.0],
        [-0.042_057, 1.042_057, 0.0],
        [-0.019_638, -0.078_636, 1.098_274],
    ];
    for pixel in picture.rgb.as_chunks_mut::<3>().0 {
        let linear = pixel.map(|v| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        *pixel = P3_TO_SRGB.map(|row| {
            let v = row[0] * linear[0] + row[1] * linear[1] + row[2] * linear[2];
            let v = v.clamp(0.0, 1.0);
            let encoded = if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            };
            (encoded * 255.0).round() as u8
        });
    }
    picture
}
