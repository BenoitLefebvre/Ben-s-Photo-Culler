//! What the keys do.

use culler_xmp::Label;
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{self, Event, Key, Modifiers, Popup};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Moves the focus by photos and by rows.
    Move {
        dx: isize,
        dy: isize,
        extend: bool,
    },
    /// 0 clears the rating or the rejection.
    Rate(u8),
    ToggleReject,
    /// Rejects the photos of an open stack that are not selected.
    KeepSelected,
    /// Opens or closes the stack of the focused photo.
    ToggleStack,
    ToggleLabel(Label),
    /// Opens the focused photo, or returns to the grid.
    ToggleLoupe,
    /// Shows the selected photos side by side, or returns from there.
    ToggleCompare,
    /// Opens the focused folder.
    OpenFolder,
    /// Opens the folder that the open one is in.
    OpenParent,
    SelectAll,
    /// Selects nothing, and nothing has the focus.
    UnselectAll,
    /// Switches between the whole photo and the default zoom.
    ToggleZoom,
    /// Shows the focused photo alone on the whole screen, or ends that.
    ToggleFullScreen,
    /// Returns from full screen to where that began, or from the loupe to the
    /// grid.
    Back,
    /// Switches between the camera's original and the edited look.
    ToggleLook,
    /// Marks where the camera focused.
    ToggleFocus,
    /// Switches between the place where the camera focused, at the default zoom,
    /// and the whole photo.
    ZoomToFocus,
    /// Marks what is pure white or pure black.
    ToggleWarnings,
    /// Hides both side panels, or brings back those that this hid.
    TogglePanels,
    Undo,
    Redo,
    /// Opens the field to search by name.
    Search,
    /// Goes to the next photo that is not rated, labeled or rejected.
    NextUnreviewed,
    CopyNames,
    /// Reads the open folder again.
    ReadAgain,
    /// Opens the window to rename the selected photos.
    Rename,
    /// Asks whether to put the selected photos in the Trash.
    Trash,
}

impl Command {
    /// Whether it changes the rating or label of photos.
    pub fn is_mark(&self) -> bool {
        matches!(
            self,
            Self::Rate(_) | Self::ToggleReject | Self::ToggleLabel(_) | Self::KeepSelected
        )
    }
}

/// The command of a key, where `Cmd` is `mods.command`.
///
/// For the digits of the top row, `key` has to be the physical key: on French
/// keyboards they give other characters, or need Shift, which is therefore
/// allowed.
pub fn command_for(key: Key, mods: Modifiers) -> Option<Command> {
    if mods.command && !mods.alt {
        return match key {
            Key::Z if mods.shift => Some(Command::Redo),
            Key::Z => Some(Command::Undo),
            Key::ArrowUp if !mods.shift => Some(Command::OpenParent),
            Key::A if !mods.shift => Some(Command::SelectAll),
            Key::D if !mods.shift => Some(Command::UnselectAll),
            Key::F if !mods.shift => Some(Command::Search),
            Key::C if mods.shift => Some(Command::CopyNames),
            Key::R if mods.shift => Some(Command::Rename),
            Key::R => Some(Command::ReadAgain),
            Key::Backspace if !mods.shift => Some(Command::Trash),
            _ => None,
        };
    }
    if mods.any() && !mods.shift_only() {
        return None;
    }
    let go = |dx, dy| Command::Move {
        dx,
        dy,
        extend: mods.shift,
    };
    let label = Command::ToggleLabel;
    Some(match key {
        Key::ArrowLeft => go(-1, 0),
        Key::ArrowRight => go(1, 0),
        Key::ArrowUp => go(0, -1),
        Key::ArrowDown => go(0, 1),
        Key::Num0 => Command::Rate(0),
        Key::Num1 => Command::Rate(1),
        Key::Num2 => Command::Rate(2),
        Key::Num3 => Command::Rate(3),
        Key::Num4 => Command::Rate(4),
        Key::Num5 => Command::Rate(5),
        Key::Num6 => label(Label::Red),
        Key::Num7 => label(Label::Yellow),
        Key::Num8 => label(Label::Green),
        Key::Num9 => label(Label::Blue),
        Key::A if mods.shift => Command::ZoomToFocus,
        Key::X if mods.shift => Command::KeepSelected,
        _ if mods.shift => return None,
        Key::G => Command::ToggleStack,
        Key::X => Command::ToggleReject,
        Key::Space => Command::ToggleLoupe,
        Key::Enter => Command::OpenFolder,
        Key::Z => Command::ToggleZoom,
        Key::C => Command::ToggleCompare,
        Key::F => Command::ToggleFullScreen,
        Key::O => Command::ToggleLook,
        Key::N => Command::NextUnreviewed,
        Key::A => Command::ToggleFocus,
        Key::W => Command::ToggleWarnings,
        Key::P => Command::TogglePanels,
        Key::Escape => Command::Back,
        _ => return None,
    })
}

