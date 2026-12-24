//! What the shell tells everybody: file types changed, drives came or went.

use std::{
    any::Any,
    cell::Cell,
    sync::{LazyLock, Once},
};

use bex_core::error::Result;
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

use crate::{Changed, Registration};

/// What somebody wants to hear about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    /// A program was installed, or the program for a type or its icon changed.
    Types,
    /// A drive, a disk in a drive or a mapped share came or went.
    Drives,
}

struct Listener {
    id: u64,
    topic: Topic,
    changed: Changed,
}

static LISTENERS: Mutex<(u64, Vec<Listener>)> = Mutex::new((0, Vec::new()));

/// Calls back until the registration is dropped. Needs the [`Window`] of `bex-shell`, which hears about it.
pub fn listen(topic: Topic, changed: Changed) -> Registration {
    let mut listeners = LISTENERS.lock();
    listeners.0 += 1;
    let id = listeners.0;
    listeners.1.push(Listener { id, topic, changed });
    Registration::new(move || {
        let mut listeners = LISTENERS.lock();
        if let Some(at) = listeners.1.iter().position(|l| l.id == id) {
            let gone = listeners.1.swap_remove(at);
            drop(listeners);
            drop(gone); // runs code of others: not under the lock
        }
    })
}

fn tell(topic: Topic) {
    if topic == Topic::Types {
        super::forget(); // before anybody asks again
    }
    let all: Vec<Changed> = {
        let listeners = LISTENERS.lock();
        let ours = listeners.1.iter().filter(|l| l.topic == topic);
        ours.map(|l| l.changed.clone()).collect()
    };
    log::debug!("{topic:?} changed, telling {}", all.len());
    all.iter().for_each(|changed| changed());
}

/// Installing one program sends dozens of messages. They count as one when there is a pause of this many ms.
const PAUSE: u32 = 300;

const MESSAGE: u32 = WM_APP + 1;

const TYPES: SHCNE_ID = SHCNE_ID(SHCNE_ASSOCCHANGED.0 | SHCNE_UPDATEIMAGE.0);
const DRIVES: SHCNE_ID = SHCNE_ID(
    SHCNE_DRIVEADD.0
        | SHCNE_DRIVEREMOVED.0
        | SHCNE_MEDIAINSERTED.0
        | SHCNE_MEDIAREMOVED.0
        | SHCNE_SERVERDISCONNECT.0,
);

/// What Explorer tells all windows when it has a taskbar: at the start, and again after a crash.
static TASKBAR_CREATED: LazyLock<u32> = LazyLock::new(|| {
    // SAFETY: a constant text.
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
});

thread_local! {
    /// What the window of this thread gets its messages for.
    static REGISTRATION: Cell<Registered> = const { Cell::new(Registered { number: 0, explorer: 0 }) };
}

/// It is Explorer that keeps the list of who wants to hear about changes. So this is only worth something as long as
/// that Explorer runs.
#[derive(Clone, Copy, Default)]
struct Registered {
    /// Ends the messages again. 0 if there are none.
    number: u32,
    /// The process with the list.
    explorer: u32,
}

/// The process that has the taskbar, 0 if there is none.
fn explorer() -> u32 {
    let mut process = 0;
    // SAFETY: a question about a window by its class. If there is none, the number stays 0.
    unsafe {
        if let Ok(taskbar) = FindWindowW(w!("Shell_TrayWnd"), None) {
            GetWindowThreadProcessId(taskbar, Some(&mut process));
        }
    }
    process
}

/// Asks the shell for its messages.
fn register(window: HWND) {
    let entry = SHChangeNotifyEntry {
        pidl: std::ptr::null_mut(),
        fRecursive: true.into(),
    };
    let sources = SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery;
    let events = (TYPES.0 | DRIVES.0) as i32;
    // SAFETY: the entry is only read during the call. A null id stands for everything.
    let number = unsafe { SHChangeNotifyRegister(window, sources, events, MESSAGE, 1, &entry) };
    if number == 0 {
        log::warn!("the shell does not tell us about changes");
    }
    REGISTRATION.set(Registered {
        number,
        explorer: explorer(),
    });
}

/// A hidden window that the shell sends its messages to. It has to stay on the thread that makes it.
pub struct Window(HWND);

impl Window {
    /// For [`Pool::with_idle_hook`](crate::pool::Pool::with_idle_hook).
    pub fn open() -> Box<dyn Any> {
        match Self::try_open() {
            Ok(window) => Box::new(window),
            Err(e) => {
                log::error!("can't listen for changes of file types and drives: {e}");
                Box::new(())
            }
        }
    }

    fn try_open() -> Result<Self> {
        static REGISTER: Once = Once::new();
        let class = w!("BexShellEvents");
        // SAFETY: the class name is constant, and the procedure lives as long as the program.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(super::super::error)?.into();
            REGISTER.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(window_procedure),
                    hInstance: instance,
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let (style, size) = (WS_POPUP, 0);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                None,
                style,
                size,
                size,
                size,
                size,
                None,
                None,
                Some(instance),
                None,
            )
            .map_err(super::super::error)?;
            register(window);
            Ok(Self(window))
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: both were made by us on this thread.
        unsafe {
            let _ = SHChangeNotifyDeregister(REGISTRATION.take().number);
            let _ = DestroyWindow(self.0);
        }
    }
}

extern "system" fn window_procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        MESSAGE => {
            let mut event = 0;
            // SAFETY: the two parameters are what the shell sent for this message, and are given back right away.
            unsafe {
                let lock = SHChangeNotification_Lock(
                    HANDLE(w.0 as *mut _),
                    l.0 as u32,
                    None,
                    Some(&mut event),
                );
                if !lock.is_invalid() {
                    let _ = SHChangeNotification_Unlock(lock);
                }
            }
            for (topic, events) in [(Topic::Types, TYPES), (Topic::Drives, DRIVES)] {
                if event as u32 & events.0 != 0 {
                    // Starts over with each message.
                    // SAFETY: a timer of our own window.
                    unsafe { SetTimer(Some(window), topic as usize + 1, PAUSE, None) };
                }
            }
            LRESULT(0)
        }
        // Explorer passes this on to the shell's listeners, but later, and not at all while it is busy or gone.
        WM_DEVICECHANGE if matches!(w.0 as u32, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) => {
            // SAFETY: as above.
            unsafe { SetTimer(Some(window), Topic::Drives as usize + 1, PAUSE, None) };
            LRESULT(1)
        }
        WM_TIMER => {
            // SAFETY: a timer of our own window.
            let _ = unsafe { KillTimer(Some(window), w.0) };
            tell(if w.0 == Topic::Types as usize + 1 {
                Topic::Types
            } else {
                Topic::Drives
            });
            LRESULT(0)
        }
        // Also sent when the taskbar is only made again, for another scale of the display: then nothing is lost.
        new if new == *TASKBAR_CREATED && explorer() != REGISTRATION.get().explorer => {
            // Without ending the old one: its number may mean somebody else by now.
            register(window);
            // Something may have changed while nobody told us.
            for topic in [Topic::Types, Topic::Drives] {
                // SAFETY: as above.
                unsafe { SetTimer(Some(window), topic as usize + 1, PAUSE, None) };
            }
            LRESULT(0)
        }
        // SAFETY: what Windows sent, passed on.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}
