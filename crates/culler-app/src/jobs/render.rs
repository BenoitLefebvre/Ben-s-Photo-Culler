//! The work itself: reading metadata and turning photos into images. Runs on
//! the worker threads.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use culler_core::{FileKind, kind_of};
use culler_develop::{
    Geometry, Params, WhitePoint, aligns_colors, apply_geometry, develop_preview,
    develop_raw_and_brightness, into_geometry, match_tones, output_size, sensor_edge, sensor_part,
    uses_lens_profile, white_balance,
};
use culler_image::{
    Decoded, DecoderPool, FileStamp, Frame, ImageError, KeptRaw, Measured, Metadata, Modest,
    PixelBuf, Sensor, Sharpness, Want,
};
use culler_xmp::XmpData;

use super::{
    Closeups, Facts, Finished, Job, Kept, Look, Made, Origin, Outbox, Place, Problem, Queue,
    Recipe, Size, Source, Task, Trouble, estimate,
};
use crate::cache::{self, Cache};
use crate::clipping::Marks;
use crate::library::memory::{Dropped, Memory};

/// Reads photo files. See [`DecoderPool`], which tests replace.
pub(crate) trait Decoder: Send + Sync {
    fn metadata(&self, path: &Path) -> Result<Metadata, ImageError>;
    fn image(&self, path: &Path, want: Want) -> Result<Decoded, ImageError>;
    fn modest_image(&self, path: &Path, want: Want, most: u64) -> Result<Modest, ImageError>;
    fn sensor_colors(&self, path: &Path) -> Result<Sensor, ImageError>;
    fn sensor_for(
        &self,
        path: &Path,
        min_edge: u32,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError>;
    fn sensor_part(
        &self,
        path: &Path,
        part: Frame,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError>;
    fn sharpness(&self, path: &Path) -> Result<Sharpness, ImageError>;
    fn modest_sharpness(&self, path: &Path, most: u64) -> Result<Measured, ImageError>;
    /// A helper that will keep this RAW unpacked. It is not read yet.
    fn kept(&self, path: &Path, stamp: FileStamp) -> Box<dyn Kept>;
}

impl Decoder for DecoderPool {
    fn metadata(&self, path: &Path) -> Result<Metadata, ImageError> {
        self.metadata(path)
    }

    fn image(&self, path: &Path, want: Want) -> Result<Decoded, ImageError> {
        self.image(path, want)
    }

    fn modest_image(&self, path: &Path, want: Want, most: u64) -> Result<Modest, ImageError> {
        self.modest_image(path, want, most)
    }

    fn sensor_colors(&self, path: &Path) -> Result<Sensor, ImageError> {
        self.sensor_colors(path)
    }

    fn sensor_for(
        &self,
        path: &Path,
        min_edge: u32,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        self.sensor_for(path, min_edge, multipliers, aligns)
    }

    fn sensor_part(
        &self,
        path: &Path,
        part: Frame,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        self.sensor_part(path, part, multipliers, aligns)
    }

    fn sharpness(&self, path: &Path) -> Result<Sharpness, ImageError> {
        self.sharpness(path)
    }

    fn modest_sharpness(&self, path: &Path, most: u64) -> Result<Measured, ImageError> {
        self.modest_sharpness(path, most)
    }

    fn kept(&self, path: &Path, stamp: FileStamp) -> Box<dyn Kept> {
        Box::new(KeptRaw::new(self, path.into(), stamp))
    }
}

/// What the workers share.
pub(crate) struct Tools {
    pub queue: Queue,
    pub decoder: Box<dyn Decoder>,
    pub cache: Cache,
    pub outbox: Arc<Outbox>,
    /// Shared with the library, so that work makes room for itself. The library
    /// cannot do that while the window is hidden.
    pub images: Mutex<Memory>,
    pub closeups: Closeups,
}

/// Does jobs until the queue is closed.
pub(crate) fn work(tools: &Tools) {
    while let Some((mut job, place)) = tools.next() {
        let finished = match job.task {
            Task::Metadata => {
                tools.check(&job);
                let result = guarded(|| tools.metadata(&job.source));
                tools.check(&job);
                Finished::Metadata { result, job }
            }
            Task::Sharpness => {
                let mut needs = job.needs;
                tools.check(&job);
                let sharpness = guarded(|| tools.sharpness(&job, place, &mut needs));
                let Some(result) = sharpness.transpose() else {
                    job.needs = needs;
                    tools.queue.put_back(job, place);
                    tools.fit_images();
                    continue;
                };
                tools.check(&job);
                Finished::Sharpness { result, job }
            }
            Task::Keep | Task::Pieces => {
                let result = catch_unwind(AssertUnwindSafe(|| match job.task {
                    Task::Keep => tools.keep(&job),
                    _ => tools.make_pieces(&job),
                }));
                let result = result.unwrap_or_else(|_| Err(Trouble::Problem(internal_error())));
                Finished::Closeup { result, job }
            }
            Task::Image(size, look) => {
                let mut decoded = false;
                let mut needs = job.needs;
                let image =
                    guarded(|| tools.make(&job, size, look, place, &mut decoded, &mut needs));
                let Some(image) = image.transpose() else {
                    job.needs = needs;
                    tools.queue.put_back(job, place);
                    tools.fit_images();
                    continue;
                };
                if decoded || image.is_err() {
                    tools.check(&job);
                }
                let image = match image {
                    // Whatever is wrong, the photo is still shown as `Edited`.
                    Err(Problem::Photo(_)) if look == Look::Developed => Ok(Made::NotDevelopable),
                    image => image,
                };
                let is_wanted = tools.queue.is_wanted(&job);
                Finished::Image {
                    result: image.map(|made| match made {
                        Made::Pixels { .. } if !is_wanted => Made::Unseen,
                        made => made,
                    }),
                    job,
                    decoded,
                }
            }
        };
        tools.done(&finished, place);
        tools.outbox.send(finished);
    }
}

/// Turns a panic into a problem of this one photo. Without this, a mistake in
/// this app would cost it a worker.
fn guarded<T>(work: impl FnOnce() -> Result<T, Problem>) -> Result<T, Problem> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(internal_error()))
}

fn internal_error() -> Problem {
    Problem::Photo("this app made an internal error".into())
}

impl Tools {
    /// The next job, once there is room for it.
    pub fn next(&self) -> Option<(Job, Place)> {
        let next = self.queue.next();
        self.fit_images();
        next
    }

