//! The work without a window: Bex's own engine and Explorer's, each in a process of its own that does one thing and
//! ends. The kit starts itself again for that, so that every program is timed in the same way: from the creation of
//! its process to its end.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use bex_archive::{Answers, Archives, CreateOptions, ExtractOptions, Layout, ZonePolicy};
use bex_core::{backend::Backends, job::JobCtl, location::Location, path::LocalPath};
use bex_ops::{Engine, OnConflict, OnError, Request, Setup};
use bex_platform::{Services, register_disks};
use windows::{
    Win32::{
        System::{
            Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx},
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                BHID_EnumItems, FOF_NO_UI, FOF_NOCONFIRMMKDIR, FileOperation, IEnumShellItems,
                IFileOperation, IShellDispatch, IShellItem, SHCreateItemFromParsingName, Shell,
            },
            WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW},
        },
    },
    core::HSTRING,
};

use super::desktop;

/// The first argument that says that the process is one of these.
pub const FLAG: &str = "--engine";

type Outcome = Result<(), String>;

/// The variable with the file in which such a process says why it failed. It has no console.
pub const WHY: &str = "BEXBENCH_WHY";

/// Does one thing. The arguments are the name of the work and two or three paths.
pub fn main(arguments: Vec<OsString>) -> Outcome {
    let mut arguments = arguments.into_iter();
    let work = arguments.next().unwrap_or_default();
    let paths: Vec<PathBuf> = arguments.map(PathBuf::from).collect();
    match (work.to_str().unwrap_or_default(), paths.as_slice()) {
        ("bex-copy", [from, to, journal]) => {
            bex_job(journal, Request::copy([place(from)?], place(to)?))
        }
        ("bex-delete", [what, journal]) => bex_job(journal, Request::delete([place(what)?])),
        ("bex-unzip", [zip, to]) => bex_unzip(zip, to),
        ("bex-zip", [from, zip]) => bex_zip(from, zip),
        ("explorer-copy", [from, to]) => explorer_copy(from, to),
        ("explorer-delete", [what]) => explorer_delete(what),
        ("explorer-unzip", [zip, to]) => explorer_unzip(zip, to),
        ("explorer-zip", [from, zip, files]) => {
            let files = files.to_str().and_then(|files| files.parse().ok());
            explorer_zip(from, zip, files.ok_or("not a number of files")?)
        }
        _ => Err("this process was not started by the benchmark".into()),
    }
}

fn place(path: &Path) -> Result<Location, String> {
    local(path).map(Location::Local)
}

fn local(path: &Path) -> Result<LocalPath, String> {
    LocalPath::from_path(path).ok_or_else(|| "not a path that Bex can use".into())
}

/// Bex's engine as the window sets it up, with its journal, which is what makes an undo possible.
fn bex_job(journal: &Path, request: Request) -> Outcome {
    let backends = Backends::new();
    register_disks(&backends);
    let services = Services::new();
    let engine = Engine::new(Setup::new(backends, &services, Some(journal.into())));
    let outcome = engine
        .start(
            request
                .on_conflict(OnConflict::Fail)
                .on_error(OnError::Skip),
        )
        .wait();
    if outcome.cancelled || outcome.problem_count > 0 || outcome.skipped > 0 {
        return Err(format!(
            "Bex's engine left out {} items",
            outcome.problem_count.max(outcome.skipped as usize)
        ));
    }
    Ok(())
}

fn bex_archives() -> (Backends, Archives) {
    let backends = Backends::new();
    register_disks(&backends);
    let archives = Archives::new(Services::new().places.clone());
    archives.register(&backends);
    (backends, archives)
}

fn bex_unzip(zip: &Path, to: &Path) -> Outcome {
    let (backends, archives) = bex_archives();
    let options = ExtractOptions {
        layout: Layout::Here,
        only: Vec::new(),
        encoding: None,
        password: None,
        zone: ZonePolicy::default(),
        threads: None,
    };
    let answers = Answers {
        password: None,
        conflicts: None,
        large: true,
    };
    let done = archives
        .extract(
            &backends,
            &place(zip)?,
            &local(to)?,
            &options,
            &answers,
            &JobCtl::new(),
        )
        .map_err(|e| e.to_string())?;
    if done.problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{} files failed", done.problems.len()))
    }
}

fn bex_zip(from: &Path, zip: &Path) -> Outcome {
    let (backends, archives) = bex_archives();
    let options = CreateOptions {
        threads: None,
        ..CreateOptions::default()
    };
    let done = archives
        .create_zip(
            &backends,
            &[place(from)?],
            &local(zip)?,
            &options,
            &JobCtl::new(),
        )
        .map_err(|e| e.to_string())?;
    if done.problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{} files failed", done.problems.len()))
    }
}

fn failed(e: windows::core::Error) -> String {
    format!("Explorer's engine: {} (0x{:08X})", e.message(), e.code().0)
}

