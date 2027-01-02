//! Puts right what file work left when it was cut off.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use culler_core::file_name_key;
use culler_core::files::{Begun, Found, Repair, Role, Step, Work, related, repair};

use super::disk::{self, Moment, Problem, folder};
use super::journal::{Known, Left, Record, Started};
use super::prepare::{is_in_trash, new_sidecars_at, photos_in, sidecar_beside, sidecar_names};
use super::run::{flush_folders, is_gone, remove_sources, rename};
use super::{Tools, is_copy, name};

/// File work that was cut off by a crash, or that could not be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    /// What to tell the user, one sentence or more each.
    pub lines: Vec<String>,
    /// Whether `repair_leftover` can do anything now.
    pub can_repair: bool,
    /// The files of each photo are together. Only the user does not know yet that
    /// the work did not end.
    pub is_whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repaired {
    /// What could not be repaired and why. Empty if all is well.
    pub lines: Vec<String>,
    /// Whether other file work can start. If not, the note about it is still
    /// there. Trying again can help, for example once a drive is connected.
    pub is_over: bool,
}

/// What the journal at `path` says about earlier work. Removes a journal that
/// has nothing to tell. `None` too if another instance of the app is at work.
/// Looks at files on other drives, so do not call it on the window's thread.
pub fn leftover(path: &Path) -> Option<Leftover> {
    let left = match Left::open(path) {
        Ok(left) => left?,
        Err(_) => {
            return Some(Leftover {
                lines: vec![
                    "File work was cut off, and the note about it cannot be read. Look for \
                     photos that are missing or have “(renaming)” in their names."
                        .to_owned(),
                ],
                can_repair: false,
                is_whole: false,
            });
        }
    };
    let record = left.record.as_ref();
    let Some(record) = record.filter(|record| !record.is_done()) else {
        let _ = left.remove();
        return None;
    };
    let view = View::new(record);
    let is_whole = view.is_whole();
    Some(Leftover {
        can_repair: view.can_repair(),
        is_whole,
        lines: if is_whole {
            vec![record.end()]
        } else {
            view.lines()
        },
    })
}

type Contents = (Vec<PathBuf>, Vec<PathBuf>, Vec<(PathBuf, PathBuf)>);

/// The folders that earlier work is about, and the files of its photos without the
/// sidecars, before and after: until it is put right, each can be listed as a photo
/// of its own. Then their steps, as far as it is known where they lead.
pub(super) fn contents(path: &Path) -> Contents {
    let Ok(Some(Left {
        record: Some(record),
        ..
    })) = Left::open(path)
    else {
        return Default::default();
    };
    let steps = record.lot.iter().flat_map(|s| &s.begun.unit.steps);
    let ends = steps.flat_map(|step| {
        let ends = [Some(&step.from), step.to.as_ref()].into_iter().flatten();
        ends.map(|end| (step.role, end))
    });
    let mut folders = HashSet::new();
    let mut photos = HashSet::new();
    for (role, end) in ends {
        folders.insert(folder(end).to_owned());
        if role != Role::Sidecar {
            photos.insert(end.clone());
        }
    }
    let steps = record.lot.iter().flat_map(|s| &s.begun.unit.steps);
    let steps = steps.filter(|step| step.role != Role::Sidecar);
    let steps = steps.filter_map(|step| Some((step.from.clone(), step.to.clone()?)));
    (
        folders.into_iter().collect(),
        photos.into_iter().collect(),
        steps.collect(),
    )
}

/// Whether a folder that the repair needs is missing.
pub(super) fn is_away(path: &Path) -> bool {
    let left = Left::open(path).ok().flatten();
    let record = left.and_then(|left| left.record);
    record.is_some_and(|record| away(&record.lot).is_some())
}

/// Whether what the note says can be understood. If not, there is no repair.
pub(super) fn is_readable(path: &Path) -> bool {
    Left::open(path).is_ok()
}

/// Drops the note about earlier work, with the files left as they are. For a
/// user who does not want the repair or has done it by hand. A note that cannot
/// be read is only put aside, under another name in the same folder: it is the
/// one record of where the files are.
pub fn forget_leftover(path: &Path) {
    // Not one that is in use.
    match Left::open(path) {
        Ok(Some(left)) => drop(left.remove()),
        Ok(None) => {}
        Err(_) => put_aside(path),
    }
}

/// Removes the note about earlier work if there is nothing to repair. Returns
/// whether it did. It is not opened twice, so this cannot be another note than
/// the one that was looked at.
pub(super) fn remove_whole(path: &Path) -> bool {
    let Ok(Some(left)) = Left::open(path) else {
        return false;
    };
    let is_whole = |record: &Record| record.is_done() || View::new(record).is_whole();
    left.record.as_ref().is_none_or(is_whole) && left.remove().is_ok()
}

fn put_aside(path: &Path) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ending = path.extension().unwrap_or_default().to_string_lossy();
    for number in 1..1_000 {
        let aside = path.with_file_name(format!("{stem} (unreadable {number}).{ending}"));
        match disk::rename_with(path, &aside, &|_, _| Ok(())) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            _ => return,
        }
    }
}

/// Brings the files of each photo together again: back to where they were, or,
/// if all are at the new place already, only there. If this is cut off too, it
/// can be called again. Can take as long as copying a photo, so do not call it
/// on the window's thread.
pub fn repair_leftover(path: &Path) -> Repaired {
    repair_with(path, &Tools::default())
}

pub(super) fn repair_with(path: &Path, tools: &Tools) -> Repaired {
    repair_noting(path, tools, &mut Vec::new())
}

