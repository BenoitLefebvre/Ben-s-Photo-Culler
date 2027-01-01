//! The window as a whole, with folders of made-up photos.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use culler_app::app::{Mode, missing_decoder};
use culler_app::files::{How, Order};
use culler_app::library::Look;
use culler_app::quit::Quit;
use culler_app::title_bar::TitleBar;
use culler_app::ui_zoom::UiZoom;
use culler_core::files::OnClash;
use culler_core::{Section, SortKey, Value};
use eframe::App as _;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, OutputCommand, PointerButton,
    TextureId, TouchPhase, Vec2, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use std::cell::RefCell;
use support::*;
use window::{CMD, Window};

const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));

fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

/// Does nothing but list the photos: there is no decoder.
fn listed_only(fixture: &Fixture) -> culler_app::app::Config {
    let mut config = fixture.window_config();
    config.library.decoder = "/does/not/exist".into();
    config
}

#[test]
fn a_digit_rates_the_whole_selection() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    assert_eq!(window.selected(), ["a", "b"]);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), STARS(3));
    assert_eq!(window.rating("b"), STARS(3));
    assert_eq!(window.rating("c"), None);
    let sidecar = fixture.path("b.xmp");
    window.until("the rating on disk", |_| rating_in(&sidecar) == STARS(3));

    window.press_with(CMD, Key::Z);
    assert_eq!(window.rating("a"), STARS(0));
    assert_eq!(window.rating("b"), STARS(0));
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    assert_eq!(window.rating("b"), STARS(3));
    window.press(Key::Num0);
    assert_eq!(window.rating("b"), STARS(0));
}

#[test]
fn digits_work_on_a_french_keyboard() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.press_physical(Key::Quote, Key::Num4);
    assert_eq!(window.rating("a"), STARS(4));
}

#[test]
fn a_label_or_rejection_is_taken_back_by_the_same_key() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let label = |window: &mut Window, name| {
        let id = window.id(name);
        window.app().photo(id).unwrap().xmp.label.clone()
    };
    window.press(Key::ArrowRight);
    window.press(Key::Num6);
    assert_eq!(label(&mut window, "a"), Some(Label::Red));
    // With only some of them red, all become red first.
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.press(Key::Num6);
    assert_eq!(label(&mut window, "b"), Some(Label::Red));
    window.press(Key::Num6);
    assert_eq!(label(&mut window, "a"), None);
    assert_eq!(label(&mut window, "b"), None);

    window.press(Key::X);
    assert_eq!(window.rating("a"), Some(Rating::Rejected));
    assert_eq!(window.rating("b"), Some(Rating::Rejected));
    window.press(Key::X);
    assert_eq!(window.rating("a"), STARS(0));
    window.press(Key::X);
    window.press(Key::Num0);
    assert_eq!(window.rating("a"), STARS(0));
}

#[test]
fn typing_in_a_text_field_changes_no_photo() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.harness.state_mut().text = Some(String::new());
    window.harness.run();
    for key in [Key::Num3, Key::X, Key::ArrowRight, Key::Space] {
        window.press(key);
    }
    assert_eq!(window.selected(), ["a"]);
    assert_eq!(window.rating("a"), None);
    assert_eq!(window.app().mode, Mode::Grid);
    window.harness.state_mut().text = None;
    window.harness.run();
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), STARS(3));
}

#[test]
fn a_large_folder_lays_out_only_what_is_on_screen() {
    let fixture = Fixture::new();
    for number in 0..6000 {
        fixture.write(&format!("IMG_{number:04}.jpg"), "");
    }
    let mut window = fixture.window_with(listed_only(&fixture));
    window.until("the photos", |app| app.selection.visible().len() == 6000);
    window.harness.run();
    let numbers = |window: &Window| -> Vec<usize> {
        let cells = window.harness.get_all_by_role(Role::ListBoxOption);
        let labels = cells.filter_map(|cell| cell.accesskit_node().label());
        let number = |label: String| label.strip_prefix("IMG_")?.get(..4)?.parse().ok();
        labels.filter_map(number).collect()
    };
    // Three columns, and nearly three rows on screen.
    let columns = 3;
    let first = numbers(&window);
    assert_eq!(first, Vec::from_iter(0..4 * columns));

    // In the middle, a fourth row can be partly visible, and there is one more
    // before them.
    window.press(Key::ArrowRight);
    for _ in 0..30 {
        window.press(Key::ArrowDown);
    }
    let later = numbers(&window);
    assert!(
        (5 * columns..=6 * columns).contains(&later.len()),
        "{later:?}"
    );
    assert!(later.contains(&(30 * columns)));
}

