//! What helps to judge a photo: where the camera focused, and what is pure white
//! or pure black.

use super::{Around, CullerApp, Mode, Said};
use crate::clipping::MarkTextures;
use crate::exposure::Exposures;
use crate::library::Focus;

pub(crate) struct Inspection {
    pub shows_focus: bool,
    pub shows_warnings: bool,
    pub exposures: Exposures,
    pub marks: MarkTextures,
}

impl Inspection {
    pub fn begin_frame(&mut self) {
        self.exposures.begin_frame();
        self.marks.begin_frame();
    }

    pub fn end_frame(&mut self) {
        self.exposures.end_frame();
        self.marks.end_frame();
    }

    pub fn new(exposures: Exposures) -> Self {
        Self {
            shows_focus: false,
            shows_warnings: false,
            exposures,
            marks: MarkTextures::default(),
        }
    }
}

/// Why a photo has no mark where the camera focused, if that is known.
pub(crate) fn why_no_focus(focus: &Focus) -> Option<&'static str> {
    match focus {
        Focus::Unread | Focus::At(_) => None,
        Focus::NotRecorded => Some("No focus point known for this photo"),
        Focus::UnknownCamera => Some(
            "No focus point known for this photo. It can be read for Canon EOS and Fujifilm cameras \
             only.",
        ),
        Focus::CroppedAway => Some("The focus point was cropped away"),
    }
}

impl CullerApp {
    /// Marks where the camera focused, and in the loupe zooms there. The next time
    /// it ends both. In between, the user may have gone on to a photo that is
    /// shown whole: then it zooms there first.
    pub(super) fn toggle_focus(&mut self) {
        let focused = self.selection.focused();
        let focus = focused.map_or(Focus::Unread, |id| self.library.focus(id));
        let is_loupe = self.mode == Mode::Loupe;
        if self.inspection.shows_focus {
            let view = self.loupe.view.filter(|_| is_loupe);
            let can_zoom = view.is_some_and(|view| {
                let zoom = self.settings.default_zoom;
                view.is_fit() && view.centered(zoom, &focus).is_some()
            });
            if can_zoom {
                self.loupe.toggle = Some(Around::Focus);
                return;
            }
            self.inspection.shows_focus = false;
            if view.is_some_and(|view| !view.is_fit()) {
                self.loupe.toggle = Some(Around::Pointer);
            }
            return;
        }
        self.inspection.shows_focus = true;
        if is_loupe {
            // What there is to say stands beside the photo.
            self.loupe.toggle = Some(Around::Focus);
        } else if let Some(reason) = why_no_focus(&focus) {
            self.say(Said::Text(reason.into()));
        }
    }
}
