//! Tabs that come and go: a new one grows into the strip, a closed one shrinks out of it, and the others go along.
//!
//! Only the picture of the strip is late. The tab itself is open or gone before the first of these frames, and what is
//! left of a closed one is only a picture: it has no id, takes no click and no drop, and no accessibility tool sees it.
//!
//! What came and went is found by comparing the tabs with those of the last frame. So any number of changes between two
//! frames is one step, and the tabs that a window opens with, which are there in its first frame, don't move.

use std::time::{Duration, Instant};

use bex_ui::{IconSource, motion};
use gpui::{EntityId, Pixels, SharedString, px};

/// How far a tab comes up from the edge of the strip, along the top.
const RISE: Pixels = px(12.);
/// How far it comes in from the side, down the side.
const GLIDE: Pixels = px(16.);
/// About one frame. The first picture after a press shows the change already.
const FIRST_STEP: Duration = Duration::from_millis(8);

/// What is still drawn of a tab after it closed.
#[derive(Clone)]
pub(super) struct Face {
    pub(super) entity: EntityId,
    pub(super) title: SharedString,
    pub(super) icon: IconSource,
    pub(super) selected: bool,
    pub(super) shows_close: bool,
}

/// How much of its place a tab has while it comes or goes. 1 is all of it; one that comes goes a little beyond.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Share(f32);

impl Share {
    pub(super) fn of(self, size: Pixels) -> Pixels {
        size * self.0
    }

    pub(super) fn at_most_all(self) -> Self {
        Self(self.0.min(1.))
    }

    pub(super) fn opacity(self) -> f32 {
        self.0.clamp(0., 1.)
    }

    /// How far below its place it is. Never above it: a tab along the top stands on the content of the window.
    pub(super) fn rise(self) -> Pixels {
        RISE * (1. - self.opacity())
    }

    /// How far beside its place it is, for tabs down the side.
    pub(super) fn glide(self) -> Pixels {
        GLIDE * (self.0 - 1.)
    }
}

fn progress(started: Instant, now: Instant, duration: Duration) -> Option<f32> {
    let gone = now.saturating_duration_since(started) + FIRST_STEP;
    (gone < duration).then(|| gone.as_secs_f32() / duration.as_secs_f32())
}

#[derive(Clone, Copy)]
enum Change {
    Comes { started: Instant },
    Goes { started: Instant, from: f32 },
}

impl Change {
    /// `None` once it is over.
    fn share(self, now: Instant) -> Option<f32> {
        match self {
            Self::Comes { started } => {
                progress(started, now, motion::DURATION_TAB_IN).map(motion::ease_pop)
            }
            Self::Goes { started, from } => progress(started, now, motion::DURATION_TAB_OUT)
                .map(|t| from * (1. - motion::ease_out(t))),
        }
    }
}

struct Shown {
    face: Face,
    change: Option<Change>,
}

impl Shown {
    fn goes(&self) -> bool {
        matches!(self.change, Some(Change::Goes { .. }))
    }
}

/// The width that all tabs along the top have, on its way from one to another.
struct Width {
    from: Pixels,
    to: Pixels,
    started: Instant,
    /// The width of the window. When that changes, the tabs follow at once.
    room: Pixels,
}

impl Width {
    fn rest(&self, now: Instant) -> Option<Pixels> {
        // Narrower is for a new tab. Both keep the same pace, or the buttons after the tabs would go back and forth.
        let t = if self.to < self.from {
            progress(self.started, now, motion::DURATION_TAB_IN)
                .map(|t| motion::ease_pop(t).min(1.))
        } else {
            progress(self.started, now, motion::DURATION_TAB_OUT).map(motion::ease_out)
        };
        t.map(|t| (self.from - self.to) * (1. - t))
    }
}

/// The strip as it was last drawn, and what is on its way in it.
#[derive(Default)]
pub(super) struct TabMotion {
    /// From first to last, with those that are going where they were.
    shown: Vec<Shown>,
    width: Option<Width>,
}

