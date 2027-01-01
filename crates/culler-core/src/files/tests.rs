use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use culler_xmp::XmpData;

use super::*;
use crate::scan::arrange;
use crate::{Photo, SharedSidecar, SidecarPath};

mod random;

const UNCLAIMED: &str = "<x:xmpmeta xmlns:x='adobe:ns:meta/'/>";

/// The photos that a scan finds among `files`, by their contents.
fn scanned(files: &[(PathBuf, String)]) -> Vec<Photo> {
    let mut folders: Vec<&Path> = files.iter().filter_map(|(p, _)| p.parent()).collect();
    folders.sort_unstable();
    folders.dedup();
    let mut found = Vec::new();
    for folder in folders {
        let visible = files
            .iter()
            .filter(|(path, _)| path.parent() == Some(folder) && !name_of(path).starts_with('.'));
        let (sidecars, others): (Vec<_>, Vec<_>) =
            visible.partition(|(path, _)| has_extension(name_of(path), &["xmp"]));
        let photos = others.iter().filter_map(|(path, content)| {
            Some(Photo {
                id: PhotoId(0),
                primary: path.clone(),
                paired: Vec::new(),
                kind: kind_of(path)?,
                size: content.len() as u64,
                paired_size: 0,
                modified: SystemTime::UNIX_EPOCH,
                created: None,
                modified_day: 0,
                sidecar: SidecarPath {
                    path: PathBuf::new(),
                    exists: false,
                },
                shared_sidecar: SharedSidecar::None,
                xmp: XmpData::default(),
                captured: None,
                captured_nanos: None,
                problem: None,
                sidecar_problem: None,
            })
        });
        let paths = sidecars.iter().map(|(path, _)| path.clone()).collect();
        found.extend(arrange(photos.collect(), paths, |path| {
            let file = sidecars.iter().find(|(p, _)| p == path);
            Ok(file.unwrap().1.clone().into_bytes())
        }));
    }
    found.sort_by(|a, b| a.primary.cmp(&b.primary));
    for (id, photo) in (0..).zip(&mut found) {
        photo.id = PhotoId(id);
    }
    found
}

fn entries(files: &[(PathBuf, String)]) -> Vec<Entry> {
    let entry = |(path, content): &(PathBuf, String)| Entry {
        path: path.clone(),
        size: content.len() as u64,
        modified: SystemTime::UNIX_EPOCH,
        file: (1, 1),
        is_link: false,
    };
    files.iter().map(entry).collect()
}

fn files(names: &[&str]) -> Vec<(PathBuf, String)> {
    let file = |n: &&str| (Path::new("/p").join(n), UNCLAIMED.to_owned());
    names.iter().map(file).collect()
}

fn listing(names: &[&str]) -> Vec<Entry> {
    entries(&files(names))
}

/// The groups of all photos among these files, which must all have one.
fn all_groups(names: &[&str]) -> Vec<Group> {
    let files = files(names);
    let found = groups(&scanned(&files), &entries(&files));
    found.into_iter().map(Result::unwrap).collect()
}

fn photo(names: &[&str], primary: &str) -> Photo {
    let mut photos = scanned(&files(names)).into_iter();
    let primary = Path::new("/p").join(primary);
    photos.find(|p| p.primary == primary).unwrap()
}

fn short(path: &Path) -> String {
    let path = path.strip_prefix("/p").unwrap_or(path);
    // As unix writes it, which is how the tests name what they expect.
    path.display().to_string().replace('\\', "/")
}

fn members(group: &Group) -> Vec<String> {
    group.members.iter().map(|m| short(&m.path)).collect()
}

/// `A.CR3 > B.CR3` for each step of a unit.
fn steps(unit: &Unit) -> Vec<String> {
    let steps = unit.steps.iter();
    steps
        .map(|s| match &s.to {
            Some(to) => format!("{} > {}", short(&s.from), short(to)),
            None => format!("{} > Trash", short(&s.from)),
        })
        .collect()
}

fn all_steps(plan: &FilePlan) -> Vec<Vec<String>> {
    plan.units.iter().map(steps).collect()
}

fn moved(sources: &[&str], target: &[&str], on_clash: OnClash) -> FilePlan {
    let groups = all_groups(sources);
    plan_transfer(
        &groups,
        Path::new("/p/t"),
        &listing(target),
        Work::Move,
        on_clash,
    )
}

/// Renames photos given by their primary, and leaves the others alone.
fn renamed(names: &[&str], changes: &[(&str, &str)]) -> Result<FilePlan, Vec<Skipped>> {
    let groups = all_groups(names);
    let id = |name: &str| {
        let found = groups.iter().find(|g| members(g)[0] == name);
        found.unwrap().id
    };
    let changes: Vec<_> = changes
        .iter()
        .map(|(a, b)| (id(a), (*b).to_owned()))
        .collect();
    plan_rename(&groups, &changes, &listing(names))
}

fn reasons(skipped: &[Skipped]) -> Vec<(String, &str)> {
    let skipped = skipped.iter();
    skipped
        .map(|s| (short(&s.photo), s.reason.as_str()))
        .collect()
}

// Files of a photo.

#[test]
fn a_photo_takes_every_kind_of_file_along_once() {
    let names = [
        "A.CR3",
        "A.JPG",
        "A.xmp",
        "A.CR3.xmp",
        "A.JPG.xmp",
        "A.acr",
        "A.THM",
        "A.wav",
        "A.aae",
        "A.CR3.dop",
        "A.CR3.pp3",
        "A.JPG.dop",
        // Not its own.
        "AB.xmp",
        "A.txt",
        "A.CR2.xmp",
        "._A.CR3",
        "._A.xmp",
        ".A.xmp",
        "B.CR3",
        "B.xmp",
    ];
    let group = group(&photo(&names, "A.CR3"), &listing(&names)).unwrap();
    assert_eq!(members(&group), names[..12]);
    let roles: Vec<Role> = group.members.iter().map(|m| m.role).collect();
    assert_eq!(roles[..2], [Role::Photo; 2]);
    assert_eq!(roles[2..5], [Role::Sidecar; 3]);
    assert_eq!(roles[5..], [Role::Companion; 7]);
    assert!(group.left.is_empty());
}

#[test]
fn companions_of_two_photos_stay_and_the_plan_says_so() {
    let names = ["A.JPG", "A.PSD", "A.acr", "A.JPG.dop"];
    let groups = all_groups(&names);
    assert_eq!(members(&groups[0]), ["A.JPG", "A.JPG.dop"]);
    assert_eq!(members(&groups[1]), ["A.PSD"]);
    for group in &groups {
        assert_eq!(group.left, [Path::new("/p/A.acr")]);
    }
    assert_eq!(plan_trash(&groups[1..]).left, [Path::new("/p/A.acr")]);
    let plan = moved(&names, &[], OnClash::Skip);
    assert!(plan.left.contains(&"/p/A.acr".into()));
    let plan = renamed(&names, &[("A.JPG", "B")]).unwrap();
    assert_eq!(plan.left, [Path::new("/p/A.acr")]);
}

#[test]
fn what_a_move_left_behind_is_told_once_and_only_of_photos_that_moved() {
    let names = [
        "A.HEIC", "A.MOV", "B.JPG", "B.PSD", "B.acr", "C.jpg", "C.mov", "D.CR3", "D.JPG", "D.MOV",
        "E.PNG", "E.MOV",
    ];
    let plan = moved(&names, &[], OnClash::Skip);
    let of = |names: &[&str]| -> Vec<String> {
        let is_one = |unit: &&Unit| names.contains(&name_of(&unit.steps[0].from));
        let units = plan.units.iter().filter(is_one);
        let left = left_behind(&plan, units);
        left.iter().map(|path| name_of(path).to_owned()).collect()
    };
    assert_eq!(of(&["A.HEIC"]), ["A.MOV"]);
    assert_eq!(of(&["B.JPG", "B.PSD"]), ["B.acr"]);
    assert_eq!(of(&["B.PSD", "C.jpg"]), ["B.acr", "C.mov"]);
    // A film made beside a RAW or a drawing is no part of a photo.
    assert!(of(&["D.CR3", "E.PNG"]).is_empty());
    assert!(of(&[]).is_empty());
}

#[test]
fn a_sidecar_of_another_photo_stays() {
    let names = ["A.CR3", "A.PSD", "A.xmp", "A.PSD.xmp"];
    let groups = all_groups(&names);
    assert_eq!(members(&groups[0]), ["A.CR3", "A.xmp"]);
    assert_eq!(members(&groups[1]), ["A.PSD", "A.PSD.xmp"]);
    // Here A.CR3.xmp belongs to A.CR3, not to A.CR3.jpg.
    let names = ["A.CR3", "A.CR3.jpg", "A.CR3.xmp"];
    let groups = all_groups(&names);
    assert_eq!(members(&groups[0]), ["A.CR3", "A.CR3.xmp"]);
    assert_eq!(members(&groups[1]), ["A.CR3.jpg"]);
}

#[test]
fn files_differing_only_in_case_are_refused() {
    let names = ["A.jpg", "a.jpg", "A.psd", "a.jpg.2.xmp", "B.CR3"];
    let files = files(&names);
    let photos = scanned(&files);
    for (photo, group) in photos.iter().zip(groups(&photos, &entries(&files))) {
        assert_eq!(group.is_ok(), short(&photo.primary) == "B.CR3", "{group:?}");
    }
}

#[test]
fn two_sidecars_differing_only_in_case_keep_their_photos_where_they_are() {
    let files = files(&["A.CR3", "a.psd", "A.xmp", "a.xmp"]);
    for group in groups(&scanned(&files), &entries(&files)) {
        assert!(group.unwrap_err().starts_with("it is not clear"));
    }
}

#[test]
fn a_shared_sidecar_goes_with_the_photo_that_it_names() {
    let mut files = files(&["A.JPG", "A.PSD", "A.PSD.xmp", "A.xmp"]);
    files[3].1 = random::sidecar(1, "psd");
    let groups = groups(&scanned(&files), &entries(&files));
    assert_eq!(members(groups[0].as_ref().unwrap()), ["A.JPG"]);
    assert_eq!(
        members(groups[1].as_ref().unwrap()),
        ["A.PSD", "A.xmp", "A.PSD.xmp"]
    );
}

#[test]
fn links_are_refused() {
    let names = ["A.CR3", "A.JPG", "A.xmp", "A.acr"];
    let photo = photo(&names, "A.CR3");
    for (index, name) in names.iter().enumerate() {
        let mut listing = listing(&names);
        listing[index].is_link = true;
        let reason = group(&photo, &listing).unwrap_err();
        assert!(reason.ends_with("is a link"), "{name}: {reason}");
    }
}

#[test]
fn a_damaged_sidecar_of_one_photo_goes_along() {
    let names = ["A.CR3", "A.xmp", "B.JPG", "B.PSD", "B.PSD.xmp"];
    for (primary, sidecar) in [("A.CR3", "A.xmp"), ("B.PSD", "B.PSD.xmp")] {
        let mut photo = photo(&names, primary);
        photo.sidecar_problem = Some("damaged".to_owned());
        let group = group(&photo, &listing(&names)).unwrap();
        assert_eq!(members(&group), [primary, sidecar]);
    }
}

#[test]
fn a_problem_with_its_own_sidecar_does_not_stop_a_photo() {
    // Both are clear, so what is wrong with the content does not matter.
    let names = ["A.CR3", "A.xmp", "A.PSD", "A.PSD.xmp"];
    for (primary, sidecar) in [("A.CR3", "A.xmp"), ("A.PSD", "A.PSD.xmp")] {
        let mut photo = photo(&names, primary);
        photo.sidecar_problem = Some("damaged".to_owned());
        let group = group(&photo, &listing(&names)).unwrap();
        assert_eq!(members(&group), [primary, sidecar]);
    }
}

#[test]
fn files_that_changed_since_the_scan_are_refused_or_included() {
    let alone = photo(&["A.CR3"], "A.CR3");
    // Its first sidecar was just written.
    let now = group(&alone, &listing(&["A.CR3", "A.xmp"])).unwrap();
    assert_eq!(members(&now), ["A.CR3", "A.xmp"]);
    // A pair that is not known as one yet must not be parted.
    assert_eq!(
        group(&alone, &listing(&["A.CR3", "A.JPG"])).unwrap_err(),
        CHANGED
    );
    let jpeg = photo(&["A.JPG"], "A.JPG");
    assert_eq!(
        group(&jpeg, &listing(&["A.CR3", "A.JPG"])).unwrap_err(),
        CHANGED
    );
    // Nobody has read which of two photos a new sidecar names.
    let now = listing(&["A.CR3", "A.PSD", "A.xmp"]);
    for primary in ["A.CR3", "A.PSD"] {
        let one = photo(&["A.CR3", "A.PSD"], primary);
        assert_eq!(group(&one, &now).unwrap_err(), CHANGED, "{primary}");
    }
    assert_eq!(group(&alone, &[]).unwrap_err(), "it is no longer there");
}

