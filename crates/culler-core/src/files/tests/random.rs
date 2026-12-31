//! Carries out random plans on a disk made up in memory, lets units fail, cuts
//! the work off at every point, and has others write files before it is undone.
//!
//! What may happen is not judged by the rules of the code under test, but by what
//! a scan ties to each photo, and by the contents of all files.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::*;

const ROUNDS: u64 = 250;
const SOURCES: [&str; 2] = ["/d/x", "/d/y"];
const TARGET: &str = "/d/t";
const TRASH: &str = "/bin";
const PHOTOS: [&str; 7] = ["CR3", "dng", "JPG", "jpg", "heic", "psd", "PNG"];

/// Xorshift: the same numbers in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % end as u64).unwrap()
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

#[derive(Clone)]
struct File {
    path: PathBuf,
    content: String,
    number: u64,
    /// Counts up like the file numbers.
    written: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Drive {
    Apfs,
    /// A name has to be claimed, and accents are listed decomposed.
    ExFat,
    /// The other two do not tell names apart by case or accent form.
    CaseSensitive,
}

#[derive(Clone)]
struct MadeUpDisk {
    drive: Drive,
    // Shared, because every try works on a copy of the disk.
    files: BTreeMap<Rc<str>, Rc<File>>,
    last_number: Cell<u64>,
    /// The sidecars, by content, that may come to belong to another photo.
    loose: Rc<BTreeSet<String>>,
}

impl MadeUpDisk {
    fn new(drive: Drive) -> Self {
        Self {
            drive,
            files: BTreeMap::new(),
            last_number: Cell::new(0),
            loose: Rc::default(),
        }
    }

    fn number(&self) -> u64 {
        self.last_number.set(self.last_number.get() + 1);
        self.last_number.get()
    }

    fn key(&self, path: &Path) -> String {
        let name = path.to_str().unwrap();
        if self.drive == Drive::CaseSensitive {
            return name.to_owned();
        }
        if name.is_ascii() {
            return name.to_ascii_lowercase();
        }
        name.nfc().collect::<String>().to_lowercase()
    }

    /// Creates a file, but never over another.
    fn create(&mut self, path: &Path, content: String) {
        let number = self.number();
        self.create_as(path, content, number);
    }

    fn create_as(&mut self, path: &Path, content: String, number: u64) {
        self.put(
            path,
            File {
                path: path.to_owned(),
                content,
                number,
                written: number,
            },
        );
    }

    fn put(&mut self, path: &Path, mut file: File) {
        let name = path.to_str().unwrap();
        file.path = if self.drive == Drive::ExFat {
            name.nfd().collect::<String>().into()
        } else {
            path.to_owned()
        };
        let old = self.files.insert(self.key(path).into(), Rc::new(file));
        assert!(old.is_none(), "{path:?} was overwritten");
    }

    fn remove(&mut self, path: &Path) -> File {
        let file = self.files.remove(self.key(path).as_str());
        let file = file.unwrap_or_else(|| panic!("{path:?} is not there"));
        Rc::unwrap_or_clone(file)
    }

    fn find(&self, path: &Path) -> Option<Found> {
        let file = self.files.get(self.key(path).as_str())?;
        // An empty file on exFAT has no number that lasts.
        let is_made_up = self.drive == Drive::ExFat && file.content.is_empty();
        Some(Found {
            name: file.path.file_name().unwrap().to_owned(),
            size: file.content.len() as u64,
            file: (
                1,
                if is_made_up {
                    self.number()
                } else {
                    file.number
                },
            ),
        })
    }

    fn stamp(&self, path: &Path) -> Stamp {
        let found = self.find(path).unwrap();
        let written = self.files[self.key(path).as_str()].written;
        Stamp {
            size: found.size,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(written),
            number: found.file.1,
        }
    }

    fn content(&self, path: &Path) -> &str {
        &self.files[self.key(path).as_str()].content
    }

    /// What the app finds in these folders.
    fn entries(&self, folders: &[&str]) -> Vec<Entry> {
        let files = self.list(folders).into_iter();
        files
            .map(|(path, _)| {
                let Stamp {
                    size,
                    modified,
                    number,
                } = self.stamp(&path);
                Entry {
                    path,
                    size,
                    modified,
                    file: (1, number),
                    is_link: false,
                }
            })
            .collect()
    }

    fn must_claim(&self, from: &Path, to: &Path) -> bool {
        self.drive == Drive::ExFat && self.key(from) != self.key(to)
    }

    fn rename(&mut self, from: &Path, to: &Path) {
        let file = self.remove(from);
        self.put(to, file);
    }

    fn trash(&mut self, path: &Path) -> PathBuf {
        let place = format!("{TRASH}/{} {}", self.number(), name_of(path));
        self.rename(path, Path::new(&place));
        place.into()
    }

