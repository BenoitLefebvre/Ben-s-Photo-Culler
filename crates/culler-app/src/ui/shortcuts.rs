//! The sheet with all shortcuts. A test compares it with the keys themselves.

use eframe::egui::{
    Color32, CornerRadius, Frame, Id, Key, Label, Layout, Margin, Modal, Modifiers, Rect, RichText,
    ScrollArea, Ui, Vec2, vec2,
};

use crate::app::CullerApp;
use crate::app::shortcuts::Drawn;
use crate::theme;
use crate::words::{cmd, own};

/// How wide a column gets at most.
const COLUMN: f32 = 384.0;
const GAP: f32 = 28.0;
const KEYS: f32 = 124.0;
const MARGIN: i8 = 20;
/// What is left of the app around it, on both sides together.
const AROUND: f32 = 16.0;

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const CMD: Modifiers = Modifiers::COMMAND;
const SHIFT_CMD: Modifiers = SHIFT.plus(CMD);

enum Keys {
    One(Modifiers, Key),
    /// From the first digit to the last.
    Digits(&'static [Key]),
    Arrows(Modifiers),
    /// Each of them alone.
    Each(Modifiers, &'static [Key]),
    /// A character, wherever it is on the keyboard.
    Typed(&'static str),
    Mouse(&'static [&'static str]),
}

struct Group {
    name: &'static str,
    lines: &'static [(Keys, &'static str)],
}

const LEFT: &[Group] = &[
    Group {
        name: "Rate",
        lines: &[
            (
                Keys::Digits(&[Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]),
                "Give 1 to 5 stars",
            ),
            (
                Keys::One(NONE, Key::Num0),
                "Clear the rating or the rejection",
            ),
            (Keys::One(NONE, Key::X), "Reject, or take that back"),
            (
                Keys::Digits(&[Key::Num6, Key::Num7, Key::Num8, Key::Num9]),
                "Label red, yellow, green or blue, again to clear",
            ),
            (Keys::One(CMD, Key::Z), "Undo"),
            (Keys::One(SHIFT_CMD, Key::Z), "Redo"),
        ],
    },
    Group {
        name: "Go through photos",
        lines: &[
            (Keys::Arrows(NONE), "Go to another photo"),
            (Keys::Arrows(SHIFT), "Select more photos"),
            (Keys::One(CMD, Key::A), "Select all photos"),
            (Keys::One(CMD, Key::D), "Unselect all photos"),
            (Keys::One(NONE, Key::N), "Next photo not reviewed"),
            (Keys::One(NONE, Key::G), "Open or close a stack"),
            (
                Keys::One(SHIFT, Key::X),
                "Keep what is selected in a stack, reject the rest",
            ),
        ],
    },
    Group {
        name: "Folders and names",
        lines: &[
            (Keys::One(NONE, Key::Enter), "Open the folder"),
            (Keys::One(CMD, Key::ArrowUp), "Go to the parent folder"),
            (Keys::One(CMD, Key::R), "Refresh the folder"),
            (Keys::One(CMD, Key::F), "Find photos by name"),
            (Keys::One(SHIFT_CMD, Key::R), "Rename the selected photos"),
            (Keys::One(SHIFT_CMD, Key::C), "Copy the names"),
            (
                Keys::One(CMD, Key::Backspace),
                "Move the selected photos to the Trash",
            ),
        ],
    },
];

const RIGHT: &[Group] = &[
    Group {
        name: "Look at a photo",
        lines: &[
            (Keys::One(NONE, Key::Space), "Show it large, or go back"),
            (Keys::One(NONE, Key::F), "Full screen"),
            (Keys::One(NONE, Key::C), "Compare 2 to 4 photos, or go back"),
            (Keys::One(NONE, Key::Z), "Zoom in or out"),
            (Keys::One(NONE, Key::A), "Mark the focus point"),
            (Keys::One(SHIFT, Key::A), "Zoom to the focus point"),
            (Keys::One(NONE, Key::W), "Mark pure white and pure black"),
            (Keys::One(NONE, Key::O), "With or without edits"),
            (
                Keys::One(NONE, Key::P),
                "Hide both side panels, or show them",
            ),
            (
                Keys::Each(CMD, &[Key::Plus, Key::Minus, Key::Num0]),
                "Larger, smaller or normal size of the app",
            ),
            (Keys::One(NONE, Key::Escape), "Back"),
            (Keys::Typed("?"), "Show or close this list"),
        ],
    },
    Group {
        name: "Mouse",
        lines: &[
            (Keys::Mouse(&["Cmd", "Click"]), "Add a photo or take it out"),
            (Keys::Mouse(&["Shift", "Click"]), "Select all up to there"),
            (
                Keys::Mouse(&["Double-click"]),
                "Show a photo large, open a folder",
            ),
            (Keys::Mouse(&["Right-click"]), "Menu of a photo or folder"),
            (
                Keys::Mouse(&["Click"]),
                "In the large photo: zoom in there, or out",
            ),
            (Keys::Mouse(&["Wheel"]), "In the large photo: zoom in steps"),
            (Keys::Mouse(&["Drag"]), "Move the zoomed photo"),
            (Keys::Mouse(&["Drag in preview"]), "Move the zoomed area"),
        ],
    },
];