#[test]
fn a_second_raw_does_not_make_a_pair_stale() {
    let names = ["A.CR3", "A.DNG", "A.JPG"];
    let groups = all_groups(&names);
    assert_eq!(members(&groups[0]), ["A.CR3", "A.JPG"]);
    assert_eq!(members(&groups[1]), ["A.DNG"]);
}

#[test]
fn accents_listed_in_another_form_are_found() {
    let photo = photo(&["\u{e9}.CR3", "\u{e9}.xmp"], "\u{e9}.CR3");
    let group = group(&photo, &listing(&["e\u{301}.CR3", "e\u{301}.xmp"])).unwrap();
    assert_eq!(members(&group), ["e\u{301}.CR3", "e\u{301}.xmp"]);
}

// Move and copy.

#[test]
fn a_pair_moves_as_one_unit_with_the_photo_last() {
    let plan = moved(&["A.CR3", "A.JPG", "A.xmp", "A.acr"], &[], OnClash::Skip);
    assert_eq!(
        all_steps(&plan),
        [[
            "A.xmp > t/A.xmp",
            "A.acr > t/A.acr",
            "A.JPG > t/A.JPG",
            "A.CR3 > t/A.CR3"
        ]]
    );
    assert_eq!(plan.units[0].bytes, 4 * UNCLAIMED.len() as u64);
    assert_eq!(plan.work, Work::Move);
}

#[test]
fn a_suffix_goes_after_the_base_name() {
    let names = ["A.jpg", "A.psd", "A.xmp", "A.psd.xmp"];
    let plan = moved(&names, &["A.png"], OnClash::Suffix);
    assert_eq!(
        all_steps(&plan),
        [
            ["A.xmp > t/A-2.xmp", "A.jpg > t/A-2.jpg"],
            ["A.psd.xmp > t/A-2.psd.xmp", "A.psd > t/A-2.psd"]
        ]
    );
    // Spelled differently from its photo.
    let plan = moved(&["A.jpg", "a.XMP"], &["A.png"], OnClash::Suffix);
    assert_eq!(
        all_steps(&plan),
        [["a.XMP > t/A-2.XMP", "A.jpg > t/A-2.jpg"]]
    );
    let plan = moved(
        &["A.jpg", "A.psd", "A.jpg.xmp"],
        &["A.jpg"],
        OnClash::Suffix,
    );
    assert_eq!(all_steps(&plan)[0][0], "A.jpg.xmp > t/A-2.jpg.xmp");
}

#[test]
fn a_photo_or_sidecar_with_the_same_base_name_takes_the_name() {
    for taken in [
        "t/A.CR3",
        "t/A.JPG",
        "t/a.XMP",
        "t/a.png",
        "t/A.CR3.xmp",
        "t/A.acr",
        "t/A.JPG.xmp",
    ] {
        let sources = all_groups(&["A.CR3", "B.CR3"]);
        let target = listing(&[taken]);
        assert_eq!(clashes(&sources, &target), 1, "{taken}");
        let plan = moved(&["A.CR3", "B.CR3"], &[taken], OnClash::Skip);
        assert_eq!(all_steps(&plan), [["B.CR3 > t/B.CR3"]], "{taken}");
        assert_eq!(
            reasons(&plan.skipped),
            [(
                "A.CR3".into(),
                "a photo or sidecar named A is already there"
            )]
        );
        assert!(plan.skipped[0].is_clash());
    }
    for free in ["t/._A.CR3", "t/A.txt", "t/AB.CR3", "t/A"] {
        assert_eq!(
            clashes(&all_groups(&["A.CR3"]), &listing(&[free])),
            0,
            "{free}"
        );
    }
    // It would take A.CR3.xmp for its own.
    let target = listing(&["t/A.CR3.jpg", "t/A.CR3.xmp"]);
    assert_eq!(clashes(&all_groups(&["A.CR3"]), &target), 1);
    assert_eq!(
        clashes(&all_groups(&["A.CR3.jpg"]), &listing(&["t/A.CR3"])),
        1
    );
}

#[test]
fn photos_from_two_folders_clash_with_each_other() {
    let names = ["x/A.CR3", "x/A.psd", "y/a.cr3", "y/a.xmp"];
    let plan = moved(&names, &[], OnClash::Skip);
    assert_eq!(
        all_steps(&plan),
        [["x/A.CR3 > t/A.CR3"], ["x/A.psd > t/A.psd"]]
    );
    assert_eq!(reasons(&plan.skipped)[0].0, "y/a.cr3");
    assert_eq!(clashes(&all_groups(&names), &[]), 1);
    // A JPEG from elsewhere would become the pair of the RAW.
    assert_eq!(clashes(&all_groups(&["x/A.CR3", "y/A.JPG"]), &[]), 1);
    let plan = moved(&names, &[], OnClash::Suffix);
    assert_eq!(
        steps(&plan.units[2]),
        ["y/a.xmp > t/a-2.xmp", "y/a.cr3 > t/a-2.cr3"]
    );
}

#[test]
fn a_suffix_skips_names_that_are_taken() {
    let plan = moved(
        &["A.CR3"],
        &["A.CR3", "a-2.jpg", "A-3.xmp"],
        OnClash::Suffix,
    );
    assert_eq!(all_steps(&plan), [["A.CR3 > t/A-4.CR3"]]);
    // Another photo of the batch keeps the name it came with.
    let plan = moved(&["A.CR3", "A-2.CR3"], &["A.CR3"], OnClash::Suffix);
    assert_eq!(
        all_steps(&plan),
        [["A-2.CR3 > t/A-2.CR3"], ["A.CR3 > t/A-3.CR3"]]
    );
}

#[test]
fn photos_already_in_the_folder_are_skipped() {
    let sources = ["A.CR3", "t/B.CR3"];
    for on_clash in [OnClash::Skip, OnClash::Suffix] {
        for folder in ["/p/t", "/p/./T/"] {
            let target = listing(&["t/B.CR3"]);
            let groups = all_groups(&sources);
            let plan = plan_transfer(&groups, Path::new(folder), &target, Work::Copy, on_clash);
            assert_eq!(plan.units.len(), 1);
            assert_eq!(
                reasons(&plan.skipped),
                [("t/B.CR3".into(), "already there")]
            );
            assert_eq!(clashes(&groups, &target), 0);
        }
    }
}

#[test]
fn no_photos_give_an_empty_plan() {
    let plan = moved(&[], &["A.CR3"], OnClash::Suffix);
    assert!(plan.units.is_empty() && plan.skipped.is_empty());
    assert!(plan_trash(&[]).units.is_empty());
    assert!(plan_rename(&[], &[], &[]).unwrap().units.is_empty());
}

#[test]
fn trash_takes_the_photo_first_and_its_sidecar_last() {
    let plan = plan_trash(&all_groups(&[
        "A.CR3",
        "A.JPG",
        "A.xmp",
        "A.CR3.xmp",
        "A.acr",
    ]));
    assert_eq!(
        all_steps(&plan),
        [[
            "A.CR3 > Trash",
            "A.JPG > Trash",
            "A.acr > Trash",
            "A.CR3.xmp > Trash",
            "A.xmp > Trash"
        ]]
    );
}

#[test]
fn photos_of_a_sidecar_of_nobody_go_together_or_not_at_all() {
    let mut files = files(&["A.JPG", "A.PSD", "A.xmp"]);
    let listing = entries(&files);
    for content in [random::sidecar(1, "dng"), "damaged".to_owned()] {
        files[2].1 = content;
        let groups = groups(&scanned(&files), &listing);
        let groups: Vec<Group> = groups.into_iter().map(Result::unwrap).collect();
        let unclear = "it is not clear which photo A.xmp belongs to";
        let plan = plan_trash(&groups);
        assert_eq!(
            all_steps(&plan),
            [["A.JPG > Trash", "A.PSD > Trash", "A.xmp > Trash"]]
        );
        assert_eq!(plan.units[0].photos, [PhotoId(0), PhotoId(1)]);
        let to = Path::new("/p/t");
        let all = plan_transfer(&groups, to, &[], Work::Move, OnClash::Skip);
        assert_eq!(
            all_steps(&all),
            [["A.xmp > t/A.xmp", "A.PSD > t/A.PSD", "A.JPG > t/A.JPG"]]
        );
        let target = entries(&[("/p/t/A.png".into(), String::new())]);
        assert_eq!(clashes(&groups, &target), 2);
        let none = plan_transfer(&groups, to, &target, Work::Move, OnClash::Skip);
        assert_eq!(none.skipped.len(), 2);
        let name = |id, name: &str| (PhotoId(id), name.to_owned());
        let plan = plan_rename(&groups, &[name(0, "B"), name(1, "B")], &listing).unwrap();
        assert_eq!(plan.units.len(), 1);
        assert_eq!(steps(&plan.units[0])[0], "A.xmp > B.xmp");
        // Apart, one of them would adopt it.
        for names in [vec![name(0, "B")], vec![name(0, "B"), name(1, "C")]] {
            let wrong = plan_rename(&groups, &names, &listing).unwrap_err();
            assert_eq!(wrong.len(), names.len());
            assert_eq!(wrong[0].reason, unclear);
        }
        for one in [&groups[..1], &groups[1..]] {
            let plan = plan_trash(one);
            assert!(plan.units.is_empty());
            assert_eq!(plan.skipped[0].reason, unclear);
            let plan = plan_transfer(one, to, &[], Work::Copy, OnClash::Skip);
            assert!(plan.units.is_empty());
            assert_eq!(plan.skipped[0].reason, unclear);
            assert_eq!(clashes(one, &[]), 0);
        }
    }
}

// Rename.

#[test]
fn a_chain_starts_at_its_free_end() {
    let names = ["A.CR3", "A.xmp", "B.CR3", "C.CR3"];
    let plan = renamed(&names, &[("A.CR3", "B"), ("B.CR3", "C"), ("C.CR3", "D")]).unwrap();
    assert_eq!(
        all_steps(&plan),
        [
            vec!["C.CR3 > D.CR3"],
            vec!["B.CR3 > C.CR3"],
            vec!["A.xmp > B.xmp", "A.CR3 > B.CR3"]
        ]
    );
}

#[test]
fn a_photo_waits_until_all_of_the_old_name_is_gone() {
    // B.xmp stays with B.psd until that goes, so A.CR3 must not come before.
    let names = ["A.CR3", "B.jpg", "B.psd", "B.xmp"];
    let changes = [("A.CR3", "B"), ("B.jpg", "C"), ("B.psd", "D")];
    let plan = renamed(&names, &changes).unwrap();
    assert_eq!(steps(&plan.units[2]), ["A.CR3 > B.CR3"]);
}

#[test]
fn a_photo_does_not_follow_one_that_failed() {
    // If B stayed where it is, A would become its RAW and get its rating.
    let names = ["A.CR3", "B.jpg", "B.xmp", "X.CR3"];
    let changes = [("A.CR3", "B"), ("B.jpg", "C"), ("X.CR3", "A")];
    let plan = renamed(&names, &changes).unwrap();
    assert_eq!(steps(&plan.units[1]), ["A.CR3 > B.CR3"]);
    let needs: Vec<_> = plan.units.iter().map(|u| u.needs.as_slice()).collect();
    assert_eq!(needs, [&[][..], &[0], &[1]]);
    let can_start = |index: usize, finished: &[bool]| plan.units[index].can_start(finished);
    assert!(can_start(0, &[]));
    assert!(can_start(1, &[true]));
    assert!(!can_start(1, &[false]));
    // It was passed over itself, which is as if it had failed.
    assert!(!can_start(2, &[false, false]));
    assert!(can_start(2, &[true, true]));
    // What a unit needs must be known to have finished.
    assert!(!can_start(2, &[true]));
}

#[test]
fn a_new_spelling_waits_for_the_sidecar_with_that_spelling() {
    // a.xmp belongs to a.dng. Called a.CR3, the RAW before it would get it.
    let names = ["A.CR3", "a.dng", "a.xmp"];
    let plan = renamed(&names, &[("A.CR3", "a"), ("a.dng", "x")]).unwrap();
    assert_eq!(steps(&plan.units[1]), ["A.CR3 > a.CR3"]);
    assert_eq!(plan.units[1].needs, [0]);
}

#[test]
fn a_swap_is_one_unit_with_one_parking_name() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let plan = renamed(&names, &[("A.CR3", "B"), ("B.CR3", "A")]).unwrap();
    assert_eq!(
        all_steps(&plan),
        [[
            "A.xmp > A (renaming).xmp",
            "A.CR3 > A (renaming).CR3",
            "B.CR3 > A.CR3",
            "A (renaming).xmp > B.xmp",
            "A (renaming).CR3 > B.CR3"
        ]]
    );
    assert_eq!(plan.units[0].photos.len(), 2);
    assert_eq!(plan.units[0].bytes, 3 * UNCLAIMED.len() as u64);
}

