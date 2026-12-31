//! Two to four photos side by side.

mod support;
#[path = "support/window.rs"]
mod window;

use std::fs;
use std::sync::OnceLock;

use culler_app::app::Mode;
use culler_app::library::{Look, Size};
use culler_app::zoom::{DefaultZoom, View};
use culler_core::{PhotoId, Section, Sort, Value};
use culler_xmp::Label;
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{
    Event, Id, Key, Modifiers, MouseWheelSource, MouseWheelUnit, OutputCommand, PointerButton,
    Pos2, Rect, TouchPhase, Vec2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

const NONE: Modifiers = Modifiers::NONE;
/// More than the large image has.
const WIDE: (u32, u32) = (2700, 1800);
const TALL: (u32, u32) = (1800, 2700);
/// All of it is in the large image.
const SMALL: (u32, u32) = (1500, 1000);
/// Where the camera focused: at 3/4 of the width and 1/4 of the height.
const FOCUS: (i16, i16, i16, i16) = (200, 100, 675, 450);
const PLENTY: &str = "Select 2 to 4 photos to compare";

fn picture((width, height): (u32, u32), exif: Option<Vec<u8>>) -> Vec<u8> {
    let image = RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x / 16) as u8, (y / 16) as u8, 90])
    });
    jpeg(&image, exif)
}

/// `a` and `d` are landscape, `b` is portrait, and `c` has fewer pixels.
fn mixed() -> Fixture {
    static PHOTOS: OnceLock<[Vec<u8>; 3]> = OnceLock::new();
    let photos = PHOTOS.get_or_init(|| {
        let exif = focus_exif("Canon EOS R5", 1, WIDE, &[FOCUS]);
        [
            picture(WIDE, Some(exif)),
            picture(TALL, None),
            picture(SMALL, None),
        ]
    });
    let fixture = Fixture::new();
    for (name, photo) in ["a", "b", "c", "d"].into_iter().zip([0, 1, 2, 0]) {
        fixture.write(&format!("{name}.jpg"), &photos[photo]);
    }
    fixture
}

/// Quick to decode.
fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

fn select(window: &mut Window, names: &[&str]) {
    let ids: Vec<_> = names.iter().map(|name| window.id(name)).collect();
    let selection = &mut window.app().selection;
    selection.clear();
    for id in ids {
        selection.toggle(id);
    }
    window.harness.run_steps(2);
}

/// The compare view with these photos, the last one focused.
#[track_caller]
fn comparing(fixture: &Fixture, count: usize, names: &[&str]) -> Window {
    let mut window = fixture.loaded_window(count);
    select(&mut window, names);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    settled(&mut window);
    window
}

/// Until all photos are there and their sizes are known.
#[track_caller]
fn settled(window: &mut Window) {
    window.until("the photos", |app| {
        let look = app.look;
        app.compared().into_iter().all(|(id, _)| {
            app.library.has_metadata_answer(id)
                && matches!(
                    app.library.image(id, Size::Large, look),
                    ImageState::Ready(_)
                )
        })
    });
    window.harness.run_steps(4);
}

fn name_of(window: &mut Window, id: PhotoId) -> String {
    let photo = window.app().photo(id).unwrap();
    let name = photo.primary.file_stem().unwrap();
    name.to_str().unwrap().to_owned()
}

fn compared(window: &mut Window) -> Vec<String> {
    let ids = window.app().compared();
    let names = ids.into_iter().map(|(id, _)| name_of(window, id));
    names.collect()
}

fn focused(window: &mut Window) -> String {
    let id = window.app().selection.focused().unwrap();
    name_of(window, id)
}

fn views(window: &mut Window) -> Vec<View> {
    let views = window.app().compared().into_iter();
    views.map(|(_, view)| view.expect("a photo")).collect()
}

#[track_caller]
fn view(window: &mut Window, name: &str) -> View {
    let id = window.id(name);
    let all = window.app().compared();
    let (_, view) = all.into_iter().find(|(other, _)| *other == id).unwrap();
    view.unwrap()
}

#[track_caller]
fn assert_factor(window: &mut Window, name: &str, expected: f32) {
    let factor = view(window, name).factor();
    assert!((factor / expected - 1.0).abs() < 1e-5, "{name}: {factor}");
}

/// The place of a photo with its frame.
fn place(window: &Window, name: &str) -> Rect {
    let text = format!("Photo {name}.jpg");
    window.harness.get_by_label_contains(&text).rect()
}

fn says(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// The photos marked as those the keys are for.
fn marked(window: &Window) -> Vec<String> {
    let nodes = window.harness.get_all_by_label_contains("Photo ");
    let marked = nodes.filter(|node| node.accesskit_node().toggled() == Some(Toggled::True));
    let name = |node: egui_kittest::Node| node.accesskit_node().label().unwrap();
    let names = marked.map(name).filter(|name| name.contains(".jpg"));
    names
        .map(|name| name["Photo ".len()..][..1].to_owned())
        .collect()
}

fn button(window: &Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: NONE,
    });
}

fn right_click(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    window.cell(&format!("{name}.jpg")).click_secondary();
    window.harness.run();
}

/// Clicks long after the click before.
fn click_at(window: &mut Window, pos: Pos2) {
    window.harness.run_steps(10);
    window.harness.hover_at(pos);
    button(window, pos, true);
    button(window, pos, false);
    window.harness.run_steps(3);
}

fn drag(window: &mut Window, from: Pos2, by: Vec2) {
    window.harness.run_steps(10);
    window.harness.hover_at(from);
    window.harness.step();
    button(window, from, true);
    window.harness.step();
    for part in 1..=4 {
        window.harness.hover_at(from + by * part as f32 / 4.0);
        window.harness.step();
    }
    button(window, from + by, false);
    window.harness.run_steps(3);
}

/// Turns the wheel of a mouse by one notch, up or down.
fn notch(window: &mut Window, at: Pos2, lines: f32) {
    window.harness.hover_at(at);
    window.harness.step();
    window.harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, lines),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Wheel,
        modifiers: NONE,
    });
    window.harness.run_steps(2);
}

/// Presses keys, all in the next frame.
fn at_once(window: &mut Window, keys: &[Key]) {
    for &key in keys {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: NONE,
            });
        }
    }
    window.harness.step();
}

/// The photos that are rated or rejected.
fn rated(window: &mut Window) -> Vec<(String, Rating)> {
    let photos = window.app().library.photos().iter();
    let rated = photos.filter_map(|photo| {
        let rating = photo
            .xmp
            .rating
            .filter(|rating| *rating != Rating::Stars(0))?;
        Some((photo.primary.file_stem()?.to_str()?.to_owned(), rating))
    });
    let mut rated: Vec<_> = rated.collect();
    rated.sort_by(|a, b| a.0.cmp(&b.0));
    rated
}

