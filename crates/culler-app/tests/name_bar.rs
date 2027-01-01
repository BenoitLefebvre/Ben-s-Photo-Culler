//! The black bar with the icon and the name of the app.

mod support;
#[path = "support/window.rs"]
mod window;

use std::collections::HashSet;

use culler_app::app::{Mode, TITLE};
use culler_app::title_bar::{DoubleClick, TitleBar};
use eframe::App;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Color32, Event, Key, Modifiers, Options, PointerButton, Pos2, RawInput, Rect, Shape,
    TextFormat, TextureId, ViewportCommand, pos2, vec2,
};
use egui_kittest::kittest::Queryable;
use support::*;
use window::Window;

/// As high as that of the user's other app.
const HEIGHT: f32 = 52.0;
const SHORTCUTS: &str = "Keyboard shortcuts (?)";
const VERSION: &str = short(concat!("Version ", env!("CARGO_PKG_VERSION")));

/// Without a third number that is zero.
const fn short(version: &str) -> &str {
    match version.as_bytes() {
        [start @ .., b'.', b'0'] => version.split_at(start.len()).0,
        _ => version,
    }
}

fn photos() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg"])
}

fn opened(fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
    let mut window = Window::new(fixture.window_config(), vec2(size.0, size.1), scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (2, 2));
    window.harness.run();
    window
}

/// Everything painted in the last frame.
fn painted(window: &Window) -> Vec<Shape> {
    fn add(shape: &Shape, all: &mut Vec<Shape>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| add(shape, all)),
            shape => all.push(shape.clone()),
        }
    }
    let mut all = Vec::new();
    for clipped in &window.harness.output().shapes {
        add(&clipped.shape, &mut all);
    }
    all
}

