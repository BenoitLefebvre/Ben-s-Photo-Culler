//! Correcting the clocks of cameras: the two windows for it, and undo.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use culler_core::{CameraKey, Correction, Mismatch, PhotoId, Reading, match_clock};

use super::{CullerApp, Said};
use crate::library::{CameraPhotos, Forecast, Library};
use crate::ui::status::plural;

/// How many photos the question shows in their new order.
pub(crate) const AROUND: usize = 7;

/// The window that is open. While one is, no key reaches the photos.
#[derive(Default)]
pub(crate) enum ClockWindow {
    #[default]
    None,
    /// All cameras of the folder.
    Cameras(Cameras),
    /// Which of two photos has the right time.
    Moment(Moment),
}

pub(crate) struct Cameras {
    pub cameras: Vec<CameraPhotos>,
    /// What is typed in, by camera. Nothing of it counts before it is applied.
    pub drafts: HashMap<CameraKey, Draft>,
    /// How many photos are still to be read.
    pub unread: usize,
    /// How many have no time or no camera.
    pub unknown: usize,
    /// A number was being typed when the last frame was done.
    pub is_typing: bool,
    /// How often the photos had been counted when this was made.
    counted: usize,
}

/// A correction while it is typed. Its parts may be larger than usual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Draft {
    pub parts: [i64; 4],
    pub is_earlier: bool,
    /// More was typed than a clock can be corrected by.
    is_limited: bool,
}

impl Draft {
    pub fn new(correction: Correction) -> Self {
        Self {
            parts: correction.parts(),
            is_earlier: correction.seconds() < 0,
            is_limited: false,
        }
    }

    fn typed(self) -> Option<Correction> {
        Correction::from_parts(self.parts, self.is_earlier)
    }

    pub fn correction(self) -> Correction {
        self.typed()
            .unwrap_or_else(|| Correction::most(self.is_earlier))
    }

    /// Whether less counts than what was typed.
    pub fn is_limited(self) -> bool {
        self.is_limited || self.typed().is_none()
    }

    /// Another number was typed.
    pub fn changed(&mut self) {
        self.is_limited = false;
    }

    /// Makes 80 seconds 1 minute and 20 seconds.
    pub fn tidy(&mut self) {
        self.is_limited = self.is_limited();
        self.parts = self.correction().parts();
    }
}

/// Two photos of the same moment, by two cameras.
pub(crate) struct Moment {
    pub photos: [PhotoId; 2],
    /// Which of them has the right time, once the user has said so.
    pub right: Option<usize>,
    pub outcome: Option<Outcome>,
    /// How many photos are still to be read.
    pub unread: usize,
    /// Those of all cameras here, since finding them out takes all photos.
    names: HashMap<CameraKey, String>,
    counted: usize,
}

impl Moment {
    /// The name of the camera of a photo.
    pub fn camera_name<'a>(&'a self, library: &'a Library, id: PhotoId) -> &'a str {
        let camera = library.reading(id).map(|reading| &reading.camera);
        camera.map_or("", |camera| {
            let name = self.names.get(camera);
            name.map_or_else(|| camera.model(), String::as_str)
        })
    }
}

/// What follows from the answer.
pub(crate) struct Outcome {
    /// Where the correction is made.
    pub folder: PathBuf,
    camera: CameraKey,
    pub correction: Correction,
    /// The one that counts for the photo until then.
    pub before: Correction,
    /// How many of the photos that change are not among those that pass.
    pub hidden: usize,
    pub forecast: Forecast,
}

impl CullerApp {
    fn correction_here(&self, camera: &CameraKey) -> Correction {
        let folder = self.settings.last_folder.as_deref();
        folder.map_or(Correction::NONE, |folder| {
            self.library.clocks().correction(folder, camera)
        })
    }

    pub(crate) fn is_correcting_clocks(&self) -> bool {
        !matches!(self.clocks, ClockWindow::None)
    }

    pub(crate) fn open_clocks(&mut self) {
        // One that was ordered may still wait, without a window.
        if self.is_file_dialog_open() {
            return;
        }
        self.clocks = ClockWindow::Cameras(self.list_cameras(HashMap::new()));
    }

    fn list_cameras(&self, mut drafts: HashMap<CameraKey, Draft>) -> Cameras {
        let cameras = self.library.cameras();
        for camera in cameras.iter().map(|known| &known.camera) {
            drafts
                .entry(camera.clone())
                .or_insert_with(|| Draft::new(self.correction_here(camera)));
        }
        let photos = self.library.photos();
        let unread = self.unread();
        let listed = |known: &CameraPhotos| {
            known.count + known.elsewhere.values().map(|(_, n)| n).sum::<usize>()
        };
        let listed: usize = cameras.iter().map(listed).sum();
        Cameras {
            cameras,
            drafts,
            unread,
            is_typing: false,
            unknown: photos.len().saturating_sub(listed + unread),
            counted: self.summary.number,
        }
    }

