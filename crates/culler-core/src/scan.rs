use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use culler_xmp::XmpData;
use unicode_normalization::UnicodeNormalization;

use crate::{FileKind, Photo, PhotoId, SidecarPath, kind_of};

/// Lists the photos in `folder`, sorted by path, with `xmp` left at its
/// default. Symbolic links to folders are not descended, so a recursive scan
/// ends and lists no photo twice. Subfolders that cannot be read are skipped.
pub fn scan(folder: &Path, recursive: bool) -> io::Result<Vec<Photo>> {
    let mut photos = Vec::new();
    let mut pending = scan_folder(folder, &mut photos)?;
    while recursive && let Some(folder) = pending.pop() {
        if let Ok(subfolders) = scan_folder(&folder, &mut photos) {
            pending.extend(subfolders);
        }
    }
    photos.sort_by(|a, b| a.primary.cmp(&b.primary));
    for (id, photo) in (0..).zip(&mut photos) {
        photo.id = PhotoId(id);
    }
    Ok(photos)
}

/// The visible folders directly inside `folder`, sorted by name.
pub fn subfolders(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in visible_entries(folder)? {
        // One entry that vanishes or cannot be examined does not fail the rest.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() || (file_type.is_symlink() && entry.path().is_dir()) {
            found.push(entry.path());
        }
    }
    found.sort_by_cached_key(|path| (file_name_key(path), path.clone()));
    Ok(found)
}

/// Chooses the sidecar of `primary` from `siblings`, files of the same folder.
///
/// `belongs_to` is asked about `NAME.xmp`, whether or not it exists: it answers
/// with the extension of the photo that the file belongs to, or `None` if it is
/// unclaimed. A `NAME.xmp` belonging to another extension is left alone in
/// favour of `NAME.EXT.xmp`. A sibling with exactly the wanted name is preferred
/// to one that differs only in letter case or accent form.
pub fn resolve_sidecar(
    primary: &Path,
    siblings: &[PathBuf],
    belongs_to: impl Fn(&Path) -> Option<String>,
) -> SidecarPath {
    let find = |path: &Path| {
        let wanted = file_name_key(path);
        siblings
            .iter()
            .filter(|s| file_name_key(s) == wanted)
            .min_by_key(|s| (s.file_name() != path.file_name(), *s))
    };
    let shared = primary.with_extension("xmp");
    let long = appended(primary, ".xmp");

    let existing_shared = find(&shared);
    let ours = belongs_to(existing_shared.unwrap_or(&shared)).is_none_or(|owner| {
        primary
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(&owner))
    });
    let existing = existing_shared.filter(|_| ours).or_else(|| find(&long));
    match existing {
        Some(path) => SidecarPath {
            path: path.clone(),
            exists: true,
        },
        None => SidecarPath {
            path: if ours { shared } else { long },
            exists: false,
        },
    }
}

