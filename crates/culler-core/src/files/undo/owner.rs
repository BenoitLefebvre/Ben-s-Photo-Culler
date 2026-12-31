use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::super::{
    Spellings, fold, folder_key, has_extension, is_photo, is_same_spelling, name_of, stem_of,
    unclear,
};
use super::kin::Kin;
use super::{Moved, Past, is_sidecar, place, primaries, spelled};
use crate::{FileKind, kind_of};

/// A photo that can own a `NAME.xmp`: where it is then, and where it is now.
struct Claimant<'a> {
    path: &'a Path,
    now: &'a Path,
}

/// The one of `photos`, all called NAME, that a scan gives `sidecar`, their
/// `NAME.xmp`, if that is certain. `named` is what the sidecar says, if it was read.
fn owner<'b, 'a>(
    photos: &'b [Claimant<'a>],
    sidecar: &Path,
    named: Option<Option<&str>>,
) -> Option<&'b Claimant<'a>> {
    let kind = |c: &Claimant| kind_of(c.path);
    let mut sorted: Vec<&Claimant> = photos.iter().collect();
    sorted.sort_by_cached_key(|c| (fold(name_of(c.path)), c.path));
    let raws = || {
        sorted
            .iter()
            .copied()
            .filter(|c| kind(c) == Some(FileKind::Raw))
    };
    let first_raw = raws().next();
    // The first RAW stands for the JPEG and HEIF files, too.
    let main = |c: &'b Claimant<'a>| match (first_raw, kind(c)) {
        (Some(raw), Some(FileKind::Jpeg | FileKind::Heif)) => raw,
        _ => c,
    };
    let is_same = |a: &Claimant, b: &Claimant| std::ptr::eq(a, b);
    let mains = || sorted.iter().copied().filter(|c| is_same(main(c), c));
    let only = mains().next()?;
    if mains().all(|c| is_same(c, only)) {
        return Some(only);
    }
    let mut eligible: Vec<&Claimant> = match named? {
        Some(named) => {
            let is_named = |c: &&Claimant| has_extension(name_of(c.path), &[named]);
            sorted.iter().copied().filter(is_named).map(main).collect()
        }
        None if first_raw.is_some() => raws().collect(),
        None => sorted,
    };
    eligible.dedup_by(|a, b| is_same(a, b));
    // On some drives two differ only in letter case. Then more decides.
    let mut names = HashSet::new();
    if !eligible.iter().all(|c| names.insert(fold(name_of(c.path)))) {
        return None;
    }
    let base = stem_of(name_of(sidecar));
    let is_alike = |c: &&&Claimant| is_same_spelling(stem_of(name_of(c.path)), base);
    let alike = eligible.iter().find(is_alike);
    alike.or(eligible.first()).copied()
}

impl Past<'_> {
    /// The name for the file at `path`, called `NAME.*` like all of `owners`.
    /// `None` stands for `back`, with their old base name: nobody else has a claim
    /// to it, or the file cannot become another one's.
    pub fn short(
        &self,
        kin: &Kin,
        owners: &[&Moved],
        path: &Path,
        back: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let refused = || unclear(name_of(path));
        let mains = primaries(owners);
        let main = mains.first().ok_or_else(refused)?;
        let base = |p: &Moved| Spellings::key(&folder_key(&p.from), stem_of(name_of(&p.from)));
        if mains.iter().any(|p| base(p) != base(main)) {
            return Err(refused());
        }
        let mut known = None;
        if is_sidecar(path) {
            if self.keeps_owner(kin, path, back) {
                return Ok(None);
            }
            known = self.known_owner(kin, path)?;
        }
        let is_owner = |p: &Moved| owners.iter().any(|o| std::ptr::eq(*o, p));
        let has_others = Kin::near(&kin.old, &main.from).iter().any(|p| !is_owner(p))
            || kin.claimed.contains(&place(&main.from));
        // One that was not read can be that of any of several photos.
        let is_safe = || {
            let is_read = !is_sidecar(path) || self.named.contains_key(&spelled(path));
            is_read || mains.len() == 1 || self.are_alike(kin, path, back)
        };
        if !has_others && known.is_none() && is_safe() {
            return Ok(None);
        }
        // Named after its photo alone, it cannot become another one's.
        let single = match mains[..] {
            [only] => Some(only),
            _ => None,
        };
        match known.or(single) {
            Some(photo) if is_sidecar(path) => {
                let name = format!("{}.xmp", name_of(&photo.from));
                Ok(Some(photo.from.with_file_name(name)))
            }
            _ => Err(refused()),
        }
    }

    /// The photo of the family that the `NAME.xmp` at `path` belongs to, if it was
    /// read and that is certain. Fails if it is that of a photo that never moved.
    fn known_owner<'b>(&self, kin: &Kin<'b>, path: &Path) -> Result<Option<&'b Moved>, String> {
        let Some(&named) = self.named.get(&spelled(path)) else {
            return Ok(None);
        };
        let claimants = self.claimants(kin, path, false);
        let Some(known) = owner(&claimants, path, Some(named)) else {
            return Ok(None);
        };
        let mut near = Kin::near(&kin.new, path).iter().copied();
        let found = near.find(|p| p.to() == known.now);
        let stayed = || format!("{} belongs to another photo now", name_of(path));
        found.map(Some).ok_or_else(stayed)
    }

    /// Whether the photos that share a name are spelled alike, at both places.
    fn are_alike(&self, kin: &Kin, path: &Path, back: &Path) -> bool {
        [(path, false), (back, true)].iter().all(|&(path, is_old)| {
            let photos = self.claimants(kin, path, is_old);
            let mut bases = photos.iter().map(|c| stem_of(name_of(c.path)));
            let first = bases.next();
            bases.all(|base| Some(base) == first)
        })
    }

    /// The photos with a claim to the base name of `path`: those of the family,
    /// by their old or their new names, and those that stay there.
    fn claimants<'b>(&'b self, kin: &'b Kin, path: &Path, is_old: bool) -> Vec<Claimant<'b>> {
        let at = if is_old { &kin.old } else { &kin.new };
        let own = Kin::near(at, path).iter().map(|p| Claimant {
            path: if is_old { &p.from } else { p.to() },
            now: p.to(),
        });
        let staying = self.near.get(&place(path)).into_iter().flatten();
        let staying = staying
            .filter(|e| is_photo(name_of(&e.path)) && !self.ends.contains(&spelled(&e.path)))
            .map(|e| Claimant {
                path: &e.path,
                now: &e.path,
            });
        own.chain(staying).collect()
    }

    /// Whether the `NAME.xmp` at `path` has the same owner if it goes to `back`.
    fn keeps_owner(&self, kin: &Kin, path: &Path, back: &Path) -> bool {
        let (now, then) = (
            self.claimants(kin, path, false),
            self.claimants(kin, back, true),
        );
        // `A.CR3.xmp` belongs to `A.CR3`, not to `A.CR3.jpg`.
        let share = |photos: &[Claimant], path| {
            let base = place(path);
            photos.iter().all(|c| place(c.path) == base)
        };
        if !share(&now, path) || !share(&then, back) {
            return false;
        }
        let named = self.named.get(&spelled(path)).copied();
        if let (Some(a), Some(b)) = (owner(&now, path, named), owner(&then, back, named)) {
            return a.now == b.now;
        }
        // Whoever it is, it is one of the same photos, with the same extensions.
        let paths = |c: &[Claimant]| c.iter().map(|c| c.now.to_owned()).collect::<HashSet<_>>();
        paths(&now) == paths(&then) && self.are_alike(kin, path, back)
    }
}
