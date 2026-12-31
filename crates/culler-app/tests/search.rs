//! Searching by name, copying names, and how far the culling has come.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_core::{Section, SortKey, Value};
use eframe::egui::{Event, Key, Modifiers, OutputCommand, PointerButton, accesskit::Role, vec2};
use egui_kittest::kittest::Queryable;
use support::*;
use window::{CMD, Window};

const FIELD: &str = "Search by name";

fn numbered(numbers: std::ops::Range<u32>) -> Fixture {
    let fixture = Fixture::new();
    for number in numbers {
        fixture.photo(&format!("IMG_{number:04}.jpg"), BLUE);
    }
    fixture
}

fn by_name(fixture: &Fixture, count: usize) -> Window {
    let mut config = fixture.window_config();
    config.settings.sort.key = SortKey::Name;
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// What the keyboard sends for a digit: the key and the text.
fn digit(number: u8) -> [Event; 2] {
    let name = Key::from_name(&number.to_string()).unwrap();
    [key(name, Modifiers::NONE), Event::Text(number.to_string())]
}

/// Sends `events` within one frame.
fn send(window: &mut Window, events: impl IntoIterator<Item = Event>) {
    // The harness would give each its own frame.
    let mut events: Vec<_> = events.into_iter().collect();
    let releases: Vec<_> = events.iter().filter_map(release).collect();
    events.extend(releases);
    window.harness.input_mut().events.extend(events);
    window.harness.step();
}

/// Otherwise the next press of the key would count as a repetition.
fn release(press: &Event) -> Option<Event> {
    let mut event = press.clone();
    let Event::Key { pressed, .. } = &mut event else {
        return None;
    };
    *pressed = false;
    Some(event)
}

fn type_text(window: &mut Window, text: &str) {
    send(window, [Event::Text(text.to_owned())]);
    window.harness.run();
}

fn find(window: &mut Window, text: &str) {
    window.press_with(CMD, Key::F);
    type_text(window, text);
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

fn has_part(window: &Window, text: &str) -> bool {
    window.harness.query_by_label_contains(text).is_some()
}

fn has_field(window: &Window) -> bool {
    let field = window
        .harness
        .query_by_role_and_label(Role::TextInput, FIELD);
    field.is_some()
}

fn ratings(window: &mut Window, names: &[&str]) -> Vec<Option<Rating>> {
    names.iter().map(|name| window.rating(name)).collect()
}

fn copied(window: &Window) -> Option<String> {
    let commands = &window.harness.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn part_of_a_name_shows_the_photos_that_have_it() {
    let fixture = Fixture::with(&["IMG_0412.jpg", "IMG_1204.jpg", "IMG_0500.jpg", "Été.jpg"]);
    let mut window = by_name(&fixture, 4);
    assert!(!has_field(&window));
    find(&mut window, "12");
    assert_eq!(window.shown(), ["IMG_0412", "IMG_1204"]);
    assert!(has(&window, "2 photos found"));
    assert!(has_part(&window, "2 of 4 photos"));
    window.press_with(CMD, Key::F);
    type_text(&mut window, "ete");
    assert_eq!(window.shown(), ["Été"], "the text before was selected");
    window.press_with(CMD, Key::A);
    type_text(&mut window, "img_05");
    assert_eq!(window.shown(), ["IMG_0500"]);
    window.click("End the search");
    assert!(!has_field(&window));
    assert_eq!(window.shown().len(), 4);
}

#[test]
fn a_pasted_list_shows_all_and_names_those_not_found() {
    let fixture = numbered(410..416);
    let mut window = by_name(&fixture, 6);
    window.click("Find photos by name (Cmd+F)");
    let list = "1. IMG_0411.CR3\r\n2. IMG_0413\n\n3. IMG_0499\n4. 0500, 414\n";
    send(&mut window, [Event::Paste(list.into())]);
    assert_eq!(window.shown(), ["IMG_0411", "IMG_0413", "IMG_0414"]);
    assert!(has(&window, "3 photos found"));
    window.click("2 not found: IMG_0499, 0500");
    window.click("Copy list");
    // One that is there now.
    fixture.photo("IMG_0499.jpg", BLUE);
    window.until("the new photo", |app| app.selection.visible().len() == 4);
    window.harness.run();
    assert!(has(&window, "1 not found: 0500"));
}

#[test]
fn the_list_of_those_not_found_can_be_copied() {
    let fixture = numbered(410..412);
    let mut window = by_name(&fixture, 2);
    find(&mut window, "0410, 0498, 0499");
    window.click("2 not found: 0498, 0499");
    window.harness.get_by_label("Copy list").click();
    window.harness.step();
    let mut text = copied(&window);
    for _ in 0..3 {
        window.harness.step();
        text = text.or(copied(&window));
    }
    assert_eq!(text.as_deref(), Some("0498\n0499"));
}

#[test]
fn keys_typed_in_the_field_change_no_photo() {
    let fixture = numbered(410..416);
    let mut window = by_name(&fixture, 6);
    window.click_cell("IMG_0415.jpg", Modifiers::NONE);
    let names = ["IMG_0410", "IMG_0415"];
    // Faster than a frame.
    let first = [key(Key::F, CMD)].into_iter().chain(digit(0));
    send(&mut window, first.chain(digit(4)));
    for number in [1, 5] {
        send(&mut window, digit(number));
    }
    for other in [Key::X, Key::N, Key::Num6, Key::Space, Key::O] {
        window.press(other);
    }
    assert_eq!(window.shown(), ["IMG_0415"]);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(ratings(&mut window, &names), [None, None]);
    // Neither do those that come with the key that ends it.
    let last = digit(3)
        .into_iter()
        .chain([key(Key::Escape, Modifiers::NONE)]);
    send(&mut window, last.chain(digit(2)));
    assert_eq!(ratings(&mut window, &names), [None, None]);
    window.press_with(CMD, Key::F);
    type_text(&mut window, "0415");
    window.press(Key::Enter);
    window.press_with(CMD, Key::F);
    window.press(Key::Escape);
    assert!(has_field(&window), "the search stays");
    assert_eq!(window.shown(), ["IMG_0415"]);
    window.press(Key::Num3);
    let three = Some(Rating::Stars(3));
    assert_eq!(ratings(&mut window, &names), [None, three]);
    assert_eq!(window.shown(), ["IMG_0415"]);
}

/// In the first frame after the field has got the keyboard, egui would still give it
/// to something else for these keys, and the next ones would be for the photos.
#[test]
fn a_key_right_after_the_search_opens_does_not_send_the_next_ones_to_the_photos() {
    let arrows = [
        Key::ArrowRight,
        Key::ArrowLeft,
        Key::ArrowUp,
        Key::ArrowDown,
    ];
    let cases = arrows.map(|first| [(first, false), (first, true)]);
    for (first, is_together) in cases.into_iter().flatten() {
        let fixture = numbered(1..4);
        let mut window = by_name(&fixture, 3);
        window.press_with(CMD, Key::A);
        let (open, first_key) = (key(Key::F, CMD), key(first, Modifiers::NONE));
        if is_together {
            send(&mut window, [open, first_key]);
        } else {
            send(&mut window, [open]);
            assert!(has_field(&window));
            send(&mut window, [first_key]);
        }
        send(&mut window, digit(5));
        send(&mut window, [key(Key::X, Modifiers::NONE)]);
        window.harness.run_steps(3);
        let names = ["IMG_0001", "IMG_0002", "IMG_0003"];
        assert_eq!(ratings(&mut window, &names), [None; 3], "{first:?}");
        assert_eq!(window.shown(), [""; 0], "{first:?}: no name has a 5");
    }
}

#[test]
fn an_arrow_right_after_a_click_in_the_field_leaves_the_keyboard_there() {
    for is_together in [false, true] {
        let fixture = numbered(1..4);
        let mut window = by_name(&fixture, 3);
        window.press_with(CMD, Key::F);
        window.click_cell("IMG_0002.jpg", Modifiers::NONE);
        window.harness.run_steps(30);
        let field = window
            .harness
            .get_by_role_and_label(Role::TextInput, FIELD)
            .rect();
        let pos = field.center();
        window.harness.event(Event::PointerMoved(pos));
        window.harness.step();
        let click = [true, false].map(|pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        let arrow = key(Key::ArrowDown, Modifiers::NONE);
        if is_together {
            send(&mut window, click.into_iter().chain([arrow]));
        } else {
            send(&mut window, click);
            send(&mut window, [arrow]);
        }
        send(&mut window, digit(5));
        send(&mut window, [key(Key::X, Modifiers::NONE)]);
        window.harness.run_steps(3);
        assert_eq!(window.rating("IMG_0002"), None, "{is_together}");
        assert_eq!(window.shown(), [""; 0], "{is_together}: no name has a 5");
    }
}

#[test]
fn a_key_before_the_search_counts_and_is_not_typed() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    window.click_cell("IMG_0411.jpg", Modifiers::NONE);
    let events = digit(3).into_iter().chain([key(Key::F, CMD)]);
    send(&mut window, events.chain(digit(1)));
    assert_eq!(window.rating("IMG_0411"), Some(Rating::Stars(3)));
    assert_eq!(window.shown().len(), 3, "all contain a 1");
    assert!(has(&window, "3 photos found"));
}

#[test]
fn the_search_opens_also_when_the_focused_photo_has_just_been_replaced() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    window.click_cell("IMG_0410.jpg", Modifiers::NONE);
    // As when the focused photo is gone.
    let next = window.id("IMG_0411");
    window.app().selection.click(next);
    let marks = [
        key(Key::Num3, Modifiers::NONE),
        key(Key::X, Modifiers::NONE),
        key(Key::Num6, Modifiers::NONE),
    ];
    let events = marks.into_iter().chain([key(Key::F, CMD)]);
    send(&mut window, events.chain(digit(2)));
    assert!(has_field(&window));
    // The next frame is for the field as well.
    send(&mut window, [key(Key::X, Modifiers::NONE)]);
    window.harness.run();
    assert_eq!(window.shown(), ["IMG_0412"]);
    let names = ["IMG_0410", "IMG_0411", "IMG_0412"];
    assert_eq!(ratings(&mut window, &names), [None; 3]);
    assert_eq!(window.app().photo(next).unwrap().xmp.label, None);
}

#[test]
fn enter_goes_to_the_first_photo_found() {
    let fixture = numbered(410..416);
    let mut window = by_name(&fixture, 6);
    find(&mut window, "0412 0414");
    assert_eq!(window.selected(), [""; 0]);
    window.press(Key::Num5);
    // In one frame with Enter, a key is for nothing.
    let enter = [key(Key::Enter, Modifiers::NONE)];
    window.press(Key::Backspace);
    type_text(&mut window, "4");
    send(&mut window, enter.into_iter().chain(digit(4)));
    assert_eq!(window.selected(), ["IMG_0412"]);
    assert_eq!(window.rating("IMG_0412"), None);
    window.press(Key::Num5);
    assert_eq!(window.rating("IMG_0412"), Some(Rating::Stars(5)));
    assert_eq!(window.rating("IMG_0414"), None);
}

#[test]
fn an_empty_field_goes_away_with_escape() {
    let fixture = numbered(410..412);
    let mut window = by_name(&fixture, 2);
    window.press_with(CMD, Key::F);
    assert!(has_field(&window));
    window.press(Key::Escape);
    assert!(!has_field(&window));
}

#[test]
fn a_search_and_the_filter_work_together_and_say_what_hides_photos() {
    let fixture = numbered(410..416);
    for number in [411, 412] {
        let stars = sidecar(r#"xmp:Rating="5""#);
        fixture.write(&format!("IMG_{number:04}.xmp"), stars);
    }
    let mut window = by_name(&fixture, 6);
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    find(&mut window, "0411 0413 0414");
    assert_eq!(window.shown(), ["IMG_0411"]);
    assert!(has(&window, "3 photos found, 2 hidden by the filter"));

    window.press_with(CMD, Key::F);
    type_text(&mut window, "0413");
    assert_eq!(window.shown(), [""; 0]);
    assert!(has(&window, "The filter hides what was found"));
    window.click("Clear filter");
    assert_eq!(window.shown(), ["IMG_0413"]);
    assert!(has(&window, "1 photo found"));
    window.app().settings.shows_filter = true;
    window.harness.run();
    assert!(has(&window, "Showing 1 of 6"), "though the filter is off");
    window.app().settings.shows_filter = false;

    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    window.press_with(CMD, Key::F);
    type_text(&mut window, "beach");
    assert!(has(&window, "No photo has this in its name"));
    assert!(!has(&window, "Clear filter"));
    window.click("Clear search");
    assert_eq!(window.shown(), ["IMG_0411", "IMG_0412"]);
    assert!(!has_field(&window));
}

#[test]
fn folders_above_do_not_hide_why_no_photo_is_shown() {
    let fixture = numbered(410..412);
    fs::create_dir(fixture.path("Selects")).unwrap();
    let mut window = by_name(&fixture, 2);
    find(&mut window, "beach");
    assert_eq!(window.tiles(), ["Selects"]);
    assert!(has(&window, "No photo has this in its name"));
    window.click("Clear search");
    assert_eq!(window.shown().len(), 2);
}

#[test]
fn the_focused_photo_is_in_view_after_a_search() {
    let fixture = numbered(0..120);
    let mut window = by_name(&fixture, 120);
    let visible = |window: &mut Window| {
        let name = format!("{}.jpg", window.selected()[0]);
        let cell = window.cell(&name).rect();
        cell.top() > 108.0 && cell.bottom() < 780.0
    };
    window.click_cell("IMG_0002.jpg", Modifiers::NONE);
    find(&mut window, "11");
    assert_eq!(window.selected(), ["IMG_0011"], "the nearest one found");
    assert!(visible(&mut window));
    window.press(Key::Escape);
    window.press_with(Modifiers::NONE, Key::ArrowRight);
    for _ in 0..12 {
        window.press(Key::ArrowRight);
    }
    let last = window.selected();
    assert_eq!(last, ["IMG_0119"]);
    window.click("End the search");
    assert_eq!(window.selected(), last);
    assert!(visible(&mut window));
    window.press(Key::Num4);
    assert_eq!(window.rating("IMG_0119"), Some(Rating::Stars(4)));
}

#[test]
fn a_photo_that_the_search_hides_is_not_rated() {
    let fixture = numbered(410..416);
    let mut window = by_name(&fixture, 6);
    window.click_cell("IMG_0410.jpg", Modifiers::NONE);
    window.click_cell("IMG_0412.jpg", Modifiers::SHIFT);
    find(&mut window, "0412");
    window.press(Key::Escape);
    window.press(Key::Num2);
    let names = ["IMG_0410", "IMG_0411", "IMG_0412"];
    let two = Some(Rating::Stars(2));
    assert_eq!(ratings(&mut window, &names), [None, None, two]);
}

#[test]
fn another_folder_ends_the_search_and_the_same_one_does_not() {
    let fixture = numbered(410..413);
    fs::create_dir(fixture.path("Selects")).unwrap();
    fixture.photo("Selects/IMG_0600.jpg", RED);
    let mut window = by_name(&fixture, 3);
    find(&mut window, "0411");
    let folder = fixture.folder.path().to_owned();
    window.app().settings.include_subfolders = true;
    window.app().open(folder.clone());
    window.until("the photos", |app| app.library.photos().len() == 4);
    window.harness.run();
    assert_eq!(window.shown(), ["IMG_0411"]);
    window.app().settings.include_subfolders = false;
    window.app().open(folder.join("Selects"));
    window.until("the photo", |app| app.selection.visible().len() == 1);
    window.harness.run();
    assert!(!has_field(&window));
}

#[test]
fn a_search_from_a_large_photo_goes_back_to_the_thumbnails() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    window.click_cell("IMG_0411.jpg", Modifiers::NONE);
    for keys in [&[Key::Space][..], &[Key::F], &[Key::Space, Key::F]] {
        for key in keys {
            window.press(*key);
        }
        assert_eq!(window.app().mode, Mode::Loupe);
        find(&mut window, "041");
        assert_eq!(window.app().mode, Mode::Grid);
        assert!(!window.app().is_full_screen());
        assert_eq!(window.shown().len(), 3);
        window.press(Key::Escape);
    }
    // What was found stays when one of it is opened.
    find(&mut window, "0411 0412");
    window.press(Key::Enter);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["IMG_0412"]);
    assert!(has_part(&window, "2 of 3 photos"));
}

#[test]
fn the_click_that_closes_the_list_of_missing_names_does_nothing_else() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    find(&mut window, "0411 0412 0499");
    window.click("1 not found: 0499");
    assert!(has(&window, "Copy list"));
    window.click_cell("IMG_0412.jpg", Modifiers::NONE);
    assert!(!has(&window, "Copy list"));
    assert_eq!(window.selected(), [""; 0]);
    window.click("1 not found: 0499");
    window.press(Key::Num4);
    window.click("End the search");
    assert!(has_field(&window), "that click closed the list");
    assert_eq!(ratings(&mut window, &["IMG_0411", "IMG_0412"]), [None; 2]);
}

