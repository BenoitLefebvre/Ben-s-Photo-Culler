//! What `culler-bench` measures, and that it leaves no trace.

// Some of these tests compare what unix tells of a file.
#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

mod support;

use std::collections::BTreeMap;
#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use culler_app::bench::{self, Report};
use serde_json::Value;
use support::*;

const BENCH: &str = env!("CARGO_BIN_EXE_culler-bench");

/// Held while something is measured. Each run keeps all processors busy, so two
/// at once would only slow each other down.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A file or folder: its bytes, times of creation and of the last change to the
/// content and to anything about it, and permissions. The time of the last
/// access is left out, since reading changes that.
type Entry = (Option<Vec<u8>>, SystemTime, SystemTime, (i64, i64), u32);

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
fn everything_in(folder: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut found = BTreeMap::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(path) = pending.pop() {
        let about = fs::metadata(&path).unwrap();
        let bytes = about.is_file().then(|| fs::read(&path).unwrap());
        if about.is_dir() {
            let entries = fs::read_dir(&path).unwrap();
            pending.extend(entries.map(|entry| entry.unwrap().path()));
        }
        let changed = (about.ctime(), about.ctime_nsec());
        let times = (about.created().unwrap(), about.modified().unwrap());
        found.insert(path, (bytes, times.0, times.1, changed, about.mode()));
    }
    found
}

/// Photos with and without sidecars, and what else can be in a folder.
fn shoot(count: usize) -> Fixture {
    let fixture = Fixture::new();
    let photo = jpeg(&RgbImage::from_pixel(600, 400, Rgb(RED)), Some(exif(6)));
    for number in 0..count {
        fixture.write(&format!("secret{number:04}.jpg"), &photo);
    }
    let edits = format!(r#"xmp:Rating="4" {CROP} crs:Exposure2012="+1.00""#);
    fixture.write("secret0001.xmp", sidecar(&edits));
    fixture.write("secret0002.xmp", "damaged");
    fixture.write("secret0003.xmp", "");
    let embedded = with_xmp(&photo, &sidecar(r#"xmp:Rating="2""#));
    fixture.write("secret-embedded.jpg", embedded);
    fixture.write("secret-damaged.jpg", "no photo");
    fixture.write("notes.txt", "notes");
    // As a crash of the app leaves it. The app deletes it when it saves.
    let leftover = fixture.write(".secret0001.xmp.aB3dE6.culler-tmp", "half");
    let long_ago = SystemTime::now() - Duration::from_secs(100_000);
    let leftover = fs::File::options().write(true).open(leftover).unwrap();
    leftover.set_modified(long_ago).unwrap();
    fs::create_dir(fixture.path("more")).unwrap();
    fixture.write("more/inside.jpg", &photo);
    fixture
}

/// The files of the user: settings and a note, neither of which may change.
struct User {
    folder: TempDir,
}

impl User {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let usual = "home/Library/Application Support/BenPhotoCuller";
        for settings in ["chosen", usual] {
            let settings = folder.path().join(settings);
            fs::create_dir_all(&settings).unwrap();
            // The app would rename it.
            fs::write(settings.join("settings.json"), "damaged").unwrap();
            fs::write(settings.join("unsaved.txt"), "a.jpg: 3 stars").unwrap();
        }
        fs::create_dir(folder.path().join("temporary")).unwrap();
        Self { folder }
    }

    fn run(&self, chosen: bool, arguments: &[&str], folder: &Path) -> Output {
        let user = self.folder.path();
        let mut command = Command::new(BENCH);
        command
            .args(arguments)
            .arg(folder)
            .current_dir(user)
            .env("HOME", user.join("home"))
            .env("TMPDIR", user.join("temporary"));
        match chosen {
            true => command.env("CULLER_CONFIG_DIR", user.join("chosen")),
            false => command.env_remove("CULLER_CONFIG_DIR"),
        };
        let _turn = turn();
        command.output().unwrap()
    }
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn nothing_is_written_anywhere() {
    let (fixture, user) = (shoot(60), User::new());
    let folder = fixture.folder.path();
    let before = (everything_in(folder), everything_in(user.folder.path()));
    for chosen in [true, false] {
        let output = user.run(chosen, &["--json"], folder);
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["photos"], 62);
        assert_eq!(report["grid_images"], 61, "{report}");
        assert_eq!(report["stopped_early"], false);
        assert_eq!(everything_in(folder), before.0);
        assert_eq!(everything_in(user.folder.path()), before.1);
    }
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn a_read_only_folder_can_be_measured() {
    let (fixture, user) = (shoot(10), User::new());
    let folder = fixture.folder.path();
    let set = |file, all| {
        let set = |path: &Path, mode| {
            set_access(path, mode);
        };
        for path in everything_in(folder).keys().rev() {
            set(path, if path.is_dir() { all } else { file });
        }
    };
    set(0o444, 0o555);
    let before = everything_in(folder);
    let output = user.run(true, &["--json"], folder);
    let after = everything_in(folder);
    set(0o644, 0o755);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["grid_images"], 11);
    assert_eq!(after, before);
}

#[test]
fn the_output_is_for_people_or_programs() {
    let (fixture, user) = (shoot(60), User::new());
    let folder = fixture.folder.path();
    let text = user.run(true, &[], folder);
    let text = String::from_utf8(text.stdout).unwrap();
    for part in [
        "62 found",
        "50 of 50",
        "1 photo could not be shown",
        "a first run",
    ] {
        assert!(text.contains(part), "{part} is not in: {text}");
    }
    let json = user.run(true, &["--json"], folder);
    let json = String::from_utf8(json.stdout).unwrap();
    for name in [folder.to_str().unwrap(), "secret", "jpg", "inside"] {
        assert!(!json.contains(name), "{name} is in: {json}");
        assert!(!text.contains(name), "{name} is in: {text}");
    }
}

#[test]
fn what_cannot_be_measured_is_an_error() {
    let user = User::new();
    let gone = user.folder.path().join("gone");
    let output = user.run(true, &["--json"], &gone);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("is not available"), "{text}");

    for arguments in [&["--jsn"][..], &["one", "two"], &[]] {
        let output = Command::new(BENCH).args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(text.contains("culler-bench"), "{text}");
    }
}

/// Returns also how long it took.
fn timed(fixture: &Fixture, config: LibraryConfig, limit: Duration) -> (Report, Duration) {
    let _turn = turn();
    let start = Instant::now();
    let report = bench::measure(fixture.folder.path(), config, limit).unwrap();
    (report, start.elapsed())
}

fn measure(fixture: &Fixture, config: LibraryConfig, limit: Duration) -> Report {
    timed(fixture, config, limit).0
}

#[test]
fn every_figure_is_measured() {
    let fixture = shoot(60);
    let report = measure(&fixture, fixture.config(), LIMIT);
    assert_eq!(report.photos, Some(62));
    assert_eq!((report.grid_images, report.not_shown), (61, 1));
    let first = report.first_images;
    assert_eq!((first.wanted, first.done), (50, 50));
    assert!(first.seconds.unwrap() >= report.list_seconds.unwrap());
    assert!(report.images_per_second.unwrap() > 0.0);
    // The first photo of all is the damaged one.
    assert_eq!(report.loupe_ahead.unwrap().photos, 5);
    assert_eq!(report.loupe_not_ahead.unwrap().photos, 4);
    // The memory of the processes is only asked on the Mac.
    if cfg!(target_os = "macos") {
        let memory = report.memory.unwrap();
        assert!(memory.app > 0 && memory.helpers > 0);
        assert_eq!(memory.total, memory.app + memory.helpers);
    }
    assert!(!report.stopped_early);
}

#[test]
fn a_folder_can_have_few_photos_or_none() {
    let fixture = Fixture::new();
    let report = measure(&fixture, fixture.config(), LIMIT);
    assert_eq!((report.photos, report.grid_images), (Some(0), 0));
    assert!(report.first_images.seconds.is_none() && report.loupe_ahead.is_none());
    assert!(!report.stopped_early);

    // Larger than the loupe shows it.
    let large = RgbImage::from_pixel(2600, 1800, Rgb(RED));
    fixture.write("a.jpg", jpeg(&large, None));
    let report = measure(&fixture, fixture.config(), LIMIT);
    assert_eq!(report.first_images.wanted, 1);
    assert!(report.loupe_ahead.is_none());
    assert_eq!(report.loupe_not_ahead.unwrap().photos, 1);
}

/// A decoder that takes a while to start.
fn slow_decoder(seconds: u32) -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    stand_in(folder.path(), "slow", &seconds.to_string());
    folder
}

