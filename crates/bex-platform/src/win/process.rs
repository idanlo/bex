//! This process.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use bex_core::entry::Time;
use parking_lot::Mutex;
use windows::{
    Wdk::Storage::FileSystem::RtlSetProcessPlaceholderCompatibilityMode,
    Win32::{
        Foundation::{CloseHandle, ERROR_ACCESS_DENIED, FILETIME, HANDLE, HMODULE},
        System::{
            Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE},
            Diagnostics::Debug::{
                EXCEPTION_POINTERS, SEM_FAILCRITICALERRORS, SetErrorMode,
                SetUnhandledExceptionFilter,
            },
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
                GetModuleHandleExW,
            },
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            StationsAndDesktops::{
                GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
            },
            Threading::{
                GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetStartupInfoW, OpenProcess,
                PROCESS_SYNCHRONIZE, STARTF_TITLEISLINKNAME, STARTUPINFOW, SetThreadPriority,
                THREAD_PRIORITY_LOWEST, WaitForSingleObject,
            },
        },
        UI::{
            Input::KeyboardAndMouse::*,
            Shell::SetCurrentProcessExplicitAppUserModelID,
            WindowsAndMessaging::{
                AllowSetForegroundWindow, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
                WSF_VISIBLE,
            },
        },
    },
    core::{HSTRING, PCWSTR},
};

use crate::process::Memory;

pub fn write_to_console_of_parent() {
    // SAFETY: nothing is pointed to. It fails when whoever started this has no console, and then nobody reads.
    unsafe {
        if !GetStdHandle(STD_ERROR_HANDLE).is_ok_and(|handle| !handle.is_invalid()) {
            _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

pub fn init() {
    /// `PHCM_EXPOSE_PLACEHOLDERS`.
    const EXPOSE_PLACEHOLDERS: i8 = 2;
    // SAFETY: both only set a mode of this process.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS);
        RtlSetProcessPlaceholderCompatibilityMode(EXPOSE_PLACEHOLDERS);
    }
}

pub fn leave_file_explorer_button() {
    let mut start = STARTUPINFOW::default();
    // SAFETY: it fills in a structure of ours. The title belongs to the process and stays.
    let title = unsafe {
        GetStartupInfoW(&mut start);
        if !start.dwFlags.contains(STARTF_TITLEISLINKNAME) || start.lpTitle.is_null() {
            return;
        }
        start.lpTitle.to_string().unwrap_or_default()
    };
    if !is_file_explorer_button(&title) {
        return;
    }
    // Windows takes the path for the name of a program that has given itself none. So the windows come below a button of
    // Bex that somebody has pinned. A name of our own would stand beside every button pinned so far.
    if let Ok(exe) = std::env::current_exe() {
        // Refused for a path that is too long. Then the windows stay below File Explorer's button.
        // SAFETY: the text lives longer than the call.
        unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(exe.as_path())) }.ok();
    }
}

/// Whether the program was started by this link, and it is the one behind the button. Seen in English only: where the link has
/// another name, the windows stay below File Explorer's button.
fn is_file_explorer_button(link: &str) -> bool {
    let link = link.to_lowercase();
    link.ends_with(r"\user pinned\taskbar\file explorer.lnk")
}

/// Hands on the place in front to a process that was started just now. Windows refuses that until the process has loaded
/// `user32.dll`, and would open its window behind the others if this program had closed its own before.
pub fn let_come_to_front(id: u32) {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        // SAFETY: a number is passed along, and an id that nobody has is an error.
        let Err(error) = (unsafe { AllowSetForegroundWindow(id) }) else {
            return;
        };
        // Refused for good: this program isn't in front itself.
        if error.code() == ERROR_ACCESS_DENIED.to_hresult() || Instant::now() >= until {
            log::info!("the new window may stay behind: {error}");
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn wait_for_end(id: u32, patience: Duration) {
    // SAFETY: only a wait is asked for, and the handle is closed once, after it.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, id) else {
            return;
        };
        WaitForSingleObject(process, patience.as_millis() as u32);
        CloseHandle(process).ok();
    }
}

pub fn age() -> Option<Duration> {
    let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
    let [exited, kernel, user] = &mut other;
    // SAFETY: the handle of this process needs no closing, and the rest are structures of ours.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, exited, kernel, user) }.ok()?;
    let created = (created.dwHighDateTime as i64) << 32 | created.dwLowDateTime as i64;
    Some(Time::now().since(Time::from_filetime(created)))
}

