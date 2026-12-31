use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{Role, Spellings, Step, Unit, Work, fold, folder_key, is_same_spelling, name_of};

/// What is on the disk under some name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// As the folder lists it, not as it was asked for: on most drives a file
    /// called `a.jpg` is also found as `A.jpg`, and only this tells whether it
    /// was renamed.
    pub name: OsString,
    pub size: u64,
    /// Drive and file number.
    pub file: (u64, u64),
}

/// A unit that was started, as the journal has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Begun {
    /// Its place in the plan, which `Unit::needs` refers to.
    pub index: usize,
    /// With the places in the Trash filled in as far as they are known.
    pub unit: Unit,
    /// For each step of a copy, the file number of the copy, without that of the
    /// drive, which changes when the drive is plugged in again. To be noted
    /// before its name is claimed: with `None`, a file that has the name is not
    /// the app's. A copy without an entry for each step is `Unclear`. Not used for all other
    /// work.
    pub placed: Vec<Option<u64>>,
}

/// What to do about a unit that may have been cut off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repair {
    /// All of it is at the start, or all of it at the end.
    Nothing,
    /// First remove the empty files in `claims`, then carry out `steps`: moves,
    /// or, without `to`, putting a needless copy in the Trash. If this is cut
    /// off too, `repair` for the same units goes on from there.
    Back {
        claims: Vec<PathBuf>,
        steps: Vec<Step>,
    },
    /// The photo seems to be complete at its new place, and the files that these
    /// steps come from are still at the old one. That is no proof that they are
    /// copied: compare the contents of both files of every step. Only if all are
    /// the same may the files at the old place be removed. If not, touch nothing
    /// and name both places.
    InBothPlaces { to_compare: Vec<Step> },
    /// Nothing may be touched. These are the places where files are missing or
    /// are not what was expected, or where an empty file may be a sidecar, a
    /// claimed name or a file of somebody else.
    Unclear(Vec<PathBuf>),
}

/// Finds out how far each unit of `lot` got, in the order in which they ran.
/// `find` looks at the disk. Give all units that may have been started since the
/// journal last said that everything was done: they take over each other's
/// names, so one of them alone cannot be judged. Those that failed and were put
/// back may be among them. Leave out those that were passed over: the names that
/// they need can be held by a unit of an earlier lot.
///
/// Hidden temporary files of a copy are not looked at.
pub fn repair(lot: &[Begun], work: Work, find: impl Fn(&Path) -> Option<Found>) -> Vec<Repair> {
    match work {
        // A single step that is done or not.
        Work::NewFolder | Work::RemoveFolder => vec![Repair::Nothing; lot.len()],
        Work::Copy | Work::CopyThenRemove => {
            let units = lot.iter();
            units.map(|b| repair_copy(b, work, &find)).collect()
        }
        Work::Move | Work::Rename | Work::Trash => Lot::new(lot, &find).repair(),
    }
}

/// For each unit of `lot` the others that it cannot be judged without: those that
/// come to the same places, need it or are needed by it.
pub fn related(lot: &[Begun]) -> Vec<Vec<usize>> {
    Lot::new(lot, |_: &Path| None).near
}

/// `step` from its end to its start, or `None` if its end is unknown.
fn back(step: &Step) -> Option<Step> {
    Some(Step {
        from: step.to.clone()?,
        to: Some(step.from.clone()),
        ..*step
    })
}

/// The copy that `step` made, into the Trash.
fn to_trash(step: &Step) -> Option<Step> {
    Some(Step {
        from: step.to.clone()?,
        to: None,
        ..*step
    })
}

/// Whether a step changes only the case or the accent form of a name. Such a
/// step never claims the name, which would find the file itself.
fn is_respelling(from: &Path, to: &Path) -> bool {
    from.parent() == to.parent() && fold(name_of(from)) == fold(name_of(to))
}

fn spelled(path: &Path) -> String {
    Spellings::key(&folder_key(path), name_of(path))
}

/// The file at `path`, but not one that belongs to another of `places`, whose
/// name differs only in letter case.
fn find_there(
    path: &Path,
    places: &HashSet<String>,
    find: impl Fn(&Path) -> Option<Found>,
) -> Option<Found> {
    let found = find(path)?;
    let is_other = found.name.to_str().is_some_and(|name| {
        !is_same_spelling(name, name_of(path))
            && places.contains(&spelled(&path.with_file_name(name)))
    });
    (!is_other).then_some(found)
}

