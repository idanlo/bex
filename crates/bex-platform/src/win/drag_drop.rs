//! Drag and drop with OLE (windows-shell.md, section 10).
//!
//! # Who removes the files after a move
//!
//! By the book of OLE the source does: the target copies and answers "move". For files it is the other way round. The
//! target moves them, which is instant within a volume, and tells the source to leave them alone. The words for that are
//! an answer of "nothing" together with `Performed DropEffect` = nothing and `Logical Performed DropEffect` = move.
//! Explorer speaks this both ways, and so do we.

use std::{
    cell::RefCell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

use bex_core::error::{Error, Result};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDataObject},
            Ole::{
                CF_HDROP, DROPEFFECT, IDropSource, IDropTarget, IDropTarget_Impl, RegisterDragDrop,
                RevokeDragDrop,
            },
            SystemServices::{MK_CONTROL, MK_LBUTTON, MK_RBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS},
            Threading::GetCurrentThreadId,
        },
        UI::{
            Input::KeyboardAndMouse::{GetKeyState, VK_LBUTTON, VK_RBUTTON},
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, Ref, implement, w},
};

use super::{drag_data, drag_picture, error, item_list, ole, shell::WindowsIcons};
use crate::{
    Drag, DragDone, DragDrop, DragImage, DragState, DropAnswer, DropEffects, DropEvent,
    DropHandler, DropTag, Icons, Image, Owner, Registration, hdrop,
};

const FILES: u32 = CF_HDROP.0 as u32;
/// Whether words are drawn beside the picture. The Windows headers don't have a name for it.
const SHOWING_TEXT: PCWSTR = w!("IsShowingText");

/// OLE's drag and drop, on the main thread.
pub struct WindowsDragDrop;

pub(super) fn window(owner: Owner) -> HWND {
    HWND(owner.0 as *mut c_void)
}

fn effects(effect: DROPEFFECT) -> DropEffects {
    DropEffects::from_bits_truncate(effect.0)
}

impl DragDrop for WindowsDragDrop {
    fn accept_drops(&self, owner: Owner, handler: DropHandler) -> Result<Registration> {
        let window = window(owner);
        // SAFETY: OLE is there on the main thread: see the trait.
        let helper = unsafe { CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) };
        let registered = Arc::new(AtomicBool::new(true));
        let target: IDropTarget = Target {
            window,
            helper: helper
                .inspect_err(|e| log::warn!("no pictures of what is dragged here: {e}"))
                .ok(),
            handler: RefCell::new(handler),
            hovering: RefCell::default(),
            registered: registered.clone(),
        }
        .into();
        // SAFETY: the window belongs to this thread. OLE keeps the target until it is revoked, which GPUI does at the
        // latest when the window is destroyed.
        unsafe {
            match RevokeDragDrop(window) {
                Err(e) if e.code() != DRAGDROP_E_NOTREGISTERED => return Err(error(e)),
                _ => {}
            }
            RegisterDragDrop(window, &target).map_err(error)?;
        }
        // SAFETY: only asks.
        let thread = unsafe { GetCurrentThreadId() };
        let window = window.0 as isize;
        Ok(Registration::new(move || {
            // The window may be gone, and its handle may be another window's by now.
            if !registered.load(Relaxed) {
                return;
            }
            // SAFETY: as above.
            unsafe {
                if GetCurrentThreadId() != thread {
                    return log::error!("a drop target was dropped on another thread, and stays");
                }
                if let Err(e) = RevokeDragDrop(HWND(window as *mut c_void)) {
                    log::warn!("can't remove a drop target: {}", error(e));
                }
            }
        }))
    }

    fn start_drag(&self, owner: Owner, drag: Drag, done: DragDone) -> Result<()> {
        // A message to a window of our own, because its procedure runs outside of everything GPUI does.
        let starter = ole::hidden_window(w!("BexStartDrag"), start_procedure, Some(HWND_MESSAGE))
            .map_err(error)?;
        // For one file of this computer Windows always draws the picture. Otherwise we may have to, with this icon.
        let needs_icon =
            drag.image.is_none() && (drag.items.len() != 1 || drag_picture::any_far(&drag.items));
        let icon = Arc::new(Mutex::new(AwaitedIcon {
            starter: Some(starter.0 as isize),
            icon: None,
        }));
        let of = needs_icon.then(|| drag_picture::icon_of(&drag.items));
        let start = Box::into_raw(Box::new(Start {
            owner,
            drag,
            done,
            icon: icon.clone(),
        }));
        // SAFETY: the procedure takes the box back, once. If the message can't be posted, we do.
        unsafe {
            SetWindowLongPtrW(starter, GWLP_USERDATA, start as isize);
            // The icon is nearly always there at once. If not, the drag starts without it: nobody waits here.
            let most = ICON_WITHIN.as_millis() as u32;
            if let Some(of) = of
                && SetTimer(Some(starter), 1, most, None) != 0
            {
                let size = drag_picture::icon_size(owner);
                WindowsIcons.icon(of, size, Box::new(move |found| icon.lock().arrives(found)));
                return Ok(());
            }
            if let Err(e) = PostMessageW(Some(starter), WM_START, WPARAM(0), LPARAM(0)) {
                let _ = DestroyWindow(starter);
                drop(Box::from_raw(start));
                return Err(error(e));
            }
        }
        Ok(())
    }

    fn drag(&self, owner: Owner, drag: &Drag) -> Result<DropEffects> {
        self.drag_with_icon(owner, drag, None)
    }
}

