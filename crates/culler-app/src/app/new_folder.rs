//! Making a folder, and giving it its name right after.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, bounded};
use culler_core::files::Work;
use eframe::egui::{self, Event, FocusDirection, Id, Key, Memory, Popup, Rect};

use super::shortcuts::is_typing;
use super::{Cell, CullerApp, Mode};
use crate::command::{self, Command};
use crate::files::{Order, Prepared, why_not_writable};
use crate::library::FolderChange;
use crate::tree::{self, Tab};

/// In bytes, what the drives take.
const LONGEST: usize = 255;
/// How long the field can be out of sight before the name typed so far is taken,
/// and how long it may take to come up, in seconds.
const OUT_OF_SIGHT: f64 = 0.5;
const LATEST: f64 = 5.0;
/// How long nothing is typed once the user has seen that the field is gone.
const QUIET: f64 = 1.0;
/// After so many seconds, the user is told what a name is waiting for.
const PATIENCE: f64 = 1.0;
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Where the name is typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// In the left panel, in the tree that begins at `root`.
    Row {
        root: PathBuf,
    },
    Tile,
    /// The folder is in none of the tabs.
    Nowhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The worker looks for a free name.
    Preparing,
    Making,
    /// The user types.
    Naming,
    /// The worker looks whether the name is free.
    Checking,
    Renaming,
    /// Only the lists are still to follow.
    Done,
}

pub(crate) struct Naming {
    place: Place,
    step: Step,
    /// Not known until it is made.
    folder: PathBuf,
    /// As typed so far.
    pub name: String,
    /// Why the folder cannot have that name.
    pub problem: Option<String>,
    pub wants_focus: bool,
    /// The user has not touched the name yet.
    pub is_new: bool,
    /// Where the field is, and when it was last drawn.
    field: Option<(Rect, f64)>,
    /// The first frame without it. There can be a long pause before that.
    hidden_since: Option<f64>,
    /// Since when it could be.
    since: Option<f64>,
    /// The user has gone on to something else: the keys are for that.
    is_leaving: bool,
    /// The same, but the field still has to take what was typed before.
    is_leaving_due: bool,
    /// Since when the name waits for something else, and what the user was told.
    waits: Option<(f64, Option<String>)>,
}

#[derive(Default)]
pub(crate) struct NewFolders {
    pub naming: Option<Naming>,
    /// Asked for before the last one was finished.
    next: Option<(PathBuf, Place)>,
    /// Folders that were made, named or removed, for all lists to follow.
    changes: Vec<FolderChange>,
    /// Until another click could not be the second half of a double click, no
    /// row or tile may move.
    waits_for_click: bool,
    /// Why the last name was refused, as long as the click that left the field may
    /// still open another folder, which clears the notice.
    refusal: Option<String>,
    check: Option<WriteCheck>,
    /// The field has gone by itself, and the user may still be typing: when the last
    /// key came.
    typed_on: Option<f64>,
}

/// Whether the folder that a menu is open for can take a new one.
struct WriteCheck {
    folder: PathBuf,
    /// The last frame that asked for it.
    frame: u64,
    answer: Receiver<Option<&'static str>>,
    why_not: Option<&'static str>,
}

pub(crate) fn field_id() -> Id {
    Id::unique("name of the new folder")
}

impl NewFolders {
    /// Whether the name of `folder` is typed at `place`.
    pub fn is_field_at(&self, place: &Place, folder: &Path) -> bool {
        self.naming.as_ref().is_some_and(|naming| {
            let has_field = matches!(naming.step, Step::Naming | Step::Checking | Step::Renaming);
            let is_it = naming.folder == folder && naming.place == *place;
            has_field && is_it && !naming.is_leaving
        })
    }

    /// The name that `folder` is about to have. Until all lists follow, it is
    /// shown where the old one was.
    pub fn name_of(&self, folder: &Path) -> Option<&str> {
        let naming = self.naming.as_ref()?;
        let is_settled = matches!(naming.step, Step::Checking | Step::Renaming | Step::Done);
        (naming.is_leaving && is_settled && naming.folder == folder).then(|| naming.name.trim())
    }