pub fn cpu_time() -> Option<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle of this process needs no closing, and the rest are structures of ours.
    unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user) }.ok()?;
    let ticks = |time: &FILETIME| (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64;
    Some(Duration::from_nanos(
        (ticks(&times[2]) + ticks(&times[3])) * 100,
    ))
}

pub fn memory() -> Option<Memory> {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the structure belongs to this question, and its size is passed along.
    let asked = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    asked.as_bool().then_some(Memory {
        working_set: counters.WorkingSetSize as u64,
        peak_working_set: counters.PeakWorkingSetSize as u64,
        committed: counters.PagefileUsage as u64,
    })
}

pub fn allow_to_front() {
    /// A key that no keyboard has. With it in between, the tap on Alt doesn't open the menu of the program in front.
    const NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
    let up = KEYEVENTF_KEYUP;
    let keys = [
        (VK_MENU, KEYBD_EVENT_FLAGS(0)),
        (NOTHING, KEYBD_EVENT_FLAGS(0)),
        (NOTHING, up),
        (VK_MENU, up),
    ]
    .map(|(key, flags)| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    });
    // SAFETY: complete keyboard events, with the size of one passed along.
    unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
}

pub fn give_way() {
    // SAFETY: the handle of this thread needs no closing.
    //
    // Not "below normal": Windows lifts a thread by one for a moment when something was read for it, and by two when it
    // came from the network, which would put it on a level with the window's thread again and again.
    if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) } {
        log::debug!("can't lower a thread's priority: {e}");
    }
}

pub fn has_desktop() -> bool {
    let mut flags = USEROBJECTFLAGS::default();
    // SAFETY: the station belongs to the process and needs no closing. Windows writes one structure of the size it is told.
    unsafe {
        GetProcessWindowStation().and_then(|station| {
            GetUserObjectInformationW(
                HANDLE(station.0),
                UOI_FLAGS,
                Some((&raw mut flags).cast()),
                size_of_val(&flags) as u32,
                None,
            )
        })
    }
    .is_ok()
        && flags.dwFlags & WSF_VISIBLE as u32 != 0
}

pub fn show_box(title: &str, text: &str) {
    let style = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;
    // SAFETY: both texts live longer than the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), style) };
}

/// What [`on_crash`] was given.
static TELL: Mutex<Option<fn(String)>> = Mutex::new(None);

pub fn on_crash(tell: Option<fn(String)>) {
    let filter = tell.is_some().then_some(crashed as _);
    *TELL.lock() = tell;
    // SAFETY: the filter is a function of this program, which stays.
    unsafe { SetUnhandledExceptionFilter(filter) };
}

unsafe extern "system" fn crashed(about: *const EXCEPTION_POINTERS) -> i32 {
    /// `EXCEPTION_CONTINUE_SEARCH`: Windows goes on as if nobody had listened, and reports the crash as always.
    const GO_ON: i32 = 0;
    // Taken, so that a second crash meanwhile ends the process.
    let tell = TELL.try_lock().and_then(|mut tell| tell.take());
    if let Some(tell) = tell {
        // SAFETY: Windows gives a record that lives as long as this call, or none.
        let record = unsafe {
            about
                .as_ref()
                .and_then(|about| about.ExceptionRecord.as_ref())
        };
        tell(match record {
            Some(record) => {
                let code = record.ExceptionCode.0 as u32;
                match module_at(record.ExceptionAddress) {
                    Some(module) => format!("it crashed in {module} (0x{code:08X})"),
                    None => format!("it crashed (0x{code:08X})"),
                }
            }
            None => "it crashed".into(),
        });
    }
    GO_ON
}

/// The name of the program or library that has this code.
fn module_at(code: *const core::ffi::c_void) -> Option<String> {
    let mut module = HMODULE::default();
    let mut path = [0; 1024];
    // SAFETY: the address is only looked up, and the module isn't held. Windows writes no more than fits.
    let length = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(code.cast()),
            &mut module,
        )
        .ok()?;
        GetModuleFileNameW(Some(module), &mut path)
    };
    let path = String::from_utf16_lossy(&path[..length as usize]);
    let name = Path::new(&path).file_name()?;
    Some(name.to_string_lossy().into_owned())
}
