//! The filmstrip beside what is around it: the side panels, the filter bar, and the
//! buttons in the toolbar for how photos are shown.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::settings::View;
use culler_core::Section;
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const STRIP: &str = "Filmstrip";
const LEAST: f32 = 170.0;

/// Photos with one keyword each, all different.
fn add(fixture: &Fixture, folder: &str, count: usize) {
    let image = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    for number in 0..count {
        fixture.write(&format!("{folder}p{number:02}.jpg"), &image);
        let keyword = format!("Word {number:02}");
        fixture.write(&format!("{folder}p{number:02}.xmp"), about(&[&keyword], ""));
    }
}

fn opened(fixture: &Fixture, size: (f32, f32), count: usize) -> Window {
    let mut window = Window::new(fixture.window_config(), size.into(), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    // Windows of the same fixture share them.
    let settings = &mut window.app().settings;
    settings.view = View::Gallery;
    settings.shows_filter = false;
    settings.shows_focus = false;
    settings.shows_warnings = false;
    window.app().settings.filter_columns = vec![Section::Keywords.title().to_owned()];
    read(&mut window, count);
    window
}

/// Waits until all is read and the bar has had the time to follow.
fn read(window: &mut Window, count: usize) {
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_steps(60);
}

fn point(window: &mut Window, at: Pos2) {
    window.harness.event(Event::PointerMoved(at));
    window.harness.step();
}

/// As a click with the keyboard, which leaves the pointer where it is.
fn click_and_stay(window: &mut Window, name: &str) {
    window.harness.get_by_label(name).click_accesskit();
    window.harness.run_steps(5);
}

fn cell(window: &Window, name: &str) -> Rect {
    let start = format!("{name}.");
    let mut cells = window.harness.query_all_by_role(Role::ListBoxOption);
    let found = cells.find(|cell| {
        let label = cell.accesskit_node().label();
        label.is_some_and(|label| label.starts_with(&start))
    });
    found.unwrap_or_else(|| panic!("no {name}")).rect()
}

/// Where the large photo is.
fn large(window: &Window) -> Rect {
    let images = window.harness.query_all_by_role(Role::Image);
    let mut photos = images.filter(|it| {
        let label = it.accesskit_node().label();
        label.is_some_and(|label| label.starts_with("Photo "))
    });
    photos.next().expect("a large photo").rect()
}

fn path_bar(window: &Window) -> f32 {
    let up = "Go to the parent folder (Cmd+Up)";
    window.harness.get_by_label(up).rect().top()
}

#[track_caller]
fn assert_in_view(window: &Window, name: &str) {
    let (cell, room) = (cell(window, name), large(window));
    let is_inside = cell.left() >= room.left() && cell.right() <= room.right();
    assert!(is_inside, "{name}: {cell:?} {room:?}");
}

/// The highlight on the last photo that fits, some way into the strip.
fn go_on(window: &mut Window) -> String {
    for _ in 0..20 {
        window.press(Key::ArrowRight);
    }
    window.harness.run_steps(3);
    let name = window.selected().remove(0);
    assert_in_view(window, &name);
    name
}

#[test]
fn the_highlighted_photo_stays_in_view_when_the_side_panels_go_and_come() {
    let fixture = Fixture::new();
    add(&fixture, "", 60);
    for size in [(900.0, 600.0), (1440.0, 900.0)] {
        let mut window = opened(&fixture, size, 60);
        window.click(STRIP);
        let name = go_on(&mut window);
        let width = large(&window).width();
        for at in [pos2(450.0, 250.0), pos2(450.0, size.1 - 80.0)] {
            point(&mut window, at);
            for _ in 0..2 {
                window.press(Key::P);
                window.harness.run_steps(12);
                assert!(large(&window).width() > width + 200.0);
                assert_in_view(&window, &name);
                window.press(Key::P);
                window.harness.run_steps(12);
                assert_eq!(large(&window).width(), width);
                assert_in_view(&window, &name);
            }
        }
        assert_eq!(window.selected(), [name]);
    }
}

#[test]
fn nothing_moves_under_the_pointer_when_the_filter_bar_fits_itself_again() {
    let fixture = Fixture::new();
    add(&fixture, "", 1);
    fs::create_dir(fixture.path("many")).unwrap();
    add(&fixture, "many/", 60);
    for size in [(900.0, 600.0), (1200.0, 900.0)] {
        for in_strip in [false, true] {
            let mut window = opened(&fixture, size, 1);
            window.app().settings.shows_filter = true;
            window.harness.run_steps(20);
            // On the folders, the bar waits.
            point(&mut window, pos2(100.0, size.1 - 150.0));
            window.app().open(fixture.path("many"));
            read(&mut window, 60);
            // The gallery was where the filmstrip is now.
            click_and_stay(&mut window, STRIP);
            let name = go_on(&mut window);
            let (photo, thumbnail) = (large(&window), cell(&window, &name));
            let at = if in_strip { thumbnail } else { photo }.center();
            point(&mut window, at);
            std::thread::sleep(Duration::from_millis(350));
            window.harness.run_steps(60);
            assert_eq!(large(&window), photo, "{size:?} {in_strip}");
            assert_eq!(cell(&window, &name), thumbnail, "{size:?} {in_strip}");

            // Once the pointer has left, the bar grows. The row does not scroll.
            let before = path_bar(&window);
            point(&mut window, pos2(450.0, 20.0));
            std::thread::sleep(Duration::from_millis(350));
            window.harness.run_steps(60);
            assert!(path_bar(&window) > before + 5.0, "{size:?}");
            assert_in_view(&window, &name);
            if size.1 == 900.0 {
                assert_eq!(cell(&window, &name), thumbnail);
            }
        }
    }
}

#[test]
fn the_strip_stays_when_the_filter_bar_opens_closes_or_is_dragged() {
    let fixture = Fixture::new();
    add(&fixture, "", 60);
    for size in [(900.0, 600.0), (1200.0, 900.0)] {
        let mut window = opened(&fixture, size, 60);
        window.click(STRIP);
        let name = go_on(&mut window);
        let (photo, before) = (large(&window), cell(&window, &name));
        // Its cells are smaller where they would take more than half of the room.
        let stays = |window: &Window| {
            assert_in_view(window, &name);
            if size.1 == 900.0 {
                assert_eq!(cell(window, &name), before);
            }
            // The gap below is smaller with only pictures.
            let moved = cell(window, &name).bottom() - before.bottom();
            assert!((0.0..=4.0).contains(&moved), "{moved}");
            assert!(large(window).bottom() <= cell(window, &name).top());
        };
        for _ in 0..2 {
            window.click("More filters");
            window.harness.run_steps(20);
            let now = large(&window);
            assert!(
                now.height() < photo.height() - 50.0,
                "{size:?} {now:?} {photo:?}"
            );
            stays(&window);
            window.click("More filters");
            window.harness.run_steps(20);
            assert_eq!(large(&window), photo);
            assert_eq!(cell(&window, &name).size(), before.size());
            stays(&window);
        }
        window.click("More filters");
        window.harness.run_steps(20);
        let edge = pos2(450.0, path_bar(&window) - 6.0);
        let up = edge - vec2(0.0, 40.0);
        for (at, pressed) in [(edge, true), (up, false)] {
            point(&mut window, at);
            window.harness.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            window.harness.step();
        }
        window.harness.run_steps(20);
        let height = window.app().settings.filter_height;
        assert!(height.is_some_and(|height| height >= LEAST), "{height:?}");
        stays(&window);
        assert_eq!(window.selected(), std::slice::from_ref(&name));
    }
}

/// With more of them than are shown at once.
#[test]
fn ratings_of_a_missing_folder_leave_the_filmstrip_its_photo_and_its_keys() {
    let fixture = Fixture::new();
    add(&fixture, "", 20);
    let gone = tempfile::tempdir().unwrap();
    let ratings = (0..12).map(|number| {
        serde_json::json!({
            "photo": gone.path().join("Gone").join(format!("x{number:02}.jpg")),
            "places": [], "is_copied": false, "size": 9, "modified": 0,
            "before": null, "marks": { "rating": { "stars": 4 }, "label": null },
        })
    });
    let content = serde_json::json!({ "version": 1, "ratings": ratings.collect::<Vec<_>>() });
    let note = fixture.config.path().join("held-ratings.json");
    fs::write(&note, content.to_string()).unwrap();
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config.settings.view = View::Filmstrip;
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until_text("These ratings were given before the app was cut off.");
    read(&mut window, 20);
    let name = go_on(&mut window);
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
    let buttons = ["Forget ratings", "Copy list"];
    let buttons = buttons.map(|name| window.harness.get_by_label(name).rect());
    for button in buttons {
        assert!(screen.contains_rect(button), "{button:?}");
        assert!(button.top() >= cell(&window, &name).bottom());
    }
    assert!(!buttons[0].intersects(buttons[1]));
    let (photo, thumbnail) = (large(&window), cell(&window, &name));
    assert!(photo.height() > 100.0, "{photo:?}");
    assert!(photo.bottom() <= thumbnail.top());
    window.press(Key::Num3);
    assert_eq!(window.rating(&name), Some(Rating::Stars(3)));
    assert_eq!(window.app().library.missing_ratings().len(), 12);
    window.click("Forget ratings");
    window.until("the end", |app| {
        app.library.missing_ratings().is_empty() && !note.exists()
    });
    window.harness.run_steps(12);
    assert_eq!(window.selected(), std::slice::from_ref(&name));
    assert_in_view(&window, &name);
    assert!(large(&window).height() > photo.height());
}

fn pixels(window: &mut Window, area: Rect, is_so: impl Fn([u8; 3]) -> bool) -> usize {
    window.harness.run_ok();
    let image = window.harness.render().unwrap();
    let all = image.enumerate_pixels().filter(|(x, y, pixel)| {
        let [r, g, b, _] = pixel.0;
        area.contains(pos2(*x as f32, *y as f32)) && is_so([r, g, b])
    });
    all.count()
}

#[test]
fn in_a_low_window_no_mark_stands_on_another_photo_and_the_photo_is_large() {
    let fixture = Fixture::new();
    add(&fixture, "", 60);
    let marks = sidecar(r#"xmp:Rating="5" xmp:Label="Red""#);
    for name in ["p00", "p02", "p03"] {
        fixture.write(&format!("{name}.xmp"), &marks);
    }
    let light = |color: [u8; 3]| color.iter().all(|&v| v > 200);
    // With the height that fits, and with one that was dragged.
    for height in [None, Some(500.0)] {
        let mut window = opened(&fixture, (900.0, 600.0), 60);
        window.click(STRIP);
        let named = cell(&window, "p01");
        window.app().settings.filter_height = height;
        window.click("More filters");
        window.harness.run_steps(20);
        let [before, plain, after] = ["p00", "p01", "p02"].map(|name| cell(&window, name));
        assert!(plain.height() < named.height() - 40.0, "{plain:?}");
        assert_eq!(pixels(&mut window, plain, light), 0, "{height:?}");
        for marked in [before, after] {
            assert!(pixels(&mut window, marked, light) > 60, "{height:?}");
        }
        let below = Rect::from_x_y_ranges(plain.x_range(), plain.bottom()..=plain.bottom() + 3.0);
        assert_eq!(pixels(&mut window, below, light), 0);
        // Of the shape 3:2, as the one in the details, which has their width.
        let photo = large(&window);
        let width = (photo.height() * 1.5).min(photo.width());
        let preview = window.app().settings.details_width - 39.0;
        assert!(width > 1.3 * preview, "{width} {preview}");
        assert!(photo.height() > 2.0 * plain.height(), "{photo:?} {plain:?}");
        // It is no change of the setting, and over with the filter bar.
        assert!(!window.app().settings.thumbnails_only);
        window.click("More filters");
        window.harness.run_steps(20);
        assert_eq!(cell(&window, "p01"), named);
    }
}

/// The buttons, or the menu of a narrow window.
fn switch(window: &mut Window, button: &str, item: &str) {
    if window.harness.query_by_label(button).is_none() {
        window.click("More ways to show the photos");
        window.click(item);
    } else {
        window.click(button);
    }
    window.harness.run_steps(12);
}

#[test]
fn the_buttons_for_marks_and_look_are_for_the_large_photo_and_the_thumbnails() {
    const SIZE: (u32, u32) = (900, 600);
    let fixture = Fixture::new();
    // White on the left, and a focus point on the right.
    let image = RgbImage::from_fn(SIZE.0, SIZE.1, |x, _| match x < 200 {
        true => Rgb([255, 255, 255]),
        false => Rgb([90, 100, 120]),
    });
    let exif = focus_exif("Canon EOS R5", 1, SIZE, &[(120, 90, 200, 0)]);
    let bytes = jpeg(&image, Some(exif));
    for name in ["a", "b"] {
        fixture.write(&format!("{name}.jpg"), &bytes);
        let edits = r#"crs:ProcessVersion="15.4" crs:Exposure2012="-3.00""#;
        fixture.write(&format!("{name}.xmp"), sidecar(edits));
    }
    for size in [(900.0, 600.0), (1440.0, 900.0)] {
        let mut window = opened(&fixture, size, 2);
        window.click(STRIP);
        window.app().settings.shows_details = false;
        window.until("the large photo", |app| {
            let id = app.selection.visible()[0];
            app.library.has_image(id, Size::Large, Look::Edited) && app.loupe_view().is_some()
        });
        window.harness.run_steps(12);
        let green = |[r, g, b]: [u8; 3]| g > 200 && (90..190).contains(&r) && b < 140;
        let red = |[r, g, b]: [u8; 3]| r > 220 && g < 110 && b < 110;
        let light = |color: [u8; 3]| color.iter().all(|&v| v > 235);
        let places = |window: &Window| [large(window).shrink(1.0), cell(window, "b")];
        for area in places(&window) {
            let count = pixels(&mut window, area, light);
            assert!(count < 1000, "{size:?} {area:?} {count}");
        }
        switch(&mut window, "Original look", "Show without edits O");
        window.until("the photo as it was", |app| {
            let id = app.selection.visible()[0];
            app.library.has_image(id, Size::Large, Look::Original)
        });
        window.harness.run_steps(12);
        for area in places(&window) {
            assert!(pixels(&mut window, area, light) > 1000, "{size:?} {area:?}");
            assert_eq!(pixels(&mut window, area, green), 0, "{size:?}");
            assert_eq!(pixels(&mut window, area, red), 0, "{size:?}");
        }
        window.click("Focus point");
        let item = "Mark pure white and pure black W";
        switch(&mut window, "Exposure warnings", item);
        for area in places(&window) {
            assert!(pixels(&mut window, area, green) > 10, "{size:?} {area:?}");
            assert!(pixels(&mut window, area, red) > 200, "{size:?} {area:?}");
        }
        assert_eq!(window.selected(), ["a"]);
        // The next key is for the photo.
        window.press(Key::Num3);
        assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
        window.press(Key::Num0);
        window.until("the save", |app| app.library.pending_saves() == 0);
    }
}