#[test]
fn progress_follows_ratings_labels_rejections_and_undo() {
    let fixture = numbered(410..414);
    let mut window = by_name(&fixture, 4);
    assert!(has_part(&window, "4 photos  ·  0 of 4 reviewed"));
    window.click_cell("IMG_0410.jpg", Modifiers::NONE);
    for (key, reviewed) in [(Key::Num3, 1), (Key::ArrowRight, 1), (Key::Num6, 2)] {
        window.press(key);
        assert!(has_part(&window, &format!("{reviewed} of 4 reviewed")));
    }
    window.press(Key::ArrowRight);
    window.press(Key::X);
    assert!(has_part(&window, "3 of 4 reviewed"));
    window.press_with(CMD, Key::Z);
    assert!(has_part(&window, "2 of 4 reviewed"));
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    assert!(has_part(&window, "3 of 4 reviewed"));
    window.press(Key::Num0);
    assert!(has_part(&window, "2 of 4 reviewed"));
}

#[test]
fn n_goes_to_the_next_photo_not_reviewed_and_says_when_none_is_left() {
    let fixture = numbered(410..416);
    for (number, attributes) in [
        (411, r#"xmp:Rating="5""#),
        (412, r#"xmp:Label="Red""#),
        (414, r#"xmp:Rating="-1""#),
    ] {
        fixture.write(&format!("IMG_{number:04}.xmp"), sidecar(attributes));
    }
    let mut window = by_name(&fixture, 6);
    for next in ["IMG_0410", "IMG_0413", "IMG_0415"] {
        window.press(Key::N);
        assert_eq!(window.selected(), [next]);
    }
    assert!(!has_part(&window, "from the start"));
    window.press(Key::N);
    assert_eq!(window.selected(), ["IMG_0410"]);
    assert!(has(
        &window,
        "That was the last one. Went on from the start."
    ));
    window.press(Key::Num1);
    window.press(Key::N);
    window.press(Key::Num1);
    assert_eq!(window.rating("IMG_0413"), Some(Rating::Stars(1)));
    window.press(Key::N);
    window.press(Key::N);
    assert_eq!(window.selected(), ["IMG_0415"]);
    assert!(has(&window, "This is the only photo left to review."));
    window.press(Key::Num1);
    window.press(Key::N);
    assert_eq!(window.selected(), ["IMG_0415"]);
    assert!(has(&window, "All photos are reviewed."));
}

#[test]
fn n_stays_among_the_photos_shown() {
    let fixture = numbered(410..416);
    let mut window = by_name(&fixture, 6);
    find(&mut window, "0411 0414");
    window.press(Key::Enter);
    window.press(Key::Num2);
    window.press(Key::N);
    assert_eq!(window.selected(), ["IMG_0414"]);
    window.press(Key::N);
    let text = "This is the only photo shown left to review. The search hides 4 others.";
    assert!(has(&window, text));
    // Also with one photo in the window.
    window.press(Key::Space);
    window.press(Key::Num2);
    window.press(Key::N);
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.selected(), ["IMG_0414"]);
    let text = "All photos shown are reviewed. The search hides 4 others.";
    assert!(has(&window, text));
    window.press(Key::Escape);
    window.click("End the search");
    window.filter_by(&[(Section::Ratings, Value::Stars(2))]);
    window.press(Key::N);
    let text = "All photos shown are reviewed. The filter hides 4 others.";
    assert!(has(&window, text));
}

#[test]
fn n_brings_the_photo_into_view() {
    let fixture = numbered(0..120);
    for number in 1..119 {
        let stars = sidecar(r#"xmp:Rating="1""#);
        fixture.write(&format!("IMG_{number:04}.xmp"), stars);
    }
    let mut window = by_name(&fixture, 120);
    window.click_cell("IMG_0000.jpg", Modifiers::NONE);
    window.press(Key::N);
    let cell = window.cell("IMG_0119.jpg").rect();
    assert!(cell.top() > 108.0 && cell.bottom() < 780.0, "{cell:?}");
}

#[test]
fn the_names_of_the_selected_photos_are_copied() {
    let fixture = numbered(410..415);
    let mut window = by_name(&fixture, 5);
    let shortcut = CMD | Modifiers::SHIFT;
    let copy = |window: &mut Window| {
        send(window, [key(Key::C, shortcut)]);
        copied(window)
    };
    assert_eq!(copy(&mut window), None);
    window.harness.run();
    assert!(has(&window, "Select photos to copy their names."));
    window.click_cell("IMG_0413.jpg", Modifiers::NONE);
    window.click_cell("IMG_0411.jpg", CMD);
    let names = copy(&mut window);
    assert_eq!(names.as_deref(), Some("IMG_0411.jpg\nIMG_0413.jpg"));
    window.harness.run();
    assert!(has(&window, "2 file names copied."));

    window.right_click("IMG_0413.jpg");
    window.click("Copy 2 names without extensions");
    assert!(has(&window, "2 file names copied, without extensions."));
    window.right_click("IMG_0413.jpg");
    let usual = "Copy 2 names without extensions Shift+Cmd+C";
    window.harness.get_by_label(usual);
    window.press(Key::Escape);
    let names = copy(&mut window);
    assert_eq!(names.as_deref(), Some("IMG_0411\nIMG_0413"));
    // The menu is about the photo under the pointer.
    window.right_click("IMG_0410.jpg");
    window.harness.get_by_label("Copy name without extension");
    window.click("Copy name");
    assert!(has(&window, "1 file name copied."));
    assert_eq!(window.selected(), ["IMG_0411", "IMG_0413"]);
    // With one photo in the window, it is about that one.
    window.press(Key::Space);
    let names = copy(&mut window);
    assert_eq!(names.map(|names| names.lines().count()), Some(1));
}

#[test]
fn the_names_are_prepared_again_only_when_there_are_other_files() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    assert_eq!(window.app().name_indexes(), 0);
    find(&mut window, "041");
    let counted = window.app().recounts();
    for text in ["0", "1", "2", " 0411"] {
        type_text(&mut window, text);
    }
    window.press_with(CMD, Key::A);
    type_text(&mut window, "0411");
    assert_eq!(window.app().recounts(), counted, "nor are they counted");
    window.press(Key::Enter);
    window.press(Key::Num4);
    window.press_with(CMD, Key::Z);
    assert_eq!(window.app().name_indexes(), 1);
    fixture.photo("IMG_0411b.jpg", BLUE);
    window.until("the new photo", |app| app.selection.visible().len() == 2);
    assert_eq!(window.app().name_indexes(), 2);
    fs::remove_file(fixture.path("IMG_0411b.jpg")).unwrap();
    window.until("the photo to go", |app| app.selection.visible().len() == 1);
    assert_eq!(window.app().name_indexes(), 3);
}

#[test]
fn letters_in_other_fields_change_no_photo_either() {
    let fixture = numbered(410..413);
    // Enough for a field to find one.
    let keywords: Vec<_> = (0..15).map(|number| format!("Guest {number}")).collect();
    let keywords: Vec<_> = keywords.iter().map(String::as_str).collect();
    fixture.write("IMG_0410.xmp", about(&keywords, ""));
    let mut window = by_name(&fixture, 3);
    window.click_cell("IMG_0411.jpg", Modifiers::NONE);
    let settings = &mut window.app().settings;
    settings.filter_columns = vec!["Keywords".into()];
    settings.shows_filter = true;
    settings.filter_height = 300.0;
    window.harness.run();
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    let last = digit(3).into_iter();
    send(&mut window, last.chain([key(Key::Escape, Modifiers::NONE)]));
    assert_eq!(window.rating("IMG_0411"), None);
    // The keys for the search work there too.
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    find(&mut window, "0412");
    assert_eq!(window.shown(), ["IMG_0412"]);
}

/// Prints how long a frame takes with a long list in the field.
#[test]
#[ignore = "a measurement"]
fn a_long_list_in_the_field() {
    let fixture = numbered(0..50);
    let mut window = by_name(&fixture, 50);
    window.press_with(CMD, Key::F);
    for count in [0, 200, 2000, 6000] {
        let names: Vec<_> = (0..count)
            .map(|n| format!("20260115_143005_IMG_{n:04}.CR3"))
            .collect();
        window.press_with(CMD, Key::A);
        let start = Instant::now();
        send(&mut window, [Event::Paste(names.join("\n"))]);
        let pasted = start.elapsed();
        window.harness.run();
        let start = Instant::now();
        window.harness.run_steps(10);
        println!(
            "{count} names: pasted in {pasted:?}, then {:?} a frame",
            start.elapsed() / 10
        );
        window.press(Key::Escape);
        let start = Instant::now();
        window.harness.run_steps(10);
        println!("  without the keyboard {:?} a frame", start.elapsed() / 10);
        window.press_with(CMD, Key::F);
    }
}

#[test]
fn n_does_not_stop_at_a_photo_whose_rating_is_not_read_yet() {
    let fixture = numbered(410..413);
    // In the photo itself, so that only the decoder can tell.
    let rated = with_xmp(
        &fs::read(fixture.path("IMG_0411.jpg")).unwrap(),
        &sidecar(r#"xmp:Rating="5""#),
    );
    fixture.write("IMG_0411.jpg", rated);
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.settings.sort.key = SortKey::Name;
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.selection.visible().len() == 3);
    window.press(Key::N);
    assert_eq!(window.selected(), [""; 0]);
    assert!(has(&window, "Still reading 3 photos."));
    // One that the user has rated is no photo to wait for.
    window.press(Key::ArrowRight);
    window.press(Key::Num2);
    window.press(Key::N);
    assert_eq!(window.selected(), ["IMG_0410"]);
    assert!(has(&window, "Still reading 2 photos."));
    gate.open();
    window.until("all", |app| app.library.progress() == (3, 3));
    window.press(Key::N);
    assert_eq!(window.selected(), ["IMG_0412"]);
    assert_eq!(window.rating("IMG_0411"), Some(Rating::Stars(5)));
}

#[test]
fn n_and_a_rating_within_a_frame_rate_no_photo_that_was_not_seen() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    window.click_cell("IMG_0410.jpg", Modifiers::NONE);
    window.press(Key::Num1);
    let none = Modifiers::NONE;
    let mut keys = vec![key(Key::N, none)];
    keys.extend(digit(3));
    keys.extend([key(Key::Num6, none), key(Key::X, none)]);
    send(&mut window, keys);
    window.harness.run();
    assert_eq!(window.selected(), ["IMG_0411"]);
    let names = ["IMG_0410", "IMG_0411", "IMG_0412"];
    let one = Some(Rating::Stars(1));
    assert_eq!(ratings(&mut window, &names), [one, None, None]);
    let id = window.id("IMG_0411");
    assert_eq!(window.app().photo(id).unwrap().xmp.label, None);
    window.press(Key::Num3);
    let three = Some(Rating::Stars(3));
    assert_eq!(ratings(&mut window, &names), [one, three, None]);
}

#[test]
fn a_digit_right_after_the_click_on_the_magnifier_is_for_the_field() {
    let fixture = numbered(410..413);
    let mut window = by_name(&fixture, 3);
    window.click_cell("IMG_0411.jpg", Modifiers::NONE);
    window.harness.run_steps(30);
    let button = window.harness.get_by_label("Find photos by name (Cmd+F)");
    let pos = button.rect().center();
    window.harness.hover_at(pos);
    window.harness.run();
    let click = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    send(&mut window, [click(true)]);
    send(&mut window, [click(false)]);
    send(&mut window, digit(2));
    window.harness.run();
    assert_eq!(window.rating("IMG_0411"), None);
    assert_eq!(window.shown(), ["IMG_0412"]);
}

#[test]
fn a_list_is_copied_out_of_the_field_line_by_line() {
    let fixture = numbered(410..414);
    let mut window = by_name(&fixture, 4);
    window.press_with(CMD, Key::F);
    send(
        &mut window,
        [Event::Paste("IMG_0410\nIMG_0412, 0413\n".into())],
    );
    for cut in [Event::Copy, Event::Cut] {
        window.press_with(CMD, Key::A);
        send(&mut window, [cut]);
        let text = copied(&window);
        assert_eq!(text.as_deref(), Some("IMG_0410\nIMG_0412, 0413"));
    }
    window.harness.run();
    assert_eq!(window.shown().len(), 4, "nothing is left in the field");
}

#[test]
fn everything_fits_in_the_smallest_window() {
    let fixture = numbered(410..413);
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.selection.visible().len() == 3);
    let missing: Vec<_> = (500..600).map(|number| format!("0{number}")).collect();
    find(&mut window, &format!("0411, {}", missing.join(", ")));
    let end = window.harness.get_by_label("End the search").rect();
    assert!(end.right() <= 900.0, "{end:?}");
    let list = window.harness.get_by_label_contains("100 not found: 0500");
    let list = list.rect();
    assert!(list.right() < end.left(), "{list:?}");
}
