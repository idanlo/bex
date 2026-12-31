//! Which programs have something open, and asking them to close like a click on their X does. Nothing here ends a process.

use std::{
    collections::HashSet,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    time::{Duration, Instant},
};

use bex_core::{name::Name, path::LocalPath};
use windows::{
    Wdk::Storage::FileSystem::{FileProcessIdsUsingFileInformation, NtQueryInformationFile},
    Win32::{
        Foundation::{
            ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, HANDLE, HWND, LPARAM, STATUS_BUFFER_OVERFLOW,
            STATUS_INFO_LENGTH_MISMATCH, WPARAM,
        },
        Security::{
            EqualSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
            TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
            TokenIntegrityLevel, TokenUser,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        },
        System::{
            IO::IO_STATUS_BLOCK,
            RestartManager::*,
            Threading::{
                GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
                PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::Input::KeyboardAndMouse::IsWindowEnabled,
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
            GetForegroundWindow, GetLastActivePopup, GetWindow, GetWindowLongPtrW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SC_CLOSE,
            SW_RESTORE, SetForegroundWindow, ShowWindowAsync, WM_CLOSE, WM_SYSCOMMAND,
            WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_SYSMENU,
        },
    },
    core::{BOOL, PWSTR},
};

use super::{
    disk::{attributes, open},
    pcwstr, places, text,
};
use crate::{DriveKind, Program};

/// How long the folder is searched for what holds it. The question waits for this, not the window.
const SEARCH: Duration = Duration::from_secs(2);
/// More open items than this in one folder add no program that anybody would read.
const MOST_ITEMS: usize = 64;

/// How long a program that was asked to close may take, its own "Save?" included.
const PATIENCE: Duration = Duration::from_secs(20);
/// A program that hasn't closed by then is likely to ask something, perhaps behind Bex.
const SHOW_AFTER: Duration = Duration::from_millis(700);
const LOOK_EVERY: Duration = Duration::from_millis(150);

pub fn used_by(path: &LocalPath) -> Vec<Program> {
    if !is_folder(path) {
        return programs(&listed(std::slice::from_ref(path), &[]), |_| path.clone());
    }
    if places::drive_kind(&path.root()) == DriveKind::Network {
        return Vec::new(); // the server knows, and doesn't tell
    }
    let held = held_in(path);
    let of_files: Vec<_> = held
        .iter()
        .filter(|item| !item.is_folder)
        .map(|item| item.at.clone())
        .collect();
    // The Restart Manager takes no folders, but it takes processes.
    let of_folders: HashSet<u32> = held
        .iter()
        .filter(|item| item.is_folder)
        .flat_map(|item| item.by.iter().copied())
        .collect();
    let of_folders: Vec<_> = of_folders.into_iter().filter_map(process).collect();
    let mut found = listed(&of_files, &of_folders);
    // File Explorer looks at many folders and lets them go. Another program is the better answer.
    if found
        .iter()
        .any(|program| program.ApplicationType != RmExplorer)
    {
        found.retain(|program| program.ApplicationType != RmExplorer);
    }
    programs(&found, |id| {
        let item = held.iter().find(|item| item.by.contains(&id));
        item.map_or_else(|| path.clone(), |item| item.at.clone())
    })
}

pub fn still_uses(program: &Program) -> bool {
    if is_folder(&program.holds) {
        return users(&program.holds).is_some_and(|ids| ids.contains(&program.id));
    }
    listed(std::slice::from_ref(&program.holds), &[])
        .iter()
        .any(|found| found.Process.dwProcessId == program.id)
}

pub fn close(asked: &[Program], goes_on: &dyn Fn() -> bool) -> bool {
    let start = Instant::now();
    for program in asked {
        // Ids are used again. One that doesn't hold the file any more isn't asked.
        if !program.can_close || !still_uses(program) {
            continue;
        }
        // Its question may come to the front. Only the program in front can allow that, which is Bex after a click.
        // SAFETY: plain values.
        let _ = unsafe { AllowSetForegroundWindow(program.id) };
        for window in windows_of(program.id) {
            // What the X sends. A bare `WM_CLOSE` is something else to some: .NET takes it for the Task Manager's, and a
            // program that asks "Save?" only when a person closes it would end without the question.
            // While a program asks something, its window is disabled, and a click on the X does nothing either.
            // SAFETY: plain values, and a window that is gone by now makes the calls fail.
            unsafe {
                let has_x = GetWindowLongPtrW(window, GWL_STYLE) as u32 & WS_SYSMENU.0 != 0;
                let (message, what) = match has_x {
                    true => (WM_SYSCOMMAND, SC_CLOSE as usize),
                    false => (WM_CLOSE, 0),
                };
                if IsWindowEnabled(window).as_bool()
                    && let Err(e) = PostMessageW(Some(window), message, WPARAM(what), LPARAM(0))
                {
                    log::debug!("a program can't be asked to close: {}", e.message());
                }
            }
        }
    }
    let mut left = asked.to_vec();
    let mut shown = HashSet::new();
    loop {
        left.retain(still_uses);
        if left.is_empty() {
            return true;
        }
        if start.elapsed() > PATIENCE || !goes_on() {
            return false;
        }
        if start.elapsed() > SHOW_AFTER
            && let Some(program) = left.iter().find(|program| !shown.contains(&program.id))
            && bring_to_front(program.id)
        {
            shown.insert(program.id);
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

/// Shows what a program asks. Not when the person has gone to another program meanwhile.
fn bring_to_front(id: u32) -> bool {
    // SAFETY: plain calls. A window that is gone makes them do nothing.
    unsafe {
        if owner_of(GetForegroundWindow()) != std::process::id() {
            return false;
        }
        if let Some(window) = windows_of(id).first() {
            if IsIconic(*window).as_bool() {
                let _ = ShowWindowAsync(*window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(GetLastActivePopup(*window));
        }
    }
    true
}

/// Something in a folder that is open, and the processes that have it open.
struct Held {
    at: LocalPath,
    is_folder: bool,
    by: Vec<u32>,
}

/// Everything in a folder that keeps it from being moved: any open file or folder below it, however it is shared.
fn held_in(folder: &LocalPath) -> Vec<Held> {
    let until = Instant::now() + SEARCH;
    let mut held = Vec::new();
    // The folder itself is only in the way of its own move if somebody doesn't share it. Whoever just looks at it does.
    if open(folder, DELETE.0, FILE_FLAG_OPEN_REPARSE_POINT).is_err() {
        note(&mut held, folder.clone(), true);
    }
    let mut folders = vec![folder.clone()];
    while let Some(folder) = folders.pop() {
        let Ok(items) = std::fs::read_dir(folder.to_path_buf()) else {
            continue;
        };
        for item in items.flatten() {
            if held.len() >= MOST_ITEMS || Instant::now() > until {
                return held;
            }
            let name = item.file_name();
            let Some(at) = folder.join(&Name::from_os(&name)) else {
                continue;
            };
            // A link doesn't count as a folder here, so nothing outside is searched.
            let is_folder = item.file_type().is_ok_and(|kind| kind.is_dir());
            if is_folder {
                folders.push(at.clone());
            }
            note(&mut held, at, is_folder);
        }
    }
    held
}

fn note(held: &mut Vec<Held>, at: LocalPath, is_folder: bool) {
    let mut by = users(&at).unwrap_or_default();
    by.retain(|&id| id != std::process::id());
    if !by.is_empty() {
        held.push(Held { at, is_folder, by });
    }
}

/// The processes that have a file or a folder open. This is what the Restart Manager asks too.
fn users(at: &LocalPath) -> Option<Vec<u32>> {
    let file = open(at, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT).ok()?;
    // The number of them, and then their ids, each as wide as a pointer.
    for room in [64, 1024] {
        let mut answer = vec![0usize; room];
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: the handle is open, and Windows is told how much room there is.
        let result = unsafe {
            NtQueryInformationFile(
                HANDLE(file.as_raw_handle()),
                &mut status,
                answer.as_mut_ptr().cast(),
                size_of_val(&answer[..]) as u32,
                FileProcessIdsUsingFileInformation,
            )
        };
        if result == STATUS_INFO_LENGTH_MISMATCH || result == STATUS_BUFFER_OVERFLOW {
            continue;
        }
        result.ok().ok()?;
        let count = answer[0] as u32 as usize;
        return Some(
            answer
                .iter()
                .skip(1)
                .take(count)
                .map(|&id| id as u32)
                .collect(),
        );
    }
    None
}

fn is_folder(at: &LocalPath) -> bool {
    open(at, FILE_READ_ATTRIBUTES.0, FILE_FLAG_OPEN_REPARSE_POINT)
        .and_then(|file| attributes(&file))
        .is_ok_and(|(about, _)| about & FILE_ATTRIBUTE_DIRECTORY.0 != 0)
}

/// What the Restart Manager says about the programs that have files open, and about processes.
fn listed(files: &[LocalPath], processes: &[RM_UNIQUE_PROCESS]) -> Vec<RM_PROCESS_INFO> {
    if files.is_empty() && processes.is_empty() {
        return Vec::new();
    }
    let mut session = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: the key has the length that is asked for.
    if unsafe { RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())) } != ERROR_SUCCESS {
        return Vec::new();
    }
    // The Restart Manager doesn't take the prefix for long paths.
    let names: Vec<_> = files.iter().map(LocalPath::to_shell).collect();
    let names: Vec<_> = names.iter().map(|name| pcwstr(name)).collect();
    // SAFETY: the paths end with a zero and live until the call returns.
    let mut result = unsafe {
        RmRegisterResources(
            session,
            (!names.is_empty()).then_some(&names[..]),
            (!processes.is_empty()).then_some(processes),
            None,
        )
    };
    let mut programs = vec![RM_PROCESS_INFO::default(); 8];
    // Programs can start in between, so once more isn't always enough.
    for _ in 0..4 {
        if result != ERROR_SUCCESS && result != ERROR_MORE_DATA {
            break;
        }
        let (mut needed, mut count, mut reasons) = (0, programs.len() as u32, 0);
        // SAFETY: `count` is the length of the list.
        result = unsafe {
            RmGetList(
                session,
                &mut needed,
                &mut count,
                Some(programs.as_mut_ptr()),
                &mut reasons,
            )
        };
        if result != ERROR_MORE_DATA {
            programs.truncate(count as usize);
            break;
        }
        programs = vec![RM_PROCESS_INFO::default(); needed as usize + 4];
    }
    // SAFETY: the session was started above.
    let _ = unsafe { RmEndSession(session) };
    if result == ERROR_SUCCESS {
        programs
    } else {
        Vec::new()
    }
}

fn programs(found: &[RM_PROCESS_INFO], holds: impl Fn(u32) -> LocalPath) -> Vec<Program> {
    found
        .iter()
        .map(|info| {
            let id = info.Process.dwProcessId;
            let kind = info.ApplicationType;
            Program {
                name: text(&info.strAppName),
                id,
                can_close: ![RmService, RmExplorer, RmCritical].contains(&kind) && can_close(id),
                holds: holds(id),
            }
        })
        .filter(|program| !program.name.is_empty())
        .collect()
}

/// Whether a click on an X could close it: it has a window, and Windows lets Bex send it something.
fn can_close(id: u32) -> bool {
    let is_bex = || {
        let own = std::env::current_exe().ok();
        let own = own.as_deref().and_then(Path::file_name);
        let theirs = program_of(id);
        let theirs = theirs.as_deref().map(Path::new).and_then(Path::file_name);
        own.zip(theirs)
            .is_none_or(|(own, theirs)| own.eq_ignore_ascii_case(theirs))
    };
    id != std::process::id() && !windows_of(id).is_empty() && !is_bex() && is_within_reach(id)
}

fn process_handle(id: u32) -> Option<OwnedHandle> {
    // SAFETY: plain values. The new handle is ours alone.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        Some(OwnedHandle::from_raw_handle(process.0))
    }
}

/// How the Restart Manager wants to have a process named, so that it isn't another one with the same id.
fn process(id: u32) -> Option<RM_UNIQUE_PROCESS> {
    let process = process_handle(id)?;
    let mut times = [FILETIME::default(); 4];
    let [started, ended, kernel, user] = &mut times;
    // SAFETY: the handle is open, and the four are written to.
    unsafe {
        GetProcessTimes(
            HANDLE(process.as_raw_handle()),
            started,
            ended,
            kernel,
            user,
        )
    }
    .ok()?;
    Some(RM_UNIQUE_PROCESS {
        dwProcessId: id,
        ProcessStartTime: *started,
    })
}

fn program_of(id: u32) -> Option<String> {
    let process = process_handle(id)?;
    let mut name = [0u16; 1024];
    let mut length = name.len() as u32;
    // SAFETY: the handle is open, and `length` is the length of the buffer.
    unsafe {
        QueryFullProcessImageNameW(
            HANDLE(process.as_raw_handle()),
            PROCESS_NAME_WIN32,
            PWSTR(name.as_mut_ptr()),
            &mut length,
        )
    }
    .ok()?;
    Some(text(&name))
}

/// Whether it runs as the same person, and not with more rights than Bex: Windows drops messages to those.
fn is_within_reach(id: u32) -> bool {
    let Some(process) = process_handle(id) else {
        return false;
    };
    // SAFETY: always valid, and nothing to close.
    let own = unsafe { GetCurrentProcess() };
    let (Some(ours), Some(theirs)) = (token_of(own), token_of(HANDLE(process.as_raw_handle())))
    else {
        return false;
    };
    let Some((our_user, their_user)) =
        token_says(&ours, TokenUser).zip(token_says(&theirs, TokenUser))
    else {
        return false;
    };
    // SAFETY: both answers are a `TOKEN_USER`, whose id points into the same buffer.
    let same_person = unsafe {
        let user = |answer: &[u64]| (*answer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        EqualSid(user(&our_user), user(&their_user)).is_ok()
    };
    same_person
        && level(&ours)
            .zip(level(&theirs))
            .is_some_and(|(ours, theirs)| theirs <= ours)
}

fn token_of(process: HANDLE) -> Option<OwnedHandle> {
    let mut token = HANDLE::default();
    // SAFETY: the handle is open. The new one is ours alone.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        Some(OwnedHandle::from_raw_handle(token.0))
    }
}

/// In a buffer that is aligned for any of the structures.
fn token_says(token: &OwnedHandle, what: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut answer = vec![0u64; 32];
    let mut length = 0;
    // SAFETY: the handle is open, and Windows is told the size of the buffer, which is larger than any of these.
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            what,
            Some(answer.as_mut_ptr().cast()),
            size_of_val(&answer[..]) as u32,
            &mut length,
        )
    }
    .ok()?;
    Some(answer)
}

/// The integrity level. An administrator's programs have a higher one.
fn level(token: &OwnedHandle) -> Option<u32> {
    let answer = token_says(token, TokenIntegrityLevel)?;
    // SAFETY: the answer is a `TOKEN_MANDATORY_LABEL`, whose id points into the same buffer. Its last part is the level.
    unsafe {
        let id = (*answer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from((*GetSidSubAuthorityCount(id)).checked_sub(1)?);
        Some(*GetSidSubAuthority(id, last))
    }
}

fn owner_of(window: HWND) -> u32 {
    let mut id = 0;
    // SAFETY: a window that is gone leaves the 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut id)) };
    id
}

/// The windows of a process that the taskbar shows. Not that of a console: it belongs to everything that runs in it, and
/// closing it ends all of that without a question.
fn windows_of(id: u32) -> Vec<HWND> {
    struct Search {
        id: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the structure below, which nobody else uses meanwhile.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        if owner_of(window) == search.id && is_on_taskbar(window) {
            search.found.push(window);
        }
        true.into()
    }
    let mut search = Search {
        id,
        found: Vec::new(),
    };
    // SAFETY: the function has the right type, and `search` lives until the call returns.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut search as isize)) };
    search.found
}

fn is_on_taskbar(window: HWND) -> bool {
    let mut class = [0u16; 64];
    // SAFETY: plain calls, which fail for a window that is gone.
    unsafe {
        if !IsWindowVisible(window).as_bool() {
            return false;
        }
        GetClassNameW(window, &mut class);
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        let has_owner = GetWindow(window, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
        let shown = style & WS_EX_APPWINDOW.0 != 0 || !has_owner && style & WS_EX_TOOLWINDOW.0 == 0;
        shown && !["ConsoleWindowClass", "PseudoConsoleWindow"].contains(&&*text(&class))
    }
}