#[test]
fn a_ring_of_three_is_one_unit_with_one_parking_name() {
    let names = ["A.CR3", "B.CR3", "C.CR3", "D.CR3", "a (Renaming).png"];
    let changes = [
        ("A.CR3", "B"),
        ("B.CR3", "C"),
        ("C.CR3", "A"),
        ("D.CR3", "E"),
    ];
    let plan = renamed(&names, &changes).unwrap();
    assert_eq!(plan.units.len(), 2);
    assert_eq!(
        steps(&plan.units[0]),
        [
            "A.CR3 > A (renaming 2).CR3",
            "C.CR3 > A.CR3",
            "B.CR3 > C.CR3",
            "A (renaming 2).CR3 > B.CR3"
        ]
    );
}

#[test]
fn a_parking_name_is_not_too_long_for_a_drive() {
    for long in ["x".repeat(250), "\u{e9}".repeat(80)] {
        // First in the ring, so the one that steps aside.
        let long = format!("A{long}");
        let names = [format!("{long}.CR3"), format!("{long}.xmp"), "B.CR3".into()];
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let changes = [(names[0], "B"), ("B.CR3", long.as_str())];
        let plan = renamed(&names, &changes).unwrap();
        for step in &plan.units[0].steps {
            let to = name_of(step.to.as_deref().unwrap());
            let length = to.nfd().collect::<String>().len();
            assert!(length <= 255, "{length} {to}");
        }
    }
}

#[test]
fn photos_sharing_a_name_step_aside_together() {
    let names = ["A.jpg", "A.psd", "B.png"];
    let changes = [("A.jpg", "B"), ("A.psd", "B"), ("B.png", "A")];
    let plan = renamed(&names, &changes).unwrap();
    assert_eq!(
        all_steps(&plan),
        [[
            "A.jpg > A (renaming).jpg",
            "A.psd > A (renaming).psd",
            "B.png > A.png",
            "A (renaming).jpg > B.jpg",
            "A (renaming).psd > B.psd"
        ]]
    );
}

#[test]
fn a_change_of_case_is_one_step() {
    let plan = renamed(&["a.cr3"], &[("a.cr3", "A")]).unwrap();
    assert_eq!(all_steps(&plan), [["a.cr3 > A.cr3"]]);
    // Beside a photo that keeps the old spelling, too.
    let plan = renamed(&["a.jpg", "a.psd", "a.xmp"], &[("a.jpg", "A")]).unwrap();
    assert_eq!(all_steps(&plan), [["a.xmp > A.xmp", "a.jpg > A.jpg"]]);
}

#[test]
fn the_extension_stays() {
    let names = ["A.b.Cr3", "a.B.JPG", "A.B.Cr3.XMP"];
    let plan = renamed(&names, &[("A.b.Cr3", "x.y")]).unwrap();
    assert_eq!(
        all_steps(&plan),
        [[
            "A.B.Cr3.XMP > x.y.Cr3.XMP",
            "a.B.JPG > x.y.JPG",
            "A.b.Cr3 > x.y.Cr3"
        ]]
    );
}

#[test]
fn a_name_that_ends_like_an_extension_does_not_run_into_its_own_files() {
    let names = ["A.CR3", "A.xmp", "A.CR3.xmp"];
    let plan = renamed(&names, &[("A.CR3", "A.CR3")]).unwrap();
    assert_eq!(
        all_steps(&plan),
        [[
            "A.CR3.xmp > A.CR3.CR3.xmp",
            "A.xmp > A.CR3.xmp",
            "A.CR3 > A.CR3.CR3"
        ]]
    );
}

#[test]
fn spelling_two_photos_alike_does_not_swap_their_sidecars() {
    // The scan gives a.xmp to a.dng, which is spelled like it. With both spelled
    // B, it would give B.xmp to the first.
    let names = ["A.CR3", "a.dng", "a.xmp"];
    let plan = renamed(&names, &[("A.CR3", "B"), ("a.dng", "B")]).unwrap();
    assert_eq!(
        all_steps(&plan),
        [
            vec!["A.CR3 > B.CR3"],
            vec!["a.xmp > B.dng.xmp", "a.dng > B.dng"]
        ]
    );
    let plan = renamed(&names, &[("a.dng", "A")]).unwrap();
    assert_eq!(all_steps(&plan), [["a.xmp > A.dng.xmp", "a.dng > A.dng"]]);
    // Here the sidecar would have to change, but its photo is not selected.
    renamed(&names, &[("A.CR3", "a")]).unwrap_err();
    // Kept apart by the spelling, they need nothing.
    let plan = renamed(&names, &[("A.CR3", "B"), ("a.dng", "b")]).unwrap();
    assert_eq!(steps(&plan.units[1]), ["a.xmp > b.xmp", "a.dng > b.dng"]);
    // exFAT spells both accents alike.
    let names = ["\u{e9}.CR3", "e\u{301}.dng", "e\u{301}.xmp"];
    let plan = moved(&names, &[], OnClash::Skip);
    let all: Vec<_> = plan.units.iter().flat_map(steps).collect();
    assert!(
        all.contains(&"e\u{301}.xmp > t/e\u{301}.dng.xmp".to_owned()),
        "{all:?}"
    );
}

#[test]
fn taken_names_give_no_plan() {
    let taken = |names: &[&str], changes: &[(&str, &str)]| {
        let wrong = renamed(names, changes).unwrap_err();
        wrong.iter().map(|s| short(&s.photo)).collect::<Vec<_>>()
    };
    let two = ["A.CR3", "B.CR3", "C.CR3"];
    assert_eq!(
        taken(&two, &[("A.CR3", "X"), ("B.CR3", "x"), ("C.CR3", "Y")]),
        ["A.CR3", "B.CR3"]
    );
    assert_eq!(taken(&two, &[("A.CR3", "b")]), ["A.CR3"]);
    // Two photos of one name would be a pair, or share a sidecar.
    assert_eq!(taken(&["A.CR3", "B.jpg"], &[("A.CR3", "B")]), ["A.CR3"]);
    assert_eq!(taken(&["A.CR3", "B.xmp"], &[("A.CR3", "B")]), ["A.CR3"]);
    // B stays because its new name is its old one.
    let same = [("A.CR3", "B"), ("B.CR3", "B")];
    assert_eq!(taken(&two, &same), ["A.CR3"]);
    // The companion stays, so the name is not free.
    let names = ["A.CR3", "B.jpg", "B.psd", "B.acr"];
    let all = [("A.CR3", "B"), ("B.jpg", "C"), ("B.psd", "C")];
    assert_eq!(taken(&names, &all), ["A.CR3"]);
    for name in ["", ".A", "x/A", "A\0"] {
        assert_eq!(taken(&two, &[("A.CR3", name)]), ["A.CR3"], "{name:?}");
    }
}

#[test]
fn a_photo_that_is_not_selected_keeps_its_sidecar() {
    let names = ["A.CR3", "A.PSD", "A.xmp", "A.PSD.xmp"];
    let plan = renamed(&names, &[("A.PSD", "B")]).unwrap();
    assert_eq!(
        all_steps(&plan),
        [["A.PSD.xmp > B.PSD.xmp", "A.PSD > B.PSD"]]
    );
}

#[test]
fn folders_do_not_get_in_each_others_way() {
    let plan = renamed(&["x/A.CR3", "y/B.CR3"], &[("x/A.CR3", "B")]).unwrap();
    assert_eq!(all_steps(&plan), [["x/A.CR3 > x/B.CR3"]]);
}

#[test]
fn a_long_chain_and_a_long_ring_take_no_time() {
    const COUNT: usize = 5000;
    let names: Vec<String> = (0..COUNT).map(|i| format!("{i:05}.CR3")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let groups = all_groups(&names);
    let listing = listing(&names);
    let to = |shift: fn(usize) -> usize| -> Vec<_> {
        (0u32..)
            .zip((0..COUNT).map(shift))
            .map(|(id, i)| (PhotoId(id), format!("{i:05}")))
            .collect()
    };
    let start = Instant::now();
    let plan = plan_rename(&groups, &to(|i| i + 1), &listing).unwrap();
    assert_eq!(plan.units.len(), COUNT);
    assert_eq!(steps(&plan.units[0]), ["04999.CR3 > 05000.CR3"]);
    assert_eq!(steps(&plan.units[COUNT - 1]), ["00000.CR3 > 00001.CR3"]);
    let undo = undone(&names, &plan);
    assert_eq!(undo.units.len(), COUNT);
    assert_eq!(steps(&undo.units[0]), ["00001.CR3 > 00000.CR3"]);
    // Cut off in the middle of a lot far longer than any.
    let lot = begun_all(&plan);
    let half = names.iter().take(COUNT / 2).copied();
    let rest = (COUNT / 2 + 1..=COUNT).map(|i| format!("{i:05}.CR3"));
    let disk: HashSet<PathBuf> = half
        .map(str::to_owned)
        .chain(rest)
        .map(|n| Path::new("/p").join(n))
        .collect();
    let found = repair(&lot, Work::Rename, |path| {
        let size = UNCLAIMED.len() as u64;
        disk.contains(path).then(|| found(name_of(path), size, 1))
    });
    assert!(found.iter().all(|f| *f == Repair::Nothing));
    let plan = plan_rename(&groups, &to(|i| (i + 1) % COUNT), &listing).unwrap();
    assert_eq!(plan.units.len(), 1);
    assert_eq!(plan.units[0].steps.len(), COUNT + 1);
    // One name for all is refused as fast.
    let all_alike = plan_rename(&groups, &to(|_| COUNT), &listing);
    assert_eq!(all_alike.unwrap_err().len(), COUNT);
    // Far more than it needs, for a busy machine.
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}

// Undo.

fn stamp(content: &str) -> Stamp {
    Stamp {
        size: content.len() as u64,
        modified: SystemTime::UNIX_EPOCH,
        number: 1,
    }
}

/// All folders that `done` has to do with, with these files.
fn folders(done: &[Done], entries: Vec<Entry>) -> Vec<Folder> {
    let steps = done.iter().flat_map(|d| &d.unit.steps);
    let paths = steps.flat_map(|s| [Some(&s.from), s.to.as_ref()]).flatten();
    let mut found: Vec<&Path> = paths.filter_map(|p| p.parent()).collect();
    found.retain(|p| !p.starts_with("/bin"));
    found.sort_unstable();
    found.dedup();
    let files = |folder: &Path| {
        let files = entries.iter().filter(|e| e.path.parent() == Some(folder));
        files.cloned().collect()
    };
    let folder = |path: &&Path| Folder {
        path: (*path).to_owned(),
        files: files(path),
        named: HashMap::new(),
    };
    found.iter().map(folder).collect()
}

/// Carries out the units of a plan and returns them with the files there are
/// then. What goes to the Trash gets a place in `/bin`.
fn done(names: &[&str], plan: &FilePlan) -> (Vec<Done>, Vec<(PathBuf, String)>) {
    let mut disk = files(names);
    let paths = disk.iter().map(|(path, _)| path.clone());
    let mut index: HashMap<PathBuf, usize> = paths.zip(0..).collect();
    let mut done = Vec::new();
    for unit in &plan.units {
        let mut unit = unit.clone();
        for step in &mut unit.steps {
            let to = step.to.get_or_insert_with(|| {
                let name = format!("{} {}", disk.len(), name_of(&step.from));
                Path::new("/bin").join(name)
            });
            let place = if plan.work == Work::Copy {
                let content = disk[index[&step.from]].1.clone();
                disk.push((to.clone(), content));
                disk.len() - 1
            } else {
                let place = index.remove(&step.from).unwrap();
                disk[place].0.clone_from(to);
                place
            };
            assert!(index.insert(to.clone(), place).is_none());
        }
        done.push(Done {
            stamps: vec![stamp(UNCLAIMED); unit.steps.len()],
            unit,
        });
    }
    (done, disk)
}

/// The plan to undo `plan`, which was carried out on `names`, when the files in
/// `changes` were written since. No content stands for a removed file.
fn undone_after(names: &[&str], plan: &FilePlan, changes: &[(&str, Option<&str>)]) -> FilePlan {
    let (done, mut disk) = done(names, plan);
    for (name, content) in changes {
        // Spelled as the plan spells it: the folder as the test names it, and
        // the name joined as the system does.
        let path = match name.rsplit_once('/') {
            Some((folder, file)) => Path::new(&format!("/p/{folder}")).join(file),
            None => Path::new("/p").join(name),
        };
        disk.retain(|(p, _)| *p != path);
        disk.extend(content.map(|c| (path, c.to_owned())));
    }
    disk.retain(|(p, _)| !p.starts_with("/bin"));
    let mut folders = folders(&done, entries(&disk));
    for folder in &mut folders {
        folder.named = named(&disk);
    }
    plan_undo(plan.work, &done, &folders)
}

/// What the sidecars among `files` name, but for those that cannot be read.
fn named(files: &[(PathBuf, String)]) -> HashMap<PathBuf, Option<String>> {
    let sidecars = files
        .iter()
        .filter(|(p, _)| has_extension(name_of(p), &["xmp"]));
    let read = |content: &str| culler_xmp::parse(content.as_bytes()).ok();
    sidecars
        .filter_map(|(p, c)| Some((p.clone(), read(c)?.sidecar_for_extension)))
        .collect()
}

fn undone(names: &[&str], plan: &FilePlan) -> FilePlan {
    undone_after(names, plan, &[])
}

#[test]
fn undoing_a_chain_runs_in_reverse() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let undo = undone(
        &names,
        &renamed(&names, &[("A.CR3", "B"), ("B.CR3", "C")]).unwrap(),
    );
    assert_eq!(undo.work, Work::Rename);
    assert_eq!(
        all_steps(&undo),
        [
            vec!["B.xmp > A.xmp", "B.CR3 > A.CR3"],
            vec!["C.CR3 > B.CR3"]
        ]
    );
    assert_eq!(undo.units[1].needs, [0]);
}