#[test]
fn it_stops_in_time_without_a_single_image() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let decoder = slow_decoder(20);
    let config = LibraryConfig {
        decoder: decoder.path().join("decoder"),
        ..fixture.config()
    };
    let (report, time) = timed(&fixture, config, Duration::from_secs(2));
    assert!(time < Duration::from_millis(4900));
    assert!(report.stopped_early);
    assert_eq!((report.photos, report.grid_images), (Some(2), 0));
    let first = report.first_images;
    assert_eq!((first.wanted, first.done, first.seconds), (2, 0, None));
    assert!(report.images_per_second.is_none() && report.loupe_not_ahead.is_none());
    assert!(report.to_string().contains("Stopped after 2 seconds"));
}

#[cfg(unix)] // the photo that never ends is a pipe with a name, which only unix has
#[test]
fn it_stops_in_time_with_what_it_has() {
    let fixture = Fixture::with(&["a.jpg"]);
    // Whoever reads this waits until somebody writes to it.
    let endless = fixture.path("b.jpg");
    let made = Command::new("/usr/bin/mkfifo").arg(&endless).status();
    assert!(made.unwrap().success());
    let limit = Duration::from_secs(8);
    let (report, time) = timed(&fixture, fixture.config(), limit);
    // Lets the helper go, which would otherwise outlive this test.
    drop(fs::File::options().read(true).write(true).open(&endless));
    assert!(time >= limit, "it uses the time it has");
    assert!(time < limit + Duration::from_secs(10), "{time:?}");
    assert!(report.stopped_early);
    assert_eq!((report.photos, report.grid_images), (Some(2), 1));
    let first = report.first_images;
    assert_eq!((first.wanted, first.done, first.seconds), (2, 1, None));
    assert!(report.images_per_second.is_some());
    assert_eq!(report.loupe_not_ahead.unwrap().photos, 1);
    assert!(report.to_string().contains("with 1 of 2 photos loaded"));
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
/// Only reads the real photos in `CULLER_SAMPLES`.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn real_photos_are_measured_and_left_alone() {
    let samples = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES must name a folder");
    let (samples, user) = (PathBuf::from(samples), User::new());
    let before = everything_in(&samples);
    let output = user.run(true, &["--json"], &samples);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!("{report:#}");
    assert!(report["grid_images"].as_u64().unwrap() > 0);
    assert_eq!(report["not_shown"], 0);
    let middle = |name: &str| report[name]["median_ms"].as_f64().unwrap();
    assert!(middle("loupe_ahead") < middle("loupe_not_ahead"));
    assert!(before == everything_in(&samples), "a sample has changed");
}
