//! One photo: its zoom, full screen, and short messages about what a key did to
//! a photo that the user may not see.

use culler_core::PhotoId;
use culler_xmp::{Label, Rating};
use eframe::egui::{self, MouseWheelSource, Pos2, Rect, TouchPhase, Vec2, ViewportCommand};

use super::{CullerApp, Mode};
use crate::loading::{Loading, Times};
use crate::pieces::Pieces;
use crate::theme;
use crate::tiles::Tiles;
use crate::ui_zoom::has_room;
use crate::wheel::Wheel;
use crate::zoom::{View, Zoom};

/// Scrolling with longer pauses than this has begun anew.
const COASTING: f64 = 0.15;

/// Where to zoom in: around a click, or around the pointer if it is on the
/// photo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Around {
    Click(Pos2),
    Pointer,
    /// Where the camera focused.
    Focus,
}

#[derive(Default)]
pub(crate) struct LoupeState {
    /// What the user has chosen. The photo and the window may not allow it.
    pub zoom: Zoom,
    /// The photo shown, and since when.
    pub photo: Option<PhotoId>,
    /// The one drawn in this frame. What is drawn after it can move the focus.
    pub drawn: Option<PhotoId>,
    pub since: f64,
    wheel: Wheel,
    /// How many steps up, or down if negative, it was turned in this frame.
    pub steps: i32,
    /// When the wheel or trackpad last turned, wherever that was.
    scrolled: Option<f64>,
    /// It has not stopped since before the photo was shown.
    pub is_coasting: bool,
    /// To zoom in or out, as soon as the size of the photo is known.
    pub toggle: Option<Around>,
    pub view: Option<View>,
    /// While the rectangle in the preview is dragged: from the pointer to where
    /// the middle of the loupe is in the preview.
    pub grabbed: Option<Vec2>,
    /// When the zoom last changed, while that is shown, and how much of the
    /// space below that is taken. See `Message::raised`.
    pub zoomed: Option<f64>,
    pub zoom_raised: f32,
    /// Where it says which photo of its burst this is.
    pub count: Option<Rect>,
    /// The large image and the one with every pixel.
    pub large: Tiles,
    pub full: Tiles,
    /// Instead of the latter for an edited RAW.
    pub pieces: Pieces,
    /// One of these two is drawn.
    pub shows_full: bool,
    /// How far a sharper image is that is awaited, and how long such images took
    /// before.
    pub loading: Loading,
    pub times: Times,
    /// The loupe was opened by a click, and the next one may belong to it.
    pub is_opened_by_click: bool,
    /// Where full screen was opened from, while it is on.
    pub(super) full_screen: Option<Mode>,
    window: WindowState,
    /// How many errors there were when it began.
    pub known_errors: usize,
    /// There was a message about cut off work when it began.
    pub knew_leftover: bool,
}

/// What the window was told about full screen.
#[derive(Default)]
struct WindowState {
    /// It was asked for, and not ended since.
    is_asked: bool,
    /// The window was in full screen before, by the user's own doing.
    was_full: bool,
    /// It has been in full screen since.
    is_seen: bool,
    /// The end was asked for and is not there yet.
    is_ending: bool,
}

impl CullerApp {
    /// For tests: the first photos are expected to take this much longer than usual.
    #[doc(hidden)]
    pub fn expect_slow_loading(&mut self, slowness: f64) {
        self.loupe.times.expect_slow(slowness);
    }

    /// Of how many kinds of work it is known how long they take, for tests.
    #[doc(hidden)]
    pub fn known_loading_times(&self) -> usize {
        self.loupe.times.count()
    }
}

impl LoupeState {
    pub fn texture_bytes(&self) -> usize {
        self.large.bytes() + self.full.bytes() + self.pieces.bytes()
    }

    /// Another photo is shown from now on.
    pub fn change(&mut self, photo: PhotoId, keeps_zoom: bool, now: f64) {
        self.leave(keeps_zoom);
        self.photo = Some(photo);
        self.since = now;
        self.is_coasting = self.scrolled.is_some_and(|time| now - time < COASTING);
        // What was turned in this frame was meant for what was there before.
        self.steps = 0;
    }

    /// egui spreads a turn of the wheel over several frames, to scroll smoothly.
    /// Steps have to be counted from the events themselves.
    fn turn_wheel(&mut self, events: &[egui::Event], now: f64) {
        if self.scrolled.is_none_or(|time| now - time >= COASTING) {
            self.is_coasting = false;
        }
        self.steps = 0;
        for event in events {
            let egui::Event::MouseWheel { phase, source, .. } = event else {
                continue;
            };
            let is_new = *phase == TouchPhase::Start && *source != MouseWheelSource::Momentum;
            if is_new {
                self.is_coasting = false;
            }
            self.scrolled = Some(now);
            self.steps += self.wheel.turn(event, now);
        }
        if self.is_coasting {
            self.steps = 0;
        }
    }

