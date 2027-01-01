//! The details of a photo, and one large photo: zoom, full screen, look.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::OnceLock;

use culler_app::app::Mode;
use culler_app::library::Look;
use culler_app::quit::Quit;
use culler_app::zoom::{DefaultZoom, View};
use culler_core::{Section, Value};
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, OutputCommand, PointerButton, Popup,
    Pos2, Rect, Role, TouchPhase, Vec2, ViewportCommand, pos2, vec2,
};
use egui_kittest::kittest::Queryable;
use support::*;
use window::{CMD, Window};

/// Little more than the large image has, as decoding is slow in tests.
const WIDE: u32 = 2600;
const LOW: u32 = 1000;

const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));

fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

fn landscape() -> Vec2 {
    vec2(WIDE as f32, LOW as f32)
}

fn photo_of(width: u32, height: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x / 16) as u8, (y / 16) as u8, 90])
    });
    jpeg(&image, None)
}

/// Photos with more pixels than the large image has: `a` and `c` are landscape,
/// `b` is portrait.
fn large() -> Fixture {
    static PHOTOS: OnceLock<[Vec<u8>; 2]> = OnceLock::new();
    let photos = PHOTOS.get_or_init(|| [photo_of(WIDE, LOW), photo_of(LOW, WIDE)]);
    let fixture = Fixture::new();
    fixture.write("a.jpg", &photos[0]);
    fixture.write("b.jpg", &photos[1]);
    fixture.write("c.jpg", &photos[0]);
    fixture
}

/// The window with the first photo in the loupe.
fn opened(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.loaded_window(count);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    settled(&mut window);
    window
}

/// Until the photo is there and its size is known.
fn settled(window: &mut Window) {
    window.until("the photo in the loupe", |app| {
        let id = app.selection.focused().unwrap();
        let look = app.look;
        app.library.has_metadata_answer(id)
            && matches!(
                app.library.image(id, Size::Large, look),
                ImageState::Ready(_)
            )
    });
    window.harness.run_steps(4);
}

fn view(window: &mut Window) -> View {
    *window.app().loupe_view().expect("no photo is shown")
}

fn pointer(window: &Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
}

/// Clicks long after the click before.
fn click_at(window: &mut Window, pos: Pos2) {
    window.harness.run_steps(8);
    window.harness.hover_at(pos);
    pointer(window, pos, true);
    pointer(window, pos, false);
    window.harness.run_steps(3);
}

fn wheel(unit: MouseWheelUnit, amount: f32, phase: TouchPhase, from: MouseWheelSource) -> Event {
    Event::MouseWheel {
        unit,
        delta: vec2(0.0, amount),
        phase,
        source: from,
        modifiers: Modifiers::NONE,
    }
}

/// Turns the wheel of a mouse by one notch, up or down.
fn notch(window: &mut Window, lines: f32) {
    let from = MouseWheelSource::Wheel;
    let event = wheel(MouseWheelUnit::Line, lines, TouchPhase::Move, from);
    window.harness.event(event);
    window.harness.run_steps(2);
}

/// What the window was told about full screen in the frames of `act`.
fn told(window: &mut Window, act: impl FnOnce(&mut Window)) -> Vec<bool> {
    // `press` draws several frames, and each has its own output.
    act(window);
    let mut told = Vec::new();
    for _ in 0..3 {
        let output = window.harness.output();
        let commands = output.viewport_output.values().flat_map(|v| &v.commands);
        told.extend(commands.filter_map(|command| match command {
            ViewportCommand::Fullscreen(is_on) => Some(*is_on),
            _ => None,
        }));
        window.harness.step();
    }
    told
}

/// Presses a key and draws only the frame with it.
fn tap(window: &mut Window, key: Key) {
    let event = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let events = &mut window.harness.input_mut().events;
    events.extend([event(true), event(false)]);
    window.harness.step();
}

#[track_caller]
fn assert_near(a: Pos2, b: Pos2) {
    assert!((a - b).length() < 1.0, "{a:?} {b:?}");
}

// Details

#[test]
fn a_photo_without_exif_has_facts_about_its_file_and_no_empty_rows() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    // Its groups have the same names.
    window.app().settings.folds_more_filters = true;
    window.press(Key::ArrowRight);
    let folder = fixture.folder.path().display().to_string();
    for text in [
        "Size",
        "Dimensions",
        "60 × 40",
        "Modified",
        "Folder",
        &folder,
    ] {
        assert!(
            window.harness.query_all_by_label(text).next().is_some(),
            "{text}"
        );
    }
    for text in [
        "Camera", "Lens", "ISO", "Aperture", "Shutter", "GPS", "Edits",
    ] {
        assert!(window.harness.query_by_label(text).is_none(), "{text}");
    }
    assert!(
        window
            .harness
            .query_by_label_contains("EXIF tags")
            .is_none()
    );
}

/// A photo from a camera with a very long lens name.
fn with_camera(iso: u32) -> Vec<u8> {
    let lens = "Lens AF 70-200mm F2.8 with a name that is longer than any panel is wide, II USM";
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    jpeg(&image, Some(camera_exif("Camera 7", lens, iso)))
}

#[test]
fn the_camera_display_is_there_while_the_photo_is_read_and_after() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", with_camera(200));
    fixture.photo("b.jpg", RED);
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    // Its groups have the same names.
    config.settings.folds_more_filters = true;
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.press(Key::ArrowRight);
    let display = |window: &Window, text: &str| {
        let text = format!("Camera display: {text}");
        window.harness.get_by_label_contains(&text).rect()
    };
    let empty = display(&window, "the photo is being read");
    gate.open();
    window.until("the photos", |app| app.library.progress() == (2, 2));
    window.harness.run_steps(4);
    let read = display(&window, "Camera 7, Lens AF 70-200mm");
    assert_eq!(read, empty, "nothing below it moves");
    window
        .harness
        .get_by_label_contains("ISO 200, focal length unknown");
    // Not said again below.
    for text in ["Camera", "Lens", "ISO", "200", "Camera 7"] {
        assert!(window.harness.query_by_label(text).is_none(), "{text}");
    }
    window.press(Key::ArrowRight);
    let unknown = display(
        &window,
        "camera unknown, lens unknown, shutter speed unknown",
    );
    assert_eq!(unknown, read);
}

#[test]
fn the_camera_display_shows_the_focused_one_of_several_photos() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", with_camera(200));
    fixture.write("b.jpg", with_camera(6400));
    let mut window = fixture.loaded_window(2);
    window.press(Key::ArrowRight);
    let label = "Camera display of the focused photo: Camera 7";
    assert!(window.harness.query_by_label_contains(label).is_none());
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.harness.get_by_label_contains(label);
    window.harness.get_by_label_contains("ISO 6400");
}

#[test]
fn the_camera_display_fits_any_panel_and_its_tooltip_has_the_whole_names() {
    for width in [200.0, 260.0, 520.0] {
        let fixture = Fixture::new();
        fixture.write("a.jpg", with_camera(200));
        let mut config = fixture.window_config();
        // Its lenses have the same name.
        config.settings.folds_more_filters = true;
        config.settings.details_width = width;
        let mut window = fixture.window_with(config);
        window.until("the photo", |app| app.selection.visible().len() == 1);
        window.until("its facts", |app| app.library.progress() == (1, 1));
        window.press(Key::ArrowRight);
        window.harness.run_steps(4);
        let display = window
            .harness
            .get_by_label_contains("Camera display: ")
            .rect();
        assert!(display.width() <= width, "{display:?}");
        assert!(display.width() > (width - 60.0).min(270.0), "{display:?}");
        window.harness.hover_at(display.center());
        window.harness.run_steps(8);
        let name = "than any panel is wide, II USM";
        let all = window.harness.query_all_by_label_contains(name);
        assert_eq!(all.count(), 2, "the display and its tooltip");
    }
}

