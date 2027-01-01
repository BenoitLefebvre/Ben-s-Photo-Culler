//! The button for a newer version, and the menu of the version number.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::Mutex;

use culler_app::app::{Config, Mode};
use culler_app::quit::Quit;
use culler_app::title_bar::TitleBar;
use culler_app::ui_zoom::UiZoom;
use culler_app::update::Answered;
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{
    Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect, Shape, ViewportCommand, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

/// As the app shows them.
const VERSION: &str = short(concat!("Version ", env!("CARGO_PKG_VERSION")));
const OWN: &str = short(concat!("v", env!("CARGO_PKG_VERSION")));
const SHORTCUTS: &str = "Keyboard shortcuts (?)";
const UPDATE: &str = "Update to v900";
const CHECKBOX: &str = "Check for updates when the app opens";
const NOW: &str = "Check now";
const LATEST: &str = "You have the latest version.";
const AVAILABLE: &str = "v900 is available.";
const FAILED: &str = "Could not check for updates.";
const PAGE: &str = "https://github.com/BenoitLefebvre/Ben-s-Photo-Culler/releases/tag/v900";

/// Without a third number that is zero.
const fn short(version: &str) -> &str {
    match version.as_bytes() {
        [start @ .., b'.', b'0'] => version.split_at(start.len()).0,
        _ => version,
    }
}

fn answer(tag: &str) -> Option<Vec<u8>> {
    let page = PAGE.replace("v900", tag);
    Some(format!(r#"{{"tag_name": "{tag}", "html_url": "{page}"}}"#).into_bytes())
}

/// Stands in for GitHub and for the browser.
#[derive(Clone, Default)]
struct World {
    waiting: Arc<Mutex<Vec<Answered>>>,
    opened: Arc<Mutex<Vec<String>>>,
}

impl World {
    fn config(&self, fixture: &Fixture) -> Config {
        let mut config = fixture.window_config();
        let (waiting, opened) = (Arc::clone(&self.waiting), Arc::clone(&self.opened));
        config.fetch_release = Arc::new(move |answered| waiting.lock().unwrap().push(answered));
        config.open_page = Arc::new(move |page| opened.lock().unwrap().push(page.to_owned()));
        config
    }

    /// The app as the program starts it.
    fn launch(&self, fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
        let mut window = Window::new(self.config(fixture), vec2(SMALL.0, SMALL.1), 1.0);
        // The Mac says so before the first frame. Here it has been drawn already.
        window.app().title_bar = TitleBar {
            buttons_end: 79.0,
            ..TitleBar::default()
        }
        .at_zoom(SMALL.0 / size.0);
        // There is a limit to it, but what is drawn must not depend on that.
        window.app().ui_zoom = UiZoom::without_limit(scale);
        window.harness.set_pixels_per_point(scale);
        window.harness.step();
        window.harness.set_size(vec2(size.0, size.1));
        window.app().check_at_launch();
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (2, 2));
        window.harness.run();
        let shown = window.harness.ctx.content_rect().size();
        assert_eq!(shown, vec2(size.0, size.1));
        window
    }

    fn requests(&self) -> usize {
        self.waiting.lock().unwrap().len()
    }

    fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }

    #[track_caller]
    fn answer(&self, window: &mut Window, answer: Option<Vec<u8>>) {
        let answered = self.waiting.lock().unwrap().remove(0);
        answered(answer);
        window.harness.run();
    }
}

fn photos() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg"])
}

const SMALL: (f32, f32) = (900.0, 600.0);

