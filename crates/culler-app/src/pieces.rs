//! The pieces of a photo that is looked at closely, on the graphics chip: one
//! texture for each, over the large image. See [`crate::library::Close`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Rect, TextureHandle, TextureOptions, Vec2, pos2,
};

use crate::jobs::{Piece, PieceKey};
use crate::library::Close;

/// How long to prepare textures in one frame, as for tiles.
const TIME: Duration = Duration::from_millis(5);
/// How long a piece takes to appear. It is a little sharper than what was there.
const FADE: f64 = 0.15;

struct Sent {
    piece: Arc<Piece>,
    texture: TextureHandle,
    /// When it began to appear. `None` until all that appear with it are sent.
    since: Option<f64>,
}

impl Sent {
    fn alpha(&self, now: f64) -> f32 {
        let since = self.since.map_or(0.0, |since| (now - since) / FADE);
        since.clamp(0.0, 1.0) as f32
    }
}

#[derive(Default)]
pub struct Pieces {
    sent: HashMap<PieceKey, Sent>,
    /// The state of the photo and the level that are on screen.
    level: Option<(u64, u32)>,
    /// Some were missing in the last frame. What comes then fades in, but not what
    /// was there before it was on screen.
    was_missing: bool,
    /// Nothing more is to come for what is on screen.
    is_done: bool,
}

impl Pieces {
    /// Sends those that are there. Another frame is requested while some are not
    /// sent, or still fade in. Returns whether all on screen are sent.
    pub fn update(&mut self, ctx: &Context, close: &Close, now: f64) -> bool {
        self.is_done = close.is_complete || close.shortcoming.is_some();
        self.sent
            .retain(|key, _| Some(key.revision) == close.revision);
        let Some(first) = close.pieces.first() else {
            // Nothing of it is there yet, but perhaps of the level before.
            self.was_missing = true;
            return close.is_complete;
        };
        let level = (first.key.revision, first.key.by);
        self.level = Some(level);
        let start = Instant::now();
        let mut is_sent = true;
        for piece in &close.pieces {
            // If it was made again, it is still the same.
            if self.sent.contains_key(&piece.key) {
                continue;
            }
            if start.elapsed() > TIME {
                is_sent = false;
                break;
            }
            let mut pixels = pixels(piece);
            crate::platform::for_display(&mut pixels);
            let options = TextureOptions::LINEAR;
            let texture = ctx.load_texture("a piece of a photo", pixels, options);
            let sent = Sent {
                piece: Arc::clone(piece),
                texture,
                since: None,
            };
            self.sent.insert(piece.key, sent);
        }
        // All that were made together begin in the same frame.
        let waits = |group: u64| {
            let mut others = close.pieces.iter().filter(|piece| piece.group == group);
            others.any(|piece| !self.sent.contains_key(&piece.key))
        };
        let groups: Vec<_> = close.pieces.iter().map(|piece| piece.group).collect();
        let ready: Vec<_> = groups.into_iter().filter(|&group| !waits(group)).collect();
        let since = if self.was_missing { now } else { now - FADE };
        for sent in self.sent.values_mut() {
            if sent.since.is_none() && ready.contains(&sent.piece.group) {
                sent.since = Some(since);
            }
        }
        // Only what is on screen, and one more on each side for going back and
        // forth. What was shown before stays below until all of this is there.
        let all_there = close.is_complete
            && is_sent
            && (close.pieces.iter()).all(|piece| self.sent[&piece.key].alpha(now) >= 1.0);
        let places = || close.pieces.iter().map(|piece| piece.key);
        let range = |at: fn(PieceKey) -> u32| {
            let (low, high) = (places().map(at).min(), places().map(at).max());
            low.unwrap_or(0).saturating_sub(1)..=high.unwrap_or(0) + 1
        };
        let (columns, rows) = (range(|key| key.column), range(|key| key.row));
        self.sent.retain(|key, _| {
            let is_same = (key.revision, key.by) == level;
            let is_near = columns.contains(&key.column) && rows.contains(&key.row);
            (is_same && is_near) || (key.revision == level.0 && key.by != level.1 && !all_there)
        });
        self.was_missing = !close.is_complete;
        let is_fading = self.sent.values().any(|sent| sent.alpha(now) < 1.0);
        if !is_sent || is_fading {
            ctx.request_repaint();
        }
        is_sent && close.is_complete
    }