#[test]
fn the_camera_display_keeps_its_size_when_a_scroll_bar_appears() {
    for height in (400..=900).step_by(50) {
        let fixture = Fixture::new();
        fixture.write("a.jpg", with_camera(200));
        let gate = Gate::new();
        let mut config = fixture.window_config();
        config.library.decoder = gate.decoder();
        config.settings.details_width = 200.0;
        let mut window = Window::new(config, vec2(1000.0, height as f32), 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the list", |app| app.selection.visible().len() == 1);
        window.press(Key::ArrowRight);
        window.harness.run_steps(4);
        let display = |window: &Window| {
            let node = window.harness.get_by_label_contains("Camera display: ");
            node.rect()
        };
        let empty = display(&window);
        gate.open();
        window.until("the photo", |app| app.library.progress() == (1, 1));
        window.harness.run_steps(8);
        assert_eq!(display(&window), empty, "{height}");
    }
}

#[test]
fn a_right_click_on_the_camera_display_copies_its_text() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", with_camera(200));
    fixture.photo("b.jpg", RED);
    let mut window = fixture.loaded_window(2);
    window.press(Key::ArrowRight);
    let right_click = |window: &mut Window| {
        let display = window.harness.get_by_label_contains("Camera display: ");
        display.click_secondary();
        window.harness.run_steps(4);
    };
    right_click(&mut window);
    window.harness.get_by_label("Copy").click();
    window.harness.step();
    let copied = window
        .harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        });
    let expected = "Camera 7, Lens AF 70-200mm F2.8 with a name that is longer than any panel \
                    is wide, II USM, ISO 200";
    assert_eq!(copied.as_deref(), Some(expected));
    assert_eq!(window.selected(), ["a"]);
    window.harness.run_steps(4);
    // Nothing is known of this one.
    window.press(Key::ArrowRight);
    right_click(&mut window);
    assert!(window.harness.query_by_label("Copy").is_none());
}

#[test]
fn an_iso_value_above_16_bits_is_right_in_the_display_and_the_filter() {
    let fixture = Fixture::new();
    fixture.write("high.jpg", with_camera(102_400));
    fixture.write("low.jpg", with_camera(200));
    let mut window = fixture.loaded_window(2);
    window.press(Key::ArrowRight);
    window.harness.get_by_label_contains("ISO 102400,");
    window.filter_by(&[(Section::Iso, Value::Iso(102_400))]);
    assert_eq!(window.shown(), ["high"]);
}

#[test]
fn the_labels_stand_in_one_row_at_any_width_of_the_panel() {
    for width in [200.0, 230.0, 260.0, 400.0] {
        let fixture = Fixture::with(&["a.jpg"]);
        let mut config = fixture.window_config();
        config.settings.details_width = width;
        let mut window = fixture.window_with(config);
        window.until("the photo", |app| app.library.progress() == (1, 1));
        window.press(Key::ArrowRight);
        window.harness.run_steps(4);
        let place = |text: &str| {
            let text = format!("{text} in the details");
            window.harness.get_by_label(&text).rect()
        };
        let labels = [("Red", 6), ("Yellow", 7), ("Green", 8), ("Blue", 9)]
            .map(|(name, key)| place(&format!("{name} label ({key})")));
        for label in labels {
            assert_eq!(label.top(), labels[0].top(), "{width}");
            assert!(label.width() >= 20.0 && label.height() >= 22.0, "{width}");
        }
        let star = window.harness.get_all_by_label_contains("in the details");
        let first = star.map(|node| node.rect()).next().unwrap();
        let rows = (labels[0].bottom() - first.top()) / first.height();
        assert!(rows < 2.5, "{width}: {rows}");
    }
}

#[test]
fn several_photos_have_their_number_and_total_size() {
    let fixture = Fixture::new();
    for (name, bytes) in [("a.jpg", 1_500_000), ("b.jpg", 2_000_000)] {
        fixture.write(name, vec![0; bytes]);
    }
    let mut window = fixture.loaded_window(2);
    window.press(Key::ArrowRight);
    assert!(window.harness.query_by_label("Total size").is_none());
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.harness.get_by_label("2 photos selected");
    window.harness.get_by_label("3.5 MB");
}

#[test]
fn stars_and_labels_in_the_details_count_for_what_is_selected() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.click("4 stars (4) in the details");
    assert_eq!(window.rating("a"), STARS(4));
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.click("2 stars for 2 photos (2) in the details");
    window.click("Red label for 2 photos (6) in the details");
    for name in ["a", "b"] {
        assert_eq!(window.rating(name), STARS(2));
        let id = window.id(name);
        let label = window.app().photo(id).unwrap().xmp.label.clone();
        assert_eq!(label, Some(Label::Red));
    }
    assert_eq!(window.rating("c"), None);

    // In the loupe, only for the photo that is shown.
    window.press(Key::Space);
    window.click("5 stars (5) in the details");
    assert_eq!(window.rating("a"), STARS(2));
    assert_eq!(window.rating("b"), STARS(5));
}

#[test]
fn the_click_that_closes_a_menu_rates_and_zooms_nothing() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    let id = window.id("a");
    let marks = [
        "4 stars (4) in the details",
        "Reject (X) in the details",
        "Red label (6) in the details",
    ];
    let click_beside = |window: &mut Window, menu: &str, at: &str| {
        let before = window.app().photo(id).unwrap().xmp.clone();
        window.harness.run_steps(40);
        let is_open = |window: &Window| Popup::is_any_open(&window.harness.ctx);
        let at = window.harness.get_by_label(at).rect().center();
        window.harness.get_by_role(Role::ComboBox).click();
        window.harness.run();
        assert!(is_open(window), "{menu}, {at:?}");
        click_at(window, at);
        window.harness.run();
        assert!(!is_open(window), "{menu}, {at:?}");
        let after = window.app().photo(id).unwrap().xmp.clone();
        assert_eq!(after, before, "{menu}, {at:?}");
    };
    for mark in marks {
        click_beside(&mut window, "sort", mark);
    }
    window.click(marks[0]);
    assert_eq!(window.rating("a"), STARS(4), "the next click counts");
    window.press(Key::Num0);
    // It changes what is known of the photo's file.
    window.until("the save", |app| app.library.pending_saves() == 0);

    // The same in the bar of full screen.
    window.press(Key::F);
    window.harness.hover_at(pos2(600.0, 2.0));
    window.harness.run_steps(3);
    for mark in marks {
        click_beside(&mut window, "default zoom", mark);
    }

    // Nor does it zoom.
    window.app().settings.default_zoom = DefaultZoom::Quadruple;
    window.harness.get_by_role(Role::ComboBox).click();
    window.harness.run();
    let at = view(&mut window).rect().center();
    click_at(&mut window, at);
    window.harness.run();
    assert!(view(&mut window).is_fit());
    window.harness.run_steps(40);
    click_at(&mut window, at);
    window.harness.run();
    assert!(!view(&mut window).is_fit());
}

#[test]
fn a_double_click_on_a_star_in_the_details_rates_one_photo_once() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().settings.auto_advance = true;
    window.press(Key::ArrowRight);
    window.harness.run_steps(8);
    let pos = window
        .harness
        .get_by_label("4 stars (4) in the details")
        .rect()
        .center();
    for _ in 0..2 {
        pointer(&window, pos, true);
        pointer(&window, pos, false);
    }
    // Time stands still, so this is a double click.
    let now = window.harness.ctx.input(|input| input.time);
    window.harness.input_mut().time = Some(now);
    window.harness.step();
    window.harness.input_mut().time = None;
    window.harness.run();
    assert_eq!(window.rating("a"), STARS(4));
    assert_eq!(window.rating("b"), None);
}

#[test]
fn text_in_the_details_can_be_selected_and_the_keys_still_work() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    let text = window.harness.get_all_by_label("a.jpg");
    let text = text
        .map(|node| node.rect())
        .max_by(|a, b| a.left().total_cmp(&b.left()));
    let text = text.unwrap();
    window.harness.hover_at(text.left_center() + vec2(1.0, 0.0));
    pointer(&window, text.left_center() + vec2(1.0, 0.0), true);
    window.harness.run_steps(2);
    window.harness.hover_at(text.right_center());
    pointer(&window, text.right_center(), false);
    window.harness.run_steps(2);
    window.harness.input_mut().events.push(Event::Copy);
    window.harness.step();
    let commands = &window.harness.output().platform_output.commands;
    assert!(format!("{commands:?}").contains("a.jpg"), "{commands:?}");
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(window.rating("b"), STARS(3));
}

// The loupe

#[test]
fn space_enters_and_escape_returns_to_the_same_photo() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::ArrowRight);
    window.harness.get_by_label("Photo b.jpg");
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["b"]);
    assert!(window.app().loupe_view().is_none());
}

#[test]
fn next_stops_at_the_last_photo() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    for _ in 0..8 {
        window.press(Key::ArrowRight);
    }
    assert_eq!(window.selected(), ["e"]);
    assert_eq!(window.app().mode, Mode::Loupe);
}

