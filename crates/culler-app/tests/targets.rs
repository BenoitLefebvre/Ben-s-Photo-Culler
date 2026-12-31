//! Which photos a key or a click changes: those that were highlighted or
//! clicked, and never another one that took their place.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::atomic::{AtomicUsize, Ordering};

use culler_app::app::{CullerApp, Mode};
use culler_app::command::Command;
use culler_app::library::Look;
use culler_core::{Section, SortKey, Value};
use eframe::App as _;
use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, vec2};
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
    window.app().filter.toggle(Section::Ratings, Value::Missing);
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
    window.harness.run_steps(8);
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
    window.harness.get_by_value("Capture time").click();
    window.harness.run();
    window.harness.get_by_label("File size");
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

/// Clicks at `pos`, whatever is there. The next click can make this one a
/// double click if it is one or two calls away.
fn click_at(window: &mut Window, pos: Pos2, modifiers: Modifiers) {
    // A frame takes a quarter of a second here.
    let options = |options: &mut egui::Options| {
        options.input_options.max_double_click_delay = 1.0;
    };
    window.harness.ctx.options_mut(options);
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    });
    let events = &mut window.harness.input_mut().events;
    events.push(Event::PointerMoved(pos));
    events.push(Event::ModifiersChanged(modifiers));
    events.extend(click);
    window.harness.step();
    let released = Event::ModifiersChanged(Modifiers::NONE);
    window.harness.input_mut().events.push(released);
    // What is there now shows its marks.
    window.harness.step();
}

/// Clicks twice in a row at the place of a mark, whatever is there then.
fn double_click(window: &mut Window, mark: &str) {
    window.harness.run_steps(30);
    let pos = window.harness.get_by_label(mark).rect().center();
    click_at(window, pos, Modifiers::NONE);
    click_at(window, pos, Modifiers::NONE);
    window.harness.run_steps(8);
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
    window.app().filter.toggle(Section::Ratings, Value::Missing);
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
        window.app().filter.toggle(Section::Ratings, Value::Missing);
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

/// Shows only photos without a rating, with `a` focused and just rated.
fn first_just_rated(fixture: &Fixture) -> Window {
    let mut window = fixture.loaded_window(5);
    window.app().filter.toggle(Section::Ratings, Value::Missing);
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    window.harness.run_steps(8);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    window
}

#[test]
fn a_double_click_opens_the_photo_that_was_clicked() {
    let fixture = five();
    let mut window = first_just_rated(&fixture);
    let pos = window.cell("b.jpg").rect().center();
    click_at(&mut window, pos, Modifiers::NONE);
    click_at(&mut window, pos, Modifiers::NONE);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.selected(), ["b"]);
    window.harness.run_steps(8);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(window.shown(), ["b", "c", "d", "e"]);
}

/// How long after a click another one still makes a double click.
fn set_double_click_delay(window: &Window, seconds: f64) {
    window.harness.ctx.options_mut(|options| {
        options.input_options.max_double_click_delay = seconds;
    });
}

fn click_again(window: &mut Window, pos: Pos2) {
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.input_mut().events.extend(click);
    window.harness.step();
}

#[test]
fn a_double_click_opens_that_photo_even_if_another_is_deleted_meanwhile() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let pos = window.cell("b.jpg").rect().center();
    click_at(&mut window, pos, Modifiers::NONE);
    set_double_click_delay(&window, 1000.0);
    fs::remove_file(fixture.path("a.jpg")).unwrap();
    window.until("the new list", |app| app.selection.visible().len() == 4);
    window.harness.step();
    click_again(&mut window, pos);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn a_double_click_on_a_photo_that_is_deleted_meanwhile_opens_no_other() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let pos = window.cell("b.jpg").rect().center();
    click_at(&mut window, pos, Modifiers::NONE);
    set_double_click_delay(&window, 1000.0);
    fs::remove_file(fixture.path("b.jpg")).unwrap();
    window.until("the new list", |app| app.selection.visible().len() == 4);
    window.harness.step();
    click_again(&mut window, pos);
    assert_eq!(window.app().mode, Mode::Grid);
}