    fn list(&self, folders: &[&str]) -> Vec<(PathBuf, String)> {
        let files = self.files.values();
        files
            .filter(|f| {
                folders
                    .iter()
                    .any(|d| f.path.parent() == Some(Path::new(d)))
            })
            .map(|f| (f.path.clone(), f.content.clone()))
            .collect()
    }

    fn all(&self) -> Vec<(PathBuf, String)> {
        self.list(&[SOURCES[0], SOURCES[1], TARGET])
    }

    /// Whether the folders, all but the Trash, are the same.
    fn is_like(&self, other: &Self) -> bool {
        let folders = |disk: &Self| {
            let files = disk.files.iter().filter(|(key, _)| key.starts_with("/d"));
            files.map(|(_, f)| Rc::clone(f)).collect::<Vec<_>>()
        };
        let (a, b) = (folders(self), folders(other));
        let mut pairs = a.iter().zip(&b);
        a.len() == b.len()
            && pairs.all(|(a, b)| Rc::ptr_eq(a, b) || (a.path == b.path && a.content == b.content))
    }

    /// Everything, wherever it is.
    fn contents(&self) -> BTreeSet<&str> {
        self.files.values().map(|f| f.content.as_str()).collect()
    }
}

/// The single changes that make up a unit. A copy across drives removes the
/// sources once all copies are there.
fn count(unit: &Unit, work: Work) -> usize {
    match work {
        Work::CopyThenRemove => 2 * unit.steps.len(),
        _ => unit.steps.len(),
    }
}

/// Whether the change starts by claiming a name.
fn claim<'a>(disk: &MadeUpDisk, unit: &'a Unit, index: usize) -> Option<&'a Path> {
    let step = unit.steps.get(index)?;
    let to = step.to.as_deref()?;
    disk.must_claim(&step.from, to).then_some(to)
}

/// Says which file number a copy will have, before it has its name.
fn note(disk: &MadeUpDisk, begun: &mut Begun, work: Work, index: usize) {
    let count = begun.unit.steps.len();
    if matches!(work, Work::Copy | Work::CopyThenRemove) && index < count {
        begun.placed[index] = Some(disk.number());
    }
}

fn change(disk: &mut MadeUpDisk, begun: &mut Begun, work: Work, index: usize) {
    let count = begun.unit.steps.len();
    let step = &mut begun.unit.steps[index % count];
    match work {
        Work::Move | Work::Rename => disk.rename(&step.from, step.to.as_ref().unwrap()),
        Work::Trash => step.to = Some(disk.trash(&step.from)),
        Work::Copy | Work::CopyThenRemove if index < count => {
            let content = disk.content(&step.from).to_owned();
            let number = begun.placed[index].unwrap();
            disk.create_as(step.to.as_ref().unwrap(), content, number);
        }
        Work::CopyThenRemove => {
            disk.remove(&step.from);
        }
        _ => unreachable!(),
    }
}

/// Takes back a single change of a unit that failed.
fn change_back(disk: &mut MadeUpDisk, unit: &Unit, work: Work, index: usize) {
    let step = &unit.steps[index];
    let to = step.to.as_ref().unwrap();
    match work {
        Work::Copy | Work::CopyThenRemove => {
            disk.trash(to);
        }
        _ => disk.rename(to, &step.from),
    }
}

/// Carries out a repair up to `end` changes, with a claim for the next one if
/// `with_claim`. Says whether anything was left to do.
fn repair_until(disk: &mut MadeUpDisk, repair: &Repair, end: usize, with_claim: bool) -> bool {
    let Repair::Back { claims, steps } = repair else {
        return false;
    };
    for (index, path) in claims.iter().enumerate() {
        if index == end {
            return true;
        }
        assert_eq!(disk.remove(path).content, "", "{path:?} is no claim");
    }
    for (index, step) in (claims.len()..).zip(steps) {
        if index == end {
            if let Some(to) = &step.to
                && with_claim
                && disk.must_claim(&step.from, to)
            {
                disk.create(to, String::new());
            }
            return true;
        }
        match &step.to {
            Some(to) => disk.rename(&step.from, to),
            None => {
                disk.trash(&step.from);
            }
        }
    }
    false
}

