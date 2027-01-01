use std::fs;
#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use culler_core::{
    FileKind, LARGEST_SIDECAR, Photo, PhotoId, SharedSidecar, SidecarPath, kind_of,
    resolve_sidecar, scan, subfolders,
};
use tempfile::TempDir;

/// A temporary folder holding an empty file for each name.
fn folder(names: &[&str]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        write(dir.path(), name, "");
    }
    dir
}

fn write(dir: &Path, name: &str, content: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn sidecar_for(extension: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/" photoshop:SidecarForExtension="{extension}"/></rdf:RDF></x:xmpmeta>"#
    )
}

const UNCLAIMED: &str = "<x:xmpmeta xmlns:x='adobe:ns:meta/'/>";

fn name(path: &Path) -> &str {
    path.file_name().unwrap().to_str().unwrap()
}

/// Each photo as its primary file name, paired names and sidecar.
fn summary(photos: &[Photo]) -> Vec<(&str, Vec<&str>, &str, bool)> {
    photos
        .iter()
        .map(|p| {
            (
                name(&p.primary),
                p.paired.iter().map(|x| name(x)).collect(),
                name(&p.sidecar.path),
                p.sidecar.exists,
            )
        })
        .collect()
}

fn listing(names: &[&str]) -> Vec<(String, Vec<String>, String, bool)> {
    let dir = folder(names);
    owned(&scan(dir.path(), false).unwrap())
}

fn owned(photos: &[Photo]) -> Vec<(String, Vec<String>, String, bool)> {
    summary(photos)
        .into_iter()
        .map(|(p, paired, sidecar, exists)| {
            (
                p.to_owned(),
                paired.into_iter().map(str::to_owned).collect(),
                sidecar.to_owned(),
                exists,
            )
        })
        .collect()
}

#[test]
fn kinds_follow_the_extension_in_any_case() {
    for (file, kind) in [
        ("A.Cr3", FileKind::Raw),
        ("A.RAF", FileKind::Raw),
        ("A.x3f", FileKind::Raw),
        ("A.3FR", FileKind::Raw),
        ("A.JPEG", FileKind::Jpeg),
        ("A.heic", FileKind::Heif),
        ("A.Png", FileKind::Png),
        ("A.tif", FileKind::Tiff),
        ("A.webp", FileKind::WebP),
        ("A.gif", FileKind::Gif),
        ("A.bmp", FileKind::Bmp),
        ("A.avif", FileKind::Avif),
        ("A.psd", FileKind::Psd),
        ("A.PSB", FileKind::Psd),
    ] {
        assert_eq!(kind_of(Path::new(file)), Some(kind), "{file}");
    }
    for file in ["A.xmp", "A.mov", "cr3", "A"] {
        assert_eq!(kind_of(Path::new(file)), None, "{file}");
    }
}

#[test]
fn raw_pairs_with_jpeg_and_heif() {
    assert_eq!(
        listing(&["A.CR3", "A.JPG", "B.RAF", "B.HEIC"]),
        [
            ("A.CR3".into(), vec!["A.JPG".into()], "A.xmp".into(), false),
            ("B.RAF".into(), vec!["B.HEIC".into()], "B.xmp".into(), false),
        ]
    );
}

#[test]
fn photo_carries_the_primary_files_details() {
    let dir = folder(&["A.JPG"]);
    write(dir.path(), "A.JPG", "jpeg");
    write(dir.path(), "A.CR3", "raw bytes");
    let photos = scan(dir.path(), false).unwrap();
    let primary = dir.path().join("A.CR3");
    assert_eq!(
        photos,
        [Photo {
            id: PhotoId(0),
            modified: fs::metadata(&primary).unwrap().modified().unwrap(),
            created: fs::metadata(&primary).unwrap().created().ok(),
            modified_day: 0,
            primary,
            paired: vec![dir.path().join("A.JPG")],
            kind: FileKind::Raw,
            size: 9,
            paired_size: 4,
            sidecar: SidecarPath {
                path: dir.path().join("A.xmp"),
                exists: false,
            },
            shared_sidecar: SharedSidecar::None,
            xmp: Default::default(),
            captured: None,
            captured_nanos: None,
            problem: None,
            sidecar_problem: None,
        }]
    );
}

#[test]
fn jpeg_and_psd_stay_apart_and_only_one_gets_the_shared_sidecar() {
    assert_eq!(
        listing(&["A.jpg", "A.psd"]),
        [
            ("A.jpg".into(), vec![], "A.xmp".into(), false),
            ("A.psd".into(), vec![], "A.psd.xmp".into(), false),
        ]
    );
}

