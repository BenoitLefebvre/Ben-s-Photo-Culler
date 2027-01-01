//! Folders in the grid, the tabs of the left panel and the path bar.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::Mutex;

use culler_app::app::{Config, Mode};
use culler_app::icons::IconSize;
use culler_app::tree::{Chosen, Root, Tab};
use culler_core::{Section, SortKey, Value};
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{
    self, Color32, ColorImage, CursorIcon, DroppedFile, Event, HoveredFile, Key, Modifiers,
    PointerButton, Pos2, Rect, ViewportId, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

const SHIFT: Modifiers = Modifiers::SHIFT;
const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));

/// Three folders and three photos.
fn both() -> Fixture {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    for name in ["Shoot 10", "Shoot 2/Selects", "Été d'or"] {
        fs::create_dir_all(fixture.path(name)).unwrap();
    }
    fixture.photo("Shoot 2/x.jpg", BLUE);
    fixture
}

const TILES: [&str; 3] = ["Été d'or", "Shoot 2", "Shoot 10"];

fn both_loaded(fixture: &Fixture) -> Window {
    let window = fixture.loaded_window(3);
    assert_eq!(window.tiles(), TILES);
    window
}

fn opened(window: &mut Window) -> PathBuf {
    window.app().settings.last_folder.clone().unwrap()
}

fn favorites(window: &mut Window) -> Vec<PathBuf> {
    window.app().settings.favorites.clone()
}

/// Waits until the open folder has been listed.
#[track_caller]
fn listed(window: &mut Window) {
    window.until("the folder", |app| app.library.is_listed());
    window.harness.run_ok();
}

/// The rows of the panel, from top to bottom.
fn rows(window: &Window) -> Vec<String> {
    let width = 220.0;
    let cells = window.harness.get_all_by_role(Role::ListBoxOption);
    let rows = cells.filter(|cell| cell.rect().right() <= width + 1.0);
    let mut rows: Vec<_> = rows
        .map(|row| {
            (
                row.rect().top() as i32,
                row.accesskit_node().label().unwrap(),
            )
        })
        .collect();
    rows.sort();
    rows.into_iter().map(|(_, name)| name).collect()
}

#[track_caller]
fn until_rows(window: &mut Window, expected: &[&str]) {
    let start = Instant::now();
    while rows(window) != expected {
        assert!(start.elapsed() < LIMIT, "{:?}", rows(window));
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Clicks an entry of the open menu.
#[track_caller]
fn choose(window: &mut Window, text: &str) {
    window.harness.run_steps(30);
    let all = window.harness.get_all_by_label(text);
    // The star of a row can have the same name, and the button above them.
    let wide = all.filter(|node| node.rect().width() > 50.0);
    let entry = wide.max_by_key(|node| node.rect().left() as i32);
    entry.unwrap().click();
    window.harness.run();
}

/// Clicks twice, with a frame in between.
fn double_click_at(window: &mut Window, pos: Pos2) {
    window.harness.run_steps(30);
    window.harness.event(Event::PointerMoved(pos));
    window.harness.step();
    for _ in 0..2 {
        click_at(window, pos);
    }
}

fn click_at(window: &mut Window, pos: Pos2) {
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.input_mut().events.extend(click);
    window.harness.step();
}

fn is_row_selected(window: &Window, name: &str) -> bool {
    let rows = window
        .harness
        .get_all_by_role_and_label(Role::ListBoxOption, name);
    let mut rows = rows.map(|row| row.accesskit_node().toggled());
    rows.any(|is| is == Some(Toggled::True))
}

/// The parts of the path that are shown, from left to right.
fn part_name(button: &egui_kittest::Node) -> String {
    button.accesskit_node().label().unwrap_or_default()
}

fn path(window: &Window) -> Vec<String> {
    let bar = window
        .harness
        .get_by_label("Go to the parent folder (Cmd+Up)");
    let bar = bar.rect();
    let buttons = window.harness.get_all_by_role(Role::Button);
    let parts = buttons.filter(|button| {
        let rect = button.rect();
        let others = ["Open in another app, and more", "Refresh (Cmd+R)"];
        !others.contains(&part_name(button).as_str())
            && rect.left() >= bar.right()
            && (rect.center().y - bar.center().y).abs() < 2.0
    });
    let mut parts: Vec<_> = parts
        .map(|part| {
            (
                part.rect().left() as i32,
                part.accesskit_node().label().unwrap(),
            )
        })
        .collect();
    parts.sort();
    parts.into_iter().map(|(_, name)| name).collect()
}

fn click_part(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    let part = window.harness.get_by_role_and_label(Role::Button, name);
    part.click();
    window.harness.run_ok();
}

/// Volumes that a test can connect and disconnect.
fn volumes(config: &mut Config, all: &[(&Path, &str)]) -> Arc<Mutex<Vec<Root>>> {
    let all = all.iter().map(|(path, name)| Root {
        path: path.to_path_buf(),
        name: (*name).to_owned(),
    });
    let mounted = Arc::new(Mutex::new(Vec::from_iter(all)));
    let list = Arc::clone(&mounted);
    config.volumes = Arc::new(move || list.lock().unwrap().clone());
    mounted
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

fn drop_at(window: &mut Window, at: Pos2, paths: &[PathBuf]) {
    window.harness.hover_at(at);
    let input = window.harness.input_mut();
    let hovered = paths.iter().map(|path| HoveredFile {
        path: Some(path.clone()),
        ..Default::default()
    });
    input.hovered_files = hovered.collect();
    window.harness.run_steps(3);
    let input = window.harness.input_mut();
    input.hovered_files.clear();
    for path in paths {
        input.dropped_files.push(Arc::new(Dropped(path.clone())));
    }
    window.harness.step();
}

fn center(window: &Window, text: &str) -> Pos2 {
    window.harness.get_by_label(text).rect().center()
}

#[test]
fn folders_come_first_in_name_order_whatever_the_photos_do() {
    let fixture = both();
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="5""#));
    let mut window = both_loaded(&fixture);
    for key in [
        SortKey::Captured,
        SortKey::Name,
        SortKey::Rating,
        SortKey::Size,
        SortKey::Modified,
    ] {
        window.app().sort.key = key;
        for order in [
            "Ascending order. Click for descending.",
            "Descending order. Click for ascending.",
        ] {
            window.click(order);
            assert_eq!(window.tiles(), TILES, "{key:?}");
            let last = window.cell("Shoot 10, folder").rect();
            let photos = ["a.jpg, 5 stars", "b.jpg", "c.jpg"];
            for photo in photos.map(|name| window.cell(name).rect()) {
                let is_after = photo.top() > last.top() || photo.left() > last.right();
                assert!(is_after, "{key:?}");
                assert!((photo.size() - last.size()).length() < 0.01);
            }
        }
    }
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    window.harness.run();
    assert_eq!(
        (window.shown(), window.tiles()),
        (vec!["a".into()], TILES.map(String::from).to_vec())
    );
    window.harness.get_by_label_contains("1 of 3 photos");
    // With no photo left, the folders are still there.
    window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
    window.harness.run();
    assert!(window.shown().is_empty());
    assert_eq!(window.tiles(), TILES);
    window.harness.get_by_label("No photos match the filter");
    window.click("Clear filter");
    assert_eq!(window.shown().len(), 3);
}

#[test]
fn a_folder_opens_with_a_double_click_or_enter() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.click_cell("Shoot 2, folder", Modifiers::NONE);
    assert_eq!(window.focused_tile().as_deref(), Some("Shoot 2"));
    assert_eq!(opened(&mut window), fixture.folder.path());
    let pos = window.cell("Shoot 2, folder").rect().center();
    double_click_at(&mut window, pos);
    assert_eq!(opened(&mut window), fixture.path("Shoot 2"));
    listed(&mut window);
    assert_eq!(
        (window.shown(), window.tiles()),
        (vec!["x".into()], vec!["Selects".into()])
    );
    assert_eq!(window.focused_tile(), None);

    window.press(Key::Enter);
    assert_eq!(
        opened(&mut window),
        fixture.path("Shoot 2"),
        "nothing has the focus"
    );
    window.press(Key::ArrowRight);
    window.press(Key::Enter);
    assert_eq!(opened(&mut window), fixture.path("Shoot 2/Selects"));
    listed(&mut window);
    window.harness.get_by_label("No photos here");
}

#[test]
fn enter_and_space_do_nothing_new_on_a_photo() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::Enter);
    assert_eq!(opened(&mut window), fixture.folder.path());
    assert_eq!(window.app().mode, Mode::Grid);
    window.click_cell("Shoot 2, folder", Modifiers::NONE);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Grid, "a folder is no photo");
}

