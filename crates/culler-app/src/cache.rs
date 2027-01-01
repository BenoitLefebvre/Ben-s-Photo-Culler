//! Rendered images kept compressed in memory, so that none has to be decoded
//! twice while there is room. For worker threads only: they compress and
//! decompress, and the lock is never held for that.
//!
//! Each image is a JPEG in Display P3. It stays when another folder is opened.
//! Nothing is written to the disk.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use blake3::{Hash, Hasher};
use culler_image::{ColorShift, PixelBuf, returnable, returnable_size};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageFormat};

use crate::clipping::Packed;
use crate::jobs::{Facts, Look, Origin, Recipe, Size, Source};

/// Part of every key. Raise it when the same photo and edits give other pixels
/// than before.
const RENDERER_VERSION: u32 = 4;

const QUALITY: u8 = 92;

/// What the image of `source` in this form is stored under.
pub(crate) fn key(source: &Source, recipe: &Recipe, size: Size, look: Look) -> Hash {
    let mut hasher = Hasher::new();
    // The length in front keeps neighbouring values apart.
    let mut add = |bytes: &[u8]| {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    add(&RENDERER_VERSION.to_le_bytes());
    add(source.path.as_os_str().as_encoded_bytes());
    add(&source.size.to_le_bytes());
    let (before, since) = match source.modified.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since) => (false, since),
        Err(error) => (true, error.duration()),
    };
    add(&[u8::from(before)]);
    add(&since.as_nanos().to_le_bytes());
    add(&[size as u8, look as u8, recipe.orientation.unwrap_or(0)]);
    let develop = recipe.develop.as_ref();
    if let Some(crop) = develop.and_then(|d| d.crop) {
        add(b"crop");
        for value in [crop.left, crop.top, crop.right, crop.bottom, crop.angle] {
            add(&value.to_le_bytes());
        }
    }
    if look != Look::Original
        && let Some(develop) = develop
    {
        add(b"fields");
        for (name, value) in &develop.fields {
            add(name.as_bytes());
            add(value.as_bytes());
        }
        add(b"curves");
        for (name, points) in &develop.curves {
            add(name.as_bytes());
            add(&points.len().to_le_bytes());
            for (x, y) in points {
                add(&x.to_le_bytes());
                add(&y.to_le_bytes());
            }
        }
        add(b"look");
        add(develop.look_name.as_deref().unwrap_or("").as_bytes());
    }
    hasher.finalize()
}

/// Another name for an image, because the photo was moved.
pub(crate) struct Rename {
    pub from: Hash,
    pub to: Hash,
    pub source: Arc<Source>,
}

/// Images up to a number of bytes, of which the least recently used go first.
pub(crate) struct Cache {
    limit: usize,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    images: HashMap<Hash, Entry>,
    /// The keys by when they were last used.
    by_age: BTreeMap<u64, Hash>,
    used: usize,
    clock: u64,
    /// What it does without for now, see `give_way`.
    lent: usize,
    /// What goes for that is to be made again afterwards.
    is_noting: bool,
    /// The photos of such images.
    missing: Vec<Arc<Source>>,
    /// Images removed, to be freed without holding the lock.
    dropped: Vec<Stored>,
    /// The open folder for which there was no more room.
    full_for: Option<Arc<Path>>,
}

struct Entry {
    stored: Stored,
    source: Arc<Source>,
    last_used: u64,
}

/// An image and what is known of it.
#[derive(Clone)]
struct Stored {
    /// Made with `returnable`, so that others can have the memory if it goes.
    jpeg: Arc<Vec<u8>>,
    origin: Origin,
    marks: Option<Arc<Packed>>,
    shift: Option<ColorShift>,
}

impl Stored {
    fn bytes(&self) -> usize {
        returnable_size(self.jpeg.len()) + self.marks.as_ref().map_or(0, |marks| marks.bytes())
    }
}

impl State {
    /// The image stored under `key`, which then counts as just used.
    fn get(&mut self, key: &Hash) -> Option<Stored> {
        let entry = self.images.get_mut(key)?;
        self.clock += 1;
        self.by_age.remove(&entry.last_used);
        self.by_age.insert(self.clock, *key);
        entry.last_used = self.clock;
        Some(entry.stored.clone())
    }

    fn remove(&mut self, key: &Hash) {
        if let Some(entry) = self.images.remove(key) {
            self.used -= entry.stored.bytes();
            self.by_age.remove(&entry.last_used);
            self.dropped.push(entry.stored);
        }
    }

