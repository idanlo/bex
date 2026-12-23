//! Dragging files between Bex and other programs.

use bex_core::{error::Result, path::LocalPath};
use bitflags::bitflags;

use crate::{Image, Owner, Registration};

bitflags! {
    /// What a drop does, or may do. The values are Windows' own `DROPEFFECT`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DropEffects: u32 {
        /// The files are copied.
        const COPY = 1;
        /// The files are moved.
        const MOVE = 2;
        /// Shortcuts are made.
        const LINK = 4;
    }
}

/// Where a drag is, and what is held down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragState {
    /// Position in the window, in physical pixels.
    pub x: i32,
    /// Position in the window, in physical pixels.
    pub y: i32,
    /// The Ctrl key.
    pub ctrl: bool,
    /// The Shift key.
    pub shift: bool,
    /// The Alt key.
    pub alt: bool,
    /// Dragging with the right button: ask what to do after the drop. On the drop itself no button is down any more,
    /// so this tells how it was before.
    pub right_button: bool,
}

/// What happens over a window of ours.
#[derive(Clone, Debug)]
pub enum DropEvent {
    /// A drag came in.
    Enter {
        /// What is dragged. Empty if it isn't files.
        paths: Vec<LocalPath>,
        /// What the source permits.
        allowed: DropEffects,
        /// Position and keys.
        state: DragState,
    },
    /// It moved, or a key changed. Comes often: answer from memory.
    Over(DragState),
    /// It went away, or was given up.
    Leave,
    /// The files were let go here.
    Drop(DragState),
}

/// Answers each [`DropEvent`] with the effect a drop would have there. Empty: not possible.
pub type DropHandler = Box<dyn FnMut(DropEvent) -> DropEffects>;

/// The picture under the pointer while dragging.
#[derive(Clone, Debug)]
pub struct DragImage {
    /// The picture.
    pub image: Image,
    /// Where in the picture the pointer is.
    pub hot_x: i32,
    /// Where in the picture the pointer is.
    pub hot_y: i32,
}

/// Drag and drop with every other program (windows-shell.md, section 10).
///
/// Everything here belongs to the main thread, the one the window lives on.
pub trait DragDrop: Send + Sync {
    /// Receives drops for a window, instead of GPUI's target, which can only copy.
    ///
    /// `handler` runs inside a Windows callback, where GPUI may be in the middle of an update. It must not touch a disk
    /// and must cope with entities that are borrowed: keep the last answer then.
    fn accept_drops(&self, window: Owner, handler: DropHandler) -> Result<Registration>;

    /// Drags files out, and returns what the target did with them, or an empty set if it was given up.
    ///
    /// Runs a modal loop until the button is released. Call it from a spawned task, **never** inside an entity update.
    /// After a move, don't delete anything: the target has moved the files itself.
    fn drag(
        &self,
        window: Owner,
        paths: &[LocalPath],
        allowed: DropEffects,
        image: Option<&DragImage>,
    ) -> Result<DropEffects>;
}

/// What a drop does by Explorer's rules: Ctrl copies, Shift moves, Alt or Ctrl+Shift links. Without a key it moves
/// within a volume and copies to another. Empty if the source doesn't permit it.
pub fn default_drop_effect(
    state: DragState,
    same_volume: bool,
    allowed: DropEffects,
) -> DropEffects {
    let wanted = match (state.ctrl, state.shift, state.alt) {
        (_, _, true) | (true, true, _) => DropEffects::LINK,
        (true, false, _) => DropEffects::COPY,
        (false, true, _) => DropEffects::MOVE,
        // Without a key, a source that doesn't allow the usual effect gets the other one.
        _ if same_volume && allowed.contains(DropEffects::MOVE) => DropEffects::MOVE,
        _ if allowed.contains(DropEffects::COPY) => DropEffects::COPY,
        _ => allowed & DropEffects::MOVE,
    };
    wanted & allowed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_follow_explorer() {
        let all = DropEffects::all();
        let keys = |ctrl, shift, alt| DragState {
            ctrl,
            shift,
            alt,
            ..DragState::default()
        };
        assert_eq!(
            default_drop_effect(keys(false, false, false), true, all),
            DropEffects::MOVE
        );
        assert_eq!(
            default_drop_effect(keys(false, false, false), false, all),
            DropEffects::COPY
        );
        assert_eq!(
            default_drop_effect(keys(true, false, false), true, all),
            DropEffects::COPY
        );
        assert_eq!(
            default_drop_effect(keys(false, true, false), false, all),
            DropEffects::MOVE
        );
        assert_eq!(
            default_drop_effect(keys(true, true, false), true, all),
            DropEffects::LINK
        );
        assert_eq!(
            default_drop_effect(keys(false, false, true), true, all),
            DropEffects::LINK
        );
        // A source that only allows copies, such as a zip open in Explorer.
        assert_eq!(
            default_drop_effect(keys(false, false, false), true, DropEffects::COPY),
            DropEffects::COPY
        );
        assert_eq!(
            default_drop_effect(keys(false, true, false), true, DropEffects::COPY),
            DropEffects::empty()
        );
    }
}