    /// Ends a job that `next` gave.
    pub fn done(&self, finished: &Finished, place: Place) {
        let (Finished::Metadata { job, .. }
        | Finished::Image { job, .. }
        | Finished::Closeup { job, .. }
        | Finished::Sharpness { job, .. }) = finished
        else {
            return;
        };
        self.change_images(|images| {
            if let Finished::Image { result, .. } = finished
                && let Ok(Made::Pixels { image, facts, .. }) = result
            {
                images.expect(facts.bytes_with(image));
            }
            // First, or others could take the room in between.
            self.queue.set_held(images.held());
            self.queue.done(job, place);
            // Only now, or the image would count twice and push out others.
            self.fit(images);
        });
        self.fit_compressed();
    }

    fn fit_images(&self) {
        self.change_images(|images| self.fit(images));
        self.fit_compressed();
    }

    fn fit(&self, images: &mut Memory) {
        let (limit, hard_limit) = self.queue.room_for_images();
        images.set_limits(limit, hard_limit);
    }

    /// Compressed images give way too if what is on screen needs that.
    fn fit_compressed(&self) {
        self.cache.give_way(|| self.queue.lent());
    }

    /// To look at the images held in memory. Only ever for a moment.
    pub fn images(&self) -> MutexGuard<'_, Memory> {
        self.images.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// To add or remove some.
    pub fn change_images(&self, change: impl FnOnce(&mut Memory)) {
        // This may free hundreds of megabytes, but not under the lock.
        drop(self.exchange_images(change));
    }

    /// The same, but the caller has to free the images removed, which takes time.
    pub fn exchange_images(&self, change: impl FnOnce(&mut Memory)) -> Vec<Dropped> {
        let mut images = self.images();
        change(&mut images);
        self.queue.set_held(images.held());
        images.take_dropped()
    }