/// Repairs after the unit at `at` was cut off, also when the repair itself is cut
/// off: at every point if that takes little, else at a few. All other units must
/// be left as they are. `earlier` is as for `check_photos`.
fn check_repair(
    disk: &MadeUpDisk,
    lot: &[Begun],
    at: usize,
    work: Work,
    [start, earlier]: [&MadeUpDisk; 2],
    context: &str,
) {
    let unit = &lot[at].unit;
    let judged = |disk: &MadeUpDisk| {
        let mut found = repair(lot, work, |path| disk.find(path));
        assert_eq!(found.len(), lot.len());
        let one = found.remove(at);
        let others = lot.iter().filter(|b| b.index != at);
        for (other, found) in others.zip(&found) {
            assert!(
                *found == Repair::Nothing,
                "{} while at {at}: {found:?}\n{context}\n{lot:?}\n{:?}",
                other.index,
                disk.all()
            );
        }
        one
    };
    let is_right = |disk: &MadeUpDisk, found: &Repair| {
        if matches!(found, Repair::Unclear(_)) && has_doubtful_file(disk, &lot[at], work) {
            return;
        }
        let targets = unit.steps.iter().all(|step| {
            let source = start.content(&step.from);
            let to = step.to.as_deref().map(|to| disk.key(to));
            let copy = to.and_then(|to| disk.files.get(to.as_str()));
            copy.is_some_and(|c| c.content == *source)
        });
        let is_whole = match found {
            Repair::InBothPlaces { to_compare } => {
                let left = unit.steps.iter().filter(|s| disk.find(&s.from).is_some());
                work == Work::CopyThenRemove && targets && left.eq(to_compare)
            }
            Repair::Unclear(_) => false,
            Repair::Nothing if !disk.is_like(start) => {
                // A ring ends on names that it began with.
                let mut end = start.clone();
                let mut begun = lot[at].clone();
                for index in 0..count(unit, work) {
                    note(&end, &mut begun, work, index);
                    change(&mut end, &mut begun, work, index);
                }
                disk.is_like(&end)
            }
            _ => disk.is_like(start) || (is_claim_only(found) && targets),
        };
        let is_judged = is_whole && work != Work::CopyThenRemove;
        if is_judged && !disk.is_like(start) {
            // Also by what a scan makes of it.
            check_photos(start, earlier, disk, false, context);
        }
        assert!(is_whole, "{found:?}\n{context}\n{unit:?}\n{:?}", disk.all());
        assert!(disk.contents() == start.contents(), "{context}");
    };
    let found = judged(disk);
    let is_long = matches!(&found, Repair::Back { steps, .. } if steps.len() > 6);
    for end in (0..).step_by(if is_long { 5 } else { 1 }) {
        let mut is_cut_off = false;
        for with_claim in [false, true] {
            let mut disk = disk.clone();
            is_cut_off = repair_until(&mut disk, &found, end, with_claim);
            if is_cut_off {
                let again = judged(&disk);
                repair_until(&mut disk, &again, usize::MAX, false);
                is_right(&disk, &again);
            } else {
                is_right(&disk, &found);
            }
        }
        if !is_cut_off {
            break;
        }
    }
}

/// Whether an empty file of the unit can be taken for a claim, or for the file of
/// somebody else.
fn has_doubtful_file(disk: &MadeUpDisk, begun: &Begun, work: Work) -> bool {
    let is_copy = matches!(work, Work::Copy | Work::CopyThenRemove);
    let steps = begun.unit.steps.iter().enumerate();
    steps.filter(|(_, step)| step.size == 0).any(|(i, step)| {
        let is_empty = |f: &Found| f.size == 0;
        let to = step.to.as_deref().and_then(|to| disk.find(to));
        to.filter(is_empty).is_some_and(|to| {
            if is_copy {
                begun.placed[i].is_some_and(|number| number != to.file.1)
            } else {
                disk.find(&step.from).is_some_and(|from| is_empty(&from))
            }
        })
    })
}

fn is_claim_only(repair: &Repair) -> bool {
    matches!(repair, Repair::Back { steps, .. } if steps.is_empty())
}

/// What a scan ties to a photo, by content, and the group made from it.
struct Shown {
    path: PathBuf,
    photo: String,
    pair: Vec<String>,
    sidecar: Option<String>,
    group: Option<(Vec<String>, Vec<String>)>,
}

fn photos(disk: &MadeUpDisk) -> Vec<Shown> {
    let files = disk.all();
    let photos = scanned(&files);
    let content = |path: &Path| disk.content(path).to_owned();
    let groups = groups(&photos, &entries(&files));
    let found = photos.iter().zip(groups).map(|(photo, group)| Shown {
        path: photo.primary.clone(),
        photo: content(&photo.primary),
        pair: photo.paired.iter().map(|p| content(p)).collect(),
        sidecar: photo.sidecar.exists.then(|| content(&photo.sidecar.path)),
        group: group.ok().map(|group| {
            let members = group.members.iter().map(|m| content(&m.path)).collect();
            (members, group.left.iter().map(|p| content(p)).collect())
        }),
    });
    found.collect()
}

