//! How many helper processes there are. One test, as it counts all those that
//! this program has started.

mod support;
#[path = "support/window.rs"]
mod window;

use std::process::Command;

use eframe::egui::Key;
use support::*;

/// The running helpers that this program has started.
#[cfg(windows)]
fn helpers() -> usize {
    let ask = format!(
        "@(Get-CimInstance Win32_Process -Filter 'ParentProcessId={}' | \
         Where-Object Name -like '*decoder*').Count",
        std::process::id()
    );
    let answer = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ask])
        .output()
        .unwrap();
    let count = String::from_utf8_lossy(&answer.stdout);
    count
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("{answer:?}"))
}

/// The running helpers that this program has started.
#[cfg(unix)]
fn helpers() -> usize {
    let list = Command::new("/bin/ps")
        .args(["-axo", "ppid=,command="])
        .output()
        .unwrap();
    let own = std::process::id().to_string();
    let list = String::from_utf8_lossy(&list.stdout).into_owned();
    let lines = list.lines().map(str::trim_start);
    lines
        .filter(|line| line.starts_with(&own) && line.contains("decoder"))
        .count()
}

#[track_caller]
fn assert_all_end(when: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while helpers() > 0 {
        assert!(Instant::now() < deadline, "{} left {when}", helpers());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn helpers_end_with_their_window_and_are_not_started_again_and_again() {
    let names = ["a.jpg", "b.jpg", "c.jpg", "d.jpg"];
    let fixture = Fixture::with(&names);
    let workers = fixture.config().workers;

    let mut window = fixture.loaded_window(4);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    window.harness.run_steps(50);
    let count = helpers();
    assert!((1..=workers).contains(&count), "{count}");
    drop(window);
    assert_all_end("after closing");

    // Closed while they are starting or busy.
    for _ in 0..10 {
        let mut window = fixture.window();
        window.until("the list", |app| app.selection.visible().len() == 4);
        drop(window);
    }
    assert_all_end("after closing early");

    // One that never works. Each photo asks for its metadata and images once,
    // however long the window shows it.
    let folder = tempfile::tempdir().unwrap();
    let starts = folder.path().join("starts");
    let program = stand_in(folder.path(), "fail", "");
    let mut config = fixture.window_config();
    config.library.decoder = program;
    let mut window = fixture.window_with(config);
    window.until("the fault", |app| app.library.decoder_fault().is_some());
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    let settle = |window: &mut window::Window| {
        for _ in 0..40 {
            window.harness.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::read(&starts).unwrap().len()
    };
    let mut before = settle(&mut window);
    // The last ones may still be on their way.
    for _ in 0..20 {
        let now = settle(&mut window);
        if now == before {
            break;
        }
        before = now;
    }
    assert_eq!(settle(&mut window), before);
    assert!(before <= 40, "{before} starts");
    drop(window);
    assert_all_end("after a helper that never works");
}
