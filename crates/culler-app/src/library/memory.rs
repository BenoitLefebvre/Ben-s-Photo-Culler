//! The images held in memory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use culler_core::PhotoId;
use culler_image::PixelBuf;

use crate::jobs::{Look, Size};

pub(crate) type ImageKey = (PhotoId, Size, Look);

/// Images up to a number of bytes, of which the least recently used go first.
/// Those of photos on screen or next to it stay, even if they are more.
pub(crate) struct Memory {
    /// The most there may ever be.
    most: usize,
    /// The same for now, since work needs memory too.
    limit: usize,
    used: usize,
    /// The photos on screen or next to it, and the bytes of their images.
    shown: HashSet<PhotoId>,
    kept: usize,
    /// The bytes of images on their way from the workers.
    coming: usize,
    /// Images removed, to be freed without holding the lock.
    dropped: Vec<Arc<PixelBuf>>,
    images: HashMap<ImageKey, Entry>,
    /// The keys by when they were last used.
    by_age: BTreeMap<u64, ImageKey>,
    clock: u64,
}

struct Entry {
    image: Arc<PixelBuf>,
    /// The state of the photo that the image shows.
    revision: u64,
    last_used: u64,
}

impl Memory {
    pub fn new(limit: usize) -> Self {
        Self {
            most: limit,
            limit,
            used: 0,
            shown: HashSet::new(),
            kept: 0,
            coming: 0,
            dropped: Vec::new(),
            images: HashMap::new(),
            by_age: BTreeMap::new(),
            clock: 0,
        }
    }

    #[cfg(test)]
    pub fn used(&self) -> usize {
        self.used
    }

    /// The image and its revision. It then counts as just used.
    pub fn get(&mut self, key: ImageKey) -> Option<(Arc<PixelBuf>, u64)> {
        let entry = self.images.get_mut(&key)?;
        self.clock += 1;
        self.by_age.remove(&entry.last_used);
        self.by_age.insert(self.clock, key);
        entry.last_used = self.clock;
        Some((Arc::clone(&entry.image), entry.revision))
    }

    /// Adds an image and removes others until all fit. One that is larger than
    /// the limit is kept alone, since it is about to be shown.
    pub fn insert(&mut self, key: ImageKey, image: Arc<PixelBuf>, revision: u64) {
        self.remove(key);
        let bytes = image.rgb.len();
        self.used += bytes;
        if self.shown.contains(&key.0) {
            self.kept += bytes;
        }
        self.trim();
        self.clock += 1;
        self.by_age.insert(self.clock, key);
        let entry = Entry {
            image,
            revision,
            last_used: self.clock,
        };
        self.images.insert(key, entry);
    }

    /// Says which photos are on screen or next to it.
    pub fn set_shown(&mut self, shown: impl IntoIterator<Item = PhotoId>) {
        self.shown = shown.into_iter().collect();
        let kept = self.images.iter().filter(|(key, _)| self.is_shown(key));
        self.kept = kept.map(|(_, entry)| entry.image.rgb.len()).sum();
    }

    fn is_shown(&self, key: &ImageKey) -> bool {
        self.shown.contains(&key.0)
    }

    /// The bytes that stay whatever the limit is.
    pub fn held(&self) -> usize {
        self.kept + self.coming
    }

    /// Counts an image that a worker sends to the library, which may take a
    /// while to look: it does so only when the window draws.
    pub fn expect(&mut self, bytes: usize) {
        self.coming += bytes;
        self.trim();
    }

    /// Ends what `expect` began.
    pub fn arrived(&mut self, bytes: usize) {
        self.coming = self.coming.saturating_sub(bytes);
    }

