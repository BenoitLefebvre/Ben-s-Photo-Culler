//! Making a folder and giving it its name, from the left panel and the grid.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{Config, Mode};
use culler_app::command::Command;
use culler_app::files::{How, Order};
use culler_app::library::UndoHint;
use culler_app::quit::Quit;
use culler_app::settings::View;
use culler_app::tree::{Root, Tab};
use culler_core::files::OnClash;
use culler_core::{CameraKey, Correction};
use eframe::egui::accesskit::Role;
use eframe::egui::{
    self, Event, Key, Modifiers, PointerButton, Pos2, Rect, ViewportEvent, ViewportId, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

const FIELD: &str = "Name of the new folder";

/// Three photos and two folders.
fn shoot() -> Fixture {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    fs::create_dir_all(fixture.path("Selects/Best")).unwrap();
    fs::create_dir(fixture.path("Web")).unwrap();
    fixture
}

/// A name that is taken. Where the system takes two names for one if they
/// differ only in case, it is written in the other case; on Linux, where they
/// are two names, as the one that is there.
fn taken<'a>(in_other_case: &'a str, as_it_is: &'a str) -> &'a str {
    match cfg!(target_os = "linux") {
        true => as_it_is,
        false => in_other_case,
    }
}

fn working(fixture: &Fixture) -> Config {
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config
}

#[track_caller]
fn loaded_with(fixture: &Fixture, config: Config) -> Window {
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress().0 == app.library.photos().len() && app.library.is_listed()
    });
    window.harness.run_ok();
    let arrow = "Open the folder Photos";
    if window.harness.query_by_label(arrow).is_some() {
        window.click(arrow);
        until(&mut window, "the rows", |window| {
            find_row(window, "Loading…").is_none()
        });
    }
    window
}

#[track_caller]
fn loaded(fixture: &Fixture) -> Window {
    loaded_with(fixture, working(fixture))
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

fn field(window: &Window) -> Option<Rect> {
    let mut fields = window.harness.query_all_by_label(FIELD);
    fields.next().map(|field| field.rect())
}

fn typed(window: &Window) -> Option<String> {
    let mut fields = window.harness.query_all_by_label(FIELD);
    fields.next()?.accesskit_node().value()
}

#[track_caller]
fn until_field(window: &mut Window) {
    until(window, "the field", |window| field(window).is_some());
    window.harness.run_steps(2);
}

#[track_caller]
fn until(window: &mut Window, what: &str, is_done: impl Fn(&Window) -> bool) {
    let start = Instant::now();
    while !is_done(window) {
        assert!(start.elapsed() < LIMIT, "waited too long for {what}");
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Until the name is given, or it is told why not.
#[track_caller]
fn until_named(window: &mut Window, folder: &Path) {
    until(window, "the name", |_| folder.is_dir());
    until(window, "the end", |window| field(window).is_none());
    window.until("the end", |app| {
        !app.library.is_working_on_files() && !app.is_naming_folder()
    });
    window.harness.run_steps(4);
}

/// The row in the panel.
#[track_caller]
fn row(window: &Window, name: &str) -> Rect {
    find_row(window, name).unwrap_or_else(|| panic!("there is no row {name}"))
}

fn find_row(window: &Window, name: &str) -> Option<Rect> {
    let rows = window
        .harness
        .query_all_by_role_and_label(Role::ListBoxOption, name);
    let mut rows = rows.map(|row| row.rect());
    rows.find(|row| row.left() < 10.0)
}

fn click(window: &mut Window, at: Pos2, button: PointerButton) {
    window.harness.run_steps(30);
    window.harness.event(Event::PointerMoved(at));
    window.harness.step();
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
    window.harness.run_steps(4);
}

/// Chooses "New folder" in the menu at this place.
#[track_caller]
fn make_at(window: &mut Window, at: Pos2) {
    click(window, at, PointerButton::Secondary);
    window.click("New folder");
}

#[track_caller]
fn make_in_row(window: &mut Window, name: &str) {
    make_at(window, row(window, name).center());
    until_field(window);
}

/// In the grid, below everything.
const EMPTY: Pos2 = Pos2::new(600.0, 555.0);

/// With so few photos that there is room.
#[track_caller]
fn make_in_grid(window: &mut Window) {
    make_at(window, EMPTY);
    until_field(window);
}

fn small_cells(fixture: &Fixture) -> Config {
    let mut config = working(fixture);
    config.settings.thumbnail_size = *culler_app::settings::THUMBNAIL_SIZES.start();
    config.settings.shows_details = false;
    config
}

fn type_name(window: &mut Window, text: &str) {
    window.harness.event(Event::Text(text.into()));
    window.harness.run_steps(2);
}

#[track_caller]
fn assert_unrated(window: &mut Window) {
    for name in ["a", "b", "c"] {
        assert!(matches!(window.rating(name), None | Some(Rating::Stars(0))));
    }
}

#[test]
fn a_folder_is_made_in_a_row_and_named() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Selects");
    assert!(fixture.path("Selects/New folder").is_dir());
    assert_eq!(typed(&window).as_deref(), Some("New folder"));
    // In its place, inside the row above.
    let field_at = field(&window).unwrap();
    assert!(field_at.top() > row(&window, "Selects").top());
    assert!(field_at.left() > 40.0 && field_at.right() < 221.0);
    // All of it is selected, so typing replaces it.
    type_name(&mut window, "Portraits");
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path("Selects/Portraits"));
    assert!(!fixture.path("Selects/New folder").exists());
    assert!(find_row(&window, "New folder").is_none());
    // Among the others, by name.
    assert!(row(&window, "Best").top() < row(&window, "Portraits").top());
    // The open folder stays open.
    let open = window.app().settings.last_folder.clone();
    assert_eq!(open.as_deref(), Some(fixture.folder.path()));
    assert_eq!(window.app().library.errors().len(), 0);
}

#[test]
fn a_folder_is_named_above_the_open_filters() {
    let fixture = shoot();
    for number in 0..30 {
        fs::create_dir(fixture.path(&format!("Z{number:02}"))).unwrap();
    }
    let mut window = loaded(&fixture);
    window.harness.run_steps(12);
    let section = |window: &Window| window.harness.get_by_label("Add a group").rect().top() - 7.0;
    // The lowest row that is whole.
    let last = (0..30).rev().find(|number| {
        let row = find_row(&window, &format!("Z{number:02}"));
        row.is_some_and(|row| row.bottom() <= section(&window))
    });
    let parent = format!("Z{:02}", last.expect("some row"));
    make_in_row(&mut window, &parent);
    // Its row would be behind the section, and is brought into view.
    window.harness.run_steps(20);
    let place = field(&window).unwrap();
    assert!(place.bottom() <= section(&window), "{place:?}");
    assert!(place.top() > row(&window, &parent).top());
    // The letters are for the name only.
    type_name(&mut window, "Portraits");
    window.press(Key::P);
    window.press(Key::Num1);
    assert!(window.app().settings.shows_folders);
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path(&parent).join("Portraits"));
    assert!(row(&window, "Portraits").bottom() <= section(&window) + 1.0);
    assert_unrated(&mut window);
    assert!(!window.app().filter.is_on());
}

