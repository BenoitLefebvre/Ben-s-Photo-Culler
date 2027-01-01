//! What the worker threads have to do, and in what order.

mod estimate;
mod pieces;
mod queue;
mod render;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use crossbeam_channel::Sender;
use culler_core::PhotoId;
use culler_develop::{Brightness, Params};
use culler_image::{ColorShift, Metadata, PixelBuf, Sharpness};
use culler_xmp::{Develop, XmpData};

use crate::clipping::Marks;
use crate::files::FileEvent;
use crate::library::HeldEvent;
use crate::moved::{Gate, Moved};
use crate::sidecars::SidecarEvent;
use crate::watch::Changes;

pub(crate) use estimate::{FOR_PIECES, FULL_RAW, MOSAIC};
#[cfg(test)]
pub(crate) use pieces::Pixels;
pub(crate) use pieces::{
    AT_REST, Area, Closeup, Closeups, Kept, Piece, PieceKey, SHORT_OF_MEMORY, SIDE as PIECE,
    Trouble, Wish,
};
pub(crate) use queue::{MOST_FOR_FULL, Place, Queue};
pub(crate) use render::{Decoder, Tools, work};

/// How large an image is. The number of pixels is that of the longer side,
/// which is less only if the photo, once cropped, has no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Size {
    /// 512 pixels.
    Grid,
    /// 2560 pixels.
    Large,
    /// Every pixel of the photo. Never kept compressed.
    Full,
}

impl Size {
    pub(crate) fn max_edge(self) -> Option<u32> {
        match self {
            Self::Grid => Some(512),
            Self::Large => Some(2560),
            Self::Full => None,
        }
    }
}

/// Orientation and crop apply to both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Look {
    /// With the develop settings applied, as far as they are supported.
    Edited,
    /// The camera's picture.
    Original,
    /// Developed from the RAW, with the develop settings. Only the library asks
    /// for it: it shows this in place of `Edited` once it is there.
    Developed,
}

/// What the pixels of an image were made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The photo is no RAW file.
    File,
    /// The JPEG that the camera put inside a RAW file. The RAW data can have
    /// detail where this has none.
    CameraJpeg,
    /// The RAW data, to which edits are applied as to a JPEG.
    RawData,
    /// The RAW data, developed with the edits.
    Developed,
}

/// What is known of the pixels of an image.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Facts {
    pub origin: Origin,
    /// Of the picture before edits, or of the result if that was developed from
    /// the RAW. Not for `Size::Full`, for which those of the
    /// smaller images are good enough.
    pub marks: Option<Arc<Marks>>,
    /// Of a large image developed from the RAW, for the pieces that are shown over
    /// it. Not if it was kept compressed, since this would take as much again.
    pub brightness: Option<Arc<Brightness>>,
    /// How far the lens shifts red and blue, which this image is without. Of a large
    /// one developed from the RAW whose edits ask for that.
    pub shift: Option<ColorShift>,
}

impl Facts {
    /// How much memory an image takes with its marks.
    pub fn bytes_with(&self, image: &PixelBuf) -> usize {
        let marks = self.marks.as_ref().map_or(0, |marks| marks.bytes());
        let brightness = self.brightness.as_ref().map_or(0, |found| found.bytes());
        image.rgb.len() + marks + brightness
    }
}

/// The photo file as the folder scan found it.
#[derive(Debug, PartialEq)]
pub(crate) struct Source {
    pub path: PathBuf,
    /// The open folder.
    pub root: Arc<Path>,
    /// Whether that includes its subfolders.
    pub is_recursive: bool,
    pub size: u64,
    pub modified: SystemTime,
}

impl Source {
    /// Whether the open folder includes the photo at `path` as well.
    pub fn is_with(&self, path: &Path) -> bool {
        if self.is_recursive {
            path.starts_with(&self.root)
        } else {
            path.parent() == Some(&*self.root)
        }
    }
}

/// How to turn the decoded photo into the image to show.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Recipe {
    /// From the sidecar. `None` means that of the file.
    pub orientation: Option<u8>,
    pub develop: Option<Develop>,
    /// `None` if the edits change nothing but the crop.
    pub params: Option<Params>,
}

