//! Bursts as stacks: which are open, what each closed one shows, and keeping the
//! best of one.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use culler_core::{CameraKey, PhotoId, Selection, Shot, SortKey, Stack, StackId, Stacks};
use culler_xmp::{Change, Rating};

use super::{CullerApp, Mode, Said};
use crate::settings::View;
use crate::ui::status::{count, plural};

/// Seconds, and billionths of one, if both are known.
type Time = Option<(i64, u32)>;

#[derive(Default)]
pub(crate) struct StackState {
    maker: Stacks,
    /// What the stacks were made of: the photos that pass the filter, in order,
    /// and the gap, if there are stacks.
    photos: Vec<(PhotoId, Time)>,
    /// Where each of them is in that order.
    places: HashMap<PhotoId, usize>,
    gap: Option<Duration>,
    piles: Vec<Pile>,
    /// For each photo that is in a stack: its pile, and which one of it it is.
    of: HashMap<PhotoId, (usize, usize)>,
    /// The photo to focus instead of the one that a closed stack showed, which
    /// is gone.
    heir: Option<PhotoId>,
    /// Whether stacks are open, except for those in `others`.
    are_open: bool,
    others: HashSet<StackId>,
    /// Closed ones hide nothing, as in the filmstrip.
    shows_all: bool,
    /// How often stacks were made.
    count: usize,
    /// The next time, closed stacks may show another photo.
    is_renewal_due: bool,
    /// They have changed since the grid was last drawn, so the user may not have
    /// seen which photos are in one.
    is_unseen: bool,
    /// The very last click was on a number, and the click before that.
    is_clicked: bool,
    was_clicked: bool,
}

/// A stack, or a photo on its own.
struct Pile {
    stack: Stack,
    is_open: bool,
    /// What it shows while closed. `None` if that is still to be found.
    front: Option<PhotoId>,
}

/// What there is to say about a photo in a stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InStack {
    pub id: StackId,
    pub is_open: bool,
    /// How many photos the stack has, and which one this is, from 1.
    pub count: usize,
    pub number: usize,
}

impl StackState {
    fn pile(&self, id: PhotoId) -> Option<&Pile> {
        self.of.get(&id).map(|&(at, _)| &self.piles[at])
    }

    pub fn about(&self, id: PhotoId) -> Option<InStack> {
        let &(at, place) = self.of.get(&id)?;
        let pile = &self.piles[at];
        Some(InStack {
            id: pile.stack.id?,
            is_open: pile.is_open || self.shows_all,
            count: pile.stack.photos.len(),
            number: place + 1,
        })
    }

    /// How many photos there are, also those that no cell shows.
    pub fn photo_count(&self) -> usize {
        self.photos.len()
    }

    /// Which one of them `id` is, from 1.
    pub fn number_of(&self, id: PhotoId) -> Option<usize> {
        self.places.get(&id).map(|place| place + 1)
    }

    /// All of them, in order, also those that no cell shows.
    pub fn photos(&self) -> impl Iterator<Item = PhotoId> {
        self.photos.iter().map(|&(id, _)| id)
    }

    /// What to say after a number of `photos`, about the others in their closed
    /// stacks.
    pub fn left_out(&self, photos: &[PhotoId]) -> String {
        let stacks = photos.iter().filter_map(|&id| self.about(id));
        let closed = stacks.filter(|stack| !stack.is_open);
        match closed.map(|stack| stack.count - 1).sum::<usize>() {
            0 => String::new(),
            hidden => format!(", not the {} hidden in their stacks", count(hidden)),
        }
    }

    /// The other photos in the closed stacks of `photos`.
    pub fn hidden_behind(&self, photos: &[PhotoId]) -> Vec<PhotoId> {
        if self.shows_all {
            return Vec::new();
        }
        let closed = |id: PhotoId| self.pile(id).filter(|pile| !pile.is_open);
        let photos = photos.iter().filter_map(|&id| Some((id, closed(id)?)));
        let others = photos.flat_map(|(id, pile)| {
            let all = pile.stack.photos.iter().copied();
            all.filter(move |&other| other != id)
        });
        others.collect()
    }

    /// What the grid shows: all but those that a closed stack hides.
    fn cells(&self) -> Vec<PhotoId> {
        if self.of.is_empty() || self.shows_all {
            return self.photos().collect();
        }
        let mut shown = HashSet::new();
        for pile in &self.piles {
            match pile.front {
                Some(front) => _ = shown.insert(front),
                None => shown.extend(&pile.stack.photos),
            }
        }
        // Stacks of two cameras can overlap: opened, each photo goes where it
        // was taken.
        self.photos().filter(|id| shown.contains(id)).collect()
    }

