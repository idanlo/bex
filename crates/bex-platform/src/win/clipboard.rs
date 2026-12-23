//! The clipboard (windows-shell.md, section 9).
//!
//! What we put there is plain data, not an object as Explorer does it: writing it touches no disk and no shell, it
//! survives the end of the process, and every program can read it. Reading happens on a worker, `bex-clipboard`, because
//! most programs, Explorer and Office among them, produce the data only when somebody asks.

use std::{
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    error::{Error, Result},
    worker::Worker,
};
use windows::Win32::{
    Foundation::{HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
            GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
            SetClipboardData,
        },
        Ole::{
            CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
            OleGetClipboard,
        },
        Threading::GetCurrentProcessId,
    },
    UI::{
        Shell::{CFSTR_PASTESUCCEEDED, CFSTR_PREFERREDDROPEFFECT},
        WindowsAndMessaging::{DestroyWindow, GetWindowThreadProcessId, HWND_MESSAGE},
    },
};

use super::{
    error,
    events::{self, Topic},
    ole::{self, Global, Ole},
};
use crate::{Changed, Clipboard, FileIntent, FilesOnClipboard, Owner, Registration, Reply, hdrop};

const FILES: u32 = CF_HDROP.0 as u32;
const TEXT: u32 = CF_UNICODETEXT.0 as u32;

/// How long to wait for a program that has the clipboard open: on the main thread, and on ours.
const WAIT: Duration = Duration::from_millis(100);
const WAIT_LONGER: Duration = Duration::from_millis(1000);

/// The clipboard that all programs share.
pub struct WindowsClipboard(Worker);

impl Default for WindowsClipboard {
    fn default() -> Self {
        Self(Worker::new("bex-clipboard"))
    }
}

/// The clipboard, open for this thread. Nobody else can use it meanwhile, so be quick.
struct Open;