impl WindowsDragDrop {
    /// `icon` is for the picture we draw where Windows has none.
    fn drag_with_icon(
        &self,
        owner: Owner,
        drag: &Drag,
        icon: Option<&Image>,
    ) -> Result<DropEffects> {
        let button = if drag.right_button {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        // SAFETY: only asks. Released already: OLE would take that for a drop, right where the drag started.
        if unsafe { GetKeyState(button.0 as i32) } >= 0 {
            return Err(Error::cancelled());
        }
        // SAFETY: OLE is there on the main thread. The object lives until everybody has let go of it.
        unsafe {
            let paths: Vec<_> = drag.items.iter().map(|item| item.path.clone()).collect();
            // What comes from S3 has no path. Then no format is in it, and no other program finds anything to take.
            let files = (!paths.is_empty()).then(|| hdrop::encode(&paths));
            let formats: Vec<_> = files.iter().map(|files| (FILES, &files[..])).collect();
            let data = drag_data::new(&formats, None)?;
            let names = item_list::encode(&drag.items);
            if let Some(names) = &names {
                let _ = ole::set(&data, ole::format(CFSTR_SHELLIDLIST), names);
            }
            // Windows draws what it has names for. It looks at the files for that, which can take long on a server.
            let ours =
                drag.image.is_none() && (names.is_none() || drag_picture::any_far(&drag.items));
            let ours = ours.then(|| drag_picture::draw(owner, icon, drag.items.len()));
            if let Some(image) = drag.image.as_ref().or(ours.as_ref())
                && let Err(e) = show(image, &data)
            {
                log::warn!("dragging without a picture: {}", error(e));
            }
            let allowed = DROPEFFECT(drag.allowed.bits());
            // Windows looks for a target only when the pointer moves. Somebody who waited over one, until the file was
            // extracted, would drop it for nothing.
            let mut at = POINT::default();
            if GetCursorPos(&mut at).is_ok() && ScreenToClient(window(owner), &mut at).as_bool() {
                let at = (at.y as u32) << 16 | (at.x as u32 & 0xffff);
                let held = if drag.right_button {
                    MK_RBUTTON
                } else {
                    MK_LBUTTON
                };
                let (held, at) = (WPARAM(held.0 as usize), LPARAM(at as i32 as isize));
                PostMessageW(Some(window(owner)), WM_MOUSEMOVE, held, at).ok();
            }
            // Without a source of our own, the shell's is used. It shows the picture and the tag, and knows both buttons.
            let effect = SHDoDragDrop(Some(window(owner)), &data, None::<&IDropSource>, allowed);
            clean_up(window(owner), drag.right_button);
            Ok(outcome(&data, effects(effect.map_err(error)?)))
        }
    }
}

/// Puts right what a drag leaves behind here, however it ended.
fn clean_up(window: HWND, right_button: bool) {
    let up = if right_button {
        WM_RBUTTONUP
    } else {
        WM_LBUTTONUP
    };
    // SAFETY: OLE is there on this thread. The window is ours, and if it is gone, the message goes nowhere.
    unsafe {
        // The helper keeps the picture for the whole thread. When another program gets the files, no window here hears
        // that the drag is over, and whatever is dragged over us next shows our last picture instead of its own.
        let helper: windows::core::Result<IDropTargetHelper> =
            CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER);
        if let Err(e) = helper.and_then(|helper| helper.DragLeave()) {
            log::debug!("the picture of the last drag may show again: {}", error(e));
        }
        // OLE has kept the end of the press to itself, and GPUI would show the row as pressed until the next click.
        // Outside of the window, so that it isn't taken for a click on whatever is there.
        SendMessageW(window, up, None, Some(LPARAM(-1)));
    }
}

