//! The window for new names: which photos it is about, what is known about them,
//! and their names to be. Those are made on a thread, as they depend on all
//! files of the folders. Nothing is renamed here.

mod maker;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use culler_core::{
    CameraKey, Correction, PatternError, Photo, PhotoId, RenameNotice, RenamePattern, RenamePhoto,
    RenameValues, RenamedPhoto, Sidecar, Variable, plan_names,
};
use eframe::egui;

use super::{CullerApp, Said};
use crate::theme;
use maker::Maker;
pub(crate) use maker::Names;

/// Takes the place of characters in values that no file name may have, such as
/// the slash of a lens.
const REPLACEMENT: Option<char> = Some('-');

/// While it is open, no key reaches the photos.
pub(crate) struct RenameWindow {
    /// The photos that were highlighted when the window was opened.
    chosen: Vec<PhotoId>,
    /// The others in their closed stacks.
    hidden: Vec<PhotoId>,
    pub includes_hidden: bool,
    pub text: String,
    pub pattern: Result<RenamePattern, PatternError>,
    /// Use what the cameras' clocks said, although they are known to be wrong.
    pub uses_own_time: bool,
    pub shows_only_problems: bool,
    /// The keyboard is to go to the field for the pattern, with the cursor after
    /// so many letters.
    pub cursor: Option<usize>,
    /// The keyboard was in a text field when the last frame was done.
    pub is_typing: bool,
    /// Where the counter is to start, and with how many digits.
    pub counter: (u32, usize),
    pub about: About,
    /// How often the photos had been counted when `about` was made.
    counted: Option<usize>,
    maker: Option<Maker>,
}

/// What is known about the photos to rename.
#[derive(Default)]
pub(crate) struct About {
    pub photos: Arc<[RenamePhoto]>,
    /// Those that are still to be read. Their values are not known yet.
    pub unread: Arc<HashSet<PhotoId>>,
    /// How many cameras took them.
    pub cameras: usize,
    /// Which of the cameras have a correction. A camera has several if folders
    /// inside the open one have their own.
    pub corrections: Vec<(String, Correction)>,
    /// Those that have been in Lightroom.
    from_lightroom: Arc<HashSet<PhotoId>>,
    /// What each variable gives for the first photo.
    pub samples: Vec<(Variable, Option<String>)>,
}

impl About {
    /// What the first photo gives for the text of a pattern.
    pub fn sample(&self, pattern: &str) -> Option<String> {
        let first = self.photos.first()?;
        if self.unread.contains(&first.id) {
            return None;
        }
        let pattern = RenamePattern::parse(pattern).ok()?;
        let photo = std::slice::from_ref(first);
        let mut made = plan_names(&pattern, photo, &HashMap::new(), REPLACEMENT);
        made.photos.pop()?.name
    }
}

impl RenameWindow {
    fn new(chosen: Vec<PhotoId>, hidden: Vec<PhotoId>, text: String) -> Self {
        Self {
            chosen,
            hidden,
            includes_hidden: false,
            pattern: RenamePattern::parse(&text),
            cursor: Some(text.chars().count()),
            text,
            uses_own_time: false,
            shows_only_problems: false,
            is_typing: false,
            counter: (1, 4),
            about: About::default(),
            counted: None,
            maker: None,
        }
    }

    /// How many more photos are hidden in the closed stacks.
    pub fn hidden(&self) -> usize {
        self.hidden.len()
    }

    /// To be called when the user has changed which photos or which times count.
    pub fn choices_changed(&mut self) {
        self.counted = None;
    }

    /// To be called when `text` has changed.
    pub fn text_changed(&mut self) {
        self.pattern = RenamePattern::parse(&self.text);
        self.order_names();
    }

    fn order_names(&mut self) {
        if let (Some(maker), Ok(pattern)) = (&mut self.maker, &self.pattern) {
            maker.order(pattern, &self.about);
        }
    }

    /// The last names that were made, maybe for an earlier pattern.
    pub fn names(&self) -> Option<&Names> {
        self.maker.as_ref()?.made.as_ref()
    }

    /// How many photos Lightroom will miss. Those that keep their names it will
    /// not.
    pub fn lost_to_lightroom(&self) -> usize {
        let all = self.about.from_lightroom.len();
        self.names().map_or(all, |names| names.from_lightroom)
    }

    /// Whether `names` are for the pattern and the values of now.
    pub fn is_current(&self) -> bool {
        self.pattern.is_ok() && self.maker.as_ref().is_some_and(Maker::is_done)
    }

    /// The names to be, if nothing stands in the way of them.
    pub fn ready_names(&self) -> Option<&Names> {
        let names = self.names().filter(|_| self.is_current())?;
        (names.is_ready && self.about.unread.is_empty()).then_some(names)
    }
}

/// The new name of each photo that gets one.
fn new_names(names: &Names) -> Vec<(PhotoId, String)> {
    let renamed = |photo: &RenamedPhoto| {
        let is_new = !photo.notices.contains(&RenameNotice::Unchanged);
        let name = photo.name.clone().filter(|_| is_new)?;
        Some((photo.id, name))
    };
    names.photos.iter().filter_map(renamed).collect()
}

impl CullerApp {
    /// Opens the window for new names of `photos`.
    pub(crate) fn open_rename(&mut self, photos: Vec<PhotoId>) {
        if photos.is_empty() {
            return self.say(Said::Text("Select photos to rename them.".into()));
        }
        // The window is not drawn over a photo that is alone on the screen.
        if self.is_full_screen() {
            self.step_back();
        }
        let hidden = self.stacks.hidden_behind(&photos);
        let text = self.settings.last_pattern.clone();
        self.rename = Some(RenameWindow::new(photos, hidden, text));
    }