#[test]
fn a_rated_photo_stays_until_the_focus_moves() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.app().filter.toggle(Section::Ratings, Value::Missing);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.press(Key::Num5);
    assert_eq!(window.shown(), ["a", "b", "c", "d", "e"]);
    assert_eq!(window.selected(), ["b"]);
    // A second thought still reaches it.
    window.press(Key::Num4);
    assert_eq!(window.rating("b"), STARS(4));
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["a", "c", "d", "e"]);
    assert_eq!(window.selected(), ["c"]);
}

#[test]
fn auto_advance_goes_on_after_a_single_photo_only() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.press(Key::Num1);
    assert_eq!(window.selected(), ["a"], "it is off by default");
    window.app().settings.auto_advance = true;
    window.press(Key::Num2);
    assert_eq!(window.selected(), ["b"]);
    window.press(Key::Num6);
    assert_eq!(window.selected(), ["b"], "a label is no rating");
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.press(Key::Num2);
    assert_eq!(window.selected(), ["b", "c"]);
}

#[test]
fn nothing_happens_in_an_empty_folder() {
    let fixture = Fixture::new();
    let mut window = fixture.window();
    window.until("the folder", |app| app.library.is_listed());
    for key in [
        Key::ArrowRight,
        Key::ArrowDown,
        Key::Num5,
        Key::Num6,
        Key::X,
        Key::Space,
        Key::Z,
        Key::Escape,
    ] {
        window.press(key);
    }
    window.press_with(CMD, Key::Z);
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    assert_eq!(window.app().selection.focused(), None);
    assert_eq!(window.app().mode, Mode::Grid);
    assert!(window.app().library.errors().is_empty());
    assert_eq!(fs::read_dir(fixture.folder.path()).unwrap().count(), 0);
    window.harness.get_by_label("No photos here");
}

#[test]
fn every_state_without_photos_has_its_message() {
    let fixture = five();
    let config = fixture.window_config();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.harness.run();
    window.harness.get_by_label("No folder is open");

    window.app().open(fixture.path("not there"));
    window.until("the fault", |app| app.library.folder_fault().is_some());
    window.until_text("This folder was not found.");
    window.harness.get_by_label("This folder cannot be shown");

    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.selection.visible().len() == 5);
    window.harness.run();
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    window.harness.run();
    window.harness.get_by_label("No photos match the filter");
    window.harness.get_by_label("Clear filter").click();
    window.harness.run();
    assert_eq!(window.shown().len(), 5);
}

#[test]
fn an_unreadable_folder_mentions_the_privacy_settings() {
    let fixture = five();
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
    let mut window = fixture.window();
    window.until("the fault", |app| app.library.folder_fault().is_some());
    window.harness.run();
    window.harness.get_by_label_contains("Privacy & Security");
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_missing_decoder_is_named() {
    let fixture = five();
    assert_eq!(missing_decoder(Path::new(DECODER)), None);
    let mut config = listed_only(&fixture);
    config.problem = missing_decoder(&config.library.decoder);
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.selection.visible().len() == 5);
    window.harness.run();
    window
        .harness
        .get_by_label_contains("“culler-decoder” is missing");
    // The library finds out as well, but that is the same problem.
    window.until("the fault", |app| app.library.decoder_fault().is_some());
    window.harness.run();
    let again = window.harness.query_by_label_contains("cannot start");
    assert!(again.is_none());
}

#[test]
fn a_photo_that_cannot_be_shown_says_why() {
    let fixture = five();
    fixture.write("broken.jpg", "this is no photo");
    let mut window = fixture.loaded_window(6);
    let cell = "broken.jpg, cannot be shown";
    window.cell(cell).hover();
    let id = window.id("broken");
    let problem = window.app().photo(id).unwrap().problem.clone().unwrap();
    // The tooltip appears after a moment.
    window.harness.run_steps(60);
    window.harness.get_by_label(&problem);
}

#[test]
fn clicks_select_and_stars_rate() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.cell("b.jpg").click();
    window.harness.run();
    assert_eq!(window.selected(), ["b"]);
    window.cell("d.jpg").click_modifiers(CMD);
    window.harness.run();
    assert_eq!(window.selected(), ["b", "d"]);
    window
        .harness
        .get_by_label("e.jpg")
        .click_modifiers(Modifiers::SHIFT);
    window.harness.run();
    assert_eq!(window.selected(), ["d", "e"]);

    // On one of the selected photos, a star counts for all of them.
    window.cell("e.jpg").hover();
    window.harness.run();
    window
        .harness
        .get_by_label("4 stars for 2 photos (4)")
        .click();
    window.harness.run();
    assert_eq!(window.rating("d"), STARS(4));
    assert_eq!(window.rating("e"), STARS(4));
    // On another photo, for that one.
    window.cell("a.jpg").hover();
    window.harness.run();
    window.harness.get_by_label("Reject (X)").click();
    window.harness.run();
    assert_eq!(window.selected(), ["a"]);
    assert_eq!(window.rating("a"), Some(Rating::Rejected));
    assert_eq!(window.rating("e"), STARS(4));
}

