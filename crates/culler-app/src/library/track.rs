//! One photo and its sidecar, as [`Ratings`](super::ratings::Ratings) sees them.

use std::path::{Path, PathBuf};

use culler_core::{PhotoId, Values, file_name_key};
use culler_xmp::{Change, Label, Rating, XmpData, merge};

use crate::sidecars::Owner;
use crate::theme::label_name;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Load {
    Queued,
    Asked,
    Loaded,
    Failed,
}

/// After a failed load.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Retry {
    Unused,
    /// With the number of the retry, since an earlier one can still come.
    Scheduled(u64),
    Used,
}

/// Whether the XMP in the photo itself is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Embedded {
    Awaited,
    Read,
    /// It could not be read now, which says nothing about what is there.
    Unreadable,
}

/// Who can still say what a rating or label was before the user changed it, for
/// the undo steps that do not know.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Source {
    /// No step has to know.
    Nobody,
    /// The sidecar, or if it says nothing, the photo.
    Sidecar,
    /// Only the photo. The sidecar said nothing, and holds the user's change by
    /// now.
    Photo,
}

impl Source {
    /// The value from before, if it is known by now. Then nobody is asked again.
    fn answer<T>(&mut self, on_disk: Option<T>, in_photo: Option<T>) -> Option<T> {
        let answer = match self {
            Self::Nobody => None,
            Self::Sidecar => on_disk,
            Self::Photo => in_photo,
        };
        if answer.is_some() {
            *self = Self::Nobody;
        }
        answer
    }
}

pub(super) struct Track {
    pub id: PhotoId,
    /// False once the photo is gone from the open folder.
    pub is_listed: bool,
    /// Of the primary file.
    pub extension: String,
    /// Of all its files.
    pub extensions: Vec<String>,
    /// The sidecar according to the folder scan.
    pub scanned: PathBuf,
    /// The sidecar in use, which is another one if `scanned` turned out to
    /// belong to another file.
    pub path: PathBuf,
    /// Whether there is a file at `path`, as far as known.
    pub exists: bool,
    pub load: Load,
    pub retry: Retry,
    /// Moved to the front of the loads.
    pub is_urgent: bool,
    /// The sidecar has been loaded, or could not be. Before that, nothing is
    /// known about how the photo looks.
    pub is_answered: bool,
    /// The sidecar was tried, but never could be read. This stays while it is
    /// tried again.
    pub is_unreadable: bool,
    /// What the sidecar holds, as far as the store has reported.
    pub confirmed: Option<XmpData>,
    /// The XMP in the photo itself, of the current or the previous file.
    pub embedded: Option<XmpData>,
    /// Whether `embedded` is that of the current file.
    pub reading: Embedded,
    /// What the sidecar holds once everything is saved: `confirmed` with `sent`,
    /// `held` and `later`.
    pub shown: XmpData,
    /// Changes the store does not have yet, because the photo's own rating or
    /// label is not known.
    pub held: Change,
    /// The files of the photo are about to be moved, or on their way.
    pub is_frozen: bool,
    /// The sidecar was read since then, perhaps in the middle of the move. So it
    /// may have been missing or that of another photo.
    pub is_doubtful: bool,
    /// Changes since then, which wait for the end of that. Newer than `held`.
    pub later: Change,
    /// Changes the store has, but has neither saved nor given up.
    pub sent: Change,
    /// The number of the last change handed to the store for `path`.
    pub newest: u64,
    pub rating_before: Source,
    pub label_before: Source,
    /// To be loaded again once the store has settled what was sent.
    pub is_stale: bool,
    /// Why the sidecar could not be read or saved.
    pub problem: Option<String>,
    /// The JPEG and HEIF files that were photos of their own before. The user is told
    /// if the sidecar of the pair says something else than theirs.
    pub parts: Vec<Part>,
}

/// A photo that belongs to a RAW now, and what its own sidecar said.
pub(super) struct Part {
    pub photo: PathBuf,
    pub sidecar: PathBuf,
    pub rating: Option<Rating>,
    pub label: Option<Label>,
}

impl Track {
    pub fn new(id: PhotoId, extension: String, extensions: Vec<String>, scanned: PathBuf) -> Self {
        Self {
            id,
            is_listed: true,
            extension,
            extensions,
            scanned,
            path: PathBuf::new(),
            exists: false,
            load: Load::Queued,
            retry: Retry::Unused,
            is_urgent: false,
            is_answered: false,
            is_unreadable: false,
            confirmed: None,
            embedded: None,
            reading: Embedded::Awaited,
            shown: XmpData::default(),
            held: Change::default(),
            is_frozen: false,
            is_doubtful: false,
            later: Change::default(),
            sent: Change::default(),
            newest: 0,
            rating_before: Source::Nobody,
            label_before: Source::Nobody,
            is_stale: false,
            problem: None,
            parts: Vec::new(),
        }
    }