/// What a unit has at a place after some of its steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Own {
    /// A file of this size.
    File(u64),
    /// Nothing, or, if it is `true`, maybe an empty file that claims the name.
    Nothing(bool),
}

/// How a unit can have been left, as far as the disk allows it.
#[derive(Debug, Clone)]
struct State {
    done: usize,
    /// What it has at each place in `Judged::shared`.
    shared: Vec<Own>,
    /// Empty files that only claim a name, where no other unit comes.
    claims: Vec<PathBuf>,
}

struct Judged<'a> {
    steps: &'a [Step],
    moves: Vec<Move>,
    /// The places where other units come, too.
    shared: Vec<usize>,
    states: Vec<State>,
}

struct Lot<'a> {
    disk: Disk<'a>,
    units: Vec<Judged<'a>>,
    /// Which units come to each place.
    visitors: Vec<Vec<usize>>,
    needs: Vec<Vec<usize>>,
    /// Those that share a place with a unit, need it or are needed by it.
    near: Vec<Vec<usize>>,
}

/// The states that are left for each unit, or `None` for a unit whose files are
/// not as they should be: whatever it has, the others are judged without it.
type Possible = Vec<Option<Vec<State>>>;

impl<'a> Lot<'a> {
    fn new(lot: &'a [Begun], find: impl Fn(&Path) -> Option<Found>) -> Self {
        let mut disk = Disk::default();
        let steps = || lot.iter().flat_map(|b| &b.unit.steps);
        let places = steps().flat_map(|s| [Some(&s.from), s.to.as_ref()]);
        let places: HashSet<String> = places.flatten().map(|p| spelled(p)).collect();
        let find = |path: &Path| find_there(path, &places, &find);
        let mut units: Vec<Judged> = Vec::new();
        for begun in lot {
            let steps = &begun.unit.steps;
            let moves = steps.iter().map(|step| Move {
                from: disk.look(&step.from, find),
                to: step.to.as_deref().map(|to| disk.look(to, find)),
                can_claim: step
                    .to
                    .as_deref()
                    .is_some_and(|to| !is_respelling(&step.from, to)),
            });
            units.push(Judged {
                moves: moves.collect(),
                steps,
                shared: Vec::new(),
                states: Vec::new(),
            });
        }
        let mut visitors: Vec<Vec<usize>> = vec![Vec::new(); disk.paths.len()];
        for (index, unit) in units.iter().enumerate() {
            for place in unit.places() {
                visitors[place].push(index);
            }
        }
        for unit in &units {
            for (step, moved) in unit.steps.iter().zip(&unit.moves) {
                for place in [Some(moved.from), moved.to].into_iter().flatten() {
                    disk.sizes.entry(place).or_default().insert(step.size);
                }
            }
        }
        for unit in &mut units {
            unit.shared = unit.places();
            unit.shared.retain(|&place| visitors[place].len() > 1);
            unit.states = unit.fitting(&disk, &visitors);
        }

        let index: HashMap<usize, usize> = lot.iter().map(|b| b.index).zip(0..).collect();
        let needs: Vec<Vec<usize>> = lot
            .iter()
            .map(|b| {
                b.unit
                    .needs
                    .iter()
                    .filter_map(|n| index.get(n))
                    .copied()
                    .collect()
            })
            .collect();
        let mut near = vec![HashSet::new(); units.len()];
        for (unit, needs) in needs.iter().enumerate() {
            for &need in needs {
                near[unit].insert(need);
                near[need].insert(unit);
            }
        }
        for visitors in visitors.iter().filter(|v| v.len() > 1) {
            for &a in visitors {
                near[a].extend(visitors.iter().filter(|b| **b != a));
            }
        }
        let near = near.into_iter().map(|near| {
            let mut near: Vec<usize> = near.into_iter().collect();
            near.sort_unstable();
            near
        });
        Self {
            near: near.collect(),
            disk,
            units,
            visitors,
            needs,
        }
    }

