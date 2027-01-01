//! “More filters” in the left panel, below the folders.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::Arc;

use culler_app::app::Mode;
use culler_app::settings::View;
use culler_app::tree::Tab;
use culler_core::{Name, Section, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{
    DroppedFile, Event, HoveredFile, Key, Modifiers, MouseWheelSource, MouseWheelUnit,
    PointerButton, Pos2, Rect, TouchPhase, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

const MORE: &str = "More filters";
const PLUS: &str = "Add a group";
const PIN: &str = "Keep the filter when another folder is opened";
const SMALL: (f32, f32) = (900.0, 600.0);
const LARGE: (f32, f32) = (1440.0, 900.0);

/// Photos with one keyword each, all different.
fn keywords(count: usize) -> Fixture {
    let fixture = Fixture::new();
    let image = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    for number in 0..count {
        fixture.write(&format!("p{number:02}.jpg"), &image);
        let keyword = format!("Word {number:02}");
        fixture.write(&format!("p{number:02}.xmp"), about(&[&keyword], ""));
    }
    fixture
}

fn opened(fixture: &Fixture, size: (f32, f32), count: usize) -> Window {
    let mut window = Window::new(fixture.window_config(), size.into(), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_steps(20);
    window
}

fn groups(window: &mut Window, sections: &[Section]) {
    let titles = sections.iter().map(|section| section.title().to_owned());
    window.app().settings.filter_columns = titles.collect();
    window.harness.run();
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

#[track_caller]
fn place(window: &Window, name: &str) -> Rect {
    window.harness.get_by_label(name).rect()
}

/// The names of all that has this role, and where each is.
fn all(window: &Window, role: Role) -> Vec<(String, Rect)> {
    let nodes = window.harness.query_all_by_role(role);
    let name = |node: egui_kittest::Node<'_>| {
        let label = node.accesskit_node().label().unwrap_or_default();
        (label, node.rect())
    };
    nodes.map(name).collect()
}

/// The options that are on screen, from the top.
fn options(window: &Window) -> Vec<String> {
    let mut boxes = all(window, Role::CheckBox);
    boxes.retain(|(label, _)| label.ends_with(')') && !label.starts_with("Show "));
    boxes.sort_by(|(_, a), (_, b)| a.top().total_cmp(&b.top()));
    boxes.into_iter().map(|(label, _)| label).collect()
}

/// Every photo, folder and large picture, and the path above them.
fn picture(window: &Window) -> Vec<(String, Rect)> {
    let mut all: Vec<_> = [Role::ListBoxOption, Role::Image, Role::Button]
        .into_iter()
        .flat_map(|role| all(window, role))
        .filter(|(_, rect)| rect.top() > 80.0 && (rect.left() > 221.0 || rect.top() < 110.0))
        .collect();
    all.retain(|(label, _)| !label.is_empty());
    all
}

fn point(window: &mut Window, at: Pos2) {
    window.harness.event(Event::PointerMoved(at));
    window.harness.step();
}

fn button(at: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn drag(window: &mut Window, from: Pos2, to: Pos2) {
    window.harness.run_steps(40);
    point(window, from);
    window.harness.event(button(from, true));
    window.harness.step();
    for part in [0.3, 0.6, 1.0] {
        point(window, from + (to - from) * part);
    }
    window.harness.run_steps(3);
    window.harness.event(button(to, false));
    window.harness.run_steps(10);
}

fn double_click(window: &mut Window, at: Pos2) {
    window.harness.run_steps(40);
    point(window, at);
    for _ in 0..2 {
        // Both in one frame, since a frame of a test takes long.
        let click = [true, false].map(|pressed| button(at, pressed));
        window.harness.input_mut().events.extend(click);
        window.harness.step();
    }
    window.harness.run_steps(5);
}

fn scroll(window: &mut Window, at: Pos2, by: f32) {
    window.harness.event(Event::PointerMoved(at));
    window.harness.event(Event::MouseWheel {
        source: MouseWheelSource::Unknown,
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, by),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    window.harness.run_steps(40);
}

/// Where the section begins: its line is a little above the buttons.
fn top(window: &Window) -> f32 {
    place(window, PLUS).top() - 7.0
}

/// On the line between the folders and the section.
fn line(window: &Window) -> Pos2 {
    pos2(60.0, top(window) + 3.0)
}

/// Where the left panel begins and ends.
fn panel(window: &Window, height: f32) -> (f32, f32) {
    let status = place(window, "Auto-advance");
    assert!(status.top() > height - 40.0);
    (place(window, "Places").top(), status.top() - 5.0)
}

/// So many folders beside the photos.
fn with_folders(count: usize) -> Fixture {
    let fixture = keywords(30);
    for number in 0..count {
        fs::create_dir(fixture.path(&format!("F{number:02}"))).unwrap();
    }
    fixture
}

fn rows(window: &Window) -> Vec<(String, Rect)> {
    let mut rows = all(window, Role::ListBoxOption);
    rows.retain(|(_, rect)| rect.left() < 20.0 && rect.height() < 30.0);
    rows
}

#[track_caller]
fn until_row(window: &mut Window, name: &str) {
    let start = Instant::now();
    while !rows(window).iter().any(|(row, _)| row == name) {
        assert!(start.elapsed() < LIMIT, "waited too long for {name}");
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The button to clear the filter says how many checks are in the section.
fn count(window: &Window) -> Option<String> {
    let clear = window.harness.query_by_label("Clear all filters")?;
    clear.accesskit_node().description()
}

/// Only the title is left.
fn is_low(window: &Window) -> bool {
    let has_groups = window
        .harness
        .query_all_by_label_contains("Change the group ");
    has_groups.count() == 0
}

/// Drags the line down until only the title is left.
fn lower(window: &mut Window) {
    let from = line(window);
    drag(window, from, pos2(from.x, 890.0));
    window.harness.run_steps(12);
}

#[test]
fn it_is_always_below_the_folders_also_for_who_had_it_hidden() {
    let fixture = keywords(30);
    let file = fixture.settings_file();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    for size in [SMALL, LARGE] {
        let old = r#"{"shows_filter": false, "filter_height": 240.0, "pins_filter": true}"#;
        fs::write(&file, old).unwrap();
        let mut window = opened(&fixture, size, 30);
        assert!(window.app().settings.pins_filter);
        window.app().settings.pins_filter = false;
        window.harness.run();
        let title = place(&window, MORE);
        assert!(title.top() > top(&window) && title.right() <= 220.0);
        for tab in ["Favorites", "Volumes", "Places"] {
            window.click(tab);
            window.harness.run_steps(12);
            for name in [PLUS, PIN, "Edits", "Not edited (30)"] {
                let place = place(&window, name);
                assert!(place.right() <= 220.0, "{name} {place:?}");
                assert!(place.top() > top(&window), "{name}");
            }
        }
        assert!(top(&window) > rows(&window)[0].1.bottom());
    }
}

#[test]
fn dragged_down_only_its_title_is_left_and_no_photo_moves() {
    let fixture = keywords(30);
    for size in [SMALL, LARGE] {
        for view in [View::Gallery, View::Filmstrip] {
            let _ = fs::remove_file(fixture.settings_file());
            let mut window = opened(&fixture, size, 30);
            window.app().settings.view = view;
            window.harness.run_steps(40);
            let (_, end) = panel(&window, size.1);
            let from = line(&window);
            drag(&mut window, from, from - vec2(0.0, 30.0));
            let (at, before) = (top(&window), picture(&window));
            window.click("JPEG (30)");
            let photos = picture(&window);
            assert_eq!(photos.len(), before.len());
            lower(&mut window);
            assert!(end - top(&window) < 32.0, "{} {end}", top(&window));
            assert!(!has(&window, "Edits") && !has(&window, "JPEG (30)"));
            assert_eq!(picture(&window), photos, "{size:?} {view:?}");
            // The title says that something is checked, and so does the toolbar.
            let title = place(&window, "More filters, 1 checked");
            assert!(title.right() <= place(&window, PLUS).left());
            assert!(title.bottom() <= end + 1.0);
            assert!(has(&window, "JPEG"));
            assert_eq!(count(&window).unwrap(), "1 checked in “More filters”");

            // A click opens it as high as it was, and the next key is for the photos.
            window.click("More filters, 1 checked");
            window.harness.run_steps(12);
            assert!((top(&window) - at).abs() < 1.0);
            assert!(has(&window, "JPEG (30)") && !has(&window, "JPEG"));
            assert_eq!(picture(&window), photos, "{size:?} {view:?}");
            window.press(Key::ArrowRight);
            assert_eq!(window.selected(), ["p00"]);
            window.click("Clear all filters");
            lower(&mut window);
            assert!(is_low(&window));
        }
        // It is remembered, with its height.
        let share = 0.3;
        let mut window = opened(&fixture, size, 30);
        assert!(is_low(&window));
        window.app().settings.filter_share = share;
        window.harness.get_by_label(MORE).focus();
        window.harness.run();
        window.press(Key::Enter);
        window.harness.run_steps(12);
        assert!(has(&window, "Edits"));
        assert_eq!(window.app().settings.filter_share, share);
    }
}

#[test]
fn dragging_the_line_up_opens_it_at_its_last_height() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    let half = top(&window);
    let from = line(&window);
    drag(&mut window, from, from - vec2(0.0, 60.0));
    let high = top(&window);
    assert!(high < half - 50.0);
    lower(&mut window);
    // A little is not enough.
    let from = line(&window);
    drag(&mut window, from, from - vec2(0.0, 12.0));
    assert!(is_low(&window));
    drag(&mut window, from, from - vec2(0.0, 120.0));
    assert!((top(&window) - high).abs() < 1.5, "{} {high}", top(&window));
    // Beyond that it follows the pointer.
    lower(&mut window);
    let from = line(&window);
    drag(&mut window, from, pos2(from.x, high - 40.0));
    assert!((top(&window) - high + 43.0).abs() < 4.0, "{}", top(&window));
    // A double click is half and half, whatever it was.
    for _ in 0..2 {
        let at = line(&window);
        double_click(&mut window, at);
        assert!((top(&window) - half).abs() < 1.0);
        assert!(has(&window, "Edits"));
        lower(&mut window);
    }
}

#[test]
fn a_double_click_on_the_title_opens_it_and_checks_nothing() {
    let fixture = keywords(3);
    let sections = [
        Section::Edits,
        Section::FileType,
        Section::Camera,
        Section::Lens,
        Section::Iso,
        Section::Aperture,
        Section::Shutter,
        Section::Focal,
        Section::Orientation,
        Section::AspectRatio,
        Section::ColorMode,
        Section::DateModified,
        Section::Keywords,
    ];
    for from_left in [20.0, 80.0] {
        let mut window = opened(&fixture, LARGE, 3);
        window.app().settings.filter_share = 0.9;
        groups(&mut window, &sections);
        window.app().settings.folds_more_filters = true;
        window.harness.run_steps(12);
        let at = place(&window, MORE).center();
        let folded = window.app().settings.folded_filters.clone();
        slow_double_click(&mut window, pos2(from_left, at.y));
        assert!(has(&window, "Edits"));
        assert!(!window.app().filter.is_on());
        assert_eq!(window.app().settings.folded_filters, folded);
    }
}

#[test]
fn a_click_on_the_title_folds_it_too_and_a_second_one_opens_no_folder() {
    let fixture = keywords(3);
    for number in 0..30 {
        fs::create_dir(fixture.path(&format!("F{number:02}"))).unwrap();
    }
    let mut window = opened(&fixture, SMALL, 3);
    window.click("Open the folder Photos");
    until_row(&mut window, "F00");
    window.harness.run_steps(12);
    let (before, at) = (top(&window), place(&window, MORE).center());
    slow_double_click(&mut window, at);
    assert!(is_low(&window));
    let below = |row: &(String, Rect)| row.1.contains(at);
    assert!(rows(&window).iter().any(below), "a folder is there now");
    let folder = window.app().settings.last_folder.clone();
    assert_eq!(folder.as_deref(), Some(fixture.folder.path()));
    window.click(MORE);
    window.harness.run_steps(12);
    assert!((top(&window) - before).abs() < 1.0);
    // The pin beside it is a button of its own.
    window.click(PIN);
    assert!(!is_low(&window) && window.app().settings.pins_filter);
}

#[test]
fn what_came_while_only_the_title_was_left_is_listed_at_once() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    window.app().settings.filter_share = 0.9;
    groups(
        &mut window,
        &[
            Section::Keywords,
            Section::Edits,
            Section::FileType,
            Section::Camera,
            Section::Lens,
            Section::Iso,
            Section::Aperture,
            Section::Shutter,
            Section::Focal,
            Section::Orientation,
            Section::AspectRatio,
            Section::ColorMode,
            Section::DateModified,
        ],
    );
    window.click(MORE);
    assert!(is_low(&window));
    fixture.write("p00.xmp", about(&["Another"], ""));
    let id = window.id("p00");
    window.until("the keyword", |app| {
        let photo = app.photo(id).unwrap();
        photo.xmp.keywords.iter().any(|word| word == "Another")
    });
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_steps(5);
    window.click(MORE);
    window.harness.run_steps(5);
    assert!(has(&window, "Another (1)"));
}

#[test]
fn the_number_beside_clear_is_explained_and_counts_all_that_is_not_in_view() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    window.click("Show photos without a rating (3)");
    window.click("Not edited (3)");
    let at = place(&window, "Clear all filters").center();
    point(&mut window, at);
    window.harness.run_steps(12);
    let tip = "Clear all filters. 1 checked in “More filters”.";
    assert!(has(&window, tip));
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    window.harness.run_steps(12);
    assert_eq!(count(&window).as_deref(), Some("2 checked"));
    let at = place(&window, "Clear all filters").center();
    point(&mut window, at);
    window.harness.run_steps(12);
    assert!(has(&window, "Clear all filters. 2 checked."));
}

#[test]
fn the_buttons_in_the_title_work_while_only_that_is_shown() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, SMALL, 3);
    lower(&mut window);
    window.click(PIN);
    assert!(window.app().settings.pins_filter);
    assert!(is_low(&window), "it stays as it is");
    window.click(PLUS);
    window.click("Keywords");
    window.harness.run_steps(20);
    assert!(!is_low(&window));
    let (_, end) = panel(&window, 600.0);
    let last = place(&window, "Word 00 (1)");
    assert!(
        last.top() > top(&window) && last.bottom() <= end,
        "{last:?}"
    );
}

/// No folder, one without anything, and one with only folders.
#[test]
fn without_photos_it_is_still_in_order() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.path("none")).unwrap();
    let mut window = Window::new(fixture.window_config(), SMALL.into(), 1.0);
    for folder in [None, Some("none"), Some("")] {
        if let Some(folder) = folder {
            window.app().open(fixture.path(folder));
            window.until("the folder", |app| app.library.is_listed());
        }
        window.harness.run_steps(12);
        let title = place(&window, PLUS);
        assert!(title.bottom() < 567.0);
        // Its groups can be chosen all the same.
        let (_, end) = panel(&window, 600.0);
        let first = place(&window, "Edits");
        assert!(
            first.top() > title.top() && first.bottom() < end,
            "{first:?}"
        );
        assert!(!has(&window, "Clear all filters"));
    }
}