    /// Why no folder can be made in `folder`, once that is known. To be called
    /// in each frame in which a menu offers it.
    pub fn why_not(&mut self, ctx: &egui::Context, folder: &Path) -> Option<&'static str> {
        let frame = ctx.cumulative_frame_nr();
        let is_same = |check: &WriteCheck| check.folder == folder && check.frame + 1 >= frame;
        if !self.check.as_ref().is_some_and(is_same) {
            let (sender, answer) = bounded(1);
            let (asked, ctx) = (folder.to_owned(), ctx.clone());
            // The drive may be asleep.
            thread::spawn(move || {
                let _ = sender.send(why_not_writable(&asked));
                ctx.request_repaint();
            });
            self.check = Some(WriteCheck {
                folder: folder.to_owned(),
                frame,
                answer,
                why_not: None,
            });
        }
        let check = self.check.as_mut()?;
        check.frame = frame;
        if let Ok(answer) = check.answer.try_recv() {
            check.why_not = answer;
        }
        check.why_not
    }
}

impl Naming {
    /// To be called by the field when it is drawn.
    pub fn is_drawn(&mut self, rect: Rect, now: f64) {
        self.field = Some((rect, now));
        self.hidden_since = None;
    }

    pub fn can_type(&self) -> bool {
        self.step == Step::Naming
    }
}

pub(super) fn is_for_folder(work: Work) -> bool {
    matches!(work, Work::NewFolder | Work::RemoveFolder)
}

/// What is wrong with a name, as far as the name alone tells.
fn problem_of(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("Type a name.")
    } else if name.contains(['/', ':', '\0']) {
        Some("“/” and “:” cannot be in a name.")
    } else if let Some(problem) = crate::platform::file::name_problem(name) {
        Some(problem)
    } else if name.starts_with('.') {
        Some("A folder whose name begins with a dot is hidden.")
    } else if name.len() > LONGEST {
        Some("This name is too long.")
    } else {
        None
    }
}

/// Where `path` is once `from` is called `to`, if that changes it.
pub(super) fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let below = path.strip_prefix(from).ok()?;
    // An empty rest would add a slash.
    Some(match below.as_os_str().is_empty() {
        true => to.to_owned(),
        false => to.join(below),
    })
}

impl CullerApp {
    /// Whether a new folder is not finished yet.
    pub fn is_naming_folder(&self) -> bool {
        self.new_folder.naming.is_some()
    }

    /// Makes one in `parent`, a row of the left panel below `root`.
    pub(crate) fn new_folder_in_row(&mut self, root: PathBuf, parent: PathBuf) {
        self.new_folder_in(parent, Place::Row { root });
    }

    /// Makes one in the open folder, and shows it in `tab` if that has it.
    pub(crate) fn new_folder_in_tab(&mut self, tab: Tab) {
        let Some(open) = self.settings.last_folder.clone() else {
            return;
        };
        let root_in = |app: &Self, tab| {
            let favorites = &app.settings.favorites;
            app.tree.root_of(tab, favorites, &open)
        };
        if root_in(self, tab).is_some() {
            self.settings.tab = tab;
        }
        self.follow(&open);
        let root = root_in(self, self.settings.tab);
        let place = root.map_or(Place::Nowhere, |root| Place::Row { root });
        self.new_folder_in(open, place);
    }

    /// The same from the grid, where it is shown as a tile.
    pub(crate) fn new_folder_in_grid(&mut self) {
        if self.settings.include_subfolders {
            // There are no tiles.
            self.settings.shows_folders = true;
            return self.new_folder_in_tab(self.settings.tab);
        }
        if let Some(open) = self.settings.last_folder.clone() {
            self.new_folder_in(open, Place::Tile);
        }
    }

    fn new_folder_in(&mut self, parent: PathBuf, place: Place) {
        if self.is_naming_folder() {
            self.new_folder.next = Some((parent, place));
            return;
        }
        self.library.dismiss_notice();
        if let Err(problem) = self.library.prepare_folder(Order::NewFolder { parent }) {
            return self.library.notify(problem);
        }
        self.new_folder.naming = Some(Naming {
            place,
            step: Step::Preparing,
            folder: PathBuf::new(),
            name: String::new(),
            problem: None,
            wants_focus: true,
            is_new: true,
            field: None,
            hidden_since: None,
            since: None,
            is_leaving: false,
            is_leaving_due: false,
            waits: None,
        });
    }

