//! The focus point, the warnings and the histogram in the window.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use std::time::{Duration, Instant};

use culler_app::app::Mode;
use culler_app::library::{ImageState, Size};
use culler_app::zoom::DefaultZoom;
use culler_core::{Section, Value};
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::kittest::Queryable;
use image::{Rgb, RgbImage};
use support::*;
use window::{CMD, Window};

const EOS: &str = "Canon EOS R5";
const WIDE: (u32, u32) = (3000, 2000);
/// Right of the middle and above it: at 2250, 500.
const AREA: (i16, i16, i16, i16) = (200, 100, 750, 500);
const GRAY: [u8; 3] = [120; 3];

fn photo(camera: &str, orientation: u8, areas: &[(i16, i16, i16, i16)]) -> Vec<u8> {
    let image = RgbImage::from_pixel(WIDE.0, WIDE.1, Rgb(GRAY));
    jpeg(&image, Some(focus_exif(camera, orientation, WIDE, areas)))
}

/// White on the left quarter, black on the right quarter, gray between.
fn extremes(width: u32, height: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(width, height, |x, _| match x * 4 / width {
        0 => Rgb([255; 3]),
        3 => Rgb([0; 3]),
        _ => Rgb(GRAY),
    });
    jpeg(&image, None)
}

fn opened(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.loaded_window(count);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    settled(&mut window);
    window
}

fn settled(window: &mut Window) {
    window.until("the photo", |app| {
        let (id, look) = (app.selection.focused().unwrap(), app.look);
        let large = app.library.image(id, Size::Large, look);
        app.library.has_metadata_answer(id) && matches!(large, ImageState::Ready(_))
    });
    window.harness.run_steps(4);
}

fn says(window: &Window, text: &str) -> bool {
    window.harness.query_by_label_contains(text).is_some()
}

/// What is on screen at `at`.
fn color(window: &mut Window, at: Pos2) -> [u8; 3] {
    let image = window.harness.render().unwrap();
    let [r, g, b, _] = image.get_pixel(at.x as u32, at.y as u32).0;
    [r, g, b]
}

/// Whether the mark of the focus is near `at`.
fn is_marked(window: &mut Window, at: Pos2) -> bool {
    let image = window.harness.render().unwrap();
    let near = |v: f32, limit: u32| (v as u32).saturating_sub(40)..(v as u32 + 40).min(limit);
    near(at.x, image.width()).any(|x| {
        near(at.y, image.height()).any(|y| {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            g > 200 && r < 190 && b < 150
        })
    })
}

fn on_screen(window: &mut Window, x: f32, y: f32) -> Pos2 {
    window.app().loupe_view().unwrap().to_screen(pos2(x, y))
}

#[test]
fn a_marks_the_focus_and_leaves_the_zoom_alone() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    fixture.write("b.jpg", photo(EOS, 1, &[AREA]));
    let mut window = opened(&fixture, 2);
    let whole = *window.app().loupe_view().unwrap();
    // On the photo and in the preview.
    let places = |window: &mut Window| {
        let preview = window.harness.get_by_label("Preview").rect();
        let small = preview.lerp_inside(vec2(0.75, 0.25));
        [on_screen(window, 2250.0, 500.0), small]
    };
    for at in places(&mut window) {
        assert!(!is_marked(&mut window, at));
    }
    window.press(Key::A);
    window.harness.run_steps(8);
    assert_eq!(*window.app().loupe_view().unwrap(), whole);
    assert!(says(&window, "Photo a.jpg, focus point marked"));
    for at in places(&mut window) {
        assert!(is_marked(&mut window, at), "{at:?}");
    }
    // It stays on for the next photo, also zoomed in.
    window.press(Key::ArrowRight);
    settled(&mut window);
    assert!(says(&window, "Photo b.jpg, focus point marked"));
    window.press(Key::Z);
    let zoomed = *window.app().loupe_view().unwrap();
    window.press(Key::A);
    window.harness.run_steps(8);
    assert_eq!(*window.app().loupe_view().unwrap(), zoomed);
    assert!(!says(&window, "focus point marked"));
}