#[track_caller]
fn assert_together(window: &mut Window) {
    let views = views(window);
    let times = |view: &View| view.factor() / view.fit();
    for view in &views {
        let first = &views[0];
        let off = (view.center() - first.center()).length();
        assert!(off < 2e-3, "{view:?} {first:?}");
        assert!((times(view) / times(first) - 1.0).abs() < 1e-3);
    }
}

// Opening and closing

#[test]
fn c_opens_two_to_four_selected_photos_in_the_order_of_the_grid() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    for names in [&["d", "b"][..], &["e", "a", "c"], &["d", "c", "b", "a"]] {
        select(&mut window, names);
        let last = names[names.len() - 1];
        window.press(Key::C);
        assert_eq!(window.app().mode, Mode::Compare);
        let mut sorted = names.to_vec();
        sorted.sort_unstable();
        assert_eq!(compared(&mut window), sorted);
        assert_eq!(marked(&window), [last]);
        window.press(Key::C);
        assert_eq!(window.app().mode, Mode::Grid);
        assert!(window.app().compared().is_empty());
        assert_eq!(window.selected(), sorted);
    }
}

#[test]
fn with_fewer_or_more_photos_it_says_how_many_are_needed() {
    let fixture = five();
    for names in [&[][..], &["b"], &["a", "b", "c", "d", "e"]] {
        let mut window = fixture.loaded_window(5);
        select(&mut window, names);
        assert!(!says(&window, PLENTY));
        window.press(Key::C);
        assert_eq!(window.app().mode, Mode::Grid);
        assert!(says(&window, PLENTY), "{names:?}");
        assert_eq!(window.selected(), names);
    }
    // Neither does it leave the loupe.
    let mut window = fixture.loaded_window(5);
    select(&mut window, &["b"]);
    window.press(Key::Space);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert!(says(&window, PLENTY));
}

#[test]
fn every_way_back_keeps_the_selection() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    for key in [Key::C, Key::Space, Key::Escape] {
        select(&mut window, &["b", "c", "d"]);
        window.press(Key::C);
        window.press(Key::ArrowLeft);
        assert_eq!(marked(&window), ["c"]);
        window.press(key);
        assert_eq!(window.app().mode, Mode::Grid);
        assert_eq!(window.selected(), ["b", "c", "d"]);
        assert_eq!(focused(&mut window), "c");
    }
    // From the loupe, it goes back there.
    window.press(Key::Space);
    window.press(Key::C);
    assert_eq!(compared(&mut window), ["b", "c", "d"]);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Loupe);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
}

#[test]
fn the_menu_of_a_photo_has_an_entry_for_it() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.harness.run_steps(10);
    select(&mut window, &["b", "c"]);
    right_click(&mut window, "c");
    window.click("Compare C");
    assert_eq!(window.app().mode, Mode::Compare);
    assert_eq!(compared(&mut window), ["b", "c"]);
    window.press(Key::C);
    // For the one that is not selected, there is nothing to compare.
    right_click(&mut window, "e");
    let entry = window.harness.get_by_label("Compare");
    assert!(entry.accesskit_node().is_disabled());
}

#[test]
fn the_second_half_of_a_double_click_on_the_entry_does_nothing() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let slowly = |options: &mut eframe::egui::Options| {
        options.input_options.max_double_click_delay = 1.0;
    };
    window.harness.ctx.options_mut(slowly);
    select(&mut window, &["b", "c"]);
    // Where the first photo will be, which is not the focused one.
    right_click(&mut window, "b");
    window.harness.run_steps(80);
    let at = window.harness.get_by_label("Compare C").rect().center();
    window.harness.hover_at(at);
    window.harness.step();
    for _ in 0..2 {
        button(&window, at, true);
        button(&window, at, false);
        window.harness.run_steps(2);
    }
    assert_eq!(window.app().mode, Mode::Compare);
    let under = ["b", "c"].map(|name| place(&window, name).contains(at));
    assert_eq!(under, [true, false]);
    assert_eq!(marked(&window), ["c"]);
    click_at(&mut window, at);
    assert_eq!(marked(&window), ["b"]);
}

fn burst() -> Fixture {
    let fixture = Fixture::new();
    for (name, millis) in [("a", 0), ("b", 200), ("c", 400), ("d", 600), ("e", 20_000)] {
        let exif = support::exif::Exif::at(millis).model("Camera 7");
        let image = RgbImage::from_pixel(60, 40, Rgb(RED));
        fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif.bytes())));
    }
    fixture
}

#[test]
fn a_closed_stack_counts_as_its_top_photo_and_an_open_one_as_what_is_selected() {
    let fixture = burst();
    let mut config = fixture.window_config();
    config.settings.stacks = true;
    let mut window = fixture.window_with(config);
    window.until("the stack", |app| {
        app.library.progress() == (5, 5) && app.selection.visible().len() == 2
    });
    assert_eq!(window.app().sort, Sort::default());
    select(&mut window, &["a", "e"]);
    window.press(Key::C);
    assert_eq!(compared(&mut window), ["a", "e"]);
    window.press(Key::ArrowLeft);
    window.press(Key::Num3);
    assert_eq!(rated(&mut window), [("a".into(), STARS(3))]);
    // The stack would close or open out of sight.
    window.press(Key::G);
    assert_eq!(compared(&mut window), ["a", "e"]);
    window.press_with(Modifiers::SHIFT, Key::X);
    assert_eq!(rated(&mut window).len(), 1);
    window.press(Key::C);
    window.press(Key::G);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    select(&mut window, &["b", "c", "d"]);
    window.press(Key::C);
    assert_eq!(compared(&mut window), ["b", "c", "d"]);
}

const STARS: fn(u8) -> Rating = Rating::Stars;

fn delete(fixture: &Fixture, window: &mut Window, name: &str, left: usize) {
    fs::remove_file(fixture.path(&format!("{name}.jpg"))).unwrap();
    window.app().library.refocused();
    window.until("the deletion", |app| app.library.photos().len() == left);
    window.harness.run_steps(3);
}

#[test]
fn a_deleted_photo_closes_its_place_and_the_last_one_is_in_the_loupe() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["a", "b", "c", "d"]);
    let before = place(&window, "b");
    delete(&fixture, &mut window, "a", 4);
    assert_eq!(compared(&mut window), ["b", "c", "d"]);
    assert_ne!(place(&window, "b"), before);
    assert_eq!(marked(&window), ["d"]);
    // The focus goes to one of the others, not to another photo of the grid.
    delete(&fixture, &mut window, "d", 3);
    assert_eq!(compared(&mut window), ["b", "c"]);
    assert_eq!(marked(&window), ["c"]);
    delete(&fixture, &mut window, "b", 2);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(focused(&mut window), "c");
    window.press(Key::Num2);
    assert_eq!(rated(&mut window), [("c".into(), STARS(2))]);
}