#[test]
fn it_goes_and_comes_back_with_the_folders() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, SMALL, 3);
    window.click("Not edited (3)");
    for is_low in [false, true] {
        window.app().settings.folds_more_filters = is_low;
        window.harness.run_steps(12);
        let at = top(&window);
        let is_there = |window: &mut Window| {
            window.harness.run_steps(12);
            assert_eq!(count(window).unwrap(), "1 checked in “More filters”");
            assert_eq!(window.app().settings.folds_more_filters, is_low);
            let is_there = has(window, PLUS);
            assert_eq!(has(window, "Include subfolders"), is_there);
            assert_eq!(has(window, "Not edited (3)"), is_there && !is_low);
            assert_eq!(
                has(window, "Not edited"),
                !is_there || is_low,
                "named above"
            );
            assert!(!is_there || top(window) == at);
            is_there
        };
        assert!(is_there(&mut window));
        for expected in [false, true, false, true] {
            window.press(Key::P);
            assert_eq!(is_there(&mut window), expected);
        }
        window.click("Hide the folders");
        assert!(!is_there(&mut window));
        window.click("Show the folders");
        assert!(is_there(&mut window));
    }
}

#[test]
fn it_is_the_same_in_every_tab_and_fits_into_the_narrowest_panel() {
    let long = "A keyword that is much too long for the narrowest panel of all";
    let fixture = keywords(12);
    fixture.write(
        "p00.xmp",
        about(&[long], "Someone with a long name, all rights"),
    );
    let favorites = (0..9).map(|number| fixture.path(&format!("gone {number}")));
    let favorites: Vec<_> = favorites.collect();
    for size in [SMALL, LARGE] {
        let mut window = opened(&fixture, size, 12);
        window.app().settings.favorites = favorites.clone();
        window.app().settings.folders_width = 160.0;
        window.app().settings.filter_share = 0.9;
        let sections = Section::ALL.into_iter().skip(2).collect::<Vec<_>>();
        groups(&mut window, &sections);
        let mut tops = Vec::new();
        for tab in [Tab::Favorites, Tab::Places, Tab::Volumes] {
            window.app().settings.tab = tab;
            window.harness.run_steps(12);
            tops.push(top(&window));
            let below = top(&window);
            for role in [Role::Button, Role::CheckBox, Role::TextInput] {
                for (name, rect) in all(&window, role) {
                    let is_inside = rect.top() > below && rect.left() < 160.0;
                    if is_inside && rect.top() < size.1 - 33.0 {
                        assert!(rect.right() <= 160.0, "{name} {rect:?}");
                    }
                }
            }
        }
        assert_eq!(tops, [tops[0]; 3]);
        groups(&mut window, &[Section::Keywords]);
        window.harness.run_steps(12);
        // The whole name is there for the pointer.
        let name = format!("{long} (1)");
        let at = place(&window, &name).center();
        point(&mut window, at);
        window.harness.run_steps(20);
        assert!(has(&window, long));
    }
}