#[test]
fn space_opens_the_focused_photo_and_escape_returns() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Grid, "nothing is focused");
    window.press(Key::ArrowRight);
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    // Here a key counts for the photo that is shown.
    window.press(Key::Num2);
    assert_eq!(window.rating("a"), None);
    assert_eq!(window.rating("b"), STARS(2));
    window.press(Key::ArrowDown);
    assert_eq!(window.selected(), ["c"]);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
    window.press(Key::O);
    assert_eq!(window.app().look, Look::Original);
}

#[test]
fn changes_in_the_folder_leave_the_selection_alone() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    fixture.photo("a2.jpg", BLUE);
    fs::remove_file(fixture.path("a.jpg")).unwrap();
    window.until("the new list", |app| app.selection.visible().len() == 5);
    window.until("the new photo", |app| {
        let photos = app.library.photos();
        photos.iter().any(|photo| photo.primary.ends_with("a2.jpg")) && photos.len() == 5
    });
    assert_eq!(window.shown(), ["a2", "b", "c", "d", "e"]);
    assert_eq!(window.selected(), ["b", "c"]);
    let focus = window.id("c");
    assert_eq!(window.app().selection.focused(), Some(focus));
}

#[test]
fn the_order_changes_the_grid() {
    let fixture = five();
    for (name, stars) in [("b", 5), ("c", 3), ("d", -1)] {
        let rating = format!("xmp:Rating=\"{stars}\"");
        fixture.write(&format!("{name}.xmp"), sidecar(&rating));
    }
    let mut window = fixture.loaded_window(5);
    let click = |window: &mut Window, label: &str| {
        window.harness.get_by_label(label).click();
        window.harness.run();
    };
    // Counted again a moment after the last sidecar.
    window.until_text("5 photos  ·  3 of 5 reviewed");
    window.app().sort.key = SortKey::Name;
    click(&mut window, "Ascending order. Click for descending.");
    assert_eq!(window.shown(), ["e", "d", "c", "b", "a"]);
    assert_eq!(window.app().settings.sort.key, SortKey::Name);
}

#[test]
fn settings_and_the_last_folder_come_back() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.harness.get_by_label("Hide the details").click();
    window.harness.run();
    window.app().settings.thumbnail_size = 300.0;
    fs::create_dir(fixture.path("favorite")).unwrap();
    window.app().settings.favorites = vec![fixture.path("favorite")];
    window.click("Favorites");
    window.harness.run();
    drop(window);

    let config = fixture.window_config();
    let mut window = Window::new(config, vec2(1200.0, 800.0), 1.0);
    window.until("the photos", |app| app.selection.visible().len() == 5);
    let settings = &window.app().settings;
    assert_eq!(settings.last_folder.as_deref(), Some(fixture.folder.path()));
    assert!(!settings.shows_details && settings.shows_folders);
    assert_eq!(settings.thumbnail_size, 300.0);
    window.harness.get_by_label("favorite");
}

#[test]
fn folders_open_and_can_be_pinned() {
    let fixture = five();
    fs::create_dir(fixture.path("inside")).unwrap();
    fixture.photo("inside/f.jpg", BLUE);
    let mut window = fixture.loaded_window(5);
    window
        .harness
        .get_by_label("Open the folder Photos")
        .click();
    window.until_text("Open the folder inside");
    window.harness.get_by_label("inside").hover();
    window.harness.run();
    window.harness.get_by_label("Add to favorites").click();
    window.harness.run();
    assert_eq!(window.app().settings.favorites, [fixture.path("inside")]);
    window.harness.get_by_label("Include subfolders").click();
    window.until("all photos", |app| app.selection.visible().len() == 6);
}

#[test]
fn an_idle_window_asks_for_no_frames() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    // The last sorting may still be due.
    let start = Instant::now();
    loop {
        window.harness.run();
        let output = window.harness.output();
        let delay = output
            .viewport_output
            .values()
            .map(|v| v.repaint_delay)
            .min();
        if delay > Some(Duration::from_secs(3600)) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "{delay:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_failed_save_is_shown_until_dismissed() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    window.harness.run();
    assert_ne!(window.rating("a"), STARS(3));
    window.harness.get_by_label("Dismiss").click();
    window.harness.run();
    assert!(window.app().library.errors().is_empty());
}

