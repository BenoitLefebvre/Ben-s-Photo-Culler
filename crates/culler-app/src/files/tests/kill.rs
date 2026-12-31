//! Kills the work at every moment, in a process of its own, and repairs it.

use std::process;

use super::*;

use super::drive::Drive;

const FOLDER: &str = "CULLER_TEST_KILL_FOLDER";
const WORK: &str = "CULLER_TEST_KILL_WORK";
const MOMENT: &str = "CULLER_TEST_KILL_MOMENT";

const NAMES: [&str; 4] = ["a", "b", "c", "d"];

/// Ends this process, without cleaning up, at the moment with this number.
fn deadly(moment: usize) -> Tools {
    let count = Arc::new(AtomicUsize::new(0));
    let tick = move || {
        if count.fetch_add(1, Ordering::Relaxed) == moment {
            process::abort();
        }
    };
    let after_trash = tick.clone();
    Tools {
        trash: Box::new(move |path| {
            let place = trash(path);
            // Before anyone has noted the place.
            after_trash();
            place
        }),
        hook: Box::new(move |_, _| {
            tick();
            Ok(())
        }),
    }
}

fn plan(work: &str, folder: &Path, photos: &[Photo]) -> FilePlan {
    let to = folder.join("out");
    let order = match work {
        // Three that change their names in a ring, and one alone.
        "ring" => Order::Rename(
            (0..)
                .map(PhotoId)
                .zip(["b", "c", "a", "n"].map(str::to_owned))
                .collect(),
        ),
        "chain" => Order::Rename(
            (0..)
                .map(PhotoId)
                .zip(["b", "c", "d", "e"].map(str::to_owned))
                .collect(),
        ),
        "move" => Order::Transfer { to, how: How::Move },
        "copy" | "across" => Order::Transfer { to, how: How::Copy },
        "trash" => Order::Trash,
        other => panic!("{other}"),
    };
    let mut plan = prepare(photos, &order, OnClash::Skip).plan;
    if work == "across" {
        plan.work = Work::CopyThenRemove;
    }
    assert_eq!(plan.skipped, []);
    plan
}

/// Not a test of its own: the process that is killed. Does nothing if the
/// variables are not set.
#[test]
fn child() {
    let Some(folder) = std::env::var_os(FOLDER) else {
        return;
    };
    let folder = PathBuf::from(folder);
    let moment = std::env::var(MOMENT).unwrap().parse().unwrap();
    let journal = folder.join("support/work.journal");
    let work = std::env::var(WORK).unwrap();
    if work == "repair" {
        repair_with(&journal, &deadly(moment));
        return;
    }
    let photos: Vec<Photo> = (0..)
        .zip(NAMES)
        .map(|(id, name)| photo(id, &folder.join(format!("in/{name}.cr3"))))
        .collect();
    let (outcome, _) = carry_out(
        &plan(&work, &folder, &photos),
        &photos,
        &journal,
        &deadly(moment),
    );
    assert_eq!(outcome.failed, []);
}

/// Returns whether the process came to its end.
fn run_child(folder: &Path, work: &str, moment: usize) -> bool {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "files::tests::kill::child", "--test-threads=1"])
        .env(FOLDER, folder)
        .env(WORK, work)
        .env(MOMENT, moment.to_string())
        .output()
        .unwrap();
    let is_killed = std::os::unix::process::ExitStatusExt::signal(&output.status).is_some();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(is_killed || output.status.success(), "{text}");
    assert!(is_killed || text.contains("1 passed"), "{text}");
    !is_killed
}

fn contents(name: &str) -> [String; 3] {
    ["sidecar of", "photo", "dop"].map(|kind| format!("{kind} {name}"))
}

/// The base path of each complete set of the photo's files.
fn sets(files: &BTreeMap<String, String>, name: &str) -> Vec<String> {
    let [sidecar, photo, dop] = contents(name);
    let photos = files.iter().filter(|(_, content)| **content == photo);
    let bases = photos.filter_map(|(path, _)| path.strip_suffix(".cr3"));
    let is_set = |base: &&str| {
        files.get(&format!("{base}.xmp")) == Some(&sidecar)
            && files.get(&format!("{base}.cr3.dop")) == Some(&dop)
    };
    bases.filter(is_set).map(str::to_owned).collect()
}