#[test]
fn the_way_up_leads_to_the_folder_just_left() {
    let fixture = both();
    for by_key in [true, false] {
        let mut window = both_loaded(&fixture);
        window.app().go_to(fixture.path("Shoot 2/Selects"));
        listed(&mut window);
        for left in ["Selects", "Shoot 2"] {
            match by_key {
                true => window.press_with(CMD, Key::ArrowUp),
                false => window.click("Go to the parent folder (Cmd+Up)"),
            }
            window.until("the folder", |app| app.focused_folder().is_some());
            assert_eq!(window.focused_tile().as_deref(), Some(left));
        }
        assert_eq!(opened(&mut window), fixture.folder.path());
        window.press(Key::ArrowRight);
        assert_eq!(window.focused_tile().as_deref(), Some("Shoot 10"));
    }
}

#[test]
fn nothing_is_above_a_volume() {
    let fixture = both();
    let mut config = fixture.window_config();
    volumes(&mut config, &[(fixture.folder.path(), "Drive")]);
    let mut window = fixture.window_with(config);
    window.until("the folders", |app| app.library.is_listed());
    window.click("Volumes");
    until_rows(&mut window, &["Drive"]);
    window.press_with(CMD, Key::ArrowUp);
    window.click("Go to the parent folder (Cmd+Up)");
    assert_eq!(opened(&mut window), fixture.folder.path());
}

#[test]
fn the_focus_far_down_is_brought_into_view_on_the_way_up() {
    let fixture = Fixture::new();
    for number in 0..200 {
        fs::create_dir(fixture.path(&format!("Shoot {number}"))).unwrap();
    }
    let mut window = fixture.window();
    listed(&mut window);
    assert!(
        window.tiles().len() < 30,
        "only those on screen are laid out"
    );
    window.app().go_to(fixture.path("Shoot 150"));
    listed(&mut window);
    window.press_with(CMD, Key::ArrowUp);
    window.until("the folder", |app| app.focused_folder().is_some());
    window.harness.run();
    let cell = window.cell("Shoot 150, folder").rect();
    assert!(cell.top() > 126.0 && cell.bottom() < 780.0, "{cell:?}");
    // Another folder begins at its top, not where this one was.
    for number in 0..200 {
        fs::create_dir(fixture.path(&format!("Shoot 7/{number}"))).unwrap();
    }
    window.app().go_to(fixture.path("Shoot 7"));
    listed(&mut window);
    assert_eq!(window.tiles()[0], "0");
    assert!(window.cell("0, folder").rect().top() < 140.0);
}

#[test]
fn marks_do_nothing_while_a_folder_has_the_focus() {
    let fixture = both();
    for by_click in [true, false] {
        let mut window = both_loaded(&fixture);
        window.click_cell("a.jpg", Modifiers::NONE);
        window.click_cell("b.jpg", SHIFT);
        assert_eq!(window.selected(), ["a", "b"]);
        match by_click {
            true => window.click_cell("Shoot 10, folder", Modifiers::NONE),
            false => {
                window.click_cell("a.jpg", Modifiers::NONE);
                window.press(Key::ArrowLeft);
            }
        }
        assert_eq!(window.focused_tile().as_deref(), Some("Shoot 10"));
        assert!(window.selected().is_empty());
        for key in [Key::Num3, Key::Num6, Key::X, Key::Num0] {
            window.press(key);
        }
        for name in ["a", "b", "c"] {
            let id = window.id(name);
            let photo = window.app().photo(id).unwrap();
            assert_eq!((photo.xmp.rating, &photo.xmp.label), (None, &None));
        }
        assert_eq!(window.app().library.pending_saves(), 0);
    }
    let files = fs::read_dir(fixture.folder.path()).unwrap();
    assert_eq!(files.count(), 6, "nothing was written");
}

#[test]
fn a_folder_is_never_selected() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.press(Key::ArrowRight);
    assert_eq!(window.focused_tile().as_deref(), Some(TILES[0]));
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), ["a", "b", "c"]);
    assert_eq!(window.focused_tile(), None);
    window.press(Key::Num2);
    assert_eq!(window.rating("c"), STARS(2));

    // A range ends at the first photo.
    window.click_cell("b.jpg, 2 stars", Modifiers::NONE);
    for key in [Key::ArrowLeft, Key::ArrowLeft, Key::ArrowUp] {
        window.press_with(SHIFT, key);
        assert_eq!(window.selected(), ["a", "b"]);
        assert_eq!(window.focused_tile(), None);
    }
    // These clicks add to a selection, and a folder cannot be added.
    for modifiers in [CMD, SHIFT] {
        window.click_cell("Shoot 2, folder", modifiers);
        assert_eq!(window.selected(), ["a", "b"]);
        assert_eq!(window.focused_tile(), None);
    }
    // From a folder, Shift adds nothing either.
    window.click_cell("Shoot 2, folder", Modifiers::NONE);
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(window.focused_tile().as_deref(), Some("Shoot 10"));
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(
        (window.selected(), window.focused_tile()),
        (vec!["a".into()], None)
    );
}

#[test]
fn the_arrow_keys_keep_their_column_from_folders_to_photos() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let left = |window: &Window, text| window.cell(text).rect().left();
    // Three columns: the photos are exactly below the folders.
    assert_eq!(left(&window, "Shoot 2, folder"), left(&window, "b.jpg"));
    window.click_cell("Shoot 2, folder", Modifiers::NONE);
    window.press(Key::ArrowDown);
    assert_eq!(window.selected(), ["b"]);
    window.press(Key::ArrowUp);
    assert_eq!(window.focused_tile().as_deref(), Some("Shoot 2"));
    fs::create_dir(fixture.path("z")).unwrap();
    window.until_text("z, folder");
    window.click_cell("Shoot 2, folder", Modifiers::NONE);
    window.press(Key::ArrowDown);
    assert_eq!(window.selected(), ["a"]);
}

#[test]
fn with_subfolders_included_there_are_no_tiles() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.click("Include subfolders");
    window.until("all photos", |app| app.selection.visible().len() == 4);
    window.harness.run_ok();
    assert!(window.tiles().is_empty());
    window.press(Key::ArrowRight);
    assert_eq!(window.focused_tile(), None);
    // The way up still works.
    window.app().go_to(fixture.path("Shoot 2"));
    listed(&mut window);
    window.press_with(CMD, Key::ArrowUp);
    assert_eq!(opened(&mut window), fixture.folder.path());
    window.click("Include subfolders");
    window.until_text("Shoot 2, folder");
}

#[test]
fn only_folders_are_no_empty_folder() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("2026")).unwrap();
    let mut window = fixture.window();
    window.until_text("2026, folder");
    assert!(window.harness.query_by_label("No photos here").is_none());
    fs::remove_dir(fixture.path("2026")).unwrap();
    window.until_text("No photos here");
}

#[test]
fn folders_on_disk_and_tiles_agree() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.click_cell("Shoot 2, folder", Modifiers::NONE);
    fs::create_dir(fixture.path("A new one")).unwrap();
    window.until_text("A new one, folder");
    assert_eq!(
        window.focused_tile().as_deref(),
        Some("Shoot 2"),
        "it keeps the focus"
    );
    // The next one gets the focus of one that is gone.
    fs::remove_dir_all(fixture.path("Shoot 2")).unwrap();
    window.until("the change", |app| {
        app.focused_folder()
            .is_some_and(|folder| folder.ends_with("Shoot 10"))
    });
    assert_eq!(window.tiles(), ["A new one", "Été d'or", "Shoot 10"]);
    // And the panel shows the same.
    window.click("Open the folder Photos");
    assert_eq!(
        rows(&window),
        ["Photos", "A new one", "Été d'or", "Shoot 10"]
    );
    fs::create_dir(fixture.path("Another")).unwrap();
    window.until_text("Another, folder");
    assert_eq!(rows(&window).len(), 5);
}

#[test]
fn the_panel_learns_that_the_last_folder_is_gone() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.click("Open the folder Photos");
    window.click("Open the folder Shoot 2");
    until_rows(
        &mut window,
        &["Photos", "Été d'or", "Shoot 2", "Selects", "Shoot 10"],
    );
    // Not seen, as only the open folder is watched.
    fs::remove_dir(fixture.path("Shoot 2/Selects")).unwrap();
    window.app().go_to(fixture.path("Shoot 2"));
    until_rows(&mut window, &["Photos", "Été d'or", "Shoot 2", "Shoot 10"]);
}

#[test]
fn a_folder_that_may_not_be_read_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let locked = fixture.path("Shoot 10");
    let allow = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    window.click_cell("Shoot 10, folder", Modifiers::NONE);
    window.press(Key::Enter);
    window.until("the problem", |app| app.library.folder_fault().is_some());
    window.harness.run_ok();
    assert!(window.tiles().is_empty());
    assert_eq!(path(&window).last().unwrap(), "Shoot 10");
    window.press_with(CMD, Key::ArrowUp);
    window.until("the folder", |app| app.focused_folder().is_some());
    assert_eq!(window.focused_tile().as_deref(), Some("Shoot 10"));
    allow(0o755);
}