/// The same. `taken_back` gets each move of a file but sidecars, in order, also if
/// this panics. That includes a move to another drive that ends here.
pub(super) fn repair_noting(path: &Path, tools: &Tools, taken_back: &mut Vec<Step>) -> Repaired {
    let over = |lines| Repaired {
        lines,
        is_over: true,
    };
    let mut left = match Left::open(path) {
        Ok(Some(left)) => left,
        Ok(None) => return over(Vec::new()),
        Err(_) => {
            return Repaired {
                lines: vec!["The note about the earlier work cannot be read.".to_owned()],
                is_over: false,
            };
        }
    };
    let Some(record) = &left.record else {
        let _ = left.remove();
        return over(Vec::new());
    };
    if let Some(line) = away(&record.lot) {
        return Repaired {
            lines: vec![line],
            is_over: false,
        };
    }
    let mut lines = Vec::new();
    // The units with something to tell.
    let mut failed = HashSet::new();
    for (started, index, temporary) in temporaries(&record.lot) {
        // One that stays needs the copies after it, to tell whose it is.
        let is_needed = started.is_verified && failed.contains(&started.begun.index);
        if let Err(line) = settle_temporary(started, index, temporary, is_needed, tools) {
            lines.push(line);
            failed.insert(started.begun.index);
        }
    }
    let view = View::new(record);
    // The last unit first, as it can have the name of one before it.
    let known = known(&record.lot);
    for (started, repair) in view.to_repair().rev() {
        if let Err(line) = carry_out(started, repair, &known, tools, taken_back) {
            lines.push(line);
            failed.insert(started.begun.index);
        }
    }
    flush_folders(
        record
            .lot
            .iter()
            .flat_map(|started| &started.begun.unit.steps),
    );
    // Else the note stays until the user has read what is wrong and says so: it
    // is the one record of where the files are.
    let is_over = lines.is_empty();
    if is_over {
        let _ = left.remove();
    } else if let Some((passed, known)) = look_again(record, &failed) {
        // Without it, more may have to be told the next time.
        let _ = left.repaired(passed, known, &*tools.hook);
    }
    Repaired { lines, is_over }
}

/// What to note after a repair: the units that are whole, as their files can
/// change from now on, and how far the others are. `None` if that is known.
fn look_again(record: &Record, failed: &HashSet<usize>) -> Option<(Vec<usize>, Vec<Known>)> {
    let view = View::new(record);
    if view.away.is_some() {
        return None;
    }
    let half: HashSet<usize> = temporaries(&record.lot)
        .map(|(started, ..)| started.begun.index)
        .collect();
    let is_whole = |(started, repair): &(&Started, Repair)| {
        let index = started.begun.index;
        let is_known = started.known.as_ref().is_some_and(|known| known.is_whole);
        is_known || *repair == Repair::Nothing && !failed.contains(&index) && !half.contains(&index)
    };
    // Those that are judged together stay together.
    let begun: Vec<Begun> = record.lot.iter().map(|s| s.begun.clone()).collect();
    let related = related(&begun);
    let mut stays: Vec<bool> = view.units.iter().map(|unit| !is_whole(unit)).collect();
    let mut open: Vec<usize> = (0..stays.len()).filter(|&unit| stays[unit]).collect();
    while let Some(unit) = open.pop() {
        for &other in &related[unit] {
            if !std::mem::replace(&mut stays[other], true) {
                open.push(other);
            }
        }
    }
    let places = known(&record.lot);
    let mut passed = Vec::new();
    let mut news = Vec::new();
    for (unit, stays) in view.units.iter().zip(stays) {
        let (started, repair) = unit;
        if !stays {
            passed.push(started.begun.index);
            continue;
        }
        if started.known.as_ref().is_some_and(|known| known.is_whole) {
            continue;
        }
        let now = as_it_is(started);
        let steps = &now.unit.steps;
        let done = match repair {
            Repair::Unclear(_) => continue,
            Repair::Back { steps, .. } if !steps.is_empty() && !is_copy(record.work) => steps.len(),
            Repair::Back { .. } if is_copy(record.work) => continue,
            Repair::InBothPlaces { .. } => steps.len(),
            Repair::Nothing | Repair::Back { .. } => {
                let are_there = files(steps, steps.len()).into_iter().all(|(of, place)| {
                    let size = place.and_then(|place| found(&place)).map(|file| file.size);
                    of.first()
                        .is_some_and(|&step| size == Some(steps[step].size))
                });
                if are_there { steps.len() } else { 0 }
            }
        };
        let was_alone = started.known.as_ref().is_some_and(|known| known.was_alone)
            || check_sidecars(&started.begun, &[], true, &places).is_ok();
        let known = Known {
            unit: started.begun.index,
            done,
            is_whole: is_whole(unit),
            was_alone,
        };
        if started.known.as_ref() != Some(&known) {
            news.push(known);
        }
    }
    (!passed.is_empty() || !news.is_empty()).then_some((passed, news))
}

/// The files of a unit, each with the steps that move it, and where it is after
/// `done` of all steps. `None` is a place in the Trash that is not known.
fn files(steps: &[Step], done: usize) -> Vec<(Vec<usize>, Option<PathBuf>)> {
    // Also where each will be after the step looked at.
    let mut files: Vec<(Vec<usize>, Option<PathBuf>, Option<&PathBuf>)> = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let is_it = |file: &&mut (Vec<usize>, _, Option<&PathBuf>)| file.2 == Some(&step.from);
        let file = match files.iter_mut().find(is_it) {
            Some(file) => file,
            None => {
                files.push((Vec::new(), Some(step.from.clone()), None));
                files.last_mut().expect("it was just added")
            }
        };
        file.0.push(index);
        file.2 = step.to.as_ref();
        if index < done {
            file.1.clone_from(&step.to);
        }
    }
    files.into_iter().map(|(of, now, _)| (of, now)).collect()
}

/// The unit with the sizes that its files have by now, as far as they can change
/// once it is known where they are: if it is whole, those of all, and else those
/// of the sidecars, since ratings are saved in the meantime.
fn as_it_is(started: &Started) -> Begun {
    let mut begun = started.begun.clone();
    let Some(known) = &started.known else {
        return begun;
    };
    for (of, place) in files(&started.begun.unit.steps, known.done) {
        let Some(now) = place.and_then(|place| found(&place)) else {
            continue;
        };
        let is_sidecar = of
            .iter()
            .all(|&i| begun.unit.steps[i].role == Role::Sidecar);
        if now.size == 0 || now.size == u64::MAX || !(known.is_whole || is_sidecar) {
            continue;
        }
        for index in of {
            begun.unit.steps[index].size = now.size;
            // Of a copy. A file that is saved gets another number.
            if let Some(number @ Some(_)) = begun.placed.get_mut(index) {
                *number = Some(now.file.1);
            }
        }
    }
    begun
}

