//! The filter bar is as tall as its columns need, until the user drags its edge.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_core::Section;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::kittest::Queryable;
use support::*;
use window::Window;

const LEAST: f32 = 170.0;
/// The heading, the box above the keywords, and the edge.
const AROUND: f32 = 25.0 + 22.0 + 6.0;
const ROW: f32 = 22.0;

/// Photos with one keyword each, all different.
fn keywords(count: usize) -> Fixture {
    let fixture = Fixture::new();
    for number in 0..count {
        add(&fixture, "", number);
    }
    fixture
}

fn add(fixture: &Fixture, folder: &str, number: usize) {
    fixture.photo(&format!("{folder}p{number:02}.jpg"), RED);
    let keyword = format!("Word {number:02}");
    fixture.write(&format!("{folder}p{number:02}.xmp"), about(&[&keyword], ""));
}

fn opened(fixture: &Fixture, size: (f32, f32), count: usize) -> Window {
    let mut window = Window::new(fixture.window_config(), size.into(), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.app().settings.shows_filter = true;
    window.app().settings.filter_columns = vec![title(Section::Keywords)];
    read(&mut window, count);
    window
}

/// Waits until all is read and the bar has had the time to follow.
fn read(window: &mut Window, count: usize) {
    window.until("the photos", |app| app.library.progress() == (count, count));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_steps(60);
}

fn title(section: Section) -> String {
    section.title().to_owned()
}

/// Of the bar, from the toolbar to the path bar.
fn height(window: &Window) -> f32 {
    let parent = window
        .harness
        .get_by_label("Go to the parent folder (Cmd+Up)");
    let plus = window.harness.get_by_label("Add a column");
    // The margins inside the bar and of the path bar.
    (parent.rect().top() - 3.0 - (plus.rect().top() - 2.0)).round()
}

fn pointer(window: &mut Window, pos: Pos2) {
    window.harness.event(Event::PointerMoved(pos));
    window.harness.step();
}

fn button(window: &mut Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

fn edge(window: &Window) -> Pos2 {
    let parent = window
        .harness
        .get_by_label("Go to the parent folder (Cmd+Up)");
    pos2(400.0, parent.rect().top() - 6.0)
}

fn drag(window: &mut Window, by: f32) {
    let from = edge(window);
    window.harness.run_steps(40);
    pointer(window, from);
    button(window, from, true);
    pointer(window, from + vec2(0.0, by));
    button(window, from + vec2(0.0, by), false);
    window.harness.run_steps(40);
}

#[test]
fn it_is_as_tall_as_the_longest_column_within_limits() {
    for (count, size, expected) in [
        (3, (1200.0, 900.0), LEAST),
        (8, (1200.0, 900.0), AROUND + 8.0 * ROW),
        // Ten of them, and the field to find one.
        (20, (1200.0, 900.0), AROUND + 28.0 + 10.0 * ROW),
        // Half of the room.
        (20, (900.0, 600.0), 224.0),
    ] {
        let fixture = keywords(count);
        let window = opened(&fixture, size, count);
        let height = height(&window);
        assert!((height - expected).abs() <= 1.0, "{count}: {height}");
    }
}

#[test]
fn the_last_option_is_in_view_where_the_columns_scroll() {
    let fixture = keywords(8);
    let mut window = opened(&fixture, (900.0, 900.0), 8);
    let columns = ["Keywords", "Edits", "File type", "Camera", "Lens", "ISO"];
    window.app().settings.filter_columns = columns.map(str::to_owned).into();
    window.harness.run_steps(5);
    assert!(window.harness.get_by_label("ISO").rect().right() > 900.0);
    assert_last_option_is_in_view(&window);

    // Also if they scroll only once the window is narrow.
    window.harness.set_size(vec2(1300.0, 900.0));
    window.harness.run_steps(5);
    window.click("Keywords");
    window.click("Move right");
    window.harness.run_steps(5);
    assert!(window.harness.get_by_label("ISO").rect().right() < 1300.0);
    window.harness.set_size(vec2(900.0, 900.0));
    window.harness.run_steps(5);
    assert!(window.harness.get_by_label("ISO").rect().right() > 900.0);
    assert_last_option_is_in_view(&window);
}

#[track_caller]
fn assert_last_option_is_in_view(window: &Window) {
    let last = window.harness.get_by_label("Word 07 (1)").rect().bottom();
    // The scroll bar and the part that can be dragged are below it.
    let end = edge(window).y;
    assert!((8.0..24.0).contains(&(end - last)), "{last} {end}");
}

#[test]
fn nothing_moves_under_a_pointer_that_rests_below_the_bar() {
    let fixture = keywords(1);
    std::fs::create_dir(fixture.path("many")).unwrap();
    for number in 0..60 {
        add(&fixture, "many/", number);
    }
    let mut window = opened(&fixture, (1200.0, 900.0), 1);
    assert_eq!(height(&window), LEAST);
    // On the folders, where the user has just clicked one.
    pointer(&mut window, pos2(100.0, 600.0));
    window.app().open(fixture.path("many"));
    read(&mut window, 60);
    assert_eq!(height(&window), LEAST);
    // On a photo, which stays where it is.
    pointer(&mut window, pos2(500.0, 600.0));
    assert_eq!(height(&window), LEAST);
    let before = window.cell("p05.jpg").rect();
    window.harness.run_steps(40);
    assert!(height(&window) > LEAST + 100.0);
    assert_eq!(window.cell("p05.jpg").rect(), before);
}

#[test]
fn it_follows_when_the_photos_of_subfolders_go() {
    let fixture = keywords(2);
    std::fs::create_dir(fixture.path("sub")).unwrap();
    for number in 2..10 {
        add(&fixture, "sub/", number);
    }
    let mut window = opened(&fixture, (1200.0, 900.0), 2);
    for (count, expected) in [(10, AROUND + 10.0 * ROW), (2, LEAST)] {
        window.click("Include subfolders");
        read(&mut window, count);
        pointer(&mut window, pos2(600.0, 700.0));
        window.harness.run_steps(40);
        assert!((height(&window) - expected).abs() <= 1.0, "{count}");
    }
}

#[test]
fn it_follows_the_columns_and_the_folder() {
    let fixture = keywords(8);
    std::fs::create_dir(fixture.path("few")).unwrap();
    std::fs::create_dir(fixture.path("many")).unwrap();
    add(&fixture, "few/", 1);
    for number in 0..10 {
        add(&fixture, "many/", number);
    }
    let mut window = opened(&fixture, (1200.0, 900.0), 8);
    window.click("Keywords");
    window.click("Remove this column");
    window.harness.run_steps(3);
    assert_eq!(height(&window), LEAST);
    window.click("Add a column");
    window.click("Keywords");
    window.harness.run_steps(3);
    let eight = height(&window);
    assert!((eight - AROUND - 8.0 * ROW).abs() <= 1.0, "{eight}");
    pointer(&mut window, pos2(600.0, 700.0));
    for (folder, count, expected) in [("few", 1, LEAST), ("many", 10, eight + 2.0 * ROW)] {
        window.app().open(fixture.path(folder));
        read(&mut window, count);
        assert_eq!(height(&window), expected, "{folder}");
    }
}

#[test]
fn it_stays_while_options_are_checked_and_numbers_come_in() {
    let fixture = keywords(8);
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = Window::new(config, vec2(1200.0, 900.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.app().settings.shows_filter = true;
    window.app().settings.filter_columns = vec![title(Section::Keywords), title(Section::FileType)];
    window.until("the list", |app| app.selection.visible().len() == 8);
    window.harness.run_steps(30);
    let before = height(&window);
    // The pointer is on the rows when the last photo is read.
    let at = window.harness.get_by_label("All keywords").rect().center();
    pointer(&mut window, at);
    gate.open();
    read(&mut window, 8);
    assert_eq!(height(&window), before, "nothing moves under the pointer");
    pointer(&mut window, pos2(600.0, 700.0));
    window.harness.run_steps(60);
    let after = height(&window);
    assert!((after - AROUND - 8.0 * ROW).abs() <= 1.0, "{after}");
    for name in ["Word 03", "JPEG"] {
        let option = window.harness.get_by_label_contains(name).rect().center();
        pointer(&mut window, option);
        button(&mut window, option, true);
        button(&mut window, option, false);
        window.harness.run_steps(60);
        assert_eq!(height(&window), after, "{name}");
    }
    let shown = window.shown();
    assert_eq!(shown, ["p03"]);
}

#[test]
fn a_dragged_height_is_kept_until_a_double_click_on_the_edge() {
    let fixture = keywords(8);
    std::fs::create_dir(fixture.path("few")).unwrap();
    add(&fixture, "few/", 1);
    let mut window = opened(&fixture, (1200.0, 900.0), 8);
    let fitting = height(&window);
    assert_eq!(window.app().settings.filter_height, None);
    drag(&mut window, 40.0);
    assert_eq!(height(&window), fitting + 40.0);
    assert_eq!(window.app().settings.filter_height, Some(fitting + 40.0));
    window.app().open(fixture.path("few"));
    read(&mut window, 1);
    assert_eq!(height(&window), fitting + 40.0);
    window.app().open(fixture.folder.path().to_owned());
    read(&mut window, 8);
    drop(window);

    let mut window = opened(&fixture, (1200.0, 900.0), 8);
    assert_eq!(height(&window), fitting + 40.0);
    window.harness.run_steps(40);
    let at = edge(&window);
    pointer(&mut window, at);
    for _ in 0..2 {
        // Both in one frame, since a frame of a test takes long.
        let click = [true, false].map(|pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.input_mut().events.extend(click);
        window.harness.step();
    }
    window.harness.run_steps(3);
    assert_eq!(window.app().settings.filter_height, None);
    assert_eq!(height(&window), fitting);
    assert!(window.selected().is_empty());
}
