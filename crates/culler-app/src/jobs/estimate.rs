//! How much memory a job takes, in the app and its helper together.

use culler_core::{FileKind, kind_of};
use culler_image::usual_bytes;

use super::render::source_edge;
use super::{Job, Look, Size, Task};

/// For photos whose size is not known yet, unless the file is larger.
const USUAL_SIZE: (u32, u32) = (8200, 5500);

/// What each pixel of a RAW file takes while all of them are developed.
pub(crate) const FULL_RAW: usize = 14;

/// The most bytes that `job` takes at one time, for the usual files if the decoder
/// has not said it yet. The numbers for RAW files were measured with 45 and 102
/// megapixels.
pub(super) fn bytes(job: &Job) -> usize {
    let (width, height) = dimensions(job);
    let pixels = width as usize * height as usize;
    let kind = kind_of(&job.source.path);
    match job.task {
        Task::Metadata => 10_000_000,
        // The sensor data, and from 2560 pixels on also what is made of it.
        Task::Image(size, Look::Developed) => {
            let result = if size == Size::Grid { 20 } else { 230 };
            pixels * 22 / 10 + result * 1_000_000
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
}
