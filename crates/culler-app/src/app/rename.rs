//! The window for new names: which photos it is about, what is known about them,
//! and their names to be. Those are made on a thread, as they depend on all
//! files of the folders. The library renames them, see `advance_rename`.

mod maker;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use culler_core::files::{FilePlan, OnClash};
use culler_core::{
    CameraKey, Correction, PatternError, Photo, PhotoId, RenameNotice, RenamePattern, RenamePhoto,
    RenameValues, RenamedPhoto, Sidecar, Variable, plan_names,
};
use eframe::egui;

use super::files::Scope;
use super::{CullerApp, Mode, Said};
use crate::files::{Order, Prepared};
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
    pub stage: Stage,
}

const OTHER_NAMES: &str = "some names have changed meanwhile. Look at them again.";

/// How far the user is.
pub(crate) enum Stage {
    /// Still at the pattern.
    Editing,
    /// The button was clicked, for these names. A rating that is not saved yet
    /// can make a new sidecar, which would stay behind.
    Saving(Vec<(PhotoId, String)>),
    /// The library looks at the files, which can have changed since they were
    /// listed.
    Checking(Checking),
    Refused(Refusal),
}

pub(crate) struct Checking {
    /// What the button was clicked for.
    names: Vec<(PhotoId, String)>,
    /// The answer, if there is one.
    plan: Option<FilePlan>,
}

/// Why the library will not rename all of them. Nothing has changed then.
#[derive(Default)]
pub(crate) struct Refusal {
    /// Why nothing can be done at all.
    pub problem: Option<String>,
    /// What is wrong with a photo, by its main file.
    reasons: HashMap<PathBuf, String>,
    /// What can be done without those.
    rest: Option<FilePlan>,
    /// The names that this is about.
    names: Vec<(PhotoId, String)>,
}

impl Refusal {
    fn of_all(problem: impl Into<String>) -> Self {
        Self {
            problem: Some(problem.into()),
            ..Self::default()
        }
    }

    /// The plan if it is for all photos.
    fn check(prepared: Prepared) -> Result<FilePlan, Box<Self>> {
        if prepared.problem.is_none() && prepared.plan.skipped.is_empty() {
            return match prepared.plan.units.is_empty() {
                true => Err(Self::of_all("no photo needs a new name.").into()),
                false => Ok(prepared.plan),
            };
        }
        let sentence = |reason: &str| {
            let mut letters = reason.chars();
            let first = letters.next().map(|it| it.to_uppercase().to_string());
            format!("{}{}.", first.unwrap_or_default(), letters.as_str())
        };
        let skipped = prepared.plan.skipped.iter();
        let reasons: HashMap<_, _> = skipped
            .map(|it| (it.photo.clone(), sentence(&it.reason)))
            .collect();
        let is_possible = prepared.problem.is_none() && !prepared.plan.units.is_empty();
        Err(Box::new(Self {
            // It says no more than the reasons do.
            problem: prepared.problem.filter(|_| reasons.is_empty()),
            rest: is_possible.then_some(prepared.plan),
            reasons,
            names: Vec::new(),
        }))
    }

    pub fn reason(&self, photo: &RenamePhoto) -> Option<&str> {
        self.reasons.get(&photo.file).map(String::as_str)
    }

    /// How many photos cannot be renamed.
    pub fn count(&self) -> usize {
        self.reasons.len()
    }

    /// How many others there are that can.
    pub fn rest(&self) -> usize {
        let units = self.rest.iter().flat_map(|plan| &plan.units);
        units.map(|unit| unit.photos.len()).sum()
    }
}