/// Every place that the work knows of, by its `key`, with the number of files
/// that come to it.
type Places = HashMap<PathBuf, usize>;

fn known(lot: &[Started]) -> Places {
    let mut places = Places::new();
    for unit in lot.iter().map(|started| &started.begun.unit) {
        for (of, _) in files(&unit.steps, 0) {
            let steps = of.iter().map(|&step| &unit.steps[step]);
            let ends = steps.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
            let ends: HashSet<PathBuf> = ends.flatten().map(|path| key(path)).collect();
            for end in ends {
                *places.entry(end).or_default() += 1;
            }
        }
        for path in &unit.beside {
            places.entry(key(path)).or_insert(1);
        }
    }
    places
}

/// The same for all spellings of a name.
fn key(path: &Path) -> PathBuf {
    folder(path).join(file_name_key(path))
}

/// Fails if a photo of the unit has got a sidecar since the work was cut off, at
/// the end of the steps or at their start: moving or removing the photo would
/// part it from what was written there. `back` are the steps that the repair
/// would take, for what the user is told to do.
fn check_sidecars(
    begun: &Begun,
    back: &[Step],
    at_end: bool,
    known: &Places,
) -> Result<(), String> {
    let photos = begun.unit.steps.iter().filter(|s| s.role == Role::Photo);
    let places = photos.filter_map(|step| match at_end {
        true => step.to.as_deref(),
        false => Some(step.from.as_path()),
    });
    let is_there = |path: &Path| fs::symlink_metadata(path).is_ok();
    let places = places.filter(|place| !is_in_trash(place) && is_there(place) || !at_end);
    let mut sidecars = places.flat_map(|place| sidecar_names(place).map(|name| (place, name)));
    let new = sidecars.find(|(_, path)| !known.contains_key(&key(path)) && is_there(path));
    let Some((photo, new)) = new else {
        return Ok(());
    };
    let steps = begun.unit.steps.iter();
    let ends = steps.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
    let ends = ends.flatten().filter(|path| is_there(path));
    let mut ends: Vec<String> = ends.map(|path| path.display().to_string()).collect();
    ends.sort_unstable();
    ends.dedup();
    // Once the user has dealt with it, the rest can be done.
    let (so, files) = (photo_of(begun), ends.join(", "));
    let start = format!(
        "{} was written after the work was cut off, so nothing of {so} was changed.",
        new.display()
    );
    let way_out = at_end.then_some(back);
    Err(
        match way_out.and_then(|back| way_out_of(&new, photo, back)) {
            Some(way_out) => format!("{start} {way_out} Its files are: {files}."),
            None => format!("{start} Its files must be put together by hand: {files}."),
        },
    )
}

const AWAY: &str = "Move it away, choose Repair, and put it back when that is done";

/// The advice to put a sidecar back under this name. An older one of the same
/// photo can have come there with it.
fn put_back_as(to: Option<&str>) -> String {
    match to {
        Some(to) => format!("{AWAY}, as {to}. If {to} is there by then, keep the one you want."),
        None => format!("{AWAY}. If one is there by then, keep the one you want."),
    }
}

/// Whose the sidecar `new` is that was written beside the photo file at `photo`,
/// and what the user has to do before the repair can go on. `back` are the steps
/// that the repair has still to take: only they say which photo it is. `None` if
/// that is not certain: better no advice than a wrong one.
///
/// Never to rename it: at the old name another photo can be for now, a sidecar
/// of the work can be there or come there, and the repair takes one that lies
/// where a photo is to come for one that another app has just written.
fn way_out_of(new: &Path, photo: &Path, back: &[Step]) -> Option<String> {
    // Where the repair will put the file, as `end` in `new_sidecars`.
    let mut before = photo;
    for step in back.iter().filter(|step| step.role == Role::Photo) {
        if step.from == before {
            // A copy that is not needed goes to the Trash.
            before = step.to.as_deref()?;
        }
    }
    if before == photo {
        return Some(format!("It is for {}. {}", name(photo), put_back_as(None)));
    }
    let to = sidecar_beside(new, photo, before)?;
    // With the folders, if it is not the same one.
    let is_near = folder(before) == folder(photo);
    let told = |path: &Path| match is_near {
        true => name(path),
        false => path.display().to_string(),
    };
    let whose = format!(
        "It is for the photo that is now {} (before: {}).",
        told(photo),
        told(before)
    );
    // If only the case differs, that is one name on most drives.
    let to = (key(&to) != key(new)).then(|| told(&to));
    Some(format!("{whose} {}", put_back_as(to.as_deref())))
}

/// What is there of the last lot.
struct View<'a> {
    record: &'a Record,
    /// A folder that is missing. Nothing can be said about any unit then.
    away: Option<String>,
    units: Vec<(&'a Started, Repair)>,
}

impl<'a> View<'a> {
    fn new(record: &'a Record) -> Self {
        let away = away(&record.lot);
        let mut units = Vec::new();
        if away.is_none() {
            let begun: Vec<Begun> = record.lot.iter().map(as_it_is).collect();
            let found = look(&begun);
            let find = |path: &Path| found.get(path).cloned();
            let repairs = repair(&begun, record.work, find);
            units = record.lot.iter().zip(repairs).collect();
        }
        Self {
            record,
            away,
            units,
        }
    }

    /// Without those that were whole after a repair. Whatever has become of them
    /// since, the user has done it.
    fn to_repair(&self) -> impl DoubleEndedIterator<Item = &(&'a Started, Repair)> {
        let is_known = |known: &Known| known.is_whole;
        let units = self.units.iter();
        units.filter(move |(started, _)| !started.known.as_ref().is_some_and(is_known))
    }

    fn is_whole(&self) -> bool {
        self.away.is_none()
            && self.to_repair().all(|(_, r)| *r == Repair::Nothing)
            && temporaries(&self.record.lot).next().is_none()
    }

    fn can_repair(&self) -> bool {
        let can_be =
            |repair: &Repair| matches!(repair, Repair::Back { .. } | Repair::InBothPlaces { .. });
        self.away.is_none()
            && (self.to_repair().any(|(_, repair)| can_be(repair))
                || temporaries(&self.record.lot).next().is_some())
    }

