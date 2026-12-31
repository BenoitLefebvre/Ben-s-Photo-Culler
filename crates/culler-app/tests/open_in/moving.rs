//! Handing over photos that are being renamed, or were since they were chosen.

use culler_app::app::Config;
use culler_app::files::{How, Order};
use culler_app::moved::Mover;
use culler_core::files::OnClash;

use super::*;

const BUSY: &str = "Files are still being moved";

/// With the work on files, which other tests do without.
fn working(mac: &Mac) -> Config {
    let mut config = mac.config();
    let folder = mac.fixture.config.path();
    config.library.journal = Some(folder.join("file-work.jsonl"));
    config
}

fn window(mac: &Mac, count: usize) -> Window {
    let mut window = mac.fixture.window_with(working(mac));
    window.until("the photos", |app| app.library.progress() == (count, count));
    window.harness.run_steps(4);
    window
}

/// Gives the photos other names, without extension. Nothing is touched before the
/// mover is dropped.
#[track_caller]
fn begin(window: &mut Window, mac: &Mac, names: &[(&str, &str)]) -> Mover {
    let paths: Vec<_> = (names.iter())
        .map(|(old, _)| mac.fixture.path(&format!("{old}.jpg")))
        .collect();
    let mover = window.app().library.freeze(&paths);
    let ids: Vec<_> = names.iter().map(|(old, _)| window.id(old)).collect();
    let new = names.iter().map(|(_, new)| (*new).to_owned());
    let order = Order::Rename(ids.iter().copied().zip(new).collect());
    run(window, &ids, order);
    mover
}

#[track_caller]
fn run(window: &mut Window, ids: &[PhotoId], order: Order) {
    let library = &mut window.app().library;
    library.prepare_files(ids, order, OnClash::Skip).unwrap();
    window.until("the plan", |app| {
        let Some(prepared) = app.library.take_prepared() else {
            return false;
        };
        assert_eq!(prepared.problem, None);
        app.library.run_files(prepared.plan);
        true
    });
}

#[track_caller]
fn until_done(window: &mut Window) {
    window.until("the end of the work", |app| {
        !app.library.is_working_on_files()
    });
    window.harness.run_steps(4);
}

fn answer(mac: &Mac) {
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(None);
}