/// Kills `work` at each moment in turn, then its repair as well, and repairs.
fn kill_everywhere(work: &str, folder: &dyn Fn(usize) -> PathBuf) {
    let mut repairs = 0;
    let mut told = 0;
    for moment in 0.. {
        let folder = folder(moment);
        for sub in ["in", "out"] {
            fs::create_dir(folder.join(sub)).unwrap();
        }
        for (id, name) in (0..).zip(NAMES) {
            make(&folder.join("in"), id, name);
        }
        let journal = folder.join("support/work.journal");
        let is_done = run_child(&folder, work, moment);
        let at = format!("{work}, killed at {moment}");

        let now = files(&folder);
        for content in NAMES.iter().flat_map(|name| contents(name)) {
            assert!(
                now.values().any(|c| *c == content),
                "{at}: {content} is lost: {now:?}"
            );
        }
        let apart: Vec<&str> = NAMES
            .into_iter()
            .filter(|name| sets(&now, name).is_empty())
            .collect();
        let left = leftover(&journal);
        assert!(left.is_none() || !is_done, "{at}: {left:?}");
        for name in &apart {
            let left = left
                .as_ref()
                .unwrap_or_else(|| panic!("{at}: {name} is apart"));
            let is_named = |line: &String| line.contains(&format!("{name}.cr3"));
            assert!(left.lines.iter().any(is_named), "{at}: {left:?}");
        }

        if left.is_some() {
            repairs += 1;
            // Another moment each time. It may be over before that.
            run_child(&folder, "repair", repairs % 7);
        }
        let repaired = repair_with(&journal, &plain());
        // What nobody can put right is told until the user has seen it.
        assert_eq!(repaired.is_over, repaired.lines.is_empty(), "{at}");
        assert_eq!(repaired.is_over, !journal.exists(), "{at}");
        if !repaired.is_over {
            assert_eq!(work, "trash", "{at}: {repaired:?}");
            assert_eq!(repair_with(&journal, &plain()), repaired, "{at}");
            forget_leftover(&journal);
            assert!(!journal.exists(), "{at}");
        }
        let now = files(&folder);
        let is_told = left
            .iter()
            .flat_map(|left| &left.lines)
            .any(|l| l.contains("by hand"));
        told += usize::from(is_told);
        assert!(
            repaired.lines.is_empty() || is_told,
            "{at}: {repaired:?} but before {left:?}"
        );
        for name in NAMES {
            let places = sets(&now, name);
            let is_apart = places.is_empty() && is_told && work == "trash";
            assert!(!places.is_empty() || is_apart, "{at}: {name} in {now:?}");
            if work == "copy" {
                assert!(places.contains(&format!("in/{name}")), "{at}: {now:?}");
            } else {
                // Needless copies go to the Trash.
                let own = places
                    .iter()
                    .filter(|p| !p.starts_with(TRASH) || work == "trash");
                assert!(is_apart || own.count() == 1, "{at}: {places:?}");
            }
            for content in contents(name) {
                assert!(
                    now.values().any(|c| *c == content),
                    "{at}: {content} is lost"
                );
            }
        }
        for (path, content) in &now {
            assert!(!content.is_empty(), "{at}: {path} is empty");
            assert!(!path.contains(".culler-tmp"), "{at}: {path}");
            // No part of a copy stays at the new place.
            if let Some(file) = path.strip_prefix("out/") {
                let base = &file[..1];
                assert!(
                    sets(&now, base).contains(&format!("out/{base}")),
                    "{at}: {now:?}"
                );
            }
        }
        if is_done {
            assert!(moment > 10, "{work} has only {moment} moments");
            assert!(repairs > 0, "nothing had to be repaired");
            // Only when it was killed after a file went to the Trash and before
            // its whole place there was noted, so twice for each file.
            let expected = if work == "trash" { 6 * NAMES.len() } else { 0 };
            assert!(told <= expected, "{work}: {told} times left to the user");
            return;
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}

fn kill_on_the_mac(work: &str) {
    let parent = tempfile::tempdir().unwrap();
    kill_everywhere(work, &|moment| {
        let folder = parent.path().join(moment.to_string());
        fs::create_dir(&folder).unwrap();
        folder
    });
}

#[test]
fn renames_in_a_ring_survive_a_kill() {
    kill_on_the_mac("ring");
}

#[test]
fn renames_in_a_chain_survive_a_kill() {
    kill_on_the_mac("chain");
}

#[test]
fn moves_survive_a_kill() {
    kill_on_the_mac("move");
}

#[test]
fn copies_survive_a_kill() {
    kill_on_the_mac("copy");
}

#[test]
fn moves_to_another_drive_survive_a_kill() {
    kill_on_the_mac("across");
}

#[test]
fn trashing_survives_a_kill() {
    kill_on_the_mac("trash");
}

fn kill_on(kind: &str) {
    let drive = Drive::new(kind, 64);
    for work in ["ring", "chain", "move", "copy", "across", "trash"] {
        eprintln!("{kind}: {work}");
        kill_everywhere(work, &|moment| {
            let folder = drive.path().join(format!("{work}-{moment}"));
            fs::create_dir(&folder).unwrap();
            folder
        });
    }
}

#[test]
#[ignore = "makes a disk image"]
fn work_on_exfat_survives_a_kill() {
    kill_on("ExFAT");
}

#[test]
#[ignore = "makes a disk image"]
fn work_on_fat_survives_a_kill() {
    kill_on("MS-DOS FAT32");
}

/// With real drives: the worker itself finds out that it has to copy.
#[test]
#[ignore = "makes a disk image"]
fn moves_to_exfat_and_back() {
    let desk = Desk::new(&NAMES);
    let before = files(&desk.input());
    let mut drive = Drive::new("ExFAT", 64);
    let order = |how| Order::Transfer {
        to: drive.path(),
        how,
    };
    let auto = prepare(&desk.photos, &order(How::Auto), OnClash::Skip);
    assert_eq!(auto.plan.work, Work::Copy);
    assert!(auto.free.unwrap() < 68_000_000);
    let office = Office::new(&desk, plain());
    let moved = office.run(&desk.photos, order(How::Move));
    assert_eq!(moved.work, Work::CopyThenRemove);
    assert_eq!(moved.failed, []);
    assert_eq!(files(&desk.input()).len(), 0);
    assert_eq!(files(&drive.path()), before);

    let to = drive.path();
    drive.detach();
    drive.attach(true);
    let undo = Order::Undo {
        work: moved.work,
        done: moved.done.clone(),
    };
    let refused = office.prepared(&[], undo.clone());
    assert_eq!(refused.plan.units.len(), 0, "{refused:?}");
    let problem = prepare(
        &[make(&desk.input(), 9, "z")],
        &Order::Transfer { to, how: How::Copy },
        OnClash::Skip,
    );
    assert!(problem.problem.unwrap().contains("read-only"));
    for file in files(&desk.input()).keys() {
        fs::remove_file(desk.input().join(file)).unwrap();
    }
    drive.detach();
    drive.attach(false);
    assert_eq!(office.run(&[], undo).failed, []);
    assert_eq!(files(&desk.input()), before);
}

/// Whatever is on the disk then, the note is there and names the right photo.
#[test]
fn a_kill_while_the_note_is_rewritten_leaves_the_old_or_the_new_one() {
    let mut texts = HashSet::new();
    for moment in 0.. {
        let desk = left::with_an_unclear_photo();
        let journal = desk.journal();
        let old = fs::read_to_string(&journal).unwrap();
        let is_done = run_child(desk.path(), "repair", moment);
        let text = fs::read_to_string(&journal).unwrap();
        assert!(text.starts_with(&old), "{moment}: {text}");
        texts.insert(text.len() - old.len());
        let left = leftover(&journal).unwrap();
        assert!(
            left.lines.iter().any(|line| line.contains("a.cr3")),
            "{moment}: {left:?}"
        );
        assert!(
            !left.lines.iter().any(|line| line.contains("b.cr3")),
            "{moment}: {left:?}"
        );
        repair_with(&journal, &plain());
        fs::write(desk.input().join("b.xmp"), "sidecar of b with a label").unwrap();
        let repaired = repair_with(&journal, &plain());
        assert_eq!(repaired.lines.len(), 1, "{moment}: {repaired:?}");
        assert!(
            repaired.lines[0].starts_with("a.cr3 "),
            "{moment}: {repaired:?}"
        );
        if is_done {
            break;
        }
    }
    assert_eq!(
        texts.len(),
        2,
        "a part of the new line, and all of it: {texts:?}"
    );

    // A power cut can leave any part of it.
    let desk = left::with_an_unclear_photo();
    let journal = desk.journal();
    let old = fs::read(&journal).unwrap().len();
    let first = repair_with(&journal, &plain());
    let new = fs::read(&journal).unwrap();
    for length in old..=new.len() {
        fs::write(&journal, &new[..length]).unwrap();
        assert_eq!(repair_with(&journal, &plain()), first, "{length}");
        assert_eq!(fs::read(&journal).unwrap(), new, "{length}");
    }
}
