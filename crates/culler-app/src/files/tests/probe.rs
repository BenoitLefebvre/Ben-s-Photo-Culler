//! Cuts work off after every step, lets a repair fail or not, rates photos, and
//! repairs again. Each case must end whole or with a message.

use super::left::crash_when;
use super::*;

/// What a photo is called, and what it is to be called.
type Names = &'static [(&'static str, &'static str)];

const SWAP: Names = &[("a", "b"), ("b", "a")];
const RING: Names = &[("a", "b"), ("b", "c"), ("c", "a")];
const CHAIN: Names = &[("a", "b"), ("b", "c"), ("c", "d")];
const PLAIN: Names = &[("a", ""), ("b", "")];

#[derive(Debug, Clone, Copy)]
struct Case {
    work: Work,
    names: Names,
    /// With a JPEG beside each raw file.
    is_pair: bool,
    has_sidecar: bool,
}

/// What happens before the photos are rated.
#[derive(Debug, Clone, Copy)]
enum First {
    Nothing,
    Repair,
    /// The repair cannot take more than so many steps.
    Fails(usize),
}

fn desk(case: Case) -> (Desk, FilePlan) {
    let mut desk = Desk::new(&[]);
    for (id, (name, _)) in (0..).zip(case.names) {
        let base = desk.input().join(name);
        fs::write(base.with_extension("cr3"), format!("photo {name}")).unwrap();
        if case.is_pair {
            fs::write(base.with_extension("jpg"), format!("jpeg of {name}")).unwrap();
        }
        if case.has_sidecar {
            fs::write(base.with_extension("xmp"), format!("sidecar of {name}")).unwrap();
        }
        let mut photo = photo(id, &base.with_extension("cr3"));
        if case.is_pair {
            photo.paired = vec![base.with_extension("jpg")];
        }
        desk.photos.push(photo);
    }
    let plan = match case.work {
        Work::Rename => {
            let names: Vec<&str> = case.names.iter().map(|(_, to)| *to).collect();
            desk.plan(&desk.rename(&names))
        }
        Work::Move => desk.plan(&desk.transfer(How::Move)),
        Work::Copy => desk.plan(&desk.transfer(How::Copy)),
        _ => desk.plan_across(),
    };
    (desk, plan)
}

/// All files but those in the Trash, by the path without the last ending. A photo
/// and its sidecar are together if they have that in common.
fn sets(desk: &Desk) -> BTreeMap<String, Vec<(String, String)>> {
    let mut sets: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (path, content) in desk.files() {
        if let Some((base, kind)) = path.rsplit_once('.')
            && !path.starts_with(TRASH)
        {
            let set = sets.entry(base.to_owned()).or_default();
            set.push((kind.to_owned(), content));
        }
    }
    sets
}

