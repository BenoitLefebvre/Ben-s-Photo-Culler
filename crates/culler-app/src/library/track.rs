//! One photo and its sidecar, as [`Ratings`](super::ratings::Ratings) sees them.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use culler_core::{PhotoId, Values, file_name_key};
use culler_xmp::{Change, Label, Rating, XmpData, merge};

use super::held::{Held, Marks};
use crate::files::Seen;
use crate::sidecars::{Expected, Owner};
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

/// What a change that is not saved was given for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Given {
    /// A main file of this size and date, in this run.
    File(u64, SystemTime),
    /// It was given in a run before this one, so a sidecar can have something newer.
    Earlier,
    /// Only some of it was.
    PartlyEarlier,
    /// Two files, or it is not certain which.
    Unclear,
}

impl Given {
    pub fn with(self, other: Self) -> Self {
        match (self, other) {
            _ if self == other => self,
            (Self::Earlier | Self::PartlyEarlier, _) | (_, Self::Earlier | Self::PartlyEarlier) => {
                Self::PartlyEarlier
            }
            _ => Self::Unclear,
        }
    }
}

pub(super) struct Track {
    pub id: PhotoId,
    /// False once the photo is gone from the open folder.
    pub is_listed: bool,
    /// Its files have changed, so its sidecar may be another's by now.
    pub is_regrouped: bool,
    /// Its main file is not there any more.
    pub is_gone: bool,
    /// Of the primary file.
    pub extension: String,
    /// Of all its files.
    pub extensions: Vec<String>,
    /// See `Owner::unreadable`.
    pub unreadable: Option<PathBuf>,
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
    /// What the sidecar held that was in use before, until this one is read: it can
    /// turn out to be the same again.
    pub earlier: Option<XmpData>,
    /// The state of the file that holds `confirmed`, if there is one.
    pub seen: Option<Seen>,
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
    /// What all these changes were given for.
    pub given: Given,
    /// The number of the last change handed to the store for `path`.
    pub newest: u64,
    pub rating_before: Source,
    pub label_before: Source,
    /// To be loaded again once the store has settled what was sent.
    pub is_stale: bool,
    /// Why the sidecar could not be read or saved.
    pub problem: Option<String>,
    /// What was saved for the photo in other sidecars than this one, until it is
    /// known what this one says. The user is told of what differs.
    pub before: Vec<Before>,
    /// A photo that belongs to this one now, and what was still to be saved for it.
    /// That goes over what is saved for this one.
    pub taken_over: Option<(PathBuf, Change)>,
    /// If this photo is gone: those that were a part of it and are photos of their
    /// own now.
    pub heirs: Vec<PathBuf>,
    /// If `later` was given: for the note about ratings that wait. Until all is saved.
    pub noted: Option<Noted>,
    /// What a run before this one has left. Used once the sidecar is read.
    pub left: Option<Held>,
    /// What the sidecar has to say when a rating or label of a run before this one is
    /// saved to it, until the user gives another one. The save itself looks.
    pub expected: Expected,
}

/// About a photo whose ratings wait for file work, as it was at the first of them.
pub(super) struct Noted {
    /// `None` if it was in the note before this run.
    pub since: Option<Instant>,
    /// Size and date of the main file.
    pub file: (u64, SystemTime),
    /// What its sidecar says as long as they wait, if that is known.
    pub before: Option<Marks>,
    /// The run in which it was given, if that was an earlier one.
    pub run: Option<u64>,
}

/// Marks saved in a sidecar that a photo does not use any more.
#[derive(Clone)]
pub(super) struct Before {
    /// The photo they were given to.
    pub photo: PathBuf,
    pub sidecar: PathBuf,
    /// Whether the sidecar is known to still have them.
    pub is_there: bool,
    pub rating: Option<Rating>,
    /// `Some(None)` if the user has removed the label.
    pub label: Option<Option<Label>>,
    /// Newer marks, which were still to be saved and go along, or were given since then.
    pub pending: Change,
    pub reason: Reason,
}