    fn lines(&self) -> Vec<String> {
        let (verb, photos) = (self.record.verb(), photos(self.record.photos));
        let mut lines = vec![format!("{verb} of {photos} was cut off.")];
        if let Some(away) = &self.away {
            lines.push(away.clone());
        }
        let half: HashSet<usize> = temporaries(&self.record.lot)
            .map(|(started, ..)| started.begun.index)
            .collect();
        let known = &known(&self.record.lot);
        for (started, repair) in self.to_repair() {
            let photo = photo_of(&started.begun);
            match repair {
                Repair::Nothing if half.contains(&started.begun.index) => {
                    lines.push(format!("{photo} was being copied."));
                }
                Repair::Nothing => {}
                Repair::Back { steps, .. } if steps.is_empty() => {
                    lines.push(format!("{photo} was about to be moved."));
                }
                Repair::Back { .. } if is_copy(self.record.work) => {
                    lines.push(format!("{photo} was copied only in part."));
                }
                Repair::Back { steps, .. } => {
                    lines.push(format!(
                        "The files of {photo} are in two places. {}",
                        whereabouts(started, Some(steps.len()), known)
                    ));
                }
                Repair::InBothPlaces { .. } => {
                    lines.push(format!(
                        "{photo} was copied, but its original is not gone. {}",
                        whereabouts(started, None, known)
                    ));
                }
                Repair::Unclear(places) => lines.push(unclear(started, places, known)),
            }
        }
        lines
    }
}

impl Record {
    fn is_done(&self) -> bool {
        self.lot.is_empty() && self.done >= self.photos
    }

    fn verb(&self) -> &'static str {
        match self.work {
            Work::Move | Work::CopyThenRemove => "Moving",
            Work::Copy => "Copying",
            Work::Rename => "Renaming",
            Work::Trash => crate::words::own("Moving to the Trash"),
            Work::NewFolder | Work::RemoveFolder => "Work on folders",
        }
    }

    /// How far it got, for work that needs no repair.
    fn end(&self) -> String {
        let (verb, all) = (self.verb(), photos(self.photos));
        match (self.done, self.lot.is_empty()) {
            (0, true) => format!("{verb} was cut off before the first of {all}."),
            (0, false) => format!(
                "{verb} of {all} was cut off. The files of each photo are together, but maybe \
                 not all photos were done."
            ),
            (done, is_exact) => format!(
                "{verb} was cut off when {}{done} of {all} were done. The files of each photo \
                 are together.",
                if is_exact { "" } else { "at least " }
            ),
        }
    }
}

fn photos(count: usize) -> String {
    match count {
        1 => "1 photo".to_owned(),
        many => crate::numbers::plural(many, "photo"),
    }
}

fn unclear(started: &Started, places: &[PathBuf], known: &Places) -> String {
    let places: Vec<String> = places.iter().map(|p| p.display().to_string()).collect();
    format!(
        "{} must be looked at by hand, since files are missing or not as expected: {}. \
         Look in the {}, too. {}",
        photo_of(&started.begun),
        places.join(", "),
        crate::words::trash(),
        whereabouts(started, None, known)
    )
}

/// What can be said of one file of a unit.
struct Place {
    name: String,
    role: Role,
    /// Where it was before the work.
    from: PathBuf,
    /// Where it is, or can be.
    now: Vec<PathBuf>,
    /// Those of `now` that another file of the work comes to.
    shared: Vec<PathBuf>,
    is_certain: bool,
}

/// Where each file of a unit is, as a sentence, with the names from before the
/// work. With `done`, so many of the steps are done for certain; else the files
/// are looked for. Once the note is gone, nothing else says which file is whose.
///
/// A sidecar can have been written since, at any of its places or beside the
/// photo, and that is the one to keep. So all of them are named.
fn whereabouts(started: &Started, done: Option<usize>, known: &Places) -> String {
    let begun = as_it_is(started);
    let steps = &begun.unit.steps;
    let mut told: Vec<Place> = Vec::new();
    for (of, place) in files(steps, done.unwrap_or(0)) {
        let Some(first) = of.first().map(|&step| &steps[step]) else {
            continue;
        };
        let (now, shared, is_certain) = match (done, place) {
            (Some(_), place) => (place.into_iter().collect(), Vec::new(), true),
            (None, _) => {
                let ends = of.iter().filter_map(|&step| steps[step].to.as_ref());
                look_for(first, std::iter::once(&first.from).chain(ends), known)
            }
        };
        told.push(Place {
            name: name(&first.from),
            role: first.role,
            from: first.from.clone(),
            now,
            shared,
            is_certain,
        });
    }
    add_new_sidecars(&mut told, known);
    let is_copy = !started.temporary.is_empty();
    // The one changed last can be that, and it is named as such below.
    let is_at_two = |file: &Place| file.role == Role::Sidecar && file.now.len() > 1;
    let hint = match told.iter().any(is_at_two) {
        true => {
            " If another app has just written one of these sidecars, it is enough to move \
                 that one away and choose Repair, and put it back beside its photo when \
                 that is done."
        }
        false => "",
    };
    let told = told.iter().map(|file| {
        let name = &file.name;
        let now: Vec<String> = file.now.iter().map(|p| p.display().to_string()).collect();
        match (now.len(), file.is_certain) {
            // Where macOS did not say what name it has there.
            (0, _) if done.is_some() => format!("{name} is in the {}", crate::words::trash()),
            (0, _) => format!("{name} was not found"),
            (1, true) => format!("{name} is at {}", now[0]),
            (_, true) if file.role != Role::Sidecar => {
                format!(
                    "{name} is at {}",
                    now.join(if is_copy { " and " } else { " or " })
                )
            }
            _ => {
                // That of another photo says nothing about this one.
                let is_own = |last: &&PathBuf| !file.shared.contains(last);
                let last = changed_last(&file.now).filter(is_own);
                let last = last.filter(|_| file.role == Role::Sidecar);
                let last = last.map(|path| format!(" ({} was changed last)", path.display()));
                format!(
                    "{name} is maybe at {}{}",
                    now.join(" or "),
                    last.unwrap_or_default()
                )
            }
        }
    });
    format!("Its files: {}.{hint}", told.collect::<Vec<_>>().join("; "))
}