    /// Takes in names that were made, and photos that have come, gone or been
    /// read since the window was last drawn. Returns whether there is still
    /// something to rename, and says so if not.
    pub(crate) fn renew_rename(&mut self, window: &mut RenameWindow, ctx: &egui::Context) -> bool {
        if let Some(maker) = &mut window.maker {
            maker.poll();
        }
        if window.counted != Some(self.summary.number) {
            window.counted = Some(self.summary.number);
            window.about = self.about(window);
            if window.maker.is_none() {
                let waker = ctx.clone();
                window.maker = Some(Maker::new(move || waker.request_repaint()));
            }
            window.order_names();
        }
        let is_any_left = !window.about.photos.is_empty();
        if !is_any_left {
            let text = "Nothing was renamed: the photos are not in the folder any more.";
            self.say(Said::Text(text.into()));
        }
        is_any_left
    }

    fn about(&self, window: &RenameWindow) -> About {
        let hidden = window.hidden.iter().filter(|_| window.includes_hidden);
        let mut wanted: HashSet<PhotoId> = window.chosen.iter().chain(hidden).copied().collect();
        // In the order of the grid, for the counter.
        let mut ids: Vec<PhotoId> = self.stacks.photos().collect();
        ids.retain(|id| wanted.remove(id));
        // The filter would not show these any more.
        ids.extend(window.chosen.iter().filter(|id| wanted.contains(id)));
        ids.extend(window.hidden.iter().filter(|id| wanted.contains(id)));

        let names = self.library.cameras().into_iter();
        let names: HashMap<_, _> = names.map(|known| (known.camera, known.name)).collect();
        let mut about = About::default();
        let mut photos = Vec::with_capacity(ids.len());
        let (mut unread, mut from_lightroom) = (HashSet::new(), HashSet::new());
        let mut clocks: HashMap<&CameraKey, BTreeSet<Correction>> = HashMap::new();
        for photo in ids.into_iter().filter_map(|id| self.photo(id)) {
            let id = photo.id;
            if !self.library.is_read(id) || self.library.sidecar(id) == Sidecar::Awaited {
                unread.insert(id);
            }
            if photo.xmp.is_from_lightroom {
                from_lightroom.insert(id);
            }
            photos.push(self.to_rename(photo, window.uses_own_time));
            if let Some(reading) = self.library.reading(id).filter(|it| it.own.is_some()) {
                let corrections = clocks.entry(&reading.camera).or_default();
                corrections.insert(reading.correction);
            }
        }
        about.cameras = clocks.len();
        for (camera, corrections) in clocks {
            let name = names.get(camera).map_or(camera.model(), String::as_str);
            let real = corrections.into_iter().filter(|it| *it != Correction::NONE);
            about
                .corrections
                .extend(real.map(|it| (name.to_owned(), it)));
        }
        about.corrections.sort();
        about.photos = photos.into();
        about.unread = Arc::new(unread);
        about.from_lightroom = Arc::new(from_lightroom);
        let sample = |variable: Variable| {
            let text = about.sample(&format!("{{{}}}", variable.key()));
            (variable, text)
        };
        about.samples = Variable::ALL.map(sample).into();
        about
    }

    fn to_rename(&self, photo: &Photo, uses_own_time: bool) -> RenamePhoto {
        let own = self.library.reading(photo.id).and_then(|it| it.own);
        let mut values = RenameValues {
            captured: if uses_own_time { own } else { photo.captured },
            captured_nanos: photo.captured_nanos,
            rating: photo.xmp.rating,
            label: photo
                .xmp
                .label
                .as_ref()
                .map(theme::label_name)
                .map(str::to_owned),
            ..RenameValues::default()
        };
        if let Some(known) = self.library.known(photo.id) {
            values.camera.clone_from(&known.camera);
            values.lens.clone_from(&known.lens);
            values.iso = known.iso;
            values.aperture = known.aperture;
            values.shutter = known.shutter;
            values.focal = known.focal;
        }
        let sidecar = photo.sidecar.exists.then(|| photo.sidecar.path.clone());
        RenamePhoto {
            id: photo.id,
            file: photo.primary.clone(),
            companions: photo.paired.iter().cloned().chain(sidecar).collect(),
            values,
        }
    }

    /// Does what the button of the window says, if nothing stands in the way.
    pub(crate) fn apply_rename(&mut self, window: RenameWindow) {
        let Some(names) = window.ready_names() else {
            return;
        };
        let names = new_names(names);
        self.settings.last_pattern = window.text;
        self.rename_photos(names);
    }

    /// Renames these photos, with all files that belong to them. Each comes with
    /// its new name without extension.
    fn rename_photos(&mut self, names: Vec<(PhotoId, String)>) {
        // The work on the files is still to be connected here.
        self.asked_names = names;
        self.say(Said::Text("Renaming is not ready yet.".into()));
    }

    /// Whether the window has the names for its pattern, for tests.
    #[doc(hidden)]
    pub fn has_names(&self) -> bool {
        self.rename.as_ref().is_some_and(RenameWindow::is_current)
    }

    /// What `rename_photos` was asked for last, for tests.
    #[doc(hidden)]
    pub fn asked_names(&self) -> &[(PhotoId, String)] {
        &self.asked_names
    }
}
