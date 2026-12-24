//! Reading a file whose bytes only come past: from a 7z or a packed tar, and encrypted ones.
//!
//! The decoders of those hand their data to a function, and whoever reads a file wants to ask for it. So a thread
//! unpacks and waits until somebody takes what it has. Nothing is written to the disk on the way, the first bytes are
//! there as soon as they are unpacked, and dropping the reader ends the thread.

use std::{
    io::{self, Read},
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
    thread,
};

use bex_core::{
    error::{Error, Result},
    job::Cancel,
};
use crossbeam_channel::{Receiver, Sender, bounded};

use crate::error::{damaged, from_decoder, into_io};

/// How much is unpacked at a time. Three of them can exist at once.
const PART: u64 = 1 << 20;

/// An empty part is the end.
type Part = Result<Vec<u8>>;

struct Pipe {
    parts: Receiver<Part>,
    part: Vec<u8>,
    position: usize,
    /// Set when nobody reads any more.
    cancel: Cancel,
    end: Option<Result<()>>,
}

/// Starts `unpack` on a thread of its own. It has to call the function it gets with a reader of the file.
///
/// What goes wrong in the first megabyte, such as a missing password, is the result of this call.
pub(crate) fn start(
    range: Option<Range<u64>>,
    unpack: impl FnOnce(&Cancel, &mut dyn FnMut(&mut dyn Read) -> Result<()>) -> Result<()>
    + Send
    + 'static,
) -> Result<Box<dyn Read + Send>> {
    let (send, parts) = bounded(1);
    let cancel = Cancel::new();
    let mut pipe = Pipe {
        parts,
        part: Vec::new(),
        position: 0,
        cancel: cancel.clone(),
        end: None,
    };
    thread::Builder::new()
        .name("bex-archive-read".into())
        .spawn(move || {
            let mut each = |file: &mut dyn Read| send_all(file, range.clone(), &send, &cancel);
            let done = catch_unwind(AssertUnwindSafe(|| unpack(&cancel, &mut each)))
                .unwrap_or_else(|_| Err(damaged("the decoder failed")));
            let _ = send.send(done.map(|()| Vec::new()));
        })?;
    pipe.next()?;
    Ok(Box::new(pipe))
}

fn send_all(
    file: &mut dyn Read,
    range: Option<Range<u64>>,
    to: &Sender<Part>,
    cancel: &Cancel,
) -> Result<()> {
    let range = range.unwrap_or(0..u64::MAX);
    let mut skipped = 0;
    let mut scrap = Vec::new();
    while skipped < range.start {
        cancel.check()?;
        scrap.clear();
        let mut part = (&mut *file).take(PART.min(range.start - skipped));
        match part.read_to_end(&mut scrap).map_err(from_decoder)? {
            0 => return Ok(()),
            n => skipped += n as u64,
        }
    }
    let mut left = range.end.saturating_sub(range.start);
    while left > 0 {
        cancel.check()?;
        let mut part = Vec::new();
        (&mut *file)
            .take(PART.min(left))
            .read_to_end(&mut part)
            .map_err(from_decoder)?;
        if part.is_empty() {
            break;
        }
        left -= part.len() as u64;
        to.send(Ok(part)).map_err(|_| Error::cancelled())?;
    }
    Ok(())
}

impl Pipe {
    fn next(&mut self) -> Result<()> {
        if let Some(end) = &self.end {
            return end.clone();
        }
        self.position = 0;
        self.part = Vec::new();
        match self.parts.recv() {
            Ok(Ok(part)) if !part.is_empty() => {
                self.part = part;
                return Ok(());
            }
            Ok(end) => self.end = Some(end.map(|_| ())),
            // It says so when it ends, whatever happens.
            Err(_) => self.end = Some(Err(damaged("the decoder failed"))),
        }
        self.next()
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position == self.part.len() && !buf.is_empty() {
            self.next().map_err(into_io)?;
        }
        let n = buf.len().min(self.part.len() - self.position);
        buf[..n].copy_from_slice(&self.part[self.position..][..n]);
        self.position += n;
        Ok(n)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // It notices within a megabyte. Waiting for it would hold up whoever closes a preview.
        self.cancel.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::error::ErrorKind;
    use std::time::{Duration, Instant};

    fn read(size: u64, range: Option<Range<u64>>) -> Result<Vec<u8>> {
        let mut all = Vec::new();
        start(range, move |_, each| {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            each(&mut &data[..])
        })?
        .read_to_end(&mut all)?;
        Ok(all)
    }

    #[test]
    fn all_and_parts() {
        let size = PART * 2 + 77;
        let all: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        assert!(read(size, None).unwrap() == all);
        assert!(read(PART, None).unwrap() == all[..PART as usize]);
        assert!(read(0, None).unwrap().is_empty());
        for range in [
            0..5,
            PART - 1..PART + 1,
            size - 3..size + 9,
            size + 1..size + 2,
        ] {
            let end = size.min(range.end) as usize;
            let expected = &all[end.min(range.start as usize)..end];
            assert!(read(size, Some(range)).unwrap() == expected);
        }
    }

    #[test]
    fn errors_come_through() {
        let early = start(None, |_, _| Err(ErrorKind::Auth.into()))
            .err()
            .unwrap();
        assert_eq!(early.kind(), ErrorKind::Auth);
        let mut late = start(None, |_, each| {
            each(&mut io::repeat(1).take(PART + 1))?;
            Err(damaged("at the end"))
        })
        .unwrap();
        for _ in 0..2 {
            let e = Error::from(late.read_to_end(&mut Vec::new()).unwrap_err());
            assert!(crate::error::is_damaged(&e));
        }
        let panics = start(None, |_, _| panic!("this is a test")).err().unwrap();
        assert!(crate::error::is_damaged(&panics));
    }

    #[test]
    fn it_ends_when_nobody_reads() {
        let (send, ended) = bounded(1);
        let reader = start(None, move |_, each| {
            let done = each(&mut io::repeat(7));
            let _ = send.send(done.clone());
            done
        })
        .unwrap();
        drop(reader);
        let start = Instant::now();
        let done = ended.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(done.unwrap_err().is_cancelled() && start.elapsed() < Duration::from_secs(10));
    }
}