    fn note_missing(&mut self, source: &Arc<Source>) {
        if self.lent > 0 && self.is_noting {
            self.missing.push(Arc::clone(source));
        }
    }

    fn insert(&mut self, key: Hash, stored: Stored, source: Arc<Source>) {
        self.clock += 1;
        self.used += stored.bytes();
        self.by_age.insert(self.clock, key);
        let last_used = self.clock;
        let entry = Entry {
            stored,
            source,
            last_used,
        };
        self.images.insert(key, entry);
    }

    /// Removes the least recently used images until there are `room` bytes for
    /// the others, but none of a photo in the folder open for `kept`. If that is
    /// not enough, it removes nothing and returns false.
    fn shrink(&mut self, room: usize, kept: Option<&Source>) -> bool {
        let mut left = self.used;
        let mut removed = Vec::new();
        for key in self.by_age.values() {
            if left <= room {
                break;
            }
            let entry = &self.images[key];
            if kept.is_none_or(|kept| !kept.is_with(&entry.source.path)) {
                left -= entry.stored.bytes();
                removed.push(*key);
            }
        }
        if left > room {
            return false;
        }
        for key in &removed {
            let source = Arc::clone(&self.images[key].source);
            self.note_missing(&source);
            self.remove(key);
        }
        true
    }
}

/// Frees what was removed, which may take a while, once others can go on.
fn free_unlocked(mut state: MutexGuard<'_, State>) {
    let dropped = std::mem::take(&mut state.dropped);
    drop(state);
    drop(dropped);
}

impl Cache {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The image stored under `key`, which then counts as just used.
    pub fn load(&self, key: &Hash) -> Option<(PixelBuf, Facts)> {
        let stored = self.lock().get(key)?;
        let image = image::load_from_memory_with_format(&stored.jpeg, ImageFormat::Jpeg);
        let image = image.ok()?.into_rgb8();
        let image = PixelBuf {
            width: image.width(),
            height: image.height(),
            rgb: image.into_raw(),
        };
        let facts = Facts {
            origin: stored.origin,
            marks: stored.marks.map(|marks| Arc::new(marks.unpack())),
            brightness: None,
            shift: stored.shift,
        };
        Some((image, facts))
    }

    /// Whether there is an image under `key`. If so, it counts as just used.
    pub fn touch(&self, key: &Hash) -> bool {
        self.lock().get(key).is_some()
    }

    /// Stores an image of `source`, in place of the least recently used ones if
    /// there is no room. If nobody is waiting for it, that is, unless it
    /// `is_wanted`, it takes the place only of images of other folders. Else
    /// filling a folder that is too large would go round in circles.
    pub fn store(
        &self,
        key: Hash,
        image: &PixelBuf,
        facts: &Facts,
        source: &Arc<Source>,
        is_wanted: bool,
    ) {
        let mut jpeg = returnable();
        let encoded = JpegEncoder::new_with_quality(&mut jpeg, QUALITY).encode(
            &image.rgb,
            image.width,
            image.height,
            ExtendedColorType::Rgb8,
        );
        // Without its image, the photo is only decoded more often.
        if encoded.is_err() {
            return;
        }
        let stored = Stored {
            jpeg: Arc::new(jpeg),
            origin: facts.origin,
            marks: facts.marks.as_ref().map(|marks| Arc::new(marks.pack())),
            shift: facts.shift,
        };
        let mut state = self.lock();
        let limit = self.limit.saturating_sub(state.lent);
        let Some(room) = limit.checked_sub(stored.bytes()) else {
            return;
        };
        state.remove(&key);
        let kept = (!is_wanted).then_some(&**source);
        if state.shrink(room, kept) {
            state.insert(key, stored, Arc::clone(source));
        } else if state.lent == 0 {
            state.full_for = Some(Arc::clone(&source.root));
        } else {
            state.note_missing(source);
        }
        free_unlocked(state);
    }

    /// Does without so many of its bytes from now on, for work that needs them.
    /// `lent` is asked under the lock, so that the last answer counts. It also says
    /// whether `take_missing` is to tell what went. That must not be so for the
    /// work of making it again, which would never end.
    pub fn give_way(&self, lent: impl FnOnce() -> (usize, bool)) {
        let mut state = self.lock();
        (state.lent, state.is_noting) = lent();
        let limit = self.limit.saturating_sub(state.lent);
        state.shrink(limit, None);
        free_unlocked(state);
    }