impl Recipe {
    pub fn new(orientation: Option<u8>, develop: Option<Develop>) -> Self {
        let params = develop.as_ref().map(Params::from_develop);
        Self {
            orientation,
            develop,
            params: params.filter(|params| !params.is_identity()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Task {
    Metadata,
    Sharpness,
    Image(Size, Look),
    /// Unpacks the RAW of a photo that is looked at closely.
    Keep,
    /// Develops pieces of it with every pixel, or with half of them.
    Pieces,
}

const TASKS: [Task; 13] = [
    Task::Image(Size::Grid, Look::Edited),
    Task::Image(Size::Grid, Look::Original),
    Task::Image(Size::Large, Look::Edited),
    Task::Image(Size::Large, Look::Original),
    Task::Metadata,
    Task::Image(Size::Grid, Look::Developed),
    Task::Image(Size::Large, Look::Developed),
    Task::Image(Size::Full, Look::Edited),
    Task::Image(Size::Full, Look::Original),
    Task::Image(Size::Full, Look::Developed),
    Task::Sharpness,
    Task::Keep,
    Task::Pieces,
];

impl Task {
    /// Quick work of one photo comes first. Every pixel comes before developing,
    /// which would make somebody who zooms in wait for seconds.
    fn step(self) -> u8 {
        match self {
            // The large one brings the thumbnail, for which the file would have
            // to be read once more.
            Self::Image(Size::Grid, Look::Developed) => 6,
            Self::Image(_, Look::Developed) => 4,
            Self::Image(Size::Grid, _) => 0,
            Self::Image(Size::Large, _) => 1,
            Self::Metadata => 2,
            Self::Image(Size::Full, _) | Self::Keep => 3,
            Self::Sharpness => 4,
            // They have the brightness of the large one.
            Self::Pieces => 5,
        }
    }

    fn is_full(self) -> bool {
        matches!(self, Self::Image(Size::Full, _))
    }

    fn is_developing(self) -> bool {
        matches!(self, Self::Image(_, Look::Developed))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Job {
    pub photo: PhotoId,
    pub task: Task,
    /// Which state of the photo this is for. See the `library` module.
    pub revision: u64,
    /// Worth doing even if nobody waits for it.
    pub fill: bool,
    pub source: Arc<Source>,
    pub recipe: Arc<Recipe>,
    /// Of the whole photo, if known.
    pub dimensions: Option<(u32, u32)>,
    /// How many bytes decoding takes, if the decoder has said so. Else 0.
    pub needs: u64,
}

/// Why a job gave no result.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Problem {
    /// Something about this photo, as a sentence for the user.
    Photo(String),
    /// Something about this photo as well, but another try may go better: the
    /// decoder crashed or took too long, or the file could not be read.
    Passing(String),
    /// The decoder does not work. This says nothing about the photo.
    Decoder(String),
    /// The whole folder is gone. Try again once it is back.
    Away,
}

/// What an image job came to. There are only pixels if somebody was waiting for
/// them.
#[derive(Debug, PartialEq)]
pub(crate) enum Made {
    Pixels {
        image: Arc<PixelBuf>,
        facts: Facts,
        /// `Developed` also for a job that asked for `Edited`, if that was there
        /// already.
        look: Look,
    },
    /// The image can be made, and was.
    Unseen,
    /// There was no room to keep it, or nobody wants it any more, so it was not
    /// made.
    Skipped,
    /// This file cannot be developed from the RAW. That is no fault of the photo,
    /// which is still shown as `Edited`.
    NotDevelopable,
}

/// What other threads tell the library.
pub(crate) enum Finished {
    Metadata {
        job: Job,
        /// With the embedded XMP, if it can be read.
        result: Result<(Arc<Metadata>, Option<XmpData>), Problem>,
    },
    Image {
        job: Job,
        result: Result<Made, Problem>,
        /// The decoder was used, so it works.
        decoded: bool,
    },
    Sharpness {
        job: Job,
        result: Result<Sharpness, Problem>,
    },
    /// No more is done for a photo that is looked at closely, for now. The pieces
    /// are in memory already.
    Closeup {
        job: Job,
        result: Result<(), Trouble>,
    },
    Folder {
        /// Which `open` this belongs to.
        opened: u64,
        found: Result<Changes, String>,
    },
    /// A scan that was asked for is over, and its report sent, if it has one.
    Scanned {
        opened: u64,
    },
    /// Photos that the app has moved. Sent while the gate is held.
    Moved {
        mover: u64,
        gate: Arc<Gate>,
        moved: Vec<Moved>,
        /// The main files, where they are now, of photos that this mover will
        /// maybe take back. They stay frozen.
        kept: Vec<PathBuf>,
    },
    /// This mover will move no more.
    Thaw(u64),
    /// From the thread that works on files.
    Files(FileEvent),
    Sidecar(SidecarEvent),
    /// It is time to load the sidecar of the photo at this path once more. With
    /// the number of this retry.
    RetrySidecar(PathBuf, u64),
    /// From the note about ratings that wait for file work.
    Held(HeldEvent),
}

/// Sends to the library, and wakes the window if it does not know yet that
/// something is waiting.
pub(crate) struct Outbox {
    sender: Sender<Finished>,
    awake: AtomicBool,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Outbox {
    pub fn new(sender: Sender<Finished>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            sender,
            awake: AtomicBool::new(false),
            wake,
        }
    }

    pub fn send(&self, finished: Finished) {
        // Without a receiver the library is gone, and so is the window.
        if self.sender.send(finished).is_ok() {
            self.wake();
        }
    }

    pub fn wake(&self) {
        if !self.awake.swap(true, Ordering::SeqCst) {
            (self.wake)();
        }
    }

    /// To be called before looking for messages: later ones wake again.
    pub fn rearm(&self) {
        self.awake.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn many_messages_wake_the_window_once() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let (sender, receiver) = crossbeam_channel::unbounded();
        let wake = move || {
            counter.fetch_add(1, Ordering::SeqCst);
        };
        let outbox = Outbox::new(sender, Arc::new(wake));
        for _ in 0..1000 {
            outbox.send(Finished::RetrySidecar(PathBuf::new(), 0));
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        outbox.rearm();
        assert_eq!(receiver.try_iter().count(), 1000);
        outbox.send(Finished::RetrySidecar(PathBuf::new(), 0));
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }
}
