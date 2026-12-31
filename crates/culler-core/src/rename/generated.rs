//! Renames made-up folders and asks the scan whether every photo kept its files
//! and its sidecar.
//!
//! One change is allowed: a sidecar that was nobody's, because several photos
//! could claim it, may go to a photo that stays beside it. The plan cannot tell
//! it from one that was that photo's all along, but it has to point it out.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use culler_xmp::XmpData;

use super::{RenameNotice, RenamePattern, RenamePhoto, RenameValues, plan_names};
use crate::scan::arrange;
use crate::{Photo, PhotoId, SharedSidecar, SidecarPath, kind_of};

const ROUNDS: usize = 2_000;
const BASES: [&str; 5] = ["IMG_0001", "img_0001", "IMG_0001.CR3", "IMG_0001.jpg", "b"];
const EXTENSIONS: [&str; 5] = ["CR3", "dng", "jpg", "JPG", "psd"];
const PATTERNS: [&str; 7] = [
    "{date}",
    "x{name}",
    "{original|b}",
    "{counter:1}",
    "IMG_0001",
    "b.CR3",
    "{name}.jpg",
];

/// Xorshift: the same numbers in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// What the scan makes of a folder. The sidecars have the content given.
fn scanned(files: &BTreeMap<String, String>) -> Vec<Photo> {
    let is_sidecar = |name: &str| name.ends_with(".xmp");
    let photo = |name: &String| Photo {
        id: PhotoId(0),
        primary: Path::new("shoot").join(name),
        paired: Vec::new(),
        kind: kind_of(Path::new(name)).unwrap(),
        size: 0,
        paired_size: 0,
        modified: SystemTime::UNIX_EPOCH,
        created: None,
        modified_day: 0,
        sidecar: SidecarPath {
            path: PathBuf::new(),
            exists: false,
        },
        shared_sidecar: SharedSidecar::None,
        xmp: XmpData::default(),
        captured: None,
        captured_nanos: None,
        problem: None,
        sidecar_problem: None,
    };
    let photos = files.keys().filter(|name| !is_sidecar(name)).map(photo);
    let sidecars = files.keys().filter(|name| is_sidecar(name));
    let sidecars = sidecars.map(|name| Path::new("shoot").join(name));
    let read = |path: &Path| Ok(files[&name_of(path)].clone().into_bytes());
    arrange(photos.collect(), sidecars.collect(), read)
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

/// Each photo's files and its sidecar if there is one, by the names that `new`
/// gives them.
fn summary(
    photos: &[Photo],
    new: &BTreeMap<String, String>,
) -> BTreeMap<String, (BTreeSet<String>, Option<String>)> {
    let name = |path: &PathBuf| {
        let name = name_of(path);
        new.get(&name).cloned().unwrap_or(name)
    };
    let row = |photo: &Photo| {
        let sidecar = photo.sidecar.exists.then(|| name(&photo.sidecar.path));
        let paired = photo.paired.iter().map(name).collect();
        (name(&photo.primary), (paired, sidecar))
    };
    photos.iter().map(row).collect()
}

#[test]
fn a_ready_batch_leaves_every_photo_as_it_was() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut ready = 0;
    let mut wrong = Vec::new();
    for _ in 0..ROUNDS {
        let mut files = BTreeMap::new();
        for _ in 0..1 + random.below(4) {
            let name = format!("{}.{}", random.pick(&BASES), random.pick(&EXTENSIONS));
            files.insert(name, String::new());
        }
        let names: Vec<String> = files.keys().cloned().collect();
        for _ in 0..random.below(4) {
            let name = &names[random.below(names.len())];
            let stem = name.rsplit_once('.').unwrap().0;
            let start = [stem, name][random.below(2)];
            let owner = match random.below(2) {
                0 => String::new(),
                _ => format!("s:SidecarForExtension='{}'", random.pick(&EXTENSIONS)),
            };
            let content = format!(
                "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF \
                 xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description \
                 xmlns:s='http://ns.adobe.com/photoshop/1.0/' {owner}/></rdf:RDF></x:xmpmeta>"
            );
            files.insert(format!("{start}.xmp"), content);
        }

        let before = scanned(&files);
        let mut batch = Vec::new();
        for (id, photo) in (0..).zip(&before) {
            // Two photos could claim the same sidecar.
            if random.below(3) == 0 || photo.sidecar_problem.is_some() {
                continue;
            }
            let sidecar = photo.sidecar.exists.then(|| photo.sidecar.path.clone());
            batch.push(RenamePhoto {
                id: PhotoId(id),
                file: photo.primary.clone(),
                companions: photo.paired.iter().cloned().chain(sidecar).collect(),
                values: RenameValues {
                    captured: Some(0),
                    ..RenameValues::default()
                },
            });
        }
        let pattern = random.pick(&PATTERNS);
        let folders = HashMap::from([(PathBuf::from("shoot"), files.keys().cloned().collect())]);
        let plan = plan_names(
            &RenamePattern::parse(pattern).unwrap(),
            &batch,
            &folders,
            None,
        );
        if !plan.is_ready() {
            continue;
        }
        ready += 1;
        let renamed = plan.photos.iter().flat_map(|photo| &photo.files);
        let new: BTreeMap<String, String> = renamed
            .map(|file| (name_of(&file.from), file.to.clone()))
            .collect();
        let after: BTreeMap<String, String> = files
            .iter()
            .map(|(name, content)| (new.get(name).unwrap_or(name).clone(), content.clone()))
            .collect();
        assert_eq!(after.len(), files.len(), "{files:?} by {pattern}");
        let expected = summary(&before, &new);
        let mut found = summary(&scanned(&after), &BTreeMap::new());
        let notices = plan.photos.iter().flat_map(|photo| &photo.notices);
        let pointed_out: Vec<&String> = notices
            .filter_map(|notice| match notice {
                RenameNotice::LeftBehind(files) => Some(files),
                _ => None,
            })
            .flatten()
            .collect();
        for (name, (_, sidecar)) in &mut found {
            let stayed = files.contains_key(name) && new.get(name).is_none_or(|n| n == name);
            let had = expected.get(name).and_then(|(_, had)| had.as_ref());
            let is_pointed_out = |s: Option<&String>| s.is_some_and(|s| pointed_out.contains(&s));
            if stayed && (is_pointed_out(had) || is_pointed_out(sidecar.as_ref())) {
                *sidecar = had.cloned();
            }
        }
        if expected != found {
            wrong.push(format!(
                "{pattern}: {:?}\n  renamed {new:?}\n  want {expected:?}\n  got  {found:?}",
                files.keys()
            ));
        }
    }
    assert!(ready > ROUNDS / 10, "only {ready} were ready");
    assert!(
        wrong.is_empty(),
        "{} of {ready}, such as\n{}",
        wrong.len(),
        wrong[..wrong.len().min(6)].join("\n")
    );
}
