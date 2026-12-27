//! The system's PDF renderer, in a process of its own.
//!
//! `Windows.Data.Pdf` can't be stopped or limited: a file of 14 MB took 3.1 GB within a second, cancelling it changed
//! nothing, and it kept a processor busy until the process ended. And on PCs with Intel graphics a process that has
//! used it may never end (see [`end`]). So Bex starts itself once more with [`FLAG`], under a limit on memory, and
//! ends that process when it takes too long, when nobody wants its page any more, or with Bex. It ends by itself when
//! it had nothing to do for a few seconds, and the next page starts another.
//!
//! The two talk through its standard input and output, in messages of a length, a kind and the rest. The process
//! doesn't open the file: it asks for the bytes, which so come from wherever Bex reads them.

use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::{
        io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::worker::IDLE;
use parking_lot::Mutex;
use windows::Win32::{
    Foundation::HANDLE,
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Threading::{CREATE_NO_WINDOW, GetCurrentProcess, TerminateProcess},
    },
};

use super::{render::PATIENCE, win};
use crate::api::{Bitmap, ByteSource, Cancel, Fail, Part, Reach};

/// The argument that makes a process of Bex the helper.
///
/// After an update (`bex-update`) a Bex that still runs starts the new `bex.exe` with it, since that has the name now. So a
/// change to what the two say to each other needs another argument, and the process has to end for this one.
const FLAG: &str = "--pdf-helper";
/// What the process may hold. A page of a real file took up to 350 MB, and Windows doesn't say how much it needs.
const MEMORY: usize = 1 << 30;
/// How much of the file is sent at a time.
const PIECE: usize = 1 << 20;
/// Longer than any message there is, the largest being a page of 65,535 pixels squared that no computer draws.
const LONGEST: u32 = 1 << 30;

/// Whether [`serve_if_asked`] was called, so that starting this program again gives a helper and not a second Bex.
static READY: AtomicBool = AtomicBool::new(false);
/// What the last helper learned about how large the system draws, for the next one. See [`win::scale`].
static SCALE: AtomicU32 = AtomicU32::new(1f32.to_bits());

/// Messages to the helper.
const OPEN: u8 = 1;
const DRAW: u8 = 2;
const DATA: u8 = 3;
/// Messages from it.
const READ: u8 = 11;
const OPENED: u8 = 12;
const DRAWN: u8 = 13;
const FAILED: u8 = 14;

type Message = (u8, Vec<u8>);

fn send(to: &mut impl Write, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
    let len = parts.iter().map(|part| part.len()).sum::<usize>();
    let len = u32::try_from(len).map_err(io::Error::other)?;
    let mut head = [0; 5];
    head[..4].copy_from_slice(&len.to_le_bytes());
    head[4] = kind;
    to.write_all(&head)?;
    parts.iter().try_for_each(|part| to.write_all(part))?;
    to.flush()
}

fn receive(from: &mut impl Read) -> io::Result<Message> {
    let mut head = [0; 5];
    from.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    if len > LONGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut rest = Vec::with_capacity(len as usize);
    from.take(len.into()).read_to_end(&mut rest)?;
    if rest.len() < len as usize {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok((head[4], rest))
}

/// Takes numbers off the front of a message. What is missing reads as 0.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let Some((first, rest)) = self.0.split_first_chunk() else {
            self.0 = &[];
            return [0; N];
        };
        self.0 = rest;
        *first
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take())
    }

    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take())
    }
}

// ---------------------------------------------------------------------------------------------------- Bex's side

/// A PDF that the helper draws.
pub struct System {
    source: Arc<dyn ByteSource>,
    password: Option<Box<str>>,
    sizes: Box<[(f32, f32)]>,
    helper: Mutex<Option<Helper>>,
}