#[test]
fn the_groups_stand_in_order_below_a_title_that_does_not_scroll() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, SMALL, 3);
    let sections = [
        Section::Lens,
        Section::Edits,
        Section::Camera,
        Section::Iso,
        Section::Keywords,
        Section::Copyright,
    ];
    groups(&mut window, &sections);
    let tops = sections.map(|section| place(&window, section.title()).top());
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(tops[1] > tops[0] + 40.0, "with its options between");
    let (plus, pin) = (place(&window, PLUS), place(&window, PIN));
    assert!(plus.right() <= pin.left() && plus.bottom() < tops[0]);
    let at = pos2(80.0, plus.bottom() + 60.0);
    scroll(&mut window, at, -2000.0);
    assert_eq!((place(&window, PLUS), place(&window, PIN)), (plus, pin));
    let last = place(&window, "No copyright (3)");
    let (_, end) = panel(&window, 600.0);
    assert!(
        last.bottom() <= end && last.bottom() > end - 20.0,
        "{last:?} {end}"
    );
}

#[test]
fn a_folded_group_counts_its_checks_and_stays_folded() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    window.click("JPEG (3)");
    let next = place(&window, "Camera").top();
    window.click("File type");
    assert!(!has(&window, "JPEG (3)"));
    assert!(place(&window, "Camera").top() < next - 20.0);
    assert_eq!(window.shown().len(), 3);
    let folded = place(&window, "File type, 1 checked");
    let accent = |window: &mut Window| {
        window.harness.run_ok();
        let image = window.harness.render().unwrap();
        let [r, g, b] = [0x5c, 0xcb, 0xd8];
        let pixels = image.enumerate_pixels();
        let pixels = pixels.filter(|(x, y, pixel)| {
            folded.contains(pos2(*x as f32, *y as f32)) && pixel.0[..3] == [r, g, b]
        });
        pixels.count()
    };
    assert!(accent(&mut window) > 40);
    window.click("Clear all filters");
    assert!(has(&window, "File type"));
    assert_eq!(accent(&mut window), 0);
    drop(window);

    let mut window = opened(&fixture, LARGE, 3);
    assert!(has(&window, "File type") && !has(&window, "JPEG (3)"));
    window.click("File type");
    assert!(has(&window, "JPEG (3)"));
    // With the keyboard too, and the next key is for the photos after a click.
    window.harness.get_by_label("File type").focus();
    window.harness.run();
    window.press(Key::Enter);
    assert!(!has(&window, "JPEG (3)"));
    window.press(Key::Enter);
    assert!(has(&window, "JPEG (3)"));
    window.click("File type");
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["p00"]);
}