#[test]
fn undoing_a_swap_parks_again() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let plan = renamed(&names, &[("A.CR3", "B"), ("B.CR3", "A")]).unwrap();
    let undo = undone(&names, &plan);
    assert_eq!(
        all_steps(&undo),
        [[
            "A.CR3 > A (renaming).CR3",
            "B.xmp > A.xmp",
            "B.CR3 > A.CR3",
            "A (renaming).CR3 > B.CR3"
        ]]
    );
    assert_eq!(undo.units[0].photos.len(), 2);
}

#[test]
fn undoing_a_copy_trashes_the_copies() {
    let names = ["A.CR3", "A.xmp"];
    let undo = undone(&names, &transferred(&names, Work::Copy));
    assert_eq!(undo.work, Work::Trash);
    assert_eq!(all_steps(&undo), [["t/A.CR3 > Trash", "t/A.xmp > Trash"]]);
    let undo = undone(&names, &transferred(&names, Work::CopyThenRemove));
    assert_eq!(undo.work, Work::CopyThenRemove);
    assert_eq!(all_steps(&undo), [["t/A.xmp > A.xmp", "t/A.CR3 > A.CR3"]]);
}

fn transferred(names: &[&str], work: Work) -> FilePlan {
    let groups = all_groups(names);
    plan_transfer(&groups, Path::new("/p/t"), &[], work, OnClash::Skip)
}

#[test]
fn undoing_trash_needs_the_places_there() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let (mut done, disk) = done(&names, &plan_trash(&all_groups(&names)));
    done[1].unit.steps[0].to = None;
    let undo = plan_undo(Work::Trash, &done, &folders(&done, vec![]));
    assert_eq!(undo.work, Work::Move);
    let places: Vec<_> = disk[..2].iter().map(|(p, _)| short(p)).collect();
    assert_eq!(
        all_steps(&undo),
        [[
            format!("{} > A.xmp", places[1]),
            format!("{} > A.CR3", places[0])
        ]]
    );
    assert_eq!(reasons(&undo.skipped), [("B.CR3".into(), UNKNOWN_PLACE)]);
}

#[test]
fn a_new_folder_is_removed_again() {
    let unit = Unit {
        photos: Vec::new(),
        steps: vec![step("/p/new", None, 0)],
        bytes: 0,
        needs: Vec::new(),
        beside: Vec::new(),
    };
    let done = Done {
        unit: unit.clone(),
        stamps: vec![stamp("")],
    };
    let undo = plan_undo(Work::NewFolder, &[done], &[]);
    assert_eq!(undo.work, Work::RemoveFolder);
    assert_eq!(undo.units[0].steps[0].from, Path::new("/p/new"));
    assert_eq!(
        repair_unit(&unit, Work::NewFolder, |_| None),
        Repair::Nothing
    );
}

#[test]
fn a_rating_given_after_a_move_goes_back_too() {
    let names = ["A.CR3"];
    let plan = moved(&names, &[], OnClash::Skip);
    let new = [("t/A.xmp", Some("rated")), ("t/A.CR3.dop", Some("new"))];
    let undo = undone_after(&names, &plan, &new);
    assert_eq!(
        all_steps(&undo),
        [[
            "t/A.xmp > A.xmp",
            "t/A.CR3.dop > A.CR3.dop",
            "t/A.CR3 > A.CR3"
        ]]
    );
    // With the sizes of now, by which a repair knows the files.
    let sizes: Vec<u64> = undo.units[0].steps.iter().map(|s| s.size).collect();
    assert_eq!(sizes, [5, 3, UNCLAIMED.len() as u64]);
    assert_eq!(undo.units[0].bytes, sizes.iter().sum::<u64>());
    // Also when the photo had another name there, or its sidecar changed.
    let plan = moved(&names, &["t/A.jpg"], OnClash::Suffix);
    let undo = undone_after(&names, &plan, &[("t/A-2.xmp", Some("rated"))]);
    assert_eq!(steps(&undo.units[0])[0], "t/A-2.xmp > A.xmp");
    let names = ["A.CR3", "A.xmp"];
    let plan = renamed(&names, &[("A.CR3", "B")]).unwrap();
    let undo = undone_after(&names, &plan, &[("B.xmp", Some("rated"))]);
    assert_eq!(undo.units[0].steps[0].size, 5);
    // Beside another photo it gets a name that is its own alone, since a rating
    // can also change whose it is.
    let names = ["A.CR3", "A.JPG", "A.psd", "A.xmp"];
    let plan = moved_pair(&names);
    let undo = undone_after(&names, &plan, &[("t/A.xmp", Some("rated"))]);
    assert_eq!(steps(&undo.units[0])[0], "t/A.xmp > A.CR3.xmp");
}

#[test]
fn a_raw_keeps_the_name_of_its_sidecar_after_a_rating() {
    // Adobe's programs find a RAW's sidecar by no other name.
    let names = ["A.CR3", "A.psd", "A.xmp"];
    let to_b = [("A.CR3", "B"), ("A.psd", "B")];
    let back = |plan: &FilePlan, content: &str| {
        let sidecar = plan.units.iter().flat_map(|u| &u.steps);
        let sidecar = sidecar.clone().find(|s| s.role == Role::Sidecar);
        let now = short(sidecar.unwrap().to.as_ref().unwrap());
        let undo = undone_after(&names, plan, &[(&now, Some(content))]);
        let step = steps(&undo.units[0])[0].clone();
        step.strip_prefix(&format!("{now} > ")).unwrap().to_owned()
    };
    // The same photos share the name at both places.
    for plan in [
        transferred(&names, Work::Move),
        renamed(&names, &to_b).unwrap(),
    ] {
        assert_eq!(back(&plan, "rated"), "A.xmp");
    }
    // The PSD stayed.
    let raw = &all_groups(&names)[..1];
    let to = Path::new("/p/t");
    for plan in [
        plan_transfer(raw, to, &[], Work::Move, OnClash::Skip),
        renamed(&names, &to_b[..1]).unwrap(),
    ] {
        assert_eq!(back(&plan, &random::sidecar(1, "cr3")), "A.xmp");
        // One that names no type is the RAW's.
        assert_eq!(back(&plan, &format!("{UNCLAIMED}<!--1-->")), "A.xmp");
        // It would become the PSD's.
        assert_eq!(back(&plan, &random::sidecar(1, "psd")), "A.CR3.xmp");
        assert_eq!(back(&plan, "rated"), "A.CR3.xmp");
    }
}

#[test]
fn the_spelling_says_whose_a_sidecar_is_after_a_rating() {
    // A.xmp is spelled like the CR3, and a.xmp is that of the first RAW.
    let names = ["a.CR3", "a.dng", "a.xmp"];
    let plan = renamed(&names, &[("a.CR3", "A")]).unwrap();
    let rated = format!("{UNCLAIMED}<!--1-->");
    let undo = undone_after(&names, &plan, &[("A.xmp", Some(&rated))]);
    assert_eq!(all_steps(&undo), [["A.xmp > a.xmp", "A.CR3 > a.CR3"]]);
    // Here a.xmp would be that of the CR3, which stayed.
    let names = ["a.CR3", "a.dng", "a.xmp"];
    let files = files_for(&names, "dng");
    let dng = &groups(&scanned(&files), &entries(&files))[1];
    let dng = dng.clone().unwrap();
    let change = [(dng.id, "A".to_owned())];
    let plan = plan_rename(&[dng], &change, &entries(&files)).unwrap();
    let undo = undone_after(&names, &plan, &[("A.xmp", Some(&rated))]);
    assert_eq!(all_steps(&undo), [["A.xmp > a.dng.xmp", "A.dng > a.dng"]]);
}

#[test]
fn a_sidecar_does_not_go_back_to_a_name_that_is_another_photos() {
    // B.xmp is spelled like the DNG, and A.xmp would be that of the CR3.
    let names = ["A.CR3", "A.dng"];
    let plan = renamed(&names, &[("A.CR3", "b"), ("A.dng", "B")]).unwrap();
    let rated = format!("{UNCLAIMED}<!--1-->");
    let undo = undone_after(&names, &plan, &[("B.xmp", Some(&rated))]);
    let steps = all_steps(&undo).concat();
    assert!(steps.contains(&"B.xmp > A.dng.xmp".to_owned()), "{undo:?}");
    // Not read, it can be that of either.
    let undo = undone_after(&names, &plan, &[("B.xmp", Some("rated"))]);
    assert!(undo.units.is_empty(), "{undo:?}");
    let reason = "it is not clear which photo B.xmp belongs to";
    let reasons = reasons(&undo.skipped);
    assert!(reasons.iter().any(|(_, r)| *r == reason), "{reasons:?}");
}

#[test]
fn an_empty_file_type_in_a_sidecar_counts_as_none() {
    // It came with the PSD, and is now the CR3's. The PNG stays.
    let names = ["A.CR3", "A.png", "A.psd", "A.xmp"];
    let files = files_for(&names, "psd");
    let groups = groups(&scanned(&files), &entries(&files));
    let mut groups: Vec<Group> = groups.into_iter().flatten().collect();
    groups.retain(|g| !g.primary().ends_with("A.png"));
    let to = Path::new("/p/t");
    let plan = plan_transfer(&groups, to, &[], Work::Move, OnClash::Skip);
    let rated = random::sidecar(2, "");
    let undo = undone_after(&names, &plan, &[("t/A.xmp", Some(&rated))]);
    let steps = all_steps(&undo).concat();
    assert!(steps.contains(&"t/A.xmp > A.xmp".to_owned()), "{undo:?}");
}

#[test]
fn a_sidecar_that_is_now_that_of_a_photo_that_never_moved_stays() {
    let mut plan = renamed(&["A.dng", "A.xmp"], &[("A.dng", "a")]).unwrap();
    plan.units[0].beside.push("/p/a.CR3".into());
    let names = ["a.CR3", "A.dng", "A.xmp"];
    let rated = format!("{UNCLAIMED}<!--1-->");
    let undo = undone_after(&names, &plan, &[("a.xmp", Some(&rated))]);
    let reason = "a.xmp belongs to another photo now";
    assert_eq!(reasons(&undo.skipped), [("a.dng".into(), reason)]);
}

#[test]
fn photos_that_swap_their_spelling_go_together() {
    // Between the two, A.xmp would be that of the HEIF.
    let names = ["A.heic", "a.jpg", "a.psd", "a.xmp"];
    let files = files_for(&names, "jpg");
    let groups = groups(&scanned(&files), &entries(&files));
    let groups: Vec<Group> = groups.into_iter().flatten().collect();
    let new = |g: &Group| if g.base() == "A" { "a" } else { "A" };
    let changes: Vec<_> = groups.iter().map(|g| (g.id, new(g).to_owned())).collect();
    let plan = plan_rename(&groups, &changes, &entries(&files)).unwrap();
    assert!(plan.units.iter().any(|u| u.photos.len() == 2), "{plan:?}");
}

#[test]
fn two_sidecars_of_a_photo_keep_their_names_or_stay() {
    let names = ["A.jpg", "A.psd", "A.jpg.xmp", "A.xmp"];
    let files = files_for(&names, "jpg");
    let jpeg = &groups(&scanned(&files), &entries(&files))[0];
    let jpeg = jpeg.clone().unwrap();
    let to = Path::new("/p/t");
    let plan = plan_transfer(&[jpeg], to, &[], Work::Move, OnClash::Skip);
    let rated = random::sidecar(2, "jpg") + "<!---->";
    let undo = undone_after(&names, &plan, &[("t/A.xmp", Some(&rated))]);
    let steps = &all_steps(&undo)[0];
    assert!(steps.contains(&"t/A.xmp > A.xmp".to_owned()), "{steps:?}");
    // If nobody knows whose it is, it would need the name of the other.
    let undo = undone_after(&names, &plan, &[("t/A.xmp", Some("rated"))]);
    let reason = "two of its files would get the same name";
    assert_eq!(reasons(&undo.skipped), [("t/A.jpg".into(), reason)]);
}

#[test]
fn copies_can_be_undone_without_the_card_they_came_from() {
    let names = ["A.CR3", "A.xmp"];
    let (done, disk) = done(&names, &transferred(&names, Work::Copy));
    let mut folders = folders(&done, entries(&disk));
    folders.retain(|f| f.path.ends_with("t"));
    let undo = plan_undo(Work::Copy, &done, &folders);
    assert_eq!(undo.units.len(), 1, "{undo:?}");
    let undo = plan_undo(Work::Copy, &done, &[]);
    let reason = "the folder /p/t cannot be read";
    assert_eq!(reasons(&undo.skipped), [("t/A.CR3".into(), reason)]);
}

