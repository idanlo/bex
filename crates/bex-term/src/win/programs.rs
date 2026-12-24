//! What runs in a terminal besides its shell.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                GetProcessIoCounters, IO_COUNTERS, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
            WindowsProgramming::QueryProcessCycleTime,
        },
    },
    core::PWSTR,
};

struct Process {
    id: u32,
    parent: u32,
    name: String,
}

/// The programs that were started from a process, directly or not, and that need its console. Windows with a life of
/// their own, such as an editor started from the prompt, are left out: they stay when the terminal closes.
pub fn started_by(shell: u32) -> Vec<String> {
    let all = processes();
    let (mut parents, mut names) = (vec![shell], Vec::new());
    while let Some(parent) = parents.pop() {
        for process in all.iter().filter(|process| process.parent == parent) {
            if process.id == parent || process.name.eq_ignore_ascii_case("conhost.exe") {
                continue;
            }
            if has_console(process.id) {
                let name = &process.name;
                let end = name.len().saturating_sub(4);
                let short = match name.get(end..) {
                    Some(ending) if ending.eq_ignore_ascii_case(".exe") => &name[..end],
                    _ => name,
                };
                names.push(short.to_owned());
                parents.push(process.id);
            }
        }
    }
    names
}

/// Whether a process does nothing at all for a moment, as a shell does that waits for the next command. One that copies
/// files or counts to a million is at work all the time.
///
/// Blocks for that moment.
pub fn is_idle(process: u32) -> bool {
    const MOMENT: Duration = Duration::from_millis(300);
    let before = work_of(process);
    std::thread::sleep(MOMENT);
    before.is_some() && before == work_of(process)
}

/// What a process has done so far: processor cycles, reads, writes and other calls to Windows' drivers.
fn work_of(process: u32) -> Option<[u64; 4]> {
    let (mut cycles, mut io) = (0, IO_COUNTERS::default());
    // SAFETY: the handle is new and closed by its owner after its use. The places for the answers are ours.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let owner = OwnedHandle::from_raw_handle(process.0);
        let handle = HANDLE(owner.as_raw_handle());
        QueryProcessCycleTime(handle, &mut cycles).ok()?;
        GetProcessIoCounters(handle, &mut io).ok()?;
    }
    let calls = [io.ReadOperationCount, io.WriteOperationCount];
    Some([cycles, calls[0], calls[1], io.OtherOperationCount])
}

fn processes() -> Vec<Process> {
    let mut out = Vec::new();
    // SAFETY: the list is new and closed by its owner after the last use. The entry has its size, as is asked for.
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let owner = OwnedHandle::from_raw_handle(list.0);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(list, &mut entry).is_ok();
        while more {
            let name = &entry.szExeFile;
            let end = name.iter().position(|unit| *unit == 0);
            out.push(Process {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&name[..end.unwrap_or(name.len())]),
            });
            more = Process32NextW(list, &mut entry).is_ok();
        }
        drop(owner);
    }
    out
}

/// Whether a process runs a console program, by what its file says. `true` if that can't be found out.
fn has_console(process: u32) -> bool {
    let Some(path) = path_of(process) else {
        return true;
    };
    const WINDOWS_PROGRAM: u16 = 2;
    subsystem(&path).is_none_or(|subsystem| subsystem != WINDOWS_PROGRAM)
}

fn path_of(process: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the handle is new and closed by its owner after its use, and the buffer is as long as is said.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let owner = OwnedHandle::from_raw_handle(process.0);
        let handle = HANDLE(owner.as_raw_handle());
        let out = PWSTR(buffer.as_mut_ptr());
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, out, &mut length).ok()?;
    }
    let path = std::ffi::OsString::from_wide(&buffer[..length as usize]);
    Some(path.into())
}

/// The field of that name in the header of an `.exe`.
fn subsystem(path: &std::path::Path) -> Option<u16> {
    let mut file = File::open(path).ok()?;
    let mut header = [0; 64];
    file.read_exact(&mut header).ok()?;
    let start = u32::from_le_bytes(header[60..64].try_into().ok()?);
    // The signature, 20 bytes of file header, and 68 into the next one: the same in 32- and 64-bit programs.
    file.seek(SeekFrom::Start(u64::from(start) + 4 + 20 + 68))
        .ok()?;
    let mut field = [0; 2];
    file.read_exact(&mut field).ok()?;
    Some(u16::from_le_bytes(field))
}
