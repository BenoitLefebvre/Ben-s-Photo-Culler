//! Dragging photos to a folder, or out of the window to another app.
//!
//! Inside the window, egui follows the drag. Once the pointer leaves, macOS does,
//! and the window is told nothing until the button is let go. A drag that comes
//! back then ends like one that never left.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use culler_core::{PhotoId, composed_path};
use eframe::egui::{
    Context, Event, InputState, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Response, Ui,
};

use super::shortcuts::is_typing;
use super::{CullerApp, Said};
use crate::files::How;
use crate::platform;
pub use crate::platform::DragResult;
use crate::tree::Absence;
use crate::ui::status::plural;

/// How far a photo has to be pulled. As far as for egui a press can move and
/// still be a click.
const PULL: f32 = 6.0;
/// For so many seconds, the photos have to be held over a closed folder to open
/// it.
const OPEN_AFTER: f64 = 0.7;
/// How long photos wait at the edge of the window for their ratings to be saved.
/// The photos themselves stay the same.
const PATIENCE: Duration = Duration::from_millis(100);
/// How often to look at the pointer and the keys while macOS follows the drag.
const INTERVAL: Duration = Duration::from_millis(16);
const NOT_HERE: &str = "Not here";

pub type DragDone = Box<dyn FnOnce(DragResult)>;
type Start = dyn Fn(&eframe::Frame, &[PathBuf], &str, DragDone) -> bool;
type FindPointer = dyn Fn(&eframe::Frame) -> Option<Pos2>;

/// What the system does for a drag. Tests have their own.
pub struct DragSystem {
    /// Hands over the files, with a text for the pointer. False, without a call
    /// of `DragDone`, if no drag could start.
    pub start: Box<Start>,
    /// Where the pointer is in the window, whoever follows it.
    pub pointer: Box<FindPointer>,
    /// The keys that are held, whoever is told of them.
    pub modifiers: Box<dyn Fn() -> Modifiers>,
    /// Lets egui know that a drag of the system is over.
    pub end_input: Box<dyn Fn(&mut RawInput)>,
}

pub fn system() -> DragSystem {
    DragSystem {
        start: Box::new(platform::start_drag),
        pointer: Box::new(platform::pointer),
        modifiers: Box::new(platform::modifiers),
        end_input: Box::new(platform::end_drag_input),
    }
}

enum Stage {
    /// It may become a click.
    Pressed,
    Inside,
    /// Beside the window, since when.
    Leaving(Instant),
    /// Beside the window, where the system does not want them.
    Kept,
    /// The system follows the drag, until it says how that ended.
    Out {
        files: Arc<[PathBuf]>,
        result: Rc<Cell<Option<DragResult>>>,
        /// They were dropped on our own window, here. That can be known before the
        /// result.
        dropped: Option<Pos2>,
    },
}

struct Held {
    /// Those of the moment of the press.
    photos: Vec<PhotoId>,
    pressed: Pos2,
    stage: Stage,
    /// The user has seen what would happen.
    was_shown: bool,
    ended: Option<Ended>,
}

/// The button was let go in this frame.
#[derive(Clone, Copy)]
struct Ended {
    is_dropped: bool,
    /// The keys that were held then.
    keys: Modifiers,
}

/// Where the main button was let go first in this frame, and with which keys. A
/// frame can take long, and by its end the pointer is elsewhere, or the button is
/// down again.
pub(crate) fn first_release(input: &InputState) -> Option<(Pos2, Modifiers)> {
    input.events.iter().find_map(|event| match event {
        &Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers,
        } => Some((pos, modifiers)),
        _ => None,
    })
}

/// A folder under the pointer.
#[derive(Clone)]
struct Target {
    folder: PathBuf,
    /// Why the photos cannot go there.
    refusal: Option<&'static str>,
}

/// A closed folder that the photos are held over, in the tree of the first one.
struct Resting {
    root: Option<PathBuf>,
    folder: PathBuf,
    since: f64,
    /// Also in this frame.
    is_still: bool,
}

