use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::{
    Entry, FilePlan, Group, Names, OnClash, Role, Spellings, Step, Unit, Work, distinct, fold,
    folder_key, is_compatible, name_of, occupied,
};

/// How many of the photos cannot keep their name in the folder that `target`
/// lists.
pub fn clashes(groups: &[Group], target: &[Entry]) -> usize {
    let folder = target.first().and_then(|e| e.path.parent());
    let mut skipped = Vec::new();
    let groups = distinct(groups, &mut skipped);
    let places = arrange(&groups, folder, target, OnClash::Skip);
    let places = groups.iter().zip(places);
    let taken = places.filter(|(_, place)| matches!(place, Place::Taken));
    taken.map(|(group, _)| 1 + group.with.len()).sum()
}

/// Moves or copies `groups` into `folder`, whose files are `target`. The caller
/// must have found out whether `folder` is one of the photos' own folders by
/// another path: that cannot be seen from the paths alone.
pub fn plan_transfer(
    groups: &[Group],
    folder: &Path,
    target: &[Entry],
    work: Work,
    on_clash: OnClash,
) -> FilePlan {
    let mut plan = FilePlan {
        work,
        units: Vec::new(),
        skipped: Vec::new(),
        left: Vec::new(),
    };
    let groups = distinct(groups, &mut plan.skipped);
    let places = arrange(&groups, Some(folder), target, on_clash);
    for (group, place) in groups.iter().zip(places) {
        match place {
            Place::Named(names) => {
                let to: Vec<_> = names.iter().map(|n| folder.join(n)).collect();
                plan.units.push(Unit {
                    photos: group.ids(),
                    steps: group.steps(&group.paths(), &to),
                    bytes: group.bytes(),
                    needs: Vec::new(),
                    beside: group.beside.clone(),
                });
                plan.left.extend(group.left.iter().cloned());
            }
            Place::Taken => plan.skipped.extend(group.skipped(format!(
                "a photo or sidecar named {} is already there",
                group.base()
            ))),
            Place::Refused(reason) => plan.skipped.extend(group.skipped(reason)),
        }
    }
    plan
}

/// Puts `groups` in the Trash: the photo first and the sidecar last, so that a
/// failure in between never leaves a photo without its sidecar.
pub fn plan_trash(groups: &[Group]) -> FilePlan {
    let mut skipped = Vec::new();
    let groups = distinct(groups, &mut skipped);
    FilePlan {
        work: Work::Trash,
        units: groups.iter().map(to_trash).collect(),
        skipped,
        left: groups.iter().flat_map(|g| g.left.clone()).collect(),
    }
}

pub(super) fn to_trash(group: &Group) -> Unit {
    let (photos, others): (Vec<_>, Vec<_>) =
        group.members.iter().partition(|m| m.role == Role::Photo);
    let steps = photos.into_iter().chain(others.into_iter().rev());
    Unit {
        photos: group.ids(),
        steps: steps
            .map(|m| Step {
                from: m.path.clone(),
                to: None,
                role: m.role,
                size: m.size,
            })
            .collect(),
        bytes: group.bytes(),
        needs: Vec::new(),
        beside: group.beside.clone(),
    }
}

enum Place {
    /// The new names of the members.
    Named(Vec<String>),
    Taken,
    Refused(String),
}

/// What is in the target folder, now and after the photos placed so far.
struct Target<'a> {
    before: &'a [Names],
    present: HashSet<String>,
    placed: HashMap<String, Vec<usize>>,
    after: HashMap<usize, Names>,
}

impl Target<'_> {
    fn is_free(&self, index: usize, names: &Names) -> bool {
        names.keys().all(|key| {
            let others = self.placed.get(key).map_or(&[][..], Vec::as_slice);
            !self.present.contains(key)
                && others.iter().all(|other| {
                    is_compatible(
                        (&self.before[index], names),
                        (&self.before[*other], &self.after[other]),
                    )
                })
        })
    }

    fn place(&mut self, index: usize, names: Names) {
        for key in names.keys() {
            self.placed.entry(key.clone()).or_default().push(index);
        }
        self.after.insert(index, names);
    }
}

