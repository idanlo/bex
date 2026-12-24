//! Programs this kit starts, what they use, and how none of them outlives it.

use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject,
            },
            ProcessStatus::{
                GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2,
            },
            SystemInformation::GetSystemTimeAsFileTime,
            Threading::*,
            WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime},
        },
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SEE_MASK_NOZONECHECKS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

use super::screen::ms;
use crate::{Fail, stop};

/// A handle that is closed when nobody needs it any more.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: ours, and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A program that this kit started, with everything it starts itself. Dropping it ends all of them, and so does
/// Windows when the kit itself is killed.
pub struct Program {
    process: Owned,
    id: u32,
    job: Owned,
}

/// What to start.
pub struct Start<'a> {
    pub exe: &'a Path,
    /// Each one goes in quotes if it needs them.
    pub arguments: &'a [OsString],
    /// The arguments exactly like this instead, for programs with rules of their own.
    pub raw: Option<&'a str>,
    /// Added to the variables of this process.
    pub variables: &'a [(&'a str, OsString)],
    /// Its current folder. Without one, that of this process.
    pub folder: Option<&'a Path>,
}

/// A job that ends everything in it when it is closed.
fn new_job() -> windows::core::Result<Owned> {
    // SAFETY: a structure of numbers with its size, and a handle that is owned from then on.
    unsafe {
        let job = Owned(CreateJobObjectW(None, PCWSTR::null())?);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
        Ok(job)
    }
}

/// A program with a window that Windows was asked to start. Another thread does the asking.
pub struct Starting(mpsc::Receiver<Result<(isize, u32, isize), String>>);

impl Starting {
    /// The program, when Windows has started it.
    pub fn program(&self) -> Result<Program, Fail> {
        let made = self
            .0
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| Err("Windows did not start it in 30 seconds".into()));
        made.map(|(process, id, job)| Program {
            process: Owned(HANDLE(process as *mut _)),
            id,
            job: Owned(HANDLE(job as *mut _)),
        })
        .map_err(Fail::new)
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        // Somebody stopped the run before anyone asked for the program: it ends here.
        if let Ok(Ok((process, id, job))) = self.0.recv_timeout(Duration::from_secs(10)) {
            drop(Program {
                process: Owned(HANDLE(process as *mut _)),
                id,
                job: Owned(HANDLE(job as *mut _)),
            });
        }
    }
}

