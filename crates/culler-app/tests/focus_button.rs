//! The button in the toolbar that marks where the camera focused.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_core::{Filter, Section, Value};
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{Key, Modifiers, Rect, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const EOS: &str = "Canon EOS R5";
const BUTTON: &str = "Focus point";
const SIZE: (u32, u32) = (900, 600);
/// Left of the middle and below it.
const AREA: (i16, i16, i16, i16) = (120, 90, -200, -100);

fn photo(areas: &[(i16, i16, i16, i16)]) -> Vec<u8> {
    // A sky over hills, without anything as green as the mark.
    let image = RgbImage::from_fn(SIZE.0, SIZE.1, |x, y| {
        let hill = 380.0 + 60.0 * (x as f32 / 110.0).sin();
        match y as f32 > hill {
            true => Rgb([70, 80, 60]),
            false => Rgb([120, 140, 170 + (y / 8) as u8]),
        }
    });
    jpeg(&image, Some(focus_exif(EOS, 1, SIZE, areas)))
}

/// `a` and `b` have a focus point, `c` has none.
fn three() -> Fixture {
    let fixture = Fixture::new();
    for (name, areas) in [("a", &[AREA][..]), ("b", &[AREA]), ("c", &[])] {
        fixture.write(&format!("{name}.jpg"), photo(areas));
    }
    fixture
}

fn opened(fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
    let mut window = Window::new(fixture.window_config(), vec2(size.0, size.1), scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        let ids: Vec<_> = app.library.photos().iter().map(|photo| photo.id).collect();
        ids.len() == 3 && ids.iter().all(|&id| app.library.has_metadata_answer(id))
    });
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_ok();
    window
}

fn is_on(window: &Window) -> bool {
    let node = window.harness.get_by_label(BUTTON);
    node.accesskit_node().toggled() == Some(Toggled::True)
}

/// How many pixels within `area` have the green of the mark.
fn green(window: &mut Window, area: Rect) -> usize {
    let image = window.harness.render().unwrap();
    let pixels = image.enumerate_pixels().filter(|(x, y, pixel)| {
        let [r, g, b, _] = pixel.0;
        let is_green = g > 200 && (90..190).contains(&r) && b < 140;
        area.contains(eframe::egui::pos2(*x as f32, *y as f32)) && is_green
    });
    pixels.count()
}

/// Every control in the row of the button, with its place, from the left.
fn toolbar(window: &Window) -> Vec<(String, Rect)> {
    let row = window.harness.get_by_label(BUTTON).rect().y_range();
    let nodes = [Role::CheckBox, Role::Button, Role::ComboBox]
        .into_iter()
        .flat_map(|role| window.harness.query_all_by_role(role));
    let mut nodes: Vec<_> = nodes
        .filter(|node| node.rect().y_range().intersects(row))
        .map(|node| {
            let label = node.accesskit_node().label().unwrap_or_default();
            // The numbers follow the filter.
            let name = label.split(" (").next().unwrap().to_owned();
            (name, node.rect())
        })
        .collect();
    nodes.sort_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
    nodes
}

#[test]
fn a_click_marks_the_focus_on_the_thumbnails_and_in_the_preview() {
    let fixture = three();
    let mut window = opened(&fixture, (1440.0, 900.0), 1.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.harness.run_steps(5);
    let width = window.app().settings.details_width;
    let preview = Rect::from_min_max([1440.0 - width, 80.0].into(), [1440.0, 900.0].into());
    let other = window.cell("b.jpg").rect();
    assert!(!is_on(&window));
    assert_eq!(green(&mut window, preview) + green(&mut window, other), 0);
    window.click(BUTTON);
    assert!(is_on(&window));
    assert!(green(&mut window, preview) > 20);
    assert!(green(&mut window, other) > 20);
    window.click(BUTTON);
    assert!(!is_on(&window));
    assert_eq!(green(&mut window, preview) + green(&mut window, other), 0);
}

#[test]
fn it_is_the_same_switch_as_the_key_and_the_button_of_the_loupe() {
    let fixture = three();
    let mut window = opened(&fixture, (1440.0, 900.0), 1.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::A);
    assert!(is_on(&window));
    window.press(Key::A);
    assert!(!is_on(&window));
    window.click(BUTTON);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert!(is_on(&window));
    window.click("Focus");
    assert!(!is_on(&window));
    window.click(BUTTON);
    assert!(is_on(&window));
    assert_eq!(window.app().mode, Mode::Loupe);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Grid);
    assert!(is_on(&window));
}

