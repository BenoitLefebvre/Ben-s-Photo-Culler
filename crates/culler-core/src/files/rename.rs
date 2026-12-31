use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use super::{
    Entry, FilePlan, Group, Names, Skipped, Spellings, Step, Unit, Work, distinct, folder_key,
    has_extension, is_compatible, is_photo, is_same_spelling, name_of, occupied, stem_of,
};
use crate::PhotoId;

/// Gives photos new base names, without extension. `listing` holds all files of
/// their folders. `Err` lists what is wrong; then nothing may be renamed.
///
/// Names for photos that are not in `groups` are ignored: whoever leaves a
/// photo out knows why. Its files still keep others from taking its name.
pub fn plan_rename(
    groups: &[Group],
    names: &[(PhotoId, String)],
    listing: &[Entry],
) -> Result<FilePlan, Vec<Skipped>> {
    let mut wrong = Vec::new();
    let mut plan = FilePlan {
        work: Work::Rename,
        units: Vec::new(),
        skipped: Vec::new(),
        left: Vec::new(),
    };
    let mut wanted: HashMap<PhotoId, Vec<&str>> = HashMap::new();
    for (id, name) in names {
        wanted.entry(*id).or_default().push(name);
    }
    let mut accepted = Vec::new();
    for group in distinct(groups, &mut wrong) {
        let Some(names) = wanted.get(&group.id) else {
            continue;
        };
        let base = names[0];
        if names.iter().any(|n| *n != base) {
            wrong.push(group.skipped("it was given two names"));
        } else if base.is_empty() || base.starts_with('.') || base.contains(['/', '\0']) {
            wrong.push(group.skipped(format!("\"{base}\" cannot be used as a name")));
        } else if is_same_spelling(group.base(), base) {
            plan.skipped.push(group.skipped("it already has this name"));
        } else {
            accepted.push((group, base));
        }
    }
    let leaving: HashSet<&Path> = accepted
        .iter()
        .flat_map(|(group, _)| group.members.iter().map(|m| m.path.as_path()))
        .collect();
    let staying: Vec<&Entry> = listing
        .iter()
        .filter(|e| !leaving.contains(e.path.as_path()))
        .collect();
    let changes = changes(&accepted, &staying, &mut wrong);

    check_targets(&changes, &staying, &mut wrong);
    if !wrong.is_empty() {
        return Err(wrong);
    }

    let needs = needs(&changes);
    let mut parking = Parking::new(&changes, listing);
    for ring in in_order(&needs) {
        let steps = match ring[..] {
            [only] => changes[only].steps(),
            _ => around(&ring, &changes, &needs, &mut parking),
        };
        plan.units.push(Unit {
            photos: ring.iter().map(|&i| changes[i].group.id).collect(),
            steps,
            bytes: ring.iter().map(|&i| changes[i].group.bytes()).sum(),
        });
    }
    let left = changes.iter().flat_map(|c| c.group.left.clone());
    plan.left = left.collect();
    Ok(plan)
}

struct Change<'a> {
    group: &'a Group,
    base: &'a str,
    old: Names,
    new: Names,
    to: Vec<PathBuf>,
}

impl<'a> Change<'a> {
    fn new(group: &'a Group, base: &'a str, is_apart: bool) -> Result<Self, String> {
        let names = group.renamed(Some(base), is_apart)?;
        let folder = folder_key(group.primary());
        let new = names.iter().map(String::as_str);
        Ok(Self {
            group,
            base,
            old: Names::before(group),
            new: Names::new(&folder, base, &group.members, new),
            to: in_folder(group, &names),
        })
    }

    /// Only the spelling changes, so the photos beside it stay beside it.
    fn keeps_base(&self) -> bool {
        self.old.base == self.new.base
    }

    fn steps(&self) -> Vec<Step> {
        self.group.steps(&self.group.paths(), &self.to)
    }

    /// What must be free before the photo can have its new name.
    fn needed(&self) -> impl Iterator<Item = &String> {
        let skipped = if self.keeps_base() {
            1 + self.new.photos.len()
        } else {
            0
        };
        self.new.keys().skip(skipped)
    }

    /// What its old names keep others from using.
    fn occupied(&self) -> impl Iterator<Item = String> {
        let paths = self.group.members.iter().map(|m| m.path.as_path());
        paths.flat_map(occupied_by)
    }
}