#[test]
fn the_question_on_quitting_holds_the_keys() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.press(Key::ArrowRight);
    window.app().quit = Quit::AskFailed;
    window.harness.run();
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), None);
    window.harness.get_by_label("Do not quit").click();
    window.harness.run();
    assert_eq!(window.app().quit, Quit::No);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), STARS(3));
}

#[test]
fn the_arrow_keys_work_after_a_control_was_clicked() {
    let fixture = Fixture::new();
    for name in ["a.jpg", "b.jpg", "c.jpg", "d.jpg"] {
        fixture.photo(name, RED);
    }
    let mut window = fixture.loaded_window(4);
    window.press(Key::ArrowRight);
    let slider = "Size of the thumbnails";
    for (control, expected) in [("Auto-advance", "b"), (slider, "c")] {
        let at = window.harness.get_by_label(control).rect().center();
        window.harness.hover_at(at);
        window.harness.drag_at(at);
        window.harness.step();
        window.harness.drop_at(at);
        window.harness.run_ok();
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), [expected], "after {control}");
    }
    assert!(window.app().settings.auto_advance);
}

#[test]
fn nothing_is_drawn_while_nothing_happens() {
    let fixture = Fixture::new();
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        fixture.photo(name, RED);
    }
    let mut window = fixture.loaded_window(3);
    window.press(Key::ArrowRight);
    // Until the last delayed frames are drawn.
    for _ in 0..20 {
        thread::sleep(Duration::from_millis(50));
        window.harness.step();
    }
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let count = move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    };
    window.harness.ctx.set_request_repaint_callback(count);
    // Longer than it takes to look for volumes and at the folder again.
    thread::sleep(Duration::from_secs(5));
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    // It is not that requests are no longer counted.
    fixture.photo("d.jpg", BLUE);
    window.until("the new photo", |_| requests.load(Ordering::SeqCst) > 0);
}

#[test]
fn the_original_look_is_announced() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let note = "Original look, without edits";
    window.press(Key::ArrowRight);
    assert!(window.harness.query_by_label(note).is_none());
    window.press(Key::O);
    window.harness.get_by_label(note);
    window.press(Key::Space);
    window.harness.get_by_label(note);
    window.click("Show edits");
    assert_eq!(window.app().look, Look::Edited);
    assert!(window.harness.query_by_label(note).is_none());
}

#[test]
fn two_columns_remain_in_a_small_window() {
    let fixture = five();
    let mut config = fixture.window_config();
    config.settings.folders_width = 420.0;
    config.settings.details_width = 520.0;
    config.settings.thumbnail_size = 130.0;
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.selection.visible().len() == 5);
    window.harness.run();
    let top = |window: &Window, name| window.cell(name).rect().top();
    assert_eq!(top(&window, "a.jpg"), top(&window, "b.jpg"));

    // Both come back when there is room again.
    window.harness.set_size(vec2(1500.0, 600.0));
    window.harness.run();
    window.harness.run();
    let settings = &window.app().settings;
    assert_eq!(settings.folders_width, 420.0);
    assert_eq!(settings.details_width, 520.0);
    let first = window.cell("a.jpg").rect();
    assert!((first.left() - 426.0).abs() < 3.0, "{first:?}");
    let last = window.cell("c.jpg").rect();
    assert!(last.right() < 1500.0 - 520.0, "{last:?}");
}

#[test]
fn a_panel_can_be_dragged_and_hidden_and_keeps_its_width() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let edge = pos2(window.app().settings.folders_width - 1.0, 400.0);
    window.harness.hover_at(edge);
    window.harness.run();
    window.harness.drag_at(edge);
    window.harness.run();
    window.harness.hover_at(edge + vec2(60.0, 0.0));
    window.harness.run();
    window.harness.drop_at(edge + vec2(60.0, 0.0));
    window.harness.run();
    let width = window.app().settings.folders_width;
    assert!((width - 280.0).abs() < 4.0, "{width}");
    window.click("Hide the folders");
    window.click("Show the folders");
    window.harness.run_steps(30);
    assert_eq!(window.app().settings.folders_width, width);
    let left = window.cell("a.jpg").rect().left();
    assert!((left - width - 6.0).abs() < 3.0, "{left}");
}

