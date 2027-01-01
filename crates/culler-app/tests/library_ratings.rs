mod support;
use support::*;

// Ratings

#[test]
fn a_rating_shows_at_once_and_is_then_on_disk() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let mut app = fixture.open();
    let ids = app.loaded(2);
    app.library.mark(&ids, rate(4));
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(4)));
    app.library.mark(&ids[..1], rate(5));
    let label = Change {
        rating: None,
        label: Some(Some(Label::Red)),
    };
    app.library.mark(&ids[..1], label);
    assert!(app.library.shutdown());
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(5)));
    assert_eq!(rating_in(&fixture.path("b.xmp")), Some(Rating::Stars(4)));
    let data = parse(&fs::read(fixture.path("a.xmp")).unwrap()).unwrap();
    assert_eq!(data.label, Some(Label::Red));
    assert_eq!(data.sidecar_for_extension.as_deref(), Some("PNG"));
}

#[test]
fn undo_and_redo_reach_the_disk() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let sidecar_a = fixture.write("a.xmp", sidecar(r#"xmp:Rating="2""#));
    let mut app = fixture.open();
    let ids = app.loaded(2);
    app.library.mark(&ids, rate(5));
    app.until_on_disk(&fixture.path("b.xmp"), 5);
    app.library.undo();
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(2)));
    assert_eq!(app.rating(ids[1]), Some(Rating::Stars(0)));
    app.until_on_disk(&sidecar_a, 2);
    app.until_on_disk(&fixture.path("b.xmp"), 0);
    app.library.redo();
    app.until_on_disk(&sidecar_a, 5);
}

#[test]
fn a_failed_save_restores_the_rating_and_says_so() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let sidecar_a = fixture.write("a.xmp", sidecar(r#"xmp:Rating="2""#));
    let mut app = fixture.open();
    let ids = app.loaded(2);
    // The rating before last is undone below, and not that of the photo that
    // could not be saved.
    app.library.mark(&ids, rate(3));
    app.until_on_disk(&sidecar_a, 3);
    app.until_on_disk(&fixture.path("b.xmp"), 3);
    let permissions = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(fixture.folder.path(), mode).unwrap();
    };
    permissions(0o555);
    app.library.mark(&ids[..1], rate(5));
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(5)));
    app.until("an error", |library| {
        (library.errors().len() == 1).then_some(())
    });
    permissions(0o755);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
    let error = &app.library.errors()[0];
    let photo = fixture.path("a.png").display().to_string();
    assert!(error.starts_with(&photo), "{error}");
    assert!(error.contains("a.xmp"));
    assert!(app.photo(ids[0]).sidecar_problem.is_some());
    assert!(app.photo(ids[0]).problem.is_none());

    app.library.undo();
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
    app.until_on_disk(&fixture.path("b.xmp"), 0);
    assert_eq!(rating_in(&sidecar_a), Some(Rating::Stars(3)));
    app.library.dismiss_errors();
    assert!(app.library.errors().is_empty());
}

