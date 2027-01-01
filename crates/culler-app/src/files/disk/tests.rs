//! Every check in `checks` runs on the Mac's own drive, and, when ignored
//! tests are asked for, on small drives of the kinds that cameras and external
//! drives use. Those differ in what they can do and in how exactly they keep
//! times.

use std::cell::{Cell, RefCell};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::process::Command;
use std::time::{Duration, Instant};

use rustix::io::Errno;

use super::*;

use crate::files::tests::drive::Drive;
use crate::platform::file::with_created;

const NO_HOOK: Hook<'static> = &|_, _| Ok(());
/// Without a hook.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    rename_with(from, to, NO_HOOK)
}

const TAGS: &str = "com.apple.metadata:_kMDItemUserTags";

/// Runs each check of the list as a test of its own on the Mac's drive.
macro_rules! checks {
    ($($name:ident)*) => {
        $(#[test]
        fn $name() {
            let folder = tempfile::tempdir().unwrap();
            checks::$name(folder.path());
        })*

        const CHECKS: &[(&str, fn(&Path))] = &[$((stringify!($name), checks::$name)),*];
    };
}

checks! {
    renames_to_a_free_name
    renames_into_another_folder
    never_renames_over_a_file
    never_renames_over_a_name_that_differs_only_in_case
    changes_only_the_case_of_a_name
    changes_only_the_accents_form_of_a_name
    renaming_to_the_same_name_harms_nothing
    renames_a_file_of_no_length
    renaming_into_a_missing_folder_says_so
    renaming_a_missing_file_leaves_nothing
    a_locked_file_is_not_renamed
    a_rename_keeps_extended_attributes
    renames_only_regular_files
    a_file_that_appears_before_the_rename_survives
    leaves_no_empty_file_when_a_rename_fails
    copies_everything_about_a_file
    copies_files_of_every_length
    never_copies_over_a_file
    a_copy_onto_itself_does_nothing
    a_name_taken_before_the_copy_gets_it_stays
    copies_only_regular_files
    notices_a_source_that_changes_while_copying
    notices_a_source_that_changes_before_the_copy_gets_its_name
    notices_a_byte_that_differs_in_the_copy
    notices_a_copy_that_changes_before_it_gets_its_name
    stopping_a_copy_leaves_no_file
    a_failed_copy_leaves_no_file
    a_temporary_file_is_hidden
    a_long_name_can_be_copied
    removes_the_source_of_a_verified_copy
    keeps_a_source_that_changed
    keeps_a_source_that_changed_right_after_it_was_written
    keeps_a_source_whose_copy_is_gone
    keeps_a_source_whose_copy_changed
    keeps_a_source_that_is_its_own_copy
    keeps_a_locked_source
    keeps_a_source_whose_copy_the_drive_cannot_flush
    removes_a_source_although_the_drive_cannot_flush_folders
    keeps_a_source_whose_date_the_copy_lost
    checks_all_files_of_a_photo_before_any_source_goes
    never_copies_over_a_temporary_file
    lists_files_but_no_companions_or_folders
    tells_folders_apart
    finds_the_listed_names
}

fn check_on(kind: &str) {
    let drive = Drive::new(kind, 64);
    for (name, check) in CHECKS {
        eprintln!("{kind}: {name}");
        let folder = drive.path().join(name);
        fs::create_dir(&folder).unwrap();
        check(&folder);
    }
}

#[test]
#[ignore = "attaches a disk image"]
fn works_on_exfat() {
    check_on("ExFAT");
}

#[test]
#[ignore = "attaches a disk image"]
fn works_on_fat32() {
    check_on("MS-DOS FAT32");
}

#[test]
#[ignore = "attaches a disk image"]
fn works_on_hfs() {
    check_on("HFS+");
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
    set_modified(path, long_ago());
}

fn long_ago() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000)
}

fn set_modified(path: &Path, time: SystemTime) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

/// The names in a folder, sorted, without the companions that some drives make.
fn names(folder: &Path) -> Vec<String> {
    let mut names = all_names(folder);
    names.retain(|name| !name.starts_with("._"));
    names
}

fn all_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn lock(path: &Path, is_locked: bool) {
    let flag = if is_locked { "uchg" } else { "nouchg" };
    let status = Command::new("chflags").arg(flag).arg(path).status();
    assert!(status.unwrap().success());
}

fn copy_now<'a>(from: &Path, to: &Path, hook: Hook<'a>) -> Result<Copied<'a>, Problem> {
    let temporary = temporary_path(to);
    copy(from, to, &temporary, &AtomicBool::new(false), &|_| {}, hook)
}

/// Copies `from` to `to` in full, the source still there.
fn placed<'a>(from: &Path, to: &Path) -> Placed<'a> {
    copy_now(from, to, NO_HOOK).unwrap().place().unwrap()
}

mod checks {
    use super::*;

    pub fn renames_to_a_free_name(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        write(&a, "photo");
        rename_new(&a, &b).unwrap();
        assert_eq!(names(folder), ["b.cr3"]);
        assert_eq!(read(&b), "photo");
    }

    pub fn renames_into_another_folder(folder: &Path) {
        let other = folder.join("other");
        fs::create_dir(&other).unwrap();
        write(&folder.join("a.cr3"), "photo");
        rename_new(&folder.join("a.cr3"), &other.join("a.cr3")).unwrap();
        assert_eq!(names(folder), ["other"]);
        assert_eq!(read(&other.join("a.cr3")), "photo");
    }

    fn is_refused(a: &Path, b: &Path) {
        write(a, "one");
        write(b, "two");
        let error = rename_new(a, b).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert!(matches!(Problem::new(error, &[a, b]), Problem::Exists));
        assert_eq!((read(a), read(b)), ("one".into(), "two".into()));
    }

