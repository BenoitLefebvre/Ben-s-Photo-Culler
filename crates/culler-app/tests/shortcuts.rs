//! The sheet with all shortcuts.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_app::quit::Quit;
use culler_xmp::Label;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Options, PointerButton, Pos2, Rect,
    TouchPhase, vec2,
};
use egui_kittest::kittest::Queryable;
use support::*;
use window::{CMD, Window};

const TITLE: &str = "Keyboard shortcuts";
const BUTTON: &str = "Keyboard shortcuts (?)";
/// Where `?` is, with Shift, on American, French and Canadian French keyboards.
/// On the last, the same key alone is for the red label.
const PLACES: [Key; 3] = [Key::Slash, Key::Comma, Key::Num6];

fn photos() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg"])
}

fn opened(fixture: &Fixture) -> Window {
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (3, 3));
    window.press(Key::ArrowRight);
    window
}

fn is_open(window: &Window) -> bool {
    window.harness.query_by_label(TITLE).is_some()
}

fn key(key: Key, physical_key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(physical_key),
        pressed,
        repeat: false,
        modifiers,
    }
}

/// For the next frame, together. `harness.event` gives each event its own.
fn add(window: &mut Window, events: impl IntoIterator<Item = Event>) {
    window.harness.input_mut().events.extend(events);
}

/// As the system sends it: the key, then the character.
fn hold_question_mark(window: &mut Window, place: Key) {
    let event = key(Key::Questionmark, place, true, Modifiers::SHIFT);
    add(window, [event, Event::Text("?".into())]);
}

fn type_question_mark(window: &mut Window, place: Key) {
    hold_question_mark(window, place);
    window.harness.step();
    let event = key(Key::Questionmark, place, false, Modifiers::SHIFT);
    window.harness.event(event);
    window.harness.run();
}

fn pointer(window: &Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
}

fn click_at(window: &mut Window, pos: Pos2) {
    window.harness.run_steps(30);
    window.harness.hover_at(pos);
    window.harness.run_steps(2);
    pointer(window, pos, true);
    window.harness.run_steps(1);
    pointer(window, pos, false);
    window.harness.run_steps(4);
}

/// All that keys and clicks could change.
fn state(window: &mut Window) -> String {
    let marks = ["a", "b", "c"].map(|name| {
        let id = window.id(name);
        let xmp = &window.app().photo(id).unwrap().xmp;
        (xmp.rating, xmp.label.clone())
    });
    let selected = window.selected();
    let app = window.app();
    format!(
        "{marks:?} {selected:?} {:?} {} {:?} {:?} {:?} {:?}",
        app.mode,
        app.is_full_screen(),
        app.look,
        app.loupe_view(),
        app.settings,
        app.focused_folder(),
    )
}

#[test]
fn a_question_mark_opens_and_closes_it_everywhere_on_every_keyboard() {
    let fixture = photos();
    let mut window = opened(&fixture);
    for key in [None, Some(Key::Space), Some(Key::F)] {
        if let Some(key) = key {
            window.press(key);
            window.harness.run_steps(8);
        }
        let before = state(&mut window);
        for place in PLACES {
            type_question_mark(&mut window, place);
            assert!(is_open(&window), "{key:?} {place:?}");
            type_question_mark(&mut window, place);
            assert!(!is_open(&window), "{key:?} {place:?}");
            assert_eq!(state(&mut window), before);
        }
    }
    assert!(window.app().is_full_screen());
}

#[test]
fn a_question_mark_in_a_text_field_is_text() {
    let fixture = photos();
    let mut window = opened(&fixture);
    window.press_with(CMD, Key::F);
    type_question_mark(&mut window, Key::Slash);
    assert!(!is_open(&window));
    // Also in the frame that opens the field.
    window.press(Key::Escape);
    window.press(Key::Escape);
    add(&mut window, [key(Key::F, Key::F, true, CMD)]);
    type_question_mark(&mut window, Key::Slash);
    assert!(!is_open(&window));
}

#[test]
fn no_other_key_does_anything_while_it_is_open() {
    let fixture = photos();
    let mut window = opened(&fixture);
    let shift = Modifiers::SHIFT;
    for mode in [Mode::Grid, Mode::Loupe] {
        if mode == Mode::Loupe {
            window.press(Key::Space);
            window.harness.run_steps(8);
        }
        let before = state(&mut window);
        type_question_mark(&mut window, Key::Slash);
        for modifiers in [Modifiers::NONE, shift, CMD, CMD | shift] {
            for &pressed in Key::ALL.iter().filter(|key| **key != Key::Escape) {
                window.harness.event(key(pressed, pressed, true, modifiers));
                window.harness.event(Event::Text("a".into()));
                window
                    .harness
                    .event(key(pressed, pressed, false, modifiers));
                window.harness.step();
            }
        }
        for event in [Event::Copy, Event::Cut, Event::Paste("a".into())] {
            window.harness.event(event);
            window.harness.step();
        }
        assert!(is_open(&window));
        // Esc closes it and does not leave the loupe.
        window.press(Key::Escape);
        assert!(!is_open(&window));
        assert_eq!(state(&mut window), before);
        assert_eq!(window.app().mode, mode);
    }
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
}