// The focus and what the keys change

#[test]
fn the_arrow_keys_and_a_first_click_move_the_focus_and_rate_nothing() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["a", "b", "c"]);
    assert_eq!(marked(&window), ["c"]);
    for (key, name) in [
        (Key::ArrowRight, "c"),
        (Key::ArrowLeft, "b"),
        (Key::ArrowLeft, "a"),
        (Key::ArrowLeft, "a"),
        (Key::ArrowRight, "b"),
    ] {
        window.press(key);
        assert_eq!(marked(&window), [name]);
        assert_eq!(focused(&mut window), name);
    }
    let at = view(&mut window, "a").rect().center();
    click_at(&mut window, at);
    assert_eq!(marked(&window), ["a"]);
    assert!(views(&mut window).iter().all(View::is_fit), "no zoom yet");
    assert_eq!(rated(&mut window), []);
    assert_eq!(window.selected(), ["a", "b", "c"]);
    click_at(&mut window, at);
    assert_factor(&mut window, "a", 1.0);
    // The name below the photo belongs to it.
    let line = place(&window, "b").center_bottom() - vec2(0.0, 10.0);
    click_at(&mut window, line);
    assert_eq!(marked(&window), ["b"]);
    assert_factor(&mut window, "a", 1.0);
}

#[test]
fn keys_change_only_the_focused_photo_and_nothing_advances() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().settings.auto_advance = true;
    select(&mut window, &["a", "b", "c"]);
    window.press(Key::C);
    window.press(Key::ArrowLeft);
    let label = |window: &mut Window, name: &str| {
        let id = window.id(name);
        window.app().photo(id).unwrap().xmp.label.clone()
    };
    window.press(Key::Num4);
    assert_eq!(marked(&window), ["b"]);
    assert_eq!(rated(&mut window), [("b".into(), STARS(4))]);
    assert!(says(&window, "b.jpg: ") && says(&window, "4 stars"));
    window.press(Key::Num6);
    let labels = ["a", "b", "c"].map(|name| label(&mut window, name));
    assert_eq!(labels, [None, Some(Label::Red), None]);
    window.press(Key::X);
    assert_eq!(rated(&mut window), [("b".into(), Rating::Rejected)]);
    assert_eq!(compared(&mut window), ["a", "b", "c"]);
    assert_eq!(marked(&window), ["b"]);
    window.press_with(CMD, Key::Z);
    assert_eq!(rated(&mut window), [("b".into(), STARS(4))]);
    window.press(Key::C);
    assert_eq!(window.selected(), ["a", "b", "c"]);
}

#[test]
fn a_key_is_for_the_photo_that_was_marked_when_it_was_pressed() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["a", "b", "c"]);
    // The focus moves in the same frame, by a key or a click.
    at_once(&mut window, &[Key::ArrowLeft, Key::Num5, Key::X, Key::Num7]);
    window.harness.run_steps(3);
    assert_eq!(marked(&window), ["b"]);
    assert_eq!(rated(&mut window), []);
    window.until_text("A key came too early for this photo and was not used.");
    // What follows is not used either, or that photo would lose the focus.
    at_once(&mut window, &[Key::ArrowRight, Key::Num5, Key::ArrowLeft]);
    assert_eq!(marked(&window), ["c"]);
    window.press(Key::ArrowLeft);
    at_once(&mut window, &[Key::Num2, Key::ArrowLeft]);
    assert_eq!(rated(&mut window), [("b".into(), STARS(2))]);
    let at = place(&window, "c").center();
    window.harness.run_steps(10);
    window.harness.hover_at(at);
    window.harness.step();
    button(&window, at, true);
    button(&window, at, false);
    at_once(&mut window, &[Key::Num1]);
    window.harness.run_steps(3);
    let expected = [("a".into(), STARS(1)), ("b".into(), STARS(2))];
    assert_eq!(rated(&mut window), expected);
    assert_eq!(marked(&window), ["c"]);
    // At its limit, the focus stays and so does what the key is for.
    at_once(&mut window, &[Key::ArrowRight, Key::Num3]);
    assert_eq!(window.rating("c"), Some(STARS(3)));
    for (key, mode) in [(Key::C, Mode::Grid), (Key::C, Mode::Compare)] {
        at_once(&mut window, &[key, Key::Num5]);
        window.harness.run_steps(3);
        assert_eq!(window.app().mode, mode);
        assert_eq!(rated(&mut window).len(), 3);
        assert_eq!(window.rating("c"), Some(STARS(3)), "{mode:?}");
    }
    let before = rated(&mut window);
    at_once(&mut window, &[Key::Escape, Key::Num5]);
    window.harness.run_steps(3);
    assert_eq!(rated(&mut window), before);
}

#[test]
fn n_closes_it_and_goes_to_the_next_photo_not_reviewed() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["b", "c"]);
    window.press(Key::Num1);
    at_once(&mut window, &[Key::N, Key::Num5]);
    window.harness.run_steps(3);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["d"]);
    assert_eq!(rated(&mut window), [("c".into(), STARS(1))]);
    window.until_text("A key came too early for this photo and was not used.");
    // Also if that is one of those compared.
    select(&mut window, &["a", "b"]);
    window.press(Key::C);
    window.press(Key::ArrowLeft);
    window.press(Key::Num1);
    window.press(Key::N);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["b"]);
    // With nothing left, it stays.
    let all = ["a", "b", "c", "d", "e"];
    select(&mut window, &all);
    window.press(Key::Num2);
    select(&mut window, &["a", "b"]);
    window.press(Key::C);
    window.press(Key::N);
    assert_eq!(window.app().mode, Mode::Compare);
    assert!(says(&window, "All photos are reviewed."));
}

// Zoom

#[test]
fn a_click_zooms_the_focused_photo_to_the_default_zoom_and_the_others_follow() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["b", "c", "d", "a"]);
    assert!(views(&mut window).iter().all(View::is_fit));
    for name in ["a", "b", "c", "d"] {
        let text = format!("{name}.jpg: Fit, ");
        assert!(says(&window, &text), "{text}");
    }
    let before = view(&mut window, "a");
    let at = before.rect().lerp_inside(vec2(0.4, 0.6));
    let point = before.to_shown(at);
    click_at(&mut window, at);
    let after = view(&mut window, "a");
    assert_factor(&mut window, "a", 1.0);
    assert!((after.to_shown(at) - point).length() < 2.0);
    assert_together(&mut window);
    assert!(says(&window, "a.jpg: 100%"));
    for name in ["b", "c"] {
        let factor = view(&mut window, name).factor();
        assert!((factor - 1.0).abs() > 0.02, "{name} {factor}");
        let text = format!("{name}.jpg: {:.0}%", factor * 100.0);
        assert!(says(&window, &text), "{text}");
    }
    click_at(&mut window, at);
    assert!(views(&mut window).iter().all(View::is_fit));
    // With another photo focused, it is that one's.
    window.press(Key::ArrowRight);
    window.app().settings.default_zoom = DefaultZoom::Double;
    window.press(Key::Z);
    assert_factor(&mut window, "b", 2.0);
    assert_together(&mut window);
    window.press(Key::Z);
    assert!(views(&mut window).iter().all(View::is_fit));
}

