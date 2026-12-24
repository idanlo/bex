//! Global memory and data objects, as the clipboard and drag and drop use them.

use std::{marker::PhantomData, mem::ManuallyDrop, ptr::null_mut, slice};

use windows::{
    Win32::{
        Foundation::{GlobalFree, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM},
        Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar},
        System::{
            Com::{
                DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
            },
            DataExchange::RegisterClipboardFormatW,
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{OleInitialize, OleUninitialize, ReleaseStgMedium},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE,
            WNDCLASSW,
        },
    },
    core::{PCWSTR, Result},
};

/// The number of a clipboard format that goes by a name.
pub fn format(name: PCWSTR) -> u32 {
    // SAFETY: the names are constants that end with a zero. Asking again gives the same number, in microseconds.
    unsafe { RegisterClipboardFormatW(name) }
}

/// Movable global memory, freed unless Windows takes it over.
pub struct Global(HGLOBAL);

impl Global {
    pub fn new(bytes: &[u8]) -> Result<Self> {
        // SAFETY: the memory has room for all the bytes and is only written while it is locked.
        unsafe {
            let global = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?);
            let at = GlobalLock(global.0).cast::<u8>();
            if at.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            at.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            let _ = GlobalUnlock(global.0); // "fails" when the count reaches zero, as it should
            Ok(global)
        }
    }

    pub fn handle(&self) -> HGLOBAL {
        self.0
    }

    /// Windows owns the memory from here on.
    pub fn give_away(self) {
        std::mem::forget(self);
    }
}

impl Drop for Global {
    fn drop(&mut self) {
        // SAFETY: nobody else has it, or it would have been given away.
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

/// A copy of what is in global memory. The memory stays with whoever has it.
///
/// # Safety
///
/// `global` must be a handle to global memory that nobody frees or changes during the call.
pub unsafe fn read(global: HGLOBAL) -> Vec<u8> {
    // SAFETY: the size is the one Windows gives for this memory, and it is locked while it is read.
    unsafe {
        let at = GlobalLock(global).cast::<u8>();
        if at.is_null() {
            return Vec::new();
        }
        let bytes = slice::from_raw_parts(at, GlobalSize(global)).to_vec();
        let _ = GlobalUnlock(global);
        bytes
    }
}

/// The first number in some bytes, as drop effects are passed.
pub fn number(bytes: &[u8]) -> Option<u32> {
    let four = bytes.get(..4)?;
    Some(u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
}

/// Text in the system's old code page.
pub fn from_ansi(text: &[u8]) -> Vec<u16> {
    let mut wide = vec![0; text.len()]; // never more units than bytes
    // SAFETY: both buffers come with their length.
    let length = unsafe {
        let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
        MultiByteToWideChar(CP_ACP, flags, text, Some(&mut wide))
    };
    wide.truncate(length.max(0) as usize);
    wide
}

fn in_global_memory(format: u32) -> FORMATETC {
    FORMATETC {
        cfFormat: format as u16,
        ptd: null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// Asks a data object for a format. `None` if it doesn't have it. The object may belong to another program.
pub fn get(data: &IDataObject, format: u32) -> Option<Vec<u8>> {
    // SAFETY: the medium is ours after the call. It is released once its memory has been copied.
    unsafe {
        let mut medium = data.GetData(&in_global_memory(format)).ok()?;
        let bytes = (medium.tymed == TYMED_HGLOBAL.0 as u32).then(|| read(medium.u.hGlobal));
        ReleaseStgMedium(&mut medium);
        bytes
    }
}

/// Puts a format into a data object, which may belong to another program.
pub fn set(data: &IDataObject, format: u32, bytes: &[u8]) -> Result<()> {
    let global = Global::new(bytes)?;
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 {
            hGlobal: global.handle(),
        },
        pUnkForRelease: ManuallyDrop::new(None),
    };
    // SAFETY: the medium describes valid memory. The object owns it if the call succeeds, as `true` says.
    unsafe { data.SetData(&in_global_memory(format), &medium, true)? };
    global.give_away();
    Ok(())
}

/// OLE on this thread, for as long as this lives. For worker threads: the main thread has it from GPUI.
pub struct Ole(PhantomData<*mut ()>); // not `Send`: it has to end on the thread it started on

impl Ole {
    pub fn start() -> Result<Self> {
        // SAFETY: undone when the guard is dropped.
        unsafe { OleInitialize(None)? };
        Ok(Self(PhantomData))
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: `start` succeeded on this thread.
        unsafe { OleUninitialize() };
    }
}

/// For windows that need no procedure of their own.
pub unsafe extern "system" fn ordinary(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: passes on what came.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

pub type WindowProcedure = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// An invisible window of this thread. `parent` is `HWND_MESSAGE` for one that gets nothing but what is sent to it,
/// and `None` for one that also gets what Windows tells everybody.
pub fn hidden_window(
    class: PCWSTR,
    procedure: WindowProcedure,
    parent: Option<HWND>,
) -> Result<HWND> {
    // SAFETY: the class name is a constant, and the procedure lives as long as the program.
    unsafe {
        let program = GetModuleHandleW(None)?.into();
        // Fails if the class is there already, which is fine.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: program,
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            parent,
            None,
            Some(program),
            None,
        )
    }
}