    fn repair(&self) -> Vec<Repair> {
        let possible = self.possible();
        let units = self.units.iter().enumerate();
        units
            .map(|(index, unit)| {
                let Some(states) = &possible[index] else {
                    // Another unit could have left its sidecar there.
                    let is_alone = self.near[index].is_empty();
                    if let Some(claims) = unit.whole_but_changed(&self.disk).filter(|_| is_alone) {
                        return back_or_nothing(claims, Vec::new());
                    }
                    return Repair::Unclear(self.disk.unexpected(unit));
                };
                let fitting: Vec<(usize, Vec<PathBuf>)> = states
                    .iter()
                    .map(|state| (state.done, self.claims(index, state, &possible)))
                    .collect();
                unit.repair(&fitting, &self.disk)
            })
            .collect()
    }

    /// The states that fit together.
    fn possible(&self) -> Possible {
        let mut start: Possible = self
            .units
            .iter()
            .map(|unit| (!unit.states.is_empty()).then(|| unit.states.clone()))
            .collect();
        let everyone = || (0..self.units.len()).collect::<VecDeque<_>>();
        let mut possible = loop {
            let mut possible = start.clone();
            match self.narrow(&mut possible, everyone()) {
                Ok(()) => break possible,
                // Either of them can be the one that is not as it should be.
                Err((a, b)) => {
                    start[a] = None;
                    start[b] = None;
                }
            }
        };
        // What fits with each neighbour can still not fit with all of them.
        for index in 0..self.units.len() {
            let Some(states) = possible[index].clone() else {
                continue;
            };
            let last = self.units[index].steps.len();
            if states.iter().all(|s| s.done == 0 || s.done == last) {
                continue;
            }
            for state in states {
                let mut tried = possible.clone();
                tried[index] = Some(vec![state.clone()]);
                let near = self.near[index].iter().copied().collect();
                if self.narrow(&mut tried, near).is_err()
                    && let Some(states) = &mut possible[index]
                    && states.len() > 1
                {
                    states.retain(|s| s.done != state.done);
                }
            }
        }
        possible
    }

    /// Takes out the states that no state of a neighbour fits with. `Err` names
    /// two units that contradict each other.
    fn narrow(
        &self,
        possible: &mut Possible,
        mut open: VecDeque<usize>,
    ) -> Result<(), (usize, usize)> {
        let mut is_open: HashSet<usize> = open.iter().copied().collect();
        while let Some(index) = open.pop_front() {
            is_open.remove(&index);
            let Some(mut states) = possible[index].take() else {
                continue;
            };
            let before = states.len();
            let mut contradiction = None;
            for &other in &self.near[index] {
                let Some(others) = &possible[other] else {
                    continue;
                };
                states.retain(|a| others.iter().any(|b| self.fit((index, a), (other, b))));
                if states.is_empty() {
                    contradiction = Some((index, other));
                    break;
                }
            }
            if let Some(contradiction) = contradiction {
                return Err(contradiction);
            }
            if states.len() < before {
                let near = self.near[index].iter();
                open.extend(near.filter(|n| is_open.insert(**n)));
            }
            possible[index] = Some(states);
        }
        Ok(())
    }

    fn fit(&self, a: (usize, &State), b: (usize, &State)) -> bool {
        let is_waited_for = |a: (usize, &State), b: (usize, &State)| {
            a.1.done == 0 || !self.needs[a.0].contains(&b.0) || {
                b.1.done == self.units[b.0].steps.len()
            }
        };
        if !is_waited_for(a, b) || !is_waited_for(b, a) {
            return false;
        }
        let places = self.units[a.0].shared.iter().zip(&a.1.shared);
        places.into_iter().all(|(&place, own)| {
            let Ok(other) = self.units[b.0].shared.binary_search(&place) else {
                return true;
            };
            match (own, b.1.shared[other]) {
                (Own::File(_), Own::File(_)) => false,
                (Own::Nothing(a), Own::Nothing(b)) => {
                    let is_claim = |found: &Found| found.size == 0 && (*a || b);
                    let found = self.disk.found[place].as_ref();
                    self.visitors[place].len() > 2 || found.is_none_or(is_claim)
                }
                _ => true,
            }
        })
    }

