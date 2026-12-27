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
    /// The files were let go here: those that came with `Enter`. The keys are those of this very moment, as Explorer has
    /// it: who lets go of Ctrl together with the button gets a move, though the tag said copy.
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
/// program stands still until then. Answer [`DropAnswer::NO`] if nothing was queued, whatever the reason: the other
/// program believes the answer. After a drop with the right button answer `NO` as well, and show the menu.
pub type DropHandler = Box<dyn FnMut(DropEvent) -> DropAnswer>;

/// Called on the main thread when dragging has ended, with what the target says. See [`DragDrop::drag`].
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
    /// What to show under the pointer. Without it that is an icon and the number of files, as Explorer has it.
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
/// The handler passes the drag on to GPUI. Then `drag_over` draws highlights, `on_drop` finds the element, and the
/// window comes to the front after a drop, as with GPUI's own target. Elements say what a drop on them would do through a
/// value that all of them know. This code was run as it is, against Explorer:
///
/// ```ignore
/// /// Where a drag is, and what the element under it would do with the files.
/// struct Dragged { state: DragState, allowed: DropEffects, answer: DropAnswer }
/// impl Global for Dragged {}
///
/// // In the callback of `cx.open_window`, or any time later, on the main thread. Both calls are fully qualified:
/// // `Window` and the trait `HasWindowHandle` have a method of the same name.
/// let RawWindowHandle::Win32(h) = HasWindowHandle::window_handle(window)?.as_raw() else { .. };
/// let owner = Owner(h.hwnd.get());
/// let (app, handle) = (cx.to_async(), Window::window_handle(window));
/// let last = RefCell::new(DropAnswer::NO);
/// let drops = services.drag_drop.accept_drops(owner, Box::new(move |event| {
///     let is_drop = matches!(event, DropEvent::Drop(_));
///     let answer = app.clone().update_window(handle, |_, window, cx| {
///         // Physical pixels from the corner of the client area, which is GPUI's (0, 0).
///         let scale = window.scale_factor();
///         let at = |s: DragState| point(px(s.x as f32 / scale), px(s.y as f32 / scale));
///         let dragged = cx.global_mut::<Dragged>();
///         let input = match event {
///             DropEvent::Enter { paths, allowed, state } => {
///                 (dragged.allowed, dragged.state) = (allowed, state);
///                 let paths = ExternalPaths(paths.iter().map(LocalPath::to_path_buf).collect());
///                 FileDropEvent::Entered { position: at(state), paths }
///             }
///             DropEvent::Over(state) => {
///                 dragged.state = state;
///                 FileDropEvent::Pending { position: at(state) }
///             }
///             DropEvent::Drop(state) => {
///                 dragged.state = state;
///                 FileDropEvent::Submit { position: at(state) } // also activates the window
///             }
///             DropEvent::Leave => FileDropEvent::Exited,
///         };
///         dragged.answer = DropAnswer::NO;
///         window.dispatch_event(PlatformInput::FileDrop(input), cx); // an element under it sets the answer
///         cx.global::<Dragged>().answer.clone()
///     });
///     match answer {
///         Ok(answer) => { last.replace(answer.clone()); answer }
///         // GPUI is in the middle of an update, which is rare. Nobody has heard of this event.
///         Err(_) if is_drop => DropAnswer::NO,
///         Err(_) => last.borrow().clone(),
///     }
/// }))?;                                         // keep `drops` as long as the window
///
/// // Every element that takes files: rows of folders, the empty space of the list, breadcrumbs, tabs, ...
/// element
///     .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(..))
///     .on_drag_move::<ExternalPaths>(|event, _, cx| {
///         // Called for all of them, outer ones first, so the innermost one under the pointer has the last word.
///         if event.bounds.contains(&event.event.position) {
///             cx.global_mut::<Dragged>().answer = ..;  // from `default_drop_effect(state, same_volume, allowed)`
///         }
///     })
///     .on_drop::<ExternalPaths>(|paths, _, cx| {
///         // Work it out again, with the keys of this moment. If `state.right_button`, show the menu and leave the
///         // answer as it is. Otherwise queue the work, and then set the answer.
///     })
/// ```
///
/// - Something that covers others, such as a panel over the list, needs an `on_drag_move` as well, which sets
///   [`DropAnswer::NO`]. It is asked after what it covers if it comes later among its parent's children.
/// - Use [`DragState`] for the keys and the button. GPUI is told of a left button without keys.
/// - This replaces GPUI's target. GPUI removes whatever target there is when the window is destroyed, so it doesn't matter
///   which goes first; if the registration does, GPUI logs an error that can be ignored.
///
/// # Starting a drag
///
/// Call [`start_drag`](Self::start_drag) from `on_mouse_move`, once the pointer has moved 4 px with the button down on
/// a row. Don't use GPUI's `on_drag`: it draws a picture of its own. Forget the press before the call: over the window, the
/// drag itself looks like the same movement to GPUI.
///
/// When it is over, the window gets the release of the button that it missed, at a place outside of it. So rows don't
/// stay pressed, and nothing is clicked.
///
/// The files have to be there when the drag starts. For S3 and archives that means: fetch them into a temporary folder
/// first, drag with `COPY` alone, and until they are there say so in the status bar instead of starting. Fetching at the
/// drop would need files that exist only as a stream (`FileContents`), which this doesn't offer yet.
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
    /// If the button has been released in the meantime, nothing happens and the result is the error `Cancelled`: no program
    /// has heard of the files.
    fn start_drag(&self, window: Owner, drag: Drag, done: DragDone) -> Result<()>;

    /// Drags files out and returns when that is over, with what the target says it does: an empty set if it was given up,
    /// and the error `Cancelled` if no button was down.
    ///
    /// Runs a modal loop until the button is released. **Never call it inside an entity update, nor from a task**
    /// (`cx.spawn`). GPUI runs no other task until the one it is running returns, so every load, timer and animation
    /// would stand still during the drag. [`start_drag`](Self::start_drag) takes care of this.
    ///
    /// Explorer answers a drop at once and copies in the background, as if the files were its own. So the result says
    /// what the target is doing, and not that it is done. Programs that copy first keep this waiting, and Bex with it.
    ///
    /// **Don't build on the result.** Never delete anything after a move: the target has moved the files itself, and if
    /// it wants the source to do that, which hardly any does, they stay. Whatever it is, unless it is empty, the files may
    /// be gone: Windows' own zip folders take them away and say `COPY | MOVE`. So have the folder read again where the
    /// watcher may not notice.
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
