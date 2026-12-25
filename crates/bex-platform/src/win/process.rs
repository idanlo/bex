//! This process.

use std::time::Duration;

use bex_core::entry::Time;
use windows::{
    Wdk::Storage::FileSystem::RtlSetProcessPlaceholderCompatibilityMode,
    Win32::{
        Foundation::FILETIME,
        System::{
            Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetErrorMode},
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{
                GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetStartupInfoW,
                STARTF_TITLEISLINKNAME, STARTUPINFOW, SetThreadPriority, THREAD_PRIORITY_LOWEST,
            },
        },
        UI::{Input::KeyboardAndMouse::*, Shell::SetCurrentProcessExplicitAppUserModelID},
    },
    core::HSTRING,
};

use crate::process::Memory;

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
