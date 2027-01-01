//! What must hold on every system, with nothing that only one of them has.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::*;

const NO_HOOK: Hook<'static> = &|_, _| Ok(());

fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    rename_with(from, to, NO_HOOK)
}

fn write(path: &Path, content: impl AsRef<[u8]>) {
    fs::write(path, content).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// A file last changed long ago, as photos are.
fn old_file(path: &Path, content: impl AsRef<[u8]>) {
    write(path, content);
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(long_ago()).unwrap();
}

fn long_ago() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000)
}

fn copy_now<'a>(from: &Path, to: &Path, hook: Hook<'a>) -> Result<Copied<'a>, Problem> {
    let temporary = temporary_path(to);
    copy(from, to, &temporary, &AtomicBool::new(false), &|_| {}, hook)
}

/// Copies `from` to `to` in full, the source still there.
fn placed<'a>(from: &Path, to: &Path) -> Placed<'a> {
    let copied = copy_now(from, to, NO_HOOK).unwrap_or_else(|problem| panic!("copy: {problem:?}"));
    copied
        .place()
        .unwrap_or_else(|problem| panic!("place: {problem:?}"))
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_rename_keeps_the_file_and_never_takes_a_name_that_is_taken() {
    let folder = tempfile::tempdir().unwrap();
    let [a, b, c] = ["a.cr3", "b.cr3", "c.cr3"].map(|name| folder.path().join(name));
    fs::write(&a, "photo").unwrap();
    fs::write(&b, "other").unwrap();
    let before = stamp(&a).unwrap();

    let refused = rename_with(&a, &b, NO_HOOK).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&a).unwrap(), "photo");
    assert_eq!(fs::read_to_string(&b).unwrap(), "other");

    rename_with(&a, &c, NO_HOOK).unwrap();
    assert_eq!(names(folder.path()), ["b.cr3", "c.cr3"]);
    assert_eq!(fs::read_to_string(&c).unwrap(), "photo");
    // It is known again by what was noted of it before.
    assert!(is_same_state(&before, &stamp(&c).unwrap()));
    assert!(!is_same_state(&before, &stamp(&b).unwrap()));
}

#[test]
fn a_rename_can_change_the_case_alone() {
    let folder = tempfile::tempdir().unwrap();
    let (a, upper) = (folder.path().join("a.cr3"), folder.path().join("A.CR3"));
    fs::write(&a, "photo").unwrap();
    rename_with(&a, &upper, NO_HOOK).unwrap();
    assert_eq!(names(folder.path()), ["A.CR3"]);
    assert_eq!(fs::read_to_string(&upper).unwrap(), "photo");
}

#[test]
fn a_folder_is_renamed_unless_the_name_is_taken() {
    let folder = tempfile::tempdir().unwrap();
    let [a, b, c] = ["a", "b", "c"].map(|name| folder.path().join(name));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(b.join("x.cr3"), "photo").unwrap();
    let refused = rename_folder(&a, &b, NO_HOOK).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::AlreadyExists);
    rename_folder(&b, &c, NO_HOOK).unwrap();
    assert_eq!(names(folder.path()), ["a", "c"]);
    assert_eq!(fs::read_to_string(c.join("x.cr3")).unwrap(), "photo");
}

#[test]
fn a_copy_is_checked_placed_and_only_then_the_source_removed() {
    let folder = tempfile::tempdir().unwrap();
    let other = folder.path().join("other");
    fs::create_dir(&other).unwrap();
    let (a, b) = (folder.path().join("a.cr3"), other.join("a.cr3"));
    let content: Vec<u8> = (0..2_500_000u32).map(|n| (n % 251) as u8).collect();
    fs::write(&a, &content).unwrap();
    let written = fs::metadata(&a).unwrap().modified().unwrap();

    let stop = AtomicBool::new(false);
    let temporary = temporary_path(&b);
    let copied = copy(&a, &b, &temporary, &stop, &|_| {}, NO_HOOK).unwrap();
    assert!(!b.exists() && temporary.exists());
    let placed = copied.place().unwrap();
    assert_eq!(names(&other), ["a.cr3"]);
    assert_eq!(fs::read(&a).unwrap(), content);
    assert!(is_same_time(
        Some(written),
        fs::metadata(&b).unwrap().modified().ok()
    ));
    placed.remove_source().unwrap();
    assert!(!a.exists());
    assert_eq!(fs::read(&b).unwrap(), content);
}

