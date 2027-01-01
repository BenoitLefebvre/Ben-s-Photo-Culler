//! Bursts: photos taken in quick succession, shown as one.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use culler_xmp::Rating;

use crate::{Photo, PhotoId};

/// What decides whether a photo belongs to a burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shot<'a> {
    pub id: PhotoId,
    /// When it was taken, in billionths of a second. `None` if the fraction of
    /// the second is not known.
    pub time: Option<i128>,
    pub camera: &'a CameraKey,
}

/// Tells cameras apart, also two of the same model.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CameraKey(String);

impl CameraKey {
    /// Without a serial number, all cameras of a model count as one: phones
    /// and many older cameras never give one, and their bursts should stack.
    /// Such photos never stack with those of a camera that does give one.
    /// Photos with neither a model nor a serial number never stack.
    pub fn new(model: &str, serial: Option<&str>) -> Self {
        // Some cameras write zeros for "none".
        let serial = serial.map(str::trim);
        let serial = serial.filter(|serial| serial.bytes().any(|b| b != b'0'));
        let model = model.trim();
        Self(match serial {
            Some(serial) => format!("{model}\n{serial}"),
            None => model.to_owned(),
        })
    }

    /// The camera's model. Empty if only the serial number is known.
    pub fn model(&self) -> &str {
        self.0.split('\n').next().unwrap_or_default()
    }

    /// Whether other bodies of the model count as other cameras.
    pub fn has_serial(&self) -> bool {
        self.0.contains('\n')
    }

    /// All of it, to be remembered. `from_text` makes the same key of it.
    pub fn text(&self) -> &str {
        &self.0
    }

    pub fn from_text(text: &str) -> Self {
        match text.split_once('\n') {
            Some((model, serial)) => Self::new(model, Some(serial)),
            None => Self::new(text, None),
        }
    }

    fn is_unknown(&self) -> bool {
        self.0.is_empty()
    }
}

impl<'a> Shot<'a> {
    pub fn new(photo: &Photo, camera: &'a CameraKey) -> Self {
        let time = photo.captured.zip(photo.captured_nanos);
        Self {
            id: photo.id,
            time: time
                .map(|(seconds, nanos)| i128::from(seconds) * 1_000_000_000 + i128::from(nanos)),
            camera,
        }
    }
}

/// Names a stack for as long as the [`Stacks`] that made it exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StackId(u32);

/// One cell of the grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    /// `None` for a photo on its own.
    pub id: Option<StackId>,
    /// At least one, in the order given.
    pub photos: Vec<PhotoId>,
}

impl Stack {
    /// The photo that stands for the closed stack: the highest rated one, and
    /// of several the first. A rejected photo ranks below one without a rating.
    pub fn front(&self, rating: impl Fn(PhotoId) -> Option<Rating>) -> PhotoId {
        let level = |id| rating(id).unwrap_or(Rating::Stars(0));
        let (first, rest) = self.photos.split_first().expect("a stack has photos");
        let mut front = (*first, level(*first));
        for &id in rest {
            let rating = level(id);
            if rating > front.1 {
                front = (id, rating);
            }
        }
        front.0
    }
}

/// Makes stacks, and remembers which photos were together, so that a stack
/// keeps its identity while photos join and leave it. Make a new one for each
/// folder, since photos are numbered anew.
#[derive(Debug, Clone, Default)]
pub struct Stacks {
    /// The last stack that each photo was in.
    known: HashMap<PhotoId, StackId>,
    count: u32,
}

impl Stacks {
    /// Groups photos in the order of their capture time, up or down. Each one
    /// taken at most `gap` from the one before by the same camera joins its
    /// stack, which stands where its first photo does.
    pub fn group(&mut self, shots: &[Shot], gap: Duration) -> Vec<Stack> {
        let gap = gap.as_nanos();
        let coarse = coarse_cameras(shots);
        let mut stacks: Vec<Stack> = Vec::new();
        // The latest photo of each camera: its time and its stack.
        let mut latest: HashMap<&CameraKey, (i128, usize)> = HashMap::new();
        for shot in shots {
            let is_usable = !shot.camera.is_unknown() && !coarse.contains(shot.camera);
            let time = shot.time.filter(|_| is_usable);
            if let Some(time) = time
                && let Some((before, stack)) = latest.get_mut(shot.camera)
                && before.abs_diff(time) <= gap
            {
                *before = time;
                stacks[*stack].photos.push(shot.id);
                continue;
            }
            if let Some(time) = time {
                latest.insert(shot.camera, (time, stacks.len()));
            }
            stacks.push(Stack {
                id: None,
                photos: vec![shot.id],
            });
        }
        self.identify(&mut stacks);
        stacks
    }

