use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use super::{
    Entry, FilePlan, Group, Names, Role, Skipped, Spellings, Step, Unit, Work, distinct,
    folder_key, has_extension, is_compatible, is_photo, is_same_spelling, name_of, occupied,
    stem_of, unclear,
};
use unicode_normalization::UnicodeNormalization;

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
    let selected = groups.iter().filter(|g| wanted.contains_key(&g.id));
    let groups = distinct(selected, &mut wrong);
    for group in &groups {
        let mut names = group.ids().into_iter().flat_map(|id| &wanted[&id]);
        let base = names.next().copied().unwrap_or_default();
        if wanted[&group.id].iter().any(|n| *n != base) {
            wrong.extend(group.skipped("it was given two names"));
        } else if names.any(|n| *n != base) {
            // They can only go on together.
            let sidecar = group.members.iter().find(|m| m.role == Role::Sidecar);
            let name = sidecar.map_or("", |m| name_of(&m.path));
            wrong.extend(group.skipped(unclear(name)));
        } else if base.is_empty() || base.starts_with('.') || base.contains(['/', '\0']) {
            wrong.extend(group.skipped(format!("\"{base}\" cannot be used as a name")));
        } else if is_same_spelling(group.base(), base) {
            plan.skipped
                .extend(group.skipped("it already has this name"));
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

    plan.units = units(&changes, &needs(&changes), &[], listing);
    let left = changes.iter().flat_map(|c| c.group.left.clone());
    plan.left = left.collect();
    Ok(plan)
}

/// The units for `changes`, each after those that it needs. The two changes of
/// each pair in `ties` come in one unit.
pub(super) fn units(
    changes: &[Change],
    needs: &[Vec<usize>],
    ties: &[(usize, usize)],
    listing: &[Entry],
) -> Vec<Unit> {
    let mut links = needs.to_vec();
    for &(a, b) in ties {
        links[a].push(b);
        links[b].push(a);
    }
    let mut parking = Parking::new(changes, listing);
    let rings = in_order(&links);
    let mut unit_of = vec![0; changes.len()];
    for (unit, ring) in rings.iter().enumerate() {
        for &index in ring {
            unit_of[index] = unit;
        }
    }
    let units = rings.iter().enumerate().map(|(unit, ring)| {
        let members = || ring.iter().map(|&i| &changes[i]);
        let mut photos = Vec::new();
        let mut known = HashSet::new();
        photos.extend(
            members()
                .flat_map(|c| &c.ids)
                .filter(|id| known.insert(**id)),
        );
        let needed: BTreeSet<usize> = ring
            .iter()
            .flat_map(|&i| &needs[i])
            .map(|&need| unit_of[need])
            .filter(|&need| need != unit)
            .collect();
        Unit {
            photos,
            steps: match ring[..] {
                [only] => changes[only].steps(),
                _ => around(ring, changes, needs, &mut parking),
            },
            bytes: members().map(|c| c.group.bytes()).sum(),
            needs: needed.into_iter().collect(),
            beside: members().flat_map(Change::beside).collect(),
        }
    });
    units.collect()
}

/// New names for one photo, maybe in another folder.
pub(super) struct Change<'a> {
    pub ids: Vec<PhotoId>,
    pub group: &'a Group,
    pub base: &'a str,
    pub old: Names,
    pub new: Names,
    pub to: Vec<PathBuf>,
}

impl<'a> Change<'a> {
    fn new(group: &'a Group, base: &'a str, is_apart: bool) -> Result<Self, String> {
        let names = group.renamed(Some(base), is_apart)?;
        let folder = folder_key(group.primary());
        Ok(Self::to(group, base, &folder, in_folder(group, &names)))
    }

    /// `folder` is the key of the one that all of `to` are in.
    pub fn to(group: &'a Group, base: &'a str, folder: &str, to: Vec<PathBuf>) -> Self {
        let names = to.iter().map(|path| name_of(path));
        Self {
            ids: group.ids(),
            group,
            base,
            old: Names::before(group),
            new: Names::new(folder, base, &group.members, names),
            to,
        }
    }

    /// What is named like the photo and is not moved: files of others, and its
    /// own that are spelled the new way already.
    fn beside(&self) -> impl Iterator<Item = PathBuf> {
        let own = self.group.members.iter().zip(&self.to);
        let unmoved = own.filter(|(member, to)| {
            member.path.parent() == to.parent()
                && is_same_spelling(name_of(&member.path), name_of(to))
        });
        let unmoved = unmoved.map(|(member, _)| member.path.clone());
        self.group.beside.iter().cloned().chain(unmoved)
    }

    /// The new name of the photo.
    pub fn name(&self) -> &str {
        self.to.first().map_or("", |p| name_of(p))
    }

    /// The new base name, not folded.
    pub fn spelling(&self) -> String {
        let folder = self.to.first().map_or(String::new(), |p| folder_key(p));
        Spellings::key(&folder, self.base)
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

pub(super) fn occupied_by(path: &Path) -> Vec<String> {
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
            Err(reason) => wrong.extend(group.skipped(reason)),
        }
    }
    changes
}