#[test]
fn a_taken_name_is_numbered_and_escape_keeps_it() {
    let fixture = shoot();
    let there = taken("new folder", "New folder");
    fs::create_dir(fixture.path("Web").join(there)).unwrap();
    let mut window = loaded(&fixture);
    let id = window.id("a");
    window.app().selection.click(id);
    make_in_row(&mut window, "Web");
    assert_eq!(typed(&window).as_deref(), Some("New folder 2"));
    type_name(&mut window, "Other");
    window.press(Key::Escape);
    assert_eq!(field(&window), None);
    window.harness.run_steps(8);
    assert!(fixture.path("Web/New folder 2").is_dir());
    assert!(!fixture.path("Web/Other").exists());
    row(&window, "New folder 2");
    // The key was only for the field.
    assert_eq!(window.selected(), ["a"]);
    window.press(Key::Num3);
    assert_eq!(window.rating("a"), Some(Rating::Stars(3)));
}

#[test]
fn a_folder_is_made_from_the_empty_part_of_the_grid() {
    let fixture = shoot();
    let mut window = loaded_with(&fixture, small_cells(&fixture));
    window.click_cell("b.jpg", Modifiers::NONE);
    make_in_grid(&mut window);
    assert!(fixture.path("New folder").is_dir());
    assert_eq!(window.tiles(), ["New folder", "Selects", "Web"]);
    // On its tile, and only there.
    assert_eq!(window.harness.query_all_by_label(FIELD).count(), 1);
    let tile = window.harness.get_by_label("New folder, folder").rect();
    assert!(tile.contains_rect(field(&window).unwrap()));
    type_name(&mut window, "Zoo");
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path("Zoo"));
    assert_eq!(window.tiles(), ["Selects", "Web", "Zoo"]);
    row(&window, "Zoo");
    // What is selected is for the photos, and can be moved there next.
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn an_empty_folder_takes_one_too() {
    let fixture = Fixture::new();
    let mut window = loaded(&fixture);
    assert!(has(&window, "No photos here"));
    make_in_grid(&mut window);
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path("New folder"));
    assert_eq!(window.tiles(), ["New folder"]);
}

#[test]
fn a_cell_keeps_its_own_menu() {
    let fixture = shoot();
    let mut window = loaded_with(&fixture, small_cells(&fixture));
    window.right_click("Web, folder");
    assert!(!has(&window, "New folder"));
    window.press(Key::Escape);
    let photo = window.cell("a.jpg").rect().center();
    click(&mut window, photo, PointerButton::Secondary);
    assert!(!has(&window, "New folder"));
}

#[test]
fn with_subfolders_included_the_name_is_typed_in_the_panel() {
    let fixture = shoot();
    let mut config = small_cells(&fixture);
    config.settings.include_subfolders = true;
    config.settings.shows_folders = false;
    let mut window = loaded_with(&fixture, config);
    make_in_grid(&mut window);
    assert!(window.app().settings.shows_folders);
    assert!(field(&window).unwrap().right() < 221.0);
    type_name(&mut window, "Panel");
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path("Panel"));
}