    /// What hides photos now, if any are hidden. Those in a closed stack are not:
    /// it stands for them.
    pub(crate) fn hidden_by(&self) -> Option<&'static str> {
        let has_hidden = self.stacks.photo_count() < self.library.photos().len();
        has_hidden.then(|| match (self.filter.is_on(), self.search.is_on()) {
            (true, true) => "the filter or the search",
            (false, true) => "the search",
            _ => "the filter",
        })
    }

    fn unread(&self) -> usize {
        let photos = self.library.photos().iter();
        photos.filter(|it| !self.library.is_read(it.id)).count()
    }

    /// The name of a camera, which tells it apart from the others of the folder.
    pub(crate) fn camera_name(&self, camera: &CameraKey) -> String {
        let mut cameras = self.library.cameras().into_iter();
        let known = cameras.find(|known| known.camera == *camera);
        known.map_or_else(|| camera.model().to_owned(), |known| known.name)
    }

    /// Asks which of two photos of the same moment has the right time. If that
    /// cannot tell anything, says why.
    pub(crate) fn ask_same_moment(&mut self, photos: &[PhotoId]) {
        // As for `open_clocks`.
        if self.is_file_dialog_open() {
            return;
        }
        let refusal = match *photos {
            [a, b] => match self.compare(a, b) {
                Ok(_) => {
                    let mut moment = Moment {
                        photos: [a, b],
                        right: None,
                        outcome: None,
                        unread: 0,
                        names: HashMap::new(),
                        counted: 0,
                    };
                    self.renew_moment(&mut moment);
                    self.clocks = ClockWindow::Moment(moment);
                    return;
                }
                Err(refusal) => refusal,
            },
            _ => "Select two photos of the same moment first, one from each camera.".into(),
        };
        self.clocks = ClockWindow::None;
        self.say(Said::Text(refusal));
    }

    /// The correction for the camera of `other` if that of `right` is right, or
    /// why there is none.
    fn compare(&self, right: PhotoId, other: PhotoId) -> Result<Correction, String> {
        let gone = || "The photo is no longer in this folder.".to_owned();
        let name = |id| self.photo(id).map(|it| crate::tree::name(&it.primary));
        let of = |id| -> Result<(String, &Reading), String> {
            let name = name(id).ok_or_else(gone)?;
            if !self.library.is_read(id) {
                return Err(format!("“{name}” is still being read. Try again soon."));
            }
            Ok((name, self.library.reading(id).ok_or_else(gone)?))
        };
        let (right, other) = (of(right)?, of(other)?);
        match_clock(right.1, other.1).map_err(|mismatch| {
            let name = |is_first| if is_first { &right.0 } else { &other.0 };
            match mismatch {
                Mismatch::SameCamera => {
                    let model = right.1.camera.model();
                    match right.1.camera.has_serial() {
                        true => format!(
                            "Both photos are from the same {model}. \
                             Select one from each camera."
                        ),
                        false => format!(
                            "Both photos are from a {model}, and they do not say whether \
                             from the same one. Select one from each camera."
                        ),
                    }
                }
                Mismatch::NoCamera(first) => {
                    format!("“{}” does not say which camera took it.", name(first))
                }
                Mismatch::NoTime(first) => {
                    format!("“{}” does not say when it was taken.", name(first))
                }
                Mismatch::TooFarApart => {
                    "The times of these photos are more than 100 years apart.".into()
                }
            }
        })
    }

    fn renew_moment(&self, moment: &mut Moment) {
        let cameras = self.library.cameras().into_iter();
        moment.names = cameras.map(|known| (known.camera, known.name)).collect();
        moment.unread = self.unread();
        moment.counted = self.summary.number;
        if let Some(right) = moment.right {
            self.answer(moment, right);
        }
    }

    /// Says which of the two photos has the right time.
    pub(crate) fn answer(&self, moment: &mut Moment, right: usize) {
        moment.right = Some(right);
        let (right, other) = (moment.photos[right], moment.photos[1 - right]);
        let reading = self.library.reading(other);
        let correction = self.compare(right, other).ok();
        moment.outcome = reading.zip(correction).map(|(reading, correction)| {
            let camera = reading.camera.clone();
            let folder = self.library.clock_folder(other);
            let mut clocks = self.library.clocks().clone();
            clocks.set(&folder, &camera, correction);
            let forecast = self.library.forecast(&clocks, [right, other], AROUND);
            let passing: HashSet<_> = self.stacks.photos().collect();
            let hidden = forecast.changed.iter().filter(|id| !passing.contains(id));
            Outcome {
                folder,
                camera,
                correction,
                before: reading.correction,
                hidden: hidden.count(),
                forecast,
            }
        });
    }

    /// Takes in photos that have come, gone or been read since the window was
    /// last drawn. Returns whether there is still something to show.
    pub(crate) fn renew_clock_window(&self, window: &mut ClockWindow) -> bool {
        match window {
            ClockWindow::None => return false,
            ClockWindow::Cameras(list) => {
                if list.counted != self.summary.number {
                    let is_typing = list.is_typing;
                    *list = self.list_cameras(std::mem::take(&mut list.drafts));
                    list.is_typing = is_typing;
                }
            }
            ClockWindow::Moment(moment) => {
                if moment.photos.iter().any(|&id| self.photo(id).is_none()) {
                    return false;
                }
                if moment.counted != self.summary.number {
                    self.renew_moment(moment);
                }
            }
        }
        true
    }

    /// The cameras whose correction is to be another one.
    pub(crate) fn clock_changes(&self, list: &Cameras) -> Vec<(CameraKey, Correction)> {
        let cameras = list.cameras.iter().filter(|known| known.count > 0);
        let changes = cameras.filter_map(|known| {
            let to = list.drafts.get(&known.camera)?.correction();
            let is_new = to != self.correction_here(&known.camera);
            is_new.then(|| (known.camera.clone(), to))
        });
        changes.collect()
    }

    pub(crate) fn apply_cameras(&mut self, list: &Cameras) {
        let changes = self.clock_changes(list);
        if let Some(folder) = self.settings.last_folder.clone() {
            self.correct_clocks(folder, &changes);
        }
    }

    pub(crate) fn apply_outcome(&mut self, outcome: Outcome) {
        let change = (outcome.camera, outcome.correction);
        self.correct_clocks(outcome.folder, &[change]);
    }

    fn correct_clocks(&mut self, folder: PathBuf, changes: &[(CameraKey, Correction)]) {
        if !self.library.correct_clocks(&folder, changes) {
            return;
        }
        self.clocks_changed();
        let what = match changes {
            [(camera, correction)] => self.clock_text(camera, *correction),
            _ => format!("Changed the clocks of {}", plural(changes.len(), "camera")),
        };
        self.say(Said::Text(format!(
            "{what}. {}+Z takes it back.",
            crate::words::cmd()
        )));
    }

    fn clock_text(&self, camera: &CameraKey, correction: Correction) -> String {
        let name = self.camera_name(camera);
        match correction {
            Correction::NONE => format!("The clock of the {name} is not corrected now"),
            _ => format!("The clock of the {name} is corrected by {correction}"),
        }
    }

    /// Puts the photos in their new order. Those that are held go along, and stay
    /// in sight even if they no longer pass the filter: they may be selected.
    fn clocks_changed(&mut self) {
        self.settings.clocks = self.library.clocks().clone();
        self.is_reordered = true;
        let mut held = std::mem::take(&mut self.held);
        for (&id, held) in &mut held {
            if let Some(photo) = self.photo(id) {
                held.captured = photo.captured;
                held.captured_nanos = photo.captured_nanos;
            }
        }
        self.held = held;
        self.refresh();
        self.grid.reveal_focus();
    }

    /// Undo or redo, whether that is of a rating or of a clock.
    pub(super) fn step_history(
        &mut self,
        verb: &str,
        step: impl FnOnce(&mut Library) -> Vec<PhotoId>,
    ) {
        let changed = step(&mut self.library);
        if self.library.is_working_on_files() {
            // It may be over before the next look at it.
            self.file_work.close();
        }
        if *self.library.clocks() == self.settings.clocks {
            self.refresh();
            self.tell_what_changed(verb, &changed);
            return;
        }
        let before = self.settings.clocks.clone();
        self.clocks_changed();
        let now = self.library.clocks();
        let all = before.all().into_iter().chain(now.all());
        let mut cameras: HashMap<&CameraKey, Correction> = HashMap::new();
        for (folder, camera, _) in all {
            let correction = now.correction(folder, camera);
            if before.correction(folder, camera) != correction {
                cameras.insert(camera, correction);
            }
        }
        let number = plural(cameras.len(), "camera");
        let what = match cameras.iter().next() {
            Some((camera, correction)) if cameras.len() == 1 => {
                self.clock_text(camera, *correction)
            }
            _ if verb == "Redone" => format!("The clocks of {number} are changed again"),
            _ => format!("The clocks of {number} are as they were before"),
        };
        self.say(Said::Text(format!(
            "{verb}: {}{}.",
            what[..1].to_lowercase(),
            &what[1..]
        )));
    }
}