#[test]
fn many_ratings_are_saved_before_the_app_ends() {
    let names: Vec<_> = (0..150).map(|n| format!("{n:03}.png")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut app = fixture.open();
    let ids = app.listed(150);
    // Most sidecars have not been loaded at this point.
    app.library.mark(&ids, rate(3));
    assert!(app.library.shutdown());
    for name in &names {
        let sidecar = fixture.path(name).with_extension("xmp");
        assert_eq!(rating_in(&sidecar), Some(Rating::Stars(3)), "{name}");
    }
}

#[test]
fn a_sidecar_that_is_too_large_is_told_and_never_replaced() {
    let fixture = Fixture::with(&["a.png"]);
    let large = fixture.write("a.xmp", "<x:xmpmeta");
    let size = 65 * 1024 * 1024;
    let file = fs::File::options().write(true).open(&large).unwrap();
    file.set_len(size).unwrap();
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    let problem = app.photo(id).sidecar_problem.clone().unwrap();
    let said = "“a.xmp” could not be read: the file is too large for a sidecar.";
    assert_eq!(problem, said);

    app.library.mark(&[id], rate(4));
    app.until("the refusal", |library| {
        (!library.errors().is_empty()).then_some(())
    });
    assert_eq!(app.rating(id), None);
    assert_eq!(fs::metadata(&large).unwrap().len(), size);
}

/// Two photos that are no pair, and a sidecar that can be the one of either.
#[test]
fn a_shared_sidecar_that_cannot_be_read_refuses_the_ratings_of_both() {
    for is_large in [false, true] {
        let fixture = Fixture::with(&["a.gif", "a.png", "b.png"]);
        let shared = fixture.write("a.xmp", "<x:xmpmeta");
        if is_large {
            let file = fs::File::options().write(true).open(&shared).unwrap();
            file.set_len(65 * 1024 * 1024).unwrap();
        }
        let mut app = fixture.open();
        let ids = app.loaded(3);
        app.library.mark(&ids, rate(4));
        app.until("the refusals", |library| {
            (library.errors().len() == 2).then_some(())
        });
        app.until_on_disk(&fixture.path("b.xmp"), 4);
        let reason = match is_large {
            true => "the file is too large for a sidecar",
            false => "the file is damaged",
        };
        let said = format!("The change to “a.xmp” was not saved: {reason}.");
        for error in app.library.errors() {
            assert!(error.contains(&said), "{error}");
        }
        for &id in &ids[..2] {
            assert_eq!(app.rating(id), None);
            assert!(app.photo(id).sidecar_problem.is_some());
        }
        for name in ["a.gif.xmp", "a.png.xmp"] {
            assert!(!fixture.path(name).exists(), "{name}");
        }

        // Repaired: the first has it, and the other may have its own.
        fs::write(&shared, sidecar(r#"xmp:Rating="1""#)).unwrap();
        app.until_rating(ids[0], Some(1));
        app.until("the end of the warnings", |library| {
            let mut photos = library.photos().iter();
            photos.all(|p| p.sidecar_problem.is_none()).then_some(())
        });
        app.library.mark(&ids[..2], rate(5));
        app.until_on_disk(&shared, 5);
        app.until_on_disk(&fixture.path("a.png.xmp"), 5);
    }
}

#[test]
fn a_photo_with_its_own_sidecar_is_rated_beside_a_damaged_shared_one() {
    let fixture = Fixture::with(&["a.gif", "a.png"]);
    let shared = fixture.write("a.xmp", "<x:xmpmeta");
    let own = fixture.write("a.png.xmp", sidecar(r#"xmp:Rating="2""#));
    let mut app = fixture.open();
    let ids = app.loaded(2);
    app.until_rating(ids[1], Some(2));
    app.library.mark(&ids, rate(4));
    app.until_on_disk(&own, 4);
    app.until("the refusal", |library| {
        (library.errors().len() == 1).then_some(())
    });
    assert_eq!(
        (app.rating(ids[0]), app.rating(ids[1])),
        (None, Some(Rating::Stars(4)))
    );
    assert!(!fixture.path("a.gif.xmp").exists());
    assert_eq!(fs::read(&shared).unwrap(), b"<x:xmpmeta");
}

#[test]
fn a_damaged_sidecar_refuses_ratings_but_not_the_image() {
    let fixture = Fixture::with(&["a.png"]);
    let sidecar_a = fixture.write("a.xmp", "<x:xmpmeta");
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    assert!(is_red(&app.grid(id)));
    assert!(
        app.photo(id)
            .sidecar_problem
            .as_ref()
            .unwrap()
            .contains("a.xmp")
    );
    assert_eq!(app.photo(id).problem, None);
    assert!(app.library.errors().is_empty(), "nothing was asked for");

    app.library.mark(&[id], rate(4));
    assert_eq!(app.rating(id), Some(Rating::Stars(4)));
    app.until("the refusal", |library| {
        (!library.errors().is_empty()).then_some(())
    });
    assert_eq!(app.rating(id), None);
    assert!(app.photo(id).sidecar_problem.is_some());
    assert_eq!(fs::read(&sidecar_a).unwrap(), b"<x:xmpmeta");
    app.library.undo();
    app.library.redo();
    assert_eq!(app.rating(id), None);

    // Repaired: the message goes, and ratings work.
    fs::write(&sidecar_a, sidecar(r#"xmp:Rating="1""#)).unwrap();
    app.until_rating(id, Some(1));
    assert_eq!(app.photo(id).sidecar_problem, None);
    app.library.mark(&[id], rate(4));
    app.until_on_disk(&sidecar_a, 4);
}

#[test]
fn a_sidecar_is_tried_again_after_a_while() {
    // An emptied sidecar is refused for 10 seconds, then it counts as empty.
    let fixture = Fixture::with(&["a.png"]);
    let sidecar_a = fixture.write("a.xmp", "");
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: Duration::from_secs(10),
        ..fixture.config()
    });
    let id = app.listed(1)[0];
    app.until("the warning", |library| {
        library.photos()[0].sidecar_problem.clone()
    });
    app.library.mark(&[id], rate(4));
    app.until_on_disk(&sidecar_a, 4);
    app.until("the warning to go", |library| {
        library.photos()[0].sidecar_problem.is_none().then_some(())
    });
    assert_eq!(app.rating(id), Some(Rating::Stars(4)));
    assert!(app.library.errors().is_empty());
}

#[test]
fn many_sidecars_are_tried_again_at_the_same_time() {
    let names: Vec<_> = (0..20).map(|n| format!("{n:02}.png")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for name in &names {
        let sidecar = fixture.path(name).with_extension("xmp");
        fs::write(sidecar, "<x:xmpmeta").unwrap();
    }
    let retry = Duration::from_secs(2);
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: retry,
        ..fixture.config()
    });
    let ids = app.loaded(20);
    app.library.mark(&ids, rate(4));
    let start = Instant::now();
    app.until("the refusals", |library| {
        (library.errors().len() == 20).then_some(())
    });
    assert!(start.elapsed() < retry * 15, "one after the other");
}

#[test]
fn shutdown_tells_when_a_change_was_not_saved() {
    let fixture = Fixture::with(&["a.png"]);
    fixture.write("a.xmp", "<x:xmpmeta");
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: Duration::from_secs(3600),
        ..fixture.config()
    });
    let ids = app.loaded(1);
    app.library.mark(&ids, rate(4));
    assert!(!app.library.shutdown());
    assert_eq!(app.library.errors().len(), 1);
}

#[test]
fn a_rating_made_just_before_leaving_is_saved() {
    let first = Fixture::with(&["a.jpg"]);
    let second = Fixture::with(&["b.jpg"]);
    first.write(
        "a.xmp",
        sidecar(r#"photoshop:SidecarForExtension="CR3" xmp:Rating="1""#),
    );
    let before = fs::read(first.path("a.xmp")).unwrap();
    let mut app = first.open();
    let ids = app.listed(1);
    // Its sidecar cannot have been loaded yet, let alone the second one.
    app.library.mark(&ids, rate(4));
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(4)));
    app.library.open(second.folder.path().to_owned(), false);
    app.until_on_disk(&first.path("a.jpg.xmp"), 4);
    assert_eq!(fs::read(first.path("a.xmp")).unwrap(), before);
}

// Changes made before the true rating is known

/// Three stars, a label and something that must survive.
const THREE: &str = r#"xmp:Rating="3" xmp:Label="Blue" xmp:CreatorTool="Other""#;

fn label(label: Option<Label>) -> Change {
    Change {
        rating: None,
        label: Some(label),
    }
}

/// Opens three photos, the first two with `THREE`, and stops before any sidecar
/// is loaded.
fn just_listed(fixture: &Fixture) -> (App, Vec<PhotoId>, [PathBuf; 3]) {
    for name in ["a.png", "b.png", "c.png"] {
        fixture.photo(name, RED);
    }
    let sidecars = ["a.xmp", "b.xmp", "c.xmp"].map(|name| fixture.path(name));
    fs::write(&sidecars[0], sidecar(THREE)).unwrap();
    fs::write(&sidecars[1], sidecar(THREE)).unwrap();
    let mut app = fixture.open();
    let ids = app.listed(3);
    assert_eq!(app.rating(ids[0]), None, "already loaded");
    (app, ids, sidecars)
}

#[track_caller]
fn assert_untouched(sidecar_path: &Path) {
    let found = fs::read_to_string(sidecar_path).unwrap();
    assert_eq!(found, sidecar(THREE), "{sidecar_path:?}");
}

#[test]
fn a_change_taken_back_before_loading_writes_nothing() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    app.library.mark(&ids, rate(5));
    app.library.mark(&ids, label(None));
    app.library.undo();
    app.library.undo();
    app.loaded(3);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
    assert_eq!(app.photo(ids[0]).xmp.label, Some(Label::Blue));
    // Redone and taken back once more, now that everything is known.
    app.library.redo();
    app.until_on_disk(&sidecars[2], 5);
    app.until_on_disk(&sidecars[0], 5);
    app.library.redo();
    app.library.undo();
    app.library.undo();
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
    assert!(app.library.shutdown());
    let data = parse(&fs::read(&sidecars[0]).unwrap()).unwrap();
    assert_eq!(
        (data.rating, data.label),
        (Some(Rating::Stars(3)), Some(Label::Blue))
    );
}

