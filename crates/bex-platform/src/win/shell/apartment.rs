//! Threads that shell objects can live on (windows-shell.md, "Threads and COM").
//!
//! Extensions of other programs expect a single-threaded COM apartment whose thread handles window messages. The main
//! thread is one, but nothing here may ever run there, since an extension can take as long as it likes.

use std::{sync::Arc, thread, time::Duration};

use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM},
        System::{
            Ole::{OleInitialize, OleUninitialize},
            Threading::{CreateEventW, GetCurrentThreadId, INFINITE, SetEvent},
        },
        UI::{
            Shell::{SHCreateThreadRef, SHSetThreadRef},
            WindowsAndMessaging::*,
        },
    },
    core::BOOL,
};

/// Wakes an [`Apartment`] from another thread.
#[derive(Clone)]
pub struct Waker(Arc<Event>);

/// `None` if Windows had no event left. The thread then only wakes for messages, which is better than no thread.
struct Event(Option<HANDLE>);

// SAFETY: events are made to be used from several threads.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Drop for Event {
    fn drop(&mut self) {
        if let Some(event) = self.0 {
            // SAFETY: we made it, and nobody else has it any more.
            let _ = unsafe { CloseHandle(event) };
        }
    }
}

impl Waker {
    pub fn new() -> Self {
        // SAFETY: an event without a name that resets itself.
        let event = unsafe { CreateEventW(None, false, false, None) };
        Self(Arc::new(Event(
            event
                .inspect_err(|e| log::error!("can't make an event: {e}"))
                .ok(),
        )))
    }

    /// Ends the current or the next sleep.
    pub fn wake(&self) {
        if let Some(event) = self.0.0 {
            // SAFETY: the event lives as long as `self`.
            let _ = unsafe { SetEvent(event) };
        }
    }
}

/// COM on the current thread, until it is dropped.
pub struct Apartment {
    waker: Waker,
    initialized: bool,
}

impl Apartment {
    /// Makes the current thread a home for shell objects. `waker` is what ends its [`sleep`](Self::sleep).
    pub fn enter(waker: Waker) -> Self {
        // SAFETY: the thread is ours and new, so nobody has chosen another model for it. OLE and not only COM, because
        // extensions use the clipboard and drag and drop.
        let result = unsafe { OleInitialize(None) };
        if let Err(e) = &result {
            log::error!("can't start COM: {e}");
        }
        Self {
            waker,
            initialized: result.is_ok(),
        }
    }

    /// Sleeps until woken, or until the time is up. Handles messages meanwhile: calls from other apartments arrive as
    /// messages and would hang otherwise. May also return for no reason.
    pub fn sleep(&self, at_most: Option<Duration>) {
        let ms = at_most.map_or(INFINITE, |time| time.as_millis().min(1 << 30) as u32);
        let events = self.waker.0.0;
        // SAFETY: the event lives as long as `self`. INPUTAVAILABLE: also wake for messages that were looked at before.
        unsafe {
            MsgWaitForMultipleObjectsEx(
                events.as_ref().map(std::slice::from_ref),
                ms,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
        }
        self.handle_messages();
    }

    /// Handles the messages that are there.
    pub fn handle_messages(&self) {
        let mut message = MSG::default();
        // SAFETY: the usual loop, for all windows of this thread.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: matches `OleInitialize` on this thread. Whatever this thread made is gone by now.
            unsafe { OleUninitialize() };
        }
    }
}

/// Runs something on a thread of its own, in an apartment.
///
/// The thread stays as long as something lives on it: a window that was opened there, or work that a shell extension
/// goes on with after its call returned and for which it holds on to the thread.
pub fn on_own_thread(name: &str, job: impl FnOnce(&Apartment) + Send + 'static) {
    on_own_thread_with(name, Waker::new(), job);
}

/// The same, for a thread that can be woken.
pub fn on_own_thread_with(name: &str, waker: Waker, job: impl FnOnce(&Apartment) + Send + 'static) {
    let job = Arc::new(Mutex::new(Some(job)));
    let own = job.clone();
    let started = thread::Builder::new().name(name.into()).spawn(move || {
        let Some(job) = own.lock().take() else { return };
        let apartment = Apartment::enter(waker);
        // The shell counts in here who still needs this thread, and sends it an empty message when nobody does.
        let mut users = Box::new(0i32);
        let mut reference = None;
        // SAFETY: `users` outlives all uses, as the loop below waits for the count to fall to zero.
        unsafe {
            if SHCreateThreadRef(&mut *users, &mut reference).is_ok() {
                let _ = SHSetThreadRef(reference.as_ref());
            }
        }
        job(&apartment);
        // SAFETY: takes back what was set above.
        let _ = unsafe { SHSetThreadRef(None) };
        drop(reference);
        // SAFETY: a plain read. Others change the number with atomic operations, hence volatile.
        while unsafe { std::ptr::read_volatile(&*users) } > 0 || has_windows() {
            apartment.sleep(None);
        }
        log::debug!("nothing needs this thread any more");
    });
    if let Err(e) = started {
        log::error!("can't start thread {name}: {e}");
        super::drop_elsewhere(job); // which answers its caller
    }
}

/// Whether this thread has a window that can be seen.
fn has_windows() -> bool {
    extern "system" fn visible(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the address of the flag below, which outlives the call that passes it on.
        unsafe {
            if IsWindowVisible(window).as_bool() {
                *(found.0 as *mut bool) = true;
                return false.into();
            }
        }
        true.into()
    }
    let mut found = false;
    // SAFETY: the function is called before this returns, with the address of a flag of ours.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(visible),
            LPARAM(&raw mut found as isize),
        );
    }
    found
}
