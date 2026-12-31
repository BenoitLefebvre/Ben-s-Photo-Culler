use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::super::{
    BASE_COMPANIONS, Entry, Group, Member, Role, Work, has_extension, is_photo, name_of, stem_of,
    unclear,
};
use super::kin::Kin;
use super::{
    CHANGED, Family, Moved, Past, Refusal, claims_of, is_named_after, is_sidecar, key, parted,
    place, primaries, spelled,
};
use crate::PhotoId;

/// Photos of a family that shared a name before the work as well as after it,
/// with all their files.
pub struct Set {
    pub units: Vec<usize>,
    pub group: Group,
    /// The old places of the members.
    pub to: Vec<PathBuf>,
}

impl Set {
    pub fn base(&self) -> &str {
        self.to.first().map_or("", |p| stem_of(name_of(p)))
    }
}

/// The sets as they are put together.
struct Sets {
    is_trash: bool,
    found: Vec<Set>,
    /// By the old and the new base name.
    index: HashMap<[String; 2], usize>,
}

impl Sets {
    /// Adds a file of `photo` that is to go to `to`.
    fn add(&mut self, photo: &Moved, member: Member, to: PathBuf) {
        let now = if self.is_trash {
            &photo.from
        } else {
            photo.to()
        };
        let places = [place(&photo.from), place(now)];
        let set = *self.index.entry(places).or_insert_with(|| {
            self.found.push(Set {
                units: Vec::new(),
                group: Group {
                    id: PhotoId(0),
                    members: Vec::new(),
                    left: Vec::new(),
                    beside: Vec::new(),
                    unclear: None,
                    with: Vec::new(),
                },
                to: Vec::new(),
            });
            self.found.len() - 1
        });
        let set = &mut self.found[set];
        if !set.units.contains(&photo.unit) {
            set.units.push(photo.unit);
        }
        set.group.members.push(member);
        set.to.push(to);
    }
}

impl<'a> Past<'a> {
    /// The photos of `family` with their files, each with its old name or, if it
    /// is new, the one that it is to have.
    pub fn sets(&self, family: &Family, kin: &Kin) -> Result<Vec<Set>, Refusal> {
        let mut sets = Sets {
            is_trash: self.work == Work::Trash,
            found: Vec::new(),
            index: HashMap::new(),
        };
        self.add_photos(kin, &mut sets);
        self.add_moved_files(family, kin, &mut sets)?;
        if self.work != Work::Trash {
            self.add_new_files(kin, &mut sets)?;
        }
        let mut sets = sets.found;
        self.check_names(family, &sets)?;
        if !matches!(self.work, Work::Trash | Work::Copy) {
            // They may have to step aside for a moment.
            for set in &sets {
                let names = set.group.renamed(Some("x"), false);
                names.map_err(|reason| (set.units[0], reason))?;
            }
        }
        for set in &mut sets {
            set.group.beside = self.neighbours(&set.group);
        }
        Ok(sets)
    }

    fn add_photos(&self, kin: &Kin, sets: &mut Sets) {
        let (mut sorted, partners) = parted(&kin.photos);
        sorted.extend(partners);
        for photo in sorted {
            sets.add(photo, self.member(photo), photo.from.clone());
        }
    }

    /// The sidecars and companions that were moved.
    fn add_moved_files(&self, family: &Family, kin: &Kin, sets: &mut Sets) -> Result<(), Refusal> {
        for &unit in &family.units {
            for file in self.files[unit].iter().filter(|f| f.role != Role::Photo) {
                let Some(owner) = self.photo_of(kin, file) else {
                    continue;
                };
                let entry = self.present.get(&spelled(file.to()));
                let is_unchanged = |e: &&Entry| file.stamp.is_some_and(|s| s.is_unchanged(e));
                let mut to = file.from.clone();
                // What it says can decide whose it is.
                if self.work != Work::Trash
                    && is_sidecar(&file.from)
                    && !is_named_after(&file.from, &owner.from)
                    && !entry.is_some_and(is_unchanged)
                {
                    let near = Kin::near(&kin.old, &file.from).iter().copied();
                    let is_short = |p: &&Moved| place(&p.from) == place(&file.from);
                    let owners = near.filter(|p| p.unit == unit).filter(is_short);
                    let owners: Vec<&Moved> = owners.collect();
                    let new = self.short(kin, &owners, file.to());
                    to = new.map_err(|e| (unit, e))?.unwrap_or(to);
                }
                sets.add(owner, self.member(file), to);
            }
        }
        Ok(())
    }

    /// The photo of the same unit that a sidecar or companion came with.
    fn photo_of<'b>(&'b self, kin: &Kin<'b>, file: &Moved) -> Option<&'b Moved> {
        let near = Kin::near(&kin.old, &file.from).iter().copied();
        let own = || near.clone().filter(|p| p.unit == file.unit);
        let is_near = |a: &Path, b: &Path| is_named_after(a, b) || place(a) == place(b);
        let is_trash = self.work == Work::Trash;
        let is_named = |p: &&Moved| is_named_after(&file.from, &p.from);
        // Old and new name can each fit another photo, but not both.
        let fitting = || {
            own().filter(|p| {
                is_near(&file.from, &p.from) && (is_trash || is_near(file.to(), p.to()))
            })
        };
        let owner = fitting().find(is_named).or_else(|| fitting().next());
        let any = || self.files[file.unit].iter().find(|f| f.role == Role::Photo);
        owner.or_else(any)
    }

