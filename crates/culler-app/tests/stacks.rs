//! Bursts in the window: what a stack shows, and what keys and clicks change.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{CullerApp, Mode};
use culler_core::{Section, SortKey, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{
    self, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, OutputCommand, TouchPhase, pos2,
    vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const SHIFT: Modifiers = Modifiers::SHIFT;
const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));
const REJECTED: Option<Rating> = Some(Rating::Rejected);
const OPEN_ALL: &str = "Open all stacks";
const CLOSE_ALL: &str = "Close all stacks";

fn photo_at(fixture: &Fixture, name: &str, exif: &Exif) -> PathBuf {
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    let path = fixture.path(&format!("{name}.jpg"));
    fs::write(&path, jpeg(&image, Some(exif.bytes()))).unwrap();
    path
}

fn rated(fixture: &Fixture, name: &str, stars: i32) {
    let xmp = sidecar(&format!(r#"xmp:Rating="{stars}""#));
    fixture.write(&format!("{name}.xmp"), xmp);
}

/// Photos of one camera, each at so many milliseconds.
fn taken(photos: &[(&str, u32)]) -> Fixture {
    let fixture = Fixture::new();
    for &(name, millis) in photos {
        photo_at(&fixture, name, &Exif::at(millis));
    }
    fixture
}

/// `a`, a burst of `b`, `c` and `d`, then `e`, and a burst of `f` and `g`.
fn two_bursts() -> Fixture {
    taken(&[
        ("a", 0),
        ("b", 5_000),
        ("c", 5_200),
        ("d", 5_400),
        ("e", 9_000),
        ("f", 12_000),
        ("g", 12_300),
    ])
}

#[track_caller]
fn loaded(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.window();
    until_loaded(&mut window, count);
    window
}

#[track_caller]
fn until_loaded(window: &mut Window, count: usize) {
    let is_loaded = |app: &mut CullerApp| {
        app.library.progress() == (count, count)
            && app
                .library
                .photos()
                .iter()
                .all(|photo| app.library.is_read(photo.id))
    };
    window.until("the photos", is_loaded);
    until_sorted(window);
}

/// Lets the grid take in what has changed.
fn until_sorted(window: &mut Window) {
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
}

/// Clicks the photo called `name`, whatever its cell says besides.
#[track_caller]
fn click(window: &mut Window, name: &str, modifiers: Modifiers) {
    let label = cell_label(window, name);
    window.click_cell(&label, modifiers);
}

/// All that the cell of `name` says.
#[track_caller]
fn cell_label(window: &Window, name: &str) -> String {
    let cells = window.harness.get_all_by_role(Role::ListBoxOption);
    let labels = cells.filter_map(|cell| cell.accesskit_node().label());
    let mut labels = labels.filter(|label| label.starts_with(&format!("{name}.jpg")));
    labels
        .next()
        .unwrap_or_else(|| panic!("no cell for {name}"))
}

fn focused(window: &mut Window) -> Option<String> {
    let app = window.app();
    let id = app.selection.focused()?;
    let name = app.photo(id)?.primary.file_stem()?.to_string_lossy();
    Some(name.into_owned())
}

/// Ratings of the photos with these names.
fn ratings<const N: usize>(window: &mut Window, names: [&str; N]) -> [Option<Rating>; N] {
    names.map(|name| {
        window
            .rating(name)
            .filter(|rating| *rating != Rating::Stars(0))
    })
}

/// Clicks the number of the stack that shows `name`.
#[track_caller]
fn click_number(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    let label = {
        let buttons = window.harness.get_all_by_role(Role::Button);
        let labels = buttons.filter_map(|button| button.accesskit_node().label());
        let end = format!("“{name}.jpg”");
        let mut labels = labels.filter(|label| label.contains("stack") && label.ends_with(&end));
        labels
            .next()
            .unwrap_or_else(|| panic!("no number on {name}"))
    };
    window.click(&label);
}

#[test]
fn photos_within_half_a_second_of_the_one_before_are_one_cell() {
    let fixture = taken(&[("a", 0), ("b", 400), ("c", 800), ("d", 1_400), ("e", 1_800)]);
    let mut window = loaded(&fixture, 5);
    assert_eq!(window.shown(), ["a", "d"]);
    let label = cell_label(&window, "a");
    assert_eq!(label, "a.jpg, closed stack of 3 photos");
    // The bottom of the window counts photos, not cells.
    window.until_text("5 photos");
    window.harness.get_by_label_contains("2 stacks");
}

#[test]
fn other_cameras_and_times_without_a_fraction_do_not_stack() {
    let fixture = Fixture::new();
    let at = Exif::at;
    photo_at(&fixture, "a", &at(0));
    photo_at(&fixture, "b", &at(100).model("Other"));
    photo_at(&fixture, "c", &at(200).serial("7001"));
    photo_at(&fixture, "d", &at(300).serial("7002"));
    photo_at(&fixture, "e", &at(5_000).without_fraction());
    photo_at(&fixture, "f", &at(5_000).without_fraction());
    // Two of one body among the others.
    photo_at(&fixture, "g", &at(400).serial("7001"));
    let mut window = loaded(&fixture, 7);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    click(&mut window, "c", Modifiers::NONE);
    let numbers = window.harness.query_all_by_label_contains("700");
    assert_eq!(numbers.count(), 0, "serial numbers are never shown");
}

#[test]
fn a_key_changes_only_the_photo_that_a_closed_stack_shows() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::Num3);
    window.press(Key::Num6);
    assert_eq!(
        ratings(&mut window, ["b", "c", "d"]),
        [STARS(3), None, None]
    );
    window.press(Key::X);
    assert_eq!(
        ratings(&mut window, ["b", "c", "d"]),
        [REJECTED, None, None]
    );
    let label_of = |window: &mut Window, name| {
        let id = window.id(name);
        window.app().photo(id).unwrap().xmp.label.clone()
    };
    assert_eq!(label_of(&mut window, "b"), Some(Label::Red));
    assert_eq!(label_of(&mut window, "c"), None);
    // Everything that is highlighted, and no more.
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), ["a", "b", "e", "f"]);
    window
        .harness
        .get_by_label_contains("4 selected, not the 3 hidden in their stacks");
    window.press(Key::Num2);
    let all = ["a", "b", "c", "d", "e", "f", "g"];
    let two = STARS(2);
    assert_eq!(
        ratings(&mut window, all),
        [two, two, None, None, two, two, None]
    );
}