#[test]
fn a_double_click_does_not_open_the_folder_that_took_the_place() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let pos = window.cell("Shoot 2, folder").rect().center();
    window.harness.run_steps(30);
    window.harness.event(Event::PointerMoved(pos));
    window.harness.step();
    click_at(&mut window, pos);
    fs::remove_dir_all(fixture.path("Shoot 2")).unwrap();
    // The clock of the window stands while this waits.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(50));
    }
    click_at(&mut window, pos);
    assert_ne!(opened(&mut window), fixture.path("Shoot 10"));
}

#[test]
fn a_large_photoshop_file_is_listed() {
    let fixture = Fixture::with(&["a.jpg"]);
    fixture.write("wide.psb", "");
    let mut window = fixture.window();
    window.until("both", |app| app.selection.visible().len() == 2);
    assert_eq!(window.shown(), ["a", "wide"]);
}

#[test]
fn favorites_are_added_from_everywhere_but_never_twice() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let favorites = |window: &mut Window| window.app().settings.favorites.clone();
    // From a row, with its star and its menu.
    window.click("Open the folder Photos");
    window.harness.get_by_label("Été d'or").hover();
    window.harness.run();
    window.click("Add to favorites");
    window.right_click("Shoot 2");
    choose(&mut window, "Add to favorites");
    // From a tile.
    window.right_click("Shoot 10, folder");
    choose(&mut window, "Add to favorites");
    let all = TILES.map(|name| fixture.path(name));
    assert_eq!(favorites(&mut window), all);
    assert_eq!(
        opened(&mut window),
        fixture.folder.path(),
        "that opened nothing"
    );
    // The open folder.
    window.click("Favorites");
    window.click("Add current folder");
    assert_eq!(
        favorites(&mut window).last().unwrap(),
        fixture.folder.path()
    );
    assert_eq!(
        rows(&window)[..4],
        ["Été d'or", "Shoot 2", "Shoot 10", "Photos"]
    );

    // Where a folder is one already, it can only be removed.
    window.right_click("Shoot 2, folder");
    assert!(window.harness.query_by_label("Add to favorites").is_none());
    choose(&mut window, "Remove from favorites");
    window.click("Remove favorite");
    assert_eq!(favorites(&mut window), [all[0].clone(), all[2].clone()]);
    window.right_click("Shoot 10");
    choose(&mut window, "Remove from favorites");
    window.harness.get_by_label("Été d'or").hover();
    window.harness.run();
    window.click("Remove from favorites");
    assert!(favorites(&mut window).is_empty());
    window.harness.get_by_label_contains("No favorites yet");
    // The folders are all still there.
    assert!(all.iter().all(|folder| folder.is_dir()));
}

#[test]
fn a_double_click_on_a_star_changes_one_favorite() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let all = TILES.map(|name| fixture.path(name)).to_vec();
    window.app().settings.favorites = all.clone();
    window.click("Favorites");
    window.harness.get_by_label("Été d'or").hover();
    window.harness.run_steps(30);
    let pos = center(&window, "Remove from favorites");
    double_click_at(&mut window, pos);
    assert_eq!(window.app().settings.favorites, all[1..]);
}

#[test]
fn dropped_folders_become_favorites_and_files_do_not() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let favorites = |window: &mut Window| window.app().settings.favorites.clone();
    let paths = [
        fixture.path("a.jpg"),
        fixture.path("Shoot 2"),
        fixture.path("Shoot 10"),
    ];
    // Not on the photos or on another tab.
    for at in [
        egui::pos2(600.0, 500.0),
        egui::pos2(100.0, 350.0),
        center(&window, "Volumes"),
    ] {
        drop_at(&mut window, at, &paths);
        settle(&mut window);
        assert!(favorites(&mut window).is_empty(), "{at:?}");
    }
    let at = center(&window, "Favorites");
    drop_at(&mut window, at, &paths);
    window.until("the favorites", |app| app.settings.favorites.len() == 2);
    assert_eq!(favorites(&mut window), paths[1..]);
    assert_eq!(window.app().settings.tab, Tab::Favorites);
    // In the list, and one of them again.
    let more = [fixture.path("Shoot 2"), fixture.path("Été d'or")];
    drop_at(&mut window, egui::pos2(100.0, 350.0), &more);
    window.until("the favorite", |app| app.settings.favorites.len() == 3);
    drop_at(
        &mut window,
        egui::pos2(100.0, 350.0),
        &[fixture.path("a.jpg")],
    );
    settle(&mut window);
    assert_eq!(favorites(&mut window).len(), 3);
    assert_eq!(opened(&mut window), fixture.folder.path());
    drop_at(
        &mut window,
        egui::pos2(600.0, 500.0),
        &[fixture.folder.path().to_owned()],
    );
    settle(&mut window);
    assert_eq!(favorites(&mut window).len(), 3);
}

#[test]
fn favorites_can_be_dragged_into_another_order() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.app().settings.favorites = TILES.map(|name| fixture.path(name)).to_vec();
    window.click("Favorites");
    // With one open, its folders are part of it.
    window.click("Open the folder Shoot 2");
    until_rows(&mut window, &["Été d'or", "Shoot 2", "Selects", "Shoot 10"]);
    let order = ["Été d'or", "Shoot 2", "Selects", "Shoot 10"];
    assert_eq!(rows(&window), order);
    let drag = |window: &mut Window, from: &str, to: Pos2, cancel: bool| {
        window.harness.run_steps(30);
        let from = center(window, from);
        window.harness.hover_at(from);
        window.harness.step();
        window.harness.drag_at(from);
        window.harness.step();
        for step in 1..=4 {
            window
                .harness
                .hover_at(from + (to - from) * (step as f32 / 4.0));
            window.harness.step();
        }
        if cancel {
            window.harness.key_press(Key::Escape);
            window.harness.step();
        }
        window.harness.drop_at(to);
        window.harness.run();
    };
    let below = |window: &Window, name| center(window, name) + vec2(0.0, 8.0);
    let to = below(&window, "Shoot 10");
    drag(&mut window, "Été d'or", to, true);
    assert_eq!(rows(&window), order, "Esc calls it off");
    drag(&mut window, "Été d'or", egui::pos2(700.0, to.y), false);
    assert_eq!(rows(&window), order, "so does letting go elsewhere");
    drag(&mut window, "Été d'or", to, false);
    assert_eq!(
        rows(&window),
        ["Shoot 2", "Selects", "Shoot 10", "Été d'or"]
    );
    let to = center(&window, "Shoot 2") - vec2(0.0, 8.0);
    drag(&mut window, "Shoot 10", to, false);
    let order = ["Shoot 10", "Shoot 2", "Été d'or"].map(|name| fixture.path(name));
    assert_eq!(window.app().settings.favorites, order);
    // Only favorites themselves can be moved.
    drag(&mut window, "Selects", to, false);
    assert_eq!(window.app().settings.favorites, order);
    assert_eq!(
        opened(&mut window),
        fixture.folder.path(),
        "that opened nothing"
    );
}

#[test]
fn the_tab_and_the_order_of_the_favorites_come_back() {
    let fixture = both();
    let order = ["Shoot 2", "Été d'or", "Shoot 10"].map(|name| fixture.path(name));
    let mut window = both_loaded(&fixture);
    window.app().settings.favorites = order.to_vec();
    window.click("Favorites");
    drop(window);
    let mut window = Window::new(fixture.window_config(), vec2(1200.0, 800.0), 1.0);
    listed(&mut window);
    assert_eq!(window.app().settings.tab, Tab::Favorites);
    assert_eq!(rows(&window), ["Shoot 2", "Été d'or", "Shoot 10"]);
    window.click("Volumes");
    drop(window);
    let mut window = Window::new(fixture.window_config(), vec2(1200.0, 800.0), 1.0);
    window.harness.run_ok();
    assert_eq!(window.app().settings.tab, Tab::Volumes);
}

