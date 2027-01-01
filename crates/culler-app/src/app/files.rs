//! The window for moving and copying photos and for putting them in the Trash:
//! which photos it is about, where they go, and what the user has to know or to
//! decide first. The library works on the files, see `advance_file_dialog`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use culler_core::files::{FilePlan, OnClash, Work};
use culler_core::{Correction, Photo, PhotoId, Sidecar};
use culler_xmp::Rating;

use super::new_folder::moved;
use super::{CullerApp, Mode, Said};
use crate::files::{How, Order, Prepared};
use crate::library::FolderChange;
use crate::tree::{Chosen, Wake, name};
use crate::ui::status::{count, plural};

/// Lets the user choose a folder, beginning in the first one. The text says what
/// it is for.
pub type ChooseTarget = Arc<dyn Fn(PathBuf, &str, Chosen) + Send + Sync>;

/// If a transfer that asks nothing has not started by then, there is a window
/// that says what it waits for.
const PATIENCE: Duration = Duration::from_millis(400);

/// The number of a question for a folder, and what was chosen.
type Answer = (usize, Option<PathBuf>);

pub(crate) struct FileWindow {
    pub dialog: Option<FileDialog>,
    choose: ChooseTarget,
    answers: (Sender<Answer>, Receiver<Answer>),
    wake: Wake,
    /// Of the last question for a folder. Answers to others come too late.
    number: usize,
    /// The folder that photos went to last.
    last: Option<PathBuf>,
}

impl FileWindow {
    pub fn new(choose: ChooseTarget, wake: Wake) -> Self {
        Self {
            dialog: None,
            choose,
            answers: unbounded(),
            wake,
            number: 0,
            last: None,
        }
    }

    pub fn close(&mut self) {
        self.dialog = None;
        self.number += 1;
    }

    /// Asks this next. A folder that is still chosen for an earlier question is no
    /// answer to it.
    fn ask(&mut self, dialog: FileDialog) {
        self.dialog = Some(dialog);
        self.number += 1;
    }

    /// Goes on with where a folder is now, before a plan is made for it.
    pub fn follow_folder(&mut self, change: &FolderChange) {
        match change {
            FolderChange::Made(_) => {}
            FolderChange::Named { from, to } => {
                let now = |path: &Option<PathBuf>| moved(path.as_ref()?, from, to);
                if let Some(now) = now(&self.last) {
                    self.last = Some(now);
                }
                if let Some(dialog) = &mut self.dialog
                    && let Some(now) = now(&dialog.to)
                {
                    dialog.to = Some(now);
                    dialog.stage = Stage::Saving;
                }
            }
            FolderChange::Removed(folder) => {
                if self.last.as_ref().is_some_and(|it| it.starts_with(folder)) {
                    self.last = folder.parent().map(Path::to_owned);
                }
            }
        }
    }

    /// Whether there is a window that takes the keys.
    pub fn is_asking(&self) -> bool {
        self.dialog.as_ref().is_some_and(FileDialog::is_shown)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    Transfer(How),
    Trash,
    /// Those that were rejected.
    TrashRejects,
}

impl What {
    pub fn is_trash(self) -> bool {
        !matches!(self, Self::Transfer(_))
    }
}

/// Some photos of the moment of the command, and others that the user cannot see
/// but may mean as well.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope {
    pub photos: Vec<PhotoId>,
    pub hidden: Vec<PhotoId>,
}

pub(crate) struct FileDialog {
    pub what: What,
    pub to: Option<PathBuf>,
    chosen: Scope,
    /// All that the grid showed, if these are others.
    all: Option<Scope>,
    pub takes_all: bool,
    /// Whether a filter or a search was on.
    pub is_filtered: bool,
    pub includes_hidden: bool,
    /// While rejects were looked for, so many photos were not read yet.
    pub unknown: usize,
    /// It starts by itself unless there is something to ask.
    is_ordered: bool,
    opened: Instant,
    /// How often the photos had been counted when `about` was made.
    counted: Option<usize>,
    pub about: About,
    on_clash: OnClash,
    pub stage: Stage,
    /// It was drawn, so the keys pressed since then can be meant for it.
    pub is_seen: bool,
    /// When it could first be confirmed as it is, by the clock of the window.
    pub ready_at: Option<f64>,
}