/// Why a photo has other marks than before.
#[derive(Clone, PartialEq)]
pub(super) enum Reason {
    /// It uses another sidecar.
    Itself,
    /// It has become a pair with that photo.
    Joined,
    /// It was a part of that photo, which is gone.
    Gone,
    /// It got those of this photo, which were newer.
    Replaced(PathBuf),
}

impl Track {
    pub fn new(id: PhotoId, extension: String, extensions: Vec<String>, scanned: PathBuf) -> Self {
        Self {
            id,
            is_listed: true,
            is_regrouped: false,
            is_gone: false,
            extension,
            extensions,
            unreadable: None,
            scanned,
            path: PathBuf::new(),
            exists: false,
            load: Load::Queued,
            retry: Retry::Unused,
            is_urgent: false,
            is_answered: false,
            is_unreadable: false,
            confirmed: None,
            earlier: None,
            seen: None,
            embedded: None,
            reading: Embedded::Awaited,
            shown: XmpData::default(),
            held: Change::default(),
            is_frozen: false,
            is_doubtful: false,
            later: Change::default(),
            sent: Change::default(),
            given: Given::Unclear,
            newest: 0,
            rating_before: Source::Nobody,
            label_before: Source::Nobody,
            is_stale: false,
            problem: None,
            before: Vec::new(),
            taken_over: None,
            heirs: Vec::new(),
            noted: None,
            left: None,
            expected: Expected::default(),
        }
    }

    /// Remembers what is saved for `photo`, this one, before it gets another sidecar.
    pub fn note_before(&mut self, photo: &Path) {
        self.is_regrouped = false;
        let before = self.as_before(photo, Reason::Itself);
        self.add_before(before);
    }

    /// What is saved for `photo`, this one.
    pub fn as_before(&self, photo: &Path, reason: Reason) -> Option<Before> {
        let saved = self.confirmed.as_ref()?;
        let pending = self.pending();
        let label = label_in(saved);
        (saved.rating.is_some() || label.is_some()).then(|| Before {
            photo: photo.to_owned(),
            sidecar: self.path.clone(),
            // What was sent may have replaced it by now.
            is_there: !self.is_sent(),
            rating: saved.rating,
            label,
            pending,
            reason,
        })
    }

    /// Of the same sidecar, only the newest counts.
    pub fn add_before(&mut self, all: impl IntoIterator<Item = Before>) {
        for new in all {
            self.before.retain(|old| {
                let is_same = old.sidecar == new.sidecar && old.photo == new.photo;
                !is_same || old.reason != new.reason
            });
            self.before.push(new);
        }
    }

    /// To be called while it is known what is saved for `photo`, this one, and
    /// before that is replaced by what it has taken over.
    pub fn note_replaced(&mut self, photo: &Path) {
        if self.taken_over.is_none() || self.is_frozen || self.is_stale {
            return;
        }
        let Some((part, change)) = self.taken_over.take() else {
            return;
        };
        let before = self.as_before(photo, Reason::Replaced(part));
        self.add_before(before.map(|before| Before {
            rating: before.rating.filter(|_| change.rating.is_some()),
            label: before.label.filter(|_| change.label.is_some()),
            pending: Change::default(),
            ..before
        }));
    }