#[test]
fn a_star_on_a_closed_stack_says_what_it_changes_and_changes_only_that() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let label = cell_label(&window, "b");
    window.click_mark(&label, "4 stars for the photo shown (4)");
    let names = ["b", "c", "d"];
    assert_eq!(ratings(&mut window, names), [STARS(4), None, None]);
    let label = cell_label(&window, "b");
    window.click_mark(&label, "Reject the photo shown (X)");
    assert_eq!(ratings(&mut window, names), [REJECTED, None, None]);
    // One on its own needs no such words.
    window.click_mark("a.jpg", "4 stars (4)");
    assert_eq!(window.rating("a"), STARS(4));
}

#[test]
fn a_closed_stack_shows_the_best_rated_photo() {
    let fixture = two_bursts();
    rated(&fixture, "c", 2);
    rated(&fixture, "d", 4);
    rated(&fixture, "f", -1);
    let mut window = loaded(&fixture, 7);
    assert_eq!(window.shown(), ["a", "d", "e", "g"]);
}

#[test]
fn a_closed_stack_keeps_its_photo_until_the_selection_moves() {
    let fixture = two_bursts();
    rated(&fixture, "b", 3);
    rated(&fixture, "c", 2);
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    // Not even the second best, now that this one is worse.
    window.press(Key::Num1);
    window.harness.run_steps(40);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    window.press(Key::Num5);
    window.press(Key::Num1);
    assert_eq!(ratings(&mut window, ["b", "c"]), [STARS(1), STARS(2)]);
    // Nor when another program rates one that is hidden.
    rated(&fixture, "d", 5);
    window.app().library.refocused();
    window.until("the other rating", |app| {
        let mut photos = app.library.photos().iter();
        photos.any(|photo| photo.xmp.rating == STARS(5))
    });
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    assert_eq!(focused(&mut window).as_deref(), Some("b"));
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["a", "d", "e", "f"]);
    assert_eq!(focused(&mut window).as_deref(), Some("e"));
}

#[test]
fn other_stacks_too_keep_their_photos_until_the_selection_moves() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "e", Modifiers::NONE);
    rated(&fixture, "d", 5);
    window.app().library.refocused();
    window.until("the other rating", |app| {
        let mut photos = app.library.photos().iter();
        photos.any(|photo| photo.xmp.rating == STARS(5))
    });
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["a", "d", "e", "f"]);
}

#[test]
fn a_photo_just_taken_out_of_the_selection_stays_in_its_place() {
    let fixture = two_bursts();
    rated(&fixture, "b", 3);
    rated(&fixture, "c", 2);
    let mut window = loaded(&fixture, 7);
    click(&mut window, "e", Modifiers::NONE);
    click(&mut window, "b", CMD);
    window.press(Key::Num1);
    click(&mut window, "b", CMD);
    window.harness.run_steps(40);
    assert_eq!(window.selected(), ["e"]);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
}

#[test]
fn a_stack_closes_on_what_is_selected_in_it() {
    let fixture = two_bursts();
    rated(&fixture, "c", 3);
    let mut window = loaded(&fixture, 7);
    click_number(&mut window, "c");
    click(&mut window, "b", Modifiers::NONE);
    click(&mut window, "e", CMD);
    click_number(&mut window, "d");
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    assert_eq!(window.selected(), ["b", "e"]);
}

#[test]
fn a_long_stack_closed_from_its_end_stays_in_view() {
    let fixture = Fixture::new();
    for number in 0..60 {
        photo_at(&fixture, &format!("p{number:03}"), &Exif::at(number * 100));
        let single = Exif::at(60_000 + number * 1_000);
        photo_at(&fixture, &format!("z{number:03}"), &single);
    }
    let mut window = loaded(&fixture, 120);
    // Without a focus, which would be kept in view.
    click_number(&mut window, "p000");
    window.harness.hover_at(pos2(600.0, 400.0));
    window.harness.event(Event::MouseWheel {
        source: MouseWheelSource::Unknown,
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -2_500.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    window.harness.run_ok();
    let first = window.harness.query_by_label_contains("p000.jpg");
    assert!(first.is_none(), "scrolled away");
    let numbers = window
        .harness
        .query_all_by_label_contains("Close the stack");
    let mut numbers: Vec<_> = numbers
        .filter_map(|number| number.accesskit_node().label())
        .collect();
    let middle = numbers.swap_remove(numbers.len() / 2);
    window.click(&middle);
    assert_eq!(window.shown().len(), 61);
    let label = cell_label(&window, "p000");
    let place = window.cell(&label).rect();
    assert!(place.top() > 126.0 && place.bottom() < 780.0, "{place:?}");
}

#[test]
fn selected_stacks_keep_their_photos_while_the_selection_grows() {
    let fixture = two_bursts();
    rated(&fixture, "b", 3);
    rated(&fixture, "c", 2);
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::Num1);
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(window.selected(), ["b", "e"]);
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(window.selected(), ["b", "e", "f"]);
}

#[test]
fn g_opens_and_closes_the_stack_with_the_focus() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::G);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    assert_eq!(window.selected(), ["b"], "opening selects nothing more");
    assert_eq!(
        cell_label(&window, "c"),
        "c.jpg, photo 2 of 3 in an open stack"
    );
    // The photo in use stays in use, though another one is the first.
    window.press(Key::ArrowRight);
    window.press(Key::G);
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    assert_eq!(window.selected(), ["c"]);
    window.press(Key::Num4);
    assert_eq!(
        ratings(&mut window, ["b", "c", "d"]),
        [None, STARS(4), None]
    );
    window.press(Key::ArrowRight);
    window.press(Key::G);
    window.until_text("This photo is not in a stack");
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
}

#[test]
fn closing_leaves_only_the_photo_shown_selected() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::G);
    window.press_with(SHIFT, Key::ArrowRight);
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(window.selected(), ["b", "c", "d"]);
    window.press(Key::G);
    assert_eq!(window.selected(), ["d"]);
    window.press(Key::Num5);
    assert_eq!(
        ratings(&mut window, ["b", "c", "d"]),
        [None, None, STARS(5)]
    );
}

#[test]
fn a_click_on_the_number_opens_and_closes() {
    let fixture = two_bursts();
    rated(&fixture, "c", 3);
    let mut window = loaded(&fixture, 7);
    click(&mut window, "a", Modifiers::NONE);
    click_number(&mut window, "c");
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    assert_eq!(window.selected(), ["a"], "the selection stays");
    // On any photo of it. Then the best one is shown again.
    click_number(&mut window, "d");
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    assert_eq!(window.selected(), ["a"]);
}

#[test]
fn a_double_click_on_the_number_does_nothing_to_the_photo_that_comes_there() {
    let fixture = two_bursts();
    rated(&fixture, "d", 3);
    let mut window = loaded(&fixture, 7);
    double_click_number(&mut window, "d");
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    // Here one without a number comes in its place.
    double_click_number(&mut window, "c");
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.shown(), ["a", "d", "e", "f"]);
    assert_eq!(ratings(&mut window, ["a", "b", "c", "e"]), [None; 4]);
}

