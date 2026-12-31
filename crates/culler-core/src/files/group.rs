use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{
    BASE_COMPANIONS, CHANGED, Entry, FILE_COMPANIONS, Group, Member, Role, fold, folder_key,
    has_extension, is_photo, is_same_spelling, name_of, stem_of,
};
use crate::{FileKind, Photo, file_name_key, kind_of};

/// All files of `photo`, found in the listing of its folder. `Err` says why it
/// must not be touched.
pub fn group(photo: &Photo, listing: &[Entry]) -> Result<Group, String> {
    Listing::new(listing).group(photo)
}

/// `group` for many photos, going through the listing only once. It may hold
/// the files of several folders.
pub fn groups<'a>(
    photos: impl IntoIterator<Item = &'a Photo>,
    listing: &[Entry],
) -> Vec<Result<Group, String>> {
    let listing = Listing::new(listing);
    photos.into_iter().map(|p| listing.group(p)).collect()
}

/// The visible files, by their names up to each dot and by their whole names.
struct Listing<'a>(HashMap<String, Vec<&'a Entry>>);

impl<'a> Listing<'a> {
    fn new(entries: &'a [Entry]) -> Self {
        let mut found: HashMap<String, Vec<&Entry>> = HashMap::new();
        for entry in entries {
            let name = name_of(&entry.path);
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let folder = folder_key(&entry.path);
            let dots = name.match_indices('.').map(|(i, _)| i);
            for end in dots.chain([name.len()]) {
                let key = format!("{folder}{}", fold(&name[..end]));
                found.entry(key).or_default().push(entry);
            }
        }
        Self(found)
    }

    fn group(&self, photo: &Photo) -> Result<Group, String> {
        let primary = photo.primary.as_path();
        let is_readable = |p: &Path| p.file_name().is_some_and(|n| n.to_str().is_some());
        if !std::iter::once(primary)
            .chain(photo.paired.iter().map(PathBuf::as_path))
            .all(is_readable)
        {
            return Err("its name cannot be read".to_owned());
        }
        let base = fold(stem_of(name_of(primary)));
        let near = self.0.get(&format!("{}{base}", folder_key(primary)));
        let near = near.map_or(&[][..], Vec::as_slice);

        let main = find(near, primary).ok_or("it is no longer there")?;
        let mut photos = vec![main];
        photos.extend(photo.paired.iter().filter_map(|p| find(near, p)));
        let is_own = |e: &Entry| photos.iter().any(|p| p.path == e.path);
        let others: Vec<&Entry> = near
            .iter()
            .copied()
            .filter(|e| {
                let name = name_of(&e.path);
                is_photo(name) && fold(stem_of(name)) == base && !is_own(e)
            })
            .collect();
        check_variants(&photos, &others)?;
        check_pairs(&photos, &others)?;

        let sidecars = own_sidecars(photo, near, &photos, &others)?;
        let mut companions = Vec::new();
        let mut left = Vec::new();
        for entry in near {
            let name = name_of(&entry.path);
            if has_extension(name, &BASE_COMPANIONS) && fold(stem_of(name)) == base {
                if others.is_empty() {
                    companions.push(*entry);
                } else {
                    left.push(entry.path.clone());
                }
            } else if has_extension(name, &FILE_COMPANIONS)
                && photos.iter().any(|p| is_named_after(entry, p))
            {
                companions.push(*entry);
            }
        }

        let roles = [
            (Role::Photo, photos),
            (Role::Sidecar, sidecars),
            (Role::Companion, companions),
        ];
        let mut members: Vec<Member> = Vec::new();
        for (role, entries) in roles {
            for entry in entries {
                if entry.is_link {
                    return Err(if entry.path == main.path {
                        "it is a link".to_owned()
                    } else {
                        format!("{} is a link", name_of(&entry.path))
                    });
                }
                if members.iter().all(|m| m.path != entry.path) {
                    members.push(Member {
                        path: entry.path.clone(),
                        role,
                        size: entry.size,
                    });
                }
            }
        }
        Ok(Group {
            id: photo.id,
            members,
            left,
        })
    }
}