#[test]
fn zooming_and_panning_any_photo_moves_all() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["a", "b", "c", "d"]);
    // Not the focused one, and that stays as it is.
    let at = view(&mut window, "b").rect().lerp_inside(vec2(0.3, 0.3));
    let point = view(&mut window, "b").to_shown(at);
    for _ in 0..2 {
        notch(&mut window, at, 1.0);
    }
    let zoomed = view(&mut window, "b");
    assert_factor(&mut window, "b", 1.0);
    assert!((zoomed.to_shown(at) - point).length() < 3.0);
    assert_together(&mut window);
    assert_eq!(marked(&window), ["d"]);
    for (name, by) in [
        ("a", vec2(60.0, 30.0)),
        ("b", vec2(-80.0, -40.0)),
        ("c", vec2(20.0, -50.0)),
        ("d", vec2(3000.0, 0.0)),
    ] {
        let before = view(&mut window, name);
        let area = before.area();
        drag(&mut window, area.center(), by);
        let after = view(&mut window, name);
        assert_ne!(before.center(), after.center(), "{name}");
        if by.x < 1000.0 {
            let moved = after.rect().min - before.rect().min;
            assert!((moved - by).length() < 1.5, "{name}: {moved:?}");
        }
        assert_together(&mut window);
        assert_eq!(marked(&window), ["d"], "a drag is no click");
    }
    assert_eq!(rated(&mut window), []);
    // The other way round, all are shown whole again.
    for _ in 0..4 {
        notch(&mut window, at, -1.0);
    }
    assert!(views(&mut window).iter().all(View::is_fit));
}

#[test]
fn z_zooms_around_the_pointer_also_over_a_photo_without_the_focus() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["a", "b", "d"]);
    let at = view(&mut window, "a").rect().lerp_inside(vec2(0.35, 0.6));
    let point = view(&mut window, "a").to_shown(at);
    window.harness.hover_at(at);
    window.harness.run_steps(2);
    window.press(Key::Z);
    assert_factor(&mut window, "d", 1.0);
    let found = view(&mut window, "a").to_shown(at);
    assert!((found - point).length() < 3.0, "{found:?} {point:?}");
    assert_together(&mut window);
}

#[test]
fn shift_a_zooms_all_to_the_focus_point_of_the_focused_photo_and_a_marks_it() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["b", "a"]);
    window.press(Key::A);
    assert!(says(&window, "Photo a.jpg, focus point marked"));
    // Each says what is so for it.
    assert!(says(&window, "No focus point known for this photo"));
    window.press(Key::W);
    let notes = window.harness.query_all_by_label_contains("Pure white");
    assert_eq!(notes.count(), 1, "once for all, above them");
    window.press(Key::W);
    window.press_with(Modifiers::SHIFT, Key::A);
    let shown = view(&mut window, "a");
    assert_factor(&mut window, "a", 1.0);
    let middle = shown.center();
    assert!((middle - vec2(0.75, 0.25)).length() < 0.05, "{middle:?}");
    assert_together(&mut window);
    window.press_with(Modifiers::SHIFT, Key::A);
    assert!(views(&mut window).iter().all(View::is_fit));
    window.press(Key::ArrowRight);
    window.press_with(Modifiers::SHIFT, Key::A);
    assert!(views(&mut window).iter().all(View::is_fit));
}

#[test]
fn the_rectangle_in_the_preview_is_that_of_the_focused_photo_and_moves_all() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["a", "b", "d"]);
    assert!(!says(&window, "Zoomed area"));
    window.press(Key::Z);
    window.harness.run_steps(3);
    let rect = |window: &Window| window.harness.get_by_label("Zoomed area").rect();
    let wide = rect(&window);
    let preview = window.harness.get_by_label("Preview").rect();
    let visible = view(&mut window, "d").visible();
    let expected = visible.width() * preview.width();
    assert!((wide.width() - expected).abs() < 2.0, "{wide:?} {expected}");
    let before = view(&mut window, "d").center();
    drag(&mut window, wide.center(), vec2(15.0, 8.0));
    let moved = view(&mut window, "d").center() - before;
    let expected = vec2(15.0, 8.0) / preview.size();
    assert!((moved - expected).length() < 0.02, "{moved:?} {expected:?}");
    assert_together(&mut window);
    window.press(Key::ArrowLeft);
    window.harness.run_steps(3);
    let tall = window.harness.get_by_label("Preview").rect();
    assert!(tall.height() > tall.width());
    assert!(says(&window, "Zoomed area"));
    assert_eq!(rated(&mut window), []);
}

#[test]
fn f_shows_the_focused_photo_alone_and_comes_back() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["b", "c", "d"]);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    assert_eq!(window.app().mode, Mode::Loupe);
    // The arrow keys stay with the photos compared.
    window.press(Key::ArrowRight);
    assert_eq!(focused(&mut window), "d");
    window.press(Key::ArrowLeft);
    window.press(Key::Num3);
    assert_eq!(rated(&mut window), [("c".into(), STARS(3))]);
    for back in [Key::Escape, Key::F, Key::C] {
        window.press(back);
        assert_eq!(window.app().mode, Mode::Compare, "{back:?}");
        assert!(!window.app().is_full_screen());
        assert_eq!(compared(&mut window), ["b", "c", "d"]);
        window.press(Key::F);
    }
    window.press(Key::N);
    assert_ne!(window.app().selection.ids().len(), 3);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
}

/// A burst of four, and one photo much later. `b`, `c` and `d` are compared.
fn comparing_a_burst(auto_advance: bool) -> (Fixture, Window) {
    let fixture = burst();
    let mut config = fixture.window_config();
    config.settings.stacks = true;
    config.settings.auto_advance = auto_advance;
    let mut window = fixture.window_with(config);
    window.until("the stack", |app| {
        app.library.progress() == (5, 5) && app.selection.visible().len() == 2
    });
    window.press(Key::ArrowRight);
    window.press(Key::G);
    select(&mut window, &["b", "c", "d"]);
    window.press(Key::C);
    settled(&mut window);
    window.press(Key::ArrowLeft);
    (fixture, window)
}