    pub fn never_renames_over_a_file(folder: &Path) {
        is_refused(&folder.join("a.cr3"), &folder.join("b.cr3"));
        // Not over an empty one either: it is not known whose it is.
        write(&folder.join("empty.cr3"), "");
        assert!(rename_new(&folder.join("a.cr3"), &folder.join("empty.cr3")).is_err());
        fs::create_dir(folder.join("folder.cr3")).unwrap();
        assert!(rename_new(&folder.join("a.cr3"), &folder.join("folder.cr3")).is_err());
        assert_eq!(names(folder), ["a.cr3", "b.cr3", "empty.cr3", "folder.cr3"]);
    }

    pub fn never_renames_over_a_name_that_differs_only_in_case(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("B.CR3"));
        write(&a, "one");
        write(&b, "two");
        let error = rename_new(&a, &folder.join("b.cr3")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(names(folder), ["B.CR3", "a.cr3"]);
        assert_eq!((read(&a), read(&b)), ("one".into(), "two".into()));
        // A file of that name in another folder is another file.
        let other = folder.join("other");
        fs::create_dir(&other).unwrap();
        write(&other.join("A.CR3"), "three");
        assert!(rename_new(&a, &other.join("a.cr3")).is_err());
        assert_eq!(read(&other.join("A.CR3")), "three");
    }

    pub fn changes_only_the_case_of_a_name(folder: &Path) {
        write(&folder.join("a.cr3"), "photo");
        rename_new(&folder.join("a.cr3"), &folder.join("A.CR3")).unwrap();
        assert_eq!(names(folder), ["A.CR3"]);
        assert_eq!(read(&folder.join("A.CR3")), "photo");
    }

    /// The drive may keep the form it had, but the file must stay.
    pub fn changes_only_the_accents_form_of_a_name(folder: &Path) {
        write(&folder.join("caf\u{e9}.cr3"), "photo");
        rename_new(
            &folder.join("caf\u{e9}.cr3"),
            &folder.join("cafe\u{301}.cr3"),
        )
        .unwrap();
        assert_eq!(names(folder).len(), 1);
        assert_eq!(read(&folder.join("caf\u{e9}.cr3")), "photo");
    }

    pub fn renaming_to_the_same_name_harms_nothing(folder: &Path) {
        let a = folder.join("a.cr3");
        write(&a, "photo");
        let _ = rename_new(&a, &a);
        assert_eq!(names(folder), ["a.cr3"]);
        assert_eq!(read(&a), "photo");
    }

    pub fn renames_a_file_of_no_length(folder: &Path) {
        write(&folder.join("a.xmp"), "");
        rename_new(&folder.join("a.xmp"), &folder.join("b.xmp")).unwrap();
        assert_eq!(names(folder), ["b.xmp"]);
    }

