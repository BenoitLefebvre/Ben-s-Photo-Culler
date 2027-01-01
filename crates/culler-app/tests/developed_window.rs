//! What the window shows while an edited RAW is developed, and afterwards.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_app::zoom::{DefaultZoom, View};
use eframe::egui::Key;
use egui_kittest::kittest::Queryable as _;
use support::*;
use window::{CMD, Window};

/// Wider than the large image, also after the crop, but quick to develop.
const SIZE: (u32, u32) = (3000, 200);
const EDITS: &str = r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.50" crs:Sharpness="60" crs:HasCrop="True" crs:CropLeft="0.05" crs:CropTop="0.05" crs:CropRight="0.95" crs:CropBottom="0.95" crs:CropAngle="2""#;
const LARGE: Size = Size::Large;
const EDITED: Look = Look::Edited;

/// `count` edited RAW photos.
fn edited(count: usize) -> Fixture {
    let light = |x: u32| x * 200 / SIZE.0 + 20;
    let small = (SIZE.0 / 2, SIZE.1 / 2);
    let preview = RgbImage::from_fn(small.0, small.1, |x, _| Rgb([light(2 * x) as u8; 3]));
    let level = |x, _| (light(x) * 100) as u16;
    let camera = ["Canon", "Canon EOS R5 Mark II"];
    let bytes = raw::dng_from(camera, SIZE, level, &jpeg(&preview, None), small);
    let fixture = Fixture::new();
    for name in &["a", "b", "c", "d"][..count] {
        fixture.write(&format!("{name}.dng"), &bytes);
        fixture.write(&format!("{name}.xmp"), sidecar(EDITS));
    }
    fixture
}

/// With the first photo in the loupe.
fn opened(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.window();
    window.until("the list", |app| app.selection.visible().len() == count);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    window
}

fn view(window: &mut Window) -> View {
    *window.app().loupe_view().expect("no photo on screen")
}

fn has(window: &Window, text: &str) -> bool {
    let mut all = window.harness.query_all_by_label_contains(text);
    all.next().is_some()
}

#[test]
fn the_loupe_says_what_it_shows_and_nothing_moves() {
    let fixture = edited(1);
    let mut window = opened(&fixture, 1);
    let id = window.id("a");
    window.until("the quick image", |app| {
        app.library.current_image(id, LARGE, EDITED).is_some()
    });
    assert!(!window.app().library.is_developed(id, LARGE));
    let before = view(&mut window);
    window.harness.step();
    assert!(has(&window, "Quick preview"));
    assert!(has(&window, "Not shown in the picture: Sharpening"));
    assert!(has(&window, "developing 1"));
    window.until_text("JPEG with edits");
    let mut frames = 0;
    while !window.app().library.is_developed(id, LARGE) {
        window.harness.step();
        assert_eq!(view(&mut window), before);
        assert!(!has(&window, "Loading"));
        std::thread::sleep(Duration::from_millis(5));
        frames += 1;
        assert!(frames < 5000, "it is not developed");
    }
    for _ in 0..10 {
        window.harness.step();
        assert_eq!(view(&mut window), before);
        assert!(!has(&window, "Loading"));
    }
    for text in [
        "Developed from RAW",
        "Developed from RAW, with edits",
        "Edited (approx.)",
    ] {
        assert!(
            window.harness.query_all_by_label(text).count() > 0,
            "{text}"
        );
    }
    for text in ["Quick preview", "Not shown", "developing", "before edits"] {
        assert!(!has(&window, text), "{text}");
    }
    // The original is the camera's picture.
    window.press(Key::O);
    window.harness.run_steps(4);
    assert!(!has(&window, "Developed from RAW") && !has(&window, "Quick preview"));
}

/// Every pixel comes first, then the developed images, then every pixel of the
/// next photos.
#[test]
fn with_the_zoom_kept_developing_is_in_nobodys_way() {
    let fixture = edited(3);
    let mut window = opened(&fixture, 3);
    let ids = ["a", "b", "c"].map(|name| window.id(name));
    window.until("the developed image", |app| {
        app.library.is_developed(ids[0], LARGE)
    });
    window.app().settings.keeps_zoom = true;
    window.press(Key::Z);
    let factor = view(&mut window).factor();
    let mut zoomed = None;
    for id in [ids[1], ids[2]] {
        let on_their_way = |window: &mut Window, size, look| {
            let library = &window.app().library;
            ids.map(|id| library.is_on_its_way(id, size, look))
        };
        // Whether something is that was not.
        let is_new = |now: [bool; 3], begun: [bool; 3]| {
            let mut both = now.into_iter().zip(begun);
            both.any(|(now, begun)| now && !begun)
        };
        // What had begun may go on.
        let developing = on_their_way(&mut window, LARGE, Look::Developed);
        let decoding = on_their_way(&mut window, Size::Full, EDITED);
        window.press(Key::ArrowRight);
        let start = Instant::now();
        loop {
            window.harness.step();
            let has_full = |id: &PhotoId| window.app().library.has_image(*id, Size::Full, EDITED);
            let full = ids.each_ref().map(has_full);
            let is_developed = |id: &PhotoId| window.app().library.is_developed(*id, LARGE);
            let developed = ids.each_ref().map(is_developed);
            // The first one is not next to the last one.
            let near = if id == ids[2] { 1..3 } else { 0..3 };
            if full[near.clone()].iter().all(|is| *is) {
                break;
            }
            let at = ids.iter().position(|other| *other == id).unwrap();
            if !full[at] {
                let now = on_their_way(&mut window, LARGE, Look::Developed);
                assert!(!is_new(now, developing), "it holds up the pixels");
            }
            if !developed[near].iter().all(|is| *is) {
                let mut now = on_their_way(&mut window, Size::Full, EDITED);
                now[at] = false;
                assert!(!is_new(now, decoding), "they would have to go again");
            }
            assert!(start.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(5));
        }
        let now = view(&mut window);
        assert_eq!(now.factor(), factor);
        assert!(zoomed.replace(now).is_none_or(|before| before == now));
    }
}

