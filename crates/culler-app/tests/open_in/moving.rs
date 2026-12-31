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

/// As when a repair hangs on a drive that does not answer.
#[test]
fn the_app_can_quit_anyway_with_only_photos_on_their_way() {
    let mac = five();
    let mut window = window(&mac, 5);
    let _held = window.app().library.freeze(&[mac.fixture.path("a.jpg")]);
    open_list(&mut window, "a");
    window.click("Studio");
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.harness.run_steps(2);
    assert_asks(&window, "Opening photos…");
    assert!(!has(&window, "Quit anyway"), "it has only begun to wait");
    match &mut window.app().quit {
        Quit::Saving { until, .. } => *until = Instant::now(),
        other => panic!("{other:?}"),
    }
    window.harness.run_steps(2);
    assert_asks(&window, "Opening photos…");
    window.harness.get_by_label("Do not quit");
    window.click("Quit anyway");
    window.harness.run_steps(2);
    assert_eq!(window.app().quit, Quit::Now);
    assert_eq!(mac.opened(), []);
}

// From the menu to the end

/// In the window for new names.
#[track_caller]
fn type_pattern(window: &mut Window, pattern: &str) {
    let field = window.harness.get_by_role(Role::TextInput);
    field.focus();
    window.harness.run_steps(2);
    window.press_with(CMD, Key::A);
    window.harness.event(Event::Text(pattern.into()));
    window.harness.run_steps(4);
    window.until("the names", |app| app.has_names());
}

#[test]
fn photos_renamed_from_the_menu_are_told_and_taken_back() {
    let mac = five();
    let mut window = window(&mac, 5);
    select(&mut window, &["a", "b"]);
    open_menu(&mut window, "b");
    window.click("Rename 2 photos… Shift+Cmd+R");
    window.until("the window for names", |app| app.is_renaming());
    window.harness.run_steps(4);
    type_pattern(&mut window, "menu-{counter:1}");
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
    for quit in [Quit::AskUnsaved { errors: 0 }, Quit::AskFailed] {
        let mac = five();
        let mut window = window(&mac, 5);
        open_list(&mut window, "c");
        window.click("Studio");
        mac.until_opened(&mut window, 1);
        // Refused for 10 seconds, because another app may be writing it.
        fs::write(mac.fixture.path("d.xmp"), "").unwrap();
        select(&mut window, &["d"]);
        window.press(Key::Num2);
        assert_eq!(window.app().library.pending_saves(), 1);
        window.app().quit = quit;
        fail_while_quitting(&mac, &mut window);
        assert_eq!(window.app().quit, quit);
    }
}

// All messages at once

const LONG: &str = "The file is in a format that this version of the app does not know, or it was \
                    changed while it was being read.";
const NOTICE: &str = "2 of these photos have been in Lightroom.";
const NOT_SAVED: &str = "IMG_2101.xmp” was not saved";

