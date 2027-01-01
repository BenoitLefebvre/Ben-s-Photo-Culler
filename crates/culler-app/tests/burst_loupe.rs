//! Going through a burst with one photo on screen, also when the grid shows only
//! one of its photos.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{CullerApp, Mode};
use culler_core::{Filter, Section, Sharpness, SortKey, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, OutputCommand, PointerButton, Rect, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const SHIFT: Modifiers = Modifiers::SHIFT;
const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));
const REJECTED: Option<Rating> = Some(Rating::Rejected);
/// In the window, and alone on the screen.
const BOTH: [Key; 2] = [Key::Space, Key::F];
const UNRATED: (Section, Value) = (Section::Ratings, Value::Missing);

/// Photos of one camera, each at so many milliseconds.
fn taken(photos: &[(&str, u32)]) -> Fixture {
    let fixture = Fixture::new();
    for &(name, millis) in photos {
        let image = RgbImage::from_pixel(60, 40, Rgb(RED));
        let exif = Exif::at(millis).bytes();
        let path = fixture.path(&format!("{name}.jpg"));
        fs::write(path, jpeg(&image, Some(exif))).unwrap();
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

fn rated(fixture: &Fixture, name: &str, stars: i32) {
    let xmp = sidecar(&format!(r#"xmp:Rating="{stars}""#));
    fixture.write(&format!("{name}.xmp"), xmp);
}

#[track_caller]
fn until_loaded(window: &mut Window, count: usize) {
    window.until("the photos", |app: &mut CullerApp| {
        let mut photos = app.library.photos().iter();
        app.library.progress() == (count, count) && photos.all(|it| app.library.is_read(it.id))
    });
    // Lets the grid take in what has changed.
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
}

#[track_caller]
fn loaded(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.window();
    until_loaded(&mut window, count);
    window
}

/// Selects `name`, which the grid shows, and nothing else.
fn select(window: &mut Window, name: &str) {
    let id = window.id(name);
    window.app().selection.click(id);
    window.harness.run_steps(2);
}

/// The window with only `name` on screen, opened with `key`.
#[track_caller]
fn at(fixture: &Fixture, count: usize, name: &str, key: Key) -> Window {
    let mut window = loaded(fixture, count);
    select(&mut window, name);
    window.press(key);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.app().is_full_screen(), key == Key::F);
    window
}

/// The name of the photo on screen. It is the one that has the focus, and the
/// only one selected.
#[track_caller]
fn on_screen(window: &mut Window) -> String {
    let label = {
        let images = window.harness.get_all_by_role(Role::Image);
        let labels = images.filter_map(|image| image.accesskit_node().label());
        let mut photos = labels.filter_map(|label| {
            let name = label.strip_prefix("Photo ")?.split_once(".jpg")?.0;
            Some(name.to_owned())
        });
        photos.next().expect("a photo is on screen")
    };
    assert_eq!(window.selected(), [label.as_str()]);
    label
}

/// What stands on the photo about its burst.
fn count(window: &Window) -> Option<String> {
    let labels = window.harness.query_all_by_role(Role::Label);
    let mut labels = labels.filter_map(|label| {
        let node = label.accesskit_node();
        node.label().or(node.value())
    });
    labels.find_map(|label| {
        let numbers = label.strip_prefix("Photo ")?;
        let numbers = numbers.strip_suffix(" in this burst")?;
        Some(numbers.to_owned())
    })
}

/// The photo on screen with its count.
#[track_caller]
fn seen(window: &mut Window) -> String {
    let name = on_screen(window);
    match count(window) {
        Some(count) => format!("{name} {count}"),
        None => name,
    }
}

/// What is on screen after each of so many presses of `key`.
#[track_caller]
fn walk(window: &mut Window, key: Key, steps: usize) -> Vec<String> {
    let step = |_| {
        window.press(key);
        seen(window)
    };
    (0..steps).map(step).collect()
}

fn ratings<const N: usize>(window: &mut Window, names: [&str; N]) -> [Option<Rating>; N] {
    names.map(|name| {
        let rating = window.rating(name);
        rating.filter(|rating| *rating != Rating::Stars(0))
    })
}

/// All in one frame. Otherwise each event gets one of its own here.
fn press_at_once(window: &mut Window, keys: &[Key]) {
    for &key in keys {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
    }
    window.harness.step();
    window.harness.run();
}

fn delete(fixture: &Fixture, window: &mut Window, name: &str) {
    let left = window.app().library.photos().len() - 1;
    fs::remove_file(fixture.path(&format!("{name}.jpg"))).unwrap();
    window.app().library.refocused();
    window.until("it to go", |app| app.library.photos().len() == left);
    window.harness.run_steps(3);
}

const FORTH: [&str; 7] = [
    "b 1 of 3", "c 2 of 3", "d 3 of 3", "e", "f 1 of 2", "g 2 of 2", "g 2 of 2",
];
const BACK: [&str; 7] = [
    "f 1 of 2", "e", "d 3 of 3", "c 2 of 3", "b 1 of 3", "a", "a",
];

#[test]
fn the_arrows_go_through_every_photo_of_a_closed_burst() {
    for key in BOTH {
        let fixture = two_bursts();
        // Not where an arrow enters it, whatever its cell shows.
        rated(&fixture, "c", 5);
        let mut window = at(&fixture, 7, "a", key);
        assert_eq!(seen(&mut window), "a");
        let made = window.app().restacks();
        assert_eq!(walk(&mut window, Key::ArrowRight, 7), FORTH, "{key:?}");
        assert_eq!(walk(&mut window, Key::ArrowLeft, 7), BACK, "{key:?}");
        // As before, down and up do the same.
        assert_eq!(walk(&mut window, Key::ArrowDown, 7), FORTH, "{key:?}");
        assert_eq!(walk(&mut window, Key::ArrowUp, 7), BACK, "{key:?}");
        assert_eq!(window.app().restacks(), made);
        window.press(Key::Escape);
        assert_eq!(window.shown(), ["a", "c", "e", "f"], "still closed");
    }
}

#[test]
fn the_arrows_go_through_an_open_burst_in_the_same_way() {
    for key in BOTH {
        let fixture = two_bursts();
        let mut window = loaded(&fixture, 7);
        window.click("Open all stacks");
        select(&mut window, "a");
        window.press(key);
        assert_eq!(walk(&mut window, Key::ArrowRight, 7), FORTH, "{key:?}");
        assert_eq!(walk(&mut window, Key::ArrowLeft, 7), BACK, "{key:?}");
        window.press(Key::ArrowRight);
        window.press(Key::ArrowRight);
        window.press(Key::Escape);
        assert_eq!(window.shown().len(), 7, "still open");
        assert_eq!(window.selected(), ["c"]);
    }
}

#[test]
fn without_stacks_nothing_is_counted() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    window.app().settings.stacks = false;
    window.harness.run_steps(3);
    select(&mut window, "a");
    window.press(Key::Space);
    assert_eq!(walk(&mut window, Key::ArrowRight, 3), ["b", "c", "d"]);
    assert_eq!(walk(&mut window, Key::ArrowLeft, 2), ["c", "b"]);
    window.press(Key::Escape);
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn a_closed_stack_opens_at_the_photo_it_shows() {
    for key in BOTH {
        let fixture = two_bursts();
        rated(&fixture, "c", 4);
        let mut window = at(&fixture, 7, "c", key);
        assert_eq!(seen(&mut window), "c 2 of 3");
        window.press(Key::Escape);
        assert_eq!(window.selected(), ["c"]);
    }
}

#[test]
fn a_key_changes_only_the_photo_on_screen() {
    for key in BOTH {
        let fixture = two_bursts();
        let mut window = at(&fixture, 7, "b", key);
        window.press(Key::ArrowRight);
        window.press(Key::Num4);
        window.press(Key::Num6);
        assert_eq!(seen(&mut window), "c 2 of 3");
        window.press(Key::ArrowRight);
        window.press(Key::X);
        window.press(Key::ArrowLeft);
        assert_eq!(seen(&mut window), "c 2 of 3");
        let all = ["a", "b", "c", "d", "e", "f", "g"];
        let after = [None, None, STARS(4), REJECTED, None, None, None];
        assert_eq!(ratings(&mut window, all), after, "{key:?}");
        for name in all {
            let id = window.id(name);
            let label = window.app().photo(id).unwrap().xmp.label.clone();
            assert_eq!(label, (name == "c").then_some(Label::Red), "{name}");
        }
        for (name, stars) in [("c", STARS(4)), ("d", REJECTED)] {
            let sidecar = fixture.path(&format!("{name}.xmp"));
            window.until("it on disk", |_| rating_in(&sidecar) == stars);
        }
        assert!(!fixture.path("b.xmp").exists());
    }
}

#[test]
fn a_clicked_star_changes_only_the_photo_on_screen() {
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "b", Key::Space);
    window.press(Key::ArrowRight);
    window.click("3 stars (3) in the details");
    let names = ["b", "c", "d"];
    assert_eq!(ratings(&mut window, names), [None, STARS(3), None]);
    window.app().settings.auto_advance = true;
    window.click("2 stars (2) in the details");
    assert_eq!(seen(&mut window), "d 3 of 3");
    window.click("1 star (1) in the details");
    assert_eq!(seen(&mut window), "e");
    assert_eq!(ratings(&mut window, names), [None, STARS(2), STARS(1)]);
    // Once the pointer has come to rest too.
    window.harness.run_steps(60);
    assert_eq!(seen(&mut window), "e");
}

#[test]
fn auto_advance_goes_through_a_closed_burst() {
    for key in BOTH {
        let fixture = two_bursts();
        let mut window = loaded(&fixture, 7);
        window.app().settings.auto_advance = true;
        select(&mut window, "a");
        window.press(key);
        let mut steps = Vec::new();
        for stars in [Key::Num1, Key::Num2, Key::Num3, Key::X, Key::Num5] {
            window.press(stars);
            steps.push(seen(&mut window));
        }
        assert_eq!(steps, ["b 1 of 3", "c 2 of 3", "d 3 of 3", "e", "f 1 of 2"]);
        let names = ["a", "b", "c", "d", "e", "f"];
        let after = [STARS(1), STARS(2), STARS(3), REJECTED, STARS(5), None];
        assert_eq!(ratings(&mut window, names), after);
    }
}

#[test]
fn n_goes_to_a_hidden_photo_and_opens_nothing() {
    for key in BOTH {
        let fixture = two_bursts();
        for name in ["b", "d", "e", "f"] {
            rated(&fixture, name, 3);
        }
        let mut window = at(&fixture, 7, "a", key);
        window.press(Key::N);
        assert_eq!(seen(&mut window), "c 2 of 3");
        window.press(Key::N);
        assert_eq!(seen(&mut window), "g 2 of 2");
        window.press(Key::N);
        assert_eq!(seen(&mut window), "a");
        window.until_text("That was the last one. Went on from the start.");
        let opened = window.harness.query_by_label_contains("Opened");
        assert!(opened.is_none());
        window.press(Key::Escape);
        assert_eq!(window.shown(), ["a", "b", "e", "f"]);
    }
}

#[test]
fn only_blurred_photos_come_with_that_filter_also_within_a_burst() {
    const SHARP: f32 = 0.3;
    const BLUR: f32 = 3.0;
    let fixture = Fixture::new();
    for (name, millis, blur) in [
        ("a", 0, SHARP),
        ("b", 5_000, BLUR),
        ("c", 5_200, SHARP),
        ("d", 5_400, BLUR),
        ("e", 9_000, BLUR),
        ("f", 12_000, SHARP),
        ("g", 12_300, BLUR),
    ] {
        fixture.write(&format!("{name}.jpg"), sharp::taken(millis, blur));
    }
    for key in BOTH {
        let mut window = loaded(&fixture, 7);
        window.filter_by(&[(Section::Sharpness, Value::Sharpness(Sharpness::Blurred))]);
        window.until("the answers", |app| {
            let mut photos = app.library.photos().iter();
            photos.all(|photo| app.library.sharpness(photo.id).is_some())
        });
        std::thread::sleep(Duration::from_millis(400));
        window.harness.run_ok();
        assert_eq!(window.shown(), ["b", "e", "g"]);
        select(&mut window, "b");
        window.press(key);
        assert_eq!(seen(&mut window), "b 1 of 2");
        let forth = walk(&mut window, Key::ArrowRight, 3);
        assert_eq!(forth, ["d 2 of 2", "e", "g"]);
        let back = walk(&mut window, Key::ArrowLeft, 3);
        assert_eq!(back, ["e", "d 2 of 2", "b 1 of 2"]);
    }
}

#[test]
fn a_photo_that_no_longer_passes_the_filter_stays_until_the_next_step() {
    for key in BOTH {
        let fixture = two_bursts();
        let mut window = loaded(&fixture, 7);
        window.filter_by(&[UNRATED]);
        select(&mut window, "b");
        window.press(key);
        window.press(Key::ArrowRight);
        window.press(Key::Num3);
        assert_eq!(seen(&mut window), "c 2 of 3");
        window.press(Key::Num2);
        assert_eq!(
            ratings(&mut window, ["b", "c", "d"]),
            [None, STARS(2), None]
        );
        assert_eq!(walk(&mut window, Key::ArrowRight, 2), ["d 2 of 2", "e"]);
        assert_eq!(
            walk(&mut window, Key::ArrowLeft, 2),
            ["d 2 of 2", "b 1 of 2"]
        );
        window.press(Key::Num1);
        // Back in the grid with a photo that no longer passes.
        window.press(Key::Escape);
        window.press(Key::ArrowRight);
        assert_eq!(window.shown(), ["a", "d", "e", "f"]);
        window.app().set_filter(Filter::default());
        window.harness.run();
        assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    }
}

#[test]
fn after_a_photo_that_is_gone_comes_the_next_of_its_burst() {
    for key in BOTH {
        let fixture = two_bursts();
        rated(&fixture, "b", 5);
        let mut window = at(&fixture, 7, "b", key);
        window.press(Key::ArrowRight);
        delete(&fixture, &mut window, "c");
        assert_eq!(seen(&mut window), "d 2 of 2");
        delete(&fixture, &mut window, "d");
        // That was the last one, so the user goes on.
        assert_eq!(seen(&mut window), "e");
        assert_eq!(window.app().mode, Mode::Loupe);
        assert_eq!(ratings(&mut window, ["b", "e"]), [STARS(5), None]);
    }
}

#[test]
fn after_a_photo_that_is_gone_a_burst_begins_with_its_first() {
    let fixture = two_bursts();
    rated(&fixture, "c", 5);
    let mut window = at(&fixture, 7, "a", Key::Space);
    delete(&fixture, &mut window, "a");
    assert_eq!(seen(&mut window), "b 1 of 3");
    window.press(Key::Escape);
    assert_eq!(window.shown(), ["c", "e", "f"]);
}

#[test]
fn back_in_the_grid_the_closed_stack_has_the_focus_and_shows_its_best() {
    for key in BOTH {
        let fixture = two_bursts();
        rated(&fixture, "d", 4);
        let mut window = at(&fixture, 7, "a", key);
        window.press(Key::ArrowRight);
        window.press(Key::ArrowRight);
        window.press(Key::Num2);
        window.press(Key::Escape);
        assert_eq!(window.app().mode, Mode::Grid);
        assert_eq!(window.shown(), ["a", "d", "e", "f"]);
        assert_eq!(window.selected(), ["d"]);
        window.press(Key::Num3);
        let names = ["a", "b", "c", "d", "e"];
        let after = [None, None, STARS(2), STARS(3), None];
        assert_eq!(ratings(&mut window, names), after);
        // From there, the arrows go from cell to cell.
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), ["e"]);
        // What is changed out of sight is named.
        window.press_with(CMD, Key::Z);
        window.press_with(CMD, Key::Z);
        window.until_text("Undone for “c.jpg”: now no rating");
    }
}

