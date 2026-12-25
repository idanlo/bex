//! The clipboard (windows-shell.md, section 9).
//!
//! What we put there is plain data: writing it touches no disk and no shell, it survives the end of the process, and every
//! program can read it. Only files that were cut are an object, as Explorer does it, because that hears when another
//! program has pasted them. With plain data the cut would stay, and the next paste would move whatever has the same names
//! by then.
//!
//! Reading happens on a worker, `bex-clipboard`, because most programs, Explorer and Office among them, produce the data
//! only when somebody asks. What nobody has asked for, the rows to dim after a change, has its own, `bex-cut-files`,
//! which mostly waits for a good moment: see [`settled`].

use std::{
    cell::RefCell,
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    error::{Error, Result},
    worker::Worker,
};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{
            ERROR_TIMEOUT, GetLastError, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, NO_ERROR, S_OK,
            SetLastError, WPARAM,
        },
        System::{
            Com::IDataObject,
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                SetClipboardData,
            },
            Memory::GlobalSize,
            Ole::{
                CF_DIBV5, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK,
                DROPEFFECT_MOVE, OleFlushClipboard, OleSetClipboard,
            },
            Threading::GetCurrentProcessId,
        },
        UI::{
            Shell::CFSTR_PREFERREDDROPEFFECT,
            WindowsAndMessaging::{
                DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
                GetWindowThreadProcessId, HWND_MESSAGE, MSG, PM_NOREMOVE, PM_QS_SENDMESSAGE,
                PeekMessageW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, SetWindowLongPtrW,
                WM_DESTROY, WM_NULL,
            },
        },
    },
    core::{HRESULT, Interface},
};

use super::{
    drag_data, error,
    events::{self, Topic},
    ole::{self, Global},
};
use crate::{
    Changed, Clipboard, DropEffects, FileIntent, FilesOnClipboard, Owner, Pasted, Registration,
    Reply, hdrop,
    pasted::{Form, best_form, pasted, text_of},
    settled::{self, Look},
};

const FILES: u32 = CF_HDROP.0 as u32;
const TEXT: u32 = CF_UNICODETEXT.0 as u32;

fn number_of(form: Form) -> u32 {
    match form {
        Form::Png => ole::format(windows::core::w!("PNG")),
        Form::Dib => CF_DIBV5.0 as u32, // also there when a program has given CF_DIB or CF_BITMAP
        Form::Text => TEXT,
    }
}

/// How long to wait for a program that has the clipboard open: on the main thread, and on ours.
const WAIT: Duration = Duration::from_millis(100);
const WAIT_LONGER: Duration = Duration::from_millis(1000);
/// For what a new file is made of. Windows' clipboard history has the clipboard open for as long as the program it is
/// from takes to hand it over, and then the person's Ctrl+V has to wait for both.
const WAIT_FOR_CONTENT: Duration = Duration::from_secs(10);
/// The most that is made a file of. A picture of three 5K screens has 177 MB before it is packed, and it is in memory
/// twice for a moment.
const MOST_CONTENT: usize = 256 << 20;
/// How long a program may take to show that it is not busy, in milliseconds.
const ANSWERS_WITHIN: u32 = 50;

/// Something known about the clipboard, and its number at that moment. Old when the number is another.
type Numbered<T> = Arc<Mutex<Option<(u32, T)>>>;

/// The clipboard that all programs share.
pub struct WindowsClipboard {
    worker: Worker,
    /// Looks for files that were cut elsewhere.
    looker: Worker,
    /// The files that were put there last, and the clipboard's number at that moment. While the number is the same,
    /// nobody has to ask the main thread for what it has put there itself.
    ours: Numbered<FilesOnClipboard>,
    /// What the last look found, and the number then.
    seen: Numbered<Option<FilesOnClipboard>>,
    /// How often something was put there.
    puts: Arc<AtomicU32>,
}

impl Default for WindowsClipboard {
    fn default() -> Self {
        Self {
            worker: Worker::new("bex-clipboard"),
            looker: Worker::new("bex-cut-files"),
            ours: Arc::default(),
            seen: Arc::default(),
            puts: Arc::default(),
        }
    }
}