#[test]
fn shift_a_zooms_to_the_focus_and_back() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    fixture.write("b.jpg", photo(EOS, 1, &[]));
    let mut window = opened(&fixture, 2);
    let is_there = |window: &mut Window| {
        window.harness.run_steps(8);
        let view = *window.app().loupe_view().unwrap();
        let photo = window.harness.get_by_label("Photo a.jpg").rect();
        let at = on_screen(window, 2250.0, 500.0);
        view.factor() == 1.0 && (at - photo.center()).length() < 2.0
    };
    window.press_with(Modifiers::SHIFT, Key::A);
    assert!(is_there(&mut window));
    // The mark is another matter.
    let at = on_screen(&mut window, 2250.0, 550.0);
    assert!(!is_marked(&mut window, at));
    window.press_with(Modifiers::SHIFT, Key::A);
    window.harness.run_steps(8);
    assert!(window.app().loupe_view().unwrap().is_fit());
    // From elsewhere it goes there first.
    let elsewhere = on_screen(&mut window, 600.0, 1500.0);
    window.harness.hover_at(elsewhere);
    window.press(Key::Z);
    assert!(!is_there(&mut window));
    window.press_with(Modifiers::SHIFT, Key::A);
    assert!(is_there(&mut window));
    window.press_with(Modifiers::SHIFT, Key::A);
    window.harness.run_steps(8);
    assert!(window.app().loupe_view().unwrap().is_fit());
    // Without one it says so and stays.
    window.press(Key::ArrowRight);
    settled(&mut window);
    window.press_with(Modifiers::SHIFT, Key::A);
    window.harness.step();
    assert!(says(&window, "No focus point known for this photo"));
    assert!(window.app().loupe_view().unwrap().is_fit());
}

#[test]
fn shift_a_does_nothing_while_the_rectangle_is_held() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    let mut window = opened(&fixture, 1);
    window.press(Key::Z);
    window.harness.run_steps(8);
    let at = window.harness.get_by_label("Zoomed area").rect().center();
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.harness.hover_at(at);
    window.harness.event(button(true));
    window.harness.run_steps(2);
    let before = *window.app().loupe_view().unwrap();
    // Each frame, as it must not even jump there for one.
    let key = |pressed| Event::Key {
        key: Key::A,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::SHIFT,
    };
    window.harness.event(key(true));
    for _ in 0..4 {
        window.harness.step();
        assert_eq!(*window.app().loupe_view().unwrap(), before);
    }
    window.harness.event(key(false));
    window.harness.event(button(false));
    window.harness.run_steps(4);
    assert_eq!(*window.app().loupe_view().unwrap(), before);
    window.press_with(Modifiers::SHIFT, Key::A);
    window.harness.run_steps(4);
    assert_ne!(*window.app().loupe_view().unwrap(), before);
}

#[test]
fn shift_a_in_the_grid_leaves_nothing_for_the_next_photo() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    let mut window = fixture.loaded_window(1);
    window.press(Key::ArrowRight);
    window.press_with(Modifiers::SHIFT, Key::A);
    window.press(Key::Space);
    settled(&mut window);
    window.harness.run_steps(8);
    assert!(window.app().loupe_view().unwrap().is_fit());
}

/// Gray, with the focus at a quarter from the right and from the top.
fn in_burst(fixture: &Fixture, name: &str, millis: u32) {
    let image = RgbImage::from_pixel(1200, 800, Rgb(GRAY));
    let exif = support::exif::Exif::at(millis).focus((1200, 800), [80, 60, 300, 200]);
    fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif.bytes())));
}

#[test]
fn a_closed_stack_has_its_rectangle_and_mark_in_the_smallest_window() {
    let fixture = Fixture::new();
    in_burst(&fixture, "a", 0);
    in_burst(&fixture, "b", 200);
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("one stack", |app| app.library.progress() == (2, 2));
    window.until_text("Open the stack of 2");
    window.filter_by(&[(Section::Ratings, Value::Missing)]);
    window.press_with(CMD, Key::F);
    window.harness.event(Event::Text("a, b".into()));
    window.harness.run_ok();
    window.press(Key::Enter);
    window.press(Key::ArrowRight);
    window.app().settings.default_zoom = DefaultZoom::Quadruple;
    for key in [Key::A, Key::W, Key::Space] {
        window.press(key);
    }
    settled(&mut window);
    window.press_with(Modifiers::SHIFT, Key::A);
    window.harness.run_steps(8);
    assert_eq!(window.app().loupe_view().unwrap().factor(), 4.0);
    assert_eq!(window.shown(), ["a"], "the stack is still closed");
    let preview = window.harness.get_by_label("Preview").rect();
    let status = window.harness.get_by_label_contains("2 of 2 photos").rect();
    assert!(preview.bottom() < status.top(), "{preview:?} {status:?}");
    let mark = preview.lerp_inside(vec2(0.75, 0.25));
    let part = window.harness.get_by_label("Zoomed area").rect();
    assert!((part.center() - mark).length() < 1.0, "{part:?} {mark:?}");
    assert!(is_marked(&mut window, mark));
}

