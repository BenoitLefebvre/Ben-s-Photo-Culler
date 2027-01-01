//! What must hold on every system, with nothing that only one of them has.

use std::sync::atomic::AtomicBool;

use super::*;

const NO_HOOK: Hook<'static> = &|_, _| Ok(());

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
    for name in ["CON", "nul.cr3", "COM1.xmp", "a.", "a ", "a?.cr3", "a\\b"] {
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
/// other get one date there, and on the Mac they never do.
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