/// Which of `places` can have the file of `step`, those of them that another file
/// comes to, and whether it is certain that one has it.
fn look_for<'a>(
    step: &Step,
    places: impl Iterator<Item = &'a PathBuf>,
    known: &Places,
) -> (Vec<PathBuf>, Vec<PathBuf>, bool) {
    let mut there: Vec<(&PathBuf, Found)> = Vec::new();
    for place in places {
        // Two spellings can be one name.
        if let Some(found) = found(place).filter(|found| found.size != u64::MAX)
            && there.iter().all(|(_, other)| other.file != found.file)
        {
            there.push((place, found));
        }
    }
    let fits = |(_, found): &(&PathBuf, Found)| found.size == step.size;
    let is_there = there.iter().any(fits);
    there.retain(|file| match step.role {
        // One with nothing in it only claims the name.
        Role::Sidecar => file.1.size > 0 || step.size == 0,
        _ if is_there => fits(file),
        _ => file.1.size > 0,
    });
    // It can be that of another photo.
    let is_shared = |place: &&PathBuf| known.get(&key(place)) > Some(&1);
    let now: Vec<PathBuf> = there.into_iter().map(|(place, _)| place.clone()).collect();
    let shared: Vec<PathBuf> = now.iter().filter(is_shared).cloned().collect();
    let is_certain = is_there && shared.is_empty();
    (now, shared, is_certain)
}

/// Adds the sidecars beside the photos in `told` that are not in it yet.
fn add_new_sidecars(told: &mut Vec<Place>, known: &Places) {
    let photos = told.iter().filter(|file| file.role == Role::Photo);
    let photos = photos.flat_map(|file| {
        // What is beside it in the Trash can be of anyone.
        let now = file.now.iter().filter(|now| !is_in_trash(now));
        now.map(|now| (file.from.clone(), now))
    });
    let beside = photos.flat_map(|(from, now)| sidecar_names(now).map(|path| (from.clone(), path)));
    let beside: Vec<(PathBuf, PathBuf)> = beside.collect();
    for (from, path) in beside {
        let is_file = found(&path).is_some_and(|file| file.size > 0 && file.size != u64::MAX);
        let own = sidecar_names(&from);
        let is_own = |file: &&mut Place| {
            file.role == Role::Sidecar && own.iter().any(|own| key(own) == key(&file.from))
        };
        let mut told_places = told.iter().flat_map(|file| &file.now);
        if !is_file || told_places.any(|told| key(told) == key(&path)) {
            continue;
        }
        let is_known = known.contains_key(&key(&path));
        let shared = Vec::from_iter(is_known.then(|| path.clone()));
        match told.iter_mut().find(is_own) {
            Some(file) => {
                file.now.push(path);
                file.shared.extend(shared);
            }
            None => told.push(Place {
                name: "a new sidecar".to_owned(),
                role: Role::Sidecar,
                from: own[0].clone(),
                shared,
                is_certain: !is_known,
                now: vec![path],
            }),
        }
    }
}

/// `None` if there is only one, or two are of the same time.
fn changed_last(paths: &[PathBuf]) -> Option<&PathBuf> {
    let time = |path: &PathBuf| fs::symlink_metadata(path).and_then(|m| m.modified()).ok();
    let mut times: Vec<_> = paths.iter().map(|path| (time(path), path)).collect();
    times.sort_unstable();
    match times[..] {
        [.., (Some(before), _), (Some(last), path)] if before < last => Some(path),
        _ => None,
    }
}

fn photo_of(begun: &Begun) -> String {
    let photos = photos_in(&begun.unit);
    let names: Vec<String> = photos.iter().map(|photo| name(photo)).collect();
    names.join(", ")
}

/// The first folder of the lot that is missing, as a sentence.
fn away(lot: &[Started]) -> Option<String> {
    let steps = lot.iter().flat_map(|started| &started.begun.unit.steps);
    let ends = steps.flat_map(|step| [Some(step.from.as_path()), step.to.as_deref()]);
    let folders: HashSet<&Path> = ends.flatten().map(folder).collect();
    let mut missing: Vec<&Path> = folders.into_iter().filter(|f| !f.is_dir()).collect();
    missing.sort_unstable();
    let folder = missing.first()?;
    let names = lot.iter().map(|started| photo_of(&started.begun));
    let mut names: Vec<String> = names.take(3).collect();
    if lot.len() > names.len() {
        names.push("others".to_owned());
    }
    Some(format!(
        "The folder “{}” is missing, and files of some photos may still be there. If it is on a \
         drive, connect that; the app then puts them right. It is about {}.",
        folder.display(),
        names.join(", ")
    ))
}

/// What is under each name in the steps.
fn look(lot: &[Begun]) -> HashMap<PathBuf, Found> {
    let steps = lot.iter().flat_map(|begun| &begun.unit.steps);
    let paths = steps.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
    let paths: HashSet<&PathBuf> = paths.flatten().collect();
    let paths: Vec<PathBuf> = paths.into_iter().cloned().collect();
    let listed = disk::listed_names(&paths);
    let found = paths.into_iter().zip(listed).filter_map(|(path, listed)| {
        let found = Found {
            name: listed.file_name().map(OsString::from).unwrap_or_default(),
            ..found(&path)?
        };
        Some((path, found))
    });
    found.collect()
}

fn found(path: &Path) -> Option<Found> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let identity = crate::platform::file::identity(path, &metadata).ok()?;
    Some(Found {
        name: OsString::new(),
        // A link or folder is nothing that the work has put there.
        size: if metadata.is_file() {
            metadata.len()
        } else {
            u64::MAX
        },
        file: (identity.drive, identity.number),
    })
}

/// The temporary files that are there, with the step that each belongs to.
fn temporaries(lot: &[Started]) -> impl Iterator<Item = (&Started, usize, &Path)> {
    let all = lot.iter().flat_map(|started| {
        let paths = started.temporary.iter().enumerate();
        paths.map(move |(index, path)| (started, index, path.as_path()))
    });
    all.filter(|(_, _, path)| fs::symlink_metadata(path).is_ok())
}