/// As a camera marks a photo that it is told to protect.
#[test]
fn a_read_only_photo_moves_to_another_folder_with_its_mark() {
    let folder = tempfile::tempdir().unwrap();
    let other = folder.path().join("other");
    fs::create_dir(&other).unwrap();
    let (a, b) = (folder.path().join("a.cr3"), other.join("a.cr3"));
    fs::write(&a, "photo").unwrap();
    let mut mark = fs::metadata(&a).unwrap().permissions();
    mark.set_readonly(true);
    fs::set_permissions(&a, mark).unwrap();

    let stop = AtomicBool::new(false);
    let copied = copy(&a, &b, &temporary_path(&b), &stop, &|_| {}, NO_HOOK).unwrap();
    let placed = copied.place().unwrap();
    // Until the copy is proven, the original is as it was.
    assert_eq!(fs::read_to_string(&a).unwrap(), "photo");
    assert!(fs::metadata(&a).unwrap().permissions().readonly());
    placed.remove_source().unwrap();
    assert!(!a.exists());
    assert_eq!(fs::read_to_string(&b).unwrap(), "photo");
    assert!(fs::metadata(&b).unwrap().permissions().readonly());
    assert_eq!(names(&other), ["a.cr3"]);
}

#[test]
fn a_copy_takes_no_name_that_is_taken_and_leaves_nothing_behind() {
    let folder = tempfile::tempdir().unwrap();
    let other = folder.path().join("other");
    fs::create_dir(&other).unwrap();
    let (a, b) = (folder.path().join("a.cr3"), other.join("a.cr3"));
    fs::write(&a, "photo").unwrap();
    let stop = AtomicBool::new(false);
    let copied = copy(&a, &b, &temporary_path(&b), &stop, &|_| {}, NO_HOOK).unwrap();
    // Another app is quicker.
    fs::write(&b, "other").unwrap();
    assert!(matches!(copied.place(), Err(Problem::Exists)));
    assert_eq!(names(&other), ["a.cr3"]);
    assert_eq!(fs::read_to_string(&b).unwrap(), "other");
    assert_eq!(fs::read_to_string(&a).unwrap(), "photo");
}

#[test]
fn a_source_that_changed_after_the_copy_stays() {
    let folder = tempfile::tempdir().unwrap();
    let other = folder.path().join("other");
    fs::create_dir(&other).unwrap();
    let (a, b) = (folder.path().join("a.cr3"), other.join("a.cr3"));
    fs::write(&a, "photo").unwrap();
    let stop = AtomicBool::new(false);
    let copied = copy(&a, &b, &temporary_path(&b), &stop, &|_| {}, NO_HOOK).unwrap();
    let placed = copied.place().unwrap();
    fs::write(&a, "other").unwrap();
    assert!(matches!(placed.remove_source(), Err(Problem::Changed)));
    assert_eq!(fs::read_to_string(&a).unwrap(), "other");
    assert_eq!(fs::read_to_string(&b).unwrap(), "photo");
}

