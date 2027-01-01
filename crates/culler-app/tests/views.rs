//! The ways to look at the photos of a folder: "Thumbnails only", and the
//! controls for that at the bottom.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Config;
use culler_app::command::Command;
use culler_app::files::Order;
use culler_app::settings::View;
use culler_core::files::OnClash;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase,
    Vec2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const ONLY: &str = "Thumbnails only";
const WHITE: [u8; 3] = [255, 255, 255];

/// White photos, wide ones and a tall one: a and b with stars, c rejected, d with
/// a label, e and f with nothing.
fn marked() -> Fixture {
    let fixture = Fixture::new();
    for name in ["a", "b", "c", "d", "e", "f"] {
        let (width, height) = if name == "b" { (40, 60) } else { (60, 40) };
        let image = RgbImage::from_pixel(width, height, Rgb(WHITE));
        image.save(fixture.path(&format!("{name}.png"))).unwrap();
    }
    for (name, attributes) in [
        ("a", r#"xmp:Rating="4""#),
        ("b", r#"xmp:Rating="5" xmp:Label="Red""#),
        ("c", r#"xmp:Rating="-1""#),
        ("d", r#"xmp:Label="Green""#),
        (
            "f",
            r#"crs:ProcessVersion="15.4" crs:Exposure2012="+0.60" crs:HasSettings="True""#,
        ),
    ] {
        fixture.write(&format!("{name}.xmp"), sidecar(attributes));
    }
    fixture
}

/// With the note that work on files needs.
fn working(fixture: &Fixture) -> Config {
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config
}

fn cell(window: &Window, name: &str) -> Rect {
    let cells = window.harness.get_all_by_role(Role::ListBoxOption);
    let start = format!("{name}.");
    let mut found = cells.filter(|cell| {
        let label = cell.accesskit_node().label();
        label.is_some_and(|label| label.starts_with(&start))
    });
    found.next().unwrap_or_else(|| panic!("no {name}")).rect()
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// How many pixels in `area` are dark, although the photo is white.
fn dark(window: &mut Window, area: Rect) -> usize {
    pixels(window, area, |color| color.iter().all(|&v| v < 140))
}

/// Until nothing will move anymore. The last sorting may come a moment after the last
/// photo, and then the window has asked for a later frame.
fn until_quiet(window: &mut Window) {
    let start = Instant::now();
    let is_quiet = |window: &Window| {
        let mut all = window.harness.output().viewport_output.values();
        all.all(|viewport| viewport.repaint_delay == Duration::MAX)
    };
    window.harness.step();
    while !is_quiet(window) {
        assert!(start.elapsed() < LIMIT, "it never rests");
        std::thread::sleep(Duration::from_millis(5));
        window.harness.step();
    }
}

/// Where the window was `until_quiet`, so that it is as it was when `area` was read.
fn pixels(window: &mut Window, area: Rect, is_so: impl Fn([u8; 3]) -> bool) -> usize {
    let image = window.harness.render().unwrap();
    let columns = area.left() as u32..area.right() as u32;
    let rows = area.top() as u32..area.bottom() as u32;
    let all = rows.flat_map(|y| columns.clone().map(move |x| (x, y)));
    all.filter(|&(x, y)| {
        let [r, g, b, _] = image.get_pixel(x, y).0;
        is_so([r, g, b])
    })
    .count()
}

/// The picture of `name`, without its edge.
fn inside(window: &Window, name: &str) -> Rect {
    let cell = cell(window, name);
    let shape = if name == "b" { 2.0 / 3.0 } else { 1.5 };
    let width = (cell.height() * shape).min(cell.width());
    Rect::from_center_size(cell.center(), vec2(width, width / shape)).shrink(2.0)
}

#[test]
fn only_the_pictures_are_left_and_closer_together() {
    let fixture = marked();
    let mut window = fixture.loaded_window(6);
    let (a, b) = (cell(&window, "a"), cell(&window, "b"));
    window.click(ONLY);
    assert!(window.app().settings.thumbnails_only);
    let (bare_a, bare_b) = (cell(&window, "a"), cell(&window, "b"));
    assert!(bare_a.height() < a.height() - 30.0, "{bare_a:?} {a:?}");
    let gap = bare_b.left() - bare_a.right();
    assert!(gap < b.left() - a.right() && gap > 0.0, "{gap}");
    // No buttons under the pointer, but still what a screen reader says.
    window.cell("a.png, 4 stars").hover();
    window.harness.run();
    assert!(!has(&window, "5 stars (5)"));
    window.cell("b.png, 5 stars, label Red");
    window.cell("c.png, rejected");
    window.click(ONLY);
    assert_eq!(cell(&window, "a"), a);
    window.cell("a.png, 4 stars").hover();
    window.harness.run();
    assert!(has(&window, "5 stars (5)"));
}

#[test]
fn marks_stand_on_a_dark_ground_only_where_there_are_any() {
    let fixture = marked();
    for name in ["g", "h"] {
        let black = RgbImage::from_pixel(60, 40, Rgb([0, 0, 0]));
        black.save(fixture.path(&format!("{name}.png"))).unwrap();
    }
    fixture.write("g.xmp", sidecar(r#"xmp:Rating="4""#));
    for size in [130.0, 220.0] {
        let mut window = fixture.loaded_window(8);
        window.app().settings.thumbnail_size = size;
        window.app().settings.thumbnails_only = true;
        until_quiet(&mut window);
        let empty = inside(&window, "e");
        assert_eq!(dark(&mut window, empty), 0);
        for name in ["a", "b", "d"] {
            let picture = inside(&window, name);
            let upper = Rect::from_min_max(picture.min, picture.center() + vec2(9e9, 0.0));
            let upper = upper.intersect(picture);
            assert!(dark(&mut window, picture) > 100, "{name} {size}");
            assert_eq!(dark(&mut window, upper), 0, "{name} {size}");
        }
        let is_light = |color: [u8; 3]| color.iter().all(|&v| v > 200);
        for (name, least, most) in [("g", 60, 9999), ("h", 0, 0)] {
            let picture = inside(&window, name);
            let light = pixels(&mut window, picture, is_light);
            assert!((least..=most).contains(&light), "{name} {size}: {light}");
        }
        // The plate of the tall one is in its cell, not over the next one.
        let whole = cell(&window, "b");
        let beside = Rect::from_min_max(whole.right_top(), whole.right_bottom() + vec2(2.0, 0.0));
        let ground = dark(&mut window, beside);
        assert_eq!(ground, 2 * whole.height() as usize, "only the gap");
    }
}

#[test]
fn the_name_and_the_edits_are_in_the_tooltip() {
    let fixture = marked();
    fixture.write("e.xmp", "<not xmp");
    fixture.write("g.jpg", jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None));
    fixture.write("g.cr3", "raw");
    let mut window = fixture.loaded_window(7);
    window.click(ONLY);
    for (name, texts) in [
        ("g", &["g.", "Rated together with g."][..]),
        ("a", &["a.png"][..]),
        ("f", &["f.png", "Edited"]),
        ("e", &["e.png", "could not be read"]),
    ] {
        let at = cell(&window, name).center();
        window.harness.hover_at(at);
        window.harness.run_steps(8);
        for text in texts {
            let labels = window.harness.query_all_by_role(Role::Label);
            let labels: Vec<_> = labels
                .filter_map(|it| it.accesskit_node().value())
                .filter(|it| it.starts_with(&format!("{name}.")))
                .collect();
            assert!(
                labels.iter().any(|it| it.contains(text)),
                "{text}: {labels:?}"
            );
        }
    }
}

#[test]
fn keys_and_clicks_are_for_the_photos_as_before() {
    let fixture = marked();
    let mut window = fixture.loaded_window(6);
    window.click(ONLY);
    window.click_cell("e.png", Modifiers::NONE);
    window.press(Key::Num3);
    assert_eq!(window.rating("e"), Some(Rating::Stars(3)));
    window.click_cell("f.png", CMD);
    window.press(Key::X);
    for name in ["e", "f"] {
        assert_eq!(window.rating(name), Some(Rating::Rejected));
    }
    assert_eq!(window.rating("a"), Some(Rating::Stars(4)));
    // A click where the stars stand only selects.
    window.harness.run_steps(30);
    let picture = inside(&window, "a");
    let at = picture.left_bottom() + vec2(8.0, -8.0);
    for pressed in [true, false] {
        window.harness.event(Event::PointerMoved(at));
        window.harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
    window.harness.run();
    assert_eq!(window.selected(), ["a"]);
    assert_eq!(window.rating("a"), Some(Rating::Stars(4)));
}

/// Many small photos, called p000 and so on.
fn many(count: usize) -> Fixture {
    let fixture = Fixture::new();
    let image = jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None);
    for n in 0..count {
        fixture.write(&format!("p{n:03}.jpg"), &image);
    }
    fixture
}

#[test]
fn the_photo_that_is_looked_at_stays_in_view() {
    let fixture = many(200);
    let mut window = fixture.loaded_window(200);
    window.click_cell("p000.jpg", Modifiers::NONE);
    for _ in 0..12 {
        window.press(Key::ArrowDown);
    }
    let name = window.selected().remove(0);
    let is_in_view = |window: &Window| {
        let cell = cell(window, &name);
        let bar = window.harness.get_by_label(ONLY).rect();
        cell.top() > 60.0 && cell.bottom() < bar.top()
    };
    assert!(is_in_view(&window));
    for _ in 0..2 {
        window.click(ONLY);
        assert!(is_in_view(&window), "{name}");
        assert_eq!(window.selected(), [name.as_str()]);
    }
}

fn turn_wheel(window: &mut Window, at: Pos2, by: Vec2) {
    window.harness.hover_at(at);
    window.harness.step();
    window.harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: by,
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: MouseWheelSource::Unknown,
    });
    window.harness.run_steps(12);
}

/// The part of the window that the photos have.
fn view(window: &Window) -> Rect {
    let bar = window.harness.get_by_label(ONLY).rect();
    let up = window
        .harness
        .get_by_label("Go to the parent folder (Cmd+Up)");
    let left_top = Pos2::new(bar.left(), up.rect().bottom() + 3.0);
    Rect::from_min_max(left_top, Pos2::new(bar.left(), bar.top() - 5.0))
}

#[test]
fn the_highlight_is_not_lost_when_the_cells_change_their_height() {
    let fixture = many(200);
    for size in [vec2(1200.0, 800.0), vec2(900.0, 600.0)] {
        // In the last whole row, with only the pictures.
        let mut window = Window::new(fixture.window_config(), size, 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (200, 200));
        window.app().settings.thumbnails_only = true;
        window.harness.run_steps(3);
        for _ in 0..12 {
            window.press(Key::ArrowDown);
        }
        let name = window.selected().remove(0);
        window.click(ONLY);
        let (place, room) = (cell(&window, &name), view(&window));
        assert!(
            place.bottom() <= room.bottom() && place.top() >= room.top(),
            "{size:?}: {place:?} {room:?}"
        );

        // Cut off at the top, so that only the name and the stars are left.
        let middle = Pos2::new(size.x / 2.0, room.center().y);
        let down = place.bottom() - room.top() - 24.0;
        turn_wheel(&mut window, middle, vec2(0.0, -down));
        let left = cell(&window, &name).bottom() - room.top();
        assert!((10.0..40.0).contains(&left), "{left}");
        window.click(ONLY);
        let place = cell(&window, &name);
        assert!(place.top() >= room.top(), "{size:?}: {place:?} {room:?}");
        assert_eq!(window.selected(), [name.as_str()]);
        window.app().settings.thumbnails_only = false;
        window.harness.run_steps(3);
    }
}

#[test]
fn undo_names_a_photo_whose_marks_are_out_of_view() {
    let fixture = many(200);
    let mut window = fixture.loaded_window(200);
    window.app().settings.thumbnails_only = true;
    window.harness.run_steps(3);
    window.click_cell("p000.jpg", Modifiers::NONE);
    window.press(Key::Num4);
    window.press_with(CMD, Key::Z);
    assert!(!has(&window, "Undone for"), "it can be seen");
    window.press(Key::Num4);
    let (place, room) = (cell(&window, "p000"), view(&window));
    // The lower edge is still there, below the picture.
    let down = place.bottom() - room.top() - 22.0;
    turn_wheel(&mut window, Pos2::new(600.0, 400.0), vec2(0.0, -down));
    window.press_with(CMD, Key::Z);
    assert!(has(&window, "Undone for “p000.jpg”: now no rating"));
}

#[test]
fn the_line_around_a_selected_stack_is_whole() {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(WHITE));
    for n in 0..4 {
        let bytes = jpeg(&image, Some(Exif::at(1000 + n * 100).bytes()));
        fixture.write(&format!("s{n}.jpg"), bytes);
    }
    let mut window = fixture.window();
    window.app().open(fixture.folder.path().to_owned());
    window.app().settings.thumbnails_only = true;
    window.until("the stack", |app| {
        app.library.progress() == (4, 4) && app.selection.visible().len() == 1
    });
    window.click_cell("s0.jpg, closed stack of 4 photos", Modifiers::NONE);
    until_quiet(&mut window);
    let cell = cell(&window, "s0");
    let middle = cell.center().y - 20.0..=cell.center().y + 20.0;
    // The other photos of the stack look out behind it.
    let edge = cell.left() + (cell.height() - 8.0) * 1.5;
    let line = Rect::from_x_y_ranges(edge - 4.0..=edge + 0.5, middle);
    // Blue and green, and much less red.
    let is_line = |[r, g, b]: [u8; 3]| g > 150 && b > 150 && r < 130;
    let count = pixels(&mut window, line, is_line);
    assert!(count >= 40, "{count}");
}

#[test]
fn a_new_folder_is_named_in_its_cell() {
    let fixture = marked();
    fs::create_dir(fixture.path("Out")).unwrap();
    let mut window = fixture.window_with(working(&fixture));
    window.until("the photos", |app| app.library.progress() == (6, 6));
    window.app().settings.thumbnail_size = 130.0;
    window.click(ONLY);
    let folder = window.cell("Out, folder").rect();
    let at = Pos2::new(folder.center().x, 730.0);
    window.harness.hover_at(at);
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
    window.harness.run_steps(2);
    window.click("New folder");
    window.until_text("Name of the new folder");
    window.harness.run_steps(2);
    let field = window
        .harness
        .get_by_role_and_label(Role::TextInput, "Name of the new folder")
        .rect();
    let new = window.cell("New folder, folder").rect();
    assert!(new.contains_rect(field), "{field:?} {new:?}");
    window.harness.event(Event::Text("Mine".into()));
    window.harness.run_steps(2);
    window.press(Key::Enter);
    window.until("the name", |app| !app.is_naming_folder());
    assert!(fixture.path("Mine").is_dir());
}

fn bar(window: &Window) -> Vec<(&'static str, Rect)> {
    let of = |text| (text, window.harness.get_by_label(text).rect());
    let size = "Size of the thumbnails";
    ["Auto-advance", ONLY, "Gallery", "Filmstrip", size]
        .map(of)
        .into()
}

/// Returns while it is going on.
fn rename_all(window: &mut Window) {
    let ids = window.app().selection.visible().to_vec();
    let count = ids.len();
    let names = ids.iter().zip(0..);
    let order = Order::Rename(names.map(|(id, n)| (*id, format!("q{n:03}"))).collect());
    let library = &mut window.app().library;
    library.prepare_files(&ids, order, OnClash::Skip).unwrap();
    let start = Instant::now();
    let plan = loop {
        let library = &mut window.app().library;
        library.poll();
        if let Some(prepared) = library.take_prepared() {
            break prepared.plan;
        }
        assert!(start.elapsed() < LIMIT);
        std::thread::sleep(Duration::from_millis(1));
    };
    window.app().library.run_files(plan);
    window.until_text(&format!("Renaming {count} photos in"));
}

#[test]
fn the_bar_fits_with_work_on_files_going_on() {
    const COUNT: usize = 700;
    for (width, has_words) in [(900.0, false), (1440.0, true)] {
        let fixture = many(COUNT);
        let mut window = Window::new(working(&fixture), vec2(width, 600.0), 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (COUNT, COUNT));
        window.press_with(CMD, Key::A);
        let before = bar(&window);
        rename_all(&mut window);
        // Nothing moves, and all of it is side by side.
        assert_eq!(bar(&window), before);
        let mut edge = window.harness.get_by_label("Stop").rect().right();
        for (name, rect) in before {
            assert!(rect.left() >= edge, "{width}: {name} {rect:?} {edge}");
            assert!(rect.right() <= width && rect.bottom() <= 600.0, "{name}");
            edge = rect.right();
        }
        // The details have a line for the size of a file.
        let words = window.harness.query_all_by_label("Size");
        let slider = window.harness.get_by_label("Size of the thumbnails").rect();
        let has_word = words
            .into_iter()
            .any(|word| (word.rect().center().y - slider.center().y).abs() < 8.0);
        assert_eq!(has_word, has_words, "{width}");
        // Neither number is cut: how many are done, and how many are selected.
        let labels = window.harness.get_all_by_role(Role::Label);
        let labels: Vec<_> = labels
            .filter_map(|it| it.accesskit_node().value())
            .collect();
        assert!(
            labels.iter().any(|it| it.ends_with(" of 700")),
            "{labels:?}"
        );
        // What is going on has room for its words, too.
        let work = window
            .harness
            .get_by_label_contains("Renaming 700 photos in")
            .rect();
        assert!(work.width() > 120.0, "{width}: {work:?}");
        window.app().library.stop_files();
        window.until("the end", |app| !app.library.is_working_on_files());
    }
}

#[test]
fn a_narrow_window_has_icons_that_do_the_same() {
    let fixture = marked();
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (6, 6));
    // They look like checkboxes, not like the views beside them.
    for name in [ONLY, "Auto-advance"] {
        window.harness.get_by_role_and_label(Role::CheckBox, name);
    }
    window.click(ONLY);
    window.click("Auto-advance");
    let settings = window.app().settings.clone();
    assert!(settings.thumbnails_only && settings.auto_advance);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["a"]);
    window.click(ONLY);
    assert!(!window.app().settings.thumbnails_only);
}

/// Made-up pictures with a sky and a ground, wide and tall, light and dark, in many
/// states, among them two bursts.
fn scenery(count: u32) -> Fixture {
    let fixture = Fixture::new();
    for n in 0..count {
        let (width, height) = if n % 5 == 2 { (800, 1200) } else { (1200, 800) };
        let hue = (n * 47 % 200) as u8;
        let is_dark = n % 7 == 4;
        let image = RgbImage::from_fn(width, height, |x, y| {
            let light = (y * 160 / height) as u8;
            let sun = (x as f32 - width as f32 * 0.7).hypot(y as f32 - height as f32 * 0.3);
            let color = if sun < 90.0 {
                [255, 246, 220]
            } else if y > height * 2 / 3 {
                [60 + hue / 3, 110, 50 + light / 4]
            } else {
                [
                    light + hue / 4,
                    90 + light / 2,
                    220 - (x * 60 / width) as u8,
                ]
            };
            Rgb(if is_dark { color.map(|v| v / 6) } else { color })
        });
        // 3 to 5 and 9 to 16 are bursts.
        let is_next = matches!(n, 4 | 5 | 10..=16);
        let start = (3..=5)
            .contains(&n)
            .then_some(3)
            .or((9..=16).contains(&n).then_some(9));
        let millis = match start {
            Some(start) if is_next => start * 2000 + (n - start) * 200,
            _ => n * 2000,
        };
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("IMG_{:04}.jpg", 1000 + n), bytes);
        let attributes = match n % 9 {
            0 => r#"xmp:Rating="5" crs:ProcessVersion="15.4" crs:Exposure2012="+0.60""#,
            1 => r#"xmp:Rating="3" xmp:Label="Green""#,
            2 => r#"xmp:Rating="5" xmp:Label="Red""#,
            3 => r#"xmp:Rating="4""#,
            6 => r#"xmp:Rating="-1""#,
            7 => r#"xmp:Label="Purple""#,
            _ => continue,
        };
        fixture.write(&format!("IMG_{:04}.xmp", 1000 + n), sidecar(attributes));
    }
    fixture.write("IMG_1019.xmp", "<not xmp");
    fs::create_dir(fixture.path("Selects")).unwrap();
    fixture
}