/// Deletes a temporary file, unless it can be the only copy. One that was
/// verified can be: after a power cut, the original can be gone and another photo
/// have its name. With `is_needed`, one that could be deleted stays.
fn settle_temporary(
    started: &Started,
    index: usize,
    temporary: &Path,
    is_needed: bool,
    tools: &Tools,
) -> Result<(), String> {
    let step = &started.begun.unit.steps[index];
    let photo = name(&step.from);
    let failed = |problem: Problem| format!("{}: {}", temporary.display(), problem.reason());
    let hook = |path: &Path| {
        let result = (tools.hook)(Moment::Step, path);
        result.map_err(|error| failed(Problem::new(error, &[path])))
    };
    let remove = || match disk::remove(temporary) {
        Err(error) if error.kind() != ErrorKind::NotFound || !is_gone(temporary) => {
            Err(failed(Problem::new(error, &[temporary])))
        }
        _ => Ok(()),
    };
    let is_file = |path: &Path| found(path).is_some_and(|file| file.size != u64::MAX);
    // The photo can have been rated since. Then this is only what its sidecar was.
    if step.role == Role::Sidecar
        && is_file(temporary)
        && found(&step.from).is_some_and(|source| source.size != 0 && source.size != u64::MAX)
    {
        hook(temporary)?;
        if !started.is_verified || are_photos_there(started, tools).map_err(failed)? {
            return remove();
        }
    }
    if found(&step.from).is_some_and(|source| source.size == step.size) {
        hook(temporary)?;
        if started.is_verified {
            match disk::compare(temporary, &step.from, &*tools.hook) {
                Ok(_) => {}
                Err(Problem::Different | Problem::Changed) => {
                    return Err(format!(
                        "{} is a complete copy of {photo}, but another file has that name now. \
                         Both were left there.",
                        temporary.display()
                    ));
                }
                Err(problem) => return Err(failed(problem)),
            }
        }
        return if is_needed { Ok(()) } else { remove() };
    }
    let is_ours = |copy: Found| {
        let number = started.begun.placed.get(index).copied().flatten();
        copy.size == step.size && (copy.size == 0 || number == Some(copy.file.1))
    };
    let is_whole = started.is_verified && found(temporary).is_some_and(is_ours);
    let to = step.to.as_deref().filter(|to| is_gone(to));
    let (true, true, Some(to)) = (is_whole, is_gone(&step.from), to) else {
        return Err(format!(
            "{photo} is missing or was changed. {} is what was copied of it{}. It was left \
             there.",
            temporary.display(),
            if is_whole { "" } else { ", maybe not all" }
        ));
    };
    // The drive kept that the original was deleted, and not the name of the copy.
    hook(temporary)?;
    let stamp = disk::stamp(temporary).map_err(|e| failed(Problem::new(e, &[temporary])))?;
    rename(temporary, to, &stamp, tools).map_err(failed)
}

/// Whether the originals of all photo files of a verified copy are still there,
/// and not other files with their names.
fn are_photos_there(started: &Started, tools: &Tools) -> Result<bool, Problem> {
    let steps = started.begun.unit.steps.iter().zip(&started.temporary);
    for (step, temporary) in steps.filter(|(step, _)| step.role == Role::Photo) {
        let mut copies = [Some(temporary), step.to.as_ref()].into_iter().flatten();
        let Some(copy) = copies.find(|copy| !is_gone(copy)) else {
            return Ok(false);
        };
        if is_gone(&step.from) {
            return Ok(false);
        }
        match disk::compare(copy, &step.from, &*tools.hook) {
            Ok(_) => {}
            Err(Problem::Different | Problem::Changed) => return Ok(false),
            Err(problem) => return Err(problem),
        }
    }
    Ok(true)
}