pub fn show(ui: &Ui, app: &mut CullerApp) {
    let shortcuts = &mut app.shortcuts;
    if !shortcuts.is_open {
        shortcuts.drawn = None;
        return;
    }
    let frame = Frame::popup(ui.style()).inner_margin(MARGIN);
    let modal = Modal::new(Id::unique("shortcuts"))
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(150));
    let most = ui.ctx().content_rect().size() - Vec2::splat(2.0 * f32::from(MARGIN) + AROUND);
    let bar = ui.spacing().scroll.allocated_width();
    let column = COLUMN.min((most.x - bar - GAP) / 2.0).max(KEYS);
    // Else a long line may reach into the gap.
    let wraps = column < COLUMN;
    let mut area = ScrollArea::vertical().max_height(most.y);
    // It opens at its top.
    let first = shortcuts.drawn.is_none().then_some(0.0);
    if let Some(offset) = first.or(shortcuts.scroll_to.take()) {
        area = area.vertical_scroll_offset(offset);
    }
    let shown = modal.show(ui.ctx(), |ui| {
        ui.set_max_height(most.y);
        area.show(ui, |ui| {
            ui.set_width(2.0 * column + GAP);
            let title = RichText::new("Keyboard shortcuts").heading();
            ui.add(Label::new(title.color(theme::TEXT)).selectable(false));
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for groups in [LEFT, RIGHT] {
                    let size = vec2(column, 0.0);
                    ui.allocate_ui_with_layout(size, Layout::default(), |ui| {
                        ui.set_width(column);
                        ui.spacing_mut().item_spacing = vec2(4.0, 1.0);
                        groups.iter().for_each(|group| show_group(ui, group, wraps));
                    });
                }
            });
        })
    });
    let shown = shown.inner;
    let view = shown.inner_rect;
    let most = (shown.content_size.y - view.height()).max(0.0);
    let place = Rect::from_min_max(view.right_top(), view.right_bottom() + vec2(bar, 0.0));
    shortcuts.drawn = Some(Drawn {
        offset: shown.state.clamped_offset().y,
        most,
        height: view.height(),
        // As egui decides it, which rounds.
        bar: (view.height().ceil() < shown.content_size.y).then_some(place),
    });
}

fn show_group(ui: &mut Ui, group: &Group, wraps: bool) {
    ui.add_space(5.0);
    let name = RichText::new(group.name).small().color(theme::WEAK_TEXT);
    ui.add(Label::new(name).selectable(false));
    for (keys, text) in group.lines {
        ui.horizontal(|ui| {
            let size = vec2(KEYS, 20.0);
            let layout = Layout::left_to_right(eframe::egui::Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| {
                ui.set_width(KEYS);
                for cap in keys.caps() {
                    show_cap(ui, &cap);
                }
            });
            let text = Label::new(own(text)).selectable(false);
            ui.add(if wraps { text.wrap() } else { text });
        });
    }
}

fn show_cap(ui: &mut Ui, cap: &str) {
    let shown = if cap == "Cmd" { cmd() } else { cap };
    let text = Label::new(RichText::new(shown).color(theme::TEXT)).selectable(false);
    if cap == "–" {
        ui.add(text);
        return;
    }
    let frame = Frame::new()
        .fill(theme::SELECTED)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(6, 1));
    frame.show(ui, |ui| ui.add(text));
}

impl Keys {
    /// What is printed on the keys to press.
    fn caps(&self) -> Vec<String> {
        let with = |modifiers: &Modifiers, key: &str| {
            let held = [(modifiers.shift, "Shift"), (modifiers.command, "Cmd")];
            let held = held.into_iter().filter(|(is_held, _)| *is_held);
            held.map(|(_, name)| name.to_owned())
                .chain([key.to_owned()])
                .collect()
        };
        match self {
            Self::One(modifiers, key) => with(modifiers, name(*key)),
            Self::Arrows(modifiers) => with(modifiers, "Arrows"),
            Self::Each(modifiers, keys) => {
                let names: Vec<_> = keys.iter().map(|key| name(*key)).collect();
                let mut caps = with(modifiers, names[0]);
                caps.extend(names[1..].iter().map(|&name| name.to_owned()));
                caps
            }
            Self::Digits(keys) => {
                let ends = [keys.first(), keys.last()].map(|key| key.map_or("", |key| name(*key)));
                [ends[0], "–", ends[1]].map(str::to_owned).to_vec()
            }
            Self::Typed(text) => vec![(*text).to_owned()],
            Self::Mouse(caps) => caps.iter().map(|&cap| cap.to_owned()).collect(),
        }
    }
}