fn double_click_number(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    let label = format!("“{name}.jpg”");
    let number = window.harness.get_by_label_contains(&label).rect().center();
    window.harness.hover_at(number);
    window.harness.step();
    // Steps are longer here than the frames of a window.
    let slow = |options: &mut egui::Options| {
        options.input_options.max_double_click_delay = 2.0;
    };
    window.harness.ctx.options_mut(slow);
    for _ in 0..2 {
        for pressed in [true, false] {
            let press = Event::PointerButton {
                pos: number,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            window.harness.input_mut().events.push(press);
        }
        window.harness.run_steps(3);
    }
    window.harness.run_steps(20);
}

#[test]
fn a_button_opens_and_closes_all() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    window.click(OPEN_ALL);
    let all = ["a", "b", "c", "d", "e", "f", "g"];
    assert_eq!(window.shown(), all);
    window.click(CLOSE_ALL);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    // With some open, it opens the rest.
    click_number(&mut window, "f");
    window.click(OPEN_ALL);
    assert_eq!(window.shown(), all);
    // A key goes to the photos after that, not to the button.
    window.press(Key::ArrowRight);
    assert_eq!(focused(&mut window).as_deref(), Some("a"));
}

#[test]
fn keep_the_selected_rejects_the_rest_of_the_open_stack_only() {
    let fixture = two_bursts();
    rated(&fixture, "d", 2);
    let mut window = loaded(&fixture, 7);
    click_number(&mut window, "d");
    click_number(&mut window, "f");
    click(&mut window, "b", Modifiers::NONE);
    click(&mut window, "c", CMD);
    window.press(Key::Num1);
    window.press_with(SHIFT, Key::X);
    let all = ["a", "b", "c", "d", "e", "f", "g"];
    let after = [None, STARS(1), STARS(1), REJECTED, None, None, None];
    assert_eq!(ratings(&mut window, all), after);
    window.until_text("Rejected 1 photo of this stack and kept 2");
    assert_eq!(window.selected(), ["b", "c"]);
    window.press_with(CMD, Key::Z);
    let before = [None, STARS(1), STARS(1), STARS(2), None, None, None];
    assert_eq!(ratings(&mut window, all), before, "in one step");
}

#[test]
fn keep_the_selected_is_undone_at_once_for_many() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click_number(&mut window, "b");
    click(&mut window, "c", Modifiers::NONE);
    window.press_with(SHIFT, Key::X);
    let names = ["b", "c", "d"];
    assert_eq!(ratings(&mut window, names), [REJECTED, None, REJECTED]);
    window.press_with(CMD, Key::Z);
    assert_eq!(ratings(&mut window, names), [None; 3]);
}

#[test]
fn keep_the_selected_does_nothing_where_the_rest_is_out_of_sight() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let all = ["a", "b", "c", "d", "e", "f", "g"];
    click(&mut window, "b", Modifiers::NONE);
    window.press_with(SHIFT, Key::X);
    window.until_text("Open the stack first");
    assert_eq!(ratings(&mut window, all), [None; 7]);
    click(&mut window, "a", Modifiers::NONE);
    window.press_with(SHIFT, Key::X);
    window.until_text("This photo is not in a stack");
    // In the loupe, the others are not on screen.
    click_number(&mut window, "b");
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::Space);
    window.press_with(SHIFT, Key::X);
    window.until_text("Return to the gallery");
    assert_eq!(ratings(&mut window, all), [None; 7]);
    // With all of them selected there is no rest.
    window.press(Key::Space);
    window.press_with(SHIFT, Key::ArrowRight);
    window.press_with(SHIFT, Key::ArrowRight);
    window.press_with(SHIFT, Key::X);
    window.until_text("The whole stack is selected");
    assert_eq!(ratings(&mut window, all), [None; 7]);
}

/// All in one frame. Otherwise each event gets one of its own here.
fn press_at_once(window: &mut Window, keys: &[(Modifiers, Key)]) {
    for &(modifiers, key) in keys {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
        }
    }
    window.harness.step();
    window.harness.run();
}

#[test]
fn keep_the_selected_spares_photos_that_have_just_joined() {
    let fixture = taken(&[("a", 0), ("b", 300), ("c", 1_300)]);
    let mut window = loaded(&fixture, 3);
    click(&mut window, "a", Modifiers::NONE);
    window.press(Key::G);
    // The key was pressed when c was not seen in the stack.
    window.app().settings.stack_gap = 2.0;
    press_at_once(&mut window, &[(SHIFT, Key::X)]);
    assert_eq!(window.shown(), ["a", "b", "c"]);
    assert_eq!(ratings(&mut window, ["a", "b", "c"]), [None; 3]);
    window.until_text("This stack has just changed");
    // Nor was it, if both keys came at once.
    window.press(Key::G);
    assert_eq!(window.shown(), ["a"]);
    press_at_once(&mut window, &[(Modifiers::NONE, Key::G), (SHIFT, Key::X)]);
    assert_eq!(window.shown(), ["a", "b", "c"]);
    assert_eq!(ratings(&mut window, ["a", "b", "c"]), [None; 3]);
    window.press_with(SHIFT, Key::X);
    let after = [None, REJECTED, REJECTED];
    assert_eq!(ratings(&mut window, ["a", "b", "c"]), after);
}

#[test]
fn the_rejected_rest_stays_until_the_focus_moves() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let mut filter = culler_core::Filter::default();
    filter.toggle(Section::Ratings, Value::Missing);
    window.app().set_filter(filter);
    window.harness.run();
    click_number(&mut window, "b");
    click(&mut window, "c", Modifiers::NONE);
    window.press_with(SHIFT, Key::X);
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
}

#[test]
fn stacks_are_made_of_what_the_filter_leaves() {
    let fixture = taken(&[("a", 0), ("b", 400), ("c", 800), ("d", 1_200)]);
    for (name, stars) in [("a", 5), ("b", 1), ("c", 5), ("d", 5)] {
        rated(&fixture, name, stars);
    }
    let mut window = loaded(&fixture, 4);
    assert_eq!(window.shown(), ["a"]);
    let five = (Section::Ratings, Value::Stars(5));
    window.filter_by(&[five]);
    window.harness.run();
    // Without b, a is 0.8 s from c.
    assert_eq!(window.shown(), ["a", "c"]);
    assert_eq!(
        cell_label(&window, "c"),
        "c.jpg, 5 stars, closed stack of 2 photos"
    );
    window.harness.get_by_label_contains("3 of 4 photos");
    // The one filtered out is no part of it.
    click(&mut window, "c", Modifiers::NONE);
    window.press(Key::G);
    window.press_with(SHIFT, Key::X);
    let after = [STARS(5), STARS(1), STARS(5), REJECTED];
    assert_eq!(ratings(&mut window, ["a", "b", "c", "d"]), after);
}