#[test]
fn the_key_z_goes_to_the_default_zoom_and_back() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let whole = view(&mut window);
    assert!(whole.is_fit());
    assert_eq!(whole.size(), landscape());
    // With the pointer somewhere else, around the center.
    window.harness.hover_at(pos2(20.0, 780.0));
    window.press(Key::Z);
    let zoomed = view(&mut window);
    assert_eq!(zoomed.factor(), 1.0);
    let center = whole.rect().center();
    assert_near(zoomed.to_shown(center), (landscape() / 2.0).to_pos2());
    window.press(Key::Z);
    assert_eq!(view(&mut window), whole);
    // On the photo, around the pointer.
    let at = whole.rect().lerp_inside(vec2(0.25, 0.25));
    window.harness.hover_at(at);
    window.press(Key::Z);
    assert_near(view(&mut window).to_screen(whole.to_shown(at)), at);
}

#[test]
fn a_click_zooms_in_at_that_point_and_another_one_out() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let whole = view(&mut window);
    for part in [vec2(0.1, 0.9), vec2(0.7, 0.3), vec2(0.02, 0.02)] {
        let at = whole.rect().lerp_inside(part);
        click_at(&mut window, at);
        let zoomed = view(&mut window);
        assert_eq!(zoomed.factor(), 1.0);
        assert_near(zoomed.to_screen(whole.to_shown(at)), at);
        click_at(&mut window, at);
        assert_eq!(view(&mut window), whole);
    }
}

#[test]
fn a_drag_moves_the_photo_and_does_not_zoom() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let whole = view(&mut window);
    let from = whole.rect().center();
    let drag = |window: &mut Window| {
        window.harness.run_steps(8);
        window.harness.hover_at(from);
        pointer(window, from, true);
        window.harness.run_steps(1);
        for step in 1..=5 {
            window
                .harness
                .hover_at(from + step as f32 * vec2(-20.0, 10.0));
            window.harness.run_steps(1);
        }
        pointer(window, from + vec2(-100.0, 50.0), false);
        window.harness.run_steps(3);
    };
    drag(&mut window);
    assert_eq!(view(&mut window), whole, "all of it is shown already");
    click_at(&mut window, from);
    let before = view(&mut window);
    drag(&mut window);
    let after = view(&mut window);
    assert_eq!(after.factor(), 1.0);
    assert_near(after.rect().min, before.rect().min + vec2(-100.0, 50.0));
}

#[test]
fn scrolling_zooms_around_the_pointer_within_its_limits() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let whole = view(&mut window);
    let at = whole.rect().lerp_inside(vec2(0.3, 0.6));
    let point = whole.to_shown(at);
    window.harness.hover_at(at);
    window.harness.run_steps(2);
    // The system makes the notches of one turn unequal.
    for (lines, factor) in [(1.0, 0.5), (0.1, 1.0), (6.0, 1.5), (1.0, 2.0), (1.0, 3.0)] {
        notch(&mut window, lines);
        let now = view(&mut window);
        assert_eq!(now.factor(), factor);
        assert_near(now.to_screen(point), at);
    }
    for _ in 0..6 {
        notch(&mut window, 1.0);
    }
    let last = view(&mut window);
    assert_eq!(last.factor(), 8.0);
    assert!((last.to_screen(point) - at).length() < 1.0);
    for _ in 0..11 {
        notch(&mut window, -1.0);
    }
    assert_eq!(view(&mut window), whole);
    // Pinching is smooth.
    window.harness.event(Event::Zoom(2.0));
    window.harness.run_steps(2);
    let pinched = view(&mut window).factor() / whole.factor();
    assert!((pinched - 2.0).abs() < 0.01, "{pinched}");
}

#[test]
fn a_new_zoom_shows_its_percentage_for_a_moment() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    // In full screen, 50% is hardly more than the whole photo.
    for (is_full, first, second) in [(false, "50%", "100%"), (true, "100%", "150%")] {
        if is_full {
            window.press(Key::F);
            window.harness.run_steps(8);
        }
        let shown = |window: &Window, text: &str| {
            let all = window.harness.query_all_by_label(text);
            all.map(|node| node.rect()).next()
        };
        let at = view(&mut window).rect().center();
        window.harness.hover_at(at);
        window.harness.run_steps(2);
        let fit = format!("Fit, {:.0}%", view(&mut window).factor() * 100.0);
        assert_eq!(shown(&window, &fit), None);
        notch(&mut window, 1.0);
        notch(&mut window, 1.0);
        let place = shown(&window, second).expect("the percentage");
        assert!(place.height() > 20.0, "{place:?} is not large");
        assert!(at.y < place.top(), "{place:?} is not near the bottom");
        assert_eq!(shown(&window, first), None);
        window.harness.run_steps(8);
        assert_eq!(shown(&window, second), None, "{is_full}");

        window.harness.event(Event::Zoom(1.3));
        window.harness.run_steps(2);
        let pinched = format!("{:.0}%", view(&mut window).factor() * 100.0);
        assert!(!pinched.ends_with("00%"), "{pinched} is smooth");
        assert!(shown(&window, &pinched).is_some());
        tap(&mut window, Key::Z);
        window.harness.run_steps(1);
        assert!(shown(&window, &fit).is_some());
        window.harness.run_steps(8);
        assert_eq!(shown(&window, &fit), None);

        // Neither moving the photo nor going on to the next one changes it.
        notch(&mut window, 1.0);
        tap(&mut window, Key::ArrowRight);
        window.harness.run_steps(1);
        assert_eq!(shown(&window, first), None);
        assert_eq!(shown(&window, &fit), None);
        window.press(Key::ArrowLeft);
        window.harness.run_steps(8);
    }
}

#[test]
fn the_percentage_does_not_cover_what_was_not_saved() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::F);
    window.harness.set_size(vec2(600.0, 500.0));
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    let at = view(&mut window).rect().center();
    window.harness.hover_at(at);
    window.harness.run_steps(8);
    let from = MouseWheelSource::Wheel;
    let event = wheel(MouseWheelUnit::Line, 1.0, TouchPhase::Move, from);
    window.harness.event(event);
    // From the first frame that has it: egui measures it in the one before.
    window.harness.step();
    for _ in 0..3 {
        window.harness.step();
        let error = window
            .harness
            .get_by_label_contains("not saved. Esc")
            .rect();
        let zoom = window.harness.get_by_label("150%").rect();
        assert!(!error.expand(6.0).intersects(zoom), "{error:?} {zoom:?}");
    }
}

#[test]
fn each_default_zoom_works_and_is_remembered() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let space = window.harness.get_by_label("Photo a.jpg").rect();
    let fill = (space.width() / WIDE as f32).max(space.height() / LOW as f32);
    window.app().settings.default_zoom = DefaultZoom::Fill;
    window.harness.run_steps(2);
    for (name, before, factor) in [
        ("50%", "Fill", 0.5),
        ("200%", "50%", 2.0),
        ("300%", "200%", 3.0),
        ("400%", "300%", 4.0),
        ("Fill", "400%", fill),
        ("100%", "Fill", 1.0),
    ] {
        window.harness.run_steps(8);
        window.harness.get_by_value(before).click();
        window.harness.run();
        window.click(name);
        window.press(Key::Z);
        let now = view(&mut window).factor();
        assert!((now - factor).abs() < 1e-4, "{name}: {now}");
        window.press(Key::Z);
    }
    window.app().settings.default_zoom = DefaultZoom::Triple;
    window.app().settings.keeps_zoom = true;
    window.app().settings.opens_full_screen = true;
    window.harness.run();
    drop(window);
    let settings = fixture.window_config().settings;
    assert_eq!(settings.default_zoom, DefaultZoom::Triple);
    assert!(settings.keeps_zoom && settings.opens_full_screen);
}

#[test]
fn a_photo_no_smaller_than_the_default_zoom_says_so() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    assert_eq!(view(&mut window).factor(), 1.0, "it is not enlarged");
    window.press(Key::Z);
    assert!(view(&mut window).is_fit());
    window
        .harness
        .get_by_label_contains("Already shown at 100%");
}

