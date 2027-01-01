//! What the window shows of work on files: the status bar while it runs and
//! after, and the message about work that was cut off.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::Mutex;

use culler_app::app::{Config, Mode};
use culler_app::files::{How, Order, TrashCan};
use culler_app::ui_zoom::LEAST_WINDOW;
use culler_core::files::{FilePlan, OnClash, Work};
use culler_core::{PhotoId, Section, Value};
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Rect, Shape, TouchPhase, Vec2, vec2,
};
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
    let plan = plan(window, ids, order);
    window.app().library.run_files(plan);
}

#[track_caller]
fn plan(window: &mut Window, ids: &[PhotoId], order: Order) -> FilePlan {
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
    assert!(prepared.plan.skipped.is_empty());
    prepared.plan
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

/// What the status bar says about the photos, as far as it is not cut off.
fn numbers(window: &Window) -> String {
    let shapes = &window.harness.output().shapes;
    let texts = shapes.iter().filter_map(|clipped| match &clipped.shape {
        Shape::Text(text) if text.pos.y > 570.0 && text.pos.x < 20.0 => Some(text),
        _ => None,
    });
    let texts: Vec<_> = texts.collect();
    assert_eq!(texts.len(), 1);
    let rows = &texts[0].galley.rows;
    rows.iter().map(|row| row.text()).collect()
}

#[test]
fn the_photos_shown_left_and_selected_can_be_read_beside_work_on_files() {
    let fixture = many(24);
    let gate = Gate::new();
    let mut config = working(&fixture);
    config.library.decoder = gate.decoder();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == 24);
    let all = ids(&mut window);
    start(&mut window, &all, renaming(&all));
    until_done(&mut window);
    assert!(has(&window, "Undo"));
    assert!(numbers(&window).starts_with("24 photos"));
    window.press_with(CMD, Key::A);
    let text = numbers(&window);
    assert!(text.starts_with("24 photos · 24 sel"), "{text}");
    window.filter_by(&[(Section::Camera, Value::Missing)]);
    window.harness.run_ok();
    let text = numbers(&window);
    assert!(text.starts_with("0 of 24, 24 left"), "{text}");
}

/// A decoder that gets no request about the photo `name` while its folder is there.
fn stuck_at(name: &str) -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path().display();
    let script = format!(
        "#!/bin/sh\n\
         perl -e '$| = 1; while (sysread STDIN, $_, 65536) {{\n\
         if (/\\Q{name}\\E/) {{ select undef, undef, undef, 0.02 while -d \"{at}\"; }}\n\
         print; }}' | '{DECODER}'\n"
    );
    let path = folder.path().join("decoder");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    (folder, path)
}

#[test]
fn the_number_of_selected_photos_is_never_cut_off() {
    for (count, selected) in [(9, "8"), (24, "23"), (120, "119"), (1100, "1,099")] {
        let fixture = many(count);
        let last = format!("p{:04}.jpg", count - 1);
        let (_folder, decoder) = stuck_at(&last);
        let mut config = working(&fixture);
        config.library.decoder = decoder;
        // The last photo takes up two of them for good: one is not enough to read
        // the others, since one worker is always kept free for what is on screen.
        config.library.workers = 4;
        let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the list", |app| app.selection.visible().len() == count);
        let some = ids(&mut window)[..2].to_vec();
        start(&mut window, &some, renaming(&some));
        until_done(&mut window);
        assert!(has(&window, "Undo"));
        window.filter_by(&[(Section::Camera, Value::Missing)]);
        window.until("the others", |app| {
            app.selection.visible().len() == count - 1
        });
        window.press_with(CMD, Key::A);
        window.harness.run_ok();
        let text = numbers(&window);
        let sel = format!("{selected} sel");
        assert!(text.contains(&sel), "{count}: {text}");
    }
}

fn has_undo(window: &Window) -> bool {
    window.harness.query_by_label("Undo").is_some()
}

/// Other names than those of `renaming`.
fn renaming_to_r(all: &[PhotoId]) -> Order {
    let names = all.iter().zip(0..);
    Order::Rename(names.map(|(id, n)| (*id, format!("r{n:04}"))).collect())
}

