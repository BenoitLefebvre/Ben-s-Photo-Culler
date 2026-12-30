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
    assert!(app.library.errors()[0].contains("a.xmp"));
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

// Whose sidecar it is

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