/// The black bars across the whole window.
fn black_bars(window: &Window, width: f32) -> Vec<Rect> {
    let shapes = painted(window).into_iter();
    shapes
        .filter_map(|shape| match shape {
            Shape::Rect(rect) if rect.fill == Color32::BLACK && rect.rect.width() == width => {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect()
}

/// Where the icon is drawn and from which texture.
fn icon(window: &Window) -> (Rect, TextureId) {
    let found = painted(window).into_iter().find_map(|shape| match shape {
        Shape::Rect(rect) if rect.rect.max.y <= 2.0 * HEIGHT && rect.brush.is_some() => {
            Some((rect.rect, rect.brush.as_ref().unwrap().fill_texture_id))
        }
        _ => None,
    });
    found.expect("an icon in the bar")
}

/// How often the name is painted: more than once would make it look bold.
fn names(window: &Window) -> usize {
    let is_name = |shape: &Shape| matches!(shape, Shape::Text(it) if it.galley.text() == TITLE);
    painted(window)
        .iter()
        .filter(|shape| is_name(shape))
        .count()
}

/// Where the name of the app is painted, and how.
fn name(window: &Window) -> Option<(Rect, TextFormat)> {
    painted(window).into_iter().find_map(|shape| match shape {
        Shape::Text(text) if text.galley.text() == TITLE => {
            let place = Rect::from_min_size(text.pos, text.galley.size());
            Some((place, text.galley.job.sections[0].format.clone()))
        }
        _ => None,
    })
}

fn check_the_bar(window: &Window, width: f32) {
    let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, HEIGHT));
    assert_eq!(black_bars(window, width), [bar]);

    let (icon, _) = icon(window);
    assert_eq!(
        icon,
        Rect::from_min_size(pos2(23.0, 13.0), vec2(26.0, 26.0))
    );

    let (name, format) = name(window).expect("the name is painted");
    assert_eq!(name.left(), 64.0);
    assert!((name.center().y - HEIGHT / 2.0).abs() <= 1.0, "{name:?}");
    assert_eq!(format.font_id.size, 18.0);
    assert_eq!(format.color, Color32::WHITE);
    assert_eq!(names(window), 1);

    // The toolbar is directly below.
    let button = window.harness.get_by_label("Hide the details").rect();
    assert!(button.top() >= HEIGHT && button.top() < 68.0, "{button:?}");
}

#[test]
fn the_name_is_above_the_toolbar_in_the_grid_and_in_the_loupe() {
    let fixture = photos();
    let mut window = opened(&fixture, (1200.0, 800.0), 1.0);
    check_the_bar(&window, 1200.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    check_the_bar(&window, 1200.0);
}

#[test]
fn a_screen_reader_finds_the_name_in_the_bar() {
    let fixture = photos();
    let window = opened(&fixture, (900.0, 600.0), 1.0);
    let found = window.harness.get_by_label(TITLE).rect();
    assert!(found.bottom() <= HEIGHT, "{found:?}");
}

#[test]
fn full_screen_has_no_name_bar() {
    let fixture = photos();
    let mut window = opened(&fixture, (1200.0, 800.0), 1.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    assert!(name(&window).is_none());
    assert!(window.harness.query_by_label(TITLE).is_none());
    let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, HEIGHT));
    assert!(!black_bars(&window, 1200.0).contains(&bar));
}

#[test]
fn the_smallest_window_keeps_the_bar_and_every_toolbar_button() {
    let fixture = photos();
    let window = opened(&fixture, (900.0, 600.0), 1.0);
    check_the_bar(&window, 900.0);
    let inside = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
    let roles = [Role::CheckBox, Role::Button, Role::ComboBox];
    let buttons = roles
        .into_iter()
        .flat_map(|role| window.harness.query_all_by_role(role));
    let mut in_toolbar = 0;
    for button in buttons {
        let rect = button.rect();
        if rect.top() >= HEIGHT && rect.top() < 68.0 {
            in_toolbar += 1;
            assert!(inside.contains_rect(rect), "{rect:?}");
        }
    }
    assert!(in_toolbar >= 19, "{in_toolbar}");
}

#[test]
fn the_icon_is_one_texture_of_the_size_on_screen() {
    let fixture = photos();
    for scale in [1.0, 2.0] {
        let mut window = opened(&fixture, (900.0, 600.0), scale);
        let (_, first) = icon(&window);
        window.harness.run_steps(5);
        assert_eq!(icon(&window).1, first, "not loaded again");
        let textures = window.harness.ctx.tex_manager();
        let size = textures.read().meta(first).map(|meta| meta.resolution);
        let pixels = (26.0 * scale) as usize;
        assert_eq!(size, Some([pixels, pixels]));
    }
}

/// As macOS has it: with its three buttons.
fn with_buttons() -> TitleBar {
    TitleBar {
        buttons_end: 79.0,
        ..TitleBar::default()
    }
}

/// What the window is told in the next frame after `at` is pressed or let go.
fn told(window: &mut Window, at: Pos2, pressed: bool) -> Vec<ViewportCommand> {
    window.harness.event(Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    commands(window)
}

fn commands(window: &mut Window) -> Vec<ViewportCommand> {
    window.harness.step();
    let output = window.harness.output();
    let commands = output.viewport_output.values();
    commands
        .flat_map(|viewport| viewport.commands.clone())
        .collect()
}

/// Presses at `at` and moves away with the button down.
fn pull(window: &mut Window, at: Pos2) -> Vec<ViewportCommand> {
    window.harness.hover_at(at);
    let mut all = commands(window);
    all.extend(told(window, at, true));
    for step in 1..=4 {
        window.harness.hover_at(at + vec2(8.0, 5.0) * step as f32);
        all.extend(commands(window));
    }
    // macOS says nothing more of this press, and the app lets egui know.
    let mut raw = RawInput::default();
    let ctx = window.harness.ctx.clone();
    window.app().raw_input_hook(&ctx, &mut raw);
    let is_over = !raw.events.is_empty();
    assert_eq!(is_over, all.contains(&ViewportCommand::StartDrag));
    all.extend(told(window, at + vec2(32.0, 20.0), false));
    window.harness.run_steps(40);
    all
}

fn double_click_at(window: &mut Window, at: Pos2) -> Vec<ViewportCommand> {
    window.harness.run_steps(40);
    window.harness.hover_at(at);
    let mut all = commands(window);
    for pressed in [true, false, true, false] {
        all.extend(told(window, at, pressed));
    }
    window.harness.run_steps(40);
    all
}

fn has_sheet(window: &Window) -> bool {
    window
        .harness
        .query_by_label("Keyboard shortcuts")
        .is_some()
}

/// Places that all belong to the empty part of the bar.
fn empty_places(window: &Window) -> [Pos2; 3] {
    [
        icon(window).0.center(),
        name(window).unwrap().0.center(),
        pos2(500.0, 1.0),
    ]
}

#[test]
fn the_icon_is_right_after_the_buttons_of_the_window_and_at_the_edge_without_them() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    window.app().title_bar = with_buttons();
    window.harness.run_steps(2);
    let (place, _) = icon(&window);
    assert_eq!(place.left(), 94.0);
    assert_eq!(place.center().y, HEIGHT / 2.0);
    let (name, _) = name(&window).unwrap();
    assert_eq!(name.left(), 135.0);
    let button = window.harness.get_by_label(SHORTCUTS).rect();
    assert!(button.left() > name.right() + 100.0);
    // As when the window is in full screen.
    window.app().title_bar = TitleBar {
        is_full_screen: true,
        covers: 60.0,
        ..TitleBar::default()
    };
    window.harness.run_steps(2);
    check_the_bar(&window, 900.0);
}

#[test]
fn the_bar_stays_as_large_as_the_buttons_of_the_system_when_egui_is_zoomed() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    for factor in [0.5, 1.5, 5.0] {
        window.app().title_bar = with_buttons().at_zoom(factor);
        window.harness.run_steps(2);
        // egui rounds to whole pixels.
        let bar = black_bars(&window, 900.0)[0];
        assert!((bar.height() - HEIGHT / factor).abs() <= 0.5, "{bar:?}");
        let near = |is: f32, expected: f32| assert!((is * factor - expected).abs() < 1.0 + factor);
        let (icon, _) = icon(&window);
        near(icon.left(), 94.0);
        near(icon.height(), 26.0);
        near(icon.center().y, HEIGHT / 2.0);
        let (name, _) = name(&window).unwrap();
        let button = window.harness.get_by_label(SHORTCUTS).rect();
        for place in [icon, name, button] {
            assert!(bar.contains_rect(place), "{factor}: {place:?}");
        }
    }
}