#[test]
fn a_favorite_on_a_missing_drive_stays_and_recovers() {
    let fixture = both();
    let drive = tempfile::tempdir().unwrap();
    let shoot = drive.path().join("Été/Shoot");
    fs::create_dir_all(shoot.join("Selects")).unwrap();
    let mut config = fixture.window_config();
    config.settings.favorites = vec![shoot.clone()];
    config.settings.tab = Tab::Favorites;
    let mounted = volumes(&mut config, &[(drive.path(), "Drive")]);
    let mut window = fixture.window_with(config);
    window.app().go_to(shoot.clone());
    listed(&mut window);
    assert_eq!(path(&window), ["Drive", "Été", "Shoot"]);
    let away = drive.path().with_extension("away");
    fs::rename(drive.path(), &away).unwrap();
    let before = std::mem::take(&mut *mounted.lock().unwrap());
    let gone = format!("Shoot: {NO_DRIVE}");
    until_rows(&mut window, &[&gone]);
    let text = format!("“Shoot” is not available. {NO_DRIVE}");
    window.until_text(&text);
    assert_eq!(path(&window), ["Drive", "Été", "Shoot"], "the path stays");
    fs::rename(&away, drive.path()).unwrap();
    *mounted.lock().unwrap() = before;
    window.until_text("Selects, folder");
    until_rows(&mut window, &["Shoot"]);
    assert_eq!(window.app().settings.favorites, [shoot]);
}

#[test]
fn other_tabs_leave_the_folder_and_the_selection_alone() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("b.jpg", SHIFT);
    for tab in ["Favorites", "Volumes", "Places"] {
        window.click(tab);
        assert_eq!(window.selected(), ["a", "b"]);
        assert_eq!(opened(&mut window), fixture.folder.path());
        assert_eq!(window.shown().len(), 3);
    }
    window.press(Key::Num4);
    assert_eq!(window.rating("b"), STARS(4));
    assert_eq!(window.rating("c"), None);
}

#[test]
fn each_part_of_the_path_opens_its_folder() {
    let fixture = both();
    let mut config = fixture.window_config();
    // The place is a folder on the volume.
    config.places[0].path = fixture.path("Shoot 2");
    volumes(&mut config, &[(fixture.folder.path(), "Drive")]);
    let mut window = Window::new(config, vec2(1200.0, 800.0), 1.0);
    let deep = fixture.path("Shoot 2/Selects");
    window.app().go_to(deep.clone());
    window.click("Volumes");
    until_rows(&mut window, &["Drive"]);
    window.click("Places");
    window.app().go_to(deep);
    listed(&mut window);
    assert_eq!(path(&window), ["Drive", "Shoot 2", "Selects"]);
    assert_eq!(rows(&window), ["Photos", "Selects"]);
    assert!(is_row_selected(&window, "Selects"));

    // In the same tab as long as it has the folder.
    click_part(&mut window, "Shoot 2");
    listed(&mut window);
    assert_eq!(opened(&mut window), fixture.path("Shoot 2"));
    assert_eq!(window.app().settings.tab, Tab::Places);
    assert!(is_row_selected(&window, "Photos"));
    window.until("the folder", |app| app.focused_folder().is_some());
    assert_eq!(window.focused_tile().as_deref(), Some("Selects"));
    click_part(&mut window, "Drive");
    listed(&mut window);
    assert_eq!(opened(&mut window), fixture.folder.path());
    assert_eq!(window.app().settings.tab, Tab::Volumes);
    assert!(is_row_selected(&window, "Drive"));

    // A click on the open folder changes nothing.
    window.press(Key::ArrowRight);
    let focused = window.focused_tile();
    click_part(&mut window, "Drive");
    assert_eq!(window.focused_tile(), focused);

    // Favorites are left if they do not have the folder, and only then.
    window.app().settings.favorites = vec![fixture.path("Shoot 2")];
    window.click("Favorites");
    let pos = window.cell("Shoot 2, folder").rect().center();
    double_click_at(&mut window, pos);
    listed(&mut window);
    assert_eq!(window.app().settings.tab, Tab::Favorites);
    // It has the name that it has among the places.
    assert!(is_row_selected(&window, "Photos"));
    window.press(Key::ArrowRight);
    window.press(Key::Enter);
    listed(&mut window);
    assert_eq!(rows(&window), ["Photos", "Selects"]);
    window.app().go_to(fixture.path("Shoot 10"));
    listed(&mut window);
    assert_eq!(window.app().settings.tab, Tab::Volumes);
    assert!(is_row_selected(&window, "Shoot 10"));
}

#[test]
fn the_path_can_be_copied() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let name = "Été d'or";
    window.app().go_to(fixture.path(name));
    listed(&mut window);
    let copied = |window: &mut Window| {
        window.harness.run_steps(30);
        window.harness.get_by_label("Copy path").click();
        let mut found = None;
        for _ in 0..4 {
            window.harness.step();
            for command in &window.harness.output().platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    found = Some(text.clone());
                }
            }
        }
        found.map(PathBuf::from)
    };
    let part = window.harness.get_by_role_and_label(Role::Button, name);
    part.click_secondary();
    window.harness.run();
    assert_eq!(copied(&mut window), Some(fixture.path(name)));
    window.app().go_to(fixture.folder.path().to_owned());
    listed(&mut window);
    window.right_click("Shoot 2, folder");
    assert_eq!(copied(&mut window), Some(fixture.path("Shoot 2")));
}

#[test]
fn a_long_path_hides_its_middle_in_a_menu() {
    let fixture = both();
    let mut config = fixture.window_config();
    volumes(&mut config, &[(fixture.folder.path(), "Drive")]);
    let names: Vec<_> = (1..=12)
        .map(|i| format!("Dossier d'été numéro {i}"))
        .collect();
    let deep: PathBuf = names.iter().collect();
    let deep = fixture.folder.path().join(deep);
    fs::create_dir_all(&deep).unwrap();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.click("Volumes");
    until_rows(&mut window, &["Drive"]);
    window.app().go_to(deep);
    listed(&mut window);
    let shown = path(&window);
    let more = "Show the hidden folders";
    assert_eq!(shown[..2], ["Drive", more]);
    let kept = shown.len() - 2;
    assert!(kept >= 3, "{shown:?}");
    assert_eq!(shown[2..], names[12 - kept..]);
    let last = window
        .harness
        .get_by_role_and_label(Role::Button, &names[11]);
    assert!(last.rect().right() < 900.0);
    let second = window
        .harness
        .query_by_role_and_label(Role::Button, &names[1]);
    assert!(second.is_none());
    // The menu has all the others.
    window.click(more);
    for name in &names[..12 - kept] {
        assert!(
            window
                .harness
                .query_by_role_and_label(Role::Button, name)
                .is_some()
        );
    }
    click_part(&mut window, &names[1]);
    assert!(opened(&mut window).ends_with(&names[1]));
}

#[test]
fn very_long_and_accented_names_stay_in_their_place() {
    let fixture = both();
    let long = format!("Été à la mer {}", "très ".repeat(40))
        .trim_end()
        .to_owned();
    fs::create_dir_all(fixture.path(&long).join("in")).unwrap();
    let mut config = fixture.window_config();
    volumes(&mut config, &[(fixture.folder.path(), "Drive")]);
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.click("Volumes");
    until_rows(&mut window, &["Drive"]);
    window.app().go_to(fixture.path(&long).join("in"));
    listed(&mut window);
    let bar = |window: &Window, name: &str| {
        let part = window.harness.get_by_role_and_label(Role::Button, name);
        part.rect()
    };
    assert_eq!(path(&window), ["Drive", &long, "in"]);
    assert!(bar(&window, "in").right() < 900.0);
    window.press_with(CMD, Key::ArrowUp);
    listed(&mut window);
    assert!(bar(&window, &long).right() < 900.0);
    window.press_with(CMD, Key::ArrowUp);
    window.until("the folder", |app| app.focused_folder().is_some());
    assert_eq!(window.focused_tile(), Some(long));
}

#[test]
fn names_stay_aligned_while_icons_load() {
    let fixture = both();
    let mut config = fixture.window_config();
    let gate = Arc::new(Mutex::new(false));
    let is_open = Arc::clone(&gate);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let list = Arc::clone(&asked);
    config.icons = Arc::new(move |folder: &Path, size: IconSize| {
        while !*is_open.lock().unwrap() {
            std::thread::sleep(Duration::from_millis(2));
        }
        list.lock().unwrap().push((folder.to_owned(), size.pixels));
        let side = size.pixels as usize;
        // One has no icon.
        let color = Color32::from_rgb(255, 0, 255);
        (!folder.ends_with("Shoot 2")).then(|| ColorImage::filled([side, side], color))
    });
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (3, 3));
    window.click("Open the folder Photos");
    // The pointer is drawn too.
    window.harness.hover_at(egui::pos2(100.0, 600.0));
    window.harness.run_steps(3);
    let before = names_at(&mut window);
    assert_eq!(magenta(&mut window), (0, 0), "nothing waits for the icons");
    *gate.lock().unwrap() = true;
    let start = Instant::now();
    while asked.lock().unwrap().len() < 7 {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(50));
    window.harness.run_ok();
    let (in_panel, elsewhere) = magenta(&mut window);
    assert_eq!(in_panel, 3 * 16 * 16, "three icons of one pixel per point");
    assert!(elsewhere > 2 * 100 * 100, "{elsewhere}");
    assert_eq!(names_at(&mut window), before);
}