#[test]
fn compared_photos_are_sharp_before_they_are_developed() {
    let fixture = edited(2);
    let mut window = fixture.window();
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.app().settings.default_zoom = DefaultZoom::Actual;
    window.press_with(CMD, Key::A);
    window.press(Key::C);
    let ids = ["a", "b"].map(|name| window.id(name));
    window.until("something to develop", |app| {
        ids.iter()
            .all(|&id| app.library.is_on_its_way(id, LARGE, Look::Developed))
    });
    window.press(Key::Z);
    let start = Instant::now();
    let has_all = |window: &mut Window| {
        let library = &mut window.app().library;
        ids.iter()
            .all(|&id| library.has_image(id, Size::Full, EDITED))
    };
    while !has_all(&mut window) {
        let library = &window.app().library;
        let is_so = |id: &&PhotoId| library.is_on_its_way(**id, LARGE, Look::Developed);
        assert!(ids.iter().filter(is_so).count() < 2, "only what had begun");
        window.harness.step();
        assert!(start.elapsed() < LIMIT);
        std::thread::sleep(Duration::from_millis(5));
    }
    window.until("the developed images", |app| {
        ids.iter().all(|&id| app.library.is_developed(id, LARGE))
    });
}

#[test]
fn compared_photos_stay_where_they_are_when_they_are_developed() {
    let fixture = edited(2);
    let mut window = fixture.window();
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.press_with(CMD, Key::A);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    let ids = ["a", "b"].map(|name| window.id(name));
    window.until("the quick images", |app| {
        let library = &mut app.library;
        ids.iter()
            .all(|&id| library.current_image(id, LARGE, EDITED).is_some())
    });
    window.harness.step();
    let before = window.app().compared();
    let start = Instant::now();
    while !ids
        .iter()
        .all(|&id| window.app().library.is_developed(id, LARGE))
    {
        window.harness.step();
        assert_eq!(window.app().compared(), before);
        assert!(!has(&window, "Loading"));
        assert!(start.elapsed() < LIMIT);
        std::thread::sleep(Duration::from_millis(5));
    }
    window.harness.run_steps(4);
    assert_eq!(window.app().compared(), before);
    assert!(has(&window, "Developed from RAW, with edits"));
}

// To look at, and to compare

fn folder_from(variable: &str) -> PathBuf {
    std::env::var_os(variable).expect(variable).into()
}

/// A drawing, once as the camera's JPEG and once as sensor data, with another
/// tone, so that the two can be told apart.
fn drawing() -> Fixture {
    let (width, height) = (3000_u32, 2000_u32);
    let color = |x: f32, y: f32| -> [f32; 3] {
        let off = |a: f32, b: f32| (x - a).hypot((y - b) / 1.5);
        let is_line = (x * 60.0).fract() < 0.08 || (y * 40.0).fract() < 0.08;
        match () {
            () if off(0.75, 0.25) < 0.07 => [1.0, 0.95, 0.7],
            () if off(0.4, 0.55) < 0.13 && is_line => [0.2, 0.08, 0.05],
            () if off(0.4, 0.55) < 0.13 => [0.55, 0.3, 0.2],
            () if y > 0.7 => [0.05 + 0.1 * x, 0.12, 0.05],
            () => [0.12, 0.2 + 0.2 * y, 0.45],
        }
    };
    let preview = RgbImage::from_fn(1500, 1000, |x, y| {
        let color = color(x as f32 / 1500.0, y as f32 / 1000.0);
        Rgb(color.map(|v| (v.powf(0.45) * 235.0) as u8))
    });
    let level = |x: u32, y: u32| {
        let color = color(x as f32 / width as f32, y as f32 / height as f32);
        let balance = [0.5, 1.0, 0.667];
        let at = (x % 2 + y % 2) as usize;
        (color[at] * balance[at] * 30_000.0) as u16
    };
    let camera = ["Canon", "Canon EOS R5 Mark II"];
    let bytes = raw::dng_from(
        camera,
        (width, height),
        level,
        &jpeg(&preview, None),
        (1500, 1000),
    );
    let fixture = Fixture::new();
    for name in ["a", "b"] {
        fixture.write(&format!("{name}.dng"), &bytes);
        fixture.write(&format!("{name}.xmp"), sidecar(EDITS));
    }
    fixture
}