#[test]
fn a_sidecar_goes_to_the_file_it_names() {
    let dir = folder(&["A.jpg", "A.psd"]);
    write(dir.path(), "A.xmp", &sidecar_for("PSD"));
    assert_eq!(
        summary(&scan(dir.path(), false).unwrap()),
        [
            ("A.jpg", vec![], "A.jpg.xmp", false),
            ("A.psd", vec![], "A.xmp", true),
        ]
    );
}

#[test]
fn a_sidecar_naming_a_paired_file_belongs_to_the_pair() {
    let dir = folder(&["A.CR3", "A.JPG", "A.psd"]);
    write(dir.path(), "A.xmp", &sidecar_for("jpg"));
    assert_eq!(
        summary(&scan(dir.path(), false).unwrap()),
        [
            ("A.CR3", vec!["A.JPG"], "A.xmp", true),
            ("A.psd", vec![], "A.psd.xmp", false),
        ]
    );
}

#[test]
fn an_unclaimed_sidecar_goes_to_the_raw() {
    let dir = folder(&["A.PSD", "A.dng"]);
    write(dir.path(), "A.xmp", UNCLAIMED);
    assert_eq!(
        summary(&scan(dir.path(), false).unwrap()),
        [
            ("A.PSD", vec![], "A.PSD.xmp", false),
            ("A.dng", vec![], "A.xmp", true),
        ]
    );
}

#[test]
fn hidden_files_are_skipped() {
    let photos = listing(&["._A.CR3", ".B.jpg", ".hidden/C.jpg", "D.jpg", "._D.xmp"]);
    assert_eq!(photos, [("D.jpg".into(), vec![], "D.xmp".into(), false)]);
    let dir = folder(&[".hidden/C.jpg"]);
    assert_eq!(scan(dir.path(), true).unwrap(), []);
}

#[test]
fn accents_case_and_normalization_do_not_prevent_pairing() {
    // The RAW name is decomposed, the others composed.
    let raw = "E\u{301}te\u{301} d'or.cr3";
    let jpeg = "\u{c9}t\u{e9} d'or.JPG";
    let xmp = "\u{e9}t\u{e9} d'or.XMP";
    let dir = folder(&[raw, jpeg, xmp]);
    let photos = scan(dir.path(), false).unwrap();
    assert_eq!(summary(&photos), [(raw, vec![jpeg], xmp, true)]);
}

#[test]
fn the_adobe_sidecar_name_wins_over_the_long_one() {
    assert_eq!(
        listing(&["A.CR3", "A.CR3.xmp", "A.xmp"]),
        [("A.CR3".into(), vec![], "A.xmp".into(), true)]
    );
    assert_eq!(
        listing(&["A.CR3", "A.CR3.xmp"]),
        [("A.CR3".into(), vec![], "A.CR3.xmp".into(), true)]
    );
}

#[test]
fn resolve_sidecar_avoids_a_sidecar_owned_by_another_file() {
    let siblings = [PathBuf::from("/p/A.xmp"), PathBuf::from("/p/A.psd")];
    let owner = |_: &Path| Some("PSD".to_owned());
    let long = SidecarPath {
        path: PathBuf::from("/p/A.jpg.xmp"),
        exists: false,
    };
    assert_eq!(
        resolve_sidecar(Path::new("/p/A.jpg"), &siblings, owner),
        long
    );
    let shared = SidecarPath {
        path: PathBuf::from("/p/A.xmp"),
        exists: true,
    };
    assert_eq!(
        resolve_sidecar(Path::new("/p/A.psd"), &siblings, owner),
        shared
    );
}

#[test]
fn recursive_scan_orders_by_path_and_keeps_folders_apart() {
    let dir = folder(&["b.jpg", "a/b.CR3", "a/x.xmp", "x.jpg"]);
    assert_eq!(scan(dir.path(), false).unwrap().len(), 2);
    let photos = scan(dir.path(), true).unwrap();
    let found: Vec<_> = photos
        .iter()
        .map(|p| (p.id, p.primary.clone(), p.sidecar.clone()))
        .collect();
    let row = |id, primary: &str, sidecar: &str| {
        let sidecar = SidecarPath {
            path: dir.path().join(sidecar),
            exists: false,
        };
        (PhotoId(id), dir.path().join(primary), sidecar)
    };
    assert_eq!(
        found,
        [
            row(0, "a/b.CR3", "a/b.xmp"),
            row(1, "b.jpg", "b.xmp"),
            // `a/x.xmp` belongs to another folder.
            row(2, "x.jpg", "x.xmp"),
        ]
    );
}