#[test]
fn a_menu_of_its_own_changes_moves_and_removes_a_group() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    groups(&mut window, &[Section::Edits, Section::Camera]);
    let titles = |window: &mut Window| window.app().settings.filter_columns.clone();
    window.click("Change the group Camera");
    window.click("Move up");
    assert_eq!(titles(&mut window), ["Camera", "Edits"]);
    window.click("Change the group Camera");
    window.click("Move down");
    assert_eq!(titles(&mut window), ["Edits", "Camera"]);
    window.click("Not edited (3)");
    window.click("Edits");
    window.click("Change the group Edits");
    window.click("File type");
    assert_eq!(titles(&mut window), ["File type", "Camera"]);
    assert!(!window.app().filter.is_on(), "no check stays out of sight");
    window.click("Change the group Camera");
    window.click("Remove this group");
    assert_eq!(titles(&mut window), ["File type"]);
    // One that comes back is open and in view.
    window.app().settings.filter_share = 0.1;
    window.click(PLUS);
    window.click("Edits");
    window.harness.run_steps(20);
    let last = place(&window, "Not edited (3)");
    assert!(last.bottom() <= panel(&window, 900.0).1, "{last:?}");
    assert_eq!(titles(&mut window), ["File type", "Edits"]);
}

#[test]
fn a_long_group_shows_eight_options_until_all_are_wanted() {
    let fixture = keywords(43);
    let mut window = opened(&fixture, LARGE, 43);
    window.app().settings.filter_share = 0.9;
    groups(&mut window, &[Section::Keywords, Section::Camera]);
    let word = |number: usize| format!("Word {number:02} (1)");
    let first: Vec<_> = (0..8).map(word).collect();
    assert_eq!(options(&window)[..8], first);
    assert_eq!(options(&window).len(), 9, "and one camera");
    // Checking one of them moves none.
    let before = place(&window, &word(3));
    window.click(&word(3));
    assert_eq!(options(&window)[..8], first);
    assert_eq!(place(&window, &word(3)), before);

    window.click("Show all 43");
    let at = place(&window, &word(9)).center();
    scroll(&mut window, at, -4000.0);
    assert!(has(&window, "Unknown (43)"), "the camera is below them");
    window.click(&word(40));
    assert_eq!(window.shown(), ["p03", "p40"]);
    window.click("Show fewer");
    window.harness.run_steps(20);
    // From the title on, with those that are checked.
    assert!(place(&window, "Keywords").top() > top(&window));
    let mut few: Vec<_> = (0..7).map(word).collect();
    few.push(word(40));
    assert_eq!(options(&window)[..8], few);

    // Unchecked, it stays while the pointer is there.
    window.click(&word(40));
    assert_eq!(options(&window)[..8], few);
    point(&mut window, pos2(700.0, 400.0));
    window.harness.run_steps(3);
    assert_eq!(options(&window)[..8], first);
    window.click("Show all 43");
    assert!(options(&window).len() > 20);

    // Eight need no button.
    let fixture = keywords(8);
    let mut window = opened(&fixture, LARGE, 8);
    groups(&mut window, &[Section::Keywords]);
    window.harness.run();
    assert!(window.harness.query_by_label_contains("Show all").is_none());
    assert_eq!(options(&window).len(), 8);
}