    /// Frees what belongs to the photo.
    pub(super) fn leave(&mut self, keeps_zoom: bool) {
        if !keeps_zoom {
            self.zoom = Zoom::FIT;
        }
        if self.photo.take().is_some() {
            self.toggle = None;
        }
        self.view = None;
        self.grabbed = None;
        self.zoomed = None;
        self.count = None;
        self.loading = Loading::default();
        self.large.clear();
        self.full.clear();
        self.pieces.clear();
        self.shows_full = false;
    }
}

/// Something to say for a moment.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Said {
    Text(String),
    /// The rating and label that a photo has now, and its name if it is not the
    /// one shown.
    Marks {
        name: Option<String>,
        rating: Option<Rating>,
        label: Option<Label>,
    },
}

#[derive(Default)]
pub(crate) struct Message {
    pub said: Option<Said>,
    /// When it was first drawn.
    pub since: Option<f64>,
    /// How much of the space below is taken by other messages. It stays above
    /// them, and does not come down when they go.
    pub raised: f32,
}

impl CullerApp {
    pub(crate) fn say(&mut self, said: Said) {
        self.message = Message {
            said: Some(said),
            since: None,
            raised: 0.0,
        };
    }

    /// Whether a photo is alone on the screen.
    pub fn is_full_screen(&self) -> bool {
        self.loupe.full_screen.is_some()
    }

    /// Where the photo in the loupe is on screen.
    pub fn loupe_view(&self) -> Option<&View> {
        self.loupe.view.as_ref()
    }

    /// How many textures the loupe holds, for tests.
    #[doc(hidden)]
    pub fn loupe_textures(&self) -> usize {
        self.loupe.large.count() + self.loupe.full.count() + self.loupe.pieces.count()
    }

    /// Whether all pieces on screen of an edited RAW are there, for tests.
    #[doc(hidden)]
    pub fn has_all_pieces(&self, id: PhotoId) -> bool {
        let panes = self.compare.panes.iter();
        let pieces = panes.map(|pane| (Some(pane.id), &pane.pieces));
        let mut all = pieces.chain([(self.loupe.photo, &self.loupe.pieces)]);
        all.any(|(shown, pieces)| shown == Some(id) && pieces.is_shown() && pieces.is_done())
    }

    pub(super) fn open_loupe(&mut self) {
        if self.selection.focused().is_none() {
            return;
        }
        if self.settings.opens_full_screen {
            self.enter_full_screen();
        }
        self.mode = Mode::Loupe;
    }

    /// One step back: from full screen or the compare view to where it was opened
    /// from, or from the loupe to the grid.
    pub(super) fn step_back(&mut self) {
        let was_alone = self.mode == Mode::Loupe;
        self.mode = match self.loupe.full_screen.take() {
            Some(before) => before,
            None if self.mode == Mode::Compare => self.before_compare(),
            None => Mode::Grid,
        };
        if self.mode == Mode::Grid {
            if was_alone {
                self.show_best_of_burst();
            }
            self.grid.reveal_focus();
        }
    }

    pub(super) fn toggle_full_screen(&mut self) {
        if self.is_full_screen() {
            self.step_back();
        } else if self.selection.focused().is_some() {
            self.enter_full_screen();
            self.mode = Mode::Loupe;
        }
    }

    fn enter_full_screen(&mut self) {
        self.loupe.full_screen = Some(self.mode);
        self.loupe.known_errors = self.other_errors().count();
        self.loupe.knew_leftover = self.library.leftover().is_some();
    }