    fn stacks(&self) -> impl Iterator<Item = &Pile> {
        self.piles.iter().filter(|pile| pile.stack.id.is_some())
    }

    pub fn stack_count(&self) -> usize {
        self.stacks().count()
    }

    pub fn has_closed(&self) -> bool {
        self.stacks().any(|pile| !pile.is_open)
    }

    /// The photo that is shown instead of `id`, which a closed stack may hide.
    fn front(&self, id: PhotoId) -> Option<PhotoId> {
        let pile = self.pile(id).filter(|_| !self.shows_all)?;
        pile.front
    }

    /// The photo of the grid that `id` is, or that stands for it.
    pub fn shown_for(&self, id: PhotoId) -> PhotoId {
        self.front(id).unwrap_or(id)
    }

    /// Opens the closed stacks of which several photos are selected. They would show
    /// only one of them, and the others would be deselected. Returns how many.
    pub fn open_selected(&mut self, selection: &Selection) -> usize {
        self.is_renewal_due = true;
        let mut opened = 0;
        for at in 0..self.piles.len() {
            let pile = &mut self.piles[at];
            let photos = pile.stack.photos.iter();
            let selected = photos.filter(|&&id| selection.contains(id)).count();
            if let Some(id) = pile.stack.id.filter(|_| !pile.is_open && selected > 1) {
                pile.is_open = true;
                pile.front = None;
                self.set_open(id, true);
                self.is_unseen = true;
                opened += 1;
            }
        }
        opened
    }

    /// Lets the closed stack of `id` show it. Returns whether it did not before.
    fn put_in_front(&mut self, id: PhotoId) -> bool {
        let Some(&(at, _)) = self.of.get(&id) else {
            return false;
        };
        let pile = &mut self.piles[at];
        !pile.is_open && pile.front.replace(id) != Some(id)
    }

    fn set_open(&mut self, id: StackId, is_open: bool) {
        match is_open == self.are_open {
            true => self.others.remove(&id),
            false => self.others.insert(id),
        };
    }

    /// Takes in new stacks. One stays open if any photo of it was seen in an
    /// open one, so that nothing the user has laid open goes out of sight. And
    /// one opens if several photos of it are selected: closed, it would show only
    /// one of them, and the others would be deselected.
    fn replace(&mut self, stacks: Vec<Stack>, selection: &Selection) {
        let before = std::mem::take(&mut self.piles);
        let of = std::mem::take(&mut self.of);
        let pile = |id: &PhotoId| of.get(id).map(|&(at, _)| &before[at]);
        for stack in stacks {
            let Some(id) = stack.id else {
                self.piles.push(Pile {
                    front: stack.photos.first().copied(),
                    stack,
                    is_open: false,
                });
                continue;
            };
            let photos = || stack.photos.iter();
            let is_open = self.are_open != self.others.contains(&id)
                || photos().any(|id| pile(id).is_some_and(|pile| pile.is_open))
                || photos().filter(|id| selection.contains(**id)).count() > 1;
            self.set_open(id, is_open);
            let is_front = |id: &&PhotoId| pile(id).is_some_and(|pile| pile.front == Some(**id));
            let front = photos().find(is_front).copied();
            let at = self.piles.len();
            let places = photos().zip(0..).map(|(&id, place)| (id, (at, place)));
            self.of.extend(places);
            self.piles.push(Pile {
                front: front.filter(|_| !is_open),
                stack,
                is_open,
            });
        }
    }

    /// To be called with each click, before anything reacts to it.
    pub fn notice_click(&mut self) {
        self.was_clicked = std::mem::take(&mut self.is_clicked);
    }

    /// Whether the click before the one in this frame was on a number. That has
    /// brought other photos under the pointer, so a double click is not for them.
    pub fn was_clicked_before(&self) -> bool {
        self.was_clicked
    }
}

impl CullerApp {
    /// How often stacks were made, which is only when the photos, their times,
    /// the filter or the gap have changed.
    pub fn restacks(&self) -> usize {
        self.stacks.count
    }

    /// Between two photos of a stack, if there are stacks now.
    fn gap(&self) -> Option<Duration> {
        let is_on = self.settings.stacks && self.sort.key == SortKey::Captured;
        let millis = (self.settings.stack_gap * 1000.0).round() as u64;
        is_on.then(|| Duration::from_millis(millis))
    }