    /// Draws them over `rect`, the place of all of the photo.
    pub fn paint(&self, painter: &Painter, rect: Rect, now: f64) {
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        let is_current = |key: &PieceKey| Some((key.revision, key.by)) == self.level;
        for current in [false, true] {
            for (key, sent) in &self.sent {
                let alpha = sent.alpha(now);
                if is_current(key) != current || alpha <= 0.0 {
                    continue;
                }
                let (place, size) = (sent.piece.place, sent.piece.size);
                let corner = |x: u32, y: u32| {
                    let part = pos2(x as f32 / size.0 as f32, y as f32 / size.1 as f32);
                    rect.min + rect.size() * part.to_vec2()
                };
                let on_screen = Rect::from_min_max(
                    corner(place.left, place.top),
                    corner(place.left + place.width, place.top + place.height),
                );
                let edge = Vec2::splat(1.0) / sent.texture.resolution_vec2();
                let inside = Rect::from_min_max(edge.to_pos2(), pos2(1.0 - edge.x, 1.0 - edge.y));
                let color = Color32::from_white_alpha((alpha * 255.0).round() as u8);
                // As for tiles, without soft edges.
                let mut mesh = Mesh::with_texture(sent.texture.id());
                mesh.add_rect_with_uv(on_screen, inside, color);
                painter.add(mesh);
            }
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether nothing more is to come for what was on screen last.
    pub fn is_done(&self) -> bool {
        self.is_done
    }

    /// The memory of its textures.
    pub fn bytes(&self) -> usize {
        let textures = self.sent.values().map(|sent| &sent.texture);
        textures.map(TextureHandle::byte_size).sum()
    }

    /// Whether something of it is drawn.
    pub fn is_shown(&self) -> bool {
        self.sent.values().any(|sent| sent.since.is_some())
    }

    pub fn count(&self) -> usize {
        self.sent.len()
    }
}

/// With one pixel more on each side. Where the photo ends, the last ones are
/// repeated.
fn pixels(piece: &Piece) -> ColorImage {
    let (image, place) = (&piece.image, piece.place);
    let across = |start: u32, length: u32, there: u32| -> Vec<usize> {
        // How many pixels the image has before the piece.
        let before = u32::from(start > 0);
        let all = 0..length + 2;
        let at = all.map(|at| (at + before).saturating_sub(1).min(there - 1));
        at.map(|at| at as usize).collect()
    };
    let columns = across(place.left, place.width, image.width);
    let rows = across(place.top, place.height, image.height);
    let lines = image.rgb.as_chunks::<3>().0;
    let mut pixels = Vec::with_capacity(columns.len() * rows.len());
    for row in &rows {
        let line = &lines[row * image.width as usize..][..image.width as usize];
        pixels.extend(columns.iter().map(|&column| {
            let [r, g, b] = line[column];
            Color32::from_rgb(r, g, b)
        }));
    }
    ColorImage::new([columns.len(), rows.len()], pixels)
}

#[cfg(test)]
mod tests {
    use culler_core::PhotoId;
    use culler_image::Frame;

    use super::*;
    use crate::jobs::Pixels;

    /// One of a row of pieces, each 4 x 4 pixels of a photo of this width.
    fn piece(column: u32, by: u32, group: u64, width: u32) -> Arc<Piece> {
        let left = column * 4;
        let (from, to) = (left.saturating_sub(1), (left + 5).min(width));
        let colors = (0..4).flat_map(|y| (from..to).map(move |x| [x as u8, y as u8, 7]));
        Arc::new(Piece {
            key: PieceKey {
                photo: PhotoId(1),
                revision: 1,
                by,
                column,
                row: 0,
            },
            size: (width, 4),
            place: Frame {
                left,
                top: 0,
                width: 4.min(width - left),
                height: 4,
            },
            image: Arc::new(
                Pixels::new(to - from, 4, &colors.flatten().collect::<Vec<_>>()).unwrap(),
            ),
            group,
        })
    }

    fn close(pieces: &[Arc<Piece>], is_complete: bool) -> Close {
        Close {
            pieces: pieces.to_vec(),
            is_complete,
            is_next: true,
            revision: Some(1),
            ..Close::default()
        }
    }

    #[test]
    fn the_last_pixels_are_repeated_where_the_photo_ends() {
        let of = |column| {
            let image = pixels(&piece(column, 1, 1, 11));
            let row = image.width();
            let second = &image.pixels()[row..2 * row];
            (image.height(), second.iter().map(|c| c.r()).collect())
        };
        let expected: [(usize, Vec<u8>); 3] = [
            (6, vec![0, 0, 1, 2, 3, 4]),
            (6, vec![3, 4, 5, 6, 7, 8]),
            (6, vec![7, 8, 9, 10, 10]),
        ];
        assert_eq!([0, 1, 2].map(of), expected);
    }

    #[test]
    fn what_was_waited_for_fades_in_and_the_rest_is_there_at_once() {
        let ctx = Context::default();
        let mut shown = Pieces::default();
        let at = |shown: &Pieces, column| {
            let sent = shown.sent.values();
            let mut sent = sent.filter(|sent| sent.piece.key.column == column);
            sent.next().map(|sent| sent.alpha(10.0 + FADE / 2.0))
        };
        // It was made before the user zoomed in.
        assert!(shown.update(&ctx, &close(&[piece(0, 1, 1, 40)], true), 10.0));
        assert_eq!(at(&shown, 0), Some(1.0));
        let (first, second) = (piece(0, 1, 1, 40), piece(1, 1, 2, 40));
        assert!(!shown.update(&ctx, &close(std::slice::from_ref(&first), false), 10.0));
        assert!(shown.update(&ctx, &close(&[first, second], true), 10.0));
        assert_eq!(at(&shown, 0), Some(1.0));
        let half = at(&shown, 1).unwrap();
        assert!((half - 0.5).abs() < 0.01, "{half}");
    }

    #[test]
    fn the_level_before_stays_until_this_one_is_there() {
        let ctx = Context::default();
        let mut shown = Pieces::default();
        shown.update(&ctx, &close(&[piece(0, 2, 1, 20)], true), 1.0);
        let levels = |shown: &Pieces| {
            let mut levels: Vec<_> = shown.sent.keys().map(|key| key.by).collect();
            levels.sort_unstable();
            levels
        };
        shown.update(&ctx, &close(&[], false), 2.0);
        assert_eq!(levels(&shown), [2]);
        shown.update(&ctx, &close(&[piece(0, 1, 2, 40)], false), 2.1);
        let both = [piece(0, 1, 2, 40), piece(1, 1, 3, 40)];
        shown.update(&ctx, &close(&both, true), 3.0);
        assert_eq!(levels(&shown), [1, 1, 2], "the second one fades in");
        shown.update(&ctx, &close(&both, true), 3.0 + FADE * 1.1);
        assert_eq!(levels(&shown), [1, 1]);
        // Far away, those are freed.
        shown.update(&ctx, &close(&[piece(8, 1, 4, 40)], true), 4.0);
        assert_eq!(shown.count(), 1);
        // 4 x 4 and the edge.
        assert_eq!(shown.bytes(), 36 * 4);
        // With new edits, nothing of the old ones stays over the new large image.
        let next = Close {
            revision: Some(2),
            ..close(&[], false)
        };
        shown.update(&ctx, &next, 5.0);
        assert_eq!(shown.count(), 0);
        shown.clear();
        assert!(!shown.is_shown() && !shown.is_done());
    }

    /// Some systems are given other numbers than the photo has, so all ways to the
    /// screen have to do the same with them.
    #[test]
    fn a_spot_has_the_same_color_however_closely_it_is_seen() {
        use crate::library::{Look, Size};
        use crate::textures::{Fine, Textures, tests::without_decoder};
        use culler_image::PixelBuf;

        for color in [[200, 100, 50], [255, 0, 0], [20, 180, 90], [128; 3]] {
            let ctx = Context::default();
            // The empty one that is there for letters.
            ctx.tex_manager().write().take_delta().clear();
            let sent = || -> Vec<Color32> {
                let mut changes = ctx.tex_manager().write().take_delta();
                let eframe::egui::ImageData::Color(image) =
                    &changes.set.values().flatten().next().unwrap().image;
                let pixels = image.pixels().to_vec();
                changes.clear();
                pixels
            };
            let image = PixelBuf {
                width: 30,
                height: 20,
                rgb: color.repeat(600),
            };
            let folder = tempfile::tempdir().unwrap();
            let mut library = without_decoder(folder.path(), 1);
            let id = library.photos()[0].id;
            for size in [Size::Grid, Size::Large] {
                library.pretend_image(id, size, image.clone(), true);
            }
            let mut ways = Vec::new();
            let mut textures = Textures::default();
            for (pixels, size) in [(100.0, Size::Grid), (900.0, Size::Grid), (0.0, Size::Large)] {
                textures.begin_frame(pixels);
                let texture = textures.get(&ctx, &mut library, id, size, Look::Edited);
                assert!(texture.is_some());
                ways.push(("fitted", sent()));
            }
            for fine in [Fine::Middle, Fine::Whole] {
                let mut textures = Textures::default();
                textures.begin_frame(0.0);
                textures.refine(&ctx, &mut library, id, Look::Edited, fine);
                ways.push(("fine", sent()));
            }
            let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            crate::tiles::Tiles::default().update(&ctx, &Arc::new(image), 1.0, all, true);
            ways.push(("a tile", sent()));
            let piece = Piece {
                image: Arc::new(Pixels::new(5, 4, &color.repeat(20)).unwrap()),
                ..Arc::into_inner(piece(0, 1, 1, 40)).unwrap()
            };
            Pieces::default().update(&ctx, &close(&[Arc::new(piece)], true), 0.0);
            ways.push(("a piece", sent()));

            let expected = ways[0].1[0];
            for (way, pixels) in &ways {
                let is_same = pixels.iter().all(|&pixel| pixel == expected);
                assert!(
                    is_same,
                    "{way} of {color:?}: {:?}, not {expected:?}",
                    pixels[0]
                );
            }
        }
    }
}
