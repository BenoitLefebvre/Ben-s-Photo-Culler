//! The numbers at the lower end of the large photo: which one of its burst it is,
//! and which one of the folder.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{CullerApp, Mode};
use culler_core::{Section, SortKey, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Color32, Event, Key, Rect, Shape, Vec2, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const SMALL: Vec2 = vec2(900.0, 600.0);
const LARGE: Vec2 = vec2(1440.0, 900.0);
const IN_BURST: &str = "Number in burst";
const IN_FOLDER: &str = "Number in folder";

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

#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Loupe,
    FullScreen,
    Filmstrip,
}

const WAYS: [Way; 3] = [Way::Loupe, Way::FullScreen, Way::Filmstrip];

/// Opens the folder and shows `name` large.
#[track_caller]
fn opened(fixture: &Fixture, size: Vec2, count: usize, name: &str, way: Way) -> Window {
    let _ = fs::remove_file(fixture.settings_file());
    let window = Window::new(fixture.window_config(), size, 1.0);
    shown(window, fixture, count, name, way)
}

#[track_caller]
fn shown(mut window: Window, fixture: &Fixture, count: usize, name: &str, way: Way) -> Window {
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app: &mut CullerApp| {
        let mut photos = app.library.photos().iter();
        app.library.progress() == (count, count) && photos.all(|it| app.library.is_read(it.id))
    });
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
    go(&mut window, name, way);
    window
}

fn go(window: &mut Window, name: &str, way: Way) {
    let id = window.id(name);
    // Only the filmstrip has those that a closed stack hides.
    let is_hidden = !window.app().selection.visible().contains(&id);
    if way == Way::Filmstrip || is_hidden {
        window.click("Filmstrip");
        window.harness.run_steps(20);
    }
    window.app().selection.click(id);
    window.harness.run_steps(2);
    match way {
        Way::Loupe => window.press(Key::Space),
        Way::FullScreen => window.press(Key::F),
        Way::Filmstrip => {}
    }
    window.harness.run_steps(5);
}

/// What the plates say, from the left, and where they are.
fn plates(window: &Window) -> Vec<(String, Rect)> {
    let labels = window.harness.query_all_by_role(Role::Label);
    let plates = labels.filter_map(|label| {
        let node = label.accesskit_node();
        let text = node.label().or(node.value())?;
        let is_count = text.starts_with("Photo ") && text.contains(" of ");
        is_count.then(|| (text, label.rect()))
    });
    let mut plates: Vec<_> = plates.collect();
    plates.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
    plates
}

fn said(window: &Window) -> Vec<String> {
    plates(window).into_iter().map(|(text, _)| text).collect()
}

/// Where the large photo is.
#[track_caller]
fn photo(window: &Window) -> Rect {
    let images = window.harness.get_all_by_role(Role::Image);
    let mut images = images.filter(|image| {
        let label = image.accesskit_node().label().unwrap_or_default();
        label.starts_with("Photo ")
    });
    images.next().expect("a photo").rect()
}

#[test]
fn each_number_is_shown_by_its_own_option_and_only_that_of_the_burst_at_first() {
    let fixture = two_bursts();
    for way in WAYS {
        let mut window = opened(&fixture, SMALL, 7, "c", way);
        assert_eq!(said(&window), ["Photo 2 of 3 in this burst"], "{way:?}");
        window.app().settings.shows_folder_number = true;
        window.harness.run();
        let both = ["Photo 2 of 3 in this burst", "Photo 3 of 7"];
        assert_eq!(said(&window), both, "{way:?}");
        window.app().settings.shows_burst_number = false;
        window.harness.run();
        assert_eq!(said(&window), ["Photo 3 of 7"], "{way:?}");
        window.app().settings.shows_folder_number = false;
        window.harness.run();
        assert!(said(&window).is_empty(), "{way:?}");
        // One that is in no burst.
        window.app().settings.shows_folder_number = true;
        window.app().settings.shows_burst_number = true;
        window.press(Key::ArrowRight);
        window.press(Key::ArrowRight);
        assert_eq!(said(&window), ["Photo 5 of 7"], "{way:?}");
    }
}

#[test]
fn each_step_adds_exactly_one_also_within_closed_bursts() {
    let fixture = two_bursts();
    for way in WAYS {
        let mut window = opened(&fixture, LARGE, 7, "a", way);
        window.app().settings.shows_folder_number = true;
        window.app().settings.shows_burst_number = false;
        window.harness.run();
        for number in 1..=7 {
            assert_eq!(said(&window), [format!("Photo {number} of 7")], "{way:?}");
            window.press(Key::ArrowRight);
        }
        for number in (1..=6).rev() {
            window.press(Key::ArrowLeft);
            assert_eq!(said(&window), [format!("Photo {number} of 7")], "{way:?}");
        }
    }
}