pub(crate) enum Stage {
    /// A rating that is not saved yet can make a new sidecar, which would stay
    /// behind.
    Saving,
    /// The library looks at the files.
    Checking,
    Ready(Box<Prepared>),
    /// Why nothing can be done, as a sentence.
    Refused(String),
}

/// What is known about the photos that would go.
#[derive(Debug, Default)]
pub(crate) struct About {
    /// The names of their folders.
    pub folders: Vec<String>,
    /// The name of the main file, if it is only one photo.
    pub name: Option<String>,
    /// Those that are still to be read.
    pub unread: usize,
    pub from_lightroom: usize,
    /// How many no longer have a corrected time then.
    pub uncorrected: usize,
    /// How many get the correction of the folder they go to instead of theirs.
    pub recorrected: usize,
}

impl FileDialog {
    fn new(what: What, chosen: Scope) -> Self {
        Self {
            what,
            to: None,
            chosen,
            all: None,
            takes_all: false,
            is_filtered: false,
            includes_hidden: false,
            unknown: 0,
            is_ordered: false,
            opened: Instant::now(),
            counted: None,
            about: About::default(),
            on_clash: OnClash::Skip,
            stage: Stage::Saving,
            is_seen: false,
            ready_at: None,
        }
    }

    pub fn scope(&self) -> &Scope {
        match &self.all {
            Some(all) if self.takes_all => all,
            _ => &self.chosen,
        }
    }

    /// The photos of the command, without the hidden ones, and all that the grid
    /// showed, if there is a choice.
    pub fn choice(&self) -> Option<(usize, usize)> {
        let all = self.all.as_ref()?;
        Some((self.chosen.photos.len(), all.photos.len()))
    }

    fn ids(&self) -> Vec<PhotoId> {
        let scope = self.scope();
        let hidden = scope.hidden.iter().filter(|_| self.includes_hidden);
        scope.photos.iter().chain(hidden).copied().collect()
    }

    /// How many photos it is about.
    pub fn count(&self) -> usize {
        let hidden = if self.includes_hidden {
            self.scope().hidden.len()
        } else {
            0
        };
        self.scope().photos.len() + hidden
    }

    /// Whether it is about nothing but what the user cannot see.
    pub fn is_all_hidden(&self) -> bool {
        self.scope().photos.is_empty()
    }

    /// To be called when the user has changed which photos go, or where to.
    pub fn choices_changed(&mut self) {
        self.is_ordered = false;
        self.counted = None;
        self.on_clash = OnClash::Skip;
        self.stage = Stage::Saving;
    }

    /// The plan, once there is one that can be carried out.
    pub fn prepared(&self) -> Option<&Prepared> {
        match &self.stage {
            Stage::Ready(prepared) => Some(prepared),
            _ => None,
        }
    }

    /// Whether names are taken and the user has not said what to do.
    pub fn has_clashes(&self) -> bool {
        self.on_clash == OnClash::Skip && self.prepared().is_some_and(|it| it.clashes > 0)
    }

    /// Whether the photos are copied and stay where they are too. If that depends
    /// on the drive, it is not known before the library has looked.
    pub fn is_copy(&self) -> bool {
        match (self.what, self.prepared()) {
            (What::Transfer(How::Copy), _) => true,
            (What::Transfer(_), Some(prepared)) => prepared.plan.work == Work::Copy,
            _ => false,
        }
    }

    fn must_ask(&self) -> bool {
        let about = &self.about;
        match &self.stage {
            Stage::Refused(_) => true,
            Stage::Saving | Stage::Checking => false,
            Stage::Ready(prepared) => {
                !prepared.plan.skipped.is_empty()
                    || self.has_clashes()
                    || !self.scope().hidden.is_empty()
                    || about.from_lightroom + about.uncorrected + about.recorrected > 0
            }
        }
    }

    fn is_shown(&self) -> bool {
        !self.is_ordered || self.opened.elapsed() > PATIENCE
    }
}