/// Where the light pixels of each row of the panel begin after the icon.
fn names_at(window: &mut Window) -> Vec<Option<u32>> {
    let rows: Vec<_> = {
        let cells = window.harness.get_all_by_role(Role::ListBoxOption);
        let rows = cells.filter(|cell| cell.rect().right() <= 221.0);
        rows.map(|row| row.rect()).collect()
    };
    let image = window.harness.render().unwrap();
    let first_light = |row: egui::Rect| {
        let depth = if row == rows[0] { 0 } else { 14 };
        let from = 22 + depth + 17;
        (from..200).find(|&x| {
            let mut ys = row.top() as u32 + 4..row.bottom() as u32 - 4;
            ys.any(|y| image.get_pixel(x, y)[1] > 0x80)
        })
    };
    rows.iter().map(|row| first_light(*row)).collect()
}

/// How many pixels have the color of the icons, in the panel and right of it.
fn magenta(window: &mut Window) -> (usize, usize) {
    let image = window.harness.render().unwrap();
    let below_bars = image.enumerate_pixels().filter(|(_, y, _)| *y > 120);
    let mut counts = (0, 0);
    for (x, _, pixel) in below_bars {
        if pixel[0] > 200 && pixel[1] < 60 && pixel[2] > 200 {
            match x < 220 {
                true => counts.0 += 1,
                false => counts.1 += 1,
            }
        }
    }
    counts
}

/// The row called `name`, the last one if there are several.
#[track_caller]
fn last_row(window: &Window, name: &str) -> egui::Rect {
    let rows = window
        .harness
        .get_all_by_role_and_label(Role::ListBoxOption, name);
    let lowest = rows.map(|row| row.rect());
    lowest.max_by_key(|rect| rect.top() as i32).unwrap()
}

fn pointer_button(window: &mut Window, pos: Pos2, button: PointerButton, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

#[track_caller]
fn open_menu(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    let at = last_row(window, name).center();
    window.harness.hover_at(at);
    for pressed in [true, false] {
        pointer_button(window, at, PointerButton::Secondary, pressed);
    }
    window.harness.run();
    window.harness.get_by_label("Copy path");
}

/// Makes a folder that comes before all others in the open one, and waits until
/// the panel has a row more.
#[track_caller]
fn push_rows_down(window: &mut Window, fixture: &Fixture) {
    let count = rows(window).len();
    fs::create_dir(fixture.path("A")).unwrap();
    let start = Instant::now();
    while rows(window).len() == count {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Presses the main button at `at`, and holds it until the rows below the first
/// one have moved down. The clock stands still, or it would be a long press.
#[track_caller]
fn press_as_rows_move(window: &mut Window, fixture: &Fixture, at: Pos2) {
    let now = window.harness.ctx.input(|input| input.time);
    window.harness.input_mut().time = Some(now);
    pointer_button(window, at, PointerButton::Primary, true);
    push_rows_down(window, fixture);
}

/// The open folder is in the panel with those in it.
fn expanded(fixture: &Fixture) -> Window {
    let mut window = both_loaded(fixture);
    window.click("Open the folder Photos");
    window
}

/// The same as a favorite, before two of the folders in it.
fn expanded_favorite(fixture: &Fixture) -> (Window, [PathBuf; 3]) {
    let mut window = both_loaded(fixture);
    let all = [
        fixture.folder.path().to_owned(),
        fixture.path("Shoot 2"),
        fixture.path("Shoot 10"),
    ];
    window.app().settings.favorites = all.to_vec();
    window.click("Favorites");
    window.click("Open the folder Photos");
    assert_eq!(rows(&window).len(), 6);
    (window, all)
}

#[test]
fn an_open_menu_adds_the_folder_it_was_opened_on() {
    let fixture = both();
    let mut window = expanded(&fixture);
    open_menu(&mut window, "Shoot 2");
    push_rows_down(&mut window, &fixture);
    choose(&mut window, "Add to favorites");
    assert_eq!(window.app().settings.favorites, [fixture.path("Shoot 2")]);
}

#[test]
fn an_open_menu_removes_the_favorite_it_was_opened_on() {
    let fixture = both();
    let (mut window, all) = expanded_favorite(&fixture);
    open_menu(&mut window, "Shoot 10");
    push_rows_down(&mut window, &fixture);
    choose(&mut window, "Remove from favorites");
    assert_eq!(window.app().settings.favorites, all[..2]);
}

#[test]
fn an_open_menu_copies_the_path_it_was_opened_on() {
    let fixture = both();
    let mut window = expanded(&fixture);
    open_menu(&mut window, "Shoot 2");
    push_rows_down(&mut window, &fixture);
    window.harness.run_steps(30);
    window.harness.get_by_label("Copy path").click();
    let copied = (0..4).find_map(|_| {
        window.harness.step();
        let commands = &window.harness.output().platform_output.commands;
        commands.iter().find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(PathBuf::from(text)),
            _ => None,
        })
    });
    assert_eq!(copied, Some(fixture.path("Shoot 2")));
}

#[test]
fn a_menu_closes_when_its_folder_is_gone() {
    let fixture = both();
    let mut window = expanded(&fixture);
    open_menu(&mut window, "Shoot 2");
    fs::remove_dir_all(fixture.path("Shoot 2")).unwrap();
    until_rows(&mut window, &["Photos", "Été d'or", "Shoot 10"]);
    window.harness.run();
    assert!(window.harness.query_by_label("Copy path").is_none());
    fs::create_dir(fixture.path("Shoot 2")).unwrap();
    until_rows(&mut window, &["Photos", "Été d'or", "Shoot 2", "Shoot 10"]);
    window.harness.run();
    assert!(window.harness.query_by_label("Copy path").is_none());
    assert!(window.app().settings.favorites.is_empty());
}

/// Presses the row or the star of "Shoot 2", which moves away before the
/// button is let go. Returns the favorites and the open folder.
fn press_on_moving_row(fixture: &Fixture, on_star: bool) -> (Vec<PathBuf>, PathBuf) {
    let mut window = expanded(fixture);
    let row = last_row(&window, "Shoot 2");
    window.harness.hover_at(row.center());
    window.harness.run_steps(30);
    let at = match on_star {
        true => center(&window, "Add to favorites"),
        false => row.center(),
    };
    window.harness.hover_at(at);
    window.harness.step();
    press_as_rows_move(&mut window, fixture, at);
    pointer_button(&mut window, at, PointerButton::Primary, false);
    window.harness.run();
    let favorites = window.app().settings.favorites.clone();
    (favorites, opened(&mut window))
}

#[test]
fn a_press_is_not_for_the_folder_that_comes_under_the_pointer() {
    let fixture = both();
    let (favorites, open) = press_on_moving_row(&fixture, false);
    assert!(favorites.is_empty());
    let allowed = [fixture.path("Shoot 2"), fixture.folder.path().to_owned()];
    assert!(allowed.contains(&open), "{open:?}");
}

#[test]
fn a_press_on_a_star_is_not_for_another_folder() {
    let fixture = both();
    let (favorites, open) = press_on_moving_row(&fixture, true);
    let shoot = fixture.path("Shoot 2");
    assert!(
        favorites.iter().all(|folder| *folder == shoot),
        "{favorites:?}"
    );
    assert_eq!(open, fixture.folder.path());
}

#[test]
fn a_drag_moves_the_favorite_that_was_pressed() {
    let fixture = both();
    let (mut window, all) = expanded_favorite(&fixture);
    window.harness.run_steps(30);
    let at = last_row(&window, "Shoot 10").center();
    window.harness.hover_at(at);
    window.harness.step();
    press_as_rows_move(&mut window, &fixture, at);
    let top = last_row(&window, "Photos").center() - vec2(0.0, 8.0);
    for part in [0.3, 0.7, 1.0] {
        window.harness.hover_at(at + (top - at) * part);
        window.harness.step();
    }
    pointer_button(&mut window, top, PointerButton::Primary, false);
    let [photos, second, last] = all;
    assert_eq!(window.app().settings.favorites, [last, photos, second]);
}

#[test]
fn each_tab_keeps_its_own_place() {
    let fixture = Fixture::new();
    for number in 0..100 {
        fs::create_dir(fixture.path(&format!("Shoot {number}"))).unwrap();
    }
    let mut window = fixture.window();
    listed(&mut window);
    let favorites = (0..100).map(|number| fixture.path(&format!("Shoot {number}")));
    window.app().settings.favorites = favorites.collect();
    window.click("Open the folder Photos");
    window.harness.hover_at(egui::pos2(100.0, 400.0));
    window.harness.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -20.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    window.harness.run();
    let before = rows(&window);
    assert_ne!(before[0], "Photos");
    window.click("Favorites");
    assert_eq!(rows(&window)[0], "Shoot 0");
    window.click("Places");
    assert_eq!(rows(&window), before);
}

#[test]
fn the_way_up_is_not_taken_from_the_loupe() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.app().go_to(fixture.path("Shoot 2"));
    listed(&mut window);
    window.click_cell("x.jpg", Modifiers::NONE);
    window.press(Key::Num3);
    window.press(Key::Space);
    window.press_with(CMD, Key::ArrowUp);
    assert_eq!(opened(&mut window), fixture.path("Shoot 2"));
    assert_eq!(window.app().mode, Mode::Loupe);
    window.press_with(CMD, Key::Z);
    assert_eq!(window.rating("x"), STARS(0), "it can still be undone");
    // A click on the button is no mistake.
    window.click("Go to the parent folder (Cmd+Up)");
    assert_eq!(opened(&mut window), fixture.folder.path());
}