#[test]
fn a_tab_makes_one_in_the_open_folder() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    let open = fixture.path("Selects");
    window.app().go_to(open.clone());
    window.until("the folder", |app| app.library.is_listed());
    let tab = window.harness.get_by_role_and_label(Role::Tab, "Places");
    let at = tab.rect().center();
    click(&mut window, at, PointerButton::Secondary);
    window.click("New folder in “Selects”");
    until_field(&mut window);
    assert!(open.join("New folder").is_dir());
    assert!(field(&window).unwrap().right() < 221.0);
    window.press(Key::Escape);
    // A tab that does not have the open folder leaves it to one that has.
    let tab = window.harness.get_by_role_and_label(Role::Tab, "Favorites");
    let at = tab.rect().center();
    click(&mut window, at, PointerButton::Secondary);
    window.click("New folder in “Selects”");
    until_field(&mut window);
    assert_eq!(window.app().settings.tab, Tab::Places);
    assert!(open.join("New folder 2").is_dir());
}

#[test]
fn a_favorite_takes_one_and_it_is_no_favorite() {
    let fixture = shoot();
    let mut config = working(&fixture);
    // The second one is in the first one too.
    config.settings.favorites = vec![fixture.path("Selects"), fixture.path("Selects/Best")];
    config.settings.tab = Tab::Favorites;
    let mut window = loaded_with(&fixture, config);
    make_in_row(&mut window, "Selects");
    type_name(&mut window, "Mine");
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path("Selects/Mine"));
    row(&window, "Mine");
    make_in_row(&mut window, "Mine");
    assert_eq!(window.harness.query_all_by_label(FIELD).count(), 1);
    window.press(Key::Escape);
    let favorites = &window.app().settings.favorites;
    assert_eq!(
        *favorites,
        [fixture.path("Selects"), fixture.path("Selects/Best")]
    );
}

#[test]
fn one_undo_removes_it_and_a_redo_brings_it_back() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Selects");
    type_name(&mut window, "Mine");
    window.press(Key::Enter);
    let folder = fixture.path("Selects/Mine");
    until_named(&mut window, &folder);
    // It was made elsewhere, but where the user could see it.
    window.press_with(CMD, Key::Z);
    until(&mut window, "the undo", |_| !folder.exists());
    until(&mut window, "the row", |window| {
        find_row(window, "Mine").is_none()
    });
    assert!(window.app().library.next_undo().is_none());
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    until(&mut window, "the redo", |_| folder.is_dir());
    until(&mut window, "the row", |window| {
        find_row(window, "Mine").is_some()
    });
    window.until("the end", |app| !app.library.is_working_on_files());
    fs::write(folder.join("x"), "").unwrap();
    window.press_with(CMD, Key::Z);
    until(&mut window, "the reason", |window| {
        has(window, "it is not empty")
    });
    assert!(folder.join("x").exists());
    row(&window, "Mine");
}

#[test]
fn undo_takes_the_tile_away_and_leaves_a_folder_that_is_gone() {
    let fixture = shoot();
    let mut window = loaded_with(&fixture, small_cells(&fixture));
    make_in_grid(&mut window);
    window.press(Key::Escape);
    let folder = fixture.path("New folder");
    window.app().go_to(folder.clone());
    window.until("the folder", |app| app.library.is_listed());
    window.press_with(CMD, Key::Z);
    until(&mut window, "the undo", |_| !folder.exists());
    window.until("the parent", |app| app.library.folders().len() == 2);
    let open = window.app().settings.last_folder.clone();
    assert_eq!(open.as_deref(), Some(fixture.folder.path()));
    assert_eq!(window.tiles(), ["Selects", "Web"]);
}

#[test]
fn a_name_that_cannot_be_is_explained_in_place() {
    let fixture = shoot();
    fs::write(fixture.path("Selects/notes"), "").unwrap();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Selects");
    let (folder, file) = (taken("BEST", "Best"), taken("Notes", "notes"));
    let is_there = |name: &str| format!("There is already something named “{name}”.");
    let (folder_there, file_there) = (is_there(folder), is_there(file));
    for (name, problem) in [
        ("a/b", "“/” and “:” cannot be in a name."),
        ("a:b", "“/” and “:” cannot be in a name."),
        (".a", "A folder whose name begins with a dot is hidden."),
        (&"é".repeat(130), "This name is too long."),
        ("  ", "Type a name."),
        (folder, folder_there.as_str()),
        (file, file_there.as_str()),
    ] {
        window.press_with(CMD, Key::A);
        type_name(&mut window, name);
        window.press(Key::Enter);
        until(&mut window, problem, |window| has(window, problem));
        window.harness.run_steps(2);
        assert_eq!(typed(&window).as_deref(), Some(name));
        let text = window.harness.get_by_label_contains(problem).rect();
        assert!(!text.intersects(field(&window).unwrap()), "{name}");
        assert!(fixture.path("Selects/New folder").is_dir());
    }
    // It goes with the next letter, which arrives without another click.
    type_name(&mut window, "x");
    assert!(!has(&window, "There is already"));
    window.press(Key::Enter);
    until_named(
        &mut window,
        &fixture.path("Selects").join(format!("{file}x")),
    );
    assert_eq!(window.app().library.errors().len(), 0);
}

#[test]
fn another_letter_case_is_another_name() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "NEW Folder");
    window.press(Key::Enter);
    until(&mut window, "the row", |window| {
        find_row(window, "NEW Folder").is_some()
    });
    let found = fs::read_dir(fixture.path("Web")).unwrap();
    let names: Vec<_> = found.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, ["NEW Folder"]);
}