#[test]
fn the_number_follows_the_order_the_filter_and_the_search() {
    let fixture = two_bursts();
    fixture.write("d.xmp", sidecar(r#"xmp:Rating="4""#));
    for way in WAYS {
        let mut window = opened(&fixture, LARGE, 7, "d", way);
        window.app().settings.shows_folder_number = true;
        window.app().settings.shows_burst_number = false;
        window.harness.run();
        assert_eq!(said(&window), ["Photo 4 of 7"]);
        window.app().sort.key = SortKey::Name;
        window.app().sort.descending = true;
        window.until("the other order", |app| {
            let first = app.selection.visible()[0];
            app.photo(first).unwrap().primary.ends_with("g.jpg")
        });
        window.harness.run();
        assert_eq!(said(&window), ["Photo 4 of 7"]);
        window.press(Key::ArrowRight);
        assert_eq!(said(&window), ["Photo 5 of 7"], "that is c");
        window.filter_by(&[(Section::Ratings, Value::Missing)]);
        window.harness.run();
        assert_eq!(said(&window), ["Photo 4 of 6"]);
        if way == Way::FullScreen {
            // The field is above the photos.
            window.press(Key::F);
        }
        window.press_with(CMD, Key::F);
        window.harness.event(Event::Text("c.j".into()));
        window.harness.run();
        window.press(Key::Enter);
        if way != Way::Filmstrip && window.app().mode == Mode::Grid {
            go(&mut window, "c", way);
        }
        assert_eq!(said(&window), ["Photo 1 of 1"]);
    }
}

#[test]
fn both_are_centered_together_and_nothing_else_moves() {
    let fixture = two_bursts();
    for size in [SMALL, LARGE] {
        for way in WAYS {
            let mut window = opened(&fixture, size, 7, "c", way);
            let area = photo(&window);
            let alone = plates(&window)[0].1;
            assert!((alone.center().x - area.center().x).abs() < 1.0);
            window.app().settings.shows_folder_number = true;
            window.harness.run();
            assert_eq!(photo(&window), area);
            let two = plates(&window);
            let (burst, folder) = (two[0].1, two[1].1);
            assert_eq!(burst.size(), alone.size());
            assert_eq!((burst.top(), burst.bottom()), (alone.top(), alone.bottom()));
            assert_eq!(
                (folder.top(), folder.bottom()),
                (alone.top(), alone.bottom())
            );
            let gap = folder.left() - burst.right();
            assert!((3.0..12.0).contains(&gap), "{gap}");
            let middle = (burst.left() + folder.right()) / 2.0;
            assert!((middle - area.center().x).abs() < 1.0, "{size} {way:?}");
            assert!(burst.left() > area.left() && folder.right() < area.right());

            // What is said for a moment goes above them, or to its usual place. In
            // the filmstrip the cell shows a new rating, and nothing is said.
            if way == Way::Filmstrip {
                continue;
            }
            window.harness.key_press(Key::Num3);
            window.harness.run_steps(2);
            let message = |window: &Window, text: &str| {
                let message = window.harness.get_by_label(text).rect();
                message.bottom()
            };
            let raised = message(&window, "Now 3 stars");
            assert!(raised < burst.top());
            window.app().settings.shows_folder_number = false;
            window.app().settings.shows_burst_number = false;
            window.harness.run_steps(30);
            window.harness.key_press(Key::Num4);
            window.harness.run_steps(2);
            assert!(message(&window, "Now 4 stars") > raised + 10.0, "{way:?}");
        }
    }
}

#[test]
fn large_numbers_have_their_commas_and_fit_beside_open_panels() {
    let names: Vec<_> = (0..1290).map(|number| format!("p{number:04}")).collect();
    let photos = names.iter().map(String::as_str);
    let photos: Vec<_> = photos.zip((0..).map(|number| number * 100)).collect();
    let fixture = taken(&photos);
    let mut window = opened(&fixture, SMALL, 1290, "p1004", Way::Filmstrip);
    window.app().settings.shows_folder_number = true;
    window.harness.run_steps(5);
    assert!(window.app().settings.shows_details && window.app().settings.shows_folders);
    let plates = plates(&window);
    let texts: Vec<_> = plates.iter().map(|plate| plate.0.as_str()).collect();
    assert_eq!(
        texts,
        ["Photo 1,005 of 1,290 in this burst", "Photo 1,005 of 1,290"]
    );
    let area = photo(&window);
    assert!(area.contains_rect(plates[0].1) && area.contains_rect(plates[1].1));
    assert!(!plates[0].1.intersects(plates[1].1));
    assert_eq!(plates[0].1.top(), plates[1].1.top());

    // With both panels as wide as they may be, there is just enough room.
    window.app().settings.folders_width = 420.0;
    window.app().settings.details_width = 520.0;
    window.harness.run_steps(10);
    let area = photo(&window);
    assert!(area.width() < 300.0, "{area:?}");
    let plates = self::plates(&window);
    assert!(area.contains_rect(plates[0].1) && area.contains_rect(plates[1].1));
    assert!(!plates[0].1.intersects(plates[1].1));
}

#[test]
fn the_menu_at_the_top_has_both_and_stays_open() {
    let fixture = two_bursts();
    for way in [Way::Loupe, Way::FullScreen] {
        let mut window = opened(&fixture, SMALL, 7, "c", way);
        if way == Way::FullScreen {
            window.harness.hover_at(pos2(450.0, 5.0));
            window.harness.run();
        }
        window.click("Counters");
        window.click(IN_FOLDER);
        assert_eq!(said(&window).len(), 2, "{way:?}");
        window.click(IN_BURST);
        assert_eq!(said(&window), ["Photo 3 of 7"], "{way:?}");
        window.click(IN_FOLDER);
        assert!(said(&window).is_empty(), "{way:?}");
        window.click(IN_BURST);
        assert_eq!(said(&window).len(), 1, "{way:?}");
        // Then the keys are for the photos again.
        window.press(Key::Escape);
        assert!(window.harness.query_by_label(IN_BURST).is_none());
        assert_eq!(window.app().mode, Mode::Loupe);
        window.press(Key::ArrowRight);
        assert_eq!(said(&window), ["Photo 3 of 3 in this burst"]);
        assert_eq!(window.rating("c"), None);
    }
}

/// Whether the button in the bar at the top is painted on a ground of its own.
fn has_ground(window: &Window) -> bool {
    let button = window.harness.get_by_label("Counters").rect();
    let is_ground = |shape: &Shape| match shape {
        Shape::Rect(it) => {
            it.fill != Color32::TRANSPARENT
                && it.rect.contains_rect(button.shrink(2.0))
                && it.rect.height() < 30.0
        }
        _ => false,
    };
    let shapes = &window.harness.output().shapes;
    shapes.iter().any(|clipped| is_ground(&clipped.shape))
}

#[test]
fn its_button_has_a_ground_only_under_the_pointer_or_with_its_menu_open() {
    let fixture = two_bursts();
    let mut window = opened(&fixture, LARGE, 7, "c", Way::Loupe);
    let away = pos2(720.0, 500.0);
    window.harness.hover_at(away);
    window.harness.run();
    assert!(!has_ground(&window));
    let button = window.harness.get_by_label("Counters").rect();
    window.harness.hover_at(button.center());
    window.harness.run();
    assert!(has_ground(&window));
    window.click("Counters");
    window.harness.hover_at(away);
    window.harness.run();
    assert!(window.harness.query_by_label(IN_BURST).is_some());
    assert!(has_ground(&window));
    window.press(Key::Escape);
    assert!(!has_ground(&window));
    assert_eq!(window.harness.get_by_label("Counters").rect(), button);
}

/// Opens that part of the menu of the photo. The bar at the top has one too.
fn open_counters(window: &mut Window) {
    window.harness.run_steps(5);
    let above = window.harness.get_by_label("Show in Finder").rect();
    let entries = window.harness.get_all_by_label("Counters");
    let mut entries = entries.filter(|entry| entry.rect().top() > above.bottom());
    entries.next().expect("an entry").click();
    drop(entries);
    window.harness.run();
}

#[test]
fn the_menu_of_the_large_photo_has_both_and_stays_open() {
    let fixture = two_bursts();
    for size in [SMALL, LARGE] {
        for way in WAYS {
            let mut window = opened(&fixture, size, 7, "c", way);
            window.right_click("Photo c.jpg");
            open_counters(&mut window);
            window.click(IN_FOLDER);
            assert_eq!(said(&window).len(), 2, "{way:?}");
            window.click(IN_BURST);
            assert_eq!(said(&window), ["Photo 3 of 7"], "{way:?}");
            let option = window.harness.get_by_label(IN_BURST).rect();
            assert!(option.right() <= size.x && option.bottom() <= size.y);
            assert!(window.harness.query_by_label("Show in Finder").is_some());
        }
    }
}

#[test]
fn no_other_menu_of_photos_has_them() {
    let fixture = two_bursts();
    let mut window = opened(&fixture, LARGE, 7, "a", Way::Loupe);
    window.press(Key::Escape);
    window.harness.run_steps(30);
    window.cell("a.jpg").click_secondary();
    window.harness.run();
    assert!(window.harness.query_by_label("Show in Finder").is_some());
    assert!(window.harness.query_by_label("Counters").is_none());
}

#[test]
fn they_are_remembered() {
    let fixture = two_bursts();
    let mut window = opened(&fixture, SMALL, 7, "c", Way::Loupe);
    window.click("Counters");
    window.click(IN_FOLDER);
    window.click(IN_BURST);
    drop(window);
    let mut window = Window::new(fixture.window_config(), SMALL, 1.0);
    let settings = &window.app().settings;
    assert!(settings.shows_folder_number && !settings.shows_burst_number);
}

#[test]
fn compared_photos_have_none() {
    let fixture = two_bursts();
    let mut window = opened(&fixture, LARGE, 7, "a", Way::Loupe);
    window.app().settings.shows_folder_number = true;
    window.press(Key::Escape);
    let (b, e) = (window.id("b"), window.id("e"));
    window.app().selection.click(b);
    window.app().selection.toggle(e);
    window.harness.run_steps(2);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    assert!(said(&window).is_empty());
    assert!(window.harness.query_by_label("Counters").is_none());
}

#[test]
fn a_photo_that_goes_is_counted_no_more() {
    let fixture = two_bursts();
    let mut window = opened(&fixture, SMALL, 7, "e", Way::Loupe);
    window.app().settings.shows_folder_number = true;
    fs::remove_file(fixture.path("a.jpg")).unwrap();
    window.app().library.refocused();
    window.until("it to go", |app| app.library.photos().len() == 6);
    window.harness.run_steps(3);
    assert_eq!(said(&window), ["Photo 4 of 6"]);
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test counters frames
/// -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    fs::create_dir_all(&folder).unwrap();
    for (burst, at) in [(29_u32, 4_u32), (1290, 1004)] {
        let fixture = Fixture::new();
        for number in 0..burst + 3 {
            let light = if number == at { 252 } else { 6 };
            let side = if number.abs_diff(at) < 2 { 1500 } else { 30 };
            let image = RgbImage::from_pixel(side, side * 2 / 3, Rgb([light; 3]));
            let time = if number < burst {
                number * 100
            } else {
                number * 9_000
            };
            let exif = Exif::at(time).bytes();
            fixture.write(&format!("p{number:04}.jpg"), jpeg(&image, Some(exif)));
        }
        let count = burst as usize + 3;
        for (size, scale) in [(SMALL, 1.0), (SMALL, 2.0), (LARGE, 1.0), (LARGE, 2.0)] {
            if burst > 29 && size == LARGE {
                continue;
            }
            for way in WAYS {
                let window = Window::new(fixture.window_config(), size, scale);
                let mut window = shown(window, &fixture, count, &format!("p{at:04}"), way);
                let save = |window: &mut Window, what: &str| {
                    window.harness.run_steps(8);
                    window.until("the photo", |app| {
                        let id = app.selection.focused().unwrap();
                        let (size, look) = (Size::Large, Look::Edited);
                        app.library.current_image(id, size, look).is_some()
                    });
                    window.harness.run_steps(8);
                    let image = window.harness.render().unwrap();
                    let way = format!("{way:?}").to_lowercase();
                    let name = format!("counter-{burst}-{way}-{what}-{}@{scale}x.png", size.x);
                    image.save(folder.join(name)).unwrap();
                };
                for (name, in_burst, in_folder) in [
                    ("burst", true, false),
                    ("both", true, true),
                    ("folder", false, true),
                    ("none", false, false),
                ] {
                    window.app().settings.shows_burst_number = in_burst;
                    window.app().settings.shows_folder_number = in_folder;
                    save(&mut window, &format!("{name}-white"));
                }
                window.app().settings.shows_burst_number = true;
                window.app().settings.shows_folder_number = true;
                window.press(Key::ArrowRight);
                save(&mut window, "both-black");
                window.right_click(&format!("Photo p{:04}.jpg", at + 1));
                open_counters(&mut window);
                save(&mut window, "menu");
                window.press(Key::Escape);
                if way == Way::FullScreen && window.app().is_full_screen() {
                    window.harness.hover_at(pos2(450.0, 5.0));
                    window.harness.run();
                    window.click("Counters");
                    save(&mut window, "bar");
                }
            }
        }
    }
}