#[test]
fn full_screen_from_there_neither_advances_nor_closes_the_stack() {
    let (_fixture, mut window) = comparing_a_burst(true);
    for key in [Key::Num4, Key::X, Key::Num6, Key::G] {
        window.press(Key::F);
        window.press(key);
        assert_eq!(focused(&mut window), "c", "{key:?}");
        assert_eq!(window.selected(), ["b", "c", "d"], "{key:?}");
        assert_eq!(window.shown(), ["a", "b", "c", "d", "e"], "{key:?}");
        window.press(Key::F);
        assert_eq!(window.app().mode, Mode::Compare, "{key:?}");
        assert_eq!(compared(&mut window), ["b", "c", "d"], "{key:?}");
        assert_eq!(marked(&window), ["c"]);
    }
    assert_eq!(rated(&mut window), [("c".into(), Rating::Rejected)]);
    window.press(Key::F);
    window.press_with(Modifiers::SHIFT, Key::X);
    // As beside the others, no key counts for a photo not seen yet.
    at_once(&mut window, &[Key::ArrowLeft, Key::Num5]);
    window.harness.run_steps(3);
    assert_eq!(focused(&mut window), "b");
    assert_eq!(rated(&mut window).len(), 1);
    window.press(Key::Escape);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["b", "c", "d"]);
}

#[test]
fn a_photo_deleted_while_another_is_alone_on_the_screen_is_passed_over() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["b", "c", "d"]);
    window.press(Key::ArrowLeft);
    window.press(Key::ArrowLeft);
    window.press(Key::F);
    delete(&fixture, &mut window, "c", 4);
    window.press(Key::ArrowRight);
    assert_eq!(focused(&mut window), "d");
    delete(&fixture, &mut window, "d", 3);
    assert_eq!(focused(&mut window), "b");
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn all_stacks_stay_as_they_are_while_photos_are_compared() {
    let (_fixture, mut window) = comparing_a_burst(false);
    let button = window.harness.get_by_label("Close all stacks");
    assert!(button.accesskit_node().is_disabled());
    button.click();
    window.harness.run_steps(4);
    assert_eq!(compared(&mut window), ["b", "c", "d"]);
    window.press(Key::C);
    window.click("Close all stacks");
    assert_eq!(window.shown().len(), 2);
}

#[test]
fn scrolling_that_goes_on_from_the_grid_does_not_zoom() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["a", "b"]);
    let at = view(&mut window, "a").rect().center();
    window.press(Key::C);
    window.harness.hover_at(at);
    window.harness.run_steps(8);
    let glide = |window: &mut Window, phase, source| {
        window.harness.event(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, 40.0),
            phase,
            source,
            modifiers: NONE,
        });
        let now = window.harness.ctx.input(|input| input.time) + 0.02;
        window.harness.input_mut().time = Some(now);
        window.harness.step();
        window.harness.input_mut().time = None;
    };
    let fingers = MouseWheelSource::Trackpad;
    glide(&mut window, TouchPhase::Start, fingers);
    window.harness.event(Event::Key {
        key: Key::C,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    });
    for _ in 0..30 {
        glide(&mut window, TouchPhase::Move, fingers);
    }
    assert_eq!(window.app().mode, Mode::Compare);
    assert!(views(&mut window).iter().all(View::is_fit));
    // A new movement counts.
    glide(&mut window, TouchPhase::Start, fingers);
    for _ in 0..20 {
        glide(&mut window, TouchPhase::Move, fingers);
    }
    assert!(!views(&mut window).iter().all(View::is_fit));
}

#[test]
fn a_zoom_asked_for_while_loading_is_not_for_the_next_photo() {
    let fixture = five();
    fixture.write("b.jpg", b"no photo");
    let mut window = fixture.loaded_window(5);
    window.app().settings.default_zoom = DefaultZoom::Quadruple;
    select(&mut window, &["a", "b"]);
    window.press(Key::C);
    window.press(Key::Z);
    window.press(Key::ArrowLeft);
    window.harness.run_steps(4);
    assert!(view(&mut window, "a").is_fit());
    window.press(Key::Z);
    assert!(!view(&mut window, "a").is_fit());
}

#[test]
fn a_key_is_never_for_a_photo_that_was_not_beside_the_others() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    select(&mut window, &["a", "b", "e"]);
    window.press(Key::Num4);
    window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
    select(&mut window, &["a", "b"]);
    window.press(Key::C);
    // They stay in sight although they do not pass any more.
    for _ in 0..2 {
        window.press(Key::Num1);
        window.press(Key::ArrowLeft);
    }
    assert_eq!(compared(&mut window), ["a", "b"]);
    window.harness.run_steps(10);
    let order = "Ascending order. Click for descending.";
    let at = window.harness.get_by_label(order).rect().center();
    window.harness.hover_at(at);
    window.harness.step();
    button(&window, at, true);
    window.harness.step();
    button(&window, at, false);
    window.harness.step();
    assert_eq!(focused(&mut window), "e");
    at_once(&mut window, &[Key::Num5]);
    window.harness.run_steps(3);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.rating("e"), Some(STARS(4)));
}

#[test]
fn a_name_without_room_is_whole_under_the_pointer() {
    let name = "20260101_120000-0500_AB1C0452.jpg";
    let fixture = Fixture::new();
    for name in ["1.jpg", "2.jpg", "3.jpg", name] {
        fixture.photo(name, RED);
    }
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (4, 4));
    select(&mut window, &["1", "2", "3", "2026"]);
    window.press(Key::C);
    settled(&mut window);
    let count = |window: &Window| window.harness.query_all_by_label(name).count();
    let before = count(&window);
    let line = format!("{name}: ");
    let line = window.harness.get_by_label_contains(&line);
    let at = line.rect().left_center() + vec2(20.0, 0.0);
    window.harness.hover_at(at);
    window.harness.run_steps(10);
    assert_eq!(count(&window), before + 1);
}

// Other windows over it

const RENAMES: &str = " becomes ";

fn top_window(window: &Window) -> Option<&'static str> {
    let top = window
        .harness
        .ctx
        .memory(|memory| memory.top_modal_layer())?;
    let names = ["shortcuts", "rename", "clocks"];
    names.into_iter().find(|name| top.id == Id::unique(name))
}

/// Everything that would do something to the photos compared, in each of the next
/// frames, also where one window gives way to another.
#[track_caller]
fn check_nothing_gets_through(window: &mut Window, top: &str) {
    let before = (compared(window), views(window), focused(window));
    let at = place(window, "b").center();
    window.harness.hover_at(at);
    for frame in 0..5 {
        window.harness.event(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: NONE,
        });
        let keys = [Key::Num3, Key::X, Key::Num6, Key::ArrowLeft, Key::Z];
        at_once(window, &keys);
        at_once(window, &[Key::F, Key::C, Key::N, Key::G]);
        // A window is measured in its first frame.
        assert!(
            frame == 0 || top_window(window) == Some(top),
            "{top} {frame}"
        );
    }
    assert_eq!(window.app().mode, Mode::Compare, "{top}");
    assert!(!window.app().is_full_screen(), "{top}");
    let after = (compared(window), views(window), focused(window));
    assert_eq!(after, before, "{top}");
    let photos = window.app().library.photos().iter();
    let mut marks = photos.map(|photo| (photo.xmp.rating, photo.xmp.label.clone()));
    assert!(marks.all(|mark| mark == (None, None)), "{top}");
}

