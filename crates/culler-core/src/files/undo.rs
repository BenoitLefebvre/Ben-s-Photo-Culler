use std::path::Path;
use std::time::SystemTime;

use super::{FilePlan, Role, Skipped, Step, Unit, Work, free_first, name_of, stem_of};
use crate::file_name_key;

/// A unit that was carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// With the places in the Trash filled in.
    pub unit: Unit,
    /// One for each step, in the same order. If a later step moved the file on,
    /// both have the stamp of its last place.
    pub stamps: Vec<Stamp>,
}

/// A file as read back after the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified: SystemTime,
    /// Drive and file number.
    pub file: (u64, u64),
}

/// The plan that takes `done` back, the last unit first. The steps are given
/// the sizes in the stamps. Whether a file has changed since, and whether its
/// old name is free, must be seen on the disk.
pub fn plan_undo(work: Work, done: &[Done]) -> FilePlan {
    let mut plan = FilePlan {
        work: match work {
            Work::Move | Work::Trash => Work::Move,
            Work::CopyThenRemove => Work::CopyThenRemove,
            Work::Copy => Work::Trash,
            Work::Rename => Work::Rename,
            Work::NewFolder => Work::RemoveFolder,
            Work::RemoveFolder => Work::NewFolder,
        },
        units: Vec::new(),
        skipped: Vec::new(),
        left: Vec::new(),
    };
    for done in done.iter().rev() {
        let mut steps = done.unit.steps.clone();
        if steps.len() == done.stamps.len() {
            for (step, stamp) in steps.iter_mut().zip(&done.stamps) {
                step.size = stamp.size;
            }
        }
        let steps = match work {
            Work::NewFolder | Work::RemoveFolder => Some(steps),
            // The photo first, the sidecar last.
            Work::Copy => steps.iter().rev().map(to_trash).collect(),
            // The Trash was filled in the opposite order of a move.
            Work::Trash => {
                let steps: Option<Vec<Step>> = steps.iter().rev().map(back).collect();
                steps.map(free_first)
            }
            Work::Move | Work::CopyThenRemove | Work::Rename => take_back(&steps),
        };
        match steps {
            Some(steps) => plan.units.push(Unit {
                steps,
                ..done.unit.clone()
            }),
            None => plan.skipped.push(Skipped {
                photo: photo_of(&done.unit).to_owned(),
                reason: "it is not known where it is now".to_owned(),
            }),
        }
    }
    plan
}

fn photo_of(unit: &Unit) -> &Path {
    let photo = unit.steps.iter().rfind(|s| s.role == Role::Photo);
    photo
        .or(unit.steps.first())
        .map_or(Path::new(""), |s| &s.from)
}

/// `step` from its end to its start, or `None` if its end is unknown.
pub(super) fn back(step: &Step) -> Option<Step> {
    Some(Step {
        from: step.to.clone()?,
        to: Some(step.from.clone()),
        ..*step
    })
}

/// The copy that `step` made, into the Trash.
pub(super) fn to_trash(step: &Step) -> Option<Step> {
    Some(Step {
        from: step.to.clone()?,
        to: None,
        ..*step
    })
}

/// The steps in reverse, except that the files of one photo still go in the
/// order that puts the photo last.
fn take_back(steps: &[Step]) -> Option<Vec<Step>> {
    let base = |path: &Path| {
        let folder = path.parent().map(Path::to_owned);
        (folder, file_name_key(Path::new(stem_of(name_of(path)))))
    };
    let is_together = |a: &Step, b: &Step| match (a.role, b.role) {
        (Role::Photo, Role::Photo) => {
            base(&a.from) == base(&b.from) && a.to.as_deref().map(base) == b.to.as_deref().map(base)
        }
        (Role::Photo, _) => false,
        _ => true,
    };
    let mut found = Vec::new();
    let blocks: Vec<&[Step]> = steps.chunk_by(is_together).collect();
    for block in blocks.into_iter().rev() {
        let steps: Option<Vec<Step>> = block.iter().map(back).collect();
        found.extend(free_first(steps?));
    }
    Some(found)
}