#[test]
fn undo_names_the_file_in_the_way() {
    let names = ["A.jpg", "A.psd"];
    let jpeg = &all_groups(&names)[..1];
    let to = Path::new("/p/t");
    let trash = plan_trash(jpeg);
    let moved = plan_transfer(jpeg, to, &[], Work::Move, OnClash::Skip);
    let reason = |plan: &FilePlan, change: (&str, Option<&str>)| {
        let undo = undone_after(&names, plan, &[change]);
        assert_eq!(undo.skipped.len(), 1, "{undo:?}");
        undo.skipped[0].clone()
    };
    let sidecar = "A.xmp, which belongs to another photo, is in the old folder";
    for plan in [&trash, &moved] {
        assert_eq!(reason(plan, ("A.xmp", Some("rated"))).reason, sidecar);
        assert_eq!(
            reason(plan, ("A.CR3", Some("new"))).reason,
            "another photo, A.CR3, is in the old folder"
        );
        assert_eq!(
            reason(plan, ("A.jpg", Some("new"))).reason,
            "the name A.jpg is taken"
        );
    }
    // Its name in the Trash means nothing to anybody.
    let skipped = reason(&trash, ("A.xmp", Some("rated")));
    assert_eq!(short(&skipped.photo), "A.jpg");
    let names = ["A.jpg"];
    let renamed = renamed(&names, &[("A.jpg", "B")]).unwrap();
    let undo = undone_after(&names, &renamed, &[("A.xmp", Some("new"))]);
    assert_eq!(
        undo.skipped[0].reason,
        "A.xmp, which belongs to another photo, is in the folder"
    );
}

#[test]
fn undoing_one_large_ring_is_about_as_quick_as_a_chain() {
    const COUNT: usize = 6000;
    let names = (0..COUNT).flat_map(|i| ["CR3", "JPG", "xmp"].map(|e| format!("{i:05}.{e}")));
    let names: Vec<String> = names.collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let groups = all_groups(&names);
    let listing = listing(&names);
    let time = |last: usize, units: usize| {
        let shifted = (1..COUNT).chain([last]).map(|i| format!("{i:05}"));
        let changes: Vec<_> = (0u32..).map(PhotoId).zip(shifted).collect();
        let plan = plan_rename(&groups, &changes, &listing).unwrap();
        let (done, mut disk) = done(&names, &plan);
        // Rated since, all of them.
        for (path, content) in &mut disk {
            if has_extension(name_of(path), &["xmp"]) {
                *content = "rated".to_owned();
            }
        }
        let folders = folders(&done, entries(&disk));
        let start = Instant::now();
        let undo = plan_undo(Work::Rename, &done, &folders);
        let time = start.elapsed();
        assert_eq!(undo.units.len(), units);
        assert_eq!(
            undo.units.iter().map(|u| u.photos.len()).sum::<usize>(),
            COUNT
        );
        time
    };
    let chain = time(COUNT, COUNT);
    let ring = time(0, 1);
    // Compared, since the machine can be busy. Usually it is twice as long.
    assert!(ring < chain * 12, "{ring:?}, but {chain:?} for a chain");
}

#[test]
fn a_new_sidecar_of_one_of_two_photos_goes_back_with_both() {
    // Which of them it belongs to is not known, but it stays beside both.
    let names = ["A.JPG", "A.PSD"];
    let plan = moved(&names, &[], OnClash::Skip);
    let new = [("t/A.xmp", Some("rated"))];
    let undo = undone_after(&names, &plan, &new);
    assert_eq!(
        all_steps(&undo),
        [["t/A.xmp > A.xmp", "t/A.JPG > A.JPG", "t/A.PSD > A.PSD"]]
    );
    assert_eq!(undo.units[0].photos.len(), 2);
    // Unless they came from two names, or go back to where there is a third.
    let names = ["A.JPG", "B.PSD"];
    let plan = renamed(&names, &[("A.JPG", "C"), ("B.PSD", "C")]);
    assert!(plan.is_err());
    let names = ["A.JPG", "A.PSD", "A.png"];
    let groups = all_groups(&names);
    let to = Path::new("/p/t");
    let plan = plan_transfer(&groups[..2], to, &[], Work::Move, OnClash::Skip);
    let undo = undone_after(&names, &plan, &[("t/A.xmp", Some("rated"))]);
    assert!(undo.units.is_empty());
    let unclear = "it is not clear which photo A.xmp belongs to";
    let together = "another photo that shared its name cannot go back";
    assert_eq!(
        reasons(&undo.skipped),
        [("t/A.PSD".into(), unclear), ("t/A.JPG".into(), together)]
    );
}

#[test]
fn a_new_sidecar_goes_back_to_its_own_photo_only() {
    // A.PSD never left. Named A.xmp, the sidecar could become that one's.
    let names = ["A.JPG", "A.PSD"];
    let plan = plan_transfer(
        &all_groups(&names)[..1],
        Path::new("/p/t"),
        &[],
        Work::Move,
        OnClash::Skip,
    );
    let undo = undone_after(&names, &plan, &[("t/A.xmp", Some("rated"))]);
    assert_eq!(
        all_steps(&undo),
        [["t/A.xmp > A.JPG.xmp", "t/A.JPG > A.JPG"]]
    );
    // A.PSD was rated meanwhile, and A.JPG could take that.
    let undo = undone_after(&names, &plan, &[("A.xmp", Some("rated"))]);
    assert_eq!(
        reasons(&undo.skipped),
        [(
            "t/A.JPG".into(),
            "A.xmp, which belongs to another photo, is in the old folder"
        )]
    );
    // Its own long sidecar disturbs nobody.
    let undo = undone_after(&names, &plan, &[("A.PSD.xmp", Some("rated"))]);
    assert_eq!(all_steps(&undo), [["t/A.JPG > A.JPG"]]);
    // A photo that is only named like such a sidecar does.
    let names = ["A.CR3", "A.CR3.jpg"];
    let plan = plan_trash(&all_groups(&names)[1..]);
    assert_eq!(undone(&names, &plan).units.len(), 1);
    let undo = undone_after(&names, &plan, &[("A.CR3.dng", Some("new"))]);
    assert_eq!(undo.skipped.len(), 1);
}

#[test]
fn a_neighbour_in_the_old_folder_does_not_own_a_new_sidecar() {
    let names = ["A.CR3.dng", "A.CR3"];
    let groups = all_groups(&names);
    let dng = groups.iter().find(|g| g.base() == "A.CR3").unwrap();
    let to = Path::new("/p/t");
    let plan = plan_transfer(
        std::slice::from_ref(dng),
        to,
        &[],
        Work::Move,
        OnClash::Skip,
    );
    // There, A.CR3.xmp would be the CR3's, whatever it says.
    for content in ["rated", &random::sidecar(1, "dng")] {
        let undo = undone_after(&names, &plan, &[("t/A.CR3.xmp", Some(content))]);
        assert_eq!(
            all_steps(&undo),
            [["t/A.CR3.xmp > A.CR3.dng.xmp", "t/A.CR3.dng > A.CR3.dng"]]
        );
    }
}

#[test]
fn a_companion_goes_back_with_the_photo_that_it_left_with() {
    // By its old name, A.CR3.thm could be a file of A.CR3.
    let names = ["A.CR3", "A.CR3.heic", "A.CR3.thm"];
    let changes = [("A.CR3", "A.CR3"), ("A.CR3.heic", "A")];
    let plan = renamed(&names, &changes).unwrap();
    let (done, mut disk) = done(&names, &plan);
    let undo = plan_undo(Work::Rename, &done, &folders(&done, entries(&disk)));
    assert_eq!(undo.units.len(), 1);
    for step in &undo.units[0].steps {
        let file = disk.iter_mut().find(|(path, _)| *path == step.from);
        file.unwrap().0 = step.to.clone().unwrap();
    }
    disk.sort_unstable();
    assert_eq!(disk, files(&names));
}

#[test]
fn an_empty_file_goes_back_whatever_its_number() {
    // The photo was cut short, too.
    let names = ["A.CR3", "A.xmp"];
    let plan = renamed(&names, &[("A.CR3", "B")]).unwrap();
    let (mut done, disk) = done(&names, &plan);
    let mut listing = entries(&disk);
    for (number, entry) in (50..).zip(&mut listing) {
        entry.size = 0;
        entry.file.1 = number;
    }
    for stamp in &mut done[0].stamps {
        stamp.size = 0;
    }
    let undo = plan_undo(Work::Rename, &done, &folders(&done, listing.clone()));
    assert_eq!(all_steps(&undo), [["B.xmp > A.xmp", "B.CR3 > A.CR3"]]);
    // An empty photo of another time is not known to be the same.
    for entry in &mut listing {
        entry.modified += std::time::Duration::from_secs(9);
    }
    let undo = plan_undo(Work::Rename, &done, &folders(&done, listing));
    assert!(undo.units.is_empty(), "{undo:?}");
}

#[test]
fn a_changed_copy_stays() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let plan = transferred(&names, Work::Copy);
    for changed in ["t/A.xmp", "t/A.CR3", "t/A.CR3.xmp", "t/A.acr"] {
        let undo = undone_after(&names, &plan, &[(changed, Some("changed"))]);
        assert_eq!(all_steps(&undo), [["t/B.CR3 > Trash"]], "{changed}");
        assert_eq!(
            reasons(&undo.skipped),
            [("t/A.CR3".into(), "it has changed since")],
            "{changed}"
        );
    }
    // Of the same size, but written later, or another file.
    let (done, disk) = done(&names, &plan);
    for change in [
        |e: &mut Entry| e.modified += Duration::from_secs(1),
        |e: &mut Entry| e.file = (1, 7),
    ] {
        let mut now = entries(&disk);
        let copy = now.iter_mut().find(|e| e.path.ends_with("t/A.xmp"));
        change(copy.unwrap());
        let undo = plan_undo(Work::Copy, &done, &folders(&done, now));
        assert_eq!(all_steps(&undo), [["t/B.CR3 > Trash"]]);
    }
}

#[test]
fn undo_never_makes_a_pair_of_strangers() {
    let taken = |names: &[&str], plan: &FilePlan, new: &str| {
        let undo = undone_after(names, plan, &[(new, Some("new"))]);
        assert!(undo.units.is_empty(), "{new}: {undo:?}");
        undo.skipped[0].reason.clone()
    };
    let names = ["A.JPG"];
    let plans = [
        moved(&names, &[], OnClash::Skip),
        renamed(&names, &[("A.JPG", "B")]).unwrap(),
        plan_trash(&all_groups(&names)),
    ];
    for plan in &plans {
        for new in ["A.CR3", "a.xmp", "A.JPG", "A.JPG.xmp", "A.acr", "A.JPG.dng"] {
            let folder = match plan.work {
                Work::Rename => "is in the folder",
                _ => "is in the old folder",
            };
            let expected = match new {
                "A.JPG" => "the name A.JPG is taken".to_owned(),
                "A.CR3" | "A.JPG.dng" => format!("another photo, {new}, {folder}"),
                _ => format!("{new}, which belongs to another photo, {folder}"),
            };
            assert_eq!(taken(&names, plan, new), expected);
        }
    }
    // At its present place it became one of a pair.
    for (plan, new) in plans.iter().zip(["t/A.CR3", "B.CR3"]) {
        assert_eq!(
            taken(&names, plan, new),
            "another photo has the same name now"
        );
    }
    let names = ["A.CR3"];
    let plan = moved(&names, &[], OnClash::Skip);
    assert_eq!(
        taken(&names, &plan, "t/A.JPG"),
        "another photo has the same name now"
    );
}

#[test]
fn a_new_file_with_the_name_of_an_old_neighbour_is_a_stranger() {
    // A.xmp went with A.PSD. The one that is there now is of someone else.
    let names = ["A.JPG", "A.PSD", "A.png", "A.xmp"];
    let files = files_for(&names, "psd");
    let groups = groups(&scanned(&files), &entries(&files));
    let groups: Vec<Group> = groups.into_iter().map(Result::unwrap).collect();
    let plan = plan_trash(&groups[..2]);
    let undo = undone_after(&names, &plan, &[("A.xmp", Some("new"))]);
    assert!(undo.units.is_empty(), "{undo:?}");
    assert_eq!(undone(&names, &plan).units.len(), 1);
}

#[test]
fn a_photo_does_not_go_back_without_its_partner_or_a_sidecar() {
    let names = ["A.CR3", "A.JPG", "A.CR3.xmp", "A.dng"];
    let plan = renamed(&names, &[("A.CR3", "B")]).unwrap();
    for (gone, reason) in [
        ("B.CR3", "it is no longer there"),
        ("B.JPG", "it is no longer there"),
        ("B.CR3.xmp", "B.CR3.xmp is no longer there"),
    ] {
        let undo = undone_after(&names, &plan, &[(gone, None)]);
        assert!(undo.units.is_empty());
        assert_eq!(reasons(&undo.skipped), [("B.CR3".into(), reason)]);
    }
}