#[test]
fn a_change_taken_back_before_loading_leaves_every_byte() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    app.library.mark(&ids, rate(5));
    app.library.undo();
    app.library.mark(&ids[..1], label(Some(Label::Red)));
    app.library.undo();
    app.loaded(3);
    assert!(app.library.shutdown());
    assert_untouched(&sidecars[0]);
    assert_untouched(&sidecars[1]);
    assert!(!sidecars[2].exists());
}

#[test]
fn undo_after_saving_an_early_rating_restores_the_true_one() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    app.library.mark(&ids[..2], rate(5));
    app.library.mark(&ids[..2], label(Some(Label::Red)));
    app.until_on_disk(&sidecars[0], 5);
    app.until_on_disk(&sidecars[1], 5);
    app.library.undo();
    app.library.undo();
    app.until_on_disk(&sidecars[0], 3);
    assert!(app.library.shutdown());
    for path in &sidecars[..2] {
        let data = parse(&fs::read(path).unwrap()).unwrap();
        let expected = (Some(Rating::Stars(3)), Some(Label::Blue));
        assert_eq!((data.rating, data.label), expected);
        assert!(
            fs::read_to_string(path)
                .unwrap()
                .contains("xmp:CreatorTool=\"Other\"")
        );
    }
}

#[test]
fn several_early_changes_are_taken_back_one_by_one() {
    // The number of changes taken back before the sidecar is loaded.
    for early in 0..=2 {
        let fixture = Fixture::new();
        let (mut app, ids, sidecars) = just_listed(&fixture);
        app.library.mark(&ids[..1], rate(5));
        app.library.mark(&ids[..1], rate(4));
        for _ in 0..early {
            app.library.undo();
        }
        let shown = [Some(4), Some(5), None][early];
        assert_eq!(app.rating(ids[0]), shown.map(Rating::Stars));
        app.loaded(3);
        for _ in early..2 {
            app.library.undo();
        }
        assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)), "{early}");
        app.library.redo();
        assert_eq!(app.rating(ids[0]), Some(Rating::Stars(5)), "{early}");
        app.library.redo();
        assert_eq!(app.rating(ids[0]), Some(Rating::Stars(4)), "{early}");
        app.library.undo();
        app.library.undo();
        assert!(app.library.shutdown());
        assert_eq!(rating_in(&sidecars[0]), Some(Rating::Stars(3)), "{early}");
    }
}