#[test]
fn a_click_elsewhere_keeps_the_name_typed_so_far() {
    let fixture = shoot();
    let mut window = loaded_with(&fixture, small_cells(&fixture));
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Kept");
    window.click_cell("b.jpg", Modifiers::NONE);
    // From now on the keys are for the photo.
    window.press(Key::Num4);
    assert_eq!(window.rating("b"), Some(Rating::Stars(4)));
    assert_eq!(window.selected(), ["b"]);
    until_named(&mut window, &fixture.path("Web/Kept"));

    // One that cannot be is not kept, and that is told.
    make_in_row(&mut window, "Web");
    let again = taken("kept", "Kept");
    type_name(&mut window, again);
    window.click_cell("c.jpg", Modifiers::NONE);
    until(&mut window, "the reason", |window| {
        has(
            window,
            &format!("There is already something named “{again}”."),
        ) && has(window, "The new folder is called “New folder”.")
    });
    assert!(fixture.path("Web/New folder").is_dir());
    window.until("the end", |app| !app.is_naming_folder());
}

#[test]
fn a_name_is_kept_when_its_field_goes_away() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Kept");
    window.app().settings.shows_folders = false;
    until_named(&mut window, &fixture.path("Web/Kept"));
}

/// The user may not have seen yet that it has gone.
#[test]
fn what_is_typed_on_after_the_field_has_gone_is_not_for_the_photos() {
    for ends_with_click in [false, true] {
        let fixture = shoot();
        let mut window = loaded_with(&fixture, small_cells(&fixture));
        window.press_with(CMD, Key::A);
        make_in_row(&mut window, "Web");
        type_name(&mut window, "Kept");
        window.app().settings.shows_folders = false;
        // The frames are a quarter of a second apart.
        let start = Instant::now();
        let mut after = 0;
        while after < 6 {
            assert!(start.elapsed() < LIMIT);
            in_one_frame(&mut window, Key::X, Some("x"));
            in_one_frame(&mut window, Key::Num5, Some("5"));
            window.harness.run_steps(2);
            assert_unrated(&mut window);
            after += usize::from(!window.app().is_naming_folder());
        }
        assert!(fixture.path("Web/Kept").is_dir());
        if ends_with_click {
            window.click_cell("b.jpg", Modifiers::NONE);
        } else {
            window.harness.run_steps(5);
        }
        in_one_frame(&mut window, Key::Num5, Some("5"));
        assert_eq!(window.rating("b"), Some(Rating::Stars(5)));
    }
}

/// One frame with the button going down or up.
fn button(window: &mut Window, at: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

#[test]
fn opening_another_folder_does_not_hide_why_a_name_was_refused() {
    let there = taken("best", "Best");
    let is_there = format!("There is already something named “{there}”.");
    for (name, problem) in [
        (there, is_there.as_str()),
        ("a/b", "“/” and “:” cannot be in a name."),
    ] {
        let fixture = shoot();
        let mut window = loaded(&fixture);
        make_in_row(&mut window, "Selects");
        type_name(&mut window, name);
        window.harness.run_steps(30);
        let at = row(&window, "Web").center();
        window.harness.event(Event::PointerMoved(at));
        window.harness.step();
        // The worker answers before the button goes up, and it is still a click.
        let now = window.harness.ctx.input(|input| input.time);
        window.harness.input_mut().time = Some(now);
        button(&mut window, at, true);
        until(&mut window, problem, |window| has(window, problem));
        window.harness.input_mut().time = Some(now + 0.1);
        button(&mut window, at, false);
        window.harness.input_mut().time = None;
        window.harness.run_steps(8);
        let open = window.app().settings.last_folder.clone();
        assert_eq!(open, Some(fixture.path("Web")));
        let text = format!("{problem} The new folder is called “New folder”.");
        assert_eq!(window.app().library.notice(), Some(&*text));
        assert!(has(&window, &text));
        assert!(fixture.path("Selects/New folder").is_dir());
        // Later it goes like any other.
        window.app().go_to(fixture.path("Selects"));
        assert_eq!(window.app().library.notice(), None);
    }
}

#[test]
fn a_pause_does_not_count_as_out_of_sight() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Kept");
    // Nothing was drawn for so long.
    let now = window.harness.ctx.input(|input| input.time) + 60.0;
    window.harness.input_mut().time = Some(now);
    window.app().settings.shows_folders = false;
    window.harness.step();
    window.harness.input_mut().time = None;
    assert_eq!(field(&window), None);
    window.app().settings.shows_folders = true;
    window.harness.run_steps(4);
    assert_eq!(typed(&window).as_deref(), Some("Kept"));
    // The time begins again with each look at it.
    window.app().settings.shows_folders = false;
    window.harness.step();
    window.app().settings.shows_folders = true;
    window.harness.run_steps(4);
    assert_eq!(typed(&window).as_deref(), Some("Kept"));
    assert!(!fixture.path("Web/Kept").exists());
}