impl Open {
    fn new(owner: Option<HWND>, wait: Duration) -> Result<Self> {
        let start = Instant::now();
        loop {
            // SAFETY: closed again when the guard is dropped.
            match unsafe { OpenClipboard(owner) } {
                Ok(()) => return Ok(Self),
                Err(e) if start.elapsed() >= wait => return Err(error(e)),
                Err(_) => thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    /// A copy of the data in a format. Waits for the program it belongs to.
    fn get(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: the clipboard is open, so the memory stays as it is until we close it.
        unsafe {
            IsClipboardFormatAvailable(format).ok()?;
            let handle = GetClipboardData(format).ok()?;
            Some(ole::read(HGLOBAL(handle.0)))
        }
    }

    fn files(&self) -> Option<FilesOnClipboard> {
        let paths = hdrop::decode(&self.get(FILES)?, ole::from_ansi);
        let effect = self.get(ole::format(CFSTR_PREFERREDDROPEFFECT));
        let effect = effect.and_then(|bytes| ole::number(&bytes)).unwrap_or(0);
        // Copying says "copy or link", cutting says "move" alone.
        let cut = effect & DROPEFFECT_MOVE.0 != 0 && effect & DROPEFFECT_COPY.0 == 0;
        let intent = if cut {
            FileIntent::Cut
        } else {
            FileIntent::Copy
        };
        (!paths.is_empty()).then_some(FilesOnClipboard { paths, intent })
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        if let Err(e) = unsafe { CloseClipboard() } {
            log::warn!("can't close the clipboard: {}", error(e));
        }
    }
}

/// Replaces everything on the clipboard.
fn put(owner: Owner, formats: &[(u32, &[u8])]) -> Result<()> {
    // All of the memory first, so that nothing slow happens while the clipboard is open.
    let formats: Vec<_> = formats
        .iter()
        .map(|(format, bytes)| Ok((*format, Global::new(bytes).map_err(error)?)))
        .collect::<Result<_>>()?;
    let owner = Window::of(owner)?;
    let _open = Open::new(Some(owner.handle), WAIT)?;
    // SAFETY: the clipboard is open. What it takes belongs to Windows, and what it refuses is freed.
    unsafe {
        EmptyClipboard().map_err(error)?;
        for (format, global) in formats {
            SetClipboardData(format, Some(HANDLE(global.handle().0))).map_err(error)?;
            global.give_away();
        }
    }
    Ok(())
}

/// The window the content will belong to. The clipboard takes nothing from nobody, so programs without one, such as
/// `bex-cli`, get one for the occasion. The content outlives it.
struct Window {
    handle: HWND,
    temporary: bool,
}

impl Window {
    fn of(owner: Owner) -> Result<Self> {
        if owner != Owner::NONE {
            return Ok(Self {
                handle: HWND(owner.0 as *mut _),
                temporary: false,
            });
        }
        let class = windows::core::w!("BexClipboard");
        let handle = ole::hidden_window(class, ole::ordinary, Some(HWND_MESSAGE)).map_err(error)?;
        Ok(Self {
            handle,
            temporary: true,
        })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if self.temporary {
            // SAFETY: made by this thread.
            let _ = unsafe { DestroyWindow(self.handle) };
        }
    }
}

/// Whether this process put there what is on the clipboard.
fn is_ours() -> bool {
    let mut process = 0;
    // SAFETY: only asks. A window that is gone has no process.
    unsafe {
        let Ok(owner) = GetClipboardOwner() else {
            return false;
        };
        GetWindowThreadProcessId(owner, Some(&mut process));
        process == GetCurrentProcessId()
    }
}

fn has(format: u32) -> bool {
    // SAFETY: only asks, and doesn't open the clipboard.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// See [`Clipboard::files_were_moved`]. On `bex-clipboard`.
fn were_moved(files: &FilesOnClipboard) -> Result<()> {
    let same = |open: &Open| open.files().as_ref() == Some(files);
    if files.intent != FileIntent::Cut || !same(&Open::new(None, WAIT_LONGER)?) {
        return Ok(());
    }
    // SAFETY: only asks.
    let before = unsafe { GetClipboardSequenceNumber() };
    let _ole = Ole::start().map_err(error)?;
    // SAFETY: OLE is there. The object is released before `_ole` ends.
    if let Ok(data) = unsafe { OleGetClipboard() } {
        // Only this one. Together with `Performed DropEffect` it would mean "I made copies, delete the originals".
        // Programs that put plain data on the clipboard, as we do, can't be told and needn't be.
        let effect = DROPEFFECT_MOVE.0.to_le_bytes();
        if let Err(e) = ole::set(&data, ole::format(CFSTR_PASTESUCCEEDED), &effect) {
            log::debug!("the source of the files can't be told: {e}");
        }
    }
    let _open = Open::new(None, WAIT_LONGER)?;
    // SAFETY: the clipboard is open.
    unsafe {
        // The source may have emptied it by itself, and then somebody else may have filled it.
        if GetClipboardSequenceNumber() == before {
            EmptyClipboard().map_err(error)?;
        }
    }
    Ok(())
}

impl Clipboard for WindowsClipboard {
    fn has_files(&self) -> bool {
        has(FILES)
    }

    fn set_files(&self, owner: Owner, files: &FilesOnClipboard) -> Result<()> {
        if files.paths.is_empty() {
            return Err(Error::other("no files to put on the clipboard"));
        }
        let effect = match files.intent {
            FileIntent::Copy => DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0, // the link is for "Paste shortcut"
            FileIntent::Cut => DROPEFFECT_MOVE.0,
        };
        put(
            owner,
            &[
                (FILES, &hdrop::encode(&files.paths)),
                (
                    ole::format(CFSTR_PREFERREDDROPEFFECT),
                    &effect.to_le_bytes(),
                ),
            ],
        )
    }

    fn files(&self, reply: Reply<Option<FilesOnClipboard>>) {
        self.0.post(move || {
            reply(if has(FILES) {
                Open::new(None, WAIT_LONGER).map(|open| open.files())
            } else {
                Ok(None)
            });
        });
    }

    fn files_were_moved(&self, files: FilesOnClipboard, reply: Reply<()>) {
        self.0.post(move || reply(were_moved(&files)));
    }

    fn take_back(&self, owner: Owner) -> Result<()> {
        if !is_ours() {
            return Ok(());
        }
        let owner = Window::of(owner)?;
        let _open = Open::new(Some(owner.handle), WAIT)?;
        if is_ours() {
            // SAFETY: the clipboard is open.
            unsafe { EmptyClipboard() }.map_err(error)?;
        }
        Ok(())
    }

    fn has_text(&self) -> bool {
        has(TEXT)
    }

    fn set_text(&self, owner: Owner, text: &str) -> Result<()> {
        // A zero would end the text for everybody who reads it.
        let text = text.replace('\0', " ").replace("\r\n", "\n");
        let units = text
            .split('\n')
            .enumerate()
            .flat_map(|(at, line)| {
                let end = if at == 0 { "" } else { "\r\n" };
                end.encode_utf16().chain(line.encode_utf16())
            })
            .chain([0]);
        let bytes: Vec<u8> = units.flat_map(u16::to_le_bytes).collect();
        put(owner, &[(TEXT, &bytes)])
    }

    fn text(&self, reply: Reply<Option<String>>) {
        self.0.post(move || {
            if !has(TEXT) {
                return reply(Ok(None));
            }
            let bytes = Open::new(None, WAIT_LONGER).map(|open| open.get(TEXT));
            reply(bytes.map(|bytes| {
                let units: Vec<u16> = bytes?
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&unit| u16::from_le_bytes(unit))
                    .collect();
                Some(super::text(&units).replace("\r\n", "\n"))
            }));
        });
    }

    fn on_change(&self, changed: Changed) -> Result<Registration> {
        events::subscribe(Topic::Clipboard, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::path::LocalPath;
    use std::sync::{Arc, mpsc::channel};

    const WAIT_FOR_ANSWER: Duration = Duration::from_secs(5);

    /// All in one test, since there is one clipboard for everybody. It loses what was on it.
    #[test]
    fn there_and_back() {
        let clipboard = WindowsClipboard::default();
        let files = || {
            let (tx, rx) = channel();
            clipboard.files(Box::new(move |files| tx.send(files.unwrap()).unwrap()));
            rx.recv_timeout(WAIT_FOR_ANSWER).unwrap()
        };
        let text = || {
            let (tx, rx) = channel();
            clipboard.text(Box::new(move |text| tx.send(text.unwrap()).unwrap()));
            rx.recv_timeout(WAIT_FOR_ANSWER).unwrap()
        };
        let (tx, changes) = channel();
        let registration = clipboard
            .on_change(Arc::new(move || _ = tx.send(())))
            .unwrap();
        thread::sleep(Duration::from_millis(200));

        let odd = LocalPath::from_utf16(&[67, 58, 92, 0xD800, 97]).unwrap();
        let paths = vec![LocalPath::parse(r"C:\a b\ü.txt").unwrap(), odd];
        for intent in [FileIntent::Copy, FileIntent::Cut] {
            let all = FilesOnClipboard {
                paths: paths.clone(),
                intent,
            };
            clipboard.set_files(Owner::NONE, &all).unwrap();
            assert!(clipboard.has_files() && !clipboard.has_text());
            assert_eq!(files(), Some(all));
            changes.recv_timeout(WAIT_FOR_ANSWER).unwrap();
        }

        clipboard.set_text(Owner::NONE, "one\ntwo\r\nü\0").unwrap();
        assert!(!clipboard.has_files() && clipboard.has_text());
        assert_eq!((files(), text()), (None, Some("one\ntwo\nü ".into())));
        clipboard.set_text(Owner::NONE, "").unwrap();
        assert_eq!(text(), Some(String::new()));

        // After a move the clipboard is empty, unless something else is on it by now.
        let cut = FilesOnClipboard {
            paths,
            intent: FileIntent::Cut,
        };
        let moved = || {
            let (tx, rx) = channel();
            let done = Box::new(move |result| tx.send(result).unwrap());
            clipboard.files_were_moved(cut.clone(), done);
            rx.recv_timeout(WAIT_FOR_ANSWER).unwrap().unwrap();
        };
        moved();
        assert!(clipboard.has_text());
        clipboard.set_files(Owner::NONE, &cut).unwrap();
        moved();
        assert!(!clipboard.has_files());
        drop(registration);
    }
}