/// A scan ties the same files to every photo as before, moved or not. Only of
/// companions such as `A.acr` it can depend on the other photos whose they are:
/// while a plan is half done, the last photo there has them.
/// `earlier` has the photos that were in the Trash before.
fn check_photos(
    before: &MadeUpDisk,
    earlier: &MadeUpDisk,
    disk: &MadeUpDisk,
    with_companions: bool,
    context: &str,
) {
    let now = photos(disk);
    let old = photos(before);
    let earlier = photos(earlier);
    let trash: Vec<String> = disk.list(&[TRASH]).into_iter().map(|(_, c)| c).collect();
    let is_loose = |content: &String| disk.loose.contains(content);
    let firm = |shown: &Shown| shown.sidecar.clone().filter(|s| !is_loose(s));
    // The files of a pair are in the same places, even if a stranger came.
    let places = |disk: &MadeUpDisk, content: &str| -> BTreeSet<PathBuf> {
        let files = disk.all();
        let files = files.into_iter().filter(|(_, c)| c == content);
        files.map(|(p, _)| p.with_file_name("")).collect()
    };
    for photo in &earlier {
        for partner in &photo.pair {
            if places(before, &photo.photo) == places(before, partner) {
                assert_eq!(
                    places(disk, &photo.photo),
                    places(disk, partner),
                    "{partner} was parted from {}\n{context}\n{:?}",
                    photo.photo,
                    disk.all()
                );
            }
        }
    }
    for old in &old {
        if with_companions && now.iter().all(|new| new.photo != old.photo) {
            let group = old.group.as_ref();
            assert!(
                group.is_some_and(|(members, _)| members.iter().all(|m| trash.contains(m))),
                "gone: {}\n{context}\n{:?}",
                old.photo,
                disk.all()
            );
        }
    }
    for new in &now {
        // A copy can have got another sidecar than the original.
        let mut same: Vec<&Shown> = old.iter().filter(|o| o.photo == new.photo).collect();
        if same.is_empty() {
            same.extend(earlier.iter().filter(|o| o.photo == new.photo));
        }
        if let Some(index) = same.iter().position(|o| o.path == new.path) {
            same = vec![same[index]];
        }
        let is_same = |old: &&Shown| {
            let has_all = old.group.as_ref().is_none_or(|(members, _)| {
                let known = new.group.as_ref();
                let is_known = |m: &String| {
                    is_loose(m)
                        || known.is_some_and(|(now, left)| now.contains(m) || left.contains(m))
                };
                members.iter().all(is_known)
            });
            old.pair == new.pair && firm(old) == firm(new) && (has_all || !with_companions)
        };
        assert!(
            same.iter().any(is_same),
            "{}: {:?} {:?} {:?}, was {:?}\n{context}\n{:?}",
            new.photo,
            new.sidecar,
            new.pair,
            new.group,
            same.iter()
                .map(|o| (&o.sidecar, &o.pair, &o.group))
                .collect::<Vec<_>>(),
            disk.all()
        );
    }
}

/// A RAW that came back with a sidecar called `NAME.xmp`, and had one before the
/// work, still has it by that name, unless it would then be another photo's.
/// Returns how many had to have it.
fn check_short_names(
    before: &MadeUpDisk,
    middle: &MadeUpDisk,
    disk: &MadeUpDisk,
    undo: &FilePlan,
    context: &str,
) -> usize {
    let owned = |disk: &MadeUpDisk| -> HashMap<PathBuf, PathBuf> {
        let photos = scanned(&disk.all()).into_iter();
        let owned = photos.filter(|p| p.sidecar.exists);
        owned.map(|p| (p.primary, p.sidecar.path)).collect()
    };
    let (before, middle, now) = (owned(before), owned(middle), owned(disk));
    let mut count = 0;
    for step in undo.units.iter().flat_map(|u| &u.steps) {
        let Some(to) = &step.to else { continue };
        let is_short = |photo: &Path, sidecar: Option<&PathBuf>| {
            sidecar.is_some_and(|s| fold(stem_of(name_of(s))) == fold(stem_of(name_of(photo))))
        };
        if kind_of(to) != Some(crate::FileKind::Raw)
            || !is_short(to, before.get(to))
            || !is_short(&step.from, middle.get(&step.from))
        {
            continue;
        }
        count += 1;
        let Some(long) = now.get(to).filter(|s| !is_short(to, Some(s))) else {
            continue;
        };
        let short = &before[to];
        if disk.find(short).is_some() {
            continue;
        }
        let mut other = disk.clone();
        other.rename(long, short);
        let mut expected = now.clone();
        expected.insert(to.clone(), short.clone());
        assert!(
            owned(&other) != expected,
            "{long:?} could be {short:?}\n{context}\n{undo:?}\n{:?}",
            disk.all()
        );
    }
    count
}

/// By content, each sidecar in use and the photo that a scan gives it to. Empty
/// ones cannot be told apart.
fn owners(disk: &MadeUpDisk) -> BTreeMap<String, String> {
    let owned = photos(disk).into_iter();
    let owned = owned.filter_map(|p| Some((p.sidecar?, p.photo)));
    owned.filter(|(sidecar, _)| !sidecar.is_empty()).collect()
}