#[test]
fn files_and_folders_are_told_apart_by_more_than_their_paths() {
    let folder = tempfile::tempdir().unwrap();
    let (a, b) = (folder.path().join("a"), folder.path().join("b"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    assert!(is_same_folder(&a, &a.join("..").join("a")).unwrap());
    assert!(!is_same_folder(&a, &b).unwrap());
    assert!(is_same_drive(&a, &b).unwrap());
    for name in ["x.cr3", "y.cr3"] {
        fs::write(a.join(name), name).unwrap();
    }
    let listed = list(&a).unwrap();
    assert_eq!(listed.len(), 2);
    assert_ne!(listed[0].file, listed[1].file);
    let again = list(&a).unwrap();
    let numbers = |entries: &[Entry]| {
        let mut numbers: Vec<_> = entries.iter().map(|entry| entry.file).collect();
        numbers.sort();
        numbers
    };
    assert_eq!(numbers(&listed), numbers(&again));
}

#[cfg(windows)]
#[test]
fn a_file_that_another_app_keeps_open_stays_with_the_reason() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = tempfile::tempdir().unwrap();
    let (a, b) = (folder.path().join("a.cr3"), folder.path().join("b.cr3"));
    fs::write(&a, "photo").unwrap();
    // Shared with nobody.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&a)
        .unwrap();
    // It can still be told apart.
    stamp(&a).unwrap();
    let refused = rename_with(&a, &b, NO_HOOK).unwrap_err();
    assert!(matches!(Problem::new(refused, &[&a]), Problem::InUse));
    drop(held);
    assert_eq!(names(folder.path()), ["a.cr3"]);
    rename_with(&a, &b, NO_HOOK).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_is_not_given_a_name_that_it_keeps_for_itself() {
    use crate::platform::file::name_problem;
    for name in [
        "CON",
        "nul.cr3",
        "COM1.xmp",
        "a.",
        "a ",
        "a?.cr3",
        "a\\b",
        "conin$",
        "CONOUT$.cr3",
    ] {
        assert!(name_problem(name).is_some(), "{name}");
    }
    for name in [
        "a.cr3",
        "CONSOLE.cr3",
        "COM10.cr3",
        ".a",
        "a b.cr3",
        "Été.cr3",
    ] {
        assert_eq!(name_problem(name), None, "{name}");
    }
    let folder = tempfile::tempdir().unwrap();
    let (a, b) = (folder.path().join("a.cr3"), folder.path().join("NUL.cr3"));
    fs::write(&a, "photo").unwrap();
    let refused = rename_with(&a, &b, NO_HOOK).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidFilename);
    assert_eq!(names(folder.path()), ["a.cr3"]);
}

/// Why the test photos are dated by hand: Linux stamps files with a clock that
/// ticks every few thousandths of a second. Two files written one after the
/// other get one date there. On the drive of a Mac they never do.
#[cfg(target_os = "linux")]
#[test]
fn files_written_one_after_the_other_can_have_one_date() {
    let folder = tempfile::tempdir().unwrap();
    let mut same = 0;
    for number in 0..200 {
        let paths = ["a", "b"].map(|name| folder.path().join(format!("{name}{number}")));
        let dates = paths.each_ref().map(|path| {
            fs::write(path, "photo").unwrap();
            fs::metadata(path).unwrap().modified().unwrap()
        });
        same += usize::from(dates[0] == dates[1]);
    }
    assert!(same > 0, "no two of 200 pairs had one date");
}

/// Where folders have such rules: the drives of cameras have none.
#[test]
fn a_source_in_a_folder_that_cannot_be_written_stays_and_so_does_the_copy() {
    let folder = tempfile::tempdir().unwrap();
    let shoot = folder.path().join("shoot");
    fs::create_dir(&shoot).unwrap();
    let (a, b) = (shoot.join("a.cr3"), folder.path().join("b.cr3"));
    old_file(&a, "photo");
    crate::access::set_access(&shoot, 0o500);
    let result = placed(&a, &b).remove_source();
    let renamed = rename_new(&a, &folder.path().join("c.cr3"));
    crate::access::set_access(&shoot, 0o700);
    assert!(matches!(result, Err(Problem::Locked)));
    assert_eq!(renamed.unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!((read(&a), read(&b)), ("photo".into(), "photo".into()));
    assert_eq!(names(folder.path()), ["b.cr3", "shoot"]);
}

/// As ExifTool does on request. FAT and exFAT keep no other time to tell.
#[test]
fn a_change_shows_although_its_time_was_set_back() {
    let folder = tempfile::tempdir().unwrap();
    let (a, b) = (folder.path().join("a.cr3"), folder.path().join("b.cr3"));
    old_file(&a, "photo");
    let placed = placed(&a, &b);
    old_file(&a, "PHOTO");
    assert!(matches!(placed.remove_source(), Err(Problem::Changed)));
    assert_eq!(read(&a), "PHOTO");
}

/// Two names of one file, which not every drive can have. A plain rename
/// would report success and do nothing.
#[test]
fn a_second_name_of_the_same_file_counts_as_taken() {
    let folder = tempfile::tempdir().unwrap();
    let (a, b) = (folder.path().join("a.cr3"), folder.path().join("b.cr3"));
    write(&a, "photo");
    fs::hard_link(&a, &b).unwrap();
    let mut renames = vec![rename_new(&a, &b), rename_in_two_steps(&a, &b, NO_HOOK)];
    // Where this is the name that the file has, in another case. Not on
    // Windows, where a rename changes the one name also if there is a second.
    if cfg!(target_os = "macos") {
        renames.push(rename_in_two_steps(
            &a,
            &folder.path().join("A.CR3"),
            NO_HOOK,
        ));
    }
    for (nth, rename) in renames.into_iter().enumerate() {
        let kind = rename.map_err(|error| error.kind());
        assert_eq!(kind, Err(ErrorKind::AlreadyExists), "{nth}");
    }
    assert!(copy_now(&a, &b, NO_HOOK).is_err());
    assert_eq!(names(folder.path()), ["a.cr3", "b.cr3"]);
}

/// The way for drives without an exclusive rename, checked without one.
#[test]
fn renames_in_two_steps_without_overwriting() {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name);
    write(&path("a"), "photo");
    write(&path("b"), "by another app");
    let taken = rename_in_two_steps(&path("a"), &path("b"), NO_HOOK).unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::AlreadyExists);
    // Written after the name was claimed.
    let late = rename_in_two_steps(&path("a"), &path("c"), &|_, to| {
        write(to, "by another app");
        Ok(())
    });
    assert_eq!(late.unwrap_err().kind(), ErrorKind::AlreadyExists);
    assert_eq!(read(&path("c")), "by another app");
    // Another empty file in place of the claim.
    let replaced = rename_in_two_steps(&path("a"), &path("d"), &|_, to| {
        write(&path("new"), "");
        fs::rename(path("new"), to)
    });
    assert!(replaced.is_err());
    assert_eq!(names(folder.path()), ["a", "b", "c", "d"]);
    // The photo is not to be found: the empty file stays, since nobody can
    // say whether it is the photo itself.
    let gone = rename_in_two_steps(&path("a"), &path("e"), &|_, _| {
        fs::rename(path("a"), path("moved"))
    });
    assert_eq!(gone.unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(names(folder.path()), ["b", "c", "d", "e", "moved"]);

    rename_in_two_steps(&path("moved"), &path("a"), NO_HOOK).unwrap();
    rename_in_two_steps(&path("a"), &path("A"), NO_HOOK).unwrap();
    assert_eq!(read(&path("A")), "photo");
    assert_eq!(names(folder.path()), ["A", "b", "c", "d", "e"]);
}

#[test]
fn every_problem_has_a_reason_without_a_path() {
    let folder = tempfile::tempdir().unwrap();
    let there = folder.path().join("a.cr3");
    let away = folder.path().join("gone/a.cr3");
    let problem = |kind: ErrorKind, path: &Path| Problem::new(kind.into(), &[path]);
    for (problem, ends_all) in [
        (problem(ErrorKind::AlreadyExists, &there), false),
        (problem(ErrorKind::NotFound, &there), false),
        (problem(ErrorKind::PermissionDenied, &there), false),
        (problem(ErrorKind::CrossesDevices, &there), false),
        (problem(ErrorKind::FileTooLarge, &there), false),
        (problem(ErrorKind::Other, &there), false),
        (Problem::Changed, false),
        (Problem::Different, false),
        (problem(ErrorKind::NotFound, &away), true),
        // A drive pulled out answers with all kinds of errors.
        (problem(ErrorKind::Other, &away), true),
        (problem(ErrorKind::PermissionDenied, &away), true),
        (problem(ErrorKind::ReadOnlyFilesystem, &away), true),
        (Problem::Io(NOT_FLUSHED.into()), false),
        (Problem::Io(DATE_LOST.into()), false),
        (Problem::Io(NAME_IN_USE.into()), false),
        (problem(ErrorKind::ReadOnlyFilesystem, &there), true),
        (problem(ErrorKind::StorageFull, &there), true),
        (problem(ErrorKind::QuotaExceeded, &there), true),
        (Problem::Stopped, true),
    ] {
        assert_eq!(problem.ends_all(), ends_all, "{problem:?}");
        let reason = problem.reason();
        assert!(
            !reason.is_empty() && !reason.contains(['/', '\\']),
            "{reason}"
        );
    }
}

/// A drive pulled out can answer that something is locked. That is no reason
/// to go on with the next file.
#[test]
fn a_missing_folder_counts_more_than_the_error() {
    let folder = tempfile::tempdir().unwrap();
    let shoot = folder.path().join("shoot");
    fs::create_dir_all(shoot.join("raw")).unwrap();
    let path = shoot.join("raw/a.cr3");
    let problem = || Problem::new(ErrorKind::PermissionDenied.into(), &[folder.path(), &path]);
    assert!(matches!(problem(), Problem::Locked));
    // There, but not to be looked into.
    crate::access::set_access(&shoot, 0o000);
    let hidden = problem();
    crate::access::set_access(&shoot, 0o700);
    assert!(matches!(hidden, Problem::Locked), "{hidden:?}");
    fs::remove_dir_all(&shoot).unwrap();
    assert!(matches!(problem(), Problem::Gone));
}

#[test]
fn a_time_may_be_rounded_and_in_another_zone_but_not_lost() {
    let source = long_ago() + Duration::from_millis(1_999);
    let is_same = |copy: SystemTime| is_same_time(Some(source), Some(copy));
    let seconds = Duration::from_secs;
    for apart in [0, 1, 2, 3600, 3598, 3602, 14 * 3600] {
        assert!(is_same(source + seconds(apart)), "{apart}");
        assert!(is_same(source - seconds(apart)), "{apart}");
    }
    for apart in [3, 60, 1800, 3597, 3603, 15 * 3600, 24 * 3600, 1 << 30] {
        assert!(!is_same(source + seconds(apart)), "{apart}");
        assert!(!is_same(source - seconds(apart)), "{apart}");
    }
    assert!(!is_same_time(Some(source), None));
    assert!(!is_same_time(None, None));
}

#[test]
fn fills_a_block_from_small_reads() {
    let mut block = [0; 4];
    let mut reader = [1, 2]
        .as_slice()
        .chain([3].as_slice())
        .chain([4, 5].as_slice());
    assert_eq!(fill(&mut reader, &mut block).unwrap(), 4);
    assert_eq!(block, [1, 2, 3, 4]);
    assert_eq!(fill(&mut reader, &mut block).unwrap(), 1);
    assert_eq!(fill(&mut reader, &mut block).unwrap(), 0);
}