#[test]
fn a_redone_early_change_is_saved() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    app.library.mark(&ids[..1], rate(5));
    app.library.undo();
    app.library.redo();
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(5)));
    app.until_on_disk(&sidecars[0], 5);
    app.library.undo();
    app.until_on_disk(&sidecars[0], 3);
}

#[test]
fn clearing_a_rating_or_label_before_loading_is_not_dropped() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    app.library.mark(&ids[..1], rate(0));
    app.library.mark(&ids[1..2], label(None));
    app.until_on_disk(&sidecars[0], 0);
    app.until("the label to go", |_| {
        let data = parse(&fs::read(&sidecars[1]).ok()?).ok()?;
        data.label.is_none().then_some(())
    });
    app.until("the saves", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    app.library.undo();
    assert_eq!(app.photo(ids[1]).xmp.label, Some(Label::Blue));
    app.library.undo();
    assert!(app.library.shutdown());
    for path in &sidecars[..2] {
        let data = parse(&fs::read(path).unwrap()).unwrap();
        let expected = (Some(Rating::Stars(3)), Some(Label::Blue));
        assert_eq!((data.rating, data.label), expected);
    }
}

#[test]
fn an_early_change_to_the_same_value_writes_nothing() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    app.library.mark(&ids[..1], rate(3));
    app.library.mark(&ids[1..], label(Some(Label::Blue)));
    app.loaded(3);
    assert!(app.library.shutdown());
    assert_untouched(&sidecars[0]);
    assert_untouched(&sidecars[1]);
    assert!(sidecars[2].exists());
}

