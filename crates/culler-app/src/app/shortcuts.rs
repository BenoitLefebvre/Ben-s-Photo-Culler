//! When the sheet with all shortcuts opens and closes.

use eframe::egui::{self, Event, Key, PointerButton, Popup};

use super::CullerApp;
use crate::command::{self, Command};

#[derive(Default)]
pub(crate) struct Shortcuts {
    pub is_open: bool,
    /// The key that a question mark was typed with, until it is let go.
    held: Option<Key>,
}

impl Shortcuts {
    /// Where a question mark was typed. It is on another key on each keyboard, so
    /// the character counts and not the key. Holding it down counts once.
    ///
    /// egui cannot tell that: it knows keys by what they give, which is something
    /// else when Shift is let go first.
    fn question_mark(&mut self, events: &[Event]) -> Option<usize> {
        let mut found = None;
        let mut pressed_now = None;
        let mut is_repeat = false;
        for (at, event) in events.iter().enumerate() {
            match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    ..
                } => {
                    let key = physical_key.unwrap_or(*key);
                    is_repeat = *pressed && self.held == Some(key);
                    if !is_repeat && (*pressed || self.held == Some(key)) {
                        self.held = None;
                    }
                    pressed_now = pressed.then_some(key);
                }
                Event::Text(text) if text == "?" && !is_repeat => {
                    self.held = pressed_now;
                    found = found.or(Some(at));
                }
                Event::WindowFocused(false) => self.held = None,
                _ => {}
            }
        }
        found
    }
}

impl CullerApp {
    /// To be called in each frame before anything reads the keys. While the sheet
    /// is open, and in the frames where it opens or closes, it takes them out.
    pub(super) fn update_shortcuts(&mut self, ctx: &egui::Context) {
        let typed_at = ctx.input(|input| self.shortcuts.question_mark(&input.events));
        if self.quit.is_open() {
            self.shortcuts.is_open = false;
            return;
        }
        if self.shortcuts.is_open {
            let is_closed = ctx.input_mut(|input| {
                let is_escape = input.key_pressed(Key::Escape);
                input.events.retain(|event| !is_typing(event));
                // The second half of a double click on the button that opened it.
                let is_second = input.pointer.button_double_clicked(PointerButton::Primary);
                let is_clicked = input.pointer.any_click() && !is_second;
                typed_at.is_some() || is_escape || is_clicked
            });
            self.shortcuts.is_open = !is_closed;
            return;
        }
        let is_for_field = self.was_typing || self.search.wants_keyboard || ctx.text_edit_focused();
        let has_dialog = ctx.memory(|memory| memory.top_modal_layer().is_some());
        if is_for_field || has_dialog || Popup::is_any_open(ctx) {
            return;
        }
        self.shortcuts.is_open = ctx.input_mut(|input| {
            let Some(at) = typed_at else {
                return false;
            };
            let opens_field = |event| matches!(command::command_of(event), Some(Command::Search));
            // What is being dragged would go on below the sheet.
            if input.pointer.any_down() || input.events[..at].iter().any(opens_field) {
                return false;
            }
            let mut index = 0;
            input.events.retain(|event| {
                index += 1;
                index <= at || !is_typing(event)
            });
            true
        });
    }
}

fn is_typing(event: &Event) -> bool {
    matches!(
        event,
        Event::Key { .. }
            | Event::Text(_)
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::Cut
            | Event::Copy
            | Event::Ime(_)
    )
}