    /// Changes the limit, but never beyond the first one.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.min(self.most);
        self.trim();
    }

    /// Removes the least recently used images until the others are within the
    /// limit, but none of photos on screen or next to it: they would be loaded
    /// again at once.
    fn trim(&mut self) {
        let mut left = self.used + self.coming;
        let mut dropped = Vec::new();
        for key in self.by_age.values() {
            if left <= self.limit {
                break;
            }
            if self.is_shown(key) {
                continue;
            }
            left -= self.images[key].image.rgb.len();
            dropped.push(*key);
        }
        for key in dropped {
            self.remove(key);
        }
    }

    fn remove(&mut self, key: ImageKey) {
        if let Some(entry) = self.images.remove(&key) {
            let bytes = entry.image.rgb.len();
            self.used -= bytes;
            if self.is_shown(&key) {
                self.kept -= bytes;
            }
            self.by_age.remove(&entry.last_used);
            self.dropped.push(entry.image);
        }
    }

    /// The images removed since the last time.
    pub fn take_dropped(&mut self) -> Vec<Arc<PixelBuf>> {
        std::mem::take(&mut self.dropped)
    }

    pub fn retain(&mut self, keep: impl Fn(ImageKey) -> bool) {
        let dropped: Vec<_> = self.images.keys().copied().filter(|&k| !keep(k)).collect();
        for key in dropped {
            self.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(photo: u32) -> ImageKey {
        (PhotoId(photo), Size::Grid, Look::Edited)
    }

    fn image(bytes: usize) -> Arc<PixelBuf> {
        Arc::new(PixelBuf {
            rgb: vec![0; bytes],
            ..PixelBuf::default()
        })
    }

    #[test]
    fn the_least_recently_used_images_go_first() {
        let mut memory = Memory::new(100);
        for photo in 0..3 {
            memory.insert(key(photo), image(30), 1);
        }
        memory.get(key(0));
        memory.insert(key(3), image(40), 1);
        let kept = [0, 1, 2, 3].map(|photo| memory.get(key(photo)).is_some());
        assert_eq!(kept, [true, false, true, true]);
        assert_eq!(memory.used, 100);
    }

    #[test]
    fn a_new_version_replaces_the_old_one() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), 1);
        memory.insert(key(1), image(70), 2);
        assert_eq!(memory.get(key(1)).unwrap().1, 2);
        assert_eq!(memory.used, 70);
        memory.retain(|_| false);
        assert_eq!((memory.used, memory.by_age.len()), (0, 0));
    }

    #[test]
    fn less_room_drops_the_oldest_but_nothing_on_screen() {
        let mut memory = Memory::new(1000);
        let full = (PhotoId(0), Size::Full, Look::Edited);
        memory.insert(full, image(100), 1);
        memory.set_shown([PhotoId(0)]);
        for photo in 1..5 {
            memory.insert(key(photo), image(30), 1);
        }
        memory.set_limit(220);
        assert_eq!(memory.used, 220);
        memory.get(key(1));
        memory.set_limit(170);
        let kept = [1, 2, 3, 4].map(|photo| memory.get(key(photo)).is_some());
        assert_eq!(kept, [true, false, false, true]);
        memory.set_limit(10);
        assert_eq!((memory.used, memory.get(full).is_some()), (100, true));
        assert_eq!(memory.take_dropped().len(), 4);
        // Its place is free again once it is no longer shown.
        assert_eq!(memory.held(), 100);
        memory.set_shown([]);
        assert_eq!(memory.held(), 0);
        memory.set_limit(5000);
        for photo in 1..12 {
            memory.insert(key(photo), image(100), 1);
        }
        assert_eq!(memory.used, 1000, "no more than at first");
    }

    /// While the window is hidden, nobody takes them.
    #[test]
    fn images_on_their_way_take_the_place_of_others() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), 1);
        memory.insert(key(2), image(40), 1);
        memory.expect(30);
        assert!(memory.get(key(1)).is_none());
        assert_eq!((memory.used, memory.held()), (40, 30));
        memory.arrived(30);
        memory.insert(key(3), image(30), 1);
        assert_eq!((memory.used, memory.held()), (70, 0));
    }

    #[test]
    fn an_image_over_the_limit_is_kept_alone() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), 1);
        memory.insert(key(2), image(500), 1);
        assert!(memory.get(key(1)).is_none());
        assert!(memory.get(key(2)).is_some());
        memory.insert(key(3), image(60), 1);
        assert_eq!(memory.used, 60);
    }
}