#[test]
fn few_images_are_sent_to_the_graphics_chip_in_one_frame() {
    let fixture = Fixture::new();
    for number in 10..34 {
        let path = fixture.path(&format!("{number}.jpg"));
        RgbImage::from_pixel(900, 600, Rgb(RED)).save(path).unwrap();
    }
    let mut window = fixture.loaded_window(24);
    window.harness.set_size(vec2(2000.0, 1200.0));
    window.app().settings.thumbnail_size = 130.0;
    window.harness.run();
    // At this size, all images on screen are sent again, in full.
    window.app().settings.thumbnail_size = 290.0;
    let textures = window.harness.ctx.tex_manager();
    let mut known: HashMap<TextureId, usize> = HashMap::new();
    let mut sent = Vec::new();
    for _ in 0..30 {
        let textures = textures.read();
        let all = textures.allocated();
        let now: HashMap<_, _> = all.map(|(id, meta)| (*id, meta.bytes_used())).collect();
        drop(textures);
        let new = now.iter().filter(|(id, _)| !known.contains_key(*id));
        sent.push(new.map(|(_, bytes)| bytes).sum::<usize>());
        known = now;
        window.harness.step();
    }
    // What was there before.
    sent.remove(0);
    // One more may be begun below the limit.
    let most = *sent.iter().max().unwrap();
    assert!(most <= 6_000_000 + 512 * 342 * 4, "{sent:?}");
    assert!(sent.iter().sum::<usize>() > 7_000_000, "{sent:?}");
}

#[test]
fn a_missing_decoder_does_not_hide_that_the_folder_is_gone() {
    let fixture = five();
    let mut config = listed_only(&fixture);
    config.problem = missing_decoder(&config.library.decoder);
    let folder = fixture.path("shoot");
    fs::create_dir(&folder).unwrap();
    fixture.photo("shoot/a.jpg", RED);
    let mut window = fixture.window_with(config);
    window.app().open(folder.clone());
    window.until("the photo", |app| app.selection.visible().len() == 1);
    fs::rename(&folder, fixture.path("elsewhere")).unwrap();
    window.until_text("This folder was not found.");
    window
        .harness
        .get_by_label_contains("“culler-decoder” is missing");
}

#[test]
fn a_broken_decoder_and_a_missing_folder_are_both_mentioned() {
    let fixture = five();
    let folder = fixture.path("shoot");
    fs::create_dir(&folder).unwrap();
    fixture.photo("shoot/a.jpg", RED);
    let mut window = fixture.window_with(listed_only(&fixture));
    window.app().open(folder.clone());
    window.until_text("/does/not/exist");
    fs::rename(&folder, fixture.path("elsewhere")).unwrap();
    window.until_text("This folder was not found.");
    window.harness.get_by_label_contains("/does/not/exist");
}

#[test]
fn settings_that_cannot_be_saved_are_mentioned() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let folder = fixture.config.path().join("config");
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.app().settings.thumbnail_size = 222.0;
    window.until_text("The settings could not be saved: the app may not write there.");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    window.app().settings.thumbnail_size = 223.0;
    let start = Instant::now();
    while window
        .harness
        .query_by_label_contains("The settings could not be saved")
        .is_some()
    {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        thread::sleep(Duration::from_millis(5));
    }
}

/// How many lines about lost ratings are laid out.
fn lost_lines(window: &Window) -> usize {
    window
        .harness
        .query_all_by_label_contains(": 3 stars")
        .count()
}

fn copied(window: &Window) -> Option<String> {
    let commands = &window.harness.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn every_lost_rating_can_be_read_in_a_small_window() {
    let fixture = five();
    let lines: Vec<_> = (0..6500)
        .map(|n| format!("/shoot/{n:04}.cr3: 3 stars. The drive is full."))
        .collect();
    fs::write(fixture.config.path().join("unsaved.txt"), lines.join("\n")).unwrap();
    let config = fixture.window_config();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.selection.visible().len() == 5);
    window.harness.run();
    assert!(
        (4..30).contains(&lost_lines(&window)),
        "{}",
        lost_lines(&window)
    );
    let first = window
        .harness
        .get_by_label_contains("/shoot/0000.cr3")
        .rect();
    assert!(first.max.y < 600.0);
    window.cell("a.jpg");
    assert!(first.min.y > 300.0, "the photos keep half of the window");

    window
        .harness
        .hover_at(first.left_center() + vec2(20.0, 0.0));
    window.harness.event(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, -1e6),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    window.harness.run();
    window.harness.get_by_label_contains("/shoot/6499.cr3");
    assert!(lost_lines(&window) < 30);

    window.harness.get_by_label("Copy list").click();
    window.harness.step();
    let text = copied(&window).expect("nothing was copied");
    assert_eq!(text, lines.join("\n"));
}

