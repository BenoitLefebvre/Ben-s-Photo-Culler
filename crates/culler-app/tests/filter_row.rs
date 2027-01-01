//! The row with the stars and labels: each has its number of photos below it.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_core::{Section, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers, Rect, Shape, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const UNRATED: &str = "Show photos without a rating";
const NO_LABEL: &str = "Show photos without a label";
/// The ratings and the usual labels.
const ITEMS: usize = 13;

/// Nothing is decoded, so that a large folder is listed fast.
fn window_of(fixture: &Fixture, size: (f32, f32), scale: f32) -> (Window, Gate) {
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = Window::new(config, vec2(size.0, size.1), scale);
    window.app().open(fixture.folder.path().to_owned());
    (window, gate)
}

/// `a` has 5 stars, `b` 4 and a red label, `c` is rejected, `d` and `e` have
/// nothing, or the labels of another app.
fn five(others: bool) -> Fixture {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"]);
    let mut sidecars = vec![
        ("a", r#"xmp:Rating="5""#),
        ("b", r#"xmp:Rating="4" xmp:Label="Red""#),
        ("c", r#"xmp:Rating="-1""#),
    ];
    if others {
        sidecars.push(("d", r#"xmp:Label="To print""#));
        sidecars.push(("e", r#"xmp:Label="Client""#));
    }
    for (name, attributes) in sidecars {
        fixture.write(&format!("{name}.xmp"), sidecar(attributes));
    }
    fixture
}

fn opened(fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
    let mut window = Window::new(fixture.window_config(), vec2(size.0, size.1), scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (5, 5));
    window.until_text("Show rejected photos (1)");
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window
}

/// The controls of the row, from the left, without their numbers.
fn row(window: &Window) -> Vec<(String, Rect)> {
    let line = window.harness.get_by_label("Focus point").rect().y_range();
    let nodes = [Role::CheckBox, Role::Button, Role::ComboBox]
        .into_iter()
        .flat_map(|role| window.harness.query_all_by_role(role));
    let mut nodes: Vec<_> = nodes
        .filter(|node| node.rect().y_range().intersects(line))
        .map(|node| {
            let label = node.accesskit_node().label().unwrap_or_default();
            (label.split(" (").next().unwrap().to_owned(), node.rect())
        })
        .collect();
    nodes.sort_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
    nodes
}

/// The stars, the reject mark and the labels.
fn items(window: &Window) -> Vec<(String, Rect)> {
    let mut all = row(window);
    all.retain(|(name, _)| name.starts_with("Show ") && !name.ends_with("details"));
    all.retain(|(name, _)| !name.ends_with("folders"));
    all
}

#[track_caller]
fn item(window: &Window, name: &str) -> Rect {
    let all = items(window);
    let found = all.iter().find(|(other, _)| other == name);
    found.unwrap_or_else(|| panic!("no {name}: {all:?}")).1
}

/// Texts and where they are painted.
fn texts(window: &Window) -> Vec<(String, Rect)> {
    fn add(shape: &Shape, all: &mut Vec<(String, Rect)>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| add(shape, all)),
            Shape::Text(text) if !text.galley.text().is_empty() => {
                let place = text.galley.rect.translate(text.pos.to_vec2());
                all.push((text.galley.text().to_owned(), place));
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    for clipped in &window.harness.output().shapes {
        add(&clipped.shape, &mut all);
    }
    all
}

/// The number below an item. It has to be in the middle and within the item.
#[track_caller]
fn number(window: &Window, name: &str) -> String {
    let item = item(window, name);
    let texts = texts(window).into_iter();
    let mut found = texts.filter(|(_, place)| {
        item.contains(place.center()) && place.center().y > item.center().y + 4.0
    });
    let (text, place) = found
        .next()
        .unwrap_or_else(|| panic!("nothing below {name}"));
    assert!(found.next().is_none());
    assert!((place.center().x - item.center().x).abs() <= 1.0, "{name}");
    assert!(
        place.left() > item.left() && place.right() < item.right(),
        "{text}"
    );
    assert!(place.bottom() <= item.bottom(), "{text}");
    text
}

#[test]
fn every_item_has_its_number_below_it_in_every_window() {
    let fixture = five(false);
    for size in [(900.0, 600.0), (1440.0, 900.0)] {
        let window = opened(&fixture, size, 1.0);
        let items = items(&window);
        assert_eq!(items.len(), ITEMS);
        let numbers: Vec<_> = items
            .iter()
            .map(|(name, _)| number(&window, name))
            .collect();
        let expected = [
            "2", "0", "0", "0", "1", "1", "1", "4", "1", "0", "0", "0", "0",
        ];
        assert_eq!(numbers, expected, "at {size:?}");
        // None is beside it: only the number of a star is there.
        for (name, item) in items {
            let beside = texts(&window).into_iter().filter(|(_, place)| {
                item.contains(place.center()) && place.center().y < item.center().y + 4.0
            });
            let is_star = name.contains("star") || name == UNRATED;
            assert_eq!(beside.count(), usize::from(is_star), "{name}");
        }
    }
}

#[test]
fn the_items_are_close_together_and_all_as_wide() {
    let fixture = five(true);
    for width in [900.0, 1440.0, 2200.0] {
        let window = opened(&fixture, (width, 700.0), 1.0);
        let items = items(&window);
        assert_eq!(items.len(), ITEMS + 2);
        let first = items[0].1;
        for pair in items.windows(2) {
            let (a, b) = (pair[0].1, pair[1].1);
            assert!((a.width() - b.width()).abs() < 0.1, "{pair:?}");
            let gap = b.left() - a.right();
            let is_line = pair[1].0 == NO_LABEL;
            assert!(
                if is_line { gap < 15.0 } else { gap.abs() < 0.1 },
                "{pair:?}"
            );
        }
        assert!(first.width() <= 44.0, "{first:?}");
        let end = items.last().unwrap().1.right();
        assert!(end - first.left() < 680.0, "at {width}");
    }
}

#[test]
fn nothing_moves_whatever_the_numbers_are() {
    let fixture = Fixture::new();
    let folders = [
        (0, "0", "0"),
        (9, "9", "9"),
        (999, "999", "999"),
        (12_345, "12k", "12,345"),
    ];
    for (count, ..) in folders {
        fs::create_dir(fixture.path(&count.to_string())).unwrap();
        for number in 0..count {
            fs::write(
                fixture.path(&format!("{count}/{number:05}.jpg")),
                b"no photo",
            )
            .unwrap();
        }
    }
    for width in [900.0, 1440.0] {
        let (mut window, _gate) = window_of(&fixture, (width, 600.0), 1.0);
        window.harness.run();
        let before = row(&window);
        for (count, narrow, wide) in folders {
            window.app().go_to(fixture.path(&count.to_string()));
            window.until("the photos", |app| {
                app.library.is_listed() && app.selection.visible().len() == count
            });
            window.harness.run();
            let expected = if width < 1000.0 { narrow } else { wide };
            for name in [UNRATED, NO_LABEL] {
                assert_eq!(number(&window, name), expected, "at {width}");
            }
            assert_eq!(row(&window), before, "{count} at {width}");
        }
        // The whole number is always said.
        window.harness.get_by_label(&format!("{UNRATED} (12,345)"));
    }
}

#[test]
fn the_first_label_of_another_app_moves_nothing() {
    for width in [900.0, 1000.0, 1440.0] {
        let fixture = five(false);
        let window = &mut opened(&fixture, (width, 600.0), 1.0);
        let before = row(window);
        fixture.write("e.xmp", sidecar(r#"xmp:Label="Client""#));
        window.until_text("Show photos with the label Client (1)");
        window.harness.run();
        let after = row(window);
        assert_eq!(after.len(), before.len() + 1);
        for item in before {
            assert!(after.contains(&item), "{item:?} at {width}: {after:?}");
        }
    }
}

#[test]
fn a_click_on_the_number_checks_the_item_and_nothing_moves() {
    let fixture = five(false);
    for width in [900.0, 1440.0] {
        let mut window = opened(&fixture, (width, 600.0), 1.0);
        let before = items(&window);
        let at = item(&window, "Show photos with 5 stars").center_bottom() - vec2(0.0, 5.0);
        for shown in [&["a"][..], &["a", "b", "c", "d", "e"]] {
            window.harness.hover_at(at);
            window.harness.run();
            for pressed in [true, false] {
                window.harness.event(eframe::egui::Event::PointerButton {
                    pos: at,
                    button: eframe::egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            window.harness.run();
            assert_eq!(window.shown(), shown);
            assert_eq!(items(&window), before);
            // No double click.
            window.harness.run_steps(30);
        }
    }
}

#[test]
fn everything_fits_the_smallest_window_and_is_in_the_middle() {
    let fixture = five(true);
    for width in [900.0, 1000.0, 1100.0, 1200.0, 1440.0] {
        let mut window = opened(&fixture, (width, 600.0), 1.0);
        window.press(Key::A);
        window.filter_by(&[
            (Section::Edits, Value::NotEdited),
            (Section::Orientation, Value::Landscape),
            (Section::Orientation, Value::Portrait),
            (Section::Ratings, Value::Stars(5)),
        ]);
        window.harness.run();
        let row = row(&window);
        for pair in row.windows(2) {
            let is_apart = pair[0].1.right() <= pair[1].1.left() + 0.1;
            assert!(is_apart, "at {width}: {pair:?}");
        }
        assert!(row.last().unwrap().1.right() <= width);
        let middle = row[0].1.center().y;
        for (name, rect) in &row {
            assert!((rect.center().y - middle).abs() <= 0.5, "{name} {rect:?}");
        }
        // Between the name bar, which ends at 52, and the path bar.
        let below = window
            .harness
            .get_by_label("Go to the parent folder (Cmd+Up)")
            .rect()
            .top();
        assert!(
            ((middle - 52.0) - (below - 3.0 - middle)).abs() < 2.0,
            "{middle} {below}"
        );
        let height = 2.0 * (middle - 52.0);
        assert!((40.0..=45.0).contains(&height), "{height}");
    }
}

#[test]
fn the_row_is_as_high_in_the_loupe_and_while_comparing() {
    let fixture = five(false);
    let mut window = opened(&fixture, (1200.0, 700.0), 1.0);
    let places = |window: &Window| {
        [
            "Hide the details",
            "Focus point",
            "Go to the parent folder (Cmd+Up)",
        ]
        .map(|name| window.harness.get_by_label(name).rect())
    };
    let before = places(&window);
    window.press(Key::ArrowRight);
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    window.harness.run_steps(4);
    assert_eq!(places(&window), before);
    window.press(Key::C);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    window.harness.run_steps(4);
    assert_eq!(places(&window), before);
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_row() {
    let folder = std::path::PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    let small = five(true);
    let large = Fixture::new();
    let labels = ["Red", "Yellow", "Green", "Blue", "Purple"];
    for number in 0..13_600 {
        let name = format!("{number:05}");
        fs::write(large.path(&format!("{name}.jpg")), b"no photo").unwrap();
        // Enough of each star and label for one more digit than before.
        let attributes = match number {
            ..1_100 => format!(r#"xmp:Rating="3" xmp:Label="{}""#, labels[number % 5]),
            1_100..1_250 => r#"xmp:Rating="4""#.to_owned(),
            1_250..1_255 => r#"xmp:Rating="-1""#.to_owned(),
            _ => continue,
        };
        large.write(&format!("{name}.xmp"), sidecar(&attributes));
    }
    for size in [(900.0, 600.0), (1440.0, 900.0)] {
        for scale in [1.0, 2.0] {
            for (what, fixture) in [("small", &small), ("large", &large)] {
                let mut window = match what {
                    "small" => opened(fixture, size, scale),
                    _ => {
                        let (mut window, _gate) = window_of(fixture, size, scale);
                        window.until("the photos", |app| app.selection.visible().len() == 13_600);
                        window.until_text("Show photos with 3 stars (1,100)");
                        window.harness.run_ok();
                        window
                    }
                };
                for state in ["plain", "checked"] {
                    if state == "checked" {
                        window.press(Key::A);
                        window.filter_by(&[
                            (Section::Edits, Value::NotEdited),
                            (Section::Ratings, Value::Stars(4)),
                        ]);
                    }
                    window
                        .harness
                        .hover_at([size.0 / 2.0, size.1 - 60.0].into());
                    window.harness.run_ok();
                    let image = window.harness.render().unwrap();
                    let name = format!("row-{}-{scale}x-{what}-{state}.png", size.0);
                    image.save(folder.join(name)).unwrap();
                }
            }
        }
    }
}
