//! The images held in memory.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use culler_core::PhotoId;
use culler_image::PixelBuf;

use crate::jobs::{Look, Origin, Size};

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
    origin: Origin,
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

    /// What the image under `key` was made from.
    pub fn origin(&self, key: ImageKey) -> Option<Origin> {
        self.images.get(&key).map(|entry| entry.origin)
    }

    /// Adds an image and removes others until it fits. One that is larger than
    /// the limit is kept alone, since it is about to be shown.
    pub fn insert(&mut self, key: ImageKey, image: Arc<PixelBuf>, origin: Origin, revision: u64) {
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
            origin,
            revision,
            last_used: self.clock,
        };
        self.images.insert(key, entry);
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
            memory.insert(key(photo), image(30), Origin::File, 1);
        }
        memory.get(key(0));
        memory.insert(key(3), image(40), Origin::File, 1);
        let kept = [0, 1, 2, 3].map(|photo| memory.get(key(photo)).is_some());
        assert_eq!(kept, [true, false, true, true]);
        assert_eq!(memory.used, 100);
    }

    #[test]
    fn a_new_version_replaces_the_old_one() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), Origin::File, 1);
        memory.insert(key(1), image(70), Origin::File, 2);
        assert_eq!(memory.get(key(1)).unwrap().1, 2);
        assert_eq!(memory.used, 70);
        memory.retain(|_| false);
        assert_eq!((memory.used, memory.by_age.len()), (0, 0));
    }

    #[test]
    fn an_image_over_the_limit_is_kept_alone() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), Origin::File, 1);
        memory.insert(key(2), image(500), Origin::File, 1);
        assert!(memory.get(key(1)).is_none());
        assert!(memory.get(key(2)).is_some());
        memory.insert(key(3), image(60), Origin::File, 1);
        assert_eq!(memory.used, 60);
    }
}