#[test]
fn the_line_can_be_dragged_and_its_place_is_a_share_of_the_height() {
    let fixture = keywords(3);
    for size in [SMALL, LARGE] {
        let _ = fs::remove_file(fixture.settings_file());
        let mut window = opened(&fixture, size, 3);
        let (start, end) = panel(&window, size.1);
        let half = top(&window);
        assert!(
            ((start + end) / 2.0 - half).abs() < 3.0,
            "{start} {half} {end}"
        );
        let photos = picture(&window);
        let from = line(&window);
        drag(&mut window, from, from + vec2(0.0, -20.0));
        assert!((top(&window) - half + 20.0).abs() < 1.5, "{}", top(&window));
        assert_eq!(picture(&window), photos);

        // Three folders and a group stay usable, in the tab with the most above it.
        window.app().settings.favorites = (0..3)
            .map(|number| fixture.path(&format!("gone {number}")))
            .collect();
        window.click("Favorites");
        window.until("the favorites", |app| app.settings.tab == Tab::Favorites);
        window.harness.run_steps(12);
        let from = line(&window);
        drag(&mut window, from, pos2(from.x, 0.0));
        let row = rows(&window).last().unwrap().1;
        assert_eq!(rows(&window).len(), 3);
        assert!(row.bottom() <= top(&window) && row.bottom() > top(&window) - 12.0);
        // A little further down only the title would be left.
        let from = line(&window);
        drag(&mut window, from, pos2(from.x, end - 110.0));
        for name in ["Edits", "Not edited (3)", "Change the group Edits"] {
            let place = place(&window, name);
            assert!(place.bottom() <= end, "{name} {place:?} {end}");
        }
        let from = line(&window);
        double_click(&mut window, from);
        assert!((top(&window) - half).abs() < 1.0);
        assert!(window.selected().is_empty());
        let to = pos2(from.x, start + (end - start) * 0.6);
        let from = line(&window);
        drag(&mut window, from, to);
        let share = window.app().settings.filter_share;
        assert!((share - 0.4).abs() < 0.02, "{share}");
        drop(window);

        let window = opened(&fixture, (1200.0, 1100.0), 3);
        let (start, end) = panel(&window, 1100.0);
        let part = (end - top(&window)) / (end - start);
        assert!((part - 0.4).abs() < 0.02, "{part}");
    }
}

#[test]
fn a_click_on_the_line_changes_nothing() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    window.app().settings.filter_share = 0.9;
    let at = line(&window);
    window.harness.run_steps(40);
    point(&mut window, at);
    for pressed in [true, false] {
        window.harness.event(button(at, pressed));
        window.harness.step();
    }
    assert_eq!(window.app().settings.filter_share, 0.9);
}

#[test]
fn the_wheel_scrolls_only_what_is_under_the_pointer() {
    let fixture = with_folders(40);
    let mut window = opened(&fixture, SMALL, 30);
    window.click("Open the folder Photos");
    until_row(&mut window, "F00");
    window.harness.run_steps(20);
    let photos = picture(&window);
    let (tree, group) = (rows(&window), place(&window, "Edits"));
    assert!(tree.len() > 3);
    let below = top(&window);
    // Also once an end is reached.
    for _ in 0..2 {
        scroll(&mut window, pos2(80.0, below - 40.0), -5000.0);
        assert_eq!(place(&window, "Edits"), group);
        assert_eq!(picture(&window), photos);
    }
    let moved = rows(&window);
    assert_ne!(moved, tree);
    for _ in 0..2 {
        scroll(&mut window, pos2(80.0, below + 80.0), -5000.0);
        assert_eq!(rows(&window), moved);
        assert_eq!(picture(&window), photos);
    }
    let edits = window.harness.query_by_label("Edits");
    assert!(edits.is_none_or(|edits| edits.rect().bottom() < below + 40.0));
    // On the title and on the line, nothing scrolls.
    let boxes = options(&window);
    for y in [3.0, 18.0] {
        scroll(&mut window, pos2(60.0, below + y), 5000.0);
        assert_eq!(rows(&window), moved);
        assert_eq!(options(&window), boxes);
        assert_eq!(picture(&window), photos);
    }
}