#[test]
fn undo_that_keeps_a_rating_says_so() {
    let fixture = five();
    let mut window = fixture.window_with(listed_only(&fixture));
    window.until("the photos", |app| app.library.progress() == (5, 5));
    window.harness.run();
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    window.press_with(CMD, Key::Z);
    let notice = "The earlier rating of “a.jpg” is not known";
    window.harness.get_by_label_contains(notice);
    assert_eq!(window.rating("a"), STARS(3));
    window.harness.get_by_label("Close this message").click();
    window.harness.run();
    assert!(window.harness.query_by_label_contains(notice).is_none());
}

#[test]
fn each_problem_is_dismissed_on_its_own() {
    const NOTICE: &str = "The earlier rating of “b.jpg” is not known";
    const ERROR: &str = "The change to “a.xmp” was not saved";
    const NOTE: &str = "/shoot/z.cr3: 4 stars. The drive is full.";
    for (button, gone) in [
        ("Close this message", NOTICE),
        ("Dismiss", ERROR),
        ("Delete this list", NOTE),
    ] {
        let fixture = five();
        let file = fixture.config.path().join("unsaved.txt");
        fs::write(&file, NOTE).unwrap();
        let mut window = fixture.window_with(listed_only(&fixture));
        window.until("the photos", |app| app.library.progress() == (5, 5));
        let folder = fixture.folder.path();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        window.press(Key::ArrowRight);
        window.press(Key::Num3);
        window.until("the error", |app| !app.library.errors().is_empty());
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        window.press(Key::ArrowRight);
        window.press(Key::Num3);
        window.press_with(CMD, Key::Z);
        let is_shown = |window: &Window, text| {
            let mut found = window.harness.query_all_by_label_contains(text);
            found.next().is_some()
        };
        for text in [NOTICE, ERROR, NOTE] {
            assert!(is_shown(&window, text), "{text}");
        }

        window.harness.get_by_label(button).click();
        window.harness.run();
        for text in [NOTICE, ERROR, NOTE] {
            assert_eq!(is_shown(&window, text), text != gone, "{button}: {text}");
        }
        if gone == NOTE {
            window.until("the removal", |_| !file.exists());
        } else {
            assert_eq!(fs::read_to_string(&file).unwrap(), NOTE);
        }
        window.app().on_exit();
        // An error not dismissed is added to the note.
        let left = fs::read_to_string(&file).unwrap_or_default();
        assert_eq!(left.contains(NOTE), gone != NOTE, "{button}");
        assert_eq!(left.contains(ERROR), gone != ERROR, "{button}");
    }
}

/// A window with problems, of a size, and what is behind it.
struct Problems {
    window: Window,
    fixture: Fixture,
    note: String,
}

impl Problems {
    /// `errors` lost ratings of this run and `lines` of the last one.
    fn new(size: Vec2, errors: usize, lines: usize) -> Self {
        let fixture = five();
        let note = (0..lines).map(|n| format!("/shoot/{n:04}.cr3: 3 stars. The drive is full."));
        let note = note.collect::<Vec<_>>().join("\n");
        fs::write(fixture.config.path().join("unsaved.txt"), &note).unwrap();
        let mut window = Window::new(listed_only(&fixture), size, 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (5, 5));
        window.press(Key::ArrowRight);
        for _ in 1..errors {
            window.press_with(Modifiers::SHIFT, Key::ArrowRight);
        }
        let folder = fixture.folder.path();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        window.press(Key::Num3);
        window.until("the errors", |app| app.library.errors().len() == errors);
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        window.harness.run();
        Self {
            window,
            fixture,
            note,
        }
    }

    /// Shows the message about undo as well.
    fn undo(&mut self) {
        self.window.press(Key::Num4);
        self.window.press_with(CMD, Key::Z);
        self.window.harness.run();
        assert!(self.window.app().library.notice().is_some());
    }