fn occupied_by(path: &Path) -> Vec<String> {
    occupied(&folder_key(path), name_of(path))
}

fn in_folder(group: &Group, names: &[String]) -> Vec<PathBuf> {
    let path = group.primary();
    names.iter().map(|n| path.with_file_name(n)).collect()
}

fn changes<'a>(
    accepted: &[(&'a Group, &'a str)],
    staying: &[&Entry],
    wrong: &mut Vec<Skipped>,
) -> Vec<Change<'a>> {
    let mut spellings = Spellings::default();
    for (group, base) in accepted {
        spellings.add(&folder_key(group.primary()), group.base(), base);
    }
    for entry in staying {
        let name = name_of(&entry.path);
        if is_photo(name) {
            let base = stem_of(name);
            spellings.add(&folder_key(&entry.path), base, base);
        }
    }
    let mut changes = Vec::new();
    for (group, base) in accepted {
        let is_apart = spellings.is_mixed(&folder_key(group.primary()), base);
        match Change::new(group, base, is_apart) {
            Ok(change) => changes.push(change),
            Err(reason) => wrong.push(group.skipped(reason)),
        }
    }
    changes
}

fn check_targets(changes: &[Change], staying: &[&Entry], wrong: &mut Vec<Skipped>) {
    let sidecars: HashSet<String> = staying
        .iter()
        .filter(|e| has_extension(name_of(&e.path), &["xmp"]))
        .map(|e| Spellings::key(&folder_key(&e.path), stem_of(name_of(&e.path))))
        .collect();
    let staying: HashSet<String> = staying.iter().flat_map(|e| occupied_by(&e.path)).collect();
    let mut placed: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut is_wrong = vec![false; changes.len()];
    for (index, change) in changes.iter().enumerate() {
        if change.needed().any(|key| staying.contains(key)) {
            is_wrong[index] = true;
        }
        // Spelled like the sidecar of a photo beside it, it would take that over.
        let folder = folder_key(change.group.primary());
        if sidecars.contains(&Spellings::key(&folder, change.base)) {
            is_wrong[index] = true;
        }
        for key in change.new.keys() {
            let others = placed.entry(key).or_default();
            for &other in others.iter() {
                let other_names = (&changes[other].old, &changes[other].new);
                if !is_compatible((&change.old, &change.new), other_names) {
                    is_wrong[index] = true;
                    is_wrong[other] = true;
                    // Enough: thousands may want this name.
                    break;
                }
            }
            others.push(index);
        }
    }
    for (change, _) in changes.iter().zip(is_wrong).filter(|(_, wrong)| *wrong) {
        let name = change.to.first().map_or("", |p| name_of(p));
        let reason = format!("the name {name} is taken");
        wrong.push(change.group.skipped(reason));
    }
}

/// For each change, the others that must have left before it.
fn needs(changes: &[Change]) -> Vec<Vec<usize>> {
    let mut holders: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, change) in changes.iter().enumerate() {
        for key in change.occupied() {
            holders.entry(key).or_default().push(index);
        }
    }
    let needs = changes.iter().enumerate().map(|(index, change)| {
        let holders = change.needed().filter_map(|key| holders.get(key));
        let mut found: Vec<usize> = holders.flatten().copied().collect();
        found.retain(|&other| other != index);
        found.sort_unstable();
        found.dedup();
        found
    });
    needs.collect()
}

/// The changes, each after those it needs. Those that need each other come
/// together. (Tarjan's algorithm, without recursion for the sake of long chains.)
fn in_order(needs: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const NEW: usize = usize::MAX;
    let mut number = vec![NEW; needs.len()];
    let mut lowest = vec![NEW; needs.len()];
    let mut is_open = vec![false; needs.len()];
    let mut open = Vec::new();
    let mut found = Vec::new();
    let mut count = 0;
    for root in 0..needs.len() {
        if number[root] != NEW {
            continue;
        }
        // Each with the position of the next need to look at.
        let mut path = vec![(root, 0)];
        while let Some((node, next)) = path.last_mut() {
            let node = *node;
            if *next == 0 {
                number[node] = count;
                lowest[node] = count;
                count += 1;
                is_open[node] = true;
                open.push(node);
            }
            if let Some(&need) = needs[node].get(*next) {
                *next += 1;
                if number[need] == NEW {
                    path.push((need, 0));
                } else if is_open[need] {
                    lowest[node] = lowest[node].min(number[need]);
                }
                continue;
            }
            path.pop();
            if let Some(&(parent, _)) = path.last() {
                lowest[parent] = lowest[parent].min(lowest[node]);
            }
            if lowest[node] == number[node] {
                let start = open.iter().rposition(|&n| n == node).unwrap_or(0);
                let mut ring = open.split_off(start);
                for &member in &ring {
                    is_open[member] = false;
                }
                ring.sort_unstable();
                found.push(ring);
            }
        }
    }
    found
}