    /// Brings the window in line with what the commands have changed. To be
    /// called in each frame before drawing.
    pub(super) fn update_loupe(&mut self, ctx: &egui::Context) {
        let state = &mut self.loupe;
        ctx.input(|input| state.turn_wheel(&input.events, input.time));
        // What comes after that is news.
        self.loupe.knew_leftover &= self.library.leftover().is_some();
        // What it says is about a part of the window that is hidden.
        if self.is_full_screen() && self.quit.is_open() {
            self.step_back();
        }
        let is_full = ctx.input(|input| input.viewport().fullscreen);
        let window = &mut self.loupe.window;
        if is_full != Some(true) {
            window.is_ending = false;
        }
        if window.is_asked {
            window.is_seen |= is_full == Some(true);
            // The user has ended it by other means, such as the green button.
            if window.is_seen && is_full == Some(false) && self.loupe.full_screen.is_some() {
                self.step_back();
            }
        }
        // The next photo opens zoomed in. What it needs for that is known only once
        // it is drawn, and the details, which are drawn before it, ask for images.
        let is_alone = self.has_large_photo() && self.mode != Mode::Compare;
        let is_next = is_alone && self.loupe.photo != self.selection.focused();
        // Pieces need its large image first, which this would hold up.
        let next = self.selection.focused();
        let has_pieces = next.is_some_and(|id| self.library.has_pieces(id, self.look));
        if is_next && self.settings.keeps_zoom && !self.loupe.zoom.is_fit() && !has_pieces {
            self.library.await_full(true);
        }
        // There may be no photo left to show.
        if self.mode == Mode::Grid {
            self.loupe.full_screen = None;
            self.loupe.is_opened_by_click = false;
        }
        if !self.has_large_photo() {
            self.library.await_full(false);
            self.library.end_closeups();
            if self.loupe.photo.is_some() {
                self.loupe.leave(self.settings.keeps_zoom);
            }
            self.loupe.toggle = None;
        }
        let window = &mut self.loupe.window;
        let wants_full = self.loupe.full_screen.is_some();
        if wants_full && !window.is_asked {
            let was_full = is_full == Some(true) && !window.is_ending;
            *window = WindowState {
                is_asked: true,
                was_full,
                ..WindowState::default()
            };
            if !was_full {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
            }
        } else if !wants_full && window.is_asked {
            if !window.was_full {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                window.is_ending = true;
            }
            window.is_asked = false;
        }
    }

    /// Whether what the user sees now is still what the last frame showed. If
    /// not, a click was meant for something else.
    pub(crate) fn is_focus_seen(&self) -> bool {
        self.focused_cell() == self.seen_focus
    }

    /// Says that something was not used which was meant for the photo now on screen,
    /// or for the one before.
    pub(crate) fn say_too_early(&mut self, what: &str, again: &str) {
        self.say(Said::Text(format!(
            "{what} came too early for this photo and was not used. {again} again."
        )));
    }

    /// Says that a key was not used because the photo cannot be seen.
    pub(crate) fn say_no_room(&mut self) {
        let has_panels = self.settings.shows_folders || self.settings.shows_details;
        let way = match has_panels && self.lacks_width && !self.is_full_screen() {
            true => " or hide the panels (P)",
            false => "",
        };
        self.say(Said::Text(format!(
            "The key was not used, as there is no room to show the photo. \
             Make the window larger{way}."
        )));
    }

    /// To be called with where the focused photo is shown, if anywhere.
    pub(crate) fn note_room(&mut self, ctx: &egui::Context, area: Rect) {
        let window = ctx.content_rect();
        self.lacks_room = !has_room(area, window);
        let as_wide = Rect::from_x_y_ranges(window.x_range(), area.y_range());
        self.lacks_width = self.lacks_room && has_room(as_wide, window);
    }

    fn marks_of(&self, id: PhotoId, name: bool) -> Option<Said> {
        let photo = self.photo(id)?;
        Some(Said::Marks {
            name: name.then(|| crate::tree::name(&photo.primary)),
            rating: photo.xmp.rating,
            label: photo.xmp.label.clone(),
        })
    }

    /// In the loupe, shows for a moment what was done to the photo that had the
    /// focus.
    pub(super) fn show_marks_of(&mut self, id: Option<PhotoId>) {
        if self.mode != Mode::Loupe {
            return;
        }
        let is_other = self.selection.focused() != id;
        if let Some(said) = id.and_then(|id| self.marks_of(id, is_other)) {
            self.say(said);
        }
    }

    /// After undo or redo, names a photo that was changed out of sight.
    pub(super) fn tell_what_changed(&mut self, verb: &str, changed: &[PhotoId]) {
        let is_shown = |id: PhotoId| match self.mode {
            Mode::Grid => self.grid.shows(id),
            Mode::Loupe => self.selection.focused() == Some(id),
            Mode::Compare => self.compare.panes.iter().any(|pane| pane.id == id),
        };
        let mut hidden = changed.iter().filter(|&&id| !is_shown(id));
        let Some(photo) = hidden.next().and_then(|&id| self.photo(id)) else {
            self.show_marks_of(changed.first().copied());
            return;
        };
        let name = crate::tree::name(&photo.primary);
        let text = match hidden.count() {
            0 => {
                let rating = match photo.xmp.rating {
                    Some(Rating::Rejected) => "rejected".to_owned(),
                    Some(Rating::Stars(1)) => "1 star".to_owned(),
                    Some(Rating::Stars(stars @ 2..)) => format!("{stars} stars"),
                    _ => "no rating".to_owned(),
                };
                let label = photo.xmp.label.as_ref();
                let label = label.map(|label| format!(", label {}", theme::label_name(label)));
                format!(
                    "{verb} for “{name}”: now {rating}{}",
                    label.unwrap_or_default()
                )
            }
            1 => format!("{verb} for “{name}” and 1 other photo not shown here"),
            more => format!("{verb} for “{name}” and {more} other photos not shown here"),
        };
        self.say(Said::Text(text));
    }
}