#[test]
fn the_filter_counts_photos_not_cells() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let unrated = (Section::Ratings, Value::Missing);
    window.filter_by(&[unrated]);
    window.until_text("7 of 7 photos");
}

#[test]
fn a_photo_that_comes_later_joins_without_taking_the_focus() {
    let fixture = taken(&[("b", 5_200), ("e", 9_000)]);
    let mut window = loaded(&fixture, 2);
    click(&mut window, "b", Modifiers::NONE);
    // Earlier and better.
    rated(&fixture, "a", 5);
    photo_at(&fixture, "a", &Exif::at(5_000));
    window.app().library.refocused();
    window.until("the new photo", |app| app.library.progress() == (3, 3));
    window.until("the stack", |app| app.selection.visible().len() == 2);
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["b", "e"]);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(cell_label(&window, "b"), "b.jpg, closed stack of 2 photos");
    window.press(Key::Num1);
    assert_eq!(ratings(&mut window, ["a", "b"]), [STARS(5), STARS(1)]);
}

#[test]
fn times_that_are_read_later_make_stacks_around_the_focus() {
    let fixture = two_bursts();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 7);
    click(&mut window, "c", Modifiers::NONE);
    gate.open();
    window.until("the stacks", |app| app.selection.visible().len() == 4);
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    assert_eq!(window.selected(), ["c"]);
}

/// All of b, c and d are still selected and in sight, and a key changes them.
#[track_caller]
fn assert_still_selected(window: &mut Window) {
    until_sorted(window);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    assert_eq!(window.selected(), ["b", "c", "d"]);
    window.press(Key::Num1);
    let all = ["a", "b", "c", "d", "e", "f", "g"];
    let one = STARS(1);
    let after = [None, one, one, one, None, None, None];
    assert_eq!(ratings(window, all), after);
}

/// Selects b, c and d, which are cells of their own.
#[track_caller]
fn select_three(window: &mut Window) {
    click(window, "b", Modifiers::NONE);
    click(window, "c", CMD);
    click(window, "d", CMD);
    assert_eq!(window.selected(), ["b", "c", "d"]);
}

#[test]
fn times_that_are_read_later_leave_the_selected_photos_selected() {
    let fixture = two_bursts();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 7);
    select_three(&mut window);
    gate.open();
    window.until("the stacks", |app| app.selection.visible().len() == 6);
    assert_still_selected(&mut window);
}

#[test]
fn turning_stacks_on_leaves_the_selected_photos_selected() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    window.app().settings.stacks = false;
    window.harness.run_steps(3);
    select_three(&mut window);
    window.app().settings.stacks = true;
    window.harness.run_steps(3);
    assert_still_selected(&mut window);
}

#[test]
fn a_larger_gap_joins_selected_photos_without_hiding_any() {
    let fixture = taken(&[("a", 0), ("b", 300), ("c", 1_300), ("d", 2_300)]);
    let mut window = loaded(&fixture, 4);
    assert_eq!(window.shown(), ["a", "c", "d"]);
    click(&mut window, "a", Modifiers::NONE);
    click(&mut window, "c", CMD);
    window.app().settings.stack_gap = 1.0;
    window.harness.run_steps(3);
    assert_eq!(window.shown(), ["a", "b", "c", "d"]);
    assert_eq!(window.selected(), ["a", "c"]);
}

#[test]
fn going_back_to_the_capture_time_leaves_the_selected_photos_selected() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let sort_by = |window: &mut Window, key| {
        window.app().sort.key = key;
        window.app().set_filter(culler_core::Filter::default());
        window.harness.run();
    };
    sort_by(&mut window, SortKey::Name);
    select_three(&mut window);
    sort_by(&mut window, SortKey::Captured);
    assert_still_selected(&mut window);
}

#[test]
fn a_photo_that_comes_later_joins_two_selected_ones_without_hiding_any() {
    let fixture = taken(&[("b", 5_000), ("d", 5_800), ("e", 9_000)]);
    let mut window = loaded(&fixture, 3);
    click(&mut window, "b", Modifiers::NONE);
    click(&mut window, "d", CMD);
    photo_at(&fixture, "c", &Exif::at(5_400));
    window.app().library.refocused();
    window.until("the new photo", |app| app.library.progress() == (4, 4));
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["b", "c", "d", "e"]);
    assert_eq!(
        cell_label(&window, "c"),
        "c.jpg, photo 2 of 3 in an open stack"
    );
    assert_eq!(window.selected(), ["b", "d"], "the new one is not selected");
}

#[test]
fn a_selected_photo_that_joins_a_closed_stack_is_the_one_shown() {
    let fixture = taken(&[("a", 0), ("b", 300), ("c", 1_300), ("e", 9_000)]);
    rated(&fixture, "a", 5);
    let mut window = loaded(&fixture, 4);
    click(&mut window, "c", Modifiers::NONE);
    click(&mut window, "e", CMD);
    window.app().settings.stack_gap = 1.0;
    window.harness.run_steps(3);
    assert_eq!(window.shown(), ["c", "e"]);
    assert_eq!(window.selected(), ["c", "e"]);
}

#[test]
fn the_focus_stays_in_a_stack_when_its_photo_goes() {
    let fixture = two_bursts();
    rated(&fixture, "c", 5);
    rated(&fixture, "d", 3);
    let mut window = loaded(&fixture, 7);
    click(&mut window, "c", Modifiers::NONE);
    fs::remove_file(fixture.path("c.jpg")).unwrap();
    window.app().library.refocused();
    window.until("the photo to go", |app| app.library.photos().len() == 6);
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["a", "d", "e", "f"]);
    assert_eq!(window.selected(), ["d"]);
    assert_eq!(focused(&mut window).as_deref(), Some("d"));
    // The same if a filter drops it, here even with only one photo left.
    window.filter_by(&[(Section::Ratings, Value::Missing)]);
    window.harness.run();
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn arrows_go_from_cell_to_cell() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let walk = |window: &mut Window, count| -> Vec<String> {
        let mut seen = Vec::new();
        for _ in 0..count {
            window.press(Key::ArrowRight);
            seen.extend(focused(window));
        }
        seen
    };
    assert_eq!(walk(&mut window, 5), ["a", "b", "e", "f", "f"]);
    window.press(Key::ArrowLeft);
    window.press_with(SHIFT, Key::ArrowLeft);
    assert_eq!(window.selected(), ["b", "e"]);
    window.press(Key::ArrowLeft);
    window.press(Key::ArrowRight);
    window.press(Key::G);
    assert_eq!(walk(&mut window, 4), ["c", "d", "e", "f"]);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), ["a", "b", "c", "d", "e", "f"]);
}