fn save(window: &mut Window, name: &str) {
    if window.app().settings.view == View::Filmstrip {
        window.harness.run_ok();
        window.until("the large image", |app| {
            let is_there = |id| app.library.has_image(id, Size::Large, Look::Edited);
            app.selection.focused().is_none_or(is_there)
        });
        window.harness.run_steps(6);
    }
    window.harness.run_ok();
    // Until the last sorting is done.
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

const SIZES: [(f32, f32); 2] = [(900.0, 600.0), (1440.0, 900.0)];

/// `CULLER_FRAMES=<folder> cargo test -p culler-app --test views -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_thumbnails_only() {
    let fixture = scenery(40);
    for size in SIZES {
        for scale in [1.0, 2.0] {
            let mut window = Window::new(fixture.window_config(), size.into(), scale);
            window.app().open(fixture.folder.path().to_owned());
            window.until("the photos", |app| app.library.progress() == (40, 40));
            std::thread::sleep(Duration::from_millis(400));
            window.harness.run_ok();
            let name = |what: &str| format!("{what}-{}-{scale}x", size.0);
            // The windows share their settings.
            window.app().settings.thumbnails_only = false;
            window.app().settings.thumbnail_size = 200.0;
            save(&mut window, &name("gallery"));
            window.click(ONLY);
            window.click_cell("IMG_1001.jpg, 3 stars, label Green", Modifiers::NONE);
            window.click_cell("IMG_1002.jpg, 5 stars, label Red", CMD);
            window.click_cell("IMG_1006.jpg, rejected", CMD);
            // A closed stack.
            window.click_cell("IMG_1003.jpg, 4 stars, closed stack of 3 photos", CMD);
            save(&mut window, &name("only"));
            window.app().settings.thumbnail_size = 130.0;
            let at = cell(&window, "IMG_1000").center();
            window.harness.hover_at(at);
            window.harness.run_steps(8);
            save(&mut window, &name("only-small"));
        }
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_filmstrip() {
    let fixture = scenery(40);
    for size in SIZES {
        for scale in [1.0, 2.0] {
            let mut window = Window::new(fixture.window_config(), size.into(), scale);
            window.app().open(fixture.folder.path().to_owned());
            window.app().settings.view = View::Gallery;
            window.app().settings.thumbnails_only = false;
            window.until("the photos", |app| app.library.progress() == (40, 40));
            std::thread::sleep(Duration::from_millis(400));
            window.harness.run_ok();
            let name = |what: &str| format!("{what}-{}-{scale}x", size.0);
            window.click("Filmstrip");
            window.press_with(CMD, Key::D);
            save(&mut window, &name("strip-none"));
            // Rated ones, a rejected one and a part of a stack are in view.
            window.app().run(Command::Move {
                dx: 1,
                dy: 0,
                extend: false,
            });
            for extend in [false, false, true] {
                window.harness.run_steps(2);
                window.app().run(Command::Move {
                    dx: 1,
                    dy: 0,
                    extend,
                });
            }
            save(&mut window, &name("strip"));
            window.click(ONLY);
            for _ in 0..3 {
                window.press(Key::ArrowRight);
            }
            save(&mut window, &name("strip-only"));
            for _ in 0..4 {
                window.press(Key::ArrowRight);
            }
            window.until("the size", |app| app.loupe_view().is_some());
            window.press(Key::Z);
            save(&mut window, &name("strip-zoomed-in"));
            window.press(Key::Z);
            window.click(ONLY);
            for _ in 0..40 {
                window.press(Key::ArrowLeft);
            }
            for key in [Key::Num5, Key::Num6, Key::ArrowRight, Key::Num5, Key::Num7] {
                window.press(key);
            }
            window.app().settings.folds_more_filters = false;
            window.harness.run_steps(20);
            save(&mut window, &name("strip-more-filters"));
            window.app().settings.folds_more_filters = true;
        }
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_bar_with_work_on_files() {
    for size in SIZES {
        let fixture = many(700);
        let mut window = Window::new(working(&fixture), size.into(), 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (700, 700));
        window.press_with(CMD, Key::A);
        rename_all(&mut window);
        let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
        let image = window.harness.render().unwrap();
        let name = format!("work-on-files-{}-1x.png", size.0);
        image.save(folder.join(name)).unwrap();
        window.app().library.stop_files();
        window.until("the end", |app| !app.library.is_working_on_files());
    }
}