/// The form in which names are compared: macOS may store a name composed or
/// decomposed, and cameras and editors disagree about letter case.
fn key(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

fn file_name_key(path: &Path) -> String {
    key(&path.file_name().unwrap_or_default().to_string_lossy())
}

/// The key of the name without its last extension.
fn stem_key(path: &Path) -> String {
    key(&path.file_stem().unwrap_or_default().to_string_lossy())
}

fn appended(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// The entries of `folder` whose names do not start with a dot, which also
/// hides the `._NAME` companions that macOS writes on exFAT drives.
fn visible_entries(folder: &Path) -> io::Result<Vec<DirEntry>> {
    fs::read_dir(folder)?
        .filter(
            |entry| !matches!(entry, Ok(e) if e.file_name().as_encoded_bytes().starts_with(b".")),
        )
        .collect()
}

/// Adds the photos directly inside `folder` and returns its subfolders.
fn scan_folder(folder: &Path, photos: &mut Vec<Photo>) -> io::Result<Vec<PathBuf>> {
    let mut subfolders = Vec::new();
    let mut files = Vec::new();
    let mut sidecars = Vec::new();
    for entry in visible_entries(folder)? {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            subfolders.push(path);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
        {
            sidecars.push(path);
        } else if let Some(kind) = kind_of(&path) {
            // A link needs its target's metadata, not its own.
            let metadata = if file_type.is_symlink() {
                fs::metadata(&path)
            } else {
                entry.metadata()
            };
            match metadata {
                Ok(m) if m.is_dir() => {}
                // Deleted since it was listed, or a link to nothing.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                metadata => files.push(unpaired(path, kind, metadata)),
            }
        }
    }
    photos.append(&mut arrange(files, sidecars, |path| fs::read(path)));
    Ok(subfolders)
}

/// Pairs the files of one folder and gives each resulting photo a sidecar that
/// no other one has. `read` is called only for a `NAME.xmp` that two photos
/// could claim.
fn arrange(
    mut files: Vec<Photo>,
    sidecars: Vec<PathBuf>,
    read: impl Fn(&Path) -> io::Result<Vec<u8>>,
) -> Vec<Photo> {
    // "First" below means by folded name, whatever case an extension is in.
    files.sort_by_cached_key(|p| (file_name_key(&p.primary), p.primary.clone()));
    let names: HashSet<String> = files.iter().map(|p| file_name_key(&p.primary)).collect();
    // Keyed by the name without ".xmp", folded for comparison.
    let mut by_stem: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for path in sidecars {
        by_stem.entry(stem_key(&path)).or_default().push(path);
    }
    let candidates = |key: &str| by_stem.get(key).map_or(&[][..], Vec::as_slice);
    // Photos sharing a base name.
    let mut groups: BTreeMap<String, Vec<Photo>> = BTreeMap::new();
    for photo in files {
        groups
            .entry(stem_key(&photo.primary))
            .or_default()
            .push(photo);
    }

    let mut photos = Vec::new();
    // Folded names of the sidecars given out so far.
    let mut taken = HashSet::new();
    for (stem, group) in groups {
        let mut group = pair(group);
        // In `A.CR3.jpg`'s case, NAME.xmp is the long sidecar of `A.CR3`.
        let (shared, owner) = if names.contains(&stem) {
            (None, None)
        } else {
            // Every member's long sidecar, if it exists.
            let long: Vec<PathBuf> = group
                .iter()
                .flat_map(|p| candidates(&file_name_key(&p.primary)))
                .cloned()
                .collect();
            match shared_sidecar(&group, candidates(&stem), &long, &read) {
                Ok(found) => found,
                Err(reason) => {
                    for photo in &mut group {
                        photo.sidecar_problem =
                            Some(format!("the shared sidecar could not be read: {reason}"));
                    }
                    (None, None)
                }
            }
        };
        // A sidecar named exactly after one of the group is for that one alone.
        let own_names: Vec<PathBuf> = group.iter().map(|p| appended(&p.primary, ".xmp")).collect();
        for (index, photo) in group.iter_mut().enumerate() {
            let own = &own_names[index];
            let mut siblings: Vec<PathBuf> = candidates(&file_name_key(&photo.primary))
                .iter()
                .filter(|s| {
                    s.file_name() == own.file_name()
                        || own_names.iter().all(|o| o.file_name() != s.file_name())
                })
                .cloned()
                .collect();
            siblings.extend(shared.clone());
            // No extension is empty, so this keeps all but the owner off NAME.xmp.
            photo.sidecar = resolve_sidecar(&photo.primary, &siblings, |_| {
                (owner != Some(index)).then(String::new)
            });
        }

        // Files found by their exact name are claimed first, then the owner's.
        let mut order: Vec<usize> = (0..group.len()).collect();
        order.sort_by_cached_key(|&i| {
            let photo = &group[i];
            let name = photo.sidecar.path.file_name();
            let exact = photo.sidecar.exists
                && (name == own_names[i].file_name()
                    || name == photo.primary.with_extension("xmp").file_name());
            (!exact, owner != Some(i))
        });
        for i in order {
            let photo = &mut group[i];
            if taken.insert(file_name_key(&photo.sidecar.path)) {
                continue;
            }
            // Numbered in a fixed order, so the next scan finds the same file.
            let mut number = 2;
            let path = loop {
                let path = appended(&photo.primary, &format!(".{number}.xmp"));
                if taken.insert(file_name_key(&path)) {
                    break path;
                }
                number += 1;
            };
            let existing = candidates(&stem_key(&path)).iter().min();
            photo.sidecar = SidecarPath {
                exists: existing.is_some(),
                path: existing.cloned().unwrap_or(path),
            };
            photo.sidecar_problem = Some(
                "another file differing only in letter case or accents has its sidecar name"
                    .to_owned(),
            );
        }
        photos.append(&mut group);
    }
    photos
}

fn unpaired(path: PathBuf, kind: FileKind, metadata: io::Result<fs::Metadata>) -> Photo {
    let (size, modified, problem) = match metadata.and_then(|m| Ok((m.len(), m.modified()?))) {
        Ok((size, modified)) => (size, modified, None),
        Err(e) => (0, SystemTime::UNIX_EPOCH, Some(e.to_string())),
    };
    Photo {
        id: PhotoId(0),
        sidecar: SidecarPath {
            path: PathBuf::new(),
            exists: false,
        },
        primary: path,
        paired: Vec::new(),
        kind,
        size,
        modified,
        xmp: XmpData::default(),
        captured: None,
        problem,
        sidecar_problem: None,
    }
}

/// Folds the JPEG and HEIF files of one base name into its RAW. With several
/// RAW files the first takes them.
fn pair(group: Vec<Photo>) -> Vec<Photo> {
    if !group.iter().any(|p| p.kind == FileKind::Raw) {
        return group;
    }
    let (companions, mut rest): (Vec<_>, Vec<_>) = group
        .into_iter()
        .partition(|p| matches!(p.kind, FileKind::Jpeg | FileKind::Heif));
    if let Some(raw) = rest.iter_mut().find(|p| p.kind == FileKind::Raw) {
        raw.paired = companions.into_iter().map(|p| p.primary).collect();
    }
    rest
}

/// The `NAME.xmp` of `group`, if there is one, and the index of the photo it
/// belongs to: the one it names, or else the RAW, or else the first. `Err` says
/// why the owner cannot be known.
fn shared_sidecar(
    group: &[Photo],
    candidates: &[PathBuf],
    long_sidecars: &[PathBuf],
    read: impl Fn(&Path) -> io::Result<Vec<u8>>,
) -> Result<(Option<PathBuf>, Option<usize>), String> {
    let raw = group.iter().position(|p| p.kind == FileKind::Raw);
    let wanted = group[raw.unwrap_or(0)].primary.with_extension("xmp");
    let mut shared = candidates
        .iter()
        .min_by_key(|path| (path.file_name() != wanted.file_name(), *path));
    let mut named = None;
    // Only when two photos could claim it does it matter whose it is.
    if group.len() > 1
        && let Some(path) = shared
    {
        match read(path) {
            Ok(bytes) => {
                named = culler_xmp::parse(&bytes)
                    .map_err(|e| e.to_string())?
                    .sidecar_for_extension
                    .filter(|extension| !extension.is_empty());
            }
            // Gone since it was listed.
            Err(e) if e.kind() == io::ErrorKind::NotFound => shared = None,
            Err(e) => return Err(e.to_string()),
        }
    }
    let eligible = |photo: &Photo| match &named {
        // It may name the JPEG of a pair, which stands for the whole pair.
        Some(named) => std::iter::once(&photo.primary)
            .chain(&photo.paired)
            .any(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case(named))),
        None => raw.is_none() || photo.kind == FileKind::Raw,
    };
    // Of several, the one whose name matches the sidecar's exactly, and then one
    // that has no sidecar of its own.
    let owner = (0..group.len())
        .filter(|&i| eligible(&group[i]))
        .min_by_key(|&i| {
            let primary = &group[i].primary;
            let own = primary.with_extension("xmp");
            let long = appended(primary, ".xmp");
            (
                shared.is_some_and(|s| s.file_name() != own.file_name()),
                long_sidecars
                    .iter()
                    .any(|s| s.file_name() == long.file_name()),
            )
        });
    Ok((shared.cloned(), owner))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Arranges made-up files, which may differ only in case on any disk.
    fn arranged(files: &[&str], sidecars: &[&str], content: &str) -> Vec<(String, String, bool)> {
        let files = files.iter().map(|name| {
            let path = Path::new("/p").join(name);
            let kind = kind_of(&path).unwrap();
            unpaired(path, kind, Err(io::ErrorKind::Other.into()))
        });
        let files = files.map(|p| Photo { problem: None, ..p }).collect();
        let sidecars = sidecars.iter().map(|n| Path::new("/p").join(n)).collect();
        let mut photos = arrange(files, sidecars, |_| Ok(content.into()));
        photos.sort_by(|a, b| a.primary.cmp(&b.primary));
        let name = |p: &Path| p.strip_prefix("/p").unwrap().display().to_string();
        photos
            .iter()
            .map(|p| {
                (
                    name(&p.primary),
                    name(&p.sidecar.path),
                    p.sidecar_problem.is_some(),
                )
            })
            .collect()
    }

    fn expected(rows: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
        rows.iter()
            .map(|&(a, b, c)| (a.to_owned(), b.to_owned(), c))
            .collect()
    }

    const UNCLAIMED: &str = "<x:xmpmeta xmlns:x='adobe:ns:meta/'/>";

    #[test]
    fn names_differing_in_case_do_not_share_the_shared_sidecar() {
        assert_eq!(
            arranged(&["A.jpg", "a.jpg"], &["a.xmp"], UNCLAIMED),
            expected(&[("A.jpg", "A.jpg.xmp", false), ("a.jpg", "a.xmp", false)])
        );
    }

    #[test]
    fn long_names_that_fold_together_are_numbered() {
        let files = ["A.jpg", "a.JPG", "a.jpg"];
        let want = expected(&[
            ("A.jpg", "A.xmp", false),
            ("a.JPG", "a.JPG.xmp", false),
            ("a.jpg", "a.jpg.2.xmp", true),
        ]);
        assert_eq!(arranged(&files, &[], UNCLAIMED), want);
        // Once written, the numbered sidecar is found again.
        assert_eq!(arranged(&files, &["a.jpg.2.xmp"], UNCLAIMED), want);
    }

    #[test]
    fn the_exact_name_wins_over_a_folded_match() {
        assert_eq!(
            arranged(
                &["A.jpg", "a.jpg"],
                &["A.xmp", "a.xmp", "a.jpg.xmp"],
                UNCLAIMED
            ),
            expected(&[("A.jpg", "A.xmp", false), ("a.jpg", "a.jpg.xmp", false)])
        );
    }

    #[test]
    fn a_long_sidecar_named_exactly_is_left_to_its_file() {
        assert_eq!(
            arranged(&["A.jpg", "a.jpg"], &["a.jpg.xmp"], UNCLAIMED),
            expected(&[("A.jpg", "A.xmp", false), ("a.jpg", "a.jpg.xmp", false)])
        );
        assert_eq!(
            arranged(&["A.jpg", "a.jpg"], &["A.jpg.xmp"], UNCLAIMED),
            expected(&[("A.jpg", "A.jpg.xmp", false), ("a.jpg", "a.xmp", false)])
        );
    }

    /// The sidecar path of each file once the sidecars in `written` exist, each
    /// naming the extension it maps to.
    fn paths(files: &[&str], written: &BTreeMap<PathBuf, String>) -> Vec<PathBuf> {
        let files = files.iter().map(|name| {
            let path = Path::new("/p").join(name);
            let kind = kind_of(&path).unwrap();
            unpaired(path, kind, Err(io::ErrorKind::Other.into()))
        });
        let sidecars = written.keys().cloned().collect();
        let mut photos = arrange(files.collect(), sidecars, |path| {
            Ok(format!(
                "<x:xmpmeta xmlns:x='adobe:ns:meta/'><r:RDF \
                 xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><r:Description \
                 xmlns:p='http://ns.adobe.com/photoshop/1.0/' \
                 p:SidecarForExtension='{}'/></r:RDF></x:xmpmeta>",
                written[path]
            )
            .into_bytes())
        });
        photos.sort_by(|a, b| a.primary.cmp(&b.primary));
        photos.into_iter().map(|p| p.sidecar.path).collect()
    }

    #[test]
    fn rating_any_photo_moves_no_sidecar() {
        let groups: [&[&str]; 6] = [
            &["A.jpg", "a.jpg"],
            &["A.jpg", "a.JPG", "a.jpg"],
            &["A.JPG", "A.jpg", "a.JPG", "a.jpg"],
            &["A.CR3", "a.cr3"],
            &["A.jpg", "a.psd"],
            &["A.jpg", "A.psd"],
        ];
        for files in groups {
            let before = paths(files, &BTreeMap::new());
            let extension = |i: usize| files[i].rsplit('.').next().unwrap().to_owned();
            // Each photo rated first, then all the others in turn, both ways.
            for first in 0..files.len() {
                for step in [1, files.len() - 1] {
                    let mut written = BTreeMap::new();
                    for turn in 0..files.len() {
                        let i = (first + turn * step) % files.len();
                        written.insert(before[i].clone(), extension(i));
                        assert_eq!(paths(files, &written), before, "{files:?} {written:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_sidecar_gone_since_listing_is_absent() {
        let files = ["A.jpg", "A.psd"].map(|name| {
            let path = Path::new("/p").join(name);
            unpaired(path, FileKind::Jpeg, Err(io::ErrorKind::Other.into()))
        });
        let photos = arrange(files.into(), vec!["/p/A.xmp".into()], |_| {
            Err(io::ErrorKind::NotFound.into())
        });
        assert_eq!(
            photos[0].sidecar,
            SidecarPath {
                path: "/p/A.xmp".into(),
                exists: false
            }
        );
        assert!(!photos[1].sidecar.exists);
    }
}