fn is_reject(photo: &Photo) -> bool {
    photo.xmp.rating == Some(Rating::Rejected)
}

/// The photos of a plan.
fn planned(plan: &FilePlan) -> impl Iterator<Item = PhotoId> {
    plan.units.iter().flat_map(|unit| &unit.photos).copied()
}

/// How many photos and how many files would go.
pub(crate) fn sizes(plan: &FilePlan) -> (usize, usize) {
    let files = plan.units.iter().map(|unit| unit.steps.len()).sum();
    (planned(plan).count(), files)
}

impl CullerApp {
    /// Moves or copies photos to a folder. Asks first if there is something to
    /// decide or to know.
    pub fn transfer(&mut self, ids: Vec<PhotoId>, to: PathBuf, how: How) {
        // Another question is open.
        if self.is_file_dialog_open() || self.rename.is_some() || ids.is_empty() {
            return;
        }
        let mut dialog = FileDialog::new(What::Transfer(how), self.with_hidden(ids));
        dialog.to = Some(to);
        dialog.is_ordered = true;
        self.files.ask(dialog);
        self.leave_folder_name();
        // For the case that nothing else draws.
        (self.files.wake)();
    }

    /// Whether photos are about to be moved, copied or trashed, and the user has
    /// maybe to confirm it.
    pub fn is_file_dialog_open(&self) -> bool {
        self.files.dialog.is_some()
    }

    /// Asks for a folder to move or copy `photos` to.
    pub(crate) fn open_transfer(&mut self, photos: Vec<PhotoId>, how: How) {
        // What was ordered may still wait, without a window.
        if self.is_file_dialog_open() {
            return;
        }
        let mut dialog = FileDialog::new(What::Transfer(how), self.with_hidden(photos));
        if self.mode == Mode::Grid {
            let shown = self.selection.visible();
            let chosen: HashSet<_> = dialog.chosen.photos.iter().collect();
            let is_same = shown.iter().collect::<HashSet<_>>() == chosen;
            dialog.all = (!is_same).then(|| self.with_hidden(shown.to_vec()));
            dialog.is_filtered = self.filter.is_on() || self.search.is_on();
        }
        self.choose_target(&dialog);
        self.files.dialog = Some(dialog);
    }

    pub(crate) fn open_trash(&mut self, photos: Vec<PhotoId>) {
        if self.is_file_dialog_open() {
            return;
        }
        if photos.is_empty() {
            let text = crate::words::own("Select photos to move them to the Trash.");
            return self.say(Said::Text(text.into()));
        }
        let dialog = FileDialog::new(What::Trash, self.with_hidden(photos));
        self.files.ask(dialog);
    }

    /// The rejected photos of the open folder, whether they are shown or not:
    /// who rejects the rest of a stack and closes it means these too.
    pub(crate) fn rejects(&self) -> impl Iterator<Item = PhotoId> {
        let photos = self.library.photos().iter();
        photos
            .filter(|photo| is_reject(photo))
            .map(|photo| photo.id)
    }

    pub(crate) fn open_trash_rejects(&mut self) {
        let shown: HashSet<PhotoId> = self.selection.visible().iter().copied().collect();
        let (photos, hidden): (Vec<_>, Vec<_>) = self.rejects().partition(|id| shown.contains(id));
        let has_none = photos.is_empty() && hidden.is_empty();
        if has_none || self.is_file_dialog_open() {
            return;
        }
        let mut dialog = FileDialog::new(What::TrashRejects, Scope { photos, hidden });
        dialog.includes_hidden = true;
        let (read, all) = self.library.progress();
        dialog.unknown = all.saturating_sub(read);
        self.files.ask(dialog);
    }

    pub(super) fn with_hidden(&self, photos: Vec<PhotoId>) -> Scope {
        // In the loupe, the arrows go through those too.
        let hidden = match self.mode {
            Mode::Loupe => Vec::new(),
            Mode::Grid | Mode::Compare => self.stacks.hidden_behind(&photos),
        };
        let known: HashSet<PhotoId> = photos.iter().copied().collect();
        Scope {
            hidden: hidden
                .into_iter()
                .filter(|id| !known.contains(id))
                .collect(),
            photos,
        }
    }

