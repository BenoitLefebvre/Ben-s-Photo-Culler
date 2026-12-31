//! Finds new names that meet another file, or that would tie a photo to one.

use std::collections::HashMap;
use std::path::Path;

use unicode_normalization::UnicodeNormalization;

use super::RenameProblem;
use crate::kind_of;

/// The names that belong together in a folder: a photo's, or those of one file
/// that is not part of the batch.
pub(super) struct Group {
    pub old: Names,
    /// `None` if nothing changes.
    pub new: Option<Names>,
    pub is_in_batch: bool,
}

pub(super) struct Names {
    /// The name without extension. `None` for a file that is neither a photo nor
    /// a sidecar, which nothing can be tied to.
    pub stem: Option<String>,
    pub files: Vec<String>,
}

impl Names {
    /// Of one file.
    pub fn of(file: &str) -> Self {
        let path = Path::new(file);
        let is_sidecar = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
        let stem = (is_sidecar || kind_of(path).is_some()).then(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        Self {
            stem,
            files: vec![file.to_owned()],
        }
    }
}

impl Group {
    fn names(&self) -> &Names {
        self.new.as_ref().unwrap_or(&self.old)
    }
}

/// The form in which names are compared: drives may ignore case and the form of
/// accents. Going through upper case also catches letters with two lower case
/// forms. Errs on the side of calling names equal.
pub(super) fn key(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let lower = |c: char| c.to_uppercase().flat_map(char::to_lowercase);
    name.nfd().flat_map(lower).nfc().collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Stem,
    File(usize),
}

/// Every name in a folder once the batch is renamed.
pub(super) struct Folder<'a> {
    groups: &'a [Group],
    /// By key: the groups that use the name, and as what.
    uses: HashMap<String, Vec<(usize, Use)>>,
}

impl<'a> Folder<'a> {
    pub fn new(groups: &'a [Group]) -> Self {
        let mut uses: HashMap<String, Vec<(usize, Use)>> = HashMap::new();
        for (index, group) in groups.iter().enumerate() {
            let names = group.names();
            if let Some(stem) = &names.stem {
                uses.entry(key(stem)).or_default().push((index, Use::Stem));
            }
            for (number, file) in names.files.iter().enumerate() {
                let file = uses.entry(key(file)).or_default();
                file.push((index, Use::File(number)));
            }
        }
        Self { groups, uses }
    }

    /// What is wrong with the new names of the group at `index`.
    pub fn problem(&self, index: usize) -> Option<RenameProblem> {
        let group = &self.groups[index];
        let names = group.names();
        let uses = |name: &str| self.uses.get(&key(name)).into_iter().flatten().copied();
        // Two groups that both stay as they are have no new problem.
        let changes = |other: usize| group.new.is_some() || self.groups[other].new.is_some();

        for (number, file) in names.files.iter().enumerate() {
            let taken = uses(file).find_map(|(other, r#use)| match r#use {
                Use::File(n) if (other, n) != (index, number) && changes(other) => Some((other, n)),
                _ => None,
            });
            if let Some((other, n)) = taken {
                let other = &self.groups[other];
                let file = other.old.files[n].clone();
                return Some(if other.is_in_batch {
                    RenameProblem::SameAsOther { file }
                } else {
                    RenameProblem::InFolder { file }
                });
            }
        }

        let joined = |other: usize| {
            let other_group = &self.groups[other];
            (other != index && changes(other) && !are_tied(&group.old, &other_group.old))
                .then(|| other_group.old.files[0].clone())
        };
        let by_stem = names.stem.iter().flat_map(|stem| uses(stem));
        let by_stem = by_stem.filter(|&(other, r#use)| match r#use {
            Use::Stem => true,
            Use::File(n) => is_photo(&self.groups[other].names().files[n]),
        });
        let photos = names.files.iter().filter(|file| is_photo(file));
        let by_file = photos.flat_map(|file| uses(file));
        let by_file = by_file.filter(|&(_, r#use)| r#use == Use::Stem);
        let file = by_stem
            .chain(by_file)
            .find_map(|(other, _)| joined(other))?;
        Some(RenameProblem::JoinsOther { file })
    }
}

/// Whether two groups count as one photo or can share a sidecar: they have the
/// same name except for the extension, or one is named after a whole file name
/// of the other, as `A.CR3.xmp` and `A.CR3.jpg` are after `A.CR3`.
fn are_tied(a: &Names, b: &Names) -> bool {
    let stem = |names: &Names| names.stem.as_deref().map(key);
    let (Some(a_stem), Some(b_stem)) = (stem(a), stem(b)) else {
        return false;
    };
    let has_photo = |names: &Names, name: &str| {
        let mut files = names.files.iter();
        files.any(|file| is_photo(file) && key(file) == name)
    };
    a_stem == b_stem || has_photo(a, &b_stem) || has_photo(b, &a_stem)
}

fn is_photo(file: &str) -> bool {
    kind_of(Path::new(file)).is_some()
}
