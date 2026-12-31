use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::undo::{back, to_trash};
use super::{Step, Unit, Work, fold, name_of};

/// What is on the disk under some name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub size: u64,
    /// Drive and file number.
    pub file: (u64, u64),
}

/// What to do about a unit that may have been cut off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repair {
    /// All of it is at the start, or all of it at the end.
    Nothing,
    /// First remove the empty files in `claims`, then carry out `steps`: moves,
    /// or, without `to`, putting a needless copy in the Trash. If this is cut
    /// off too, `repair` for the same unit goes on from there.
    Back {
        claims: Vec<PathBuf>,
        steps: Vec<Step>,
    },
    /// The photo is complete at its new place, and a file is still at the old.
    InBothPlaces,
    /// Nothing may be touched. These are the places where files are missing or
    /// are not what was expected.
    Unclear(Vec<PathBuf>),
}

/// Finds out how far `unit` got. `find` looks at the disk. A unit whose files
/// went to the Trash must have the places there filled in as far as they are
/// known. Hidden temporary files of a copy are not looked at.
pub fn repair(unit: &Unit, work: Work, find: impl Fn(&Path) -> Option<Found>) -> Repair {
    match work {
        // A single step that is done or not.
        Work::NewFolder | Work::RemoveFolder => Repair::Nothing,
        Work::Copy | Work::CopyThenRemove => repair_copy(&unit.steps, work, find),
        Work::Move | Work::Rename | Work::Trash => repair_moves(&unit.steps, find),
    }
}

/// Whether a step changes only the case or the accent form of a name. Such a
/// step never claims the name, which would find the file itself.
fn is_respelling(from: &Path, to: &Path) -> bool {
    from.parent() == to.parent() && fold(name_of(from)) == fold(name_of(to))
}

/// Whether two names, or two paths through a link, lead to one file.
fn is_one_file(a: (&Path, Found), b: (&Path, Found)) -> bool {
    // exFAT makes up new numbers for empty files, so those prove nothing.
    let are_empty = a.1.size == 0 && b.1.size == 0;
    a.1.file == b.1.file || (are_empty && is_respelling(a.0, b.0))
}