/// Tries again while another program has the clipboard.
fn insist<T>(wait: Duration, mut call: impl FnMut() -> windows::core::Result<T>) -> Result<T> {
    let start = Instant::now();
    loop {
        match call() {
            Ok(done) => return Ok(done),
            Err(e) if start.elapsed() >= wait => return Err(error(e)),
            Err(_) => thread::sleep(Duration::from_millis(2)),
        }
    }
}

/// Lets other programs have what they have asked this thread for. One that reads a cut keeps the clipboard open until it has
/// its answer, so waiting for the clipboard without answering would be waiting for ourselves.
///
/// Any window of this thread may be called meanwhile, so not in the middle of a GPUI update.
fn answer_others() {
    let mut message = MSG::default();
    // SAFETY: calls the windows that others have sent something to. What is in the queue stays there.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
}

/// The clipboard, open for a window of this thread. Nobody else can use it meanwhile, so be quick.
///
/// Always for a window: Windows lets everybody in at once who comes without one, and whoever closes it first closes it for
/// the others, or empties it while they are reading.
struct Open {
    #[expect(dead_code, reason = "lives until the clipboard is closed")]
    window: Window,
    since: Instant,
}

impl Open {
    fn new(owner: Owner, wait: Duration) -> Result<Self> {
        let window = Window::of(owner)?;
        // SAFETY: closed again when the guard is dropped.
        insist(wait, || unsafe { OpenClipboard(Some(window.handle)) })?;
        log::debug!("clipboard {}: open", sequence());
        Ok(Self {
            window,
            since: Instant::now(),
        })
    }

    /// A copy of the data in a format. Waits for the program it belongs to.
    fn get(&self, format: u32) -> Option<Vec<u8>> {
        self.get_up_to(format, usize::MAX).ok().flatten()
    }

    /// The same, but more than `most` bytes are an error, and are not copied.
    fn get_up_to(&self, format: u32, most: usize) -> Result<Option<Vec<u8>>> {
        if !has(format) {
            return Ok(None);
        }
        // SAFETY: the clipboard is open, so the memory stays as it is until we close it.
        unsafe {
            let start = Instant::now();
            let handle = GetClipboardData(format);
            log::debug!("clipboard: format {format} took {:?}", start.elapsed());
            let Ok(handle) = handle else {
                return Ok(None);
            };
            let memory = HGLOBAL(handle.0);
            if GlobalSize(memory) > most {
                return Err(Error::other("There is more than 256 MB on the clipboard."));
            }
            Ok(Some(ole::read(memory)))
        }
    }

    fn files(&self) -> Option<FilesOnClipboard> {
        let paths = hdrop::decode(&self.get(FILES)?, ole::from_ansi);
        let intent = self.intent();
        (!paths.is_empty()).then_some(FilesOnClipboard { paths, intent })
    }