#[test]
fn a_rating_from_another_program_moves_nothing_right_after_a_click() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().filter.toggle(Section::Ratings, Value::Missing);
    let pos = window.cell("b.jpg").rect().center();
    click_at(&mut window, pos, Modifiers::NONE);
    set_double_click_delay(&window, 1000.0);
    fixture.write("a.xmp", sidecar("xmp:Rating=\"4\""));
    window.until("the rating", |app| {
        app.library.photos()[0].xmp.rating == STARS(4)
    });
    // Longer than the grid waits to sort.
    std::thread::sleep(Duration::from_millis(400));
    window.harness.step();
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    // Then it asks for the frame that shows it.
    window.harness.run_steps(8);
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let count = move |request: egui::RequestRepaintInfo| {
        counter.fetch_add(usize::from(request.delay.is_zero()), Ordering::SeqCst);
    };
    window.harness.ctx.set_request_repaint_callback(count);
    window.harness.step();
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    set_double_click_delay(&window, 0.1);
    window.harness.run_steps(2);
    assert_ne!(requests.load(Ordering::SeqCst), 0);
    window.until("the new list", |app| app.selection.visible().len() == 4);
}

#[test]
fn nothing_moves_while_the_pointer_does_after_a_click() {
    let fixture = five();
    let mut window = first_just_rated(&fixture);
    let pos = window.cell("b.jpg").rect().center();
    let target = window.cell("d.jpg").rect().center();
    click_at(&mut window, pos, Modifiers::NONE);
    set_double_click_delay(&window, 0.3);
    for step in 1..=10 {
        let on_the_way = pos.lerp(target, step as f32 / 10.0);
        window.harness.event(Event::PointerMoved(on_the_way));
        window.harness.step();
    }
    click_again(&mut window, target);
    assert_eq!(window.selected(), ["d"]);
    window.harness.run_steps(8);
    assert_eq!(window.shown(), ["b", "c", "d", "e"]);
}

#[test]
fn quick_clicks_on_several_photos_reach_those_that_were_seen() {
    for (modifiers, expected) in [
        (Modifiers::NONE, vec!["d"]),
        (CMD, vec!["b", "d"]),
        (SHIFT, vec!["b", "c", "d"]),
    ] {
        let fixture = five();
        let mut window = first_just_rated(&fixture);
        let [first, second] = ["b.jpg", "d.jpg"].map(|name| window.cell(name).rect().center());
        click_at(&mut window, first, Modifiers::NONE);
        click_at(&mut window, second, modifiers);
        assert_eq!(window.selected(), expected);
        window.harness.run_steps(8);
        assert_eq!(window.selected(), expected);
        assert_eq!(window.shown(), ["b", "c", "d", "e"]);
    }
}

#[test]
fn auto_advance_by_click_does_not_move_the_next_photo_away() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().filter.toggle(Section::Ratings, Value::Missing);
    window.app().settings.auto_advance = true;
    window.cell("a.jpg").hover();
    window.harness.run();
    let star = window.harness.get_by_label("4 stars (4)").rect().center();
    let other = window.cell("d.jpg").rect().center();
    click_at(&mut window, star, Modifiers::NONE);
    assert_eq!(window.selected(), ["b"]);
    click_at(&mut window, other, Modifiers::NONE);
    assert_eq!(window.selected(), ["d"]);
    assert_eq!(window.rating("a"), STARS(4));
}