#[test]
fn another_photo_opens_whole_unless_the_zoom_is_kept() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let whole = view(&mut window);
    let at = whole.rect().lerp_inside(vec2(0.6, 0.4));
    click_at(&mut window, at);
    window.press(Key::ArrowRight);
    settled(&mut window);
    assert!(view(&mut window).is_fit());
    window.press(Key::ArrowLeft);
    settled(&mut window);
    assert!(view(&mut window).is_fit());

    window.click("Keep zoom");
    click_at(&mut window, at);
    let middle = |window: &mut Window| {
        let view = view(window);
        // The photo on screen, whichever it is.
        let is_photo = |label: String| label.starts_with("Photo ");
        let photo = window
            .harness
            .get_by(|node| node.label().is_some_and(is_photo));
        let space = photo.rect();
        view.to_shown(space.center()).to_vec2() / view.size()
    };
    let before = middle(&mut window);
    // From landscape to portrait and on to landscape.
    for size in [vec2(LOW as f32, WIDE as f32), landscape()] {
        window.press(Key::ArrowRight);
        settled(&mut window);
        let now = view(&mut window);
        assert_eq!((now.factor(), now.size()), (1.0, size));
        let far: Vec2 = middle(&mut window) - before;
        assert!(far.length() < 2e-3, "{far:?}");
    }
}

#[test]
fn the_full_image_comes_when_the_zoom_needs_it_and_nothing_moves() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let id = window.id("a");
    assert!(!window.app().library.has_image(id, Size::Full, Look::Edited));
    let few = window.app().loupe_textures();
    assert!(few > 0);
    let at = view(&mut window).rect().center();
    window.harness.hover_at(at);
    tap(&mut window, Key::Z);
    let before = view(&mut window);
    assert_eq!(before.factor(), 1.0);
    window.until("every pixel", |app| {
        app.library.has_image(id, Size::Full, Look::Edited)
    });
    window.harness.run_steps(20);
    assert_eq!(view(&mut window), before);
    assert!(window.app().loupe_textures() > few);
    assert!(window.harness.query_by_label("Loading…").is_none());
    // What is no longer needed is freed.
    window.press(Key::Z);
    assert_eq!(window.app().loupe_textures(), few);
    window.press(Key::Escape);
    assert_eq!(window.app().loupe_textures(), 0);
}

#[test]
fn a_mark_shows_while_a_sharper_image_is_loading() {
    let fixture = large();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 3);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    window.harness.run_steps(4);
    window.harness.get_by_label("Loading…");
    // A click is not lost, but done when the size is known.
    window.press(Key::Z);
    assert!(window.app().loupe_view().is_none());
    gate.open();
    window.until("the zoom", |app| {
        app.loupe_view().is_some_and(|view| view.factor() == 1.0)
    });
}

#[test]
fn the_look_is_switched_and_named() {
    let fixture = five();
    let edits = r#"crs:ProcessVersion="15.4" crs:Exposure2012="+1.00""#;
    fixture.write("a.xmp", sidecar(edits));
    let mut window = opened(&fixture, 5);
    window.until("the edits", |app| {
        let id = app.selection.focused().unwrap();
        app.photo(id).unwrap().xmp.develop.is_some()
    });
    // Over the photo and in the details.
    let named = window.harness.query_all_by_label("Edited (approx.)");
    assert_eq!(named.count(), 2);
    window.press(Key::O);
    assert_eq!(window.app().look, Look::Original);
    window.harness.get_by_label("Original look, without edits");
    window.harness.get_by_label("Edits not shown");
    window.click("Edited");
    assert_eq!(window.app().look, Look::Edited);
    // In full screen there is no bar to say so.
    window.press(Key::F);
    window.press(Key::O);
    window.harness.get_by_label("Original look, without edits");
    window.press(Key::O);
    window.harness.get_by_label("Edited look");
}

#[test]
fn the_two_looks_stay_side_by_side_in_a_narrow_window() {
    let fixture = five();
    let mut window = real_window(&fixture, 5, vec2(900.0, 600.0), 1.0);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    let top = |name: &str| window.harness.get_by_label(name).rect().top();
    assert_eq!(top("Edited"), top("Original"));
}

// Full screen

#[test]
fn full_screen_shows_only_the_photo_and_the_keys_work() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.harness.hover_at(pos2(600.0, 500.0));
    let on = told(&mut window, |window| tap(window, Key::F));
    assert_eq!(on, [true]);
    assert!(window.app().is_full_screen());
    let photo = window.harness.get_by_label("Photo a.jpg").rect();
    assert_eq!(photo, Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
    for text in [
        "Default zoom",
        "Hide the details",
        "Auto-advance",
        "Favorites",
    ] {
        assert!(window.harness.query_by_label(text).is_none(), "{text}");
    }
    window.press(Key::Num4);
    assert_eq!(window.rating("a"), STARS(4));
    window.harness.get_by_label("Now 4 stars");
    window.harness.run_steps(8);
    assert!(window.harness.query_by_label("Now 4 stars").is_none());
    window.press(Key::ArrowRight);
    window.press(Key::X);
    assert_eq!(window.rating("b"), Some(Rating::Rejected));
    window.harness.get_by_label("Rejected");

    // Near the upper edge, the bar comes and goes.
    window.harness.hover_at(pos2(600.0, 3.0));
    window.harness.run_steps(3);
    window.harness.get_by_label("b.jpg");
    window.harness.get_by_label("Default zoom");
    window.click("3 stars (3) in the details");
    assert_eq!(window.rating("b"), STARS(3));
    window.harness.hover_at(pos2(600.0, 500.0));
    window.harness.run_steps(3);
    assert!(window.harness.query_by_label("Default zoom").is_none());

    let off = told(&mut window, |window| tap(window, Key::Escape));
    assert_eq!(off, [false]);
    assert_eq!(window.app().mode, Mode::Loupe);
    window.harness.get_by_label("Default zoom");
}

#[test]
fn escape_returns_to_where_full_screen_began() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::F);
    assert!(!window.app().is_full_screen(), "nothing is focused");
    window.press(Key::ArrowRight);
    for (leave, name) in [(Key::Escape, "Esc"), (Key::F, "F"), (Key::Space, "Space")] {
        window.press(Key::F);
        assert!(window.app().is_full_screen());
        window.press(leave);
        assert!(!window.app().is_full_screen());
        assert_eq!(window.app().mode, Mode::Grid, "{name}");
    }
    window.press(Key::Space);
    window.click("Full screen (F)");
    assert!(window.app().is_full_screen());
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Loupe);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
}

#[test]
fn space_goes_to_full_screen_directly_if_wanted() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.click("Open in full screen");
    window.press(Key::Escape);
    window.press(Key::Space);
    assert!(window.app().is_full_screen());
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
}

#[test]
fn escape_leaves_full_screen_from_any_state() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", "no photo");
    fixture.photo("b.jpg", RED);
    let mut window = fixture.loaded_window(2);
    window.press(Key::ArrowRight);
    window.press(Key::F);
    window.until_text("This photo cannot be shown");
    let off = told(&mut window, |window| tap(window, Key::Escape));
    assert_eq!(off, [false]);
    assert!(!window.app().is_full_screen());

    // With a control in use.
    window.press(Key::F);
    window.harness.hover_at(pos2(600.0, 3.0));
    window.harness.run_steps(3);
    window.press(Key::Tab);
    assert!(
        window
            .harness
            .ctx
            .memory(|memory| memory.focused())
            .is_some()
    );
    window.press(Key::Escape);
    assert!(!window.app().is_full_screen());

    // With no photo left.
    window.press(Key::F);
    fs::remove_file(fixture.path("a.jpg")).unwrap();
    fs::remove_file(fixture.path("b.jpg")).unwrap();
    window.until("the empty folder", |app| app.selection.visible().is_empty());
    window.harness.run_steps(3);
    assert!(!window.app().is_full_screen());
}

#[test]
fn full_screen_ends_with_that_of_the_window() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    let report = |window: &mut Window, is_full: bool| {
        let input = window.harness.input_mut();
        let viewport = input.viewports.entry(input.viewport_id).or_default();
        viewport.fullscreen = Some(is_full);
        window.harness.run_steps(2);
    };
    report(&mut window, false);
    window.press(Key::F);
    // The window may take a moment.
    assert!(window.app().is_full_screen());
    report(&mut window, true);
    assert!(window.app().is_full_screen());
    report(&mut window, false);
    assert!(!window.app().is_full_screen());
    assert_eq!(window.app().mode, Mode::Loupe);

    // A window that was in full screen before stays so.
    report(&mut window, true);
    let commands = told(&mut window, |window| tap(window, Key::F));
    assert!(commands.is_empty(), "{commands:?}");
    let commands = told(&mut window, |window| tap(window, Key::Escape));
    assert!(commands.is_empty(), "{commands:?}");
    assert!(!window.app().is_full_screen());
}

#[test]
fn a_rating_that_is_not_saved_is_mentioned_in_full_screen() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::F);
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    window.harness.run_steps(2);
    window
        .harness
        .get_by_label_contains("1 rating or label change was not saved");
}

