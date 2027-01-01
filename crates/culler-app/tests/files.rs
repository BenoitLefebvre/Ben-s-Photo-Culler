//! What the app leaves on the disk.

mod support;
#[path = "support/window.rs"]
mod window;

use std::process::Command;

use culler_app::app::Config;
use eframe::App as _;
use eframe::egui::{Key, vec2};
use support::*;
use window::Window;

/// Set for the process that runs the app, to the folder to open.
const FOLDER: &str = "CULLER_TEST_FOLDER";

fn files_below(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            files.extend(files_below(&entry.path()));
        } else {
            files.push(entry.path());
        }
    }
    files.sort();
    files
}

/// Looks at all photos, also large, rates the first one and quits.
fn use_the_app(folder: PathBuf) {
    let mut config = Config::from_environment(window::no_question());
    config.library.decoder = DECODER.into();
    config.volumes = Arc::new(Vec::new);
    config.fetch_release = Arc::new(|_| panic!("nobody asked for updates"));
    config.open_page = Arc::new(|_| panic!("nobody asked for a page"));
    let mut window = Window::new(config, vec2(1200.0, 800.0), 1.0);
    window.app().open(folder);
    window.until("the photos", |app| {
        app.library.progress() == (3, 3) && app.selection.visible().len() == 3
    });
    window.press(Key::ArrowRight);
    window.press(Key::Num4);
    window.press(Key::Space);
    for _ in 0..3 {
        window.until("the large image", |app| {
            let id = app.selection.focused().unwrap();
            let image = app.library.image(id, Size::Large, Look::Edited);
            matches!(image, ImageState::Ready(_))
        });
        window.press(Key::ArrowRight);
    }
    window.until("the save", |app| app.library.pending_saves() == 0);
    window.app().on_exit();
}

/// The app runs in a process of its own, in which every usual folder of the
/// user is an empty one.
#[test]
fn only_sidecars_and_settings_are_written() {
    if let Some(folder) = std::env::var_os(FOLDER) {
        return use_the_app(folder.into());
    }
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.png"]);
    let before = files_below(fixture.folder.path());
    let user = tempfile::tempdir().unwrap();
    let (home, temporary) = (user.path().join("home"), user.path().join("temporary"));
    fs::create_dir(&home).unwrap();
    fs::create_dir(&temporary).unwrap();
    // Of an earlier version, which kept images there.
    let old = home.join("Library/Caches/BenPhotoCuller/images/0.culler-image");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, "old").unwrap();
    let app = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "only_sidecars_and_settings_are_written"])
        .env(FOLDER, fixture.folder.path())
        .env("HOME", &home)
        .env("TMPDIR", &temporary)
        .env_remove("CULLER_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    assert!(app.status.success(), "{app:?}");

    let written = files_below(user.path());
    let names: Vec<_> = written.iter().filter_map(|path| path.file_name()).collect();
    // Windows asks the system where the settings go, and no variable changes
    // the answer: there they are written in the folder of the account that
    // runs the test, and only the old file is found here.
    match cfg!(windows) {
        true => assert_eq!(names, ["0.culler-image"], "{written:?}"),
        false => assert_eq!(names, ["settings.json", "0.culler-image"], "{written:?}"),
    }
    assert_eq!(fs::read(&old).unwrap(), b"old");
    let mut expected = before;
    expected.push(fixture.path("a.xmp"));
    expected.sort();
    assert_eq!(files_below(fixture.folder.path()), expected);
}