/// The commands of the keys pressed since the last frame. None while a menu or
/// dialog is open. While a text field is in use, or was in the last frame, only
/// the one to search. The same from the event at `typed_from` on, which gives a field
/// the keyboard: see `click_into_text`. While another control has the focus, the keys
/// that would operate it are left to it.
pub fn pressed(ctx: &egui::Context, was_typing: bool, typed_from: Option<usize>) -> Vec<Command> {
    let has_dialog = ctx.memory(|memory| memory.top_modal_layer().is_some());
    if Popup::is_any_open(ctx) || has_dialog {
        return Vec::new();
    }
    let is_typing = was_typing || ctx.text_edit_focused();
    let has_control = ctx.memory(|memory| memory.focused().is_some());
    ctx.input(|input| {
        let events = input.events.iter().enumerate();
        events
            .filter_map(|(at, event)| Some((at, command_of(event)?)))
            .filter(|(at, command)| {
                let is_for_control = matches!(
                    command,
                    Command::Move { .. }
                        | Command::ToggleLoupe
                        | Command::OpenFolder
                        | Command::Back
                );
                match is_typing || typed_from.is_some_and(|from| *at > from) {
                    true => *command == Command::Search,
                    false => !(has_control && is_for_control),
                }
            })
            .map(|(_, command)| command)
            .collect()
    })
}

/// Where in the events of this frame a click gives the keyboard to a text field, or
/// is on `opener`, which opens one. The field only gets it when it is drawn.
pub fn click_into_text(ctx: &egui::Context, opener: Option<egui::Id>) -> Option<usize> {
    let is_button = |event: &Event| matches!(event, Event::PointerButton { .. });
    let at = ctx.input(|input| input.events.iter().position(is_button))?;
    let under = ctx.viewport(|viewport| {
        let hit = viewport.hits.click.as_ref().map(|widget| widget.id);
        [viewport.interact_widgets.clicked, hit]
    });
    let is_it = |id| Some(id) == opener || TextEditState::load(ctx, id).is_some();
    under.into_iter().flatten().any(is_it).then_some(at)
}

