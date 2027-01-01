//! What is left when a drive goes away, the journal cannot be written, or a
//! photo is only half done, and what the repair makes of it.

use super::*;
use crate::library::{Library, LibraryConfig};

/// The drive of `out` is pulled out at `moment` for a file with this name.
fn pull_out(desk: &Desk, moment: Moment, name: &'static str) -> Tools {
    let (from, to) = (desk.output(), desk.path().join("unplugged"));
    tools(move |now, path| {
        let is_it = path.file_name().unwrap().to_str().unwrap().contains(name);
        if now == moment && is_it && from.exists() {
            fs::rename(&from, &to).unwrap();
        }
        Ok(())
    })
}

fn plug_in(desk: &Desk) {
    fs::rename(desk.path().join("unplugged"), desk.output()).unwrap();
}

fn names(folder: &Path) -> Vec<String> {
    files(folder).into_keys().collect()
}

#[cfg(not(windows))]
// a drive that goes away is played by renaming its folder, which Windows refuses while a file in it is open
#[test]
fn what_is_left_on_a_drive_that_went_away_is_put_right_when_it_is_back() {
    let cases = [
        ("copy", Moment::Copied, ".a.cr3."),
        ("copy", Moment::BeforeName, "a.cr3"),
        ("copy", Moment::BeforeName, "a.cr3.dop"),
        ("across", Moment::Verified, ".a.xmp."),
        ("across", Moment::BeforeName, "a.cr3"),
        ("move", Moment::BeforeName, "a.cr3"),
        ("move", Moment::BeforeName, "a.cr3.dop"),
    ];
    for (work, moment, file) in cases {
        let at = format!("{work}, {moment:?} {file}");
        let desk = Desk::new(&["a", "b", "c"]);
        let before = desk.files();
        let plan = match work {
            "copy" => desk.plan(&desk.transfer(How::Copy)),
            "across" => desk.plan_across(),
            _ => desk.plan(&desk.transfer(How::Move)),
        };
        let last = Order::Rename(vec![(PhotoId(2), "z".to_owned())]);
        let other = prepare(&desk.photos[2..], &last, OnClash::Skip).plan;
        let (outcome, _) = desk.carry_out(&plan, &pull_out(&desk, moment, file));
        assert_eq!(outcome.done.len(), 0, "{at}");
        assert!(outcome.needs_repair, "{at}");
        assert!(outcome.copied.is_empty(), "{at}");
        let gone = "its folder is missing, or the drive was disconnected";
        assert!(outcome.failed[0].reason.starts_with(gone), "{at}");
        for rest in &outcome.failed[1..] {
            assert_eq!(rest.reason, super::super::run::AWAY, "{at}");
        }
        let left = leftover(&desk.journal()).expect(&at);
        assert!(!left.can_repair, "{at}");
        let text = left.lines.join(" ");
        assert!(text.contains(&*desk.output().to_string_lossy()), "{text}");
        assert!(text.contains("a.cr3"), "{text}");
        // Nothing else starts meanwhile, also not somewhere else.
        let (refused, _) = desk.carry_out(&other, &plain());
        assert_eq!(refused.done.len(), 0, "{at}");

        plug_in(&desk);
        let repaired = repair_with(&desk.journal(), &plain());
        assert!(repaired.is_over, "{at}: {repaired:?}");
        assert_eq!(repaired.lines, Vec::<String>::new(), "{at}");
        assert_eq!(files(&desk.input()), files_in(&before, "in/"), "{at}");
        assert_eq!(names(&desk.output()), Vec::<String>::new(), "{at}");
        assert!(!desk.journal().exists(), "{at}");
    }
}

fn files_in(all: &BTreeMap<String, String>, folder: &str) -> BTreeMap<String, String> {
    let inside = all
        .iter()
        .filter_map(|(path, content)| Some((path.strip_prefix(folder)?.to_owned(), content)));
    inside
        .map(|(path, content)| (path, content.clone()))
        .collect()
}

