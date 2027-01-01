//! What the gallery, the filmstrip, the loupe and the compare view show of a RAW
//! photo while it is developed, and afterwards.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{CullerApp, Mode};
use culler_app::settings::View as Screen;
use culler_app::zoom::View;
use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Rect, pos2};
use egui_kittest::kittest::{NodeT, Queryable as _};
use support::*;
use window::{CMD, Window};

const LARGE: Size = Size::Large;
const GRID: Size = Size::Grid;
const EDITED: Look = Look::Edited;
const DEVELOPED: Look = Look::Developed;
const NAMES: [&str; 4] = ["a", "b", "c", "d"];
/// Wider than the large image, also after the crop, but quick to develop.
const WIDE: (u32, u32) = (3000, 200);
const EDITS: &str = r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.50" crs:HasCrop="True" crs:CropLeft="0.05" crs:CropTop="0.05" crs:CropRight="0.95" crs:CropBottom="0.95" crs:CropAngle="2""#;

/// Edited RAW photos of this size, which the camera focused in the middle.
fn edited(count: usize, (width, height): (u32, u32)) -> Fixture {
    let light = |x: u32| x * 200 / width + 20;
    let small = (width / 2, height / 2);
    let preview = RgbImage::from_fn(small.0, small.1, |x, _| Rgb([light(2 * x) as u8; 3]));
    let level = |x, _| (light(x) * 100) as u16;
    let camera = ["Canon", "Canon EOS R5 Mark II"];
    let bytes = raw::dng_from(camera, (width, height), level, &jpeg(&preview, None), small);
    let bytes = raw::with_focus(bytes, (width, height));
    let fixture = Fixture::new();
    for name in &NAMES[..count] {
        fixture.write(&format!("{name}.dng"), &bytes);
        fixture.write(&format!("{name}.xmp"), sidecar(EDITS));
    }
    fixture
}

/// In the filmstrip, where the first photo is the large one.
fn strip(fixture: &Fixture, count: usize) -> Window {
    let mut config = fixture.window_config();
    config.settings.view = Screen::Filmstrip;
    let mut window = Window::new(config, [1440.0, 900.0].into(), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the large photo", |app| {
        app.selection.visible().len() == count && app.selection.focused().is_some()
    });
    window
}

fn view(window: &mut Window) -> View {
    *window.app().loupe_view().expect("no photo on screen")
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

fn all_developed(app: &CullerApp, ids: &[PhotoId], size: Size) -> bool {
    ids.iter().all(|&id| app.library.is_developed(id, size))
}

#[test]
fn the_filmstrip_changes_from_the_quick_to_the_developed_picture_without_a_jump() {
    let fixture = edited(3, WIDE);
    let mut window = strip(&fixture, 3);
    let ids = ["a", "b", "c"].map(|name| window.id(name));
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["b"]);
    window.until("the quick image", |app| {
        app.library.current_image(ids[1], LARGE, EDITED).is_some()
    });
    assert!(!window.app().library.is_developed(ids[1], LARGE));
    window.harness.run_steps(2);
    let before = view(&mut window);
    assert!(has(&window, "Quick preview"));
    window.until_text("JPEG with edits");
    let start = Instant::now();
    let mut first = None;
    // Its neighbors too, and all thumbnails.
    while !all_developed(window.app(), &ids, LARGE) || !all_developed(window.app(), &ids, GRID) {
        window.harness.step();
        assert_eq!(view(&mut window), before);
        assert!(!has(&window, "Loading"));
        let library = &window.app().library;
        let done = ids.iter().position(|&id| library.is_developed(id, LARGE));
        first = first.or(done);
        assert!(start.elapsed() < LIMIT, "not developed");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(first, Some(1), "the large one comes first");
    window.harness.run_steps(10);
    assert_eq!(view(&mut window), before);
    assert!(has(&window, "Developed from RAW, with edits"));
    for text in ["Quick preview", "developing", "Loading"] {
        assert!(!has(&window, text), "{text}");
    }
    // The next one is there at once, as it will stay.
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["c"]);
    assert!(!has(&window, "Loading"));
    assert_eq!(view(&mut window), before);
    assert!(window.app().library.is_developed(ids[2], LARGE));
}

