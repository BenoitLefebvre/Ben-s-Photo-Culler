//! The work itself: reading metadata and turning photos into images. Runs on
//! the worker threads.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use culler_core::{FileKind, kind_of};
use culler_develop::{
    Geometry, WhitePoint, apply_geometry, develop_preview, match_tones, output_size,
};
use culler_image::{Decoded, DecoderPool, ImageError, Metadata, PixelBuf, Sharpness, Want};
use culler_xmp::XmpData;

use super::{
    Facts, Finished, Job, Look, Made, Origin, Outbox, Place, Problem, Queue, Recipe, Size, Source,
    Task,
};
use crate::cache::{self, Cache};
use crate::clipping::Marks;

/// What the workers share.
pub(crate) struct Tools {
    pub queue: Queue,
    pub decoder: DecoderPool,
    pub cache: Cache,
    pub outbox: Arc<Outbox>,
}

/// Does jobs until the queue is closed.
pub(crate) fn work(tools: &Tools) {
    while let Some((job, place)) = tools.queue.next() {
        let finished = match job.task {
            Task::Metadata => {
                let result = guarded(|| tools.metadata(&job.source));
                tools.check(&job);
                Finished::Metadata { result, job }
            }
            Task::Sharpness => {
                let sharpness = guarded(|| tools.sharpness(&job.source, place));
                let Some(result) = sharpness.transpose() else {
                    tools.queue.put_back(job, place);
                    continue;
                };
                tools.check(&job);
                Finished::Sharpness { result, job }
            }
            Task::Image(size, look) => {
                let mut decoded = false;
                let image = guarded(|| tools.make(&job, size, look, place, &mut decoded));
                let Some(image) = image.transpose() else {
                    tools.queue.put_back(job, place);
                    continue;
                };
                if decoded || image.is_err() {
                    tools.check(&job);
                }
                let is_wanted = tools.queue.is_wanted(&job);
                Finished::Image {
                    result: image.map(|made| match made {
                        Made::Pixels(..) if !is_wanted => Made::Unseen,
                        made => made,
                    }),
                    job,
                    decoded,
                }
            }
        };
        tools.queue.done(place);
        tools.outbox.send(finished);
    }
}

/// Turns a panic into a problem of this one photo. Without this, a mistake in
/// this app would cost it a worker.
fn guarded<T>(work: impl FnOnce() -> Result<T, Problem>) -> Result<T, Problem> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(Problem::Photo("this app made an internal error".into())))
}

impl Tools {
    /// Notes it if the file just read was perhaps not the photo. That matters if
    /// it turns out that the app has moved the photo. In all other cases, the
    /// folder watch reports what happened.
    fn check(&self, job: &Job) {
        if !is_current(&job.source) {
            self.queue.doubt(job.photo);
        }
    }

    fn metadata(&self, source: &Source) -> Result<(Arc<Metadata>, Option<XmpData>), Problem> {
        let metadata = self.decoder.metadata(&source.path);
        let metadata = metadata.map_err(|error| problem(source, &error))?;
        // Damaged XMP inside a photo is like none: there is nothing to save to
        // it, so nothing to warn about.
        let embedded = metadata.embedded_xmp.as_deref();
        let embedded = embedded.and_then(|xmp| culler_xmp::parse(xmp).ok());
        Ok((Arc::new(metadata), embedded))
    }

    /// `None` as for `make`.
    fn sharpness(&self, source: &Source, place: Place) -> Result<Option<Sharpness>, Problem> {
        let sharpness = match place {
            Place::Now | Place::Ahead | Place::Spare => self.decoder.modest_sharpness(&source.path),
            Place::LargeNow | Place::LargeAhead => self.decoder.sharpness(&source.path).map(Some),
        };
        sharpness.map_err(|error| problem(source, &error))
    }