#[test]
fn one_change_to_loaded_and_unloaded_photos_is_taken_back_on_all() {
    let fixture = Fixture::new();
    let (mut app, ids, sidecars) = just_listed(&fixture);
    // The second is unreadable while the others load.
    let damaged = "<x:xmpmeta";
    app.loaded(3);
    fs::write(&sidecars[1], damaged).unwrap();
    app.until("the warning", |library| {
        library.photos()[1].sidecar_problem.clone()
    });
    app.library.mark(&ids, rate(5));
    app.until_on_disk(&sidecars[0], 5);
    app.library.undo();
    fs::write(&sidecars[1], sidecar(&THREE.replace('3', "2"))).unwrap();
    app.until_rating(ids[1], Some(2));
    app.until_on_disk(&sidecars[0], 3);
    app.library.redo();
    app.until_on_disk(&sidecars[1], 5);
    app.library.undo();
    app.until_on_disk(&sidecars[0], 3);
    app.until_on_disk(&sidecars[1], 2);
    app.until_on_disk(&sidecars[2], 0);
}

#[test]
fn undo_while_a_sidecar_is_unreadable_keeps_its_rating() {
    let fixture = Fixture::with(&["a.png"]);
    let sidecar_a = fixture.write("a.xmp", "<x:xmpmeta");
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: Duration::from_secs(3600),
        ..fixture.config()
    });
    let ids = app.loaded(1);
    app.library.mark(&ids, rate(5));
    app.library.undo();
    fs::write(&sidecar_a, sidecar(THREE)).unwrap();
    app.until_rating(ids[0], Some(3));
    assert!(app.library.shutdown());
    assert_untouched(&sidecar_a);
}

