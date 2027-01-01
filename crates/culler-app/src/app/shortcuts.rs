//! When the sheet with all shortcuts opens and closes.

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Popup, Rect};

use super::CullerApp;
use crate::command::{self, Command};

#[derive(Default)]
pub(crate) struct Shortcuts {
    pub is_open: bool,
    /// The key that a question mark was typed with, until it is let go.
    held: Option<Key>,
    /// How the sheet was drawn last, while it is open.
    pub drawn: Option<Drawn>,
    /// Where a key has it scroll to.
    pub scroll_to: Option<f32>,
    /// The mouse button went down on the scroll bar.
    is_on_bar: bool,
}

/// All of it is in points.
#[derive(Clone, Copy)]
pub(crate) struct Drawn {
    /// How far it is scrolled, and how far that goes. Zero if all of it fits.
    pub offset: f32,
    pub most: f32,
    /// How much of it is in view.
    pub height: f32,
    /// Where the scroll bar is, if there is one.
    pub bar: Option<Rect>,
}

/// How far an arrow key scrolls.
const LINE: f32 = 40.0;

impl Drawn {
    /// Where `key` scrolls to.
    fn after(&self, key: Key) -> Option<f32> {
        // So that the last line in view stays in view.
        let page = (self.height - LINE).max(LINE);
        let to = match key {
            Key::ArrowUp => self.offset - LINE,
            Key::ArrowDown => self.offset + LINE,
            Key::PageUp => self.offset - page,
            Key::PageDown => self.offset + page,
            Key::Home => 0.0,
            Key::End => self.most,
            _ => return None,
        };
        Some(to.clamp(0.0, self.most))
    }
}

impl Shortcuts {
    /// Where a question mark was typed. It is on another key on each keyboard, so
    /// the character counts and not the key. Holding it down counts once.
    ///
    /// egui cannot tell that: it knows keys by what they give, which is something
    /// else when Shift is let go first. On a Canadian French keyboard that is a 6,
    /// for the red label. So unless it is for a text field, all that the held key
    /// still gives is taken out.
    fn question_mark(&mut self, events: &mut Vec<Event>, is_for_field: bool) -> Option<usize> {
        let mut found = None;
        let mut pressed_now = None;
        let mut is_repeat = false;
        let mut kept = 0;
        events.retain(|event| {
            match event {
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    ..
                } => {
                    let key = physical_key.unwrap_or(*key);
                    is_repeat = *pressed && self.held == Some(key);
                    // Another key ends it too, should the release get lost.
                    if !is_repeat && (*pressed || self.held == Some(key)) {
                        self.held = None;
                    }
                    pressed_now = pressed.then_some(key);
                }
                Event::Text(text) if text == "?" && !is_repeat => {
                    self.held = pressed_now;
                    found = found.or(Some(kept));
                }
                Event::WindowFocused(_) => self.held = None,
                _ => {}
            }
            let is_kept = is_for_field || !is_repeat || !is_typing(event);
            kept += usize::from(is_kept);
            is_kept
        });
        found
    }

    fn scroll(&mut self, events: &[Event]) {
        let Some(mut drawn) = self.drawn else {
            return;
        };
        for event in events {
            if let Event::Key {
                key,
                pressed: true,
                modifiers: Modifiers::NONE,
                ..
            } = event
                && let Some(to) = drawn.after(*key)
            {
                drawn.offset = to;
                self.scroll_to = Some(to);
            }
        }
    }
}

impl CullerApp {
    /// To be called in each frame before anything reads the keys. While the sheet
    /// is open, and in the frames where it opens or closes, it takes them out. Those
    /// that scroll it are for the sheet.
    pub(super) fn update_shortcuts(&mut self, ctx: &egui::Context) {
        let is_for_field = self.was_typing
            || self.search.wants_keyboard
            || ctx.text_edit_focused()
            || command::click_into_text(ctx, self.search.opener).is_some();
        let typed_at = ctx.input_mut(|input| {
            let shortcuts = &mut self.shortcuts;
            shortcuts.question_mark(&mut input.events, is_for_field)
        });
        if self.quit.is_open() {
            self.shortcuts.is_open = false;
            return;
        }
        if self.shortcuts.is_open {
            let is_closed = ctx.input_mut(|input| {
                let is_escape = input.key_pressed(Key::Escape);
                self.shortcuts.scroll(&input.events);
                input.events.retain(|event| !is_typing(event));
                // The second half of a double click on the button that opened it.
                let is_second = input.pointer.button_double_clicked(PointerButton::Primary);
                let pointer = &input.pointer;
                if pointer.any_pressed() {
                    // With both halves of a click in one frame, it is over already.
                    let at = pointer.press_origin().or(pointer.interact_pos());
                    let bar = self.shortcuts.drawn.and_then(|drawn| drawn.bar);
                    self.shortcuts.is_on_bar =
                        at.is_some_and(|at| bar.is_some_and(|bar| bar.contains(at)));
                }
                let is_clicked = pointer.any_click() && !is_second && !self.shortcuts.is_on_bar;
                typed_at.is_some() || is_escape || is_clicked
            });
            self.shortcuts.is_open = !is_closed;
            if is_closed {
                self.note_closed(ctx);
            }
            return;
        }
        // One about files may wait, still without a window.
        let has_dialog =
            self.is_file_dialog_open() || ctx.memory(|memory| memory.top_modal_layer().is_some());
        if is_for_field || has_dialog || Popup::is_any_open(ctx) {
            return;
        }
        self.shortcuts.is_open = ctx.input_mut(|input| {
            let Some(at) = typed_at else {
                return false;
            };
            // The keys after these are for what they open.
            let opens_window = |event| {
                let command = command::command_of(event);
                matches!(
                    command,
                    Some(Command::Search | Command::Rename | Command::Trash)
                )
            };
            // What is being dragged would go on below the sheet.
            if input.pointer.any_down() || input.events[..at].iter().any(opens_window) {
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

pub(super) fn is_typing(event: &Event) -> bool {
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