#[test]
fn work_that_was_stopped_before_its_first_photo_offers_no_undo() {
    let fixture = many(3);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    start(&mut window, &all, renaming(&all));
    until_done(&mut window);
    assert!(has_undo(&window));
    start(&mut window, &all, renaming_to_r(&all));
    // It waits for an answer of the library before it touches anything.
    window.app().library.stop_files();
    until_done(&mut window);
    assert!(has(&window, "Stopped. 0 of 3 photos renamed."));
    assert!(!has_undo(&window), "that would take back the work before");
    assert_eq!(names(&fixture, "q"), 3);
}

#[test]
fn work_in_which_all_failed_offers_no_undo() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = many(3);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    start(&mut window, &all, renaming(&all));
    until_done(&mut window);
    let folder = fixture.folder.path();
    let plan = plan(&mut window, &all, renaming_to_r(&all));
    fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
    window.app().library.run_files(plan);
    until_done(&mut window);
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(has(&window, "0 of 3 photos renamed. 3 were not."));
    assert!(!has_undo(&window));
    assert_eq!(names(&fixture, "q"), 3);
}

#[test]
fn an_outcome_goes_when_it_was_taken_back_or_there_is_a_newer_one() {
    let fixture = many(3);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    start(&mut window, &all[..2], renaming(&all[..2]));
    until_done(&mut window);
    assert!(has(&window, "2 photos renamed."));
    start(&mut window, &all, renaming_to_r(&all));
    until_done(&mut window);
    assert!(has(&window, "3 photos renamed.") && !has(&window, "2 photos renamed."));
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(names(&fixture, "q"), 2, "only the last work");
    assert!(!has_undo(&window) && !has(&window, "photos renamed."));
    window.press_with(CMD, Key::Z);
    until_done(&mut window);
    assert_eq!(names(&fixture, "p"), 3);

    start(&mut window, &all, renaming(&all));
    until_done(&mut window);
    window.press_with(CMD, Key::Z);
    until_done(&mut window);
    assert_eq!(names(&fixture, "p"), 3);
    assert!(!has_undo(&window) && !has(&window, "photos renamed."));
}

#[test]
fn undo_asks_when_the_photos_are_in_another_folder() {
    let fixture = many(3);
    let other = many(1);
    let mut window = loaded(&fixture, 3);
    let all = ids(&mut window);
    start(&mut window, &all, renaming(&all));
    until_done(&mut window);
    window.app().open(other.folder.path().to_owned());
    window.until("the other folder", |app| app.selection.visible().len() == 1);
    window.click("Undo");
    until_done(&mut window);
    assert!(has(&window, "This was in another folder"));
    assert_eq!(names(&fixture, "q"), 3);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(names(&fixture, "p"), 3);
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
fn files_that_a_move_leaves_behind_are_told() {
    let videos = "The video of 2 Live Photos stayed in the old folder, such as “p0000.MOV”.";
    let shared = "1 file stayed in the old folder, because two photos have its name: “p0002.acr”.";
    for (how, is_told) in [(How::Move, true), (How::Copy, false)] {
        let fixture = many(3);
        for name in ["p0000.MOV", "p0001.MOV", "p0002.acr", "unrelated.MOV"] {
            fixture.write(name, "video");
        }
        let image = jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None);
        fixture.write("p0002.png", image);
        let other = Fixture::new();
        let mut window = loaded(&fixture, 4);
        window.harness.set_size(LEAST_WINDOW);
        let all = ids(&mut window);
        let to = other.folder.path().to_owned();
        start(&mut window, &all, Order::Transfer { to, how });
        until_done(&mut window);
        window.harness.run_steps(3);
        for text in [videos, shared] {
            assert_eq!(has(&window, text), is_told, "{text}");
        }
        if is_told {
            let text = window.harness.get_by_label_contains(videos).rect();
            let screen = Rect::from_min_size(Default::default(), LEAST_WINDOW);
            assert!(screen.contains_rect(text), "{text:?}");
            window.press_with(CMD, Key::Z);
            until_done(&mut window);
            assert!(!has(&window, "stayed in the old folder"));
        }
        assert!(fixture.path("p0001.MOV").exists() && fixture.path("p0002.acr").exists());
    }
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
    assert!(has(&window, "2 of 3 photos renamed. 1 was not."));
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
    cut_off_all(fixture, to, &[("a", "n")]);
}