impl System {
    pub fn open(
        source: Arc<dyn ByteSource>,
        password: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Self, Fail> {
        let mut helper = Helper::start()?;
        let sizes = helper.open(&*source, password, cancel)?;
        Ok(Self {
            source,
            password: password.map(Box::from),
            sizes,
            helper: Mutex::new(Some(helper)),
        })
    }

    /// The size of every page in points.
    pub fn sizes(&self) -> Box<[(f32, f32)]> {
        self.sizes.clone()
    }

    /// Draws a part of a page in exactly the size asked for.
    pub fn render(&self, page: usize, part: Part, cancel: &Cancel) -> Result<Bitmap, Fail> {
        let mut slot = loop {
            if cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            if let Some(slot) = self.helper.try_lock_for(Duration::from_millis(10)) {
                break slot;
            }
        };
        if let Some(mut helper) = slot.take() {
            match helper.draw(&*self.source, page, part, cancel) {
                // It ended because it had nothing to do.
                Err(End::Gone) => {}
                result => return keep(&mut slot, helper, result),
            }
        }
        let mut helper = Helper::start()?;
        helper.open(&*self.source, self.password.as_deref(), cancel)?;
        let result = helper.draw(&*self.source, page, part, cancel);
        keep(&mut slot, helper, result)
    }
}

/// Leaves the helper for the next page if it is still of use, and ends it otherwise.
fn keep(
    slot: &mut Option<Helper>,
    helper: Helper,
    result: Result<Bitmap, End>,
) -> Result<Bitmap, Fail> {
    if !matches!(result, Err(End::Gone | End::Useless(_))) {
        *slot = Some(helper);
    }
    Ok(result?)
}

/// Why there is no answer, or not the one asked for.
enum End {
    /// The process has ended.
    Gone,
    /// It is busy with something nobody wants, or full.
    Useless(Fail),
    /// It said so, and waits for more.
    Failed(Fail),
}

impl From<End> for Fail {
    fn from(end: End) -> Self {
        match end {
            End::Gone => Fail::Damaged,
            End::Useless(fail) | End::Failed(fail) => fail,
        }
    }
}

struct Helper {
    process: Child,
    input: ChildStdin,
    messages: Receiver<Message>,
    /// The limit on its memory. When Bex ends in whatever way, Windows closes this and ends the process.
    _job: OwnedHandle,
}

impl Drop for Helper {
    fn drop(&mut self) {
        // It fails when the process has ended by itself, which is as good.
        _ = self.process.kill();
    }
}

impl Helper {
    fn start() -> Result<Self, Fail> {
        if !READY.load(Relaxed) {
            log::error!(
                "pdf: this program doesn't call serve_if_asked, so the system's renderer is not used"
            );
            return Err(Fail::Unsupported);
        }
        let job = limits().map_err(io::Error::other)?;
        let mut process = Command::new(std::env::current_exe()?)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Graphics drivers write there.
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
        // SAFETY: both handles are open. The process does nothing before the first message, so nothing escapes.
        let limited = unsafe {
            AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(process.as_raw_handle()))
        };
        let (Some(input), Some(mut output), Ok(())) =
            (process.stdin.take(), process.stdout.take(), limited)
        else {
            _ = process.kill();
            return Err(Fail::Io(io::Error::other("the helper can't be limited")));
        };
        let (forward, messages) = channel();
        // Reading a pipe can't be cancelled. This ends with the process.
        thread::Builder::new()
            .name("bex-pdf-pipe".into())
            .spawn(move || {
                while let Ok(message) = receive(&mut output) {
                    if forward.send(message).is_err() {
                        return;
                    }
                }
            })
            .inspect_err(|_| _ = process.kill())?;
        Ok(Self {
            process,
            input,
            messages,
            _job: job,
        })
    }

    fn open(
        &mut self,
        source: &dyn ByteSource,
        password: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Box<[(f32, f32)]>, Fail> {
        let head = [
            source.len().to_le_bytes(),
            u64::from(SCALE.load(Relaxed)).to_le_bytes(),
        ];
        let password = password.map(|password| [b"1", password.as_bytes()].concat());
        let parts = [head.as_flattened(), password.as_deref().unwrap_or_default()];
        let sizes = self.ask(OPEN, &parts, OPENED, source, cancel)?;
        Ok(sizes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|size| {
                let mut size = Fields(size);
                (f32::from_bits(size.u32()), f32::from_bits(size.u32()))
            })
            .collect())
    }