#[test]
fn the_cell_is_in_view_after_a_long_way() {
    let photos: Vec<_> = (0..150)
        .map(|number| (format!("p{number:03}"), number * 100 + number / 5 * 2_000))
        .collect();
    let photos: Vec<_> = photos
        .iter()
        .map(|(name, at)| (name.as_str(), *at))
        .collect();
    let fixture = taken(&photos);
    let mut window = at(&fixture, 150, "p000", Key::Space);
    for _ in 0..137 {
        window.harness.key_press(Key::ArrowRight);
        window.harness.step();
    }
    window.harness.run();
    assert_eq!(seen(&mut window), "p137 3 of 5");
    window.press(Key::Escape);
    window.harness.run_steps(3);
    assert_eq!(window.selected(), ["p135"]);
    let place = window.cell("p135.jpg, closed stack of 5 photos").rect();
    assert!(place.top() > 60.0 && place.bottom() < 790.0, "{place:?}");
}

#[test]
fn no_key_changes_a_photo_that_was_not_on_screen_yet() {
    let names = ["a", "b", "c", "d", "e", "f", "g"];
    let before = [None, None, None, STARS(4), None, None, None];
    for way in BOTH {
        let fixture = two_bursts();
        rated(&fixture, "d", 4);
        let mut window = at(&fixture, 7, "a", way);
        // Both of these are hidden in the grid.
        press_at_once(&mut window, &[Key::ArrowRight, Key::Num1]);
        assert_eq!(seen(&mut window), "b 1 of 3");
        press_at_once(&mut window, &[Key::ArrowRight, Key::Num6, Key::X]);
        assert_eq!(seen(&mut window), "c 2 of 3");
        // On the way back, the cell shows another photo.
        press_at_once(&mut window, &[Key::Escape, Key::Num1]);
        assert_eq!(window.app().mode, Mode::Grid);
        assert_eq!(window.selected(), ["d"]);
        assert_eq!(ratings(&mut window, names), before);
        let id = window.id("c");
        assert_eq!(window.app().photo(id).unwrap().xmp.label, None);
        // On the way in, it is the one that the cell showed.
        press_at_once(&mut window, &[way, Key::Num2]);
        assert_eq!(seen(&mut window), "d 3 of 3");
        let after = [None, None, None, STARS(2), None, None, None];
        assert_eq!(ratings(&mut window, names), after);
    }
}

