//! What Windows announces to windows: the clipboard, drives, the network, the look, and drives that are to be ejected.
//!
//! One thread, `bex-events`, has a hidden window that gets the messages. It exists while somebody wants to know, and
//! sleeps until there is something. The window is a top-level one, since Windows tells the others nothing.

use std::{
    cell::RefCell,
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    thread,
};

use bex_core::error::Result;
use parking_lot::{Condvar, Mutex};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::UISettings,
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        NetworkManagement::IpHelper::{
            CancelMibChangeNotify2, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
            MibAddInstance, MibDeleteInstance, NotifyUnicastIpAddressChange,
        },
        Networking::WinSock::AF_UNSPEC,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
            Power::{
                HPOWERNOTIFY, RegisterPowerSettingNotification, UnregisterPowerSettingNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            SystemServices::GUID_POWER_SAVING_STATUS,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{GUID, w},
};

use super::{error, ole, places, system::WindowsSystem};
use crate::{Changed, Drive, Look, Places, Registration, System, process};

/// What somebody may want to know about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    /// The clipboard has another content.
    Clipboard = 1,
    /// Drives came or went, or a disc was changed.
    Drives,
    /// Addresses of this computer came or went.
    Network,
    /// Anything in [`Look`], or energy saver.
    Look,
}

/// What happens to a drive on which a folder is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ejection {
    /// Windows wants to let the drive go. Close the folder before returning.
    Asked,
    /// The drive stays after all: another program doesn't let go.
    CalledOff,
    /// The drive is gone.
    Done,
}

/// Runs on `bex-events`.
type OnEjection = Arc<dyn Fn(Ejection) + Send + Sync>;

static HUB: Mutex<Hub> = Mutex::new(Hub {
    running: false,
    window: None,
    listeners: Vec::new(),
    folders: Vec::new(),
    count: 0,
});
static STARTED: Condvar = Condvar::new();

struct Hub {
    /// The thread is there or on its way.
    running: bool,
    /// Its window, once there is one.
    window: Option<isize>,
    listeners: Vec<(u64, Topic, Changed)>,
    /// Open folders, by the number Windows gave their registration. 0 while there is none yet.
    folders: Vec<(u64, isize, OnEjection)>,
    count: u64,
}