/// The sidecars that `undo` does not promise to leave with their photo, if other
/// programs wrote some: those that it does not move, those of nobody, and those
/// that it names after a photo alone although they were not read.
fn loose(middle: &MadeUpDisk, undo: &FilePlan, is_read: bool) -> BTreeSet<String> {
    let owners = owners(middle);
    let files = middle.all().into_iter();
    let sidecars = files.filter(|(p, _)| has_extension(name_of(p), &["xmp"]));
    let loose = sidecars.filter(|(path, content)| {
        // In a ring it can have stepped aside first.
        let steps = undo.units.iter().flat_map(|u| &u.steps);
        let end = steps.fold(path, |at, step| match &step.to {
            Some(to) if step.from == *at => to,
            _ => at,
        });
        let is_long = is_photo(stem_of(name_of(end)));
        !owners.contains_key(content) || end == path || (!is_read && is_long)
    });
    loose.map(|(_, content)| content).collect()
}

/// Every sidecar that `undo` moved is still that of the same photo: the one it had
/// just before, or before the work if it was in the Trash. Returns how many.
fn check_owners(
    before: &MadeUpDisk,
    middle: &MadeUpDisk,
    disk: &MadeUpDisk,
    undo: &FilePlan,
    context: &str,
) -> usize {
    let (before, now) = (owners(before), owners(disk));
    let old = owners(middle);
    let mut count = 0;
    for step in undo.units.iter().flat_map(|u| &u.steps) {
        let Some(to) = step.to.as_ref().filter(|_| step.role == Role::Sidecar) else {
            continue;
        };
        let Some(content) = disk.find(to).map(|_| disk.content(to)) else {
            continue;
        };
        let was = if step.from.starts_with(TRASH) {
            before.get(content)
        } else {
            old.get(content)
        };
        if was.is_some() && !disk.loose.contains(content) {
            count += 1;
            assert_eq!(
                now.get(content),
                was,
                "the owner of {to:?}\n{context}\n{undo:?}\n{:?}",
                disk.all()
            );
        }
    }
    count
}

/// Carries out `plan`, trying out before each change what a crash would do. With
/// `fails`, some units fail and are put back. Returns what was done and how many
/// units were not.
fn carry_out(
    disk: &mut MadeUpDisk,
    plan: &FilePlan,
    random: &mut Random,
    fails: bool,
    earlier: &MadeUpDisk,
    context: &str,
) -> (Vec<Done>, usize) {
    let context = &format!("{context}\n{plan:?}");
    let work = plan.work;
    let before = disk.clone();
    let mut done = Vec::new();
    let mut finished = Vec::new();
    let units = plan.units.iter().enumerate();
    let mut lot: Vec<Begun> = units
        .map(|(index, unit)| Begun {
            index,
            unit: unit.clone(),
            placed: vec![None; unit.steps.len()],
        })
        .collect();
    for at in 0..lot.len() {
        assert!(lot[at].unit.needs.iter().all(|&need| need < at));
        if !lot[at].unit.can_start(&finished) {
            finished.push(false);
            continue;
        }
        let start = disk.clone();
        let count = count(&lot[at].unit, work);
        // Once the first source is removed, a copy is not put back.
        let end = count.min(lot[at].unit.steps.len());
        let failing = (fails && random.one_in(4)).then(|| random.below(end));
        for index in 0..=count {
            check_repair(disk, &lot, at, work, [&start, earlier], context);
            if failing == Some(index) {
                break;
            }
            note(disk, &mut lot[at], work, index);
            if let Some(path) = claim(disk, &lot[at].unit, index) {
                let mut disk = disk.clone();
                disk.create(path, String::new());
                check_repair(&disk, &lot, at, work, [&start, earlier], context);
            }
            if index < count {
                change(disk, &mut lot[at], work, index);
            }
        }
        if let Some(index) = failing {
            for index in (0..index).rev() {
                change_back(disk, &lot[at].unit, work, index);
                check_repair(disk, &lot, at, work, [&start, earlier], context);
            }
            assert!(disk.is_like(&start), "{context}");
        }
        finished.push(failing.is_none());
        check_photos(&before, earlier, disk, true, context);
        if failing.is_none() {
            let unit = lot[at].unit.clone();
            let mut stamps: Vec<Stamp> = Vec::new();
            for (index, step) in unit.steps.iter().enumerate() {
                // A ring puts some files at two places, one after the other.
                let mut last = step.to.as_ref().unwrap();
                for later in &unit.steps[index + 1..] {
                    if later.from == *last {
                        last = later.to.as_ref().unwrap();
                    }
                }
                stamps.push(disk.stamp(last));
            }
            done.push(Done { unit, stamps });
        }
    }
    (done, finished.iter().filter(|f| !**f).count())
}

