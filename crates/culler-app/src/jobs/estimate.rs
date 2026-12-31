//! How much memory a job takes, in the app and its helper together.

use culler_core::{FileKind, kind_of};

use super::render::source_edge;
use super::{Job, Look, Size, Task};

/// For photos whose size is not known yet.
const USUAL_SIZE: (u32, u32) = (8200, 5500);
/// Beyond this, the decoder does not start without being told that it may.
const MODEST: usize = 300_000_000;

/// The most bytes that `job` takes at one time, for the usual files. `is_large`
/// if the decoder has said that it takes much. The numbers for RAW files were
/// measured with 45 and 102 megapixels.
pub(super) fn bytes(job: &Job, is_large: bool) -> usize {
    let (width, height) = job.dimensions.unwrap_or(USUAL_SIZE);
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
        Task::Image(Size::Full, _) if kind == Some(FileKind::Raw) => pixels * 14,
        Task::Image(Size::Full, _) => pixels * 10,
        Task::Image(..) if is_large => (pixels * 10).max(MODEST),
        Task::Image(size, _) => {
            let result = if size == Size::Grid { 20 } else { 50 };
            let whole = match kind {
                // These are decoded at a smaller size.
                Some(FileKind::Raw | FileKind::Jpeg) | None => 0,
                Some(_) => (pixels * 5).min(MODEST),
            };
            // In the helper, and in the app as well once it is sent.
            whole + result * 1_000_000 + jpeg_pixels(job, size) * 3 * 2
        }
    }
}

/// How many pixels are decoded from a JPEG for an image of this size. For a crop
/// it can be all of them.
fn jpeg_pixels(job: &Job, size: Size) -> usize {
    let (width, height) = job.dimensions.unwrap_or(USUAL_SIZE);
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

    fn large(crop: Option<Crop>) -> usize {
        let develop = Develop {
            crop,
            ..Develop::default()
        };
        let job = Job {
            photo: PhotoId(1),
            task: Task::Image(Size::Large, Look::Edited),
            revision: 0,
            dimensions: Some((8192, 5464)),
            source: Arc::new(Source {
                path: "a.cr3".into(),
                root: Path::new("").into(),
                is_recursive: false,
                size: 0,
                modified: SystemTime::UNIX_EPOCH,
            }),
            recipe: Arc::new(Recipe::new(None, Some(develop))),
            fill: false,
        };
        bytes(&job, false)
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
        assert!(large(None) < 150_000_000);
        assert!(large(Some(half)) > 8192 * 5464 * 3 * 2);
    }
}