#[test]
fn a_second_key_at_once_does_not_reach_the_photo_that_comes_next() {
    let fixture = two_bursts();
    let names = ["b", "e", "f"];
    let mut window = at(&fixture, 7, "e", Key::Space);
    // The grid shows this one, but it is not on screen yet either.
    press_at_once(&mut window, &[Key::ArrowRight, Key::Num1]);
    assert_eq!(seen(&mut window), "f 1 of 2");
    assert_eq!(ratings(&mut window, names), [None; 3]);
    window.press(Key::ArrowLeft);
    window.app().settings.auto_advance = true;
    press_at_once(&mut window, &[Key::Num3, Key::Num2]);
    assert_eq!(seen(&mut window), "f 1 of 2");
    assert_eq!(ratings(&mut window, names), [None, STARS(3), None]);
}

const TOO_EARLY: &str = "A key came too early for this photo and was not used. Press it again.";

/// Whether there is a word about a key that was not used.
fn is_told(window: &Window) -> bool {
    window.harness.query_by_label(TOO_EARLY).is_some()
}

#[test]
fn a_key_that_comes_too_early_is_told_and_its_photo_stays_on_screen() {
    let keys = [Key::Num3, Key::ArrowRight, Key::Num4, Key::ArrowRight];
    for way in BOTH {
        for (first, second) in [("a", "b 1 of 3"), ("d", "e")] {
            let fixture = two_bursts();
            let mut window = loaded(&fixture, 7);
            window.click("Open all stacks");
            select(&mut window, first);
            window.press(way);
            press_at_once(&mut window, &keys);
            assert_eq!(seen(&mut window), second);
            let names = [first, &second[..1]];
            assert_eq!(ratings(&mut window, names), [STARS(3), None]);
            assert!(is_told(&window));
            window.press(Key::Num4);
            assert_eq!(ratings(&mut window, names), [STARS(3), STARS(4)]);
            assert!(!is_told(&window));
        }
        // With a frame for each, all of them count.
        let fixture = two_bursts();
        let mut window = at(&fixture, 7, "a", way);
        for key in keys {
            window.harness.key_press(key);
        }
        window.harness.run();
        assert_eq!(seen(&mut window), "c 2 of 3");
        let after = [STARS(3), STARS(4), None];
        assert_eq!(ratings(&mut window, ["a", "b", "c"]), after);
        assert!(!is_told(&window));
    }
}

