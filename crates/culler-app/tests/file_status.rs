//! What the window shows of work on files: the status bar while it runs and
//! after, and the message about work that was cut off.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Config;
use culler_app::files::{How, Order};
use culler_core::PhotoId;
use culler_core::files::OnClash;
use eframe::egui::{Key, Modifiers, Rect, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

fn journal(fixture: &Fixture) -> PathBuf {
    fixture.config.path().join("file-work.jsonl")
}

fn working(fixture: &Fixture) -> Config {
    let mut config = fixture.window_config();
    config.library.journal = Some(journal(fixture));
    config
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// Many small photos, called p000 and so on.
fn many(count: usize) -> Fixture {
    let fixture = Fixture::new();
    let image = jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None);
    for n in 0..count {
        fixture.write(&format!("p{n:04}.jpg"), &image);
    }
    fixture
}

#[track_caller]
fn loaded(fixture: &Fixture, count: usize) -> Window {
    let mut window = Window::new(working(fixture), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    window.harness.run_ok();
    window
}

#[track_caller]
fn start(window: &mut Window, ids: &[PhotoId], order: Order) {
    let library = &mut window.app().library;
    library.prepare_files(ids, order, OnClash::Skip).unwrap();
    let start = Instant::now();
    let prepared = loop {
        let library = &mut window.app().library;
        library.poll();
        if let Some(prepared) = library.take_prepared() {
            break prepared;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(prepared.problem, None);
    window.app().library.run_files(prepared.plan);
}

fn renaming(ids: &[PhotoId]) -> Order {
    let names = ids.iter().zip(0..);
    Order::Rename(names.map(|(id, n)| (*id, format!("q{n:04}"))).collect())
}

fn ids(window: &mut Window) -> Vec<PhotoId> {
    window.app().selection.visible().to_vec()
}

#[track_caller]
fn until_done(window: &mut Window) {
    window.until("the end", |app| !app.library.is_working_on_files());
    window.harness.run_ok();
}

fn names(fixture: &Fixture, start: &str) -> usize {
    let entries = fs::read_dir(fixture.folder.path()).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name.starts_with(start)).count()
}

fn place(window: &Window, text: &str) -> Rect {
    window.harness.get_by_label(text).rect()
}

#[test]
fn renaming_shows_how_far_it_is_and_can_be_stopped_and_undone() {
    const COUNT: usize = 700;
    let fixture = many(COUNT);
    let mut window = loaded(&fixture, COUNT);
    let before = place(&window, "Auto-advance");
    let all = ids(&mut window);
    window.click_cell("p0000.jpg", Modifiers::NONE);
    start(&mut window, &all, renaming(&all));
    window.until("the first photos", |app| {
        let progress = app.library.file_progress();
        progress.is_none_or(|progress| progress.photos.0 > 0)
    });
    window.until_text("Renaming 700 photos in");
    assert!(has(&window, "of 700"));
    // Nothing in the bar moves, and a photo can be rated.
    assert_eq!(place(&window, "Auto-advance"), before);
    window.harness.key_press(Key::Num5);
    window.harness.step();
    let stop = place(&window, "Stop");
    assert!(
        stop.right() < before.left() && stop.bottom() < 600.0,
        "{stop:?}"
    );
    window.harness.get_by_label("Stop").click();
    until_done(&mut window);
    let rated = window.app().photo(all[0]).unwrap().xmp.rating;
    assert_eq!(rated, Some(Rating::Stars(5)));
    let done = names(&fixture, "q");
    assert!(done > 0 && done < COUNT, "{done}");
    assert!(has(&window, "Stopped."));
    assert_eq!(place(&window, "Auto-advance"), before);
    assert!(window.app().library.notice().is_none(), "it is told once");
    // The rating came later, so that goes back first.
    assert!(window.harness.query_by_label("Undo").is_none());
    window.press_with(CMD, Key::Z);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(names(&fixture, "q"), 0);
    assert!(!has(&window, "Stopped."));
}

#[test]
fn undo_waits_a_moment_so_that_a_second_click_on_stop_does_nothing() {
    let fixture = many(3);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    start(&mut window, &all, renaming(&all));
    window.until("the end", |app| !app.library.is_working_on_files());
    window.harness.step();
    let undo = window.harness.get_by_label("Undo");
    assert!(undo.accesskit_node().is_disabled());
    window.harness.run_steps(60);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(names(&fixture, "p"), 3);
}

#[test]
fn the_end_is_told_in_full_screen_too() {
    let fixture = many(3);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    window.click_cell("p0000.jpg", Modifiers::NONE);
    window.press(Key::F);
    start(&mut window, &all, renaming(&all));
    window.until("the end", |app| !app.library.is_working_on_files());
    window.harness.step();
    assert!(window.app().is_full_screen());
    assert!(has(&window, "3 photos renamed."));
}

#[test]
fn a_ring_of_names_says_that_it_stops_after_the_last() {
    const COUNT: usize = 1500;
    let fixture = many(COUNT);
    let mut window = loaded(&fixture, COUNT);
    let all = ids(&mut window);
    let next = |n: usize| format!("p{:04}", (n + 1) % COUNT);
    let ring = all.iter().zip(0..).map(|(id, n)| (*id, next(n)));
    start(&mut window, &all, Order::Rename(ring.collect()));
    window.until("the ring", |app| {
        let progress = app.library.file_progress();
        progress.expect("still going on").photos.0 == 0
            && app.library.file_progress().is_some_and(|it| !it.can_stop)
    });
    window.harness.step();
    window.harness.get_by_label("Stop").hover();
    window.harness.step();
    window.harness.get_by_label("Stop").click();
    window.harness.step();
    window.harness.step();
    assert!(has(&window, "Stops after the last…"));
    until_done(&mut window);
    assert_eq!(names(&fixture, "p"), COUNT);
    assert!(
        has(&window, "1,500 photos renamed."),
        "all, for it was too late"
    );
}

#[test]
fn moves_and_copies_are_told_the_same_way() {
    let fixture = many(3);
    let other = Fixture::new();
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    for (how, text) in [
        (How::Copy, "1 photo copied."),
        (How::Move, "2 photos moved."),
    ] {
        let photos = if how == How::Copy {
            &all[..1]
        } else {
            &all[1..]
        };
        let to = other.folder.path().to_owned();
        start(&mut window, photos, Order::Transfer { to, how });
        until_done(&mut window);
        assert!(has(&window, text), "{text}");
    }
    window.click("Close");
    assert!(!has(&window, "photos moved."));
    // Nothing of it was undone by that.
    assert_eq!(names(&fixture, "p"), 1);
}

#[test]
fn photos_that_stay_are_counted_and_named_with_the_reason() {
    let fixture = many(3);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    let library = &mut window.app().library;
    library
        .prepare_files(&all, renaming(&all), OnClash::Skip)
        .unwrap();
    window.until("the plan", |app| {
        let Some(prepared) = app.library.take_prepared() else {
            return false;
        };
        fs::remove_file(&prepared.plan.units[1].steps[0].from).unwrap();
        app.library.run_files(prepared.plan);
        true
    });
    until_done(&mut window);
    assert!(has(&window, "2 photos renamed, 1 not."));
    assert!(has(&window, "“p0001.jpg” was not renamed: "));
}

#[test]
fn a_note_that_cannot_be_read_can_be_dismissed() {
    let fixture = many(1);
    fs::write(journal(&fixture), "nonsense\n").unwrap();
    let mut window = loaded(&fixture, 1);
    window.until_text("the note about it cannot be read");
    // Once, and with the place of the note.
    let text = "the note about it cannot be read";
    assert_eq!(window.harness.query_all_by_label_contains(text).count(), 1);
    let folder = fixture.config.path().to_str().unwrap();
    assert!(has(
        &window,
        &format!("Dismissing this changes no file. The note about it is kept in “{folder}”")
    ));
    assert!(window.harness.query_by_label("Repair").is_none());
    window.click("Dismiss");
    window.until("the end", |app| app.library.leftover().is_none());
    window.harness.run_ok();
    assert!(!has(&window, text));
    rename_again(&mut window, &fixture);
}

/// That nothing holds up other work any more.
#[track_caller]
fn rename_again(window: &mut Window, fixture: &Fixture) {
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photo", |app| app.selection.visible().len() == 1);
    let all = ids(window);
    start(window, &all, renaming(&all));
    until_done(window);
    assert!(fixture.path("q0000.jpg").exists());
    assert!(has(window, "1 photo renamed."));
}

/// As a crash leaves it: `a.xmp` is in `to` already, and `a.jpg` is not.
fn cut_off(fixture: &Fixture, to: &Path) {
    let from = fixture.folder.path();
    let step = |old: &str, new: &str, role: &str| {
        let size = fs::metadata(from.join(old)).unwrap().len();
        let (from, to) = (from.join(old), to.join(new));
        format!(
            r#"{{"from":"{}","to":"{}","role":"{role}","size":{size}}}"#,
            from.display(),
            to.display()
        )
    };
    let text = format!(
        "{{\"work\":{{\"version\":1,\"work\":\"move\",\"photos\":1}}}}\n\
         {{\"lot\":[{{\"index\":0,\"photos\":[0],\"steps\":[{},{}]}}]}}\n",
        step("a.xmp", "n.xmp", "sidecar"),
        step("a.jpg", "n.jpg", "photo"),
    );
    fs::write(journal(fixture), text).unwrap();
    fs::rename(from.join("a.xmp"), to.join("n.xmp")).unwrap();
}

/// Work that was cut off, with the drive of it away.
fn leave_beside_a_drive(fixture: &Fixture, drive: &Path) {
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    let to = drive.join("drive");
    fs::create_dir(&to).unwrap();
    cut_off(fixture, &to);
    fs::rename(&to, drive.join("away")).unwrap();
}

fn beside_a_drive(fixture: &Fixture, drive: &Path) -> Window {
    leave_beside_a_drive(fixture, drive);
    let mut window = Window::new(working(fixture), vec2(900.0, 600.0), 1.0);
    window.until_text("Moving of 1 photo was cut off");
    window
}

#[test]
fn work_that_was_cut_off_can_be_repaired() {
    let fixture = Fixture::with(&["a.jpg"]);
    let drive = tempfile::tempdir().unwrap();
    let mut window = beside_a_drive(&fixture, drive.path());
    window.click("Repair");
    window.until_text("It could not be repaired yet.");
    assert!(has(&window, "Moving of 1 photo was cut off"));
    let (away, back) = (drive.path().join("away"), drive.path().join("drive"));
    fs::rename(away, back).unwrap();
    // It is noticed without a click, too.
    if window.app().library.leftover().is_some() {
        window.click("Repair");
    }
    window.until("the repair", |app| app.library.leftover().is_none());
    window.until_text("put right");
    assert!(window.harness.query_by_label("Repair").is_none());
    assert!(fixture.path("a.xmp").exists());
    rename_again(&mut window, &fixture);
}

#[test]
fn work_whose_drive_never_returns_can_be_dismissed() {
    let fixture = Fixture::with(&["a.jpg"]);
    let drive = tempfile::tempdir().unwrap();
    let mut window = beside_a_drive(&fixture, drive.path());
    window.click("Dismiss");
    window.until("the end", |app| app.library.leftover().is_none());
    window.harness.run_ok();
    assert!(!has(&window, "was cut off"));
    assert!(
        drive.path().join("away/n.xmp").exists(),
        "nothing was touched"
    );
    rename_again(&mut window, &fixture);
}

/// Work that was cut off, with a photo that was changed since.
fn leave_unsolved(fixture: &Fixture, to: &Path) {
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    cut_off(fixture, to);
    fixture.write("a.jpg", jpeg(&RgbImage::from_pixel(9, 9, Rgb(RED)), None));
    let mut bytes = fs::read(fixture.path("a.jpg")).unwrap();
    bytes.extend([0; 99]);
    fixture.write("a.jpg", bytes);
}

#[test]
fn what_the_repair_could_not_solve_is_told_until_it_is_dismissed() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = tempfile::tempdir().unwrap();
    leave_unsolved(&fixture, other.path());
    let before = fs::read(fixture.path("a.jpg")).unwrap();
    let mut window = Window::new(working(&fixture), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until_text("must be looked at by hand");
    window.harness.run_ok();
    // With the photo and both places.
    for path in [fixture.path("a.jpg"), other.path().join("n.jpg")] {
        assert!(has(&window, path.to_str().unwrap()));
    }
    assert!(has(&window, "Dismissing this changes no file."));
    // It holds up all other work.
    let all = ids(&mut window);
    let library = &mut window.app().library;
    let refused = library.prepare_files(&all, renaming(&all), OnClash::Skip);
    assert!(refused.is_err());
    window.click("Repair");
    window.until_text("It could not be repaired yet.");
    window.click("Dismiss");
    window.until("the end", |app| app.library.leftover().is_none());
    window.harness.run_ok();
    assert!(!has(&window, "must be looked at by hand"));
    assert_eq!(fs::read(fixture.path("a.jpg")).unwrap(), before);
    assert!(other.path().join("n.xmp").exists());
    rename_again(&mut window, &fixture);
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test file_status frames -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    for (size, scale, name) in [
        (vec2(900.0, 600.0), 1.0, "900-1x"),
        (vec2(900.0, 600.0), 2.0, "900-2x"),
        (vec2(1440.0, 900.0), 1.0, "1440-1x"),
        (vec2(1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let save = |window: &mut Window, what: &str| {
            let image = window.harness.render().unwrap();
            let file = folder.join(format!("{what}-{name}.png"));
            image.save(file).unwrap();
        };
        let fixture = many(1500);
        let mut window = Window::new(working(&fixture), size, scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (1500, 1500));
        let all = ids(&mut window);
        start(&mut window, &all, renaming(&all));
        window.until("a part", |app| {
            app.library.file_progress().unwrap().photos.0 >= 256
        });
        window.harness.step();
        save(&mut window, "11-progress");
        window.harness.get_by_label("Stop").click();
        window.harness.step();
        window.harness.step();
        save(&mut window, "12-stopping");
        until_done(&mut window);
        save(&mut window, "13-stopped");

        let fixture = Fixture::with(&["a.jpg"]);
        let drive = tempfile::tempdir().unwrap();
        leave_beside_a_drive(&fixture, drive.path());
        let mut window = Window::new(working(&fixture), size, scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until_text("was cut off");
        window.harness.run_ok();
        save(&mut window, "14-repair");
        window.click("Repair");
        window.until_text("It could not be repaired yet.");
        save(&mut window, "15-not-repaired");

        let fixture = Fixture::with(&["a.jpg"]);
        let other = tempfile::tempdir().unwrap();
        leave_unsolved(&fixture, other.path());
        let mut window = Window::new(working(&fixture), size, scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until_text("by hand");
        window.until("the photo", |app| app.selection.visible().len() == 1);
        window.harness.run_ok();
        save(&mut window, "19-unsolved");

        let fixture = many(1);
        fs::write(journal(&fixture), "nonsense\n").unwrap();
        let mut window = Window::new(working(&fixture), size, scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until_text("cannot be read");
        window.harness.run_ok();
        save(&mut window, "16-unreadable");
    }
}