    fn draw(
        &mut self,
        source: &dyn ByteSource,
        page: usize,
        part: Part,
        cancel: &Cancel,
    ) -> Result<Bitmap, End> {
        let numbers = [
            page as u32,
            part.full.0,
            part.full.1,
            part.at.0,
            part.at.1,
            part.size.0.into(),
            part.size.1.into(),
        ];
        let request = numbers.map(u32::to_le_bytes);
        let mut pixels = self.ask(DRAW, &[request.as_flattened()], DRAWN, source, cancel)?;
        // The numbers come last, so that the pixels stay where they are.
        let numbers = pixels.split_off(pixels.len().saturating_sub(12));
        let mut numbers = Fields(&numbers);
        let (width, height) = (numbers.u32(), numbers.u32());
        SCALE.store(numbers.u32(), Relaxed);
        Bitmap::from_bgra(width, height, pixels).ok_or(End::Failed(Fail::Damaged))
    }

    /// Sends a request and gives it what it reads of the file until the answer comes.
    fn ask(
        &mut self,
        kind: u8,
        parts: &[&[u8]],
        expected: u8,
        source: &dyn ByteSource,
        cancel: &Cancel,
    ) -> Result<Vec<u8>, End> {
        let start = Instant::now();
        send(&mut self.input, kind, parts).map_err(|_| End::Gone)?;
        loop {
            if cancel.is_cancelled() {
                return Err(End::Useless(Fail::Cancelled));
            }
            if start.elapsed() > PATIENCE {
                return Err(End::Useless(Fail::Blocked("time")));
            }
            let (kind, message) = match self.messages.recv_timeout(Duration::from_millis(10)) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(End::Gone),
            };
            let mut fields = Fields(&message);
            match kind {
                READ => {
                    let (offset, len) = (fields.u64(), fields.u32() as usize);
                    let mut bytes = vec![0; len.min(PIECE)];
                    let read = source.read_at(offset, &mut bytes, cancel);
                    let bytes = read.as_ref().map(|n| &bytes[..*n]).unwrap_or_default();
                    let status: &[u8] = if read.is_ok() { b"1" } else { b"" };
                    send(&mut self.input, DATA, &[status, bytes]).map_err(|_| End::Gone)?;
                }
                FAILED => return Err(failure(&message)),
                kind if kind == expected => return Ok(message),
                _ => return Err(End::Gone),
            }
        }
    }
}

/// A job whose processes hold no more than [`MEMORY`] and end with it.
fn limits() -> windows_core::Result<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        ProcessMemoryLimit: MEMORY,
        ..Default::default()
    };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        // No window that says it has stopped working.
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    // SAFETY: the new handle has no other owner, and the structure is the one that goes with the name.
    unsafe {
        let job = OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0);
        SetInformationJobObject(
            HANDLE(job.as_raw_handle()),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
        Ok(job)
    }
}

// ----------------------------------------------------------------------------------------------- the helper's side

/// Makes this process the PDF helper if Bex started it as that, and then doesn't return. Every program that shows
/// PDFs calls this at the start of `main`, before it opens a window or a file; otherwise the system's renderer is not
/// used.
pub fn serve_if_asked() {
    if std::env::args_os().nth(1).is_some_and(|it| it == FLAG) {
        _ = serve();
        end();
    }
    READY.store(true, Relaxed);
}

/// Ends the process at once.
///
/// The system's PDF code lets go of its graphics device when its library is unloaded at the very end, when the
/// threads of the graphics driver are gone already. Intel's driver then waits for them for ever and keeps a processor
/// busy, and the process can't even be killed (found by rustyfiles on an Iris Xe). This way nothing is unloaded.
fn end() -> ! {
    // SAFETY: no requirements. Windows takes back what the process has.
    _ = unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    std::process::abort()
}

/// Bex, as the helper sees it.
struct Link {
    output: Mutex<File>,
    /// Held for a whole question and its answer.
    data: Mutex<Receiver<Vec<u8>>>,
}