/// As on exFAT, where a name is claimed with an empty file first.
#[test]
fn an_empty_file_on_a_drive_that_went_away_is_removed_when_it_is_back() {
    let desk = Desk::new(&["a", "b"]);
    let before = desk.files();
    let plan = desk.plan(&desk.transfer(How::Move));
    let (out, away) = (desk.output(), desk.path().join("unplugged"));
    let tools = tools(move |moment, path| {
        if moment == Moment::BeforeName && path.ends_with("a.xmp") {
            fs::write(path, "").unwrap();
            fs::rename(&out, &away).unwrap();
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&plan, &tools);
    assert!(outcome.needs_repair);
    plug_in(&desk);
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(repaired.lines, Vec::<String>::new());
    assert_eq!(desk.files(), before);
}

/// Both are complete, so the move ends as it was meant to.
#[test]
fn a_move_is_finished_when_the_drive_is_back() {
    let desk = Desk::new(&["a", "b"]);
    let before = desk.files();
    let plan = desk.plan_across();
    let tools = pull_out(&desk, Moment::BeforeRemove, "a.cr3.dop");
    let (outcome, _) = desk.carry_out(&plan, &tools);
    assert!(outcome.needs_repair);
    // To undo that as a copy would be wrong once it is finished.
    assert!(outcome.copied.is_empty());
    plug_in(&desk);
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(repaired.lines, Vec::<String>::new());
    assert_eq!(names(&desk.input()), ["b.cr3", "b.cr3.dop", "b.xmp"]);
    let photo: Vec<_> = before
        .iter()
        .filter(|(path, _)| path.starts_with("in/a."))
        .map(|(path, content)| (path.replacen("in", "out", 1), content.clone()))
        .collect();
    for (path, content) in photo {
        assert_eq!(desk.files()[&path], content);
    }
}

/// The user stopped it, and the drive refuses to delete what was begun.
#[cfg(not(windows))] // there the rule of access set in the middle did not keep the open file from going
#[test]
fn a_temporary_file_that_stays_keeps_the_journal() {
    let desk = Desk::new(&["a"]);
    let plan = desk.plan(&desk.transfer(How::Copy));
    let out = desk.output();
    let tools = tools(move |moment, _| {
        if moment == Moment::Copied {
            crate::access::set_access(&out, 0o555);
            return Err(io::Error::other("failed"));
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&plan, &tools);
    crate::access::set_access(desk.output(), 0o755);
    assert_eq!(names(&desk.output()).len(), 1);
    assert!(outcome.needs_repair);
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(
        repaired.is_over && repaired.lines.is_empty(),
        "{repaired:?}"
    );
    assert_eq!(names(&desk.output()).len(), 0);
}

/// Leaves the work across drives as a crash does at `moment` for `name`: with
/// the journal and the files of that moment.
fn crash(desk: &Desk, plan: &FilePlan, moment: Moment, name: &'static str) {
    let is_it = move |now, path: &Path| now == moment && path.ends_with(name);
    assert!(crash_when(desk, plan, is_it), "{moment:?} {name}");
}

/// The same at the first moment that `is_it` fits. Returns whether there was one.
pub(super) fn crash_when(
    desk: &Desk,
    plan: &FilePlan,
    is_it: impl Fn(Moment, &Path) -> bool + Send + Sync + 'static,
) -> bool {
    let (journal, kept) = (desk.journal(), desk.path().join("support/kept"));
    let folders = [desk.input(), desk.output()];
    let saved = desk.path().join("support/saved");
    let (to, copy) = (saved.clone(), kept.clone());
    let tools = tools(move |now, path| {
        if !copy.exists() && is_it(now, path) {
            fs::copy(&journal, &copy).unwrap();
            for folder in &folders {
                let to = to.join(folder.file_name().unwrap());
                fs::create_dir_all(&to).unwrap();
                for file in fs::read_dir(folder).unwrap() {
                    let file = file.unwrap();
                    fs::hard_link(file.path(), to.join(file.file_name())).unwrap();
                }
            }
        }
        if copy.exists() {
            return Err(io::Error::other("crashed"));
        }
        Ok(())
    });
    desk.carry_out(plan, &tools);
    if !kept.exists() {
        return false;
    }
    fs::rename(kept, desk.journal()).unwrap();
    for folder in ["in", "out"] {
        fs::remove_dir_all(desk.path().join(folder)).unwrap();
        fs::rename(saved.join(folder), desk.path().join(folder)).unwrap();
    }
    true
}

#[test]
fn a_verified_copy_is_not_deleted_for_another_file_of_the_same_size() {
    let desk = Desk::new(&["a"]);
    crash(&desk, &desk.plan_across(), Moment::BeforeName, "a.xmp");
    // After a power cut the originals can be gone and the new names, too. Then
    // another card is there, with a photo of the same name and size.
    fs::write(desk.input().join("a.cr3"), "phOto a").unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    let copies = files(&desk.output());
    assert!(copies.values().any(|copy| copy == "photo a"), "{copies:?}");
    assert_eq!(repaired.lines.len(), 1, "{repaired:?}");
    assert!(repaired.lines[0].contains("a.cr3"), "{repaired:?}");
    assert!(repaired.lines[0].contains(".culler-tmp"), "{repaired:?}");
    assert_eq!(files(&desk.input())["a.cr3"], "phOto a");
}

#[test]
fn a_sidecar_made_before_the_repair_stays_with_a_photo() {
    // All copied, and the original was about to go.
    let desk = Desk::new(&["a"]);
    crash(
        &desk,
        &desk.plan_across(),
        Moment::BeforeRemove,
        "a.cr3.dop",
    );
    fs::write(desk.input().join("a.cr3.xmp"), "rating").unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(files(&desk.input()).len(), 4);
    assert_eq!(files(&desk.output()).len(), 3);
    assert!(!repaired.is_over);
    assert!(repaired.lines[0].contains("a.cr3.xmp"), "{repaired:?}");

    // At the new place, where the photo already is, but not all of its files.
    let desk = Desk::new(&["a"]);
    let plan = desk.plan(&desk.transfer(How::Move));
    crash(&desk, &plan, Moment::BeforeName, "a.cr3.dop");
    fs::write(desk.output().join("a.cr3.xmp"), "rating").unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(desk.files(), before);
    assert!(repaired.lines[0].contains("a.cr3.xmp"), "{repaired:?}");
    assert!(repaired.lines[0].contains("a.cr3.dop"), "{repaired:?}");
    // With the folders, as the names are the same.
    let way_out = format!(
        "It is for the photo that is now {} (before: {}). Move it away, choose Repair, and put it \
         back when that is done, as {2}. If {2} is there by then, keep the one you want.",
        desk.output().join("a.cr3").display(),
        desk.input().join("a.cr3").display(),
        desk.input().join("a.cr3.xmp").display()
    );
    assert!(repaired.lines[0].contains(&way_out), "{repaired:?}");
    // The note stays, so the repair goes on once the user has dealt with it.
    assert!(!repaired.is_over);
    assert!(desk.journal().exists());
    fs::remove_file(desk.output().join("a.cr3.xmp")).unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(repaired.is_over && repaired.lines.is_empty());
    assert_eq!(files(&desk.input()).len(), 3);
    assert_eq!(names(&desk.output()), Vec::<String>::new());
}

/// The names in a ring are all in use, so a sidecar there is mostly that of
/// another photo.
#[test]
fn the_sidecar_of_another_photo_is_not_taken_for_a_new_one() {
    let desk = Desk::new(&["a", "b", "c"]);
    let before = desk.files();
    let plan = desk.plan(&desk.rename(&["b", "c", "a"]));
    cut_off(&desk, &plan, "in/c.cr3");
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(repaired.lines, Vec::<String>::new());
    assert_eq!(desk.files(), before);
}

#[test]
fn originals_that_went_in_part_are_named_and_the_repair_ends_the_move() {
    let desk = Desk::new(&["a", "b"]);
    let before = files(&desk.input());
    let plan = desk.plan_across();
    let sidecar = desk.input().join("a.xmp");
    let tools = failing(Moment::BeforeRemove, "in/a.xmp", ErrorKind::Other);
    let (outcome, moves) = desk.carry_out(&plan, &tools);
    assert_eq!(
        names(&desk.input()),
        ["a.xmp", "b.cr3", "b.cr3.dop", "b.xmp"]
    );
    // The photo is at the new place, and the ratings go there.
    assert_eq!(
        moves[0].1.as_ref().unwrap().primary,
        desk.output().join("a.cr3")
    );
    assert!(outcome.needs_repair);
    assert!(outcome.copied.is_empty());
    let reason = &outcome.failed[0].reason;
    assert!(reason.contains("a.xmp"), "{reason}");
    assert!(
        reason.contains(&*desk.input().to_string_lossy()),
        "{reason}"
    );
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(repaired.lines, Vec::<String>::new());
    assert!(!sidecar.exists());
    for (name, content) in before.iter().filter(|(name, _)| name.starts_with("a.")) {
        assert_eq!(files(&desk.output())[name], *content);
    }
}

#[test]
fn work_cut_off_between_two_photos_is_told() {
    let desk = Desk::new(&["a", "b", "c"]);
    let plan = desk.plan(&desk.transfer(How::Copy));
    crash(&desk, &plan, Moment::Noted, "work.journal");
    let started = leftover(&desk.journal()).unwrap();
    assert!(started.is_whole);
    assert!(started.lines[0].contains("before the first"), "{started:?}");
    forget_leftover(&desk.journal());

    let desk = Desk::new(&["a", "b", "c"]);
    let (journal, kept) = (desk.journal(), desk.path().join("support/kept"));
    let copy = kept.clone();
    let tools = tools(move |moment, path| {
        if moment == Moment::Step && path.ends_with("b.xmp") && !copy.exists() {
            let text = fs::read_to_string(&journal).unwrap();
            // Without the line about the second photo.
            let lines: Vec<&str> = text.lines().collect();
            let text = lines[..lines.len() - 1].join("\n") + "\n";
            fs::write(&copy, text).unwrap();
        }
        Ok(())
    });
    desk.carry_out(&plan_of(&desk), &tools);
    fs::rename(&kept, desk.journal()).unwrap();
    let left = leftover(&desk.journal()).unwrap();
    assert!(left.is_whole && !left.can_repair, "{left:?}");
    assert_eq!(left.lines.len(), 1);
    assert!(left.lines[0].contains("1 of 3 photos"), "{left:?}");
    // It is in nobody's way.
    let (outcome, _) = desk.carry_out(&desk.plan(&desk.rename(&["x", "y", "z"])), &plain());
    assert_eq!(outcome.failed, []);
    assert_eq!(leftover(&desk.journal()), None);
}

fn plan_of(desk: &Desk) -> FilePlan {
    desk.plan(&desk.transfer(How::Copy))
}

#[test]
fn a_journal_that_cannot_be_read_is_put_aside() {
    let desk = Desk::new(&["a"]);
    let folder = desk.journal().parent().unwrap().to_owned();
    fs::create_dir_all(&folder).unwrap();
    for text in ["nonsense 1\n", "nonsense 2\n"] {
        fs::write(desk.journal(), text).unwrap();
        assert!(leftover(&desk.journal()).is_some());
        forget_leftover(&desk.journal());
        assert!(!desk.journal().exists());
    }
    let kept = fs::read_dir(&folder).unwrap();
    let mut kept: Vec<String> = kept
        .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept, ["nonsense 1\n", "nonsense 2\n"]);
}

/// Every write and every flush of the journal in turn.
#[test]
fn a_journal_that_cannot_be_written_ends_the_work_with_all_photos_whole() {
    for work in ["rename", "chain", "copy", "across", "trash"] {
        for failing in 0.. {
            let at = format!("{work}, {failing}");
            let desk = Desk::new(&["a", "b", "c"]);
            let plan = match work {
                "rename" => desk.plan(&desk.rename(&["x", "y", "z"])),
                "chain" => desk.plan(&desk.rename(&["b", "c", "d"])),
                "copy" => plan_of(&desk),
                "across" => desk.plan_across(),
                _ => desk.plan(&Order::Trash),
            };
            let journal = desk.journal();
            let count = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&count);
            let tools = tools(move |moment, path| {
                let is_journal = path == journal || path == journal.parent().unwrap();
                let is_note = matches!(moment, Moment::Noting | Moment::Flush) && is_journal;
                if is_note && counted.fetch_add(1, Ordering::Relaxed) == failing {
                    return Err(ErrorKind::StorageFull.into());
                }
                Ok(())
            });
            let (outcome, _) = desk.carry_out(&plan, &tools);
            assert_eq!(outcome.done.len() + outcome.failed.len(), 3, "{at}");
            assert!(!outcome.needs_repair, "{at}");
            assert!(!desk.journal().exists(), "{at}");
            for failed in &outcome.failed {
                assert_eq!(failed.reason, super::super::run::NO_JOURNAL, "{at}");
            }
            let now = desk.files();
            for name in ["a", "b", "c"] {
                let bases = now.iter().filter(|(_, c)| **c == format!("photo {name}"));
                let bases: Vec<&str> = bases.filter_map(|(p, _)| p.strip_suffix(".cr3")).collect();
                assert!(!bases.is_empty(), "{at}");
                for base in bases {
                    assert_eq!(now[&format!("{base}.xmp")], format!("sidecar of {name}"));
                    assert_eq!(now[&format!("{base}.cr3.dop")], format!("dop {name}"));
                }
            }
            assert!(!now.keys().any(|path| path.contains(".culler-tmp")), "{at}");
            if count.load(Ordering::Relaxed) <= failing {
                assert_eq!(outcome.done.len(), 3, "{at}");
                break;
            }
        }
    }
}

#[test]
fn a_journal_is_readable_after_a_write_that_failed() {
    let desk = Desk::new(&["a", "b", "c", "d"]);
    let plan = desk.plan(&desk.rename(&["b", "c", "d", "e"]));
    let count = AtomicUsize::new(0);
    // The third line, after the kind of work and the lot, is that a unit was
    // passed over.
    let journal = desk.journal();
    let kept = desk.path().join("support/kept");
    let copy = kept.clone();
    let tools = tools(move |moment, path| {
        if moment == Moment::Noting && count.fetch_add(1, Ordering::Relaxed) == 2 {
            return Err(ErrorKind::StorageFull.into());
        }
        if moment == Moment::Noted && count.load(Ordering::Relaxed) > 3 {
            fs::copy(&journal, &copy).unwrap();
        }
        if moment == Moment::BeforeName && path.ends_with("in/e.cr3") {
            return Err(io::Error::other("failed"));
        }
        Ok(())
    });
    desk.carry_out(&plan, &tools);
    let text = fs::read_to_string(&kept).unwrap();
    assert!(!text.contains('\0'), "{text:?}");
    fs::rename(&kept, desk.journal()).unwrap();
    let left = leftover(&desk.journal());
    assert!(left.is_none_or(|left| left.is_whole));
}

#[test]
fn the_journal_is_flushed_before_the_first_step_and_before_a_copy_gets_its_name() {
    let desk = Desk::new(&["a"]);
    for plan in [plan_of(&desk), desk.plan(&desk.rename(&["n"]))] {
        let is_copy = plan.work == Work::Copy;
        let journal = desk.journal();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let moments = Arc::clone(&seen);
        let tools = tools(move |moment, path| {
            let is_note = moment == Moment::Flush && path == journal;
            if is_note || matches!(moment, Moment::Step | Moment::BeforeName) {
                moments.lock().unwrap().push(moment);
            }
            Ok(())
        });
        let (outcome, _) = desk.carry_out(&plan, &tools);
        assert_eq!(outcome.failed, []);
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0], Moment::Flush);
        let name = seen.iter().position(|m| *m == Moment::BeforeName).unwrap();
        let flushes = seen[..name].iter().filter(|m| **m == Moment::Flush);
        assert_eq!(flushes.count(), if is_copy { 2 } else { 1 });
    }
}