/// With a newer version found at the start.
fn with_update(fixture: &Fixture) -> (World, Window) {
    let world = World::default();
    let mut window = world.launch(fixture, SMALL, 1.0);
    world.answer(&mut window, answer("v900"));
    (world, window)
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

fn is_checked(window: &Window) -> bool {
    let node = window.harness.get_by_label(CHECKBOX);
    node.accesskit_node().toggled() == Some(Toggled::True)
}

/// The places of texts that are painted, which the labels do not tell.
fn painted(window: &Window, text: &str) -> Vec<Rect> {
    fn add(shape: &Shape, text: &str, all: &mut Vec<Rect>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| add(shape, text, all)),
            Shape::Text(it) if it.galley.text() == text => {
                all.push(Rect::from_min_size(it.pos, it.galley.size()));
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    for clipped in &window.harness.output().shapes {
        add(&clipped.shape, text, &mut all);
    }
    all
}

#[test]
fn there_is_no_button_without_a_newer_version() {
    let fixture = photos();
    for other in [None, answer(OWN), answer("v0.0.1"), Some(b"?".to_vec())] {
        let world = World::default();
        let mut window = world.launch(&fixture, SMALL, 1.0);
        assert_eq!(world.requests(), 1);
        assert!(
            window
                .harness
                .query_by_label_contains("Update to")
                .is_none()
        );
        world.answer(&mut window, other);
        assert!(
            window
                .harness
                .query_by_label_contains("Update to")
                .is_none()
        );
        for text in [LATEST, FAILED, AVAILABLE] {
            assert!(!has(&window, text));
        }
    }
}

#[test]
fn a_newer_version_gets_a_button_that_opens_its_page() {
    let fixture = photos();
    let (world, mut window) = with_update(&fixture);
    let button = window.harness.get_by_role_and_label(Role::Button, UPDATE);
    let place = button.rect();
    let shortcuts = window.harness.get_by_label(SHORTCUTS).rect();
    assert!(place.right() < shortcuts.left() && shortcuts.left() - place.right() < 14.0);
    assert_eq!((place.height(), place.center().y), (30.0, 26.0));
    assert_eq!(painted(&window, UPDATE).len(), 1);
    // No window, and nothing has the keyboard.
    assert!(
        window
            .harness
            .ctx
            .memory(|memory| memory.top_modal_layer().is_none())
    );
    assert!(
        window
            .harness
            .ctx
            .memory(|memory| memory.focused().is_none())
    );
    assert!(world.opened().is_empty());
    window.click(UPDATE);
    assert_eq!(world.opened(), [PAGE]);
    assert_eq!(world.requests(), 0, "and asks for nothing");
    assert!(has(&window, UPDATE));
}

#[test]
fn a_double_click_opens_the_page_once() {
    let fixture = photos();
    let (world, mut window) = with_update(&fixture);
    window.harness.ctx.options_mut(|options| {
        options.input_options.max_double_click_delay = 2.0;
    });
    let at = window.harness.get_by_label(UPDATE).rect().center();
    window.harness.hover_at(at);
    for pressed in [true, false, true, false] {
        press(&mut window, at, pressed);
    }
    window.harness.run();
    assert_eq!(world.opened(), [PAGE]);
}

fn press(window: &mut Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

#[test]
fn keys_are_for_the_photos_while_the_button_is_there_and_after_a_click_on_it() {
    let fixture = photos();
    let (world, mut window) = with_update(&fixture);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
    window.click(UPDATE);
    window.press(Key::Num4);
    assert_eq!(window.rating("a"), Some(Rating::Stars(4)));
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert!(has(&window, UPDATE), "in the loupe too");
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    assert!(!has(&window, UPDATE));
    assert_eq!(world.opened().len(), 1);
}

#[test]
fn the_buttons_do_not_move_the_window() {
    let fixture = photos();
    let (world, mut window) = with_update(&fixture);
    for name in [UPDATE, VERSION] {
        let at = window.harness.get_by_label(name).rect().center();
        window.harness.hover_at(at);
        window.harness.step();
        press(&mut window, at, true);
        for step in 1..=4 {
            window.harness.hover_at(at + vec2(-8.0, 5.0) * step as f32);
            window.harness.step();
            let output = window.harness.output();
            let mut all = output.viewport_output.values();
            let is_moved = |it: &eframe::egui::ViewportOutput| {
                it.commands.contains(&ViewportCommand::StartDrag)
            };
            assert!(!all.any(is_moved), "{name}");
        }
        press(&mut window, at + vec2(-32.0, 20.0), false);
        window.harness.run_steps(40);
    }
    assert!(world.opened().is_empty());
    assert!(!has(&window, NOW));
}

#[test]
fn the_button_does_nothing_while_the_app_is_closing() {
    let fixture = photos();
    let (world, mut window) = with_update(&fixture);
    let at = window.harness.get_by_label(UPDATE).rect().center();
    for quit in [Quit::AskFailed, Quit::Now] {
        for name in [UPDATE, VERSION] {
            let at = window.harness.get_by_label(name).rect().center();
            window.app().quit = quit;
            window.harness.hover_at(at);
            press(&mut window, at, true);
            press(&mut window, at, false);
            assert_ne!(window.app().quit, Quit::No);
            window.harness.step();
            assert!(!has(&window, NOW));
        }
    }
    assert!(world.opened().is_empty());
    window.app().quit = Quit::No;
    window.harness.run_steps(40);
    window.harness.hover_at(at);
    press(&mut window, at, true);
    press(&mut window, at, false);
    assert_eq!(world.opened(), [PAGE]);
}

#[test]
fn the_checkbox_turns_the_check_off_and_is_remembered() {
    let fixture = photos();
    let (_, mut window) = with_update(&fixture);
    assert!(!has(&window, CHECKBOX));
    window.click(VERSION);
    assert!(is_checked(&window));
    window.click(CHECKBOX);
    assert!(!is_checked(&window), "and the menu stays open");
    assert!(!has(&window, UPDATE), "the user wants none");
    assert!(!has(&window, AVAILABLE));
    drop(window);

    let world = World::default();
    let mut window = world.launch(&fixture, SMALL, 1.0);
    assert_eq!(world.requests(), 0);
    window.click(VERSION);
    assert!(!is_checked(&window));
    assert_eq!(world.requests(), 0);
    window.click(CHECKBOX);
    assert_eq!(world.requests(), 0, "only when the app opens");
    drop(window);

    let world = World::default();
    let _window = world.launch(&fixture, SMALL, 1.0);
    assert_eq!(world.requests(), 1);
}

#[test]
fn an_answer_on_its_way_is_dropped_when_the_check_is_turned_off() {
    let fixture = photos();
    let world = World::default();
    let mut window = world.launch(&fixture, SMALL, 1.0);
    window.click(VERSION);
    window.click(CHECKBOX);
    world.answer(&mut window, answer("v900"));
    assert!(!has(&window, UPDATE) && !has(&window, AVAILABLE));
    window.click(NOW);
    world.answer(&mut window, answer("v900"));
    assert!(has(&window, UPDATE) && has(&window, AVAILABLE));
}

#[test]
fn check_now_works_when_off_and_has_three_answers() {
    let fixture = photos();
    let world = World::default();
    let mut config = world.config(&fixture);
    config.settings.check_for_updates = false;
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().check_at_launch();
    window.click(VERSION);
    for (given, text) in [
        (None, FAILED),
        (answer(OWN), LATEST),
        (answer("v900"), AVAILABLE),
    ] {
        assert_eq!(world.requests(), 0);
        window.click(NOW);
        assert_eq!(world.requests(), 1);
        assert!(has(&window, "Checking…"));
        window.click(NOW);
        assert_eq!(world.requests(), 1, "one at a time");
        world.answer(&mut window, given);
        for other in [FAILED, LATEST, AVAILABLE, "Checking…"] {
            assert_eq!(has(&window, other), other == text, "{other} for {text}");
        }
    }
    assert!(has(&window, UPDATE));
    window.press(Key::Escape);
    assert!(!has(&window, NOW));
    window.click(UPDATE);
    assert_eq!(world.opened(), [PAGE]);
}

#[test]
fn an_answer_that_was_read_is_gone_the_next_time() {
    let fixture = photos();
    let world = World::default();
    let mut window = world.launch(&fixture, SMALL, 1.0);
    world.answer(&mut window, None);
    window.click(VERSION);
    assert!(!has(&window, FAILED), "nobody asked");
    window.click(NOW);
    world.answer(&mut window, None);
    assert!(has(&window, FAILED));
    window.click(VERSION);
    assert!(!has(&window, NOW));
    window.click(VERSION);
    assert!(has(&window, NOW) && !has(&window, FAILED));
    // One that came while the menu was closed has not been read.
    window.click(NOW);
    window.click(VERSION);
    world.answer(&mut window, None);
    window.click(VERSION);
    assert!(has(&window, FAILED));
}

#[test]
fn keys_do_nothing_to_photos_while_the_menu_is_open() {
    let fixture = photos();
    let (_, mut window) = with_update(&fixture);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click(VERSION);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), None);
    window.press(Key::Escape);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
}

#[test]
fn tab_goes_past_both_buttons() {
    let fixture = photos();
    let (_, mut window) = with_update(&fixture);
    let mut reached = 0;
    for _ in 0..80 {
        window.press(Key::Tab);
        let ctx = &window.harness.ctx;
        let Some(id) = ctx.memory(|memory| memory.focused()) else {
            continue;
        };
        reached += 1;
        let place = ctx.read_response(id).map(|response| response.rect);
        assert!(place.is_none_or(|place| place.top() >= 52.0), "{place:?}");
    }
    assert!(reached > 10, "{reached}");
}

/// As on the Mac, where the bar does not grow with the rest.
#[test]
fn everything_fits_in_the_smallest_window_when_zoomed() {
    let fixture = photos();
    for zoom in [0.5, 1.0, 2.0, 5.0] {
        let world = World::default();
        let size = (900.0 / zoom, 600.0 / zoom);
        let mut window = world.launch(&fixture, size, zoom);
        // The longest there can be.
        let long = ["4294967295"; 4].join(".");
        world.answer(&mut window, answer(&format!("v{long}")));
        window.harness.run();
        let whole = Rect::from_min_size(pos2(0.0, 0.0), vec2(size.0, size.1));
        let bar = whole.with_max_y(52.0 / zoom);
        let update = format!("Update to v{long}");
        let places = [&update, SHORTCUTS, VERSION].map(|name| {
            let place = window.harness.get_by_label(name).rect();
            assert!(bar.contains_rect(place), "{zoom}: {name} {place:?}");
            place
        });
        assert!(places[0].right() < places[1].left() && places[1].right() < places[2].left());
        let title = painted(&window, culler_app::app::TITLE)[0];
        assert!(title.right() < places[0].left(), "{zoom}: {title:?}");

        let at = places[2].center();
        window.harness.hover_at(at);
        press(&mut window, at, true);
        press(&mut window, at, false);
        window.harness.run();
        let opened = window.harness.get_by_label(CHECKBOX).rect();
        assert!(
            opened.left() > places[2].right() - 300.0,
            "{zoom}: {opened:?}"
        );
        for given in [None, answer(OWN), answer("v900")] {
            window.click(NOW);
            world.answer(&mut window, given.clone());
            let text = match given {
                None => FAILED,
                Some(_) if has(&window, LATEST) => LATEST,
                Some(_) => AVAILABLE,
            };
            let menu = [CHECKBOX, NOW, text].map(|name| {
                let place = window.harness.get_by_label(name).rect();
                assert!(whole.contains_rect(place), "{zoom}: {name} {place:?}");
                assert!(
                    place.top() >= bar.bottom() - 1.0,
                    "{zoom}: {name} {place:?}"
                );
                place
            });
            assert!(!menu[1].intersects(menu[2]), "{zoom}");
            assert_eq!(menu[0], opened, "{zoom}: the menu stays where it is");
            for name in [CHECKBOX, text] {
                let lines = painted(&window, name);
                let line = lines
                    .first()
                    .unwrap_or_else(|| panic!("{zoom}: {name} is cut"));
                assert!(whole.contains_rect(*line), "{zoom}: {name} {line:?}");
                assert!(line.height() < 24.0, "{zoom}: {name} is on two lines");
            }
        }
    }
}

#[test]
fn the_version_looks_the_same_until_the_pointer_is_on_it() {
    let fixture = photos();
    let world = World::default();
    let mut window = world.launch(&fixture, SMALL, 1.0);
    let place = window.harness.get_by_label(VERSION).rect();
    let fills = |window: &Window| {
        let shapes = window.harness.output().shapes.iter();
        let is_fill = |shape: &Shape| matches!(shape, Shape::Rect(it) if it.rect == place && it.fill != Color32::TRANSPARENT);
        shapes.filter(|clipped| is_fill(&clipped.shape)).count()
    };
    let text = painted(&window, OWN);
    assert_eq!(fills(&window), 0);
    window.harness.hover_at(place.center());
    window.harness.run();
    assert_eq!(fills(&window), 1);
    assert_eq!(painted(&window, OWN), text, "it does not move");
}

/// To look at: `CULLER_FRAMES=<folder> cargo test -p culler-app --test updates -- --ignored`
#[test]
#[ignore = "draws frames into a folder"]
fn frames_of_the_button_and_the_menu() {
    let folder =
        PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set"));
    fs::create_dir_all(&folder).unwrap();
    for (zoom, density) in [(1.0, 1.0), (1.0, 2.0), (2.5, 1.0)] {
        let fixture = photos();
        let world = World::default();
        let size = (900.0 / zoom, 600.0 / zoom);
        let mut window = world.launch(&fixture, size, zoom * density);
        world.answer(&mut window, answer("v900"));
        let save = |window: &mut Window, name: &str| {
            std::thread::sleep(Duration::from_millis(500));
            window.harness.run_ok();
            let image = window.harness.render().unwrap();
            let name = format!("{name}-zoom{zoom}-{density}x.png");
            image.save(folder.join(name)).unwrap();
        };
        save(&mut window, "button");
        window.click(VERSION);
        save(&mut window, "menu");
        window.click(NOW);
        world.answer(&mut window, None);
        save(&mut window, "menu-failed");
        window.click(CHECKBOX);
        save(&mut window, "menu-off");
    }
}