    /// Shows the panel of the system for the folder.
    pub(crate) fn choose_target(&mut self, dialog: &FileDialog) {
        self.files.number += 1;
        let number = self.files.number;
        let verb = if dialog.is_copy() { "copy" } else { "move" };
        let photos = match dialog.choice() {
            // The user can still choose all of them.
            Some(_) if dialog.takes_all => "the photos".to_owned(),
            _ => plural(dialog.count(), "photo"),
        };
        let message = format!("Choose the folder to {verb} {photos} to.");
        let last = dialog.to.clone().or_else(|| self.files.last.clone());
        let start = last.or_else(|| self.settings.last_folder.clone());
        let (sender, wake) = (self.files.answers.0.clone(), Arc::clone(&self.files.wake));
        let chosen = move |folder| {
            let _ = sender.send((number, folder));
            wake();
        };
        (self.files.choose)(start.unwrap_or_default(), &message, Box::new(chosen));
    }

    /// Takes in what has changed since the window was last drawn, and goes on as
    /// far as that is possible. Returns whether there is still something to ask.
    pub(crate) fn renew_file_dialog(&mut self, dialog: &mut FileDialog) -> bool {
        while let Ok((number, folder)) = self.files.answers.1.try_recv() {
            if number != self.files.number {
                continue;
            }
            match folder {
                Some(folder) => {
                    dialog.to = Some(folder);
                    dialog.choices_changed();
                }
                None if dialog.to.is_none() => return false,
                None => {}
            }
        }
        // The keys are for the question now, not for a name.
        if dialog.is_shown() {
            self.leave_folder_name();
        }
        // The photos are counted only now and then, and a new plan would take what
        // has changed since for what was asked about.
        let is_new_plan =
            dialog.what == What::TrashRejects && matches!(dialog.stage, Stage::Saving);
        if dialog.counted != Some(self.summary.number) || is_new_plan {
            dialog.counted = Some(self.summary.number);
            let before = dialog.count();
            let is_here = dialog.ids().iter().any(|&id| self.photo(id).is_some());
            self.leave_out_missing(dialog);
            let has_none = dialog.chosen.photos.len() + dialog.chosen.hidden.len() == 0;
            if has_none || dialog.count() == 0 {
                let done = match dialog.what {
                    What::Transfer(How::Copy) => "copied",
                    _ => "moved",
                };
                let reason = match dialog.what {
                    What::TrashRejects if is_here => "none of these photos is rejected any more",
                    _ => "the photos are not in the folder any more",
                };
                self.say(Said::Text(format!("Nothing was {done}: {reason}.")));
                return false;
            }
            if dialog.count() != before {
                dialog.stage = Stage::Saving;
            }
            dialog.about = self.about_files(dialog);
        }
        self.advance_file_dialog(dialog);
        // From then on, only its button starts it, even if the reason to ask goes.
        dialog.is_ordered &= !dialog.must_ask();
        let can_start = dialog.prepared().is_some() && self.can_start(dialog);
        let is_decided = dialog.is_ordered || dialog.is_confirmed();
        if can_start && is_decided {
            // Until now, keys were still for the photos.
            if self.library.pending_saves() > 0 {
                dialog.stage = Stage::Saving;
                return true;
            }
            return !self.start_files(dialog);
        }
        true
    }

    /// Whether the photo is still there, and still rejected if it is about those.
    fn is_meant(&self, what: What, id: PhotoId) -> bool {
        let photo = self.photo(id);
        photo.is_some_and(|photo| what != What::TrashRejects || is_reject(photo))
    }

    fn leave_out_missing(&self, dialog: &mut FileDialog) {
        let what = dialog.what;
        let scopes = std::iter::once(&mut dialog.chosen).chain(&mut dialog.all);
        for scope in scopes {
            scope.photos.retain(|&id| self.is_meant(what, id));
            scope.hidden.retain(|&id| self.is_meant(what, id));
        }
    }

