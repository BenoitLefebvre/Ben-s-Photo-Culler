//! Which photos a key or a click changes: those that were highlighted or
//! clicked, and never another one that took their place.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{CullerApp, Mode};
use culler_app::library::Look;
use culler_core::{RatingFilter, SortKey};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, vec2};
use egui_kittest::kittest::Queryable;
use support::*;
use window::{CMD, Window};

const SHIFT: Modifiers = Modifiers::SHIFT;
const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));
const REJECTED: Option<Rating> = Some(Rating::Rejected);

fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

fn rated(ratings: &[(&str, i8)]) -> Fixture {
    let fixture = five();
    for (name, stars) in ratings {
        let rating = sidecar(&format!("xmp:Rating=\"{stars}\""));
        fixture.write(&format!("{name}.xmp"), rating);
    }
    fixture
}

/// Shows only photos without a rating, with `a` and `b` selected and then rated
/// 3, so that they are only kept.
fn two_just_rated(fixture: &Fixture, focus_on_a: bool) -> Window {
    let mut window = fixture.loaded_window(5);
    window.app().filter.rating = RatingFilter::Unrated;
    let (first, second) = match focus_on_a {
        true => ("b.jpg", "a.jpg"),
        false => ("a.jpg", "b.jpg"),
    };
    window.click_cell(first, Modifiers::NONE);
    window.click_cell(second, SHIFT);
    window.press(Key::Num3);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    window
}

#[test]
fn a_key_rates_the_kept_photo_that_was_clicked() {
    let fixture = five();
    let mut window = two_just_rated(&fixture, false);
    window.click_cell("a.jpg, 3 stars", Modifiers::NONE);
    assert_eq!(window.selected(), ["a"]);
    assert_eq!(window.shown(), ["a", "c", "d", "e"], "b is released");
    window.press(Key::Num5);
    assert_eq!(window.rating("a"), STARS(5));
    assert_eq!(window.rating("c"), None);
}

#[test]
fn a_star_rates_the_kept_photo_that_it_belongs_to() {
    for focus_on_a in [false, true] {
        let fixture = five();
        let mut window = two_just_rated(&fixture, focus_on_a);
        window.click_cell("a.jpg, 3 stars", CMD);
        assert_eq!(window.selected(), ["b"]);
        window.click_mark("a.jpg, 3 stars", "5 stars (5)");
        assert_eq!(window.rating("a"), STARS(5));
        assert_eq!(window.rating("b"), STARS(3));
        assert_eq!(window.rating("c"), None);
        assert_eq!(window.selected(), ["a"]);
    }
}

#[test]
fn keys_do_nothing_while_a_menu_is_open() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.harness.get_by_value("Rejects").click();
    window.harness.run();
    window.harness.get_by_label("Only rejects");
    for key in [Key::Num3, Key::Num6, Key::X, Key::O, Key::ArrowRight] {
        window.press(key);
    }
    window.press_with(CMD, Key::Z);
    let id = window.id("a");
    assert_eq!(window.app().photo(id).unwrap().xmp.label, None);
    assert_eq!(window.rating("a"), None);
    assert_eq!(window.selected(), ["a"]);
    assert_eq!(window.app().look, Look::Edited);
    window.press(Key::Escape);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), STARS(3));
}

#[test]
fn a_control_reached_with_tab_gets_the_arrows_but_not_the_digits() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.press(Key::Tab);
    assert!(
        window
            .harness
            .ctx
            .memory(|memory| memory.focused())
            .is_some()
    );
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), STARS(3));
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.selected(), ["a"]);
    assert_eq!(window.app().mode, Mode::Grid);
}

#[test]
fn a_star_does_what_it_says_to_a_mixed_selection() {
    let fixture = rated(&[("a", 3), ("b", 5)]);
    let mut window = fixture.loaded_window(5);
    window.click_cell("a.jpg, 3 stars", Modifiers::NONE);
    window.click_cell("b.jpg, 5 stars", SHIFT);
    window.click_mark("a.jpg, 3 stars", "3 stars for 2 photos (3)");
    assert_eq!(window.rating("a"), STARS(3));
    assert_eq!(window.rating("b"), STARS(3));
    // Now all of them have it.
    window.click("Clear rating of 2 photos (0)");
    assert_eq!(window.rating("a"), STARS(0));
    assert_eq!(window.rating("b"), STARS(0));
}

#[test]
fn the_cross_does_what_it_says_to_a_mixed_selection() {
    let fixture = rated(&[("a", -1), ("b", 5)]);
    let mut window = fixture.loaded_window(5);
    window.click_cell("a.jpg, rejected", Modifiers::NONE);
    window.click_cell("b.jpg, 5 stars", SHIFT);
    window.click_mark("a.jpg, rejected", "Reject 2 photos (X)");
    assert_eq!(window.rating("a"), REJECTED);
    assert_eq!(window.rating("b"), REJECTED);
    window.click("Take back rejection of 2 photos (X)");
    assert_eq!(window.rating("a"), STARS(0));
    assert_eq!(window.rating("b"), STARS(0));
}

#[test]
fn a_mark_on_a_photo_outside_the_selection_counts_for_that_one() {
    let fixture = rated(&[("c", 4)]);
    let mut window = fixture.loaded_window(5);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("b.jpg", SHIFT);
    window.click_mark("c.jpg, 4 stars", "Clear rating (0)");
    assert_eq!(window.rating("c"), STARS(0));
    assert_eq!(window.rating("a"), None);
    assert_eq!(window.selected(), ["c"]);
}