    /// The empty files that only claim a name for this unit.
    fn claims(&self, index: usize, state: &State, possible: &Possible) -> Vec<PathBuf> {
        let unit = &self.units[index];
        let can_be_finished = |&need: &usize| {
            let end = self.units[need].steps.len();
            let states = possible[need].as_ref();
            states.is_some_and(|states| states.iter().any(|s| s.done == end))
        };
        if state.done == 0 && !self.needs[index].iter().all(can_be_finished) {
            // It cannot have started.
            return Vec::new();
        }
        let mut claims = state.claims.clone();
        for (&place, own) in unit.shared.iter().zip(&state.shared) {
            let is_empty = self.disk.size(place) == Some(0);
            // Not if it can be an empty file of another photo, or claims the name
            // for one that comes after this one.
            let is_finished = state.done == unit.steps.len();
            let is_mine = |theirs: Own| match theirs {
                Own::File(size) => size > 0,
                Own::Nothing(can_claim) => !(can_claim && is_finished),
            };
            let mut others = self.visitors[place].iter().filter(|v| **v != index);
            let is_no_ones = others.all(|&other| {
                let shared = self.units[other].shared.binary_search(&place);
                let states = possible[other].as_ref().zip(shared.ok());
                states.is_some_and(|(states, i)| states.iter().all(|s| is_mine(s.shared[i])))
            });
            if *own == Own::Nothing(true) && is_empty && is_no_ones {
                claims.push(self.disk.paths[place].to_owned());
            }
        }
        claims
    }
}

impl Judged<'_> {
    fn places(&self) -> Vec<usize> {
        let places = self.moves.iter().flat_map(|m| [Some(m.from), m.to]);
        let mut places: Vec<usize> = places.flatten().collect();
        places.sort_unstable();
        places.dedup();
        places
    }

    /// Tries out every number of finished steps, leaving open what other units
    /// have at the places that they come to.
    fn fitting(&self, disk: &Disk, visitors: &[Vec<usize>]) -> Vec<State> {
        let places = self.places();
        let at = |place: usize| places.binary_search(&place).unwrap_or_default();
        // The size of the file that the unit has at each place.
        let mut own: Vec<Option<u64>> = vec![None; places.len()];
        let mut is_target = vec![false; places.len()];
        for (step, moved) in self.steps.iter().zip(&self.moves) {
            if !is_target[at(moved.from)] {
                own[at(moved.from)] = Some(step.size);
            }
            if let Some(to) = moved.to {
                is_target[at(to)] = true;
            }
        }
        let mut fitting = Vec::new();
        for done in 0..=self.steps.len() {
            let next = self.moves.get(done).filter(|m| m.can_claim);
            let last = done.checked_sub(1).map(|i| &self.moves[i]);
            let claimed = [
                next.and_then(|m| m.to),
                // By a repair that was cut off.
                last.filter(|m| m.can_claim).map(|m| m.from),
            ];
            let mut state = State {
                done,
                shared: Vec::new(),
                claims: Vec::new(),
            };
            let fits = places.iter().zip(&own).all(|(&place, own)| {
                let found = disk.size(place);
                let can_claim = claimed.contains(&Some(place));
                let is_shared = visitors[place].len() > 1;
                if is_shared {
                    state
                        .shared
                        .push(own.map_or(Own::Nothing(can_claim), Own::File));
                }
                match (own, found) {
                    (Some(size), found) => found == Some(*size),
                    (None, None) => true,
                    // It must be what another unit has there.
                    (None, Some(found)) if is_shared => {
                        found == 0 || disk.can_be_there(place, found)
                    }
                    (None, Some(found)) => {
                        let is_claim = found == 0 && can_claim;
                        if is_claim {
                            state.claims.push(disk.paths[place].to_owned());
                        }
                        is_claim
                    }
                }
            });
            if fits {
                fitting.push(state);
            }
            if let Some(moved) = self.moves.get(done) {
                let file = own[at(moved.from)].take();
                if let Some(to) = moved.to {
                    own[at(to)] = file;
                }
            }
        }
        fitting
    }

    /// Whether all files are at the start of the steps, or all at their end, but
    /// for the size of a sidecar: any program can have written into it since. If
    /// so, these are the empty files that only claim a name.
    ///
    /// Not if two files of the unit come to one name: that would have to be in use
    /// and free at once. A sidecar there could be that of either.
    fn whole_but_changed(&self, disk: &Disk) -> Option<Vec<PathBuf>> {
        let is_file = |place: Option<usize>, step: &Step| {
            let size = place.and_then(|place| disk.size(place));
            size.is_some_and(|size| {
                let is_changed = size > 0 && size != u64::MAX && step.role == Role::Sidecar;
                size == step.size || is_changed
            })
        };
        let claims = |is_end: bool| {
            // The one place that can be claimed: see `fitting`.
            let claimed = match is_end {
                true => self.moves.last().map(|m| (m, Some(m.from))),
                false => self.moves.first().map(|m| (m, m.to)),
            };
            let mut claims = Vec::new();
            let mut files = self.steps.iter().zip(&self.moves);
            let is_whole = files.all(|(step, moved)| {
                let (here, there) = match is_end {
                    true => (moved.to, Some(moved.from)),
                    false => (Some(moved.from), moved.to),
                };
                let left = there.filter(|_| there != here);
                let left = left.and_then(|place| Some((place, disk.size(place)?)));
                is_file(here, step)
                    && left.is_none_or(|(place, size)| {
                        let is_claim = size == 0
                            // Else it can be the file itself, and the other is new.
                            && step.size > 0
                            && claimed.is_some_and(|(m, at)| m.can_claim && at == Some(place));
                        if is_claim {
                            claims.push(disk.paths[place].to_owned());
                        }
                        is_claim
                    })
            });
            is_whole.then_some(claims)
        };
        claims(false).or_else(|| claims(true))
    }

    /// `fitting` has the numbers of steps that can have been finished, each with
    /// the names that are then only claimed.
    fn repair(&self, fitting: &[(usize, Vec<PathBuf>)], disk: &Disk) -> Repair {
        let steps = self.steps;
        let is_whole = |done: usize| done == 0 || done == steps.len();
        let Some((done, claims)) = fitting.last() else {
            return Repair::Unclear(disk.unexpected(self));
        };
        // Photos of the same size that swap names look the same before and after.
        // Of two empty files, nobody can tell which one only claims a name.
        let is_certain =
            fitting.len() == 1 || fitting.iter().all(|(d, c)| is_whole(*d) && c == claims);
        if !is_certain {
            return Repair::Unclear(disk.unexpected(self));
        }
        let mut taken_back = Vec::new();
        if !is_whole(*done) {
            for step in steps[..*done].iter().rev() {
                match back(step) {
                    Some(step) => taken_back.push(step),
                    // In the Trash, nobody knows where.
                    None => {
                        let unknown = steps[..*done].iter().filter(|s| s.to.is_none());
                        return Repair::Unclear(unknown.map(|s| s.from.clone()).collect());
                    }
                }
            }
        }
        back_or_nothing(claims.clone(), taken_back)
    }
}

