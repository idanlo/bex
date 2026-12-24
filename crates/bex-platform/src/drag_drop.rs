//! Dragging files between Bex and other programs.

use std::sync::Arc;

use bex_core::{dir::Item, entry::Time, error::Result, path::LocalPath};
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
    /// The files were let go here. The keys are those of this very moment, as Explorer has it: who lets go of Ctrl
    /// together with the button gets a move, though the tag said copy.
    Drop(DragState),
}

/// What a drop would do where the pointer is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropAnswer {
    /// One of the effects. Empty: nothing can be dropped here.
    pub effect: DropEffects,
    /// The tag beside the pointer. Without one, Windows shows its own word for the effect, or nothing.
    pub tag: Option<DropTag>,
}

/// The text beside the pointer, such as "Move to invoices-2026". The last part is in the accent colour.
///
/// Every program that drags files with the shell shows it, Explorer and Bex among them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropTag {
    /// The sentence, with `%1` in place of the name: "Move to %1". At most 259 UTF-16 units.
    pub text: Arc<str>,
    /// The name.
    pub name: Arc<str>,
}

impl DropAnswer {
    /// Nothing can be dropped here.
    pub const NO: DropAnswer = DropAnswer {
        effect: DropEffects::empty(),
        tag: None,
    };

    /// An effect with a tag: `DropAnswer::new(DropEffects::MOVE, "Move to %1", "invoices-2026")`. Also for "Can't move
    /// here", with an empty effect.
    pub fn new(effect: DropEffects, text: impl Into<Arc<str>>, name: impl Into<Arc<str>>) -> Self {
        let tag = Some(DropTag {
            text: text.into(),
            name: name.into(),
        });
        Self { effect, tag }
    }
}

impl From<DropEffects> for DropAnswer {
    fn from(effect: DropEffects) -> Self {
        Self { effect, tag: None }
    }
}

/// Answers each [`DropEvent`] with what a drop would do there. The answer to `Leave` is not looked at.
///
/// For `Drop` it says what Bex does with the files from now on. Queue the work and return at once, because the other
/// program stands still until then. After a drop with the right button answer [`DropAnswer::NO`] and show the menu.
pub type DropHandler = Box<dyn FnMut(DropEvent) -> DropAnswer>;

/// Called on the main thread when dragging has ended, with what the target did. See [`DragDrop::drag`].
pub type DragDone = Box<dyn FnOnce(Result<DropEffects>)>;

/// The picture under the pointer while dragging.
#[derive(Clone, Debug)]
pub struct DragImage {
    /// The picture, with straight alpha like every [`Image`].
    pub image: Image,
    /// Where in the picture the pointer is.
    pub hot_x: i32,
    /// Where in the picture the pointer is.
    pub hot_y: i32,
}

/// A file or folder that is about to be dragged. What a list shows of it saves the main thread from asking the disk.
#[derive(Clone, Debug)]
pub struct DragItem {
    /// Absolute path.
    pub path: LocalPath,
    /// Whether it is a folder.
    pub is_folder: bool,
    /// Bytes, 0 for a folder.
    pub size: u64,
    /// When it last changed.
    pub modified: Time,
}

impl DragItem {
    /// A row of a folder that is open.
    pub fn new(folder: &LocalPath, item: &Item) -> Option<Self> {
        let is_folder = item.kind.is_container();
        Some(Self {
            path: folder.join(item.name)?,
            is_folder,
            size: item.size.filter(|_| !is_folder).unwrap_or(0),
            modified: item.modified,
        })
    }
}

/// Files that are about to be dragged.
#[derive(Clone, Debug)]
pub struct Drag {
    /// All of them, in the order of the list. Without any, only windows of Bex can take the drag, which know by
    /// themselves what it is: something from a server that has no path.
    pub items: Vec<DragItem>,
    /// What targets may do with them. All three for ordinary files, `COPY` for what Bex put in a temporary folder.
    pub allowed: DropEffects,
    /// What to show under the pointer. Without it Windows shows a sheet of paper and the number of files.
    pub image: Option<DragImage>,
    /// The right button is the one held down: targets ask what to do.
    pub right_button: bool,
}