    /// `None` if this takes more memory than its `place` allows.
    fn make(
        &self,
        job: &Job,
        size: Size,
        look: Look,
        place: Place,
        used_decoder: &mut bool,
    ) -> Result<Option<Made>, Problem> {
        let source = &job.source;
        let key = (size != Size::Full).then(|| cache::key(source, &job.recipe, size, look));
        if let Some(key) = &key {
            // Somebody who starts to wait after this asks again.
            if !self.queue.is_waited_for(job) {
                if self.cache.touch(key) {
                    return Ok(Some(Made::Unseen));
                }
                if self.cache.is_full(&source.root) {
                    return Ok(Some(Made::Skipped));
                }
            } else if let Some((image, facts)) = self.cache.load(key) {
                return Ok(Some(Made::Pixels(Arc::new(image), facts)));
            }
        }
        let decoded = self.decode(job, size, place);
        let Some(mut decoded) = decoded.map_err(|error| problem(source, &error))? else {
            return Ok(None);
        };
        *used_decoder = true;
        let origin = match kind_of(&source.path) {
            _ if decoded.from_preview => Origin::CameraJpeg,
            Some(FileKind::Raw) => Origin::RawData,
            _ => Origin::File,
        };
        if size == Size::Full {
            self.give_camera_tones(source, &mut decoded);
        }
        let (image, marks) = render(&decoded, &job.recipe, size, look);
        let facts = Facts { origin, marks };
        // A file that changed meanwhile is not the one the key names. The
        // folder watch reports it, and then it is decoded again.
        if let Some(key) = key
            && is_current(source)
        {
            let is_wanted = self.queue.is_waited_for(job);
            self.cache.store(key, &image, &facts, source, is_wanted);
        }
        Ok(Some(Made::Pixels(Arc::new(image), facts)))
    }

    /// A photo developed from the RAW is darker and paler than the camera's own
    /// picture, which the smaller images show and for which edits are meant.
    /// Smaller images need this only if there is no such picture.
    fn give_camera_tones(&self, source: &Source, decoded: &mut Decoded) {
        /// More than enough for the tones, and quick to decode.
        const EDGE: u32 = 512;
        if decoded.from_preview || kind_of(&source.path) != Some(FileKind::Raw) {
            return;
        }
        let want = Want::Preview { min_edge: EDGE };
        // Without it, the photo is still good for judging sharpness.
        if let Ok(Some(preview)) = self.decoder.modest_image(&source.path, want)
            && preview.from_preview
        {
            match_tones(&mut decoded.pixels, &preview.pixels);
        }
    }

    /// Decodes the photo large enough for an image of this `size`.
    fn decode(&self, job: &Job, size: Size, place: Place) -> Result<Option<Decoded>, ImageError> {
        let path = &job.source.path;
        let decode = |want| match place {
            Place::Now | Place::Ahead | Place::Spare => self.decoder.modest_image(path, want),
            Place::LargeNow | Place::LargeAhead => self.decoder.image(path, want).map(Some),
        };
        let Some(edge) = size.max_edge() else {
            return decode(Want::Full);
        };
        // The angle of a crop makes its size depend on the shape of the photo,
        // which is guessed if it is not known yet.
        let dimensions = job.dimensions.unwrap_or((3, 2));
        let asked = source_edge(dimensions, &job.recipe, edge);
        let Some(decoded) = decode(Want::Preview { min_edge: asked })? else {
            return Ok(None);
        };
        let needed = source_edge(decoded.full_size, &job.recipe, edge);
        let has = decoded.pixels.width.max(decoded.pixels.height);
        if has < needed && asked < needed {
            return decode(Want::Preview { min_edge: needed });
        }
        Ok(Some(decoded))
    }
}

/// The image, and the marks on it unless it has all pixels. Those are found
/// before the edits, which can turn pure white gray and other light white.
fn render(
    decoded: &Decoded,
    recipe: &Recipe,
    size: Size,
    look: Look,
) -> (PixelBuf, Option<Arc<Marks>>) {
    let geometry = geometry(recipe, decoded.orientation);
    let picture = apply_geometry(&decoded.pixels, &geometry, size.max_edge());
    let marks = (size != Size::Full).then(|| Arc::new(Marks::of(&picture)));
    let image = match &recipe.params {
        Some(params) if look == Look::Edited => develop_preview(&picture, params, as_shot(decoded)),
        _ => picture,
    };
    (image, marks)
}

fn geometry(recipe: &Recipe, orientation: u8) -> Geometry {
    Geometry {
        orientation: recipe.orientation.unwrap_or(orientation),
        crop: recipe.develop.as_ref().and_then(|develop| develop.crop),
    }
}

/// How long the longer side of a photo of these proportions must be so that
/// its crop has a side of `edge`.
fn source_edge((width, height): (u32, u32), recipe: &Recipe, edge: u32) -> u32 {
    /// Large, so that rounding to pixels does not matter.
    const LONG: u64 = 900_000;
    let long = u64::from(width.max(height)).max(1);
    let scaled = |length: u32| (u64::from(length) * LONG / long) as u32;
    let cropped = output_size((scaled(width), scaled(height)), &geometry(recipe, 1));
    let cropped = u64::from(cropped.0.max(cropped.1));
    if cropped == 0 {
        return edge;
    }
    let needed = (u64::from(edge) * LONG).div_ceil(cropped);
    u32::try_from(needed).unwrap_or(u32::MAX).max(edge)
}