    /// What the grid shows of `photos`, which pass the filter and are in order:
    /// all but those that a closed stack hides.
    pub(super) fn cells_of(&mut self, photos: Vec<PhotoId>) -> Vec<PhotoId> {
        let survivor = self.survivor(&photos);
        self.stacks.shows_all = self.settings.view == View::Filmstrip;
        self.make_stacks(&photos);
        let renews = std::mem::take(&mut self.stacks.is_renewal_due);
        let fronts = self.fronts(renews);
        for (pile, front) in self.stacks.piles.iter_mut().zip(fronts) {
            pile.front = front;
        }
        // Alone on the screen, the survivor itself comes next, not the best one.
        if self.mode == Mode::Loupe
            && let Some(id) = survivor
        {
            self.stacks.put_in_front(id);
        }
        let stacks = &self.stacks;
        let heir = survivor.map(|id| stacks.shown_for(id));
        self.grid.stand_in(|id| stacks.front(id));
        self.stacks.heir = heir;
        self.stacks.cells()
    }

    /// What to say after a number of `photos`, about the others in their closed
    /// stacks. Nothing in the loupe, where the arrows reach them.
    pub(crate) fn left_out(&self, photos: &[PhotoId]) -> String {
        match self.mode {
            Mode::Loupe => String::new(),
            Mode::Grid | Mode::Compare => self.stacks.left_out(photos),
        }
    }

    /// What the arrow keys go through: the cells of the grid, or with one photo on
    /// screen all photos, also those that closed stacks hide.
    pub(crate) fn lineup(&self) -> Vec<PhotoId> {
        match self.mode {
            Mode::Loupe => self.stacks.photos().collect(),
            Mode::Grid | Mode::Compare => self.selection.visible().to_vec(),
        }
    }

    /// Goes so many photos on, or back if negative, and stops at the ends.
    pub(super) fn step_in_loupe(&mut self, by: isize) {
        let photos = self.lineup();
        let focused = self.selection.focused();
        if let Some(at) = photos.iter().position(|&id| Some(id) == focused) {
            let to = at.saturating_add_signed(by).min(photos.len() - 1);
            self.turn_to(photos[to]);
        }
    }

    /// Selects `id` alone. A closed stack that hides it stays closed and shows it
    /// from now on: so the photo that has the focus is always one of the grid's
    /// too, and whatever is done to that is done to the one on screen.
    pub(super) fn turn_to(&mut self, id: PhotoId) {
        self.turn(id, |selection| selection.click(id));
    }

    fn turn(&mut self, id: PhotoId, select: impl FnOnce(&mut Selection)) {
        if !self.stacks.put_in_front(id) {
            return self.change_selection(select);
        }
        let stacks = &self.stacks;
        self.grid.stand_in(|id| stacks.front(id));
        let cells = stacks.cells();
        self.change_selection(|selection| {
            selection.set_visible(cells);
            select(selection);
        });
        self.grid.list_changed();
    }

    /// Back in the grid, the closed stack of the photo that was on screen shows its
    /// best one, which takes over the focus. Others that are selected stay so.
    pub(super) fn show_best_of_burst(&mut self) {
        let Some(id) = self.selection.focused().filter(|_| !self.stacks.shows_all) else {
            return;
        };
        let rating = |id: PhotoId| self.photo(id).and_then(|photo| photo.xmp.rating);
        let pile = self.stacks.pile(id).filter(|pile| !pile.is_open);
        let Some(best) = pile.map(|pile| pile.stack.front(rating)) else {
            return;
        };
        if best == id {
            return;
        }
        match self.selection.ids().len() {
            1 => self.turn_to(best),
            _ => self.turn(best, |selection| selection.toggle(best)),
        }
        self.release();
    }

    /// If the only selected photo is on show for a closed stack and is not among
    /// `photos`, the next one of that stack that is. If it is alone on the screen,
    /// the next one of all: after the last one of a burst, the user goes on.
    fn survivor(&self, photos: &[PhotoId]) -> Option<PhotoId> {
        let id = self.selection.focused()?;
        if photos.contains(&id) || self.selection.ids() != [id] {
            return None;
        }
        let next_in = |all: &[PhotoId]| {
            let at = all.iter().position(|&other| other == id)?;
            let (before, after) = all.split_at(at);
            let mut others = after.iter().chain(before.iter().rev());
            others.find(|id| photos.contains(id)).copied()
        };
        match self.mode {
            Mode::Loupe => next_in(&self.lineup()),
            // The selection goes on by itself, as no photo is hidden there.
            Mode::Grid if self.is_strip() => None,
            Mode::Grid | Mode::Compare => {
                let pile = self.stacks.pile(id).filter(|pile| !pile.is_open)?;
                next_in(&pile.stack.photos)
            }
        }
    }