    /// What is saved for this photo, if it becomes a part of another, and is at `now`
    /// by then. What is still
    /// to be saved goes along, so it does not count.
    pub fn as_part(&self, primary: &Path, now: &Path) -> Option<Part> {
        let saved = self.confirmed.as_ref()?;
        let changes = [&self.sent, &self.held, &self.later];
        let has_rating = changes.iter().any(|change| change.rating.is_some());
        let has_label = changes.iter().any(|change| change.label.is_some());
        let named = |path: &Path| {
            let mut name = path.as_os_str().to_owned();
            name.push(".xmp");
            PathBuf::from(name)
        };
        let part = Part {
            photo: now.to_owned(),
            sidecar: if self.path == named(primary) {
                named(now)
            } else {
                self.path.clone()
            },
            rating: saved.rating.filter(|_| !has_rating),
            label: saved.label.clone().filter(|_| !has_label),
        };
        (part.rating.is_some() || part.label.is_some()).then_some(part)
    }

    /// Whether something is saved for this photo in a sidecar that is not for `part`.
    pub fn keeps_marks_from(&self, part: &Path) -> bool {
        self.confirmed.as_ref().is_some_and(|saved| {
            let has_marks = saved.rating.is_some() || saved.label.is_some();
            let is_for_part = saved.sidecar_for_extension.as_ref().is_none_or(|named| {
                let extension = part.extension().unwrap_or_default();
                named.is_empty() || extension.eq_ignore_ascii_case(named)
            });
            has_marks && !is_for_part
        })
    }

    /// Sentences about parts whose own sidecar says something else than this one.
    pub fn compare_parts(&mut self, primary: &Path) -> Vec<String> {
        let name = |path: &Path| path.file_name().unwrap_or_default().display().to_string();
        let parts = std::mem::take(&mut self.parts);
        let differs = |part: &Part| {
            let rating = self.shown.rating.unwrap_or(Rating::Stars(0));
            part.rating.is_some_and(|before| before != rating)
                || (part.label.is_some() && part.label != self.shown.label)
        };
        let parts = parts.into_iter().filter(|part| differs(part));
        parts
            .map(|part| {
                format!(
                    "“{}” and “{}” are one photo now, with {} from “{}”. “{}” had {}, still \
                     to be found in “{}”.",
                    name(primary),
                    name(&part.photo),
                    marks(self.shown.rating, self.shown.label.as_ref()),
                    name(&self.path),
                    name(&part.photo),
                    marks(part.rating, part.label.as_ref()),
                    name(&part.sidecar),
                )
            })
            .collect()
    }

    pub fn is_held(&self) -> bool {
        self.held != Change::default()
    }

    pub fn is_sent(&self) -> bool {
        self.sent != Change::default()
    }

    /// Whether a change is neither saved nor given up.
    pub fn is_pending(&self) -> bool {
        self.is_held() || self.is_sent() || self.later != Change::default()
    }

    /// For whom the sidecar in use is saved. One with the full name of the
    /// photo is always its own.
    pub fn owner(&self, primary: &Path) -> Owner {
        let stem = |path: &Path| file_name_key(Path::new(path.file_stem().unwrap_or_default()));
        let is_shared = stem(&self.path) == stem(primary);
        Owner {
            photo: primary.to_owned(),
            extension: self.extension.clone(),
            accepted: if is_shared {
                self.extensions.clone()
            } else {
                Vec::new()
            },
        }
    }

    /// The rating and label on disk, in the sidecar or else in the photo. Nothing
    /// is known of a sidecar in doubt: a rating that equals the one of another
    /// photo is a change, and undo must not go back to that one.
    pub fn on_disk(&self) -> Values {
        if self.load != Load::Loaded || self.is_doubtful {
            return Values::default();
        }
        let sidecar = self.confirmed.clone().unwrap_or_default();
        let is_read = self.reading == Embedded::Read;
        let has_rating = is_read || sidecar.rating.is_some();
        let has_label = is_read || sidecar.label.is_some() || sidecar.label_cleared;
        let data = merge(Some(sidecar), self.embedded.clone());
        Values {
            rating: has_rating.then(|| data.rating.unwrap_or(Rating::Stars(0))),
            label: has_label.then_some(data.label),
        }
    }