#[test]
fn two_raws_of_one_name_stay_apart() {
    assert_eq!(
        listing(&["A.dng", "A.CR3"]),
        [
            ("A.CR3".into(), vec![], "A.xmp".into(), false),
            ("A.dng".into(), vec![], "A.dng.xmp".into(), false),
        ]
    );
    // The first by folded name takes the JPEG, whatever the extension's case.
    assert_eq!(
        listing(&["A.DNG", "A.cr3", "A.jpg"]),
        [
            ("A.DNG".into(), vec![], "A.DNG.xmp".into(), false),
            ("A.cr3".into(), vec!["A.jpg".into()], "A.xmp".into(), false),
        ]
    );
}

#[test]
fn a_sidecar_naming_the_second_raw_is_its_own() {
    let dir = folder(&["A.CR3", "A.dng", "A.jpg"]);
    write(dir.path(), "A.xmp", &sidecar_for("DNG"));
    assert_eq!(
        summary(&scan(dir.path(), false).unwrap()),
        [
            ("A.CR3", vec!["A.jpg"], "A.CR3.xmp", false),
            ("A.dng", vec![], "A.xmp", true),
        ]
    );
}

/// Checks that neither clashing photo was given `A.xmp`, and both say why.
fn assert_shared_sidecar_refused(dir: &Path) {
    let photos = scan(dir, false).unwrap();
    assert_eq!(
        summary(&photos),
        [
            ("A.CR3", vec![], "A.CR3.xmp", true),
            ("A.psd", vec![], "A.psd.xmp", false),
        ]
    );
    for photo in photos {
        assert_eq!(photo.problem, None);
        let unreadable = SharedSidecar::Unreadable(dir.join("A.xmp"));
        assert_eq!(photo.shared_sidecar, unreadable);
        let problem = photo.sidecar_problem.unwrap();
        assert!(
            problem.contains("shared sidecar could not be read"),
            "{problem}"
        );
    }
}

#[test]
fn a_malformed_shared_sidecar_is_given_to_neither_file() {
    let dir = folder(&["A.CR3", "A.psd", "A.CR3.xmp"]);
    write(dir.path(), "A.xmp", "<x:xmpmeta");
    assert_shared_sidecar_refused(dir.path());
}

#[test]
fn a_shared_sidecar_that_is_too_large_is_not_read_and_given_to_neither_file() {
    let dir = folder(&["A.CR3", "A.psd", "A.CR3.xmp"]);
    write(dir.path(), "A.xmp", &sidecar_for("CR3"));
    let shared = dir.path().join("A.xmp");
    let file = fs::File::options().write(true).open(&shared).unwrap();
    file.set_len(LARGEST_SIDECAR + 1).unwrap();
    assert_shared_sidecar_refused(dir.path());
    let photos = scan(dir.path(), false).unwrap();
    let problem = photos[1].sidecar_problem.clone().unwrap();
    assert!(
        problem.ends_with("the file is too large for a sidecar"),
        "{problem}"
    );
}

#[test]
fn an_unreadable_shared_sidecar_is_given_to_neither_file() {
    let dir = folder(&["A.CR3", "A.psd", "A.CR3.xmp"]);
    let shared = dir.path().join("A.xmp");
    fs::write(&shared, sidecar_for("CR3")).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o000)).unwrap();
    // Windows has rules instead: one that lets nobody read what is in it.
    #[cfg(windows)]
    {
        let rule = std::process::Command::new("icacls")
            .arg(&shared)
            .args(["/deny", "*S-1-1-0:(RD)"])
            .output()
            .unwrap();
        assert!(rule.status.success(), "{rule:?}");
    }
    // Root reads it regardless.
    if fs::read(&shared).is_err() {
        assert_shared_sidecar_refused(dir.path());
    } else if cfg!(windows) {
        panic!("it can be read");
    }
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn a_file_that_cannot_be_examined_is_listed_with_the_reason() {
    let dir = folder(&["B.jpg"]);
    symlink("A.jpg", dir.path().join("A.jpg")).unwrap();
    let photos = scan(dir.path(), false).unwrap();
    assert_eq!(photos.len(), 2);
    assert!(photos[0].problem.is_some());
    assert_eq!((photos[0].size, photos[1].problem.as_ref()), (0, None));
}

#[test]
fn a_sidecar_that_is_another_files_long_name_is_left_to_it() {
    assert_eq!(
        listing(&["A.CR3", "A.CR3.jpg", "A.CR3.xmp"]),
        [
            ("A.CR3".into(), vec![], "A.CR3.xmp".into(), true),
            ("A.CR3.jpg".into(), vec![], "A.CR3.jpg.xmp".into(), false),
        ]
    );
}

