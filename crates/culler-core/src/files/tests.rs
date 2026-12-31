use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use culler_xmp::XmpData;

use super::*;
use crate::scan::arrange;
use crate::{Photo, SidecarPath};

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
                modified: SystemTime::UNIX_EPOCH,
                sidecar: SidecarPath {
                    path: PathBuf::new(),
                    exists: false,
                },
                xmp: XmpData::default(),
                captured: None,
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
    path.display().to_string()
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
fn a_sidecar_of_nobody_keeps_its_photos_where_they_are() {
    // It names a DNG that is gone. Once one of these left, the other would get
    // its rating.
    let mut files = files(&["A.JPG", "A.PSD", "A.PSD.xmp", "A.xmp"]);
    files[3].1 = random::sidecar(1, "dng");
    for photo in scanned(&files) {
        let reason = group(&photo, &entries(&files)).unwrap_err();
        assert_eq!(reason, "it is not clear which photo A.xmp belongs to");
    }
    // It names the PSD, so the JPEG can go.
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
fn a_sidecar_that_may_be_anothers_is_refused() {
    let mut files = files(&["A.CR3", "A.PSD", "A.xmp"]);
    files[2].1 = "damaged".to_owned();
    for photo in scanned(&files) {
        let reason = group(&photo, &entries(&files)).unwrap_err();
        assert_eq!(reason, "it is not clear which photo A.xmp belongs to");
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
    let two = photo(&["A.JPG", "A.PSD"], "A.JPG");
    let now = listing(&["A.JPG", "A.PSD", "A.xmp"]);
    assert_eq!(group(&two, &now).unwrap_err(), CHANGED);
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

fn done(unit: &Unit) -> Done {
    let stamp = |s: &Step| Stamp {
        size: s.size + 1,
        modified: SystemTime::UNIX_EPOCH,
        file: (1, 1),
    };
    Done {
        stamps: unit.steps.iter().map(stamp).collect(),
        unit: unit.clone(),
    }
}

fn undone(plan: &FilePlan) -> FilePlan {
    plan_undo(plan.work, &plan.units.iter().map(done).collect::<Vec<_>>())
}

#[test]
fn undoing_a_chain_runs_in_reverse() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let undo = undone(&renamed(&names, &[("A.CR3", "B"), ("B.CR3", "C")]).unwrap());
    assert_eq!(undo.work, Work::Rename);
    assert_eq!(
        all_steps(&undo),
        [
            vec!["B.xmp > A.xmp", "B.CR3 > A.CR3"],
            vec!["C.CR3 > B.CR3"]
        ]
    );
    // A sidecar that has changed goes back as it is now.
    assert_eq!(undo.units[0].steps[0].size, UNCLAIMED.len() as u64 + 1);
}

#[test]
fn undoing_a_swap_parks_again() {
    let names = ["A.CR3", "A.xmp", "B.CR3"];
    let undo = undone(&renamed(&names, &[("A.CR3", "B"), ("B.CR3", "A")]).unwrap());
    assert_eq!(
        all_steps(&undo),
        [[
            "B.xmp > A (renaming).xmp",
            "B.CR3 > A (renaming).CR3",
            "A.CR3 > B.CR3",
            "A (renaming).xmp > A.xmp",
            "A (renaming).CR3 > A.CR3"
        ]]
    );
}

#[test]
fn undoing_a_copy_trashes_the_copies() {
    let groups = all_groups(&["A.CR3", "A.xmp"]);
    let to = Path::new("/p/t");
    let undo = undone(&plan_transfer(&groups, to, &[], Work::Copy, OnClash::Skip));
    assert_eq!(undo.work, Work::Trash);
    assert_eq!(all_steps(&undo), [["t/A.CR3 > Trash", "t/A.xmp > Trash"]]);
    let undo = undone(&plan_transfer(
        &groups,
        to,
        &[],
        Work::CopyThenRemove,
        OnClash::Skip,
    ));
    assert_eq!(undo.work, Work::CopyThenRemove);
    assert_eq!(all_steps(&undo), [["t/A.xmp > A.xmp", "t/A.CR3 > A.CR3"]]);
}

#[test]
fn undoing_trash_needs_the_places_there() {
    let mut plan = plan_trash(&all_groups(&["A.CR3", "A.xmp", "B.CR3"]));
    for step in &mut plan.units[0].steps {
        step.to = Some(Path::new("/bin").join(name_of(&step.from)));
    }
    let undo = undone(&plan);
    assert_eq!(undo.work, Work::Move);
    assert_eq!(
        all_steps(&undo),
        [["/bin/A.xmp > A.xmp", "/bin/A.CR3 > A.CR3"]]
    );
    assert_eq!(
        reasons(&undo.skipped),
        [("B.CR3".into(), "it is not known where it is now")]
    );
}

#[test]
fn a_new_folder_is_removed_again() {
    let unit = Unit {
        photos: Vec::new(),
        steps: vec![step("/p/new", None, 0)],
        bytes: 0,
    };
    let undo = plan_undo(Work::NewFolder, &[done(&unit)]);
    assert_eq!(undo.work, Work::RemoveFolder);
    assert_eq!(undo.units[0].steps[0].from, Path::new("/p/new"));
    assert_eq!(repair(&unit, Work::NewFolder, |_| None), Repair::Nothing);
}

// Repair.

fn step(from: &str, to: Option<&str>, size: u64) -> Step {
    Step {
        from: from.into(),
        to: to.map(PathBuf::from),
        role: Role::Photo,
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
    }
}

/// Repairs with these files on the disk, given as name, size, file number.
fn repaired(unit: &Unit, work: Work, disk: &[(&str, u64, u64)]) -> Repair {
    let disk: HashMap<PathBuf, Found> = disk
        .iter()
        .map(|&(name, size, number)| {
            let file = (1, number);
            (Path::new("/p").join(name), Found { size, file })
        })
        .collect();
    repair(unit, work, |path| disk.get(path).copied())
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
}

#[test]
fn two_spellings_of_one_file_are_no_claim() {
    for size in [0, 100] {
        let one = Unit {
            steps: vec![step("/p/a.cr3", Some("/p/A.cr3"), size)],
            ..on_the_way()
        };
        // An empty file may be given another number each time.
        for number in [1, if size == 0 { 2 } else { 1 }] {
            let disk = [("a.cr3", size, 1), ("A.cr3", size, number)];
            assert_eq!(repaired(&one, Work::Rename, &disk), Repair::Nothing);
        }
        let mut two = one.clone();
        two.steps.insert(0, step("/p/a.xmp", Some("/p/A.xmp"), 0));
        let disk = [
            ("a.cr3", size, 1),
            ("A.cr3", size, 1),
            ("a.xmp", 0, 3),
            ("A.xmp", 0, 3),
        ];
        // Whether it was done cannot be seen, and going back does no harm.
        let back = Repair::Back {
            claims: vec![],
            steps: vec![
                step("/p/A.cr3", Some("/p/a.cr3"), size),
                step("/p/A.xmp", Some("/p/a.xmp"), 0),
            ],
        };
        assert_eq!(repaired(&two, Work::Rename, &disk), back);
    }
}

#[test]
fn names_that_differ_in_case_are_one_place_in_a_swap() {
    let names = ["A.jpg", "B.JPG"];
    let unit = &renamed(&names, &[("A.jpg", "B"), ("B.JPG", "A")])
        .unwrap()
        .units[0];
    let size = UNCLAIMED.len() as u64;
    // Each photo is found under the name that the other will have, too.
    let disk = [
        ("A.jpg", size, 1),
        ("A.JPG", size, 1),
        ("B.jpg", size, 2),
        ("B.JPG", size, 2),
    ];
    assert_eq!(repaired(unit, Work::Rename, &disk), Repair::Nothing);
    let disk = [
        ("A (renaming).jpg", size, 1),
        ("B.jpg", size, 2),
        ("B.JPG", size, 2),
    ];
    let Repair::Back { claims, steps } = repaired(unit, Work::Rename, &disk) else {
        panic!("not taken back");
    };
    assert!(claims.is_empty());
    assert_eq!(steps, [step("/p/A (renaming).jpg", Some("/p/A.jpg"), size)]);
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
        Repair::InBothPlaces
    );
    // For a plain copy that is how it should be.
    assert_eq!(repaired(&unit, Work::Copy, &disk), Repair::Nothing);
    disk.remove(0);
    assert_eq!(
        repaired(&unit, Work::CopyThenRemove, &disk),
        Repair::InBothPlaces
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
    let disk = [("A.xmp", 5, 1), ("A.CR3", 100, 2), ("B.xmp", 5, 3)];
    let back = Repair::Back {
        claims: vec![],
        steps: vec![step("/p/B.xmp", None, 5)],
    };
    for work in [Work::Copy, Work::CopyThenRemove] {
        assert_eq!(repaired(&on_the_way(), work, &disk), back);
    }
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