/// Unrated photos with auto-advance and `a` focused. Then the library learns
/// something that the grid does not show yet.
fn before_the_grid_knows(
    fixture: &Fixture,
    change: impl FnOnce(),
    is_known: impl Fn(&[Photo]) -> bool,
) -> Window {
    let mut window = fixture.loaded_window(5);
    window.app().filter.toggle(Section::Ratings, Value::Missing);
    window.app().settings.auto_advance = true;
    window.press(Key::ArrowRight);
    change();
    let library = &mut window.app().library;
    let start = Instant::now();
    while !is_known(library.photos()) {
        assert!(start.elapsed() < LIMIT);
        library.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(window.app().selection.visible().len(), 5);
    window
}

#[test]
fn auto_advance_moves_on_if_the_next_photo_has_just_been_rated_elsewhere() {
    let fixture = five();
    let rate_b = || {
        fixture.write("b.xmp", sidecar("xmp:Rating=\"2\""));
    };
    let is_known = |photos: &[Photo]| photos[1].xmp.rating == STARS(2);
    let mut window = before_the_grid_knows(&fixture, rate_b, is_known);
    window.app().run(Command::Rate(4));
    assert_eq!(window.selected(), ["b"], "the one that was next on screen");
    window.app().run(Command::Rate(1));
    assert_eq!(window.rating("a"), STARS(4));
    assert_eq!(window.rating("b"), STARS(1));
}

#[test]
fn auto_advance_skips_a_photo_that_has_just_been_deleted() {
    let fixture = five();
    let delete_b = || fs::remove_file(fixture.path("b.jpg")).unwrap();
    let mut window = before_the_grid_knows(&fixture, delete_b, |photos| photos.len() == 4);
    window.app().run(Command::Rate(4));
    assert_eq!(window.selected(), ["c"]);
    window.app().run(Command::Rate(1));
    assert_eq!(window.rating("a"), STARS(4));
    assert_eq!(window.rating("c"), STARS(1));
}

/// Clicks a control, too late to be part of a double click with what was
/// clicked before. The pointer never rests on the way there.
fn click_control(window: &mut Window, name: &str) -> Pos2 {
    let pos = window.harness.get_by_label(name).rect().center();
    for step in (0..8).rev() {
        let on_the_way = pos + vec2(step as f32, 0.0);
        window.harness.event(Event::PointerMoved(on_the_way));
        window.harness.step();
    }
    click_at(window, pos, Modifiers::NONE);
    pos
}

#[test]
fn a_double_click_that_began_on_a_button_does_not_open_an_earlier_photo() {
    // Long after the click on the photo, and while the grid still waits for
    // the pointer.
    for frames in [30, 0] {
        let fixture = five();
        let mut window = fixture.loaded_window(5);
        let pos = window.cell("a.jpg").rect().center();
        click_at(&mut window, pos, Modifiers::NONE);
        window.harness.run_steps(frames);
        window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
        assert!(window.shown().is_empty());
        let pos = click_control(&mut window, "Clear filter");
        assert_eq!(window.shown().len(), 5);
        assert!(window.selected().is_empty());
        assert!(window.cell("e.jpg").rect().contains(pos));
        click_again(&mut window, pos);
        assert_eq!(window.selected(), ["e"]);
        window.press(Key::Num2);
        assert_eq!(window.rating("a"), None);
        assert_eq!(window.rating("e"), STARS(2));
    }
}

#[test]
fn a_double_click_in_a_menu_does_not_bring_back_a_hidden_photo() {
    for frames in [30, 0] {
        let fixture = rated(&[("b", -1), ("c", -1), ("d", -1), ("e", -1)]);
        let mut window = fixture.loaded_window(5);
        // So that there are photos below the menu.
        window.app().settings.shows_folders = false;
        // Counted again a moment after the last sidecar.
        std::thread::sleep(Duration::from_millis(350));
        window.harness.run();
        let pos = window.cell("a.jpg").rect().center();
        click_at(&mut window, pos, Modifiers::NONE);
        window.harness.run_steps(frames);
        let menu = window.harness.get_by_label("Filter").rect().center();
        click_at(&mut window, menu, Modifiers::NONE);
        window.harness.step();
        let pos = click_control(&mut window, "Rejected (4)");
        assert_eq!(window.shown(), ["b", "c", "d", "e"]);
        window.press(Key::Escape);
        click_again(&mut window, pos);
        let selected = window.selected();
        assert_eq!(selected.len(), 1, "a cell was below the menu");
        assert_ne!(selected, ["a"]);
        window.press(Key::X);
        window.harness.run_steps(8);
        assert!(!window.shown().contains(&"a".to_owned()));
        assert_eq!(window.rating("a"), None);
    }
}

#[test]
fn both_clicks_of_a_double_click_can_come_in_one_frame() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.harness.run_steps(30);
    let pos = window.cell("c.jpg").rect().center();
    window.harness.event(Event::PointerMoved(pos));
    let click = [true, false, true, false].map(|pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.input_mut().events.extend(click);
    window.harness.step();
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.selected(), ["c"]);
}

#[test]
fn a_window_hidden_right_after_a_click_comes_to_rest() {
    let fixture = five();
    let mut window = first_just_rated(&fixture);
    // Until the library has nothing left to tell.
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(50));
        window.harness.step();
    }
    let pos = window.cell("b.jpg").rect().center();
    click_at(&mut window, pos, Modifiers::NONE);

    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let count = move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    };
    window.harness.ctx.set_request_repaint_callback(count);
    let ctx = window.harness.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    // Hidden, only this part of the app runs, and the clock of egui stands.
    // Other threads may still finish something at first.
    for run in 0..30 {
        if run == 20 {
            requests.store(0, Ordering::SeqCst);
        }
        std::thread::sleep(Duration::from_millis(50));
        let app = window.app();
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx, &mut frame));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    // Once it is shown again, the grid closes the gap.
    window.harness.run_steps(8);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(window.shown(), ["b", "c", "d", "e"]);
}