#[test]
fn a_folder_that_goes_away_while_its_name_is_typed_is_told() {
    let fixture = shoot();
    let mut window = loaded_with(&fixture, small_cells(&fixture));
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Mine");
    fs::remove_dir(fixture.path("Web/New folder")).unwrap();
    window.press(Key::Enter);
    window.until("the end", |app| {
        !app.library.is_working_on_files() && !app.is_naming_folder()
    });
    window.harness.run_steps(4);
    let errors = window.app().library.errors().to_vec();
    assert!(
        matches!(&errors[..], [error] if error.contains("New folder")),
        "{errors:?}"
    );
    assert!(has(&window, &errors[0]));
    assert!(!fixture.path("Web/Mine").exists());
    window.click_cell("b.jpg", Modifiers::NONE);
    window.press(Key::Num4);
    assert_eq!(window.rating("b"), Some(Rating::Stars(4)));
}

#[test]
fn a_drive_that_goes_away_while_a_name_is_typed_is_told() {
    let fixture = shoot();
    let drive = tempfile::tempdir().unwrap();
    let path = drive.path().join("Card");
    fs::create_dir(&path).unwrap();
    let mut config = working(&fixture);
    let root = Root {
        path: path.clone(),
        name: "Card".into(),
    };
    config.volumes = Arc::new(move || {
        let there = root.path.is_dir().then(|| root.clone());
        there.into_iter().collect()
    });
    config.settings.tab = Tab::Volumes;
    let mut window = loaded_with(&fixture, config);
    window.app().settings.tab = Tab::Volumes;
    until(&mut window, "the volume", |window| {
        find_row(window, "Card").is_some()
    });
    make_in_row(&mut window, "Card");
    type_name(&mut window, "Mine");
    fs::remove_dir_all(&path).unwrap();
    until(&mut window, "the volume to go", |window| {
        find_row(window, "Card").is_none()
    });
    window.until("the end", |app| {
        !app.library.is_working_on_files() && !app.is_naming_folder()
    });
    window.harness.run_steps(4);
    assert_eq!(field(&window), None);
    let errors = window.app().library.errors().to_vec();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(has(&window, &errors[0]));
    assert!(!path.exists());
}

/// "Mine" was typed for a folder with a rated photo. The rating is not saved until
/// the decoder answers.
#[track_caller]
fn named_with_a_rating(fixture: &Fixture, slow: &Gate, view: View) -> Window {
    let mut config = working(fixture);
    config.settings.view = view;
    config.settings.include_subfolders = true;
    config.library.decoder = slow.decoder();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.library.photos().len() == 3);
    window.harness.run_steps(8);
    let arrow = "Open the folder Photos";
    if window.harness.query_by_label(arrow).is_some() {
        window.click(arrow);
    }
    until(&mut window, "the rows", |window| {
        find_row(window, "Web").is_some()
    });
    make_in_row(&mut window, "Web");
    let made = fixture.path("Web/New folder");
    fs::copy(fixture.path("a.jpg"), made.join("z.jpg")).unwrap();
    window.app().library.refocused();
    window.until("the photo", |app| app.library.photos().len() == 4);
    let id = window.id("z");
    let stars = culler_xmp::Change {
        rating: Some(Rating::Stars(4)),
        label: None,
    };
    window.app().library.mark(&[id], stars);
    // What was there before is not known yet.
    assert_eq!(window.app().library.pending_saves(), 1);
    type_name(&mut window, "Mine");
    window.press(Key::Enter);
    window
}

fn stars_in(sidecar: &Path) -> Option<Rating> {
    let saved = fs::read(sidecar).unwrap();
    culler_xmp::parse(&saved).unwrap().rating
}

/// Else the rating would be for a photo that is not at that place any more.
#[test]
fn a_folder_gets_its_name_after_the_rating_of_a_photo_in_it_is_saved() {
    let fixture = shoot();
    let slow = Gate::new();
    let mut window = named_with_a_rating(&fixture, &slow, View::Gallery);
    let made = fixture.path("Web/New folder");
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        window.harness.step();
        assert!(made.is_dir(), "it did not wait");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Each frame counts as a quarter of a second.
    assert!(has(&window, "gets the name “Mine” once"));
    slow.open();
    let named = fixture.path("Web/Mine");
    until_named(&mut window, &named);
    assert_eq!(stars_in(&named.join("z.xmp")), Some(Rating::Stars(4)));
    assert_eq!(window.app().library.errors(), [""; 0]);
    assert!(!has(&window, "gets the name “Mine” once"));
}

