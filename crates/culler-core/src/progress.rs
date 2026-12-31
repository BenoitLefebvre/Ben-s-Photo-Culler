//! How far the culling has come.

use culler_xmp::{Label, Rating};

use crate::PhotoId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub reviewed: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextUnreviewed {
    pub id: PhotoId,
    /// The search passed the end of the list and went on from its start.
    pub wrapped: bool,
}

/// Whether a photo was rated, labeled or rejected.
pub fn is_reviewed(rating: Option<Rating>, label: Option<&Label>) -> bool {
    rating.is_some_and(|rating| rating != Rating::Stars(0)) || label.is_some()
}

/// Counts photos, given for each whether it is reviewed.
pub fn progress(photos: impl IntoIterator<Item = bool>) -> Progress {
    photos
        .into_iter()
        .fold(Progress::default(), |so_far, is_reviewed| Progress {
            reviewed: so_far.reviewed + usize::from(is_reviewed),
            total: so_far.total + 1,
        })
}

/// The first photo not yet reviewed that follows `after` in `order`, going on
/// from the start when the end is reached. `after` itself is tried last, so
/// `None` means that every photo of `order` is reviewed. Starts at the
/// beginning if `after` is `None` or not in `order`.
pub fn next_unreviewed(
    order: &[PhotoId],
    after: Option<PhotoId>,
    is_reviewed: impl Fn(PhotoId) -> bool,
) -> Option<NextUnreviewed> {
    let at = after.and_then(|after| order.iter().position(|&id| id == after));
    let (before, following) = order.split_at(at.map_or(0, |at| at + 1));
    let first = |photos: &[PhotoId]| photos.iter().copied().find(|&id| !is_reviewed(id));
    let ahead = first(following).map(|id| NextUnreviewed { id, wrapped: false });
    ahead.or_else(|| first(before).map(|id| NextUnreviewed { id, wrapped: true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(numbers: &[u32]) -> Vec<PhotoId> {
        numbers.iter().copied().map(PhotoId).collect()
    }

    /// The next photo of 4, 2, 9, 7, those in `reviewed` left out.
    fn next(after: Option<u32>, reviewed: &[u32]) -> Option<(u32, bool)> {
        let order = ids(&[4, 2, 9, 7]);
        let is_reviewed = |id: PhotoId| reviewed.contains(&id.0);
        next_unreviewed(&order, after.map(PhotoId), is_reviewed)
            .map(|next| (next.id.0, next.wrapped))
    }

    #[test]
    fn rated_labeled_and_rejected_photos_are_reviewed() {
        assert!(is_reviewed(Some(Rating::Stars(1)), None));
        assert!(is_reviewed(Some(Rating::Rejected), None));
        assert!(is_reviewed(None, Some(&Label::Red)));
        assert!(is_reviewed(
            Some(Rating::Stars(0)),
            Some(&Label::Other("To print".into()))
        ));
        assert!(!is_reviewed(None, None));
        assert!(!is_reviewed(Some(Rating::Stars(0)), None));
    }

    #[test]
    fn reviewed_photos_are_counted() {
        let counted = progress([true, false, true]);
        assert_eq!(
            counted,
            Progress {
                reviewed: 2,
                total: 3
            }
        );
        assert_eq!(
            progress([]),
            Progress {
                reviewed: 0,
                total: 0
            }
        );
    }

    #[test]
    fn the_next_photo_follows_the_given_order() {
        assert_eq!(next(Some(4), &[]), Some((2, false)));
        assert_eq!(next(Some(4), &[2, 9]), Some((7, false)));
    }

    #[test]
    fn after_the_last_photo_it_goes_on_from_the_first() {
        assert_eq!(next(Some(7), &[]), Some((4, true)));
        assert_eq!(next(Some(9), &[7, 4]), Some((2, true)));
    }

    #[test]
    fn the_photo_itself_comes_last() {
        assert_eq!(next(Some(9), &[4, 2, 7]), Some((9, true)));
        assert_eq!(next(Some(9), &[4, 2, 7, 9]), None);
    }

    #[test]
    fn without_a_shown_photo_it_starts_at_the_first() {
        assert_eq!(next(None, &[4]), Some((2, false)));
        assert_eq!(next(Some(100), &[4]), Some((2, false)));
        assert_eq!(next_unreviewed(&[], None, |_| false), None);
    }
}