#[test]
fn the_open_folder_stays_in_view_when_the_section_opens() {
    let fixture = with_folders(40);
    let mut window = opened(&fixture, SMALL, 30);
    window.app().settings.folds_more_filters = true;
    window.click("Open the folder Photos");
    until_row(&mut window, "F00");
    window.harness.run_steps(20);
    let end = top(&window);
    let mut whole = rows(&window);
    whole.retain(|(_, rect)| rect.bottom() <= end);
    let row = whole.pop().unwrap();
    window.app().open(fixture.path(&row.0));
    window.harness.run_steps(20);
    window.click(MORE);
    window.harness.run_steps(12);
    let now = rows(&window).into_iter().find(|(name, _)| *name == row.0);
    let now = now.expect("it is still drawn").1;
    assert!(now.bottom() <= top(&window) + 1.0, "{now:?}");
    // One that is opened elsewhere is brought into view, in the part that is left.
    window.app().go_to(fixture.path("F39"));
    window.harness.run_steps(20);
    until_row(&mut window, "F39");
    window.harness.run_steps(20);
    let now = rows(&window).into_iter().find(|(name, _)| name == "F39");
    assert!(now.expect("it is drawn").1.bottom() <= top(&window) + 1.0);
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("it is not to be read")
    }
}

#[test]
fn nothing_can_be_dropped_on_the_section() {
    let fixture = with_folders(3);
    let mut window = opened(&fixture, LARGE, 30);
    let favorites: Vec<_> = (0..3).map(|n| fixture.path(&format!("F0{n}"))).collect();
    window.app().settings.favorites = favorites.clone();
    window.click("Favorites");
    window.harness.run_steps(20);
    let below = top(&window);
    let first = rows(&window)[0].1.center();
    for y in [3.0, 15.0, 80.0] {
        let at = pos2(60.0, below + y);
        window.harness.hover_at(at);
        let folder = fixture.folder.path().to_owned();
        let hovered = HoveredFile {
            path: Some(folder.clone()),
            ..Default::default()
        };
        window.harness.input_mut().hovered_files = vec![hovered];
        window.harness.run_steps(3);
        let input = window.harness.input_mut();
        input.hovered_files.clear();
        input.dropped_files.push(Arc::new(Dropped(folder)));
        window.harness.run_steps(20);
        std::thread::sleep(Duration::from_millis(50));
        window.harness.run_steps(5);
        assert_eq!(window.app().settings.favorites, favorites, "{y}");
        drag(&mut window, first, at);
        assert_eq!(window.app().settings.favorites, favorites, "{y}");
        let photo = window.cell("F00, folder").rect();
        assert!(photo.left() > 200.0);
        let photo = window.cell("p01.jpg").rect().center();
        drag(&mut window, photo, at);
        assert_eq!(window.app().library.progress(), (30, 30));
    }
    // Nor on its title, when no more of it is shown.
    lower(&mut window);
    let at = place(&window, MORE).center();
    let photo = window.cell("p01.jpg").rect().center();
    drag(&mut window, photo, at);
    drag(&mut window, first, at);
    assert_eq!(window.app().settings.favorites, favorites);
    assert!(is_low(&window), "that is no click");
    window.click(MORE);
    window.harness.run_steps(12);
    assert!(fixture.path("p01.jpg").exists());
    assert!(!window.app().filter.is_on());
    // The favorites still can be moved above it.
    let last = rows(&window)[2].1.center() + vec2(0.0, 9.0);
    drag(&mut window, first, last);
    let moved = [&favorites[1], &favorites[2], &favorites[0]].map(Clone::clone);
    assert_eq!(window.app().settings.favorites, moved);
}

#[test]
fn no_row_moves_under_the_pointer_when_a_group_above_it_grows() {
    let fixture = keywords(2);
    let mut window = opened(&fixture, LARGE, 2);
    let sections = [Section::Keywords, Section::Copyright, Section::Edits];
    groups(&mut window, &sections);
    let row = place(&window, "No copyright (2)");
    point(&mut window, row.center());
    let words = ["A", "B", "Word 00"];
    fixture.write("p00.xmp", about(&words, "Someone"));
    window.until_text("Keywords, more to list");
    window.harness.run_steps(20);
    assert_eq!(place(&window, "No copyright (1)"), row);
    window.click("No copyright (1)");
    assert_eq!(window.shown(), ["p01"]);
    // Those below the pointer wait for nothing.
    let above = place(&window, "Word 00 (1)").center();
    point(&mut window, pos2(700.0, 500.0));
    window.harness.run_steps(3);
    assert!(has(&window, "A (1)") && has(&window, "Someone (1)"));
    point(&mut window, above);
    fixture.write("p01.xmp", about(&["Word 01"], "Another"));
    window.until_text("Another (1)");
}

/// With some frames between the clicks, so that the second one meets what is there then.
fn slow_double_click(window: &mut Window, at: Pos2) {
    window.harness.run_steps(40);
    let options = |window: &Window, delay: f64| {
        let change = |options: &mut eframe::egui::Options| {
            options.input_options.max_double_click_delay = delay;
        };
        window.harness.ctx.options_mut(change);
    };
    options(window, 60.0);
    point(window, at);
    for _ in 0..2 {
        let click = [true, false].map(|pressed| button(at, pressed));
        window.harness.input_mut().events.extend(click);
        window.harness.run_steps(12);
    }
    options(window, 0.3);
    window.harness.run_steps(5);
}