#[test]
fn whatever_key_came_too_early_nothing_after_it_is_used() {
    for mark in [Key::Num2, Key::Num6, Key::X] {
        for after in [Key::ArrowLeft, Key::N, Key::Escape, Key::F, Key::C] {
            let fixture = two_bursts();
            let mut window = at(&fixture, 7, "a", Key::Space);
            press_at_once(&mut window, &[Key::N, mark, after]);
            assert_eq!(seen(&mut window), "b 1 of 3", "{mark:?} {after:?}");
            assert!(!window.app().is_full_screen());
            assert!(is_told(&window));
            assert_eq!(ratings(&mut window, ["a", "b"]), [None; 2]);
        }
    }
    // It would take back what the first key did.
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "a", Key::Space);
    window.app().settings.auto_advance = true;
    for (modifiers, key) in [
        (Modifiers::NONE, Key::Num3),
        (Modifiers::NONE, Key::Num2),
        (CMD, Key::Z),
    ] {
        window.harness.input_mut().events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
    }
    window.harness.step();
    window.harness.run();
    assert_eq!(seen(&mut window), "b 1 of 3");
    assert!(is_told(&window));
    assert_eq!(ratings(&mut window, ["a", "b"]), [STARS(3), None]);
}

/// As for the search, or the name typed next would be keys for the photos.
#[test]
fn a_name_typed_after_a_key_that_came_too_early_changes_no_photo() {
    for is_gone in [false, true] {
        let fixture = two_bursts();
        let mut window = at(&fixture, 7, "a", Key::Space);
        let mut keys = vec![
            (Modifiers::NONE, Key::ArrowRight),
            (Modifiers::NONE, Key::Num4),
            (CMD | SHIFT, Key::R),
        ];
        if is_gone {
            // Its place is taken by another in the frame of the keys.
            fs::remove_file(fixture.path("a.jpg")).unwrap();
            window.app().library.refocused();
            let start = Instant::now();
            while window.app().library.photos().len() == 7 {
                window.app().library.poll();
                assert!(start.elapsed() < LIMIT);
                std::thread::sleep(Duration::from_millis(5));
            }
            keys.remove(0);
        }
        for (modifiers, key) in keys {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
        }
        window.harness.step();
        for (key, text) in [(Key::X, "x"), (Key::Num5, "5"), (Key::Num6, "6")] {
            window.harness.key_press(key);
            window.harness.event(Event::Text(text.into()));
        }
        window.harness.run();
        assert!(window.harness.query_by_label("Rename 1 photo").is_some());
        assert_eq!(ratings(&mut window, ["b", "c", "d"]), [None; 3]);
        let b = window.id("b");
        assert_eq!(window.app().photo(b).unwrap().xmp.label, None);
    }
}