pub(crate) struct PhotoDrag {
    pub system: DragSystem,
    held: Option<Held>,
    /// Where photos are held over the window.
    at: Option<Pos2>,
    target: Option<Target>,
    /// Where they were in the last frame, and over what.
    seen: Option<(Pos2, Option<Target>)>,
    resting: Option<Resting>,
}

impl PhotoDrag {
    pub fn new(system: DragSystem) -> Self {
        Self {
            system,
            held: None,
            at: None,
            target: None,
            seen: None,
            resting: None,
        }
    }

    /// Whether photos are being dragged, inside the window or outside.
    pub fn is_on(&self) -> bool {
        let is_pulled = |held: &Held| !matches!(held.stage, Stage::Pressed);
        self.held.as_ref().is_some_and(is_pulled)
    }

    pub fn at(&self) -> Option<Pos2> {
        self.at
    }

    /// The files that the system has.
    pub fn handed_over(&self) -> Option<Arc<[PathBuf]>> {
        match &self.held.as_ref()?.stage {
            Stage::Out { files, .. } => Some(Arc::clone(files)),
            _ => None,
        }
    }

    /// Whether the photos have been held over this closed folder for long enough.
    /// To be called in each frame in which they are.
    pub fn has_rested(&mut self, ctx: &Context, root: Option<&Path>, folder: &Path) -> bool {
        let now = ctx.input(|input| input.time);
        let is_it =
            |resting: &&mut Resting| resting.root.as_deref() == root && resting.folder == folder;
        let since = match self.resting.as_mut().filter(is_it) {
            Some(resting) => {
                resting.is_still = true;
                resting.since
            }
            None => {
                self.resting = Some(Resting {
                    root: root.map(Path::to_owned),
                    folder: folder.to_owned(),
                    since: now,
                    is_still: true,
                });
                now
            }
        };
        let rest = OPEN_AFTER - (now - since);
        if rest > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(rest));
        }
        rest <= 0.0
    }
}

/// What the pointer says.
pub(crate) struct Plate {
    pub at: Pos2,
    pub text: String,
    pub is_refused: bool,
    pub is_copy: bool,
    /// The system draws a text beside the pointer too.
    pub is_out: bool,
}

impl CullerApp {
    /// Remembers a press on the photo `id`, whose cell is `response`.
    pub(crate) fn note_press(&mut self, response: &Response, id: PhotoId) {
        if self.is_dismissing || !response.is_pointer_button_down_on() {
            return;
        }
        let pressed = response.ctx.input(|input| {
            let pointer = &input.pointer;
            let is_new = pointer.button_pressed(PointerButton::Primary);
            pointer.press_origin().filter(|_| is_new)
        });
        if let Some(pressed) = pressed {
            self.drag.held = Some(Held {
                photos: self.targets_of_click(id),
                pressed,
                stage: Stage::Pressed,
                was_shown: false,
                ended: None,
            });
        }
    }

    /// Goes on with the drag. To be called in each frame after `note_drag`, and
    /// before anything reads the keys: during a drag they do nothing, except that
    /// Esc calls it off.
    pub(super) fn follow_drag(&mut self, ctx: &Context, frame: &eframe::Frame) {
        self.drag.at = None;
        self.drag.target = None;
        let was_on = self.drag.is_on();
        if let Some(held) = self.drag.held.take() {
            self.drag.held = self.follow_held(held, ctx, frame);
        }
        if was_on || self.drag.is_on() {
            ctx.input_mut(|input| input.events.retain(|event| !is_typing(event)));
        }
    }