// Undo out of sight

#[test]
fn undo_of_a_photo_out_of_sight_names_it() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::Num3);
    window.press_with(CMD, Key::Z);
    window.harness.get_by_label("Now 0 stars");
    assert!(window.harness.query_by_label_contains("Undone").is_none());
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    window.press(Key::ArrowRight);
    window.press_with(CMD, Key::Z);
    let text = "Undone for “a.jpg”: now no rating";
    window.harness.get_by_label(text);
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    window
        .harness
        .get_by_label("Redone for “a.jpg”: now 3 stars");
    // It goes away by itself.
    window.harness.run_steps(30);
    assert!(window.harness.query_by_label_contains("Redone").is_none());

    // In the grid, only for one that the filter hides or that is scrolled away.
    window.press(Key::Escape);
    window.press_with(CMD, Key::Z);
    assert_eq!(window.rating("a"), STARS(0));
    assert!(window.harness.query_by_label_contains("Undone").is_none());
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    window.filter_by(&[(Section::Ratings, Value::Missing)]);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    assert!(!window.shown().contains(&"a".to_owned()));
    window.press_with(CMD, Key::Z);
    window.harness.get_by_label(text);
}

#[test]
fn undo_of_several_photos_names_one_and_counts_the_others() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press_with(CMD, Key::A);
    window.press(Key::Num2);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    let shown = window.selected();
    window.press_with(CMD, Key::Z);
    assert_eq!(shown.len(), 1);
    window
        .harness
        .get_by_label_contains("and 3 other photos not shown here");
}

// From the grid

/// Clicks at each place, `gap` seconds after the click before.
fn quick_clicks(window: &mut Window, clicks: &[(Pos2, f64)]) {
    window.harness.run_steps(8);
    let mut now = window.harness.ctx.input(|input| input.time);
    for &(pos, gap) in clicks {
        now += gap;
        // The stars are there once the pointer is on the photo.
        window.harness.input_mut().time = Some(now);
        window.harness.hover_at(pos);
        window.harness.step();
        window.harness.input_mut().time = Some(now);
        let events = &mut window.harness.input_mut().events;
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        window.harness.step();
    }
    window.harness.input_mut().time = None;
}

#[test]
fn a_double_click_right_after_a_star_opens_the_photo() {
    for selects_first in [false, true] {
        let fixture = five();
        let mut window = fixture.loaded_window(5);
        if selects_first {
            window.click_cell("b.jpg", Modifiers::NONE);
        }
        window.cell("b.jpg").hover();
        window.harness.run();
        let cell = window.cell("b.jpg").rect();
        let star = window.harness.get_by_label("4 stars (4)");
        let star = star.rect().center();
        let photo = cell.center() - vec2(0.0, 30.0);
        quick_clicks(&mut window, &[(star, 1.0), (photo, 0.2), (photo, 0.15)]);
        assert_eq!(window.app().mode, Mode::Loupe, "{selects_first}");
        assert_eq!(window.selected(), ["b"]);
        assert_eq!(window.rating("b"), STARS(4));
        for other in ["a", "c", "d", "e"] {
            assert_eq!(window.rating(other), None);
        }
    }
}

#[test]
fn a_star_and_one_click_do_not_open_the_photo() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.cell("b.jpg").hover();
    window.harness.run();
    let star = window.harness.get_by_label("4 stars (4)").rect().center();
    let photo = window.cell("b.jpg").rect().center() - vec2(0.0, 30.0);
    // The second click on the star is ignored.
    quick_clicks(&mut window, &[(star, 1.0), (star, 0.1), (photo, 0.2)]);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.rating("b"), STARS(4));

    // Three quick clicks, but only the last one on this photo itself,
    // right beside the star.
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let other = window.cell("c.jpg").rect().center() - vec2(0.0, 30.0);
    window.cell("b.jpg").hover();
    window.harness.run();
    let star = window.harness.get_by_label("2 stars (2)").rect();
    let (star, beside) = (
        star.center_top() + vec2(0.0, 1.0),
        star.center_top() - vec2(0.0, 3.0),
    );
    quick_clicks(&mut window, &[(other, 1.0), (star, 0.1), (beside, 0.1)]);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.rating("b"), STARS(2));
}

#[test]
fn a_third_click_after_opening_does_not_zoom() {
    let fixture = large();
    let mut window = fixture.loaded_window(3);
    let photo = window.cell("a.jpg").rect().center();
    quick_clicks(&mut window, &[(photo, 1.0), (photo, 0.1)]);
    assert_eq!(window.app().mode, Mode::Loupe);
    quick_third(&mut window, photo);
    settled(&mut window);
    assert!(view(&mut window).is_fit());
    // A later one does.
    let at = view(&mut window).rect().center();
    click_at(&mut window, at);
    assert_eq!(view(&mut window).factor(), 1.0);
}

/// One more click, 0.1 seconds later.
fn quick_third(window: &mut Window, pos: Pos2) {
    let now = window.harness.ctx.input(|input| input.time) + 0.1;
    // The loupe has to be there to be clicked.
    window.harness.input_mut().time = Some(now - 0.05);
    window.harness.step();
    window.harness.input_mut().time = Some(now);
    let events = &mut window.harness.input_mut().events;
    for pressed in [true, false] {
        events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    window.harness.step();
    window.harness.input_mut().time = None;
}

// What the review found

/// Draws a frame at `time`.
fn frame_at(window: &mut Window, time: f64) {
    window.harness.input_mut().time = Some(time);
    window.harness.step();
    window.harness.input_mut().time = None;
}

fn time(window: &Window) -> f64 {
    window.harness.ctx.input(|input| input.time)
}

/// A trackpad tells something, and a frame is drawn 20 ms after the one before.
fn glide(window: &mut Window, phase: TouchPhase, points: f32, from: MouseWheelSource) {
    let event = wheel(MouseWheelUnit::Point, points, phase, from);
    window.harness.event(event);
    let now = time(window) + 0.02;
    frame_at(window, now);
}

#[test]
fn a_raw_with_a_preview_of_a_slightly_different_shape_gets_sharp() {
    let fixture = Fixture::new();
    let preview = RgbImage::from_pixel(1616, 1080, Rgb([150, 150, 150]));
    let file = raw::dng(
        (3000, 2000),
        |_, _| 12000,
        &jpeg(&preview, None),
        (1616, 1080),
    );
    fixture.write("a.dng", file);
    let mut window = opened(&fixture, 1);
    let whole = view(&mut window);
    assert_eq!(whole.size(), vec2(3000.0, 2000.0));
    let few = window.app().loupe_textures();
    window.press(Key::Z);
    let before = view(&mut window);
    let id = window.id("a");
    window.until("every pixel", |app| {
        app.library.has_image(id, Size::Full, Look::Edited)
    });
    window.harness.run_steps(20);
    assert!(window.harness.query_by_label("Loading…").is_none());
    assert!(window.app().loupe_textures() > few);
    assert_eq!(view(&mut window), before);
}

#[test]
fn a_photo_passed_while_zoomed_is_not_decoded_completely() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    // So that the large image of the last one is there at once.
    for key in [
        Key::ArrowRight,
        Key::ArrowRight,
        Key::ArrowLeft,
        Key::ArrowLeft,
    ] {
        window.press(key);
        settled(&mut window);
    }
    window.press(Key::Z);
    window.app().settings.keeps_zoom = true;
    let (a, c) = (window.id("a"), window.id("c"));
    window.until("every pixel", |app| {
        app.library.has_image(a, Size::Full, Look::Edited)
    });
    let asked = |window: &mut Window| {
        let library = &mut window.app().library;
        library.is_on_its_way(c, Size::Full, Look::Edited)
            || library.has_image(c, Size::Full, Look::Edited)
    };
    let start = time(&window);
    window.harness.input_mut().time = Some(start + 0.02);
    tap(&mut window, Key::ArrowRight);
    window.harness.input_mut().time = Some(start + 0.04);
    tap(&mut window, Key::ArrowRight);
    assert_eq!(window.selected(), ["c"]);
    frame_at(&mut window, start + 0.06);
    assert_eq!(view(&mut window).factor(), 1.0);
    assert!(!asked(&mut window));
    frame_at(&mut window, start + 0.5);
    assert!(asked(&mut window));
}