#[test]
fn a_rating_embedded_in_the_photo_is_what_undo_restores() {
    let photo = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    let photo = with_xmp(&photo, &sidecar(THREE));
    for undo_early in [true, false] {
        let fixture = Fixture::new();
        fixture.write("a.jpg", &photo);
        fixture.write("b.jpg", &photo);
        fixture.write("b.xmp", sidecar(r#"xmp:Label="Red""#));
        let gate = Gate::new();
        let mut app = fixture.open_with(LibraryConfig {
            decoder: gate.decoder(),
            ..fixture.config()
        });
        let ids = app.listed(2);
        app.until("the sidecar", |library| {
            library.photos()[1].xmp.label.clone()
        });
        app.library.mark(&ids, rate(5));
        if undo_early {
            app.library.undo();
        }
        gate.open();
        app.loaded(2);
        if undo_early {
            assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
            assert!(app.library.shutdown());
            assert!(!fixture.path("a.xmp").exists());
            let other = fs::read_to_string(fixture.path("b.xmp")).unwrap();
            assert_eq!(other, sidecar(r#"xmp:Label="Red""#));
        } else {
            app.until_on_disk(&fixture.path("a.xmp"), 5);
            app.until_on_disk(&fixture.path("b.xmp"), 5);
            app.library.undo();
            app.until_on_disk(&fixture.path("a.xmp"), 3);
            app.until_on_disk(&fixture.path("b.xmp"), 3);
        }
    }
}

#[test]
fn a_rating_does_not_wait_for_a_decoder_that_does_not_work() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open_with(LibraryConfig {
        decoder: "/does/not/exist".into(),
        ..fixture.config()
    });
    let ids = app.listed(1);
    app.library.mark(&ids, rate(5));
    app.until_on_disk(&fixture.path("a.xmp"), 5);
}

#[test]
fn undo_waits_for_a_decoder_to_say_what_was_there() {
    let photo = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    let fixture = Fixture::new();
    fixture.write("a.jpg", with_xmp(&photo, &sidecar(THREE)));
    fixture.write("b.jpg", &photo);
    let sidecars = ["a.xmp", "b.xmp"].map(|name| fixture.path(name));
    let gate = Gate::new();
    let decoder = gate.folder.path().join("not yet");
    let mut app = fixture.open_with(LibraryConfig {
        decoder: decoder.clone(),
        ..fixture.config()
    });
    let ids = app.listed(2);
    app.library.mark(&ids, rate(5));
    app.library.mark(&ids, label(Some(Label::Red)));
    for path in &sidecars {
        app.until_on_disk(path, 5);
    }
    app.until("the saves", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    let saved = sidecars.each_ref().map(|path| fs::read(path).unwrap());
    app.library.undo();
    app.library.undo();
    assert_eq!(app.library.pending_saves(), 0);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(5)));
    app.library.redo();
    app.library.redo();

    std::os::unix::fs::symlink(DECODER, &decoder).unwrap();
    app.library.refocused();
    app.loaded(2);
    app.until("the metadata", |library| {
        ids.iter()
            .all(|&id| library.metadata(id).is_some())
            .then_some(())
    });
    assert_eq!(
        sidecars.each_ref().map(|path| fs::read(path).unwrap()),
        saved
    );
    app.library.undo();
    app.library.undo();
    app.until_on_disk(&sidecars[0], 3);
    app.until_on_disk(&sidecars[1], 0);
    assert_eq!(app.photo(ids[0]).xmp.label, Some(Label::Blue));
    assert_eq!(app.photo(ids[1]).xmp.label, None);
    assert!(app.library.shutdown());
}

// Whose sidecar it is

/// A sidecar of 5 stars that belongs to a JPEG, and a RAW file beside it.
fn raw_beside_the_sidecar_of_a_jpeg() -> Fixture {
    let fixture = Fixture::with(&["A.jpg"]);
    fs::rename(fixture.path("A.jpg"), fixture.path("A.CR3")).unwrap();
    let owned = r#"photoshop:SidecarForExtension="JPG" xmp:Rating="5""#;
    fixture.write("A.xmp", sidecar(owned));
    fixture
}

#[test]
fn a_pair_file_that_arrives_or_leaves_decides_the_sidecar_again() {
    let fixture = raw_beside_the_sidecar_of_a_jpeg();
    fixture.write("A.CR3.xmp", sidecar(r#"xmp:Rating="1""#));
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    assert_eq!(app.rating(id), Some(Rating::Stars(1)));
    fs::copy(fixture.path("A.CR3"), fixture.path("A.jpg")).unwrap();
    app.until_rating(id, Some(5));
    assert_eq!(app.photo(id).sidecar.path, fixture.path("A.xmp"));
    fs::remove_file(fixture.path("A.jpg")).unwrap();
    app.until_rating(id, Some(1));
    assert_eq!(app.photo(id).sidecar.path, fixture.path("A.CR3.xmp"));
}

#[test]
fn a_rating_survives_a_pair_file_that_arrives_or_leaves() {
    let fixture = raw_beside_the_sidecar_of_a_jpeg();
    let (shared, own) = (fixture.path("A.xmp"), fixture.path("A.CR3.xmp"));
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    // Rated until the change is noticed, so that some rating is under way.
    let mut stars = 0;
    let mut rate_until = |app: &mut App, path: &Path| {
        app.until("the other sidecar", |library| {
            stars = stars % 4 + 1;
            library.mark(&[id], rate(stars));
            let photo = &library.photos()[0];
            assert_eq!(photo.xmp.rating, Some(Rating::Stars(stars)));
            (photo.sidecar.path == path && !photo.paired.is_empty() == (path == shared))
                .then_some(())
        });
        stars
    };
    fs::copy(fixture.path("A.CR3"), fixture.path("A.jpg")).unwrap();
    let last = rate_until(&mut app, &shared);
    app.until_on_disk(&shared, last);
    assert_eq!(app.rating(id), Some(Rating::Stars(last)));
    fs::remove_file(fixture.path("A.jpg")).unwrap();
    let last = rate_until(&mut app, &own);
    app.until_on_disk(&own, last);
    assert!(app.library.shutdown());
    assert_eq!(app.rating(id), Some(Rating::Stars(last)));
}

#[test]
fn a_rating_is_not_written_to_a_sidecar_that_just_changed_hands() {
    let fixture = Fixture::with(&["A.jpg"]);
    let shared = fixture.write("A.xmp", sidecar(r#"xmp:Rating="5""#));
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    let foreign = sidecar(r#"photoshop:SidecarForExtension="CR3" xmp:Rating="1""#);
    fs::write(&shared, &foreign).unwrap();
    // The folder watch waits longer than this.
    app.library.mark(&[id], rate(2));
    app.library.mark(&[id], label(Some(Label::Green)));
    app.library.mark(&[id], rate(3));
    assert!(app.library.shutdown());
    assert_eq!(fs::read_to_string(&shared).unwrap(), foreign);
    let data = parse(&fs::read(fixture.path("A.jpg.xmp")).unwrap()).unwrap();
    let expected = (Some(Rating::Stars(3)), Some(Label::Green));
    assert_eq!((data.rating, data.label), expected);
    assert!(app.library.errors().is_empty());
}

#[test]
fn a_sidecar_of_another_file_is_neither_shown_nor_changed() {
    for (names, owner) in [(&["A.jpg"][..], "CR3"), (&["A.CR3", "A.jpg"][..], "PSD")] {
        let fixture = Fixture::with(&["A.jpg"]);
        for name in names {
            fs::copy(fixture.path("A.jpg"), fixture.path(name)).ok();
        }
        let owned = format!(r#"photoshop:SidecarForExtension="{owner}" xmp:Rating="5" {CROP}"#);
        let shared = fixture.write("A.xmp", sidecar(&owned));
        fixture.photo("A.jpg", RED);
        let before = fs::read(&shared).unwrap();
        let own = fixture.path(&format!("{}.xmp", names[0]));

        let mut app = fixture.open();
        let id = app.loaded(1)[0];
        assert_eq!(app.rating(id), None);
        assert_eq!(app.photo(id).xmp.develop, None);
        assert_eq!(app.photo(id).sidecar.path, own);
        app.library.mark(&[id], rate(2));
        app.until_on_disk(&own, 2);
        assert_eq!(app.rating(id), Some(Rating::Stars(2)));
        assert!(app.library.shutdown());
        assert_eq!(fs::read(&shared).unwrap(), before);

        // The same from the start, and with a full name that says otherwise.
        let claim = r#"photoshop:SidecarForExtension="NEF" xmp:Rating="3""#;
        fs::write(&own, sidecar(claim)).unwrap();
        let mut app = fixture.open();
        let id = app.loaded(1)[0];
        assert_eq!(app.rating(id), Some(Rating::Stars(3)));
    }
}

#[test]
fn a_sidecar_naming_the_photo_or_its_pair_is_its_own() {
    for owner in ["cr3", "JPG", ""] {
        let fixture = Fixture::with(&["A.jpg"]);
        fixture.write("A.CR3", "not a photo");
        let owned = format!(r#"photoshop:SidecarForExtension="{owner}" xmp:Rating="5""#);
        fixture.write("A.xmp", sidecar(&owned));
        let mut app = fixture.open();
        let id = app.loaded(1)[0];
        assert_eq!(app.rating(id), Some(Rating::Stars(5)), "{owner}");
        assert_eq!(app.photo(id).sidecar.path, fixture.path("A.xmp"));
    }
}

#[test]
fn a_sidecar_that_changes_hands_is_let_go() {
    let fixture = Fixture::with(&["A.jpg"]);
    let shared = fixture.write("A.xmp", sidecar(r#"xmp:Rating="5""#));
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    assert_eq!(app.rating(id), Some(Rating::Stars(5)));
    let foreign = sidecar(r#"photoshop:SidecarForExtension="CR3" xmp:Rating="1""#);
    fs::write(&shared, &foreign).unwrap();
    app.until_rating(id, None);
    app.library.mark(&[id], rate(2));
    app.until_on_disk(&fixture.path("A.jpg.xmp"), 2);
    assert_eq!(fs::read_to_string(&shared).unwrap(), foreign);
}

// What is not saved yet

#[test]
fn held_ratings_count_as_not_saved() {
    let fixture = Fixture::with(&["a.jpg", "b.png"]);
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..fixture.config()
    });
    let ids = app.listed(2);
    assert_eq!(app.library.pending_saves(), 0);
    app.library.mark(&ids, rate(3));
    assert_eq!(app.library.pending_saves(), 2);
    app.library.mark(&ids[1..], rate(4));
    app.library.undo();
    app.library.undo();
    assert_eq!(app.library.pending_saves(), 0);
    app.library.redo();
    gate.open();
    app.until("the saves", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(3)));
    assert_eq!(rating_in(&fixture.path("b.xmp")), Some(Rating::Stars(3)));
}

#[test]
fn ratings_that_wait_for_the_decoder_are_saved_at_the_end() {
    let fixture = Fixture::with(&["a.jpg"]);
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..fixture.config()
    });
    let ids = app.listed(1);
    app.library.mark(&ids, rate(3));
    assert!(app.library.shutdown());
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(3)));
}

#[test]
fn ratings_that_wait_for_the_decoder_are_saved_when_the_folder_is_left() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::with(&["b.jpg"]);
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..fixture.config()
    });
    let ids = app.listed(1);
    app.library.mark(&ids, rate(3));
    app.library.open(other.folder.path().to_owned(), false);
    app.until_on_disk(&fixture.path("a.xmp"), 3);
}

#[test]
fn every_photo_with_an_unsaved_change_is_named() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    let other = Fixture::with(&["d.jpg"]);
    fixture.write("b.xmp", "<x:xmpmeta");
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..fixture.config()
    });
    let ids = app.listed(3);
    let unsaved = |library: &Library| -> Vec<_> {
        let all = library.unsaved().into_iter();
        all.map(|lost| (lost.photo, lost.change, lost.reason.is_some()))
            .collect()
    };
    app.library.mark(&ids[..2], rate(3));
    app.library.mark(&ids[1..2], label(Some(Label::Red)));
    let both = Change {
        label: Some(Some(Label::Red)),
        ..rate(3)
    };
    let waiting = [
        (fixture.path("a.jpg"), rate(3), false),
        (fixture.path("b.jpg"), both.clone(), false),
    ];
    assert_eq!(unsaved(&app.library), waiting);
    // The one that failed is still named after leaving, and what is saved not.
    app.library.open(other.folder.path().to_owned(), false);
    app.until("the results", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(3)));
    let failed = [(fixture.path("b.jpg"), both, true)];
    assert_eq!(unsaved(&app.library), failed);
    app.library.dismiss_errors();
    assert_eq!(unsaved(&app.library), []);
}