pub(super) fn taken(name: &str) -> String {
    format!("the name {name} is taken")
}

fn check_targets(changes: &[Change], staying: &[&Entry], wrong: &mut Vec<Skipped>) {
    let sidecars: HashMap<String, &Path> = staying
        .iter()
        .filter(|e| has_extension(name_of(&e.path), &["xmp"]))
        .map(|e| {
            let key = Spellings::key(&folder_key(&e.path), stem_of(name_of(&e.path)));
            (key, e.path.as_path())
        })
        .collect();
    let mut holders: HashMap<String, Vec<&Path>> = HashMap::new();
    for entry in staying {
        for key in occupied_by(&entry.path) {
            holders.entry(key).or_default().push(&entry.path);
        }
    }
    let mut in_the_way: Vec<Option<&Path>> = vec![None; changes.len()];
    let mut placed: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut is_wrong = vec![false; changes.len()];
    for (index, change) in changes.iter().enumerate() {
        let mut holders = change.needed().filter_map(|key| holders.get(key)).flatten();
        if let Some(first) = holders.next() {
            is_wrong[index] = true;
            let is_target = |path: &&&Path| {
                let mut to = change.to.iter();
                to.any(|to| is_same_spelling(name_of(to), name_of(path)))
            };
            in_the_way[index] = Some(holders.find(is_target).unwrap_or(first));
        }
        // Spelled like the sidecar of a photo beside it, it would take that over.
        if let Some(sidecar) = sidecars.get(&change.spelling()) {
            is_wrong[index] = true;
            in_the_way[index].get_or_insert(sidecar);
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
    let results = changes.iter().zip(is_wrong).zip(in_the_way);
    for ((change, _), file) in results.filter(|((_, wrong), _)| *wrong) {
        let reason = match file.map(name_of) {
            Some(file) if !is_same_spelling(file, change.name()) => {
                format!("the file {file} is in the way")
            }
            _ => taken(change.name()),
        };
        wrong.extend(change.group.skipped(reason));
    }
}

/// For each change, the others that must have left before it.
pub(super) fn needs(changes: &[Change]) -> Vec<Vec<usize>> {
    let mut holders: HashMap<String, Vec<usize>> = HashMap::new();
    let mut sidecars: HashMap<String, Vec<usize>> = HashMap::new();
    let mut spelled: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, change) in changes.iter().enumerate() {
        let group = change.group;
        let spelling = Spellings::key(&folder_key(group.primary()), group.base());
        spelled.entry(spelling).or_default().push(index);
        for key in change.occupied() {
            holders.entry(key).or_default().push(index);
        }
        let own = change.group.members.iter();
        for sidecar in own.filter(|m| m.role == Role::Sidecar) {
            let key = Spellings::key(&folder_key(&sidecar.path), stem_of(name_of(&sidecar.path)));
            sidecars.entry(key).or_default().push(index);
        }
    }
    let needs = changes.iter().enumerate().map(|(index, change)| {
        let holders = change.needed().filter_map(|key| holders.get(key));
        let mut found: Vec<usize> = holders.flatten().copied().collect();
        if change.keeps_base() {
            // Spelled like the sidecar of a photo beside it, it would take that
            // over.
            found.extend(sidecars.get(&change.spelling()).into_iter().flatten());
            // Nor may it bring a sidecar that a photo beside it would take over.
            if change.group.members.iter().any(|m| m.role == Role::Sidecar) {
                found.extend(spelled.get(&change.spelling()).into_iter().flatten());
            }
        }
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
                let addition = match number {
                    1 => " (renaming)".to_owned(),
                    _ => format!(" (renaming {number})"),
                };
                let base = format!("{}{addition}", shortened(group, addition.len()));
                // Already done once for another name, so this cannot fail.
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

/// The base name, cut off if a drive could not hold the names made from it with
/// an addition of this length.
fn shortened(group: &Group, addition: usize) -> &str {
    const LONGEST: usize = 255;
    let base = group.base();
    // The longest form of a name counts.
    let length = |name: &str| name.nfd().map(char::len_utf8).sum::<usize>();
    let names = group.members.iter().map(|m| length(name_of(&m.path)));
    let endings = names.max().unwrap_or(0).saturating_sub(length(base));
    let room = LONGEST.saturating_sub(endings + addition);
    let mut end = base.len();
    while length(&base[..end]) > room {
        end = base.floor_char_boundary(end - 1);
    }
    &base[..end]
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
    // Only those that come along without needing a name.
    let ready = ring.iter().copied().filter(|index| waiting[index] == 0);
    let mut ready: VecDeque<usize> = ready.collect();
    let mut families: HashMap<&str, Vec<usize>> = HashMap::new();
    for &index in ring {
        let base = changes[index].old.base.as_str();
        families.entry(base).or_default().push(index);
    }

    let mut steps = Vec::new();
    let mut parked: HashMap<usize, Vec<PathBuf>> = HashMap::new();
    let mut done = HashSet::new();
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