/// The button of the mouse is let go in the frame of the arrow key.
#[test]
fn a_click_on_a_mark_that_comes_too_early_is_told_too() {
    for mark in ["3 stars (3)", "Reject (X)", "Red label (6)"] {
        let fixture = two_bursts();
        let mut window = at(&fixture, 7, "b", Key::Space);
        let label = format!("{mark} in the details");
        let at = place_of(&window, &label).center();
        window.harness.hover_at(at);
        window.harness.run();
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        window.harness.event(button(true));
        window.harness.step();
        assert!(!is_told(&window));
        window.harness.input_mut().events.push(button(false));
        press_at_once(&mut window, &[Key::ArrowRight]);
        assert_eq!(seen(&mut window), "c 2 of 3");
        let told = "A click came too early for this photo and was not used. Click again.";
        assert!(window.harness.query_by_label(told).is_some(), "{mark}");
        assert_eq!(ratings(&mut window, ["b", "c"]), [None; 2]);
        let c = window.id("c");
        assert_eq!(window.app().photo(c).unwrap().xmp.label, None);
    }
}

/// The bar over the photo is drawn after it.
#[test]
fn a_key_right_after_a_click_in_the_bar_waits_for_the_photo_to_be_drawn() {
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "b", Key::F);
    window.app().settings.auto_advance = true;
    let click_and_press = |window: &mut Window, label: &str| {
        window.harness.hover_at(pos2(600.0, 5.0));
        window.harness.run();
        window.harness.run_steps(30);
        window.harness.get_by_label(label).click();
        window.harness.key_press(Key::Num5);
        window.harness.run();
    };
    let names = ["b", "c", "d"];
    click_and_press(&mut window, "3 stars (3) in the details");
    assert_eq!(seen(&mut window), "c 2 of 3");
    assert_eq!(ratings(&mut window, names), [STARS(3), None, None]);
    assert!(is_told(&window));
    // The grid shows the best one then.
    click_and_press(&mut window, "Leave full screen (F or Esc)");
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(ratings(&mut window, names), [STARS(3), None, None]);
    assert!(is_told(&window));
    // If that is the one that was on screen, the key counts.
    window.press(Key::F);
    click_and_press(&mut window, "Leave full screen (F or Esc)");
    assert_eq!(ratings(&mut window, names), [STARS(5), None, None]);
}