#[test]
fn a_failed_change_that_is_saved_later_is_not_lost() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    let permissions = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(fixture.folder.path(), mode).unwrap();
    };
    permissions(0o555);
    let both = Change {
        label: Some(Some(Label::Red)),
        ..rate(3)
    };
    app.library.mark(&ids, both);
    app.until("the error", |library| {
        (!library.errors().is_empty()).then_some(())
    });
    permissions(0o755);
    app.library.mark(&ids, rate(4));
    app.until("the save", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    let lost = app.library.unsaved();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost[0].change, label(Some(Label::Red)));
}

#[test]
fn a_label_that_could_not_be_removed_is_named() {
    let photo = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    let photo = with_xmp(&photo, &sidecar(THREE));
    for change in [label(None), rate(0)] {
        let fixture = Fixture::new();
        fixture.write("a.jpg", &photo);
        let mut app = fixture.open();
        let ids = app.loaded(1);
        let permissions = |mode| {
            let mode = fs::Permissions::from_mode(mode);
            fs::set_permissions(fixture.folder.path(), mode).unwrap();
        };
        permissions(0o555);
        app.library.mark(&ids, change.clone());
        app.until("the error", |library| {
            (!library.errors().is_empty()).then_some(())
        });
        permissions(0o755);
        let lost = app.library.unsaved();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].change, change);

        app.library.mark(&ids, change);
        app.until("the save", |library| {
            (library.pending_saves() == 0).then_some(())
        });
        assert_eq!(app.library.unsaved(), []);
    }
}