#[test]
fn keys_in_the_same_frame_count_only_before_it_opens() {
    let fixture = photos();
    let mut window = opened(&fixture);
    let digit = |digit, pressed| key(digit, digit, pressed, Modifiers::NONE);
    add(&mut window, [digit(Key::Num3, true)]);
    hold_question_mark(&mut window, Key::Slash);
    add(&mut window, [digit(Key::Num4, true)]);
    window.harness.run();
    assert!(is_open(&window));
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
    // The one that closes it takes the rest of its frame with it.
    let escape = key(Key::Escape, Key::Escape, true, Modifiers::NONE);
    add(&mut window, [escape, digit(Key::Num5, true)]);
    window.harness.run();
    assert!(!is_open(&window));
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
}

#[test]
fn holding_the_question_mark_opens_it_once() {
    let fixture = photos();
    let mut window = opened(&fixture);
    for _ in 0..4 {
        hold_question_mark(&mut window, Key::Slash);
        // The first frame of a dialog only measures it.
        window.harness.run_steps(2);
        assert!(is_open(&window));
    }
}

#[test]
fn it_does_not_matter_whether_shift_or_the_key_is_let_go_first() {
    let fixture = photos();
    let mut window = opened(&fixture);
    for is_expected in [true, false, true] {
        hold_question_mark(&mut window, Key::Comma);
        window.harness.step();
        // Without Shift, the key gives a comma.
        let event = key(Key::Comma, Key::Comma, false, Modifiers::NONE);
        window.harness.event(event);
        window.harness.run();
        assert_eq!(is_open(&window), is_expected);
    }
}

/// The key on 6 of a Canadian French keyboard goes on without Shift.
fn repeat_six(window: &mut Window) {
    for _ in 0..3 {
        let event = key(Key::Num6, Key::Num6, true, Modifiers::NONE);
        add(window, [event, Event::Text("6".into())]);
        window.harness.run_steps(2);
    }
}

fn label(window: &mut Window) -> Option<Label> {
    let id = window.id("a");
    window.app().photo(id).unwrap().xmp.label.clone()
}

/// The key still works: once more for a label, and once more to clear it.
#[track_caller]
fn check_six_labels(window: &mut Window) {
    for expected in [Some(Label::Red), None] {
        for pressed in [true, false] {
            let event = key(Key::Num6, Key::Num6, pressed, Modifiers::NONE);
            add(window, [event]);
            window.harness.run_steps(2);
        }
        assert_eq!(label(window), expected);
    }
}

#[test]
fn the_key_of_the_question_mark_sets_no_label_until_it_is_let_go() {
    let let_go = || key(Key::Num6, Key::Num6, false, Modifiers::NONE);
    for way in ["typed", "clicked", "open", "mouse"] {
        let fixture = photos();
        let mut window = opened(&fixture);
        if way == "typed" {
            type_question_mark(&mut window, Key::Num6);
        }
        if way == "mouse" {
            let at = window.cell("b.jpg").rect().right_bottom() + vec2(-1.0, 300.0);
            window.harness.hover_at(at);
            pointer(&window, at, true);
            window.harness.run_steps(2);
        }
        hold_question_mark(&mut window, Key::Num6);
        window.harness.run_steps(2);
        match way {
            "clicked" => {
                let title = window.harness.get_by_label(TITLE).rect().center();
                pointer(&window, title, true);
                pointer(&window, title, false);
            }
            "mouse" => pointer(&window, vec2(1.0, 1.0).to_pos2(), false),
            _ => {}
        }
        window.harness.run_steps(4);
        assert_eq!(is_open(&window), way == "open", "{way}");
        repeat_six(&mut window);
        assert_eq!(label(&mut window), None, "{way}");
        assert_eq!(is_open(&window), way == "open", "{way}");
        add(&mut window, [let_go()]);
        window.harness.run_steps(2);
        if way == "open" {
            window.press(Key::Escape);
        }
        check_six_labels(&mut window);
    }
}

#[test]
fn the_key_works_again_after_the_window_was_left_or_another_key_pressed() {
    let other = || key(Key::W, Key::W, true, Modifiers::NONE);
    for event in [Event::WindowFocused(false), other()] {
        let fixture = photos();
        let mut window = opened(&fixture);
        type_question_mark(&mut window, Key::Num6);
        hold_question_mark(&mut window, Key::Num6);
        window.harness.run_steps(2);
        // The release never comes.
        add(&mut window, [event]);
        window.harness.run_steps(2);
        check_six_labels(&mut window);
    }
}

#[test]
fn holding_the_key_in_a_text_field_writes() {
    let fixture = photos();
    let mut window = opened(&fixture);
    window.press_with(CMD, Key::F);
    for _ in 0..2 {
        hold_question_mark(&mut window, Key::Num6);
        window.harness.run_steps(2);
    }
    repeat_six(&mut window);
    let fields = window.harness.query_all_by_role(Role::TextInput);
    let texts: Vec<_> = fields.filter_map(|field| field.value()).collect();
    assert_eq!(texts, ["??666"]);
}

