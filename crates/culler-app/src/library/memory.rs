//! The images held in memory.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use culler_core::PhotoId;
use culler_image::PixelBuf;

use crate::jobs::{Look, Size};

pub(super) type ImageKey = (PhotoId, Size, Look);

/// Images up to a number of bytes, of which the least recently used go first.
pub(super) struct Memory {
    limit: usize,
    used: usize,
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
            limit,
            used: 0,
            images: HashMap::new(),
            by_age: BTreeMap::new(),
            clock: 0,
        }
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

    /// Adds an image and removes others until it fits. One that is larger than
    /// the limit is kept alone, since it is about to be shown.
    pub fn insert(&mut self, key: ImageKey, image: Arc<PixelBuf>, revision: u64) {
        self.remove(key);
        self.used += image.rgb.len();
        while self.used > self.limit
            && let Some((_, &oldest)) = self.by_age.first_key_value()
        {
            self.remove(oldest);
        }
        self.clock += 1;
        self.by_age.insert(self.clock, key);
        let entry = Entry {
            image,
            revision,
            last_used: self.clock,
        };
        self.images.insert(key, entry);
    }

    /// Removes the least recently used images until all together are within
    /// `limit`, but none that `keep` names, also if those alone are more.
    pub fn trim(&mut self, limit: usize, keep: impl Fn(ImageKey) -> bool) {
        let mut left = self.used;
        let mut dropped = Vec::new();
        for key in self.by_age.values() {
            if left <= limit {
                break;
            }
            if keep(*key) {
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
            self.used -= entry.image.rgb.len();
            self.by_age.remove(&entry.last_used);
        }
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
    fn trimming_drops_the_oldest_but_nothing_to_be_kept() {
        let mut memory = Memory::new(1000);
        let full = (PhotoId(0), Size::Full, Look::Edited);
        memory.insert(full, image(100), 1);
        for photo in 1..5 {
            memory.insert(key(photo), image(30), 1);
        }
        memory.trim(220, |key| key == full);
        assert_eq!(memory.used, 220);
        memory.get(key(1));
        memory.trim(170, |key| key == full);
        let kept = [1, 2, 3, 4].map(|photo| memory.get(key(photo)).is_some());
        assert_eq!(kept, [true, false, false, true]);
        memory.trim(10, |key| key == full);
        assert_eq!((memory.used, memory.get(full).is_some()), (100, true));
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