#[test]
fn no_key_gets_through_the_sheet() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["b", "c", "d"]);
    window.harness.event(Event::Text("?".into()));
    window.harness.step();
    check_nothing_gets_through(&mut window, "shortcuts");
    window.press(Key::Escape);
    assert_eq!(top_window(&window), None);
    assert_eq!(window.app().mode, Mode::Compare);

    // While one is alone on the screen, it is over that one.
    window.press(Key::F);
    window.harness.event(Event::Text("?".into()));
    window.harness.run();
    assert_eq!(top_window(&window), Some("shortcuts"));
    for key in [Key::Num3, Key::X, Key::ArrowLeft, Key::F, Key::C, Key::N] {
        window.press(key);
    }
    assert_eq!(top_window(&window), Some("shortcuts"));
    window.press(Key::Escape);
    assert_eq!(top_window(&window), None);
    assert!(window.app().is_full_screen());
    assert_eq!(focused(&mut window), "d");
    assert_eq!(rated(&mut window), []);
    window.press(Key::Escape);
    assert_eq!(compared(&mut window), ["b", "c", "d"]);
}

#[test]
fn all_that_are_compared_are_renamed_together() {
    // Only photos of two cameras lead to the clocks.
    let fixture = five();
    for (name, model) in [("b", "Camera 7"), ("c", "Camera 8"), ("d", "Camera 7")] {
        let exif = support::exif::Exif::at(0).model(model);
        let image = RgbImage::from_pixel(60, 40, Rgb(RED));
        fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif.bytes())));
    }
    let mut window = comparing(&fixture, 5, &["b", "c", "d"]);
    window.press(Key::ArrowLeft);
    for is_alone in [false, true] {
        if is_alone {
            window.press(Key::F);
        }
        window.press_with(CMD | Modifiers::SHIFT, Key::R);
        window.until("the names", |app| app.has_names());
        window.harness.run_ok();
        let rows = window.harness.query_all_by_label_contains(RENAMES);
        assert_eq!(rows.count(), 3, "{is_alone}");
        // The first Escape ends the typing. Then keys could be for the photos.
        window.press(Key::Escape);
        check_nothing_gets_through(&mut window, "rename");
        window.click("Camera clocks…");
        check_nothing_gets_through(&mut window, "clocks");
        window.press(Key::Escape);
        check_nothing_gets_through(&mut window, "rename");
        window.press(Key::Escape);
        assert_eq!(top_window(&window), None);
        assert_eq!(window.app().mode, Mode::Compare);
        assert_eq!(compared(&mut window), ["b", "c", "d"]);
        assert_eq!(marked(&window), ["c"]);
    }
    window.press(Key::Num2);
    assert_eq!(rated(&mut window), [("c".into(), STARS(2))]);
}

#[test]
fn no_key_gets_through_the_clocks() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["b", "c", "d"]);
    // The one below is for the zoom.
    let boxes = window.harness.get_all_by_role(Role::ComboBox);
    let places = boxes.map(|node| node.rect().center());
    let order = places.min_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    click_at(&mut window, order);
    window.harness.run();
    window.harness.get_by_label("Camera clocks…").click();
    window.harness.run_steps(2);
    check_nothing_gets_through(&mut window, "clocks");
    window.press(Key::Escape);
    assert_eq!(top_window(&window), None);
    assert_eq!(compared(&mut window), ["b", "c", "d"]);
}

#[test]
fn the_second_half_of_a_double_click_that_closes_a_window_reaches_no_photo() {
    let fixture = five();
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (5, 5));
    window.app().settings.shows_details = false;
    window.app().settings.shows_folders = false;
    window.app().settings.last_pattern = "new_{name}".into();
    // Each frame counts as 0.25 s here, and renaming can wait up to 0.3 s of real
    // time for the list, which is many frames.
    let slowly = |options: &mut eframe::egui::Options| {
        options.input_options.max_double_click_delay = 20.0;
    };
    window.harness.ctx.options_mut(slowly);
    select(&mut window, &["b", "c"]);
    window.press(Key::C);
    settled(&mut window);
    for button_name in ["Cancel", "Rename", "Keyboard shortcuts"] {
        for in_one_frame in [true, false] {
            let what = format!("{button_name}, {in_one_frame}");
            match button_name {
                "Keyboard shortcuts" => {
                    window.harness.event(Event::Text("?".into()));
                    window.harness.run();
                }
                _ => {
                    window.press_with(CMD | Modifiers::SHIFT, Key::R);
                    window.until("the names", |app| app.has_names());
                }
            }
            window.harness.run_steps(100);
            // The title of the sheet is not over a photo.
            let clicked = match button_name {
                "Keyboard shortcuts" => "Go through photos",
                _ => button_name,
            };
            let at = window.harness.get_by_label(clicked).rect().center();
            window.harness.hover_at(at);
            window.harness.run_steps(2);
            // The one that is not under the pointer has the focus.
            let is_under = |name: &&str| place(&window, name).contains(at);
            let under = ["b", "c"].into_iter().find(is_under).expect(&what);
            let other = if under == "b" { "c" } else { "b" };
            let id = window.id(other);
            window.app().selection.focus_on(id);
            window.harness.run_steps(2);
            let click = |window: &mut Window| {
                let half = |pressed| Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: NONE,
                };
                window.harness.input_mut().events.push(half(true));
                if !in_one_frame {
                    window.harness.step();
                }
                window.harness.input_mut().events.push(half(false));
                window.harness.run_steps(2);
            };
            click(&mut window);
            if button_name == "Rename" {
                // It closes once the files have been checked.
                window.until("the end", |app| !app.is_renaming());
            }
            assert_eq!(top_window(&window), None, "{what}");
            click(&mut window);
            window.harness.run_steps(4);
            assert_eq!(window.app().selection.focused(), Some(id), "{what}");
            if button_name == "Rename" {
                window.until("the work", |app| !app.library.is_working_on_files());
                assert!(fixture.path("new_b.jpg").exists());
                window.app().library.undo();
                window.until("the undo", |app| !app.library.is_working_on_files());
                // It would lie over the place to click.
                window.app().library.dismiss_notice();
                window.harness.run_steps(4);
            }
            assert_eq!(marked(&window), [other], "{what}");
            assert!(views(&mut window).iter().all(View::is_fit), "{what}");
            // A later one counts.
            window.harness.run_steps(100);
            click(&mut window);
            window.harness.run_steps(2);
            assert_eq!(marked(&window), [under], "{what}");
        }
    }
}