fn name(key: Key) -> &'static str {
    match key {
        Key::Escape => "Esc",
        Key::ArrowUp => "Up",
        Key::Plus => "+",
        Key::Minus => "-",
        key => key.name(),
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::KeyboardShortcut;
    use eframe::egui::gui_zoom::kb_shortcuts::{ZOOM_IN, ZOOM_OUT, ZOOM_RESET};

    use super::*;
    use crate::command::command_for;

    fn listed() -> Vec<(Modifiers, Key)> {
        let lines = LEFT.iter().chain(RIGHT).flat_map(|group| group.lines);
        lines
            .flat_map(|(keys, _)| match keys {
                Keys::One(modifiers, key) => vec![(*modifiers, *key)],
                Keys::Digits(keys) => keys.iter().map(|&key| (NONE, key)).collect(),
                Keys::Each(modifiers, keys) => keys.iter().map(|&key| (*modifiers, key)).collect(),
                Keys::Arrows(modifiers) => [
                    Key::ArrowLeft,
                    Key::ArrowRight,
                    Key::ArrowUp,
                    Key::ArrowDown,
                ]
                .map(|key| (*modifiers, key))
                .to_vec(),
                Keys::Typed(_) | Keys::Mouse(_) => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn every_key_with_a_command_is_listed_once_and_no_other() {
        let listed = listed();
        let digits = Key::Num0..=Key::Num9;
        let all = [
            NONE,
            SHIFT,
            CMD,
            SHIFT_CMD,
            Modifiers::ALT,
            Modifiers::CTRL,
            CMD.plus(Modifiers::ALT),
        ];
        for modifiers in all {
            for &key in Key::ALL {
                let count = listed
                    .iter()
                    .filter(|line| **line == (modifiers, key))
                    .count();
                let command = command_for(key, modifiers);
                // French keyboards need Shift for these, so it changes nothing.
                if modifiers == SHIFT && digits.contains(&key) {
                    assert_eq!(command, command_for(key, NONE), "{key:?}");
                    assert_eq!(count, 0, "{key:?}");
                    continue;
                }
                // These are no commands, as they work everywhere.
                let sizes = [ZOOM_IN, ZOOM_OUT, ZOOM_RESET];
                let is_size = sizes.contains(&KeyboardShortcut::new(modifiers, key));
                let expected = usize::from(command.is_some() || is_size);
                assert_eq!(count, expected, "{modifiers:?} {key:?}");
            }
        }
    }

    #[test]
    fn the_keys_are_written_as_they_are_pressed() {
        let caps = |keys: Keys| keys.caps().join(" ");
        assert_eq!(caps(Keys::One(SHIFT_CMD, Key::Z)), "Shift Cmd Z");
        assert_eq!(caps(Keys::One(CMD, Key::ArrowUp)), "Cmd Up");
        assert_eq!(caps(Keys::Digits(&[Key::Num6, Key::Num9])), "6 – 9");
        assert_eq!(caps(Keys::Arrows(SHIFT)), "Shift Arrows");
    }

    #[test]
    fn the_readme_has_the_same_keys() {
        let readme = include_str!("../../../../README.md");
        let (_, section) = readme.split_once("\n## Keys\n").unwrap();
        let rows = section.split("\n## ").next().unwrap().lines();
        let rows = rows.filter_map(|line| line.strip_prefix("| ")).skip(1);
        // There, "+" stands between keys, and is a key only in backticks.
        let in_readme = rows.map(|row| {
            let keys = row.split(" | ").next().unwrap().split_whitespace();
            let keys = keys.filter(|key| *key != "+").map(|key| match key {
                "to" => "–",
                key => key.trim_matches('`'),
            });
            keys.collect::<Vec<_>>().join(" ").to_lowercase()
        });
        let lines = LEFT.iter().chain(RIGHT).flat_map(|group| group.lines);
        let in_app = lines.map(|(keys, _)| keys.caps().join(" ").to_lowercase());
        let [mut in_readme, mut in_app]: [Vec<_>; 2] = [in_readme.collect(), in_app.collect()];
        in_readme.sort();
        in_app.sort();
        assert_eq!(in_readme, in_app);
    }
}
