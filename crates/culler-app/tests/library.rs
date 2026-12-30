mod support;
use support::*;

// Opening

#[test]
fn photos_are_listed_before_any_is_decoded() {
    let fixture = Fixture::new();
    for n in 0..200 {
        fixture.photo(&format!("{n:03}.png"), RED);
    }
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..fixture.config()
    });
    let ids = app.listed(200);
    assert!(ids.iter().all(|&id| app.library.metadata(id).is_none()));
    assert_eq!(
        app.library.image(ids[0], Size::Grid, Look::Edited),
        ImageState::Loading
    );
    assert_eq!(app.library.progress(), (0, 200));
    assert_eq!(app.library.compressed(), (0, 0));
    gate.open();
    app.loaded(200);
    assert!(ids.iter().all(|&id| app.library.metadata(id).is_some()));
    assert_eq!(app.library.compressed().0, 200);
}

#[test]
fn opening_another_folder_drops_the_first() {
    let first = Fixture::with(&["a.png", "b.png"]);
    let second = Fixture::with(&["c.png"]);
    let mut app = first.open();
    let old = app.loaded(2);
    app.grid(old[0]);
    app.library.mark(&old, rate(3));
    app.library.open(second.folder.path().to_owned(), false);
    assert!(app.library.photos().is_empty());
    assert_eq!(
        app.library.image(old[0], Size::Grid, Look::Edited),
        ImageState::Missing
    );
    let new = app.loaded(1);
    assert!(!old.contains(&new[0]), "ids start anew");
    // With the first folder's rating still in the history, redo would find it.
    app.library.mark(&new, rate(4));
    app.library.undo();
    app.library.undo();
    app.library.redo();
    assert_eq!(app.rating(new[0]), Some(Rating::Stars(4)));
    // Nothing is lost by leaving.
    app.until_on_disk(&first.path("a.xmp"), 3);
    app.until_on_disk(&first.path("b.xmp"), 3);

    app.library.open(first.folder.path().to_owned(), false);
    let again = app.loaded(2);
    assert!(
        again
            .iter()
            .all(|id| !old.contains(id) && !new.contains(id))
    );
    app.until_rating(again[0], Some(3));
}

#[test]
fn the_order_is_focused_visible_near_and_the_rest() {
    let fixture = Fixture::with(&["photo.png"]);
    // Named like RAW files, whose images do not wait for the metadata.
    for n in 0..12 {
        let name = format!("{n:02}.cr3");
        fs::copy(fixture.path("photo.png"), fixture.path(&name)).unwrap();
        fixture.write(&format!("{n:02}.xmp"), sidecar(r#"xmp:Rating="1""#));
    }
    fs::remove_file(fixture.path("photo.png")).unwrap();
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        workers: 1,
        ..fixture.config()
    });
    let ids = app.listed(12);
    let first = [ids[9], ids[7], ids[8], ids[10], ids[6]];
    let [focused, visible @ .., _, _] = &first;
    app.library
        .set_priority(Some(*focused), visible, &first[3..]);
    app.until("the sidecars", |library| {
        let mut photos = library.photos().iter();
        photos.all(|photo| photo.xmp.rating.is_some()).then_some(())
    });
    let mut is_open = false;
    app.until("all images", |library| {
        let mut is_ready = |id: &PhotoId| {
            let image = library.image(*id, Size::Grid, Look::Edited);
            matches!(image, ImageState::Ready(_))
        };
        let ready = first.map(|id| is_ready(&id));
        let count = ready.iter().take_while(|is_ready| **is_ready).count();
        assert!(!ready[count..].contains(&true), "out of order: {ready:?}");
        let others = ids.iter().filter(|id| !first.contains(id));
        let others = others.filter(|id| is_ready(id)).count();
        assert!(others == 0 || count == first.len(), "too early");
        if !std::mem::replace(&mut is_open, true) {
            gate.open();
        }
        (others == ids.len() - first.len()).then_some(())
    });
}

// Images