    fn advance_file_dialog(&mut self, dialog: &mut FileDialog) {
        let order = match (dialog.what, &dialog.to) {
            (What::Transfer(_), None) => return,
            (What::Transfer(how), Some(to)) => Order::Transfer {
                to: to.clone(),
                how,
            },
            (What::TrashRejects, _) => Order::TrashRejects,
            (What::Trash, _) => Order::Trash,
        };
        // The list of photos has the last news, and the plan goes by it.
        if let Stage::Saving = dialog.stage
            && self.library.pending_saves() == 0
            && !self.is_stale
            && !self.is_folder_changing()
        {
            let ids = dialog.ids();
            dialog.stage = match self.library.prepare_files(&ids, order, dialog.on_clash) {
                Ok(()) => Stage::Checking,
                Err(problem) => Stage::Refused(problem),
            };
        }
        if let Stage::Checking = dialog.stage
            && let Some(prepared) = self.library.take_prepared()
        {
            dialog.stage = match prepared.problem {
                Some(problem) => Stage::Refused(problem),
                None => Stage::Ready(prepared.into()),
            };
            dialog.about = self.about_files(dialog);
        }
    }

    fn about_files(&self, dialog: &FileDialog) -> About {
        // Those whose name is taken may still go, with a number.
        let plan = dialog.prepared().filter(|_| !dialog.has_clashes());
        let going: Option<HashSet<_>> = plan.map(|prepared| planned(&prepared.plan).collect());
        let ids = dialog.ids();
        let mut about = About::default();
        let mut known = HashSet::new();
        for photo in ids.iter().filter_map(|&id| self.photo(id)) {
            let folder = photo.primary.parent().unwrap_or(Path::new(""));
            if known.insert(folder) {
                about.folders.push(name(folder));
            }
            if ids.len() == 1 {
                about.name = Some(name(&photo.primary));
            }
            if going
                .as_ref()
                .is_some_and(|going| !going.contains(&photo.id))
            {
                continue;
            }
            let is_read = self.library.is_read(photo.id);
            if !is_read || self.library.sidecar(photo.id) == Sidecar::Awaited {
                about.unread += 1;
            }
            if photo.xmp.is_from_lightroom && !dialog.is_copy() {
                about.from_lightroom += 1;
            }
            let reading = self.library.reading(photo.id);
            if let (Some(to), Some(reading)) = (&dialog.to, reading)
                && reading.own.is_some()
            {
                let new = self.library.clocks().correction(to, &reading.camera);
                match new == reading.correction {
                    true => {}
                    false if new == Correction::NONE => about.uncorrected += 1,
                    false => about.recorrected += 1,
                }
            }
        }
        about
    }

    /// Whether all is known that the user has to know first.
    pub(crate) fn can_start(&self, dialog: &FileDialog) -> bool {
        // Without the decoder, some would never be read.
        let is_known = dialog.about.unread == 0 || self.library.decoder_fault().is_some();
        let is_any = |it: &Prepared| !it.plan.units.is_empty();
        is_known && dialog.prepared().is_some_and(is_any) && !self.is_folder_changing()
    }

    /// Carries out the plan. Returns whether that was possible.
    pub(crate) fn start_files(&mut self, dialog: &mut FileDialog) -> bool {
        // The question was about others then, and is asked again.
        if dialog.what == What::TrashRejects
            && !(dialog.ids().iter()).all(|&id| self.is_meant(dialog.what, id))
        {
            dialog.stage = Stage::Saving;
            return false;
        }
        let Stage::Ready(prepared) = std::mem::replace(&mut dialog.stage, Stage::Checking) else {
            return false;
        };
        if let Some(to) = &dialog.to {
            self.files.last = Some(to.clone());
        }
        self.library.run_files(prepared.plan);
        true
    }
}

impl FileDialog {
    /// Gives photos a number if their name is taken, as soon as that is planned.
    pub fn add_numbers(&mut self) {
        self.on_clash = OnClash::Suffix;
        self.stage = Stage::Saving;
    }

    fn is_confirmed(&self) -> bool {
        self.on_clash == OnClash::Suffix
    }