#[test]
fn bursts_of_two_cameras_at_once_are_gone_through_in_order_of_time() {
    let fixture = Fixture::new();
    for (name, millis, camera) in [
        ("a", 5_000, "One"),
        ("b", 5_100, "Two"),
        ("c", 5_200, "One"),
        ("d", 5_300, "Two"),
        ("e", 5_400, "One"),
        ("f", 9_000, "One"),
    ] {
        let image = RgbImage::from_pixel(60, 40, Rgb(RED));
        let exif = Exif::at(millis).model(camera).bytes();
        let path = fixture.path(&format!("{name}.jpg"));
        fs::write(path, jpeg(&image, Some(exif))).unwrap();
    }
    let mut window = at(&fixture, 6, "a", Key::Space);
    assert_eq!(seen(&mut window), "a 1 of 3");
    let forth = ["b 1 of 2", "c 2 of 3", "d 2 of 2", "e 3 of 3", "f"];
    assert_eq!(walk(&mut window, Key::ArrowRight, 5), forth);
    let back = ["e 3 of 3", "d 2 of 2", "c 2 of 3", "b 1 of 2", "a 1 of 3"];
    assert_eq!(walk(&mut window, Key::ArrowLeft, 5), back);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.press(Key::Num2);
    window.press(Key::Escape);
    assert_eq!(window.shown(), ["a", "d", "f"]);
    assert_eq!(window.selected(), ["d"]);
}

#[test]
fn stacks_made_anew_leave_the_photo_on_screen() {
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "f", Key::Space);
    window.press(Key::ArrowRight);
    assert_eq!(seen(&mut window), "g 2 of 2");
    // These two were taken 0.3 seconds apart, the other three 0.2.
    window.app().settings.stack_gap = 0.2;
    window.harness.run_steps(3);
    assert_eq!(seen(&mut window), "g");
    window.app().settings.stack_gap = 0.5;
    window.harness.run_steps(3);
    assert_eq!(seen(&mut window), "g 2 of 2");
    // Without the order by time there are none.
    window.app().sort.key = SortKey::Name;
    window.harness.run_steps(3);
    assert_eq!(seen(&mut window), "g");
    window.press(Key::Num2);
    assert_eq!(ratings(&mut window, ["f", "g"]), [None, STARS(2)]);
    assert_eq!(walk(&mut window, Key::ArrowLeft, 2), ["f", "e"]);
}

#[test]
fn nothing_is_called_hidden_while_its_photos_are_gone_through() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    select(&mut window, "b");
    let hidden = "not the 2 hidden in their stacks";
    let is_there = |window: &Window| window.harness.query_by_label_contains(hidden).is_some();
    assert!(is_there(&window));
    window.press(Key::Space);
    assert!(!is_there(&window));
    assert!(
        window
            .harness
            .query_by_label_contains("1 selected")
            .is_some()
    );
    window.press(Key::Escape);
    assert!(is_there(&window));
}

#[test]
fn a_selection_of_several_outlasts_a_look_at_one() {
    let fixture = two_bursts();
    rated(&fixture, "b", 3);
    let mut window = loaded(&fixture, 7);
    let (a, b) = (window.id("a"), window.id("b"));
    window.app().selection.click(a);
    window.app().selection.toggle(b);
    window.harness.run_steps(2);
    window.press(Key::Space);
    window.press(Key::X);
    window.press(Key::Escape);
    // The one shown now is the best of those that are left.
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
    assert_eq!(window.selected(), ["a", "c"]);
    assert_eq!(
        ratings(&mut window, ["a", "b", "c"]),
        [None, REJECTED, None]
    );
}

#[test]
fn compared_photos_are_still_all_that_the_arrows_reach() {
    let fixture = two_bursts();
    let mut window = loaded(&fixture, 7);
    let (b, e) = (window.id("b"), window.id("e"));
    window.app().selection.click(b);
    window.app().selection.toggle(e);
    window.harness.run_steps(2);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    window.press(Key::F);
    let focused = |window: &mut Window| {
        let id = window.app().selection.focused().unwrap();
        ["b", "e"].into_iter().find(|name| window.id(name) == id)
    };
    for (key, name) in [
        (Key::ArrowLeft, "b"),
        (Key::ArrowRight, "e"),
        (Key::ArrowRight, "e"),
        (Key::ArrowLeft, "b"),
    ] {
        window.press(key);
        assert_eq!(focused(&mut window), Some(name));
        // It says where in its burst it is, not which of those compared.
        let place = (name == "b").then_some("1 of 3");
        assert_eq!(count(&window).as_deref(), place);
        assert_eq!(window.selected(), ["b", "e"]);
    }
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Compare);
}