#[test]
fn the_button_for_favorites_fits_in_the_narrowest_panel() {
    let fixture = both();
    let mut config = fixture.window_config();
    config.settings.folders_width = 160.0;
    config.settings.tab = Tab::Favorites;
    let mut window = fixture.window_with(config);
    listed(&mut window);
    let right = window
        .harness
        .get_by_label("Add current folder")
        .rect()
        .right();
    assert!(right <= 152.0, "{right}");
    window.click("Add current folder");
    let button = window.harness.get_by_label_contains("Remove");
    assert!(button.rect().right() <= 152.0, "{:?}", button.rect());
}

#[test]
fn icons_come_even_if_the_volumes_are_never_listed() {
    let fixture = both();
    let mut config = fixture.window_config();
    let (gate, closed) = std::sync::mpsc::channel::<()>();
    let closed = Mutex::new(closed);
    config.volumes = Arc::new(move || {
        let _ = closed.lock().unwrap().recv();
        Vec::new()
    });
    let asked = Arc::new(Mutex::new(false));
    let was_asked = Arc::clone(&asked);
    config.icons = Arc::new(move |_, _| {
        *was_asked.lock().unwrap() = true;
        None
    });
    let mut window = fixture.window_with(config);
    window.until("an icon", |_| *asked.lock().unwrap());
    drop(gate);
}

const NO_DRIVE: &str = "This drive is not connected.";
const NO_FOLDER: &str = "This folder was not found.";

/// Whether the row that begins with `name` has the red X on its icon.
fn has_x(window: &mut Window, name: &str) -> bool {
    let row = {
        let cells = window.harness.get_all_by_role(Role::ListBoxOption);
        let mut rows = cells.filter(|cell| cell.rect().right() <= 221.0);
        let is_it = |row: &egui_kittest::Node<'_>| {
            let label = row.accesskit_node().label().unwrap();
            label.starts_with(name)
        };
        rows.find(is_it).unwrap().rect()
    };
    let image = window.harness.render().unwrap();
    let is_red = |x: u32, y: u32| {
        let [r, g, b, _] = image.get_pixel(x, y).0;
        r > 200 && g < 130 && b < 130
    };
    let columns = row.left() as u32 + 18..row.left() as u32 + 42;
    let lines = row.top() as u32..row.bottom() as u32;
    let red = columns.flat_map(|x| lines.clone().map(move |y| (x, y)));
    red.filter(|&(x, y)| is_red(x, y)).count() > 12
}

/// How many pixels are lighter than any row in a part of the window.
fn lit(window: &mut Window, part: Rect) -> usize {
    let image = window.harness.render().unwrap();
    let columns = part.left() as u32..part.right() as u32;
    let lines = part.top() as u32..part.bottom() as u32;
    let all = columns.flat_map(|x| lines.clone().map(move |y| (x, y)));
    all.filter(|&(x, y)| image.get_pixel(x, y).0[0] > 0x60)
        .count()
}

/// Whether "Not connected" is at the right of the row that begins with `name`,
/// where the names of these tests do not reach.
fn has_note(window: &mut Window, name: &str) -> bool {
    window.harness.hover_at(pos2(700.0, 500.0));
    window.harness.run_steps(3);
    let all = rows(window);
    let label = all.iter().find(|row| row.starts_with(name)).unwrap();
    let mut part = last_row(window, label);
    part.min.x = part.right() - 60.0;
    lit(window, part) > 60
}