/// Copies of an edited photo of each kind.
fn real() -> Fixture {
    let fixture = Fixture::new();
    let mut paths: Vec<_> = fs::read_dir(folder_from("CULLER_SAMPLES"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for ending in ["cr3", "raf"] {
        let is_wanted = |path: &&PathBuf| {
            let kind = path.extension().map(|kind| kind.to_ascii_lowercase());
            kind.is_some_and(|kind| kind == ending) && path.with_extension("xmp").exists()
        };
        let path = paths.iter().find(is_wanted).expect("no edited photo");
        for (from, kind) in [(path.clone(), ending), (path.with_extension("xmp"), "xmp")] {
            fs::copy(from, fixture.path(&format!("{ending}.{kind}"))).unwrap();
        }
    }
    fixture
}

fn save(window: &mut Window, name: &str) {
    let folder = folder_from("CULLER_FRAMES");
    fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

fn frames_of(fixture: &Fixture, prefix: &str) {
    for (size, scale, name) in [
        ((1440.0, 900.0), 1.0, "large-1x"),
        ((1440.0, 900.0), 2.0, "large-2x"),
        ((900.0, 600.0), 1.0, "small-1x"),
        ((900.0, 600.0), 2.0, "small-2x"),
    ] {
        let name = format!("{prefix}{name}");
        let mut window = Window::new(fixture.window_config(), size.into(), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the list", |app| app.selection.visible().len() == 2);
        let first = window.app().selection.visible()[0];
        let is_quick = move |app: &mut culler_app::app::CullerApp| {
            app.library.current_image(first, LARGE, EDITED).is_some()
        };
        window.press(Key::ArrowRight);
        window.press(Key::Space);
        window.until("the quick image", is_quick);
        window.until_text("JPEG with edits");
        assert!(!window.app().library.is_developed(first, LARGE));
        save(&mut window, &format!("{name}-1-quick"));
        let developed =
            move |app: &mut culler_app::app::CullerApp| app.library.is_developed(first, LARGE);
        window.until("the developed image", developed);
        window.until_text("Developed from RAW, with edits");
        window.harness.run_steps(8);
        save(&mut window, &format!("{name}-2-developed"));
        window.press(Key::W);
        window.until_text("Pure white and black in the picture developed from RAW");
        window.harness.run_steps(8);
        save(&mut window, &format!("{name}-3-warnings"));
        window.press(Key::W);
        window.press(Key::Escape);
        window.press_with(CMD, Key::A);
        window.press(Key::C);
        let ids = window.app().compared();
        assert_eq!(ids.len(), 2);
        window.until("both developed", move |app| {
            ids.iter()
                .all(|&(id, _)| app.library.is_developed(id, LARGE))
        });
        window.harness.run_steps(8);
        save(&mut window, &format!("{name}-4-compared"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    frames_of(&drawing(), "");
}

/// Not to be shown to anybody.
#[test]
#[ignore = "writes images of the photos in CULLER_SAMPLES to CULLER_FRAMES"]
fn frames_of_real_photos() {
    frames_of(&real(), "real-");
}

/// How far the second image is from its place in the first, in pixels, along
/// `step` (1 for x, the width for y). Goes by where the brightness changes.
fn shift(images: [&PixelBuf; 2], step: usize) -> i64 {
    let edges = images.map(|image| {
        let light: Vec<f64> = (image.rgb.chunks(3)).map(|p| f64::from(p[1])).collect();
        (0..light.len() - step)
            .map(|at| light[at + step] - light[at])
            .collect::<Vec<_>>()
    });
    let likeness = |by: i64| {
        let from = 8 * step;
        let to = edges[0].len() - from;
        let second = |at: usize| edges[1][(at as i64 + by * step as i64) as usize];
        let sums = (from..to).fold([0.0; 3], |[ab, aa, bb], at| {
            let (a, b) = (edges[0][at], second(at));
            [ab + a * b, aa + a * a, bb + b * b]
        });
        sums[0] / (sums[1] * sums[2]).sqrt()
    };
    (-6..=6)
        .max_by(|&a, &b| likeness(a).total_cmp(&likeness(b)))
        .unwrap()
}

#[test]
#[ignore = "compares the photos in CULLER_SAMPLES"]
fn real_photos_stay_in_their_place_when_developed() {
    let fixture = real();
    let mut app = fixture.open();
    for id in app.loaded(2) {
        app.library.set_priority(Some(id), &[], &[]);
        let quick = app.image(id, LARGE, EDITED);
        let developed = app.until("the developed image", |library| {
            let ImageState::Ready(image) = library.image(id, LARGE, EDITED) else {
                panic!("an empty frame");
            };
            library.is_developed(id, LARGE).then_some(image)
        });
        assert!(!Arc::ptr_eq(&quick, &developed));
        assert_eq!(shape(&quick), shape(&developed));
        for step in [1, quick.width as usize] {
            let shift = shift([&quick, &developed], step);
            assert_eq!(shift, 0, "moved by pixels along {step}");
        }
    }
}