/// Photos that take over each other's names, the last that of the first.
fn ring(desk: &Desk, count: u32) -> (Vec<Photo>, Order) {
    let name = |id: u32| format!("photo-{id}");
    let photos = (0..count).map(|id| make(&desk.input(), id, &name(id)));
    let photos: Vec<Photo> = photos.collect();
    let names = (0..count).map(|id| (PhotoId(id), name((id + 1) % count)));
    (photos, Order::Rename(names.collect()))
}

#[test]
fn a_long_ring_reports_how_far_it_is() {
    let desk = Desk::new(&[]);
    let (photos, order) = ring(&desk, 100);
    let plan = prepare(&photos, &order, OnClash::Skip).plan;
    assert_eq!(plan.units.len(), 1);
    let steps = plan.units[0].steps.len();
    let (mover, _) = mover();
    let stop = AtomicBool::new(false);
    let tools = plain();
    let told = std::cell::RefCell::new(Vec::new());
    let tell = |event| {
        if let FileEvent::Together { done, all } = event {
            told.borrow_mut().push((done, all));
        }
    };
    let mut settle = |mover| {
        Some(Settled {
            photos: Vec::new(),
            rejected: HashMap::new(),
            mover,
        })
    };
    let mut runner = Runner::new(plan.work, &tools, &stop, &mut settle, &tell);
    runner.mover = Some(mover);
    runner.photos = photos.iter().map(|p| (p.id, p.clone())).collect();
    runner.carry_out(&plan, &desk.journal());
    assert_eq!(runner.outcome.failed, []);
    let told = told.into_inner();
    assert_eq!(told[0], (0, steps));
    assert!(told.len() > 3 && told.is_sorted(), "{told:?}");
}

/// Prints how long it takes to carry out a ring, beside separate renames.
#[test]
#[ignore = "only measures"]
fn rings_take() {
    for count in [750, 1_500, 3_000, 6_000] {
        let desk = Desk::new(&[]);
        let (photos, order) = ring(&desk, count);
        let start = SystemTime::now();
        let plan = prepare(&photos, &order, OnClash::Skip).plan;
        let planned = start.elapsed().unwrap();
        let start = SystemTime::now();
        let (outcome, _) = carry_out(&plan, &photos, &desk.journal(), &plain());
        println!(
            "ring of {count}: plan {planned:?}, renamed {:?}",
            start.elapsed().unwrap()
        );
        assert_eq!(outcome.failed, []);

        let desk = Desk::new(&[]);
        let (photos, _) = ring(&desk, count);
        let names = (0..count).map(|id| (PhotoId(id), format!("new-{id}")));
        let order = Order::Rename(names.collect());
        let plan = prepare(&photos, &order, OnClash::Skip).plan;
        let start = SystemTime::now();
        carry_out(&plan, &photos, &desk.journal(), &plain());
        println!("{count} separate: renamed {:?}", start.elapsed().unwrap());
    }
}

/// The drive goes away only while the needless copies are put in the Trash.
#[test]
fn copies_that_nobody_can_look_for_keep_the_journal() {
    let desk = Desk::new(&["a"]);
    let (out, away) = (desk.output(), desk.path().join("unplugged"));
    let tools = Tools {
        trash: Box::new(move |_| {
            fs::rename(&out, &away).unwrap();
            Err("It is gone.".into())
        }),
        ..failing(Moment::BeforeName, "out/a.cr3", ErrorKind::Other)
    };
    let (outcome, _) = desk.carry_out(&plan_of(&desk), &tools);
    assert!(outcome.needs_repair);
    plug_in(&desk);
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(
        repaired.is_over && repaired.lines.is_empty(),
        "{repaired:?}"
    );
    assert_eq!(names(&desk.output()), Vec::<String>::new());
    assert_eq!(names(&desk.input()).len(), 3);
}

/// A program that is being started has this app's open files for a moment, and
/// with them the lock of the journal.
#[test]
fn a_journal_that_is_locked_for_a_moment_is_found() {
    let desk = Desk::new(&["a", "b"]);
    let before = files(&desk.input());
    let plan = plan_of(&desk);
    crash(&desk, &plan, Moment::BeforeName, "out/a.cr3");
    let locked = || {
        let file = fs::File::open(desk.journal()).unwrap();
        crate::platform::file::try_lock(&file).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(file);
        })
    };
    let holder = locked();
    let left = leftover(&desk.journal());
    holder.join().unwrap();
    assert!(left.is_some_and(|left| !left.is_whole));

    // New work does not take its place, whenever the lock goes.
    let holder = locked();
    let (outcome, _) = desk.carry_out(&plan, &plain());
    holder.join().unwrap();
    assert!(outcome.done.is_empty(), "{outcome:?}");
    assert!(leftover(&desk.journal()).is_some_and(|left| !left.is_whole));

    let holder = locked();
    assert!(repair_with(&desk.journal(), &plain()).is_over);
    holder.join().unwrap();
    assert_eq!(files(&desk.input()), before);
    assert_eq!(names(&desk.output()), Vec::<String>::new());
}