#[test]
fn auto_advance_passes_a_closed_stack_and_goes_through_an_open_one() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    window.app().settings.auto_advance = true;
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::Num3);
    assert_eq!(focused(&mut window).as_deref(), Some("e"));
    window.press(Key::ArrowLeft);
    window.press(Key::G);
    window.press(Key::Num1);
    window.press(Key::Num2);
    window.press(Key::Num3);
    assert_eq!(focused(&mut window).as_deref(), Some("e"));
    let after = [STARS(1), STARS(2), STARS(3)];
    assert_eq!(ratings(&mut window, ["b", "c", "d"]), after);
}

#[test]
fn a_burst_of_112_is_one_cell() {
    let fixture = Fixture::new();
    for number in 0..112 {
        photo_at(&fixture, &format!("p{number:03}"), &Exif::at(number * 100));
    }
    photo_at(&fixture, "z", &Exif::at(60_000));
    let mut window = loaded(&fixture, 113);
    assert_eq!(window.shown(), ["p000", "z"]);
    click(&mut window, "p000", Modifiers::NONE);
    window.press(Key::Num3);
    window.press(Key::G);
    assert_eq!(window.shown().len(), 113);
    let others = |window: &mut Window, rating| {
        let photos = window.app().library.photos().iter();
        let is_it = |photo: &&Photo| photo.xmp.rating == rating;
        photos.filter(is_it).count()
    };
    assert_eq!(others(&mut window, STARS(3)), 1);
    // Closed from far down, its cell is in view.
    for _ in 0..40 {
        window.press(Key::ArrowDown);
    }
    window.press(Key::ArrowRight);
    assert_eq!(focused(&mut window).as_deref(), Some("z"));
    click_number(&mut window, "p111");
    assert_eq!(window.shown(), ["p000", "z"]);
    cell_label(&window, "p000");
    click(&mut window, "p000", Modifiers::NONE);
    window.press(Key::G);
    window.press_with(SHIFT, Key::X);
    assert_eq!(others(&mut window, REJECTED), 111);
    window.press_with(CMD, Key::Z);
    assert_eq!(others(&mut window, REJECTED), 0);
}

#[test]
fn stacks_need_the_order_by_capture_time() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    window.app().sort.descending = true;
    window.app().set_filter(culler_core::Filter::default());
    window.harness.run();
    assert_eq!(window.shown(), ["g", "e", "d", "a"]);
    window.app().sort.key = SortKey::Name;
    window.app().set_filter(culler_core::Filter::default());
    window.harness.run();
    assert_eq!(window.shown(), ["g", "f", "e", "d", "c", "b", "a"]);
    click(&mut window, "c", Modifiers::NONE);
    window.press(Key::G);
    window.until_text("Stacks need the order by capture time");
}

#[test]
fn stacks_can_be_turned_off_and_have_another_gap() {
    let fixture = taken(&[("a", 0), ("b", 250), ("c", 1_250), ("d", 5_000)]);
    let mut window = loaded(&fixture, 4);
    assert_eq!(window.shown(), ["a", "c", "d"]);
    window.click("Options for stacks");
    window.click("Stack bursts");
    assert!(!window.app().settings.stacks);
    assert_eq!(window.shown(), ["a", "b", "c", "d"]);
    window.click("Stack bursts");
    assert_eq!(window.shown(), ["a", "c", "d"]);
    window.app().settings.stack_gap = 2.0;
    window.harness.run_steps(3);
    assert_eq!(window.shown(), ["a", "d"]);
    window.app().settings.stack_gap = 0.2;
    window.harness.run_steps(3);
    assert_eq!(window.shown(), ["a", "b", "c", "d"]);
    let name = "Longest pause within a stack";
    window.harness.get_by_role_and_label(Role::Slider, name);
}

/// Where each button at the top is, whatever it says.
fn toolbar(window: &Window) -> Vec<egui::Rect> {
    let roles = [Role::CheckBox, Role::Button, Role::ComboBox].into_iter();
    let nodes = roles.flat_map(|role| window.harness.query_all_by_role(role));
    let mut places: Vec<_> = nodes.map(|node| node.rect()).collect();
    // The toolbar is below the name bar, which is 52 points high.
    places.retain(|rect| (52.0..72.0).contains(&rect.top()));
    places.sort_by(|a, b| a.left().total_cmp(&b.left()));
    places
}

#[test]
fn nothing_in_the_toolbar_moves_for_the_stacks() {
    for (width, count) in [(900.0, 21), (999.0, 21), (1000.0, 23), (1440.0, 23)] {
        let fixture = two_bursts();
        let mut window = Window::new(fixture.window_config(), vec2(width, 1200.0), 1.0);
        window.app().settings.thumbnail_size = 130.0;
        window.app().open(fixture.folder.path().to_owned());
        window.harness.step();
        let empty = toolbar(&window);
        assert_eq!(empty.len(), count, "at {width}");
        window.until("the stacks", |app| app.selection.visible().len() == 4);
        window.harness.run();
        assert_eq!(toolbar(&window), empty, "at {width}, closed");
        click_number(&mut window, "b");
        assert_eq!(toolbar(&window), empty, "at {width}, one open");
        click_number(&mut window, "f");
        assert_eq!(toolbar(&window), empty, "at {width}, all open");
        window.app().settings.stacks = false;
        window.harness.run_steps(3);
        assert_eq!(toolbar(&window), empty, "at {width}, off");
        // The second of all: wider where there is room for five digits below it.
        let has_room = empty[1].width() > 30.0;
        assert_eq!(has_room, width == 1440.0, "{:?}", empty[1]);
    }
}

#[test]
fn a_narrow_window_has_all_in_one_menu() {
    let fixture = two_bursts();
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the stacks", |app| app.selection.visible().len() == 4);
    assert!(window.harness.query_by_label(OPEN_ALL).is_none());
    window.click("Options for stacks");
    window.click(OPEN_ALL);
    assert_eq!(window.shown().len(), 7);
    window.click(CLOSE_ALL);
    assert_eq!(window.shown().len(), 4);
    window.click("Stack bursts");
    assert_eq!(window.shown().len(), 7);
}

#[test]
fn the_click_that_closes_a_menu_opens_no_stack() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    window.click("Options for stacks");
    window.click(OPEN_ALL);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    window.click(OPEN_ALL);
    assert_eq!(window.shown().len(), 7);
    window.click("Options for stacks");
    window.click("Close the stack of 3 at “b.jpg”");
    assert_eq!(window.shown().len(), 7);
}