fn as_shot(decoded: &Decoded) -> Option<WhitePoint> {
    decoded.as_shot_kelvin.map(|kelvin| WhitePoint {
        kelvin,
        tint: decoded.as_shot_tint,
    })
}

fn is_current(source: &Source) -> bool {
    fs::metadata(&source.path).is_ok_and(|now| {
        now.len() == source.size && now.modified().is_ok_and(|time| time == source.modified)
    })
}

fn problem(source: &Source, error: &ImageError) -> Problem {
    match error {
        ImageError::Decoder(_) => Problem::Decoder(error.to_string()),
        _ if !source.root.is_dir() => Problem::Away,
        ImageError::Crashed(_) | ImageError::Io(_) => Problem::Passing(error.to_string()),
        _ => Problem::Photo(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use culler_xmp::{Crop, Develop};

    use super::*;

    fn cropped(left: f32, top: f32, right: f32, bottom: f32, angle: f32) -> Recipe {
        let crop = Crop {
            left,
            top,
            right,
            bottom,
            angle,
        };
        let develop = Develop {
            crop: Some(crop),
            ..Develop::default()
        };
        Recipe::new(None, Some(develop))
    }

    #[test]
    fn a_smaller_crop_needs_a_larger_photo() {
        let photo = (6000, 4000);
        assert_eq!(source_edge(photo, &Recipe::default(), 512), 512);
        let half = cropped(0.25, 0.25, 0.75, 0.75, 0.0);
        assert_eq!(source_edge(photo, &half, 512), 1024);
        // Here the height, which is two thirds of the width, counts.
        let tall = cropped(0.0, 0.0, 0.1, 1.0, 0.0);
        assert_eq!(source_edge(photo, &tall, 512), 768);
        assert_eq!(source_edge((4000, 6000), &tall, 512), 512);
        // Turned crops, against the size that they really get.
        let turned = cropped(0.3, 0.2, 0.6, 0.5, 12.0);
        let needed = source_edge(photo, &turned, 512);
        let edge = |long: u32| {
            let size = output_size((long, long * 2 / 3), &geometry(&turned, 1));
            size.0.max(size.1)
        };
        assert!((511..=513).contains(&edge(needed)), "{}", edge(needed));
        assert_eq!(source_edge((0, 0), &half, 512), 512);
    }

    #[test]
    fn the_white_point_is_the_cameras() {
        let mut decoded = Decoded {
            pixels: PixelBuf::default(),
            full_size: (0, 0),
            orientation: 1,
            as_shot_kelvin: Some(5200.0),
            as_shot_tint: Some(7.0),
            from_preview: true,
        };
        let expected = WhitePoint {
            kelvin: 5200.0,
            tint: Some(7.0),
        };
        assert_eq!(as_shot(&decoded), Some(expected));
        decoded.as_shot_kelvin = None;
        assert_eq!(as_shot(&decoded), None);
    }

    #[test]
    fn marks_are_found_before_edits() {
        // Pure white, light gray and pure black.
        let decoded = Decoded {
            pixels: PixelBuf {
                width: 4,
                height: 1,
                rgb: [[255; 3], [254; 3], [240; 3], [0; 3]].concat(),
            },
            full_size: (4, 1),
            orientation: 1,
            as_shot_kelvin: Some(5200.0),
            as_shot_tint: Some(7.0),
            from_preview: true,
        };
        for (name, value) in [
            ("Exposure2012", "-1.00"),
            ("Exposure2012", "+2.80"),
            ("Temperature", "3000"),
        ] {
            let fields = [(name.to_owned(), value.to_owned())];
            let develop = Develop {
                fields: fields.into_iter().collect(),
                ..Develop::default()
            };
            let recipe = Recipe::new(None, Some(develop));
            let (image, marks) = render(&decoded, &recipe, Size::Large, Look::Edited);
            assert_ne!(image, decoded.pixels, "{name} {value}");
            let marks = marks.unwrap();
            assert_eq!((marks.white, marks.black), (0.5, 0.25), "{name} {value}");
            let (image, same) = render(&decoded, &recipe, Size::Large, Look::Original);
            assert_eq!((image, same.unwrap()), (decoded.pixels.clone(), marks));
            assert_eq!(render(&decoded, &recipe, Size::Full, Look::Edited).1, None);
        }
    }
}