/// Every pixel of the large photo comes first, then the developed images, then every
/// pixel of its neighbors.
#[test]
fn with_the_zoom_kept_in_the_filmstrip_developing_is_in_nobodys_way() {
    let fixture = edited(4, WIDE);
    let mut window = strip(&fixture, 4);
    let ids = NAMES.map(|name| window.id(name));
    window.until("the developed image", |app| {
        app.library.is_developed(ids[0], LARGE)
    });
    window.app().settings.keeps_zoom = true;
    window.press(Key::Z);
    let factor = view(&mut window).factor();
    for at in 1..3 {
        let waiting = |window: &mut Window| {
            let library = &window.app().library;
            ids.map(|id| library.is_on_its_way(id, LARGE, DEVELOPED))
        };
        // What had begun may go on.
        let mut before = waiting(&mut window);
        window.press(Key::ArrowRight);
        let start = Instant::now();
        while !window.app().library.has_image(ids[at], Size::Full, EDITED) {
            let now = waiting(&mut window);
            for (is, was) in now.into_iter().zip(before) {
                assert!(was || !is, "it holds up the pixels");
            }
            before = now;
            window.harness.step();
            assert!(start.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(5));
        }
        let near = &ids[at - 1..=at + 1];
        window.until("the developed images", |app| {
            all_developed(app, near, LARGE)
        });
        window.until("every pixel of the neighbors", |app| {
            let library = &mut app.library;
            near.iter()
                .all(|&id| library.has_image(id, Size::Full, EDITED))
        });
        assert_eq!(view(&mut window).factor(), factor);
    }
}

/// Else it would draw without a pause while a photo is at rest.
#[test]
fn the_zoomed_filmstrip_comes_to_rest() {
    for count in [1, 3] {
        let fixture = edited(count, WIDE);
        let mut window = strip(&fixture, count);
        let ids: Vec<_> = NAMES[..count].iter().map(|name| window.id(name)).collect();
        window.app().settings.keeps_zoom = count > 1;
        // Before that, there is nothing to zoom.
        window.until("the quick image", |app| {
            app.library.has_image(ids[0], LARGE, EDITED)
        });
        window.harness.run_steps(2);
        window.press(Key::Z);
        assert!(!view(&mut window).is_fit());
        if count > 1 {
            window.press(Key::ArrowRight);
            assert_eq!(window.selected(), ["b"]);
        }
        window.until("everything", |app| {
            let library = &mut app.library;
            let mut all = ids.iter();
            all.all(|&id| library.has_image(id, Size::Full, EDITED))
                && all_developed(app, &ids, LARGE)
                && !app.library.is_busy()
        });
        assert!(!view(&mut window).is_fit());
        window.harness.run_ok().expect("it draws without end");
    }
}

/// Nobody waits for every pixel of that one.
#[test]
fn with_the_zoom_kept_the_neighbors_of_a_photo_that_cannot_be_shown_are_developed() {
    let fixture = edited(3, WIDE);
    fixture.write("b.dng", b"not a photo");
    let mut window = strip(&fixture, 3);
    let (a, c) = (window.id("a"), window.id("c"));
    window.until("the developed image", |app| {
        app.library.is_developed(a, LARGE)
    });
    window.app().settings.keeps_zoom = true;
    window.press(Key::Z);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["b"]);
    window.until_text("This photo cannot be shown");
    window.until("its neighbor", |app| app.library.is_developed(c, LARGE));
    window.harness.run_ok().expect("it draws without end");
}