    /// Gives each stack the identity that most of its photos had before. If
    /// several stacks claim one, the stack with most of its photos gets it.
    fn identify(&mut self, stacks: &mut [Stack]) {
        let mut claims: HashMap<StackId, (usize, usize)> = HashMap::new();
        for (index, stack) in stacks.iter().enumerate() {
            if stack.photos.len() > 1
                && let Some((id, count)) = self.usual_id(&stack.photos)
            {
                let best = claims.entry(id).or_insert((count, index));
                if count > best.0 {
                    *best = (count, index);
                }
            }
        }
        for (id, (_, index)) in claims {
            stacks[index].id = Some(id);
        }
        // A photo on its own remembers its stack, for when the others return.
        for stack in stacks.iter_mut().filter(|stack| stack.photos.len() > 1) {
            let id = *stack.id.get_or_insert_with(|| {
                self.count += 1;
                StackId(self.count)
            });
            self.known
                .extend(stack.photos.iter().map(|&photo| (photo, id)));
        }
    }

    /// The identity that most of these photos had, and how many of them. Of
    /// several, the one of the earliest photo.
    fn usual_id(&self, photos: &[PhotoId]) -> Option<(StackId, usize)> {
        let known = || photos.iter().filter_map(|photo| self.known.get(photo));
        let mut counts: HashMap<StackId, usize> = HashMap::new();
        for &id in known() {
            *counts.entry(id).or_default() += 1;
        }
        let most = *counts.values().max()?;
        let id = known().find(|id| counts[id] == most)?;
        Some((*id, most))
    }
}