/// Nothing is known about a drive that is away, but some files were on it.
#[test]
fn originals_on_a_drive_that_goes_away_in_the_middle_are_named() {
    let desk = Desk::new(&["a"]);
    let (input, away) = (desk.input(), desk.path().join("unplugged"));
    let tools = tools(move |moment, path| {
        if moment == Moment::BeforeRemove && path.ends_with("in/a.xmp") {
            fs::rename(&input, &away).unwrap();
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&desk.plan_across(), &tools);
    let reason = &outcome.failed[0].reason;
    assert!(reason.contains("Still in"), "{reason}");
    assert!(reason.contains("a.xmp"), "{reason}");
    // These had gone before.
    assert!(!reason.contains("a.cr3"), "{reason}");
    assert!(outcome.needs_repair);
}

/// Another program removes the last of them.
#[test]
fn originals_that_somebody_else_removes_leave_no_empty_list() {
    let desk = Desk::new(&["a"]);
    let sidecar = desk.input().join("a.xmp");
    let tools = tools(move |moment, path| {
        if moment == Moment::BeforeRemove && path.ends_with("in/a.xmp") {
            fs::remove_file(&sidecar).unwrap();
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&desk.plan_across(), &tools);
    let reason = &outcome.failed[0].reason;
    assert!(!reason.contains("Still in"), "{reason}");
    assert!(repair_with(&desk.journal(), &plain()).is_over);
    assert_eq!(names(&desk.input()), Vec::<String>::new());
    assert_eq!(files(&desk.output()).len(), 3);
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
/// The drive lists the old name in another form of accents than the new name,
/// which the user has typed and with which the empty file was made.
#[test]
#[ignore = "attaches a disk image"]
fn a_claim_with_accents_does_not_block_the_repair_on_exfat() {
    for forms in [["\u{e9}", "e\u{301}"], ["e\u{301}", "\u{e9}"]] {
        let [typed, listed] = forms;
        let drive = drive::Drive::new("ExFAT", 16);
        let folder = tempfile::tempdir_in(drive.path()).unwrap();
        let mut desk = Desk::within(folder, &[listed, "x"]);
        desk.photos[0] = photo(0, &desk.input().join(format!("{listed}.cr3")));
        let plan = desk.plan(&desk.rename(&["y", typed]));
        let claim = format!("in/{typed}.xmp");
        cut_off(&desk, &plan, Box::leak(claim.clone().into_boxed_str()));
        // The first photo has its new name, and nothing has happened to the second.
        let before = desk.files();
        fs::File::create_new(desk.path().join(claim)).unwrap();
        let repaired = repair_with(&desk.journal(), &plain());
        assert!(
            repaired.is_over && repaired.lines.is_empty(),
            "{repaired:?}"
        );
        assert_eq!(desk.files(), before);
    }
}

/// A lot of two in which the main file of the first was replaced by another one
/// after its sidecar had moved, so that nobody can tell what happened.
pub(super) fn with_an_unclear_photo() -> Desk {
    let desk = Desk::new(&["a", "b"]);
    let plan = desk.plan(&desk.transfer(How::Move));
    cut_off(&desk, &plan, "out/b.xmp");
    fs::write(desk.output().join("a.cr3"), "something else").unwrap();
    desk
}

#[test]
fn photos_that_are_fine_leave_the_note() {
    let desk = with_an_unclear_photo();
    let first = repair_with(&desk.journal(), &plain());
    assert_eq!(first.lines.len(), 1, "{first:?}");
    assert!(first.lines[0].starts_with("a.cr3 "), "{first:?}");
    // A label, and much later the user moves it.
    let sidecar = desk.input().join("b.xmp");
    fs::write(&sidecar, "sidecar of b with a label").unwrap();
    assert_eq!(repair_with(&desk.journal(), &plain()), first);
    fs::remove_file(sidecar).unwrap();
    assert_eq!(repair_with(&desk.journal(), &plain()), first);
    let left = leftover(&desk.journal()).unwrap();
    assert!(
        !left.lines.iter().any(|line| line.contains("b.cr3")),
        "{left:?}"
    );

    // As soon as the user has put it right, it is over.
    fs::write(desk.output().join("a.cr3"), "photo a").unwrap();
    assert!(repair_with(&desk.journal(), &plain()).is_over);
    assert!(!desk.journal().exists());
}

/// They are judged together, as one gets the name of the other.
#[test]
fn a_photo_that_shares_a_name_stays_in_the_note_but_is_not_named() {
    let desk = Desk::new(&["a", "bb", "c"]);
    // `bb` goes first, then `a` takes its name.
    let plan = desk.plan(&desk.rename(&["bb", "x", "y"]));
    cut_off(&desk, &plan, "in/y.xmp");
    // The first one is at both places now.
    fs::write(desk.input().join("a.cr3"), "something else").unwrap();
    let first = repair_with(&desk.journal(), &plain());
    assert_eq!(first.lines.len(), 1, "{first:?}");
    assert!(first.lines[0].starts_with("a.cr3 "), "{first:?}");
    for (name, text) in [
        ("x.xmp", "sidecar of bb with a label"),
        ("c.xmp", "a long label"),
    ] {
        assert!(desk.input().join(name).exists());
        fs::write(desk.input().join(name), text).unwrap();
        assert_eq!(repair_with(&desk.journal(), &plain()), first, "{name}");
    }
    let text = fs::read_to_string(desk.journal()).unwrap();
    let lines = text.lines().count();
    repair_with(&desk.journal(), &plain());
    let text = fs::read_to_string(desk.journal()).unwrap();
    assert_eq!(text.lines().count(), lines, "nothing new to note");
    // The other one is still where it was put.
    assert_eq!(
        fs::read_to_string(desk.input().join("x.cr3")).unwrap(),
        "photo bb"
    );
}

/// What was held is saved after the repair, and that must not be in the way of
/// the next one.
#[test]
fn a_rating_saved_after_a_repair_that_failed_goes_back_with_the_photo() {
    for has_sidecar in [true, false] {
        let mut desk = Desk::new(&["a"]);
        if !has_sidecar {
            fs::remove_file(desk.input().join("a.xmp")).unwrap();
            desk.photos[0] = photo(0, &desk.input().join("a.cr3"));
        }
        // The sidecar and the main file have moved, and only the last not.
        let plan = desk.plan(&desk.transfer(How::Move));
        cut_off(&desk, &plan, "out/a.cr3.dop");
        assert!(desk.output().join("a.cr3").exists());
        let failing = failing(Moment::Step, "out/a.cr3", ErrorKind::Other);
        let repaired = repair_with(&desk.journal(), &failing);
        assert!(!repaired.is_over);
        fs::write(desk.output().join("a.xmp"), "a rating, much longer").unwrap();
        // It fails once more, with that rating there.
        let again = repair_with(&desk.journal(), &failing);
        let problem = |repaired: &Repaired| {
            assert!(!repaired.is_over);
            let (problem, places) = repaired.lines[0].split_once(" Its files: ").unwrap();
            (problem.to_owned(), places.to_owned())
        };
        assert_eq!(problem(&again).0, problem(&repaired).0);
        let new = desk.output().join("a.xmp").display().to_string();
        assert!(problem(&again).1.contains(&new), "{again:?}");
        let repaired = repair_with(&desk.journal(), &plain());
        assert!(repaired.is_over, "{has_sidecar}: {repaired:?}");
        assert_eq!(names(&desk.output()), Vec::<String>::new());
        assert_eq!(names(&desk.input()), ["a.cr3", "a.cr3.dop", "a.xmp"]);
        let sidecar = fs::read_to_string(desk.input().join("a.xmp")).unwrap();
        assert_eq!(sidecar, "a rating, much longer");
    }
}

/// It can be that of the other photo.
#[test]
fn a_new_sidecar_that_two_photos_can_own_stays() {
    let mut desk = Desk::new(&["a"]);
    fs::remove_file(desk.input().join("a.xmp")).unwrap();
    desk.photos[0] = photo(0, &desk.input().join("a.cr3"));
    let plan = desk.plan(&desk.transfer(How::Move));
    cut_off(&desk, &plan, "out/a.cr3.dop");
    let failing = failing(Moment::Step, "out/a.cr3", ErrorKind::Other);
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    fs::write(desk.output().join("a.xmp"), "a rating").unwrap();
    fs::write(desk.output().join("a.psd"), "another photo").unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(
        repaired.lines[0].contains("a.xmp was written after"),
        "{repaired:?}"
    );
    assert_eq!(desk.files(), before);
}

/// The drive goes away in the middle of a copy, and the photo is rated meanwhile.
#[test]
fn a_rating_at_the_old_place_does_not_stop_the_repair_of_a_copy() {
    for sidecar in ["a.xmp", "a.cr3.xmp"] {
        let desk = Desk::new(&["a"]);
        crash(&desk, &desk.plan_across(), Moment::BeforeName, "out/a.cr3");
        let away = desk.path().join("unplugged");
        fs::rename(desk.output(), &away).unwrap();
        assert!(!repair_with(&desk.journal(), &plain()).is_over);
        fs::write(desk.input().join(sidecar), "a rating, much longer").unwrap();
        fs::rename(&away, desk.output()).unwrap();
        let repaired = repair_with(&desk.journal(), &plain());
        assert!(repaired.is_over, "{sidecar}: {repaired:?}");
        assert_eq!(names(&desk.output()), Vec::<String>::new());
        assert_eq!(files(&desk.input())[sidecar], "a rating, much longer");
        assert_eq!(files(&desk.input())["a.cr3"], "photo a");
    }
}

/// The copy has been rated since. The two are different then, and both stay.
#[test]
fn a_rating_of_a_copy_whose_original_is_still_there_is_not_blamed() {
    let desk = Desk::new(&["a"]);
    crash(&desk, &desk.plan_across(), Moment::BeforeRemove, "in/a.cr3");
    let failing = failing(Moment::BeforeRemove, "in/a", ErrorKind::Other);
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    let sidecar = desk.output().join("a.xmp");
    fs::remove_file(&sidecar).unwrap();
    fs::write(&sidecar, "a rating, much longer").unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(
        repaired.lines[0].contains("the original is still there"),
        "{repaired:?}"
    );
    assert_eq!(desk.files(), before);
}

/// Only with the other photo in its place is it certain that the empty file is
/// no photo.
#[test]
fn a_name_that_is_only_claimed_is_freed_after_a_change_of_the_other_photo() {
    let desk = Desk::new(&["a", "bb"]);
    let plan = desk.plan(&desk.rename(&["bb", "x"]));
    cut_off(&desk, &plan, "in/bb.cr3");
    fs::File::create_new(desk.input().join("bb.cr3")).unwrap();
    let failing = failing(Moment::Step, "in/bb.cr3", ErrorKind::Other);
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    fs::write(desk.input().join("x.cr3.dop"), "dop bb, and more").unwrap();
    // It is still known where that one is, however often this fails.
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(repaired.is_over, "{repaired:?}");
    let expected = ["a.cr3", "a.cr3.dop", "a.xmp", "x.cr3", "x.cr3.dop", "x.xmp"];
    assert_eq!(names(&desk.input()), expected);
}

/// The user has deleted the copy but not what was rated with it.
#[test]
fn a_rated_copy_is_not_put_in_the_trash() {
    let desk = Desk::new(&["a"]);
    crash(
        &desk,
        &desk.plan_across(),
        Moment::BeforeRemove,
        "a.cr3.dop",
    );
    let failing = failing(Moment::BeforeRemove, "in/a", ErrorKind::Other);
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    fs::write(desk.output().join("a.xmp"), "a rating, much longer").unwrap();
    fs::remove_file(desk.output().join("a.cr3")).unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over, "{repaired:?}");
    assert_eq!(desk.files(), before);
}

/// The drive goes away while a photo is copied to it, its sidecar is copied by
/// then, and the photo is rated.
#[cfg(not(windows))]
// a drive that goes away is played by renaming its folder, which Windows refuses while a file in it is open
#[test]
fn a_rating_during_a_copy_that_the_drive_cut_off_blames_nothing() {
    let cases = [
        (Moment::Copied, ".a.cr3."),
        (Moment::Verified, ".a.cr3.dop."),
        // All copies are complete.
        (Moment::BeforeName, "a.xmp"),
    ];
    for how in [Work::Copy, Work::CopyThenRemove] {
        for (moment, file) in cases {
            // The second is as long as before.
            for rating in ["a rating, much longer", "rating of a!"] {
                let at = format!("{how:?} {moment:?} {file} {rating}");
                let desk = Desk::new(&["a"]);
                let plan = FilePlan {
                    work: how,
                    ..desk.plan_across()
                };
                let (outcome, _) = desk.carry_out(&plan, &pull_out(&desk, moment, file));
                assert!(outcome.needs_repair, "{at}");
                fs::write(desk.input().join("a.xmp"), rating).unwrap();
                let before = files(&desk.input());
                plug_in(&desk);
                let temporary = names(&desk.output());
                let is_it = |name: &String| name.starts_with(".a.xmp.");
                assert!(temporary.iter().any(is_it), "{at}: {temporary:?}");
                let repaired = repair_with(&desk.journal(), &plain());
                assert!(repaired.is_over, "{at}: {repaired:?}");
                assert_eq!(repaired.lines, Vec::<String>::new(), "{at}");
                assert_eq!(files(&desk.input()), before, "{at}");
                assert_eq!(names(&desk.output()), Vec::<String>::new(), "{at}");
            }
        }
    }
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
#[ignore = "attaches disk images"]
fn a_rating_during_a_copy_to_a_drive_that_is_unplugged_blames_nothing() {
    for moment in [Moment::Copied, Moment::BeforeName] {
        let drive = Arc::new(Mutex::new(drive::Drive::new("ExFAT", 16)));
        let out = drive.lock().unwrap().path().join("out");
        fs::create_dir(&out).unwrap();
        let desk = Desk::new(&["a"]);
        let order = Order::Transfer {
            to: out.clone(),
            how: How::Move,
        };
        let plan = desk.plan(&order);
        assert_eq!(plan.work, Work::CopyThenRemove);
        let unplugged = Arc::clone(&drive);
        let is_out = AtomicBool::new(false);
        let tools = tools(move |now, path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let is_it = name.starts_with(".a.cr3.") || now == Moment::BeforeName;
            if now == moment && is_it && !is_out.swap(true, Ordering::SeqCst) {
                unplugged.lock().unwrap().detach();
            }
            Ok(())
        });
        let (outcome, _) = desk.carry_out(&plan, &tools);
        assert!(outcome.needs_repair, "{moment:?}: {:?}", outcome.failed);
        fs::write(desk.input().join("a.xmp"), "a rating, much longer").unwrap();
        let before = files(&desk.input());
        assert!(!repair_with(&desk.journal(), &plain()).is_over);
        drive.lock().unwrap().attach(false);
        assert!(names(&out).iter().any(|name| name.starts_with(".a.xmp.")));
        let repaired = repair_with(&desk.journal(), &plain());
        assert!(repaired.is_over, "{moment:?}: {repaired:?}");
        assert_eq!(repaired.lines, Vec::<String>::new());
        assert_eq!(files(&desk.input()), before);
        assert_eq!(names(&out), Vec::<String>::new());
    }
}

/// The same on Windows, with a virtual disk that is taken away while the app
/// has files open on it. Does nothing unless the tests with such a disk are
/// asked for, see `vdisk`.
#[cfg(windows)]
#[test]
fn a_move_to_a_drive_that_is_pulled_out_loses_nothing_and_is_repaired() {
    for moment in [Moment::Copied, Moment::BeforeName] {
        let Some(drive) = vdisk::Drive::new(64) else {
            return;
        };
        let drive = Arc::new(Mutex::new(drive));
        let out = drive.lock().unwrap().path().join("out");
        fs::create_dir(&out).unwrap();
        let desk = Desk::new(&["a"]);
        let order = Order::Transfer {
            to: out.clone(),
            how: How::Move,
        };
        let plan = desk.plan(&order);
        assert_eq!(plan.work, Work::CopyThenRemove);
        let before = files(&desk.input());
        let unplugged = Arc::clone(&drive);
        let is_out = AtomicBool::new(false);
        let tools = tools(move |now, path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let is_it = name.starts_with(".a.cr3.") || now == Moment::BeforeName;
            if now == moment && is_it && !is_out.swap(true, Ordering::SeqCst) {
                unplugged.lock().unwrap().detach();
            }
            Ok(())
        });
        let (outcome, _) = desk.carry_out(&plan, &tools);
        assert_eq!(outcome.done.len(), 0, "{moment:?}");
        assert!(outcome.needs_repair, "{moment:?}: {:?}", outcome.failed);
        // Every original is where it was, untouched.
        assert_eq!(files(&desk.input()), before, "{moment:?}");
        assert!(!repair_with(&desk.journal(), &plain()).is_over);
        assert_eq!(files(&desk.input()), before, "{moment:?}");
        // The drive is back.
        drive.lock().unwrap().attach();
        let repaired = repair_with(&desk.journal(), &plain());
        assert!(repaired.is_over, "{moment:?}: {repaired:?}");
        assert_eq!(repaired.lines, Vec::<String>::new());
        assert_eq!(files(&desk.input()), before, "{moment:?}");
        assert_eq!(names(&out), Vec::<String>::new());
    }
}

/// The photos are on the drive that is pulled out, and go to the computer.
#[cfg(windows)]
#[test]
fn a_move_from_a_drive_that_is_pulled_out_loses_nothing_and_is_repaired() {
    for moment in [Moment::Copied, Moment::BeforeName] {
        let Some(drive) = vdisk::Drive::new(64) else {
            return;
        };
        let shoot = drive.path().join("shoot");
        fs::create_dir(&shoot).unwrap();
        fs::create_dir(shoot.join("in")).unwrap();
        let photos = vec![make(&shoot.join("in"), 0, "a")];
        let before = files(&shoot);
        assert_eq!(before.len(), 3);
        let here = tempfile::tempdir().unwrap();
        let (out, journal) = (here.path().join("out"), here.path().join("journal"));
        fs::create_dir(&out).unwrap();
        let order = Order::Transfer {
            to: out.clone(),
            how: How::Move,
        };
        let prepared = prepare(&photos, &order, OnClash::Skip);
        assert_eq!(prepared.problem, None);
        let plan = prepared.plan;
        assert_eq!(plan.work, Work::CopyThenRemove);
        let drive = Arc::new(Mutex::new(drive));
        let unplugged = Arc::clone(&drive);
        let is_out = AtomicBool::new(false);
        let tools = tools(move |now, path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let is_it = name.starts_with(".a.cr3.") || now == Moment::BeforeName;
            if now == moment && is_it && !is_out.swap(true, Ordering::SeqCst) {
                unplugged.lock().unwrap().detach();
            }
            Ok(())
        });
        let (outcome, _) = carry_out(&plan, &photos, &journal, &tools);
        assert_eq!(outcome.done.len(), 0, "{moment:?}");
        assert!(!outcome.failed.is_empty(), "{moment:?}");
        // The drive is back, with every original as it was.
        drive.lock().unwrap().attach();
        assert_eq!(files(&shoot), before, "{moment:?}");
        if outcome.needs_repair {
            let repaired = repair_with(&journal, &plain());
            assert!(repaired.is_over, "{moment:?}: {repaired:?}");
        }
        assert_eq!(files(&shoot), before, "{moment:?}");
        // No half copy has the name of a photo.
        let copies = names(&out);
        assert!(
            copies.iter().all(|name| name.starts_with('.')) || copies.len() == before.len(),
            "{moment:?}: {copies:?}"
        );
    }
}

/// After a power cut, the originals can be gone although the copies have no names
/// yet. Another photo that has the name by now, with a sidecar of its own, says
/// nothing about them.
#[test]
fn a_complete_copy_of_a_sidecar_stays_if_its_photo_is_another_one() {
    for photo in [Some("photo x"), Some("a longer photo"), None] {
        let desk = Desk::new(&["a"]);
        crash(&desk, &desk.plan_across(), Moment::BeforeName, "out/a.xmp");
        fs::remove_file(desk.input().join("a.cr3")).unwrap();
        if let Some(photo) = photo {
            fs::write(desk.input().join("a.cr3"), photo).unwrap();
        }
        fs::write(desk.input().join("a.xmp"), "a sidecar of its own").unwrap();
        let before = files(&desk.output());
        let copy = before.iter().find(|(name, _)| name.starts_with(".a.xmp."));
        let copy = copy.unwrap().0;
        for _ in 0..2 {
            let repaired = repair_with(&desk.journal(), &plain());
            assert!(!repaired.is_over);
            assert!(
                repaired.lines.iter().any(|line| line.contains(copy)),
                "{repaired:?}"
            );
            assert_eq!(files(&desk.output())[copy], before[copy]);
        }
    }
}

/// Two photos of a raw file and a JPEG each, without anything else.
fn with_pairs() -> Desk {
    let mut desk = Desk::new(&[]);
    for (id, name) in [(0, "a"), (1, "b")] {
        let raw = desk.input().join(format!("{name}.cr3"));
        let jpeg = raw.with_extension("jpg");
        fs::write(&raw, format!("photo {name}")).unwrap();
        fs::write(&jpeg, format!("jpeg of {name}")).unwrap();
        desk.photos.push(Photo {
            paired: vec![jpeg],
            ..photo(id, &raw)
        });
    }
    desk
}

/// Once the note is dismissed, nothing else says where they are.
#[test]
fn every_file_of_a_photo_that_cannot_be_repaired_is_named() {
    let desk = with_pairs();
    let (input, output) = (desk.input(), desk.output());
    let mut photos = desk.photos.clone();
    for name in ["a.xmp", "a.jpg.dop"] {
        fs::write(input.join(name), format!("this is {name}")).unwrap();
    }
    photos[0] = Photo {
        paired: photos[0].paired.clone(),
        ..photo(0, &photos[0].primary)
    };
    let desk = Desk { photos, ..desk };
    let plan = desk.plan(&desk.transfer(How::Move));
    cut_off(&desk, &plan, "out/a.jpg.dop");
    let moved = ["a.xmp", "a.cr3", "a.jpg"].map(|name| (name, output.join(name)));
    let told = |lines: &[String]| {
        let line = lines.iter().find(|line| line.contains("a.cr3")).unwrap();
        for (name, place) in &moved {
            let text = format!("{name} is at {}", place.display());
            assert!(line.contains(&text), "{text}: {line}");
        }
        line.clone()
    };
    let rest = format!("a.jpg.dop is at {}", input.join("a.jpg.dop").display());

    // It is not put back.
    assert!(told(&leftover(&desk.journal()).unwrap().lines).contains(&rest));
    let failing = failing(Moment::Step, "out/a.jpg", ErrorKind::Other);
    assert!(told(&repair_with(&desk.journal(), &failing).lines).contains(&rest));

    // It cannot be judged.
    fs::remove_file(input.join("a.jpg.dop")).unwrap();
    assert!(told(&leftover(&desk.journal()).unwrap().lines).contains("a.jpg.dop was not found"));
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(told(&repaired.lines).contains("a.jpg.dop was not found"));
    fs::write(input.join("a.jpg.dop"), "something else, and longer").unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    let rest = rest.replace("is at", "is maybe at");
    assert!(told(&repaired.lines).contains(&rest), "{repaired:?}");
}

/// The rating is in a new file, and the old one is still there.
#[test]
fn of_two_sidecars_both_are_named_and_the_one_changed_last() {
    let desk = Desk::new(&["a"]);
    cut_off(&desk, &desk.plan(&desk.transfer(How::Move)), "out/a.cr3");
    let [new, old] = [desk.input(), desk.output()].map(|folder| folder.join("a.xmp"));
    changed_later(&new, "a rating, much longer");
    let text = format!(
        "a.xmp is maybe at {0} or {1} ({0} was changed last)",
        new.display(),
        old.display()
    );
    let left = leftover(&desk.journal()).unwrap();
    assert!(
        left.lines.iter().any(|line| line.contains(&text)),
        "{text}: {left:?}"
    );
    let line = repair_with(&desk.journal(), &plain()).lines.remove(0);
    assert!(line.contains(&text), "{text}: {line}");
    assert!(!line.contains("a.xmp is at"), "{line}");

    // Of the same size, too.
    changed_later(&new, "rating of a!");
    let line = repair_with(&desk.journal(), &plain()).lines.remove(0);
    assert!(line.contains(&text), "{text}: {line}");
}

fn changed_later(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
}

/// Its new name is still that of another photo, with a sidecar just as long.
#[test]
fn the_sidecar_of_another_photo_is_not_given_as_that_of_this_one() {
    let desk = Desk::new(&["a", "b", "c"]);
    // `c` goes first, then `b`, then `a`.
    let plan = desk.plan(&desk.rename(&["b", "c", "d"]));
    cut_off(&desk, &plan, "in/d.xmp");
    let [a, b] = ["a.xmp", "b.xmp"].map(|name| desk.input().join(name));
    changed_later(&a, "a rating, much longer");
    let of_a = |lines: Vec<String>| {
        let line = lines.into_iter().find(|line| line.starts_with("a.cr3 "));
        line.unwrap()
    };
    let line = of_a(repair_with(&desk.journal(), &plain()).lines);
    let text = format!(
        "a.xmp is maybe at {0} or {1} ({0} was changed last)",
        a.display(),
        b.display()
    );
    assert!(line.contains(&text), "{text}: {line}");
    // The newest one is probably that of the other photo, which says nothing.
    changed_later(&b, "sidecar of b");
    let file = fs::File::options().write(true).open(&a).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    let line = of_a(repair_with(&desk.journal(), &plain()).lines);
    let both = format!("a.xmp is maybe at {} or {}; ", a.display(), b.display());
    assert!(line.contains(&both), "{both}: {line}");
    // Without its own, that of the other one is still no fact.
    fs::remove_file(&a).unwrap();
    let line = of_a(repair_with(&desk.journal(), &plain()).lines);
    assert!(
        line.contains(&format!("a.xmp is maybe at {}", b.display())),
        "{line}"
    );
}

/// The work does not know of it.
#[test]
fn a_new_sidecar_beside_a_photo_is_named_with_its_files() {
    for has_sidecar in [true, false] {
        let mut desk = Desk::new(&["a"]);
        if !has_sidecar {
            fs::remove_file(desk.input().join("a.xmp")).unwrap();
            desk.photos[0] = photo(0, &desk.input().join("a.cr3"));
        }
        cut_off(
            &desk,
            &desk.plan(&desk.transfer(How::Move)),
            "out/a.cr3.dop",
        );
        fs::remove_file(desk.input().join("a.cr3.dop")).unwrap();
        let new = desk.output().join("a.cr3.xmp");
        changed_later(&new, "a rating");
        let line = repair_with(&desk.journal(), &plain()).lines.remove(0);
        let text = if has_sidecar {
            let old = desk.output().join("a.xmp");
            format!(
                "a.xmp is maybe at {0} or {1} ({1} was changed last)",
                old.display(),
                new.display()
            )
        } else {
            format!("a new sidecar is at {}", new.display())
        };
        assert!(line.contains(&text), "{text}: {line}");
        // Which one of two that is, only the user can know.
        let hint = " If another app has just written one of these sidecars, it is enough to move \
                    that one away and choose Repair, and put it back beside its photo when that \
                    is done.";
        assert_eq!(line.ends_with(hint), has_sidecar, "{line}");
    }
}

/// In a ring, a name says nothing about whose file it is.
#[test]
fn a_file_that_can_be_at_two_places_is_said_to_be_at_one_of_them() {
    let desk = Desk::new(&["a", "b"]);
    let plan = desk.plan(&desk.rename(&["b", "a"]));
    cut_off(&desk, &plan, "in/a.cr3.dop");
    fs::remove_file(desk.input().join("b.cr3.dop")).unwrap();
    let line = repair_with(&desk.journal(), &plain()).lines.remove(0);
    for (name, place) in [("a.xmp", "a.xmp"), ("a.cr3", "a (renaming).cr3")] {
        let place = desk.input().join(place);
        let text = format!("{name} is maybe at {} or ", place.display());
        assert!(line.contains(&text), "{text}: {line}");
    }
    assert!(line.contains("b.cr3.dop was not found"), "{line}");
}

/// Both halves of a pair were rated, and the new sidecar at the old name is as long
/// as that of the next photo. Half of the way back would part the other from its
/// photo.
#[test]
fn a_photo_stays_if_one_of_its_files_cannot_go_back() {
    let desk = Desk::new(&["a", "bb"]);
    // `bb` goes first, then `a` takes its name.
    let plan = desk.plan(&desk.rename(&["bb", "c"]));
    cut_off(&desk, &plan, "in/c.cr3.dop");
    fs::write(desk.input().join("a.cr3"), "something else").unwrap();
    fs::write(desk.input().join("bb.xmp"), "sidecar of a").unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    let line = repaired
        .lines
        .iter()
        .find(|line| line.starts_with("bb.cr3"));
    let line = line.unwrap_or_else(|| panic!("{repaired:?}"));
    assert!(line.contains("already a file with this name"), "{line}");
    assert_eq!(desk.files(), before);
}

/// On most drives of a Mac, both spellings are one name. It is free again as soon
/// as the file under the other spelling is back.
#[test]
fn photos_that_exchange_names_in_another_spelling_are_put_back() {
    let (one, two) = ("\u{e9}", "e\u{301}");
    let swaps = [
        [("a", "B"), ("b", "a")],
        [("a", "B"), ("b", "A")],
        [("a", two), (one, "a")],
        [("a", one), (two, "a")],
    ];
    for swap in swaps {
        for step in 0.. {
            let desk = Desk::new(&swap.map(|(from, _)| from));
            let before = desk.files();
            let plan = desk.plan(&desk.rename(&swap.map(|(_, to)| to)));
            let count = AtomicUsize::new(0);
            let is_it = move |moment, _: &Path| {
                matches!(moment, Moment::Step | Moment::BeforeName)
                    && count.fetch_add(1, Ordering::Relaxed) == step
            };
            if !crash_when(&desk, &plan, is_it) {
                assert!(step > 6, "{swap:?}");
                break;
            }
            let repaired = repair_with(&desk.journal(), &plain());
            assert!(repaired.is_over, "{swap:?}, {step}: {repaired:?}");
            assert_eq!(repaired.lines, Vec::<String>::new());
            assert_eq!(desk.files(), before, "{swap:?}, {step}");
        }
    }
}

/// Its photo has to go back over a name that was only parked.
#[test]
fn a_new_sidecar_is_never_left_at_a_parked_name() {
    let desk = with_pairs();
    let plan = desk.plan(&desk.rename(&["b", "a"]));
    let last = plan.units[0].steps.last().unwrap().from.clone();
    let is_last = move |now, path: &Path| now == Moment::Step && path == last;
    assert!(crash_when(&desk, &plan, is_last));
    let failing = failing(Moment::Step, "in/", ErrorKind::Other);
    assert!(!repair_with(&desk.journal(), &failing).is_over);
    assert!(
        names(&desk.input()).contains(&"b.jpg".to_owned()),
        "{:?}",
        desk.files()
    );
    fs::write(desk.input().join("b.xmp"), "a rating").unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over);
    assert!(
        repaired.lines[0].contains("b.xmp was written after"),
        "{repaired:?}"
    );
    assert_eq!(desk.files(), before);
}

/// Cuts the exchange of a and b off when only the parked photo has to get its
/// name: b is at a's name then.
fn cut_off_in_exchange(desk: &Desk) {
    let plan = desk.plan(&desk.rename(&["b", "a"]));
    let mut steps = plan.units[0].steps.iter();
    let last = steps.rfind(|step| step.role == Role::Photo).unwrap();
    let last = last.from.clone();
    let is_last = move |now, path: &Path| now == Moment::Step && path == last;
    assert!(crash_when(desk, &plan, is_last));
    assert_eq!(files(&desk.input())["a.cr3"], "photo b");
}

/// The work knows the name: a's sidecar was there. But that is elsewhere by now,
/// and what is there belongs to the photo that has the name.
#[test]
fn a_sidecar_written_where_another_one_was_keeps_its_photo_in_a_repair() {
    let mut desk = Desk::new(&["a", "b"]);
    fs::remove_file(desk.input().join("b.xmp")).unwrap();
    desk.photos[1] = photo(1, &desk.input().join("b.cr3"));
    cut_off_in_exchange(&desk);
    let sidecar = desk.input().join("a.xmp");
    assert!(!sidecar.exists(), "{:?}", desk.files());
    fs::write(&sidecar, "rating of b").unwrap();
    let before = desk.files();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over, "{repaired:?}");
    assert!(repaired.lines[0].contains("a.xmp"), "{repaired:?}");
    assert_eq!(desk.files(), before);
    // The same the next time.
    repair_with(&desk.journal(), &plain());
    assert_eq!(desk.files(), before);
}