#[test]
fn the_names_of_all_that_are_compared_are_copied() {
    let fixture = five();
    let mut window = comparing(&fixture, 5, &["b", "c", "d"]);
    window.press(Key::ArrowLeft);
    for is_alone in [false, true] {
        if is_alone {
            window.press(Key::F);
        }
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key: Key::C,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: CMD | Modifiers::SHIFT,
            });
        }
        window.harness.step();
        let commands = &window.harness.output().platform_output.commands;
        let text = commands.iter().find_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(text, Some("b.jpg\nc.jpg\nd.jpg"), "{is_alone}");
        window.harness.run();
        assert!(says(&window, "3 file names copied."));
        assert_eq!(window.app().is_full_screen(), is_alone);
        assert_eq!(focused(&mut window), "c");
    }
}

// What is drawn

#[test]
fn crop_rotation_and_the_look_are_those_of_every_photo() {
    let fixture = mixed();
    let crop = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:tiff="http://ns.adobe.com/tiff/1.0/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" tiff:Orientation="6" crs:Exposure2012="+1.00" crs:HasSettings="True" crs:HasCrop="True" crs:CropTop="0" crs:CropLeft="0" crs:CropBottom="1" crs:CropRight="0.5" crs:CropAngle="0"/></rdf:RDF></x:xmpmeta>"#;
    fixture.write("a.xmp", crop.as_bytes());
    let mut window = comparing(&fixture, 4, &["a", "b"]);
    let turned = vec2(1800.0, 1350.0);
    assert_eq!(view(&mut window, "a").size(), turned);
    assert_eq!(view(&mut window, "b").size(), vec2(1800.0, 2700.0));
    window.press(Key::O);
    assert_eq!(window.app().look, Look::Original);
    settled(&mut window);
    assert_eq!(view(&mut window, "a").size(), turned);
    assert!(says(&window, "Original look, without edits"));
}

#[test]
fn all_pixels_are_asked_for_only_when_the_zoom_needs_them() {
    let fixture = mixed();
    let mut window = comparing(&fixture, 4, &["a", "b", "c", "d"]);
    let full = |window: &mut Window| {
        ["a", "b", "c", "d"].map(|name| {
            let id = window.id(name);
            let look = window.app().look;
            window.app().library.has_image(id, Size::Full, look)
        })
    };
    // Well after the photos have come to rest.
    std::thread::sleep(Duration::from_millis(300));
    window.harness.run_steps(40);
    assert_eq!(full(&mut window), [false; 4]);
    window.app().settings.default_zoom = DefaultZoom::Double;
    window.press(Key::Z);
    window.until("every pixel", |app| {
        let ids: Vec<_> = app.compared().into_iter().map(|(id, _)| id).collect();
        let look = app.look;
        let count = ids
            .iter()
            .filter(|&&id| app.library.has_image(id, Size::Full, look));
        count.count() == 3
    });
    // The large image of `c` has all of its pixels.
    assert_eq!(full(&mut window), [true, true, false, true]);
    window.harness.run_steps(6);
    assert!(!says(&window, "Loading"));
}

#[test]
fn without_memory_for_all_the_focused_photo_is_sharp_and_the_others_say_why_not() {
    let fixture = mixed();
    let mut config = fixture.window_config();
    // For one of them and the smaller images.
    config.library.memory_limit = 63_000_000;
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (4, 4));
    select(&mut window, &["a", "b", "d"]);
    window.press(Key::C);
    settled(&mut window);
    window.app().settings.default_zoom = DefaultZoom::Double;
    window.press(Key::Z);
    let reason = "not enough memory";
    for name in ["d", "b"] {
        let id = window.id(name);
        window.until("every pixel of it", |app| {
            app.library.has_image(id, Size::Full, app.look)
        });
        // They do not push each other out again.
        for _ in 0..20 {
            window.harness.step();
            std::thread::sleep(Duration::from_millis(5));
            let look = window.app().look;
            let full = ["a", "b", "d"].map(|name| {
                let id = window.id(name);
                window.app().library.has_image(id, Size::Full, look)
            });
            assert!(full[["a", "b", "d"].iter().position(|n| *n == name).unwrap()]);
        }
        window.harness.run_steps(6);
        let texts = window.harness.query_all_by_label_contains(reason).count();
        assert_eq!(texts, 2, "{name}");
        assert!(!says(&window, "Loading"));
        window.press(Key::ArrowLeft);
    }
}

fn folder_from(variable: &str) -> PathBuf {
    std::env::var_os(variable).expect(variable).into()
}