    /// The photos of which images went or were not kept while the room was lent.
    /// None as long as it is.
    pub fn take_missing(&self) -> Vec<Arc<Source>> {
        let mut state = self.lock();
        match state.lent {
            0 => std::mem::take(&mut state.missing),
            _ => Vec::new(),
        }
    }

    /// Keeps images under other names. They are as old as before. All moves of a
    /// lot have to come at once, since photos may have swapped their names.
    pub fn rename(&self, renames: &[Rename]) {
        let mut state = self.lock();
        let taken: Vec<_> = renames
            .iter()
            .map(|rename| state.images.remove(&rename.from))
            .collect();
        for (Rename { to, source, .. }, entry) in renames.iter().zip(taken) {
            let Some(entry) = entry else { continue };
            state.remove(to);
            state.by_age.insert(entry.last_used, *to);
            let source = Arc::clone(source);
            state.images.insert(*to, Entry { source, ..entry });
        }
        free_unlocked(state);
    }

    /// Removes all images of the photos at these places.
    pub fn remove_photos(&self, places: &HashSet<PathBuf>) {
        let mut state = self.lock();
        let images = state.images.iter();
        let theirs = images.filter(|(_, entry)| places.contains(&entry.source.path));
        let theirs: Vec<_> = theirs.map(|(key, _)| *key).collect();
        for key in &theirs {
            state.remove(key);
        }
        free_unlocked(state);
    }

    /// Whether there is no more room for images that nobody is waiting for,
    /// while the folder at `root` is open. `root` is that of a [`Source`].
    pub fn is_full(&self, root: &Arc<Path>) -> bool {
        let state = self.lock();
        let full_for = state.full_for.as_ref();
        full_for.is_some_and(|full| Arc::ptr_eq(full, root))
    }

    /// Fills all the room, as if with images of another folder.
    #[cfg(test)]
    pub fn fill(&self) {
        const EACH: usize = 300_000;
        let source = Arc::new(Source {
            path: "/elsewhere/a.jpg".into(),
            root: Path::new("/elsewhere").into(),
            is_recursive: false,
            size: 0,
            modified: SystemTime::UNIX_EPOCH,
        });
        for n in 0..self.limit / EACH {
            let key = blake3::hash(&n.to_le_bytes());
            let mut jpeg = returnable();
            jpeg.resize(EACH, 1);
            let stored = Stored {
                jpeg: Arc::new(jpeg),
                origin: Origin::File,
                marks: None,
                shift: None,
            };
            self.lock().insert(key, stored, Arc::clone(&source));
        }
    }