/// The repair has looked at the photos by then.
#[test]
fn a_sidecar_written_as_its_photo_is_put_back_keeps_the_photo_there() {
    let desk = bare(&["a", "b"]);
    cut_off_in_exchange(&desk);
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let repaired = repair_with(&desk.journal(), &writing(sidecar, a));
    assert!(!repaired.is_over, "{repaired:?}");
    let line = &repaired.lines[0];
    assert!(line.contains("a.xmp was written while"), "{line}");
    let way_out = "It is for the photo that is now a.cr3 (before: b.cr3). Move it away, choose \
                   Repair, and put it back when that is done, as b.xmp. If b.xmp is there by \
                   then, keep the one you want.";
    assert!(line.contains(way_out), "{line}");
    let after = files(&desk.input());
    assert_eq!(after["a.cr3"], "photo b");
    assert_eq!(after["a.xmp"], "rating");
    assert!(!after.contains_key("b.cr3"), "{after:?}");
    // The next one sees it before it moves anything.
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over);
    let line = &repaired.lines[0];
    assert!(line.contains("a.xmp was written after"), "{line}");
    assert!(line.contains(way_out), "{line}");
    assert_eq!(files(&desk.input())["a.cr3"], "photo b");
    // And what it says is enough.
    fs::rename(desk.input().join("a.xmp"), desk.path().join("a.xmp")).unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(repaired.is_over, "{repaired:?}");
    fs::rename(desk.path().join("a.xmp"), desk.input().join("b.xmp")).unwrap();
    let after = files(&desk.input());
    assert_eq!(after["b.cr3"], "photo b");
    assert_eq!(after["b.xmp"], "rating");
    assert_eq!(after["a.cr3"], "photo a");
}