/// Goes on for `seconds`, and fails if any favorite is marked as not there.
#[track_caller]
fn assert_no_x_for(window: &mut Window, seconds: f32) {
    let start = Instant::now();
    while start.elapsed().as_secs_f32() < seconds {
        window.harness.step();
        for text in [NO_DRIVE, NO_FOLDER] {
            assert!(window.harness.query_by_label_contains(text).is_none());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A favorite on a drive that a test can take away, before one that is there.
struct Portable {
    fixture: Fixture,
    drive: tempfile::TempDir,
    mounted: Arc<Mutex<Vec<Root>>>,
    window: Window,
}

impl Portable {
    fn new() -> Self {
        let fixture = both();
        let drive = tempfile::tempdir().unwrap();
        fs::create_dir_all(drive.path().join("Trip/Selects")).unwrap();
        let mut config = fixture.window_config();
        config.settings.favorites = vec![drive.path().join("Trip"), fixture.path("Shoot 2")];
        config.settings.tab = Tab::Favorites;
        let mounted = volumes(&mut config, &[(drive.path(), "Drive")]);
        let mut window = fixture.window_with(config);
        window.until("the photos", |app| app.library.progress() == (3, 3));
        window.harness.run_ok();
        Self {
            fixture,
            drive,
            mounted,
            window,
        }
    }

    fn away(&self) -> PathBuf {
        self.drive.path().with_extension("away")
    }

    fn unplug(&mut self) {
        fs::rename(self.drive.path(), self.away()).unwrap();
        self.mounted.lock().unwrap().clear();
        until_rows(&mut self.window, &[&format!("Trip: {NO_DRIVE}"), "Shoot 2"]);
    }

    fn plug_in(&mut self) {
        fs::rename(self.away(), self.drive.path()).unwrap();
        let path = self.drive.path().to_owned();
        let name = "Drive".into();
        self.mounted.lock().unwrap().push(Root { path, name });
    }
}

#[test]
fn a_favorite_is_gray_while_its_drive_is_not_connected() {
    let mut portable = Portable::new();
    portable.window.click("Open the folder Trip");
    until_rows(&mut portable.window, &["Trip", "Selects", "Shoot 2"]);
    // From here on without a click. What was in it is not shown any more.
    assert!(!has_note(&mut portable.window, "Trip"));
    portable.unplug();
    // That is normal, so there is no red.
    assert!(!has_x(&mut portable.window, "Trip"));
    assert!(has_note(&mut portable.window, "Trip"));
    assert!(!has_note(&mut portable.window, "Shoot 2"));
    assert!(!has_x(&mut portable.window, "Shoot 2"));
    portable.plug_in();
    until_rows(&mut portable.window, &["Trip", "Selects", "Shoot 2"]);
    assert!(!has_x(&mut portable.window, "Trip"));
    assert!(!has_note(&mut portable.window, "Trip"));
}

/// Well before a folder that is there is looked for again anyway.
const SOON: Duration = Duration::from_secs(20);

/// Goes to another app and back, as after deleting a folder in the Finder.
fn come_back(window: &mut Window) {
    for is_focused in [false, true] {
        let viewports = &mut window.harness.input_mut().viewports;
        viewports.entry(ViewportId::ROOT).or_default().focused = Some(is_focused);
        window.harness.step();
    }
}

#[test]
fn a_favorite_has_an_x_while_its_folder_is_not_there() {
    let mut portable = Portable::new();
    let folder = portable.fixture.path("Shoot 2");
    let away = portable.fixture.path("Other name");
    let window = &mut portable.window;
    assert_no_x_for(window, 0.5);
    window.click("Open the folder Shoot 2");
    until_rows(window, &["Trip", "Shoot 2", "Selects"]);
    // What was in it is not shown any more, and is again later.
    fs::rename(&folder, &away).unwrap();
    come_back(window);
    until_rows(window, &["Trip", &format!("Shoot 2: {NO_FOLDER}")]);
    assert!(has_x(window, "Shoot 2"));
    assert!(!has_x(window, "Trip"));
    fs::rename(&away, &folder).unwrap();
    until_rows(window, &["Trip", "Shoot 2", "Selects"]);
    assert!(!has_x(window, "Shoot 2"));
    window.click("Close the folder Shoot 2");
    // A file of that name is no folder.
    fs::rename(&folder, &away).unwrap();
    fs::write(&folder, "").unwrap();
    let start = Instant::now();
    come_back(window);
    until_rows(window, &["Trip", &format!("Shoot 2: {NO_FOLDER}")]);
    assert!(start.elapsed() < SOON);
}

#[test]
fn a_favorite_that_may_not_be_read_has_no_x() {
    use std::os::unix::fs::PermissionsExt;
    let mut portable = Portable::new();
    let locked = portable.fixture.path("Shoot 2");
    let allow = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    let inside = locked.join("Selects");
    portable.window.app().settings.favorites.push(inside);
    assert_no_x_for(&mut portable.window, 3.0);
    portable.window.click("Open the folder Shoot 2");
    assert_no_x_for(&mut portable.window, 1.0);
    allow(0o755);
}

#[test]
fn a_click_on_a_favorite_that_is_not_there_changes_nothing() {
    let mut portable = Portable::new();
    portable.unplug();
    let trip = portable.drive.path().join("Trip");
    let folder = portable.fixture.folder.path().to_owned();
    let window = &mut portable.window;
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("b.jpg", SHIFT);
    let label = format!("Trip: {NO_DRIVE}");
    let at = last_row(window, &label).center();
    window.harness.run_steps(30);
    window.harness.hover_at(at);
    window.harness.step();
    click_at(window, at);
    window.harness.run_steps(30);
    double_click_at(window, at);
    window.harness.run_ok();
    assert_eq!(opened(window), folder);
    assert_eq!(window.selected(), ["a", "b"]);
    assert_eq!(rows(window), [&label, "Shoot 2"]);

    // It can still be moved and removed.
    let below = last_row(window, "Shoot 2").center() + vec2(0.0, 8.0);
    window.harness.run_steps(30);
    window.harness.hover_at(at);
    window.harness.step();
    pointer_button(window, at, PointerButton::Primary, true);
    for part in [0.5, 1.0] {
        window.harness.hover_at(at + (below - at) * part);
        window.harness.step();
    }
    pointer_button(window, below, PointerButton::Primary, false);
    assert_eq!(window.app().settings.favorites.last(), Some(&trip));
    open_menu(window, &label);
    choose(window, "Remove from favorites");
    assert!(!window.app().settings.favorites.contains(&trip));
    assert_eq!(rows(window), ["Shoot 2"]);
}

#[test]
fn a_missing_open_folder_has_the_same_reason_in_the_middle() {
    let mut portable = Portable::new();
    let folder = portable.fixture.path("Shoot 2");
    let away = portable.fixture.path("Other name");
    portable.window.app().go_to(folder.clone());
    listed(&mut portable.window);
    fs::rename(&folder, &away).unwrap();
    let start = Instant::now();
    // Also in the panel, though nobody has come back to the window.
    let window = &mut portable.window;
    window.until_text(&format!("“Shoot 2” is not available. {NO_FOLDER}"));
    until_rows(window, &["Trip", &format!("Shoot 2: {NO_FOLDER}")]);
    assert!(start.elapsed() < SOON);
    // In a tab without favorites too.
    window.click("Places");
    window.until_text(&format!("“Shoot 2” is not available. {NO_FOLDER}"));
    fs::rename(&away, &folder).unwrap();
    window.until_text("Selects, folder");
}

#[cfg(target_os = "macos")]
#[test]
fn a_drive_listed_in_another_letter_case_is_there() {
    let fixture = both();
    let place = tempfile::tempdir().unwrap();
    let (before, after) = (place.path().join("Drive"), place.path().join("DRIVE"));
    fs::create_dir_all(before.join("Trip")).unwrap();
    let mut config = fixture.window_config();
    let trip = before.join("Trip");
    config.settings.favorites = vec![before.clone(), trip.clone()];
    config.settings.tab = Tab::Favorites;
    let mounted = volumes(&mut config, &[(&before, "Drive")]);
    let mut window = fixture.window_with(config);
    until_rows(&mut window, &["Drive", "Trip"]);
    fs::rename(&before, &after).unwrap();
    mounted.lock().unwrap()[0].path = after;
    // Long enough for the list to be read again.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        window.harness.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rows(&window), ["Drive", "Trip"]);
    window.click("Trip");
    assert_eq!(opened(&mut window), trip);
}

#[test]
fn a_narrow_row_has_a_symbol_for_a_drive_that_is_not_connected() {
    let mut portable = Portable::new();
    portable.unplug();
    let window = &mut portable.window;
    let label = format!("Trip: {NO_DRIVE}");
    window.app().settings.favorites[0].push("A longer name");
    let label = label.replace("Trip", "A longer name");
    window.app().settings.folders_width = 160.0;
    until_rows(window, &[&label, "Shoot 2"]);
    window.harness.hover_at(pos2(700.0, 500.0));
    window.harness.run_steps(30);
    let row = last_row(window, &label);
    assert!(row.right() < 170.0);
    let symbol = Rect::from_min_max(pos2(row.right() - 24.0, row.top()), row.max);
    assert!(lit(window, symbol) > 15);
    let before = Rect::from_min_max(pos2(row.right() - 30.0, row.top()), symbol.left_bottom());
    assert_eq!(lit(window, before), 0, "and no text");
    // The star takes its place.
    window.harness.hover_at(row.center());
    window.harness.run_steps(3);
    window.harness.get_by_label("Remove from favorites");
}

/// Gives other threads the time to do what they should not.
fn settle(window: &mut Window) {
    std::thread::sleep(Duration::from_millis(200));
    window.harness.run_ok();
}

type Asked = Arc<Mutex<Vec<(PathBuf, Chosen)>>>;

/// Two favorites, the first of them missing, and a stand-in for the dialog.
fn missing_favorite(fixture: &Fixture) -> (Window, Asked) {
    let asked = Asked::default();
    let mut config = fixture.window_config();
    let all = ["Gone", "Shoot 2"].map(|name| fixture.path(name));
    config.settings.favorites = all.to_vec();
    config.settings.tab = Tab::Favorites;
    let list = Arc::clone(&asked);
    config.choose_folder =
        Arc::new(move |start, chosen| list.lock().unwrap().push((start, chosen)));
    let mut window = fixture.window_with(config);
    until_rows(&mut window, &[&format!("Gone: {NO_FOLDER}"), "Shoot 2"]);
    (window, asked)
}

/// Asks for the folder of the first favorite, and returns the answer's way.
fn locate(window: &mut Window, asked: &Asked) -> (PathBuf, Chosen) {
    open_menu(window, &format!("Gone: {NO_FOLDER}"));
    choose(window, "Locate folder…");
    window.until("the dialog", |_| !asked.lock().unwrap().is_empty());
    asked.lock().unwrap().pop().unwrap()
}

#[test]
fn a_missing_favorite_can_be_located() {
    let fixture = both();
    let (mut window, asked) = missing_favorite(&fixture);
    open_menu(&mut window, "Shoot 2");
    assert!(window.harness.query_by_label("Locate folder…").is_none());
    window.press(Key::Escape);

    let (start, chosen) = locate(&mut window, &asked);
    assert_eq!(start, fixture.folder.path(), "the nearest that is there");
    chosen(None);
    settle(&mut window);
    assert_eq!(favorites(&mut window)[0], fixture.path("Gone"));

    let (_, chosen) = locate(&mut window, &asked);
    chosen(Some(fixture.path("Shoot 10")));
    until_rows(&mut window, &["Shoot 10", "Shoot 2"]);
    assert_eq!(opened(&mut window), fixture.folder.path());
}

#[test]
fn a_folder_that_is_a_favorite_already_is_refused() {
    let fixture = both();
    let (mut window, asked) = missing_favorite(&fixture);
    let (_, chosen) = locate(&mut window, &asked);
    chosen(Some(fixture.path("Shoot 2")));
    window.until_text("“Shoot 2” is a favorite already.");
    let all = ["Gone", "Shoot 2"].map(|name| fixture.path(name));
    assert_eq!(favorites(&mut window), all);
}

#[test]
fn a_located_folder_goes_only_to_the_favorite_it_was_asked_for() {
    let fixture = both();
    let (mut window, asked) = missing_favorite(&fixture);
    let (_, chosen) = locate(&mut window, &asked);
    let list = &mut window.app().settings.favorites;
    list.reverse();
    list.insert(0, fixture.path("Été d'or"));
    chosen(Some(fixture.path("Shoot 10")));
    until_rows(&mut window, &["Été d'or", "Shoot 2", "Shoot 10"]);

    let (mut window, asked) = missing_favorite(&fixture);
    let (_, chosen) = locate(&mut window, &asked);
    window.app().settings.favorites.remove(0);
    chosen(Some(fixture.path("Shoot 10")));
    settle(&mut window);
    assert_eq!(favorites(&mut window), [fixture.path("Shoot 2")]);
}

#[test]
fn an_unplugged_drive_is_not_to_be_located() {
    let mut portable = Portable::new();
    portable.unplug();
    open_menu(&mut portable.window, &format!("Trip: {NO_DRIVE}"));
    let harness = &portable.window.harness;
    assert!(harness.query_by_label("Locate folder…").is_none());
}

/// Presses on a favorite and moves the pointer to `to`, without letting go.
fn drag_to(window: &mut Window, name: &str, to: Pos2) {
    window.harness.run_steps(30);
    let from = last_row(window, name).center();
    window.harness.hover_at(from);
    window.harness.step();
    pointer_button(window, from, PointerButton::Primary, true);
    for part in [0.25, 0.5, 0.75, 1.0] {
        window.harness.hover_at(from + (to - from) * part);
        window.harness.step();
    }
}

#[test]
fn the_row_follows_the_pointer_in_a_drag() {
    let mut portable = Portable::new();
    portable.unplug();
    let window = &mut portable.window;
    let label = format!("Trip: {NO_DRIVE}");
    let row = last_row(window, &label);
    window.harness.hover_at(row.center());
    window.harness.run_steps(3);
    let cursor = window.harness.output().platform_output.cursor_icon;
    assert_eq!(cursor, CursorIcon::Grab);
    // Nothing else is there.
    let to = row.center() + vec2(0.0, 180.0);
    // Where its name comes, beside the pointer, which is in the picture too.
    let mut part = Rect::from_center_size(to + vec2(0.0, 24.0), row.size());
    part.set_right(to.x - 20.0);
    assert_eq!(lit(window, part), 0);
    drag_to(window, &label, to);
    assert!(lit(window, part) > 60);
    pointer_button(window, to, PointerButton::Primary, false);
    window.harness.run_steps(3);
    assert_eq!(lit(window, part), 0);
    until_rows(window, &["Shoot 2", &label]);
    // And back.
    let top = row.center() - vec2(0.0, 8.0);
    drag_to(window, &label, top);
    pointer_button(window, top, PointerButton::Primary, false);
    until_rows(window, &[&label, "Shoot 2"]);
    // Another start of the app has the same order.
    drag_to(window, &label, to);
    pointer_button(window, to, PointerButton::Primary, false);
    window.harness.run_ok();
    let order = favorites(window);
    let trip = portable.drive.path().join("Trip");
    assert_eq!(order, [portable.fixture.path("Shoot 2"), trip]);
    let Portable {
        fixture, window, ..
    } = portable;
    drop(window);
    assert_eq!(fixture.window_config().settings.favorites, order);
}

/// The pointer goes on before the next frame is drawn.
#[test]
fn a_favorite_goes_where_the_button_was_let_go() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let order = TILES.map(|name| fixture.path(name));
    window.app().settings.favorites = order.to_vec();
    window.click("Favorites");
    window.harness.run_steps(30);
    let first = last_row(&window, TILES[0]).center();
    let between = last_row(&window, TILES[1]).center() + vec2(0.0, 8.0);
    let last = last_row(&window, TILES[2]).center() + vec2(0.0, 8.0);
    let let_go_and_move_on = |window: &mut Window, at: Pos2, to: Pos2| {
        let release = Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        };
        let events = [release, Event::PointerMoved(to)];
        window.harness.input_mut().events.extend(events);
        window.harness.run_steps(3);
    };
    // Held for long, but not moved.
    window.harness.hover_at(first);
    pointer_button(&mut window, first, PointerButton::Primary, true);
    window.harness.run_steps(8);
    let_go_and_move_on(&mut window, first, last);
    assert_eq!(favorites(&mut window), order);
    // The whole way in one frame: no line has shown where it would go.
    window.harness.run_steps(30);
    window.harness.hover_at(first);
    pointer_button(&mut window, first, PointerButton::Primary, true);
    window.harness.run_steps(8);
    let_go_and_move_on(&mut window, last, last);
    assert_eq!(favorites(&mut window), order);
    drag_to(&mut window, TILES[0], between);
    let_go_and_move_on(&mut window, between, last);
    let expected = [1, 0, 2].map(|at| order[at].clone());
    assert_eq!(favorites(&mut window), expected);
}

#[test]
fn escape_in_a_drag_only_calls_off_the_drag() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    let order = ["Shoot 2", "Shoot 10"].map(|name| fixture.path(name));
    window.app().settings.favorites = order.to_vec();
    window.click("Favorites");
    until_rows(&mut window, &["Shoot 2", "Shoot 10"]);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    let to = last_row(&window, "Shoot 10").center() + vec2(0.0, 8.0);
    drag_to(&mut window, "Shoot 2", to);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Loupe, "the photo stays open");
    pointer_button(&mut window, to, PointerButton::Primary, false);
    window.harness.run_steps(3);
    assert_eq!(favorites(&mut window), order);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
    // Nor is the key lost where the panel is not shown.
    window.press(Key::Space);
    drag_to(&mut window, "Shoot 2", to);
    window.press(Key::F);
    window.press(Key::Escape);
    assert!(!window.app().is_full_screen());
}