/// Both leave full screen on the way.
#[test]
fn what_is_opened_from_full_screen_is_for_the_same_photos() {
    let fixture = two_bursts();
    rated(&fixture, "b", 3);
    let mut window = loaded(&fixture, 7);
    let (b, e) = (window.id("b"), window.id("e"));
    window.app().selection.click(b);
    window.app().selection.toggle(e);
    window.harness.run_steps(2);
    window.app().selection.focus_on(b);
    window.harness.run_steps(2);
    window.press(Key::F);
    window.press(Key::X);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    let compared: Vec<_> = window.app().compared().iter().map(|it| it.0).collect();
    assert_eq!(compared, [b, e]);
}

/// What Shift+Cmd+C copies.
fn copied(window: &mut Window) -> Option<String> {
    let modifiers = CMD | SHIFT;
    let key = |pressed| Event::Key {
        key: Key::C,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    let events = &mut window.harness.input_mut().events;
    events.extend([key(true), key(false)]);
    window.harness.step();
    let commands = &window.harness.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn everything_else_is_about_the_photo_on_screen_too() {
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "b", Key::Space);
    window.press(Key::ArrowRight);
    assert_eq!(copied(&mut window).as_deref(), Some("c.jpg"));
    // The details name it.
    assert!(window.harness.query_all_by_label("c.jpg").next().is_some());
    window.right_click("Photo c.jpg");
    window.click("Copy name without extension");
    // While the arrows reach the others, they are not hidden.
    window.until_text("1 file name copied, without extensions.");
    window.press_with(CMD | SHIFT, Key::R);
    window.until_text("Rename 1 photo");
    assert!(window.harness.query_all_by_label_contains("c.jpg").count() > 1);
    assert!(
        window
            .harness
            .query_by_label_contains("hidden in")
            .is_none()
    );
    assert_eq!(
        window.harness.query_all_by_label_contains("b.jpg").count(),
        0
    );
}

#[test]
fn renaming_from_full_screen_is_about_the_photo_that_was_there_and_leaves_it_highlighted() {
    let fixture = two_bursts();
    // The grid would show this one for the burst.
    rated(&fixture, "b", 3);
    let mut window = at(&fixture, 7, "b", Key::F);
    window.press(Key::ArrowRight);
    assert_eq!(on_screen(&mut window), "c");
    window.press_with(CMD | SHIFT, Key::R);
    window.until_text("Rename 1 photo");
    assert!(!window.app().is_full_screen());
    assert!(
        window
            .harness
            .query_by_label_contains("hidden in closed stacks")
            .is_none()
    );
    assert_eq!(window.selected(), ["c"]);
    window.press(Key::Escape);
    window.harness.run_steps(3);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["c"]);
    assert_eq!(window.shown(), ["a", "c", "e", "f"]);
}

#[test]
fn g_tells_what_it_does_to_the_grid() {
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "b", Key::Space);
    window.press(Key::ArrowRight);
    window.press(Key::G);
    window.until_text("The gallery now shows all 3 photos of this stack.");
    assert_eq!(seen(&mut window), "c 2 of 3");
    window.press(Key::G);
    window.until_text("The gallery now shows one of the 3 photos of this stack.");
    assert_eq!(seen(&mut window), "c 2 of 3");
    window.press(Key::Escape);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
}

#[test]
fn the_photos_that_the_arrows_lead_to_are_loaded_ahead() {
    let fixture = two_bursts();
    let mut window = at(&fixture, 7, "b", Key::Space);
    let is_there = |window: &mut Window, name: &str| {
        let id = window.id(name);
        let library = &mut window.app().library;
        library
            .current_image(id, Size::Large, Look::Edited)
            .is_some()
    };
    let beside = ["a", "c"].map(|name| window.id(name));
    window.until("the photos on both sides", |app| {
        let is_there = |id| app.library.has_image(id, Size::Large, Look::Edited);
        beside.into_iter().all(is_there)
    });
    // The next cell of the grid is not the next photo.
    assert!(!is_there(&mut window, "e"));
}

#[track_caller]
fn place_of(window: &Window, label: &str) -> Rect {
    window.harness.get_by_label(label).rect()
}