/// The folder and the name up to the first dot: what all files of a photo, and
/// all that could be mistaken for one, have in common.
fn word(path: &Path) -> (PathBuf, String) {
    let name = name_of(path).nfc().collect::<String>().to_lowercase();
    let word = name.split('.').next().unwrap_or_default();
    (path.parent().unwrap().to_owned(), word.to_owned())
}

/// Lets others write, replace and remove files, mostly near those in `done`.
/// Returns the words of the files, and whether other programs wrote sidecars.
fn meddle(
    disk: &mut MadeUpDisk,
    random: &mut Random,
    done: &[Done],
) -> (BTreeSet<(PathBuf, String)>, bool) {
    const NEW: [&str; 10] = [
        "xmp", "xmp", "CR3.xmp", "jpg.xmp", "acr", "CR3", "JPG", "dng", "psd", "CR3.dop",
    ];
    let mut words = BTreeSet::new();
    let is_foreign = random.one_in(2);
    // Other programs name no file type, or an empty one, or that of any photo.
    let foreign = |random: &mut Random, count: u64| match random.below(4) {
        0 | 1 => format!("{UNCLAIMED}<!--{count}-->"),
        2 => sidecar(count as usize, ""),
        _ => sidecar(count as usize, random.pick(&PHOTOS)),
    };
    // What people do most after the work: rate the photos.
    for step in done.iter().flat_map(|d| &d.unit.steps) {
        let path = step.to.as_deref().unwrap();
        if path.starts_with(TRASH) {
            continue;
        }
        let count = 500 + disk.number();
        if is_foreign && step.role == Role::Photo && random.one_in(2) {
            let path = path.with_extension("xmp");
            if disk.find(&path).is_some() {
                disk.remove(&path);
            }
            disk.create(&path, foreign(random, count));
            words.insert(word(&path));
        } else if step.role == Role::Sidecar && disk.find(path).is_some() && random.one_in(3) {
            let content = disk.remove(path).content.clone();
            disk.create(path, format!("{content}<!--{count}-->"));
            words.insert(word(path));
        }
    }
    for _ in 0..random.below(if is_foreign { 2 } else { 4 }) {
        let count = 500 + disk.number();
        let files = disk.all();
        if files.is_empty() {
            break;
        }
        let (path, content) = random.pick(&files).clone();
        match random.below(7) {
            0..4 => {
                let steps = done.iter().flat_map(|d| &d.unit.steps);
                let places: Vec<&Path> = steps
                    .flat_map(|s| [Some(s.from.as_path()), s.to.as_deref()])
                    .flatten()
                    .filter(|p| !p.starts_with(TRASH))
                    .collect();
                let near = if places.is_empty() {
                    &path
                } else {
                    *random.pick(&places)
                };
                let base = stem_of(name_of(near));
                let new = near.with_file_name(format!("{base}.{}", random.pick(&NEW)));
                if disk.find(&new).is_some() {
                    continue;
                }
                let content = if !has_extension(name_of(&new), &["xmp"]) {
                    // As long as those of other photos.
                    format!("{count}")
                } else if is_foreign {
                    foreign(random, count)
                } else if random.one_in(3) {
                    format!("{UNCLAIMED}<!--{count}-->")
                } else {
                    let extension = near.extension().and_then(|e| e.to_str()).unwrap();
                    sidecar(count as usize, extension)
                };
                disk.create(&new, content);
                words.insert(word(&new));
            }
            // A rating.
            4 if has_extension(name_of(&path), &["xmp"]) && !content.is_empty() => {
                disk.remove(&path);
                disk.create(&path, format!("{content}<!--{count}-->"));
                words.insert(word(&path));
            }
            // Another file of the same name and size.
            5 if !has_extension(name_of(&path), &["xmp"]) => {
                disk.remove(&path);
                disk.create(&path, format!("{count}{}", &content[3..]));
                words.insert(word(&path));
            }
            6 => {
                disk.remove(&path);
                words.insert(word(&path));
            }
            _ => {}
        }
    }
    (words, is_foreign)
}