#[test]
fn n_from_a_zoomed_photo_ends_the_drag_of_the_rectangle() {
    for (keeps_zoom, is_held) in [(false, false), (true, false), (false, true), (true, true)] {
        let fixture = Fixture::new();
        for (name, millis) in [("a", 0), ("b", 5_000), ("c", 5_200)] {
            in_burst(&fixture, name, millis);
        }
        // N opens the stack of b and c, for c.
        for name in ["a", "b"] {
            fixture.write(&format!("{name}.xmp"), sidecar(r#"xmp:Rating="3""#));
        }
        let mut window = fixture.window();
        window.until_text("Open the stack of 2");
        window.press(Key::ArrowRight);
        window.press(Key::Space);
        settled(&mut window);
        window.app().settings.keeps_zoom = keeps_zoom;
        window.app().settings.default_zoom = DefaultZoom::Double;
        window.press(Key::Z);
        window.harness.run_steps(8);
        let at = window.harness.get_by_label("Zoomed area").rect().center();
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        if is_held {
            window.harness.hover_at(at);
            window.harness.event(button(true));
            window.harness.run_steps(2);
        }
        window.press(Key::N);
        settled(&mut window);
        assert_eq!(window.selected(), ["c"]);
        let before = *window.app().loupe_view().unwrap();
        assert_eq!(before.is_fit(), !keeps_zoom);
        let part = window.harness.query_by_label("Zoomed area");
        assert_eq!(part.is_some(), keeps_zoom);
        if is_held {
            window.harness.hover_at(at + vec2(20.0, 10.0));
            window.harness.run_steps(2);
            window.harness.event(button(false));
            window.harness.run_steps(2);
        }
        assert_eq!(*window.app().loupe_view().unwrap(), before);
        let ratings = ["a", "b", "c"].map(|name| window.rating(name));
        let three = Some(Rating::Stars(3));
        assert_eq!(ratings, [three, three, None]);
    }
}

#[test]
fn the_focus_is_marked_where_it_is_after_rotation_and_crop() {
    // Turned clockwise by a quarter: what was above is at the right.
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 6, &[AREA]));
    // The right half: 1500 to 3000.
    fixture.write("b.jpg", photo(EOS, 1, &[AREA]));
    let crop = r#"crs:HasCrop="True" crs:CropLeft="0.5" crs:CropRight="1" crs:CropTop="0"
        crs:CropBottom="1" crs:CropAngle="0""#;
    fixture.write("b.xmp", sidecar(crop));
    let mut window = opened(&fixture, 2);
    window.app().settings.default_zoom = DefaultZoom::Double;
    // Turned, the area is higher than wide.
    for (x, y, half) in [(1500.0, 2250.0, 100.0), (750.0, 500.0, 50.0)] {
        window.app().look = culler_app::library::Look::Edited;
        window.press(Key::A);
        window.press_with(Modifiers::SHIFT, Key::A);
        window.harness.run_steps(8);
        let view = *window.app().loupe_view().unwrap();
        assert_eq!(view.factor(), 2.0);
        let edge = on_screen(&mut window, x, y - half);
        let area = window.harness.get_by_label_contains("focus point marked");
        let edge = pos2(edge.x, edge.y.max(area.rect().top()));
        assert!(is_marked(&mut window, edge), "{x} {y}");
        let middle = on_screen(&mut window, x, y);
        assert!(!is_marked(&mut window, middle), "{x} {y}");
        // In the preview, the rectangle is around it.
        let preview = window.harness.get_by_label("Preview").rect();
        let small = preview.lerp_inside(vec2(x, y) / view.size());
        assert!(is_marked(&mut window, small), "{x} {y}");
        let part = window.harness.get_by_label("Zoomed area").rect();
        assert!((part.center() - small).length() < 1.0, "{part:?} {small:?}");
        window.press(Key::A);
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
}

#[test]
fn several_areas_are_all_marked() {
    let fixture = Fixture::new();
    let areas = [AREA, (200, 100, -750, -500)];
    fixture.write("a.jpg", photo(EOS, 1, &areas));
    let mut window = opened(&fixture, 1);
    window.press(Key::A);
    window.harness.run_steps(8);
    for (x, y) in [(2250.0, 500.0), (750.0, 1500.0)] {
        let at = on_screen(&mut window, x, y);
        assert!(is_marked(&mut window, at), "{x} {y}");
    }
    let at = on_screen(&mut window, 1500.0, 1000.0);
    assert!(!is_marked(&mut window, at));
    // It zooms to one of them.
    window.press_with(Modifiers::SHIFT, Key::A);
    window.harness.run_steps(8);
    let photo = window.harness.get_by_label_contains("Photo a.jpg").rect();
    let near = |window: &mut Window, x, y| {
        let at = on_screen(window, x, y);
        (at - photo.center()).length() < 2.0
    };
    assert!(near(&mut window, 2250.0, 500.0) || near(&mut window, 750.0, 1500.0));
}

#[test]
fn a_photo_without_a_focus_point_says_why() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    let crop = r#"crs:HasCrop="True" crs:CropLeft="0" crs:CropRight="0.5" crs:CropTop="0"
        crs:CropBottom="1" crs:CropAngle="0""#;
    fixture.write("a.xmp", sidecar(crop));
    fixture.write("b.jpg", photo(EOS, 1, &[]));
    fixture.write("c.jpg", photo("NIKON Z 9", 1, &[AREA]));
    fixture.write("d.jpg", photo(EOS, 1, &[AREA]));
    let mut window = opened(&fixture, 4);
    window.press(Key::A);
    window.harness.run_steps(4);
    let reasons = [
        "The focus point was cropped away",
        "No focus point known for this photo",
        "No focus point known for this photo. It can be read for Canon EOS and Fujifilm cameras only.",
    ];
    for reason in reasons {
        assert!(window.harness.query_by_label(reason).is_some(), "{reason}");
        assert!(window.app().loupe_view().unwrap().is_fit());
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
    // The marks stay on for the next photo.
    assert!(!says(&window, "No focus point"));
    assert!(says(&window, "Photo d.jpg, focus point marked"));
    // Also in the grid, for the photo with the focus.
    window.press(Key::Space);
    window.press(Key::A);
    window.press(Key::ArrowLeft);
    window.press(Key::A);
    window.until_text("this photo. It can be read");
}

#[test]
fn w_marks_pure_white_and_pure_black_and_nothing_else() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", extremes(1200, 800));
    let mut window = opened(&fixture, 1);
    let places = [100.0, 1100.0, 600.0].map(|x| on_screen(&mut window, x, 400.0));
    let before = places.map(|at| color(&mut window, at));
    assert!(before[0][0] > 250 && before[1][0] < 5, "{before:?}");
    window.press(Key::W);
    window.until_text("Pure white");
    assert!(says(&window, "Pure black"));
    window.harness.run_steps(20);
    std::thread::sleep(std::time::Duration::from_millis(300));
    window.harness.run_steps(4);
    let [white, black, gray] = places.map(|at| color(&mut window, at));
    assert!(white[0] > 200 && white[2] < 120, "red: {white:?}");
    assert!(black[2] > 200 && black[0] < 120, "blue: {black:?}");
    assert_eq!(gray, before[2]);
    // Not a RAW file, so there is nothing to warn about.
    assert!(!says(&window, "RAW"));
    window.press(Key::W);
    assert_eq!(places.map(|at| color(&mut window, at)), before);
    assert!(!says(&window, "Pure white"));
}

