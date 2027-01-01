//! The buttons in the toolbar for how photos are shown.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_core::{Section, Value};
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{Key, Modifiers, Rect, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const FOCUS: &str = "Focus point";
const WARNINGS: &str = "Exposure warnings";
const LOOK: &str = "Original look";
const MENU: &str = "More ways to show the photos";
/// In the menu.
const MARK: &str = "Mark pure white and pure black W";
const WITHOUT: &str = "Show without edits O";

fn opened(width: f32) -> (Fixture, Window) {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    let mut window = Window::new(fixture.window_config(), vec2(width, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (3, 3));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    (fixture, window)
}

#[track_caller]
fn is_on(window: &Window, name: &str) -> bool {
    let node = window.harness.get_by_label(name);
    node.accesskit_node().toggled() == Some(Toggled::True)
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

/// The row with the button, from the left.
fn row(window: &Window) -> Vec<(String, Rect)> {
    let line = window.harness.get_by_label(FOCUS).rect().y_range();
    let roles = [Role::CheckBox, Role::Button, Role::ComboBox].into_iter();
    let nodes = roles.flat_map(|role| window.harness.query_all_by_role(role));
    let mut nodes: Vec<_> = nodes
        .filter(|node| node.rect().y_range().intersects(line))
        .map(|node| {
            let label = node.accesskit_node().label().unwrap_or_default();
            (label.to_owned(), node.rect())
        })
        .collect();
    nodes.sort_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
    nodes
}

#[test]
fn they_are_one_group_beside_the_search_in_every_window() {
    for (width, group) in [
        (900.0, &[FOCUS, MENU][..]),
        (999.0, &[FOCUS, MENU]),
        (1000.0, &[FOCUS, WARNINGS, LOOK]),
        (1440.0, &[FOCUS, WARNINGS, LOOK]),
    ] {
        let (_fixture, window) = opened(width);
        let row = row(&window);
        let at = row.iter().position(|(name, _)| name == FOCUS).unwrap();
        let names: Vec<_> = row[at..].iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names[..group.len()], *group, "at {width}");
        assert_eq!(names[group.len()], "Find photos by name (Cmd+F)");
        for pair in row[at..at + group.len()].windows(2) {
            let gap = pair[1].1.left() - pair[0].1.right();
            assert!((0.0..3.0).contains(&gap), "{pair:?}");
        }
    }
}

#[test]
fn they_are_the_same_switches_as_the_keys_and_the_loupe() {
    let (_fixture, mut window) = opened(1440.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    for (button, key, in_loupe) in [
        (FOCUS, Key::A, "Focus"),
        (WARNINGS, Key::W, "Warnings"),
        (LOOK, Key::O, "Original"),
    ] {
        assert!(!is_on(&window, button), "{button}");
        window.press(key);
        assert!(is_on(&window, button), "{button}");
        window.click(button);
        assert!(!is_on(&window, button), "{button}");
        window.click(button);
        window.press(Key::Space);
        assert_eq!(window.app().mode, Mode::Loupe);
        assert!(is_on(&window, button) && is_on(&window, in_loupe));
        window.click(button);
        assert!(!is_on(&window, button) && !is_on(&window, in_loupe));
        window.click(in_loupe);
        assert!(is_on(&window, button));
        window.press(Key::Space);
        window.press(key);
        assert!(!is_on(&window, button));
    }
}

#[test]
fn in_a_narrow_window_the_menu_has_the_last_two_and_shows_when_one_is_on() {
    let (_fixture, mut window) = opened(900.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    assert!(!has(&window, WARNINGS) && !has(&window, LOOK));
    for (item, key) in [(MARK, Key::W), (WITHOUT, Key::O)] {
        assert!(!is_on(&window, MENU));
        window.press(key);
        assert!(is_on(&window, MENU), "{item}");
        window.click(MENU);
        assert!(is_on(&window, item));
        window.click(item);
        assert!(!has(&window, item), "the menu closes");
        assert!(!is_on(&window, MENU));
        window.click(MENU);
        window.click(item);
        assert!(is_on(&window, MENU));
        window.press(key);
    }
    // No key is for the photos while the menu is open.
    window.click(MENU);
    window.press(Key::Num3);
    window.press(Key::Escape);
    assert_eq!(window.rating("a"), None);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
}

#[test]
fn a_click_changes_nothing_else_and_nothing_moves() {
    for width in [900.0, 1000.0, 1440.0] {
        let (_fixture, mut window) = opened(width);
        window.filter_by(&[(Section::Edits, Value::NotEdited)]);
        window.click_cell("a.jpg", Modifiers::NONE);
        window.press_with(Modifiers::SHIFT, Key::ArrowRight);
        window.harness.run();
        let before = row(&window);
        for button in [FOCUS, WARNINGS, LOOK] {
            for _ in 0..2 {
                match button {
                    WARNINGS if width < 1000.0 => {
                        window.click(MENU);
                        window.click(MARK);
                    }
                    LOOK if width < 1000.0 => {
                        window.click(MENU);
                        window.click(WITHOUT);
                    }
                    _ => window.click(button),
                }
                window.harness.run();
                assert_eq!(row(&window), before, "{button} at {width}");
                assert_eq!(window.selected(), ["a", "b"], "{button} at {width}");
            }
            // It would press the button if that had the keyboard.
            window.press(Key::Space);
            assert_eq!(window.app().mode, Mode::Loupe);
            window.press(Key::Space);
            assert_eq!(window.app().filter.count(), 1);
        }
        assert_eq!(window.app().library.pending_saves(), 0);
    }
}

#[test]
fn the_click_that_closes_a_menu_switches_nothing() {
    let (_fixture, mut window) = opened(1440.0);
    for button in [FOCUS, WARNINGS, LOOK] {
        window.right_click("a.jpg");
        window.harness.get_by_label(button).click();
        window.harness.run();
        assert!(!is_on(&window, button), "{button}");
    }
}

/// Drawn hills under a sky with a burnt out sun, all a little different.
fn drawing(number: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(900, 600, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let hill = 380.0 + 70.0 * ((x + number as f32 * 90.0) / 130.0).sin();
        let sun = (x - 200.0 - number as f32 * 23.0).hypot(y - 130.0);
        match (y > hill, sun < 60.0) {
            (true, _) if y > 560.0 => Rgb([0, 0, 0]),
            (true, _) => Rgb([60, 80 + (number * 3) as u8, 50]),
            (_, true) => Rgb([255, 255, 255]),
            _ => Rgb([120, 145, 180 + (y / 9.0) as u8]),
        }
    });
    let area = (120, 90, -200 + number as i16 * 12, -100);
    jpeg(
        &image,
        Some(focus_exif("Canon EOS R5", 1, (900, 600), &[area])),
    )
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_interface() {
    let folder = std::path::PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    let fixture = Fixture::new();
    for number in 0..24 {
        let name = format!("DSC_{:04}", 1200 + number);
        fixture.write(&format!("{name}.jpg"), drawing(number));
        let keywords = [format!("Place {}", number % 16), "Hills".to_owned()];
        let keywords = keywords.each_ref().map(String::as_str);
        fixture.write(&format!("{name}.xmp"), about(&keywords, ""));
    }
    for size in [(900.0, 600.0), (1440.0, 900.0)] {
        for scale in [1.0, 2.0] {
            let mut config = fixture.window_config();
            config.settings = Default::default();
            let mut window = Window::new(config, vec2(size.0, size.1), scale);
            window.app().open(fixture.folder.path().to_owned());
            window.until("the photos", |app| app.library.progress() == (24, 24));
            std::thread::sleep(Duration::from_millis(350));
            window.click_cell("DSC_1200.jpg", Modifiers::NONE);
            let save = |window: &mut Window, what: &str| {
                window
                    .harness
                    .hover_at([size.0 / 2.0, size.1 - 60.0].into());
                window.harness.run_steps(40);
                let image = window.harness.render().unwrap();
                let name = format!("interface-{}-{scale}x-{what}.png", size.0);
                image.save(folder.join(name)).unwrap();
            };
            window.app().settings.folds_more_filters = true;
            save(&mut window, "1-closed");
            window.app().settings.folds_more_filters = false;
            save(&mut window, "2-open");
            window.app().settings.filter_columns =
                vec!["Keywords".into(), "Camera".into(), "File type".into()];
            window.filter_by(&[(Section::Edits, Value::NotEdited)]);
            for key in [Key::A, Key::W, Key::O] {
                window.press(key);
            }
            save(&mut window, "3-keywords-all-on");
            if size.0 < 1000.0 {
                window.click(MENU);
                save(&mut window, "4-menu");
                window.press(Key::Escape);
            }
            window.press(Key::P);
            save(&mut window, "5-panels-hidden");
        }
    }
}