fn carry_out(
    started: &Started,
    repair: &Repair,
    known: &Places,
    tools: &Tools,
    taken_back: &mut Vec<Step>,
) -> Result<(), String> {
    let begun = &started.begun;
    let photo = photo_of(begun);
    let is_copy = !started.temporary.is_empty();
    let failed = |path: &Path, problem: Problem, left: usize| {
        format!(
            "{photo}: {} could not be put back: {}. {}",
            path.display(),
            problem.reason(),
            whereabouts(started, (left > 0 && !is_copy).then_some(left), known)
        )
    };
    match repair {
        Repair::Nothing => Ok(()),
        Repair::Unclear(places) => Err(unclear(started, places, known)),
        Repair::Back { claims, steps } => {
            // All copies were complete, so they can be the ones in use by now.
            let is_needless = |step: &Step| step.to.is_none();
            if started.known.is_some() && steps.iter().any(is_needless) {
                let ends = begun.unit.steps.iter();
                let ends = ends.flat_map(|step| [Some(step.from.clone()), step.to.clone()]);
                return Err(unclear(started, &ends.flatten().collect::<Vec<_>>(), known));
            }
            let was_alone = started.known.as_ref().is_some_and(|k| k.was_alone);
            let along = match check_sidecars(begun, steps, true, known) {
                Ok(()) => Vec::new(),
                Err(line) if !was_alone => return Err(line),
                Err(line) => new_sidecars(begun, claims, steps, known).ok_or(line)?,
            };
            // Half of the way back would part the files once more.
            if let Some(step) = blocked(claims, steps) {
                return Err(failed(&step.from, Problem::Exists, steps.len()));
            }
            for claim in claims {
                (tools.hook)(Moment::Step, claim)
                    .map_err(|e| failed(claim, Problem::new(e, &[claim]), steps.len()))?;
                // Something can have been written into it meanwhile.
                match found(claim) {
                    None => {}
                    Some(file) if file.size == 0 => disk::remove(claim)
                        .map_err(|e| failed(claim, Problem::new(e, &[claim]), steps.len()))?,
                    Some(_) => {
                        return Err(unclear(started, std::slice::from_ref(claim), known));
                    }
                }
            }
            for (number, step) in steps.iter().enumerate() {
                if let Some(line) = taken_since(begun, steps, number, &along) {
                    let left = (!is_copy).then_some(steps.len() - number);
                    return Err(format!(
                        "{photo}: {line} {}",
                        whereabouts(started, left, known)
                    ));
                }
                let mut result = Ok(());
                let mut moved = Vec::new();
                // First, so that no crash can part it from its photo unnoticed.
                for (_, sidecar) in along.iter().filter(|(photo, _)| *photo == step.from) {
                    result = result.and_then(|()| back(sidecar, tools));
                    if result.is_ok() {
                        moved.push(sidecar);
                    }
                }
                result = result.and_then(|()| back(step, tools));
                // Another app can have written one since `check_sidecars`. With
                // the photo back beside it, the next repair sees it there.
                let is_moved = result.is_ok() && step.role == Role::Photo;
                let new = step.to.as_ref().filter(|_| is_moved).and_then(|to| {
                    // Not those that have left their place: it is free, too.
                    let later = &steps[number + 1..];
                    let is_later = |a: &&(PathBuf, Step)| later.iter().any(|s| s.from == a.0);
                    let to_come = later
                        .iter()
                        .chain(along.iter().filter(is_later).map(|a| &a.1));
                    let brought = steps[..=number].iter().chain(moved.iter().copied());
                    let known = to_come.map(|step| &step.from);
                    let known = known.chain(brought.filter_map(|step| step.to.as_ref()));
                    let new = new_sidecars_at(&step.from, known.chain(&begun.unit.beside));
                    let new = new.into_iter().next()?;
                    let stamp = disk::stamp(to).map_err(|e| Problem::new(e, &[to]));
                    let is_back = stamp.and_then(|stamp| rename(to, &step.from, &stamp, tools));
                    Some((new, is_back))
                });
                // Only to a photo that is there again. Else they stay with it.
                let is_there = !matches!(new, Some((_, Err(_))));
                let mut parted = Vec::new();
                if (result.is_err() || new.is_some()) && is_there {
                    for (sidecar, to) in moved.iter().filter_map(|s| Some((s, s.to.as_ref()?))) {
                        let stamp = disk::stamp(to).map_err(|e| Problem::new(e, &[to]));
                        let is_back = stamp.and_then(|s| rename(to, &sidecar.from, &s, tools));
                        if is_back.is_err() {
                            parted.push(format!(
                                " {} is now at {}.",
                                name(&sidecar.from),
                                to.display()
                            ));
                        }
                    }
                }
                let left = steps.len() - number;
                match (result, new) {
                    (Err(problem), _) => {
                        let line = failed(&step.from, problem, left);
                        return Err(line + &parted.concat());
                    }
                    (Ok(()), Some((new, is_back))) => {
                        // If even that failed, the files are looked for.
                        let left = (is_back.is_ok() && !is_copy).then_some(left);
                        // Only with the photo beside it again it is certain whose it is.
                        let back = is_back.is_ok().then_some(&steps[number..]);
                        let way_out = back.and_then(|back| way_out_of(&new, &step.from, back));
                        return Err(format!(
                            "{photo}: {} was written while the photo beside it was put back, so \
                             that was stopped. {}{}{}",
                            new.display(),
                            way_out.map_or(String::new(), |way_out| way_out + " "),
                            whereabouts(started, left, known),
                            parted.concat()
                        ));
                    }
                    (Ok(()), None) => {}
                }
                if step.role != Role::Sidecar {
                    taken_back.push(step.clone());
                }
            }
            Ok(())
        }
        Repair::InBothPlaces { to_compare } => {
            check_sidecars(begun, &[], false, known)?;
            finish_move(&photo, to_compare, tools)
                .map_err(|line| format!("{line} {}", whereabouts(started, None, known)))?;
            let photos = begun.unit.steps.iter();
            taken_back.extend(photos.filter(|step| step.role != Role::Sidecar).cloned());
            Ok(())
        }
    }
}

/// Looks at the name that the photo of step `number` is about to get again. If a
/// sidecar is there that the work has not put there or left there, another app
/// wrote it for the photo that had the name until a moment ago. Returns what to
/// tell then: the photo must not take the name.
fn taken_since(
    begun: &Begun,
    steps: &[Step],
    number: usize,
    along: &[(PathBuf, Step)],
) -> Option<String> {
    let step = &steps[number];
    let to = step.to.as_ref().filter(|_| step.role == Role::Photo)?;
    let (done, later) = steps.split_at(number);
    let is_later = |a: &&(PathBuf, Step)| later.iter().any(|s| s.from == a.0);
    let to_come = later
        .iter()
        .chain(along.iter().filter(is_later).map(|a| &a.1));
    let is_done = |a: &&(PathBuf, Step)| !is_later(a);
    let brought = done
        .iter()
        .chain(along.iter().filter(is_done).map(|a| &a.1));
    // What the work never moved is not brought back, and is where it was.
    let is_moved = |from: &&PathBuf| steps.iter().any(|s| s.to.as_ref() == Some(*from));
    let stayed = begun.unit.steps.iter().map(|s| &s.from);
    let stayed = stayed.filter(|from| !is_moved(from));
    let there = to_come.map(|step| &step.from);
    let there = there.chain(brought.filter_map(|step| step.to.as_ref()));
    let there = there.chain(stayed).chain(&begun.unit.beside);
    // Nor is it new to the photo if a file of it that stays has that name for its
    // sidecar, as the RAW of a JPEG: then it was written for this photo.
    let photos = begun.unit.steps.iter().filter(|s| s.role == Role::Photo);
    let places = photos
        .flat_map(|s| [Some(&s.from), s.to.as_ref()])
        .flatten();
    let stays: Vec<&PathBuf> = places
        .filter(|place| !later.iter().any(|s| s.from == **place))
        .filter(|place| fs::symlink_metadata(place).is_ok())
        .collect();
    let is_own = |new: &PathBuf| {
        let mut names = stays.iter().flat_map(|place| sidecar_names(place));
        names.any(|name| key(&name) == key(new))
    };
    let mut new = new_sidecars_at(to, there).into_iter();
    let new = new.find(|new| !is_own(new))?;
    // The photo that has left this name in this repair, and where it is now.
    let mut owner: Option<&Path> = None;
    for step in done.iter().filter(|step| step.role == Role::Photo) {
        if step.from == *to || owner.is_some_and(|now| step.from == now) {
            owner = step.to.as_deref();
        }
    }
    let fitting = owner.and_then(|now| Some((now, sidecar_beside(&new, to, now)?)));
    let what = match fitting {
        Some((now, fitting)) => format!(
            "It is for the photo that is now {}. {}",
            name(now),
            put_back_as(Some(&name(&fitting)))
        ),
        None => "Whose it is, is not certain. Move it away, choose Repair, and put it back \
                 beside its photo when that is done."
            .to_owned(),
    };
    Some(format!(
        "{} was written while the files were put back, so {} did not get its name again. {what}",
        new.display(),
        name(to)
    ))
}