/// With `is_small`, it has few photos, most with the same base name but for letter
/// case.
fn random_disk(random: &mut Random, drive: Drive, is_small: bool) -> MadeUpDisk {
    const BASES: [&str; 9] = [
        "A",
        "a",
        "B",
        "A-2",
        "\u{c9}",
        "e\u{301}",
        "A.CR3",
        "B (renaming)",
        "C",
    ];
    let bases = if is_small { &BASES[..3] } else { &BASES };
    let mut disk = MadeUpDisk::new(drive);
    let mut count = 0;
    let most = if is_small { [2, 1, 1] } else { [5, 3, 3] };
    for (folder, most) in [SOURCES[0], SOURCES[1], TARGET].into_iter().zip(most) {
        for _ in 0..=random.below(most) {
            let base = *random.pick(bases);
            let extensions: Vec<_> = (0..=random.below(3))
                .map(|_| *random.pick(&PHOTOS))
                .collect();
            let mut names: Vec<String> = extensions.iter().map(|e| format!("{base}.{e}")).collect();
            let photos = names.clone();
            if !random.one_in(3) {
                names.push(format!("{base}.xmp"));
            }
            for photo in &photos {
                for ending in ["xmp", "XMP", "dop", "pp3"] {
                    if random.one_in(5) {
                        names.push(format!("{photo}.{ending}"));
                    }
                }
            }
            for companion in BASE_COMPANIONS {
                if random.one_in(6) {
                    names.push(format!("{base}.{companion}"));
                }
            }
            for name in names {
                let path = Path::new(folder).join(&name);
                if disk.find(&path).is_some() {
                    continue;
                }
                count += 1;
                let content = if has_extension(&name, &["xmp"]) {
                    match random.below(12) {
                        0 => format!("damaged {count:03}"),
                        1 => String::new(),
                        2..5 => sidecar(count, random.pick(&extensions)),
                        // Most often for a photo that is not there.
                        5 => sidecar(count, random.pick(&PHOTOS)),
                        _ => format!("{UNCLAIMED}<!--{count:03}-->"),
                    }
                } else {
                    // Often of the same size, as uncompressed photos are.
                    format!("{count:03}{}", "+".repeat(random.below(2)))
                };
                disk.create(&path, content);
            }
        }
    }
    disk
}

pub(super) fn sidecar(count: usize, extension: &str) -> String {
    format!(
        "<x:xmpmeta xmlns:x='adobe:ns:meta/'>\
         <r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'>\
         <r:Description xmlns:p='http://ns.adobe.com/photoshop/1.0/' \
         p:SidecarForExtension='{extension}'/></r:RDF><!--{count:03}--></x:xmpmeta>"
    )
}

/// New names for the selected photos: often those of other photos of the
/// folder, turned round.
fn random_names(random: &mut Random, groups: &[Group], is_small: bool) -> Vec<(PhotoId, String)> {
    let mut names = Vec::new();
    for folder in SOURCES {
        let groups = || {
            let groups = groups.iter();
            groups.filter(|g| g.primary().parent() == Some(Path::new(folder)))
        };
        let mut bases: Vec<&str> = groups().map(Group::base).collect();
        bases.sort_by_key(|b| fold(b));
        bases.dedup_by_key(|b| fold(b));
        let mut new: Vec<String> = bases.iter().map(|b| (*b).to_owned()).collect();
        if is_small && new.len() == 1 {
            new = vec!["B".to_owned()];
        } else if new.len() > 1 {
            let shift = 1 + random.below(new.len() - 1);
            new.rotate_left(shift);
        }
        for (index, name) in new.iter_mut().enumerate() {
            match random.below(12) {
                0 => *name = format!("N{index}"),
                1 => *name = name.to_uppercase(),
                2 => *name = format!("{name}.CR3"),
                _ => {}
            }
        }
        names.extend(groups().map(|g| {
            let index = bases.iter().position(|b| fold(b) == fold(g.base()));
            let name = &new[index.unwrap()];
            let name = match is_small.then(|| random.below(3)) {
                Some(0) => name.to_lowercase(),
                Some(1) => name.to_uppercase(),
                _ => name.clone(),
            };
            (g.id, name)
        }));
    }
    names
}

