//! How much memory a job takes, in the app and its helper together.

use culler_core::{FileKind, kind_of};
use culler_develop::sensor_part;
use culler_image::{SHARPNESS_EDGE, usual_bytes};

use super::render::{geometry, source_edge};
use super::{Job, Look, Size, Task};

/// For photos whose size is not known yet, unless the file is larger.
const USUAL_SIZE: (u32, u32) = (8200, 5500);

/// What each pixel of a RAW file takes while all of them are developed.
pub(crate) const FULL_RAW: usize = 14;

/// What a photo takes that is kept unpacked, for each of its pixels, with those that
/// are not shown.
pub(crate) const MOSAIC: f32 = 2.2;

/// What making pieces takes: 42 bytes for each of the pixels that are read at a time.
pub(crate) const FOR_PIECES: usize = 8_000_000 * 42;

/// The most bytes that `job` takes at one time, for the usual files if the decoder
/// has not said it yet. The numbers for RAW files were measured with 45 and 102
/// megapixels.
pub(super) fn bytes(job: &Job) -> usize {
    let (width, height) = dimensions(job);
    let pixels = width as usize * height as usize;
    let kind = kind_of(&job.source.path);
    match job.task {
        Task::Metadata => 10_000_000,
        // What it takes in the end counts as held in memory already.
        Task::Keep => 10_000_000,
        Task::Pieces => FOR_PIECES,
        Task::Sharpness => sharpness(job, kind, (width, height)),
        // The sensor data, and from 2560 pixels on also what is made of it.
        Task::Image(size, Look::Developed) => {
            let result = if size == Size::Grid { 20 } else { 230 };
            // Every pixel of a small crop, once more in the app when it is sent.
            let edge = size.max_edge().unwrap_or(u32::MAX);
            let part = sensor_part((width, height), &geometry(&job.recipe, 1), edge);
            let part = part.map_or(0, |part| part.width as usize * part.height as usize);
            pixels * 22 / 10 + (result * 1_000_000).max(part * 12 + 24_000_000)
        }
        // Without a JPEG of this size in the file, all of it is developed.
        Task::Image(Size::Full, _) if kind == Some(FileKind::Raw) => pixels * FULL_RAW,
        Task::Image(Size::Full, _) if kind == Some(FileKind::Jpeg) => pixels * 10,
        Task::Image(Size::Full, _) => usual_bytes((width, height), None) as usize,
        Task::Image(size, _) => {
            let result = if size == Size::Grid { 20 } else { 50 } * 1_000_000;
            if job.needs > 0 {
                return job.needs as usize + result;
            }
            // In the helper, and in the app as well once it is sent.
            result
                + match kind {
                    // These are decoded at a smaller size.
                    Some(FileKind::Raw) | None => jpeg_pixels(job, size) * 3 * 2,
                    // All of the file is read.
                    Some(FileKind::Jpeg) => {
                        job.source.size as usize + jpeg_pixels(job, size) * 3 * 2
                    }
                    Some(_) => {
                        let edge = size.max_edge().unwrap_or(u32::MAX);
                        let edge = source_edge((width, height), &job.recipe, edge);
                        usual_bytes((width, height), Some(edge)) as usize
                    }
                }
        }
    }
}

/// The file, or the picture in it, and the brightness of its pixels.
fn sharpness(job: &Job, kind: Option<FileKind>, (width, height): (u32, u32)) -> usize {
    const MORE: usize = 10_000_000;
    if job.needs > 0 {
        return job.needs as usize + MORE;
    }
    MORE + match kind {
        // The smallest picture of the camera that is good enough.
        Some(FileKind::Raw) | None => 30_000_000,
        Some(FileKind::Jpeg) => {
            let long = width.max(height);
            let by = [1, 2, 4].into_iter();
            let mut enough = by.filter(|by| long.div_ceil(*by) * 2 <= SHARPNESS_EDGE * 3);
            let by = enough.next().unwrap_or(8);
            job.source.size as usize + width.div_ceil(by) as usize * height.div_ceil(by) as usize
        }
        Some(_) => usual_bytes((width, height), Some(SHARPNESS_EDGE)) as usize,
    }
}

fn dimensions(job: &Job) -> (u32, u32) {
    /// The largest sensors.
    const MOST: u64 = 151_000_000;
    let (width, height) = USUAL_SIZE;
    job.dimensions.unwrap_or_else(|| {
        let usual = u64::from(width) * u64::from(height);
        let is_raw = kind_of(&job.source.path) == Some(FileKind::Raw);
        // A RAW file has about one byte or more for each pixel. With lossy
        // compression it can be half of that, and the photo is larger than this
        // says until its metadata is read.
        let pixels = if is_raw { job.source.size } else { 0 };
        let scale = (pixels.clamp(usual, MOST) as f64 / usual as f64).sqrt();
        let scaled = |length: u32| (f64::from(length) * scale) as u32;
        (scaled(width), scaled(height))
    })
}