/// What is known about the photos to rename.
#[derive(Default, PartialEq)]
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
            stage: Stage::Editing,
        }
    }

    /// How many more photos are hidden in the closed stacks.
    pub fn hidden(&self) -> usize {
        self.hidden.len()
    }

    /// To be called when the user has changed which photos or which times count.
    pub fn choices_changed(&mut self) {
        self.counted = None;
        self.stage = Stage::Editing;
    }

    /// To be called when `text` has changed.
    pub fn text_changed(&mut self) {
        self.pattern = RenamePattern::parse(&self.text);
        self.stage = Stage::Editing;
        self.order_names();
    }

    /// To be called when the button is clicked.
    pub fn confirm(&mut self) {
        if let Some(names) = self.ready_names().map(new_names) {
            self.stage = Stage::Saving(names);
        }
    }

    /// To be called when the button for the photos that nothing is wrong with is
    /// clicked.
    pub fn confirm_rest(&mut self) {
        if let Stage::Refused(refusal) = &mut self.stage
            && let Some(plan) = refusal.rest.take()
        {
            let names = std::mem::take(&mut refusal.names);
            let plan = Some(plan);
            self.stage = Stage::Checking(Checking { names, plan });
        }
    }

    /// Whether the list still has these names.
    fn has_still(&self, names: &[(PhotoId, String)]) -> bool {
        let now = self.ready_names().map(new_names);
        now.is_some_and(|now| now == names)
    }

    pub fn refusal(&self) -> Option<&Refusal> {
        match &self.stage {
            Stage::Refused(refusal) => Some(refusal),
            _ => None,
        }
    }

    /// Whether the button was clicked and there is no answer yet.
    pub fn is_waiting(&self) -> bool {
        matches!(self.stage, Stage::Saving(_) | Stage::Checking(_))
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
        // What was ordered may still wait, without a window.
        if self.is_file_dialog_open() {
            return;
        }
        if photos.is_empty() {
            return self.say(Said::Text("Select photos to rename them.".into()));
        }
        // Before full screen is left: there, the arrows reach every photo.
        let Scope { photos, hidden } = self.with_hidden(photos);
        // The window is not drawn over a photo that is alone on the screen.
        if let Some(before) = self.loupe.full_screen.take() {
            // Not `step_back`: a stack in the grid would show and highlight its
            // best photo, not this one.
            self.mode = before;
            if before == Mode::Grid {
                self.grid.reveal_focus();
            }
        }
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
            let about = self.about(window);
            // Most news is about something else, such as another thumbnail. With
            // new names for each, the button would keep refusing clicks.
            let is_same = window.maker.is_some() && about == window.about;
            if !is_same && let Stage::Refused(_) = window.stage {
                window.stage = Stage::Editing;
            }
            window.about = about;
            if window.maker.is_none() {
                let waker = ctx.clone();
                window.maker = Some(Maker::new(move || waker.request_repaint()));
            }
            if !is_same {
                window.order_names();
            }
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

    /// Goes on after a click on the button, as soon as that is possible. Returns
    /// whether the photos are being renamed, so that the window can close.
    pub(crate) fn advance_rename(&mut self, window: &mut RenameWindow) -> bool {
        // The names go by the list of photos, which has to have the last news.
        let is_known = !self.is_stale && window.is_current();
        match std::mem::replace(&mut window.stage, Stage::Editing) {
            Stage::Saving(names) if is_known && self.library.pending_saves() == 0 => {
                window.stage = self.check_files(window, names);
            }
            Stage::Checking(mut checking) => {
                if checking.plan.is_none()
                    && let Some(prepared) = self.library.take_prepared()
                {
                    match Refusal::check(prepared) {
                        Ok(plan) => checking.plan = Some(plan),
                        Err(mut refusal) => {
                            refusal.names = checking.names;
                            window.stage = Stage::Refused(*refusal);
                            return false;
                        }
                    }
                }
                match checking.plan {
                    Some(plan) if is_known => {
                        if !window.has_still(&checking.names) {
                            window.stage = Stage::Refused(Refusal::of_all(OTHER_NAMES));
                            return false;
                        }
                        self.start_rename(window, plan);
                        return true;
                    }
                    _ => window.stage = Stage::Checking(checking),
                }
            }
            stage => window.stage = stage,
        }
        false
    }

    fn check_files(&mut self, window: &RenameWindow, names: Vec<(PhotoId, String)>) -> Stage {
        if !window.has_still(&names) {
            return Stage::Refused(Refusal::of_all(OTHER_NAMES));
        }
        let ids: Vec<PhotoId> = names.iter().map(|(id, _)| *id).collect();
        let order = Order::Rename(names.clone());
        match self.library.prepare_files(&ids, order, OnClash::Skip) {
            Ok(()) => Stage::Checking(Checking { names, plan: None }),
            Err(problem) => Stage::Refused(Refusal::of_all(problem)),
        }
    }

    fn start_rename(&mut self, window: &RenameWindow, plan: FilePlan) {
        self.settings.last_pattern.clone_from(&window.text);
        let photos = plan.units.iter().flat_map(|unit| &unit.photos);
        let known = &window.about.from_lightroom;
        let from_lightroom = photos.filter(|id| known.contains(id)).count();
        self.library.run_files(plan);
        self.file_work.begun(from_lightroom);
    }

    /// Whether the window for new names is open, for tests.
    #[doc(hidden)]
    pub fn is_renaming(&self) -> bool {
        self.rename.is_some()
    }

    /// Whether the window has the names for its pattern and for the last news about
    /// the photos, for tests.
    #[doc(hidden)]
    pub fn has_names(&self) -> bool {
        !self.is_stale && self.rename.as_ref().is_some_and(RenameWindow::is_current)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use culler_core::files::Work;
    use egui_kittest::Harness;

    use super::*;
    use crate::app::tests::config_in;

    #[test]
    fn a_plan_without_photos_is_no_success() {
        let plan = FilePlan {
            work: Work::Rename,
            units: Vec::new(),
            skipped: Vec::new(),
            left: Vec::new(),
        };
        let prepared = Prepared {
            plan,
            clashes: 0,
            bytes: 0,
            free: None,
            problem: None,
            protected: 0,
        };
        let refusal = Refusal::check(prepared).unwrap_err();
        let problem = refusal.problem.as_deref();
        assert_eq!(problem, Some("no photo needs a new name."));
        assert_eq!((refusal.count(), refusal.rest()), (0, 0));
    }

    #[test]
    fn only_the_names_in_the_list_are_given() {
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("in");
        std::fs::create_dir(&inside).unwrap();
        for name in ["a.jpg", "b.jpg"] {
            std::fs::write(inside.join(name), name).unwrap();
        }
        let config = config_in(folder.path());
        let mut harness = Harness::builder()
            .with_size([1200.0, 800.0])
            .build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config));
        harness.state_mut().open(inside.clone());
        let start = Instant::now();
        let until = |harness: &mut Harness<'_, CullerApp>,
                     what: &mut dyn FnMut(&mut CullerApp) -> bool| {
            while !what(harness.state_mut()) {
                assert!(start.elapsed() < Duration::from_secs(60));
                harness.step();
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        until(&mut harness, &mut |app| app.library.photos().len() == 2);
        let app = harness.state_mut();
        let ids: Vec<_> = app.library.photos().iter().map(|it| it.id).collect();
        app.settings.last_pattern = "x-{name}".into();
        app.open_rename(ids.clone());
        until(&mut harness, &mut |app| {
            let window = app.rename.as_ref().unwrap();
            window.names().is_some() && window.is_current() && !app.is_stale
        });
        let mut window = harness.state_mut().rename.take().unwrap();
        // Without the decoder nothing is read.
        window.about.unread = Arc::default();
        window.order_names();
        until(&mut harness, &mut |_| {
            window.maker.as_mut().unwrap().poll();
            window.is_current()
        });
        let names = window.ready_names().map(new_names).unwrap();
        let mut plan_for = |names: &[(PhotoId, String)]| {
            let order = Order::Rename(names.to_vec());
            let library = &mut harness.state_mut().library;
            library.prepare_files(&ids, order, OnClash::Skip).unwrap();
            let mut plan = None;
            until(&mut harness, &mut |app| {
                plan = app.library.take_prepared().map(|it| it.plan);
                plan.is_some()
            });
            plan
        };

        // The list has other names since the click.
        let mut earlier = names.clone();
        earlier[1].1 = "y-b".into();
        let plan = plan_for(&earlier);
        let again = plan_for(&names);
        let app = harness.state_mut();
        app.is_stale = false;
        window.stage = Stage::Checking(Checking {
            names: earlier.clone(),
            plan: plan.clone(),
        });
        assert!(!app.advance_rename(&mut window));
        let problem = window.refusal().unwrap().problem.as_deref();
        assert_eq!(problem, Some(OTHER_NAMES));

        // The same for those that are left after a refusal.
        window.stage = Stage::Refused(Refusal {
            rest: plan,
            names: earlier,
            ..Refusal::default()
        });
        window.confirm_rest();
        assert!(!app.advance_rename(&mut window));
        assert!(window.refusal().unwrap().problem.is_some());
        assert!(!app.library.is_working_on_files());

        // It waits for news that is not in the list yet.
        window.stage = Stage::Refused(Refusal {
            rest: again,
            names,
            ..Refusal::default()
        });
        window.confirm_rest();
        app.is_stale = true;
        assert!(!app.advance_rename(&mut window));
        assert!(window.is_waiting() && !app.library.is_working_on_files());
        app.is_stale = false;
        assert!(app.advance_rename(&mut window));
        until(&mut harness, &mut |app| !app.library.is_working_on_files());
        assert!(inside.join("x-a.jpg").exists() && inside.join("x-b.jpg").exists());
    }
}