#[test]
fn the_filters_count_photos_also_in_closed_stacks() {
    let fixture = two_bursts();
    for name in ["b", "c", "d", "g"] {
        rated(&fixture, name, 3);
    }
    let mut window = loaded(&fixture, 7);
    assert_eq!(window.shown(), ["a", "b", "e", "g"]);
    window.until_text("Show photos with 3 stars (4)");
    window.until_text("Show photos without a rating (3)");
    window.until_text("Show photos without a label (7)");
    window.click("Show photos with 3 stars (4)");
    assert_eq!(window.shown(), ["b", "g"]);
    window.harness.get_by_label_contains("4 of 7 photos");
    window.until_text("JPEG (7)");
}

#[test]
fn stacks_are_not_made_anew_without_a_reason() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let before = window.app().restacks();
    window.harness.run_steps(50);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::Num3);
    window.press(Key::G);
    window.press(Key::ArrowRight);
    window.press(Key::G);
    window.press(Key::ArrowRight);
    until_sorted(&mut window);
    assert_eq!(window.app().restacks(), before);
    let three = (Section::Ratings, Value::Stars(3));
    window.filter_by(&[three]);
    window.harness.run_steps(20);
    assert_eq!(window.app().restacks(), before + 1);
}

#[test]
fn a_stack_stays_open_when_photos_leave_and_join_it() {
    let fixture = taken(&[("a", 0), ("b", 300), ("c", 600), ("d", 900), ("e", 1_200)]);
    rated(&fixture, "c", 1);
    let mut window = loaded(&fixture, 5);
    click(&mut window, "c", Modifiers::NONE);
    window.press(Key::G);
    // Without c there are two, and neither may close by itself.
    let unrated = (Section::Ratings, Value::Missing);
    window.filter_by(&[unrated]);
    window.harness.run();
    assert_eq!(window.shown(), ["a", "b", "d", "e"]);
    window.app().set_filter(culler_core::Filter::default());
    window.harness.run();
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    // Another visit starts closed.
    window.click(CLOSE_ALL);
    window.click(OPEN_ALL);
    let folder = fixture.folder.path().to_owned();
    window.app().open(folder);
    window.until("the photos", |app| app.library.progress() == (5, 5));
    until_sorted(&mut window);
    assert_eq!(window.shown(), ["c"]);
}

#[test]
fn in_the_loupe_an_open_stack_is_gone_through() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::Space);
    window.press(Key::G);
    window.until_text("The gallery now shows all 3 photos of this stack.");
    window.press(Key::ArrowRight);
    assert_eq!(focused(&mut window).as_deref(), Some("c"));
    window.press(Key::G);
    window.until_text("The gallery now shows one of the 3 photos of this stack.");
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(focused(&mut window).as_deref(), Some("c"));
}

/// Types `text` into the field for names.
fn find(window: &mut Window, text: &str) {
    window.press_with(CMD, Key::F);
    window.harness.event(Event::Text(text.to_owned()));
    window.harness.run();
}

/// What Shift+Cmd+C copies.
fn copied(window: &mut Window) -> Vec<String> {
    let key = |pressed| Event::Key {
        key: Key::C,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: CMD | SHIFT,
    };
    let events = &mut window.harness.input_mut().events;
    events.extend([key(true), key(false)]);
    window.harness.step();
    let commands = &window.harness.output().platform_output.commands;
    let text = commands.iter().find_map(|command| match command {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    window.harness.run();
    let text = text.expect("something is copied");
    text.lines().map(str::to_owned).collect()
}

#[test]
fn n_opens_a_closed_stack_for_a_photo_not_reviewed_in_it() {
    let fixture = two_bursts();
    for name in ["a", "b", "d", "e", "f"] {
        rated(&fixture, name, 3);
    }
    let mut window = loaded(&fixture, 7);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    window.press(Key::N);
    assert_eq!(window.selected(), ["c"]);
    // The other one stays closed.
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e", "f"]);
    window.press(Key::Num2);
    window.press(Key::N);
    assert_eq!(window.selected(), ["g"]);
    window.press(Key::Num1);
    window.harness.get_by_label_contains("7 of 7 reviewed");
    window.press(Key::N);
    window.until_text("All photos are reviewed.");
    let all = ["a", "b", "c", "d", "e", "f", "g"];
    let (one, two, three) = (STARS(1), STARS(2), STARS(3));
    assert_eq!(
        ratings(&mut window, all),
        [three, three, two, three, three, three, one]
    );
}

#[test]
fn n_leaves_a_stack_closed_that_shows_the_next_photo() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "a", Modifiers::NONE);
    window.press(Key::N);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
}

#[test]
fn n_in_the_loupe_says_that_it_went_on_from_the_start() {
    let fixture = two_bursts();
    for name in ["a", "b", "e", "f", "g"] {
        rated(&fixture, name, 3);
    }
    let mut window = loaded(&fixture, 7);
    click(&mut window, "e", Modifiers::NONE);
    window.press(Key::Space);
    window.press(Key::N);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(focused(&mut window).as_deref(), Some("c"));
    window.until_text("That was the last one. Went on from the start.");
    window.press(Key::ArrowRight);
    assert_eq!(focused(&mut window).as_deref(), Some("d"));
}

#[test]
fn progress_counts_photos_in_closed_stacks() {
    let fixture = two_bursts();
    rated(&fixture, "c", 3);
    rated(&fixture, "d", 2);
    let mut window = loaded(&fixture, 7);
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    window
        .harness
        .get_by_label_contains("7 photos  ·  2 of 7 reviewed  ·  2 stacks");
    click(&mut window, "f", Modifiers::NONE);
    window.press(Key::X);
    window.harness.get_by_label_contains("3 of 7 reviewed");
}

#[test]
fn a_search_narrows_the_photos_before_they_are_stacked() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    find(&mut window, "c, d, f");
    assert_eq!(window.shown(), ["c", "f"]);
    assert_eq!(cell_label(&window, "c"), "c.jpg, closed stack of 2 photos");
    assert_eq!(cell_label(&window, "f"), "f.jpg");
    window.until_text("3 photos found");
    window.harness.get_by_label_contains("3 of 7 photos");
    window.press(Key::Escape);
    click(&mut window, "c", Modifiers::NONE);
    window.press(Key::Num4);
    let names = ["b", "c", "d", "f", "g"];
    let four = STARS(4);
    assert_eq!(ratings(&mut window, names), [None, four, None, None, None]);
    window.click("End the search");
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    assert_eq!(window.selected(), ["c"]);
}