/// The photo on screen is another one than that in the folder. Keys reach it only
/// once the name is given.
#[test]
fn beside_the_filmstrip_it_is_told_what_a_name_waits_for() {
    let fixture = shoot();
    let slow = Gate::new();
    let mut window = named_with_a_rating(&fixture, &slow, View::Filmstrip);
    until(&mut window, "the reason", |window| {
        has(window, "gets the name “Mine” once")
    });
    window.harness.run_steps(4);
    assert!(fixture.path("Web/New folder").is_dir(), "it did not wait");
    let id = window.app().selection.focused().unwrap();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
    let notice = window.harness.get_by_label_contains("gets the name “Mine”");
    let notice = notice.rect();
    assert!(screen.contains_rect(notice), "{notice:?}");
    let cells = window.harness.query_all_by_role(Role::ListBoxOption);
    let cells = cells.map(|cell| cell.rect());
    let cells = cells.filter(|cell| cell.left() > 200.0);
    let lowest = cells.map(|cell| cell.bottom()).fold(0.0, f32::max);
    assert!(
        (1.0..=notice.top()).contains(&lowest),
        "{lowest} {notice:?}"
    );
    // The field still has the keyboard.
    window.press(Key::ArrowRight);
    window.press(Key::Num2);
    assert_eq!(window.app().selection.ids(), [id]);
    slow.open();
    let named = fixture.path("Web/Mine");
    until_named(&mut window, &named);
    assert!(!has(&window, "gets the name “Mine” once"));
    assert_unrated(&mut window);
    window.press(Key::ArrowRight);
    let next = window.app().selection.focused().unwrap();
    assert_ne!(next, id);
    window.press(Key::Num2);
    window.until("the ratings", |app| app.library.pending_saves() == 0);
    assert_eq!(window.app().selection.ids(), [next]);
    let photos = window.app().library.photos().iter();
    let rated = photos.filter(|photo| photo.xmp.rating == Some(Rating::Stars(2)));
    assert_eq!(rated.map(|photo| photo.id).collect::<Vec<_>>(), [next]);
    assert_eq!(stars_in(&named.join("z.xmp")), Some(Rating::Stars(4)));
    assert_eq!(window.app().library.errors(), [""; 0]);
}

/// Such as an undo.
#[test]
fn a_folder_gets_its_name_after_other_work_that_began_while_it_waited() {
    let fixture = shoot();
    let slow = Gate::new();
    let mut window = named_with_a_rating(&fixture, &slow, View::Gallery);
    window.harness.run_steps(4);
    let id = window.id("b");
    let order = Order::Transfer {
        to: fixture.path("Selects"),
        how: How::Copy,
    };
    let library = &mut window.app().library;
    library.prepare_files(&[id], order, OnClash::Skip).unwrap();
    let start = Instant::now();
    let poll = |library: &mut culler_app::library::Library| {
        assert!(start.elapsed() < LIMIT);
        library.poll();
        std::thread::sleep(Duration::from_millis(1));
    };
    let plan = loop {
        poll(library);
        if let Some(prepared) = library.take_prepared() {
            break prepared.plan;
        }
    };
    slow.open();
    while library.pending_saves() > 0 {
        poll(library);
    }
    // No frame was drawn since the rating is saved.
    library.run_files(plan);
    assert!(library.is_working_on_files());
    let named = fixture.path("Web/Mine");
    until_named(&mut window, &named);
    assert!(fixture.path("Selects/b.jpg").exists());
    assert_eq!(stars_in(&named.join("z.xmp")), Some(Rating::Stars(4)));
    assert_eq!(window.app().library.errors(), [""; 0]);
}

#[test]
fn an_undo_while_a_name_is_checked_removes_the_folder() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Mine");
    let at = window.harness.get_by_label("Auto-advance").rect().center();
    window.harness.run_steps(30);
    window.harness.event(Event::PointerMoved(at));
    window.harness.step();
    button(&mut window, at, true);
    // Before the next frame takes the answer of the worker.
    assert!(window.app().is_naming_folder());
    assert!(!window.app().library.is_working_on_files());
    window.app().run(Command::Undo);
    assert!(window.app().library.is_working_on_files());
    button(&mut window, at, false);
    window.until("the end", |app| {
        !app.library.is_working_on_files() && !app.is_naming_folder()
    });
    window.harness.run_steps(8);
    let left = fs::read_dir(fixture.path("Web")).unwrap().count();
    assert_eq!(left, 0);
    assert!(find_row(&window, "New folder").is_none());
    assert!(find_row(&window, "Mine").is_none());
    assert_eq!(window.app().library.errors().len(), 0);
    assert!(window.app().library.next_undo().is_none());
    assert!(window.app().library.next_redo().is_some());
    make_in_row(&mut window, "Web");
}

/// The undo can be over before the window is drawn again. The name was found to be
/// free before that, but nothing is left to have it.
#[test]
fn a_name_that_is_free_is_not_given_to_a_folder_that_undo_has_removed() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Mine");
    in_one_frame(&mut window, Key::Enter, None);
    assert!(window.app().is_naming_folder());
    assert!(!window.app().library.is_working_on_files());
    window.app().run(Command::Undo);
    let start = Instant::now();
    while window.app().library.is_working_on_files() {
        assert!(start.elapsed() < LIMIT);
        window.app().library.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!fixture.path("Web/New folder").exists());
    assert!(window.app().is_naming_folder(), "no frame was drawn");
    window.until("the end", |app| {
        !app.library.is_working_on_files() && !app.is_naming_folder()
    });
    window.harness.run_steps(8);
    assert_eq!(window.app().library.errors(), [""; 0]);
    assert!(find_row(&window, "New folder").is_none());
    assert!(window.app().library.next_undo().is_none());
    assert!(window.app().library.next_redo().is_some());
}