    /// What undo has to go back to, as far as that has become known and was not
    /// before.
    pub fn learn(&mut self) -> Values {
        let on_disk = self.on_disk();
        let in_photo = (self.reading == Embedded::Read).then(|| {
            let embedded = self.embedded.as_ref();
            let rating = embedded.and_then(|data| data.rating);
            let label = embedded.and_then(|data| data.label.clone());
            (rating.unwrap_or(Rating::Stars(0)), label)
        });
        let (rating, label) = in_photo.unzip();
        Values {
            rating: self.rating_before.answer(on_disk.rating, rating),
            label: self.label_before.answer(on_disk.label, label),
        }
    }

    /// To be called when the held changes go into the sidecar.
    pub fn note_sending(&mut self) {
        // What it said before would be known by now.
        if self.held.rating.is_some() && self.rating_before == Source::Sidecar {
            self.rating_before = Source::Photo;
        }
        if self.held.label.is_some() && self.label_before == Source::Sidecar {
            self.label_before = Source::Photo;
        }
    }

    /// The rating and label with all changes by the user.
    pub fn current(&self) -> Values {
        let mut on_disk = self.on_disk();
        // While the sidecar is loaded again, it is not known what it says. But
        // the photo can answer only for the time before the first change, so for
        // later ones the last known value has to do.
        if let Some(confirmed) = &self.confirmed {
            if self.rating_before == Source::Photo {
                on_disk.rating = on_disk.rating.or(confirmed.rating);
            }
            let has_label = confirmed.label.is_some() || confirmed.label_cleared;
            if self.label_before == Source::Photo && has_label {
                on_disk.label = on_disk.label.or(Some(confirmed.label.clone()));
            }
        }
        let changes = [&self.later, &self.held, &self.sent];
        Values {
            rating: changes.iter().find_map(|c| c.rating).or(on_disk.rating),
            label: changes
                .iter()
                .find_map(|c| c.label.clone())
                .or(on_disk.label),
        }
    }

    pub fn update_shown(&mut self) {
        self.shown = self.confirmed.clone().unwrap_or_default();
        apply(&mut self.shown, &self.sent);
        apply(&mut self.shown, &self.held);
        apply(&mut self.shown, &self.later);
    }

    /// Takes back what the store was given for a sidecar that is no longer the
    /// right one, so that it can be sent again. `next` is the one it goes to.
    pub fn hold_all(&mut self, next: &Path) {
        // The same sidecar can have it by now, or get it any moment. What it then
        // says is not what was there before.
        if self.path != next {
            if self.sent.rating.is_some() && self.rating_before == Source::Photo {
                self.rating_before = Source::Sidecar;
            }
            if self.sent.label.is_some() && self.label_before == Source::Photo {
                self.label_before = Source::Sidecar;
            }
        }
        let held = std::mem::take(&mut self.held);
        self.held = std::mem::take(&mut self.sent);
        add(&mut self.held, &held);
        self.newest = 0;
    }
}

fn marks(rating: Option<Rating>, label: Option<&Label>) -> String {
    let rating = match rating {
        Some(Rating::Stars(1)) => "1 star".to_owned(),
        Some(Rating::Stars(stars)) if stars > 0 => format!("{stars} stars"),
        Some(Rating::Rejected) => "the mark “rejected”".to_owned(),
        _ => "no stars".to_owned(),
    };
    match label {
        Some(label) => format!("{rating} and the label “{}”", label_name(label)),
        None => rating,
    }
}

/// Makes `change` part of `earlier`, and wins over it.
pub(super) fn add(earlier: &mut Change, change: &Change) {
    earlier.rating = change.rating.or(earlier.rating);
    if change.label.is_some() {
        earlier.label.clone_from(&change.label);
    }
}

/// Removes from `change` what `data`, the content of a sidecar, says already.
pub(super) fn remove_settled(change: &mut Change, data: &XmpData) {
    if change.rating == data.rating {
        change.rating = None;
    }
    let is_settled = match &change.label {
        // A sidecar that just has none leaves the one in the photo.
        Some(None) => data.label_cleared,
        label => *label == Some(data.label.clone()),
    };
    if is_settled {
        change.label = None;
    }
}

fn apply(data: &mut XmpData, change: &Change) {
    if let Some(rating) = change.rating {
        data.rating = Some(rating);
    }
    if let Some(label) = &change.label {
        data.label.clone_from(label);
        data.label_cleared = label.is_none();
    }
}