    /// What it does, for the title: `Move 3 photos`.
    pub fn title(&self) -> String {
        let photos = plural(self.count(), "photo");
        match self.what {
            What::Transfer(_) if self.is_copy() => format!("Copy {photos}"),
            What::Transfer(_) => format!("Move {photos}"),
            What::Trash => format!("Move {photos} to the {}?", crate::words::trash()),
            What::TrashRejects => {
                let rejects = plural(self.count(), "reject");
                format!("Move {rejects} to the {}?", crate::words::trash())
            }
        }
    }

    /// Such as `“a” and 2 other folders`.
    pub fn sources(&self) -> String {
        match &self.about.folders[..] {
            [] => String::new(),
            [one] => format!("“{one}”"),
            [one, other] => format!("“{one}” and “{other}”"),
            [one, others @ ..] => format!("“{one}” and {} other folders", count(others.len())),
        }
    }
}

#[cfg(test)]
mod tests {
    use culler_xmp::Change;
    use egui_kittest::Harness;

    use super::*;
    use crate::app::tests::config_in;

    #[test]
    fn a_change_that_is_not_counted_yet_stops_the_start() {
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
        let ids: Vec<_> = harness
            .state_mut()
            .library
            .photos()
            .iter()
            .map(|it| it.id)
            .collect();
        let rate = |app: &mut CullerApp, ids: &[PhotoId], rating| {
            let change = Change {
                rating: Some(rating),
                label: None,
            };
            app.library.mark(ids, change);
        };
        rate(harness.state_mut(), &ids, Rating::Rejected);
        until(&mut harness, &mut |app| {
            app.library.pending_saves() == 0 && !app.is_stale
        });
        let app = harness.state_mut();
        app.open_trash_rejects();
        let mut dialog = app.files.dialog.take().unwrap();
        until(&mut harness, &mut |app| {
            assert!(app.renew_file_dialog(&mut dialog));
            dialog.prepared().is_some()
        });
        let app = harness.state_mut();
        rate(app, &ids[..1], Rating::Stars(3));
        assert!(!app.start_files(&mut dialog));
        assert!(!app.library.is_working_on_files());
        assert!(app.renew_file_dialog(&mut dialog));
        assert_eq!(dialog.count(), 1);
        assert!(dialog.prepared().is_none());
    }

    #[test]
    fn no_other_window_opens_over_a_move_that_still_waits() {
        const COUNT: usize = 30;
        let folder = tempfile::tempdir().unwrap();
        for name in ["in", "out"] {
            std::fs::create_dir(folder.path().join(name)).unwrap();
        }
        for number in 0..COUNT {
            let file = folder.path().join(format!("in/{number}.jpg"));
            std::fs::write(file, "photo").unwrap();
        }
        let mut config = config_in(folder.path());
        config.other_apps.open = Arc::new(|_, _, _, _| panic!("nobody asked to open photos"));
        let mut harness = Harness::builder()
            .with_size([1200.0, 800.0])
            .build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config));
        harness.state_mut().open(folder.path().join("in"));
        let start = Instant::now();
        while harness.state_mut().library.photos().len() < COUNT {
            assert!(start.elapsed() < Duration::from_secs(60));
            harness.step();
            std::thread::sleep(Duration::from_millis(1));
        }
        let photos = harness.state_mut().library.photos().iter();
        let ids: Vec<PhotoId> = photos.map(|photo| photo.id).collect();
        let to = folder.path().join("out");
        let app = harness.state_mut();
        app.transfer(ids[..1].to_vec(), to, How::Move);
        app.open_rename(ids.clone());
        assert!(!app.is_renaming());
        app.open_clocks();
        app.ask_same_moment(&ids[..2]);
        assert!(!app.is_correcting_clocks());
        app.open_in.menu.photos = ids;
        app.open_in_app("/Applications/Other.app".into());
        assert!(app.open_in.question.is_none());
        // The keys come before the window for the move can be drawn.
        app.files.dialog.as_mut().unwrap().opened += Duration::from_secs(60);
        harness.event(eframe::egui::Event::Text("?".into()));
        harness.step();
        let app = harness.state_mut();
        assert!(!app.shortcuts.is_open && app.is_file_dialog_open());
    }
}