/// Long enough for another thread to do what it must not do.
fn wait(window: &mut Window) {
    for _ in 0..30 {
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn photos_being_renamed_are_handed_over_under_their_new_names() {
    let mac = five();
    let mut window = window(&mac, 5);
    let mover = begin(&mut window, &mac, &[("a", "x"), ("b", "y")]);
    select(&mut window, &["a", "b", "c"]);
    open_list(&mut window, "a");
    window.click("Studio");
    window.until_text("This waits until the photos have been moved.");
    wait(&mut window);
    assert_eq!(mac.opened(), []);
    drop(mover);
    mac.until_opened(&mut window, 1);
    let new = opened("Studio", &["x.jpg", "y.jpg", "c.jpg"]);
    assert_eq!(mac.opened(), [new]);
    assert!(!has(&window, "no longer there"));
}

#[test]
fn the_finder_shows_photos_being_renamed_under_their_new_names() {
    let mac = five();
    let mut window = window(&mac, 5);
    let mover = begin(&mut window, &mac, &[("a", "x")]);
    select(&mut window, &["a"]);
    open_menu(&mut window, "a");
    window.click(FINDER);
    wait(&mut window);
    assert!(mac.asked.lock().unwrap().shown.is_empty());
    drop(mover);
    assert_eq!(mac.take_shown(&mut window), ["x.jpg"]);
}

/// The old path of each is that of the other by then.
#[test]
fn photos_that_swap_their_names_are_not_mixed_up() {
    let mac = five();
    let mut window = window(&mac, 5);
    let mover = begin(&mut window, &mac, &[("a", "b"), ("b", "a")]);
    select(&mut window, &["a"]);
    open_list(&mut window, "a");
    window.click("Studio");
    drop(mover);
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Studio", &["b.jpg"])]);
}

#[test]
fn the_menu_and_the_choice_of_an_app_follow_photos_that_are_renamed() {
    let mac = five();
    let mut window = window(&mac, 5);
    select(&mut window, &["a"]);
    open_list(&mut window, "a");
    drop(begin(&mut window, &mac, &[("a", "b"), ("b", "a")]));
    until_done(&mut window);
    window.click(OTHER);
    // It can stay open for long.
    drop(begin(&mut window, &mac, &[("b", "x"), ("a", "b")]));
    until_done(&mut window);
    let chosen = mac.asked.lock().unwrap().chosen.pop().unwrap();
    chosen(Some(mac.app("Studio")));
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Studio", &["x.jpg"])]);
}

#[test]
fn the_question_follows_photos_that_are_renamed() {
    let names: Vec<_> = (0..21).map(|n| format!("p{n:02}.jpg")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let mac = Mac::new(Fixture::with(&names));
    let mut window = window(&mac, 21);
    window.press_with(CMD, Key::A);
    open_list(&mut window, "p00");
    window.click("Studio");
    window.until_text("Open 21 photos in Studio?");
    drop(begin(&mut window, &mac, &[("p00", "p01"), ("p01", "x")]));
    until_done(&mut window);
    window.click("Open");
    mac.until_opened(&mut window, 1);
    let files = mac.opened().pop().unwrap().1;
    assert_eq!(files[..3], ["p01.jpg", "x.jpg", "p02.jpg"]);
    assert_eq!(files.len(), 21);
}

#[test]
fn photos_moved_away_are_found_after_another_folder_was_opened() {
    let mac = five();
    let other = tempfile::tempdir().unwrap();
    let mut window = window(&mac, 5);
    let mover = window.app().library.freeze(&[mac.fixture.path("a.jpg")]);
    let ids = [window.id("a")];
    let order = Order::Transfer {
        to: other.path().to_owned(),
        how: How::Move,
    };
    run(&mut window, &ids, order);
    select(&mut window, &["a", "b"]);
    open_list(&mut window, "a");
    window.click("Studio");
    window.harness.run_steps(2);
    let elsewhere = tempfile::tempdir().unwrap();
    window.app().open(elsewhere.path().to_owned());
    window.harness.run_steps(4);
    drop(mover);
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Studio", &["a.jpg", "b.jpg"])]);
    assert!(other.path().join("a.jpg").exists());
    // Whatever is not there is left out with a word.
    wait(&mut window);
    assert!(!has(&window, "left out"));
}

#[test]
fn a_photo_is_not_renamed_while_it_is_handed_over() {
    let mac = five();
    let mut window = window(&mac, 5);
    let drive = Arc::clone(&mac.drive);
    let silent = drive.lock().unwrap();
    select(&mut window, &["a"]);
    open_list(&mut window, "a");
    window.click("Studio");
    window.harness.run_steps(2);
    drop(begin(&mut window, &mac, &[("a", "x"), ("b", "a")]));
    wait(&mut window);
    assert!(!mac.fixture.path("x.jpg").exists());
    drop(silent);
    mac.until_opened(&mut window, 1);
    wait(&mut window);
    assert!(!mac.fixture.path("x.jpg").exists(), "not opened yet");
    answer(&mac);
    until_done(&mut window);
    assert_eq!(mac.opened(), [opened("Studio", &["a.jpg"])]);
    assert!(mac.fixture.path("x.jpg").exists());
}

#[test]
fn an_app_that_never_answers_holds_no_renaming_up() {
    let mac = five();
    let mut window = window(&mac, 5);
    open_list(&mut window, "a");
    window.click("Studio");
    mac.until_opened(&mut window, 1);
    drop(begin(&mut window, &mac, &[("a", "x")]));
    let start = Instant::now();
    until_done(&mut window);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(mac.fixture.path("x.jpg").exists());
}

// Quitting

/// The only question there is, by its title.
#[track_caller]
fn assert_asks(window: &Window, title: &str) {
    let all = [
        BUSY,
        "Saving ratings…",
        "Opening photos…",
        "Not everything is saved yet",
        "Some files could not be moved",
        "Some ratings could not be saved",
    ];
    let shown: Vec<_> = all.into_iter().filter(|text| has(window, text)).collect();
    assert_eq!(shown, [title]);
}

/// Quits while `a` is being renamed to `x` and is to be opened, and the rating of
/// `c` is not saved.
fn quitting_with_everything(mac: &Mac, slow: &Gate) -> (Window, Mover) {
    let mut config = working(mac);
    config.library.decoder = slow.decoder();
    let mut window = mac.fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 5);
    let mover = begin(&mut window, mac, &[("a", "x")]);
    select(&mut window, &["c"]);
    window.press(Key::Num4);
    open_list(&mut window, "a");
    window.click("Studio");
    window.harness.run_steps(2);
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.harness.run_steps(2);
    assert_asks(&window, BUSY);
    (window, mover)
}

#[test]
fn quitting_waits_for_files_then_ratings_then_photos_on_their_way() {
    let (mac, slow) = (five(), Gate::new());
    let (mut window, mover) = quitting_with_everything(&mac, &slow);
    window.click("Wait");
    window.harness.run_steps(2);
    assert_asks(&window, BUSY);
    drop(mover);
    until_done(&mut window);
    assert_asks(&window, "Saving ratings…");
    slow.open();
    mac.until_opened(&mut window, 1);
    window.until("the save", |app| app.library.pending_saves() == 0);
    window.harness.run_steps(2);
    assert_asks(&window, "Opening photos…");
    answer(&mac);
    window.until("the end", |app| app.quit == Quit::Now);
    assert_eq!(mac.opened(), [opened("Studio", &["x.jpg"])]);
    let saved = rating_in(&mac.fixture.path("c.xmp"));
    assert_eq!(saved, Some(Rating::Stars(4)));
}

#[test]
fn the_app_can_quit_anyway_with_photos_on_their_way() {
    let (mac, slow) = (five(), Gate::new());
    let (mut window, mover) = quitting_with_everything(&mac, &slow);
    window.click("Stop after this photo");
    window.harness.run_steps(2);
    drop(mover);
    until_done(&mut window);
    assert_asks(&window, "Saving ratings…");
    match &mut window.app().quit {
        Quit::Saving { until, .. } => *until = Instant::now(),
        other => panic!("{other:?}"),
    }
    window.harness.run_steps(2);
    assert_asks(&window, "Not everything is saved yet");
    window.click("Quit anyway");
    window.harness.run_steps(2);
    assert_eq!(window.app().quit, Quit::Now);
}

// From the menu to the end

#[test]
fn photos_renamed_from_the_menu_are_told_and_taken_back() {
    let mac = five();
    let mut window = window(&mac, 5);
    select(&mut window, &["a", "b"]);
    open_menu(&mut window, "b");
    window.click("Rename 2 photos… Shift+Cmd+R");
    window.until("the window for names", |app| app.is_renaming());
    window.harness.run_steps(4);
    let field = window.harness.get_by_role(Role::TextInput);
    field.focus();
    window.harness.run_steps(2);
    window.press_with(CMD, Key::A);
    window.harness.event(Event::Text("menu-{counter}".into()));
    window.harness.run_steps(4);
    window.until("the names", |app| app.has_names());
    window.click("Rename");
    window.until("the start", |app| !app.is_renaming());
    until_done(&mut window);
    window.until_text("2 photos renamed.");
    assert!(!mac.fixture.path("a.jpg").exists() && !mac.fixture.path("b.jpg").exists());
    assert!(mac.fixture.path("c.jpg").exists());
    window.click("Undo");
    until_done(&mut window);
    assert!(mac.fixture.path("a.jpg").exists() && mac.fixture.path("b.jpg").exists());
    assert!(!has(&window, "photos renamed."));
}

/// Photos are on their way to an app, which has a problem with them while the
/// app quits.
#[track_caller]
fn fail_while_quitting(mac: &Mac, window: &mut Window) {
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(Some("It is damaged.".into()));
    window.until_text("It is damaged.");
    window.harness.run_steps(4);
}

#[test]
fn a_problem_answers_no_question_about_files() {
    let mac = five();
    let mut window = window(&mac, 5);
    open_list(&mut window, "c");
    window.click("Studio");
    mac.until_opened(&mut window, 1);
    let mover = begin(&mut window, &mac, &[("a", "x")]);
    ask_to_close(&mut window);
    window.harness.run_steps(2);
    fail_while_quitting(&mac, &mut window);
    assert_asks(&window, BUSY);
    window.click("Wait");
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    assert_asks(&window, BUSY);
    // The app does not close by itself with something nobody may have read.
    drop(mover);
    until_done(&mut window);
    assert_eq!(window.app().quit, Quit::No);
    assert!(has(&window, "It is damaged."));
    ask_to_close(&mut window);
    assert_eq!(window.app().quit, Quit::Now);
}

#[test]
fn a_problem_answers_no_question_about_ratings() {
    let mac = five();
    let mut window = window(&mac, 5);
    for quit in [Quit::AskUnsaved { errors: 0 }, Quit::AskFailed] {
        let slow = mac.fixture.path("d.xmp");
        // Refused for 10 seconds, because another app may be writing it.
        fs::write(&slow, "").unwrap();
        select(&mut window, &["d"]);
        window.press(Key::Num2);
        open_list(&mut window, "c");
        window.click("Studio");
        window.until("the photo to be handed over", |_| {
            !mac.asked.lock().unwrap().done.is_empty()
        });
        window.app().quit = quit;
        fail_while_quitting(&mac, &mut window);
        assert_eq!(window.app().quit, quit);
        window.app().quit = Quit::No;
        window.harness.run_steps(2);
        window.click("Close this message");
    }
}