/// Does what Bex asks, until there was nothing to do for a while.
fn serve() -> io::Result<()> {
    let mut input = File::from(io::stdin().as_handle().try_clone_to_owned()?);
    let output = File::from(io::stdout().as_handle().try_clone_to_owned()?);
    let (requests, next) = channel();
    let (data, answers): (Sender<Vec<u8>>, _) = channel();
    let link = Arc::new(Link {
        output: Mutex::new(output),
        data: Mutex::new(answers),
    });
    thread::Builder::new().spawn(move || {
        while let Ok((kind, message)) = receive(&mut input) {
            _ = match kind {
                DATA => data.send(message).map_err(drop),
                kind => requests.send((kind, message)).map_err(drop),
            };
        }
        // Bex has ended, or nobody wants this any more.
        end();
    })?;
    let mut doc = None;
    while let Ok((kind, message)) = next.recv_timeout(IDLE) {
        let result = match (kind, &doc) {
            (OPEN, _) => open(&message, &link).map(|opened| {
                let sizes = opened.sizes();
                doc = Some(opened);
                let sizes = sizes.iter().flat_map(|size| [size.0, size.1]);
                (OPENED, sizes.flat_map(f32::to_le_bytes).collect::<Vec<_>>())
            }),
            (DRAW, Some(doc)) => draw(&message, doc).map(|pixels| (DRAWN, pixels)),
            _ => Err(Fail::Unsupported),
        };
        let (kind, message) = result.unwrap_or_else(|fail| (FAILED, explain(&fail)));
        send(&mut *link.output.lock(), kind, &[&message])?;
    }
    Ok(())
}

fn open(message: &[u8], link: &Arc<Link>) -> Result<win::Document, Fail> {
    let mut fields = Fields(message);
    let len = fields.u64();
    win::set_scale(f32::from_bits(fields.u64() as u32));
    let password = fields.0.get(1..).map(String::from_utf8_lossy);
    let source = Arc::new(Remote {
        len,
        link: link.clone(),
    });
    win::Document::open(source, password.as_deref(), &Cancel::new())
}

fn draw(message: &[u8], doc: &win::Document) -> Result<Vec<u8>, Fail> {
    let mut fields = Fields(message);
    let mut next = || fields.u32();
    let page = next() as usize;
    let part = Part {
        full: (next(), next()),
        at: (next(), next()),
        size: (next() as u16, next() as u16),
    };
    let bitmap = doc.render(page, part, &Cancel::new())?;
    let numbers = [bitmap.width(), bitmap.height(), win::scale().to_bits()];
    let mut pixels = Vec::with_capacity(bitmap.bytes().len() + 12);
    pixels.extend_from_slice(bitmap.bytes());
    pixels.extend_from_slice(numbers.map(u32::to_le_bytes).as_flattened());
    Ok(pixels)
}

/// The file, which Bex reads.
struct Remote {
    len: u64,
    link: Arc<Link>,
}

impl ByteSource for Remote {
    fn len(&self) -> u64 {
        self.len
    }

    fn local_path(&self) -> Option<&std::path::Path> {
        None
    }

    fn read_at(&self, offset: u64, buf: &mut [u8], cancel: &Cancel) -> io::Result<usize> {
        let len = buf.len().min(PIECE);
        if offset >= self.len || len == 0 {
            return Ok(0);
        }
        let data = self.link.data.lock();
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let request: [&[u8]; 2] = [&offset.to_le_bytes(), &(len as u32).to_le_bytes()];
        send(&mut *self.link.output.lock(), READ, &request)?;
        let answer = data.recv().map_err(io::Error::other)?;
        let Some((_, bytes)) = answer.split_first() else {
            return Err(io::Error::other("the file can't be read"));
        };
        let n = bytes.len().min(len);
        buf[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn reach(&self) -> Reach {
        Reach::Local
    }
}

/// What went wrong, as a message.
fn explain(fail: &Fail) -> Vec<u8> {
    let kind = match fail {
        Fail::Encrypted => b'e',
        Fail::Damaged => b'd',
        Fail::Blocked("limit") => b'l',
        Fail::Blocked(_) => b't',
        _ => b'?',
    };
    [&[kind], fail.to_string().as_bytes()].concat()
}

fn failure(message: &[u8]) -> End {
    let (kind, text) = message.split_first().unwrap_or((&b'd', &[]));
    match kind {
        b'e' => End::Failed(Fail::Encrypted),
        b'd' => End::Failed(Fail::Damaged),
        b'l' => End::Useless(Fail::Blocked("limit")),
        b't' => End::Useless(Fail::Blocked("time")),
        _ => End::Failed(Fail::Io(io::Error::other(
            String::from_utf8_lossy(text).into_owned(),
        ))),
    }
}