#[test]
fn a_click_closes_it_and_does_nothing_else() {
    let fixture = photos();
    let mut window = opened(&fixture);
    let cell = window.cell("b.jpg").rect().center();
    let star = window.harness.get_by_label("4 stars (4) in the details");
    let star = star.rect().center();
    let before = state(&mut window);
    for at in [cell, star] {
        type_question_mark(&mut window, Key::Slash);
        click_at(&mut window, at);
        assert!(!is_open(&window), "{at:?}");
        assert_eq!(state(&mut window), before);
    }
    // On the sheet too. In the loupe, a click would zoom.
    window.press(Key::Space);
    window.harness.run_steps(8);
    let before = state(&mut window);
    type_question_mark(&mut window, Key::Slash);
    let title = window.harness.get_by_label(TITLE).rect().center();
    click_at(&mut window, title);
    assert!(!is_open(&window));
    assert_eq!(state(&mut window), before);
}

#[test]
fn the_question_on_quitting_takes_its_place() {
    let fixture = photos();
    let mut window = opened(&fixture);
    type_question_mark(&mut window, Key::Slash);
    window.app().quit = Quit::AskFailed;
    window.harness.run_steps(3);
    assert!(!is_open(&window));
    type_question_mark(&mut window, Key::Slash);
    assert!(!is_open(&window));
    window.click("Do not quit");
    assert!(!is_open(&window));
}

#[test]
fn it_does_not_open_during_a_drag() {
    let fixture = photos();
    let mut window = opened(&fixture);
    let at = window.cell("b.jpg").rect().center();
    window.harness.hover_at(at);
    pointer(&window, at, true);
    window.harness.run_steps(2);
    type_question_mark(&mut window, Key::Slash);
    assert!(!is_open(&window));
}

#[test]
fn a_button_at_the_end_of_the_name_bar_opens_it() {
    let fixture = photos();
    let mut window = opened(&fixture);
    let button = window.harness.get_by_label(BUTTON).rect();
    assert!(button.bottom() < 52.0, "{button:?}");
    assert!((815.0..=845.0).contains(&button.right()), "{button:?}");
    let before = state(&mut window);
    click_at(&mut window, button.center());
    assert!(is_open(&window));
    click_at(&mut window, button.center());
    assert!(!is_open(&window));
    // The second half of a double click does not close it again.
    window.harness.run_steps(30);
    // Steps are longer here than the frames of a window.
    let slow = |options: &mut Options| options.input_options.max_double_click_delay = 2.0;
    window.harness.ctx.options_mut(slow);
    for _ in 0..2 {
        let click = [true, false].map(|pressed| Event::PointerButton {
            pos: button.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        add(&mut window, click);
        window.harness.run_steps(3);
    }
    assert!(is_open(&window));
    window.press(Key::Escape);
    assert_eq!(state(&mut window), before);
    window.press(Key::F);
    window.harness.run_steps(4);
    assert!(window.harness.query_by_label(BUTTON).is_none());
}

#[test]
fn all_of_it_fits_the_smallest_window() {
    let fixture = photos();
    let mut window = opened(&fixture);
    type_question_mark(&mut window, Key::Slash);
    let inside = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0)).shrink(12.0);
    for text in [
        TITLE,
        "Give 1 to 5 stars",
        "Refresh the folder",
        "Show or close this list",
    ] {
        let rect = window.harness.get_by_label(text).rect();
        assert!(inside.contains_rect(rect), "{text} {rect:?}");
    }
    for last in ["Copy the names", "Move the zoomed area"] {
        let rect = window.harness.get_by_label(last).rect();
        assert!(inside.contains_rect(rect), "{last} {rect:?}");
    }
    // Not even a part of a key is out of sight: there is nothing to scroll to.
    let title = window.harness.get_by_label(TITLE).rect();
    let middle = Pos2::new(450.0, 300.0);
    window.harness.event(Event::PointerMoved(middle));
    window.harness.step();
    window.harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -200.0),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    window.harness.run_steps(10);
    assert_eq!(window.harness.get_by_label(TITLE).rect(), title);
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_sheet() {
    let folder = std::path::PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    let fixture = photos();
    for (size, scale) in [
        ((900.0, 600.0), 1.0),
        ((900.0, 600.0), 2.0),
        ((1440.0, 900.0), 2.0),
    ] {
        let config = fixture.window_config();
        let mut window = Window::new(config, vec2(size.0, size.1), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (3, 3));
        window.press(Key::ArrowRight);
        let save = |window: &mut Window, name: &str| {
            window.harness.run_ok();
            let image = window.harness.render().unwrap();
            let name = format!("{name}-{}-{scale}x.png", size.0);
            image.save(folder.join(name)).unwrap();
        };
        save(&mut window, "button");
        type_question_mark(&mut window, Key::Slash);
        save(&mut window, "sheet");
        window.press(Key::Escape);
        window.press(Key::F);
        type_question_mark(&mut window, Key::Slash);
        save(&mut window, "full-screen");
    }
}
