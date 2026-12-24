//! Gives a page what it asks for from its own folder: see [`Beside`] for what that is.
//!
//! The files are read on another thread, and the browser waits for the answer. The thread of the control does not: it
//! shares its keyboard and mouse with the window of Bex, so a share that is slow would hold up both.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    sync::{Mutex, PoisonError, mpsc},
};

use bex_core::LocalPath;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Shell::SHCreateMemStream,
        WindowsAndMessaging::{PostMessageW, WM_APP},
    },
};
use windows_core::{HSTRING, Result, w};

use crate::beside::{self, Beside};

/// Tells the window of the control that something was read.
pub(super) const READ: u32 = WM_APP + 2;

/// The file that each window of Bex shows as a page.
static PAGES: Mutex<BTreeMap<isize, LocalPath>> = Mutex::new(BTreeMap::new());

thread_local! {
    static ASKED: RefCell<Asked> = RefCell::default();
}

/// What the pages of one control wait for.
#[derive(Default)]
struct Asked {
    count: u64,
    waiting: HashMap<u64, Waiting>,
    reader: Option<Reader>,
    answers: Option<(mpsc::Sender<Read>, mpsc::Receiver<Read>)>,
}

struct Waiting {
    args: ICoreWebView2WebResourceRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    makes: ICoreWebView2Environment,
    kind: &'static str,
}

/// The thread that reads for one page. It ends when the next page asks for something.
struct Reader {
    page: LocalPath,
    wanted: mpsc::Sender<(u64, Vec<String>)>,
}

struct Read {
    number: u64,
    bytes: Option<Vec<u8>>,
}

/// Says which file the window shows, before the control is told to show it. `None` for one that is not on a disk.
pub(crate) fn set_page(owner: isize, page: Option<&LocalPath>) {
    let mut pages = PAGES.lock().unwrap_or_else(PoisonError::into_inner);
    match page {
        Some(page) if pages.get(&owner) == Some(page) => {}
        Some(page) => _ = pages.insert(owner, page.clone()),
        None => _ = pages.remove(&owner),
    }
}

/// Takes a request for the file at `rest`, an address without the part that is the same for every page. Returns `false`
/// if the page can't have such a thing; then the request is still to be answered.
pub(super) fn take(
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    makes: &ICoreWebView2Environment,
    rest: &str,
    owner: HWND,
    host: HWND,
) -> Result<bool> {
    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
    // SAFETY: the out pointer is a local.
    unsafe { args.ResourceContext(&mut context)? };
    let kind = match context {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "text/css",
        // The browser looks at the bytes of all other pictures.
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE if is_drawing(rest) => "image/svg+xml",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE | COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => {
            "application/octet-stream"
        }
        _ => return Ok(false),
    };
    let page = {
        let pages = PAGES.lock().unwrap_or_else(PoisonError::into_inner);
        pages.get(&(owner.0 as isize)).cloned()
    };
    let (Some(page), Some(names)) = (page, beside::names(rest)) else {
        return Ok(false);
    };
    // SAFETY: a call into a COM object of this thread.
    let deferral = unsafe { args.GetDeferral()? };
    let waiting = Waiting {
        args: args.clone(),
        deferral,
        makes: makes.clone(),
        kind,
    };
    let refused = ASKED.with_borrow_mut(|asked| asked.ask(waiting, page, names, host));
    if let Some(refused) = refused {
        refused.answer(None)?;
    }
    Ok(true)
}

fn is_drawing(rest: &str) -> bool {
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    path.to_ascii_lowercase().ends_with(".svg")
}

impl Asked {
    /// Has the file read. Gives the request back if that can't be done.
    fn ask(
        &mut self,
        waiting: Waiting,
        page: LocalPath,
        names: Vec<String>,
        host: HWND,
    ) -> Option<Waiting> {
        let (answers, _) = self.answers.get_or_insert_with(mpsc::channel);
        if self
            .reader
            .as_ref()
            .is_none_or(|reader| reader.page != page)
        {
            self.reader = Reader::start(page, answers.clone(), host);
        }
        let number = self.count;
        self.count += 1;
        let sent = self.reader.as_ref().is_some_and(|reader| {
            let sent = reader.wanted.send((number, names));
            sent.is_ok()
        });
        if !sent {
            return Some(waiting);
        }
        self.waiting.insert(number, waiting);
        None
    }

    fn next(&mut self) -> Option<(Waiting, Option<Vec<u8>>)> {
        let (_, answers) = self.answers.as_ref()?;
        loop {
            let read = answers.try_recv().ok()?;
            if let Some(waiting) = self.waiting.remove(&read.number) {
                return Some((waiting, read.bytes));
            }
        }
    }
}

impl Reader {
    fn start(page: LocalPath, answers: mpsc::Sender<Read>, host: HWND) -> Option<Self> {
        let (wanted, requests) = mpsc::channel::<(u64, Vec<String>)>();
        let (host, of) = (host.0 as isize, page.clone());
        let read = move || {
            let mut beside = Beside::new(&of);
            for (number, names) in requests {
                let bytes = beside.read(&names);
                if bytes.is_none() {
                    log::debug!("a page asked for a file in its folder that it can't have");
                }
                if answers.send(Read { number, bytes }).is_err() {
                    break;
                }
                // SAFETY: posting copies the message. A window that is gone makes it fail, and then nobody waits.
                unsafe { PostMessageW(Some(HWND(host as _)), READ, WPARAM(0), LPARAM(0)) }.ok();
            }
        };
        let thread = std::thread::Builder::new().name("bex-web-files".into());
        match thread.spawn(read) {
            Ok(_) => Some(Self { page, wanted }),
            Err(error) => {
                log::error!("no thread for the files of a page: {error}");
                None
            }
        }
    }
}

impl Waiting {
    fn answer(self, bytes: Option<Vec<u8>>) -> Result<()> {
        // SAFETY: calls into COM objects of this thread, with strings that live as long as the calls.
        unsafe {
            let body = bytes.and_then(|bytes| SHCreateMemStream(Some(&bytes)));
            let response = match body {
                Some(body) => {
                    let headers = format!("Content-Type: {}\r\nCache-Control: no-store", self.kind);
                    let headers = HSTRING::from(headers);
                    self.makes
                        .CreateWebResourceResponse(&body, 200, w!("OK"), &headers)
                }
                None => self
                    .makes
                    .CreateWebResourceResponse(None, 404, w!("Not Found"), w!("")),
            };
            let answered = response.and_then(|response| self.args.SetResponse(&response));
            // Whatever happened: the page would wait for ever.
            self.deferral.Complete()?;
            answered
        }
    }
}

/// Answers what has been read by now.
pub(super) fn answer() {
    // Not borrowed while the browser is called, which may ask for the next file.
    while let Some((waiting, bytes)) = ASKED.with_borrow_mut(Asked::next) {
        if let Err(error) = waiting.answer(bytes) {
            log::debug!("a file of a page was not taken: {error}");
        }
    }
}

/// Lets go of everything, while COM is still there.
pub(super) fn end() {
    drop(ASKED.take());
}
