use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::super::rename::{Change, needs, occupied_by, taken, units};
use super::super::{
    Entry, FILE_COMPANIONS, NEEDED, Spellings, Unit, Work, folder_key, has_extension, is_photo,
    name_of, stem_of,
};
use super::kin::Kin;
use super::sets::Set;
use super::{Family, Past, is_sidecar, key, spelled};

impl Past<'_> {
    /// The units that give the photos their old names. Refuses the families whose
    /// names are taken, and those that would need them to leave.
    pub fn bring_back(&self, families: &mut [Family], kin: &[Kin], sets: &[Vec<Set>]) -> Vec<Unit> {
        let mut family_of = Vec::new();
        let mut changes: Vec<Change> = Vec::new();
        for (family, sets) in sets.iter().enumerate() {
            for set in sets {
                let folder = set.to.first().map_or(String::new(), |p| folder_key(p));
                let mut change = Change::to(&set.group, set.base(), &folder, set.to.clone());
                change.ids = self.ids(set);
                changes.push(change);
                family_of.push(family);
            }
        }
        self.refuse_taken(families, kin, &changes, &family_of);
        let needs = needs(&changes);
        pass_on(families, &needs, &family_of);

        // The others do not need any of the refused.
        let mut new = vec![0; changes.len()];
        let mut kept = Vec::new();
        let mut old = Vec::new();
        let mut ties = Vec::new();
        for (index, change) in changes.into_iter().enumerate() {
            if families[family_of[index]].refused.is_some() {
                continue;
            }
            new[index] = kept.len();
            let last = old
                .last()
                .filter(|&&last| family_of[last] == family_of[index]);
            ties.extend(last.map(|&last| (new[last], new[index])));
            kept.push(change);
            old.push(index);
        }
        let needs: Vec<Vec<usize>> = old
            .iter()
            .map(|&index| needs[index].iter().map(|&need| new[need]).collect())
            .collect();
        let listing: Vec<Entry> = self.entries.iter().map(|e| (*e).clone()).collect();
        units(&kept, &needs, &ties, &listing)
    }

    /// Refuses the families whose old names are not free.
    fn refuse_taken(
        &self,
        families: &mut [Family],
        kin: &[Kin],
        changes: &[Change],
        family_of: &[usize],
    ) {
        let leaving: HashSet<String> = changes
            .iter()
            .flat_map(|c| c.group.members.iter().map(|m| spelled(&m.path)))
            .collect();
        let mut holders: HashMap<String, Vec<&Entry>> = HashMap::new();
        let staying = self.entries.iter().copied();
        for entry in staying.filter(|e| !leaving.contains(&spelled(&e.path))) {
            for key in occupied_by(&entry.path) {
                holders.entry(key).or_default().push(entry);
            }
            if is_sidecar(&entry.path) {
                let stem = stem_of(name_of(&entry.path));
                let spelling = Spellings::key(&folder_key(&entry.path), stem);
                holders
                    .entry(format!("{spelling}//"))
                    .or_default()
                    .push(entry);
            }
        }
        let present: HashSet<String> = self.entries.iter().map(|e| key(&e.path)).collect();
        let lost: Vec<Option<String>> = kin
            .iter()
            .map(|kin| self.lost(kin, &holders, &present))
            .collect();
        for (change, &index) in changes.iter().zip(family_of) {
            let family = &mut families[index];
            if family.refused.is_none()
                && let Some(reason) = self
                    .obstacle(change, &kin[index], &holders)
                    .or_else(|| lost[index].clone())
            {
                let unit = self.unit_at(family, &change.to[0]);
                family.refused = Some((unit, reason));
            }
        }
    }

    /// Why the photo cannot have its old name, if a file has it, or is named like
    /// it, that was not beside it before.
    fn obstacle(
        &self,
        change: &Change,
        kin: &Kin,
        holders: &HashMap<String, Vec<&Entry>>,
    ) -> Option<String> {
        let is_known = |entry: &Entry| {
            let name = name_of(&entry.path);
            let is_sidecar = has_extension(name, &["xmp"]) || has_extension(name, &FILE_COMPANIONS);
            let owner = entry.path.with_file_name(stem_of(name_of(&entry.path)));
            // One that left with this work, too, cannot be there: what has its
            // name now is new.
            let is_there = |path| {
                let key = key(path);
                kin.beside.contains_key(&key) && !self.origins.contains(&key)
            };
            // Some drives have both `A.jpg` and `A.JPG`. And `A.PSD.xmp` can only
            // belong to the `A.PSD` beside it.
            let is_itself = kin.spellings.contains(&spelled(&entry.path));
            (is_itself && is_there(&entry.path)) || (is_sidecar && is_there(&owner))
        };
        let found = |key: &String| holders.get(key).into_iter().flatten().copied();
        // The file that has the very name says more than one named like it.
        if let Some(entry) = change.new.files.iter().find_map(|file| found(file).next()) {
            return Some(taken(name_of(&entry.path)));
        }
        let spelling = format!("{}//", change.spelling());
        // Also if only the spelling changes: that can decide who gets a sidecar.
        let mut near = change.new.keys().chain([&spelling]).flat_map(found);
        let entry = near.find(|entry| !is_known(entry))?;
        let (name, folder) = (name_of(&entry.path), self.old_folder());
        Some(if is_photo(name) {
            format!("another photo, {name}, is in {folder}")
        } else {
            format!("{name}, which belongs to another photo, is in {folder}")
        })
    }

    /// If a photo that never moved has gone since, its files could now become
    /// those of one that comes back.
    fn lost(
        &self,
        kin: &Kin,
        holders: &HashMap<String, Vec<&Entry>>,
        present: &HashSet<String>,
    ) -> Option<String> {
        let is_gone = |(key, path): &(&String, &&Path)| {
            is_photo(name_of(path)) && !present.contains(*key) && !self.origins.contains(*key)
        };
        let gone = kin.beside.iter().filter(is_gone);
        let name = gone.map(|(_, path)| name_of(path)).min()?;
        let is_left = kin.beside.keys().any(|key| holders.contains_key(key));
        let folder = self.old_folder();
        is_left.then(|| format!("{name} has left {folder}, but not all of its files"))
    }

    fn old_folder(&self) -> &str {
        match self.work {
            Work::Rename => "the folder",
            _ => "the old folder",
        }
    }

    fn unit_at(&self, family: &Family, from: &Path) -> Option<usize> {
        let mut units = family.units.iter().copied();
        units.find(|&unit| self.files[unit].iter().any(|f| f.from == from))
    }
}

/// Refuses the families that need a refused one to leave.
fn pass_on(families: &mut [Family], needs: &[Vec<usize>], family_of: &[usize]) {
    let mut waiters = vec![Vec::new(); families.len()];
    for (needs, &family) in needs.iter().zip(family_of) {
        let needed = needs.iter().map(|&need| family_of[need]);
        needed.for_each(|need| waiters[need].push(family));
    }
    let mut open: Vec<usize> = (0..families.len())
        .filter(|&f| families[f].refused.is_some())
        .collect();
    while let Some(family) = open.pop() {
        for &waiter in &waiters[family] {
            if families[waiter].refused.is_none() {
                families[waiter].refused = Some((None, NEEDED.to_owned()));
                open.push(waiter);
            }
        }
    }
}