impl Hub {
    fn number(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    fn wants(&self, topic: Topic) -> bool {
        self.listeners.iter().any(|(_, t, _)| *t == topic)
    }

    /// Starts the thread, or tells it that somebody came or left.
    fn wake(&mut self) -> Result<()> {
        if self.running {
            if let Some(window) = self.window {
                post(window, WM_SYNC, 0);
            }
            return Ok(());
        }
        let thread = thread::Builder::new().name("bex-events".into());
        thread.stack_size(256 * 1024).spawn(run)?;
        self.running = true;
        Ok(())
    }
}

/// Calls back when the topic changes, on `bex-events`, until the registration is dropped. Returns at once.
pub fn subscribe(topic: Topic, changed: Changed) -> Result<Registration> {
    let mut hub = HUB.lock();
    let number = hub.number();
    hub.listeners.push((number, topic, changed));
    if let Err(e) = hub.wake() {
        hub.listeners.pop();
        return Err(e);
    }
    Ok(Registration::new(move || {
        let mut hub = HUB.lock();
        hub.listeners.retain(|(n, ..)| *n != number);
        let _ = hub.wake(); // it is running, and so can't fail
    }))
}

/// For what has just connected a drive: looks at the drives again. Windows tells programs about it, but not always.
pub fn drives_changed() {
    if let Some(window) = HUB.lock().window {
        post(window, WM_CHANGED, Topic::Drives as usize);
    }
}

/// Tells when the drive of an open folder is about to be ejected. Without it, Windows would say that the drive is in
/// use. Blocks until the thread is there, and for some milliseconds more.
pub fn on_ejection(folder: HANDLE, call: OnEjection) -> Result<Registration> {
    let mut hub = HUB.lock();
    let number = hub.number();
    hub.folders.push((number, 0, call));
    let leave = Registration::new(move || {
        let mut hub = HUB.lock();
        hub.folders.retain(|(n, ..)| *n != number);
        let _ = hub.wake();
    });
    // `leave` takes the lock, so it must not be dropped while we have it.
    if let Err(e) = hub.wake() {
        drop(hub);
        drop(leave);
        return Err(e);
    }
    while hub.running && hub.window.is_none() {
        STARTED.wait(&mut hub);
    }
    let window = hub.window.unwrap_or_default();
    drop(hub);

    let filter = DEV_BROADCAST_HANDLE {
        dbch_size: size_of::<DEV_BROADCAST_HANDLE>() as u32,
        dbch_devicetype: DBT_DEVTYP_HANDLE.0,
        dbch_handle: folder,
        ..Default::default()
    };
    // SAFETY: the filter is read during the call only.
    let notify = unsafe {
        RegisterDeviceNotificationW(
            HANDLE(window as *mut c_void),
            (&raw const filter).cast(),
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
    }
    .map_err(error)?;
    let notify = notify.0 as isize;
    let mut hub = HUB.lock();
    if let Some((_, registered, _)) = hub.folders.iter_mut().find(|(n, ..)| *n == number) {
        *registered = notify;
    }
    drop(hub);
    Ok(Registration::new(move || {
        // SAFETY: registered above, and nobody else ends it.
        let _ = unsafe { UnregisterDeviceNotification(HDEVNOTIFY(notify as *mut c_void)) };
        drop(leave);
    }))
}

/// Somebody came or left.
const WM_SYNC: u32 = WM_APP;
/// Something may have changed. The topic is in `wparam`.
const WM_CHANGED: u32 = WM_APP + 1;

/// How long to let things settle, in milliseconds. A drive that comes sends a handful of messages, and joining a
/// network goes on for a while.
const DRIVES_SETTLE: u32 = 150;
const NETWORK_SETTLES: u32 = 1000;
/// The last message about a new theme can come before all of it is in place.
const LOOK_AGAIN: u32 = 400;

/// What the thread has registered, and what it knew last.
#[derive(Default)]
struct Sources {
    clipboard: Option<Registration>,
    network: Option<Registration>,
    look: Option<Registration>,
    known_look: Option<(Look, bool)>,
    drives: Option<Vec<Drive>>,
    /// A drive arrived or left for certain, perhaps under the same letter.
    volumes_changed: bool,
}

thread_local! {
    static SOURCES: RefCell<Sources> = RefCell::default();
}

fn post(window: isize, message: u32, wparam: usize) {
    // SAFETY: posting to a window that is gone fails and does nothing.
    let _ = unsafe {
        PostMessageW(
            Some(HWND(window as *mut c_void)),
            message,
            WPARAM(wparam),
            LPARAM(0),
        )
    };
}

fn run() {
    // SAFETY: undone at the end. The WinRT object for the look needs an apartment; in this kind it calls back on
    // threads of its own.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    match ole::hidden_window(w!("BexEvents"), procedure, None) {
        Ok(window) => {
            HUB.lock().window = Some(window.0 as isize);
            STARTED.notify_all();
            sync(window);
            let mut message = MSG::default();
            // SAFETY: an ordinary message loop. It ends after `PostQuitMessage`.
            unsafe {
                while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                    DispatchMessageW(&message);
                }
            }
        }
        Err(e) => {
            log::error!("nothing will be noticed: {}", error(e));
            let mut hub = HUB.lock();
            hub.running = false; // the next one who subscribes tries again
            STARTED.notify_all();
        }
    }
    if com {
        // SAFETY: matches the call above.
        unsafe { CoUninitialize() };
    }
}

/// Starts to listen to what somebody wants to know, stops the rest, and ends the thread if nobody is left.
fn sync(window: HWND) {
    let hub = HUB.lock();
    let wants = |topic| hub.wants(topic);
    let (clipboard, drives) = (wants(Topic::Clipboard), wants(Topic::Drives));
    let (network, look) = (wants(Topic::Network), wants(Topic::Look));
    let nobody = hub.listeners.is_empty() && hub.folders.is_empty();
    drop(hub);
    SOURCES.with_borrow_mut(|sources| {
        keep(&mut sources.clipboard, clipboard, || listen(window));
        keep(&mut sources.network, network, || watch_network(window));
        keep(&mut sources.look, look, || watch_look(window));
        if !look {
            sources.known_look = None;
        } else if sources.known_look.is_none() {
            sources.known_look = Some(look_now());
        }
        if !drives {
            sources.drives = None;
        } else if sources.drives.is_none() {
            process::wait_for_first_frame();
            sources.drives = Some(places::WindowsPlaces.drives());
        }
    });
    if nobody {
        let mut hub = HUB.lock();
        // Somebody may have come in the meantime. The message about it is in the queue then.
        if hub.listeners.is_empty() && hub.folders.is_empty() {
            (hub.running, hub.window) = (false, None);
            drop(hub);
            // SAFETY: our window, on its thread.
            unsafe {
                let _ = DestroyWindow(window);
                PostQuitMessage(0);
            }
        }
    }
}

fn keep(
    slot: &mut Option<Registration>,
    wanted: bool,
    start: impl FnOnce() -> windows::core::Result<Registration>,
) {
    if !wanted {
        *slot = None;
    } else if slot.is_none() {
        match start() {
            Ok(registration) => *slot = Some(registration),
            Err(e) => log::error!("some changes won't be noticed: {}", error(e)),
        }
    }
}

