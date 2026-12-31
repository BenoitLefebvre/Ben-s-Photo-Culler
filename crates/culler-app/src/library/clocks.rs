//! The corrected times of photos.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use culler_core::{CameraKey, ClockStep, Clocks, Correction, Edit, Photo, PhotoId, Reading, Taken};

use super::Library;

/// The photos of one camera in the open folder that say when they were taken.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraPhotos {
    pub camera: CameraKey,
    /// For people. It tells apart the cameras of the folder.
    pub name: String,
    /// How many get the correction that counts in the open folder itself.
    pub count: usize,
    /// The one of those that was taken first.
    pub first: Option<PhotoId>,
    /// The folders inside that have a correction of their own for this camera,
    /// and how many photos get that.
    pub elsewhere: BTreeMap<PathBuf, (Correction, usize)>,
}

/// What a correction would do.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Forecast {
    /// The photos that are next to each other then, with their times.
    pub around: Vec<(PhotoId, i64)>,
    /// All photos that get another time, whether the grid shows them or not.
    pub changed: Vec<PhotoId>,
}

/// Gives `photo` its corrected time. This is the only place that does so, and it
/// always starts from the camera's own time.
pub(super) fn set_time(photo: &mut Photo, reading: &mut Reading, clocks: &Clocks) {
    reading.correction = correction_of(photo, reading, clocks);
    photo.captured = reading.time();
    photo.captured_nanos = reading.nanos;
}

fn correction_of(photo: &Photo, reading: &Reading, clocks: &Clocks) -> Correction {
    let folder = photo.primary.parent();
    folder.map_or(Correction::NONE, |folder| {
        clocks.correction(folder, &reading.camera)
    })
}

impl Library {
    pub fn clocks(&self) -> &Clocks {
        &self.clocks
    }

    /// Takes over the corrections of an earlier run.
    pub fn set_clocks(&mut self, clocks: Clocks) {
        self.clocks = clocks;
        self.set_times();
    }

    /// The camera of a photo with its own time and the correction. Both are
    /// missing until the photo is read.
    pub fn reading(&self, id: PhotoId) -> Option<&Reading> {
        self.states.get(&id).map(|state| &state.reading)
    }

    /// Corrects the clocks of cameras for `folder` and those inside it, as one
    /// step for `undo`. Nothing is written to any photo or sidecar. Returns
    /// whether that is any change.
    pub fn correct_clocks(&mut self, folder: &Path, changes: &[(CameraKey, Correction)]) -> bool {
        self.notice = None;
        let changes = changes.iter();
        let steps = changes.filter_map(|(camera, to)| self.clocks.set(folder, camera, *to));
        let clocks: Vec<_> = steps.collect();
        let has_changed = !clocks.is_empty();
        self.undo.push(Edit {
            clocks,
            ..Edit::default()
        });
        self.set_times();
        has_changed
    }

    /// For `undo` and `redo`.
    pub(super) fn step_clocks(&mut self, steps: &[ClockStep], is_undo: bool) {
        for step in steps {
            let to = if is_undo { step.before } else { step.after };
            self.clocks.put(&step.folder, &step.camera, to);
        }
        if !steps.is_empty() {
            self.set_times();
        }
    }

    fn set_times(&mut self) {
        for photo in &mut self.photos {
            if let Some(state) = self.states.get_mut(&photo.id) {
                set_time(photo, &mut state.reading, &self.clocks);
            }
        }
    }

    fn readings(&self) -> impl Iterator<Item = (&Photo, &Reading)> {
        let photos = self.photos.iter();
        photos.filter_map(|photo| Some((photo, self.reading(photo.id)?)))
    }

