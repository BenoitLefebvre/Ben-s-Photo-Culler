//! The focus point of real photos, compared with what ExifTool says.

use culler_image::{DecoderPool, FocusArea};
use std::path::{Path, PathBuf};
use std::process::Command;

fn samples(extension: &str) -> Vec<PathBuf> {
    let dir = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES must name a folder");
    let found: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("CULLER_SAMPLES must be readable")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .collect();
    assert!(!found.is_empty(), "no {extension} files in CULLER_SAMPLES");
    found
}

/// The numbers in a tag, as ExifTool gives them without interpreting them.
fn exiftool(path: &Path, tag: &str) -> Vec<f32> {
    let numbers: Vec<f32> = exiftool_text(path, tag)
        .split_whitespace()
        .map(|number| number.parse().unwrap())
        .collect();
    assert!(!numbers.is_empty(), "no {tag}");
    numbers
}

fn exiftool_text(path: &Path, tag: &str) -> String {
    let output = Command::new("exiftool")
        .args(["-s3", "-n", &format!("-{tag}")])
        .arg(path)
        .output()
        .expect("exiftool must be installed");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// The largest difference, as a part of the photo.
fn difference(found: &[FocusArea], expected: &[FocusArea]) -> f32 {
    assert_eq!(found.len(), expected.len());
    let numbers = |a: &FocusArea| [a.x, a.y, a.width, a.height];
    let pairs = found.iter().zip(expected);
    pairs
        .flat_map(|(a, b)| numbers(a).into_iter().zip(numbers(b)))
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
}

fn compare(extension: &str, expected: impl Fn(&Path) -> Vec<FocusArea>) {
    let pool = DecoderPool::new(env!("CARGO_BIN_EXE_culler-decoder-test").into(), 1);
    let (mut areas, mut largest) = (0, 0f32);
    let samples = samples(extension);
    for path in &samples {
        let metadata = pool.metadata(path).unwrap();
        let serial = exiftool_text(path, "ExifIFD:SerialNumber");
        assert_eq!(metadata.serial_number(), Some(serial.as_str()));
        let found = metadata.focus;
        let expected = expected(path);
        assert!(!expected.is_empty());
        areas += found.len();
        largest = largest.max(difference(&found, &expected));
    }
    let count = samples.len();
    println!("{extension}: {count} photos, {areas} areas, largest difference {largest}");
    // Half a pixel of the camera's small image.
    assert!(largest < 0.0002, "{largest}");
}

#[test]
#[ignore = "needs CULLER_SAMPLES and exiftool"]
fn canon_samples_agree_with_exiftool() {
    compare("cr3", |path| {
        let tag = |name| exiftool(path, name);
        let (width, height) = (tag("AFImageWidth")[0], tag("AFImageHeight")[0]);
        let (widths, heights) = (tag("AFAreaWidths"), tag("AFAreaHeights"));
        let (xs, ys) = (tag("AFAreaXPositions"), tag("AFAreaYPositions"));
        let groups = tag("AFPointsInFocus");
        (0..tag("ValidAFPoints")[0] as usize)
            .filter(|i| groups[i / 16] as i16 >> (i % 16) & 1 == 1)
            .map(|i| FocusArea {
                x: 0.5 + xs[i] / width,
                y: 0.5 - ys[i] / height,
                width: widths[i] / width,
                height: heights[i] / height,
            })
            .collect()
    });
}

#[test]
#[ignore = "needs CULLER_SAMPLES and exiftool"]
fn fujifilm_samples_agree_with_exiftool() {
    compare("raf", |path| {
        let pixel = exiftool(path, "FocusPixel");
        let width = exiftool(path, "ExifIFD:ExifImageWidth")[0];
        let height = exiftool(path, "ExifIFD:ExifImageHeight")[0];
        vec![FocusArea {
            x: pixel[0] / width,
            y: pixel[1] / height,
            width: 0.0,
            height: 0.0,
        }]
    });
}