    fn intent(&self) -> FileIntent {
        let effect = self.get(ole::format(CFSTR_PREFERREDDROPEFFECT));
        let effect = effect.and_then(|bytes| ole::number(&bytes)).unwrap_or(0);
        // Copying says "copy or link", cutting says "move" alone.
        if effect & DROPEFFECT_MOVE.0 != 0 && effect & DROPEFFECT_COPY.0 == 0 {
            FileIntent::Cut
        } else {
            FileIntent::Copy
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        if let Err(e) = unsafe { CloseClipboard() } {
            log::warn!("can't close the clipboard: {}", error(e));
        }
        log::debug!("clipboard: closed after {:?}", self.since.elapsed());
    }
}

/// Replaces everything on the clipboard. Gives its number then.
fn put(owner: Owner, formats: &[(u32, &[u8])]) -> Result<u32> {
    // All of the memory first, so that nothing slow happens while the clipboard is open.
    let formats: Vec<_> = formats
        .iter()
        .map(|(format, bytes)| Ok((*format, Global::new(bytes).map_err(error)?)))
        .collect::<Result<_>>()?;
    let _open = Open::new(owner, WAIT)?;
    // SAFETY: the clipboard is open. What it takes belongs to Windows, and what it refuses is freed.
    unsafe {
        EmptyClipboard().map_err(error)?;
        for (format, global) in formats {
            SetClipboardData(format, Some(HANDLE(global.handle().0))).map_err(error)?;
            global.give_away();
        }
    }
    // While it is still ours: a moment later the number may be that of somebody else's content.
    Ok(sequence())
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

/// Changes with the content.
fn sequence() -> u32 {
    // SAFETY: only asks.
    unsafe { GetClipboardSequenceNumber() }
}

fn has(format: u32) -> bool {
    // SAFETY: only asks, and doesn't open the clipboard.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// Whether the content can be had without waiting for its owner, as far as one can tell from outside.
///
/// Files come as an OLE object of a program (until it leaves plain data in its place, or ends), and Windows gets every
/// format from the thread that has put it there, by a message to a window. If that thread is inside a call, whoever asks
/// keeps the clipboard open for as long as it takes. So first a message that means nothing, while the clipboard is closed.
fn owner_answers() -> bool {
    if !has(ole::format(windows::core::w!("DataObject"))) {
        return true;
    }
    // SAFETY: only asks. Nothing is passed, and a window that is gone is an error.
    unsafe {
        let Ok(owner) = GetClipboardOwner() else {
            return true;
        };
        SetLastError(NO_ERROR);
        let flags = SMTO_ABORTIFHUNG | SMTO_BLOCK;
        let (none, nothing) = (WPARAM(0), LPARAM(0));
        let answer =
            SendMessageTimeoutW(owner, WM_NULL, none, nothing, flags, ANSWERS_WITHIN, None);
        // Any other error is no sign of being busy, such as a program that runs as administrator and takes no messages.
        answer.0 != 0 || ![NO_ERROR, ERROR_TIMEOUT].contains(&GetLastError())
    }
}

/// The clipboard, for [`settled::look`].
struct Now;

impl settled::World<Option<FilesOnClipboard>> for Now {
    fn number(&mut self) -> u32 {
        sequence()
    }

    fn look(&mut self) -> Look<Option<FilesOnClipboard>> {
        // Which formats there are can be seen without opening it. Whoever cuts files says so in the second one.
        if !has(FILES) || !has(ole::format(CFSTR_PREFERREDDROPEFFECT)) {
            return Look::Found(None);
        }
        if !owner_answers() {
            log::debug!("clipboard {}: its owner is busy", sequence());
            return Look::Busy;
        }
        let Ok(open) = Open::new(Owner::NONE, Duration::ZERO) else {
            return Look::Busy;
        };
        Look::Found(match open.intent() {
            FileIntent::Cut => open.files(),
            FileIntent::Copy => None,
        })
    }

    fn sleep(&mut self, time: Duration) {
        thread::sleep(time);
    }
}

/// See [`Clipboard::files_were_moved`]. On `bex-clipboard`.
///
/// The source isn't told. The documented way, `Paste Succeeded` = move, doesn't say "I have moved them" but "delete yours":
/// Explorer then puts the originals into the Recycle Bin, those that were skipped or couldn't be moved as well. Its rows
/// stop being dimmed without it, when the clipboard is emptied.
fn were_moved(files: &FilesOnClipboard) -> Result<()> {
    if files.intent != FileIntent::Cut || !has(FILES) {
        return Ok(());
    }
    let open = Open::new(Owner::NONE, WAIT_LONGER)?;
    if open.files().as_ref() == Some(files) {
        // SAFETY: the clipboard is open, and has been since we looked.
        unsafe { EmptyClipboard() }.map_err(error)?;
    }
    Ok(())
}

// The `windows` crate has it too, but there `S_OK` for yes and `S_FALSE` for no are both `Ok`.
windows::core::link!("ole32.dll" "system" fn OleIsCurrentClipboard(data: *mut c_void) -> HRESULT);

/// What this thread has offered to others as an object.
#[derive(Default)]
struct Offers {
    /// The last one, and the window it was cut in.
    last: Option<(isize, IDataObject)>,
    /// The windows that have a companion: see [`stay_after`].
    accompanied: Vec<isize>,
}

thread_local! {
    static OFFERS: RefCell<Offers> = RefCell::default();
}

/// Makes what was cut in a window stay on the clipboard when the window is closed, since that may be the end of the
/// program. OLE takes care of it in `OleUninitialize`, but GPUI ends without that.
///
/// The window gets a hidden companion. Windows destroys it with the window, and tells it first.
fn stay_after(window: HWND) -> windows::core::Result<()> {
    let window_number = window.0 as isize;
    if OFFERS.with_borrow(|offers| offers.accompanied.contains(&window_number)) {
        return Ok(());
    }
    let class = windows::core::w!("BexClipboardCompanion");
    let companion = ole::hidden_window(class, companion_procedure, Some(window))?;
    // SAFETY: a window of ours, and just a number.
    unsafe { SetWindowLongPtrW(companion, GWLP_USERDATA, window_number) };
    OFFERS.with_borrow_mut(|offers| offers.accompanied.push(window_number));
    Ok(())
}

unsafe extern "system" fn companion_procedure(
    companion: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_DESTROY {
        // SAFETY: `stay_after` has put it there.
        let window = unsafe { GetWindowLongPtrW(companion, GWLP_USERDATA) };
        // Taken out first, because the object is asked for its data below.
        let last = OFFERS.try_with(|offers| {
            let mut offers = offers.borrow_mut();
            offers.accompanied.retain(|other| *other != window);
            offers.last.take_if(|(owner, _)| *owner == window)
        });
        if let Ok(Some((_, data))) = last {
            // SAFETY: this thread has put the object there. OLE copies what it has if it is still there.
            let kept = insist(WAIT, || unsafe {
                answer_others();
                if OleIsCurrentClipboard(data.as_raw()) == S_OK {
                    OleFlushClipboard()?;
                }
                Ok(())
            });
            if let Err(e) = kept {
                log::warn!("files that were cut don't stay on the clipboard: {e}");
            }
        }
    }
    // SAFETY: passes on what came.
    unsafe { DefWindowProcW(companion, message, wparam, lparam) }
}

impl WindowsClipboard {
    /// Puts files there as an object of this thread, and empties the clipboard when somebody has moved them.
    fn offer(
        &self,
        owner: Owner,
        files: &FilesOnClipboard,
        formats: &[(u32, &[u8])],
    ) -> Result<()> {
        let (worker, theirs) = (self.worker.clone(), files.clone());
        let heard = move |effect: DropEffects| {
            if effect.contains(DropEffects::MOVE) {
                let files = theirs.clone();
                // Not here: we are in the middle of a call by the program that pastes.
                worker.post(move || {
                    if let Err(e) = were_moved(&files) {
                        log::warn!("can't empty the clipboard after files were moved: {e}");
                    }
                });
            }
        };
        let data = drag_data::new(formats, Some(Box::new(heard)))?;
        // SAFETY: OLE is there on this thread, or the object could not have been made. It keeps the object.
        insist(WAIT, || unsafe { OleSetClipboard(&data) })?;
        *self.ours.lock() = Some((sequence(), files.clone()));
        let before = OFFERS.with_borrow_mut(|offers| offers.last.replace((owner.0, data)));
        drop(before); // outside of the borrow
        if let Err(e) = stay_after(HWND(owner.0 as *mut _)) {
            log::warn!(
                "files that were cut won't stay on the clipboard: {}",
                error(e)
            );
        }
        Ok(())
    }
}

impl Clipboard for WindowsClipboard {
    fn has_files(&self) -> bool {
        has(FILES)
    }

    fn set_files(&self, owner: Owner, files: &FilesOnClipboard) -> Result<()> {
        if files.paths.is_empty() {
            return Err(Error::other("no files to put on the clipboard"));
        }
        self.puts.fetch_add(1, Relaxed);
        let effect = match files.intent {
            FileIntent::Copy => DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0, // the link is for "Paste shortcut"
            FileIntent::Cut => DROPEFFECT_MOVE.0,
        };
        let (list, effect) = (hdrop::encode(&files.paths), effect.to_le_bytes());
        let formats: [(u32, &[u8]); 2] = [
            (FILES, &list),
            (ole::format(CFSTR_PREFERREDDROPEFFECT), &effect),
        ];
        // A program without a window has nobody who would answer when the files are asked for.
        if files.intent == FileIntent::Copy || owner == Owner::NONE {
            *self.ours.lock() = Some((put(owner, &formats)?, files.clone()));
            return Ok(());
        }
        self.offer(owner, files, &formats)
    }

    fn files(&self, reply: Reply<Option<FilesOnClipboard>>) {
        let ours = self.ours.clone();
        self.worker.post(move || {
            let ours = ours.lock().clone();
            reply(if !has(FILES) {
                Ok(None)
            } else if let Some((_, files)) = ours.filter(|(number, _)| *number == sequence()) {
                Ok(Some(files))
            } else {
                // Somebody wants to paste, so after a while it is read in any case.
                let start = Instant::now();
                while !owner_answers() && start.elapsed() < WAIT_LONGER {
                    thread::sleep(Duration::from_millis(10));
                }
                Open::new(Owner::NONE, WAIT_LONGER).map(|open| open.files())
            });
        });
    }

    fn cut_files(&self, reply: Reply<Option<FilesOnClipboard>>) {
        let number = sequence();
        let ours = self.ours.lock().clone();
        let known = if !has(FILES) {
            Some(None)
        } else {
            ours.filter(|(ours, _)| *ours == number)
                .map(|(_, files)| (files.intent == FileIntent::Cut).then_some(files))
        };
        if let Some(files) = known {
            // Not behind a look at what was there before.
            self.worker.post(move || reply(Ok(files)));
            return;
        }
        let seen = self.seen.clone();
        self.looker.post(move || {
            // Several ask about the same change. One look is enough for all of them.
            let last = seen.lock().clone();
            if let Some((_, files)) = last.filter(|(number, _)| *number == sequence()) {
                return reply(Ok(files));
            }
            let (number, files) = settled::look(&mut Now);
            let files = files.flatten();
            *seen.lock() = Some((number, files.clone()));
            reply(Ok(files));
        });
    }

    fn files_were_moved(&self, files: FilesOnClipboard, reply: Reply<()>) {
        self.worker.post(move || reply(were_moved(&files)));
    }

    fn take_back(&self, owner: Owner) -> Result<()> {
        if !is_ours() {
            return Ok(());
        }
        let empty = || -> Result<()> {
            if is_ours() {
                // SAFETY: only called while the clipboard is open.
                unsafe { EmptyClipboard() }.map_err(error)?;
            }
            Ok(())
        };
        if let Ok(_open) = Open::new(owner, Duration::ZERO) {
            return empty();
        }
        // Somebody is reading it, and may be waiting for an answer from this very thread. So another one waits.
        let (puts, before) = (self.puts.clone(), self.puts.load(Relaxed));
        self.worker.post(move || {
            let emptied = Open::new(Owner::NONE, WAIT_LONGER).and_then(|_open| {
                if puts.load(Relaxed) == before {
                    empty()?;
                }
                Ok(())
            });
            if let Err(e) = emptied {
                log::warn!("what was put on the clipboard stays there: {e}");
            }
        });
        Ok(())
    }

    fn has_picture(&self) -> bool {
        has(number_of(Form::Png)) || has(number_of(Form::Dib))
    }

    fn content(&self, reply: Reply<Option<Pasted>>) {
        self.worker.post(move || {
            // Windows says "access denied", which would be taken for the folder's.
            let open = Open::new(Owner::NONE, WAIT_FOR_CONTENT)
                .map_err(|_| Error::other("Another program is using the clipboard."));
            let best = open.and_then(|open| {
                best_form(has(FILES), |form| {
                    open.get_up_to(number_of(form), MOST_CONTENT)
                })
            });
            // Windows keeps what it handed out, as large as it is, in this process until the clipboard is opened again.
            drop(Open::new(Owner::NONE, WAIT));
            // The clipboard is closed again: packing a picture takes a moment.
            reply(best.and_then(|best| best.map(pasted).transpose()));
        });
    }

    fn has_text(&self) -> bool {
        has(TEXT)
    }

    fn set_text(&self, owner: Owner, text: &str) -> Result<()> {
        self.puts.fetch_add(1, Relaxed);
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
        put(owner, &[(TEXT, &bytes)]).map(drop)
    }

    fn text(&self, reply: Reply<Option<String>>) {
        self.worker.post(move || {
            if !has(TEXT) {
                return reply(Ok(None));
            }
            let bytes = Open::new(Owner::NONE, WAIT_LONGER).map(|open| open.get(TEXT));
            reply(bytes.map(|bytes| Some(text_of(&bytes?).replace("\r\n", "\n"))));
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
    use std::sync::{
        Arc,
        mpsc::{Receiver, channel},
    };
    use windows::Win32::{
        System::Ole::{CF_DIB, OleGetClipboard},
        UI::{
            Shell::CFSTR_LOGICALPERFORMEDDROPEFFECT,
            WindowsAndMessaging::{DispatchMessageW, PM_REMOVE},
        },
    };

    const WAIT_FOR_ANSWER: Duration = Duration::from_secs(5);

    /// What a message loop does all the time.
    fn run_messages() {
        let mut message = MSG::default();
        // SAFETY: an ordinary look for messages.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }

    /// Waits as a program with windows does. The owner of what is on the clipboard has to answer when others read it, and
    /// before somebody empties it. Windows gives up on it only after five seconds.
    fn wait<T>(answers: &Receiver<T>) -> T {
        let start = Instant::now();
        loop {
            match answers.try_recv() {
                Ok(answer) => return answer,
                Err(e) => assert!(start.elapsed() < WAIT_FOR_ANSWER, "{e}"),
            }
            run_messages();
        }
    }

    /// Another thread has the clipboard open and asks for the files, as another program would. It waits for this one.
    fn read_elsewhere() -> Receiver<Option<FilesOnClipboard>> {
        let ((open, is_open), (tx, rx)) = (channel(), channel());
        thread::spawn(move || {
            let clipboard = Open::new(Owner::NONE, WAIT_LONGER).unwrap();
            open.send(()).unwrap();
            let files = clipboard.files();
            drop(clipboard);
            tx.send(files).unwrap();
        });
        wait(&is_open);
        thread::sleep(Duration::from_millis(20));
        rx
    }

    /// All in one test, since there is one clipboard for everybody. It loses what was on it.
    #[test]
    fn there_and_back() {
        let clipboard = WindowsClipboard::default();
        let files = || {
            let (tx, rx) = channel();
            clipboard.files(Box::new(move |files| tx.send(files.unwrap()).unwrap()));
            wait(&rx)
        };
        // From another copy of Bex, so to speak, which can't know what this one has put there.
        let other = WindowsClipboard::default();
        let cut_files = |clipboard: &WindowsClipboard| {
            let (tx, rx) = channel();
            clipboard.cut_files(Box::new(move |files| tx.send(files.unwrap()).unwrap()));
            wait(&rx)
        };
        let text = || {
            let (tx, rx) = channel();
            clipboard.text(Box::new(move |text| tx.send(text.unwrap()).unwrap()));
            wait(&rx)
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
            assert!(!clipboard.has_picture());
            assert_eq!(files(), Some(all.clone()));
            let cut = (intent == FileIntent::Cut).then_some(all);
            assert_eq!(cut_files(&clipboard), cut);
            assert_eq!(cut_files(&other), cut);
            wait(&changes);
        }

        clipboard.set_text(Owner::NONE, "one\ntwo\r\nü\0").unwrap();
        assert!(!clipboard.has_files() && clipboard.has_text());
        assert_eq!((files(), text()), (None, Some("one\ntwo\nü ".into())));
        let content = || {
            let (tx, rx) = channel();
            clipboard.content(Box::new(move |content| tx.send(content.unwrap()).unwrap()));
            wait(&rx)
        };
        assert!(!clipboard.has_picture());
        assert_eq!(content(), Some(Pasted::Text("one\r\ntwo\r\nü ".into())));
        // A picture comes before the text beside it, and "PNG" before the picture that Windows knows.
        let mut dib = [0; 48];
        (dib[0], dib[4], dib[8], dib[12], dib[14]) = (40, 2, 1, 1, 24);
        let both = [(CF_DIB.0 as u32, &dib[..]), (TEXT, &[65, 0, 0, 0])];
        put(Owner::NONE, &both).unwrap();
        assert!(clipboard.has_picture());
        assert!(matches!(content(), Some(Pasted::Picture(png)) if png.starts_with(b"\x89PNG")));
        put(Owner::NONE, &[both[0], (number_of(Form::Png), b"png")]).unwrap();
        assert_eq!(content(), Some(Pasted::Picture(b"png".into())));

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
            wait(&rx).unwrap();
        };
        moved();
        assert!(clipboard.has_text());
        clipboard.set_files(Owner::NONE, &cut).unwrap();
        moved();
        assert!(!clipboard.has_files());

        // From a window, as an object. It hears when another program has moved the files.
        let ole = ole::Ole::start().unwrap();
        let window = ole::hidden_window(windows::core::w!("BexTest"), ole::ordinary, None).unwrap();
        let owner = Owner(window.0 as isize);
        clipboard.set_files(owner, &cut).unwrap();
        assert_eq!(files(), Some(cut.clone()));
        assert_eq!(cut_files(&other), Some(cut.clone()));

        // While the owner is busy nobody opens the clipboard, and the owner itself can.
        clipboard.set_files(owner, &cut).unwrap();
        let (tx, rx) = channel();
        other.cut_files(Box::new(move |files| tx.send(files.unwrap()).unwrap()));
        thread::sleep(settled::SETTLED + settled::AGAIN);
        drop(Open::new(owner, Duration::ZERO).unwrap());
        assert_eq!(wait(&rx), Some(cut.clone()));
        // Windows' own clipboard history looks at everything new, and nobody else can at that moment.
        let start = Instant::now();
        let theirs = loop {
            // SAFETY: OLE is there.
            match unsafe { OleGetClipboard() } {
                Ok(data) => break data,
                Err(e) => assert!(start.elapsed() < WAIT_FOR_ANSWER, "{e}"),
            }
            run_messages();
        };
        let effect = DROPEFFECT_MOVE.0.to_le_bytes();
        ole::set(
            &theirs,
            ole::format(CFSTR_LOGICALPERFORMEDDROPEFFECT),
            &effect,
        )
        .unwrap();
        let wait_until_empty = || {
            let start = Instant::now();
            while clipboard.has_files() && start.elapsed() < WAIT_FOR_ANSWER {
                run_messages();
            }
            assert!(!clipboard.has_files());
        };
        wait_until_empty();

        clipboard.set_files(owner, &cut).unwrap();
        clipboard.take_back(owner).unwrap();
        wait_until_empty();

        // Somebody who reads it holds the clipboard until this thread has answered. Nothing here may wait for that.
        clipboard.set_files(owner, &cut).unwrap();
        let read = read_elsewhere();
        clipboard.take_back(owner).unwrap();
        assert_eq!(wait(&read), Some(cut.clone()));
        wait_until_empty();

        // It stays when the window is closed, and isn't the object any more, which would be gone with the program.
        clipboard.set_files(owner, &cut).unwrap();
        let last = OFFERS.with_borrow(|offers| offers.last.clone()).unwrap().1;
        // SAFETY: a question about an object of ours.
        let is_object = || unsafe { OleIsCurrentClipboard(last.as_raw()) } == S_OK;
        assert!(is_object());
        let read = read_elsewhere();
        // SAFETY: made above.
        unsafe { DestroyWindow(window) }.unwrap();
        assert!(!is_object());
        assert_eq!(wait(&read), Some(cut.clone()));
        let (tx, rx) = channel();
        WindowsClipboard::default().files(Box::new(move |files| tx.send(files).unwrap()));
        assert_eq!(wait(&rx).unwrap(), Some(cut.clone()));
        moved();
        assert!(!clipboard.has_files());
        drop((theirs, ole));
        drop(registration);
    }
}