/// Both spellings are one name on most drives: a rename would change nothing.
#[test]
fn for_a_change_of_case_only_the_repair_does_not_say_to_rename_the_sidecar() {
    let desk = bare(&["a"]);
    let plan = desk.plan(&desk.rename(&["A"]));
    let dop = desk.input().join("a.cr3.dop");
    let is_last = move |now, path: &Path| now == Moment::Step && path == dop;
    assert!(crash_when(&desk, &plan, is_last));
    fs::write(desk.input().join("A.xmp"), "rating").unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over);
    let line = &repaired.lines[0];
    assert!(!line.contains("Rename"), "{line}");
    assert!(
        line.contains("Move it away, choose Repair, and put it back"),
        "{line}"
    );
}

/// What was done about a new sidecar that a line of the repair names.
enum Followed {
    /// To be put back once the repair is done: from where, and to where.
    Later(PathBuf, PathBuf),
    /// The line does not say what to do.
    ByHand,
}

/// Does what a line of the repair says about a new sidecar, to the letter.
fn follow(line: &str) -> Followed {
    let Some((start, advice)) = line.split_once(" was written ") else {
        return Followed::ByHand;
    };
    // Where the path begins: on Windows with the letter of the drive.
    let at = if cfg!(windows) {
        start.find(":\\").map(|at| at - 1)
    } else {
        start.find('/')
    };
    let sidecar = PathBuf::from(&start[at.unwrap()..]);
    assert!(sidecar.exists(), "{line}");
    assert!(!advice.contains("Rename"), "{line}");
    let Some(back) = advice.split("put it back when that is done").nth(1) else {
        return Followed::ByHand;
    };
    let to = match back.strip_prefix(", as ") {
        Some(rest) => sidecar.with_file_name(rest.split(". ").next().unwrap()),
        None => sidecar.clone(),
    };
    // Not beside the photos: there it would be one more file named like them.
    let mut aside = sidecar
        .parent()
        .unwrap()
        .with_file_name(sidecar.file_name().unwrap());
    while aside.exists() {
        aside.as_mut_os_string().push(" 2");
    }
    fs::rename(&sidecar, &aside).unwrap();
    Followed::Later(aside, to)
}