    pub fn renaming_into_a_missing_folder_says_so(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("gone/a.cr3"));
        write(&a, "photo");
        let problem = Problem::new(rename_new(&a, &b).unwrap_err(), &[&a, &b]);
        assert!(matches!(problem, Problem::Gone), "{problem:?}");
        assert!(problem.reason().contains("folder is missing"));
        assert_eq!(names(folder), ["a.cr3"]);
    }

    pub fn renaming_a_missing_file_leaves_nothing(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        let problem = Problem::new(rename_new(&a, &b).unwrap_err(), &[&a, &b]);
        assert!(problem.reason().contains("no longer there"));
        assert!(!problem.ends_all());
        assert_eq!(names(folder), [""; 0]);
    }

    pub fn a_locked_file_is_not_renamed(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        write(&a, "photo");
        lock(&a, true);
        let result = rename_new(&a, &b);
        lock(&a, false);
        let problem = Problem::new(result.unwrap_err(), &[&a, &b]);
        assert!(matches!(problem, Problem::Locked), "{problem:?}");
        assert!(problem.reason().contains("locked"));
        assert_eq!(names(folder), ["a.cr3"]);
        assert_eq!(read(&a), "photo");
    }

    pub fn a_rename_keeps_extended_attributes(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        write(&a, "photo");
        xattr::set(&a, TAGS, b"Red").unwrap();
        // The companion of a file that is gone.
        write(&folder.join("._b.cr3"), "stale");
        rename_new(&a, &b).unwrap();
        assert_eq!(xattr::get(&b, TAGS).unwrap().unwrap(), b"Red");
        assert!(!all_names(folder).contains(&"._a.cr3".to_owned()));
    }

    pub fn renames_only_regular_files(folder: &Path) {
        write(&folder.join("a.cr3"), "photo");
        fs::create_dir(folder.join("shoot")).unwrap();
        symlink("a.cr3", folder.join("link.cr3")).unwrap();
        for name in ["shoot", "link.cr3"] {
            let error = rename_new(&folder.join(name), &folder.join("new")).unwrap_err();
            let problem = Problem::new(error, &[folder]);
            assert!(problem.reason().contains("not a regular file"));
        }
        assert_eq!(names(folder), ["a.cr3", "link.cr3", "shoot"]);
    }

    /// At each moment at which the rename can be overtaken.
    pub fn a_file_that_appears_before_the_rename_survives(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        for moment in 0..2 {
            write(&a, "photo");
            let calls = Cell::new(0);
            let result = rename_with(&a, &b, &|_, path| {
                if calls.replace(calls.get() + 1) == moment {
                    write(path, "by another app");
                }
                Ok(())
            });
            if calls.get() <= moment {
                // A drive that renames in one step has only one such moment.
                result.unwrap();
                continue;
            }
            assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
            assert_eq!(read(&a), "photo");
            assert_eq!(read(&b), "by another app");
            fs::remove_file(&b).unwrap();
        }
    }

    pub fn leaves_no_empty_file_when_a_rename_fails(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        write(&a, "photo");
        for moment in 0..2 {
            let calls = Cell::new(0);
            let result = rename_with(&a, &b, &|_, _| {
                if calls.replace(calls.get() + 1) == moment {
                    return Err(ErrorKind::Other.into());
                }
                Ok(())
            });
            if calls.get() > moment {
                assert_eq!(result.unwrap_err().kind(), ErrorKind::Other);
                assert_eq!(all_names(folder).len(), all_names_of_one(folder));
                assert_eq!(read(&a), "photo");
            }
        }
    }

    /// How many names one file with its companion takes, if it has one.
    fn all_names_of_one(folder: &Path) -> usize {
        1 + usize::from(folder.join("._a.cr3").exists())
    }

    pub fn copies_everything_about_a_file(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        let content: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
        old_file(&a, &content);
        xattr::set(&a, TAGS, b"Red").unwrap();
        fs::set_permissions(&a, fs::Permissions::from_mode(0o640)).unwrap();
        // Later than the change, as after a copy by another app.
        let created = long_ago() + Duration::from_secs(1000);
        let times = with_created(fs::FileTimes::new().set_modified(long_ago()), created);
        File::open(&a).unwrap().set_times(times).unwrap();
        let before = fs::metadata(&a).unwrap();
        assert_eq!(before.created().unwrap(), created);

        let copied = Cell::new(0);
        let moments = RefCell::new(Vec::new());
        let hook = |moment, _: &Path| {
            moments.borrow_mut().push(moment);
            Ok(())
        };
        let count = |bytes| copied.set(copied.get() + bytes);
        copy(
            &a,
            &b,
            &temporary_path(&b),
            &AtomicBool::new(false),
            &count,
            &hook,
        )
        .unwrap()
        .place()
        .unwrap();

        assert_eq!(copied.get(), content.len() as u64);
        assert_eq!(
            moments.borrow()[..3],
            [Moment::Copied, Moment::Verified, Moment::BeforeName]
        );
        assert!(fs::read(&a).unwrap() == content);
        assert!(fs::read(&b).unwrap() == content);
        assert_eq!(names(folder), ["a.cr3", "b.cr3"]);
        let after = fs::metadata(&b).unwrap();
        assert_eq!(after.permissions(), before.permissions());
        assert_eq!(after.modified().unwrap(), long_ago());
        assert_eq!(after.created().unwrap(), created);
        assert_eq!(xattr::get(&b, TAGS).unwrap().unwrap(), b"Red");
    }

    pub fn copies_files_of_every_length(folder: &Path) {
        for length in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1] {
            let (a, b) = (folder.join("a"), folder.join(length.to_string()));
            write(&a, vec![7; length]);
            placed(&a, &b).remove_source().unwrap();
            assert!(fs::read(&b).unwrap() == vec![7; length]);
            assert!(!a.exists());
        }
    }

    pub fn never_copies_over_a_file(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("B.CR3"));
        write(&a, "one");
        write(&b, "two");
        for name in ["B.CR3", "b.cr3"] {
            // Found before any time is spent on the copy.
            let hook = |_, _: &Path| panic!("it was copied");
            let result = copy_now(&a, &folder.join(name), &hook);
            assert!(matches!(result, Err(Problem::Exists)));
        }
        assert_eq!((read(&a), read(&b)), ("one".into(), "two".into()));
        assert_eq!(names(folder), ["B.CR3", "a.cr3"]);
    }

    /// The target is the photo's own folder, by another spelling or a link.
    pub fn a_copy_onto_itself_does_nothing(folder: &Path) {
        let shoot = folder.join("shoot");
        fs::create_dir(&shoot).unwrap();
        symlink("shoot", folder.join("link")).unwrap();
        let a = shoot.join("a.cr3");
        write(&a, "photo");
        for alias in [
            "shoot/a.cr3",
            "SHOOT/A.CR3",
            "link/a.cr3",
            "shoot/../link/a.cr3",
        ] {
            let alias = folder.join(alias);
            assert!(matches!(
                copy_now(&a, &alias, NO_HOOK),
                Err(Problem::Exists)
            ));
            let _ = rename_new(&a, &alias);
            assert_eq!(names(&shoot).len(), 1);
            assert_eq!(read(&a), "photo");
        }
    }

    pub fn a_name_taken_before_the_copy_gets_it_stays(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let copied = copy_now(&a, &b, NO_HOOK).unwrap();
        write(&b, "by another app");
        assert!(matches!(copied.place(), Err(Problem::Exists)));
        assert_eq!(read(&a), "photo");
        assert_eq!(read(&b), "by another app");
        assert_eq!(names(folder), ["a.cr3", "b.cr3"]);
    }

    pub fn copies_only_regular_files(folder: &Path) {
        write(&folder.join("a.cr3"), "photo");
        fs::create_dir(folder.join("shoot")).unwrap();
        symlink("a.cr3", folder.join("link.cr3")).unwrap();
        for name in ["shoot", "link.cr3"] {
            let problem = copy_now(&folder.join(name), &folder.join("new"), NO_HOOK)
                .err()
                .unwrap();
            assert!(problem.reason().contains("not a regular file"));
        }
        assert_eq!(names(folder), ["a.cr3", "link.cr3", "shoot"]);
    }

    /// Longer, shorter, of the same length, and replaced by another file.
    fn changes() -> [&'static dyn Fn(&Path); 4] {
        [
            &|path| write(path, "photo, edited"),
            &|path| write(path, "ph"),
            &|path| write(path, "PHOTO"),
            &|path| {
                let new = path.with_extension("new");
                old_file(&new, "PHOTO");
                fs::rename(&new, path).unwrap();
            },
        ]
    }

    pub fn notices_a_source_that_changes_while_copying(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        for change in changes() {
            for at in [Moment::Copied, Moment::Verified] {
                old_file(&a, "photo");
                let hook = |moment, _: &Path| {
                    if moment == at {
                        change(&a);
                    }
                    Ok(())
                };
                let result = copy_now(&a, &b, &hook);
                assert!(matches!(result, Err(Problem::Changed)));
                assert_eq!(names(folder), ["a.cr3"]);
            }
        }
    }

    pub fn notices_a_source_that_changes_before_the_copy_gets_its_name(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        for change in changes() {
            old_file(&a, "photo");
            let copied = copy_now(&a, &b, NO_HOOK).unwrap();
            change(&a);
            assert!(matches!(copied.place(), Err(Problem::Changed)));
            assert_eq!(names(folder), ["a.cr3"]);
        }
    }

    pub fn notices_a_byte_that_differs_in_the_copy(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, vec![7; 2 * BLOCK]);
        for (offset, byte) in [(0, 6), (BLOCK as u64, 6), (2 * BLOCK as u64, 7)] {
            let hook = |moment, path: &Path| {
                if moment == Moment::Copied {
                    use std::os::unix::fs::FileExt;
                    let file = File::options().write(true).open(path)?;
                    file.write_all_at(&[byte], offset)?;
                }
                Ok(())
            };
            let result = copy_now(&a, &b, &hook);
            assert!(matches!(result, Err(Problem::Different)));
            assert_eq!(names(folder), ["a.cr3"]);
        }
    }

    pub fn notices_a_copy_that_changes_before_it_gets_its_name(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let copied = copy_now(&a, &b, NO_HOOK).unwrap();
        write(&copied.temporary, "damaged");
        assert!(matches!(copied.place(), Err(Problem::Different)));
        let copied = copy_now(&a, &b, NO_HOOK).unwrap();
        fs::remove_file(&copied.temporary).unwrap();
        assert!(matches!(copied.place(), Err(Problem::Different)));
        assert_eq!(names(folder), ["a.cr3"]);
    }

    pub fn stopping_a_copy_leaves_no_file(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, vec![7; 3 * BLOCK]);
        xattr::set(&a, TAGS, b"Red").unwrap();
        let before = all_names(folder);

        // While writing.
        let stop = AtomicBool::new(false);
        let blocks = Cell::new(0);
        let count = |_| {
            blocks.set(blocks.get() + 1);
            stop.store(true, Ordering::Relaxed);
        };
        let result = copy(&a, &b, &temporary_path(&b), &stop, &count, NO_HOOK);
        assert!(matches!(result, Err(Problem::Stopped)));
        assert_eq!(blocks.get(), 1);
        assert_eq!(all_names(folder), before);

        // While verifying.
        let stop = AtomicBool::new(false);
        let hook = |moment, _: &Path| {
            assert_eq!(moment, Moment::Copied);
            stop.store(true, Ordering::Relaxed);
            Ok(())
        };
        let result = copy(&a, &b, &temporary_path(&b), &stop, &|_| {}, &hook);
        assert!(matches!(result, Err(Problem::Stopped)));
        assert_eq!(all_names(folder), before);
    }

    pub fn a_failed_copy_leaves_no_file(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        xattr::set(&a, TAGS, b"Red").unwrap();
        let before = all_names(folder);
        for at in [Moment::Copied, Moment::Verified, Moment::BeforeName] {
            let hook = |moment, _: &Path| {
                if moment == at {
                    return Err(ErrorKind::StorageFull.into());
                }
                Ok(())
            };
            let result = copy_now(&a, &b, &hook).and_then(Copied::place);
            assert!(matches!(result, Err(Problem::Full)));
            assert_eq!(all_names(folder), before);
        }
        // One that is given up.
        drop(copy_now(&a, &b, NO_HOOK).unwrap());
        assert_eq!(all_names(folder), before);
    }

    pub fn a_temporary_file_is_hidden(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let planned = temporary_path(&b);
        assert_ne!(planned, temporary_path(&b));
        let stop = AtomicBool::new(false);
        let copied = copy(&a, &b, &planned, &stop, &|_| {}, NO_HOOK).unwrap();
        let path: &Path = &copied.temporary;
        assert_eq!(path, planned);
        assert_eq!(path.parent(), Some(folder));
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(".b.cr3."), "{name}");
        assert!(name.ends_with(".culler-tmp"), "{name}");
        // Saving a sidecar removes old files whose random part has 6 letters.
        assert_eq!(name.len(), ".b.cr3..culler-tmp".len() + 8);
        assert!(!b.exists());
    }

    pub fn a_long_name_can_be_copied(folder: &Path) {
        let name = "\u{e9}".repeat(110) + ".cr3";
        let (a, b) = (folder.join("a.cr3"), folder.join(name));
        old_file(&a, "photo");
        placed(&a, &b);
        assert_eq!(read(&b), "photo");
    }

    pub fn removes_the_source_of_a_verified_copy(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        xattr::set(&a, TAGS, b"Red").unwrap();
        placed(&a, &b).remove_source().unwrap();
        assert_eq!(names(folder), ["b.cr3"]);
        assert!(!all_names(folder).contains(&"._a.cr3".to_owned()));
        assert_eq!(read(&b), "photo");
        assert_eq!(xattr::get(&b, TAGS).unwrap().unwrap(), b"Red");
    }

    pub fn keeps_a_source_that_changed(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        for change in changes() {
            old_file(&a, "photo");
            let placed = placed(&a, &b);
            change(&a);
            let changed = read(&a);
            assert!(matches!(placed.remove_source(), Err(Problem::Changed)));
            assert_eq!(read(&a), changed);
            assert_eq!(read(&b), "photo");
            fs::remove_file(&b).unwrap();
        }
        // At the last moment.
        old_file(&a, "photo");
        let hook = |moment, path: &Path| {
            if moment == Moment::BeforeRemove {
                write(path, "edited");
            }
            Ok(())
        };
        let placed = copy_now(&a, &b, &hook).unwrap().place().unwrap();
        assert!(matches!(placed.remove_source(), Err(Problem::Changed)));
        assert_eq!(read(&a), "edited");
        // Gone by itself.
        fs::remove_file(&a).unwrap();
        assert!(placed.remove_source().is_err());
        assert_eq!(read(&b), "photo");
    }

    /// Some drives keep times in steps of two seconds, so that a second
    /// change right after the first does not show.
    pub fn keeps_a_source_that_changed_right_after_it_was_written(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        write(&a, "photo");
        let time = fs::metadata(&a).unwrap().modified().unwrap();
        let copied = copy_now(&a, &b, NO_HOOK).unwrap();
        write(&a, "PHOTO");
        set_modified(&a, time);
        assert!(matches!(copied.place(), Err(Problem::Changed)));

        let placed = placed(&a, &b);
        write(&a, "photo");
        set_modified(&a, time);
        assert!(matches!(placed.remove_source(), Err(Problem::Changed)));
        assert_eq!(read(&a), "photo");
        assert_eq!(read(&b), "PHOTO");
    }

    pub fn keeps_a_source_whose_copy_is_gone(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let placed = placed(&a, &b);
        fs::rename(&b, folder.join("c.cr3")).unwrap();
        assert!(matches!(placed.remove_source(), Err(Problem::Different)));
        assert_eq!(read(&a), "photo");
    }

    pub fn keeps_a_source_whose_copy_changed(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        for change in changes() {
            old_file(&a, "photo");
            let placed = placed(&a, &b);
            change(&b);
            assert!(matches!(placed.remove_source(), Err(Problem::Different)));
            assert_eq!(read(&a), "photo");
            fs::remove_file(&b).unwrap();
        }
    }

    /// It cannot come to this by the usual way. The last line of defence.
    pub fn keeps_a_source_that_is_its_own_copy(folder: &Path) {
        let shoot = folder.join("shoot");
        fs::create_dir(&shoot).unwrap();
        symlink("shoot", folder.join("link")).unwrap();
        let (a, b) = (shoot.join("a.cr3"), folder.join("link/a.cr3"));
        old_file(&a, "photo");
        let placed = Placed {
            source: Source::look(&a, &fs::symlink_metadata(&a).unwrap()).unwrap(),
            to: b.clone(),
            stamp: Stamp::of(&b).unwrap(),
            hash: blake3::hash(b"photo"),
            hook: NO_HOOK,
        };
        assert!(placed.can_remove_source().is_err());
        assert!(placed.remove_source().is_err());
        assert_eq!(read(&a), "photo");
    }

    pub fn keeps_a_locked_source(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        lock(&a, true);
        let placed = placed(&a, &b);
        let result = placed.remove_source();
        lock(&a, false);
        assert!(matches!(result, Err(Problem::Locked)));
        assert_eq!((read(&a), read(&b)), ("photo".into(), "photo".into()));
    }

    pub fn keeps_a_source_whose_copy_the_drive_cannot_flush(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let refusal = Cell::new(Errno::NOTSUP);
        let (asked, refused) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        // Refuses each path in `refused` as many times as it is there.
        let hook = |moment, path: &Path| {
            if moment != Moment::Flush {
                return Ok(());
            }
            asked.borrow_mut().push(path.to_owned());
            let mut refused = refused.borrow_mut();
            match refused.iter().position(|other| other == path) {
                Some(index) => {
                    refused.remove(index);
                    Err(refusal.get().into())
                }
                None => Ok(()),
            }
        };
        let placed = copy_now(&a, &b, &hook).unwrap().place().unwrap();
        for check in [Placed::can_remove_source, Placed::remove_source] {
            refusal.set(Errno::NOTSUP);
            *refused.borrow_mut() = vec![b.clone(); 2];
            let problem = check(&placed).unwrap_err();
            assert!(problem.reason().contains("safely stored"), "{problem:?}");
            assert!(!problem.ends_all());
            // A real error is not passed over for the second best way.
            for error in [Errno::IO, Errno::ACCESS, Errno::NOSPC, Errno::STALE] {
                refusal.set(error);
                for path in [&b, folder] {
                    *refused.borrow_mut() = vec![path.to_owned()];
                    assert!(check(&placed).is_err(), "{error}: {path:?}");
                }
            }
        }
        assert_eq!((read(&a), read(&b)), ("photo".into(), "photo".into()));

        // The second best way will do.
        refusal.set(Errno::NOTSUP);
        *refused.borrow_mut() = vec![b.clone(), folder.to_owned()];
        asked.borrow_mut().clear();
        placed.remove_source().unwrap();
        assert_eq!(*asked.borrow(), [&b, &b, folder, folder]);
        assert!(!a.exists());
        assert_eq!(read(&b), "photo");
    }

    /// As on some network drives.
    pub fn removes_a_source_although_the_drive_cannot_flush_folders(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        for refusal in [Errno::NOTSUP, Errno::OPNOTSUPP, Errno::INVAL, Errno::NOTTY] {
            old_file(&a, "photo");
            let refused = Cell::new(0);
            let hook = |moment, path: &Path| {
                if moment == Moment::Flush && path == folder {
                    refused.set(refused.get() + 1);
                    return Err(refusal.into());
                }
                Ok(())
            };
            let placed = copy_now(&a, &b, &hook).unwrap().place().unwrap();
            placed.can_remove_source().unwrap();
            placed.remove_source().unwrap();
            assert_eq!(refused.get(), 4, "both ways, each time");
            assert!(!a.exists());
            assert_eq!(read(&b), "photo");
            fs::remove_file(&b).unwrap();
        }
    }

    pub fn checks_all_files_of_a_photo_before_any_source_goes(folder: &Path) {
        let path = |name: &str| folder.join(name);
        old_file(&path("a.xmp"), "stars");
        old_file(&path("a.cr3"), "photo");
        let hook = |moment, _: &Path| {
            assert_ne!(moment, Moment::BeforeRemove, "it only checks");
            Ok(())
        };
        let sidecar = copy_now(&path("a.xmp"), &path("b.xmp"), NO_HOOK);
        let sidecar = sidecar.unwrap().place().unwrap();
        let photo = copy_now(&path("a.cr3"), &path("b.cr3"), &hook);
        let photo = photo.unwrap().place().unwrap();
        for placed in [&sidecar, &photo] {
            placed.can_remove_source().unwrap();
        }
        assert_eq!(names(folder), ["a.cr3", "a.xmp", "b.cr3", "b.xmp"]);

        // The removal does not rely on an earlier check.
        write(&path("a.xmp"), "edited");
        assert!(matches!(sidecar.remove_source(), Err(Problem::Changed)));
        assert!(matches!(sidecar.can_remove_source(), Err(Problem::Changed)));
        fs::rename(path("b.cr3"), path("c.cr3")).unwrap();
        assert!(matches!(photo.can_remove_source(), Err(Problem::Different)));
        assert_eq!(names(folder), ["a.cr3", "a.xmp", "b.xmp", "c.cr3"]);
        assert_eq!(read(&path("a.xmp")), "edited");
    }

    pub fn keeps_a_source_whose_date_the_copy_lost(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let mut placed = placed(&a, &b);
        // As if the drive had not taken the time when the copy was made.
        set_modified(&b, SystemTime::now());
        placed.stamp = Stamp::of(&b).unwrap();
        for check in [Placed::can_remove_source, Placed::remove_source] {
            let problem = check(&placed).unwrap_err();
            assert!(problem.reason().contains("date"), "{problem:?}");
        }
        assert_eq!((read(&a), read(&b)), ("photo".into(), "photo".into()));
    }

    /// Whosever it is, it is neither written to nor deleted.
    pub fn never_copies_over_a_temporary_file(folder: &Path) {
        let (a, b) = (folder.join("a.cr3"), folder.join("b.cr3"));
        old_file(&a, "photo");
        let temporary = temporary_path(&b);
        assert!(!temporary.exists());
        write(&temporary, "other");
        let stop = AtomicBool::new(false);
        let problem = copy(&a, &b, &temporary, &stop, &|_| {}, NO_HOOK)
            .err()
            .unwrap();
        assert!(problem.reason().contains("temporary file"), "{problem:?}");
        assert_eq!(read(&temporary), "other");
        assert!(!b.exists());
    }

    pub fn lists_files_but_no_companions_or_folders(folder: &Path) {
        write(&folder.join("a.cr3"), "photo");
        write(&folder.join(".hidden"), "x");
        write(&folder.join("._a.cr3"), "companion");
        fs::create_dir(folder.join("shoot")).unwrap();
        symlink("nowhere", folder.join("link.cr3")).unwrap();
        let mut entries = list(folder).unwrap();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let found: Vec<_> = entries
            .iter()
            .map(|e| (e.path.file_name().unwrap().to_str().unwrap(), e.is_link))
            .collect();
        assert_eq!(
            found,
            [(".hidden", false), ("a.cr3", false), ("link.cr3", true)]
        );
        assert_eq!(entries[1].size, 5);
        assert!(list(&folder.join("gone")).is_err());
    }

    pub fn tells_folders_apart(folder: &Path) {
        let (one, two) = (folder.join("one"), folder.join("two"));
        fs::create_dir(&one).unwrap();
        fs::create_dir(&two).unwrap();
        symlink("one", folder.join("link")).unwrap();
        for alias in ["one", "ONE", "link", "two/../one", "one/."] {
            assert!(is_same_folder(&one, &folder.join(alias)).unwrap());
        }
        assert!(!is_same_folder(&one, &two).unwrap());
        assert!(!is_same_folder(&one, folder).unwrap());
        assert!(is_same_folder(&one, &folder.join("gone")).is_err());
        // Two files are not folders, even if they are the same.
        write(&folder.join("a"), "x");
        assert!(is_same_folder(&folder.join("a"), &folder.join("a")).is_err());

        assert!(is_same_drive(&one, &two).unwrap());
        assert!(is_same_drive(&one, &folder.join("gone")).is_err());
    }

    pub fn finds_the_listed_names(folder: &Path) {
        write(&folder.join("caf\u{e9}.cr3"), "photo");
        write(&folder.join("B.CR3"), "photo");
        let paths = [
            "cafe\u{301}.cr3",
            "caf\u{e9}.cr3",
            "b.cr3",
            "B.CR3",
            "gone.cr3",
        ];
        let listed = listed_names(&paths.map(|name| folder.join(name)));
        let real = names(folder);
        assert_eq!(real.len(), 2);
        let accented = folder.join(&real[1]);
        assert_eq!(listed[..2], [accented.clone(), accented]);
        assert_eq!(listed[2..4], [folder.join("B.CR3"), folder.join("B.CR3")]);
        assert_eq!(listed[4], folder.join("gone.cr3"));
        assert_eq!(
            listed_names(&[folder.join("gone/a")]),
            [folder.join("gone/a")]
        );
    }
}