    fn follow_held(&mut self, held: Held, ctx: &Context, frame: &eframe::Frame) -> Option<Held> {
        let mut held = held;
        held.photos.retain(|&id| self.photo(id).is_some());
        if let Stage::Out {
            files,
            result,
            dropped: dropped_at,
        } = &mut held.stage
        {
            // It comes back as if from another app.
            let dropped = &self.panel.dropped;
            let is_ours = |path: &PathBuf| files.contains(&composed_path(path));
            let are_ours = dropped.iter().all(is_ours);
            if are_ours {
                let is_dropped = !dropped.is_empty();
                self.panel.dropped.clear();
                self.drag.at = self.panel.drag_at.take();
                if is_dropped {
                    *dropped_at = self.drag.at;
                }
            }
            if !are_ours {
                held.ended = Some(Ended {
                    is_dropped: false,
                    keys: Modifiers::NONE,
                });
            } else if let Some(result) = result.get() {
                // The pointer may have moved on since.
                let place = result.at.map(|at| at / ctx.zoom_factor());
                let place = dropped_at.and(place.or(*dropped_at));
                self.drag.at = place.filter(|_| result.was_dropped);
                held.ended = Some(Ended {
                    is_dropped: self.drag.at.is_some(),
                    keys: result.keys,
                });
            }
            if self.drag.at.is_some() {
                ctx.request_repaint_after(INTERVAL);
            }
            if held.photos.is_empty() {
                self.drag.at = None;
            }
            return Some(held);
        }

        let (release, latest, is_down, is_canceled) = ctx.input(|input| {
            let pointer = &input.pointer;
            let is_canceled = input.key_pressed(Key::Escape);
            let release = first_release(input);
            let is_down = pointer.primary_down() && release.is_none();
            (release, pointer.latest_pos(), is_down, is_canceled)
        });
        let pointer = release.map_or(latest, |(at, _)| Some(at));
        if let Stage::Pressed = held.stage {
            if !is_down {
                return None;
            }
            let is_pulled = pointer.is_none_or(|at| at.distance(held.pressed) > PULL);
            if !is_pulled {
                return Some(held);
            }
            if self.are_moving(&held.photos) {
                return None;
            }
            held.stage = Stage::Inside;
        }
        if is_canceled || held.photos.is_empty() {
            return None;
        }
        self.drag.at = pointer.filter(|at| ctx.content_rect().contains(*at));
        if !is_down {
            held.ended = Some(Ended {
                is_dropped: self.drag.at.is_some(),
                keys: release.map_or(Modifiers::NONE, |(_, keys)| keys),
            });
        } else if self.drag.at.is_some() {
            held.stage = Stage::Inside;
        } else {
            self.leave_window(&mut held, ctx, frame);
        }
        Some(held)
    }

    /// Whether some of these are on their way to another folder. Then it says so.
    fn are_moving(&mut self, photos: &[PhotoId]) -> bool {
        let mut photos = photos.iter().filter_map(|&id| self.photo(id));
        let is_any = photos.any(|photo| self.library.is_to_move(&photo.primary));
        if is_any {
            let text = "These photos are still being moved.";
            self.say(Said::Text(text.into()));
        }
        is_any
    }

    /// Hands the photos to the system, as soon as their ratings are saved.
    fn leave_window(&mut self, held: &mut Held, ctx: &Context, frame: &eframe::Frame) {
        let since = match held.stage {
            Stage::Inside => Instant::now(),
            Stage::Leaving(since) => since,
            _ => return,
        };
        held.stage = Stage::Leaving(since);
        // Of a RAW and a JPEG taken together, that is the RAW.
        let photos = held.photos.iter().filter_map(|&id| self.photo(id));
        let files: Arc<[PathBuf]> = photos.map(|photo| photo.primary.clone()).collect();
        let rest = PATIENCE.saturating_sub(since.elapsed());
        if !rest.is_zero() && files.iter().any(|file| self.library.is_saving(file)) {
            ctx.request_repaint_after(rest.min(INTERVAL));
            return;
        }
        held.stage = Stage::Kept;
        if self.are_moving(&held.photos) {
            return;
        }
        let result = Rc::new(Cell::new(None));
        let (told, waker) = (Rc::clone(&result), ctx.clone());
        let done = move |ended| {
            told.set(Some(ended));
            waker.request_repaint();
        };
        let label = plural(files.len(), "photo");
        if (self.drag.system.start)(frame, &files, &label, Box::new(done)) {
            // At once: a repair can begin in this very frame.
            self.keep_in_place(Some(Arc::clone(&files)));
            held.stage = Stage::Out {
                files,
                result,
                dropped: None,
            };
        }
    }