    /// Sentences about what was saved before and is not what `primary`, this photo,
    /// has now.
    pub fn compare(&mut self, primary: &Path) -> Vec<String> {
        let shown = Some(self.shown.clone());
        let now = merge(shown, self.embedded.clone());
        let has_sidecar = self
            .confirmed
            .as_ref()
            .is_some_and(|c| *c != XmpData::default());
        let rating = now.rating.unwrap_or(Rating::Stars(0));
        let differs = |before: &Before| {
            // With the same sidecar, it is another app that has changed it.
            let is_same = before.sidecar == self.path && has_sidecar;
            if is_same && !matches!(before.reason, Reason::Replaced(_)) {
                return false;
            }
            let has_newer = before.pending.rating == Some(rating);
            let has_newer_label = before.pending.label.as_ref() == Some(&now.label);
            before.rating.is_some_and(|before| before != rating) && !has_newer
                || before
                    .label
                    .as_ref()
                    .is_some_and(|before| *before != now.label)
                    && !has_newer_label
        };
        let name = |path: &Path| path.file_name().unwrap_or_default().display().to_string();
        let mut has = marks(now.rating, now.label.as_ref());
        if has_sidecar {
            has = format!("{has} from “{}”", name(&self.path));
        }
        let sentence = |before: &Before| {
            let (photo, part) = (name(primary), name(&before.photo));
            let mut had = marks(
                before.rating,
                before.label.as_ref().and_then(Option::as_ref),
            );
            if before.label == Some(None) && now.label.is_some() {
                had += " and no label";
            }
            let sidecar = name(&before.sidecar);
            let place = if before.is_there && before.sidecar != self.path {
                format!("still to be found in “{sidecar}”")
            } else {
                format!("from “{sidecar}”")
            };
            match &before.reason {
                Reason::Itself => {
                    format!("“{photo}” has {has} now. It had {had} before, {place}.")
                }
                Reason::Joined => format!(
                    "“{photo}” and “{part}” are one photo now, with {has}. “{part}” had {had}, \
                     {place}."
                ),
                Reason::Gone => format!(
                    "“{part}” is gone, and “{photo}” has {has}. “{part}” had {had}, {place}."
                ),
                Reason::Replaced(from) => format!(
                    "“{photo}” has {} now, as given to “{}”. It had {had} before.",
                    marks(now.rating, now.label.as_ref()),
                    name(from),
                ),
            }
        };
        let before = std::mem::take(&mut self.before);
        let different = before.iter().filter(|before| differs(before));
        different.map(sentence).collect()
    }

    /// The user has given `change`, so it is no news that this is not what was saved
    /// before.
    pub fn note_change(&mut self, change: &Change) {
        for before in &mut self.before {
            if !matches!(before.reason, Reason::Replaced(_)) {
                add(&mut before.pending, change);
            }
        }
    }

    /// Whether what was saved before cannot be compared yet, but will be.
    pub fn is_comparing(&self) -> bool {
        let is_coming = self.is_stale
            || matches!(self.load, Load::Queued | Load::Asked)
            || self.load == Load::Loaded && self.is_pending();
        let has_before = self.is_regrouped || !self.before.is_empty();
        !self.is_gone && has_before && !self.is_frozen && is_coming
    }

    /// Everything that is still to be saved.
    pub fn pending(&self) -> Change {
        let mut change = Change::default();
        for part in [&self.sent, &self.held, &self.later] {
            add(&mut change, part);
        }
        change
    }

    /// What the sidecar says, if that is known.
    pub fn confirmed_marks(&self) -> Option<Marks> {
        let is_known = self.load == Load::Loaded && !self.is_doubtful;
        is_known.then(|| Marks::of(&self.confirmed.clone().unwrap_or_default()))
    }

    /// What the sidecar will say while `later` waits, if that is known.
    pub fn settled_marks(&self) -> Option<Marks> {
        let is_known = self.load == Load::Loaded && !self.is_doubtful;
        is_known.then(|| {
            let mut data = self.confirmed.clone().unwrap_or_default();
            apply(&mut data, &self.sent);
            apply(&mut data, &self.held);
            Marks::of(&data)
        })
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
            unreadable: self.unreadable.clone(),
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

    /// What was sent has its result. What still waits keeps what the sidecar has to say
    /// for it.
    pub fn forget_expected(&mut self) {
        if self.held.rating.is_none() && self.later.rating.is_none() {
            self.expected.rating = None;
        }
        if self.held.label.is_none() && self.later.label.is_none() {
            self.expected.label = None;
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

/// The label in a sidecar, `Some(None)` if it says that there is none.
pub(super) fn label_in(data: &XmpData) -> Option<Option<Label>> {
    let is_known = data.label.is_some() || data.label_cleared;
    is_known.then(|| data.label.clone())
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

/// Whether nothing of `earlier` is left once `change` is added.
pub(super) fn replaces(change: &Change, earlier: &Change) -> bool {
    (change.rating.is_some() || earlier.rating.is_none())
        && (change.label.is_some() || earlier.label.is_none())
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