#[test]
fn a_double_click_on_the_button_for_all_checks_nothing() {
    let fixture = keywords(43);
    let mut window = opened(&fixture, LARGE, 43);
    window.app().settings.filter_share = 0.9;
    groups(&mut window, &[Section::Keywords, Section::Edits]);
    let at = place(&window, "Show all 43").center();
    slow_double_click(&mut window, at);
    assert!(options(&window).len() > 20, "it is open");
    let row = place(&window, "Word 08 (1)");
    assert!(row.contains(at), "an option is there now");
    assert!(!window.app().filter.is_on());
    // The next click there is for it.
    window.harness.run_steps(10);
    window.click("Word 08 (1)");
    assert_eq!(window.shown(), ["p08"]);
    // And so is a quick second one.
    slow_double_click(&mut window, at);
    assert_eq!(window.shown(), ["p08"]);
    window.click("Word 08 (1)");

    // With other groups below, there is one of their options where the button was.
    let sections = [
        Section::Keywords,
        Section::Camera,
        Section::Lens,
        Section::Iso,
        Section::Aperture,
        Section::Shutter,
        Section::Focal,
        Section::Edits,
        Section::FileType,
    ];
    groups(&mut window, &sections);
    while !all(&window, Role::Button)
        .iter()
        .any(|(name, rect)| name == "Show fewer" && rect.bottom() < 700.0)
    {
        scroll(&mut window, at, -200.0);
    }
    let at = place(&window, "Show fewer").center();
    slow_double_click(&mut window, at);
    window.harness.run_steps(20);
    assert!(has(&window, "Show all 43"));
    let boxes = all(&window, Role::CheckBox);
    assert!(
        boxes.iter().any(|(_, rect)| rect.contains(at)),
        "an option is there now: {at:?} {boxes:?}"
    );
    assert!(!window.app().filter.is_on());
    assert_eq!(window.shown().len(), 43);
}

#[test]
fn an_option_unchecked_with_the_keyboard_keeps_its_place_and_the_focus() {
    let fixture = keywords(43);
    let mut window = opened(&fixture, LARGE, 43);
    window.app().settings.filter_share = 0.9;
    groups(&mut window, &[Section::Keywords]);
    let name = "Word 40 (1)";
    window.filter_by(&[(Section::Keywords, Value::Name(Name::new("Word 40")))]);
    window.harness.run_steps(5);
    let before = options(&window);
    let at = place(&window, name);
    window.harness.get_by_label(name).focus();
    window.harness.run_steps(3);
    for is_on in [false, true, false] {
        window.press(Key::Space);
        window.harness.run_steps(20);
        assert_eq!(window.app().filter.is_on(), is_on);
        assert_eq!(window.app().mode, Mode::Grid, "the key was for the option");
        assert_eq!(
            (options(&window), place(&window, name)),
            (before.clone(), at)
        );
        let option = window.harness.get_by_label(name);
        assert!(option.accesskit_node().is_focused());
    }
    window.press(Key::Tab);
    window.harness.run_steps(5);
    assert!(!has(&window, name));
    assert!(has(&window, "Word 07 (1)"));

    // The same for one that the search leaves out.
    window.filter_by(&[(Section::Keywords, Value::Name(Name::new("Word 40")))]);
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    window.harness.event(Event::Text("Word 1".into()));
    window.harness.run_steps(5);
    window.harness.get_by_label(name).focus();
    window.harness.run_steps(3);
    window.press(Key::Space);
    window.harness.run_steps(20);
    assert!(!window.app().filter.is_on() && has(&window, name));
    window.press(Key::Tab);
    window.harness.run_steps(5);
    assert!(!has(&window, name));
}

/// Without photos it is listed only while it is checked.
#[test]
fn an_option_without_photos_keeps_the_focus_when_it_is_unchecked() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    groups(&mut window, &[Section::Keywords]);
    let gone = Value::Name(Name::new("Gone"));
    window.filter_by(&[(Section::Keywords, gone)]);
    window.until_text("Gone (0)");
    window.harness.get_by_label("Gone (0)").focus();
    window.harness.run_steps(3);
    window.press(Key::Space);
    window.harness.run_steps(20);
    let option = window.harness.get_by_label("Gone (0)");
    assert!(option.accesskit_node().is_focused());
    assert_eq!(window.app().mode, Mode::Grid);
    window.press(Key::Tab);
    window.harness.run_steps(5);
    assert!(!has(&window, "Gone (0)"));
}

#[test]
fn it_is_for_the_thumbnails_only() {
    let fixture = keywords(3);
    let mut window = opened(&fixture, LARGE, 3);
    window.press(Key::ArrowRight);
    let below = top(&window);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert!(!has(&window, PLUS) && !has(&window, "Edits"));
    window.press(Key::Space);
    window.harness.run_steps(12);
    assert_eq!(top(&window), below);
}

#[test]
fn letters_are_for_the_field_and_tab_goes_down() {
    let fixture = keywords(20);
    let mut window = opened(&fixture, LARGE, 20);
    window.app().settings.filter_share = 0.9;
    groups(&mut window, &[Section::Edits, Section::Keywords]);
    window.press(Key::ArrowRight);
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    for (text, key) in [("p", Key::P), ("1", Key::Num1), ("x", Key::X)] {
        window.harness.event(Event::Text(text.into()));
        window.press(key);
    }
    assert_eq!(window.rating("p00"), None);
    assert!(window.app().settings.shows_folders);
    assert!(has(&window, "Nothing contains this text"));
    window.press_with(CMD, Key::A);
    window.press(Key::Backspace);
    window.press(Key::Escape);
    window.press(Key::Num2);
    assert_eq!(window.rating("p00"), Some(Rating::Stars(2)));

    window.harness.get_by_label(PLUS).focus();
    window.harness.run();
    let mut seen = Vec::new();
    for _ in 0..17 {
        window.press(Key::Tab);
        let roles = [Role::Button, Role::CheckBox, Role::TextInput];
        let nodes = roles.map(|role| window.harness.query_all_by_role(role));
        let mut nodes = nodes.into_iter().flatten();
        let focused = nodes.find(|node| node.accesskit_node().is_focused());
        let node = focused.expect("something in the section");
        seen.push((node.rect().center().y, node.rect().left()));
    }
    // The pin, two titles with their menus, 1 + 2 + 8 rows, and the button for all.
    assert!(seen.is_sorted_by(|a, b| a.0 < b.0 + 1.0), "{seen:?}");
    let end = place(&window, "Show all 20").center().y;
    assert_eq!(seen.last().unwrap().0, end);
}

