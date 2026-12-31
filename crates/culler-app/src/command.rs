//! What the keys do.

use culler_xmp::Label;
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
    ToggleLabel(Label),
    /// Opens the focused photo, or returns to the grid.
    ToggleLoupe,
    /// Opens the focused folder.
    OpenFolder,
    /// Opens the folder that the open one is in.
    OpenParent,
    SelectAll,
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
    Undo,
    Redo,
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
        _ if mods.shift => return None,
        Key::X => Command::ToggleReject,
        Key::Space => Command::ToggleLoupe,
        Key::Enter => Command::OpenFolder,
        Key::Z => Command::ToggleZoom,
        Key::F => Command::ToggleFullScreen,
        Key::O => Command::ToggleLook,
        Key::A => Command::ToggleFocus,
        Key::W => Command::ToggleWarnings,
        Key::Escape => Command::Back,
        _ => return None,
    })
}

/// The commands of the keys pressed since the last frame. None while a text
/// field is in use or a menu or dialog is open. While another control has the
/// focus, the keys that would operate it are left to it.
pub fn pressed(ctx: &egui::Context) -> Vec<Command> {
    let has_dialog = ctx.memory(|memory| memory.top_modal_layer().is_some());
    if ctx.text_edit_focused() || Popup::is_any_open(ctx) || has_dialog {
        return Vec::new();
    }
    let has_control = ctx.memory(|memory| memory.focused().is_some());
    ctx.input(|input| {
        let commands = input.events.iter().filter_map(command_of);
        commands
            .filter(|command| {
                let is_for_control = matches!(
                    command,
                    Command::Move { .. }
                        | Command::ToggleLoupe
                        | Command::OpenFolder
                        | Command::Back
                );
                !(has_control && is_for_control)
            })
            .collect()
    })
}

fn command_of(event: &Event) -> Option<Command> {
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
            (Key::Space, none, Command::ToggleLoupe),
            (Key::Z, none, Command::ToggleZoom),
            (Key::F, none, Command::ToggleFullScreen),
            (Key::Escape, none, Command::Back),
            (Key::O, none, Command::ToggleLook),
            (Key::A, none, Command::ToggleFocus),
            (Key::A, Modifiers::SHIFT, Command::ZoomToFocus),
            (Key::W, none, Command::ToggleWarnings),
            (Key::Enter, none, Command::OpenFolder),
            (Key::ArrowUp, CMD, Command::OpenParent),
            (Key::A, CMD, Command::SelectAll),
            (Key::Z, CMD, Command::Undo),
            (Key::Z, CMD | shift, Command::Redo),
        ] {
            assert_eq!(command_for(key, mods), Some(command));
        }
    }

    #[test]
    fn other_combinations_do_nothing() {
        for (key, mods) in [
            (Key::C, Modifiers::NONE),
            (Key::A, CMD.plus(Modifiers::SHIFT)),
            (Key::W, CMD),
            (Key::F, CMD),
            (Key::X, CMD),
            (Key::Num3, CMD),
            (Key::Num3, Modifiers::ALT),
            (Key::Z, Modifiers::CTRL),
            (Key::X, Modifiers::SHIFT),
            (Key::Enter, Modifiers::SHIFT),
            (Key::ArrowUp, CMD | Modifiers::SHIFT),
            (Key::A, CMD | Modifiers::SHIFT),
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
