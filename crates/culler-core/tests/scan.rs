use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use culler_core::{
    FileKind, Photo, PhotoId, SidecarPath, kind_of, resolve_sidecar, scan, subfolders,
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
    write(dir.path(), "A.CR3", "raw bytes");
    let photos = scan(dir.path(), false).unwrap();
    let primary = dir.path().join("A.CR3");
    assert_eq!(
        photos,
        [Photo {
            id: PhotoId(0),
            modified: fs::metadata(&primary).unwrap().modified().unwrap(),
            primary,
            paired: vec![dir.path().join("A.JPG")],
            kind: FileKind::Raw,
            size: 9,
            sidecar: SidecarPath {
                path: dir.path().join("A.xmp"),
                exists: false,
            },
            xmp: Default::default(),
            captured: None,
            problem: None,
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
    assert_eq!(
        listing(&["A.PSD", "A.dng", "A.xmp"]),
        [
            ("A.PSD".into(), vec![], "A.PSD.xmp".into(), false),
            ("A.dng".into(), vec![], "A.xmp".into(), true),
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
    assert_eq!(
        summary(&photos),
        [
            ("b.CR3", vec![], "b.xmp", false),
            ("b.jpg", vec![], "b.xmp", false),
            ("x.jpg", vec![], "x.xmp", false),
        ]
    );
    let ids: Vec<_> = photos.iter().map(|p| p.id).collect();
    assert_eq!(ids, [PhotoId(0), PhotoId(1), PhotoId(2)]);
}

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
