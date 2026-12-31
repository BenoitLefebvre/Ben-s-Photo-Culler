//! Finds files that would stay behind when the photo they are named after gets
//! a new name.

use std::collections::HashMap;
use std::path::Path;

use super::clash::{Group, is_photo, key};
use crate::{FileKind, kind_of};

/// Files named after a photo's name without extension: `A.xmp`.
const AFTER_STEM: [&str; 5] = ["xmp", "acr", "thm", "wav", "aae"];
/// Files named after a photo's whole file name: `A.CR3.xmp`.
const AFTER_FILE: [&str; 3] = ["xmp", "dop", "pp3"];

/// What stays behind of one photo.
#[derive(Debug, Clone, Default)]
pub(super) struct Left {
    /// Surely the photo's.
    pub own: Vec<String>,
    /// Perhaps the photo's.
    pub perhaps: Vec<String>,
}

/// For each of the first `batch` groups, those of the photos to rename, what is
/// left behind among the other groups, which are single files.
pub(super) fn left_behind(groups: &[Group], batch: usize) -> Vec<Left> {
    let mut left = vec![Left::default(); batch];
    // By key: the photos with this name without extension, and with this file.
    let mut stems: HashMap<String, Vec<usize>> = HashMap::new();
    let mut files: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        let photos = group.old.files.iter().filter(|file| is_photo(file));
        for (number, file) in photos.enumerate() {
            if number == 0 {
                let stem = group.old.stem.as_deref().unwrap_or_default();
                stems.entry(key(stem)).or_default().push(index);
            }
            files.entry(key(file)).or_default().push(index);
        }
    }
    let owners = |map: &HashMap<String, Vec<usize>>, name: &str| map.get(&key(name)).cloned();

    for group in &groups[batch..] {
        let file = &group.old.files[0];
        if file.starts_with('.') {
            continue;
        }
        let Some((stem, extension)) = file.rsplit_once('.') else {
            continue;
        };
        if is_photo(file) {
            let near = owners(&stems, stem).unwrap_or_default();
            for &index in near.iter().filter(|&&index| index < batch) {
                match pairing(groups, &near, index, file) {
                    Pairing::Sure => left[index].own.push(file.clone()),
                    Pairing::Perhaps => left[index].perhaps.push(file.clone()),
                    Pairing::No => {}
                }
            }
            continue;
        }
        // The longest name counts: `A.CR3.xmp` is not a file of `A.jpg` if there
        // is an `A.CR3`.
        let names = file.rmatch_indices('.').map(|(dot, _)| &file[..dot]);
        let found = names.into_iter().find_map(|name| {
            let after_file = owners(&files, name).map(|owners| (owners, &AFTER_FILE[..]));
            let found = after_file.or_else(|| Some((owners(&stems, name)?, &AFTER_STEM[..])));
            found.map(|(owners, extensions)| (name, owners, extensions))
        });
        let Some((name, owners, extensions)) = found else {
            continue;
        };
        let is_known = name == stem && extensions.iter().any(|e| e.eq_ignore_ascii_case(extension));
        let is_sure = is_known && owners.len() == 1;
        for index in owners.into_iter().filter(|&index| index < batch) {
            let left = &mut left[index];
            let list = if is_sure {
                &mut left.own
            } else {
                &mut left.perhaps
            };
            list.push(file.clone());
        }
    }
    left
}

/// Whether the scan would show two files as one photo.
enum Pairing {
    Sure,
    /// There are several RAW files that it could go with.
    Perhaps,
    No,
}

/// Compares `file` with the photo at `index`. `near` are all photos of that name.
fn pairing(groups: &[Group], near: &[usize], index: usize, file: &str) -> Pairing {
    let kind = |file: &str| kind_of(Path::new(file));
    let is_raw = |file: &str| kind(file) == Some(FileKind::Raw);
    let is_second = |file: &str| matches!(kind(file), Some(FileKind::Jpeg | FileKind::Heif));
    let first = |index: usize| groups[index].old.files[0].as_str();
    let photo = first(index);
    if is_raw(file) && is_second(photo) {
        return Pairing::Sure;
    }
    if !(is_second(file) && is_raw(photo)) {
        return Pairing::No;
    }
    let raws = near.iter().filter(|&&other| is_raw(first(other))).count();
    if raws > 1 {
        Pairing::Perhaps
    } else {
        Pairing::Sure
    }
}