#[test]
fn the_count_is_at_the_bottom_and_covers_nothing() {
    for (key, size) in [
        (Key::Space, vec2(900.0, 600.0)),
        (Key::Space, vec2(1440.0, 900.0)),
        (Key::F, vec2(900.0, 600.0)),
    ] {
        let fixture = two_bursts();
        // Large enough to be zoomed.
        let image = RgbImage::from_pixel(1800, 1200, Rgb(RED));
        let exif = Exif::at(5_000).bytes();
        fs::write(fixture.path("b.jpg"), jpeg(&image, Some(exif))).unwrap();
        let mut window = Window::new(fixture.window_config(), size, 1.0);
        window.app().open(fixture.folder.path().to_owned());
        until_loaded(&mut window, 7);
        select(&mut window, "b");
        window.press(key);
        let count = place_of(&window, "Photo 1 of 3 in this burst");
        let photo = place_of(&window, "Photo b.jpg");
        assert!((count.center().x - photo.center().x).abs() < 1.0);
        assert!(count.bottom() < photo.bottom() && count.bottom() > photo.bottom() - 40.0);
        // It stays where it is, and what is said for a moment goes above it.
        window.harness.key_press(Key::Num3);
        window.harness.step();
        window.harness.step();
        assert_eq!(place_of(&window, "Photo 1 of 3 in this burst"), count);
        assert!(place_of(&window, "Now 3 stars").bottom() < count.top());
        window.harness.key_press(Key::Z);
        window.harness.step();
        window.harness.step();
        assert_eq!(place_of(&window, "Photo 1 of 3 in this burst"), count);
        let texts = window.harness.query_all_by_label("100%");
        let zoom = texts.map(|text| text.rect()).find(|it| it.height() > 28.0);
        assert!(zoom.expect("the zoom").bottom() < count.top());
        window.press(Key::G);
        let text = window
            .harness
            .get_by_label_contains("The gallery now")
            .rect();
        assert!(text.bottom() < count.top());
    }
}

/// In a narrow window, that note is as wide as the photo.
#[test]
fn a_note_on_the_sharpness_makes_room_for_the_count() {
    let fixture = two_bursts();
    let image = RgbImage::from_pixel(4000, 2600, Rgb(RED));
    let exif = Exif::at(5_000).bytes();
    let path = fixture.path("b.jpg");
    fs::write(&path, jpeg(&image, Some(exif))).unwrap();
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    until_loaded(&mut window, 7);
    select(&mut window, "b");
    window.press(Key::Space);
    let b = window.id("b");
    window.until("the large image", |app| {
        let image = app.library.current_image(b, Size::Large, Look::Edited);
        image.is_some()
    });
    let before = place_of(&window, "Photo 1 of 3 in this burst");
    // Every pixel is read only when zoomed in.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    window.press(Key::Z);
    window.until_text("Not at full sharpness");
    let count = place_of(&window, "Photo 1 of 3 in this burst");
    let note = window.harness.get_by_label_contains("Not at full");
    let note = note.rect();
    assert_eq!(count, before);
    assert!(
        note.left() < count.right(),
        "else there is nothing to see here"
    );
    assert!(note.bottom() < count.top(), "{note:?} {count:?}");
    window.harness.key_press(Key::Num3);
    window.harness.run_steps(2);
    assert!(place_of(&window, "Now 3 stars").bottom() < note.top());
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test burst_loupe frames
/// -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder =
        PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set"));
    fs::create_dir_all(&folder).unwrap();
    let fixture = Fixture::new();
    // A dark one, one with hills under a bright sky, and a white one.
    for (number, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
        let image = RgbImage::from_fn(3000, 2000, |x, y| {
            let hill = 1200.0 + 200.0 * (x as f32 / 400.0 + number as f32).sin();
            let light = (y / 16) as u8;
            match number {
                1 => Rgb([8, 8, 10]),
                3 => Rgb([252, 252, 250]),
                _ if y as f32 > hill => Rgb([60 + light / 3, 110, 60]),
                _ => Rgb([130 + light, 170 + light / 2, 230]),
            }
        });
        let time = if number == 0 {
            0
        } else {
            5_000 + number as u32 * 200
        };
        let path = fixture.path(&format!("{name}.jpg"));
        fs::write(path, jpeg(&image, Some(Exif::at(time).bytes()))).unwrap();
    }
    for (size, scale) in [
        (vec2(900.0, 600.0), 1.0),
        (vec2(1440.0, 900.0), 1.0),
        (vec2(1440.0, 900.0), 2.0),
    ] {
        for (key, mode) in [(Key::Space, "loupe"), (Key::F, "full")] {
            let mut window = Window::new(fixture.window_config(), size, scale);
            window.app().open(fixture.folder.path().to_owned());
            until_loaded(&mut window, 4);
            select(&mut window, "a");
            window.press(key);
            let save = |window: &mut Window, what: &str| {
                let image = window.harness.render().unwrap();
                let name = format!("{mode}-{what}-{}@{scale}x.png", size.x);
                image.save(folder.join(name)).unwrap();
            };
            let rest = |window: &mut Window| {
                let start = Instant::now();
                loop {
                    window.harness.step();
                    std::thread::sleep(Duration::from_millis(20));
                    let is_loading = window.harness.query_by_label("Loading…").is_some();
                    if start.elapsed() > Duration::from_millis(800) && !is_loading {
                        break;
                    }
                }
            };
            for name in ["dark", "hills", "white"] {
                window.press(Key::ArrowRight);
                rest(&mut window);
                save(&mut window, name);
            }
            window.harness.key_press(Key::Num4);
            window.harness.run_steps(3);
            save(&mut window, "rated");
            window.press(Key::ArrowLeft);
            rest(&mut window);
            window.harness.key_press(Key::Z);
            window.harness.run_steps(3);
            save(&mut window, "zooming");
            window.press(Key::G);
            save(&mut window, "message");
            rest(&mut window);
            window.press(Key::Escape);
            rest(&mut window);
            if key == Key::Space {
                save(&mut window, "back");
            }
        }
    }
}