fn back_or_nothing(claims: Vec<PathBuf>, steps: Vec<Step>) -> Repair {
    if claims.is_empty() && steps.is_empty() {
        Repair::Nothing
    } else {
        Repair::Back { claims, steps }
    }
}

struct Move {
    from: usize,
    to: Option<usize>,
    can_claim: bool,
}

/// Each place of a unit once, with what is there.
#[derive(Default)]
struct Disk<'a> {
    paths: Vec<&'a Path>,
    found: Vec<Option<Found>>,
    /// By `spelled`: both accent forms of a name are one place.
    index: HashMap<String, usize>,
    /// The sizes of the files that a unit can have there.
    sizes: HashMap<usize, HashSet<u64>>,
}

impl<'a> Disk<'a> {
    fn size(&self, place: usize) -> Option<u64> {
        self.found[place].as_ref().map(|f| f.size)
    }

    fn can_be_there(&self, place: usize, size: u64) -> bool {
        self.sizes.get(&place).is_some_and(|s| s.contains(&size))
    }

    fn look(&mut self, path: &'a Path, find: impl Fn(&Path) -> Option<Found>) -> usize {
        let key = spelled(path);
        if let Some(&known) = self.index.get(&key) {
            // Some drives tell the two accent forms apart.
            if self.paths[known] != path
                && let Some(found) = find(path)
            {
                match &mut self.found[known] {
                    // Two files where there should be one: no size fits.
                    Some(other) if other.name != found.name => other.size = u64::MAX,
                    Some(_) => {}
                    none => {
                        *none = Some(found);
                        self.paths[known] = path;
                    }
                }
            }
            return known;
        }
        let place = self.paths.len();
        self.paths.push(path);
        self.found.push(find(path));
        self.index.insert(key, place);
        place
    }