impl Program {
    /// Asks Windows to start a program with a folder, in the same way as `explorer::open_folder` asks for a folder: with
    /// `ShellExecuteEx`, as a double click on a shortcut does, on a thread of its own. Returns at once. The program gets
    /// the variables of this process.
    pub fn open(exe: &Path, folder: &Path) -> Starting {
        let name = exe
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (exe, mut line) = (
            HSTRING::from(exe),
            quoted(folder.as_os_str().encode_wide().collect()),
        );
        line.push(0);
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: COM on this thread for as long as it lives, and texts that end with a zero and outlive the call.
            let result = unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let mut what = SHELLEXECUTEINFOW {
                    cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                    // No question about a file that came from the internet: nobody is there to answer it.
                    fMask: SEE_MASK_NOASYNC
                        | SEE_MASK_FLAG_NO_UI
                        | SEE_MASK_NOCLOSEPROCESS
                        | SEE_MASK_NOZONECHECKS,
                    lpVerb: w!("open"),
                    lpFile: PCWSTR(exe.as_ptr()),
                    lpParameters: PCWSTR(line.as_ptr()),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                };
                let result = new_job().and_then(|job| {
                    ShellExecuteExW(&mut what)?;
                    // It is in the job a moment after it began. What it starts later is in it too.
                    let _ = AssignProcessToJobObject(job.0, what.hProcess);
                    let id = GetProcessId(what.hProcess);
                    let handle = job.0.0 as isize;
                    std::mem::forget(job);
                    Ok((what.hProcess.0 as isize, id, handle))
                });
                CoUninitialize();
                result
            };
            let _ = tell
                .send(result.map_err(|e| format!("{name} could not be started: {}", e.message())));
        });
        Starting(told)
    }

    /// Starts it. Returns as soon as Windows has made the process.
    pub fn start(start: &Start) -> Result<Self, Fail> {
        let name = start
            .exe
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let failed = |e: windows::core::Error| {
            Fail::new(format!("{name} could not be started: {}", e.message()))
        };
        let folder: Option<Vec<u16>> = start
            .folder
            .map(|folder| folder.as_os_str().encode_wide().chain([0]).collect());
        let mut line = quoted(start.exe.as_os_str().encode_wide().collect());
        for argument in start.arguments {
            line.push(b' '.into());
            line.extend(quoted(argument.encode_wide().collect()));
        }
        if let Some(raw) = start.raw {
            line.extend(format!(" {raw}").encode_utf16());
        }
        line.push(0);
        let mut environment = Vec::new();
        for (name, value) in std::env::vars_os() {
            if !start
                .variables
                .iter()
                .any(|(own, _)| name.eq_ignore_ascii_case(own))
            {
                environment.extend(
                    name.encode_wide()
                        .chain([b'='.into()])
                        .chain(value.encode_wide())
                        .chain([0]),
                );
            }
        }
        for (name, value) in start.variables {
            environment.extend(
                name.encode_utf16()
                    .chain([b'='.into()])
                    .chain(value.encode_wide())
                    .chain([0]),
            );
        }
        environment.push(0);
        let exe = HSTRING::from(start.exe);

        // SAFETY: every text ends with a zero, the attribute list has the size Windows asked for, and all of them
        // outlive the call. The two handles that come back are owned from then on.
        unsafe {
            let job = new_job().map_err(failed)?;
            let mut size = 0;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
            let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(list.as_mut_ptr().cast());
            InitializeProcThreadAttributeList(Some(list), 1, None, &mut size).map_err(failed)?;
            // In the job from its first moment, so that nothing it starts can slip out.
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                Some((&raw const job.0).cast()),
                size_of::<HANDLE>(),
                None,
                None,
            )
            .map_err(failed)?;
            let mut info = STARTUPINFOEXW {
                lpAttributeList: list,
                ..Default::default()
            };
            info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            let mut made = PROCESS_INFORMATION::default();
            CreateProcessW(
                &exe,
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                Some(environment.as_ptr().cast()),
                folder
                    .as_ref()
                    .map_or(PCWSTR::null(), |folder| PCWSTR(folder.as_ptr())),
                &info.StartupInfo,
                &mut made,
            )
            .map_err(failed)?;
            DeleteProcThreadAttributeList(list);
            let _ = CloseHandle(made.hThread);
            Ok(Self {
                process: Owned(made.hProcess),
                id: made.dwProcessId,
                job,
            })
        }
    }

    /// Its processes: itself, and what it started.
    pub fn processes(&self) -> Vec<u32> {
        #[repr(C)]
        struct List {
            head: JOBOBJECT_BASIC_PROCESS_ID_LIST,
            more: [usize; 63],
        }
        // SAFETY: a plain structure of numbers, and Windows is told its size.
        unsafe {
            let mut list: List = std::mem::zeroed();
            let size = size_of::<List>() as u32;
            let asked = QueryInformationJobObject(
                Some(self.job.0),
                JobObjectBasicProcessIdList,
                (&raw mut list).cast(),
                size,
                None,
            );
            if asked.is_err() || list.head.NumberOfProcessIdsInList == 0 {
                return vec![self.id];
            }
            let ids = std::iter::once(list.head.ProcessIdList[0]).chain(list.more);
            ids.take(list.head.NumberOfProcessIdsInList as usize)
                .map(|id| id as u32)
                .collect()
        }
    }

    /// Waits until it has ended, and gives its exit code. `None`: it still runs.
    pub fn wait(&self, most: Duration) -> Result<Option<u32>, Fail> {
        let start = Instant::now();
        loop {
            // Short waits only for the person who wants to stop: the end of the process ends the wait at once.
            // SAFETY: our own handle.
            if unsafe { WaitForSingleObject(self.process.0, 100) } == WAIT_OBJECT_0 {
                let mut code = 0;
                // SAFETY: as above, and `code` outlives the call.
                let _ = unsafe { GetExitCodeProcess(self.process.0, &mut code) };
                return Ok(Some(code));
            }
            stop::check()?;
            if start.elapsed() > most {
                return Ok(None);
            }
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // The job is closed right after this, which ends whatever is left in it. Waiting for the end lets the files
        // of the program go before somebody deletes them.
        // SAFETY: our own handles.
        unsafe {
            let _ = windows::Win32::System::JobObjects::TerminateJobObject(self.job.0, 1);
            let _ = TerminateProcess(self.process.0, 1); // if it did not get into the job
            WaitForSingleObject(self.process.0, 3000);
        }
    }
}