#[test]
fn a_raw_photo_says_that_the_cameras_jpeg_is_judged() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", extremes(300, 200));
    let (size, preview) = ((3000, 2000), extremes(2700, 1800));
    let raw = raw::dng(size, |_, _| 9000, &preview, (2700, 1800));
    fixture.write("b.dng", raw);
    let mut window = opened(&fixture, 2);
    window.press(Key::W);
    window.harness.run_steps(4);
    let text = "Pure white and black in the camera\u{2019}s JPEG, before edits. \
        The RAW data may still have detail there.";
    assert!(!says(&window, text));
    assert!(says(&window, "The photo as it is"));
    window.press(Key::ArrowRight);
    settled(&mut window);
    assert!(says(&window, text));
    assert!(
        window
            .harness
            .query_by_label("Camera\u{2019}s JPEG")
            .is_some()
    );
    // With all pixels, that is made from the RAW data. The marks stay the same.
    window.press(Key::Z);
    window.until_text("From the RAW data");
    window.until_text("25% pure black in the camera\u{2019}s JPEG");
    assert!(says(&window, text));
    window.press(Key::Z);
    window.harness.run_steps(4);
    assert!(says(&window, text));
    // Both have been compressed since, but this stays known.
    window.press(Key::Space);
    window.press(Key::ArrowRight);
    let start = Instant::now();
    while window
        .harness
        .query_by_label("Camera\u{2019}s JPEG")
        .is_none()
    {
        assert!(start.elapsed() < LIMIT, "no word of the camera's JPEG");
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        says(&window, "usually the camera\u{2019}s JPEG"),
        "in the grid"
    );
}