/// Something to look at, and not the same for each `number`.
fn scene((width, height): (u32, u32), number: u32) -> Vec<u8> {
    let (w, h) = (width as f32, height as f32);
    let image = RgbImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32 / w, y as f32 / h);
        let off = |a: f32, b: f32| ((x - a) * w).hypot((y - b) * h) / w.min(h);
        let sun = off(0.72, 0.25) < 0.09;
        let head = off(0.4 + 0.03 * number as f32, 0.55) < 0.16;
        let is_line = (x * w) as u32 % 40 < 2 || (y * h) as u32 % 40 < 2;
        match (sun, head, y > 0.7) {
            (true, ..) => Rgb([255; 3]),
            (_, true, _) if is_line => Rgb([90, 60, 50]),
            (_, true, _) => Rgb([206, 160, 130]),
            (.., true) => Rgb([(40.0 * x) as u8, 70, 44]),
            _ => Rgb([90, (120.0 + 80.0 * y) as u8, 190]),
        }
    });
    let areas = [(300, 300, -(w * 0.1) as i16, -(h * 0.05) as i16)];
    jpeg(
        &image,
        Some(focus_exif("Canon EOS R5", 1, (width, height), &areas)),
    )
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test compare frames --
/// --ignored`. With photos in `CULLER_SAMPLES`, these are shown too.
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_lines_with_little_room() {
    let folder = folder_from("CULLER_FRAMES");
    fs::create_dir_all(&folder).unwrap();
    let names = ["IMG_2101", "IMG_2102", "20260101_120000_IMG_2103", "x"];
    for scale in [1.0, 2.0] {
        let fixture = Fixture::new();
        for (number, name) in (0..).zip(names) {
            fixture.write(&format!("{name}.jpg"), scene(WIDE, number));
        }
        let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| {
            app.library.progress() == (4, 4) && app.selection.visible().len() == 4
        });
        window.press_with(CMD, Key::A);
        for key in [Key::Num5, Key::Num6, Key::C] {
            window.press(key);
        }
        settled(&mut window);
        window.press(Key::O);
        settled(&mut window);
        window.harness.run_steps(8);
        let image = window.harness.render().unwrap();
        image
            .save(folder.join(format!("lines-{scale}x.png")))
            .unwrap();
        window.press(Key::Z);
        window.harness.run_steps(8);
        let image = window.harness.render().unwrap();
        let file = format!("lines-zoomed-{scale}x.png");
        image.save(folder.join(file)).unwrap();
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = folder_from("CULLER_FRAMES");
    fs::create_dir_all(&folder).unwrap();
    let shapes = [WIDE, TALL, (3600, 1200), (2000, 2000)];
    let mixed = Fixture::new();
    let burst = Fixture::new();
    for (number, name) in (0..).zip(["a", "b", "c", "d"]) {
        mixed.write(
            &format!("IMG_210{name}.jpg"),
            scene(shapes[number], number as u32),
        );
        burst.write(&format!("IMG_310{name}.jpg"), scene(WIDE, number as u32));
    }
    let mut sets = vec![("mixed", mixed), ("burst", burst)];
    if let Some(samples) = std::env::var_os("CULLER_SAMPLES") {
        let real = Fixture::new();
        let files = fs::read_dir(samples)
            .unwrap()
            .map(|file| file.unwrap().path());
        let mut files: Vec<_> = files.collect();
        files.sort();
        let raw = files
            .iter()
            .filter(|file| file.extension().is_some_and(|e| e == "CR3"));
        for file in raw.take(4) {
            for file in [file.clone(), file.with_extension("xmp")] {
                if file.exists() {
                    fs::copy(
                        &file,
                        real.path(file.file_name().unwrap().to_str().unwrap()),
                    )
                    .unwrap();
                }
            }
        }
        sets.push(("real", real));
    }
    for (size, scale, name) in [
        (vec2(1440.0, 900.0), 2.0, "large-2x"),
        (vec2(1200.0, 800.0), 1.0, "middle-1x"),
        (vec2(900.0, 600.0), 1.0, "small-1x"),
        (vec2(900.0, 600.0), 2.0, "small-2x"),
    ] {
        for (set, fixture) in &sets {
            let mut window = Window::new(fixture.window_config(), size, scale);
            window.app().open(fixture.folder.path().to_owned());
            window.until("the photos", |app| {
                app.library.progress() == (4, 4) && app.selection.visible().len() == 4
            });
            let save = |window: &mut Window, what: &str| {
                std::thread::sleep(Duration::from_millis(400));
                window.harness.run_steps(8);
                let image = window.harness.render().unwrap();
                image
                    .save(folder.join(format!("{set}-{name}-{what}.png")))
                    .unwrap();
            };
            for count in 2..=4 {
                let ids = window.app().selection.visible()[..count].to_vec();
                window.app().selection.clear();
                for id in ids {
                    window.app().selection.toggle(id);
                }
                window.harness.run_steps(2);
                window.press(Key::C);
                settled(&mut window);
                save(&mut window, &format!("{count}-fit"));
                window.press(Key::Num4);
                window.press(Key::Num6);
                window.press(Key::ArrowLeft);
                window.press(Key::X);
                window.press_with(Modifiers::SHIFT, Key::A);
                let id = window.app().selection.focused().unwrap();
                if window.app().loupe_view().unwrap().is_fit() {
                    window.press(Key::Z);
                }
                if window.app().loupe_view().unwrap().size().max_elem() > 2600.0 {
                    window.until("every pixel", |app| {
                        app.library.has_image(id, Size::Full, app.look)
                    });
                }
                save(&mut window, &format!("{count}-zoomed"));
                window.press(Key::A);
                window.press(Key::W);
                save(&mut window, &format!("{count}-zoomed-marks"));
                window.press_with(Modifiers::SHIFT, Key::A);
                window.press(Key::Escape);
                window.press(Key::C);
                save(&mut window, &format!("{count}-fit-marks"));
                window.press(Key::A);
                window.press(Key::W);
                window.press(Key::C);
            }
        }
    }
}

/// What this process and those it started have in memory, in bytes.
fn in_memory() -> (u64, u64) {
    let own = std::process::id().to_string();
    let listed = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss="])
        .output();
    let listed = String::from_utf8(listed.unwrap().stdout).unwrap();
    let mut sums = (0, 0);
    for line in listed.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let bytes = fields[2].parse::<u64>().unwrap() * 1024;
        if fields[0] == own {
            sums.0 += bytes;
        } else if fields[1] == own {
            sums.1 += bytes;
        }
    }
    sums
}

/// `cargo test --release -p culler-app --test compare memory_with -- --ignored
/// --nocapture`
#[test]
#[ignore = "a measurement"]
fn memory_with_four_photos_of_100_megapixels() {
    let fixture = Fixture::new();
    let photo = scene((11648, 8736), 1);
    for name in ["a", "b", "c", "d"] {
        fixture.write(&format!("{name}.jpg"), &photo);
    }
    let mut window = Window::new(fixture.window_config(), vec2(1440.0, 900.0), 2.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (4, 4) && app.selection.visible().len() == 4
    });
    let megabytes = |bytes: u64| bytes / 1_000_000;
    let say = |what: &str, (own, others): (u64, u64)| {
        println!(
            "{what}: app {} MB, decoders {} MB",
            megabytes(own),
            megabytes(others)
        );
    };
    say("grid", in_memory());
    select(&mut window, &["a", "b", "c", "d"]);
    window.press(Key::C);
    settled(&mut window);
    std::thread::sleep(Duration::from_millis(500));
    window.harness.run_steps(20);
    say("compare, fit", in_memory());
    window.press(Key::Z);
    let start = Instant::now();
    let (mut most, mut last) = ((0, 0), 0);
    let mut asked = Instant::now();
    loop {
        window.harness.step();
        if asked.elapsed() > Duration::from_millis(50) {
            let (own, others) = in_memory();
            if own + others > last {
                (most, last) = ((own, others), own + others);
            }
            asked = Instant::now();
        }
        let look = window.app().look;
        let full = ["a", "b", "c", "d"].map(|name| {
            let id = window.id(name);
            window.app().library.has_image(id, Size::Full, look)
        });
        if full == [true; 4] && !says(&window, "Loading") {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(90), "{full:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    say(
        &format!("at most until all are sharp, {:?}", start.elapsed()),
        most,
    );
    let at = view(&mut window, "a").area().center();
    let mut slowest = Duration::ZERO;
    for step in 0..60 {
        let by = if step % 2 == 0 { 300.0 } else { -260.0 };
        window.harness.hover_at(at);
        button(&window, at, true);
        window.harness.step();
        window.harness.hover_at(at + vec2(by, by / 2.0));
        let frame = Instant::now();
        window.harness.step();
        slowest = slowest.max(frame.elapsed());
        button(&window, at + vec2(by, by / 2.0), false);
        window.harness.step();
    }
    say(
        &format!("after moving around, slowest frame {slowest:?}"),
        in_memory(),
    );
}