/// While something is typed, the arrows are for that alone. In the first two frames
/// of a text field with the keyboard, egui does not leave them to it yet: they would
/// give the keyboard to something else, and what is typed next would be keys for the
/// photos. To be called after the field was drawn, before anything follows them.
pub fn leave_arrows_to_text(ctx: &egui::Context) {
    if ctx.text_edit_focused() {
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
}

/// Takes out what was typed until the keys for the search, and these. All of it
/// was for the photos.
pub fn drop_until_search(events: &mut Vec<Event>) {
    let is_search = |event: &Event| command_of(event) == Some(Command::Search);
    let Some(last) = events.iter().rposition(is_search) else {
        return;
    };
    let mut at = 0;
    events.retain(|event| {
        at += 1;
        at > last + 1
            || !matches!(
                event,
                Event::Key { .. } | Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy
            )
    });
}

pub(crate) fn command_of(event: &Event) -> Option<Command> {
    let &Event::Key {
        key,
        physical_key,
        pressed: true,
        repeat,
        modifiers,
    } = event
    else {
        return None;
    };
    // It is typed with a digit on some keyboards, such as Canadian French ones.
    if key == Key::Questionmark {
        return None;
    }
    let digit = physical_key.filter(|key| (Key::Num0..=Key::Num9).contains(key));
    let command = command_for(digit.unwrap_or(key), modifiers)?;
    // Holding a key down must not switch a label on and off.
    (!repeat || matches!(command, Command::Move { .. })).then_some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);

    fn go(dx: isize, dy: isize, extend: bool) -> Option<Command> {
        Some(Command::Move { dx, dy, extend })
    }

    #[test]
    fn every_key_of_the_table_has_its_command() {
        let none = Modifiers::NONE;
        let shift = Modifiers::SHIFT;
        for (key, dx, dy) in [
            (Key::ArrowLeft, -1, 0),
            (Key::ArrowRight, 1, 0),
            (Key::ArrowUp, 0, -1),
            (Key::ArrowDown, 0, 1),
        ] {
            assert_eq!(command_for(key, none), go(dx, dy, false));
            assert_eq!(command_for(key, shift), go(dx, dy, true));
        }
        for (key, stars) in [
            (Key::Num0, 0),
            (Key::Num1, 1),
            (Key::Num2, 2),
            (Key::Num3, 3),
            (Key::Num4, 4),
            (Key::Num5, 5),
        ] {
            assert_eq!(command_for(key, none), Some(Command::Rate(stars)));
        }
        for (key, label) in [
            (Key::Num6, Label::Red),
            (Key::Num7, Label::Yellow),
            (Key::Num8, Label::Green),
            (Key::Num9, Label::Blue),
        ] {
            assert_eq!(command_for(key, none), Some(Command::ToggleLabel(label)));
        }
        for (key, mods, command) in [
            (Key::X, none, Command::ToggleReject),
            (Key::X, shift, Command::KeepSelected),
            (Key::G, none, Command::ToggleStack),
            (Key::Space, none, Command::ToggleLoupe),
            (Key::Z, none, Command::ToggleZoom),
            (Key::C, none, Command::ToggleCompare),
            (Key::F, none, Command::ToggleFullScreen),
            (Key::Escape, none, Command::Back),
            (Key::O, none, Command::ToggleLook),
            (Key::A, none, Command::ToggleFocus),
            (Key::A, Modifiers::SHIFT, Command::ZoomToFocus),
            (Key::W, none, Command::ToggleWarnings),
            (Key::P, none, Command::TogglePanels),
            (Key::Enter, none, Command::OpenFolder),
            (Key::ArrowUp, CMD, Command::OpenParent),
            (Key::A, CMD, Command::SelectAll),
            (Key::D, CMD, Command::UnselectAll),
            (Key::Z, CMD, Command::Undo),
            (Key::Z, CMD | shift, Command::Redo),
            (Key::F, CMD, Command::Search),
            (Key::C, CMD | shift, Command::CopyNames),
            (Key::Backspace, CMD, Command::Trash),
            (Key::N, none, Command::NextUnreviewed),
            (Key::R, CMD | shift, Command::Rename),
            (Key::R, CMD, Command::ReadAgain),
        ] {
            assert_eq!(command_for(key, mods), Some(command));
        }
    }

    #[test]
    fn other_combinations_do_nothing() {
        for (key, mods) in [
            (Key::C, Modifiers::SHIFT),
            (Key::A, CMD.plus(Modifiers::SHIFT)),
            (Key::W, CMD),
            (Key::P, CMD),
            (Key::P, Modifiers::SHIFT),
            (Key::F, CMD | Modifiers::SHIFT),
            (Key::C, CMD),
            (Key::R, CMD | Modifiers::ALT),
            (Key::R, Modifiers::SHIFT),
            (Key::N, CMD),
            (Key::N, Modifiers::SHIFT),
            (Key::X, CMD),
            (Key::Num3, CMD),
            (Key::Num3, Modifiers::ALT),
            (Key::Z, Modifiers::CTRL),
            (Key::G, Modifiers::SHIFT),
            (Key::X, CMD | Modifiers::SHIFT),
            (Key::Enter, Modifiers::SHIFT),
            (Key::ArrowUp, CMD | Modifiers::SHIFT),
            (Key::A, CMD | Modifiers::SHIFT),
            (Key::D, Modifiers::NONE),
            (Key::D, Modifiers::SHIFT),
            (Key::D, CMD | Modifiers::SHIFT),
            (Key::D, CMD | Modifiers::ALT),
            (Key::D, Modifiers::CTRL),
        ] {
            assert_eq!(command_for(key, mods), None, "{key:?} {mods:?}");
        }
    }

    #[test]
    fn digits_are_read_from_the_physical_key() {
        let press = |key, physical_key, modifiers, repeat| Event::Key {
            key,
            physical_key,
            pressed: true,
            repeat,
            modifiers,
        };
        let none = Modifiers::NONE;
        // A French keyboard gives a quote for 3, and 3 with Shift.
        let quote = press(Key::Quote, Some(Key::Num3), none, false);
        assert_eq!(command_of(&quote), Some(Command::Rate(3)));
        let shifted = press(Key::Num3, Some(Key::Num3), Modifiers::SHIFT, false);
        assert_eq!(command_of(&shifted), Some(Command::Rate(3)));
        // A Canadian French keyboard has the question mark on 6.
        let question = press(Key::Questionmark, Some(Key::Num6), Modifiers::SHIFT, false);
        assert_eq!(command_of(&question), None);
        // Letters go by what is printed on the key.
        let z = press(Key::Z, Some(Key::W), Modifiers::NONE, false);
        assert_eq!(command_of(&z), Some(Command::ToggleZoom));
        let held = press(Key::Num6, Some(Key::Num6), none, true);
        assert_eq!(command_of(&held), None);
        let held = press(Key::ArrowRight, Some(Key::ArrowRight), none, true);
        assert_eq!(command_of(&held), go(1, 0, false));
        for (key, modifiers) in [(Key::Enter, none), (Key::ArrowUp, CMD)] {
            assert_eq!(command_of(&press(key, None, modifiers, true)), None);
        }
    }
}