    /// The cameras of the open folder, by name.
    pub fn cameras(&self) -> Vec<CameraPhotos> {
        let mut cameras: HashMap<&CameraKey, (CameraPhotos, i64)> = HashMap::new();
        for (photo, reading) in self.readings() {
            let camera = &reading.camera;
            let Some(own) = reading.own.filter(|_| *camera != CameraKey::default()) else {
                continue;
            };
            let (known, earliest) = cameras.entry(camera).or_insert_with(|| {
                let known = CameraPhotos {
                    camera: camera.clone(),
                    name: String::new(),
                    count: 0,
                    first: None,
                    elsewhere: BTreeMap::new(),
                };
                (known, i64::MAX)
            });
            let folder = photo.primary.parent().unwrap_or(&self.root);
            let nearest = self.clocks.nearest(folder, camera);
            let inside = nearest.filter(|(folder, _)| self.is_inside(folder));
            if let Some((folder, correction)) = inside {
                let folder = known.elsewhere.entry(folder.to_owned());
                folder.or_insert((correction, 0)).1 += 1;
                continue;
            }
            known.count += 1;
            if known.first.is_none() || own < *earliest {
                known.first = Some(photo.id);
                *earliest = own;
            }
        }
        let mut cameras: Vec<_> = cameras.into_values().map(|(known, _)| known).collect();
        cameras.sort_by(|a, b| a.camera.text().cmp(b.camera.text()));
        let keys: Vec<_> = cameras.iter().map(|known| known.camera.clone()).collect();
        for known in &mut cameras {
            known.name = name_among(&known.camera, &keys);
        }
        cameras
    }

    fn is_inside(&self, folder: &Path) -> bool {
        folder != &*self.root && folder.starts_with(&self.root)
    }

    /// The folder where a correction for this photo is to be made: the open one,
    /// unless one inside it has the correction that counts for the photo.
    pub fn clock_folder(&self, id: PhotoId) -> PathBuf {
        let root = &*self.root;
        let find = || {
            let photo = &self.photos[*self.index.get(&id)?];
            let camera = &self.reading(id)?.camera;
            let (folder, _) = self.clocks.nearest(photo.primary.parent()?, camera)?;
            self.is_inside(folder).then_some(folder)
        };
        find().unwrap_or(root).to_owned()
    }

    /// What would happen with other corrections: the photos next to `pair`, up
    /// to `count` of them.
    pub fn forecast(&self, clocks: &Clocks, pair: [PhotoId; 2], count: usize) -> Forecast {
        let mut changed = Vec::new();
        let mut all = Vec::new();
        for (photo, reading) in self.readings() {
            let correction = correction_of(photo, reading, clocks);
            if let Some(own) = reading.own {
                if correction != reading.correction {
                    changed.push(photo.id);
                }
                let time = correction.apply(own);
                let taken = Taken::new(photo, Some(time), reading.nanos);
                all.push((taken, photo.id, time));
            }
        }
        all.sort_unstable_by(|(a, ..), (b, ..)| a.order(b));
        let at = pair.map(|id| all.iter().position(|(_, other, _)| *other == id));
        let middle = match at {
            [Some(a), Some(b)] if a.abs_diff(b) < count => (a + b).div_ceil(2),
            [a, b] => b.or(a).unwrap_or(0),
        };
        let last = all.len().saturating_sub(count);
        let start = middle.saturating_sub(count / 2).min(last);
        let around = all.iter().skip(start).take(count);
        Forecast {
            around: around.map(|&(_, id, time)| (id, time)).collect(),
            changed,
        }
    }
}

/// The model, and which body if there are several. The serial number is not
/// shown: it tells whose camera it is.
fn name_among(camera: &CameraKey, all: &[CameraKey]) -> String {
    let model = match camera.model() {
        "" => "Unknown camera",
        model => model,
    };
    let mut same: Vec<_> = all.iter().collect();
    same.retain(|other| other.model() == camera.model());
    if same.len() < 2 {
        return model.to_owned();
    }
    same.retain(|other| other.has_serial());
    match same.iter().position(|other| *other == camera) {
        Some(at) => format!("{model}, body {}", at + 1),
        None => format!("{model}, no serial number"),
    }
}