#[test]
fn undoing_a_spelling_leaves_the_sidecar_beside_it() {
    let names = ["a.jpg", "a.psd", "a.xmp"];
    let files = files_for(&names, "psd");
    let groups = groups(&scanned(&files), &entries(&files));
    let jpeg = groups.into_iter().next().unwrap().unwrap();
    let change = [(jpeg.id, "A".to_owned())];
    let plan = plan_rename(&[jpeg], &change, &entries(&files)).unwrap();
    assert_eq!(all_steps(&undone(&names, &plan)), [["A.jpg > a.jpg"]]);
    // A newcomer spelled a would take a.xmp from its photo.
    let names = ["a.png", "a.xmp"];
    let plan = renamed(&names, &[("a.png", "A")]).unwrap();
    let undo = undone_after(&names, &plan, &[("a.jpg", Some("new"))]);
    assert_eq!(
        reasons(&undo.skipped),
        [("A.png".into(), "another photo has the same name now")]
    );
}

#[test]
fn a_shared_sidecar_does_not_go_back_with_one_of_two() {
    let names = ["A.CR3", "A.dng", "A.xmp"];
    let mut files = files(&names);
    files[2].1 = "damaged".to_owned();
    let groups = groups(&scanned(&files), &entries(&files));
    let groups: Vec<Group> = groups.into_iter().map(Result::unwrap).collect();
    let to = Path::new("/p/t");
    let plan = plan_transfer(&groups, to, &[], Work::Move, OnClash::Skip);
    assert_eq!(undone(&names, &plan).units.len(), 1);
    // The CR3 cannot go back any more, so the others stay, too.
    let undo = undone_after(&names, &plan, &[("t/A.JPG", Some("new"))]);
    assert!(undo.units.is_empty(), "{undo:?}");
    assert_eq!(undo.skipped.len(), 2);
}

#[test]
fn undoing_a_spelling_works_beside_a_partner_spelled_that_way() {
    let names = ["IMG.CR3", "img.JPG", "img.xmp"];
    let plan = renamed(&names, &[("IMG.CR3", "img")]).unwrap();
    assert_eq!(all_steps(&plan), [["IMG.CR3 > img.CR3"]]);
    assert_eq!(all_steps(&undone(&names, &plan)), [["img.CR3 > IMG.CR3"]]);
}

#[test]
fn a_new_file_that_differs_in_case_from_a_neighbour_is_a_stranger() {
    let names = ["A.png", "A.psd"];
    let plan = plan_trash(&all_groups(&names)[..1]);
    let undo = undone_after(&names, &plan, &[("A.PSD", Some("new"))]);
    assert_eq!(undo.skipped.len(), 1);
}

#[test]
fn undo_knows_neighbours_that_differ_only_in_case() {
    let names = ["a.png", "A.psd", "A.acr", "a.acr"];
    let plan = plan_trash(&all_groups(&names)[1..]);
    assert_eq!(undone(&names, &plan).units.len(), 1);
}

#[test]
fn a_ring_stays_if_one_of_its_photos_is_gone() {
    let names = ["A.CR3", "B.CR3", "C.CR3"];
    let changes = [("A.CR3", "B"), ("B.CR3", "C"), ("C.CR3", "A")];
    let plan = renamed(&names, &changes).unwrap();
    let undo = undone_after(&names, &plan, &[("A.CR3", None)]);
    assert!(undo.units.is_empty());
    assert_eq!(undo.skipped.len(), 3);
}

#[test]
fn photos_that_shared_a_name_stay_if_one_of_them_is_gone() {
    // Left alone with A.xmp, the last one would take it.
    let names = ["A.CR3", "A.dng", "A.psd", "A.xmp"];
    let to_b = [("A.CR3", "B"), ("A.dng", "B"), ("A.psd", "B")];
    let together = "another photo that shared its name cannot go back";
    for plan in [
        transferred(&names, Work::Move),
        renamed(&names, &to_b).unwrap(),
    ] {
        assert_eq!(plan.units.len(), 3);
        let undo = undone(&names, &plan);
        assert_eq!(undo.units.len(), 1);
        assert_eq!(undo.units[0].photos.len(), 3);
        let gone = plan.units[0].steps.last().unwrap().to.clone().unwrap();
        let undo = undone_after(&names, &plan, &[(&short(&gone), None)]);
        assert_eq!(undo.units, []);
        let reasons = reasons(&undo.skipped);
        assert_eq!(reasons.len(), 3);
        assert_eq!(reasons[0].1, together);
        assert_eq!(reasons[2].1, "it is no longer there");
    }
}

/// Moves the first photo, whose shared sidecar names its JPEG.
fn moved_pair(names: &[&str]) -> FilePlan {
    let files = files_for(names, "jpg");
    let groups = groups(&scanned(&files), &entries(&files));
    let pair = groups.into_iter().next().unwrap().unwrap();
    let to = Path::new("/p/t");
    plan_transfer(&[pair], to, &[], Work::Move, OnClash::Skip)
}

/// `files` with the last one a sidecar for this type of file.
fn files_for(names: &[&str], extension: &str) -> Vec<(PathBuf, String)> {
    let mut files = files(names);
    files.last_mut().unwrap().1 = random::sidecar(1, extension);
    files
}

#[test]
fn undoing_a_swap_of_two_photos_with_one_name_gives_back_every_name() {
    let names = ["A.CR3", "A.psd", "B.png", "A.xmp"];
    let changes = [("A.CR3", "B"), ("A.psd", "B"), ("B.png", "A")];
    let plan = renamed(&names, &changes).unwrap();
    let (done, disk) = done(&names, &plan);
    let undo = plan_undo(Work::Rename, &done, &folders(&done, entries(&disk)));
    let mut disk = disk;
    for step in undo.units.iter().flat_map(|u| &u.steps) {
        let file = disk.iter_mut().find(|(path, _)| *path == step.from);
        file.unwrap().0 = step.to.clone().unwrap();
    }
    disk.sort_unstable();
    let mut before = files(&names);
    before.sort_unstable();
    assert_eq!(disk, before);
}

#[test]
fn a_neighbour_that_was_there_before_does_not_prevent_undo() {
    let names = ["A.JPG", "A.PSD", "A.xmp", "A.acr"];
    let groups = all_groups(&names);
    let to = Path::new("/p/t");
    let only = plan_transfer(&groups[1..], to, &[], Work::Move, OnClash::Skip);
    assert_eq!(all_steps(&undone(&names, &only)), [["t/A.PSD > A.PSD"]]);
    let trash = plan_trash(&groups[1..]);
    assert_eq!(undone(&names, &trash).units.len(), 1);
    // Those that shared a name go back as one.
    let plan = renamed(&names, &[("A.JPG", "B"), ("A.PSD", "C")]).unwrap();
    assert_eq!(undone(&names, &plan).units.len(), 1);
    // Without A.JPG, its sidecar would now go to the PSD.
    let undo = undone_after(&names, &only, &[("A.JPG", None)]);
    assert_eq!(
        reasons(&undo.skipped),
        [(
            "t/A.PSD".into(),
            "A.JPG has left the old folder, but not all of its files"
        )]
    );
}

#[test]
fn a_refused_undo_keeps_back_those_that_need_its_name() {
    let names = ["A.CR3", "B.jpg", "C.png"];
    let changes = [("A.CR3", "B"), ("B.jpg", "C"), ("C.png", "D")];
    let plan = renamed(&names, &changes).unwrap();
    let undo = undone_after(&names, &plan, &[("A.jpg", Some("new"))]);
    assert!(undo.units.is_empty());
    assert_eq!(
        reasons(&undo.skipped),
        [
            ("B.CR3".into(), "another photo, A.jpg, is in the folder"),
            ("C.jpg".into(), NEEDED),
            ("D.png".into(), NEEDED)
        ]
    );
}

// Repair.

fn step(from: &str, to: Option<&str>, size: u64) -> Step {
    Step {
        from: from.into(),
        to: to.map(PathBuf::from),
        role: match from.ends_with(".xmp") {
            true => Role::Sidecar,
            false => Role::Photo,
        },
        size,
    }
}

/// A sidecar of 5 bytes and a photo of 100 on their way from A to B.
fn on_the_way() -> Unit {
    Unit {
        photos: vec![PhotoId(0)],
        steps: vec![
            step("/p/A.xmp", Some("/p/B.xmp"), 5),
            step("/p/A.CR3", Some("/p/B.CR3"), 100),
        ],
        bytes: 105,
        needs: Vec::new(),
        beside: Vec::new(),
    }
}

fn begun(unit: &Unit) -> Begun {
    Begun {
        index: 0,
        unit: unit.clone(),
        placed: vec![None; unit.steps.len()],
    }
}

fn begun_all(plan: &FilePlan) -> Vec<Begun> {
    let units = plan.units.iter().enumerate();
    units
        .map(|(index, unit)| Begun {
            index,
            ..begun(unit)
        })
        .collect()
}

/// `repair` for a unit that ran alone.
fn repair_unit(unit: &Unit, work: Work, find: impl Fn(&Path) -> Option<Found>) -> Repair {
    let mut found = repair(&[begun(unit)], work, find);
    assert_eq!(found.len(), 1);
    found.remove(0)
}

fn found(name: &str, size: u64, number: u64) -> Found {
    Found {
        name: name.into(),
        size,
        file: (1, number),
    }
}

/// Files given as name, size, file number.
fn on_disk(files: &[(&str, u64, u64)]) -> HashMap<PathBuf, Found> {
    let file = |&(name, size, number): &(&str, u64, u64)| {
        (Path::new("/p").join(name), found(name, size, number))
    };
    files.iter().map(file).collect()
}

/// Repairs with these files on the disk. Those at the new places are the copies.
fn repaired(unit: &Unit, work: Work, disk: &[(&str, u64, u64)]) -> Repair {
    let disk = on_disk(disk);
    let find = |path: &Path| disk.get(path).cloned();
    let copies = unit.steps.iter().map(|s| find(s.to.as_deref()?));
    let begun = Begun {
        placed: copies.map(|c| Some(c?.file.1)).collect(),
        ..begun(unit)
    };
    repair(&[begun], work, find).remove(0)
}

#[test]
fn a_whole_unit_needs_no_repair() {
    let unit = on_the_way();
    let start = [("A.xmp", 5, 1), ("A.CR3", 100, 2)];
    let end = [("B.xmp", 5, 1), ("B.CR3", 100, 2)];
    for work in [Work::Move, Work::Rename, Work::CopyThenRemove, Work::Copy] {
        assert_eq!(repaired(&unit, work, &start), Repair::Nothing);
        assert_eq!(repaired(&unit, work, &end), Repair::Nothing);
    }
}

/// Another program has written into the sidecar before the repair.
#[test]
fn a_whole_unit_with_a_changed_sidecar_needs_no_repair() {
    let unit = on_the_way();
    let start = [("A.xmp", 7, 9), ("A.CR3", 100, 2)];
    let end = [("B.xmp", 7, 9), ("B.CR3", 100, 2)];
    for work in [Work::Move, Work::Rename, Work::Trash, Work::CopyThenRemove] {
        assert_eq!(repaired(&unit, work, &start), Repair::Nothing, "{work:?}");
        assert_eq!(repaired(&unit, work, &end), Repair::Nothing, "{work:?}");
    }

    let is_unclear = |disk: &[(&str, u64, u64)]| {
        let repair = repaired(&unit, Work::Move, disk);
        assert!(matches!(repair, Repair::Unclear(_)), "{disk:?}: {repair:?}");
    };
    // Empty, no file, or something at the other end.
    is_unclear(&[("A.xmp", 0, 9), ("A.CR3", 100, 2)]);
    is_unclear(&[("A.xmp", u64::MAX, 9), ("A.CR3", 100, 2)]);
    is_unclear(&[("A.xmp", 7, 9), ("A.CR3", 100, 2), ("B.xmp", 5, 1)]);
    is_unclear(&[("A.xmp", 7, 9), ("A.CR3", 100, 2), ("B.CR3", 0, 1)]);
    // Not together, or another photo.
    is_unclear(&[("A.xmp", 7, 9), ("B.CR3", 100, 2)]);
    is_unclear(&[("A.xmp", 7, 9), ("A.CR3", 101, 2)]);
    is_unclear(&[("A.CR3", 100, 2)]);
    // A copy that is another file than the one that was noted.
    let begun = Begun {
        placed: vec![Some(1), Some(3)],
        ..begun(&unit)
    };
    let disk = on_disk(&end);
    let find = |path: &Path| disk.get(path).cloned();
    let judged = repair(&[begun], Work::CopyThenRemove, find);
    assert!(matches!(judged[0], Repair::Unclear(_)), "{judged:?}");
}