/// The green of the marks of the focus: its place in the preview, and how many pixels
/// there are left of that. Bars above the photos come and go, which moves those.
fn green(window: &mut Window) -> (Rect, usize) {
    let image = window.harness.render().unwrap();
    let details = image.width() - window.app().settings.details_width as u32;
    let pixels = image.enumerate_pixels().filter(|(.., pixel)| {
        let [r, g, b, _] = pixel.0;
        g > 200 && (90..190).contains(&r) && b < 140
    });
    // Without the button in the toolbar.
    let places = pixels.map(|(x, y, _)| (x, y)).filter(|&(_, y)| y > 90);
    let (preview, photos): (Vec<_>, Vec<_>) = places.partition(|&(x, _)| x > details);
    let places = preview.into_iter().map(|(x, y)| pos2(x as f32, y as f32));
    (Rect::from_points(&places.collect::<Vec<_>>()), photos.len())
}

/// The picture shines through at the edges of the mark, so its outermost pixels are
/// not always as green.
fn is_same(a: Rect, b: Rect) -> bool {
    a.center().distance(b.center()) < 1.0 && (a.size() - b.size()).abs().max_elem() < 5.0
}

#[test]
fn every_view_switches_to_the_original_and_back() {
    let fixture = edited(2, (900, 600));
    for place in ["gallery", "filmstrip", "loupe", "compare"] {
        let mut window = strip(&fixture, 2);
        let ids = ["a", "b"].map(|name| window.id(name));
        let mode = match place {
            "gallery" => {
                window.click("Gallery");
                Mode::Grid
            }
            "filmstrip" => Mode::Grid,
            "loupe" => {
                window.press(Key::Space);
                Mode::Loupe
            }
            _ => {
                window.press_with(CMD, Key::A);
                window.press(Key::C);
                Mode::Compare
            }
        };
        assert_eq!(window.app().mode, mode);
        // Not by keys, since the last window has left them on.
        window.app().settings.shows_focus = true;
        window.app().settings.shows_warnings = true;
        let size = if place == "gallery" { GRID } else { LARGE };
        window.until("the developed images", |app| all_developed(app, &ids, size));
        window.until("the end of the work", |app| !app.library.is_busy());
        window.until_text("Developed from RAW, with edits");
        window.harness.run_steps(4);
        let (preview, photos) = green(&mut window);
        assert!(preview.width() > 20.0 && photos > 20, "{place}: not marked");
        let names = |window: &Window| {
            let images = window.harness.query_all_by_role(Role::Image);
            let named = images.filter_map(|it| it.accesskit_node().label());
            named
                .filter(|name| name.contains("focus point marked"))
                .count()
        };
        let named = names(&window);
        // The warnings are those of the picture that is shown.
        let of_developed = "in the picture developed from RAW, with your edits";
        assert_eq!(
            has(&window, of_developed),
            ["filmstrip", "loupe"].contains(&place),
            "{place}"
        );

        window.press(Key::O);
        window.until_text("Camera’s JPEG");
        window.until("the end of the work", |app| {
            let mut ids = ids.into_iter();
            ids.all(|id| app.library.has_image(id, size, Look::Original)) && !app.library.is_busy()
        });
        window.harness.run_steps(4);
        for text in [
            "Developed from RAW",
            "Quick preview",
            of_developed,
            "Loading",
        ] {
            assert!(!has(&window, text), "{place}: {text}");
        }
        let (now, photos) = green(&mut window);
        assert!(
            is_same(now, preview) && photos > 20,
            "{place}: {now:?} {preview:?} {photos}"
        );
        assert_eq!(names(&window), named, "{place}");

        // The developed one has stayed.
        window.press(Key::O);
        for _ in 0..4 {
            assert!(!has(&window, "Loading"), "{place}");
            for id in ids {
                let is_again = window.app().library.is_on_its_way(id, size, DEVELOPED);
                assert!(!is_again, "{place}: developed again");
            }
            window.harness.step();
        }
        assert!(all_developed(window.app(), &ids, size), "{place}");
        assert!(has(&window, "Developed from RAW, with edits"), "{place}");
        assert!(is_same(green(&mut window).0, preview), "{place}");
    }
}