/// What is noted of moving photos that are all missing now. There is a long
/// message about each.
fn long_note(mac: &Mac) -> String {
    let folder = mac.fixture.folder.path().display();
    let unit = |n: usize| {
        let step = |kind: &str, role: &str| {
            format!(
                r#"{{"from":"{folder}/gone{n}.{kind}","to":"{folder}/away{n}.{kind}","role":"{role}","size":9}}"#
            )
        };
        let steps = [step("xmp", "sidecar"), step("jpg", "photo")].join(",");
        format!(r#"{{"index":{n},"photos":[{n}],"steps":[{steps}]}}"#)
    };
    let units: Vec<String> = (0..256).map(unit).collect();
    format!(
        "{{\"work\":{{\"version\":1,\"work\":\"move\",\"photos\":256}}}}\n{{\"lot\":[{}]}}\n",
        units.join(",")
    )
}

/// Two renamed photos that Lightroom knows, ratings that could not be saved, and
/// two problems with other apps. Or, with work that was cut off, no renaming.
fn with_messages(mac: &Mac, is_cut_off: bool, (width, height): (f32, f32), scale: f32) -> Window {
    let mut config = working(mac);
    config.settings.thumbnail_size = *culler_app::settings::THUMBNAIL_SIZES.start();
    if is_cut_off {
        let journal = config.library.journal.as_ref().unwrap();
        fs::write(journal, long_note(mac)).unwrap();
    }
    let count = 24;
    let mut window = Window::new(config, vec2(width, height), scale);
    let folder = mac.fixture.folder.path().to_owned();
    window.app().open(folder.clone());
    window.until("the photos", |app| app.library.progress() == (count, count));
    select(&mut window, &["IMG_2100", "IMG_2101"]);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.press(Key::Num3);
    window.until("the errors", |app| app.library.errors().len() >= 2);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    // The grid moves to make room.
    window.harness.run_steps(10);
    let names = ["IMG_2102", "IMG_2103"];
    select(&mut window, &names);
    if is_cut_off {
        window.until("the leftover", |app| app.library.leftover().is_some());
    } else {
        open_menu(&mut window, names[0]);
        window.click("Rename 2 photos… Shift+Cmd+R");
        window.until("the window for names", |app| app.is_renaming());
        window.harness.run_steps(4);
        type_pattern(&mut window, "menu-{counter:1}");
        window.click("Rename anyway");
        window.until("the start", |app| !app.is_renaming());
        until_done(&mut window);
    }
    select(&mut window, &["IMG_2100"]);
    fail(mac, &mut window, ("IMG_2100", "Studio"), "It is damaged.");
    fail(mac, &mut window, ("IMG_2100", "Darkroom"), LONG);
    window.harness.run_steps(10);
    window
}

fn known_to_lightroom() -> Mac {
    let fixture = Fixture::new();
    for number in 0..24 {
        fixture.write(&format!("IMG_21{number:02}.jpg"), scene(number % 5));
    }
    let sidecar = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:CreatorTool="Adobe Photoshop Lightroom Classic 14.0 (Macintosh)" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;
    for number in 2..4 {
        fixture.write(&format!("IMG_21{number:02}.xmp"), sidecar);
    }
    Mac::new(fixture)
}

/// Goes to full screen. A rename that is still going on tells its end there.
#[track_caller]
fn to_full_screen(window: &mut Window, mac: &Mac, is_renaming: bool) {
    let mover = is_renaming.then(|| {
        // Its middle is below the messages.
        let at = middle_of(window, "menu-1") - vec2(0.0, 60.0);
        click_at(window, at, PointerButton::Primary);
        let path = mac.fixture.path("menu-1.jpg");
        let mover = window.app().library.freeze(&[path]);
        window.press_with(CMD | Modifiers::SHIFT, Key::R);
        window.until("the window for names", |app| app.is_renaming());
        window.harness.run_steps(4);
        type_pattern(window, "again-{counter:1}");
        window.click("Rename anyway");
        window.until("the start", |app| !app.is_renaming());
        mover
    });
    window.press(Key::F);
    window.harness.run_steps(6);
    drop(mover);
    until_done(window);
    assert!(window.app().is_full_screen());
}

/// Where the messages are that contain these texts.
#[track_caller]
fn places(window: &Window, texts: &[&str]) -> Vec<Rect> {
    let place = |text: &&str| {
        let mut all = window.harness.query_all_by_label_contains(text);
        let first = all.next().unwrap_or_else(|| panic!("no “{text}”"));
        first.rect()
    };
    texts.iter().map(place).collect()
}

#[track_caller]
fn assert_apart(places: &[Rect], screen: Rect) {
    for (index, place) in places.iter().enumerate() {
        assert!(screen.contains_rect(*place), "{index}: {place:?}");
        for other in &places[index + 1..] {
            let both = place.intersect(*other);
            assert!(!both.is_positive(), "{place:?} covers {other:?}");
        }
    }
}

#[test]
fn all_messages_fit_a_small_window_together() {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
    for is_cut_off in [false, true] {
        let mac = known_to_lightroom();
        let mut window = with_messages(&mac, is_cut_off, (900.0, 600.0), 1.0);
        let damaged = "Studio could not open the photo. It is damaged.";
        let unread = "Darkroom could not open the photo.";
        let first = if is_cut_off {
            "Dismissing this changes no file."
        } else {
            NOTICE
        };
        let mut texts = vec![damaged, unread, first, NOT_SAVED];
        if !is_cut_off {
            texts.push("2 photos renamed.");
        }
        let shown = places(&window, &texts);
        assert_apart(&shown, screen);
        // There is still a row of photos above them.
        if is_cut_off {
            // Also "Dismiss" for the ratings that were not saved.
            for (button, count) in [("Repair", 1), ("Dismiss", 2)] {
                let all = window.harness.get_all_by_label(button);
                let seen = all.filter(|it| screen.contains_rect(it.rect()));
                assert_eq!(seen.count(), count, "{button}");
            }
        }
        let top = shown.iter().map(Rect::top).fold(f32::MAX, f32::min);
        let cells = window.harness.get_all_by_role(Role::ListBoxOption);
        let whole = cells.filter(|cell| cell.rect().bottom() <= top);
        assert!(whole.count() > 0);

        to_full_screen(&mut window, &mac, !is_cut_off);
        let mut texts = vec![damaged, unread];
        if !is_cut_off {
            texts.extend([
                "1 of these photos has been in Lightroom.",
                "1 photo renamed.",
            ]);
        }
        assert_apart(&places(&window, &texts), screen);
    }
}

#[test]
fn all_messages_fit_a_small_filmstrip_together() {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
    for is_cut_off in [false, true] {
        let mac = known_to_lightroom();
        let mut window = with_messages(&mac, is_cut_off, (900.0, 600.0), 1.0);
        window.click("Filmstrip");
        window.harness.run_steps(10);
        let mut texts = vec![
            "Studio could not open the photo. It is damaged.",
            "Darkroom could not open the photo.",
            NOT_SAVED,
        ];
        texts.extend(match is_cut_off {
            true => ["Dismissing this changes no file.", "Moving of 256 photos"],
            false => [NOTICE, "2 photos renamed."],
        });
        let shown = places(&window, &texts);
        assert_apart(&shown, screen);
        for (button, count) in [("Repair", 1), ("Dismiss", 2)] {
            let all = window.harness.query_all_by_label(button);
            let seen = all.filter(|it| screen.contains_rect(it.rect())).count();
            assert_eq!(seen, if is_cut_off { count } else { count - 1 }, "{button}");
        }
        // The large photo and the whole row are above them.
        let top = shown.iter().map(Rect::top).fold(f32::MAX, f32::min);
        let images = window.harness.get_all_by_role(Role::Image);
        let named = images.filter_map(|it| Some((it.accesskit_node().label()?, it.rect())));
        let large = named.filter(|(name, _)| name == "Photo IMG_2100.jpg");
        let large: Vec<Rect> = large.map(|(_, rect)| rect).collect();
        let cells = window.harness.get_all_by_role(Role::ListBoxOption);
        let cells: Vec<Rect> = cells
            .filter(|it| {
                it.accesskit_node()
                    .label()
                    .is_some_and(|it| it.contains(".jpg"))
            })
            .map(|it| it.rect())
            .collect();
        assert!(large.len() == 1 && cells.len() >= 4, "{large:?} {cells:?}");
        for cell in &cells {
            assert!(
                large[0].bottom() <= cell.top() && cell.bottom() <= top,
                "{cell:?}"
            );
            assert!(
                large[0].height() > 2.0 * cell.height(),
                "{large:?} {cell:?}"
            );
        }
        assert_eq!(window.selected(), ["IMG_2100"]);
    }
}

/// `CULLER_FRAMES=<folder> cargo test -p culler-app --test open_in messages_frames -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn messages_frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    for (width, height, scale) in [
        (900.0, 600.0, 1.0),
        (900.0, 600.0, 2.0),
        (1440.0, 900.0, 2.0),
    ] {
        for is_cut_off in [false, true] {
            let mac = known_to_lightroom();
            let mut window = with_messages(&mac, is_cut_off, (width, height), scale);
            let what = if is_cut_off { "cut-off" } else { "renamed" };
            let save = |window: &mut Window, place: &str| {
                window.harness.run_steps(8);
                let image = window.harness.render().unwrap();
                let file = format!("messages-{what}{place}-{width}-{scale}x.png");
                image.save(folder.join(file)).unwrap();
            };
            save(&mut window, "");
            to_full_screen(&mut window, &mac, !is_cut_off);
            save(&mut window, "-full-screen");
        }
    }
}
