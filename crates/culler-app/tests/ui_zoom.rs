//! Cmd and +, - or 0 make all of the window larger or smaller, but never so large that
//! the photo that the keys are for has no room.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_app::settings::View;
use culler_app::title_bar::TitleBar;
use culler_core::{Section, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, Pos2, Rect, Vec2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

/// The smallest window.
const SMALL: Vec2 = vec2(900.0, 600.0);
const LARGE: Vec2 = vec2(3840.0, 2600.0);

fn zoom(window: &Window) -> f32 {
    window.harness.ctx.zoom_factor()
}

/// Gives the window `size`, in points at a zoom of 1, and draws until all has followed.
/// As on the screen, the zoom does not change how large it is, only how many points of
/// egui that are.
fn fit(window: &mut Window, size: Vec2) {
    for _ in 0..16 {
        let now = zoom(window);
        window.harness.set_size(size / now);
        // What eframe says at each frame.
        window.app().title_bar = bar().at_zoom(now);
        window.harness.step();
    }
    let shown = window.harness.ctx.content_rect().size() * zoom(window);
    assert!((shown - size).length() < 1.0, "{shown:?}");
}

fn bar() -> TitleBar {
    TitleBar {
        buttons_end: 79.0,
        ..TitleBar::default()
    }
}

/// Presses Cmd and `key` so many times in a window of `size`.
fn press(window: &mut Window, size: Vec2, key: Key, times: usize) {
    for _ in 0..times {
        window.harness.event(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: CMD,
        });
        for _ in 0..3 {
            window.harness.step();
            let now = zoom(window);
            window.harness.set_size(size / now);
        }
    }
    fit(window, size);
}

fn photos() -> Fixture {
    let fixture = Fixture::new();
    for n in 0..40 {
        let image = RgbImage::from_pixel(90, 60, Rgb(BLUE));
        fixture.write(&format!("p{n:03}.jpg"), jpeg(&image, None));
    }
    fixture
}

fn opened(fixture: &Fixture, size: Vec2, view: View, is_tight: bool) -> Window {
    opened_at(fixture, size, view, is_tight, 1.0)
}

fn opened_at(fixture: &Fixture, size: Vec2, view: View, is_tight: bool, scale: f32) -> Window {
    let mut config = fixture.window_config();
    config.settings.view = view;
    config.settings.thumbnails_only = is_tight;
    config.settings.shows_folders = true;
    config.settings.shows_details = true;
    let mut window = Window::new(config, size, scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (40, 40));
    let first = window.app().selection.visible()[0];
    window.app().selection.click(first);
    // So that the button to clear the filter is there too.
    window.filter_by(&[(Section::Edits, Value::NotEdited)]);
    fit(&mut window, size);
    window
}

/// Where the highlighted photo is: large if it is so anywhere, else its cell.
fn highlighted(window: &mut Window) -> Option<Rect> {
    let name = window.selected().remove(0);
    let has = |role, start: String| {
        let all = window.harness.query_all_by_role(role);
        let mut all = all.filter(move |it| {
            let label = it.accesskit_node().label();
            label.is_some_and(|label| label.starts_with(&start))
        });
        all.next().map(|it| it.rect())
    };
    has(Role::Image, format!("Photo {name}")).or_else(|| has(Role::ListBoxOption, name.clone()))
}

/// Where the panels begin, which have to be shown.
#[track_caller]
fn below_bars(window: &Window) -> f32 {
    window.harness.get_by_label("Places").rect().top() - 10.0
}

/// The highlighted photo is between the bars and large enough to recognize it, and no
/// control is over another or over the photo. `top` is that of what is below the bars.
#[track_caller]
fn check(window: &mut Window, top: f32, what: &str) {
    let screen = window.harness.ctx.content_rect();
    let photo = highlighted(window).unwrap_or_else(|| panic!("{what}: no photo"));
    let roles = [
        Role::Button,
        Role::CheckBox,
        Role::ComboBox,
        Role::TextInput,
    ];
    let all = roles.into_iter().flat_map(|role| {
        let all = window.harness.query_all_by_role(role);
        all.map(|it| (it.accesskit_node().label().unwrap_or_default(), it.rect()))
    });
    let status = window.harness.get_by_label("Filmstrip").rect();
    // What is in the panels scrolls there, also to below the bars.
    let in_bars = |place: &Rect| {
        let is_low = place.center().y >= status.top() && place.bottom() <= screen.bottom();
        // The loupe has a bar of its own.
        let is_above = place.bottom() <= photo.top() && place.left() >= photo.left();
        place.bottom() < top || is_above || is_low && place.left() >= photo.left()
    };
    let controls: Vec<_> = all.filter(|(_, place)| in_bars(place)).collect();
    assert!(controls.len() > 15, "{what}: {controls:?}");
    for (n, (name, place)) in controls.iter().enumerate() {
        assert!(screen.contains_rect(*place), "{what}: {name} at {place:?}");
        for (other, there) in &controls[n + 1..] {
            let shared = place.intersect(*there);
            let is_over = shared.width() > 0.5 && shared.height() > 0.5;
            assert!(!is_over, "{what}: {name} {place:?}, {other} {there:?}");
        }
    }
    let shown = photo.intersect(Rect::from_min_max(
        Pos2::new(0.0, top),
        Pos2::new(screen.right(), status.top()),
    ));
    assert!(shown.width() > 90.0 && shown.height() > 60.0, "{photo:?}");
    assert!(shown.height() > photo.height() - 1.0, "{what}: {photo:?}");
}