#[test]
fn what_the_filter_hides_of_a_search_is_counted_in_photos() {
    let fixture = two_bursts();
    for name in ["b", "c", "f"] {
        rated(&fixture, name, 3);
    }
    let mut window = loaded(&fixture, 7);
    window.filter_by(&[(Section::Ratings, Value::Stars(3))]);
    find(&mut window, "b, c, d");
    assert_eq!(window.shown(), ["b"]);
    window.until_text("3 photos found, 1 hidden by the filter");
}

#[test]
fn letters_for_a_name_open_no_stack_and_reject_nothing() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    window.press_with(CMD, Key::F);
    for (modifiers, key) in [
        (Modifiers::NONE, Key::G),
        (Modifiers::NONE, Key::N),
        (SHIFT, Key::X),
    ] {
        window.press_with(modifiers, key);
    }
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(ratings(&mut window, ["b", "c", "d"]), [None; 3]);
}

#[test]
fn only_names_of_selected_photos_are_copied() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    assert_eq!(copied(&mut window), ["b.jpg"]);
    window.until_text("1 file name copied, not the 2 hidden in their stacks.");
    window.press_with(CMD, Key::A);
    assert_eq!(copied(&mut window), ["a.jpg", "b.jpg", "e.jpg", "f.jpg"]);
    window.until_text("4 file names copied, not the 3 hidden in their stacks.");
    window.click(OPEN_ALL);
    window.press_with(CMD, Key::A);
    assert_eq!(copied(&mut window).len(), 7);
    window.until_text("7 file names copied.");
    window.click(CLOSE_ALL);
    click(&mut window, "f", Modifiers::NONE);
    let label = cell_label(&window, "f");
    window.right_click(&label);
    window.click("Copy name without extension");
    window.until_text("1 file name copied, without extensions, not the 1 hidden in their stacks.");
}

#[cfg(unix)]
/// A decoder that can be stopped at any time.
struct Tap {
    folder: tempfile::TempDir,
}

#[cfg(unix)]
impl Tap {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let script = format!(
            "#!/bin/sh\necho $$ >> '{0}/running'\n\
             while [ -e '{0}/closed' ]; do sleep 0.02; done\nexec '{DECODER}'\n",
            folder.path().display()
        );
        let path = folder.path().join("decoder");
        fs::write(&path, script).unwrap();
        set_access(&path, 0o755);
        Self { folder }
    }

    fn signal(&self, signal: &str) {
        let running = fs::read_to_string(self.folder.path().join("running")).unwrap();
        let mut kill = std::process::Command::new("kill");
        // Some may be gone.
        let _ = kill.arg(signal).args(running.lines()).output();
    }

    fn close(&self) {
        fs::write(self.folder.path().join("closed"), "").unwrap();
        self.signal("-STOP");
    }

    fn open(&self) {
        let _ = fs::remove_file(self.folder.path().join("closed"));
        self.signal("-CONT");
    }
}

#[cfg(unix)]
impl Drop for Tap {
    /// A stopped decoder would never notice that the window is gone.
    fn drop(&mut self) {
        self.open();
    }
}

#[cfg(unix)]
/// Another program has put five stars into the closed stack's `c`, but that is
/// not read yet. All others are rated, except for those in `unrated`.
fn with_one_unread(tap: &Tap, unrated: &[&str]) -> (Fixture, Window) {
    let fixture = two_bursts();
    for name in ["a", "b", "d", "e", "f", "g"] {
        if !unrated.contains(&name) {
            rated(&fixture, name, 3);
        }
    }
    let mut config = fixture.window_config();
    config.library.decoder = tap.folder.path().join("decoder");
    let mut window = fixture.window_with(config);
    until_loaded(&mut window, 7);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    tap.close();
    let photo = fs::read(fixture.path("c.jpg")).unwrap();
    let five = sidecar(r#"xmp:Rating="5""#);
    fixture.write("c.jpg", with_xmp(&photo, &five));
    window.app().library.refocused();
    let id = window.id("c");
    window.until("the change", |app| !app.library.has_marks_answer(id));
    until_sorted(&mut window);
    (fixture, window)
}

#[cfg(unix)] // the decoder that can be held back is a shell script, stopped by a signal
#[test]
fn n_opens_no_stack_for_a_photo_whose_rating_is_not_read_yet() {
    let tap = Tap::new();
    let (_fixture, mut window) = with_one_unread(&tap, &[]);
    window.press(Key::N);
    window.until_text("Still reading 1 photo.");
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    assert_eq!(window.selected(), [""; 0]);
    tap.open();
    window.until("the rating", |app| app.library.progress() == (7, 7));
    window.press(Key::N);
    window.until_text("All photos are reviewed.");
    assert_eq!(window.rating("c"), STARS(5));
}

#[cfg(unix)] // the decoder that can be held back is a shell script, stopped by a signal
#[test]
fn n_does_not_call_a_photo_the_last_one_while_others_are_read() {
    let tap = Tap::new();
    let (_fixture, mut window) = with_one_unread(&tap, &["a"]);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::N);
    assert_eq!(window.selected(), ["a"]);
    window.until_text("Went on from the start. Still reading 1 photo.");
    let last = window.harness.query_by_label_contains("the last one");
    assert!(last.is_none());
    tap.open();
}

#[cfg(unix)] // the decoder that can be held back is a shell script, stopped by a signal
#[test]
fn keep_the_selected_waits_for_ratings_that_are_not_read_yet() {
    let tap = Tap::new();
    let (_fixture, mut window) = with_one_unread(&tap, &[]);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::G);
    window.press_with(SHIFT, Key::X);
    window.until_text("Still reading 1 photo of this stack. Nothing was rejected.");
    let names = ["b", "c", "d"];
    let three = STARS(3);
    assert_eq!(ratings(&mut window, names), [three, None, three]);
    tap.open();
    let id = window.id("c");
    window.until("the rating", |app| app.library.has_marks_answer(id));
    assert_eq!(ratings(&mut window, names), [three, STARS(5), three]);
    window.press_with(SHIFT, Key::X);
    assert_eq!(ratings(&mut window, names), [three, REJECTED, REJECTED]);
}

#[cfg(unix)] // the decoder that can be held back is a shell script, stopped by a signal
#[test]
fn an_unread_photo_that_is_kept_does_not_stop_the_rejection_of_the_rest() {
    let tap = Tap::new();
    let (_fixture, mut window) = with_one_unread(&tap, &[]);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::G);
    click(&mut window, "c", Modifiers::NONE);
    window.press_with(SHIFT, Key::X);
    let names = ["b", "c", "d"];
    assert_eq!(ratings(&mut window, names), [REJECTED, None, REJECTED]);
    tap.open();
}