const RED: fn([u8; 3]) -> bool = |[r, _, b]| r > 200 && b < 120;
const BLUE: fn([u8; 3]) -> bool = |[r, _, b]| b > 200 && r < 120;

/// Whether the marks are over what is white and black in the picture on screen,
/// and over nothing else. The warnings have to be off.
fn check_marks(window: &mut Window) {
    window.harness.run_steps(4);
    let area = window.app().loupe_view().unwrap().rect().shrink(3.0);
    // The legend covers the corner.
    let legend = area.min + vec2(330.0, 80.0);
    let picture = window.harness.render().unwrap();
    window.press(Key::W);
    window.harness.run_steps(4);
    let marked = window.harness.render().unwrap();
    window.press(Key::W);
    let mut counts = [0; 3];
    for y in area.top() as u32..area.bottom() as u32 {
        for x in area.left() as u32..area.right() as u32 {
            if (x as f32) < legend.x && (y as f32) < legend.y {
                continue;
            }
            let near = (0..25).map(|n| picture.get_pixel(x + n % 5 - 2, y + n / 5 - 2).0);
            let [r, g, b, _] = marked.get_pixel(x, y).0;
            let at = format!("at {x}, {y}: {:?} {r} {g} {b}", picture.get_pixel(x, y));
            let is_all = |level: fn(u8) -> bool| {
                near.clone()
                    .all(|[r, g, b, _]| [r, g, b].into_iter().all(level))
            };
            if is_all(|v| v >= 254) {
                counts[0] += 1;
                assert!(RED([r, g, b]), "white {at}");
            } else if is_all(|v| v == 0) {
                counts[1] += 1;
                assert!(BLUE([r, g, b]), "black {at}");
            } else if is_all(|v| (10..245).contains(&v)) {
                counts[2] += 1;
                assert!(!RED([r, g, b]) && !BLUE([r, g, b]), "neither {at}");
            }
        }
    }
    assert!(counts.iter().all(|&count| count > 500), "{counts:?}");
}

/// Gray with a white and a black area, neither in the middle nor alike.
fn patches(orientation: u8) -> Vec<u8> {
    let image = RgbImage::from_fn(1800, 1200, |x, y| match (x, y) {
        (900..1300, 300..500) => Rgb([255; 3]),
        (600..800, 500..900) => Rgb([0; 3]),
        _ => Rgb(GRAY),
    });
    jpeg(
        &image,
        Some(focus_exif(EOS, orientation, (1800, 1200), &[])),
    )
}

const TURNED: &str = r#"crs:HasCrop="True" crs:CropLeft="0.25" crs:CropRight="0.85"
    crs:CropTop="0.1" crs:CropBottom="0.9" crs:CropAngle="7""#;