/// The same for several photos, each with its old and its new name.
fn cut_off_all(fixture: &Fixture, to: &Path, names: &[(&str, &str)]) {
    let from = fixture.folder.path();
    let step = |old: String, new: String, role: &str| {
        let size = fs::metadata(from.join(&old)).unwrap().len();
        let (from, to) = (from.join(old), to.join(new));
        format!(
            r#"{{"from":"{}","to":"{}","role":"{role}","size":{size}}}"#,
            from.display(),
            to.display()
        )
    };
    let units = names.iter().enumerate().map(|(n, (old, new))| {
        format!(
            r#"{{"index":{n},"photos":[{n}],"steps":[{},{}]}}"#,
            step(format!("{old}.xmp"), format!("{new}.xmp"), "sidecar"),
            step(format!("{old}.jpg"), format!("{new}.jpg"), "photo"),
        )
    });
    let units: Vec<String> = units.collect();
    let text = format!(
        "{{\"work\":{{\"version\":1,\"work\":\"move\",\"photos\":{}}}}}\n{{\"lot\":[{}]}}\n",
        names.len(),
        units.join(",")
    );
    fs::write(journal(fixture), text).unwrap();
    for (old, new) in names {
        let (old, new) = (format!("{old}.xmp"), format!("{new}.xmp"));
        fs::rename(from.join(old), to.join(new)).unwrap();
    }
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
fn photos_of_work_that_was_cut_off_can_be_found_and_new_work_waits() {
    let fixture = Fixture::with(&["a.jpg"]);
    let drive = tempfile::tempdir().unwrap();
    leave_beside_a_drive(&fixture, drive.path());
    let shown = Arc::<Mutex<Vec<PathBuf>>>::default();
    let mut config = working(&fixture);
    let to = Arc::clone(&shown);
    config.other_apps.show = Arc::new(move |files, _| to.lock().unwrap().extend_from_slice(files));
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until_text("Moving of 1 photo was cut off");
    window.click("Show in Finder");
    // Where it would be on the drive, it is not.
    window.until("the Finder", |_| !shown.lock().unwrap().is_empty());
    assert_eq!(*shown.lock().unwrap(), [fixture.path("a.jpg")]);

    window.until("the photo", |app| app.selection.visible().len() == 1);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press_with(CMD, Key::Backspace);
    window.until_text("Earlier file work has to be put right first.");
    window.click("Close");
    assert!(!window.app().is_file_dialog_open());
    assert!(fixture.path("a.jpg").exists());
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

#[test]
fn a_new_sidecar_stops_the_repair_until_it_is_moved_away() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = tempfile::tempdir().unwrap();
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    fixture.write("a.dop", "other edits");
    cut_off(&fixture, other.path());
    // The photo is there too, and the last of its files is not.
    let last = format!(
        r#",{{"from":"{}","to":"{}","role":"companion","size":11}}]}}"#,
        fixture.path("a.dop").display(),
        other.path().join("n.dop").display()
    );
    let note = fs::read_to_string(journal(&fixture)).unwrap();
    fs::write(journal(&fixture), note.replacen("]}", &last, 1)).unwrap();
    fs::rename(fixture.path("a.jpg"), other.path().join("n.jpg")).unwrap();
    let new = other.path().join("n.jpg.xmp");
    fs::write(&new, sidecar(r#"xmp:Rating="2""#)).unwrap();
    let mut window = Window::new(working(&fixture), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until_text("n.jpg.xmp was written after the work was cut off");
    window.click("Repair");
    window.until_text("It could not be repaired yet.");
    assert!(has(&window, "n.jpg.xmp was written after"));
    assert!(other.path().join("n.jpg").exists());
    fs::rename(&new, other.path().join("aside")).unwrap();
    window.click("Repair");
    window.until("the repair", |app| app.library.leftover().is_none());
    window.until_text("put right");
    assert!(!has(&window, "n.jpg.xmp was written after"));
    assert!(window.harness.query_by_label("Repair").is_none());
    let now = fs::read_to_string(fixture.path("a.xmp")).unwrap();
    assert!(now.contains(r#"xmp:Rating="4""#), "{now}");
    assert!(fixture.path("a.jpg").exists() && fixture.path("a.dop").exists());
    assert!(!other.path().join("n.xmp").exists());
    rename_again(&mut window, &fixture);
}

/// Many photos of work that was cut off, all changed since.
fn leave_many_unsolved(count: usize, to: &Path) -> Fixture {
    let fixture = many(count);
    let names: Vec<_> = (0..count).map(|n| format!("p{n:04}")).collect();
    for name in &names {
        fixture.write(&format!("{name}.xmp"), sidecar(r#"xmp:Rating="4""#));
    }
    let same: Vec<_> = names.iter().map(|it| (it.as_str(), it.as_str())).collect();
    cut_off_all(&fixture, to, &same);
    for name in &names {
        let photo = fixture.path(&format!("{name}.jpg"));
        let mut bytes = fs::read(&photo).unwrap();
        bytes.extend([0; 99]);
        fs::write(photo, bytes).unwrap();
    }
    fixture
}

#[test]
fn many_unsolved_photos_leave_room_and_can_all_be_read() {
    for count in [3, 256] {
        let other = tempfile::tempdir().unwrap();
        let fixture = leave_many_unsolved(count, other.path());
        let mut window = loaded(&fixture, count);
        window.until("the message", |app| app.library.leftover().is_some());
        window.harness.run_ok();
        let rect = |window: &Window, text: &str| {
            let mut all = window.harness.query_all_by_label_contains(text);
            all.next_back().expect(text).rect()
        };
        for button in ["Dismiss", "Repair", "Copy list"] {
            let rect = window.harness.get_by_label(button).rect();
            assert!(
                rect.top() > 300.0 && rect.bottom() < 600.0,
                "{count}: {rect}"
            );
        }
        let end = rect(&window, "Dismissing this changes no file.");
        assert!(end.bottom() < 600.0, "{count}: {end}");
        // The end of the last text, too, by scrolling down only.
        let start = window.harness.get_by_label("Dismiss").rect();
        let list = start.left_center() - vec2(200.0, 0.0);
        window.harness.hover_at(list);
        window.harness.run_ok();
        for _ in 0..40 {
            window.harness.event(Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, -2000.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Trackpad,
                modifiers: Modifiers::NONE,
            });
            window.harness.run_ok();
        }
        let last = rect(&window, "must be looked at by hand");
        assert!(last.bottom() <= end.top() + 1.0, "{count}: {last} {end}");
        assert!(last.bottom() > start.top(), "{count}: {last}");
        assert!(last.right() < start.left(), "{count}: {last}");
    }
}

#[track_caller]
fn refused_over_many_messages(count: usize, other: &Path) -> Window {
    let fixture = leave_many_unsolved(count, other);
    let mut window = loaded(&fixture, count);
    window.until("the message", |app| app.library.leftover().is_some());
    window.click_cell("p0000.jpg", Modifiers::NONE);
    window.press_with(CMD, Key::Backspace);
    window.until_text("Earlier file work has to be put right first.");
    window.harness.run_ok();
    window
}

#[test]
fn a_refusal_fits_however_much_was_cut_off() {
    for count in [1, 3, 40] {
        let other = tempfile::tempdir().unwrap();
        let mut window = refused_over_many_messages(count, other.path());
        let screen = window.harness.ctx.content_rect();
        let below = match count {
            1 => "See the message below.".to_owned(),
            _ => format!("See the {count} messages below."),
        };
        let problem = format!("Earlier file work has to be put right first. {below}");
        for text in ["Move 1 photo to the Trash?", &problem, "Close"] {
            let at = place(&window, text);
            assert!(screen.contains_rect(at), "{count}, {text}: {at}");
        }
        window.click("Close");
        assert!(!window.app().is_file_dialog_open());
    }
}

/// There, the messages are not below, and not on screen at all.
#[track_caller]
fn refused_in_full_screen(other: &Path, size: Vec2, scale: f32) -> Window {
    let fixture = leave_many_unsolved(3, other);
    let mut window = Window::new(working(&fixture), size, scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the message", |app| app.library.leftover().is_some());
    window.until("the photos", |app| app.library.progress() == (3, 3));
    window.harness.run_ok();
    window.click_cell("p0000.jpg", Modifiers::NONE);
    window.press(Key::F);
    window.press_with(CMD, Key::Backspace);
    window.until_text("Earlier file work has to be put right first.");
    window.harness.run_ok();
    window
}

#[test]
fn a_refusal_in_full_screen_says_where_to_look() {
    let other = tempfile::tempdir().unwrap();
    let mut window = refused_in_full_screen(other.path(), vec2(900.0, 600.0), 1.0);
    assert!(window.app().is_full_screen());
    let problem =
        "Earlier file work has to be put right first. Leave full screen to see what to do.";
    let screen = window.harness.ctx.content_rect();
    assert!(screen.contains_rect(place(&window, problem)));
    assert!(!has(&window, "below"));
    window.click("Close");
    // The same as a message over the photo.
    window.app().library.run_files(FilePlan {
        work: Work::Move,
        units: Vec::new(),
        skipped: Vec::new(),
        left: Vec::new(),
    });
    window.harness.run_ok();
    assert!(screen.contains_rect(place(&window, problem)));
    window.press(Key::Escape);
    assert!(has(&window, "must be looked at by hand"));
    assert!(has(&window, "See the 3 messages below."));
}

/// Many photos stayed, and then work on as many was found cut off.
#[track_caller]
fn failed_and_cut_off(count: usize, other: &Path, size: Vec2, scale: f32) -> Window {
    let fixture = many(count);
    let names: Vec<_> = (0..count).map(|n| format!("p{n:04}")).collect();
    for name in &names {
        fixture.write(&format!("{name}.xmp"), sidecar(r#"xmp:Rating="4""#));
    }
    let mut config = working(&fixture);
    config.library.trash = TrashCan::new(|file| {
        let name = file.file_name().unwrap().to_string_lossy();
        Err(format!("“{name}” is in use by another app."))
    });
    let mut window = Window::new(config, size, scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    window.press_with(CMD, Key::A);
    window.press_with(CMD, Key::Backspace);
    window.until("the plan", |_| true);
    let start = Instant::now();
    while window.app().is_file_dialog_open() {
        assert!(start.elapsed() < LIMIT);
        window.harness.run_steps(4);
        let button = window.harness.query_by_label("Move to Trash");
        if let Some(button) = button.filter(|it| !it.accesskit_node().is_disabled()) {
            button.click();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    until_done(&mut window);
    let same: Vec<_> = names.iter().map(|it| (it.as_str(), it.as_str())).collect();
    cut_off_all(&fixture, other, &same);
    for name in &names {
        let photo = fixture.path(&format!("{name}.jpg"));
        let mut bytes = fs::read(&photo).unwrap();
        bytes.extend([0; 99]);
        fs::write(photo, bytes).unwrap();
    }
    window.app().library.repair_files();
    window.until("the message", |app| app.library.leftover().is_some());
    window.harness.run_steps(10);
    window
}

#[test]
fn photos_that_stayed_and_work_that_was_cut_off_fit_together() {
    for count in [2, 12] {
        let other = tempfile::tempdir().unwrap();
        let window = failed_and_cut_off(count, other.path(), vec2(900.0, 600.0), 1.0);
        let mut last = 250.0;
        let buttons = [
            ("Repair", 0),
            ("Show in Finder", 0),
            ("Dismiss", 0),
            ("Copy list", 0),
            ("Dismiss", 1),
            ("Copy list", 1),
            ("Copy names", 0),
        ];
        for (text, index) in buttons {
            let mut all = window.harness.get_all_by_label(text);
            let at = all.nth(index).expect(text).rect();
            assert!(
                at.top() >= last && at.right() < 900.0,
                "{count}, {text}: {at}"
            );
            last = at.bottom();
        }
        assert!(last < 600.0 - 20.0, "{count}: {last}");
    }
}

#[test]
fn work_can_be_stopped_while_photos_are_compared() {
    const COUNT: usize = 700;
    let fixture = many(COUNT);
    let mut window = loaded(&fixture, COUNT);
    let all = ids(&mut window);
    for &id in &all[..2] {
        window.app().selection.toggle(id);
    }
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    start(&mut window, &all, renaming(&all));
    window.until("the first photos", |app| {
        let progress = app.library.file_progress();
        progress.is_none_or(|progress| progress.photos.0 > 0)
    });
    window.until_text("Renaming 700 photos in");
    window.harness.get_by_label("Stop").click();
    until_done(&mut window);
    assert!(has(&window, "Stopped."));
    assert!(names(&fixture, "p") > 0);
    let compared = window.app().compared();
    let compared: Vec<_> = compared.into_iter().map(|(id, _)| id).collect();
    assert_eq!(compared, all[..2]);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(names(&fixture, "q"), 0);
    assert_eq!(window.app().mode, Mode::Compare);
}

/// The text over a photo that is alone on the screen.
const CUT_OFF: &str = "Work on files was cut off. Esc shows what to do.";

#[test]
fn cut_off_work_is_told_in_full_screen() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let mut window = loaded(&fixture, 2);
    for id in ids(&mut window) {
        window.app().selection.toggle(id);
    }
    window.press(Key::C);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    assert!(!has(&window, CUT_OFF));
    let other = tempfile::tempdir().unwrap();
    leave_unsolved(&fixture, other.path());
    window.app().library.repair_files();
    window.until_text(CUT_OFF);
    assert!(!has(&window, "problem"), "it is told once");
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Compare);
    assert!(has(&window, "must be looked at by hand"));
    // The user has seen it, and it would cover the photo all the time.
    window.press(Key::F);
    assert!(!has(&window, CUT_OFF));
    // Other work that is cut off later is news again.
    window.app().library.forget_leftover();
    window.until("the end", |app| app.library.leftover().is_none());
    window.harness.run_ok();
    fs::remove_file(other.path().join("n.xmp")).unwrap();
    fixture.write("a.jpg", "another size");
    leave_unsolved(&fixture, other.path());
    window.app().library.repair_files();
    window.until_text(CUT_OFF);
    window.press(Key::Escape);
    window.click("Dismiss");
    window.until("the end", |app| app.library.leftover().is_none());
    window.harness.run_ok();
    assert!(!has(&window, "by hand"));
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

        let other = tempfile::tempdir().unwrap();
        let fixture = leave_many_unsolved(256, other.path());
        let mut window = Window::new(working(&fixture), size, scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the message", |app| app.library.leftover().is_some());
        window.until("the photos", |app| app.library.progress() == (256, 256));
        window.harness.run_ok();
        save(&mut window, "20-many-unsolved");
        window.click_cell("p0000.jpg", Modifiers::NONE);
        window.press_with(CMD, Key::Backspace);
        window.until_text("Earlier file work has to be put right first.");
        window.harness.run_ok();
        save(&mut window, "21-refused-over-many");

        let other = tempfile::tempdir().unwrap();
        let mut window = refused_in_full_screen(other.path(), size, scale);
        save(&mut window, "23-refused-in-full-screen");

        let other = tempfile::tempdir().unwrap();
        let mut window = failed_and_cut_off(12, other.path(), size, scale);
        save(&mut window, "22-failed-and-cut-off");

        let fixture = many(1);
        fs::write(journal(&fixture), "nonsense\n").unwrap();
        let mut window = Window::new(working(&fixture), size, scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until_text("cannot be read");
        window.harness.run_ok();
        save(&mut window, "16-unreadable");
    }
}

#[test]
fn ratings_for_a_folder_that_is_gone_stay_until_the_user_forgets_them() {
    let fixture = Fixture::with(&["a.jpg"]);
    let gone = tempfile::tempdir().unwrap();
    let photo = gone.path().join("Gone").join("b.jpg");
    let rating = serde_json::json!({
        "photo": photo, "places": [], "is_copied": false, "size": 9, "modified": 0,
        "before": null, "marks": { "rating": { "stars": 4 }, "label": "red" },
    });
    let note = fixture.config.path().join("held-ratings.json");
    let text = serde_json::json!({ "version": 1, "ratings": [rating] });
    fs::write(&note, text.to_string()).unwrap();
    let mut window = Window::new(working(&fixture), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until_text("These ratings were given before the app was cut off.");
    window.harness.run_ok();
    assert!(has(&window, photo.to_str().unwrap()));
    assert!(has(&window, "4 stars"));
    window.app().library.dismiss_errors();
    window.harness.run_ok();
    window.click("Forget ratings");
    window.until("the end", |app| {
        app.library.missing_ratings().is_empty() && !note.exists()
    });
    window.harness.run_ok();
    assert!(!has(&window, "These ratings were given"));
}