/// Photos a, b and so on: a RAW file each, with a JPEG or with a companion. Those
/// of `with_sidecar` have one, named after the whole file name if `is_long`. All
/// sidecars are of one size, so that only the place can tell them apart.
fn rated(count: usize, with_sidecar: usize, is_long: bool, is_paired: bool) -> Desk {
    let mut desk = Desk::new(&[]);
    for (id, name) in ["a", "b", "c"][..count].iter().enumerate() {
        let raw = desk.input().join(format!("{name}.cr3"));
        fs::write(&raw, format!("photo {name}")).unwrap();
        let mut paired = Vec::new();
        if is_paired {
            paired.push(raw.with_extension("jpg"));
            fs::write(&paired[0], format!("jpeg of {name}")).unwrap();
        } else {
            fs::write(desk.input().join(format!("{name}.cr3.dop")), "dop").unwrap();
        }
        if with_sidecar & (1 << id) != 0 {
            fs::write(sidecar_of(&raw, is_long), format!("sidecar of {name}")).unwrap();
        }
        let mut photo = photo(id as u32, &raw);
        if is_long && with_sidecar & (1 << id) != 0 {
            photo.sidecar.path = sidecar_of(&raw, true);
            photo.sidecar.exists = true;
            photo.shared_sidecar = SharedSidecar::Known;
        }
        photo.paired = paired;
        desk.photos.push(photo);
    }
    desk
}

fn sidecar_of(raw: &Path, is_long: bool) -> PathBuf {
    match is_long {
        true => raw.with_extension("cr3.xmp"),
        false => raw.with_extension("xmp"),
    }
}

/// Wherever an exchange, a ring or a shift is cut off, whichever photos have a
/// sidecar, and whichever photo another app rates then: who does what the repair
/// says has each sidecar beside its own photo.
#[test]
fn what_the_repair_says_about_a_new_sidecar_puts_it_beside_its_own_photo() {
    let ways: [(&[&str], bool); 6] = [
        (&["b", "a"], false),
        (&["b", "c", "a"], false),
        (&["c", "a", "b"], false),
        (&["b", "c", "d"], false),
        (&["b", "a"], true),
        // Cut off between the RAW and its JPEG, the sidecar is that of both.
        (&["n", "m"], true),
    ];
    let (mut followed, mut by_hand) = (0, 0);
    let mut by_hand_of = [0; 6];
    for (way, (new, is_paired)) in ways.into_iter().enumerate() {
        let count = new.len();
        // Both kinds of names for the exchange and one ring.
        let kinds = if way < 2 { 2 } else { 1 };
        for case in 0..(kinds << count) * count {
            let (rated_now, case) = (case % count, case / count);
            let (with_sidecar, is_long) = (case % (1 << count), case >> count == 1);
            for step in 0.. {
                let desk = rated(count, with_sidecar, is_long, is_paired);
                let plan = desk.plan(&desk.rename(new));
                let steps = AtomicUsize::new(0);
                let is_it = move |moment, _: &Path| {
                    moment == Moment::Step && steps.fetch_add(1, Ordering::Relaxed) == step
                };
                if !crash_when(&desk, &plan, is_it) {
                    assert!(step >= 2 * count, "{new:?}");
                    break;
                }
                let told = format!("{new:?}, {with_sidecar:b}, {is_long}, {rated_now}, {step}");
                // For the photo as it is named now, if it has no sidecar there.
                let name = ["a", "b", "c"][rated_now];
                let before = files(&desk.input());
                let is_it = |file: &&String| before[*file] == format!("photo {name}");
                let raw = desk.input().join(before.keys().find(is_it).unwrap());
                let sidecar = sidecar_of(&raw, is_long);
                if sidecar.exists() {
                    continue;
                }
                fs::write(&sidecar, format!("the new of {name}")).unwrap();
                let mut later = Vec::new();
                let (mut is_over, mut last) = (false, String::new());
                for _ in 0..4 {
                    let repaired = repair_with(&desk.journal(), &plain());
                    is_over = repaired.is_over;
                    let Some(line) = repaired.lines.first().filter(|_| !is_over) else {
                        break;
                    };
                    last.clone_from(line);
                    match follow(line) {
                        Followed::Later(from, to) => later.push((from, to)),
                        Followed::ByHand => break,
                    }
                }
                let after = files(&desk.input());
                if !is_over {
                    // Told, and nothing was moved on our word.
                    assert!(later.is_empty(), "{told}: {after:?}");
                    by_hand += 1;
                    by_hand_of[way] += 1;
                    // A sidecar beside the file of a pair that stayed is not a new one
                    // at a name that was free for a moment.
                    assert!(way != 5 || !last.contains("did not get its name"), "{last}");
                    continue;
                }
                followed += 1;
                for (from, to) in later {
                    // Never over another one. Its own older one may be back there.
                    match fs::read_to_string(&to) {
                        Ok(there) => assert_eq!(there, format!("sidecar of {name}"), "{told}"),
                        Err(_) => fs::rename(from, to).unwrap(),
                    }
                }
                // Each photo with the sidecars of its own, and none of them lost.
                let after = files(&desk.input());
                let mut sidecars = 0;
                for (file, content) in &after {
                    let Some(photo) = content.strip_prefix("photo ") else {
                        continue;
                    };
                    let raw = desk.input().join(file);
                    for sidecar in crate::files::prepare::sidecar_names(&raw) {
                        let Ok(content) = fs::read_to_string(&sidecar) else {
                            continue;
                        };
                        assert!(
                            content.ends_with(&format!(" of {photo}")),
                            "{told}: {after:?}"
                        );
                        sidecars += 1;
                    }
                }
                let all = desk.files();
                let is_sidecar = |content: &&String| {
                    content.starts_with("sidecar of") || content.starts_with("the new of")
                };
                let kept = all.values().filter(is_sidecar).count();
                let expected = (with_sidecar.count_ones() + 1) as usize;
                assert_eq!(kept, expected, "{told}: {all:?}");
                assert!(sidecars + 1 >= expected, "{told}: {all:?}");
                let photos = after.values().filter(|c| c.starts_with("photo "));
                assert_eq!(photos.count(), count, "{told}");
            }
        }
    }
    println!("followed {followed}, by hand {by_hand}: {by_hand_of:?}");
    assert!(followed > 100, "{followed}, {by_hand}");
}