#[test]
fn n_and_keeping_the_selected_at_once_reject_nothing() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    click(&mut window, "b", Modifiers::NONE);
    window.press(Key::G);
    click(&mut window, "a", Modifiers::NONE);
    press_at_once(&mut window, &[(Modifiers::NONE, Key::N), (SHIFT, Key::X)]);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(ratings(&mut window, ["b", "c", "d"]), [None; 3]);
}

#[test]
fn the_filters_are_in_their_place_from_the_first_frame_on() {
    let fixture = two_bursts();
    for width in (900..1500).step_by(10) {
        let size = vec2(width as f32, 600.0);
        let mut window = Window::new(fixture.window_config(), size, 1.0);
        // The harness has drawn several frames already.
        let context = window.harness.ctx.clone();
        *window.app() = CullerApp::new(&context, fixture.window_config());
        window.harness.step();
        let first = toolbar(&window);
        window.harness.run_steps(3);
        assert_eq!(toolbar(&window), first, "at {width}");
    }
}

/// How much of `area` has the color of the focus mark, and of the warning for
/// pure white.
fn marks_in(window: &mut Window, area: egui::Rect) -> (usize, usize) {
    let image = window.harness.render().unwrap();
    let mut found = (0, 0);
    for y in area.top() as u32..area.bottom() as u32 {
        for x in area.left() as u32..area.right() as u32 {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            found.0 += usize::from(g > 200 && r < 190 && b < 150);
            found.1 += usize::from(r > 200 && g < 120 && b < 120);
        }
    }
    found
}

/// A stack of `b`, which is white with the focus in the upper right corner, and
/// `c`, which is gray.
fn white_and_gray() -> Fixture {
    let fixture = Fixture::new();
    let size = (480, 400);
    // As high as a cell has room for, so that the number is over the photo.
    let image = |color| RgbImage::from_pixel(size.0, size.1, Rgb(color));
    let focus = Exif::at(0).focus((size.0 as i16, size.1 as i16), [70, 50, 205, 175]);
    fixture.write("b.jpg", jpeg(&image([255; 3]), Some(focus.bytes())));
    let gray = Exif::at(200).model("Canon EOS R5");
    fixture.write("c.jpg", jpeg(&image([120; 3]), Some(gray.bytes())));
    fixture
}

fn turn_marks_on(window: &mut Window) {
    window.press(Key::A);
    window.press(Key::W);
    window.harness.run_steps(4);
    std::thread::sleep(Duration::from_millis(300));
    window.harness.run_ok();
}

#[test]
fn marks_in_the_photo_do_not_cover_the_number_of_a_stack() {
    let fixture = white_and_gray();
    let mut window = loaded(&fixture, 2);
    assert_eq!(window.shown(), ["b"]);
    turn_marks_on(&mut window);
    let label = cell_label(&window, "b");
    let cell = window.cell(&label).rect();
    let (focus, white) = marks_in(&mut window, cell);
    assert!(focus > 20 && white > 1_000, "{focus} {white}");
    let number = "Open the stack of 2 at “b.jpg”";
    let number = window.harness.get_by_label(number).rect().shrink(3.0);
    assert!(cell.contains_rect(number));
    assert_eq!(marks_in(&mut window, number), (0, 0));
}

#[test]
fn marks_are_those_of_the_photo_that_a_closed_stack_shows() {
    let fixture = white_and_gray();
    rated(&fixture, "c", 5);
    let mut window = loaded(&fixture, 2);
    assert_eq!(window.shown(), ["c"]);
    turn_marks_on(&mut window);
    let label = cell_label(&window, "c");
    let cell = window.cell(&label).rect();
    assert_eq!(marks_in(&mut window, cell), (0, 0));
    click_number(&mut window, "c");
    click(&mut window, "b", Modifiers::NONE);
    click_number(&mut window, "b");
    assert_eq!(window.shown(), ["b"]);
    window.harness.run_steps(4);
    let label = cell_label(&window, "b");
    let cell = window.cell(&label).rect();
    let (focus, white) = marks_in(&mut window, cell);
    assert!(focus > 20 && white > 1_000, "{focus} {white}");
}

#[test]
fn a_whole_row_is_in_view_in_the_smallest_window_with_all_bars() {
    let fixture = white_and_gray();
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    until_loaded(&mut window, 2);
    turn_marks_on(&mut window);
    find(&mut window, "b, c");
    window.press(Key::Enter);
    let label = cell_label(&window, "b");
    let cell = window.cell(&label).rect();
    let bar = window.harness.get_by_label("Hide warnings").rect();
    let status = window.harness.get_by_label_contains("2 of 2 photos").rect();
    assert!(cell.top() >= bar.bottom(), "{cell:?} {bar:?}");
    assert!(cell.bottom() <= status.top(), "{cell:?} {status:?}");
}

/// The best time of `count` frames, each after `change`, in milliseconds.
fn best(window: &mut Window, count: usize, change: impl Fn(&mut Window, usize)) -> f64 {
    let times = (0..count).map(|turn| {
        change(window, turn);
        let start = Instant::now();
        window.harness.step();
        start.elapsed().as_secs_f64() * 1000.0
    });
    times.fold(f64::INFINITY, f64::min)
}

fn report(window: &mut Window, what: &str) {
    let still = best(window, 60, |_, _| {});
    let made = window.app().restacks();
    // Either gap makes the same stacks.
    let making = best(window, 20, |window, turn| {
        window.app().settings.stack_gap = [0.6, 0.5][turn % 2];
    });
    assert_eq!(window.app().restacks(), made + 20);
    println!("{what}: {still:.1} ms a frame, {making:.1} ms one that makes the stacks");
}

#[test]
#[ignore = "measures, and proves nothing on a busy machine"]
fn timings() {
    let fixture = Fixture::new();
    for number in 0..5_000 {
        // 1,000 bursts of five.
        let at = number / 5 * 3_000 + number % 5 * 100;
        photo_at(&fixture, &format!("p{number:04}"), &Exif::at(at));
    }
    let mut window = loaded(&fixture, 5_000);
    assert_eq!(window.shown().len(), 1_000);
    report(&mut window, "5,000 photos, 1,000 closed stacks");
    window.click(OPEN_ALL);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected().len(), 5_000);
    report(&mut window, "5,000 photos, 1,000 open stacks, all selected");
    drop(window);

    let fixture = Fixture::new();
    for number in 0..2_000 {
        photo_at(&fixture, &format!("p{number:04}"), &Exif::at(number * 100));
    }
    let mut window = loaded(&fixture, 2_000);
    window.click(OPEN_ALL);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected().len(), 2_000);
    report(&mut window, "one open stack of 2,000, all selected");
}
