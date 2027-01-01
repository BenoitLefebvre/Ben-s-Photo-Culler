//! The images held in memory.

use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use culler_core::PhotoId;
use culler_image::PixelBuf;

use crate::jobs::{Facts, Look, PIECE, Piece, PieceKey, Size, Wish};

pub(crate) type ImageKey = (PhotoId, Size, Look);
/// An image or a piece that is only still to be freed.
pub(crate) type Dropped = Arc<dyn Any + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Image(ImageKey),
    Piece(PieceKey),
}

/// Images up to a number of bytes, of which the least recently used go first.
/// What was just asked for of photos on screen or next to it stays, even if it is
/// more: it would be loaded again at once.
pub(crate) struct Memory {
    /// The most there may ever be.
    most: usize,
    /// The same for now, since work needs memory too.
    limit: usize,
    /// Beyond this, full images of photos next to the screen go as well.
    hard_limit: usize,
    used: usize,
    on_screen: HashSet<PhotoId>,
    near: HashSet<PhotoId>,
    /// What was asked for in this frame or the one before, whether it is there or
    /// not, with the number of the frame.
    asked: HashMap<ImageKey, u64>,
    frame: u64,
    /// The bytes of images on their way from the workers.
    coming: usize,
    /// Images removed, to be freed without holding the lock.
    dropped: Vec<Dropped>,
    images: HashMap<ImageKey, Entry>,
    /// Of photos that are looked at closely, each with when it was last used.
    pieces: HashMap<PieceKey, (Arc<Piece>, u64)>,
    /// The pieces asked for in this frame or the one before, with its number, and
    /// whether they are on screen and not only next to it.
    asked_pieces: HashMap<PieceKey, (u64, bool)>,
    /// What unpacked photos take in their helpers, by the numbers of those.
    reserved: HashMap<u64, usize>,
    /// The keys by when they were last used.
    by_age: BTreeMap<u64, Key>,
    clock: u64,
}

/// How firmly an image stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    Free,
    /// Unless what is on screen needs its place. It takes long to make again, and
    /// may never be looked at.
    Ahead,
    Shown,
}

struct Entry {
    image: Arc<PixelBuf>,
    facts: Facts,
    /// The state of the photo that the image shows.
    revision: u64,
    last_used: u64,
}

impl Entry {
    fn bytes(&self) -> usize {
        self.facts.bytes_with(&self.image)
    }
}

impl Memory {
    pub fn new(limit: usize) -> Self {
        Self {
            most: limit,
            limit,
            hard_limit: usize::MAX,
            used: 0,
            on_screen: HashSet::new(),
            near: HashSet::new(),
            asked: HashMap::new(),
            frame: 0,
            coming: 0,
            dropped: Vec::new(),
            images: HashMap::new(),
            pieces: HashMap::new(),
            asked_pieces: HashMap::new(),
            reserved: HashMap::new(),
            by_age: BTreeMap::new(),
            clock: 0,
        }
    }

    /// The most bytes there may ever be.
    pub fn most(&self) -> usize {
        self.most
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
        self.by_age.insert(self.clock, Key::Image(key));
        entry.last_used = self.clock;
        Some((Arc::clone(&entry.image), entry.revision))
    }

    /// What is known of the image under `key`.
    pub fn facts(&self, key: ImageKey) -> Option<&Facts> {
        self.images.get(&key).map(|entry| &entry.facts)
    }

    /// Which state of the photo the image under `key` shows.
    pub fn revision(&self, key: ImageKey) -> Option<u64> {
        self.images.get(&key).map(|entry| entry.revision)
    }

    /// Adds an image and removes others until all fit. One that is larger than
    /// the limit is kept alone, since it is about to be shown.
    pub fn insert(&mut self, key: ImageKey, image: Arc<PixelBuf>, facts: Facts, revision: u64) {
        self.remove(key);
        self.used += facts.bytes_with(&image);
        self.trim();
        self.clock += 1;
        let entry = Entry {
            image,
            facts,
            revision,
            last_used: self.clock,
        };
        self.by_age.insert(self.clock, Key::Image(key));
        self.images.insert(key, entry);
    }