    /// Keeps the focus in a stack whose photo is gone. To be called once the grid
    /// has its new list.
    pub(super) fn focus_heir(&mut self) {
        if let Some(id) = self.stacks.heir.take() {
            self.selection.click(id);
        }
    }

    fn make_stacks(&mut self, photos: &[PhotoId]) {
        let gap = self.gap();
        let with_time = |&id: &PhotoId| {
            // Where a held photo stands goes by the time it had.
            let photo = self.held.get(&id).or_else(|| self.photo(id));
            (id, photo.and_then(|it| it.captured.zip(it.captured_nanos)))
        };
        let photos: Vec<_> = photos.iter().map(with_time).collect();
        if gap == self.stacks.gap && photos == self.stacks.photos {
            return;
        }
        let stacks = gap.map_or(Vec::new(), |gap| {
            let camera = |&(id, _): &(PhotoId, Time)| {
                let known = self.library.known(id);
                known.map_or(CameraKey::default(), |known| {
                    CameraKey::new(&known.camera, known.serial_number())
                })
            };
            let cameras: Vec<_> = photos.iter().map(camera).collect();
            let shots = photos.iter().zip(&cameras).map(|(&(id, time), camera)| {
                let nanos = |(seconds, nanos): (i64, u32)| {
                    i128::from(seconds) * 1_000_000_000 + i128::from(nanos)
                };
                let time = time.map(nanos);
                Shot { id, time, camera }
            });
            let shots: Vec<_> = shots.collect();
            self.stacks.maker.group(&shots, gap)
        });
        self.stacks.replace(stacks, &self.selection);
        self.stacks.gap = gap;
        let places = photos.iter().zip(0..).map(|(&(id, _), place)| (id, place));
        self.stacks.places = places.collect();
        self.stacks.photos = photos;
        self.stacks.count += 1;
        self.stacks.is_unseen = true;
    }

    /// What each closed stack is to show. While the user is at a photo, none
    /// changes, whatever is rated meanwhile, unless `renews` says that the focus
    /// has moved. Then those that are held in place still do not.
    fn fronts(&self, renews: bool) -> Vec<Option<PhotoId>> {
        let focused = self.selection.focused();
        let keeps_all = !renews && focused.is_some();
        // With nothing selected, the arrow keys go on from here, so it stays.
        let focused = focused.or_else(|| {
            let at = self.selection.cursor()?;
            self.selection.visible().get(at).copied()
        });
        let rating = |id: PhotoId| self.photo(id).and_then(|photo| photo.xmp.rating);
        let front = |pile: &Pile| {
            let photos = &pile.stack.photos;
            if pile.is_open {
                return None;
            }
            if photos.len() == 1 {
                return pile.front;
            }
            if let Some(id) = focused.filter(|id| photos.contains(id)) {
                return Some(id);
            }
            // What is selected stays so.
            let selected = photos.iter().copied();
            let selected: Vec<_> = selected.filter(|&id| self.selection.contains(id)).collect();
            if !selected.is_empty() {
                let selected = Stack {
                    id: None,
                    photos: selected,
                };
                return Some(selected.front(rating));
            }
            let is_kept = |id: &PhotoId| keeps_all || self.held.contains_key(id);
            let kept = pile.front.filter(is_kept);
            Some(kept.unwrap_or_else(|| pile.stack.front(rating)))
        };
        self.stacks.piles.iter().map(front).collect()
    }

    /// Lets closed stacks show another photo, because the focus has moved.
    /// Returns whether any will.
    pub(super) fn renew_stacks(&mut self) -> bool {
        let fronts = self.fronts(true);
        let before = self.stacks.piles.iter().map(|pile| pile.front);
        self.stacks.is_renewal_due = !before.eq(fronts);
        self.stacks.is_renewal_due
    }

    /// Brings the stacks in line with the settings.
    pub(super) fn update_stacks(&mut self) {
        if self.gap() != self.stacks.gap {
            self.arrange();
        }
    }

    /// To be called before the window is drawn.
    pub(super) fn show_stacks(&mut self) {
        self.stacks.is_unseen = self.mode != Mode::Grid;
    }

    /// Opens or closes a stack.
    pub(crate) fn toggle_stack(&mut self, id: StackId) {
        let mut piles = self.stacks.piles.iter_mut();
        let Some(pile) = piles.find(|pile| pile.stack.id == Some(id)) else {
            return;
        };
        pile.is_open = !pile.is_open;
        pile.front = None;
        let is_open = pile.is_open;
        self.stacks.set_open(id, is_open);
        self.stacks.is_unseen = true;
        self.arrange();
    }