#[test]
fn the_marks_are_where_the_picture_is_cropped_and_turned() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", patches(1));
    fixture.write("b.jpg", patches(6));
    fixture.write("c.jpg", patches(1));
    fixture.write("c.xmp", sidecar(TURNED));
    fixture.write("d.jpg", patches(8));
    fixture.write("d.xmp", sidecar(TURNED));
    let mut window = opened(&fixture, 4);
    for _ in 0..4 {
        check_marks(&mut window);
        // The camera's picture is cropped and turned as well.
        window.press(Key::O);
        settled(&mut window);
        check_marks(&mut window);
        window.press(Key::O);
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
}

#[test]
fn the_marks_follow_a_new_crop() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", patches(1));
    let mut window = opened(&fixture, 1);
    check_marks(&mut window);
    let id = window.app().selection.focused().unwrap();
    fixture.write("a.xmp", sidecar(TURNED));
    window.until("the new crop", |app| {
        app.library.framing(id).unwrap().crop.is_some()
    });
    settled(&mut window);
    window.until("the new image", |app| {
        let look = app.look;
        app.library.current_image(id, Size::Large, look).is_some()
    });
    check_marks(&mut window);
}

#[test]
fn the_marks_are_for_the_picture_before_edits() {
    let settings = |edit: &str| {
        let edit = format!(r#"crs:HasSettings="True" crs:ProcessVersion="15.4" {edit}"#);
        sidecar(&edit)
    };
    let fixture = Fixture::new();
    for (name, edit) in [
        ("a", r#"crs:Exposure2012="-1.00""#),
        ("b", r#"crs:Exposure2012="-0.30""#),
    ] {
        fixture.write(&format!("{name}.jpg"), extremes(1200, 800));
        fixture.write(&format!("{name}.xmp"), settings(edit));
    }
    // As white as paper, and brighter than white with the edit.
    let paper = RgbImage::from_pixel(1200, 800, Rgb([240; 3]));
    fixture.write("c.jpg", jpeg(&paper, None));
    fixture.write("c.xmp", settings(r#"crs:Exposure2012="+2.80""#));
    let mut window = opened(&fixture, 3);
    for _ in 0..2 {
        let places = [100.0, 1100.0, 600.0].map(|x| on_screen(&mut window, x, 400.0));
        let before = places.map(|at| color(&mut window, at));
        assert!(before[0].iter().all(|&v| v < 253), "{before:?}");
        window.press(Key::W);
        window.harness.run_steps(4);
        let [white, black, gray] = places.map(|at| color(&mut window, at));
        assert!(RED(white) && BLUE(black), "{white:?} {black:?}");
        assert_eq!(gray, before[2]);
        assert!(says(&window, ", before edits"));
        assert!(says(&window, "ith edits"));
        window.until_text("Histogram: 25% pure white, 25% pure black before edits");
        window.press(Key::W);
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
    let at = on_screen(&mut window, 600.0, 400.0);
    let before = color(&mut window, at);
    assert!(before[0] > 245, "{before:?}");
    window.press(Key::W);
    window.harness.run_steps(4);
    assert_eq!(color(&mut window, at), before);
}

#[test]
fn the_histogram_counts_what_is_shown_and_moves_nothing() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", extremes(1200, 800));
    fixture.write("b.jpg", photo_of_gray());
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.press(Key::ArrowRight);
    let folder = |window: &Window| window.harness.get_by_label("Folder").rect();
    let empty = folder(&window);
    window.harness.get_by_label("Histogram of no photo yet");
    gate.open();
    window.until_text("Histogram: 25% pure white, 25% pure black");
    assert_eq!(folder(&window), empty);
    window.press(Key::ArrowRight);
    window.until_text("Histogram: 0% pure white, 0% pure black");
    assert_eq!(folder(&window), empty);
    // The loupe shows another image of the same photo.
    window.press(Key::ArrowLeft);
    window.press(Key::Space);
    settled(&mut window);
    window.until_text("Histogram: 25% pure white, 25% pure black");
    window.press_with(Modifiers::NONE, Key::Space);
}

fn photo_of_gray() -> Vec<u8> {
    jpeg(&RgbImage::from_pixel(300, 200, Rgb(GRAY)), None)
}

fn folder_from(variable: &str) -> std::path::PathBuf {
    let folder = std::env::var_os(variable);
    folder
        .unwrap_or_else(|| panic!("{variable} is not set"))
        .into()
}

/// The photos in CULLER_SAMPLES with their sidecars, as copies.
fn samples() -> (Fixture, usize) {
    let folder = folder_from("CULLER_SAMPLES");
    let fixture = Fixture::new();
    let mut count = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
        count += usize::from(extension == "cr3" || extension == "raf");
        let copy = fixture.folder.path().join(path.file_name().unwrap());
        std::fs::copy(&path, copy).unwrap();
    }
    assert!(count > 0);
    (fixture, count)
}

fn window_of_samples(fixture: &Fixture, count: usize, scale: f32) -> Window {
    let mut config = fixture.window_config();
    config.library.workers = 6;
    let mut window = Window::new(config, vec2(1440.0, 900.0), scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    window
}

fn save(window: &mut Window, name: &str) {
    window.harness.step();
    let folder = folder_from("CULLER_FRAMES");
    std::fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

#[test]
#[ignore = "writes images of a drawing to CULLER_FRAMES"]
fn frames_of_marks_on_a_drawing() {
    // A sky that gets pure white around the sun, and hills that get pure black.
    let drawing = RgbImage::from_fn(WIDE.0, WIDE.1, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let sun = 1.0 - ((x - 2250.0).hypot(y - 500.0) / 1300.0).min(1.0);
        let hill = 1350.0 + 170.0 * (x / 330.0).sin();
        let depth = (y - hill) / 400.0;
        let colors = match depth > 0.0 {
            true => [70.0, 95.0, 50.0].map(|color: f32| color * (1.0 - depth * 1.3)),
            false => [90.0, 130.0, 185.0].map(|color: f32| color + 260.0 * sun),
        };
        Rgb(colors.map(|color| color as u8))
    });
    let fixture = Fixture::new();
    let exif = focus_exif(EOS, 1, WIDE, &[AREA]);
    std::fs::write(fixture.path("drawing.jpg"), jpeg(&drawing, Some(exif))).unwrap();
    for width in [200.0, 260.0] {
        let mut config = fixture.window_config();
        config.settings.details_width = width;
        let mut window = Window::new(config, vec2(1280.0, 800.0), 2.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photo", |app| app.library.progress() == (1, 1));
        window.press(Key::ArrowRight);
        window.press(Key::A);
        window.press(Key::W);
        window.press(Key::Space);
        settled(&mut window);
        window.until_text("Histogram: ");
        window.harness.run_steps(8);
        std::thread::sleep(std::time::Duration::from_secs(2));
        save(&mut window, &format!("drawing-{width}"));
        for (name, zoom) in [
            ("400", DefaultZoom::Quadruple),
            ("100", DefaultZoom::Actual),
        ] {
            window.app().settings.default_zoom = zoom;
            window.press_with(Modifiers::SHIFT, Key::A);
            window.harness.run_steps(20);
            save(&mut window, &format!("drawing-{width}-at-{name}"));
        }
    }
    let config = fixture.window_config();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photo", |app| app.library.progress() == (1, 1));
    window.press(Key::ArrowRight);
    window.press(Key::A);
    window.press(Key::Space);
    settled(&mut window);
    window.press(Key::Z);
    window.harness.run_steps(20);
    save(&mut window, "drawing-small-window");
    // Darker, so that the sun is gray, and the marks still where it is white.
    let edit = r#"crs:HasSettings="True" crs:ProcessVersion="15.4" crs:Exposure2012="-1.00""#;
    fixture.write("drawing.xmp", sidecar(edit));
    let mut window = opened(&fixture, 1);
    save(&mut window, "drawing-darker");
    window.press(Key::W);
    window.until_text("in the photo, before edits");
    window.harness.run_steps(8);
    save(&mut window, "drawing-darker-warnings");
    window.press(Key::A);
    window.press_with(Modifiers::SHIFT, Key::A);
    window.press(Key::F);
    window.until("all pixels", |app| {
        let (id, look) = (app.selection.focused().unwrap(), app.look);
        app.library.current_image(id, Size::Full, look).is_some()
    });
    window.harness.run_steps(20);
    std::thread::sleep(std::time::Duration::from_secs(3));
    save(&mut window, "drawing-full-screen");
}

#[test]
#[ignore = "writes images of the photos in CULLER_SAMPLES to CULLER_FRAMES"]
fn frames_of_marks_on_real_photos() {
    let (fixture, count) = samples();
    let mut window = window_of_samples(&fixture, count, 1.0);
    window.press(Key::A);
    window.press(Key::W);
    window.until_text("Pure white");
    window.harness.run_steps(8);
    std::thread::sleep(std::time::Duration::from_millis(500));
    save(&mut window, "grid");
    window.press(Key::W);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    // None of them may have pure white, so one is made much brighter.
    let id = window.app().selection.focused().unwrap();
    let path = window
        .app()
        .photo(id)
        .unwrap()
        .primary
        .with_extension("xmp");
    let bright = r#"crs:HasSettings="True" crs:ProcessVersion="15.4" crs:Exposure2012="+2.80""#;
    std::fs::write(path, sidecar(bright)).unwrap();
    window.until_text("+2.80");
    settled(&mut window);
    window.harness.run_steps(20);
    save(&mut window, "bright");
    window.press(Key::W);
    window.harness.run_steps(20);
    std::thread::sleep(std::time::Duration::from_secs(1));
    save(&mut window, "bright-warnings");
    window.press(Key::W);
    for photo in 0..count {
        settled(&mut window);
        save(&mut window, &format!("{photo:02}-focus"));
        window.press_with(Modifiers::SHIFT, Key::A);
        window.until("all pixels", |app| {
            let (id, look) = (app.selection.focused().unwrap(), app.look);
            app.library.current_image(id, Size::Full, look).is_some()
        });
        window.harness.run_steps(30);
        save(&mut window, &format!("{photo:02}-focus-100"));
        window.press(Key::Z);
        window.press(Key::W);
        window.harness.run_steps(4);
        std::thread::sleep(std::time::Duration::from_millis(500));
        save(&mut window, &format!("{photo:02}-warnings"));
        window.press(Key::W);
        window.press(Key::ArrowRight);
    }
}

/// `CULLER_SAMPLES=<folder> cargo test --release -p culler-app --test inspect
/// how_fast -- --ignored --nocapture`
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES"]
fn how_fast_stepping_is_with_and_without_marks() {
    let (fixture, count) = samples();
    let mut results = [false, true].map(|is_on| (is_on, Vec::new(), Vec::new()));
    // Every other round the other way around, as other work on the computer changes.
    for _ in 0..16 {
        results.reverse();
        for (is_on, waits, frames) in &mut results {
            let is_on = *is_on;
            let mut window = window_of_samples(&fixture, count, 2.0);
            window.app().settings.shows_details = is_on;
            window.press(Key::ArrowRight);
            if is_on {
                window.press(Key::A);
                window.press(Key::W);
            }
            window.press(Key::Space);
            settled(&mut window);
            // There and back: first from the files, then from memory.
            for step in 0..2 * (count - 1) {
                let key = if step < count - 1 {
                    Key::ArrowRight
                } else {
                    Key::ArrowLeft
                };
                let start = std::time::Instant::now();
                window.harness.key_press(key);
                loop {
                    let frame = std::time::Instant::now();
                    window.harness.step();
                    frames.push(frame.elapsed().as_secs_f64() * 1000.0);
                    let app = window.app();
                    let (id, look) = (app.selection.focused().unwrap(), app.look);
                    if app.library.current_image(id, Size::Large, look).is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                waits.push(start.elapsed().as_secs_f64() * 1000.0);
                // The user looks for a moment.
                let look = std::time::Instant::now();
                while look.elapsed().as_millis() < 250 {
                    let frame = std::time::Instant::now();
                    window.harness.step();
                    frames.push(frame.elapsed().as_secs_f64() * 1000.0);
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
            }
        }
    }
    for (is_on, mut waits, mut frames) in results {
        for (what, values) in [("image after", &mut waits), ("frame", &mut frames)] {
            values.sort_by(f64::total_cmp);
            let of = |part: f64| values[((values.len() - 1) as f64 * part) as usize];
            println!(
                "marks and details {is_on}, {what}: {:.1} ms (half), {:.1} ms (75%), {:.1} ms \
                 (90%), {:.1} ms (99%), {:.1} ms (longest), {:.1} ms (mean of {})",
                of(0.5),
                of(0.75),
                of(0.9),
                of(0.99),
                of(1.0),
                values.iter().sum::<f64>() / values.len() as f64,
                values.len(),
            );
        }
    }
}