fn arrange(
    groups: &[Group],
    folder: Option<&Path>,
    target: &[Entry],
    on_clash: OnClash,
) -> Vec<Place> {
    let before: Vec<Names> = groups.iter().map(Names::before).collect();
    let present = target.iter().flat_map(|e| occupied("", name_of(&e.path)));
    let mut target = Target {
        before: &before,
        present: present.collect(),
        placed: HashMap::new(),
        after: HashMap::new(),
    };
    let mut spellings = Spellings::default();
    for group in groups {
        spellings.add(&folder_key(group.primary()), group.base(), group.base());
    }
    // The names of one photo with this suffix, for people and for comparison.
    let named = |index: usize, suffix: Option<usize>| {
        let group = &groups[index];
        let base = suffix.map(|n| format!("{}-{n}", group.base()));
        let is_apart = spellings.is_mixed(&folder_key(group.primary()), group.base());
        let names = group.renamed(base.as_deref(), is_apart)?;
        let base = base.as_deref().unwrap_or(group.base());
        let keys = Names::new("", base, &group.members, names.iter().map(String::as_str));
        Ok::<_, String>((names, keys))
    };

    let mut places: Vec<Place> = groups.iter().map(|_| Place::Taken).collect();
    let folder = folder.map(folded);
    let mut families: Vec<Family> = Vec::new();
    let mut by_base: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        if group.primary().parent().map(folded) == folder {
            places[index] = Place::Refused("already there".to_owned());
            continue;
        }
        let keys = match named(index, None) {
            Ok((_, keys)) => keys,
            Err(reason) => {
                places[index] = Place::Refused(reason);
                continue;
            }
        };
        // Names that differ only in case can be side by side in the source, but
        // not everywhere.
        let known = by_base.entry(&before[index].base).or_default();
        let fitting = known.iter().copied().find(|&f| {
            let files = &families[f].files;
            keys.files.iter().all(|file| !files.contains(file))
        });
        let family = fitting.unwrap_or_else(|| {
            families.push(Family::default());
            known.push(families.len() - 1);
            families.len() - 1
        });
        families[family].members.push(index);
        families[family].files.extend(keys.files);
    }

    let mut try_all = |members: &[usize], suffix: Option<usize>, places: &mut Vec<Place>| {
        let Ok(all) = members
            .iter()
            .map(|&i| named(i, suffix))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let mut pairs = members.iter().zip(&all);
        if !pairs.all(|(&i, (_, keys))| target.is_free(i, keys)) {
            return false;
        }
        for (&index, (names, keys)) in members.iter().zip(all) {
            target.place(index, keys);
            places[index] = Place::Named(names);
        }
        true
    };
    // Those that can keep their names come first, so that no suffix takes one.
    let mut clashing = Vec::new();
    for family in &families {
        if try_all(&family.members, None, &mut places) {
            continue;
        }
        match on_clash {
            OnClash::Skip => {
                for &index in &family.members {
                    try_all(&[index], None, &mut places);
                }
            }
            OnClash::Suffix => clashing.push(&family.members),
        }
    }
    let mut numbers: HashMap<&str, usize> = HashMap::new();
    for members in clashing {
        // A name found taken stays taken, so the next one goes on from there.
        let bases = before[members[0]].base.rsplit('/').next();
        let number = numbers.entry(bases.unwrap_or_default()).or_insert(2);
        while !try_all(members, Some(*number), &mut places) {
            *number += 1;
        }
    }
    places
}

/// Photos that shared a base name, and keep doing so.
#[derive(Default)]
struct Family {
    members: Vec<usize>,
    files: HashSet<String>,
}

/// Another spelling of the same folder gives the same.
fn folded(folder: &Path) -> Vec<String> {
    let parts = folder.components();
    parts
        .map(|c| fold(&format!("x{}", c.as_os_str().display())))
        .collect()
}