/// Finds names for photos that must step aside for a moment.
struct Parking(HashSet<String>);

impl Parking {
    fn new(changes: &[Change], listing: &[Entry]) -> Self {
        let mut taken: HashSet<String> = HashSet::new();
        // Only a ring needs any of this, but the listing is already at hand.
        taken.extend(listing.iter().flat_map(|e| occupied_by(&e.path)));
        taken.extend(changes.iter().flat_map(|c| c.new.keys().cloned()));
        Self(taken)
    }

    /// A place for all of `groups`, which share their base name. The name is
    /// visible and keeps the extension, so that a crash hides nothing.
    fn find(&mut self, groups: &[&Group]) -> Vec<Vec<PathBuf>> {
        let mut number = 1;
        loop {
            let mut keys = HashSet::new();
            let mut places = Vec::new();
            for group in groups {
                let base = match number {
                    1 => format!("{} (renaming)", group.base()),
                    _ => format!("{} (renaming {number})", group.base()),
                };
                // Already done once for the new name, so this cannot fail.
                let names = group.renamed(Some(&base), false).unwrap_or_default();
                let folder = folder_key(group.primary());
                let new = names.iter().map(String::as_str);
                let new = Names::new(&folder, &base, &group.members, new);
                keys.extend(new.keys().cloned());
                places.push(in_folder(group, &names));
            }
            if self.0.is_disjoint(&keys) {
                self.0.extend(keys);
                return places;
            }
            number += 1;
        }
    }
}

/// The steps for photos that take each other's names: some are parked, so that
/// the rest can go on.
fn around(
    ring: &[usize],
    changes: &[Change],
    needs: &[Vec<usize>],
    parking: &mut Parking,
) -> Vec<Step> {
    let members: HashSet<usize> = ring.iter().copied().collect();
    let mut waiting: HashMap<usize, usize> = HashMap::new();
    let mut waiters: HashMap<usize, Vec<usize>> = HashMap::new();
    for &index in ring {
        let inside = needs[index].iter().filter(|n| members.contains(n));
        for &need in inside.clone() {
            waiters.entry(need).or_default().push(index);
        }
        waiting.insert(index, inside.count());
    }
    let mut families: HashMap<&str, Vec<usize>> = HashMap::new();
    for &index in ring {
        let base = changes[index].old.base.as_str();
        families.entry(base).or_default().push(index);
    }

    let mut steps = Vec::new();
    let mut parked: HashMap<usize, Vec<PathBuf>> = HashMap::new();
    let mut done = HashSet::new();
    let mut ready = VecDeque::new();
    let mut leave = |index: usize, ready: &mut VecDeque<usize>| {
        for waiter in waiters.remove(&index).unwrap_or_default() {
            let count = waiting.entry(waiter).or_default();
            *count = count.saturating_sub(1);
            if *count == 0 {
                ready.push_back(waiter);
            }
        }
    };
    let mut next = ring.iter();
    while done.len() < ring.len() {
        if let Some(index) = ready.pop_front() {
            let change = &changes[index];
            match parked.get(&index) {
                Some(place) => steps.extend(change.group.steps(place, &change.to)),
                None => {
                    steps.extend(change.steps());
                    leave(index, &mut ready);
                }
            }
            done.insert(index);
            continue;
        }
        let Some(&index) = next.next() else {
            break;
        };
        if done.contains(&index) || parked.contains_key(&index) {
            continue;
        }
        let family: Vec<usize> = families[changes[index].old.base.as_str()]
            .iter()
            .copied()
            .filter(|i| !done.contains(i))
            .collect();
        let groups: Vec<&Group> = family.iter().map(|&i| changes[i].group).collect();
        for (&index, place) in family.iter().zip(parking.find(&groups)) {
            let group = changes[index].group;
            steps.extend(group.steps(&group.paths(), &place));
            parked.insert(index, place);
        }
        for index in family {
            leave(index, &mut ready);
        }
    }
    steps
}