#[test]
fn the_same_key_counts_for_a_mixed_selection_before_it_takes_back() {
    let fixture = rated(&[("a", -1)]);
    let mut window = fixture.loaded_window(5);
    window.click_cell("a.jpg, rejected", Modifiers::NONE);
    window.click_cell("b.jpg", SHIFT);
    window.press(Key::X);
    assert_eq!(window.rating("a"), REJECTED);
    assert_eq!(window.rating("b"), REJECTED);
    window.press(Key::X);
    assert_eq!(window.rating("a"), STARS(0));
    assert_eq!(window.rating("b"), STARS(0));
}

/// Clicks twice in a row at the place of a mark, whatever is there then.
fn double_click(window: &mut Window, mark: &str) {
    window.harness.run_steps(30);
    let pos = window.harness.get_by_label(mark).rect().center();
    // A frame takes a quarter of a second here.
    let options = |options: &mut egui::Options| {
        options.input_options.max_double_click_delay = 1.0;
    };
    window.harness.ctx.options_mut(options);
    for _ in 0..2 {
        let click = [true, false].map(|pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window
            .harness
            .input_mut()
            .events
            .push(Event::PointerMoved(pos));
        window.harness.input_mut().events.extend(click);
        window.harness.step();
        // In between, what is there now shows its marks.
        window.harness.step();
    }
    window.harness.run();
}

#[test]
fn a_double_click_on_a_star_sets_it_once() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.cell("a.jpg").hover();
    window.harness.run();
    double_click(&mut window, "4 stars (4)");
    assert_eq!(window.rating("a"), STARS(4));
    assert_eq!(window.app().mode, Mode::Grid);
}

#[test]
fn a_double_click_does_not_reach_the_photo_that_moves_under_it() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().filter.rating = RatingFilter::Unrated;
    window.app().settings.auto_advance = true;
    window.cell("a.jpg").hover();
    window.harness.run();
    double_click(&mut window, "4 stars (4)");
    assert_eq!(window.rating("a"), STARS(4));
    assert_eq!(window.rating("b"), None);
    assert_eq!(window.shown(), ["b", "c", "d", "e"]);
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn auto_advance_goes_to_the_next_photo_in_the_order_on_screen() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().sort.key = SortKey::Rating;
    window.app().settings.auto_advance = true;
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    window.press(Key::Num4);
    assert_eq!(window.rating("a"), STARS(3));
    assert_eq!(window.rating("b"), STARS(4));
    assert_eq!(window.selected(), ["c"]);
    assert_eq!(window.shown(), ["c", "d", "e", "a", "b"]);
}

#[test]
fn a_rated_photo_keeps_its_place_in_the_order_until_the_focus_moves() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().sort.key = SortKey::Rating;
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    // Until a sorting in the background would have come.
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run();
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["c"]);
    assert_eq!(window.shown(), ["a", "c", "d", "e", "b"]);
}

#[test]
fn a_rating_from_another_program_does_not_replace_the_focused_photo() {
    for mode in [Mode::Grid, Mode::Loupe] {
        let fixture = five();
        let mut window = fixture.loaded_window(5);
        window.app().filter.rating = RatingFilter::Unrated;
        window.press(Key::ArrowRight);
        window.press(Key::ArrowRight);
        if mode == Mode::Loupe {
            window.press(Key::Space);
        }
        fixture.write("b.xmp", sidecar("xmp:Rating=\"4\""));
        let b = window.id("b");
        let rating = |app: &mut CullerApp| app.photo(b).unwrap().xmp.rating;
        window.until("the rating", |app| rating(app) == STARS(4));
        std::thread::sleep(Duration::from_millis(400));
        window.harness.run();
        assert_eq!(window.selected(), ["b"]);
        assert_eq!(window.app().mode, mode);
        window.press(Key::Num5);
        assert_eq!(window.rating("b"), STARS(5));
        assert_eq!(window.rating("c"), None);
    }
}

#[test]
fn a_key_does_not_reach_the_replacement_of_a_deleted_photo() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    fs::remove_file(fixture.path("b.jpg")).unwrap();
    // The window hears of it in the frame that also gets the key.
    while window.app().library.photos().len() == 5 {
        std::thread::sleep(Duration::from_millis(1500));
        window.harness.key_press(Key::Num5);
        window.harness.step();
    }
    assert_eq!(window.selected(), ["c"]);
    assert_eq!(window.rating("c"), None);
    window.press(Key::Num5);
    assert_eq!(window.rating("c"), STARS(5));
}

#[test]
fn a_key_brings_the_photo_that_it_rates_into_view() {
    let names: Vec<String> = (10..60).map(|number| format!("{number}.jpg")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut window = fixture.loaded_window(50);
    window.press(Key::ArrowRight);
    window.cell("10.jpg").hover();
    window.harness.run();
    let wheel = Event::MouseWheel {
        source: eframe::egui::MouseWheelSource::Unknown,
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -1500.0),
        phase: eframe::egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    };
    window.harness.event(wheel);
    window.harness.run();
    assert!(window.harness.query_by_label("11.jpg").is_none());
    window.press(Key::Num3);
    assert!(window.cell("10.jpg, 3 stars").rect().top() >= 0.0);
}
