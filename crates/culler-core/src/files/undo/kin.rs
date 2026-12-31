use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::super::{Role, is_photo, name_of};
use super::{Family, Moved, Past, claims_of, key, place, spelled};

/// The photos of a family, and the files that were beside them before the work,
/// by what is asked for. A family can have thousands of photos.
pub struct Kin<'a> {
    pub photos: Vec<&'a Moved>,
    /// The photos by what they had a claim to, and by what they have one to now.
    pub old: HashMap<String, Vec<&'a Moved>>,
    pub new: HashMap<String, Vec<&'a Moved>>,
    pub beside: HashMap<String, &'a Path>,
    pub spellings: HashSet<String>,
    /// What the photos have a claim to that were beside these and never moved,
    /// and their base names.
    pub claimed: HashSet<String>,
    pub unmoved: HashSet<String>,
}

impl<'a> Kin<'a> {
    /// The photos that `path` can be named after, by the names of `at`.
    pub fn near<'b>(at: &'b HashMap<String, Vec<&'a Moved>>, path: &Path) -> &'b [&'a Moved] {
        at.get(&place(path)).map_or(&[], Vec::as_slice)
    }
}

impl Past<'_> {
    pub fn kin(&self, family: &Family) -> Kin<'_> {
        let files = family.units.iter().flat_map(|&unit| &self.files[unit]);
        let photos: Vec<&Moved> = files.filter(|f| f.role == Role::Photo).collect();
        let by_claim = |path: fn(&Moved) -> &Path| {
            let mut found: HashMap<String, Vec<&Moved>> = HashMap::new();
            for &photo in &photos {
                for claim in claims_of(path(photo)) {
                    found.entry(claim).or_default().push(photo);
                }
            }
            found
        };
        let units = family.units.iter();
        let beside = units.flat_map(|&unit| &self.done[unit].unit.beside);
        let beside = || beside.clone().map(PathBuf::as_path);
        let is_unmoved = |p: &&Path| is_photo(name_of(p)) && !self.origins.contains(&key(p));
        Kin {
            old: by_claim(|p| &p.from),
            new: by_claim(Moved::to),
            photos,
            beside: beside().map(|p| (key(p), p)).collect(),
            spellings: beside().map(spelled).collect(),
            claimed: beside().filter(is_unmoved).flat_map(claims_of).collect(),
            unmoved: beside().filter(is_unmoved).map(place).collect(),
        }
    }
}