    /// Clicks twice at the same place, first on `button`. In between, `frames`
    /// are drawn after the one with the click.
    fn click_twice(&mut self, button: &str, frames: usize) {
        let harness = &mut self.window.harness;
        let pos = harness.get_by_label(button).rect().center();
        harness.hover_at(pos);
        for _ in 0..2 {
            for pressed in [true, false] {
                harness.event(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            harness.step();
            for _ in 0..frames {
                harness.step();
            }
        }
        harness.run();
    }

    /// Whether the list of the last run is still in its file at the end.
    fn has_note(mut self) -> bool {
        self.window.app().on_exit();
        let file = self.fixture.config.path().join("unsaved.txt");
        let text = fs::read_to_string(file).unwrap_or_default();
        text.starts_with(&self.note)
    }
}

const SIZES: [Vec2; 2] = [vec2(900.0, 600.0), vec2(1200.0, 800.0)];

#[test]
fn a_second_click_does_not_delete_the_list_of_the_last_run() {
    let mut deleted = Vec::new();
    for size in SIZES {
        for (errors, lines) in [(1, 40), (2, 40), (3, 40), (5, 40), (1, 4), (1, 5)] {
            for button in ["Dismiss", "Close this message"] {
                for frames in [0, 1, 5] {
                    let mut problems = Problems::new(size, errors, lines);
                    if button != "Dismiss" {
                        problems.undo();
                    }
                    problems.click_twice(button, frames);
                    let library = &problems.window.app().library;
                    match button {
                        "Dismiss" => assert!(library.errors().is_empty()),
                        _ => assert_eq!(library.notice(), None),
                    }
                    if !problems.has_note() {
                        deleted.push((button, size.x, errors, lines, frames));
                    }
                }
            }
        }
    }
    assert!(deleted.is_empty(), "deleted: {deleted:#?}");
}

#[test]
fn a_double_click_on_delete_does_not_clear_the_errors() {
    let mut cleared = Vec::new();
    for size in SIZES {
        for lines in [1, 2, 3, 40] {
            for errors in [1, 2, 3, 5] {
                let mut problems = Problems::new(size, errors, lines);
                // Time stands still, so this is a double-click.
                let harness = &mut problems.window.harness;
                let now = harness.ctx.input(|input| input.time);
                harness.input_mut().time = Some(now);
                problems.click_twice("Delete this list", 5);
                if problems.window.app().library.errors().is_empty() {
                    cleared.push((size.x, errors, lines));
                }
                assert!(!problems.has_note());
            }
        }
    }
    assert!(cleared.is_empty(), "cleared: {cleared:?}");
}

/// The focused folder is whole between the path bar and the problems.
#[track_caller]
fn assert_folder_in_view(window: &mut Window) -> String {
    window.harness.run();
    let name = window.focused_tile().expect("no folder has the focus");
    let folder = window.cell(&format!("{name}, folder")).rect();
    let up = "Go to the parent folder (Cmd+Up)";
    let bar = window.harness.get_by_label(up).rect();
    assert!(folder.top() >= bar.bottom(), "{folder:?} {bar:?}");
    let harness = &window.harness;
    let problems = [": 3 stars. The drive", "Dismiss", "Close this message"]
        .into_iter()
        .flat_map(|text| harness.query_all_by_label_contains(text))
        .map(|node| node.rect().top());
    let top = problems.fold(560.0, f32::min);
    assert!(folder.bottom() <= top, "{folder:?} {top}");
    name
}

#[test]
fn folders_stay_in_view_and_focused_while_problems_come_and_go() {
    let mut problems = Problems::new(SIZES[0], 2, 40);
    // Two columns, so that the cell above both photos is a folder.
    problems.window.app().settings.thumbnail_size = 130.0;
    problems.window.harness.run();
    let focused = |window: &mut Window| {
        let id = window.app().selection.focused().unwrap();
        let photo = window.app().photo(id).unwrap();
        let name = photo.primary.file_name().unwrap().to_string_lossy();
        let name = name.into_owned();
        let cells = window.harness.query_all_by_role(Role::ListBoxOption);
        let is_it = |cell: &egui_kittest::Node| {
            let label = cell.accesskit_node().label();
            label.is_some_and(|label| label.starts_with(&name))
        };
        cells.into_iter().find(is_it).map(|cell| cell.rect().top())
    };
    let before = focused(&mut problems.window).unwrap();
    for number in 0..40 {
        let name = format!("Shoot {number}/In");
        fs::create_dir_all(problems.fixture.path(&name)).unwrap();
    }
    // The last one: the focused photo stays in view, below all folders.
    problems.window.until_text("Shoot 39, folder");
    problems.window.harness.run();
    let after = focused(&mut problems.window).expect("the photo is in view");
    assert!((after - before).abs() < 1.0, "{before} {after}");
    problems.undo();
    problems.window.press(Key::ArrowUp);
    assert_folder_in_view(&mut problems.window);
    for (button, frames) in [("Close this message", 0), ("Dismiss", 1)] {
        let before = problems.window.focused_tile();
        problems.click_twice(button, frames);
        assert_eq!(problems.window.focused_tile(), before, "{button}");
        assert_folder_in_view(&mut problems.window);
        problems.window.press(Key::ArrowUp);
        assert_folder_in_view(&mut problems.window);
    }

    // Opening a folder closes the message about undo, which changes the height
    // in the same frame.
    problems.window.press_with(CMD, Key::A);
    problems.undo();
    problems.window.press(Key::ArrowUp);
    let name = assert_folder_in_view(&mut problems.window);
    problems.window.press(Key::Enter);
    let window = &mut problems.window;
    window.until_text("In, folder");
    assert_eq!(window.app().library.notice(), None);
    window.press_with(CMD, Key::ArrowUp);
    window.until("the way back", |app| app.focused_folder().is_some());
    assert_eq!(assert_folder_in_view(window), name);
    assert!(problems.has_note());
}

#[test]
fn a_long_line_is_shown_whole_under_the_pointer() {
    let mut problems = Problems::new(SIZES[0], 5, 40);
    let line = problems.window.app().library.errors()[0].clone();
    let harness = &mut problems.window.harness;
    let row = harness.get_by_label(&line).rect();
    harness.hover_at(row.left_center() + vec2(20.0, 0.0));
    harness.run();
    std::thread::sleep(Duration::from_millis(10));
    harness.run();
    assert_eq!(harness.query_all_by_label(&line).count(), 2);
}

const MOVING: &str = "Files are still being moved.";

#[test]
fn a_folder_that_waits_for_moved_photos_is_not_called_empty() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut window = fixture.loaded_window(1);
    let mover = window.app().library.freeze(&[fixture.path("a.jpg")]);
    let (begun, has_begun) = std::sync::mpsc::channel();
    let (end, may_end) = std::sync::mpsc::channel::<()>();
    let photos = std::thread::spawn(move || {
        let _ = mover.run(|_| {
            begun.send(()).unwrap();
            let _ = may_end.recv();
        });
    });
    has_begun.recv().unwrap();
    let folder = fixture.folder.path().to_owned();
    window.app().open(folder);
    for _ in 0..5 {
        window.harness.step();
        assert!(window.app().library.waits_for_files());
        window.harness.get_by_label(MOVING);
    }
    end.send(()).unwrap();
    photos.join().unwrap();
    window.until("the photo", |app| app.library.photos().len() == 1);
    assert!(window.harness.query_by_label(MOVING).is_none());
}

#[test]
fn undo_of_a_move_in_another_folder_asks_first() {
    let fixture = Fixture::with(&["a.jpg"]);
    let (other, third) = (tempfile::tempdir().unwrap(), Fixture::with(&["c.jpg"]));
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    let mut window = fixture.window_with(config);
    window.until("the photo", |app| app.library.photos().len() == 1);
    let library = &mut window.app().library;
    let id = library.photos()[0].id;
    let order = Order::Transfer {
        to: other.path().to_owned(),
        how: How::Move,
    };
    library.prepare_files(&[id], order, OnClash::Skip).unwrap();
    let plan = RefCell::new(None);
    window.until("the plan", |app| {
        *plan.borrow_mut() = app.library.take_prepared();
        plan.borrow().is_some()
    });
    let plan = plan.into_inner().unwrap().plan;
    window.app().library.run_files(plan);
    window.until("the move", |app| app.library.file_progress().is_none());
    window.app().open(third.folder.path().to_owned());
    window.until("the other photo", |app| app.library.photos().len() == 1);

    window.press_with(CMD, Key::Z);
    assert!(other.path().join("a.jpg").exists());
    let notice = window.app().library.notice().unwrap().to_owned();
    let to = other.path().file_name().unwrap().to_str().unwrap();
    assert!(
        notice.contains(to) && notice.contains("Moving 1 photo"),
        "{notice}"
    );
    // Once it is dismissed, the question comes again.
    window.app().library.dismiss_notice();
    window.press_with(CMD, Key::Z);
    assert_eq!(window.app().library.notice(), Some(&*notice));
    assert!(window.app().library.file_progress().is_none());
    window.press_with(CMD, Key::Z);
    window.until("the undo", |app| app.library.file_progress().is_none());
    assert!(fixture.path("a.jpg").exists());
}

/// As far as egui can be zoomed, in the smallest window: there is no room for most of
/// it, but it has to be drawn.
#[test]
fn the_whole_window_is_drawn_at_the_largest_zoom() {
    const ZOOM: f32 = 5.0;
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    // The bar of the Mac does not grow with the rest.
    window.app().title_bar = TitleBar::default().at_zoom(ZOOM);
    window.app().ui_zoom = UiZoom::without_limit(ZOOM);
    window.harness.set_pixels_per_point(ZOOM);
    window.harness.step();
    let size = vec2(900.0, 600.0) / ZOOM;
    window.harness.set_size(size);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (2, 2));
    window.press(Key::ArrowRight);
    assert_eq!(window.harness.ctx.content_rect().size(), size);
    assert_eq!(window.app().mode, Mode::Grid);
    window.press(Key::Space);
    window.harness.run_steps(5);
    assert_eq!(window.app().mode, Mode::Loupe);
}