    /// Whether `folder`, drawn at `rect`, is where photos are held now, and if so,
    /// whether they can go there.
    pub(crate) fn drag_over(
        &mut self,
        ui: &Ui,
        rect: Rect,
        folder: &Path,
        absence: Option<Absence>,
    ) -> Option<bool> {
        let at = self.drag.at?;
        let is_over = rect.intersect(ui.clip_rect()).contains(at)
            && ui.ctx().layer_id_at(at) == Some(ui.layer_id());
        if !is_over {
            return None;
        }
        let refusal = match absence {
            Some(absence) => Some(absence.text()),
            None => self.leaving(folder).0.is_empty().then_some(NOT_HERE),
        };
        let can_go = refusal.is_none();
        self.drag.target = Some(Target {
            folder: folder.to_owned(),
            refusal,
        });
        Some(can_go)
    }

    /// The photos being dragged that are not in `folder`, and their folders.
    fn leaving(&self, folder: &Path) -> (Vec<PhotoId>, Vec<&Path>) {
        let to = composed_path(folder);
        let mut others: HashMap<&Path, bool> = HashMap::new();
        let photos = self.drag.held.iter().flat_map(|held| &held.photos);
        let is_leaving = |id: &&PhotoId| {
            let parent = self.photo(**id).and_then(|photo| photo.primary.parent());
            parent.is_some_and(|parent| {
                *(others.entry(parent)).or_insert_with(|| composed_path(parent) != to)
            })
        };
        let photos = photos.filter(is_leaving).copied().collect();
        let others = others.into_iter().filter(|(_, is_other)| *is_other);
        (photos, others.map(|(parent, _)| parent).collect())
    }

    /// Option always copies and Command always moves. Else it is as in Finder.
    fn how(&self, ctx: &Context) -> How {
        let ended = self.drag.held.as_ref().and_then(|held| held.ended);
        let keys = match (ended, self.drag.handed_over()) {
            (Some(ended), _) => ended.keys,
            (None, Some(_)) => (self.drag.system.modifiers)(),
            (None, None) => ctx.input(|input| input.modifiers),
        };
        match (keys.alt, keys.command) {
            (true, _) => How::Copy,
            (false, true) => How::Move,
            (false, false) => How::Auto,
        }
    }

    /// What to show at the pointer.
    pub(crate) fn drag_plate(&self, ctx: &Context) -> Option<Plate> {
        let held = self.drag.held.as_ref()?;
        let at = self.drag.at.filter(|_| held.ended.is_none())?;
        let mut plate = Plate {
            at,
            text: plural(held.photos.len(), "photo"),
            is_refused: false,
            is_copy: false,
            is_out: self.drag.handed_over().is_some(),
        };
        let Some(target) = &self.drag.target else {
            return Some(plate);
        };
        if let Some(refusal) = target.refusal {
            plate.text = refusal.to_owned();
            plate.is_refused = true;
            return Some(plate);
        }
        let (photos, folders) = self.leaving(&target.folder);
        let volume = self.tree.volume_of(&target.folder);
        let mut volumes = folders.iter().map(|folder| self.tree.volume_of(folder));
        let is_far = volumes.any(|other| other.path != volume.path);
        // As the library will decide, which looks at the drives themselves.
        plate.is_copy = match self.how(ctx) {
            How::Copy => true,
            How::Move => false,
            How::Auto => is_far,
        };
        let verb = if plate.is_copy { "Copy" } else { "Move" };
        plate.text = format!("{verb} {}", plural(photos.len(), "photo"));
        if is_far {
            plate.text.push_str(&format!(" to {}", volume.name));
        }
        Some(plate)
    }