    /// To be called after each `poll` of the library.
    pub(super) fn update_new_folder(&mut self, ctx: &egui::Context) {
        if self.new_folder.refusal.is_some() && is_at_rest(ctx) {
            self.new_folder.refusal = None;
        }
        let changes = self.library.take_folder_changes();
        let made = changes.iter().find_map(|change| match change {
            FolderChange::Made(folder) => Some(folder.clone()),
            _ => None,
        });
        if let Some(naming) = &mut self.new_folder.naming
            && changes.contains(&FolderChange::Removed(naming.folder.clone()))
        {
            // Undo was faster than the look at the name, which may be free: there is
            // nothing left to have it.
            naming.step = Step::Done;
        }
        self.new_folder.changes.extend(changes);
        let step = self.new_folder.naming.as_ref().map(|naming| naming.step);
        match step {
            Some(Step::Preparing) => self.take_prepared_folder(),
            Some(Step::Checking) => self.wait_with_name(ctx),
            // If it failed, that is among the errors.
            Some(Step::Making) if !self.library.is_working_on_files() => match made {
                Some(folder) => self.name_new_folder(folder, ctx.input(|input| input.time)),
                None => self.new_folder.naming = None,
            },
            Some(Step::Renaming) if !self.library.is_working_on_files() => {
                if let Some(naming) = &mut self.new_folder.naming {
                    naming.step = Step::Done;
                }
            }
            _ => {}
        }
        self.follow_folder_changes(ctx);
        let is_done = |naming: &Naming| naming.step == Step::Done;
        if self.new_folder.changes.is_empty()
            && self.new_folder.naming.as_ref().is_some_and(is_done)
        {
            self.new_folder.naming = None;
        }
        if !self.is_naming_folder()
            && let Some((parent, place)) = self.new_folder.next.take()
        {
            self.new_folder_in(parent, place);
        }
    }