/// Cameras that always write a fraction of zero, which then says nothing. Two
/// shots are enough to tell. If a camera does measure fractions, two shots at
/// exactly .000 are whole seconds apart, or closer than its clock can tell, so
/// they are no burst as a rule; and any further shot of a burst has another
/// fraction, which clears the camera.
fn coarse_cameras<'a>(shots: &[Shot<'a>]) -> HashSet<&'a CameraKey> {
    const ENOUGH: usize = 2;
    let mut zeros: HashMap<&CameraKey, (usize, bool)> = HashMap::new();
    for shot in shots {
        if let Some(time) = shot.time {
            let (count, are_all_zero) = zeros.entry(shot.camera).or_insert((0, true));
            *count += 1;
            *are_all_zero &= time % 1_000_000_000 == 0;
        }
    }
    let coarse = zeros.into_iter();
    let coarse = coarse.filter(|(_, (count, are_all_zero))| *are_all_zero && *count >= ENOUGH);
    coarse.map(|(camera, _)| camera).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;

    static A: LazyLock<CameraKey> = LazyLock::new(|| CameraKey::new("X-1", Some("1")));
    static B: LazyLock<CameraKey> = LazyLock::new(|| CameraKey::new("X-1", Some("2")));
    static C: LazyLock<CameraKey> = LazyLock::new(|| CameraKey::new("X-1", None));

    const GAP: Duration = Duration::from_millis(500);

    /// Photos of one camera, at these milliseconds.
    fn shots(times: &[(u32, i128)]) -> Vec<Shot<'static>> {
        times
            .iter()
            .map(|&(id, ms)| Shot {
                id: PhotoId(id),
                time: Some(ms * 1_000_000),
                camera: &A,
            })
            .collect()
    }

    fn numbers(stacks: &[Stack]) -> Vec<Vec<u32>> {
        let ids = |stack: &Stack| stack.photos.iter().map(|id| id.0).collect();
        stacks.iter().map(ids).collect()
    }

    fn grouped(shots: &[Shot]) -> Vec<Vec<u32>> {
        numbers(&Stacks::default().group(shots, GAP))
    }

    #[test]
    fn a_camera_is_the_same_after_being_remembered() {
        for (model, serial, has_serial) in [
            ("X-1", Some(" 4711 "), true),
            ("X-1", Some("000"), false),
            ("X-1", None, false),
            ("", Some("4711"), true),
            ("", None, false),
        ] {
            let key = CameraKey::new(model, serial);
            assert_eq!(CameraKey::from_text(key.text()), key);
            assert_eq!((key.model(), key.has_serial()), (model, has_serial));
        }
    }

    #[test]
    fn a_gap_up_to_the_limit_stacks_and_a_longer_one_does_not() {
        let burst = shots(&[(0, 0), (1, 400), (2, 800), (3, 1400), (4, 1900), (5, 2401)]);
        assert_eq!(grouped(&burst), [vec![0, 1, 2], vec![3, 4], vec![5]]);
        let wide = Stacks::default().group(&burst, Duration::from_secs(2));
        assert_eq!(numbers(&wide), [[0, 1, 2, 3, 4, 5]]);
        let narrow = Stacks::default().group(&burst, Duration::from_millis(200));
        assert_eq!(narrow.len(), 6);
        assert_eq!(grouped(&[]), [[0; 0]; 0]);
    }

    #[test]
    fn descending_order_makes_the_same_stacks() {
        let burst = shots(&[(5, 2401), (4, 1900), (3, 1400), (2, 800), (1, 400), (0, 0)]);
        assert_eq!(grouped(&burst), [vec![5], vec![4, 3], vec![2, 1, 0]]);
    }

    #[test]
    fn cameras_never_share_a_stack_even_when_they_alternate() {
        let mut both = shots(&[(0, 0), (1, 10), (2, 300), (3, 310), (4, 600), (5, 1000)]);
        both[1].camera = &B;
        both[3].camera = &B;
        both[5].camera = &B;
        assert_eq!(grouped(&both), [vec![0, 2, 4], vec![1, 3], vec![5]]);
        let mut unknown = shots(&[(0, 0), (1, 10)]);
        let nothing = CameraKey::new("", None);
        for shot in &mut unknown {
            shot.camera = &nothing;
        }
        assert_eq!(grouped(&unknown), [[0], [1]]);
    }

    #[test]
    fn serial_numbers_tell_cameras_of_one_model_apart() {
        let key = CameraKey::new;
        assert_ne!(key("X-1", Some("1")), key("X-1", Some("2")));
        assert_ne!(key("X-1", Some("1")), key("X-2", Some("1")));
        assert_ne!(key("X-1", Some("1")), key("X-1", None));
        assert_eq!(key("X-1 ", Some(" 1")), key("X-1", Some("1")));
        // What cameras write when they have none to give.
        for none in ["", "  ", "0", "0000000"] {
            assert_eq!(key("X-1", Some(none)), key("X-1", None), "{none:?}");
        }
        assert!(key(" ", Some("0")).is_unknown());
        assert!(!key("", Some("1")).is_unknown());
        assert_ne!(key("", Some("1")), key("1", None));

        let mut both = shots(&[(0, 0), (1, 10), (2, 300), (3, 310)]);
        both[1].camera = &C;
        both[3].camera = &C;
        assert_eq!(grouped(&both), [[0, 2], [1, 3]]);
    }

    #[test]
    fn a_camera_that_always_says_zero_has_no_fractions() {
        // Three photos in one second, as such a camera gives them.
        let zeros = shots(&[(0, 5000), (1, 5000), (2, 5000)]);
        assert_eq!(grouped(&zeros), [[0], [1], [2]]);
        assert_eq!(grouped(&zeros[..2]), [[0], [1]]);
        let wide = Stacks::default().group(&shots(&[(0, 0), (1, 1000)]), Duration::from_secs(2));
        assert_eq!(wide.len(), 2);

        // Another camera with real fractions is judged on its own.
        let mut both = shots(&[(0, 5000), (1, 5000), (2, 5000), (3, 5300)]);
        both[0].camera = &B;
        both[1].camera = &B;
        assert_eq!(grouped(&both), [vec![0], vec![1], vec![2, 3]]);
        // One real fraction anywhere proves the zeros right.
        let real = shots(&[(0, 5000), (1, 5000), (2, 5400), (3, 90_000)]);
        assert_eq!(grouped(&real), [vec![0, 1, 2], vec![3]]);
        // Before 1970 too.
        let early = shots(&[(0, -2000), (1, -1700)]);
        assert_eq!(grouped(&early), [[0, 1]]);
    }

    #[test]
    fn times_without_a_fraction_do_not_stack() {
        let mut some = shots(&[(0, 0), (1, 100), (2, 200), (3, 300)]);
        some[1].time = None;
        some[3].time = None;
        assert_eq!(grouped(&some), [vec![0, 2], vec![1], vec![3]]);
    }

    #[test]
    fn a_shot_takes_its_time_from_the_photo() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.jpg"), "x").unwrap();
        let scanned = crate::scan(folder.path(), false);
        let mut photo = scanned.unwrap().into_iter().next().unwrap();
        assert_eq!(Shot::new(&photo, &A).time, None);
        photo.captured = Some(-2);
        assert_eq!(Shot::new(&photo, &A).time, None);
        photo.captured_nanos = Some(250_000_000);
        assert_eq!(Shot::new(&photo, &A).time, Some(-1_750_000_000));
    }

    #[test]
    fn a_stack_keeps_its_identity_while_photos_join_and_leave() {
        let mut stacks = Stacks::default();
        let all = shots(&[(0, 0), (1, 400), (2, 800), (3, 5000), (4, 5100)]);
        let first = stacks.group(&all, GAP);
        let (a, b) = (first[0].id.unwrap(), first[1].id.unwrap());
        assert_ne!(a, b);
        assert_eq!(stacks.group(&all, GAP), first);

        // A photo comes in front, and the one that was first leaves.
        let moved = shots(&[(9, 100), (1, 400), (2, 800), (3, 5000), (4, 5100)]);
        let ids = |stacks: &[Stack]| stacks.iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(&stacks.group(&moved, GAP)), [Some(a), Some(b)]);

        // A filter hides the middle: two photos on their own, then back.
        let apart = shots(&[(0, 0), (2, 800), (4, 5100)]);
        assert_eq!(ids(&stacks.group(&apart, GAP)), [None, None, None]);
        assert_eq!(ids(&stacks.group(&all, GAP)), [Some(a), Some(b)]);
        assert_eq!(stacks.group(&[], GAP), []);
        assert_eq!(ids(&stacks.group(&all, GAP)), [Some(a), Some(b)]);
    }

    #[test]
    fn stacks_that_part_or_join_never_share_an_identity() {
        let mut stacks = Stacks::default();
        let times: [(u32, i128); 5] = [(0, 0), (1, 100), (2, 700), (3, 800), (4, 900)];
        let second = Duration::from_secs(1);
        let whole = stacks.group(&shots(&times), second)[0].id;
        // The larger part keeps it.
        let parts = stacks.group(&shots(&times), GAP);
        assert_eq!(numbers(&parts), [vec![0, 1], vec![2, 3, 4]]);
        assert_eq!(parts[1].id, whole);
        assert!(parts[0].id.is_some() && parts[0].id != whole);
        // Joined again, most photos say the same.
        assert_eq!(stacks.group(&shots(&times), second)[0].id, whole);
    }

    #[test]
    fn the_front_is_the_first_of_the_highest_rated() {
        let stack = Stack {
            id: None,
            photos: [0, 1, 2, 3].map(PhotoId).to_vec(),
        };
        let front = |ratings: [Option<Rating>; 4]| stack.front(|id| ratings[id.0 as usize]).0;
        let stars = |n| Some(Rating::Stars(n));
        let rejected = Some(Rating::Rejected);
        assert_eq!(front([None; 4]), 0);
        assert_eq!(front([None, stars(2), stars(4), stars(4)]), 2);
        assert_eq!(front([stars(0), None, rejected, stars(0)]), 0);
        assert_eq!(front([rejected, None, stars(0), None]), 1);
        assert_eq!(front([rejected; 4]), 0);
    }

    /// Work that grows with the square of the number would take minutes.
    #[test]
    fn large_folders_are_grouped_in_linear_time() {
        let count = 300_000;
        let cameras = [&*A, &*B, &*C];
        let many: Vec<Shot> = (0..count)
            .map(|n| Shot {
                id: PhotoId(n),
                time: Some(i128::from(n / 112 * 60_000 + n % 112 * 30) * 1_000_000),
                camera: cameras[n as usize % 3],
            })
            .collect();
        let mut stacks = Stacks::default();
        let first = stacks.group(&many, GAP);
        assert_eq!(stacks.group(&many, GAP), first);
        assert_eq!(first.len(), (count.div_ceil(112) * 3) as usize);
        let one = grouped(&shots(
            &(0..112)
                .map(|n| (n, i128::from(n) * 33))
                .collect::<Vec<_>>(),
        ));
        assert_eq!(one, [(0..112).collect::<Vec<_>>()]);
    }
}