/// What the target did, from what it said in three places.
fn outcome(data: &IDataObject, answer: DropEffects) -> DropEffects {
    let get = |name| {
        let effect = ole::number(&ole::get(data, ole::format(name))?)?;
        Some(DropEffects::from_bits_truncate(effect))
    };
    let performed = get(CFSTR_PERFORMEDDROPEFFECT);
    let logical = get(CFSTR_LOGICALPERFORMEDDROPEFFECT);
    log::debug!("dragged: answer {answer:?}, performed {performed:?}, logical {logical:?}");
    if answer.contains(DropEffects::MOVE) {
        // By the book: "I have made copies, delete yours." Deleting files because another program says so is not worth
        // the risk. And some have done it themselves: Windows' own zip folders answer this, with `COPY` as well.
        log::info!(
            "the target of a move leaves the originals to us, or has taken them; we delete nothing"
        );
        return answer;
    }
    match logical {
        Some(logical) if !logical.is_empty() => logical,
        _ => answer,
    }
}

/// Gives the drag a picture.
///
/// # Safety
///
/// COM has to be there on this thread.
unsafe fn show(image: &DragImage, data: &IDataObject) -> windows::core::Result<()> {
    let picture = image.image.clone().premultiplied();
    let (width, height) = (picture.width as i32, picture.height as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top row first
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels: *mut c_void = std::ptr::null_mut();
    // SAFETY: the bitmap has four bytes per pixel and room for as many as are copied, which is checked. The helper owns
    // it if the last call succeeds.
    unsafe {
        let helper: IDragSourceHelper2 =
            CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)?;
        // For the tag. It has to come first.
        let _ = helper.SetFlags(DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?;
        let room = width.max(0) as usize * height.max(0) as usize * 4;
        if pixels.is_null() || picture.pixels.len() < room {
            let _ = DeleteObject(bitmap.into());
            return Err(E_INVALIDARG.into());
        }
        pixels
            .cast::<u8>()
            .copy_from_nonoverlapping(picture.pixels.as_ptr(), room);
        let image = SHDRAGIMAGE {
            sizeDragImage: SIZE {
                cx: width,
                cy: height,
            },
            ptOffset: POINT {
                x: image.hot_x,
                y: image.hot_y,
            },
            hbmpDragImage: bitmap,
            crColorKey: COLORREF(u32::MAX),
        };
        helper
            .InitializeFromBitmap(&image, data)
            .inspect_err(|_| _ = DeleteObject(bitmap.into()))
    }
}

const WM_START: u32 = WM_APP;

/// How long a drag waits for the icon in its picture. Nobody notices this much, and a busy PC is done by then.
const ICON_WITHIN: Duration = Duration::from_millis(100);

/// A drag that starts when the message about it arrives, or a timer that was set for it.
struct Start {
    owner: Owner,
    drag: Drag,
    done: DragDone,
    icon: Arc<Mutex<AwaitedIcon>>,
}

/// An icon that another thread looks up, and the window that waits for it.
struct AwaitedIcon {
    /// `None` once the window has gone. Its handle may be another window's then.
    starter: Option<isize>,
    icon: Option<Arc<Image>>,
}

impl AwaitedIcon {
    /// Runs on the thread of the icons, with the lock held: the window is there as long as that is.
    fn arrives(&mut self, icon: Result<Arc<Image>>) {
        self.icon = icon
            .inspect_err(|e| log::debug!("dragging without an icon: {e}"))
            .ok();
        if let Some(starter) = self.starter {
            let starter = HWND(starter as *mut c_void);
            // SAFETY: only posts. If that fails, there is still the timer.
            let _ = unsafe { PostMessageW(Some(starter), WM_START, WPARAM(0), LPARAM(0)) };
        }
    }
}

unsafe extern "system" fn start_procedure(
    starter: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message != WM_START && message != WM_TIMER {
        // SAFETY: passes on what came.
        return unsafe { DefWindowProcW(starter, message, wparam, lparam) };
    }
    // SAFETY: `start_drag` put a box there, and taking it leaves nothing for a second time.
    let start = unsafe {
        let start = SetWindowLongPtrW(starter, GWLP_USERDATA, 0) as *mut Start;
        let start = (!start.is_null()).then(|| Box::from_raw(start));
        if let Some(start) = &start {
            start.icon.lock().starter = None;
        }
        let _ = DestroyWindow(starter);
        start
    };
    if let Some(start) = start {
        let Start {
            owner,
            drag,
            done,
            icon,
        } = *start;
        let icon = icon.lock().icon.take();
        // A panic must not leave a window procedure: that would end the process.
        let run = || done(WindowsDragDrop.drag_with_icon(owner, &drag, icon.as_deref()));
        if catch_unwind(AssertUnwindSafe(run)).is_err() {
            log::error!("the end of a drag panicked"); // the panic hook has logged the details
        }
    }
    LRESULT(0)
}

/// Takes the place of GPUI's target for a window. Not agile: the handler belongs to the thread of the window.
#[implement(IDropTarget, Agile = false)]
struct Target {
    window: HWND,
    /// Draws the picture that comes with the drag.
    helper: Option<IDropTargetHelper>,
    handler: RefCell<DropHandler>,
    hovering: RefCell<Option<Hovering>>,
    /// Turns false when OLE lets go of the target.
    registered: Arc<AtomicBool>,
}

/// What is being dragged over the window.
struct Hovering {
    data: IDataObject,
    allowed: DropEffects,
    right_button: bool,
    /// The last answer, and what the tag shows.
    answer: DropAnswer,
    tag: Option<DropAnswer>,
}

impl Drop for Target {
    fn drop(&mut self) {
        self.registered.store(false, Relaxed);
    }
}

impl Target {
    fn state(&self, at: &POINTL, keys: MODIFIERKEYS_FLAGS) -> DragState {
        /// Not among the constants of the `windows` crate.
        const MK_ALT: MODIFIERKEYS_FLAGS = MODIFIERKEYS_FLAGS(0x20);
        let mut point = POINT { x: at.x, y: at.y };
        // SAFETY: only calculates.
        let _ = unsafe { ScreenToClient(self.window, &mut point) };
        DragState {
            x: point.x,
            y: point.y,
            ctrl: keys.contains(MK_CONTROL),
            shift: keys.contains(MK_SHIFT),
            alt: keys.contains(MK_ALT),
            right_button: keys.contains(MK_RBUTTON),
        }
    }

    /// `None` if the handler is busy: something in it lets Windows' messages through.
    fn ask(&self, event: DropEvent) -> Option<DropAnswer> {
        let mut handler = self.handler.try_borrow_mut().ok()?;
        // A panic must not leave a COM method: that would end the process.
        let answer = catch_unwind(AssertUnwindSafe(|| handler(event)));
        Some(answer.unwrap_or_else(|_| {
            log::error!("a drop handler panicked"); // the panic hook has logged the details
            DropAnswer::NO
        }))
    }

    /// Asks what a drop would do here.
    fn hover(&self, hovering: &mut Hovering, event: DropEvent) -> DROPEFFECT {
        if let Some(mut answer) = self.ask(event) {
            answer.effect &= hovering.allowed;
            hovering.answer = answer;
        }
        DROPEFFECT(hovering.answer.effect.bits())
    }
}

impl Hovering {
    /// Hands the tag to the source, which draws it. That is a call into another program, so only when it is another tag.
    fn show_tag(&mut self) {
        if self.answer.tag.is_none() && self.tag.is_none() {
            return;
        }
        if self.tag.as_ref() == Some(&self.answer) {
            return;
        }
        let answer = &self.answer;
        let picture = match answer.effect {
            _ if answer.tag.is_none() => DROPIMAGE_INVALID, // back to what Windows shows by itself
            DropEffects::COPY => DROPIMAGE_COPY,
            DropEffects::MOVE => DROPIMAGE_MOVE,
            DropEffects::LINK => DROPIMAGE_LINK,
            _ => DROPIMAGE_NONE,
        };
        let DropTag { text, name } = answer.tag.clone().unwrap_or_default();
        let mut bytes = picture.0.to_le_bytes().to_vec();
        for text in [text, name] {
            let mut units = [0u16; 260];
            for (unit, from) in units[..259].iter_mut().zip(text.encode_utf16()) {
                *unit = from;
            }
            bytes.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
        }
        debug_assert_eq!(bytes.len(), size_of::<DROPDESCRIPTION>());
        if answer.tag.is_some() {
            // The helper draws the words when this is set. It does that itself, but sometimes not before the mouse moves
            // again, and until then there is an arrow without words: for example after a rest on Explorer's own list.
            let _ = ole::set(&self.data, ole::format(SHOWING_TEXT), &1i32.to_le_bytes());
        }
        // Sources that can't show it say no, and show their own.
        let _ = ole::set(&self.data, ole::format(CFSTR_DROPDESCRIPTION), &bytes);
        self.tag = Some(self.answer.clone());
    }

    /// Leaves the drag as it came, for the next target.
    fn clear_tag(&mut self) {
        self.answer = DropAnswer::NO;
        self.show_tag();
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let data = data.ok()?.clone();
        let files = ole::get(&data, FILES).unwrap_or_default();
        let paths = hdrop::decode(&files, ole::from_ansi);
        let state = self.state(at, keys);
        // SAFETY: OLE passes a number that we may change.
        let allowed = effects(unsafe { *effect });
        let mut hovering = Hovering {
            data,
            allowed,
            right_button: state.right_button,
            answer: DropAnswer::NO,
            tag: None,
        };
        let event = DropEvent::Enter {
            paths,
            allowed,
            state,
        };
        let answer = self.hover(&mut hovering, event);
        hovering.show_tag();
        // SAFETY: as above, and the helper is used on the thread that made it.
        unsafe {
            *effect = answer;
            if let Some(helper) = &self.helper {
                let point = POINT { x: at.x, y: at.y };
                let _ = helper.DragEnter(self.window, &hovering.data, &point, answer);
            }
        }
        self.hovering.replace(Some(hovering));
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let state = self.state(at, keys);
        // Taken out, not borrowed: asking calls into other programs, which may call us.
        let Some(mut hovering) = self.hovering.take() else {
            // SAFETY: OLE passes a number that we may change.
            unsafe { *effect = DROPEFFECT::default() };
            return Ok(());
        };
        let answer = self.hover(&mut hovering, DropEvent::Over(state));
        hovering.show_tag();
        self.hovering.replace(Some(hovering));
        // SAFETY: as in `DragEnter`.
        unsafe {
            *effect = answer;
            if let Some(helper) = &self.helper {
                let _ = helper.DragOver(&POINT { x: at.x, y: at.y }, answer);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        if let Some(mut hovering) = self.hovering.take() {
            hovering.clear_tag();
        }
        if let Some(helper) = &self.helper {
            // SAFETY: as in `DragEnter`.
            let _ = unsafe { helper.DragLeave() };
        }
        self.ask(DropEvent::Leave);
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let data = data.ok()?;
        let hovering = self.hovering.take();
        let (allowed, right_button, last) = hovering.map_or_else(Default::default, |hovering| {
            let last = DROPEFFECT(hovering.answer.effect.bits());
            (hovering.allowed, hovering.right_button, last)
        });
        if let Some(helper) = &self.helper {
            // First, so that the picture is gone when things start to move.
            // SAFETY: as in `DragEnter`.
            let _ = unsafe { helper.Drop(data, &POINT { x: at.x, y: at.y }, last) };
        }
        let state = DragState {
            right_button,
            ..self.state(at, keys)
        };
        let answer = self.ask(DropEvent::Drop(state)).unwrap_or_else(|| {
            log::warn!("files were dropped while the last drop is still being handled, and stay where they are");
            DropAnswer::NO
        });
        let mut done = answer.effect & allowed;
        if done == DropEffects::MOVE {
            // We move the files, so the source must not. See the top of this file.
            let tell = |name, effect: DropEffects| {
                let _ = ole::set(data, ole::format(name), &effect.bits().to_le_bytes());
            };
            tell(CFSTR_PERFORMEDDROPEFFECT, DropEffects::empty());
            tell(CFSTR_LOGICALPERFORMEDDROPEFFECT, DropEffects::MOVE);
            done = DropEffects::empty();
        }
        // SAFETY: OLE passes a number that we may change.
        unsafe { *effect = DROPEFFECT(done.bits()) };
        Ok(())
    }
}