#[test]
fn a_zoom_asked_for_while_loading_is_not_for_the_next_photo() {
    let fixture = large();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 3);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    window.press(Key::Z);
    window.press(Key::ArrowRight);
    gate.open();
    settled(&mut window);
    assert_eq!(window.selected(), ["b"]);
    assert!(view(&mut window).is_fit());
}

#[test]
fn scrolling_that_goes_on_from_before_does_not_zoom() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    window.press(Key::ArrowRight);
    settled(&mut window);
    window.press(Key::ArrowLeft);
    let at = view(&mut window).rect().center();
    window.harness.hover_at(at);
    window.harness.run_steps(8);
    let fingers = MouseWheelSource::Trackpad;
    glide(&mut window, TouchPhase::Start, 0.0, fingers);
    glide(&mut window, TouchPhase::Move, 60.0, fingers);
    assert_eq!(view(&mut window).factor(), 0.5, "it is about zooming");
    let now = time(&window) + 0.02;
    window.harness.input_mut().time = Some(now);
    tap(&mut window, Key::ArrowRight);
    // The fingers still move, then the system goes on for them.
    for _ in 0..30 {
        glide(&mut window, TouchPhase::Move, 30.0, fingers);
    }
    glide(&mut window, TouchPhase::End, 0.0, fingers);
    for _ in 0..30 {
        glide(
            &mut window,
            TouchPhase::Move,
            30.0,
            MouseWheelSource::Momentum,
        );
    }
    assert!(view(&mut window).is_fit());
    // Fingers put down again mean this photo.
    glide(&mut window, TouchPhase::Start, 0.0, fingers);
    glide(&mut window, TouchPhase::Move, 60.0, fingers);
    assert_eq!(view(&mut window).factor(), 0.5);

    // A wheel that is still turned needs a pause.
    let now = time(&window) + 0.02;
    window.harness.input_mut().time = Some(now);
    tap(&mut window, Key::ArrowLeft);
    let mouse = MouseWheelSource::Wheel;
    for _ in 0..20 {
        let event = wheel(MouseWheelUnit::Line, 1.0, TouchPhase::Move, mouse);
        window.harness.event(event);
        let now = time(&window) + 0.02;
        frame_at(&mut window, now);
    }
    assert!(view(&mut window).is_fit());
    window.harness.run_steps(3);
    notch(&mut window, 1.0);
    assert_eq!(view(&mut window).factor(), 0.5);
}

#[test]
fn a_notch_in_the_frame_of_a_new_photo_does_not_zoom_it() {
    let fixture = large();
    let mut window = fixture.loaded_window(3);
    window.press(Key::ArrowRight);
    window.harness.hover_at(pos2(600.0, 400.0));
    window.harness.run_steps(8);
    for (key, name) in [(Key::Space, "a"), (Key::ArrowRight, "b")] {
        let from = MouseWheelSource::Wheel;
        let event = wheel(MouseWheelUnit::Line, 1.0, TouchPhase::Move, from);
        window.harness.input_mut().events.push(event);
        tap(&mut window, key);
        settled(&mut window);
        assert_eq!(window.selected(), [name]);
        assert!(view(&mut window).is_fit(), "{name}");
    }
    notch(&mut window, 1.0);
    assert!(!view(&mut window).is_fit());
}

#[test]
fn the_upper_part_of_a_photo_in_full_screen_can_be_used() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    window.press(Key::F);
    let is_there = |window: &mut Window| {
        window.harness.run_steps(3);
        window.harness.query_by_label("Default zoom").is_some()
    };
    window.harness.hover_at(pos2(600.0, 45.0));
    assert!(!is_there(&mut window));
    window.harness.hover_at(pos2(600.0, 2.0));
    assert!(is_there(&mut window));
    // Below the menu bar of the system, which comes out there too.
    window.harness.hover_at(pos2(600.0, 60.0));
    assert!(is_there(&mut window));
    window.harness.hover_at(pos2(600.0, 200.0));
    assert!(!is_there(&mut window));

    // Dragging the photo there does not bring it out.
    window.press(Key::Z);
    window.harness.hover_at(pos2(600.0, 300.0));
    pointer(&window, pos2(600.0, 300.0), true);
    window.harness.run_steps(2);
    window.harness.hover_at(pos2(600.0, 5.0));
    assert!(!is_there(&mut window));
    pointer(&window, pos2(600.0, 5.0), false);
    assert!(is_there(&mut window));
}

#[test]
fn messages_do_not_cover_each_other() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::Num2);
    window.press(Key::ArrowRight);
    window.press(Key::F);
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    // Narrow, as with a long name in a wider window.
    window.harness.set_size(vec2(700.0, 500.0));
    window.press(Key::ArrowRight);
    window.press_with(CMD, Key::Z);
    window.harness.run_steps(2);
    let error = window
        .harness
        .get_by_label_contains("not saved. Esc")
        .rect();
    let undone = window.harness.get_by_label_contains("Undone").rect();
    assert!(
        !error.expand(6.0).intersects(undone.expand(6.0)),
        "{error:?} {undone:?}"
    );
}

#[test]
fn a_message_does_not_cover_that_the_photo_is_loading() {
    let fixture = large();
    let long = "20260102_120001-0500_IMG_0001.jpg";
    fs::rename(fixture.path("a.jpg"), fixture.path(long)).unwrap();
    let gate = Gate::for_full_size();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (3, 3) && app.selection.visible().len() == 3
    });
    window.press(Key::ArrowRight);
    window.press(Key::Num2);
    window.press(Key::Space);
    window.press(Key::ArrowRight);
    settled(&mut window);
    // Not `run`, which goes on while other photos arrive: the zoom is only shown
    // for 1.2 s, and each frame takes 0.25 s.
    window.harness.key_press_modifiers(CMD, Key::Z);
    window.harness.run_steps(2);
    window.harness.key_press(Key::Z);
    window.harness.run_steps(2);
    let loading = window.harness.get_by_label_contains("Loading… ").rect();
    let undone = window.harness.get_by_label_contains("Undone").rect();
    let zoom = window.harness.get_by_label("100%").rect();
    assert!(zoom.bottom() < undone.top(), "{zoom:?} {undone:?}");
    assert!(
        !loading.expand(4.0).intersects(undone.expand(6.0)),
        "{loading:?} {undone:?}"
    );
}

#[test]
fn the_question_on_quitting_ends_full_screen() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::F);
    window.app().quit = Quit::AskFailed;
    window.harness.run_steps(2);
    assert!(!window.app().is_full_screen());
    window.click("Do not quit");
    assert_eq!(window.app().mode, Mode::Loupe);
}

#[test]
fn full_screen_tells_that_the_settings_are_not_saved() {
    let fixture = five();
    let mut window = opened(&fixture, 5);
    window.press(Key::F);
    let file = fixture.settings_file();
    let folder = file.parent().unwrap();
    fs::create_dir_all(folder).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.app().settings.keeps_zoom = true;
    let start = Instant::now();
    while window.harness.query_by_label_contains("settings").is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "it does not say so"
        );
        window.harness.run_steps(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
}

// To look at, and to measure

fn folder_from(variable: &str) -> PathBuf {
    let folder = std::env::var_os(variable);
    PathBuf::from(folder.unwrap_or_else(|| panic!("{variable} is not set")))
}

