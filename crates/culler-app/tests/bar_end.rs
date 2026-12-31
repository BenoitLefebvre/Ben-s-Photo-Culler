//! The right end of the filter bar, and what the status bar says for it.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_core::{Filter, Section, Sharpness, Value};
use eframe::egui::{
    Key, Modifiers, MouseWheelSource, MouseWheelUnit, Rect, TouchPhase, accesskit::Role, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const PIN: &str = "Keep the filter when another folder is opened";
const PINNED: &str = "Clear the filter when another folder is opened";
const PLUS: &str = "Add a column";

fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

fn small(fixture: &Fixture, config: culler_app::app::Config) -> Window {
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == 5);
    window.app().settings.shows_filter = true;
    window.harness.run();
    window
}

/// The same once all is read.
fn loaded(fixture: &Fixture) -> Window {
    let mut window = small(fixture, fixture.window_config());
    window.until("the photos", |app| app.library.progress() == (5, 5));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

fn place(window: &Window, name: &str) -> Rect {
    window.harness.get_by_label(name).rect()
}

fn columns(window: &mut Window, sections: &[Section]) {
    let titles = sections.iter().map(|section| section.title().to_owned());
    window.app().settings.filter_columns = titles.collect();
    window.harness.run();
}

#[test]
fn the_pin_and_the_plus_stay_in_view_when_the_columns_scroll() {
    let fixture = five();
    let mut window = loaded(&fixture);
    columns(
        &mut window,
        &[
            Section::Edits,
            Section::FileType,
            Section::Camera,
            Section::Lens,
            Section::Iso,
            Section::Aperture,
            Section::Focal,
        ],
    );
    let (plus, pin) = (place(&window, PLUS), place(&window, PIN));
    for button in [plus, pin] {
        assert!(
            button.left() > 860.0 && button.right() <= 900.0,
            "{button:?}"
        );
    }
    assert!(pin.top() >= plus.bottom());
    assert!(place(&window, "Focal length").left() > 900.0);
    window
        .harness
        .event(eframe::egui::Event::PointerMoved(pos2(300.0, 150.0)));
    window.harness.event(eframe::egui::Event::MouseWheel {
        source: MouseWheelSource::Unknown,
        unit: MouseWheelUnit::Point,
        delta: vec2(-2000.0, 0.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    window.harness.run_steps(60);
    assert_eq!((place(&window, PLUS), place(&window, PIN)), (plus, pin));
    let last = place(&window, "Focal length");
    assert!(last.right() <= plus.left() + 1.0, "{last:?}");
}

#[test]
fn they_stand_beside_the_last_column_if_all_fit() {
    let fixture = five();
    let mut window = loaded(&fixture);
    columns(&mut window, &[Section::Edits, Section::Camera]);
    let camera = place(&window, "Camera");
    for name in [PLUS, PIN] {
        let left = place(&window, name).left();
        assert!((0.0..8.0).contains(&(left - camera.right())), "{name}");
    }
    // With no column to add, the pin stays where it was.
    columns(&mut window, &Section::ALL);
    let pin = place(&window, PIN);
    assert!(pin.right() <= 900.0);
    assert!(place(&window, PLUS).bottom() <= pin.top());
    let plus = window.harness.get_by_label(PLUS);
    assert!(plus.accesskit_node().is_disabled());
}

#[test]
fn the_pin_shows_its_state_and_leaves_the_keys_to_the_photos() {
    let fixture = five();
    let mut window = loaded(&fixture);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click(PIN);
    assert!(window.app().settings.pins_filter);
    assert_eq!(window.selected(), ["a"]);
    window.press(Key::Num2);
    assert_eq!(window.rating("a"), Some(Rating::Stars(2)));
    window.click(PINNED);
    assert!(!window.app().settings.pins_filter);
}

#[test]
fn the_x_in_the_toolbar_clears_all_that_the_one_in_the_bar_did() {
    let fixture = five();
    let mut window = loaded(&fixture);
    assert!(!has(&window, "Clear all filters"));
    assert!(!has(&window, "Clear all checks"));
    columns(&mut window, &[Section::Keywords]);
    // It hides nothing by itself, but it is a check.
    window.click("All keywords");
    assert!(!window.app().filter.is_on());
    window.click("Clear all filters");
    assert_eq!(window.app().filter, Filter::default());
    assert!(!has(&window, "Clear all filters"));
}

#[test]
fn the_status_bar_says_how_many_are_shown_and_left() {
    let fixture = five();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = small(&fixture, config);
    let status = |window: &Window| {
        let texts = window.harness.query_all_by_role(Role::Label);
        let mut texts = texts.filter(|node| {
            let value = node.accesskit_node().value().unwrap_or_default();
            value.contains(" reviewed")
        });
        let node = texts.next().unwrap();
        let controls = place(window, "Auto-advance").left();
        assert!(node.rect().right() < controls, "clear of the controls");
        node.accesskit_node().value().unwrap()
    };
    assert!(status(&window).starts_with("5 photos  ·  "));
    let camera = (Section::Camera, Value::Missing);
    window.filter_by(std::slice::from_ref(&camera));
    window.harness.run();
    let text = status(&window);
    assert!(
        text.starts_with("0 of 5 photos, 5 left to read  ·  "),
        "{text}"
    );
    let sharp = Value::Sharpness(Sharpness::Sharp);
    window.filter_by(&[camera, (Section::Sharpness, sharp)]);
    window.harness.run();
    let text = status(&window);
    assert!(
        text.starts_with("0 of 5 photos, 5 left to measure  ·  "),
        "{text}"
    );
    gate.open();
    window.until("the answers", |app| app.library.progress() == (5, 5));
    window.filter_by(&[(Section::Camera, Value::Missing)]);
    window.until_text("5 of 5 photos  ·  ");
}
