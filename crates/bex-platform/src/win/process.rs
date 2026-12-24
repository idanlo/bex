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
                GetCurrentProcess, GetCurrentThread, GetProcessTimes, SetThreadPriority,
                THREAD_PRIORITY_LOWEST,
            },
        },
    },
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

pub fn give_way() {
    // SAFETY: the handle of this thread needs no closing.
    //
    // Not "below normal": Windows lifts a thread by one for a moment when something was read for it, and by two when it
    // came from the network, which would put it on a level with the window's thread again and again.
    if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) } {
        log::debug!("can't lower a thread's priority: {e}");
    }
}