/// Drag and drop with every other program (windows-shell.md, section 10).
///
/// Everything here belongs to the main thread, the one the window lives on. It has to be an apartment with OLE
/// (`OleInitialize`), which GPUI takes care of.
///
/// # What GPUI does by itself, and why it isn't enough
///
/// GPUI registers a target for each of its windows. It takes real files only, always says "copy", ignores Ctrl, Shift
/// and Alt, doesn't know the right button, and can't refuse a place. Out of a window it drags with copy only and without
/// a picture, and it starts only once the pointer has left the window (`external_drag_payload`). So don't use
/// `external_drag_payload` or `on_drop::<ExternalPaths>`; use this, for drags inside Bex as well. Then there is one way,
/// the same picture and tag everywhere, and a drag can leave the window and come back.
///
/// # Attaching it to a GPUI window
///
/// ```ignore
/// // In the callback of `cx.open_window`, or any time later, on the main thread. Both calls are fully qualified:
/// // `Window` and the trait `HasWindowHandle` have a method of the same name.
/// let RawWindowHandle::Win32(h) = HasWindowHandle::window_handle(window)?.as_raw() else { .. };
/// let owner = Owner(h.hwnd.get());
/// let (app, handle) = (cx.to_async(), Window::window_handle(window));
/// let last = Cell::new(DropAnswer::NO);
/// let drops = services.drag_drop.accept_drops(owner, Box::new(move |event| {
///     // `update_window` fails, instead of panicking, when GPUI is in the middle of an update. Keep the last answer.
///     let answer = app.clone().update_window(handle, |_, window, cx| {
///         let scale = window.scale_factor();
///         // x and y are physical pixels from the corner of the client area, which is GPUI's (0, 0). Don't ask
///         // `window.mouse_position()`: GPUI hears nothing of the pointer during a drag.
///         let at = |state: DragState| point(px(state.x as f32 / scale), px(state.y as f32 / scale));
///         ..                                    // hit test, highlight, cx.notify(), and the answer
///     });
///     ..
/// }))?;                                         // keep `drops` as long as the window
/// ```
///
/// This replaces GPUI's target. GPUI removes whatever target there is when the window is destroyed, so it doesn't
/// matter which goes first; if the registration does, GPUI logs an error that can be ignored.
///
/// # Starting a drag
///
/// Call [`start_drag`](Self::start_drag) from `on_mouse_move`, once the pointer has moved 4 px with the button down on
/// a row. Don't use GPUI's `on_drag`: it draws a picture of its own.
pub trait DragDrop: Send + Sync {
    /// Receives drops for a window, instead of GPUI's target.
    ///
    /// `handler` runs inside a Windows callback, where GPUI may be in the middle of an update. It must not touch a disk
    /// and must cope with an app that is borrowed: keep the last answer then.
    ///
    /// Nobody has to tell the source to delete anything: Bex moves the files itself, and the source is told so in the
    /// way Explorer does.
    fn accept_drops(&self, window: Owner, handler: DropHandler) -> Result<Registration>;

    /// Drags files out of the window. Returns at once, may be called inside an update, and calls `done` when the drag
    /// is over, outside of any update.
    ///
    /// If the button has been released in the meantime, nothing happens and the result is empty.
    fn start_drag(&self, window: Owner, drag: Drag, done: DragDone) -> Result<()>;

    /// Drags files out and returns when that is over, with what the target did: an empty set if it was given up.
    ///
    /// Runs a modal loop until the button is released. **Never call it inside an entity update, nor from a task**
    /// (`cx.spawn`). GPUI runs no other task until the one it is running returns, so every load, timer and animation
    /// would stand still during the drag. [`start_drag`](Self::start_drag) takes care of this.
    ///
    /// Explorer answers a drop at once and copies in the background, as if the files were its own. So the result says
    /// what the target is doing, and not that it is done. Programs that copy first keep this waiting, and Bex with it.
    ///
    /// After a move, don't delete anything: the target has moved the files itself. If a target wants the source to
    /// delete them, which hardly any does, the files stay and the result is `COPY`.
    fn drag(&self, window: Owner, drag: &Drag) -> Result<DropEffects>;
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