/// Made-up photos of some cameras and lenses, with keywords and folders.
fn varied() -> Fixture {
    let fixture = Fixture::new();
    let cameras = ["Canon EOS R5", "Canon EOS R6 Mark II", "X100V"];
    let lenses = [
        "RF 24-70mm F2.8 L IS USM",
        "RF 70-200mm F2.8 L IS USM",
        "RF 100-500mm F4.5-7.1 L IS USM with an extender",
        "23mm F2",
    ];
    for number in 0..36_u32 {
        let image = RgbImage::from_fn(600, 400, |x, y| {
            let (x, y) = (x * 255 / 600, y * 255 / 400);
            let sky = [60 + number * 4, 110 + y / 3, 190 - y / 2];
            let land = [70 + x / 4, 90 + number * 2, 60];
            let color = if y < 150 + x / 6 { sky } else { land };
            Rgb(color.map(|value| value.min(255) as u8))
        });
        let at = number as usize;
        let exposure = Exposure {
            shutter: Some((1, 60 << (number % 5))),
            aperture: Some((28 + 12 * (number % 4), 10)),
            focal: Some((24 + 7 * (number % 11), 1)),
            program: None,
        };
        let iso = 100 << (number % 7);
        let exif = exposure_exif(cameras[at % 3], lenses[at / 2 % 4], iso, &exposure);
        fixture.write(&format!("view_{number:02}.jpg"), jpeg(&image, Some(exif)));
        let keyword = match number % 9 {
            0 => "A long keyword that says much about one evening at the lake".to_owned(),
            n => format!("Place {n}"),
        };
        let day = format!("Day {}", number % 6);
        let words = about(&[&keyword, &day], "");
        fixture.write(&format!("view_{number:02}.xmp"), words);
    }
    for name in ["2025", "2026", "Finished", "Prints", "To sort", "Web"] {
        fs::create_dir(fixture.path(name)).unwrap();
    }
    fixture
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_more_filters() {
    let folder = std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set");
    let folder = PathBuf::from(folder);
    let fixture = varied();
    for (size, scale) in [(SMALL, 1.0), (SMALL, 2.0), (LARGE, 1.0), (LARGE, 2.0)] {
        let _ = fs::remove_file(fixture.settings_file());
        let mut window = Window::new(fixture.window_config(), size.into(), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| {
            app.library.progress() == (36, 36) && app.selection.visible().len() == 36
        });
        let save = |window: &mut Window, name: &str| {
            std::thread::sleep(Duration::from_millis(400));
            window.harness.run_steps(30);
            let image = window.harness.render().unwrap();
            let file = format!("side-{name}-{}-{scale}x.png", size.0);
            image.save(folder.join(file)).unwrap();
        };
        window.click("Open the folder Photos");
        // Beyond the folders, to a photo.
        for _ in 0..8 {
            window.press(Key::ArrowRight);
        }
        let sections = [
            Section::FileType,
            Section::Edits,
            Section::Camera,
            Section::Lens,
            Section::Keywords,
            Section::Iso,
        ];
        groups(&mut window, &sections);
        save(&mut window, "1-open");
        window.filter_by(&[
            (Section::FileType, Value::Type("JPEG".into())),
            (Section::Edits, Value::NotEdited),
            (Section::Camera, Value::Name(Name::new("Canon EOS R5"))),
            (Section::Camera, Value::Name(Name::new("X100V"))),
            (Section::Ratings, Value::Missing),
        ]);
        window.click("File type");
        save(&mut window, "2-checks-one-folded");
        let at = pos2(100.0, size.1 - 100.0);
        scroll(&mut window, at, -230.0);
        save(&mut window, "3-scrolled");
        window.app().settings.folders_width = 160.0;
        window.app().settings.tab = Tab::Favorites;
        window.app().settings.favorites = ["gone", "2025", "Finished", "away"]
            .map(|name| fixture.path(name))
            .into();
        window.app().settings.filter_share = 0.9;
        groups(
            &mut window,
            &[Section::Keywords, Section::Lens, Section::DateModified],
        );
        save(&mut window, "4-narrow-favorites");
        window.app().settings.folders_width = 220.0;
        window.app().settings.filter_share = 0.5;
        window.app().settings.view = View::Filmstrip;
        save(&mut window, "5-filmstrip");
        window.click("Change the group Lens");
        save(&mut window, "6-menu");
        window.press(Key::Escape);
        window.app().settings.view = View::Gallery;
        window.app().settings.tab = Tab::Places;
        window.app().settings.folds_more_filters = true;
        window.harness.hover_at(pos2(size.0 / 2.0, size.1 - 60.0));
        save(&mut window, "7-title-only");
        window.app().settings.folds_more_filters = false;
        window.click("Hide the folders");
        window.harness.hover_at(pos2(size.0 / 2.0, size.1 - 60.0));
        save(&mut window, "8-panel-hidden");
        window.press(Key::Space);
        save(&mut window, "9-loupe");
        drop(window);

        let _ = fs::remove_file(fixture.settings_file());
        let mut window = Window::new(fixture.window_config(), size.into(), scale);
        save(&mut window, "0-no-folder");
    }
}
