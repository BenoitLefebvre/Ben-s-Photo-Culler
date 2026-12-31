//! Carries out random plans on a disk made up in memory, and cuts them off at
//! every point.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::*;

const ROUNDS: u64 = 100;
const SOURCES: [&str; 2] = ["/d/x", "/d/y"];
const TARGET: &str = "/d/t";
const TRASH: &str = "/bin";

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
}

impl MadeUpDisk {
    fn new(drive: Drive) -> Self {
        Self {
            drive,
            files: BTreeMap::new(),
            last_number: Cell::new(0),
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
        self.put(
            path,
            File {
                path: path.to_owned(),
                content,
                number,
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

fn change(disk: &mut MadeUpDisk, unit: &mut Unit, work: Work, index: usize) {
    let count = unit.steps.len();
    let step = &mut unit.steps[index % count];
    match work {
        Work::Move | Work::Rename => disk.rename(&step.from, step.to.as_ref().unwrap()),
        Work::Trash => step.to = Some(disk.trash(&step.from)),
        Work::Copy | Work::CopyThenRemove if index < count => {
            let content = disk.files[disk.key(&step.from).as_str()].content.clone();
            disk.create(step.to.as_ref().unwrap(), content);
        }
        Work::CopyThenRemove => {
            disk.remove(&step.from);
        }
        _ => unreachable!(),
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

/// Repairs a unit that was cut off, also when the repair itself is cut off: at
/// every point if that takes little, else at a few.
fn check_repair(disk: &MadeUpDisk, unit: &Unit, work: Work, start: &MadeUpDisk, context: &str) {
    let is_right = |disk: &MadeUpDisk, found: &Repair| {
        let targets = unit.steps.iter().all(|step| {
            let source = &start.files[start.key(&step.from).as_str()].content;
            let to = step.to.as_deref().map(|to| disk.key(to));
            let copy = to.and_then(|to| disk.files.get(to.as_str()));
            copy.is_some_and(|c| c.content == *source)
        });
        let is_whole = match found {
            Repair::InBothPlaces => work == Work::CopyThenRemove && targets,
            Repair::Unclear(_) => false,
            Repair::Nothing if !disk.is_like(start) => {
                // A ring ends on names that it began with.
                let mut end = start.clone();
                let mut unit = unit.clone();
                for index in 0..count(&unit, work) {
                    change(&mut end, &mut unit, work, index);
                }
                disk.is_like(&end)
            }
            _ => disk.is_like(start) || (is_claim_only(found) && targets),
        };
        assert!(is_whole, "{found:?}\n{context}\n{unit:?}\n{:?}", disk.all());
        assert!(disk.contents() == start.contents(), "{context}");
    };
    let found = repair(unit, work, |path| disk.find(path));
    let is_long = matches!(&found, Repair::Back { steps, .. } if steps.len() > 6);
    for end in (0..).step_by(if is_long { 5 } else { 1 }) {
        let mut is_cut_off = false;
        for with_claim in [false, true] {
            let mut disk = disk.clone();
            is_cut_off = repair_until(&mut disk, &found, end, with_claim);
            if is_cut_off {
                let again = repair(unit, work, |path| disk.find(path));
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

fn is_claim_only(repair: &Repair) -> bool {
    matches!(repair, Repair::Back { steps, .. } if steps.is_empty())
}

/// What a scan ties to a photo, by content, and the group made from it.
struct Shown {
    photo: String,
    pair: Vec<String>,
    sidecar: Option<String>,
    group: Option<(Vec<String>, Vec<String>)>,
}

fn photos(disk: &MadeUpDisk) -> Vec<Shown> {
    let files = disk.all();
    let photos = scanned(&files);
    let content = |path: &Path| disk.files[disk.key(path).as_str()].content.clone();
    let groups = groups(&photos, &entries(&files));
    let found = photos.iter().zip(groups).map(|(photo, group)| Shown {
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
/// companions such as `A.acr` it can depend on the other photos whose they are.
fn check_photos(before: &MadeUpDisk, disk: &MadeUpDisk, context: &str) {
    let now = photos(disk);
    let trash: Vec<String> = disk.list(&[TRASH]).into_iter().map(|(_, c)| c).collect();
    for old in photos(before) {
        let context = || format!("{}\n{context}\n{:?}", old.photo, disk.all());
        let mut same = now.iter().filter(|new| new.photo == old.photo).peekable();
        if same.peek().is_none() {
            let (members, _) = old.group.as_ref().unwrap();
            assert!(
                members.iter().all(|m| trash.contains(m)),
                "gone: {}",
                context()
            );
        }
        for new in same {
            assert_eq!(new.sidecar, old.sidecar, "{}", context());
            assert_eq!(new.pair, old.pair, "{}", context());
            if let Some((members, _)) = &old.group {
                let (now, left) = new
                    .group
                    .as_ref()
                    .unwrap_or_else(|| panic!("{}", context()));
                let is_known = |m| now.contains(m) || left.contains(m);
                assert!(members.iter().all(is_known), "{}", context());
            }
        }
    }
}

/// Carries out `plan`, trying out before each change what a crash would do.
fn carry_out(disk: &mut MadeUpDisk, plan: &FilePlan, context: &str) -> Vec<Done> {
    let context = &format!("{context}\n{plan:?}");
    let before = disk.clone();
    let mut done = Vec::new();
    for unit in &plan.units {
        let mut unit = unit.clone();
        let start = disk.clone();
        for index in 0..=count(&unit, plan.work) {
            check_repair(disk, &unit, plan.work, &start, context);
            if let Some(path) = claim(disk, &unit, index) {
                let mut disk = disk.clone();
                disk.create(path, String::new());
                check_repair(&disk, &unit, plan.work, &start, context);
            }
            if index < count(&unit, plan.work) {
                change(disk, &mut unit, plan.work, index);
            }
        }
        check_photos(&before, disk, context);
        let stamp = |step: &Step| Stamp {
            size: step.size,
            modified: SystemTime::UNIX_EPOCH,
            file: (0, 0),
        };
        done.push(Done {
            stamps: unit.steps.iter().map(stamp).collect(),
            unit,
        });
    }
    done
}

fn random_disk(random: &mut Random, drive: Drive) -> MadeUpDisk {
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
    const PHOTOS: [&str; 7] = ["CR3", "dng", "JPG", "jpg", "heic", "psd", "PNG"];
    let mut disk = MadeUpDisk::new(drive);
    let mut count = 0;
    for (folder, most) in [(SOURCES[0], 5), (SOURCES[1], 3), (TARGET, 3)] {
        for _ in 0..=random.below(most) {
            let base = *random.pick(&BASES);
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
fn random_names(random: &mut Random, groups: &[Group]) -> Vec<(PhotoId, String)> {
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
        if new.len() > 1 {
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
            (g.id, new[index.unwrap()].clone())
        }));
    }
    names
}

#[test]
fn random_work_loses_nothing_wherever_it_is_cut_off() {
    let mut random = Random(0x2026_1230_5eed);
    let mut units: HashMap<Work, usize> = HashMap::new();
    let mut rings = 0;
    let drives = [Drive::Apfs, Drive::ExFat, Drive::CaseSensitive];
    for round in 0..ROUNDS {
        let before = random_disk(&mut random, drives[(round % 3) as usize]);
        let files = before.list(&SOURCES);
        let listing = entries(&files);
        let photos: Vec<Photo> = scanned(&files)
            .into_iter()
            .filter(|_| !random.one_in(6))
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
                let mut names = random_names(&mut random, &groups);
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
                let target = entries(&before.list(&[TARGET]));
                let plan = plan_transfer(&groups, Path::new(TARGET), &target, work, on_clash);
                assert_eq!(plan.units.len() + plan.skipped.len(), groups.len());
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
        let done = carry_out(&mut disk, &plan, &context);
        assert!(disk.contents() == before.contents(), "{context}");
        *units.entry(work).or_default() += plan.units.len();
        rings += plan.units.iter().filter(|u| u.photos.len() > 1).count();

        let undo = plan_undo(work, &done);
        assert!(undo.skipped.is_empty());
        carry_out(&mut disk, &undo, &format!("undo of {context}"));
        assert_eq!(disk.all(), before.all(), "{context}");
        assert!(disk.contents() == before.contents(), "{context}");
    }
    // The rounds must not have become trivial.
    assert!(
        units.len() == 5 && units.values().all(|&n| n > 20),
        "{units:?}"
    );
    assert!(rings > 10, "{rings}");
}