    /// The same by a click on its number.
    pub(crate) fn click_stack(&mut self, id: StackId) {
        self.stacks.is_clicked = true;
        self.toggle_stack(id);
    }

    /// Opens the closed stack that hides `id`, if one does.
    pub(super) fn uncover(&mut self, id: PhotoId) {
        let pile = self.stacks.pile(id);
        let is_hidden = |pile: &&Pile| !pile.is_open && pile.front != Some(id);
        let pile = pile.filter(|_| !self.stacks.shows_all).filter(is_hidden);
        if let Some(stack) = pile.and_then(|pile| pile.stack.id) {
            self.toggle_stack(stack);
        }
    }

    pub(crate) fn open_all_stacks(&mut self, is_open: bool) {
        self.stacks.are_open = is_open;
        self.stacks.others.clear();
        self.stacks.is_unseen = true;
        for pile in &mut self.stacks.piles {
            if pile.stack.id.is_some() && pile.is_open != is_open {
                pile.is_open = is_open;
                pile.front = None;
            }
        }
        self.arrange();
    }

    /// The stack of the focused photo. Without one, says why.
    fn focused_stack(&mut self) -> Option<(PhotoId, InStack)> {
        let id = self.selection.focused()?;
        let stack = self.stacks.about(id);
        if stack.is_none() {
            let text = if !self.settings.stacks {
                "Stacks are turned off."
            } else if self.gap().is_none() {
                "Stacks need the order by capture time."
            } else {
                "This photo is not in a stack."
            };
            self.say(Said::Text(text.into()));
        }
        Some((id, stack?))
    }

    pub(super) fn toggle_focused_stack(&mut self) {
        if self.is_comparing() {
            // Closing it would take away most of what is compared.
            let view = self.view_name();
            let text = format!("Return to the {view} to open or close a stack.");
            return self.say(Said::Text(text));
        }
        let Some((id, stack)) = self.focused_stack() else {
            return;
        };
        let was_open = self.stacks.pile(id).is_some_and(|pile| pile.is_open);
        self.toggle_stack(stack.id);
        self.grid.reveal_focus();
        // In the grid, that can be seen.
        if self.has_large_photo() {
            let count = stack.count;
            self.say(Said::Text(match was_open {
                false => format!("The gallery now shows all {count} photos of this stack."),
                true => format!("The gallery now shows one of the {count} photos of this stack."),
            }));
        }
    }

    /// Rejects the photos of the open stack with the focus that are not
    /// selected.
    pub(super) fn keep_selected(&mut self) {
        let Some((id, stack)) = self.focused_stack() else {
            return;
        };
        let refusal = match (stack.is_open, self.mode) {
            (false, _) => Some("Open the stack first (G). Nothing was rejected.".to_owned()),
            // There the rest is out of sight.
            (true, Mode::Loupe | Mode::Compare) => Some(format!(
                "Return to the {} to reject the rest of a stack. Nothing was rejected.",
                self.view_name()
            )),
            (true, Mode::Grid) if self.stacks.is_unseen => {
                let text = "This stack has just changed. Look at it, then press Shift+X again.";
                Some(text.to_owned())
            }
            (true, Mode::Grid) => None,
        };
        if let Some(text) = refusal {
            return self.say(Said::Text(text));
        }
        let mut rest = self
            .stacks
            .pile(id)
            .map_or(Vec::new(), |pile| pile.stack.photos.clone());
        rest.retain(|&id| !self.selection.contains(id));
        if rest.is_empty() {
            let text = "The whole stack is selected, so nothing was rejected.";
            return self.say(Said::Text(text.into()));
        }
        // One that is not read yet may have a rating that nobody has seen.
        let is_unread = |id: &&PhotoId| !self.library.has_marks_answer(**id);
        let unread = rest.iter().filter(is_unread).count();
        if unread > 0 {
            return self.say(Said::Text(format!(
                "Still reading {} of this stack. Nothing was rejected.",
                plural(unread, "photo")
            )));
        }
        // They stay in sight, whatever the filter, until the focus moves.
        self.hold(&rest);
        let change = Change {
            rating: Some(Rating::Rejected),
            label: None,
        };
        self.library.mark(&rest, change);
        self.refresh();
        self.grid.reveal_focus();
        self.say(Said::Text(format!(
            "Rejected {} of this stack and kept {}. {}+Z takes it back.",
            plural(rest.len(), "photo"),
            stack.count - rest.len(),
            crate::words::cmd()
        )));
    }
}