    /// Begins a frame. What the last one asked for stays, since this one has not
    /// asked yet.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.asked.retain(|_, frame| *frame + 1 >= self.frame);
        let asked = &mut self.asked_pieces;
        asked.retain(|_, (frame, _)| *frame + 1 >= self.frame);
    }

    /// Says which photos are on screen or next to it.
    pub fn set_shown(
        &mut self,
        on_screen: impl IntoIterator<Item = PhotoId>,
        near: impl IntoIterator<Item = PhotoId>,
    ) {
        self.on_screen = on_screen.into_iter().collect();
        self.near = near.into_iter().collect();
    }

    /// Notes that an image is to be shown, now or as soon as it is there. Returns
    /// whether `held` may have changed.
    pub fn ask(&mut self, key: ImageKey) -> bool {
        self.asked.insert(key, self.frame).is_none() && self.images.contains_key(&key)
    }

    fn hold(&self, key: &Key) -> Hold {
        let key = match key {
            Key::Image(key) => key,
            Key::Piece(key) => {
                return match self.asked_pieces.get(key) {
                    None => Hold::Free,
                    Some((_, true)) => Hold::Shown,
                    Some((_, false)) => Hold::Ahead,
                };
            }
        };
        let (photo, size, _) = key;
        if !self.asked.contains_key(key) {
            Hold::Free
        } else if *size == Size::Full && self.near.contains(photo) {
            // Also if its thumbnail is on screen.
            Hold::Ahead
        } else if self.on_screen.contains(photo) || self.near.contains(photo) {
            Hold::Shown
        } else {
            Hold::Free
        }
    }

    /// The bytes that stay within the limit whatever it is.
    pub fn held(&self) -> usize {
        let is_held = |key: &&ImageKey| self.hold(&Key::Image(**key)) != Hold::Free;
        let held = self.asked.keys().filter(is_held);
        let images = held.filter_map(|key| self.images.get(key));
        let images: usize = images.map(Entry::bytes).sum();
        let pieces = self.asked_pieces.keys();
        let pieces = pieces.filter_map(|key| self.pieces.get(key));
        let pieces: usize = pieces.map(|(piece, _)| piece.image.rgb.len()).sum();
        images + pieces + self.coming + self.reserved()
    }

    /// Counts an image that a worker sends to the library, which may take a
    /// while to look: it does so only when the window draws. `set_limits` then
    /// makes room, once the work no longer counts that image too.
    pub fn expect(&mut self, bytes: usize) {
        self.coming += bytes;
    }

    /// Ends what `expect` began.
    pub fn arrived(&mut self, bytes: usize) {
        self.coming = self.coming.saturating_sub(bytes);
    }

    fn reserved(&self) -> usize {
        self.reserved.values().sum()
    }

    /// Counts what a helper will keep of a photo, until `release`.
    pub fn reserve(&mut self, number: u64, bytes: usize) {
        self.reserved.insert(number, bytes);
        self.trim();
    }

    pub fn release(&mut self, number: u64) {
        self.reserved.remove(&number);
    }

    pub fn has_piece(&self, key: &PieceKey) -> bool {
        self.pieces.contains_key(key)
    }

    /// Whether so many more pieces can be held without pushing out others that are.
    pub fn has_room_ahead(&self, pieces: usize) -> bool {
        self.has_room_for(pieces, 0)
    }

    /// The same with so many bytes beside them.
    pub fn has_room_for(&self, pieces: usize, bytes: usize) -> bool {
        const EACH: usize = (PIECE as usize + 2).pow(2) * 3;
        self.held() + pieces * EACH + bytes <= self.limit
    }

    /// Whether pieces were asked for ahead of a photo, and all of them are there.
    pub fn has_pieces_ahead(&self, photo: PhotoId) -> bool {
        let asked = self.asked_pieces.iter();
        let mut asked = asked.filter(|(key, (_, on_screen))| key.photo == photo && !on_screen);
        let all = asked.clone().all(|(key, _)| self.has_piece(key));
        asked.next().is_some() && all
    }

    pub fn insert_piece(&mut self, piece: Arc<Piece>) {
        self.remove_piece(piece.key);
        self.used += piece.image.rgb.len();
        self.trim();
        self.clock += 1;
        self.by_age.insert(self.clock, Key::Piece(piece.key));
        self.pieces.insert(piece.key, (piece, self.clock));
    }

    /// Notes that these pieces are to be shown, or may be soon if not
    /// `on_screen`, and gives those that are there.
    pub fn ask_pieces(
        &mut self,
        keys: impl IntoIterator<Item = PieceKey>,
        on_screen: bool,
    ) -> Vec<Arc<Piece>> {
        let mut found = Vec::new();
        for key in keys {
            self.asked_pieces.insert(key, (self.frame, on_screen));
            if let Some((piece, last_used)) = self.pieces.get_mut(&key) {
                self.clock += 1;
                self.by_age.remove(last_used);
                self.by_age.insert(self.clock, Key::Piece(key));
                *last_used = self.clock;
                found.push(Arc::clone(piece));
            }
        }
        found
    }

    /// The pieces of a photo that are there.
    pub fn pieces_of(&self, photo: PhotoId) -> impl Iterator<Item = &Arc<Piece>> {
        let pieces = self.pieces.values().map(|(piece, _)| piece);
        pieces.filter(move |piece| piece.key.photo == photo)
    }

    /// Of how many pixels the pieces in this state of a photo are, if any are there.
    pub fn size_of_pieces(&self, photo: PhotoId, wish: &Wish) -> Option<(u32, u32)> {
        let of = (photo, wish.revision, wish.by);
        let mut pieces = self.pieces.values().map(|(piece, _)| piece);
        let found = pieces.find(|piece| (piece.key.photo, piece.key.revision, piece.key.by) == of);
        found.map(|piece| piece.size)
    }

    fn remove_piece(&mut self, key: PieceKey) {
        if let Some((piece, last_used)) = self.pieces.remove(&key) {
            self.used -= piece.image.rgb.len();
            self.by_age.remove(&last_used);
            self.dropped.push(piece);
        }
    }

    pub fn retain_pieces(&mut self, keep: impl Fn(&PieceKey) -> bool) {
        let dropped: Vec<_> = self.pieces.keys().copied().filter(|k| !keep(k)).collect();
        for key in dropped {
            self.remove_piece(key);
        }
    }

    /// Changes the limits, but the first never beyond that of `new`.
    pub fn set_limits(&mut self, limit: usize, hard_limit: usize) {
        self.limit = limit.min(self.most);
        self.hard_limit = hard_limit;
        self.trim();
    }

    /// Removes the least recently used images until the others are within the
    /// limits.
    fn trim(&mut self) {
        let mut left = self.used + self.coming + self.reserved();
        let mut dropped = Vec::new();
        for (hold, limit) in [(Hold::Free, self.limit), (Hold::Ahead, self.hard_limit)] {
            for key in self.by_age.values() {
                if left <= limit {
                    break;
                }
                if self.hold(key) == hold {
                    left -= match key {
                        Key::Image(key) => self.images[key].bytes(),
                        Key::Piece(key) => self.pieces[key].0.image.rgb.len(),
                    };
                    dropped.push(*key);
                }
            }
        }
        for key in dropped {
            match key {
                Key::Image(key) => self.remove(key),
                Key::Piece(key) => self.remove_piece(key),
            }
        }
    }

    pub fn remove(&mut self, key: ImageKey) {
        if let Some(entry) = self.images.remove(&key) {
            self.used -= entry.bytes();
            self.by_age.remove(&entry.last_used);
            self.dropped.push(entry.image);
        }
    }

    /// The images removed since the last time.
    pub fn take_dropped(&mut self) -> Vec<Dropped> {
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
    use crate::jobs::{Origin, Pixels};

    const FACTS: Facts = Facts {
        origin: Origin::File,
        marks: None,
        brightness: None,
        shift: None,
    };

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
            memory.insert(key(photo), image(30), FACTS, 1);
        }
        memory.get(key(0));
        memory.insert(key(3), image(40), FACTS, 1);
        let kept = [0, 1, 2, 3].map(|photo| memory.get(key(photo)).is_some());
        assert_eq!(kept, [true, false, true, true]);
        assert_eq!(memory.used, 100);
    }

    #[test]
    fn a_new_version_replaces_the_old_one() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), FACTS, 1);
        memory.insert(key(1), image(70), FACTS, 2);
        assert_eq!(memory.get(key(1)).unwrap().1, 2);
        assert_eq!(memory.used, 70);
        memory.retain(|_| false);
        assert_eq!((memory.used, memory.by_age.len()), (0, 0));
    }

    /// Of so many bytes.
    fn piece(column: u32, bytes: usize) -> Arc<Piece> {
        Arc::new(Piece {
            key: PieceKey {
                photo: PhotoId(1),
                revision: 1,
                by: 1,
                column,
                row: 0,
            },
            size: (1, 1),
            place: culler_image::Frame {
                left: 0,
                top: 0,
                width: 1,
                height: 1,
            },
            image: Arc::new(Pixels::new(1, 1, &vec![0; bytes]).unwrap()),
            group: 0,
        })
    }

    #[test]
    fn pieces_on_screen_stay_and_those_around_go_only_in_need() {
        let mut memory = Memory::new(1000);
        let pieces = [0, 1, 2].map(|column| piece(column, 100));
        let keys = pieces.each_ref().map(|piece| piece.key);
        for piece in pieces {
            memory.insert_piece(piece);
        }
        assert_eq!(memory.ask_pieces([keys[0]], true).len(), 1);
        memory.ask_pieces([keys[1]], false);
        assert_eq!((memory.used(), memory.held()), (300, 200));
        let there = |memory: &Memory| keys.map(|key| memory.has_piece(&key));
        memory.set_limits(0, 1000);
        assert_eq!(there(&memory), [true, true, false]);
        memory.set_limits(0, 0);
        assert_eq!(there(&memory), [true, false, false]);
        assert_eq!(memory.take_dropped().len(), 2);
        // Two frames later, nobody asks for it.
        memory.begin_frame();
        memory.begin_frame();
        assert_eq!(memory.held(), 0);
        memory.insert_piece(piece(0, 70));
        assert_eq!(memory.used(), 70);
        memory.retain_pieces(|_| false);
        assert_eq!((memory.used(), memory.by_age.len()), (0, 0));
    }

    #[test]
    fn what_helpers_keep_takes_room_from_images() {
        let mut memory = Memory::new(100);
        memory.insert(key(0), image(60), FACTS, 1);
        memory.reserve(1, 30);
        assert!(memory.get(key(0)).is_some());
        memory.reserve(2, 30);
        assert!(memory.get(key(0)).is_none());
        assert_eq!(memory.held(), 60);
        assert!(!memory.has_room_ahead(1));
        memory.release(1);
        memory.release(1);
        assert_eq!(memory.held(), 30);
    }

    #[test]
    fn less_room_drops_the_oldest_but_nothing_on_screen() {
        let mut memory = Memory::new(1000);
        let full = (PhotoId(0), Size::Full, Look::Edited);
        memory.insert(full, image(100), FACTS, 1);
        memory.set_shown([PhotoId(0)], []);
        assert!(memory.ask(full) && !memory.ask(full));
        for photo in 1..5 {
            memory.insert(key(photo), image(30), FACTS, 1);
        }
        memory.set_limits(220, 1000);
        assert_eq!(memory.used, 220);
        memory.get(key(1));
        memory.set_limits(170, 1000);
        let kept = [1, 2, 3, 4].map(|photo| memory.get(key(photo)).is_some());
        assert_eq!(kept, [true, false, false, true]);
        memory.set_limits(10, 10);
        assert_eq!((memory.used, memory.get(full).is_some()), (100, true));
        assert_eq!(memory.take_dropped().len(), 4);
        // Its place is free again once it is no longer shown.
        assert_eq!(memory.held(), 100);
        memory.set_shown([], []);
        assert_eq!(memory.held(), 0);
        memory.set_limits(5000, 5000);
        for photo in 1..12 {
            memory.insert(key(photo), image(100), FACTS, 1);
        }
        assert_eq!(memory.used, 1000, "no more than at first");
    }

    /// In the filmstrip, a neighbor of the large photo is on screen, but not with
    /// every pixel.
    #[test]
    fn every_pixel_of_a_neighbor_gives_way_also_if_its_thumbnail_is_on_screen() {
        let mut memory = Memory::new(1000);
        memory.set_shown([PhotoId(1), PhotoId(2)], [PhotoId(2)]);
        let full = |photo| (PhotoId(photo), Size::Full, Look::Edited);
        for key in [full(1), full(2), key(2)] {
            memory.insert(key, image(100), FACTS, 1);
            memory.ask(key);
        }
        assert_eq!(memory.held(), 300);
        memory.set_limits(200, 200);
        let kept = [full(1), full(2), key(2)].map(|key| memory.get(key).is_some());
        assert_eq!(kept, [true, false, true]);
    }

    /// Of a photo on screen, only the look and the sizes that are shown count.
    #[test]
    fn what_is_no_longer_asked_for_goes_even_of_photos_on_screen() {
        let mut memory = Memory::new(1000);
        memory.set_shown([PhotoId(1)], [PhotoId(2)]);
        let of = |photo, look| (PhotoId(photo), Size::Full, look);
        let keys = |look| [of(1, look), of(2, look)];
        for key in keys(Look::Edited).into_iter().chain(keys(Look::Original)) {
            memory.insert(key, image(100), FACTS, 1);
        }
        memory.begin_frame();
        for key in keys(Look::Edited) {
            memory.ask(key);
        }
        // The next frame has begun, but not asked yet.
        memory.begin_frame();
        assert_eq!(memory.held(), 200);
        for key in keys(Look::Original) {
            memory.ask(key);
        }
        memory.begin_frame();
        assert_eq!(memory.held(), 200);
        memory.set_limits(0, 1000);
        let left = |look, memory: &mut Memory| keys(look).map(|key| memory.get(key).is_some());
        assert_eq!(left(Look::Edited, &mut memory), [false, false]);
        assert_eq!(left(Look::Original, &mut memory), [true, true]);
        // What is on screen goes before what may come next.
        memory.set_limits(0, 100);
        assert_eq!(left(Look::Original, &mut memory), [true, false]);
        // Nothing asks for it in the grid.
        memory.begin_frame();
        assert_eq!(memory.held(), 0);
    }

    /// While the window is hidden, nobody takes them.
    #[test]
    fn images_on_their_way_take_the_place_of_others() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), FACTS, 1);
        memory.insert(key(2), image(40), FACTS, 1);
        memory.expect(30);
        memory.set_limits(100, 100);
        assert!(memory.get(key(1)).is_none());
        assert_eq!((memory.used, memory.held()), (40, 30));
        memory.arrived(30);
        memory.insert(key(3), image(30), FACTS, 1);
        assert_eq!((memory.used, memory.held()), (70, 0));
    }

    #[test]
    fn an_image_over_the_limit_is_kept_alone() {
        let mut memory = Memory::new(100);
        memory.insert(key(1), image(60), FACTS, 1);
        memory.insert(key(2), image(500), FACTS, 1);
        assert!(memory.get(key(1)).is_none());
        assert!(memory.get(key(2)).is_some());
        memory.insert(key(3), image(60), FACTS, 1);
        assert_eq!(memory.used, 60);
    }
}