#[test]
fn a_click_changes_nothing_else_and_leaves_the_keys_to_the_photos() {
    let fixture = three();
    let mut window = opened(&fixture, (1440.0, 900.0), 1.0);
    window.filter_by(&[(Section::Edits, Value::NotEdited)]);
    let filter = window.app().filter.clone();
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("b.jpg", Modifiers::SHIFT);
    window.click(BUTTON);
    assert_eq!(window.selected(), ["a", "b"]);
    assert_eq!(window.app().filter, filter);
    assert_eq!(window.rating("a").or(window.rating("b")), None);
    assert_eq!(window.app().library.pending_saves(), 0);
    // It would press the button once more if that had the keyboard.
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert!(is_on(&window));
    window.press(Key::Space);
    window.press(Key::Num3);
    assert_eq!(window.rating("b"), Some(Rating::Stars(3)));
    assert!(is_on(&window));
}

#[test]
fn the_click_that_closes_a_menu_does_not_switch_it() {
    let fixture = three();
    let mut window = opened(&fixture, (1440.0, 900.0), 1.0);
    window.right_click("a.jpg");
    window.harness.get_by_label(BUTTON).click();
    window.harness.run();
    assert!(!is_on(&window));
    window.click(BUTTON);
    assert!(is_on(&window));
}

#[test]
fn a_photo_without_a_focus_point_says_so() {
    let fixture = three();
    let mut window = opened(&fixture, (1440.0, 900.0), 1.0);
    window.click_cell("c.jpg", Modifiers::NONE);
    window.click(BUTTON);
    window.until_text("No focus point known for this photo");
}

#[test]
fn nothing_in_the_row_moves_or_overlaps() {
    let fixture = three();
    fixture.write("a.xmp", sidecar(r#"xmp:Label="To print""#));
    fixture.write("b.xmp", sidecar(r#"xmp:Label="Client""#));
    for width in [900.0, 1440.0] {
        let mut window = opened(&fixture, (width, 600.0), 1.0);
        window.press(Key::ArrowRight);
        let plain = toolbar(&window);
        let place = |all: &[(String, Rect)], name: &str| {
            let found = all.iter().find(|(other, _)| other == name);
            found.unwrap_or_else(|| panic!("no {name}: {all:?}")).1
        };
        // The next one is close to it, and the search has the same size.
        let button = place(&plain, BUTTON);
        let at = plain.iter().position(|(name, _)| name == BUTTON).unwrap();
        assert!(plain[at + 1].1.left() - button.right() < 3.0);
        assert_eq!(button.size(), place(&plain, "Find photos by name").size());
        let check = |window: &mut Window, what: &str| {
            for _ in 0..2 {
                window.click(BUTTON);
                let now = toolbar(window);
                for pair in now.windows(2) {
                    let is_apart = pair[0].1.right() <= pair[1].1.left() + 0.1;
                    assert!(is_apart, "{what} at {width}: {pair:?}");
                }
                assert!(now.last().unwrap().1.right() <= width);
                for (name, before) in &plain {
                    // This one gets wider with its number.
                    if !name.starts_with("More filters") {
                        assert_eq!(place(&now, name), *before, "{name}, {what} at {width}");
                    }
                }
            }
        };
        check(&mut window, "as it was");
        window.filter_by(&[
            (Section::Edits, Value::NotEdited),
            (Section::Orientation, Value::Landscape),
        ]);
        window.harness.run();
        assert_eq!(toolbar(&window).len(), plain.len() + 1, "to clear it");
        check(&mut window, "with a filter");
        // Open already if the last window had time to save that.
        if !window.app().shows_more_filters() {
            window.click("More filters, 2 checked");
        }
        assert!(window.app().shows_more_filters());
        check(&mut window, "with the section");
        window.app().filter = Filter::default();
        window.harness.run();
        check(&mut window, "with the section only");
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_button() {
    let folder = std::path::PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    let fixture = three();
    for size in [(900.0, 600.0), (1440.0, 900.0)] {
        for scale in [1.0, 2.0] {
            let mut window = opened(&fixture, size, scale);
            window.click_cell("a.jpg", Modifiers::NONE);
            window.filter_by(&[(Section::Edits, Value::NotEdited)]);
            for state in ["off", "on"] {
                if state == "on" {
                    window.click(BUTTON);
                }
                window
                    .harness
                    .hover_at([size.0 / 2.0, size.1 - 60.0].into());
                window.harness.run_ok();
                let image = window.harness.render().unwrap();
                let name = format!("focus-button-{}-{scale}x-{state}.png", size.0);
                image.save(folder.join(name)).unwrap();
            }
        }
    }
}