/// As on exFAT, where the name of the first file is claimed before it moves.
#[test]
fn a_claim_is_removed_although_the_sidecar_has_changed() {
    let claimed = |claim: &str| Repair::Back {
        claims: vec![Path::new("/p").join(claim)],
        steps: vec![],
    };
    let start = [("A.xmp", 7, 9), ("A.CR3", 100, 2), ("B.xmp", 0, 3)];
    assert_eq!(
        repaired(&on_the_way(), Work::Move, &start),
        claimed("B.xmp")
    );
    let end = [("B.xmp", 7, 9), ("B.CR3", 100, 2), ("A.CR3", 0, 3)];
    assert_eq!(repaired(&on_the_way(), Work::Move, &end), claimed("A.CR3"));
    // It can be the sidecar itself, and the other one is new.
    let disk = [("A.xmp", 7, 9), ("A.CR3", 100, 2), ("B.xmp", 0, 1)];
    let repair = repaired(&with_empty_sidecar(), Work::Move, &disk);
    assert!(matches!(repair, Repair::Unclear(_)), "{repair:?}");
}

/// The changed sidecar at a name that both use can be that of either.
#[test]
fn a_changed_sidecar_at_a_shared_name_is_unclear() {
    let next = Unit {
        photos: vec![PhotoId(1)],
        steps: vec![
            step("/p/B.xmp", Some("/p/C.xmp"), 6),
            step("/p/B.CR3", Some("/p/C.CR3"), 200),
        ],
        ..on_the_way()
    };
    let first = Unit {
        needs: vec![0],
        ..on_the_way()
    };
    let lot = [
        begun(&next),
        Begun {
            index: 1,
            ..begun(&first)
        },
    ];
    let disk = on_disk(&[
        ("A.xmp", 5, 1),
        ("A.CR3", 100, 2),
        ("B.xmp", 7, 3),
        ("B.CR3", 200, 4),
    ]);
    let find = |path: &Path| disk.get(path).cloned();
    let judged = repair(&lot, Work::Rename, find);
    assert!(matches!(judged[0], Repair::Unclear(_)), "{judged:?}");

    // Two photos in one unit that swap their names, after their sidecars have.
    let swap = Unit {
        steps: vec![
            step("/p/A.xmp", Some("/p/T.xmp"), 5),
            step("/p/A.CR3", Some("/p/T.CR3"), 100),
            step("/p/B.xmp", Some("/p/A.xmp"), 6),
            step("/p/T.xmp", Some("/p/B.xmp"), 5),
            step("/p/B.CR3", Some("/p/A.CR3"), 200),
            step("/p/T.CR3", Some("/p/B.CR3"), 100),
        ],
        ..on_the_way()
    };
    let disk = [
        ("A.xmp", 7, 1),
        ("B.xmp", 5, 2),
        ("A.CR3", 100, 3),
        ("B.CR3", 200, 4),
    ];
    let repair = repaired(&swap, Work::Rename, &disk);
    assert!(matches!(repair, Repair::Unclear(_)), "{repair:?}");
}

#[test]
fn half_a_move_goes_back() {
    let disk = [("B.xmp", 5, 1), ("A.CR3", 100, 2)];
    let back = Repair::Back {
        claims: vec![],
        steps: vec![step("/p/B.xmp", Some("/p/A.xmp"), 5)],
    };
    assert_eq!(repaired(&on_the_way(), Work::Move, &disk), back);
}

#[test]
fn an_empty_file_that_claims_a_name_is_not_the_photo() {
    let disk = [("B.xmp", 5, 1), ("A.CR3", 100, 2), ("B.CR3", 0, 3)];
    let back = Repair::Back {
        claims: vec!["/p/B.CR3".into()],
        steps: vec![step("/p/B.xmp", Some("/p/A.xmp"), 5)],
    };
    assert_eq!(repaired(&on_the_way(), Work::Move, &disk), back);
    let disk = [("A.xmp", 5, 1), ("A.CR3", 100, 2), ("B.xmp", 0, 3)];
    let claim_only = Repair::Back {
        claims: vec!["/p/B.xmp".into()],
        steps: vec![],
    };
    for work in [Work::Move, Work::Copy, Work::CopyThenRemove] {
        assert_eq!(repaired(&on_the_way(), work, &disk), claim_only);
    }
    // An empty file that the work cannot have made is not touched.
    let disk = [("A.xmp", 5, 1), ("A.CR3", 100, 2), ("B.CR3", 0, 3)];
    assert!(matches!(
        repaired(&on_the_way(), Work::Move, &disk),
        Repair::Unclear(_)
    ));
    for work in [Work::Copy, Work::CopyThenRemove] {
        assert_eq!(repaired(&on_the_way(), work, &disk), Repair::Nothing);
    }
}

/// A photo with an empty sidecar.
fn with_empty_sidecar() -> Unit {
    Unit {
        steps: vec![
            step("/p/A.xmp", Some("/p/B.xmp"), 0),
            step("/p/A.CR3", Some("/p/B.CR3"), 100),
        ],
        ..on_the_way()
    }
}

#[test]
fn a_rename_of_an_empty_sidecar_is_repaired_without_its_number() {
    let unit = with_empty_sidecar();
    // Each time that it is looked at, it has another number.
    for number in [1, 8] {
        let disk = [("B.xmp", 0, number), ("A.CR3", 100, 2)];
        let back = Repair::Back {
            claims: vec![],
            steps: vec![step("/p/B.xmp", Some("/p/A.xmp"), 0)],
        };
        assert_eq!(repaired(&unit, Work::Rename, &disk), back);
    }
    // One is the sidecar, the other claims a name, or is somebody else's.
    let disk = [("A.xmp", 0, 1), ("B.xmp", 0, 8), ("A.CR3", 100, 2)];
    let places = vec!["/p/A.xmp".into(), "/p/B.xmp".into()];
    let unclear = Repair::Unclear(places);
    assert_eq!(repaired(&unit, Work::Rename, &disk), unclear);
    // Also if that is the whole unit.
    let alone = Unit {
        steps: unit.steps[..1].to_vec(),
        ..unit
    };
    assert_eq!(repaired(&alone, Work::Rename, &disk[..2]), unclear);
}

#[test]
fn an_empty_copy_with_another_number_is_not_removed() {
    let unit = with_empty_sidecar();
    let disk = [("A.xmp", 0, 1), ("A.CR3", 100, 2), ("B.xmp", 0, 8)];
    let judged = |work: Work, placed: [Option<u64>; 2], disk: &[(&str, u64, u64)]| {
        let disk = on_disk(disk);
        let placed = placed.to_vec();
        let begun = Begun {
            placed,
            ..begun(&unit)
        };
        repair(&[begun], work, |path| disk.get(path).cloned()).remove(0)
    };
    let claim = Repair::Back {
        claims: vec!["/p/B.xmp".into()],
        steps: vec![],
    };
    let places = vec!["/p/A.xmp".into(), "/p/B.xmp".into()];
    for work in [Work::Copy, Work::CopyThenRemove] {
        assert_eq!(
            judged(work, [Some(7), None], &disk),
            Repair::Unclear(places.clone())
        );
        assert_eq!(judged(work, [Some(8), None], &disk), claim);
        // Without a number the name was not claimed yet, so it is not the app's.
        assert_eq!(judged(work, [None, None], &disk), Repair::Nothing);
    }
    // Nothing has to be removed if the copy is complete.
    let mut disk = disk.to_vec();
    disk.push(("B.CR3", 100, 9));
    assert_eq!(
        judged(Work::Copy, [Some(7), Some(9)], &disk),
        Repair::Nothing
    );
    assert_eq!(
        judged(Work::CopyThenRemove, [Some(7), Some(9)], &disk),
        Repair::InBothPlaces {
            to_compare: unit.steps.clone()
        }
    );
}

#[test]
fn a_change_of_letter_case_is_seen_by_the_listed_name() {
    let unit = Unit {
        steps: vec![
            step("/p/a.xmp", Some("/p/A.xmp"), 0),
            step("/p/a.cr3", Some("/p/A.cr3"), 100),
        ],
        ..on_the_way()
    };
    // Each file is found by both names, and an empty one has a new number each
    // time.
    let judged = |xmp: &str, cr3: &str| {
        repair_unit(&unit, Work::Rename, |path| {
            let is_xmp = path.extension().unwrap() == "xmp";
            Some(if is_xmp {
                found(xmp, 0, 1 + name_of(path).len() as u64)
            } else {
                found(cr3, 100, 9)
            })
        })
    };
    assert_eq!(judged("a.xmp", "a.cr3"), Repair::Nothing);
    assert_eq!(judged("A.xmp", "A.cr3"), Repair::Nothing);
    let back = Repair::Back {
        claims: vec![],
        steps: vec![step("/p/A.xmp", Some("/p/a.xmp"), 0)],
    };
    assert_eq!(judged("A.xmp", "a.cr3"), back);
    // Somebody spelled it in a third way.
    assert!(matches!(judged("A.xmp", "a.CR3"), Repair::Unclear(_)));
}

#[test]
fn a_swap_of_names_that_differ_in_case_is_seen_by_the_listed_names() {
    let names = ["A.jpg", "B.JPG"];
    let plan = renamed(&names, &[("A.jpg", "B"), ("B.JPG", "A")]).unwrap();
    let size = UNCLAIMED.len() as u64;
    let judged = |disk: &[(&str, u64)]| {
        repair_unit(&plan.units[0], Work::Rename, |path| {
            let is_it = |(name, _): &&(&str, u64)| fold(name) == fold(name_of(path));
            let (name, number) = disk.iter().find(is_it)?;
            Some(found(name, size, *number))
        })
    };
    assert_eq!(judged(&[("A.jpg", 1), ("B.JPG", 2)]), Repair::Nothing);
    assert_eq!(judged(&[("B.jpg", 1), ("A.JPG", 2)]), Repair::Nothing);
    let back = |steps: Vec<Step>| Repair::Back {
        claims: vec![],
        steps,
    };
    let unpark = step("/p/A (renaming).jpg", Some("/p/A.jpg"), size);
    assert_eq!(
        judged(&[("A (renaming).jpg", 1), ("B.JPG", 2)]),
        back(vec![unpark.clone()])
    );
    let return_b = step("/p/A.JPG", Some("/p/B.JPG"), size);
    assert_eq!(
        judged(&[("A (renaming).jpg", 1), ("A.JPG", 2)]),
        back(vec![return_b, unpark])
    );
}

#[test]
fn both_accent_forms_of_a_name_are_one_place() {
    let names = ["A.jpg", "\u{e9}.jpg"];
    let changes = [("A.jpg", "e\u{301}"), ("\u{e9}.jpg", "A")];
    let plan = renamed(&names, &changes).unwrap();
    let size = UNCLAIMED.len() as u64;
    let unit = &plan.units[0];
    let judged = |disk: &[&str]| {
        repair_unit(unit, Work::Rename, |path| {
            let is_it = |name: &&&str| fold(name) == fold(name_of(path));
            Some(found(disk.iter().find(is_it)?, size, 1))
        })
    };
    assert_eq!(judged(&names), Repair::Nothing);
    assert_eq!(judged(&["A.jpg", "e\u{301}.jpg"]), Repair::Nothing);
    let Repair::Back { claims, steps } = judged(&["A (renaming).jpg", "A.jpg"]) else {
        panic!("not taken back");
    };
    assert!(claims.is_empty());
    let back: Vec<_> = steps.iter().map(|s| (&s.from, s.to.as_ref())).collect();
    let made = unit.steps[..2].iter().rev();
    let made: Vec<_> = made
        .map(|s| (s.to.as_ref().unwrap(), Some(&s.from)))
        .collect();
    assert_eq!(back, made);
}

#[test]
fn accent_forms_are_found_on_a_drive_that_tells_them_apart() {
    let names = ["A.jpg", "\u{e9}.jpg"];
    let changes = [("A.jpg", "e\u{301}"), ("\u{e9}.jpg", "A")];
    let plan = renamed(&names, &changes).unwrap();
    let size = UNCLAIMED.len() as u64;
    let judged = |disk: &[(&str, u64)]| {
        repair_unit(&plan.units[0], Work::Rename, |path| {
            let (name, size) = disk.iter().find(|(name, _)| *name == name_of(path))?;
            Some(found(name, *size, 1))
        })
    };
    let end = [("A.jpg", size), ("e\u{301}.jpg", size)];
    assert_eq!(judged(&end), Repair::Nothing);
    // The claim has the new form.
    let claimed = [
        ("A (renaming).jpg", size),
        ("A.jpg", size),
        ("e\u{301}.jpg", 0),
    ];
    let Repair::Back { claims, .. } = judged(&claimed) else {
        panic!("not taken back");
    };
    assert_eq!(claims, [Path::new("/p/e\u{301}.jpg")]);
    // Somebody else has a file in the other form.
    let both = [end[0], end[1], ("\u{e9}.jpg", size)];
    assert!(matches!(judged(&both), Repair::Unclear(_)));
}

