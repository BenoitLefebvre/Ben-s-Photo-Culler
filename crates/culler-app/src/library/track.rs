//! One photo and its sidecar, as [`Ratings`](super::ratings::Ratings) sees them.

use std::path::{Path, PathBuf};

use culler_core::{PhotoId, file_name_key};
use culler_xmp::{Change, Label, Rating, XmpData, merge};

use crate::sidecars::Owner;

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

/// A photo's rating and label. `None` where that is not known yet.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Values {
    pub rating: Option<Rating>,
    pub label: Option<Option<Label>>,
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
    /// What the sidecar holds, as far as the store has reported.
    pub confirmed: Option<XmpData>,
    /// The XMP in the photo itself, of the current or the previous file.
    pub embedded: Option<XmpData>,
    /// Whether `embedded` is that of the current file, or cannot be read.
    pub is_read: bool,
    /// What the sidecar holds once everything is saved: `confirmed` with `sent`
    /// and `held`.
    pub shown: XmpData,
    /// Changes the store does not have yet, because the photo's own rating or
    /// label is not known.
    pub held: Change,
    /// Changes the store has, but has neither saved nor given up.
    pub sent: Change,
    /// The number of the last change handed to the store for `path`.
    pub newest: u64,
    /// Some undo step does not know what to go back to.
    pub is_unsure: bool,
    /// To be loaded again once the store has settled what was sent.
    pub is_stale: bool,
    /// Why the sidecar could not be read or saved.
    pub problem: Option<String>,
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
            confirmed: None,
            embedded: None,
            is_read: false,
            shown: XmpData::default(),
            held: Change::default(),
            sent: Change::default(),
            newest: 0,
            is_unsure: false,
            is_stale: false,
            problem: None,
        }
    }

    pub fn is_held(&self) -> bool {
        self.held != Change::default()
    }

    pub fn is_sent(&self) -> bool {
        self.sent != Change::default()
    }

    /// Whether a change is neither saved nor given up.
    pub fn is_pending(&self) -> bool {
        self.is_held() || self.is_sent()
    }

    /// For whom the sidecar in use is saved. One with the full name of the
    /// photo is always its own.
    pub fn owner(&self, primary: &Path) -> Owner {
        let stem = |path: &Path| file_name_key(Path::new(path.file_stem().unwrap_or_default()));
        let is_shared = stem(&self.path) == stem(primary);
        Owner {
            extension: self.extension.clone(),
            accepted: if is_shared {
                self.extensions.clone()
            } else {
                Vec::new()
            },
        }
    }

    /// The rating and label on disk, in the sidecar or else in the photo.
    pub fn on_disk(&self) -> Values {
        if self.load != Load::Loaded {
            return Values::default();
        }
        let sidecar = self.confirmed.clone().unwrap_or_default();
        let has_rating = self.is_read || sidecar.rating.is_some();
        let has_label = self.is_read || sidecar.label.is_some() || sidecar.label_cleared;
        let data = merge(Some(sidecar), self.embedded.clone());
        Values {
            rating: has_rating.then(|| data.rating.unwrap_or(Rating::Stars(0))),
            label: has_label.then_some(data.label),
        }
    }

    /// The rating and label with all changes by the user.
    pub fn current(&self) -> Values {
        let on_disk = self.on_disk();
        let label = self.held.label.as_ref().or(self.sent.label.as_ref());
        Values {
            rating: self.held.rating.or(self.sent.rating).or(on_disk.rating),
            label: label.cloned().or(on_disk.label),
        }
    }

    pub fn update_shown(&mut self) {
        self.shown = self.confirmed.clone().unwrap_or_default();
        apply(&mut self.shown, &self.sent);
        apply(&mut self.shown, &self.held);
    }

    /// Takes back what the store was given for a sidecar that is no longer the
    /// right one, so that it can be sent again.
    pub fn hold_all(&mut self) {
        let held = std::mem::take(&mut self.held);
        self.held = std::mem::take(&mut self.sent);
        add(&mut self.held, &held);
        self.newest = 0;
    }
}

/// Makes `change` part of `earlier`, and wins over it.
pub(super) fn add(earlier: &mut Change, change: &Change) {
    earlier.rating = change.rating.or(earlier.rating);
    if change.label.is_some() {
        earlier.label.clone_from(&change.label);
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