#[test]
fn undo_says_when_it_does_not_know_what_was_there() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    let mut app = fixture.open_with(LibraryConfig {
        decoder: "/does/not/exist".into(),
        ..fixture.config()
    });
    let ids = app.loaded(3);
    let mut undone = |ids: &[PhotoId], changes: &[Change]| {
        for change in changes {
            app.library.mark(ids, change.clone());
        }
        assert_eq!(app.library.notice(), None);
        app.library.undo();
        app.library.notice().map(str::to_owned)
    };
    let red = label(Some(Label::Red));
    let one = undone(&ids[..1], &[rate(5)]);
    let expected = "The earlier rating of “a.jpg” is not known, so the new one was kept.";
    assert_eq!(one.as_deref(), Some(expected));
    // Here it is known. The message before is gone.
    assert_eq!(undone(&ids[..1], &[rate(4)]), None);
    let many = undone(&ids, std::slice::from_ref(&red));
    let expected = "The earlier labels of 3 photos are not known, so the new ones were kept.";
    assert_eq!(many.as_deref(), Some(expected));
    app.library.redo();
    assert_eq!(app.library.notice(), None);
}

#[test]
fn undo_says_nothing_about_a_change_it_took_back() {
    let fixture = Fixture::with(&["a.jpg"]);
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..fixture.config()
    });
    let ids = app.listed(1);
    app.library.mark(&ids, rate(5));
    app.library.undo();
    assert_eq!(app.library.pending_saves(), 0);
    assert_eq!(app.library.notice(), None);
}