#[test]
fn a_press_that_hardly_moves_is_a_click() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.app().settings.favorites = TILES.map(|name| fixture.path(name)).to_vec();
    window.click("Favorites");
    window.harness.run_steps(30);
    // Held for long, it is neither a click nor a drag.
    let at = last_row(&window, "Shoot 2").center();
    window.harness.hover_at(at);
    pointer_button(&mut window, at, PointerButton::Primary, true);
    window.harness.run_steps(8);
    let cursor = window.harness.output().platform_output.cursor_icon;
    assert_ne!(cursor, CursorIcon::Grabbing);
    pointer_button(&mut window, at, PointerButton::Primary, false);
    window.harness.run_steps(30);
    pointer_button(&mut window, at, PointerButton::Primary, true);
    window.harness.hover_at(at + vec2(3.0, 4.0));
    window.harness.step();
    pointer_button(
        &mut window,
        at + vec2(3.0, 4.0),
        PointerButton::Primary,
        false,
    );
    window.harness.run_ok();
    assert_eq!(opened(&mut window), fixture.path("Shoot 2"));
    assert_eq!(favorites(&mut window), TILES.map(|name| fixture.path(name)));
}

#[test]
fn the_list_scrolls_while_a_favorite_is_held_at_its_edge() {
    let fixture = Fixture::new();
    let names: Vec<_> = (0..100).map(|number| format!("Shoot {number}")).collect();
    for name in &names {
        fs::create_dir(fixture.path(name)).unwrap();
    }
    let mut window = fixture.window();
    window.app().settings.favorites = names.iter().map(|name| fixture.path(name)).collect();
    window.click("Favorites");
    let first = last_row(&window, "Shoot 0");
    let section = window.harness.get_by_label("Add a group").rect();
    let bottom = egui::pos2(first.center().x, section.top() - 24.0);
    drag_to(&mut window, "Shoot 0", bottom);
    let wait_for = |window: &mut Window, name: &str| {
        let start = Instant::now();
        while !rows(window).iter().any(|row| row == name) {
            assert!(start.elapsed() < LIMIT, "{:?}", rows(window));
            window.harness.step();
        }
    };
    wait_for(&mut window, "Shoot 99");
    window.harness.run_steps(30);
    let end = bottom + vec2(0.0, 8.0);
    window.harness.hover_at(end);
    window.harness.step();
    pointer_button(&mut window, end, PointerButton::Primary, false);
    window.harness.run_ok();
    let at = |window: &mut Window| {
        let all = favorites(window);
        all.iter().position(|path| *path == fixture.path("Shoot 0"))
    };
    let place = at(&mut window).unwrap();
    assert!(place >= 97, "{place}");
    // Up again.
    drag_to(&mut window, "Shoot 0", first.center());
    wait_for(&mut window, "Shoot 1");
    window.harness.run_steps(30);
    let top = first.center() - vec2(0.0, 8.0);
    window.harness.hover_at(top);
    window.harness.step();
    pointer_button(&mut window, top, PointerButton::Primary, false);
    window.harness.run_ok();
    assert_eq!(at(&mut window), Some(0));
}

#[test]
fn favorites_can_be_moved_with_the_menu() {
    let fixture = both();
    let mut window = both_loaded(&fixture);
    window.app().settings.favorites = TILES.map(|name| fixture.path(name)).to_vec();
    window.click("Favorites");
    let [first, second, third] = TILES;
    open_menu(&mut window, first);
    choose(&mut window, "Move down");
    until_rows(&mut window, &[second, first, third]);
    open_menu(&mut window, third);
    choose(&mut window, "Move up");
    until_rows(&mut window, &[second, third, first]);
    // Not beyond the end.
    open_menu(&mut window, first);
    choose(&mut window, "Move down");
    assert_eq!(rows(&window), [second, third, first]);
    window.press(Key::Escape);
    window.click("Places");
    window.click("Open the folder Photos");
    window.until_text("Open the folder Shoot 2");
    open_menu(&mut window, "Shoot 2");
    assert!(window.harness.query_by_label("Move up").is_none());
}