impl TabMotion {
    /// Takes over the tabs that there are now. Without `animate` everything is in its place at once.
    pub(super) fn follow(&mut self, tabs: Vec<Face>, animate: bool, now: Instant) {
        let still = |face| Shown { face, change: None };
        let is_same = self.shown.iter().all(|shown| shown.change.is_none())
            && self.shown.len() == tabs.len()
            && (self.shown.iter().zip(&tabs)).all(|(shown, face)| shown.face.entity == face.entity);
        if is_same || self.shown.is_empty() || !animate {
            self.shown = tabs.into_iter().map(still).collect();
            return;
        }
        // Those that go stay behind the tab that was before them, wherever that is now.
        let mut going: Vec<(Option<EntityId>, Shown)> = Vec::new();
        let mut kept: Vec<Shown> = Vec::new();
        for mut shown in std::mem::take(&mut self.shown) {
            let entity = shown.face.entity;
            let share = shown.change.and_then(|change| change.share(now));
            if share.is_none() {
                if shown.goes() {
                    continue;
                }
                shown.change = None;
            }
            if !shown.goes() && !tabs.iter().any(|face| face.entity == entity) {
                shown.change = Some(Change::Goes {
                    started: now,
                    // One that hadn't arrived yet goes back from where it is.
                    from: share.unwrap_or(1.),
                });
            }
            if shown.goes() {
                going.push((kept.last().map(|kept| kept.face.entity), shown));
            } else {
                kept.push(shown);
            }
        }
        let mut going_after = |tab: Option<EntityId>| {
            let going = going.extract_if(.., |(behind, _)| *behind == tab);
            going.map(|(_, shown)| shown).collect::<Vec<_>>()
        };
        self.shown = going_after(None);
        for face in tabs {
            let entity = face.entity;
            let change = match kept.iter().find(|kept| kept.face.entity == entity) {
                Some(kept) => kept.change,
                None => Some(Change::Comes { started: now }),
            };
            self.shown.push(Shown { face, change });
            self.shown.extend(going_after(Some(entity)));
        }
    }

    /// The width to draw the tabs along the top with, when they should have `target` in a window that is `room` wide.
    pub(super) fn width(
        &mut self,
        target: Pixels,
        room: Pixels,
        animate: bool,
        now: Instant,
    ) -> Pixels {
        let from = match &self.width {
            Some(width) if animate && width.room == room => {
                if width.to == target {
                    return target + width.rest(now).unwrap_or_default();
                }
                width.to + width.rest(now).unwrap_or_default()
            }
            _ => target,
        };
        let width = self.width.insert(Width {
            from,
            to: target,
            started: now,
            room,
        });
        target + width.rest(now).unwrap_or_default()
    }

    /// The tabs are down the side, where they are as wide as the strip.
    pub(super) fn forget_width(&mut self) {
        self.width = None;
    }

    /// The share of a tab that is still coming.
    pub(super) fn arriving(&self, tab: EntityId, now: Instant) -> Option<Share> {
        let shown = self.shown.iter().find(|shown| shown.face.entity == tab)?;
        shown.change?.share(now).map(Share)
    }

    /// Whether a tab was still coming when the tabs were last compared.
    pub(super) fn arrives(&self, tab: EntityId) -> bool {
        let shown = self.shown.iter().find(|shown| shown.face.entity == tab);
        shown.is_some_and(|shown| matches!(shown.change, Some(Change::Comes { .. })))
    }

    /// What is left of closed tabs right after `tab`, or before the first one.
    pub(super) fn going_after(
        &self,
        tab: Option<EntityId>,
        now: Instant,
    ) -> impl Iterator<Item = (&Face, Share)> {
        let start = tab.map_or(0, |tab| {
            let place = |shown: &Shown| shown.face.entity == tab;
            let index = self.shown.iter().position(place);
            index.map_or(self.shown.len(), |index| index + 1)
        });
        self.shown[start..]
            .iter()
            .take_while(|shown| shown.goes())
            .filter_map(move |shown| Some((&shown.face, Share(shown.change?.share(now)?))))
    }

    #[cfg(test)]
    pub(super) fn pictures(&self) -> usize {
        self.shown.iter().filter(|shown| shown.goes()).count()
    }

    /// Whether another frame is needed.
    pub(super) fn is_moving(&self, now: Instant) -> bool {
        self.shown
            .iter()
            .any(|shown| shown.change.is_some_and(|c| c.share(now).is_some()))
            || (self.width.as_ref()).is_some_and(|w| w.from != w.to && w.rest(now).is_some())
    }
}