    /// To be called once all is drawn. Moves or copies the photos if they were let
    /// go over a folder.
    pub(super) fn finish_drag(&mut self, ctx: &Context) {
        self.drag.resting.take_if(|resting| {
            let is_still = std::mem::take(&mut resting.is_still);
            !is_still
        });
        let (at, target) = (self.drag.at, self.drag.target.take());
        let now = at.map(|at| (at, target.clone()));
        let seen = std::mem::replace(&mut self.drag.seen, now);
        let Some(held) = &mut self.drag.held else {
            return;
        };
        let Some(ended) = held.ended else {
            held.was_shown |= at.is_some();
            return;
        };
        let is_meant = ended.is_dropped && held.was_shown;
        // What has come under a pointer that rests was not what the user saw.
        let target = match seen {
            Some((before, target)) if at.is_some_and(|at| at.distance(before) < 0.5) => target,
            _ => target,
        };
        let target = target.filter(|target| is_meant && target.refusal.is_none());
        if let Some(Target { folder, .. }) = target {
            let how = self.how(ctx);
            let photos = self.leaving(&folder).0;
            if self.is_file_dialog_open() {
                let text = "Other photos are still about to be moved. Try again.";
                self.say(Said::Text(text.into()));
            } else {
                self.transfer(photos, folder, how);
            }
        }
        self.drag.held = None;
        self.drag.at = None;
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};

    use culler_core::files::OnClash;
    use eframe::egui::{Event, pos2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::app::tests::config_in;
    use crate::files::{Moment, Order, Tools};

    type Window = Harness<'static, CullerApp>;

    fn button(window: &mut Window, pos: Pos2, pressed: bool) {
        window.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.step();
    }

    fn pointer(window: &mut Window, pos: Pos2) {
        window.hover_at(pos);
        window.run_steps(2);
    }

    /// The other app would find nothing under the path, or half a file.
    #[test]
    fn photos_that_are_being_moved_are_neither_dragged_nor_handed_over() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::create_dir_all(path("in/below")).unwrap();
        fs::create_dir(path("out")).unwrap();
        fs::write(path("in/a.jpg"), "a").unwrap();
        let mut config = config_in(folder.path());
        config.drag.pointer = Box::new(|_| None);
        config.drag.start = Box::new(|_, _, _, _| panic!("it is still being moved"));
        let mut window = Harness::builder()
            .with_size([1200.0, 800.0])
            .build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config));
        let is_free = Arc::<AtomicBool>::default();
        let free = Arc::clone(&is_free);
        let hook = move |moment, _: &Path| {
            while moment == Moment::BeforeName && !free.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        let tools = Tools {
            hook: Box::new(hook),
            ..Tools::default()
        };
        window.state_mut().library.work_with(path("journal"), tools);
        window.state_mut().open(path("in"));
        let start = Instant::now();
        let until = |window: &mut Window, what: &mut dyn FnMut(&mut CullerApp) -> bool| {
            while !what(window.state_mut()) {
                assert!(start.elapsed() < Duration::from_secs(60));
                window.step();
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        until(&mut window, &mut |app| {
            app.library.photos().len() == 1 && app.tiles.len() == 1
        });
        window.run_steps(4);
        let from = window.get_by_label_contains("a.jpg").rect().center();
        let below = window.get_by_label("below, folder").rect().center();
        pointer(&mut window, from);
        button(&mut window, from, true);
        pointer(&mut window, below);
        assert!(window.state().drag.is_on());

        // Now the move begins that was ordered before.
        let ids = [window.state().library.photos()[0].id];
        let order = Order::Transfer {
            to: path("out"),
            how: How::Move,
        };
        let library = &mut window.state_mut().library;
        library.prepare_files(&ids, order, OnClash::Skip).unwrap();
        let mut plan = None;
        until(&mut window, &mut |app| {
            plan = app.library.take_prepared();
            plan.is_some()
        });
        window.state_mut().library.run_files(plan.unwrap().plan);
        pointer(&mut window, pos2(-40.0, 300.0));
        let text = "These photos are still being moved.";
        let is_said = |window: &Window| window.query_all_by_label_contains(text).count() > 0;
        assert!(is_said(&window));
        button(&mut window, pos2(-40.0, 300.0), false);
        window.state_mut().message = Default::default();
        window.run_steps(30);
        assert!(!is_said(&window));

        // Nor does a new drag begin.
        pointer(&mut window, from);
        button(&mut window, from, true);
        pointer(&mut window, below);
        assert!(is_said(&window) && !window.state().drag.is_on());
        button(&mut window, below, false);
        assert!(!window.state().is_file_dialog_open());
        is_free.store(true, Ordering::SeqCst);
        until(&mut window, &mut |app| !app.library.is_working_on_files());
        assert!(path("out/a.jpg").exists());
    }
}