/// Each view with and without the panels, and then what a key does.
#[test]
fn the_highlighted_photo_is_seen_in_every_view_however_large_the_zoom_is_wished() {
    let fixture = photos();
    // In the second one, the limit leaves no more than it has to. In the others, a zoom
    // of 2 would be too much, for the toolbar in one and for the rows in the other.
    for size in [
        SMALL,
        vec2(1520.0, 1040.0),
        vec2(1400.0, 1040.0),
        vec2(1800.0, 880.0),
    ] {
        for (view, is_tight) in [
            (View::Gallery, false),
            (View::Gallery, true),
            (View::Filmstrip, false),
            (View::Filmstrip, true),
        ] {
            let mut window = opened(&fixture, size, view, is_tight);
            press(&mut window, size, Key::Plus, 45);
            let top = below_bars(&window);
            for mode in [Mode::Grid, Mode::Loupe] {
                assert_eq!(window.app().mode, mode);
                for is_hidden in [false, true] {
                    let what = format!("{size:?} {view:?} {is_tight} {mode:?} {is_hidden}");
                    fit(&mut window, size);
                    check(&mut window, top, &what);
                    window.press(Key::ArrowRight);
                    fit(&mut window, size);
                    check(&mut window, top, &what);
                    let name = window.selected().remove(0);
                    window.press(Key::Num3);
                    assert_eq!(window.rating(&name), Some(Rating::Stars(3)), "{what}");
                    window.press(Key::Num0);
                    window.press(Key::P);
                }
                window.press(Key::Space);
            }
            window.until("the saves", |app| app.library.pending_saves() == 0);
        }
    }
}

#[test]
fn the_zoom_follows_the_window_and_comes_back() {
    let fixture = photos();
    let mut window = opened(&fixture, LARGE, View::Gallery, false);
    press(&mut window, LARGE, Key::Plus, 20);
    assert_eq!(zoom(&window), 3.0);
    for size in [vec2(1800.0, 1200.0), SMALL] {
        fit(&mut window, size);
        let now = zoom(&window);
        assert!((1.0..3.0).contains(&now), "{size:?}: {now}");
        let top = below_bars(&window);
        check(&mut window, top, &format!("{size:?}"));
        // The black bar is as high on the screen as ever.
        let help = window.harness.get_by_label("Keyboard shortcuts (?)").rect();
        assert!((help.center().y * now - 26.0).abs() < 1.5, "{help:?}");
    }
    fit(&mut window, LARGE);
    assert_eq!(zoom(&window), 3.0);
    // As far as egui goes.
    press(&mut window, LARGE, Key::Equals, 30);
    assert_eq!(zoom(&window), 5.0);
}

#[test]
fn at_the_limit_more_does_nothing_and_less_works_at_once() {
    let fixture = photos();
    let mut window = opened(&fixture, LARGE, View::Gallery, false);
    let size = vec2(1440.0, 900.0);
    fit(&mut window, size);
    press(&mut window, size, Key::Plus, 30);
    let most = zoom(&window);
    assert!((1.5..2.0).contains(&most), "{most}");
    // None of them was kept for later.
    fit(&mut window, LARGE);
    assert_eq!(zoom(&window), most);
    fit(&mut window, size);
    press(&mut window, size, Key::Minus, 1);
    assert!((zoom(&window) - (most - 0.1)).abs() < 0.001);
    press(&mut window, size, Key::Plus, 1);
    assert_eq!(zoom(&window), most);

    // Also where a larger one is wished than there is room for.
    fit(&mut window, LARGE);
    press(&mut window, LARGE, Key::Plus, 10);
    fit(&mut window, size);
    assert_eq!(zoom(&window), most);
    press(&mut window, size, Key::Plus, 3);
    fit(&mut window, LARGE);
    assert!((zoom(&window) - (most + 1.0)).abs() < 0.001);
    fit(&mut window, size);
    press(&mut window, size, Key::Minus, 1);
    assert!((zoom(&window) - (most - 0.1)).abs() < 0.001);
    press(&mut window, size, Key::Num0, 1);
    assert_eq!(zoom(&window), 1.0);
    fit(&mut window, LARGE);
    assert_eq!(zoom(&window), 1.0);
}

/// Smaller than usual is always allowed.
#[test]
fn the_smallest_window_can_be_made_to_hold_more() {
    let fixture = photos();
    let mut window = opened(&fixture, SMALL, View::Gallery, false);
    press(&mut window, SMALL, Key::Minus, 5);
    assert_eq!(zoom(&window), 0.5);
    press(&mut window, SMALL, Key::Minus, 10);
    assert_eq!(zoom(&window), 0.2);
}