    /// How many images there are, and their bytes.
    pub fn usage(&self) -> (usize, usize) {
        let state = self.lock();
        (state.images.len(), state.used)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    use culler_xmp::{Crop, Develop};

    use super::*;
    use crate::clipping::Marks;

    const PLENTY: usize = 1 << 30;
    const FACTS: Facts = Facts {
        origin: Origin::CameraJpeg,
        marks: None,
        brightness: None,
        shift: None,
    };

    fn image(level: u8) -> PixelBuf {
        PixelBuf {
            width: 30,
            height: 20,
            rgb: vec![level; 30 * 20 * 3],
        }
    }

    fn number(n: u32) -> Hash {
        blake3::hash(&n.to_le_bytes())
    }

    fn photo_in(root: &Arc<Path>) -> Arc<Source> {
        Arc::new(Source {
            path: root.join("a.cr3"),
            root: Arc::clone(root),
            is_recursive: true,
            size: 0,
            modified: SystemTime::UNIX_EPOCH,
        })
    }

    fn folder(path: &str) -> Arc<Path> {
        PathBuf::from(path).into()
    }

    /// The bytes of one `image(0)`.
    fn one() -> usize {
        let cache = Cache::new(PLENTY);
        let source = photo_in(&folder("/p"));
        cache.store(number(0), &image(0), &FACTS, &source, true);
        cache.usage().1
    }

    #[test]
    fn an_image_comes_back() {
        let cache = Cache::new(PLENTY);
        let source = photo_in(&folder("/p"));
        assert_eq!(cache.load(&number(1)), None);
        assert!(!cache.touch(&number(1)));
        for level in [10, 90] {
            cache.store(number(1), &image(level), &FACTS, &source, true);
        }
        let (found, facts) = cache.load(&number(1)).unwrap();
        assert_eq!(facts.origin, FACTS.origin);
        assert_eq!((found.width, found.height), (30, 20));
        assert!(found.rgb.iter().all(|v| v.abs_diff(90) <= 2));
        assert_eq!(cache.load(&number(2)), None);
        assert_eq!(cache.usage().0, 1);
    }

    #[test]
    fn images_follow_photos_that_swap_their_names() {
        let cache = Cache::new(PLENTY);
        let source = photo_in(&folder("/p"));
        for (n, level) in [(1, 10), (2, 90), (3, 200)] {
            cache.store(number(n), &image(level), &FACTS, &source, true);
        }
        let before = cache.usage();
        let rename = |from, to| Rename {
            from: number(from),
            to: number(to),
            source: Arc::clone(&source),
        };
        cache.rename(&[rename(1, 2), rename(2, 1), rename(3, 4), rename(5, 6)]);
        assert_eq!(cache.usage(), before);
        for (n, level) in [(1, 90), (2, 10), (4, 200)] {
            let (found, _) = cache.load(&number(n)).unwrap();
            assert!(found.rgb[0].abs_diff(level) <= 2, "{n}");
        }
        assert!(!cache.touch(&number(3)) && !cache.touch(&number(6)));
    }

    #[test]
    fn thousands_of_images_stay_within_the_limit_and_the_oldest_go_first() {
        const COUNT: u32 = 6500;
        let size = one();
        let cache = Cache::new(size * 1000 + size / 2);
        let source = photo_in(&folder("/p"));
        for n in 0..COUNT {
            cache.store(number(n), &image(0), &FACTS, &source, true);
            assert!(cache.usage().1 <= cache.limit);
            // Used all the time, in one way or the other.
            assert!(cache.load(&number(0)).is_some(), "{n}");
            assert!(n < 1 || cache.touch(&number(1)), "{n}");
        }
        assert_eq!(cache.usage(), (1000, size * 1000));
        let kept = (2..COUNT).filter(|&n| cache.touch(&number(n)));
        assert!(kept.eq(COUNT - 998..COUNT));
    }

    #[test]
    fn filling_stops_instead_of_replacing_images_of_the_same_folder() {
        let size = one();
        let cache = Cache::new(size * 4);
        let (first, second) = (folder("/p/first"), folder("/p/second"));
        let fill = |root: &Arc<Path>, numbers: std::ops::Range<u32>| {
            for n in numbers {
                cache.store(number(n), &image(0), &FACTS, &photo_in(root), false);
            }
        };
        let kept = |numbers: std::ops::Range<u32>| -> Vec<u32> {
            let state = cache.lock();
            numbers
                .filter(|&n| state.images.contains_key(&number(n)))
                .collect()
        };
        fill(&first, 0..4);
        assert!(!cache.is_full(&first));
        fill(&first, 4..6);
        assert!(cache.is_full(&first));
        assert_eq!(kept(0..6), [0, 1, 2, 3]);
        // What somebody waits for has its place all the same.
        let source = photo_in(&first);
        cache.store(number(6), &image(0), &FACTS, &source, true);
        assert_eq!(kept(0..7), [1, 2, 3, 6]);
        assert!(cache.is_full(&first));

        // Another folder replaces those, until all are its own.
        assert!(!cache.is_full(&second));
        fill(&second, 10..12);
        assert_eq!(kept(0..12), [3, 6, 10, 11]);
        assert!(!cache.is_full(&second));
        fill(&second, 12..20);
        assert_eq!(kept(0..20), [10, 11, 12, 13]);
        assert!(cache.is_full(&second));
        // Opened anew, there may be room again.
        assert!(!cache.is_full(&folder("/p/second")));
    }

    #[test]
    fn subfolders_count_only_if_they_are_open_too() {
        let size = one();
        let (parent, inside) = (folder("/p"), folder("/p/inside"));
        for (is_recursive, expected) in [(true, [0, 1]), (false, [10, 11])] {
            let cache = Cache::new(size * 2);
            for n in 0..2 {
                cache.store(number(n), &image(0), &FACTS, &photo_in(&inside), false);
            }
            for n in 10..13 {
                let source = Source {
                    path: parent.join("b.cr3"),
                    root: Arc::clone(&parent),
                    is_recursive,
                    size: 0,
                    modified: SystemTime::UNIX_EPOCH,
                };
                cache.store(number(n), &image(0), &FACTS, &Arc::new(source), false);
            }
            assert!(cache.is_full(&parent));
            let state = cache.lock();
            let is_kept = |n: &u32| state.images.contains_key(&number(*n));
            assert!((0..13).filter(is_kept).eq(expected), "{is_recursive}");
        }
    }

    #[test]
    fn an_image_that_finds_too_little_room_removes_nothing() {
        let size = one();
        let cache = Cache::new(size * 3);
        let (first, second) = (folder("/p/first"), folder("/p/second"));
        let store = |n, image: &PixelBuf, root, is_wanted| {
            cache.store(number(n), image, &FACTS, &photo_in(root), is_wanted);
        };
        store(0, &image(0), &first, true);
        store(1, &image(0), &second, true);
        store(2, &image(0), &second, true);
        let noise = (0..60 * 40 * 3).map(|i: u32| (i.wrapping_mul(2654435761) >> 24) as u8);
        let large = PixelBuf {
            width: 60,
            height: 40,
            rgb: noise.collect(),
        };
        store(3, &large, &second, false);
        store(4, &large, &second, true);
        assert_eq!(cache.usage(), (3, size * 3));
    }

    #[test]
    fn workers_share_it() {
        let size = one();
        let cache = Cache::new(size * 20);
        let root = folder("/p");
        thread::scope(|scope| {
            for worker in 0..8 {
                let (cache, root) = (&cache, &root);
                scope.spawn(move || {
                    for n in 0..200 {
                        let n = (n * 7 + worker) % 40;
                        if cache.load(&number(n)).is_none() {
                            let source = photo_in(root);
                            let is_wanted = n % 3 > 0;
                            cache.store(number(n), &image(0), &FACTS, &source, is_wanted);
                        }
                        assert!(cache.usage().1 <= cache.limit);
                    }
                });
            }
        });
        let state = cache.lock();
        assert_eq!(state.used, state.images.len() * size);
        assert_eq!(state.by_age.len(), state.images.len());
    }

    #[test]
    fn the_key_covers_everything_that_changes_the_image() {
        let source = |path: &str, size, seconds| Source {
            path: path.into(),
            root: Arc::from(Path::new("/p")),
            is_recursive: false,
            size,
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(seconds),
        };
        let recipe = |orientation, develop| Recipe::new(orientation, develop);
        let develop = |crop: Option<f32>, fields: &[(&str, &str)]| {
            let fields = fields.iter().map(|&(k, v)| (k.to_owned(), v.to_owned()));
            Some(Develop {
                crop: crop.map(|left| Crop {
                    left,
                    top: 0.0,
                    right: 1.0,
                    bottom: 1.0,
                    angle: 0.0,
                }),
                fields: BTreeMap::from_iter(fields),
                ..Develop::default()
            })
        };
        let bright = [("Exposure2012", "+1.00")];
        let photo = source("/p/a.cr3", 5, 7);
        let plain = recipe(None, None);
        let edited = recipe(None, develop(Some(0.1), &bright));
        let (grid, look) = (Size::Grid, Look::Edited);
        let keys = [
            key(&photo, &plain, grid, look),
            key(&source("/p/b.cr3", 5, 7), &plain, grid, look),
            key(&source("/p/a.cr3", 6, 7), &plain, grid, look),
            key(&source("/p/a.cr3", 5, 8), &plain, grid, look),
            key(&photo, &recipe(Some(6), None), grid, look),
            key(&photo, &edited, grid, look),
            key(&photo, &edited, Size::Large, look),
            key(&photo, &edited, grid, Look::Original),
            key(
                &photo,
                &recipe(None, develop(Some(0.2), &bright)),
                grid,
                look,
            ),
            key(&photo, &recipe(None, develop(None, &bright)), grid, look),
            key(
                &photo,
                &recipe(None, develop(Some(0.1), &[("Exposure2012", "+2.00")])),
                grid,
                look,
            ),
        ];
        for (i, key) in keys.iter().enumerate() {
            assert!(!keys[..i].contains(key), "{i}");
        }
        // The same goes for what is developed from the RAW, which must not pass
        // for one of the others either.
        let looks = [Look::Edited, Look::Original, Look::Developed];
        let of_edited = looks.map(|look| key(&photo, &edited, grid, look));
        assert!(of_edited[0] != of_edited[1] && !of_edited[..2].contains(&of_edited[2]));
        let sharper = recipe(
            None,
            develop(Some(0.1), &[("Exposure2012", "+1.00"), ("Sharpness", "80")]),
        );
        let developed = [
            key(&photo, &plain, grid, Look::Developed),
            key(&photo, &edited, grid, Look::Developed),
            key(&photo, &sharper, grid, Look::Developed),
            key(&photo, &edited, Size::Large, Look::Developed),
            key(&source("/p/b.cr3", 5, 7), &edited, grid, Look::Developed),
        ];
        for (i, key) in developed.iter().enumerate() {
            assert!(!developed[..i].contains(key), "developed {i}");
        }
        // The original look has the crop, but not the other edits.
        let brighter = recipe(None, develop(Some(0.1), &[("Exposure2012", "+2.00")]));
        assert_eq!(
            key(&photo, &edited, grid, Look::Original),
            key(&photo, &brighter, grid, Look::Original)
        );
    }

    #[test]
    fn a_rating_changes_no_key() {
        let photo = photo_in(&folder("/p"));
        let recipe = |rating: &str| {
            let sidecar = format!(
                r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
 xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
 xmlns:xmp="http://ns.adobe.com/xap/1.0/"
 xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
 xmp:Rating="{rating}" crs:ProcessVersion="15.4" crs:Exposure2012="+1.00"/>
</rdf:RDF></x:xmpmeta>"#
            );
            let data = culler_xmp::parse(sidecar.as_bytes()).unwrap();
            assert!(data.develop.is_some());
            Recipe::new(data.orientation, data.develop)
        };
        let (one, five) = (recipe("1"), recipe("5"));
        for look in [Look::Edited, Look::Original, Look::Developed] {
            let key = |recipe| key(&photo, recipe, Size::Grid, look);
            assert_eq!(key(&one), key(&five));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn images_that_give_way_leave_their_memory_to_others() {
        let taken = || crate::platform::memory_of(std::process::id()).unwrap();
        // Tests that run beside this one may take memory just then.
        let is_returned = (0..10).any(|_| {
            let cache = Cache::new(600_000_000);
            cache.fill();
            let before = taken();
            cache.give_way(|| (500_000_000, true));
            taken() + 400_000_000 < before
        });
        assert!(is_returned);
    }

    #[test]
    fn images_give_way_for_a_time() {
        let each = one();
        let cache = Cache::new(4 * each);
        let source = photo_in(&folder("/p"));
        let store = |n| cache.store(number(n), &image(0), &FACTS, &source, false);
        (0..4).for_each(store);
        cache.give_way(|| (2 * each, true));
        assert_eq!(cache.usage(), (2, 2 * each));
        // The oldest went. The folder is not too large, it only seems so.
        assert!(!cache.touch(&number(1)) && cache.touch(&number(2)));
        store(4);
        assert_eq!(cache.usage().0, 2);
        assert!(!cache.is_full(&source.root));
        assert_eq!(cache.take_missing(), []);
        cache.give_way(|| (0, false));
        // Two that went, and one that was not kept.
        assert_eq!(cache.take_missing().len(), 3);
        assert_eq!(cache.take_missing(), []);
        (4..6).for_each(store);
        assert_eq!(cache.usage(), (4, 4 * each));
    }

    #[test]
    fn what_goes_for_other_work_is_not_made_again() {
        let each = one();
        let cache = Cache::new(2 * each);
        let source = photo_in(&folder("/p"));
        let store = |n| cache.store(number(n), &image(0), &FACTS, &source, false);
        (0..2).for_each(store);
        cache.give_way(|| (each, false));
        store(2);
        cache.give_way(|| (0, false));
        assert_eq!(cache.usage().0, 1);
        assert_eq!(cache.take_missing(), []);
    }

    #[test]
    fn marks_are_kept_and_count_as_memory() {
        // Every other pixel, so that they take some.
        let mut picture = image(100);
        for pixel in picture.rgb.as_chunks_mut::<3>().0.iter_mut().step_by(2) {
            *pixel = [255; 3];
        }
        let facts = Facts {
            origin: Origin::RawData,
            marks: Some(Arc::new(Marks::of(&picture))),
            brightness: None,
            shift: None,
        };
        let cache = Cache::new(PLENTY);
        let source = photo_in(&folder("a"));
        cache.store(number(0), &image(0), &FACTS, &source, true);
        let (_, without) = cache.usage();
        cache.store(number(0), &image(0), &facts, &source, true);
        assert!(cache.usage().1 > without);
        let (_, found) = cache.load(&number(0)).unwrap();
        assert_eq!(found.origin, Origin::RawData);
        assert_eq!(found.marks.unwrap().white, 0.5);
        cache.store(number(0), &image(0), &FACTS, &source, true);
        assert_eq!(cache.usage(), (1, without));
    }
}