/// A word of a command line as `CommandLineToArgvW` reads it.
fn quoted(word: Vec<u16>) -> Vec<u16> {
    let (quote, slash) = (u16::from(b'"'), u16::from(b'\\'));
    if !word.is_empty()
        && !word
            .iter()
            .any(|c| *c == quote || *c == u16::from(b' ') || *c == u16::from(b'\t'))
    {
        return word;
    }
    let mut out = vec![quote];
    let mut slashes = 0;
    for c in word {
        if c == slash {
            slashes += 1;
        } else {
            if c == quote {
                out.extend(std::iter::repeat_n(slash, slashes + 1));
            }
            slashes = 0;
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n(slash, slashes));
    out.push(quote);
    out
}

/// What some processes hold in memory, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    /// In memory now, with what they share with other programs.
    pub working_set: u64,
    /// The part of it that is theirs alone. The number in Task Manager. Not every Windows says it.
    pub private: Option<u64>,
    /// What Windows has promised them, in memory or not.
    pub committed: u64,
}

fn open(id: u32) -> Option<Owned> {
    // SAFETY: takes any number, and the handle is owned from then on.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) }
        .ok()
        .map(Owned)
}

/// Nothing when Windows says nothing about any of them.
///
/// The private part is new: Windows 10 has it only in 22H2 with the update of September 2023, and 1809 never got it. An
/// older Windows fills in what it knows, writes that smaller size into `cb`, and calls it a success.
pub fn memory(ids: &[u32]) -> Option<Memory> {
    let mut all: Option<Memory> = None;
    let new = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    let size = if super::pretends("old memory") {
        size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32
    } else {
        new
    };
    for process in ids.iter().filter_map(|id| open(*id)) {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: size,
            ..Default::default()
        };
        // SAFETY: the longer structure starts with the shorter one, and its size says which one it is.
        if unsafe { GetProcessMemoryInfo(process.0, (&raw mut counters).cast(), counters.cb) }
            .is_ok()
        {
            let private = counters.PrivateWorkingSetSize as u64;
            let private = (counters.cb >= new && private > 0).then_some(private);
            let before = all.unwrap_or(Memory {
                private: Some(0),
                ..Memory::default()
            });
            all = Some(Memory {
                working_set: before.working_set + counters.WorkingSetSize as u64,
                private: before.private.zip(private).map(|(a, b)| a + b),
                committed: before.committed + counters.PrivateUsage as u64,
            });
        }
    }
    all
}

/// How long ago a process started.
pub fn age(id: u32) -> Option<Duration> {
    let process = open(id)?;
    let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
    let [ended, kernel, user] = &mut other;
    // SAFETY: writes four times into numbers that outlive the call; the second call takes nothing.
    let now = unsafe {
        GetProcessTimes(process.0, &mut created, ended, kernel, user).ok()?;
        GetSystemTimeAsFileTime()
    };
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    let passed = ticks(now).checked_sub(ticks(created))?;
    Some(Duration::from_micros(passed / 10))
}

/// Processor cycles that some processes have used so far.
pub fn cycles(ids: &[u32]) -> u64 {
    ids.iter()
        .filter_map(|id| open(*id))
        .map(|process| {
            let mut cycles = 0;
            // SAFETY: writes a number into `cycles`.
            let _ = unsafe { QueryProcessCycleTime(process.0, &mut cycles) };
            cycles
        })
        .sum()
}

/// Cycles in a millisecond of work, measured on this thread.
pub fn cycles_per_ms() -> f64 {
    let read = || {
        let mut cycles = 0;
        // SAFETY: this thread, and a number that outlives the call.
        let _ = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
        cycles
    };
    let (start, before) = (Instant::now(), read());
    let mut number = 1u64;
    while start.elapsed() < Duration::from_millis(200) {
        for _ in 0..1000 {
            number = std::hint::black_box(number.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ number >> 7);
        }
    }
    (read() - before) as f64 / ms(start.elapsed())
}

/// The folder of Windows' own programs.
pub fn system_folder() -> std::path::PathBuf {
    let mut text = [0u16; 300];
    // SAFETY: Windows is told the size of the buffer by its type.
    let length =
        unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut text)) };
    OsString::from_wide(&text[..length as usize]).into()
}