#[test]
fn the_empty_part_of_the_bar_moves_the_window_and_nothing_else_does() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    window.app().title_bar = with_buttons();
    window.harness.run_steps(2);
    for at in empty_places(&window) {
        assert_eq!(pull(&mut window, at), [ViewportCommand::StartDrag], "{at}");
    }
    let button = window.harness.get_by_label(SHORTCUTS).rect().center();
    let version = window.harness.get_by_label(VERSION).rect().center();
    for at in [button, version, pos2(500.0, 56.0), pos2(500.0, 300.0)] {
        assert_eq!(pull(&mut window, at), [], "{at}");
    }
    assert!(!has_sheet(&window));
    window.harness.get_by_label(SHORTCUTS).click();
    window.harness.run();
    assert!(has_sheet(&window));
    // The sheet has the whole window to itself.
    assert_eq!(pull(&mut window, pos2(500.0, 10.0)), []);
}

#[test]
fn a_double_click_on_the_bar_does_what_the_settings_of_the_system_say() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    // Steps are longer here than the frames of a window.
    let slow = |options: &mut Options| options.input_options.max_double_click_delay = 2.0;
    window.harness.ctx.options_mut(slow);
    let zoom = ViewportCommand::Maximized;
    for (double_click, is_zoomed, expected) in [
        (DoubleClick::Zoom, false, vec![zoom(true)]),
        (DoubleClick::Zoom, true, vec![zoom(false)]),
        (
            DoubleClick::Minimize,
            false,
            vec![ViewportCommand::Minimized(true)],
        ),
        (DoubleClick::Nothing, false, vec![]),
    ] {
        window.app().title_bar = TitleBar {
            double_click,
            is_zoomed,
            ..with_buttons()
        };
        window.harness.run_steps(2);
        for at in empty_places(&window) {
            assert_eq!(double_click_at(&mut window, at), expected, "{at}");
        }
    }
    window.app().title_bar.double_click = DoubleClick::Zoom;
    let button = window.harness.get_by_label(SHORTCUTS).rect().center();
    for at in [button, pos2(500.0, 56.0)] {
        assert_eq!(double_click_at(&mut window, at), [], "{at}");
    }
}

#[test]
fn in_full_screen_the_bar_moves_and_zooms_nothing() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    window.app().title_bar.is_full_screen = true;
    assert_eq!(pull(&mut window, pos2(500.0, 10.0)), []);
    assert_eq!(double_click_at(&mut window, pos2(500.0, 10.0)), []);
}