    /// Notes it if the file just read was perhaps not the photo. That matters if
    /// it turns out that the app has moved the photo. In all other cases, the
    /// folder watch reports what happened.
    ///
    /// To be called before and after reading: in an exchange of names that is taken
    /// back, the file of another photo is there only for a moment. Whether it is the
    /// photo.
    fn check(&self, job: &Job) -> bool {
        let is_current = is_current(&job.source);
        if !is_current {
            self.queue.doubt(job.photo);
        }
        is_current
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
    fn sharpness(
        &self,
        job: &Job,
        place: Place,
        needs: &mut u64,
    ) -> Result<Option<Sharpness>, Problem> {
        let path = &job.source.path;
        let sharpness = match place {
            // As in `decode`.
            Place::Now | Place::Ahead | Place::Spare => {
                let most = estimate::bytes(job) as u64;
                self.decoder.modest_sharpness(path, most)
            }
            _ => self.decoder.sharpness(path).map(Measured::Sharpness),
        };
        match sharpness.map_err(|error| problem(&job.source, &error))? {
            Measured::Sharpness(sharpness) => Ok(Some(sharpness)),
            Measured::Needs(bytes) => {
                *needs = bytes;
                Ok(None)
            }
        }
    }

    /// `None` if this takes more memory than planned, which `needs` then says, or
    /// if it gives way to the photo being viewed.
    fn make(
        &self,
        job: &Job,
        size: Size,
        look: Look,
        place: Place,
        used_decoder: &mut bool,
        needs: &mut u64,
    ) -> Result<Option<Made>, Problem> {
        let source = &job.source;
        let key_of = |look| cache::key(source, &job.recipe, size, look);
        let key = (size != Size::Full).then(|| key_of(look));
        if let Some(key) = key {
            let mut found = vec![(key, look)];
            if look == Look::Edited {
                // Better, and what is shown in the end.
                found.insert(0, (key_of(Look::Developed), Look::Developed));
            }
            // Somebody who starts to wait after this asks again.
            if !self.queue.is_waited_for(job) {
                if found.iter().any(|(key, _)| self.cache.touch(key)) {
                    return Ok(Some(Made::Unseen));
                }
                if self.cache.is_full(&source.root) {
                    return Ok(Some(Made::Skipped));
                }
            } else {
                for (key, look) in found {
                    if let Some((image, facts)) = self.cache.load(&key) {
                        let image = Arc::new(image);
                        return Ok(Some(Made::Pixels { image, facts, look }));
                    }
                }
            }
        }
        let was_current = self.check(job);
        if look == Look::Developed {
            return self.develop(job, size, was_current, used_decoder);
        }
        let decoded = self.decode(job, size, place);
        let mut decoded = match decoded.map_err(|error| problem(source, &error))? {
            Modest::Image(decoded) => decoded,
            Modest::Needs(bytes) => {
                *needs = bytes;
                return Ok(None);
            }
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
        let (image, marks) = render(decoded, &job.recipe, size, look);
        let facts = Facts {
            origin,
            marks,
            brightness: None,
            shift: None,
        };
        // A file that changed meanwhile is not the one the key names. The
        // folder watch reports it, and then it is decoded again.
        if let Some(key) = key
            && was_current
            && is_current(source)
        {
            let is_wanted = self.queue.is_waited_for(job);
            self.cache.store(key, &image, &facts, source, is_wanted);
            self.drop_if_outdated(job);
        }
        let image = Arc::new(image);
        Ok(Some(Made::Pixels { image, facts, look }))
    }

    /// Develops the photo from its RAW. `None` if it gives way to another.
    fn develop(
        &self,
        job: &Job,
        size: Size,
        was_current: bool,
        used_decoder: &mut bool,
    ) -> Result<Option<Made>, Problem> {
        let (source, recipe) = (&job.source, &*job.recipe);
        let Some(edge) = size.max_edge() else {
            // Not offered yet: it would take far more memory than is planned for.
            return Ok(Some(Made::NotDevelopable));
        };
        // Also if it fails: that this cannot be developed is a result as well,
        // which is worth nothing if the file was not the photo.
        *used_decoder = true;
        let edits = recipe.develop.as_ref();
        // Not those of the recipe: without any other edit, it has none, but the
        // sharpening of the sidecar counts here.
        let params = edits.map(Params::from_develop).unwrap_or_default();
        // At the size of a thumbnail, it is less than a fifth of a pixel.
        let aligns = size != Size::Grid && edits.is_some_and(aligns_colors);
        let sensor = self.read_sensor(job, edge, &params, aligns);
        let Some(sensor) = sensor.map_err(|error| problem(source, &error))? else {
            return Ok(Some(Made::NotDevelopable));
        };
        // Reading takes a second or so, in which the user may have gone on.
        if !job.fill && !self.queue.is_waited_for(job) {
            return Ok(Some(Made::Skipped));
        }
        if self.queue.is_in_the_way(job) {
            return Ok(None);
        }
        let geometry = geometry(recipe, sensor.orientation);
        let with_lens = edits.is_some_and(uses_lens_profile);
        let made = develop_raw_and_brightness(&sensor, &geometry, &params, Some(edge), with_lens);
        let shift = aligns.then_some(sensor.shift);
        drop(sensor);
        let Some((image, brightness)) = made else {
            return Ok(Some(Made::NotDevelopable));
        };
        let facts = Facts {
            // Nothing is shown over a thumbnail.
            brightness: (size == Size::Large).then(|| Arc::new(brightness)),
            shift,
            ..developed_facts(&image)
        };
        if was_current && is_current(source) {
            self.keep_developed(job, size, &image, &facts);
            self.drop_if_outdated(job);
        }
        Ok(Some(Made::Pixels {
            image: Arc::new(image),
            facts,
            look: Look::Developed,
        }))
    }

    /// Keeps nothing that the library has come to doubt meanwhile. To be called after
    /// storing, as it can do so at any time.
    fn drop_if_outdated(&self, job: &Job) {
        if !self.queue.can_keep(job) {
            self.cache.remove_photos(&[job.source.path.clone()].into());
        }
    }

    /// Stores a developed image, and the thumbnail that comes with a large one.
    fn keep_developed(&self, job: &Job, size: Size, image: &PixelBuf, facts: &Facts) {
        let key = |size| cache::key(&job.source, &job.recipe, size, Look::Developed);
        let is_wanted = self.queue.is_waited_for(job);
        self.cache
            .store(key(size), image, facts, &job.source, is_wanted);
        let grid = key(Size::Grid);
        if size == Size::Large && !self.cache.touch(&grid) {
            let as_it_is = Geometry {
                orientation: 1,
                crop: None,
            };
            let small = apply_geometry(image, &as_it_is, Size::Grid.max_edge());
            let facts = developed_facts(&small);
            self.cache.store(grid, &small, &facts, &job.source, false);
        }
    }

    /// Reads as much of the sensor data as an image of this `edge` needs. Every
    /// pixel of a small crop, else the whole photo, reduced. `None` if there are
    /// no values for the camera.
    fn read_sensor(
        &self,
        job: &Job,
        edge: u32,
        params: &Params,
        aligns: bool,
    ) -> Result<Option<Sensor>, ImageError> {
        let path = &job.source.path;
        let colors = self.decoder.sensor_colors(path)?;
        let Some(multipliers) = white_balance(&colors, params) else {
            return Ok(None);
        };
        let geometry = geometry(&job.recipe, colors.orientation);
        let sensor = match sensor_part(colors.full_size, &geometry, edge) {
            Some(part) => self.decoder.sensor_part(path, part, multipliers, aligns),
            None => {
                let edge = sensor_edge(colors.full_size, &geometry, edge);
                self.decoder.sensor_for(path, edge, multipliers, aligns)
            }
        };
        sensor.map(Some)
    }

    /// A photo developed from the RAW is darker and paler than the camera's own
    /// picture, which the smaller images show and for which edits are meant.
    /// Smaller images need this only if there is no such picture.
    fn give_camera_tones(&self, source: &Source, decoded: &mut Decoded) {
        /// More than enough for the tones, and quick to decode.
        const EDGE: u32 = 512;
        const EDGE_BYTES: u64 = 100_000_000;
        if decoded.from_preview || kind_of(&source.path) != Some(FileKind::Raw) {
            return;
        }
        let want = Want::Preview { min_edge: EDGE };
        // Without it, the photo is still good for judging sharpness.
        if let Ok(Modest::Image(preview)) =
            self.decoder.modest_image(&source.path, want, EDGE_BYTES)
            && preview.from_preview
        {
            match_tones(&mut decoded.pixels, &preview.pixels);
        }
    }

    /// Decodes the photo large enough for an image of this `size`.
    fn decode(&self, job: &Job, size: Size, place: Place) -> Result<Modest, ImageError> {
        let path = &job.source.path;
        let decode = |want| match place {
            // If it takes more than was planned for, it is put back.
            Place::Now | Place::Ahead | Place::Spare => {
                let most = estimate::bytes(job) as u64;
                self.decoder.modest_image(path, want, most)
            }
            _ => self.decoder.image(path, want).map(Modest::Image),
        };
        let Some(edge) = size.max_edge() else {
            return decode(Want::Full);
        };
        // The angle of a crop makes its size depend on the shape of the photo,
        // which is guessed if it is not known yet.
        let dimensions = job.dimensions.unwrap_or((3, 2));
        let asked = source_edge(dimensions, &job.recipe, edge);
        let decoded = match decode(Want::Preview { min_edge: asked })? {
            Modest::Image(decoded) => decoded,
            needs @ Modest::Needs(_) => return Ok(needs),
        };
        let needed = source_edge(decoded.full_size, &job.recipe, edge);
        let has = decoded.pixels.width.max(decoded.pixels.height);
        if has < needed && asked < needed {
            return decode(Want::Preview { min_edge: needed });
        }
        Ok(Modest::Image(decoded))
    }
}

/// The image, and the marks on it unless it has all pixels. Those are found
/// before the edits, which can turn pure white gray and other light white.
fn render(
    decoded: Decoded,
    recipe: &Recipe,
    size: Size,
    look: Look,
) -> (PixelBuf, Option<Arc<Marks>>) {
    let as_shot = as_shot(&decoded);
    let geometry = geometry(recipe, decoded.orientation);
    // This ends the pixels as they were, which can be far more.
    let picture = into_geometry(decoded.pixels, &geometry, size.max_edge());
    let marks = (size != Size::Full).then(|| Arc::new(Marks::of(&picture)));
    let image = match &recipe.params {
        Some(params) if look == Look::Edited => develop_preview(picture, params, as_shot),
        _ => picture,
    };
    (image, marks)
}

/// The marks on a photo developed from the RAW are those of the result.
fn developed_facts(image: &PixelBuf) -> Facts {
    Facts {
        origin: Origin::Developed,
        marks: Some(Arc::new(Marks::of(image))),
        brightness: None,
        shift: None,
    }
}

pub(super) fn geometry(recipe: &Recipe, orientation: u8) -> Geometry {
    Geometry {
        orientation: recipe.orientation.unwrap_or(orientation),
        crop: recipe.develop.as_ref().and_then(|develop| develop.crop),
    }
}

/// How long the longer side of a photo of these proportions must be so that
/// its crop has a side of `edge`.
pub(super) fn source_edge((width, height): (u32, u32), recipe: &Recipe, edge: u32) -> u32 {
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

pub(super) fn problem(source: &Source, error: &ImageError) -> Problem {
    match error {
        ImageError::Decoder(_) => Problem::Decoder(error.to_string()),
        _ if !source.root.is_dir() => Problem::Away,
        ImageError::Crashed(_) | ImageError::Io(_) => Problem::Passing(error.to_string()),
        _ => Problem::Photo(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    use crossbeam_channel::{Receiver, unbounded};
    use culler_core::PhotoId;
    use culler_image::{ColorShift, Curve, PixelBuf, SensorBuf};
    use culler_xmp::{Crop, Develop};
    use tempfile::NamedTempFile;

    use super::*;

    const FACTS: Facts = Facts {
        origin: Origin::CameraJpeg,
        marks: None,
        brightness: None,
        shift: None,
    };

    /// What it says about the lens, if it is asked.
    const SHIFT: ColorShift = ColorShift {
        red: Curve {
            factors: [2.0, 0.0, 0.0],
            end: 1.0,
        },
        blue: Curve {
            factors: [0.0; 3],
            end: 0.0,
        },
    };

    /// Of the photo that `StandIn` reads.
    const SIZE: (u32, u32) = (1200, 800);

    #[derive(Debug, PartialEq)]
    enum Asked {
        Preview,
        Colors,
        Sensor(u32),
        Part(Frame),
        Sharpness,
    }

    type Failure = Box<dyn Fn() -> ImageError + Send + Sync>;

    /// Gives a photo with a bright right half instead of reading files.
    struct StandIn {
        asked: Mutex<Vec<Asked>>,
        model: &'static str,
        failure: Option<Failure>,
        /// The white balance for which sensor data was asked for last.
        neutral_for: Mutex<Option<[f32; 3]>>,
        /// What decoding takes, in bytes.
        takes: u64,
        /// How often it was more than allowed.
        refused: AtomicUsize,
        /// Called while sensor data is read.
        reading: Box<dyn Fn() + Send + Sync>,
    }

    impl Default for StandIn {
        fn default() -> Self {
            Self {
                asked: Mutex::default(),
                model: "EOS R5 Mark II",
                failure: None,
                neutral_for: Mutex::default(),
                takes: 0,
                refused: AtomicUsize::new(0),
                reading: Box::new(|| {}),
            }
        }
    }

    impl StandIn {
        fn note(&self, asked: Asked) {
            self.asked.lock().unwrap().push(asked);
        }

        fn read(&self, part: Frame, reduced: u32) -> Result<Sensor, ImageError> {
            (self.reading)();
            if let Some(failure) = &self.failure {
                return Err(failure());
            }
            let (width, height) = (part.width / reduced, part.height / reduced);
            let rgb = (0..width * height).flat_map(|i| {
                let x = part.left + i % width * reduced;
                let level = if x < SIZE.0 / 2 { 1000 } else { 9000 };
                [2000 + level / 2, 2000 + level, 2000 + level / 2]
            });
            let pixels = SensorBuf {
                width,
                height,
                rgb: rgb.collect(),
            };
            Ok(self.sensor(pixels, (part.left, part.top), reduced))
        }

        fn sensor(&self, pixels: SensorBuf, origin: (u32, u32), reduced: u32) -> Sensor {
            Sensor {
                pixels,
                origin,
                reduced,
                neutral_for: None,
                shift: ColorShift::default(),
                full_size: SIZE,
                orientation: 1,
                multipliers: [1.89, 1.0, 1.535],
                cam_xyz: [
                    [0.9396, -0.2598, -0.1207],
                    [-0.4408, 1.2296, 0.2369],
                    [-0.0505, 0.1575, 0.6077],
                ],
                as_shot: Some((5355.0, 4.8)),
                model: self.model.into(),
                lens: String::new(),
            }
        }
    }

    const WHOLE: Frame = Frame {
        left: 0,
        top: 0,
        width: SIZE.0,
        height: SIZE.1,
    };

    impl Decoder for Arc<StandIn> {
        fn metadata(&self, _: &Path) -> Result<Metadata, ImageError> {
            Ok(Metadata::default())
        }

        fn image(&self, _: &Path, _: Want) -> Result<Decoded, ImageError> {
            self.note(Asked::Preview);
            Ok(Decoded {
                pixels: PixelBuf {
                    width: 60,
                    height: 40,
                    rgb: vec![0; 60 * 40 * 3],
                },
                full_size: SIZE,
                orientation: 1,
                as_shot_kelvin: None,
                as_shot_tint: None,
                from_preview: true,
            })
        }

        fn modest_image(&self, path: &Path, want: Want, most: u64) -> Result<Modest, ImageError> {
            if most < self.takes {
                self.refused.fetch_add(1, Ordering::Relaxed);
                return Ok(Modest::Needs(self.takes));
            }
            self.image(path, want).map(Modest::Image)
        }

        fn sensor_colors(&self, _: &Path) -> Result<Sensor, ImageError> {
            self.note(Asked::Colors);
            Ok(self.sensor(SensorBuf::default(), (0, 0), 0))
        }

        fn sensor_for(
            &self,
            _: &Path,
            min_edge: u32,
            multipliers: [f32; 3],
            aligns: bool,
        ) -> Result<Sensor, ImageError> {
            self.note(Asked::Sensor(min_edge));
            Ok(Sensor {
                shift: if aligns { SHIFT } else { ColorShift::default() },
                neutral_for: Some(multipliers),
                ..self.read(WHOLE, 2)?
            })
        }

        fn sensor_part(
            &self,
            _: &Path,
            part: Frame,
            multipliers: [f32; 3],
            aligns: bool,
        ) -> Result<Sensor, ImageError> {
            self.note(Asked::Part(part));
            *self.neutral_for.lock().unwrap() = Some(multipliers);
            Ok(Sensor {
                shift: if aligns { SHIFT } else { ColorShift::default() },
                neutral_for: Some(multipliers),
                ..self.read(part, 1)?
            })
        }

        fn sharpness(&self, _: &Path) -> Result<Sharpness, ImageError> {
            self.note(Asked::Sharpness);
            Ok(Sharpness::Sharp)
        }

        fn modest_sharpness(&self, path: &Path, most: u64) -> Result<Measured, ImageError> {
            if most < self.takes {
                self.refused.fetch_add(1, Ordering::Relaxed);
                return Ok(Measured::Needs(self.takes));
            }
            self.sharpness(path).map(Measured::Sharpness)
        }

        fn kept(&self, _: &Path, _: FileStamp) -> Box<dyn Kept> {
            unreachable!("no photo is looked at closely here")
        }
    }

    /// Workers with a stand-in for the decoder, and one photo.
    struct Bench {
        tools: Arc<Tools>,
        decoder: Arc<StandIn>,
        finished: Receiver<Finished>,
        file: NamedTempFile,
    }

    impl Bench {
        fn new(decoder: StandIn) -> Self {
            let decoder = Arc::new(decoder);
            let (sender, finished) = unbounded();
            let tools = Arc::new(Tools {
                queue: Queue::new(8),
                decoder: Box::new(Arc::clone(&decoder)),
                cache: Cache::new(1 << 30),
                outbox: Arc::new(Outbox::new(sender, Arc::new(|| {}))),
                images: Mutex::new(Memory::new(1 << 30)),
                closeups: Closeups::default(),
            });
            for _ in 0..8 {
                let tools = Arc::clone(&tools);
                thread::spawn(move || work(&tools));
            }
            let file = NamedTempFile::with_suffix(".cr3").unwrap();
            Self {
                tools,
                decoder,
                finished,
                file,
            }
        }

        fn job(&self, photo: u32, size: Size, look: Look, develop: &Develop) -> Job {
            let about = self.file.as_file().metadata().unwrap();
            Job {
                photo: PhotoId(photo),
                task: Task::Image(size, look),
                revision: 1,
                fill: false,
                source: Arc::new(Source {
                    path: self.file.path().to_owned(),
                    root: self.file.path().parent().unwrap().into(),
                    is_recursive: false,
                    size: about.len(),
                    modified: about.modified().unwrap(),
                }),
                recipe: Arc::new(Recipe::new(None, Some(develop.clone()))),
                dimensions: Some(SIZE),
                needs: 0,
            }
        }

        fn result(&self) -> Result<Made, Problem> {
            let finished = self.finished.recv_timeout(Duration::from_secs(60));
            let Ok(Finished::Image { job, result, .. }) = finished else {
                panic!("no image");
            };
            self.tools.queue.received(&job);
            result
        }

        fn run(&self, job: Job) -> Result<Made, Problem> {
            self.tools.queue.put(job, true);
            self.result()
        }

        fn make(&self, size: Size, look: Look, develop: &Develop) -> Result<Made, Problem> {
            self.run(self.job(1, size, look, develop))
        }

        fn pixels(&self, size: Size, look: Look, develop: &Develop) -> (Arc<PixelBuf>, Look) {
            match self.make(size, look, develop) {
                Ok(Made::Pixels { image, look, .. }) => (image, look),
                other => panic!("{other:?}"),
            }
        }

        /// What the decoder was asked since the last time.
        fn asked(&self) -> Vec<Asked> {
            std::mem::take(&mut self.decoder.asked.lock().unwrap())
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.tools.queue.close();
        }
    }

    fn edits(fields: &[(&str, &str)]) -> Develop {
        let fields = fields.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
        Develop {
            fields: fields.collect(),
            ..Develop::default()
        }
    }

    fn bright() -> Develop {
        edits(&[("Exposure2012", "+1.00")])
    }

    /// The mean difference of two images.
    fn difference(a: &PixelBuf, b: &PixelBuf) -> f64 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let off = a.rgb.iter().zip(&b.rgb);
        off.map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / a.rgb.len() as f64
    }

    #[test]
    fn a_developed_image_takes_the_place_of_the_quick_one() {
        let bench = Bench::new(StandIn::default());
        let (quick, look) = bench.pixels(Size::Grid, Look::Edited, &bright());
        assert_eq!((quick.width, look), (60, Look::Edited));
        let (developed, look) = bench.pixels(Size::Grid, Look::Developed, &bright());
        assert_eq!((developed.width, look), (512, Look::Developed));
        assert_eq!(
            bench.asked(),
            [Asked::Preview, Asked::Colors, Asked::Sensor(512)]
        );

        let (found, look) = bench.pixels(Size::Grid, Look::Edited, &bright());
        assert_eq!(look, Look::Developed);
        assert!(difference(&found, &developed) < 2.0);
        assert_eq!(bench.asked(), []);
        // Not for the camera's picture, nor for other edits.
        let (_, look) = bench.pixels(Size::Grid, Look::Original, &bright());
        assert_eq!(look, Look::Original);
        let darker = edits(&[("Exposure2012", "-1.00")]);
        let (_, look) = bench.pixels(Size::Grid, Look::Edited, &darker);
        assert_eq!(look, Look::Edited);
    }

    #[test]
    fn a_large_developed_image_brings_its_thumbnail() {
        let bench = Bench::new(StandIn::default());
        let (large, _) = bench.pixels(Size::Large, Look::Developed, &bright());
        assert_eq!((large.width, large.height), SIZE);
        assert_eq!(bench.asked(), [Asked::Colors, Asked::Part(WHOLE)]);
        let (grid, _) = bench.pixels(Size::Grid, Look::Developed, &bright());
        assert_eq!((grid.width, grid.height), (512, 341));
        assert_eq!(bench.asked(), []);
        let own = Bench::new(StandIn::default());
        let (own, _) = own.pixels(Size::Grid, Look::Developed, &bright());
        assert!(difference(&grid, &own) < 3.0);

        // One that is there already stays.
        let bench = Bench::new(StandIn::default());
        let job = bench.job(1, Size::Grid, Look::Developed, &bright());
        let key = cache::key(&job.source, &job.recipe, Size::Grid, Look::Developed);
        let there = PixelBuf {
            width: 9,
            height: 6,
            rgb: vec![0; 9 * 6 * 3],
        };
        bench
            .tools
            .cache
            .store(key, &there, &FACTS, &job.source, true);
        bench.pixels(Size::Large, Look::Developed, &bright());
        let (grid, _) = bench.pixels(Size::Grid, Look::Developed, &bright());
        assert_eq!(grid.width, 9);
    }

    #[test]
    fn what_cannot_be_developed_is_no_problem_of_the_photo() {
        let failing = |failure: Failure| StandIn {
            failure: Some(failure),
            ..StandIn::default()
        };
        let make = |decoder| Bench::new(decoder).make(Size::Grid, Look::Developed, &bright());
        let unsupported = || ImageError::Unsupported("no mosaic".into());
        let corrupt = || ImageError::Corrupt("cut short".into());
        assert_eq!(
            make(failing(Box::new(unsupported))),
            Ok(Made::NotDevelopable)
        );
        assert_eq!(make(failing(Box::new(corrupt))), Ok(Made::NotDevelopable));
        let unknown = StandIn {
            model: "EOS 5D",
            ..StandIn::default()
        };
        assert_eq!(make(unknown), Ok(Made::NotDevelopable));
        let panicking = StandIn {
            reading: Box::new(|| panic!("a mistake")),
            ..StandIn::default()
        };
        assert_eq!(make(panicking), Ok(Made::NotDevelopable));

        let busy = || ImageError::Io(std::io::ErrorKind::TimedOut.into());
        let crashed = || ImageError::Crashed("it stopped".into());
        for failure in [Box::new(busy) as Failure, Box::new(crashed)] {
            let made = make(failing(failure));
            assert!(matches!(made, Err(Problem::Passing(_))), "{made:?}");
        }
        let broken = || ImageError::Decoder("it is not there".into());
        let made = make(failing(Box::new(broken)));
        assert!(matches!(made, Err(Problem::Decoder(_))), "{made:?}");
    }

    /// Another photo may have taken the name of this one meanwhile. Whoever
    /// checks for that has to know that the file was read, also if it failed.
    #[test]
    fn what_was_read_of_a_changed_file_is_not_kept() {
        for (model, expected) in [("EOS R5 Mark II", true), ("EOS 5D", false)] {
            let file: Arc<Mutex<Option<std::fs::File>>> = Arc::default();
            let changing = Arc::clone(&file);
            let bench = Bench::new(StandIn {
                model,
                reading: Box::new(move || {
                    let file = changing.lock().unwrap();
                    file.as_ref().unwrap().set_len(5).unwrap();
                }),
                ..StandIn::default()
            });
            *file.lock().unwrap() = Some(bench.file.reopen().unwrap());
            let job = bench.job(1, Size::Large, Look::Developed, &bright());
            bench.tools.queue.put(job, true);
            let finished = bench.finished.recv_timeout(Duration::from_secs(60));
            let Ok(Finished::Image {
                result, decoded, ..
            }) = finished
            else {
                panic!("no image");
            };
            assert!(decoded);
            assert_eq!(matches!(result, Ok(Made::Pixels { .. })), expected);
            assert_eq!(bench.tools.cache.usage().0, 0);
        }
    }

    #[test]
    fn a_small_crop_is_read_with_every_pixel() {
        let bench = Bench::new(StandIn::default());
        let crop = Crop {
            left: 0.5,
            top: 0.5,
            right: 0.75,
            bottom: 0.75,
            angle: 0.0,
        };
        let develop = Develop {
            crop: Some(crop),
            ..edits(&[
                ("WhiteBalance", "Custom"),
                ("Temperature", "3200"),
                ("Tint", "10"),
            ])
        };
        let (image, _) = bench.pixels(Size::Grid, Look::Developed, &develop);
        assert_eq!((image.width, image.height), (300, 200));
        let part = Frame {
            left: 560,
            top: 360,
            width: 380,
            height: 280,
        };
        assert_eq!(bench.asked(), [Asked::Colors, Asked::Part(part)]);
        // Clipped highlights are neutral for the edits, not for the camera.
        let camera = bench.decoder.sensor(SensorBuf::default(), (0, 0), 0);
        let white = white_balance(&camera, &Params::from_develop(&develop));
        assert_ne!(white, Some(camera.multipliers));
        assert_eq!(*bench.decoder.neutral_for.lock().unwrap(), white);
    }

    /// The pieces over it need the same. At the size of a thumbnail, nobody sees it, and
    /// without the setting nothing is done.
    #[test]
    fn colors_are_aligned_if_the_edits_ask_for_it() {
        let bench = Bench::new(StandIn::default());
        let with = |value: Option<&str>| {
            let mut develop = bright();
            if let Some(value) = value {
                let field = ("AutoLateralCA".to_owned(), value.to_owned());
                develop.fields.extend([field]);
            }
            develop
        };
        let shift = |size, value| match bench.make(size, Look::Developed, &with(value)) {
            Ok(Made::Pixels { facts, .. }) => facts.shift,
            other => panic!("{other:?}"),
        };
        for off in [None, Some("0")] {
            assert_eq!(shift(Size::Large, off), None);
        }
        // A new image, and not one of those without it.
        bench.asked();
        assert_eq!(shift(Size::Large, Some("1")), Some(SHIFT));
        assert_eq!(bench.asked(), [Asked::Colors, Asked::Part(WHOLE)]);
        // Also when it comes back from the compressed images.
        assert_eq!(shift(Size::Large, Some("1")), Some(SHIFT));
        assert_eq!(bench.asked(), []);
        // The thumbnail that it has brought goes with it.
        assert_eq!(shift(Size::Grid, Some("1")), None);
        // Nor is it measured for one alone.
        let bench = Bench::new(StandIn::default());
        let small = bench.make(Size::Grid, Look::Developed, &with(Some("1")));
        let Ok(Made::Pixels { facts, .. }) = small else {
            panic!("{small:?}");
        };
        assert_eq!(facts.shift, None);
        assert!(bench.asked().contains(&Asked::Sensor(512)));
    }

    /// The pieces shown over it have to be as bright.
    #[test]
    fn a_large_developed_image_brings_its_brightness() {
        let bench = Bench::new(StandIn::default());
        let facts = |size| match bench.make(size, Look::Developed, &bright()) {
            Ok(Made::Pixels { image, facts, .. }) => (facts.bytes_with(&image), facts),
            made => panic!("{made:?}"),
        };
        let (bytes, large) = facts(Size::Large);
        let brightness = large.brightness.clone().expect("none");
        let without = Facts {
            brightness: None,
            shift: None,
            ..large
        };
        let image = PixelBuf::default();
        let pixels = (SIZE.0 * SIZE.1 * 3) as usize;
        assert!(brightness.bytes() > 0);
        assert_eq!(
            bytes,
            pixels + without.bytes_with(&image) + brightness.bytes()
        );
        // It is measured again for one that was kept compressed.
        assert_eq!(facts(Size::Large).1.brightness, None);
        let other = Bench::new(StandIn::default());
        let made = other.make(Size::Grid, Look::Developed, &bright());
        let Ok(Made::Pixels { facts, .. }) = made else {
            panic!("{made:?}");
        };
        assert_eq!(facts.brightness, None);
    }

    /// Reading takes a second, so it is not done in vain.
    #[test]
    fn a_photo_of_an_unknown_camera_is_not_read() {
        let bench = Bench::new(StandIn {
            model: "EOS 5D",
            ..StandIn::default()
        });
        let made = bench.make(Size::Grid, Look::Developed, &bright());
        assert_eq!(made, Ok(Made::NotDevelopable));
        assert_eq!(bench.asked(), [Asked::Colors]);
    }

    /// Also when the recipe has no edits but the crop.
    #[test]
    fn a_developed_photo_is_sharpened_as_its_sidecar_says() {
        let bench = Bench::new(StandIn::default());
        let made = |sharpness: &[(&str, &str)]| {
            let develop = edits(sharpness);
            assert_eq!(Recipe::new(None, Some(develop.clone())).params, None);
            let (image, _) = bench.pixels(Size::Large, Look::Developed, &develop);
            // How far the bright half goes above its own level at the edge.
            let row = &image.rgb[400 * SIZE.0 as usize * 3..][..SIZE.0 as usize * 3];
            let green: Vec<_> = row.iter().skip(1).step_by(3).copied().collect();
            i32::from(*green[600..620].iter().max().unwrap()) - i32::from(green[900])
        };
        let none = made(&[("Sharpness", "0")]);
        let usual = made(&[]);
        let strong = made(&[("Sharpness", "80")]);
        assert_eq!(none, 0);
        assert!(usual > none && strong > usual, "{none} {usual} {strong}");
        assert_eq!(made(&[("Sharpness", "40")]), usual);
    }

    #[test]
    fn a_photo_left_while_it_is_read_is_not_developed() {
        let (left, gone) = unbounded::<()>();
        let (started, reading) = unbounded();
        let bench = Bench::new(StandIn {
            reading: Box::new(move || {
                started.send(()).unwrap();
                gone.recv().unwrap();
            }),
            ..StandIn::default()
        });
        let queue = &bench.tools.queue;
        for (fill, expected) in [(false, Made::Skipped), (true, Made::Unseen)] {
            queue.prioritize(Some(PhotoId(1)), &[], &[]);
            let job = bench.job(1, Size::Grid, Look::Developed, &bright());
            queue.put(Job { fill, ..job }, true);
            reading.recv_timeout(Duration::from_secs(60)).unwrap();
            assert!(queue.developing().is_some());
            queue.prioritize(Some(PhotoId(2)), &[], &[]);
            left.send(()).unwrap();
            assert_eq!(bench.result(), Ok(expected));
        }
    }

    /// The photo that the user looks at does not wait for the development of
    /// another one, which is still done in the end.
    #[test]
    fn developing_gives_way_to_the_photo_being_viewed() {
        let (go, wait) = unbounded::<()>();
        let (started, reading) = unbounded();
        let bench = Bench::new(StandIn {
            reading: Box::new(move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
            }),
            ..StandIn::default()
        });
        let limit = Duration::from_secs(60);
        let queue = &bench.tools.queue;
        let put = |photo: u32, size, look| {
            // Each its own, or the first would serve them all.
            let exposure = format!("+0.{photo}1");
            let develop = edits(&[("Exposure2012", &exposure)]);
            queue.put(bench.job(photo, size, look, &develop), true);
        };
        let next = || match bench.finished.recv_timeout(limit) {
            Ok(Finished::Image { job, result, .. }) => {
                assert!(matches!(result, Ok(Made::Pixels { .. })), "{result:?}");
                queue.received(&job);
                (job.photo.0, job.task)
            }
            _ => panic!("no image"),
        };
        let large = Task::Image(Size::Large, Look::Developed);
        queue.prioritize(Some(PhotoId(1)), &[], &[]);
        put(1, Size::Large, Look::Developed);
        reading.recv_timeout(limit).unwrap();
        // The user zooms into the next photo.
        queue.prioritize(Some(PhotoId(2)), &[], &[PhotoId(1)]);
        put(2, Size::Full, Look::Edited);
        go.send(()).unwrap();
        assert_eq!(next(), (2, Task::Image(Size::Full, Look::Edited)));
        // Again and again, now to have others developed.
        for photo in 3..6 {
            reading.recv_timeout(limit).unwrap();
            queue.prioritize(Some(PhotoId(photo)), &[], &[PhotoId(1)]);
            put(photo, Size::Large, Look::Developed);
            go.send(()).unwrap();
            reading.recv_timeout(limit).unwrap();
            go.send(()).unwrap();
            assert_eq!(next(), (photo, large));
        }
        // The user rests, and what waits for the same photo does not count.
        reading.recv_timeout(limit).unwrap();
        queue.prioritize(Some(PhotoId(1)), &[], &[]);
        put(1, Size::Full, Look::Edited);
        go.send(()).unwrap();
        assert_eq!(next(), (1, large));
        assert_eq!(next(), (1, Task::Image(Size::Full, Look::Edited)));
    }

    /// For example a progressive JPEG.
    #[test]
    fn a_photo_that_takes_more_than_planned_counts_for_more_the_second_time() {
        let bench = Bench::new(StandIn {
            takes: 200_000_000,
            ..StandIn::default()
        });
        let job = bench.job(1, Size::Grid, Look::Original, &bright());
        assert!((estimate::bytes(&job) as u64) < 200_000_000);
        bench.tools.queue.put(job, true);
        assert!(matches!(bench.result(), Ok(Made::Pixels { .. })));
        assert_eq!(bench.decoder.refused.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_photo_that_takes_much_to_measure_is_measured_the_second_time() {
        for takes in [200_000_000, culler_image::LARGE_IMAGE + 1] {
            let bench = Bench::new(StandIn {
                takes,
                ..StandIn::default()
            });
            let job = Job {
                task: Task::Sharpness,
                fill: true,
                ..bench.job(1, Size::Grid, Look::Original, &bright())
            };
            bench.tools.queue.put(job, false);
            let finished = bench.finished.recv_timeout(Duration::from_secs(60));
            let Ok(Finished::Sharpness { result, .. }) = finished else {
                panic!("not measured");
            };
            assert_eq!(result, Ok(Sharpness::Sharp));
            assert_eq!(bench.decoder.refused.load(Ordering::Relaxed), 1);
            assert_eq!(bench.asked(), [Asked::Sharpness]);
            // Ended before the result was sent, or nothing else would be measured.
            assert!(!bench.tools.queue.is_busy());
        }
    }

    /// The library looks for results only when the window draws.
    #[test]
    fn results_that_nobody_takes_make_other_images_go() {
        let bench = Bench::new(StandIn::default());
        let tools = &bench.tools;
        let limit = 1 << 30;
        let other = |photo| (PhotoId(photo), Size::Large, Look::Original);
        let half = PixelBuf {
            rgb: vec![0; limit / 2],
            ..PixelBuf::default()
        };
        let half = Arc::new(half);
        tools.change_images(|images| images.insert(other(8), Arc::clone(&half), FACTS, 1));
        tools.change_images(|images| images.insert(other(9), half, FACTS, 1));
        tools
            .queue
            .put(bench.job(1, Size::Full, Look::Original, &bright()), true);
        let Ok(Made::Pixels { image, .. }) = bench.result() else {
            panic!("no image");
        };
        assert_eq!(tools.images().held(), image.rgb.len());
        assert!(tools.images().get(other(8)).is_none());
        assert!(tools.images().get(other(9)).is_some());
    }

    /// Its bytes are those of the work that ends, not more.
    #[test]
    fn a_neighbor_that_is_done_does_not_push_out_the_other() {
        let bench = Bench::new(StandIn::default());
        // Without workers, so that this test does their part.
        let tools = Tools {
            queue: Queue::new(8),
            decoder: Box::new(Arc::clone(&bench.decoder)),
            cache: Cache::new(1),
            outbox: Arc::clone(&bench.tools.outbox),
            images: Mutex::new(Memory::new(1_500_000_000)),
            closeups: Closeups::default(),
        };
        let full = |photo| (PhotoId(photo), Size::Full, Look::Original);
        let image = Arc::new(PixelBuf {
            rgb: vec![0; 305_000_000],
            ..PixelBuf::default()
        });
        let near = [PhotoId(2), PhotoId(3)];
        tools.queue.prioritize(Some(PhotoId(1)), &[], &near);
        tools.change_images(|images| {
            images.set_shown([PhotoId(1)], near);
            for photo in 1..4 {
                images.ask(full(photo));
            }
            for photo in 1..3 {
                images.insert(full(photo), Arc::clone(&image), FACTS, 1);
            }
        });
        let job = Job {
            dimensions: Some((11_648, 8736)),
            ..bench.job(3, Size::Full, Look::Original, &bright())
        };
        tools.queue.put(job, true);
        let (job, place) = tools.next().unwrap();
        let look = Look::Original;
        let facts = FACTS;
        let result = Ok(Made::Pixels { image, facts, look });
        let decoded = true;
        let finished = Finished::Image {
            job,
            result,
            decoded,
        };
        tools.done(&finished, place);
        assert!(tools.images().get(full(2)).is_some());
        assert_eq!(tools.images().held(), 3 * 305_000_000);
    }

    #[test]
    fn compressed_images_make_room_for_the_fourth_photo_only_while_it_is_made() {
        let bench = Bench::new(StandIn::default());
        let tools = Tools {
            queue: Queue::new(8),
            decoder: Box::new(Arc::clone(&bench.decoder)),
            cache: Cache::new(400_000_000),
            outbox: Arc::clone(&bench.tools.outbox),
            images: Mutex::new(Memory::new(1_500_000_000)),
            closeups: Closeups::default(),
        };
        tools.cache.fill();
        let before = tools.cache.usage().1;
        let photos = [1, 2, 3, 4].map(PhotoId);
        tools.queue.prioritize(Some(photos[0]), &photos[1..], &[]);
        // Counts three times, but takes memory once.
        let image = Arc::new(PixelBuf {
            rgb: vec![0; 305_000_000],
            ..PixelBuf::default()
        });
        tools.change_images(|images| {
            images.set_shown(photos, []);
            for photo in photos {
                images.ask((photo, Size::Full, Look::Original));
            }
            for photo in &photos[..3] {
                let key = (*photo, Size::Full, Look::Original);
                images.insert(key, Arc::clone(&image), FACTS, 1);
            }
        });
        let job = Job {
            dimensions: Some((11_648, 8736)),
            ..bench.job(4, Size::Full, Look::Original, &bright())
        };
        let takes = estimate::bytes(&job);
        tools.queue.put(job, true);
        let (job, place) = tools.next().unwrap();
        let more = 3 * 305_000_000 + takes - 2_100_000_000;
        assert_eq!(tools.queue.lent(), (more, true));
        assert!(tools.cache.usage().1 <= 400_000_000 - more);
        assert_eq!(tools.images().used(), 3 * 305_000_000);
        let finished = Finished::Image {
            job,
            result: Ok(Made::Pixels {
                image,
                facts: FACTS,
                look: Look::Original,
            }),
            decoded: true,
        };
        tools.done(&finished, place);
        assert_eq!(tools.queue.lent().0, 0);
        tools.cache.fill();
        assert!(tools.cache.usage().1 >= before);
    }

    #[test]
    fn no_more_than_two_photos_are_read_at_once() {
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let bench = Bench::new(StandIn {
            reading: Box::new(|| {
                let now = NOW.fetch_add(1, Ordering::SeqCst) + 1;
                MOST.fetch_max(now, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(50));
                NOW.fetch_sub(1, Ordering::SeqCst);
            }),
            ..StandIn::default()
        });
        for photo in 0..8 {
            // Each its own, or the first would serve them all.
            let exposure = format!("+0.{photo}1");
            let develop = edits(&[("Exposure2012", &exposure)]);
            let job = bench.job(photo, Size::Grid, Look::Developed, &develop);
            bench.tools.queue.put(job, true);
        }
        for _ in 0..8 {
            assert!(matches!(bench.result(), Ok(Made::Pixels { .. })));
        }
        assert_eq!(MOST.load(Ordering::SeqCst), 2);
    }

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
            let (image, marks) = render(decoded.clone(), &recipe, Size::Large, Look::Edited);
            assert_ne!(image, decoded.pixels, "{name} {value}");
            let marks = marks.unwrap();
            assert_eq!((marks.white, marks.black), (0.5, 0.25), "{name} {value}");
            let (image, same) = render(decoded.clone(), &recipe, Size::Large, Look::Original);
            assert_eq!((image, same.unwrap()), (decoded.pixels.clone(), marks));
            assert_eq!(
                render(decoded.clone(), &recipe, Size::Full, Look::Edited).1,
                None
            );
        }
    }
}