    /// Gives the folder its name, as soon as nothing is in the way.
    fn wait_with_name(&mut self, ctx: &egui::Context) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        let progress = self.library.file_progress();
        // Else a rating that is just being saved in it would miss its photo.
        // There is hardly ever a photo in it yet, so this takes no time.
        let reason = if self.library.is_saving_in(&naming.folder) {
            // Those of an unfinished move wait for its repair.
            match self.library.leftover() {
                Some(_) => "the unfinished move is repaired",
                None => "the ratings in it are saved",
            }
        } else if progress.is_some_and(|progress| !is_for_folder(progress.work)) {
            "the other files are done"
        } else {
            if let Some((_, Some(text))) = naming.waits.take()
                && self.library.notice() == Some(&*text)
            {
                self.library.dismiss_notice();
            }
            // Other work was cut off meanwhile.
            if self.library.leftover().is_some()
                && let Err(problem) = self.library.check_files()
            {
                self.library.take_prepared_folder();
                return self.refuse_name(problem);
            }
            return self.take_prepared_folder();
        };
        let now = ctx.input(|input| input.time);
        let (since, told) = naming.waits.get_or_insert((now, None));
        if now - *since >= PATIENCE {
            let (old, new) = (tree::name(&naming.folder), naming.name.trim());
            let text = format!("“{old}” gets the name “{new}” once {reason}.");
            if told.as_ref() != Some(&text) {
                self.library.notify(text.clone());
                *told = Some(text);
            }
        }
        ctx.request_repaint_after(LOOK_AGAIN);
    }

    fn take_prepared_folder(&mut self) {
        if let Some(prepared) = self.library.take_prepared_folder() {
            self.use_prepared_folder(prepared);
        }
    }

    fn use_prepared_folder(&mut self, prepared: Prepared) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        let is_making = naming.step == Step::Preparing;
        match prepared.problem {
            None => {
                naming.step = match is_making {
                    true => Step::Making,
                    false => Step::Renaming,
                };
                // Undo was faster, and takes the folder away. Should it fail, the
                // folder keeps the name that it has.
                let progress = self.library.file_progress();
                let is_undone = progress.is_some_and(|progress| is_for_folder(progress.work));
                if is_making || !is_undone {
                    self.library.run_files(prepared.plan);
                }
            }
            Some(problem) if is_making => {
                self.new_folder.naming = None;
                self.library.notify(problem);
            }
            Some(problem) => self.refuse_name(problem),
        }
    }

    /// Lets the user type the name of the folder that was just made.
    fn name_new_folder(&mut self, folder: PathBuf, now: f64) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        naming.name = tree::name(&folder);
        naming.folder.clone_from(&folder);
        naming.step = Step::Naming;
        naming.since = Some(now);
        let parent = folder.parent().unwrap_or(&folder);
        match &naming.place {
            Place::Row { .. } => self.tree.set_open(parent, true),
            Place::Tile => {}
            Place::Nowhere => {
                let (name, parent) = (&naming.name, tree::name(parent));
                let text = format!("Made the folder “{name}” in “{parent}”.");
                self.library.notify(text);
                self.new_folder.naming = None;
                return;
            }
        }
        if naming.is_leaving {
            self.new_folder.naming = None;
        } else {
            self.show_new_folder(folder);
        }
    }

    fn show_new_folder(&mut self, folder: PathBuf) {
        match self.new_folder.naming.as_ref().map(|naming| &naming.place) {
            Some(Place::Row { root }) => self.panel.scroll_to(root.clone(), folder),
            Some(Place::Tile) => self.grid.reveal(Cell::Folder(folder)),
            _ => {}
        }
    }

    /// Keeps what is typed from everything but the field. To be called in each
    /// frame before anything reads the keys.
    pub(super) fn guard_folder_name(&mut self, ctx: &egui::Context) {
        let naming = self.new_folder.naming.as_ref();
        let Some(naming) = naming.filter(|naming| !naming.is_leaving) else {
            return self.guard_after_name(ctx);
        };
        self.new_folder.typed_on = None;
        let is_for_field =
            naming.can_type() && ctx.memory_mut(|memory| keep_keyboard(memory, naming));
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let is_other = matches!(event, Event::Key { key: Key::Tab, .. })
                    || command::command_of(event) == Some(Command::Search);
                !is_typing(event) || is_for_field && !is_other
            });
        });
    }

    /// What is typed on after the field has gone by itself is for nothing, until a
    /// click, or until nothing was typed for a moment.
    fn guard_after_name(&mut self, ctx: &egui::Context) {
        let Some(last) = self.new_folder.typed_on else {
            return;
        };
        let is_click = |event: &Event| matches!(event, Event::PointerButton { pressed: true, .. });
        let (now, click, is_typed_on) = ctx.input_mut(|input| {
            let click = input.events.iter().position(is_click);
            let (all, mut at) = (input.events.len(), 0);
            input.events.retain(|event| {
                at += 1;
                click.is_some_and(|click| at > click) || !is_typing(event)
            });
            (input.time, click, input.events.len() < all)
        });
        // After a long frame, a key may have waited. So only one without any ends it.
        let last = if is_typed_on { now } else { last };
        let rest = QUIET - (now - last);
        self.new_folder.typed_on = (click.is_none() && rest > 0.0).then_some(last);
        if self.new_folder.typed_on.is_some() {
            ctx.request_repaint_after(Duration::from_secs_f64(rest));
        }
    }

    /// Notes a click beside the field. To be called after `notice_click`.
    pub(super) fn notice_click_beside_name(&mut self, ctx: &egui::Context) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        let is_beside = |event: &Event| match event {
            Event::PointerButton {
                pos, pressed: true, ..
            } => !naming.field.is_some_and(|(rect, _)| rect.contains(*pos)),
            _ => false,
        };
        // Not the second half of a double click in the menu.
        if !self.is_dismissing
            && !naming.is_leaving
            && ctx.input(|input| input.events.iter().any(is_beside))
        {
            naming.is_leaving_due = true;
            self.new_folder.waits_for_click = true;
        }
    }

    /// Takes the name typed so far if the user has gone on to something else. To
    /// be called at the end of each frame.
    pub(super) fn end_folder_name(&mut self, ctx: &egui::Context) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        let now = ctx.input(|input| input.time);
        let is_lost = match (naming.field, naming.since) {
            _ if !naming.can_type() => false,
            (Some((_, seen)), _) if seen < now => {
                now - *naming.hidden_since.get_or_insert(now) > OUT_OF_SIGHT
            }
            (Some(_), _) => false,
            (None, Some(since)) => now - since > LATEST,
            (None, None) => false,
        };
        let is_left = std::mem::take(&mut naming.is_leaving_due);
        if is_left || is_lost {
            self.new_folder.typed_on = (!is_left).then_some(now);
            self.take_folder_name(true);
            ctx.memory_mut(|memory| memory.surrender_focus(field_id()));
            ctx.request_repaint();
        } else if naming.can_type() && naming.field.is_none_or(|(_, seen)| seen < now) {
            ctx.request_repaint_after(LOOK_AGAIN);
        }
    }

    /// Gives the folder the name typed so far. If it cannot have that, it is
    /// typed on, or if the user `is_leaving`, the folder stays as it is.
    pub(crate) fn take_folder_name(&mut self, is_leaving: bool) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        naming.is_leaving |= is_leaving;
        if !naming.can_type() {
            return;
        }
        let name = naming.name.trim();
        if name == tree::name(&naming.folder) || naming.is_leaving && name.is_empty() {
            self.new_folder.naming = None;
            return;
        }
        if let Some(problem) = problem_of(name) {
            return self.refuse_name(problem.to_owned());
        }
        let order = Order::NameFolder {
            folder: naming.folder.clone(),
            name: name.to_owned(),
        };
        naming.problem = None;
        naming.waits = None;
        naming.step = Step::Checking;
        if let Err(problem) = self.library.prepare_folder(order) {
            self.refuse_name(problem);
        }
    }

    fn refuse_name(&mut self, problem: String) {
        let Some(naming) = &mut self.new_folder.naming else {
            return;
        };
        if naming.is_leaving {
            let name = tree::name(&naming.folder);
            let text = format!("{problem} The new folder is called “{name}”.");
            self.library.notify(text.clone());
            self.new_folder.refusal = Some(text);
            self.new_folder.naming = None;
        } else {
            naming.step = Step::Naming;
            naming.problem = Some(problem);
            naming.wants_focus = true;
        }
    }

    /// Ends the typing with the name typed so far, for something that the user has
    /// turned to since.
    pub(super) fn leave_folder_name(&mut self) {
        if let Some(naming) = &mut self.new_folder.naming {
            naming.is_leaving_due |= !naming.is_leaving;
        }
    }

    /// Whether a folder is being made, named or removed, other than that the user
    /// still types. No plan for photos can be made or carried out meanwhile.
    pub(super) fn is_folder_changing(&self) -> bool {
        let is_going_on = |naming: &Naming| naming.step != Step::Naming || naming.is_leaving_due;
        let progress = self.library.file_progress();
        self.new_folder.naming.as_ref().is_some_and(is_going_on)
            || progress.is_some_and(|progress| is_for_folder(progress.work))
    }

    /// To be called after another folder was opened.
    pub(super) fn repeat_refusal(&mut self) {
        if let Some(text) = self.new_folder.refusal.clone() {
            self.library.notify(text);
        }
    }

    /// Whether the lists of folders have to stay as they are for now.
    pub(super) fn has_waiting_folders(&self) -> bool {
        !self.new_folder.changes.is_empty()
    }

    fn follow_folder_changes(&mut self, ctx: &egui::Context) {
        if self.new_folder.changes.is_empty() {
            self.new_folder.waits_for_click &= self.is_naming_folder();
            return;
        }
        if self.new_folder.waits_for_click && !is_at_rest(ctx) {
            ctx.request_repaint_after(LOOK_AGAIN);
            return;
        }
        // In the frame in which photos are let go, the button is up already. They go
        // to the folder that was drawn, and what is ordered then follows its name.
        if self.drag.is_on() {
            ctx.request_repaint_after(LOOK_AGAIN);
            return;
        }
        self.new_folder.waits_for_click = false;
        for change in std::mem::take(&mut self.new_folder.changes) {
            self.follow_folder_change(&change);
        }
    }

    fn follow_folder_change(&mut self, change: &FolderChange) {
        self.library.follow_folder(change);
        self.tree.follow_folder(change);
        self.files.follow_folder(change);
        let open = self.settings.last_folder.clone();
        match change {
            FolderChange::Made(_) => {}
            FolderChange::Named { from, to } => {
                for favorite in &mut self.settings.favorites {
                    if let Some(now) = moved(favorite, from, to) {
                        *favorite = now;
                    }
                }
                self.settings.clocks = self.library.clocks().clone();
                for tile in [&mut self.tile, &mut self.last_tile] {
                    if tile.as_ref() == Some(from) {
                        *tile = Some(to.clone());
                    }
                }
                if let Some((parent, _)) = &mut self.new_folder.next
                    && let Some(now) = moved(parent, from, to)
                {
                    *parent = now;
                }
                if let Some(now) = open.and_then(|open| moved(&open, from, to)) {
                    self.open(now);
                }
                let naming = self.new_folder.naming.as_ref();
                if naming.is_some_and(|naming| !naming.is_leaving) {
                    self.show_new_folder(to.clone());
                }
            }
            FolderChange::Removed(folder) => {
                if open.is_some_and(|open| open.starts_with(folder))
                    && let Some(parent) = folder.parent()
                {
                    self.go_to(parent.to_owned());
                }
            }
        }
    }

    /// Whether the middle of the window shows folders.
    pub(crate) fn can_make_tile(&self) -> bool {
        self.mode == Mode::Grid && !self.is_strip() && self.settings.last_folder.is_some()
    }
}