#[test]
fn a_double_click_on_a_row_while_typing_reaches_no_other_one() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Photos");
    // The row goes to the end, and those below it move up.
    type_name(&mut window, "Zoo");
    let at = row(&window, "Selects").center();
    // The clock of the window runs faster than the work.
    let options = |options: &mut egui::Options| {
        options.input_options.max_double_click_delay = 20.0;
    };
    window.harness.ctx.options_mut(options);
    window.harness.run_steps(90);
    window.harness.event(Event::PointerMoved(at));
    window.harness.step();
    for _ in 0..2 {
        for pressed in [true, false] {
            window
                .harness
                .input_mut()
                .events
                .push(Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
        }
        window.harness.step();
        until(&mut window, "the name", |_| fixture.path("Zoo").is_dir());
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(20));
            window.harness.step();
        }
        // It has the name already, and is where it was.
        assert_eq!(row(&window, "Selects").center(), at);
    }
    until_named(&mut window, &fixture.path("Zoo"));
    let open = window.app().settings.last_folder.clone();
    assert_eq!(open, Some(fixture.path("Selects")));
    row(&window, "Best");
}

#[test]
fn no_key_reaches_a_photo_while_a_name_is_typed() {
    let fixture = shoot();
    let mut window = loaded_with(&fixture, small_cells(&fixture));
    window.press_with(CMD, Key::A);
    let sort = window.app().sort;
    let at = row(&window, "Web").center();
    click(&mut window, at, PointerButton::Secondary);
    window.harness.run_steps(30);
    window.harness.get_by_label("New folder").click();
    // Also before the field is there.
    let keys = [
        Key::Num5,
        Key::X,
        Key::R,
        Key::C,
        Key::F,
        Key::Space,
        Key::ArrowRight,
        Key::Questionmark,
    ];
    let press = |window: &mut Window, key: Key| {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        window.harness.step();
    };
    for key in keys {
        press(&mut window, key);
    }
    window.harness.event(Event::Text("?".into()));
    until_field(&mut window);
    for key in keys {
        press(&mut window, key);
    }
    for key in [Key::F, Key::Z] {
        window.press_with(CMD, key);
    }
    window.press_with(CMD | Modifiers::SHIFT, Key::R);
    window.harness.event(Event::Text("?".into()));
    window.harness.run_steps(2);
    assert!(field(&window).is_some());
    assert!(typed(&window).unwrap().contains('?'));
    window.press(Key::Escape);
    window.harness.run_steps(4);
    assert_unrated(&mut window);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.app().sort, sort);
    assert_eq!(window.selected(), ["a", "b", "c"]);
    assert!(!window.app().is_renaming());
    let sheet = window.harness.query_by_label("Keyboard shortcuts");
    assert!(sheet.is_none());
    assert!(fixture.path("Web/New folder").is_dir());
}

/// The harness would give each event its own frame.
fn in_one_frame(window: &mut Window, key: Key, text: Option<&str>) {
    let press = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let text = text.map(|text| Event::Text(text.into()));
    let events = [Some(press(true)), text, Some(press(false))];
    let input = window.harness.input_mut();
    input.events.extend(events.into_iter().flatten());
    window.harness.step();
}

/// Until the first frame with the field, and not one more.
#[track_caller]
fn until_first_field(window: &mut Window) {
    let at = row(window, "Web").center();
    click(window, at, PointerButton::Secondary);
    window.harness.run_steps(30);
    window.harness.get_by_label("New folder").click();
    until(window, "the field", |window| field(window).is_some());
}

/// In the first frame after the field has got the keyboard, egui would still give it
/// to something else for these keys.
#[test]
fn a_key_right_after_the_field_appears_does_not_take_the_keyboard_from_it() {
    for key in [Key::ArrowRight, Key::ArrowUp, Key::ArrowDown, Key::Tab] {
        let fixture = shoot();
        let mut window = loaded_with(&fixture, small_cells(&fixture));
        window.press_with(CMD, Key::A);
        until_first_field(&mut window);
        in_one_frame(&mut window, key, Some("Mi"));
        in_one_frame(&mut window, Key::N, Some("n"));
        in_one_frame(&mut window, Key::Num5, Some("5"));
        window.harness.run_steps(2);
        let name = typed(&window).unwrap();
        // The arrows go through the name as well.
        assert!(name.contains("Min5"), "{key:?}: {name}");
        assert_unrated(&mut window);
        window.press(Key::Enter);
        until_named(&mut window, &fixture.path("Web").join(name));
    }
}

#[test]
fn escape_right_after_the_field_appears_keeps_the_name() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    until_first_field(&mut window);
    in_one_frame(&mut window, Key::Escape, None);
    window.harness.run_steps(3);
    assert_eq!(field(&window), None);
    assert!(!window.app().is_naming_folder());
    assert!(fixture.path("Web/New folder").is_dir());
}