/// The names of the photos that have a file in a set.
fn owners(set: &[(String, String)]) -> Vec<String> {
    let photos = set
        .iter()
        .filter(|(kind, _)| kind == "cr3" || kind == "jpg");
    let mut names: Vec<String> = photos
        .filter_map(|(_, content)| Some(content.rsplit_once(' ')?.1.to_owned()))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Rates the listed photos whose bit is set in `which`, as the library does: next
/// to the photo, under its name. Returns the ratings.
fn rate(desk: &Desk, which: usize) -> Vec<(String, Vec<String>)> {
    let mut ratings = Vec::new();
    let sets = sets(desk);
    let photos = sets.iter().filter(|(_, set)| !owners(set).is_empty());
    for (number, (base, set)) in photos.enumerate() {
        if which & (1 << number) != 0 {
            let rating = format!("a rating, which is longer, number {number}");
            let path = desk.path().join(format!("{base}.xmp"));
            // A file of its own, as after each save.
            let _ = fs::remove_file(&path);
            fs::write(path, &rating).unwrap();
            ratings.push((rating, owners(set)));
        }
    }
    ratings
}

/// What is said of a photo names its rating, and no other sidecar as its own.
fn check_places(
    case: Case,
    desk: &Desk,
    repaired: &Repaired,
    ratings: &[(String, Vec<String>)],
    at: &dyn Fn() -> String,
) {
    let files = desk.files();
    for line in &repaired.lines {
        let Some((of, places)) = line.split_once("Its files: ") else {
            continue;
        };
        // Before the first path.
        let of = of.split('/').next().unwrap();
        for (name, _) in case.names {
            if !of.contains(&format!("{name}.cr3")) {
                continue;
            }
            // A mixed set of files can be rated for either.
            let own = ratings.iter().filter(|(_, owners)| owners == &[*name]);
            let own: Vec<&String> = own.map(|(rating, _)| rating).collect();
            for (path, content) in &files {
                let path = desk.path().join(path).display().to_string();
                if own.contains(&content) {
                    assert!(places.contains(&path), "{path} is not named, {}", at());
                }
                if places.contains(&format!("{name}.xmp is at {path}")) {
                    let is_old = *content == format!("sidecar of {name}");
                    let is_right = own.contains(&content) || own.is_empty() && is_old;
                    assert!(is_right, "{path} is not that of {name}, {}", at());
                }
            }
        }
    }
}

/// `Ok` if all is whole, `Err` if it was told that it is not.
fn check(
    case: Case,
    desk: &Desk,
    repaired: &Repaired,
    ratings: &[(String, Vec<String>)],
    at: &str,
) -> Result<(), ()> {
    let sets = sets(desk);
    let at = || format!("{at}: {repaired:?} {sets:#?}");
    for (rating, owners_then) in ratings {
        let mut places = sets
            .values()
            .filter(|set| set.iter().any(|(_, c)| c == rating));
        let place = places
            .next()
            .unwrap_or_else(|| panic!("{rating} is lost, {}", at()));
        let owners = owners(place);
        assert!(
            owners.iter().any(|o| owners_then.contains(o)),
            "{rating}, {}",
            at()
        );
    }
    for (name, _) in case.names {
        let photo = format!("photo {name}");
        let is_there = sets
            .values()
            .flatten()
            .any(|(_, content)| *content == photo);
        assert!(is_there, "{photo} is lost, {}", at());
    }
    if !repaired.is_over {
        assert!(!repaired.lines.is_empty(), "{}", at());
        check_places(case, desk, repaired, ratings, &at);
        return Err(());
    }
    assert_eq!(repaired.lines, Vec::<String>::new(), "{}", at());
    assert_eq!(
        sets.keys().filter(|base| base.contains("(ren")).count(),
        0,
        "{}",
        at()
    );
    let copies = if case.work == Work::Copy {
        1..=2
    } else {
        1..=1
    };
    for (name, _) in case.names {
        let own = sets
            .values()
            .filter(|set| owners(set).contains(&(*name).to_owned()));
        let own: Vec<_> = own.collect();
        assert!(copies.contains(&own.len()), "{name}, {}", at());
        for set in own {
            assert_eq!(owners(set), [*name], "{}", at());
            let photos = set.iter().filter(|(kind, _)| kind != "xmp").count();
            assert_eq!(photos, 1 + usize::from(case.is_pair), "{name}, {}", at());
            let sidecar = set.iter().find(|(kind, _)| kind == "xmp");
            let is_own = |content: &String| {
                *content == format!("sidecar of {name}")
                    || ratings
                        .iter()
                        .any(|(r, o)| r == content && o.contains(&(*name).to_owned()))
            };
            assert!(sidecar.is_none_or(|(_, c)| is_own(c)), "{name}, {}", at());
            assert!(sidecar.is_some() || !case.has_sidecar, "{name}, {}", at());
        }
    }
    assert!(
        sets.values().all(|set| !owners(set).is_empty()),
        "alone, {}",
        at()
    );
    Ok(())
}

/// Fails from the step with this number on.
fn stuck(after: usize) -> Tools {
    let count = AtomicUsize::new(0);
    tools(move |moment, _| {
        let is_over = match moment {
            Moment::Step | Moment::BeforeRemove => count.fetch_add(1, Ordering::Relaxed) >= after,
            _ => false,
        };
        if is_over {
            Err(io::Error::other("stuck"))
        } else {
            Ok(())
        }
    })
}

/// Puts all files into `to`, as other names of the same files: a rating is a new
/// file, and nothing else is written to them.
fn keep(desk: &Desk, to: &Path) {
    for path in desk.files().keys() {
        let copy = to.join(path);
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::hard_link(desk.path().join(path), copy).unwrap();
    }
    if desk.journal().exists() {
        fs::copy(desk.journal(), to.join("journal")).unwrap();
    }
}

fn put_back(desk: &Desk, from: &Path) {
    for path in desk.files().keys() {
        fs::remove_file(desk.path().join(path)).unwrap();
    }
    for path in files(from).keys().filter(|path| *path != "journal") {
        let to = desk.path().join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::hard_link(from.join(path), to).unwrap();
    }
    let _ = fs::remove_file(desk.journal());
    if from.join("journal").exists() {
        fs::copy(from.join("journal"), desk.journal()).unwrap();
    }
}

/// Tries everything with `case`. Returns how many cases ended whole and how many
/// with a message.
fn probe(case: Case) -> [usize; 2] {
    let mut ends = [0, 0];
    for step in 0.. {
        let (desk, plan) = desk(case);
        let count = AtomicUsize::new(0);
        let is_cut = crash_when(&desk, &plan, move |moment, _| {
            use Moment::{Flush, Look, Noted, Noting};
            !matches!(moment, Look | Noting | Noted | Flush)
                && count.fetch_add(1, Ordering::Relaxed) == step
        });
        if !is_cut {
            break;
        }
        let kept = tempfile::tempdir().unwrap();
        let [cut, repaired_at] = ["cut", "repaired"].map(|name| kept.path().join(name));
        keep(&desk, &cut);
        for first in [
            First::Nothing,
            First::Repair,
            First::Fails(0),
            First::Fails(1),
        ] {
            put_back(&desk, &cut);
            match first {
                First::Nothing => {}
                First::Repair => drop(repair_with(&desk.journal(), &plain())),
                First::Fails(after) => drop(repair_with(&desk.journal(), &stuck(after))),
            }
            let _ = fs::remove_dir_all(&repaired_at);
            fs::create_dir(&repaired_at).unwrap();
            keep(&desk, &repaired_at);
            let sets = sets(&desk);
            let listed = sets.values().filter(|set| !owners(set).is_empty()).count();
            // Without a note there is no other repair.
            let all = if desk.journal().exists() {
                1 << listed
            } else {
                1
            };
            for which in 0..all {
                put_back(&desk, &repaired_at);
                let at = format!("{case:?}, step {step}, {first:?}, rated {which:b}");
                let ratings = rate(&desk, which);
                let repaired = repair_with(&desk.journal(), &plain());
                let end = check(case, &desk, &repaired, &ratings, &at);
                ends[usize::from(end.is_err())] += 1;
                // Only a rating of the copy can be in the way of a copy.
                let is_new = |path: &String| path.starts_with("out/") && path.ends_with(".xmp");
                let is_copy_rated = desk.files().keys().any(is_new);
                assert!(
                    end.is_ok() || case.work != Work::Copy || is_copy_rated,
                    "{at}"
                );
                // It is told once more, and nothing else is done.
                if end.is_err() {
                    let before = desk.files();
                    let again = repair_with(&desk.journal(), &plain());
                    assert!(!again.is_over && !again.lines.is_empty(), "{at}");
                    assert_eq!(desk.files(), before, "{at}");
                }
            }
        }
    }
    println!("{case:?}: {ends:?}");
    ends
}

fn probe_all(works: &[(Work, Names)], pairs: &[bool], sidecars: &[bool]) {
    for &(work, names) in works {
        for &is_pair in pairs {
            for &has_sidecar in sidecars {
                let [whole, _] = probe(Case {
                    work,
                    names,
                    is_pair,
                    has_sidecar,
                });
                assert!(whole > 0);
            }
        }
    }
}

#[test]
fn a_move_that_is_rated_after_a_repair_ends_whole_or_with_a_message() {
    probe_all(&[(Work::Move, PLAIN)], &[false], &[true, false]);
}

#[test]
fn a_swap_that_is_rated_after_a_repair_ends_whole_or_with_a_message() {
    probe_all(&[(Work::Rename, SWAP)], &[false, true], &[false]);
}

#[test]
fn a_move_to_another_drive_that_is_rated_ends_whole_or_with_a_message() {
    probe_all(&[(Work::CopyThenRemove, PLAIN)], &[false], &[true]);
}

#[test]
#[ignore = "takes minutes"]
fn all_work_on_names_that_is_rated_ends_whole_or_with_a_message() {
    let works = [
        (Work::Move, PLAIN),
        (Work::Rename, SWAP),
        (Work::Rename, RING),
        (Work::Rename, CHAIN),
    ];
    probe_all(&works, &[false, true], &[true, false]);
}

#[test]
#[ignore = "takes minutes"]
fn all_copies_that_are_rated_end_whole_or_with_a_message() {
    let works = [(Work::Copy, PLAIN), (Work::CopyThenRemove, PLAIN)];
    probe_all(&works, &[false, true], &[true, false]);
}