    fn add_new_files(&self, kin: &Kin, sets: &mut Sets) -> Result<(), Refusal> {
        for entry in self.new_files(kin) {
            let found = self.new_name(kin, entry);
            if let Some((owner, to)) = found? {
                let member = Member {
                    path: entry.path.clone(),
                    role: if is_sidecar(&entry.path) {
                        Role::Sidecar
                    } else {
                        Role::Companion
                    },
                    size: entry.size,
                };
                if self.work == Work::Copy {
                    return Err((owner.unit, CHANGED.to_owned()));
                }
                if entry.is_link {
                    let name = name_of(&entry.path);
                    return Err((owner.unit, format!("{name} is a link")));
                }
                sets.add(owner, member, to);
            }
        }
        Ok(())
    }

    /// Files that are named like the photos at their new place, but came there
    /// after them.
    fn new_files(&self, kin: &Kin) -> Vec<&'a Entry> {
        let mut found: Vec<&Entry> = Vec::new();
        let mut seen = HashSet::new();
        let claims = kin.photos.iter().flat_map(|p| claims_of(p.to()));
        for entry in claims.filter_map(|c| self.near.get(&c)).flatten() {
            let is_new = !is_photo(name_of(&entry.path))
                && !self.ends.contains(&spelled(&entry.path))
                && !self.is_unmoved(kin, &entry.path);
            if is_new && seen.insert(&entry.path) {
                found.push(entry);
            }
        }
        found.sort_by_key(|e| (!is_sidecar(&e.path), &e.path));
        found
    }

    /// The photo that a new file goes with, and the name that it gets.
    fn new_name<'b>(
        &self,
        kin: &Kin<'b>,
        entry: &Entry,
    ) -> Result<Option<(&'b Moved, PathBuf)>, Refusal> {
        let path = &entry.path;
        let name = name_of(path);
        let is_base_companion = has_extension(name, &BASE_COMPANIONS);
        let near = Kin::near(&kin.new, path);
        if !is_base_companion {
            if let Some(owner) = near.iter().find(|p| is_named_after(path, p.to())) {
                let ending = &name[stem_of(name).len()..];
                let new = format!("{}{ending}", name_of(&owner.from));
                return Ok(Some((owner, owner.from.with_file_name(new))));
            }
            // The key of the file that it is named after.
            let named = format!("{}/", place(path));
            if kin.beside.contains_key(&named) && !self.origins.contains(&named) {
                return Ok(None);
            }
        }
        let sharing = near.iter().filter(|p| place(p.to()) == place(path));
        let sharing: Vec<&Moved> = sharing.copied().collect();
        let Some(&owner) = primaries(&sharing).first() else {
            return Ok(None);
        };
        if !is_base_companion && !is_sidecar(path) {
            return Ok(None);
        }
        let new = if kin.unmoved.contains(&place(path)) {
            Err(unclear(name))
        } else {
            self.short(kin, &sharing, path)
        };
        match new {
            Ok(Some(new)) => Ok(Some((owner, new))),
            Ok(None) => {
                let ending = &name[stem_of(name).len()..];
                let new = format!("{}{ending}", stem_of(name_of(&owner.from)));
                Ok(Some((owner, owner.from.with_file_name(new))))
            }
            Err(reason) => Err((owner.unit, reason)),
        }
    }

    fn member(&self, file: &Moved) -> Member {
        let entry = self.present.get(&spelled(file.to()));
        let stamp = file.stamp.map_or(file.size, |s| s.size);
        Member {
            path: file.to().to_owned(),
            role: file.role,
            size: entry.map_or(stamp, |e| e.size),
        }
    }

    /// Fails if two files would come to one place. Old names can differ only in
    /// letter case, on a drive that allows it.
    fn check_names(&self, family: &Family, sets: &[Set]) -> Result<(), Refusal> {
        let files = family.units.iter().flat_map(|&unit| &self.files[unit]);
        let mut old: HashSet<String> = files.map(|f| spelled(&f.from)).collect();
        let mut seen = HashSet::new();
        let mut new = Vec::new();
        for to in sets.iter().flat_map(|s| &s.to) {
            if old.remove(&spelled(to)) {
                seen.insert(key(to));
            } else {
                new.push(key(to));
            }
        }
        if new.into_iter().all(|key| seen.insert(key)) {
            Ok(())
        } else {
            let reason = "two of its files would get the same name";
            Err((family.units[0], reason.to_owned()))
        }
    }

    /// The files of others that are named like the photos in `group`.
    fn neighbours(&self, group: &Group) -> Vec<PathBuf> {
        let photos = group.members.iter().filter(|m| m.role == Role::Photo);
        let claims = photos.flat_map(|m| claims_of(&m.path));
        let near = claims.filter_map(|c| self.near.get(&c)).flatten();
        let own: HashSet<String> = group.members.iter().map(|m| spelled(&m.path)).collect();
        let near = near.filter(|e| !own.contains(&spelled(&e.path)));
        let mut near: Vec<PathBuf> = near.map(|e| e.path.clone()).collect();
        near.sort_unstable();
        near.dedup();
        near
    }
}