/// Only on the Mac's own drive: others have no permissions.
#[test]
fn a_source_in_a_folder_that_cannot_be_written_stays_and_so_does_the_copy() {
    let folder = tempfile::tempdir().unwrap();
    let shoot = folder.path().join("shoot");
    fs::create_dir(&shoot).unwrap();
    let (a, b) = (shoot.join("a.cr3"), folder.path().join("b.cr3"));
    old_file(&a, "photo");
    fs::set_permissions(&shoot, fs::Permissions::from_mode(0o500)).unwrap();
    let result = placed(&a, &b).remove_source();
    let renamed = rename_new(&a, &folder.path().join("c.cr3"));
    fs::set_permissions(&shoot, fs::Permissions::from_mode(0o700)).unwrap();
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
    for rename in [
        rename_new(&a, &b),
        rename_in_two_steps(&a, &b, NO_HOOK),
        rename_in_two_steps(&a, &folder.path().join("A.CR3"), NO_HOOK),
    ] {
        assert_eq!(rename.unwrap_err().kind(), ErrorKind::AlreadyExists);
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
        assert!(!reason.is_empty() && !reason.contains('/'), "{reason}");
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
    fs::set_permissions(&shoot, fs::Permissions::from_mode(0o000)).unwrap();
    let hidden = problem();
    fs::set_permissions(&shoot, fs::Permissions::from_mode(0o700)).unwrap();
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

/// Times that a drive must round, and one before the first that FAT knows,
/// as from a camera whose clock was never set.
#[test]
#[ignore = "attaches a disk image"]
fn a_move_is_refused_for_a_lost_date_but_not_for_a_rounded_one() {
    for (kind, keeps_1975) in [("ExFAT", false), ("MS-DOS FAT32", false), ("HFS+", true)] {
        let drive = Drive::new(kind, 64);
        let mac = tempfile::tempdir().unwrap();
        let (here, there) = (mac.path().join("a.cr3"), drive.path().join("a.cr3"));
        // In winter and in summer, just before and after a full step.
        for days in [0, 180] {
            for milliseconds in [1, 999, 1_001, 1_999] {
                write(&here, "photo");
                let time = long_ago()
                    + Duration::from_secs(days * 24 * 3600)
                    + Duration::from_millis(milliseconds);
                set_modified(&here, time);
                placed(&here, &there).remove_source().unwrap();
                assert!(!here.exists());
                fs::remove_file(&there).unwrap();
            }
        }
        write(&here, "photo");
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(5 * 365 * 24 * 3600);
        set_modified(&here, time);
        let result = placed(&here, &there).remove_source();
        assert_eq!(result.is_ok(), keeps_1975, "{kind}: {result:?}");
        assert_eq!(here.exists(), !keeps_1975);
        assert_eq!(read(&there), "photo");
    }
}

/// To another drive and back, as a move there and its undo.
#[test]
#[ignore = "attaches a disk image"]
fn moves_to_another_drive_and_back() {
    for kind in ["ExFAT", "MS-DOS FAT32", "HFS+"] {
        let drive = Drive::new(kind, 64);
        let mac = tempfile::tempdir().unwrap();
        let (here, there) = (
            mac.path().join("\u{e9}.cr3"),
            drive.path().join("\u{e9}.cr3"),
        );
        assert!(!is_same_drive(mac.path(), &drive.path()).unwrap());
        assert!(!is_same_folder(mac.path(), &drive.path()).unwrap());
        let content = vec![7; 5 * BLOCK / 2];
        old_file(&here, &content);
        xattr::set(&here, TAGS, b"Red").unwrap();

        let error = rename_new(&here, &there).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::CrossesDevices, "{kind}");
        assert_eq!(
            (names(mac.path()).len(), drive.path().read_dir().is_ok()),
            (1, true)
        );
        assert!(!there.exists(), "{kind}");

        for (from, to) in [(&here, &there), (&there, &here)] {
            placed(from, to).remove_source().unwrap();
            assert!(!from.exists());
            assert!(fs::read(to).unwrap() == content);
            let metadata = fs::metadata(to).unwrap();
            assert_eq!(metadata.modified().unwrap(), long_ago(), "{kind}");
            assert_eq!(xattr::get(to, TAGS).unwrap().unwrap(), b"Red");
        }
    }
}

/// The drive is unplugged and plugged in again between the steps, and has
/// another number then.
#[test]
#[ignore = "attaches a disk image"]
fn goes_on_after_the_drive_was_plugged_in_again() {
    for kind in ["ExFAT", "HFS+"] {
        let mut drive = Drive::new(kind, 64);
        let mac = tempfile::tempdir().unwrap();
        let (here, there) = (mac.path().join("a.cr3"), drive.path().join("a.cr3"));
        old_file(&here, "photo");
        let mut replug = || {
            let number = |drive: &Drive| fs::metadata(drive.path()).unwrap().dev();
            let before = number(&drive);
            // Others take the numbers that are free, until it gets a new one.
            let mut others = Vec::new();
            for _ in 0..4 {
                drive.detach();
                others.push(Drive::new(kind, 64));
                drive.attach(false);
                if number(&drive) != before {
                    return;
                }
            }
            panic!("{kind}: the number stayed, so this proves nothing");
        };
        for (from, to) in [(&here, &there), (&there, &here)] {
            let copied = copy_now(from, to, NO_HOOK).unwrap();
            replug();
            let placed = copied.place().unwrap();
            replug();
            placed.remove_source().unwrap();
            assert_eq!(read(to), "photo", "{kind}");
            assert!(!from.exists());
        }
    }
}

#[test]
#[ignore = "attaches a disk image"]
fn a_full_drive_keeps_the_source_and_no_piece_of_the_copy() {
    for kind in ["ExFAT", "HFS+"] {
        let drive = Drive::new(kind, 16);
        let mac = tempfile::tempdir().unwrap();
        let (from, to) = (mac.path().join("a.cr3"), drive.path().join("a.cr3"));
        old_file(&from, vec![7; 20 * BLOCK]);
        let problem = copy_now(&from, &to, NO_HOOK).err().unwrap();
        assert!(matches!(problem, Problem::Full), "{kind}: {problem:?}");
        assert!(from.exists());
        let left = names(&drive.path());
        assert!(!left.iter().any(|name| name.contains("a.cr3")), "{left:?}");
    }
}

#[test]
#[ignore = "attaches a disk image"]
fn a_read_only_drive_says_so() {
    let mut drive = Drive::new("ExFAT", 16);
    let mac = tempfile::tempdir().unwrap();
    let there = drive.path().join("a.cr3");
    old_file(&there, "photo");
    drive.detach();
    drive.attach(true);
    let here = mac.path().join("a.cr3");
    let is_read_only =
        |problem: Problem| matches!(problem, Problem::ReadOnly) && problem.ends_all();
    let renamed = rename_new(&there, &drive.path().join("b.cr3")).unwrap_err();
    assert!(is_read_only(Problem::new(renamed, &[&there])));
    assert!(is_read_only(
        placed(&there, &here).remove_source().unwrap_err()
    ));
    let back = copy_now(&here, &drive.path().join("c.cr3"), NO_HOOK);
    assert!(is_read_only(back.err().unwrap()));
    assert_eq!(
        (read(&there), read(&here)),
        ("photo".into(), "photo".into())
    );
}

/// Whoever has named them, and however the path was found out.
#[test]
#[ignore = "attaches a disk image"]
fn photos_with_accents_leave_an_exfat_drive() {
    let drive = Drive::new("ExFAT", 16);
    let mac = tempfile::tempdir().unwrap();
    let forms = ["\u{e9}t\u{e9}", "e\u{301}te\u{301}"];
    for (n, (made, asked)) in forms.iter().zip(forms.iter().rev()).enumerate() {
        for (m, asked) in [made, asked].into_iter().enumerate() {
            let name = |form| format!("{form}{n}{m}.cr3");
            old_file(&drive.path().join(name(made)), "photo");
            let from = drive.path().join(name(asked));
            let to = mac.path().join(name(asked));
            placed(&from, &to).remove_source().unwrap();
            assert!(!from.exists());
            assert_eq!(read(&to), "photo");
        }
    }
}

/// The drive goes away in the middle, once the target and once the source.
#[test]
#[ignore = "attaches a disk image"]
fn a_drive_that_goes_away_ends_all_and_the_source_stays() {
    for is_target in [true, false] {
        let mut drive = Drive::new("ExFAT", 64);
        let mac = tempfile::tempdir().unwrap();
        let folder = drive.path().join("shoot");
        fs::create_dir(&folder).unwrap();
        let mut ends = [folder.join("a.cr3"), mac.path().join("a.cr3")];
        if is_target {
            ends.reverse();
        }
        let [from, to] = ends;
        old_file(&from, vec![7; 4 * BLOCK]);
        let away = Cell::new(Some(&mut drive));
        let detach = |_| {
            if let Some(drive) = away.take() {
                drive.detach();
            }
        };
        let result = copy(
            &from,
            &to,
            &temporary_path(&to),
            &AtomicBool::new(false),
            &detach,
            NO_HOOK,
        );
        let problem = result.err().unwrap();
        assert!(matches!(problem, Problem::Gone), "{problem:?}");
        assert!(problem.ends_all());
        assert!(!to.exists());
        assert_eq!(names(mac.path()).len(), usize::from(is_target));
        drive.attach(false);
        assert!(fs::read(&from).unwrap() == vec![7; 4 * BLOCK]);
        assert!(!to.exists());
    }
}

/// How fast a gigabyte is copied, with and without verifying it. Give the
/// folder in `CULLER_SPEED_FOLDER`.
#[test]
#[ignore = "a measurement"]
fn copy_speed() {
    let Some(folder) = std::env::var_os("CULLER_SPEED_FOLDER") else {
        return;
    };
    let folder = tempfile::tempdir_in(folder).unwrap();
    let (a, b) = (folder.path().join("a"), folder.path().join("b"));
    let mut file = File::create(&a).unwrap();
    let mut random = blake3::Hasher::new().finalize_xof();
    let mut block = vec![0; BLOCK];
    for _ in 0..1024 {
        random.fill(&mut block);
        file.write_all(&block).unwrap();
    }
    file.sync_all().unwrap();
    set_modified(&a, long_ago());
    let start = Instant::now();
    let written = Cell::new(Duration::ZERO);
    let hook = |moment, _: &Path| {
        if moment == Moment::Copied {
            written.set(start.elapsed());
        }
        Ok(())
    };
    let copied = copy_now(&a, &b, &hook);
    copied.unwrap().place().unwrap();
    let speed = |time: Duration| 1073.7 / time.as_secs_f64();
    println!(
        "1 GB: {:.0} MB/s without verifying, {:.0} MB/s with",
        speed(written.get()),
        speed(start.elapsed())
    );
}