fn repair_moves(steps: &[Step], find: impl Fn(&Path) -> Option<Found>) -> Repair {
    let mut disk = Disk::default();
    let moves: Vec<Move> = steps
        .iter()
        .map(|step| {
            let from = disk.look(&step.from, &find);
            let to = step.to.as_deref().map(|to| disk.look(to, &find));
            Move {
                from,
                to,
                can_claim: step
                    .to
                    .as_deref()
                    .is_some_and(|to| !is_respelling(&step.from, to)),
            }
        })
        .collect();

    // Tries out every number of finished steps. `expected` has the size of the
    // file that would then be at each path.
    let mut expected: Vec<Option<u64>> = vec![None; disk.paths.len()];
    let mut is_target = vec![false; disk.paths.len()];
    for (step, moved) in steps.iter().zip(&moves) {
        if !is_target[moved.from] {
            expected[moved.from] = Some(step.size);
        }
        if let Some(to) = moved.to {
            is_target[to] = true;
        }
    }
    let mut fitting = Vec::new();
    for done in 0..=steps.len() {
        if let Some(claims) = disk.fits(&expected, &moves, done) {
            fitting.push((done, claims));
        }
        if let Some(moved) = moves.get(done) {
            let file = expected[moved.from].take();
            if let Some(to) = moved.to {
                expected[to] = file;
            }
        }
    }

    let has_alias = moves.iter().any(|m| m.to == Some(m.from));
    let is_whole = |done: usize| done == 0 || done == steps.len();
    let Some((done, claims)) = fitting.last() else {
        return Repair::Unclear(disk.unexpected(steps, &moves));
    };
    // Photos of the same size that swap names look the same before and after.
    // Steps that change only the case leave no trace. Taking back one that was
    // not done changes nothing.
    let is_certain = has_alias
        || fitting.iter().all(|(d, _)| is_whole(*d))
        || fitting.windows(2).all(|pair| pair[1].0 - pair[0].0 == 1);
    if !is_certain {
        return Repair::Unclear(disk.unexpected(steps, &moves));
    }
    let is_untraceable = has_alias && fitting.len() > 1 && steps.len() > 1;
    let mut taken_back = Vec::new();
    if !is_whole(*done) || is_untraceable {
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

/// Each place of a unit once, with what is there. On most drives `C.jpg` and
/// `C.JPG` are one place.
#[derive(Default)]
struct Disk<'a> {
    paths: Vec<&'a Path>,
    found: Vec<Option<Found>>,
    index: HashMap<&'a Path, usize>,
    /// Places by the name of the file.
    similar: HashMap<String, Vec<usize>>,
}

impl<'a> Disk<'a> {
    fn look(&mut self, path: &'a Path, find: impl Fn(&Path) -> Option<Found>) -> usize {
        if let Some(&known) = self.index.get(path) {
            return known;
        }
        let found = find(path);
        let similar = self.similar.entry(fold(name_of(path))).or_default();
        let same = similar.iter().copied().find(|&other| {
            let known = self.found[other].map(|f| (self.paths[other], f));
            let pair = known.zip(found);
            pair.is_some_and(|(known, found)| is_one_file(known, (path, found)))
        });
        let place = same.unwrap_or_else(|| {
            self.paths.push(path);
            self.found.push(found);
            similar.push(self.paths.len() - 1);
            self.paths.len() - 1
        });
        self.index.insert(path, place);
        place
    }

    /// Whether the disk can look like this after `done` steps, and which empty
    /// files then only claim a name.
    fn fits(&self, expected: &[Option<u64>], moves: &[Move], done: usize) -> Option<Vec<PathBuf>> {
        let next = moves.get(done).filter(|m| m.can_claim);
        let last = done.checked_sub(1).map(|i| &moves[i]);
        let claimed = [
            next.and_then(|m| m.to),
            // By a repair that was cut off.
            last.filter(|m| m.can_claim).map(|m| m.from),
        ];
        let mut claims = Vec::new();
        for (path, found) in self.found.iter().enumerate() {
            match (expected[path], found) {
                (Some(size), Some(found)) if found.size == size => {}
                (Some(_), _) => return None,
                (None, None) => {}
                (None, Some(found)) => {
                    if found.size != 0 || !claimed.contains(&Some(path)) {
                        return None;
                    }
                    claims.push(self.paths[path].to_owned());
                }
            }
        }
        Some(claims)
    }

    /// The places of the files that are nowhere as expected, or else all.
    fn unexpected(&self, steps: &[Step], moves: &[Move]) -> Vec<PathBuf> {
        let is_there = |path: usize, size| self.found[path].is_some_and(|f| f.size == size);
        let mut places = Vec::new();
        for (step, moved) in steps.iter().zip(moves) {
            let is_at_from = is_there(moved.from, step.size);
            let is_at_to = moved.to.is_some_and(|to| is_there(to, step.size));
            if is_at_from == is_at_to {
                places.push(moved.from);
                places.extend(moved.to);
            }
        }
        if places.is_empty() {
            places.extend(0..self.paths.len());
        }
        places.sort_unstable();
        places.dedup();
        places.iter().map(|&p| self.paths[p].to_owned()).collect()
    }
}

/// All copies get their names before the first source is removed.
fn repair_copy(steps: &[Step], work: Work, find: impl Fn(&Path) -> Option<Found>) -> Repair {
    let mut unclear = Vec::new();
    let mut lost_unless_complete = Vec::new();
    let mut sources = 0;
    let mut copies = Vec::new();
    let mut claims = Vec::new();
    for step in steps {
        let Some(to) = &step.to else {
            return Repair::Unclear(vec![step.from.clone()]);
        };
        let places = [step.from.clone(), to.clone()];
        let source = find(&step.from);
        let copy = find(to).filter(|copy| {
            // Another path to the source is no copy, whose source could go.
            !source.is_some_and(|source| is_one_file((&step.from, source), (to, *copy)))
        });
        let is_copied = copy.is_some_and(|c| c.size == step.size);
        let is_claim = copy.is_some_and(|c| c.size == 0);
        if source.is_some_and(|s| s.size != step.size)
            || (copy.is_some() && !is_copied && !is_claim)
            || (source.is_none() && !is_copied)
        {
            unclear.extend(places);
            continue;
        }
        if source.is_some() {
            sources += 1;
        } else {
            lost_unless_complete.extend(places);
        }
        if is_copied {
            copies.push(step);
        }
        if is_claim {
            claims.push(to.clone());
        }
    }
    if !unclear.is_empty() {
        return Repair::Unclear(unclear);
    }
    if copies.len() == steps.len() {
        return if work == Work::Copy || sources == 0 {
            Repair::Nothing
        } else {
            Repair::InBothPlaces
        };
    }
    if !lost_unless_complete.is_empty() {
        return Repair::Unclear(lost_unless_complete);
    }
    let whole = copies.iter().rev().filter(|s| s.size > 0);
    back_or_nothing(claims, whole.filter_map(|s| to_trash(s)).collect())
}
