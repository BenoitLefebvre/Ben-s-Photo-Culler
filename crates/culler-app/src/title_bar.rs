//! The window's own bar, which our black one takes the place of: where its three
//! buttons are, and what a click on it does.

use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Response};
use eframe::egui::{ViewportCommand, pos2};

/// As in the user's other app. macOS makes a title bar with a toolbar this high.
pub const HEIGHT: f32 = 52.0;

/// What System Settings say that a double click on the bar does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoubleClick {
    Zoom,
    Minimize,
    Nothing,
}

/// In points, as the system has it now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TitleBar {
    /// As high as the system's own with a toolbar in it, so that its buttons are in
    /// the middle. The same in full screen.
    pub height: f32,
    /// The right end of the buttons. Zero while they are hidden.
    pub buttons_end: f32,
    /// How much of the top the system covers in full screen when the pointer
    /// comes there: with its menus, and with the buttons.
    pub covers: f32,
    pub is_full_screen: bool,
    pub is_zoomed: bool,
    pub double_click: DoubleClick,
}

impl Default for TitleBar {
    fn default() -> Self {
        Self {
            height: HEIGHT,
            buttons_end: 0.0,
            covers: 0.0,
            is_full_screen: false,
            is_zoomed: false,
            double_click: DoubleClick::Zoom,
        }
    }
}

impl TitleBar {
    /// The same in points of egui, which are larger when the user has zoomed in.
    pub fn at_zoom(self, factor: f32) -> Self {
        Self {
            height: self.height / factor,
            buttons_end: self.buttons_end / factor,
            covers: self.covers / factor,
            ..self
        }
    }

    /// Does for the window what the title bar of the system would do. `response`
    /// is that of the bar. Returns whether the system moves the window from now on.
    pub fn act(&self, ctx: &Context, response: &Response) -> bool {
        if self.is_full_screen {
            return false;
        }
        // egui also gives a press to what it only just missed.
        let is_inside = |at: Pos2| response.rect.contains(at);
        let double = response
            .interact_pointer_pos()
            .filter(|_| response.double_clicked_by(PointerButton::Primary));
        let drag = ctx
            .input(|input| input.pointer.press_origin())
            .filter(|_| response.drag_started_by(PointerButton::Primary));
        if double.is_some_and(is_inside) {
            match self.double_click {
                DoubleClick::Zoom => {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!self.is_zoomed));
                }
                DoubleClick::Minimize => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                DoubleClick::Nothing => {}
            }
        }
        let is_moved = drag.is_some_and(is_inside);
        if is_moved {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        is_moved
    }
}

/// The system keeps the end of the drag to itself, and egui would believe that the
/// button is still down.
pub fn end_press(raw: &mut RawInput) {
    let at = pos2(-10.0, -10.0);
    let release = Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    raw.events.splice(0..0, [release, Event::PointerGone]);
}