/// COM on this thread, as Explorer's engine needs it, and the engine with no windows and no questions: its progress
/// window is off.
fn explorer_engine() -> Result<IFileOperation, String> {
    // SAFETY: the first COM call of this process, on its only thread that uses COM. It is never undone, because the
    // process ends right after its work.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(failed)?;
        let engine: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_ALL).map_err(failed)?;
        engine
            .SetOperationFlags(FOF_NO_UI | FOF_NOCONFIRMMKDIR)
            .map_err(failed)?;
        Ok(engine)
    }
}

fn shell_item(path: &Path) -> Result<IShellItem, String> {
    // SAFETY: the text ends with a zero and outlives the call.
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }.map_err(failed)
}

fn perform(engine: &IFileOperation) -> Outcome {
    // SAFETY: an interface that we hold.
    unsafe {
        engine.PerformOperations().map_err(failed)?;
        if engine.GetAnyOperationsAborted().map_err(failed)?.as_bool() {
            return Err("Explorer's engine left something out".into());
        }
    }
    Ok(())
}

fn explorer_copy(from: &Path, to: &Path) -> Outcome {
    let engine = explorer_engine()?;
    // SAFETY: items and engine are held until the end.
    unsafe { engine.CopyItem(&shell_item(from)?, &shell_item(to)?, None, None) }.map_err(failed)?;
    perform(&engine)
}

fn explorer_delete(what: &Path) -> Outcome {
    let engine = explorer_engine()?;
    // SAFETY: as above. Without the flag for undo this deletes for good.
    unsafe { engine.DeleteItem(&shell_item(what)?, None) }.map_err(failed)?;
    perform(&engine)
}

/// Copies everything out of the zip folder, as dragging it out in Explorer does.
fn explorer_unzip(zip: &Path, to: &Path) -> Outcome {
    let engine = explorer_engine()?;
    // SAFETY: as above.
    unsafe {
        let items: IEnumShellItems = shell_item(zip)?
            .BindToHandler(None, &BHID_EnumItems)
            .map_err(failed)?;
        engine.CopyItems(&items, &shell_item(to)?).map_err(failed)?;
    }
    perform(&engine)
}

/// A zip with nothing in it. The kit makes it before the clock starts.
pub const EMPTY_ZIP: [u8; 22] = [
    b'P', b'K', 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// Copies a folder into an empty zip folder, as dropping it on one in Explorer does. Windows does that on a thread of
/// its own and says nothing at the end, so the zip is looked at until it is whole.
fn explorer_zip(from: &Path, zip: &Path, files: u64) -> Outcome {
    // SAFETY: COM as in `explorer_engine`; the texts are owned by the variants that hold them.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(failed)?;
        let shell: IShellDispatch = CoCreateInstance(&Shell, None, CLSCTX_ALL).map_err(failed)?;
        let text = |path: &Path| VARIANT::from(path.to_string_lossy().as_ref());
        let folder = shell.NameSpace(&text(zip)).map_err(failed)?;
        // 4: no progress window, although Windows shows a small one for zips anyway. 16: yes to everything. 1024: no error windows.
        folder
            .CopyHere(&text(from), &VARIANT::from(4 | 16 | 1024))
            .map_err(failed)?;
    }
    let (start, mut last, mut looked) = (Instant::now(), 0, Instant::now());
    while start.elapsed() < Duration::from_secs(300) {
        let mut message = MSG::default();
        // SAFETY: messages of this thread. The copy is prepared through them.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: the message that was just taken.
            unsafe { DispatchMessageW(&message) };
        }
        // Only the length is asked for until it changes. Whoever opens the empty zip while Windows puts the full one
        // in its place makes it fail.
        let length = fs::metadata(zip).map_or(0, |there| there.len());
        let same = std::mem::replace(&mut last, length) == length;
        if length > EMPTY_ZIP.len() as u64
            && same
            && entries(zip).is_some_and(|entries| entries >= files)
        {
            return Ok(());
        }
        if looked.elapsed() > Duration::from_secs(1) {
            looked = Instant::now();
            if shows_an_error() {
                // Not its text: it can have the name of the person's folder in it.
                return Err(
                    "Explorer's zip folder showed a message with an error instead of making the zip. It does that when \
                     the path of the test data has letters that are not in the code page of this Windows"
                        .into(),
                );
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("Explorer's zip folder did not finish in five minutes".into())
}

/// Whether a message box of this process waits for somebody. The zip folder shows them although it was asked not to. The
/// window with its progress is a dialog too, but has a bar in it.
fn shows_an_error() -> bool {
    desktop::all().into_iter().any(|window| {
        window.process() == std::process::id()
            && window.class() == "#32770"
            && window.child("Button").is_some()
            && window.child("msctls_progress32").is_none()
    })
}

/// How many entries a zip has, if it is whole.
pub fn entries(zip: &Path) -> Option<u64> {
    let mut file = File::open(zip).ok()?;
    file.seek(SeekFrom::End(-22)).ok()?;
    let mut end = [0; 22];
    file.read_exact(&mut end).ok()?;
    end.starts_with(b"PK\x05\x06")
        .then(|| u64::from(u16::from_le_bytes([end[10], end[11]])))
}