#[test]
fn edits_on_disk_change_the_image_and_ratings_do_not() {
    let fixture = Fixture::with(&["a.png"]);
    let sidecar_a = fixture.write("a.xmp", sidecar(r#"xmp:Rating="1""#));
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    let first = app.grid(id);

    app.library.mark(&[id], rate(2));
    app.until_on_disk(&sidecar_a, 2);
    fs::write(&sidecar_a, sidecar(r#"xmp:Rating="3" xmp:Label="Red""#)).unwrap();
    app.until_rating(id, Some(3));
    assert!(Arc::ptr_eq(&app.grid(id), &first));
    assert_eq!(app.library.compressed().0, 1);

    let edited = r#"xmp:Rating="3" crs:ProcessVersion="15.4" crs:Exposure2012="-3.00""#;
    fs::write(&sidecar_a, sidecar(edited)).unwrap();
    let darker = app.until("the edited image", |library| {
        match library.image(id, Size::Grid, Look::Edited) {
            ImageState::Ready(image) if !Arc::ptr_eq(&image, &first) => Some(image),
            // The earlier image stays until then.
            state => {
                assert!(matches!(state, ImageState::Ready(_)));
                None
            }
        }
    });
    assert!(darker.rgb[0] < first.rgb[0] / 2);
    let original = app.image(id, Size::Grid, Look::Original);
    assert!(original.rgb[0].abs_diff(first.rgb[0]) < 5);
}

#[test]
fn crop_and_orientation_apply_to_every_look_and_size() {
    let fixture = Fixture::new();
    // Stored lying, to be turned a quarter clockwise.
    let picture = RgbImage::from_fn(300, 200, |x, _| Rgb(if x < 150 { RED } else { BLUE }));
    fixture.write("a.jpg", jpeg(&picture, Some(exif(6))));
    let edits = format!(r#"{CROP} crs:ProcessVersion="15.4" crs:Exposure2012="+0.50""#);
    fixture.write("a.xmp", sidecar(&edits));
    fixture.write("b.jpg", jpeg(&picture, Some(exif(6))));
    fixture.write(
        "b.xmp",
        sidecar(&format!(r#"{edits} tiff:Orientation="1""#)),
    );
    let mut app = fixture.open();
    let ids = app.loaded(2);
    app.library.set_priority(None, &[], &ids);
    for size in [Size::Grid, Size::Large, Size::Full] {
        for look in [Look::Edited, Look::Original] {
            let image = app.image(ids[0], size, look);
            assert_eq!(shape(&image), (200, 150), "{size:?} {look:?}");
            let has_blue = image.rgb.as_chunks::<3>().0.iter().any(|p| p[2] > 150);
            assert!(!has_blue, "{size:?} {look:?}");
            // The sidecar decides over the file.
            assert_eq!(shape(&app.image(ids[1], size, look)), (150, 200));
        }
    }
    // Full images are not among them.
    assert_eq!(app.library.compressed().0, 8);
}

#[test]
fn a_small_crop_still_fills_its_size() {
    let fixture = Fixture::new();
    let picture = RgbImage::from_pixel(4000, 1000, Rgb(RED));
    fixture.write("a.jpg", jpeg(&picture, None));
    let crop = CROP.replace(r#"CropRight="0.5""#, r#"CropRight="0.2""#);
    fixture.write("a.xmp", sidecar(&crop));
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    // 800 x 1000 pixels of the photo.
    assert_eq!(app.grid(id).height, 512);
    assert_eq!(
        shape(&app.image(id, Size::Large, Look::Edited)),
        (800, 1000)
    );
}

#[test]
fn embedded_xmp_counts_where_the_sidecar_says_nothing() {
    let fixture = Fixture::new();
    let photo = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    let embedded = sidecar(&format!(r#"xmp:Rating="2" xmp:Label="Blue" {CROP}"#));
    fixture.write("a.jpg", with_xmp(&photo, &embedded));
    fixture.write("b.jpg", with_xmp(&photo, &embedded));
    fixture.write("b.xmp", sidecar(r#"xmp:Rating="4""#));
    let mut app = fixture.open();
    let ids = app.loaded(2);
    for (id, stars) in [(ids[0], 2), (ids[1], 4)] {
        assert_eq!(app.rating(id), Some(Rating::Stars(stars)));
        assert_eq!(app.photo(id).xmp.label, Some(Label::Blue));
        assert_eq!(shape(&app.grid(id)), (30, 40));
    }
    // Its crop was known in time, so the photo was never made without it.
    assert_eq!(app.library.compressed().0, 2);
}

#[test]
fn full_images_are_kept_only_near_the_focus() {
    let fixture = Fixture::with(&["a.png", "b.png", "c.png"]);
    let mut app = fixture.open();
    let ids = app.loaded(3);
    app.library.set_priority(Some(ids[0]), &[], &[ids[1]]);
    let full = app.image(ids[0], Size::Full, Look::Edited);
    app.library.set_priority(Some(ids[1]), &ids, &[ids[0]]);
    assert!(Arc::ptr_eq(
        &app.image(ids[0], Size::Full, Look::Edited),
        &full
    ));
    app.library.set_priority(Some(ids[2]), &ids, &[ids[1]]);
    assert_eq!(Arc::strong_count(&full), 1, "only the test still has it");
}

// Images kept compressed

#[test]
fn returning_to_a_folder_decodes_nothing_again() {
    let first = Fixture::with(&["a.png", "b.png", "c.png"]);
    let second = Fixture::with(&["other.png"]);
    let recorder = Recorder::new();
    let mut app = first.open_with(LibraryConfig {
        decoder: recorder.decoder(),
        ..first.config()
    });
    let ids = app.loaded(3);
    app.image(ids[1], Size::Large, Look::Edited);
    // A rating changes no image, but a crop does.
    app.library.mark(&ids[..1], rate(4));
    app.until_on_disk(&first.path("a.xmp"), 4);
    let before = ["a.png", "b.png", "c.png"].map(|name| recorder.requests(name));
    assert_eq!(before, [2, 3, 2], "the metadata and each image");
    app.library.open(second.folder.path().to_owned(), false);
    app.loaded(1);
    fs::write(first.path("c.xmp"), sidecar(CROP)).unwrap();

    app.library.open(first.folder.path().to_owned(), false);
    let ids = app.loaded(3);
    for &id in &ids {
        assert!(is_red(&app.grid(id)));
    }
    assert_eq!(shape(&app.grid(ids[2])), (30, 40));
    app.image(ids[1], Size::Large, Look::Edited);
    app.until_rating(ids[0], Some(4));
    let after = ["a.png", "b.png", "c.png"].map(|name| recorder.requests(name));
    // Only metadata, and the photo with its new crop.
    assert_eq!(after, [3, 4, 4]);
}

#[test]
fn filling_stops_at_the_limit_and_removed_images_come_back() {
    const COUNT: usize = 24;
    let names: Vec<_> = (0..COUNT).map(|n| format!("{n:02}.png")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut app = fixture.open();
    app.loaded(COUNT);
    let (count, bytes) = app.library.compressed();
    assert_eq!(count, COUNT);
    drop(app);

    let limit = bytes / 4;
    let recorder = Recorder::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: recorder.decoder(),
        compressed_limit: limit,
        // For the image on screen alone.
        memory_limit: 1,
        ..fixture.config()
    });
    let ids = app.loaded(COUNT);
    assert_eq!(app.library.compressed().0, COUNT / 4);
    // The metadata of all, what fits, and one for each worker that finds out
    // that there is no more room.
    let filled = recorder.requests(".png");
    assert!(filled <= COUNT + COUNT / 4 + 2, "{filled}");
    for _ in 0..2 {
        for &id in &ids {
            assert!(is_red(&app.grid(id)));
            assert!(app.library.compressed().1 <= limit);
        }
    }
    // Once nobody asks, nothing goes on.
    let asked = recorder.requests(".png");
    std::thread::sleep(Duration::from_millis(300));
    app.library.poll();
    assert_eq!(recorder.requests(".png"), asked);
    assert_eq!(app.library.progress(), (COUNT, COUNT));
}

// Changes in the folder

#[test]
fn a_photo_still_being_copied_loads_once_complete() {
    let fixture = Fixture::with(&["a.png", "z.png"]);
    let whole = fs::read(fixture.path("a.png")).unwrap();
    fs::remove_file(fixture.path("a.png")).unwrap();
    let mut app = fixture.open();
    let z = app.loaded(1)[0];
    fixture.write("a.png", &whole[..whole.len() / 2]);
    let ids = app.listed(2);
    assert_eq!(ids[1], z, "ids stay");
    let a = ids[0];
    app.until("the failure", |library| {
        let image = library.image(a, Size::Grid, Look::Edited);
        matches!(image, ImageState::Failed(_)).then_some(())
    });
    assert!(app.photo(a).problem.is_some());
    fixture.write("a.png", &whole);
    app.until("the image", |library| {
        let image = library.image(a, Size::Grid, Look::Edited);
        matches!(image, ImageState::Ready(_)).then_some(())
    });
    assert_eq!(app.photo(a).problem, None);
    assert!(is_red(&app.grid(a)));
    app.loaded(2);
    assert!(app.library.metadata(a).is_some());
}

#[test]
fn a_photo_that_was_shown_incomplete_is_made_again() {
    let fixture = Fixture::with(&["a.png"]);
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    assert!(is_red(&app.grid(id)));
    RgbImage::from_pixel(90, 90, Rgb(BLUE))
        .save(fixture.path("a.png"))
        .unwrap();
    app.until("the new image", |library| {
        match library.image(id, Size::Grid, Look::Edited) {
            ImageState::Ready(image) if shape(&image) == (90, 90) => Some(()),
            _ => None,
        }
    });
    app.until("the new metadata", |library| {
        (library.metadata(id)?.dimensions == (90, 90)).then_some(())
    });
}

#[test]
fn changes_in_the_folder_keep_ids_and_unsaved_ratings() {
    let fixture = Fixture::with(&["b.png", "d.png"]);
    let mut app = fixture.open();
    let ids = app.loaded(2);
    let mut stars = 0;
    for name in ["a.png", "c.png", "e.png"] {
        fixture.photo(name, BLUE);
        let count = app.library.photos().len();
        app.until("the new photo", |library| {
            // One after the other, while the scan runs.
            stars = stars % 5 + 1;
            library.mark(&ids, rate(stars));
            let photos = library.photos();
            let shown = photos.iter().filter(|photo| ids.contains(&photo.id));
            assert!(shown.clone().count() == 2);
            for photo in shown {
                assert_eq!(photo.xmp.rating, Some(Rating::Stars(stars)));
            }
            (photos.len() > count).then_some(())
        });
    }
    let names: HashMap<_, _> = app
        .library
        .photos()
        .iter()
        .map(|photo| (photo.id, photo.primary.clone()))
        .collect();
    assert_eq!(names[&ids[0]], fixture.path("b.png"));
    assert_eq!(names[&ids[1]], fixture.path("d.png"));
    app.until_on_disk(&fixture.path("b.xmp"), stars);
    app.until_on_disk(&fixture.path("d.xmp"), stars);

    fs::remove_file(fixture.path("b.png")).unwrap();
    app.listed(4);
    assert_eq!(
        app.library.image(ids[0], Size::Grid, Look::Edited),
        ImageState::Missing
    );
    fixture.photo("b.png", RED);
    app.listed(5);
    assert_eq!(app.library.photos()[1].id, ids[0]);
}

#[test]
fn a_folder_that_disappears_keeps_its_photos_and_recovers() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let sidecar_a = fixture.write("a.xmp", sidecar(r#"xmp:Rating="2""#));
    let mut app = fixture.open();
    let ids = app.loaded(2);
    app.grid(ids[0]);
    let folder = fixture.folder.path();
    let elsewhere = folder.with_extension("unplugged");
    fs::rename(folder, &elsewhere).unwrap();
    app.until("the fault", |library| {
        library.folder_fault().map(str::to_owned)
    });
    assert_eq!(app.listed(2), ids);
    app.grid(ids[0]);
    // Not in memory, so it cannot be made now.
    app.until("the failure", |library| {
        let image = library.image(ids[1], Size::Large, Look::Edited);
        matches!(image, ImageState::Failed(_)).then_some(())
    });
    assert_eq!(app.photo(ids[1]).problem, None, "the photo is fine");
    app.library.mark(&ids[..1], rate(5));
    app.until("an error", |library| {
        (!library.errors().is_empty()).then_some(())
    });
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(2)));

    fs::rename(&elsewhere, folder).unwrap();
    app.until("the folder", |library| {
        library.folder_fault().is_none().then_some(())
    });
    assert_eq!(app.listed(2), ids);
    app.image(ids[1], Size::Large, Look::Edited);
    app.library.mark(&ids[..1], rate(4));
    app.until_on_disk(&sidecar_a, 4);
}

#[test]
fn a_folder_that_is_missing_at_first_is_found_later() {
    let fixture = Fixture::with(&["a.png"]);
    let folder = fixture.folder.path();
    let elsewhere = folder.with_extension("unplugged");
    fs::rename(folder, &elsewhere).unwrap();
    let mut app = fixture.open();
    app.until("the fault", |library| {
        library.folder_fault().map(str::to_owned)
    });
    fs::rename(&elsewhere, folder).unwrap();
    app.loaded(1);
    assert_eq!(app.library.folder_fault(), None);
}

#[test]
fn a_warning_about_the_missing_folder_goes_when_it_returns() {
    // Neither photo has a sidecar, so no change of one is noticed.
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let folder = fixture.folder.path();
    let elsewhere = folder.with_extension("unplugged");
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: Duration::from_secs(3600),
        ..fixture.config()
    });
    let ids = app.loaded(2);
    fs::rename(folder, &elsewhere).unwrap();
    app.library.mark(&ids[..1], rate(5));
    app.until("the warning", |library| {
        library.photos()[0].sidecar_problem.clone()
    });
    app.until("the fault", |library| {
        library.folder_fault().map(str::to_owned)
    });
    fs::rename(&elsewhere, folder).unwrap();
    app.until("the warning to go", |library| {
        library.photos()[0].sidecar_problem.is_none().then_some(())
    });
    app.library.mark(&ids[..1], rate(4));
    app.until_on_disk(&fixture.path("a.xmp"), 4);
}

#[test]
fn sidecars_that_could_not_be_read_are_read_again_on_focus() {
    let fixture = Fixture::with(&["a.png"]);
    let sidecar_a = fixture.write("a.xmp", sidecar(r#"xmp:Rating="2""#));
    let permissions = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(&sidecar_a, mode).unwrap();
    };
    permissions(0o000);
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: Duration::from_secs(3600),
        ..fixture.config()
    });
    let id = app.loaded(1)[0];
    assert!(app.photo(id).sidecar_problem.is_some());
    permissions(0o644);
    app.library.refocused();
    app.until_rating(id, Some(2));
    assert_eq!(app.photo(id).sidecar_problem, None);
}

#[test]
fn a_warning_about_a_sidecar_that_never_existed_goes_on_focus() {
    let fixture = Fixture::with(&["a.png"]);
    let mut app = fixture.open();
    let id = app.loaded(1)[0];
    let permissions = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(fixture.folder.path(), mode).unwrap();
    };
    permissions(0o555);
    app.library.mark(&[id], rate(5));
    app.until("the warning", |library| {
        library.photos()[0].sidecar_problem.clone()
    });
    permissions(0o755);
    app.library.refocused();
    app.until("the warning to go", |library| {
        library.photos()[0].sidecar_problem.is_none().then_some(())
    });
}

// The decoder

#[test]
fn a_photo_on_which_the_decoder_fails_is_tried_once_more() {
    let fixture = Fixture::with(&["a.png"]);
    // Dies whenever this file exists, after showing that it works.
    let gate = tempfile::tempdir().unwrap();
    let (broken, tries) = (gate.path().join("broken"), gate.path().join("tries"));
    fs::write(&broken, "").unwrap();
    let decoder = gate.path().join("decoder");
    let script = format!(
        "#!/bin/sh\nif [ -e '{0}' ]; then echo >> '{1}'; head -c 18 | '{DECODER}'; head -c 1 > /dev/null; exit 1; fi\nexec '{DECODER}'\n",
        broken.display(),
        tries.display()
    );
    fs::write(&decoder, script).unwrap();
    fs::set_permissions(&decoder, fs::Permissions::from_mode(0o755)).unwrap();
    let mut app = fixture.open_with(LibraryConfig {
        decoder,
        workers: 1,
        ..fixture.config()
    });
    let id = app.loaded(1)[0];
    assert!(app.photo(id).problem.is_some());
    assert_eq!(app.library.decoder_fault(), None);
    let count = || fs::read(&tries).unwrap().len();
    let before = count();
    app.library.refocused();
    assert_eq!(app.library.progress(), (0, 1));
    app.loaded(1);
    let after = count();
    assert!(after > before);
    app.library.refocused();
    assert_eq!(app.library.progress(), (1, 1), "only once");
    assert_eq!(count(), after);

    // Another file, so another try.
    fs::remove_file(&broken).unwrap();
    fixture.photo("b.png", BLUE);
    fs::rename(fixture.path("b.png"), fixture.path("a.png")).unwrap();
    app.until("the other photo", |library| {
        library.photos()[0].problem.is_none().then_some(())
    });
    assert!(!is_red(&app.grid(id)));
}

#[test]
fn photos_that_take_much_memory_are_all_loaded() {
    let fixture = Fixture::new();
    let small = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        let path = fixture.write(name, &small);
        // The length of the file counts. This takes no space on disk.
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_len(310_000_000).unwrap();
    }
    fixture.photo("d.png", BLUE);
    let mut app = fixture.open();
    let ids = app.loaded(4);
    assert_eq!(app.library.compressed().0, 4);
    assert!(is_red(&app.image(ids[2], Size::Large, Look::Edited)));
}

#[test]
fn a_decoder_that_does_not_start_is_one_fault_of_the_app() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let gate = Gate::new();
    let decoder = gate.folder.path().join("not yet");
    let mut app = fixture.open_with(LibraryConfig {
        decoder: decoder.clone(),
        ..fixture.config()
    });
    let ids = app.listed(2);
    app.until("the fault", |library| {
        library.decoder_fault().map(str::to_owned)
    });
    app.loaded(2);
    for &id in &ids {
        assert_eq!(
            app.library.image(id, Size::Grid, Look::Edited),
            ImageState::Missing
        );
        assert_eq!(app.photo(id).problem, None);
    }
    assert!(app.library.errors().is_empty());
    std::os::unix::fs::symlink(DECODER, &decoder).unwrap();
    app.library.refocused();
    app.grid(ids[0]);
    app.loaded(2);
    assert_eq!(app.library.decoder_fault(), None);
}

#[test]
fn a_file_that_is_no_photo_has_a_problem_of_its_own() {
    let fixture = Fixture::with(&["a.png"]);
    fixture.write("b.jpg", "not a photo");
    let mut app = fixture.open();
    let ids = app.loaded(2);
    let ImageState::Failed(why) = app.library.image(ids[1], Size::Grid, Look::Edited) else {
        panic!("no failure");
    };
    assert_eq!(app.photo(ids[1]).problem, Some(why));
    assert_eq!(app.photo(ids[0]).problem, None);
    assert_eq!(app.library.decoder_fault(), None);
}

// Real photos

/// Opens copies of the real photos in `CULLER_SAMPLES`.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn real_photos_show_their_crop_orientation_and_rating() {
    let samples = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES must name a folder");
    let mut sidecars: Vec<PathBuf> = fs::read_dir(samples)
        .expect("CULLER_SAMPLES must be readable")
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "xmp"))
        .collect();
    sidecars.sort();
    let fixture = Fixture::new();
    let mut count = 0;
    for (extension, most) in [("CR3", 3), ("RAF", 1)] {
        let photos = sidecars.iter().map(|path| path.with_extension(extension));
        let photos: Vec<_> = photos.filter(|path| path.exists()).take(most).collect();
        assert!(!photos.is_empty(), "no {extension} with a sidecar");
        for photo in photos {
            for file in [photo.with_extension("xmp"), photo] {
                fs::copy(
                    &file,
                    fixture.path(file.file_name().unwrap().to_str().unwrap()),
                )
                .unwrap();
            }
            count += 1;
        }
    }

    let mut app = fixture.open();
    let ids = app.loaded(count);
    let mut cropped = 0;
    for &id in &ids {
        let photo = app.photo(id).clone();
        let data = parse(&fs::read(&photo.sidecar.path).unwrap()).unwrap();
        let rating = data.rating.unwrap_or(Rating::Stars(0));
        assert_eq!(photo.xmp.rating.unwrap_or(Rating::Stars(0)), rating);
        assert!(photo.captured.is_some());
        let crop = data.develop.as_ref().and_then(|develop| develop.crop);
        cropped += usize::from(crop.is_some());
        let geometry = culler_develop::Geometry {
            orientation: data.orientation.expect("the sidecars have one"),
            crop,
        };
        let metadata = app.library.metadata(id).unwrap();
        let (width, height) = culler_develop::output_size(metadata.dimensions, &geometry);
        let expected = f64::from(width) / f64::from(height);
        for size in [Size::Grid, Size::Large] {
            for look in [Look::Edited, Look::Original] {
                let image = app.image(id, size, look);
                let found = f64::from(image.width) / f64::from(image.height);
                assert!((found / expected - 1.0).abs() < 0.01, "{found} {expected}");
                let edge = if size == Size::Grid { 512 } else { 2560 };
                assert_eq!(image.width.max(image.height), edge.min(width.max(height)));
            }
        }
    }
    assert!(cropped > 0, "no sample has a crop");

    let photo = app.photo(ids[0]).clone();
    let stars = if photo.xmp.rating == Some(Rating::Stars(3)) {
        4
    } else {
        3
    };
    let raw = fs::read(&photo.primary).unwrap();
    app.library.mark(&ids[..1], rate(stars));
    assert!(app.library.shutdown());
    let data = parse(&fs::read(&photo.sidecar.path).unwrap()).unwrap();
    assert_eq!(data.rating, Some(Rating::Stars(stars)));
    assert_eq!(data.develop, photo.xmp.develop);
    assert!(raw == fs::read(&photo.primary).unwrap());
}