/// The message about the key ends so, and can be read whole, also where the photo has no
/// room for it.
#[track_caller]
fn check_said(window: &mut Window, size: Vec2, end: &str) {
    let said = "The key was not used, as there is no room";
    window.until_text(said);
    window.harness.run_steps(3);
    let text = window.harness.get_by_label_contains(said);
    let node = text.accesskit_node();
    let words = node.label().or(node.value()).unwrap();
    assert!(words.ends_with(end), "{words}");
    let place = text.rect();
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    assert!(screen.contains_rect(place), "{size:?}: {place:?}");
    assert!(place.width() > 300.0, "{size:?}: {place:?}");
}

/// Should there be no room all the same, no key changes a photo that nobody sees.
/// The other keys work, as they may lead to where there is room.
#[test]
fn no_key_rates_a_photo_that_has_no_room() {
    let fixture = photos();
    for (view, is_tight) in [
        (View::Gallery, false),
        (View::Gallery, true),
        (View::Filmstrip, false),
        (View::Filmstrip, true),
    ] {
        let mut window = opened(&fixture, SMALL, view, is_tight);
        for mode in [Mode::Grid, Mode::Loupe] {
            // Too low, then too narrow beside the panels.
            for (size, way) in [
                (vec2(900.0, 150.0), "Make the window larger."),
                (
                    vec2(390.0, 600.0),
                    "Make the window larger or hide the panels (P).",
                ),
            ] {
                let what = format!("{view:?} {is_tight} {mode:?} {size:?}");
                window.harness.set_size(size);
                window.harness.run_steps(12);
                let name = window.selected().remove(0);
                for key in [Key::Num3, Key::X, Key::Num6] {
                    window.press(key);
                    check_said(&mut window, size, way);
                    let id = window.id(&name);
                    let xmp = window.app().photo(id).unwrap().xmp.clone();
                    assert_eq!((xmp.rating, xmp.label), (None, None), "{what} {key:?}");
                }
                window.press_with(CMD, Key::Backspace);
                assert!(
                    window
                        .harness
                        .query_by_label_contains("to the Trash?")
                        .is_none()
                );
                window.press(Key::ArrowRight);
                let next = window.selected().remove(0);
                assert_ne!(next, name, "{what}");
                window.harness.set_size(SMALL);
                window.harness.run_steps(12);
                window.press(Key::Num3);
                assert_eq!(window.rating(&next), Some(Rating::Stars(3)), "{what}");
                window.press(Key::Num0);
                window.press(Key::ArrowRight);
            }
            window.press(Key::Space);
        }
    }
}

#[test]
fn without_panels_only_a_larger_window_helps() {
    let fixture = photos();
    let mut window = opened(&fixture, SMALL, View::Gallery, false);
    window.press(Key::P);
    let size = vec2(900.0, 150.0);
    window.harness.set_size(size);
    window.harness.run_steps(12);
    window.press(Key::Num3);
    check_said(
        &mut window,
        size,
        "no room to show the photo. Make the window larger.",
    );
}

#[test]
fn nor_one_of_those_that_are_compared() {
    let fixture = photos();
    let mut window = opened(&fixture, SMALL, View::Gallery, false);
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    let rated = |window: &mut Window| {
        let names = ["p000", "p001"];
        let all = names.map(|name| window.rating(name));
        all.into_iter().flatten().count()
    };
    window.harness.set_size(vec2(900.0, 150.0));
    window.harness.run_steps(12);
    window.press(Key::Num3);
    assert_eq!(rated(&mut window), 0);
    window.harness.set_size(SMALL);
    window.harness.run_steps(12);
    window.press(Key::Num3);
    assert_eq!(rated(&mut window), 1);
}

/// `CULLER_FRAMES=<folder> cargo test -p culler-app --test ui_zoom -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_at_the_largest_zoom() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    fs::create_dir_all(&folder).unwrap();
    let fixture = photos();
    for (size, scale) in [(SMALL, 1.0), (SMALL, 2.0), (vec2(1440.0, 900.0), 1.0)] {
        for (view, is_tight) in [
            (View::Gallery, false),
            (View::Gallery, true),
            (View::Filmstrip, false),
            (View::Filmstrip, true),
        ] {
            let mut window = opened_at(&fixture, size, view, is_tight, scale);
            press(&mut window, size, Key::Plus, 45);
            let save = |window: &mut Window, what: &str| {
                std::thread::sleep(Duration::from_millis(350));
                fit(window, size);
                let shape = if is_tight { "tight" } else { "named" };
                let name = format!("zoom-{what}-{shape}-{}-{scale}x.png", size.x);
                let image = window.harness.render().unwrap();
                image.save(folder.join(name)).unwrap();
            };
            save(&mut window, &format!("{view:?}"));
            if view == View::Gallery && !is_tight {
                window.press(Key::Space);
                save(&mut window, "Loupe");
                window.press(Key::Space);
                window
                    .harness
                    .get_by_label("Keyboard shortcuts (?)")
                    .click();
                save(&mut window, "Shortcuts");
            }
        }
    }
}