/// Written for b when it has left a's name, and the repair has looked there. It
/// must not wait there for a.
#[test]
fn a_sidecar_written_at_a_name_that_a_repair_has_freed_keeps_the_next_photo_away() {
    let desk = bare(&["a", "b"]);
    cut_off_in_exchange(&desk);
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let repaired = repair_with(&desk.journal(), &writing_after(sidecar, a));
    assert!(!repaired.is_over, "{repaired:?}, {:?}", desk.files());
    let line = &repaired.lines[0];
    let told = "a.xmp was written while the files were put back, so a.cr3 did not get its name \
                again.";
    let whose = "It is for the photo that is now b.cr3. Move it away, choose Repair, and put it \
                 back when that is done, as b.xmp. If b.xmp is there by then, keep the one you \
                 want.";
    assert!(line.contains(&format!("{told} {whose}")), "{line}");
    let after = files(&desk.input());
    assert_eq!(after["b.cr3"], "photo b");
    assert_eq!(after["a.xmp"], "rating");
    assert!(!after.contains_key("a.cr3"), "{after:?}");
    // The next time nothing is moved. Which photo had the name, it cannot know then.
    let again = repair_with(&desk.journal(), &plain());
    let whose = "Whose it is, is not certain. Move it away, choose Repair, and put it back \
                 beside its photo when that is done.";
    assert!(
        again.lines[0].contains(&format!("{told} {whose}")),
        "{again:?}"
    );
    assert_eq!(files(&desk.input()), after);
    fs::rename(desk.input().join("a.xmp"), desk.path().join("a.xmp")).unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(repaired.is_over, "{repaired:?}");
    fs::rename(desk.path().join("a.xmp"), desk.input().join("b.xmp")).unwrap();
    let after = files(&desk.input());
    assert_eq!(after["a.cr3"], "photo a");
    assert_eq!(after["b.cr3"], "photo b");
    assert_eq!(after["b.xmp"], "rating");
    assert_eq!(after.len(), 5, "{after:?}");
}

/// The sidecar is that of the RAW and the JPEG: both stay beside it, whichever
/// of them was about to go.
#[test]
fn a_sidecar_written_as_a_raw_with_a_jpeg_leaves_the_name_keeps_both_there() {
    for kind in ["cr3", "jpg"] {
        let desk = with_pairs();
        let before = desk.files();
        let plan = desk.plan(&desk.rename(&["n", "m"]));
        let at = desk.input().join(format!("a.{kind}"));
        let sidecar = desk.input().join("a.xmp");
        let (outcome, _) = desk.carry_out(&plan, &writing(sidecar, at));
        assert_eq!(reasons(&outcome).len(), 1, "{kind}: {outcome:?}");
        assert!(!outcome.needs_repair, "{kind}");
        let mut after = desk.files();
        assert_eq!(after.remove("in/a.xmp").unwrap(), "rating", "{kind}");
        for name in ["in/a.cr3", "in/a.jpg"] {
            assert_eq!(after[name], before[name], "{kind}");
        }
        assert_eq!(after["in/m.cr3"], "photo b", "{kind}");
    }
}

/// Without the copy of the photo, nobody could tell the next time that the
/// sidecar belongs to it.
#[test]
fn a_copy_of_a_sidecar_that_could_not_be_deleted_is_deleted_the_next_time() {
    let desk = Desk::new(&["a"]);
    crash(&desk, &desk.plan_across(), Moment::BeforeName, "out/a.xmp");
    fs::write(desk.input().join("a.xmp"), "a rating, much longer").unwrap();
    let failing = failing(Moment::Step, "out/.a.xmp.", ErrorKind::Other);
    assert_eq!(repair_with(&desk.journal(), &failing).lines.len(), 1);
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(repaired.is_over, "{repaired:?}");
    assert_eq!(names(&desk.output()), Vec::<String>::new());
    assert_eq!(files(&desk.input())["a.xmp"], "a rating, much longer");
}

/// The app was cut off before the original was removed.
#[test]
fn a_repair_that_ends_a_move_tells_where_the_photo_is() {
    let desk = Desk::new(&["a"]);
    crash(&desk, &desk.plan_across(), Moment::BeforeRemove, "in/a.cr3");
    let (send, events) = std::sync::mpsc::channel();
    let send = Box::new(move |event| drop(send.send(event)));
    let worker = FileWorker::with_tools(desk.journal(), send, plain());
    worker.repair();
    let (mover, news) = mover();
    let mut mover = Some(mover);
    let is_over = events.iter().find_map(|event| match event {
        FileEvent::Repairing { go_on, .. } => {
            go_on.send(mover.take().unwrap()).unwrap();
            None
        }
        FileEvent::Repaired { is_over, .. } => Some(is_over),
        _ => None,
    });
    assert_eq!(is_over, Some(true));
    let place = (desk.input().join("a.cr3"), desk.output().join("a.cr3"));
    assert!(!place.0.exists() && place.1.exists());
    let moves = news.moves().into_iter();
    let moves: Vec<_> = moves
        .map(|(from, to)| (from, to.unwrap().primary))
        .collect();
    assert_eq!(moves, [place]);
}

fn stars(stars: u8) -> culler_xmp::Change {
    culler_xmp::Change {
        rating: Some(culler_xmp::Rating::Stars(stars)),
        label: None,
    }
}

fn stars_in(sidecar: &Path) -> Option<culler_xmp::Rating> {
    culler_xmp::parse(&fs::read(sidecar).ok()?).unwrap().rating
}

#[track_caller]
fn until(library: &mut Library, is_so: impl Fn(&Library) -> bool) {
    let start = std::time::Instant::now();
    while !is_so(library) {
        assert!(start.elapsed() < Duration::from_secs(60), "waited too long");
        library.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The app has given up waiting for a rating that is being saved, and ends.
#[test]
fn without_a_mover_the_repair_waits_for_the_next_start() {
    let desk = Desk::new(&["a"]);
    crash(&desk, &desk.plan_across(), Moment::BeforeRemove, "in/a.cr3");
    let before = desk.files();
    let (send, events) = std::sync::mpsc::channel();
    let send = Box::new(move |event| drop(send.send(event)));
    let worker = FileWorker::with_tools(desk.journal(), send, plain());
    worker.repair();
    let is_over = events.iter().find_map(|event| match event {
        // `go_on` is dropped.
        FileEvent::Repaired { is_over, .. } => Some(is_over),
        _ => None,
    });
    assert_eq!(is_over, Some(false));
    assert_eq!(desk.files(), before);
    assert!(repair_with(&desk.journal(), &plain()).is_over);
    assert_ne!(desk.files(), before);
}

/// `a`, with one star, was copied to another drive, and the original is still
/// there. The repair waits before it removes that, until `go_on` is dropped.
struct Copied {
    desk: Desk,
    library: Library,
    go_on: crossbeam_channel::Sender<()>,
}

impl Copied {
    fn new(is_after_run: bool, is_recursive: bool) -> Self {
        let desk = Desk::new(&["a"]);
        let sidecar = culler_xmp::apply(None, &stars(1), "2026", "CR3").unwrap();
        fs::write(desk.input().join("a.xmp"), sidecar).unwrap();
        crash(&desk, &desk.plan_across(), Moment::BeforeRemove, "in/a.cr3");
        let config = LibraryConfig::new("/does/not/exist".into());
        let mut library = Library::new(config, Arc::new(|| {}));
        let folder = match is_recursive {
            true => desk.path().to_owned(),
            false => desk.input(),
        };
        library.open(folder, is_recursive);
        let count = if is_recursive { 2 } else { 1 };
        until(&mut library, |library| {
            let photos = library.photos().iter();
            let one = stars(1).rating;
            photos.filter(|photo| photo.xmp.rating == one).count() == count
        });
        let (reached, moments) = crossbeam_channel::unbounded();
        let (go_on, orders) = crossbeam_channel::unbounded::<()>();
        let tools = tools(move |moment, _| {
            if moment == Moment::BeforeRemove {
                let _ = reached.send(());
                let _ = orders.recv();
            }
            Ok(())
        });
        match is_after_run {
            true => library.repair_after_run(desk.journal(), tools),
            false => library.work_with(desk.journal(), tools),
        }
        until(&mut library, |_| moments.try_recv().is_ok());
        Self {
            desk,
            library,
            go_on,
        }
    }
}

/// What was rated meanwhile waits for the repair, also for the one right after the
/// run.
#[test]
fn a_held_rating_follows_a_move_to_another_drive_that_the_repair_ends() {
    for is_after_run in [true, false] {
        let copied = Copied::new(is_after_run, false);
        let (desk, mut library) = (copied.desk, copied.library);
        let id = library.photos()[0].id;
        library.mark(&[id], stars(3));
        assert_eq!(library.pending_saves(), 1);
        drop(copied.go_on);
        until(&mut library, |library| library.pending_saves() == 0);
        assert_eq!(library.unsaved(), []);
        let sidecar = desk.output().join("a.xmp");
        assert_eq!(stars_in(&sidecar), stars(3).rating, "{is_after_run}");
        assert!(!desk.input().join("a.xmp").exists());
        let [from, to] = [desk.input(), desk.output()].map(|folder| folder.join("a.cr3"));
        let lots = library.take_places();
        let is_told = lots
            .iter()
            .any(|lot| lot.get(&from) == Some(&Some(to.clone())));
        assert!(is_told, "{lots:?}");
    }
}

/// Only one of the two can be kept.
#[test]
fn of_two_ratings_for_one_photo_at_two_places_one_is_refused_with_a_message() {
    let copied = Copied::new(false, true);
    let (desk, mut library) = (copied.desk, copied.library);
    let [from, to] = [desk.input(), desk.output()].map(|folder| folder.join("a.cr3"));
    for (path, rating) in [(&to, 4), (&from, 3)] {
        let mut photos = library.photos().iter();
        let id = photos.find(|photo| photo.primary == *path).unwrap().id;
        library.mark(&[id], stars(rating));
    }
    drop(copied.go_on);
    until(&mut library, |library| library.pending_saves() == 0);
    assert_eq!(stars_in(&to.with_extension("xmp")), stars(4).rating);
    let unsaved = library.unsaved();
    assert_eq!(unsaved.len(), 1);
    assert_eq!((&unsaved[0].photo, &unsaved[0].change), (&from, &stars(3)));
    assert_eq!(library.errors().len(), 1, "{:?}", library.errors());
}