/// The first of `steps` that would find its name taken.
fn blocked<'a>(claims: &[PathBuf], steps: &'a [Step]) -> Option<&'a Step> {
    // Two spellings are one name on most drives. Where they are not, the move
    // itself still refuses a name that is taken.
    let mut free: HashSet<PathBuf> = claims.iter().map(|claim| key(claim)).collect();
    steps.iter().find(|step| {
        let is_taken = step.to.as_ref().is_some_and(|to| {
            // Not by itself, under another spelling.
            let there = found(to).filter(|_| !free.contains(&key(to)));
            there.is_some_and(|there| found(&step.from).is_none_or(|own| own.file != there.file))
        });
        free.insert(key(&step.from));
        is_taken
    })
}

/// The moves that take new sidecars along with the photos that `steps` take back,
/// each with the place of its photo. `None` if one can be that of another photo,
/// its name is taken, or its photo goes back in more than one step: after a crash
/// between them, nobody could tell whose it is.
fn new_sidecars(
    begun: &Begun,
    claims: &[PathBuf],
    steps: &[Step],
    known: &Places,
) -> Option<Vec<(PathBuf, Step)>> {
    let is_there = |path: &Path| fs::symlink_metadata(path).is_ok();
    // Where the photo file at `path` is after all steps, and after how many.
    let end = |path: &Path| {
        let mut end = (path.to_owned(), 0);
        for step in steps.iter().filter(|step| step.role == Role::Photo) {
            if let Some(to) = step.to.as_ref().filter(|_| step.from == end.0) {
                end = (to.clone(), end.1 + 1);
            }
        }
        end
    };
    let photos = begun.unit.steps.iter().filter(|s| s.role == Role::Photo);
    let places = photos.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
    let places = places
        .flatten()
        .filter(|place| !is_in_trash(place) && !claims.contains(place) && is_there(place));
    let places: HashSet<&PathBuf> = places.collect();
    let mut found: Vec<(PathBuf, Step)> = Vec::new();
    for &photo in &places {
        let (last, count) = end(photo);
        let names = sidecar_names(photo).into_iter().zip(sidecar_names(&last));
        for (number, (from, to)) in names.enumerate() {
            let is_known =
                known.contains_key(&key(&from)) || found.iter().any(|f| f.1.from == from);
            if is_known || !is_there(&from) {
                continue;
            }
            // Only the first name says nothing about the file type. All that it
            // can belong to have to stay together.
            let is_shared = number == 0
                && places.iter().any(|other| {
                    let [name, _] = sidecar_names(other);
                    key(&name) == key(&from) && sidecar_names(&end(other).0)[0] != to
                });
            if is_shared || count > 1 {
                return None;
            }
            if count == 0 {
                continue;
            }
            if is_there(&to) || number == 0 && !is_only(begun, &from, &to) {
                return None;
            }
            let step = Step {
                from,
                to: Some(to),
                role: Role::Sidecar,
                size: 0,
            };
            found.push((photo.clone(), step));
        }
    }
    Some(found)
}

/// Whether no other file at the two places of a sidecar is named like it.
fn is_only(begun: &Begun, from: &Path, to: &Path) -> bool {
    let steps = begun.unit.steps.iter();
    let own = steps.flat_map(|step| [Some(step.from.as_path()), step.to.as_deref()]);
    let own: HashSet<PathBuf> = own.flatten().chain([from, to]).map(key).collect();
    let stem = |path: &Path| file_name_key(Path::new(path.file_stem().unwrap_or_default()));
    [from, to].into_iter().all(|sidecar| {
        let Ok(entries) = fs::read_dir(folder(sidecar)) else {
            return false;
        };
        entries.into_iter().all(|entry| {
            entry.is_ok_and(|entry| {
                let path = entry.path();
                stem(&path) != stem(sidecar) || own.contains(&key(&path))
            })
        })
    })
}

fn back(step: &Step, tools: &Tools) -> Result<(), Problem> {
    let from_failed = |error| Problem::new(error, &[&step.from]);
    (tools.hook)(Moment::Step, &step.from).map_err(from_failed)?;
    match &step.to {
        Some(to) => {
            let stamp = disk::stamp(&step.from).map_err(from_failed)?;
            rename(&step.from, to, &stamp, tools)
        }
        // A needless copy, whose original is there: nothing is lost if the
        // system deletes it instead.
        None => match (tools.trash)(&step.from) {
            Err(_) if !is_gone(&step.from) => Err(Problem::Locked),
            _ => Ok(()),
        },
    }
}

/// All files are at the new place, and these are at the old one, too.
fn finish_move(photo: &str, steps: &[Step], tools: &Tools) -> Result<(), String> {
    let hook = &*tools.hook;
    let both = steps
        .iter()
        .filter_map(|s| Some((s.from.as_path(), s.to.as_deref()?)));
    let both: Vec<(&Path, &Path)> = both.collect();
    let told = |problem: Problem| {
        let places = both.iter().flat_map(|(a, b)| [a, b]);
        let places: Vec<String> = places.map(|p| p.display().to_string()).collect();
        format!(
            "{photo} was copied, but the original is still there: {}. Both were left: {}.",
            problem.reason(),
            places.join(", ")
        )
    };
    let mut placed = Vec::new();
    for (from, to) in &both {
        placed.push(disk::compare(from, to, hook).map_err(told)?);
    }
    let sources: Vec<&Path> = both.iter().map(|(from, _)| *from).collect();
    remove_sources(&sources, &placed, &mut 0).map_err(told)
}