#[test]
fn after_the_window_was_moved_the_button_is_no_longer_down() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    let at = pos2(500.0, 10.0);
    window.harness.hover_at(at);
    told(&mut window, at, true);
    window.harness.hover_at(at + vec2(20.0, 0.0));
    assert_eq!(commands(&mut window), [ViewportCommand::StartDrag]);
    let mut raw = RawInput::default();
    let ctx = window.harness.ctx.clone();
    window.app().raw_input_hook(&ctx, &mut raw);
    window.harness.input_mut().events.extend(raw.events);
    window.harness.run_steps(2);
    assert!(!window.harness.ctx.input(|input| input.pointer.any_down()));
    // Once is enough.
    let mut raw = RawInput::default();
    window.app().raw_input_hook(&ctx, &mut raw);
    assert!(raw.events.is_empty());
}

#[test]
fn the_bar_over_the_large_photo_comes_below_that_of_the_system() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::F);
    for covers in [0.0, 56.0] {
        window.app().title_bar.covers = covers;
        window.harness.hover_at(pos2(450.0, 2.0));
        window.harness.run_steps(4);
        let controls = |window: &Window| {
            let mut all = window.harness.query_all_by_role(Role::ComboBox);
            all.next().map(|node| node.rect())
        };
        let place = controls(&window).expect("the bar is there");
        assert!(place.top() >= covers && place.top() < covers + 60.0);
        window.harness.hover_at(place.center());
        window.harness.run_steps(4);
        assert_eq!(controls(&window), Some(place));
        window.harness.hover_at(pos2(450.0, 400.0));
        window.harness.run_steps(4);
        assert_eq!(controls(&window), None);
    }
}

#[test]
fn tab_goes_past_the_bar() {
    let fixture = photos();
    let mut window = opened(&fixture, (900.0, 600.0), 1.0);
    let mut reached = HashSet::new();
    for _ in 0..80 {
        window.press(Key::Tab);
        let ctx = &window.harness.ctx;
        let Some(id) = ctx.memory(|memory| memory.focused()) else {
            continue;
        };
        reached.insert(id);
        let place = ctx.read_response(id).map(|response| response.rect);
        assert!(place.is_none_or(|place| place.top() >= HEIGHT), "{place:?}");
    }
    assert!(reached.len() > 10, "{}", reached.len());
}

#[test]
fn the_version_of_the_package_is_at_the_right_end() {
    let fixture = photos();
    let window = opened(&fixture, (900.0, 600.0), 1.0);
    let number = env!("CARGO_PKG_VERSION");
    let short = VERSION.strip_prefix("Version ").unwrap();
    assert!(number == short || number == format!("{short}.0"));
    assert!(!short.ends_with(".0") && short.contains('.'));
    let painted = painted(&window).into_iter().find_map(|shape| match shape {
        Shape::Text(text) if text.galley.text() == format!("v{short}") => {
            let format = &text.galley.job.sections[0].format;
            assert_eq!(format.color, Color32::WHITE.gamma_multiply(0.8));
            assert_eq!(format.font_id.size, 14.0);
            Some(Rect::from_min_size(text.pos, text.galley.size()))
        }
        _ => None,
    });
    let version = painted.expect("the version is painted");
    let pressed = window.harness.get_by_role_and_label(Role::Button, VERSION);
    assert!(pressed.rect().contains_rect(version));
    let button = window.harness.get_by_label(SHORTCUTS).rect();
    assert!(button.right() < pressed.rect().left() && version.right() == 880.0);
    assert!(version.left() - button.right() < 14.0 && button.height() == 30.0);
    assert!((version.center().y - HEIGHT / 2.0).abs() <= 1.0);
}

/// To look at: `CULLER_FRAMES=<folder> cargo test -p culler-app --test name_bar -- --ignored`
#[test]
#[ignore = "draws frames into a folder"]
fn frames_of_the_name_bar() {
    let folder =
        PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set"));
    fs::create_dir_all(&folder).unwrap();
    let fixture = photos();
    for (width, height) in [(900.0, 600.0), (1440.0, 900.0)] {
        for scale in [1.0, 2.0] {
            let mut window = opened(&fixture, (width, height), scale);
            window.app().title_bar = with_buttons();
            window.click_cell("a.jpg", Modifiers::NONE);
            for view in ["grid", "loupe"] {
                if view == "loupe" {
                    window.press(Key::Space);
                }
                std::thread::sleep(Duration::from_millis(1500));
                window.harness.run_ok();
                let image = window.harness.render().unwrap();
                let name = format!("{view}-{width}x{height}-{scale}x.png");
                image.save(folder.join(name)).unwrap();
            }
        }
    }
}