    /// The places of the files that are nowhere as expected, or else all those of
    /// the unit.
    fn unexpected(&self, unit: &Judged) -> Vec<PathBuf> {
        let is_there = |path: usize, size| self.size(path) == Some(size);
        let mut places = Vec::new();
        for (step, moved) in unit.steps.iter().zip(&unit.moves) {
            let is_at_from = is_there(moved.from, step.size);
            let is_at_to = moved.to.is_some_and(|to| is_there(to, step.size));
            if is_at_from == is_at_to {
                places.push(moved.from);
                places.extend(moved.to);
            }
        }
        if places.is_empty() {
            places = unit.places();
        }
        let mut seen = HashSet::new();
        places.retain(|&place| seen.insert(place));
        places.iter().map(|&p| self.paths[p].to_owned()).collect()
    }
}

/// All copies get their names, in order, before the first source is removed.
fn repair_copy(begun: &Begun, work: Work, find: impl Fn(&Path) -> Option<Found>) -> Repair {
    let steps = &begun.unit.steps;
    let ends = |step: &Step| {
        [Some(step.from.clone()), step.to.clone()]
            .into_iter()
            .flatten()
    };
    if begun.placed.len() != steps.len() || steps.iter().any(|s| s.to.is_none()) {
        return Repair::Unclear(steps.iter().flat_map(ends).collect());
    }
    // The move is over, and a sidecar has been written since.
    let is_over = steps.iter().zip(&begun.placed).all(|(step, placed)| {
        let copy = step.to.as_deref().and_then(&find);
        find(&step.from).is_none()
            && copy.is_some_and(|copy| match step.role {
                Role::Sidecar => copy.size > 0 && copy.size != u64::MAX,
                _ => copy.size == step.size && *placed == Some(copy.file.1),
            })
    });
    if work == Work::CopyThenRemove && is_over {
        return Repair::Nothing;
    }
    let mut unclear = Vec::new();
    let mut gone = Vec::new();
    let mut to_compare = Vec::new();
    let mut copies = Vec::new();
    let mut claims = Vec::new();
    let mut doubtful = Vec::new();
    let mut is_next_claimed = true;
    let mut copied = 0;
    for (step, placed) in steps.iter().zip(&begun.placed) {
        let Some(to) = &step.to else { continue };
        let source = find(&step.from);
        let copy = find(to).filter(|copy| {
            // Another path to the source is no copy, whose source could go.
            source
                .as_ref()
                .is_none_or(|source| source.file != copy.file)
        });
        let is_empty = copy.as_ref().is_some_and(|c| c.size == 0);
        let has_number = |c: &Found| *placed == Some(c.file.1);
        // On FAT and exFAT, an empty file gets another number with its name. So
        // that proves nothing, but without any number it is no copy yet.
        let is_doubtful =
            |c: &Found| step.size == 0 && c.size == 0 && placed.is_some() && !has_number(c);
        if copy.as_ref().is_some_and(is_doubtful) {
            doubtful.extend(ends(step));
        }
        let is_ours = |c: &Found| c.size == step.size && (has_number(c) || is_doubtful(c));
        let is_copied = copy.as_ref().is_some_and(is_ours);
        // A file that is not the copy may be the only one of someone else.
        let is_known = copy.is_none() || is_copied || is_empty;
        // A sidecar can have been written since. The one at the old place stays, or
        // the two are compared.
        let is_changed = |s: &Found| s.size != step.size && step.role != Role::Sidecar;
        if source.as_ref().is_some_and(is_changed) || !is_known || (source.is_none() && !is_copied)
        {
            unclear.extend(ends(step));
            continue;
        }
        if source.is_some() {
            to_compare.push(step.clone());
        } else {
            gone.extend(ends(step));
        }
        // The number is noted first, then the name is claimed.
        if is_empty && is_next_claimed && placed.is_some() {
            claims.push(to.clone());
        }
        if is_copied {
            copied += 1;
            if step.size > 0 {
                copies.extend(to_trash(step));
            }
        } else {
            // The names after this one were not claimed yet.
            is_next_claimed = false;
        }
    }
    if !unclear.is_empty() {
        return Repair::Unclear(unclear);
    }
    if copied == steps.len() {
        return if work == Work::Copy || to_compare.is_empty() {
            Repair::Nothing
        } else {
            Repair::InBothPlaces { to_compare }
        };
    }
    // Only a complete copy leaves everything where it is.
    gone.extend(doubtful);
    if !gone.is_empty() {
        return Repair::Unclear(gone);
    }
    // The last one first, so that a repair that is cut off can be judged, too.
    claims.reverse();
    copies.reverse();
    back_or_nothing(claims, copies)
}