#[test]
fn a_finished_copy_is_in_both_places() {
    let mut disk = vec![
        ("A.xmp", 5, 1),
        ("A.CR3", 100, 2),
        ("B.xmp", 5, 3),
        ("B.CR3", 100, 4),
    ];
    let unit = on_the_way();
    assert_eq!(
        repaired(&unit, Work::CopyThenRemove, &disk),
        Repair::InBothPlaces {
            to_compare: unit.steps.clone()
        }
    );
    // For a plain copy that is how it should be.
    assert_eq!(repaired(&unit, Work::Copy, &disk), Repair::Nothing);
    disk.remove(0);
    assert_eq!(
        repaired(&unit, Work::CopyThenRemove, &disk),
        Repair::InBothPlaces {
            to_compare: unit.steps[1..].to_vec()
        }
    );
    // The same file by another path is no copy: its source must stay.
    let one = [
        ("A.xmp", 5, 1),
        ("A.CR3", 100, 2),
        ("B.xmp", 5, 1),
        ("B.CR3", 100, 2),
    ];
    assert_eq!(repaired(&unit, Work::CopyThenRemove, &one), Repair::Nothing);
}

#[test]
fn half_a_copy_goes_to_the_trash() {
    let disk = on_disk(&[("A.xmp", 5, 1), ("A.CR3", 100, 2), ("B.xmp", 5, 3)]);
    let back = Repair::Back {
        claims: vec![],
        steps: vec![step("/p/B.xmp", None, 5)],
    };
    let begun = Begun {
        placed: vec![Some(3), None],
        ..begun(&on_the_way())
    };
    for work in [Work::Copy, Work::CopyThenRemove] {
        let find = |path: &Path| disk.get(path).cloned();
        assert_eq!(
            repair(std::slice::from_ref(&begun), work, find),
            std::slice::from_ref(&back)
        );
    }
}

#[test]
fn a_foreign_file_of_the_same_size_is_no_copy() {
    let unit = on_the_way();
    let judged = |placed: [Option<u64>; 2], disk: &[(&str, u64, u64)]| {
        let begun = Begun {
            index: 0,
            unit: unit.clone(),
            placed: placed.to_vec(),
        };
        let disk = on_disk(disk);
        let find = |path: &Path| disk.get(path).cloned();
        repair(&[begun], Work::CopyThenRemove, find).remove(0)
    };
    // While A.CR3 was copied, another B.CR3 appeared.
    let disk = [
        ("A.xmp", 5, 1),
        ("A.CR3", 100, 2),
        ("B.xmp", 5, 3),
        ("B.CR3", 100, 9),
    ];
    let unsure = Repair::Unclear(vec!["/p/A.CR3".into(), "/p/B.CR3".into()]);
    let back = Repair::Back {
        claims: vec![],
        steps: vec![step("/p/B.xmp", None, 5)],
    };
    assert_eq!(judged([Some(3), Some(4)], &disk), unsure);
    assert_eq!(judged([Some(3), None], &disk), unsure);
    assert_eq!(judged([Some(3), None], &disk[..3]), back);
    assert!(matches!(
        judged([Some(8), Some(4)], &disk),
        Repair::Unclear(_)
    ));
    // Its source is gone, so this can only be the user's doing.
    assert!(matches!(
        judged([Some(3), Some(4)], &disk[2..]),
        Repair::Unclear(_)
    ));
    // Not known to be the app's, so it is not for the Trash.
    let unclear = Repair::Unclear(vec!["/p/A.xmp".into(), "/p/B.xmp".into()]);
    assert_eq!(judged([None, None], &disk[..3]), unclear);
    let both = Repair::InBothPlaces {
        to_compare: unit.steps.clone(),
    };
    assert_eq!(judged([Some(3), Some(9)], &disk), both);
    // Nobody can tell what was noted.
    let begun = Begun {
        placed: vec![Some(3)],
        ..begun(&unit)
    };
    let disk = on_disk(&disk);
    let found = repair(&[begun], Work::Copy, |path| disk.get(path).cloned());
    assert!(matches!(found[0], Repair::Unclear(_)));
}

/// Photos called 0, 1 and so on, each renamed to the next number.
fn renumbered(count: usize) -> Vec<Begun> {
    let names: Vec<String> = (0..count).map(|i| format!("{i}.CR3")).collect();
    let to: Vec<String> = (1..=count).map(|i| i.to_string()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let changes: Vec<_> = names
        .iter()
        .copied()
        .zip(to.iter().map(String::as_str))
        .collect();
    let plan = renamed(&names, &changes).unwrap();
    begun_all(&plan)
}

#[test]
fn a_chain_is_judged_as_a_whole_wherever_it_was_cut_off() {
    for is_alike in [false, true] {
        let mut lot = renumbered(6);
        // Each photo comes with a sidecar that goes first.
        for (index, begun) in lot.iter_mut().enumerate() {
            let size = if is_alike { 100 } else { 100 + index as u64 };
            begun.unit.steps[0].size = size;
            let mut sidecar = begun.unit.steps[0].clone();
            sidecar.size = size / 10;
            sidecar.from.set_extension("xmp");
            sidecar.to.as_mut().unwrap().set_extension("xmp");
            begun.unit.steps.insert(0, sidecar);
        }
        let mut disk = HashMap::new();
        for (number, step) in (0..).zip(lot.iter().flat_map(|b| &b.unit.steps)) {
            let name = name_of(&step.from);
            disk.insert(step.from.clone(), self::found(name, step.size, number));
        }
        for cut_off in 0..=12 {
            let found = repair(&lot, Work::Rename, |path| disk.get(path).cloned());
            for (index, found) in found.iter().enumerate() {
                let expected = if cut_off == 2 * index + 1 {
                    let step = &lot[index].unit.steps[0];
                    let from = step.to.clone().unwrap();
                    let to = Some(step.from.clone());
                    let steps = vec![Step { from, to, ..*step }];
                    let claims = vec![];
                    Repair::Back { claims, steps }
                } else {
                    Repair::Nothing
                };
                assert_eq!(*found, expected, "{index} at {cut_off}");
            }
            if cut_off < 12 {
                let step = &lot[cut_off / 2].unit.steps[cut_off % 2];
                let mut file = disk.remove(&step.from).unwrap();
                file.name = name_of(step.to.as_ref().unwrap()).into();
                assert!(disk.insert(step.to.clone().unwrap(), file).is_none());
            }
        }
    }
}

#[test]
fn a_file_missing_from_a_chain_leaves_the_others_clear() {
    let mut lot = renumbered(6);
    for (size, begun) in (100..).zip(&mut lot) {
        begun.unit.steps[0].size = size;
    }
    // 5 and 4 were renamed, then something took away the 2.
    let disk = on_disk(&[
        ("6.CR3", 100, 1),
        ("5.CR3", 101, 2),
        ("3.CR3", 102, 3),
        ("1.CR3", 104, 5),
        ("0.CR3", 105, 6),
    ]);
    let found = repair(&lot, Work::Rename, |path| disk.get(path).cloned());
    let lost = Repair::Unclear(vec!["/p/2.CR3".into(), "/p/3.CR3".into()]);
    for (index, found) in found.iter().enumerate() {
        let expected = if index == 3 { &lost } else { &Repair::Nothing };
        assert_eq!(found, expected, "{index}");
    }
}

#[test]
fn two_photos_that_one_file_could_be_are_both_unclear() {
    // Either the 1 went to 2 and is lost, or the 0 is.
    let mut lot = renumbered(3);
    for begun in &mut lot {
        begun.unit.steps[0].size = 100;
    }
    lot.remove(0);
    let begun = on_the_way();
    lot.push(Begun {
        index: 9,
        ..self::begun(&begun)
    });
    let disk = on_disk(&[("1.CR3", 100, 1), ("A.CR3", 100, 2), ("B.xmp", 5, 3)]);
    let found = repair(&lot, Work::Rename, |path| disk.get(path).cloned());
    assert!(matches!(found[0], Repair::Unclear(_)), "{found:?}");
    assert!(matches!(found[1], Repair::Unclear(_)), "{found:?}");
    assert!(matches!(found[2], Repair::Back { .. }), "{found:?}");
}

#[test]
fn missing_and_unexpected_files_are_left_alone() {
    let unclear = Repair::Unclear(vec!["/p/A.CR3".into(), "/p/B.CR3".into()]);
    let cases: [&[(&str, u64, u64)]; 4] = [
        &[("A.xmp", 5, 1)],
        &[("B.xmp", 5, 1)],
        &[("A.xmp", 5, 1), ("A.CR3", 99, 2)],
        &[("B.xmp", 5, 1), ("B.CR3", 99, 2)],
    ];
    for work in [Work::Move, Work::Copy, Work::CopyThenRemove] {
        for disk in cases {
            let found = repaired(&on_the_way(), work, disk);
            if work == Work::Move || disk[0].0 == "A.xmp" || disk.len() == 2 {
                assert_eq!(found, unclear, "{work:?} {disk:?}");
            } else {
                assert!(matches!(found, Repair::Unclear(_)), "{work:?} {disk:?}");
            }
        }
    }
    // Something else has taken the new name.
    let disk = [("A.xmp", 5, 1), ("A.CR3", 100, 2), ("B.CR3", 7, 3)];
    assert!(matches!(
        repaired(&on_the_way(), Work::Move, &disk),
        Repair::Unclear(_)
    ));
}

#[test]
fn a_file_lost_in_the_trash_is_named() {
    let mut unit = on_the_way();
    unit.steps.reverse();
    unit.steps[0].to = None;
    unit.steps[1].to = None;
    let disk = [("A.xmp", 5, 1)];
    let lost = Repair::Unclear(vec!["/p/A.CR3".into()]);
    assert_eq!(repaired(&unit, Work::Trash, &disk), lost);
    assert_eq!(repaired(&unit, Work::Trash, &[]), Repair::Nothing);
    unit.steps[0].to = Some("/p/bin.CR3".into());
    let back = Repair::Back {
        claims: vec![],
        steps: vec![step("/p/bin.CR3", Some("/p/A.CR3"), 100)],
    };
    let disk = [("A.xmp", 5, 1), ("bin.CR3", 100, 2)];
    assert_eq!(repaired(&unit, Work::Trash, &disk), back);
}

#[test]
fn a_new_letter_case_is_not_taken_back_from_under_another_photo() {
    let names = ["ab.dng", "ab.xmp", "AB.CR3"];
    let plan = renamed(&names, &[("ab.dng", "Ab"), ("AB.CR3", "ab")]).unwrap();
    let size = UNCLAIMED.len() as u64;
    let end = [("Ab.dng", 1), ("Ab.xmp", 2), ("ab.CR3", 3)];
    let found = repair(&begun_all(&plan), Work::Rename, |path| {
        let name = fold(name_of(path));
        let file = end.iter().find(|(n, _)| fold(n) == name)?;
        Some(self::found(file.0, size, file.1))
    });
    assert!(found.iter().all(|f| *f == Repair::Nothing), "{found:?}");
}

#[test]
fn another_photo_of_the_same_name_is_not_taken_back() {
    let names = ["A.CR3", "A.xmp"];
    for plan in [
        transferred(&names, Work::Move),
        renamed(&names, &[("A.CR3", "B")]).unwrap(),
    ] {
        let (done, disk) = done(&names, &plan);
        let mut now = entries(&disk);
        let start = now.clone();
        now.iter_mut()
            .filter(|e| is_photo(name_of(&e.path)))
            .for_each(|e| e.file.1 = 7);
        let undo = plan_undo(plan.work, &done, &folders(&done, now));
        assert!(undo.units.is_empty(), "{undo:?}");
        let reason = "it was changed or replaced since";
        assert_eq!(undo.skipped[0].reason, reason);
        // Edited, and saved in place.
        let mut now = start;
        for entry in &mut now {
            entry.modified += Duration::from_secs(1);
        }
        let undo = plan_undo(plan.work, &done, &folders(&done, now));
        assert!(undo.units.is_empty(), "{undo:?}");
        assert_eq!(undo.skipped[0].reason, "it has changed since");
    }
}

#[test]
fn a_pair_is_not_parted_by_a_new_raw() {
    let names = ["A.NEF", "A.JPG"];
    let undo = undone_after(
        &names,
        &transferred(&names, Work::Move),
        &[("t/A.DNG", Some("new"))],
    );
    assert!(undo.units.is_empty(), "{undo:?}");
}

#[test]
fn a_drive_plugged_in_again_has_the_same_copies() {
    let disk = on_disk(&[("A.xmp", 5, 1), ("A.CR3", 100, 2), ("B.xmp", 5, 3)]);
    let begun = Begun {
        placed: vec![Some(3), None],
        ..begun(&on_the_way())
    };
    let found = repair(&[begun], Work::CopyThenRemove, |path| {
        disk.get(path).cloned()
    });
    assert!(matches!(found[0], Repair::Back { .. }), "{found:?}");
}

#[test]
fn a_folder_that_was_not_listed_is_not_taken_for_an_empty_one() {
    let names = ["A.JPG"];
    let (done, disk) = done(&names, &transferred(&names, Work::Move));
    let mut folders = folders(&done, entries(&disk));
    folders.retain(|f| f.path.ends_with("t"));
    let undo = plan_undo(Work::Move, &done, &folders);
    assert!(undo.units.is_empty(), "{undo:?}");
}
