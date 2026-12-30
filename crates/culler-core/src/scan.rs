use std::collections::HashMap;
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
        let file_type = entry.file_type()?;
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
/// favour of `NAME.EXT.xmp`.
pub fn resolve_sidecar(
    primary: &Path,
    siblings: &[PathBuf],
    belongs_to: impl Fn(&Path) -> Option<String>,
) -> SidecarPath {
    let find = |path: &Path| {
        let wanted = file_name_key(path);
        siblings.iter().find(|s| file_name_key(s) == wanted)
    };
    let shared = primary.with_extension("xmp");
    let mut long = primary.as_os_str().to_owned();
    long.push(".xmp");
    let long = PathBuf::from(long);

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
    // Keyed by the name without ".xmp", folded for comparison.
    let mut sidecars: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for entry in visible_entries(folder)? {
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            subfolders.push(path);
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xmp"))
        {
            sidecars.entry(stem_key(&path)).or_default().push(path);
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

    // Photos sharing a base name, in path order.
    let mut groups: HashMap<String, Vec<Photo>> = HashMap::new();
    files.sort_by(|a, b| a.primary.cmp(&b.primary));
    for photo in files {
        groups
            .entry(stem_key(&photo.primary))
            .or_default()
            .push(photo);
    }
    for (stem, group) in groups {
        let mut group = pair(group);
        let candidates = |name: &str| sidecars.get(name).into_iter().flatten().cloned();
        let shared: Vec<PathBuf> = candidates(&stem).collect();
        // Only when two photos could claim NAME.xmp does it matter whose it is.
        let owner = (group.len() > 1).then(|| shared_owner(&group, shared.first()));
        for photo in &mut group {
            let mut siblings = shared.clone();
            siblings.extend(candidates(&file_name_key(&photo.primary)));
            photo.sidecar = resolve_sidecar(&photo.primary, &siblings, |_| owner.clone());
        }
        photos.append(&mut group);
    }
    Ok(subfolders)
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

/// The extension of the photo in `group` that owns their `NAME.xmp`: the one
/// the sidecar names, or else the RAW, or else the first.
fn shared_owner(group: &[Photo], sidecar: Option<&PathBuf>) -> String {
    let named = sidecar
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| culler_xmp::parse(&bytes).ok())
        .and_then(|xmp| xmp.sidecar_for_extension)
        .filter(|extension| !extension.is_empty());
    let is_named = |file: &PathBuf| {
        let named = named.as_deref();
        named.is_some_and(|n| file.extension().is_some_and(|e| e.eq_ignore_ascii_case(n)))
    };
    let owner = match &named {
        // It may name the JPEG of a pair, which stands for the whole pair.
        Some(_) => group
            .iter()
            .find(|p| is_named(&p.primary) || p.paired.iter().any(is_named)),
        None => group
            .iter()
            .find(|p| p.kind == FileKind::Raw)
            .or(group.first()),
    };
    match owner.and_then(|p| p.primary.extension()) {
        Some(extension) => extension.to_string_lossy().into_owned(),
        // It names a file that is not here, so none of these may use it.
        None => named.unwrap_or_default(),
    }
}