fn listen(window: HWND) -> windows::core::Result<Registration> {
    // SAFETY: our window. Ended before the window is destroyed.
    unsafe { AddClipboardFormatListener(window)? };
    let window = window.0 as isize;
    Ok(Registration::new(move || {
        // SAFETY: as above.
        let _ = unsafe { RemoveClipboardFormatListener(HWND(window as *mut c_void)) };
    }))
}

fn watch_network(window: HWND) -> windows::core::Result<Registration> {
    unsafe extern "system" fn changed(
        window: *const c_void,
        _: *const MIB_UNICASTIPADDRESS_ROW,
        what: MIB_NOTIFICATION_TYPE,
    ) {
        // Everything else is a lease that was renewed.
        if what == MibAddInstance || what == MibDeleteInstance {
            post(window as isize, WM_CHANGED, Topic::Network as usize);
        }
    }
    let mut handle = HANDLE::default();
    // SAFETY: the context is only a number. After the cancelling below, no call is under way any more.
    unsafe {
        NotifyUnicastIpAddressChange(AF_UNSPEC, Some(changed), Some(window.0), false, &mut handle)
            .ok()?;
    }
    let handle = handle.0 as isize;
    Ok(Registration::new(move || {
        // SAFETY: registered above.
        let _ = unsafe { CancelMibChangeNotify2(HANDLE(handle as *mut c_void)) };
    }))
}

fn watch_look(window: HWND) -> windows::core::Result<Registration> {
    /// Energy saver of Windows 11 24H2, which has its own number. The `windows` crate doesn't know it yet.
    const ENERGY_SAVER_STATUS: GUID = GUID::from_u128(0x550e8400_e29b_41d4_a716_446655440000);

    let settings = UISettings::new()?;
    let target = window.0 as isize;
    let changed = move || {
        post(target, WM_CHANGED, Topic::Look as usize);
        Ok(())
    };
    let handler = || TypedEventHandler::new(move |_, _| changed());
    let colors = settings.ColorValuesChanged(&handler())?;
    // New in Windows 10 2004. Server 2019 is older, and everything else has to be noticed there all the same.
    let animations = settings
        .AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| changed()))
        .ok();
    let effects = settings.AdvancedEffectsEnabledChanged(&handler())?;
    let text = settings.TextScaleFactorChanged(&handler())?;
    let power = [GUID_POWER_SAVING_STATUS, ENERGY_SAVER_STATUS].map(|which| {
        // SAFETY: our window. Ended before the window is destroyed.
        let registered = unsafe {
            RegisterPowerSettingNotification(HANDLE(window.0), &which, DEVICE_NOTIFY_WINDOW_HANDLE)
        };
        registered.map_or(0, |power| power.0)
    });
    // A session goes on when the person takes it over from another computer, and then nothing is behind windows any more.
    // SAFETY: our window. Ended before the window is destroyed.
    if let Err(e) = unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) } {
        log::warn!("Remote Desktop won't be noticed at once: {}", error(e));
    }
    Ok(Registration::new(move || {
        // SAFETY: registered above. It fails when that did, and does nothing then.
        let _ = unsafe { WTSUnRegisterSessionNotification(HWND(target as *mut c_void)) };
        let _ = settings.RemoveColorValuesChanged(colors);
        if let Some(animations) = animations {
            let _ = settings.RemoveAnimationsEnabledChanged(animations);
        }
        let _ = settings.RemoveAdvancedEffectsEnabledChanged(effects);
        let _ = settings.RemoveTextScaleFactorChanged(text);
        for power in power.into_iter().filter(|&power| power != 0) {
            // SAFETY: registered above.
            let _ = unsafe { UnregisterPowerSettingNotification(HPOWERNOTIFY(power)) };
        }
    }))
}

fn look_now() -> (Look, bool) {
    (WindowsSystem.look(), WindowsSystem.battery_saver())
}

/// Tells those who want to know about a topic.
fn tell(topic: Topic) {
    log::debug!("changed: {topic:?}");
    let hub = HUB.lock();
    let wanted = hub.listeners.iter().filter(|(_, t, _)| *t == topic);
    let calls: Vec<_> = wanted.map(|(.., call)| call.clone()).collect();
    drop(hub); // they may subscribe or leave
    calls.iter().for_each(|call| guarded(|| call()));
}

/// A panic must not leave a window procedure: that would end the process.
fn guarded(call: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(call)).is_err() {
        log::error!("a callback on bex-events panicked"); // the panic hook has logged the details
    }
}

/// Tells about the look if it is another one. Windows sends several messages for every change, and many for others.
fn check_look() {
    let now = look_now();
    let changed = SOURCES.with_borrow_mut(|sources| {
        let known = sources.known_look.as_mut()?;
        (*known != now).then(|| *known = now)
    });
    if changed.is_some() {
        tell(Topic::Look);
    }
}