/// How many pixels are decoded from a JPEG for an image of this size. For a crop
/// it can be all of them.
fn jpeg_pixels(job: &Job, size: Size) -> usize {
    let (width, height) = dimensions(job);
    let long = u64::from(width.max(height)).max(1);
    let edge = size.max_edge().unwrap_or(u32::MAX);
    let needed = u64::from(source_edge((width, height), &job.recipe, edge));
    // The decoder leaves out pixels only if less than half the size is enough.
    let eighths = match needed * 2 >= long {
        true => 8,
        false => (needed * 8).div_ceil(long) as usize,
    };
    width as usize * height as usize * eighths * eighths / 64
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::SystemTime;

    use culler_core::PhotoId;
    use culler_xmp::{Crop, Develop};

    use super::*;
    use crate::jobs::{Recipe, Source};

    fn large(crop: Option<Crop>) -> Job {
        let develop = Develop {
            crop,
            ..Develop::default()
        };
        Job {
            photo: PhotoId(1),
            task: Task::Image(Size::Large, Look::Edited),
            revision: 0,
            dimensions: Some((8192, 5464)),
            needs: 0,
            source: Arc::new(Source {
                path: "a.cr3".into(),
                root: Path::new("").into(),
                is_recursive: false,
                size: 0,
                modified: SystemTime::UNIX_EPOCH,
            }),
            recipe: Arc::new(Recipe::new(None, Some(develop))),
            fill: false,
        }
    }

    /// Else the decoder would refuse all of them. Its own tests show that this is
    /// enough for files of these kinds.
    #[test]
    fn ordinary_photos_are_planned_with_what_the_decoder_takes() {
        let size = (6000, 4000);
        for name in ["a.heic", "a.tif", "a.png", "a.webp", "a.bmp", "a.avif"] {
            for (asked, edge) in [(Size::Grid, 512), (Size::Large, 2560), (Size::Full, 6000)] {
                let mut job = large(None);
                job.task = Task::Image(asked, Look::Edited);
                job.dimensions = Some(size);
                Arc::get_mut(&mut job.source).unwrap().path = name.into();
                let takes = usual_bytes(size, Some(edge)) as usize;
                assert!(bytes(&job) >= takes, "{name} {asked:?}");
                // What the decoder said counts instead.
                job.needs = 250_000_000;
                if asked != Size::Full {
                    assert!((250_000_000..310_000_000).contains(&bytes(&job)));
                }
            }
        }
    }

    /// All of the camera's JPEG is decoded then, which is there twice while it
    /// is sent.
    #[test]
    fn a_small_crop_takes_far_more() {
        let half = Crop {
            left: 0.2,
            top: 0.2,
            right: 0.7,
            bottom: 0.7,
            angle: 0.0,
        };
        assert!(bytes(&large(None)) < 150_000_000);
        assert!(bytes(&large(Some(half))) > 8192 * 5464 * 3 * 2);
    }

    /// Measured: the helper alone takes up to 470 MB for the largest of them with
    /// 102 megapixels, and sends 170.
    #[test]
    fn developing_a_small_crop_is_planned_with_every_pixel_of_it() {
        let crop = |width: f32, height: f32| Crop {
            left: 0.2,
            top: 0.2,
            right: 0.2 + width,
            bottom: 0.2 + height,
            angle: 0.0,
        };
        let planned = |crop| {
            let mut job = large(crop);
            job.task = Task::Image(Size::Large, Look::Developed);
            job.dimensions = Some((11_648, 8736));
            bytes(&job)
        };
        let usual = planned(None);
        assert_eq!(
            planned(Some(crop(0.5, 0.5))),
            usual,
            "it is read at half the size"
        );
        let most = planned(Some(crop(0.43, 0.58)));
        assert!((usual + 50_000_000..620_000_000).contains(&most), "{most}");
        assert_eq!(planned(Some(crop(0.1, 0.1))), usual);
    }

    #[test]
    fn a_large_file_is_a_large_photo_until_its_size_is_known() {
        let mut job = large(None);
        job.task = Task::Image(Size::Full, Look::Edited);
        let known = bytes(&job);
        job.dimensions = None;
        let usual = bytes(&job);
        assert!(usual.abs_diff(known) < known / 50);
        Arc::get_mut(&mut job.source).unwrap().size = 120_000_000;
        let large = bytes(&job);
        assert!(large.abs_diff(120_000_000 * 14) < large / 50);
    }

    /// The decoder refuses what takes more than this, and then it is read twice.
    #[test]
    fn measuring_is_planned_with_what_the_decoder_takes() {
        let bytes_of = |name: &str, (width, height), size, needs| {
            let mut job = large(None);
            job.task = Task::Sharpness;
            job.dimensions = Some((width, height));
            job.needs = needs;
            let source = Arc::get_mut(&mut job.source).unwrap();
            (source.path, source.size) = (name.into(), size);
            bytes(&job)
        };
        let raw = bytes_of("a.raf", (11_662, 8746), 120_000_000, 0);
        assert!(raw < 50_000_000, "only its picture is read: {raw}");
        // As large as it is, at half the size, and at a quarter.
        for (size, pixels) in [
            ((6000, 4000), 24_000_000),
            ((8192, 5464), 4096 * 2732),
            ((14_000, 9000), 3500 * 2250),
        ] {
            let jpeg = bytes_of("a.jpg", size, 20_000_000, 0);
            assert!((20_000_000 + pixels..35_000_000 + pixels).contains(&jpeg));
        }
        let size = (6000, 4000);
        for name in ["a.heic", "a.tif", "a.png"] {
            let takes = usual_bytes(size, Some(SHARPNESS_EDGE)) as usize;
            assert!(bytes_of(name, size, 0, 0) >= takes, "{name}");
            assert!(bytes_of(name, size, 0, 400_000_000) >= 400_000_000);
        }
    }
}