/// Copies of the real photos with these endings, so that nothing can happen to
/// the photos themselves.
fn real(endings: &[&str], count: usize) -> (Fixture, usize) {
    let fixture = Fixture::new();
    let mut paths: Vec<_> = fs::read_dir(folder_from("CULLER_SAMPLES"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    let mut copied = 0;
    for ending in endings {
        let of_kind = paths.iter().filter(|path| {
            path.extension()
                .is_some_and(|other| other.eq_ignore_ascii_case(ending))
        });
        for path in of_kind.take(count) {
            for file in [path.clone(), path.with_extension("xmp")] {
                let to = fixture.path(file.file_name().unwrap().to_str().unwrap());
                if file.exists() {
                    fs::copy(&file, to).unwrap();
                }
            }
            copied += 1;
        }
    }
    assert!(copied > 0, "no photos to copy");
    (fixture, copied)
}

fn real_window(fixture: &Fixture, count: usize, size: Vec2, scale: f32) -> Window {
    let mut config = fixture.window_config();
    config.library.workers = 6;
    let mut window = Window::new(config, size, scale);
    let folder = fixture.folder.path().to_owned();
    window.app().open(folder);
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    window
}

fn save(window: &mut Window, name: &str) {
    window.harness.step();
    let folder = folder_from("CULLER_FRAMES");
    fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

fn all_pixels(window: &mut Window) {
    let id = window.app().selection.focused().unwrap();
    let look = window.app().look;
    window.until("every pixel", |app| {
        app.library.has_image(id, Size::Full, look)
    });
    window.harness.run_steps(60);
}

#[test]
#[ignore = "writes images of the photos in CULLER_SAMPLES to CULLER_FRAMES"]
fn frames_of_real_photos() {
    let (fixture, count) = real(&["cr3", "raf"], 2);
    for (size, scale, name) in [
        (vec2(1440.0, 900.0), 2.0, "large-2x"),
        (vec2(1200.0, 800.0), 1.0, "middle-1x"),
        (vec2(900.0, 600.0), 1.0, "small-1x"),
        (vec2(900.0, 600.0), 2.0, "small-2x"),
    ] {
        let mut window = real_window(&fixture, count, size, scale);
        let save = |window: &mut Window, what: &str| save(window, &format!("{name}-{what}"));
        window.press(Key::ArrowRight);
        save(&mut window, "01-details");
        window.press_with(Modifiers::SHIFT, Key::ArrowRight);
        save(&mut window, "02-details-of-two");
        window.press(Key::ArrowLeft);
        window.press(Key::Space);
        settled(&mut window);
        save(&mut window, "03-loupe");
        tap(&mut window, Key::Num4);
        save(&mut window, "04-rated");
        window.press(Key::ArrowRight);
        settled(&mut window);
        window.press_with(CMD, Key::Z);
        save(&mut window, "05-undone");
        let at = view(&mut window).rect().center();
        click_at(&mut window, at);
        save(&mut window, "06-zoomed-loading");
        all_pixels(&mut window);
        save(&mut window, "07-zoomed");
        window.press(Key::Z);
        window.harness.run_steps(8);
        notch(&mut window, 1.0);
        save(&mut window, "07-zoom-by-wheel");
        window.press(Key::Z);
        window.press(Key::F);
        window.harness.hover_at(pos2(size.x / 2.0, size.y / 2.0));
        window.harness.run_steps(8);
        notch(&mut window, 1.0);
        notch(&mut window, 1.0);
        save(&mut window, "08-full-screen-zoom");
        window.press(Key::Z);
        window.harness.run_steps(8);
        tap(&mut window, Key::Num3);
        save(&mut window, "08-full-screen");
        window.harness.hover_at(pos2(size.x / 2.0, 20.0));
        window.harness.run_steps(8);
        save(&mut window, "09-full-screen-bar");
        window.harness.hover_at(pos2(size.x / 2.0, size.y / 2.0));
        let folder = fixture.folder.path();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        window.press(Key::Num5);
        window.until("the error", |app| !app.library.errors().is_empty());
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        window.press(Key::Num4);
        window.press(Key::ArrowLeft);
        settled(&mut window);
        window.press_with(CMD, Key::Z);
        save(&mut window, "10-full-screen-problem");
    }
}

/// The camera display at each width of the panel, and once alone and enlarged.
#[test]
#[ignore = "writes images of the photos in CULLER_SAMPLES to CULLER_FRAMES"]
fn frames_of_the_camera_display() {
    let (fixture, count) = real(&["cr3", "raf"], 1);
    fixture.write("x-long-name.jpg", with_camera(409));
    fixture.write("y-unknown.jpg", photo_of(600, 400));
    let count = count + 2;
    let open_at = |config, scale| {
        let mut window = Window::new(config, vec2(1100.0, 760.0), scale);
        window.app().open(fixture.folder.path().to_owned());
        window
    };
    for (width, scale) in [
        (200.0, 1.0),
        (200.0, 2.0),
        (260.0, 1.0),
        (260.0, 2.0),
        (520.0, 2.0),
    ] {
        for is_read in [true, false] {
            let gate = Gate::new();
            let mut config = fixture.window_config();
            config.settings.details_width = width;
            if !is_read {
                config.library.decoder = gate.decoder();
            }
            let mut window = open_at(config, scale);
            window.until("the list", |app| app.selection.visible().len() == count);
            if is_read {
                window.until("the photos", |app| app.library.progress() == (count, count));
            }
            for photo in 0..if is_read { count } else { 1 } {
                window.press(Key::ArrowRight);
                window.harness.run_steps(8);
                let what = if is_read {
                    photo.to_string()
                } else {
                    "reading".into()
                };
                save(&mut window, &format!("display-{width}-{scale}x-{what}"));
            }
        }
    }
    let mut config = fixture.window_config();
    config.settings.details_width = 260.0;
    let mut window = open_at(config, 5.0);
    window.until("the photos", |app| app.library.progress() == (count, count));
    window.press(Key::ArrowRight);
    window.harness.run_steps(8);
    let place = window
        .harness
        .get_by_label_contains("Camera display")
        .rect();
    let place = place.expand(6.0);
    let image = window.harness.render().unwrap();
    let at = |points: f32| (points * 5.0) as u32;
    let (left, top) = (at(place.left()), at(place.top()));
    let part = image::imageops::crop_imm(&image, left, top, at(place.width()), at(place.height()));
    let file = folder_from("CULLER_FRAMES").join("display-alone.png");
    part.to_image().save(file).unwrap();
}

/// `CULLER_SAMPLES=<folder> cargo test --release -p culler-app --test loupe
/// measure -- --ignored --nocapture`
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES"]
fn measure() {
    for ending in ["cr3", "raf"] {
        let (fixture, count) = real(&[ending], 2);
        let mut window = real_window(&fixture, count, vec2(1440.0, 900.0), 2.0);
        window.press(Key::ArrowRight);
        let start = Instant::now();
        let mut slowest = Duration::ZERO;
        let mut frames = |window: &mut Window, size: Size, start: Instant| {
            let id = window.app().selection.focused().unwrap();
            loop {
                let frame = Instant::now();
                window.harness.step();
                slowest = slowest.max(frame.elapsed());
                let textures = window.app().loupe_textures();
                let look = window.app().look;
                if window.app().library.has_image(id, size, look) && textures > 0 {
                    return start.elapsed();
                }
                assert!(start.elapsed() < Duration::from_secs(60), "{size:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        tap(&mut window, Key::Space);
        let large = frames(&mut window, Size::Large, start);
        settled(&mut window);
        let start = Instant::now();
        tap(&mut window, Key::Z);
        let full = frames(&mut window, Size::Full, start);
        let start = Instant::now();
        while window.harness.query_by_label("Loading…").is_some() {
            window.harness.step();
        }
        let tiles = start.elapsed();
        let size = view(&mut window).size();
        println!(
            "{ending} {size:?}: sharp after {large:?}, all pixels after {full:?} \
             + {tiles:?} for the textures, slowest frame {slowest:?}"
        );
    }
}

/// The rectangle in the preview, and the preview.
fn rectangle(window: &Window) -> Option<(Rect, Rect)> {
    let place = |label| Some(window.harness.query_by_label(label)?.rect());
    Some((place("Zoomed area")?, place("Preview")?))
}

/// Whether the rectangle is around what is on screen.
#[track_caller]
fn check_rectangle(window: &mut Window) -> (Rect, Rect) {
    window.harness.run_steps(2);
    let view = view(window);
    let (rect, preview) = rectangle(window).expect("the rectangle");
    let name = format!("Photo {}.jpg", window.selected()[0]);
    let photo = window.harness.get_by_label(&name).rect();
    let seen = view.rect().intersect(photo);
    let part = |at: Pos2| (at - view.rect().min) / view.rect().size();
    let expected = Rect::from_min_max(
        preview.lerp_inside(part(seen.min)),
        preview.lerp_inside(part(seen.max)),
    );
    // A small one is easier to grab, and stays inside.
    let size = expected.size().max(vec2(14.0, 14.0));
    let room = (preview.size() - size) / 2.0;
    let middle = preview.center();
    let center = expected.center().clamp(middle - room, middle + room);
    let expected = Rect::from_center_size(center, size);
    let off = (rect.min - expected.min).length() + (rect.max - expected.max).length();
    assert!(off < 1.0, "{rect:?} instead of {expected:?}");
    (rect, preview)
}

/// Presses at `from` and moves to `to`, without letting go.
fn drag_to(window: &mut Window, from: Pos2, to: Pos2) {
    window.harness.run_steps(8);
    window.harness.hover_at(from);
    pointer(window, from, true);
    window.harness.run_steps(1);
    for step in 1..=4 {
        window.harness.hover_at(from.lerp(to, step as f32 / 4.0));
        window.harness.run_steps(1);
    }
}

#[test]
fn the_preview_shows_the_part_on_screen() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    assert_eq!(rectangle(&window), None, "all of it is on screen");
    for zoom in [
        DefaultZoom::Actual,
        DefaultZoom::Quadruple,
        DefaultZoom::Fill,
    ] {
        window.app().settings.default_zoom = zoom;
        window.press(Key::Z);
        let (rect, _) = check_rectangle(&mut window);
        assert!(rect.width() >= 14.0 && rect.height() >= 14.0);
        window.press(Key::Z);
        assert_eq!(rectangle(&window), None);
    }
    // The wheel, a drag in the photo, and another size of the window.
    let at = view(&mut window).rect().lerp_inside(vec2(0.3, 0.4));
    window.harness.hover_at(at);
    notch(&mut window, 1.0);
    notch(&mut window, 1.0);
    let (first, _) = check_rectangle(&mut window);
    drag_to(&mut window, at, at + vec2(-150.0, 0.0));
    pointer(&window, at + vec2(-150.0, 0.0), false);
    let (second, _) = check_rectangle(&mut window);
    assert!(second.left() > first.left() + 5.0);
    window.harness.set_size(vec2(1000.0, 700.0));
    let (third, _) = check_rectangle(&mut window);
    assert!(third.width() < second.width());
    // The next photo is portrait.
    window.app().settings.keeps_zoom = true;
    window.press(Key::ArrowRight);
    settled(&mut window);
    let (fourth, preview) = check_rectangle(&mut window);
    assert!(preview.height() > preview.width(), "{fourth:?}");
    // Not in full screen, and not in the grid.
    window.press(Key::F);
    window.harness.run_steps(4);
    assert_eq!(rectangle(&window), None);
    window.press(Key::F);
    window.press(Key::Space);
    window.press_with(CMD, Key::A);
    window.harness.run_steps(4);
    assert_eq!(rectangle(&window), None);
}

#[test]
fn the_rectangle_is_right_with_a_crop_at_an_angle_and_rotation() {
    let fixture = Fixture::new();
    let image = |orientation| {
        let image = RgbImage::from_pixel(2600, 1800, Rgb([90; 3]));
        jpeg(&image, Some(exif(orientation)))
    };
    let crop = r#"crs:HasCrop="True" crs:CropLeft="0.1" crs:CropRight="0.8" crs:CropTop="0.2"
        crs:CropBottom="0.9" crs:CropAngle="5""#;
    for (name, orientation) in [("a", 1), ("b", 6)] {
        fixture.write(&format!("{name}.jpg"), image(orientation));
        fixture.write(&format!("{name}.xmp"), sidecar(crop));
    }
    let mut window = opened(&fixture, 2);
    for _ in 0..2 {
        let whole = view(&mut window).rect();
        window.harness.hover_at(whole.lerp_inside(vec2(0.7, 0.3)));
        window.press(Key::Z);
        let (rect, preview) = check_rectangle(&mut window);
        let (rect, middle) = (rect.center(), preview.center());
        assert!(rect.x > middle.x && rect.y < middle.y, "{rect:?}");
        window.press(Key::Z);
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
}

#[test]
fn dragging_the_rectangle_moves_the_photo() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    window.app().settings.default_zoom = DefaultZoom::Double;
    window.press(Key::Z);
    let (start, preview) = check_rectangle(&mut window);
    // Not in its middle, and the grabbed point stays under the pointer.
    let from = start.lerp_inside(vec2(0.25, 0.75));
    let grabbed = from - start.min;
    let to = from + vec2(-40.0, 6.0);
    drag_to(&mut window, from, to);
    let (now, _) = check_rectangle(&mut window);
    assert_near(now.min + grabbed, to);
    assert_eq!(view(&mut window).factor(), 2.0);
    // Far beyond the edge, and out of the preview: it waits there.
    let far = pos2(preview.left() - 300.0, to.y);
    window.harness.hover_at(far);
    window.harness.run_steps(1);
    let (now, _) = check_rectangle(&mut window);
    assert!((now.left() - preview.left()).abs() < 0.5);
    window.harness.hover_at(far + vec2(250.0, 0.0));
    window.harness.run_steps(1);
    assert_near(check_rectangle(&mut window).0.min, now.min);
    window.harness.hover_at(from);
    window.harness.run_steps(1);
    assert_near(check_rectangle(&mut window).0.min, start.min);
    pointer(&window, from, false);
    // It is let go.
    window.harness.hover_at(from + vec2(30.0, 0.0));
    window.harness.run_steps(2);
    assert_near(check_rectangle(&mut window).0.min, start.min);
}

#[test]
fn a_press_elsewhere_in_the_preview_brings_the_rectangle_there() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let whole = view(&mut window);
    window.app().settings.default_zoom = DefaultZoom::Quadruple;
    // At fit there is nothing to move.
    let area = window.harness.get_by_label("Preview").rect();
    let at = area.lerp_inside(vec2(0.3, 0.4));
    click_at(&mut window, at);
    assert_eq!(view(&mut window), whole);
    window.press(Key::Z);
    window.harness.run_steps(8);
    window.harness.hover_at(at);
    pointer(&window, at, true);
    let (rect, _) = check_rectangle(&mut window);
    assert_near(rect.center(), at);
    window.harness.hover_at(at + vec2(25.0, 5.0));
    window.harness.run_steps(1);
    let (rect, _) = check_rectangle(&mut window);
    assert_near(rect.center(), at + vec2(25.0, 5.0));
    pointer(&window, at + vec2(25.0, 5.0), false);
    window.harness.run_steps(2);
    assert_eq!(view(&mut window).factor(), 4.0);
}

#[test]
fn another_photo_ends_the_drag_and_nothing_else_changes() {
    let fixture = large();
    let mut config = fixture.window_config();
    config.settings.keeps_zoom = true;
    let mut window = Window::new(config, vec2(1000.0, 500.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (3, 3));
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    settled(&mut window);
    window.press(Key::Z);
    let (start, before) = check_rectangle(&mut window);
    let from = start.center();
    drag_to(&mut window, from, from + vec2(-20.0, 60.0));
    let (moved, _) = check_rectangle(&mut window);
    assert!(moved.left() < start.left());
    let after = window.harness.get_by_label("Preview").rect();
    assert_eq!(after, before, "the panel did not scroll");
    window.press(Key::ArrowRight);
    settled(&mut window);
    let (next, _) = check_rectangle(&mut window);
    window.harness.hover_at(from);
    window.harness.run_steps(2);
    assert_eq!(check_rectangle(&mut window).0, next);
    pointer(&window, from, false);
    window.harness.run_steps(2);
    assert_eq!(check_rectangle(&mut window).0, next);
    assert_eq!(window.selected(), ["b"]);
    for name in ["a", "b", "c"] {
        assert_eq!(window.rating(name), None);
    }
}

#[test]
fn a_small_rectangle_stays_inside_and_can_be_grabbed() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    let corner = view(&mut window).rect().lerp_inside(vec2(0.001, 0.999));
    window.harness.hover_at(corner);
    for _ in 0..12 {
        notch(&mut window, 1.0);
    }
    assert_eq!(view(&mut window).factor(), 8.0);
    let (rect, preview) = check_rectangle(&mut window);
    assert_eq!(rect.width(), 14.0);
    assert!(preview.expand(0.1).contains_rect(rect), "{rect:?}");
    let from = rect.center();
    drag_to(&mut window, from, from + vec2(50.0, -20.0));
    let (moved, _) = check_rectangle(&mut window);
    assert!(moved.left() > rect.left() + 35.0 && moved.top() < rect.top() - 5.0);
    pointer(&window, from + vec2(50.0, -20.0), false);
}

#[test]
fn a_press_that_closes_a_menu_does_not_move_the_photo() {
    let fixture = large();
    let mut window = opened(&fixture, 3);
    window.press(Key::Z);
    window.harness.run_steps(8);
    let before = view(&mut window);
    let at = window.harness.get_by_label("Preview").rect();
    let at = at.lerp_inside(vec2(0.1, 0.5));
    let menus = window.harness.query_all_by_role(Role::ComboBox);
    menus.last().expect("a menu").click();
    window.harness.run_steps(4);
    assert!(Popup::is_any_open(&window.harness.ctx));
    click_at(&mut window, at);
    assert!(!Popup::is_any_open(&window.harness.ctx));
    assert_eq!(view(&mut window), before);
    click_at(&mut window, at);
    assert_ne!(view(&mut window), before);
}