#[test]
fn a_place_that_takes_none_says_why() {
    let fixture = shoot();
    let mut config = working(&fixture);
    let gone = fixture.path("Gone");
    config.settings.favorites = vec![gone, fixture.path("Web")];
    config.settings.tab = Tab::Favorites;
    set_access(fixture.path("Web"), 0o500);
    let mut window = loaded_with(&fixture, config);
    let missing = "Gone: This folder was not found.";
    until(&mut window, "the answer", |window| {
        find_row(window, missing).is_some()
    });
    // Windows tells that a folder takes nothing only when it is tried: there
    // the entry can be chosen, and the refusal comes after the click, see
    // `a_folder_that_became_locked_says_so_after_the_click`.
    let known_before = if cfg!(windows) { 1 } else { 2 };
    for (name, reason) in [
        (missing, "This folder was not found."),
        ("Web", "This folder is read-only or locked."),
    ]
    .into_iter()
    .take(known_before)
    {
        let at = row(&window, name).center();
        click(&mut window, at, PointerButton::Secondary);
        let is_disabled = |window: &Window| {
            let entry = window.harness.get_by_label("New folder");
            entry.accesskit_node().is_disabled()
        };
        until(&mut window, "the answer", is_disabled);
        let entry = window.harness.get_by_label("New folder").rect();
        window.harness.hover_at(entry.center());
        until(&mut window, reason, |window| {
            let texts = window.harness.query_all_by_label(reason);
            texts.count() > 0
        });
        window.press(Key::Escape);
    }
    set_access(fixture.path("Web"), 0o700);
}

#[test]
fn a_folder_that_became_locked_says_so_after_the_click() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    let at = row(&window, "Web").center();
    click(&mut window, at, PointerButton::Secondary);
    let mode = |mode| try_set_access(fixture.path("Web"), mode);
    mode(0o500).unwrap();
    window.click("New folder");
    until(&mut window, "the reason", |window| {
        has(window, "read-only or locked")
    });
    window.until("the end", |app| !app.is_naming_folder());
    mode(0o700).unwrap();
}

#[test]
fn the_open_folder_and_a_new_favorite_follow_the_name() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Mine");
    // As by a click on its own row, beside the field, and on its star.
    let folder = fixture.path("Web/New folder");
    window.app().settings.favorites.push(folder.clone());
    window.app().open(folder);
    let elsewhere = window.harness.get_by_label("Auto-advance").rect().center();
    click(&mut window, elsewhere, PointerButton::Primary);
    let named = fixture.path("Web/Mine");
    until_named(&mut window, &named);
    window.until("the folder", |app| app.library.is_listed());
    window.harness.run_steps(4);
    assert_eq!(window.app().settings.last_folder, Some(named.clone()));
    assert_eq!(window.app().settings.favorites, [named]);
    // The path bar shows it too.
    assert!(window.harness.query_all_by_label("Mine").count() >= 2);
    assert!(!has(&window, "cannot be shown"));
}

#[test]
fn other_volumes_show_it_in_their_tab() {
    let fixture = shoot();
    let mut config = working(&fixture);
    let root = Root {
        path: fixture.folder.path().to_owned(),
        name: "Drive".into(),
    };
    config.places = Vec::new();
    config.volumes = Arc::new(move || vec![root.clone()]);
    config.settings.tab = Tab::Volumes;
    let mut window = loaded_with(&fixture, config);
    until(&mut window, "the volume", |window| {
        find_row(window, "Drive").is_some()
    });
    make_in_row(&mut window, "Drive");
    type_name(&mut window, "Mine");
    window.press(Key::Enter);
    until_named(&mut window, &fixture.path("Mine"));
    row(&window, "Mine");
    let hint = window.app().library.next_undo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { text, .. }) if text.contains("“Mine”")),
        "{hint:?}"
    );
}

#[test]
fn the_clock_corrections_follow_the_name() {
    let fixture = shoot();
    let mut config = working(&fixture);
    let camera = CameraKey::new("X", None);
    let hour = Correction::from_seconds(3600).unwrap();
    let before = fixture.path("Web/New folder");
    config.settings.clocks.put(&before, &camera, Some(hour));
    let mut window = loaded_with(&fixture, config);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Mine");
    window.press(Key::Enter);
    let named = fixture.path("Web/Mine");
    until_named(&mut window, &named);
    let app = window.app();
    let expected = [(named.as_path(), &camera, hour)];
    assert_eq!(app.library.clocks().all(), expected);
    assert_eq!(app.settings.clocks.all(), expected);
}

#[test]
fn quitting_keeps_the_name_typed_so_far() {
    let fixture = shoot();
    let mut window = loaded(&fixture);
    make_in_row(&mut window, "Web");
    type_name(&mut window, "Mine");
    let root = |window: &mut Window, event: Option<ViewportEvent>| {
        let viewports = &mut window.harness.input_mut().viewports;
        let events = &mut viewports.get_mut(&ViewportId::ROOT).unwrap().events;
        events.clear();
        events.extend(event);
    };
    root(&mut window, Some(ViewportEvent::Close));
    window.harness.step();
    root(&mut window, None);
    window.until("the end", |app| app.quit == Quit::Now);
    assert!(fixture.path("Web/Mine").is_dir());
}

/// The rating of a photo in the folder is not saved before an unfinished move is put right.
#[test]
fn a_name_that_waits_for_a_repair_says_so() {
    let fixture = shoot();
    let slow = Gate::new();
    let mut window = named_with_a_rating(&fixture, &slow, View::Gallery);
    let journal = fixture.config.path().join("file-work.jsonl");
    fs::write(journal, "nonsense\n").unwrap();
    window.app().library.repair_files();
    window.until("the leftover", |app| app.library.leftover().is_some());
    window.until_text("gets the name “Mine” once the unfinished move is repaired.");
    window.app().library.forget_leftover();
    window.until_text("gets the name “Mine” once the ratings in it are saved.");
    slow.open();
    until_named(&mut window, &fixture.path("Web/Mine"));
}