#[test]
fn no_two_photos_share_a_sidecar() {
    let dir = folder(&[
        "A.CR3",
        "A.CR3.jpg",
        "A.CR3.png",
        "A.dng",
        "A.jpg",
        "A.psd",
        "A.jpg.png",
        "A.xmp",
        "A.CR3.xmp",
        "A.jpg.xmp",
        "B.jpg",
        "B.jpg.psd",
        "B.jpg.xmp",
        "B.psd",
        "c.heic",
        "c.heic.gif",
        "c.png",
    ]);
    write(dir.path(), "A.xmp", UNCLAIMED);
    let photos = scan(dir.path(), false).unwrap();
    let mut sidecars: Vec<_> = photos
        .iter()
        .map(|p| name(&p.sidecar.path).to_lowercase())
        .collect();
    sidecars.sort();
    sidecars.dedup();
    assert_eq!(sidecars.len(), photos.len());
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn unreadable_subfolders_are_skipped() {
    let dir = folder(&["A.jpg", "locked/B.jpg"]);
    let locked = dir.path().join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let recursive = scan(dir.path(), true);
    let direct = scan(&locked, false);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(recursive.unwrap().len(), 1);
    assert!(direct.is_err());
}

#[test]
fn missing_folder_is_an_error() {
    let dir = folder(&[]);
    assert!(scan(&dir.path().join("gone"), false).is_err());
    assert!(subfolders(&dir.path().join("gone")).is_err());
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn symlinks_show_files_but_are_not_descended() {
    let elsewhere = folder(&["linked.jpg"]);
    let dir = folder(&["sub/A.jpg"]);
    symlink(dir.path(), dir.path().join("sub/loop")).unwrap();
    symlink(
        elsewhere.path().join("linked.jpg"),
        dir.path().join("B.jpg"),
    )
    .unwrap();
    symlink(dir.path().join("nowhere"), dir.path().join("broken.jpg")).unwrap();
    let photos = scan(dir.path(), true).unwrap();
    let names: Vec<_> = photos.iter().map(|p| name(&p.primary)).collect();
    assert_eq!(names, ["B.jpg", "A.jpg"]);
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn subfolders_are_visible_folders_sorted_by_name() {
    let dir = folder(&["b/x", "C/x", "a/x", ".hidden/x", "file.jpg"]);
    symlink(dir.path().join("a"), dir.path().join("d")).unwrap();
    let names: Vec<_> = subfolders(dir.path())
        .unwrap()
        .iter()
        .map(|p| name(p).to_owned())
        .collect();
    assert_eq!(names, ["a", "b", "C", "d"]);
}

#[test]
fn subfolders_sort_like_photos() {
    let summer = "\u{c9}t\u{e9} d'or";
    let dir = folder(&[
        "Shoot 10/x",
        "Shoot 2/x",
        "f/x",
        "\u{c9}t\u{e9} d'or/x",
        "e/x",
    ]);
    let found = subfolders(dir.path()).unwrap();
    let names: Vec<_> = found.iter().map(|p| name(p)).collect();
    assert_eq!(names, ["e", summer, "f", "Shoot 2", "Shoot 10"]);
}

#[test]
fn a_shared_sidecar_for_an_absent_type_is_given_to_neither_and_both_say_so() {
    let dir = folder(&["A.jpg", "A.psd"]);
    write(dir.path(), "A.xmp", &sidecar_for("DNG"));
    let photos = scan(dir.path(), false).unwrap();
    assert_eq!(
        summary(&photos),
        [
            ("A.jpg", vec![], "A.jpg.xmp", false),
            ("A.psd", vec![], "A.psd.xmp", false),
        ]
    );
    for photo in photos {
        let problem = photo.sidecar_problem.unwrap();
        assert_eq!(problem, "A.xmp is not used: it names another file type");
        assert_eq!(photo.shared_sidecar, SharedSidecar::Unclear);
    }
    write(dir.path(), "A.xmp", &sidecar_for("PSD"));
    let photos = scan(dir.path(), false).unwrap();
    assert!(photos.iter().all(|p| p.sidecar_problem.is_none()));
    let is_known = |p: &Photo| p.shared_sidecar == SharedSidecar::Known;
    assert!(photos.iter().all(is_known));
    std::fs::remove_file(dir.path().join("A.xmp")).unwrap();
    let photos = scan(dir.path(), false).unwrap();
    assert!(!photos.iter().any(is_known));
}