fn check_drives() {
    let now = places::WindowsPlaces.drives();
    let changed = SOURCES.with_borrow_mut(|sources| {
        let certain = std::mem::take(&mut sources.volumes_changed);
        let known = sources.drives.as_mut()?;
        let changed = certain || *known != now;
        *known = now;
        changed.then_some(())
    });
    if changed.is_some() {
        tell(Topic::Drives);
    }
}

fn later(window: HWND, topic: Topic, milliseconds: u32) {
    // SAFETY: our window. A timer that is already running for the topic starts again. It fires once: see WM_TIMER.
    unsafe { SetTimer(Some(window), topic as usize, milliseconds, None) };
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let is = |topic: Topic| wparam.0 == topic as usize;
    let watched = |topic: Topic| {
        SOURCES.with_borrow(|sources| match topic {
            Topic::Drives => sources.drives.is_some(),
            _ => sources.known_look.is_some(),
        })
    };
    match message {
        WM_SYNC => sync(window),
        WM_CLIPBOARDUPDATE => {
            log::debug!("the clipboard changed");
            tell(Topic::Clipboard);
        }
        WM_CHANGED if is(Topic::Network) => later(window, Topic::Network, NETWORK_SETTLES),
        WM_CHANGED if is(Topic::Drives) => {
            if watched(Topic::Drives) {
                later(window, Topic::Drives, DRIVES_SETTLE);
            }
        }
        WM_CHANGED | WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_POWERBROADCAST
        | WM_WTSSESSION_CHANGE => {
            if watched(Topic::Look) {
                check_look();
                later(window, Topic::Look, LOOK_AGAIN);
            }
            if message == WM_POWERBROADCAST {
                return LRESULT(1);
            }
        }
        WM_TIMER => {
            // SAFETY: our window.
            let _ = unsafe { KillTimer(Some(window), wparam.0) };
            match wparam.0 {
                _ if is(Topic::Network) => tell(Topic::Network),
                _ if is(Topic::Drives) => check_drives(),
                _ if is(Topic::Look) => check_look(),
                _ => {}
            }
        }
        WM_DEVICECHANGE => {
            // SAFETY: Windows passes one of its structures, or nothing, for as long as this call takes.
            unsafe { device_changed(wparam.0 as u32, lparam) };
            if watched(Topic::Drives) {
                later(window, Topic::Drives, DRIVES_SETTLE);
            }
            return LRESULT(1); // yes, the device may go
        }
        // `taskkill` sends this to every window of the program. Ours would be gone, and nobody would notice.
        WM_CLOSE => {}
        // SAFETY: passes on what came.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// # Safety
///
/// `lparam` must be zero or point to what `WM_DEVICECHANGE` comes with.
unsafe fn device_changed(what: u32, lparam: LPARAM) {
    let header = lparam.0 as *const DEV_BROADCAST_HDR;
    if header.is_null() || what < DBT_DEVICEARRIVAL || what == DBT_USERDEFINED {
        return; // no structure
    }
    // SAFETY: the header says what follows.
    let kind = unsafe { (*header).dbch_devicetype };
    if kind == DBT_DEVTYP_VOLUME && matches!(what, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) {
        SOURCES.with_borrow_mut(|sources| sources.volumes_changed = true);
    }
    if kind != DBT_DEVTYP_HANDLE {
        return;
    }
    // SAFETY: as above.
    let (notify, event) = unsafe {
        let handle = lparam.0 as *const DEV_BROADCAST_HANDLE;
        (
            (*handle).dbch_hdevnotify.0 as isize,
            (*handle).dbch_eventguid,
        )
    };
    let ejection = match (what, event) {
        // Formatting and checking a disk, and some ways to eject one, take it for themselves first.
        (DBT_CUSTOMEVENT, GUID_IO_VOLUME_LOCK | GUID_IO_VOLUME_DISMOUNT) => Ejection::Asked,
        (
            DBT_CUSTOMEVENT,
            GUID_IO_VOLUME_LOCK_FAILED
            | GUID_IO_VOLUME_DISMOUNT_FAILED
            | GUID_IO_VOLUME_UNLOCK
            | GUID_IO_VOLUME_MOUNT,
        ) => Ejection::CalledOff,
        (DBT_DEVICEQUERYREMOVE, _) => Ejection::Asked,
        (DBT_DEVICEQUERYREMOVEFAILED, _) => Ejection::CalledOff,
        (DBT_DEVICEREMOVEPENDING | DBT_DEVICEREMOVECOMPLETE, _) => Ejection::Done,
        _ => return,
    };
    log::debug!("a drive with an open folder: {ejection:?}");
    let hub = HUB.lock();
    let folder = hub.folders.iter().find(|(_, n, _)| *n == notify);
    let call = folder.map(|(.., call)| call.clone());
    drop(hub);
    if let Some(call) = call {
        guarded(|| call(ejection));
    }
}