/// The entry called `path`. A drive may list accents in another form than the
/// one the file was named with.
fn find<'a>(entries: &[&'a Entry], path: &Path) -> Option<&'a Entry> {
    let name = name_of(path);
    let exact = entries.iter().find(|e| name_of(&e.path) == name);
    let similar = || {
        entries
            .iter()
            .find(|e| is_same_spelling(name_of(&e.path), name))
    };
    exact.or_else(similar).copied()
}

/// Whether `entry` is `NAME.EXT.*` of `photo`.
fn is_named_after(entry: &Entry, photo: &Entry) -> bool {
    fold(stem_of(name_of(&entry.path))) == fold(name_of(&photo.path))
}

/// Fails if two of the photos called `NAME` differ only in letter case. Drives
/// that allow it are rare, and there the scan hands out sidecars by which other
/// files are present, so that one photo's could change when another leaves.
fn check_variants(photos: &[&Entry], others: &[&Entry]) -> Result<(), String> {
    let mut seen = HashSet::new();
    let mut names = photos.iter().chain(others).map(|e| name_of(&e.path));
    match names.find(|name| !seen.insert(fold(name))) {
        Some(name) => Err(format!("another file is called {name} but for letter case")),
        None => Ok(()),
    }
}

/// Fails if a scan would pair the files differently now.
fn check_pairs(photos: &[&Entry], others: &[&Entry]) -> Result<(), String> {
    // Whether the scan counts a link depends on what it leads to.
    if others.iter().any(|o| o.is_link) {
        return Ok(());
    }
    let is_raw = |e: &Entry| kind_of(&e.path) == Some(FileKind::Raw);
    let can_pair = |e: &Entry| matches!(kind_of(&e.path), Some(FileKind::Jpeg | FileKind::Heif));
    let order = |e: &Entry| (file_name_key(&e.path), e.path.clone());

    let primary = photos[0];
    let other_raws = || others.iter().filter(|o| is_raw(o));
    let is_stale = if is_raw(primary) {
        let is_first = other_raws().all(|o| order(primary) < order(o));
        is_first && others.iter().any(|o| can_pair(o))
    } else {
        can_pair(primary) && other_raws().next().is_some()
    };
    if is_stale {
        return Err(CHANGED.to_owned());
    }
    Ok(())
}

/// The sidecar in use, then the others that are named after the photo.
fn own_sidecars<'a>(
    photo: &Photo,
    near: &[&'a Entry],
    photos: &[&Entry],
    others: &[&Entry],
) -> Result<Vec<&'a Entry>, String> {
    let sidecars: Vec<&Entry> = near
        .iter()
        .copied()
        .filter(|e| has_extension(name_of(&e.path), &["xmp"]))
        .collect();
    let base = fold(stem_of(name_of(&photo.primary)));
    let is_long = |e: &Entry| photos.iter().any(|p| is_named_after(e, p));
    // `NAME.xmp`, unless NAME is itself a photo, whose long sidecar it then is.
    let is_base_a_photo = near.iter().any(|e| {
        let name = name_of(&e.path);
        is_photo(name) && fold(name) == base
    });
    let is_short = |e: &Entry| fold(stem_of(name_of(&e.path))) == base && !is_base_a_photo;

    let in_use = find(&sidecars, &photo.sidecar.path);
    if others.is_empty() {
        let own = sidecars.iter().filter(|e| is_long(e) || is_short(e));
        return Ok(in_use.into_iter().chain(own.copied()).collect());
    }
    // Only on a drive that has both `A.xmp` and `a.xmp`.
    let has_two = sidecars.iter().filter(|e| is_short(e)).count() > 1;
    let known = in_use.filter(|_| photo.sidecar.exists);
    for entry in sidecars.iter().filter(|e| is_short(e)) {
        if known.is_some_and(|s| s.path == entry.path) {
            continue;
        }
        let is_wanted = file_name_key(&entry.path) == file_name_key(&photo.sidecar.path);
        if is_wanted && known.is_none() {
            // New since the scan, so nobody has read whose it is.
            return Err(CHANGED.to_owned());
        }
        if photo.sidecar_problem.is_some() || has_two {
            // Left with only one of the photos beside it, it would become that
            // one's, whoever it belongs to.
            let name = name_of(&entry.path);
            return Err(format!("it is not clear which photo {name} belongs to"));
        }
    }
    let own = sidecars.iter().filter(|e| is_long(e));
    Ok(in_use.into_iter().chain(own.copied()).collect())
}