/// Whether the field has the keyboard. While the name is typed, only a click takes it
/// away: egui would give it to something else at Tab, Escape or an arrow in the frame
/// after the field got it, and to nobody if the field was not drawn for a moment. When
/// that lasts, `end_folder_name` ends the typing.
fn keep_keyboard(memory: &mut Memory, naming: &Naming) -> bool {
    let id = field_id();
    // Before that, `wants_focus` is still to be followed.
    let had_it = naming.field.is_some() && !naming.wants_focus;
    if had_it && memory.top_modal_layer().is_none() {
        memory.move_focus(FocusDirection::None);
        if !memory.has_focus(id) {
            memory.request_focus(id);
        }
    }
    memory.has_focus(id)
}

/// Whether nobody is about to click on something that is on screen now.
fn is_at_rest(ctx: &egui::Context) -> bool {
    let delay = ctx.options(|options| options.input_options.max_double_click_delay) as f32;
    let is_waiting = ctx.input(|input| {
        let pointer = &input.pointer;
        pointer.any_down() || pointer.time_since_last_click() <= delay
    });
    !is_waiting && !Popup::is_any_open(ctx)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::app::tests::config_in;

    /// The answer about the name comes while the undo is still going on.
    #[test]
    fn an_undo_that_overtakes_the_look_at_a_name_is_not_told_about() {
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("in");
        std::fs::create_dir(&inside).unwrap();
        let mut config = config_in(folder.path());
        config.library.journal = Some(folder.path().join("journal"));
        let ctx = egui::Context::default();
        let mut app = CullerApp::new(&ctx, config);
        app.open(inside.clone());
        let start = Instant::now();
        let until = |app: &mut CullerApp, what: &mut dyn FnMut(&mut CullerApp) -> bool| {
            while !what(app) {
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(1));
                app.library.poll();
            }
        };
        until(&mut app, &mut |app| app.library.is_listed());
        let root = inside.clone();
        app.new_folder_in_row(root, inside.clone());
        until(&mut app, &mut |app| {
            app.update_new_folder(&ctx);
            let naming = app.new_folder.naming.as_ref();
            naming.is_some_and(|naming| naming.can_type())
        });
        app.new_folder.naming.as_mut().unwrap().name = "Mine".to_owned();
        app.take_folder_name(false);
        let mut prepared = None;
        until(&mut app, &mut |app| {
            prepared = app.library.take_prepared_folder();
            prepared.is_some()
        });
        app.library.undo();
        assert!(app.library.is_working_on_files());
        app.library.dismiss_notice();
        app.use_prepared_folder(prepared.unwrap());
        assert_eq!(app.library.notice(), None);
        until(&mut app, &mut |app| {
            app.update_new_folder(&ctx);
            !app.is_naming_folder() && !app.library.is_working_on_files()
        });
        assert_eq!(app.library.errors(), [""; 0]);
        assert!(app.library.next_redo().is_some());
        assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 0);
    }

    #[test]
    fn a_name_is_judged_by_its_letters() {
        for name in ["a", "Été d'or", "2026.01.02", "a b", &"a".repeat(255)] {
            assert_eq!(problem_of(name), None, "{name}");
        }
        for name in ["", "a/b", "/", "a:b", ".", "..", ".a", &"é".repeat(128)] {
            assert!(problem_of(name).is_some(), "{name}");
        }
    }

    #[test]
    fn what_is_inside_a_folder_goes_with_it() {
        let moved = |path: &str| moved(Path::new(path), Path::new("/a/b"), Path::new("/a/c"));
        assert_eq!(moved("/a/b"), Some("/a/c".into()));
        assert_eq!(moved("/a/b/x/y"), Some("/a/c/x/y".into()));
        assert_eq!(moved("/a/bb"), None);
        assert_eq!(moved("/a"), None);
        let path = moved("/a/b").unwrap();
        assert!(!path.to_string_lossy().ends_with('/'));
    }
}