#[test]
fn random_work_loses_nothing_wherever_it_is_cut_off() {
    let mut random = Random(0x2026_1230_5eed);
    let mut units: HashMap<Work, usize> = HashMap::new();
    let (mut rings, mut failed, mut refused, mut brought_back) = (0, 0, 0, 0);
    let (mut short, mut owned) = (0, 0);
    let drives = [Drive::Apfs, Drive::ExFat, Drive::CaseSensitive];
    for round in 0..ROUNDS {
        let is_small = random.one_in(2);
        let before = random_disk(&mut random, drives[(round % 3) as usize], is_small);
        let files = before.list(&SOURCES);
        let listing = before.entries(&SOURCES);
        let photos: Vec<Photo> = scanned(&files)
            .into_iter()
            .filter(|_| !random.one_in(if is_small { 3 } else { 6 }))
            .collect();
        let groups: Vec<Group> = groups(&photos, &listing).into_iter().flatten().collect();
        let works = [
            Work::Move,
            Work::CopyThenRemove,
            Work::Copy,
            Work::Trash,
            Work::Rename,
            Work::Rename,
            Work::Rename,
            Work::Rename,
        ];
        let work = *random.pick(&works);
        let on_clash = *random.pick(&[OnClash::Skip, OnClash::Suffix]);
        let plan = match work {
            Work::Rename => {
                let mut names = random_names(&mut random, &groups, is_small);
                // Those that cannot have their name keep the old one.
                loop {
                    match plan_rename(&groups, &names, &listing) {
                        Ok(plan) => break plan,
                        Err(wrong) => {
                            let count = names.len();
                            names.retain(|(id, _)| {
                                let group = groups.iter().find(|g| g.id == *id).unwrap();
                                wrong.iter().all(|w| w.photo != group.primary())
                            });
                            assert!(names.len() < count, "{wrong:?}");
                        }
                    }
                }
            }
            Work::Trash => plan_trash(&groups),
            _ => {
                let target = before.entries(&[TARGET]);
                let plan = plan_transfer(&groups, Path::new(TARGET), &target, work, on_clash);
                let photos = plan.units.iter().map(|u| u.photos.len()).sum::<usize>();
                assert_eq!(photos + plan.skipped.len(), groups.len());
                // The rest have two files that only a drive like theirs can hold.
                let taken = plan.skipped.iter().filter(|s| s.reason.contains("already"));
                let clashes = clashes(&groups, &target);
                let expected = if on_clash == OnClash::Skip {
                    clashes
                } else {
                    0
                };
                assert_eq!(taken.count(), expected, "{:?}", plan.skipped);
                plan
            }
        };
        let context = format!("round {round}: {:?}", before.all());
        let mut disk = before.clone();
        let fails = random.one_in(2);
        let (done, count) = carry_out(&mut disk, &plan, &mut random, fails, &before, &context);
        assert!(disk.contents() == before.contents(), "{context}");
        *units.entry(work).or_default() += plan.units.len();
        rings += plan.units.iter().filter(|u| u.photos.len() > 1).count();
        failed += count;

        let (mut words, is_foreign) = if random.one_in(2) {
            meddle(&mut disk, &mut random, &done)
        } else {
            (BTreeSet::new(), false)
        };
        let middle = disk.clone();
        let is_read = !random.one_in(4);
        let undo = plan_undo(
            work,
            &done,
            &[SOURCES[0], SOURCES[1], TARGET].map(|folder| Folder {
                path: folder.into(),
                files: disk.entries(&[folder]),
                named: if is_read {
                    named(&disk.list(&[folder]))
                } else {
                    HashMap::new()
                },
            }),
        );
        let context = format!("undo of {context}\nafter {:?}", middle.all());
        assert!(
            !words.is_empty() || undo.skipped.is_empty(),
            "{undo:?}\n{context}"
        );
        refused += undo.skipped.len();
        if is_foreign {
            disk.loose = Rc::new(loose(&middle, &undo, is_read));
        }
        let fails = random.one_in(3);
        let (_, count) = carry_out(&mut disk, &undo, &mut random, fails, &before, &context);
        failed += count;
        assert!(disk.contents() == middle.contents(), "{context}");
        if count > 0 {
            continue;
        }
        if words.is_empty() {
            assert_eq!(disk.all(), before.all(), "{context}");
        }
        if work != Work::Copy {
            owned += check_owners(&before, &middle, &disk, &undo, &context);
        }
        if is_read {
            short += check_short_names(&before, &middle, &disk, &undo, &context);
        }
        // What nobody came near goes back, unless it shared a name with a photo
        // that somebody came near.
        loop {
            let count = words.len();
            for unit in done.iter().map(|d| &d.unit) {
                let places = unit
                    .steps
                    .iter()
                    .flat_map(|s| [Some(&s.from), s.to.as_ref()]);
                let near: Vec<_> = places.flatten().map(|p| word(p)).collect();
                if near.iter().any(|w| words.contains(w)) {
                    words.extend(near);
                }
            }
            if words.len() == count {
                break;
            }
        }
        for step in done.iter().filter(|_| work != Work::Rename).flat_map(|d| {
            let places = d
                .unit
                .steps
                .iter()
                .flat_map(|s| [Some(&s.from), s.to.as_ref()]);
            let is_near = places.flatten().any(|p| words.contains(&word(p)));
            if is_near { &[][..] } else { &d.unit.steps }
        }) {
            brought_back += usize::from(!words.is_empty());
            let content = before.content(&step.from);
            assert_eq!(disk.content(&step.from), content, "{undo:?}\n{context}");
            let is_gone = disk.find(step.to.as_ref().unwrap()).is_none();
            assert!(is_gone, "{undo:?}\n{context}");
        }
    }
    // The rounds must not have become trivial.
    assert!(
        units.len() == 5 && units.values().all(|&n| n > 10),
        "{units:?}"
    );
    assert!(
        rings > 10 && failed > 20 && refused > 10 && brought_back > 20 && short > 20 && owned > 100,
        "{rings} {failed} {refused} {brought_back} {short} {owned}"
    );
}
