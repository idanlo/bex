//! Reading objects: one stream to begin with, several parts at once when somebody reads on.

use std::{
    collections::HashMap,
    io::{self, Read},
    ops::Range,
    sync::Arc,
    thread,
    time::Duration,
};

use bex_core::{error::Error, job::Cancel};
use parking_lot::{Condvar, Mutex};

use crate::{
    client::{Call, Client, Stream, bare},
    problem::{Fault, Problem, Result},
    transit::OnWay,
    wire::Stop,
};

/// What the first request asks for. Enough for any preview, and for most files as a whole.
const FIRST: u64 = 16 << 20;

/// Whoever has read this much wants all of it and not just a look. Then the parts ahead are fetched.
const EAGER_AFTER: u64 = 8 << 20;

/// What each request after the first asks for.
const PART: u64 = 8 << 20;

/// Parts that are on their way or waiting to be read, at most.
const PARALLEL: u64 = 4;

/// Connections lost in a row, without a single byte in between, until it is given up.
const TRIES: u32 = 6;

struct Source {
    client: Arc<Client>,
    bucket: Arc<str>,
    key: String,
    /// The object that was opened, and no other one that took its place.
    etag: Option<String>,
}

/// The bytes from `at` to `end`. Asks again from where it was when the connection is lost.
struct Body {
    at: u64,
    end: u64,
    stream: Option<Stream>,
    failures: u32,
}

/// What an answer says about the object.
struct Found {
    etag: Option<String>,
    size: u64,
    /// The server doesn't know about ranges and sends everything.
    is_all: bool,
}

impl Body {
    fn new(at: u64, end: u64) -> Self {
        Self {
            at,
            end,
            stream: None,
            failures: 0,
        }
    }

    fn open(&mut self, source: &Source, call: &Call) -> Result<Found> {
        let stop = &call.stop;
        let answer = source.client.get(
            call,
            &source.bucket,
            &source.key,
            (self.at, Some(self.end)),
            source.etag.as_deref(),
        )?;
        let is_all = answer.status == 200;
        // `bytes 0-99/1234`. The last number can be missing.
        let total = answer
            .header("content-range")
            .and_then(|range| range.rsplit_once('/')?.1.parse().ok());
        let length = answer
            .header("content-length")
            .and_then(|length| length.parse::<u64>().ok());
        let size = if is_all {
            length
        } else {
            total.or_else(|| length.map(|length| self.at + length))
        };
        let found = Found {
            etag: answer.header("etag").map(str::to_owned),
            size: size.ok_or_else(|| Fault::new(Problem::NotS3, "the object has no size"))?,
            is_all,
        };
        let mut stream = answer.stream();
        if is_all {
            let mut buffer = vec![0; 64 << 10];
            let mut skip = self.at.min(found.size);
            while skip > 0 {
                let most = skip.min(buffer.len() as u64) as usize;
                match stream.read(&mut buffer[..most], stop)? {
                    0 => return Err(cut_short()),
                    got => skip -= got as u64,
                }
            }
        }
        self.stream = Some(stream);
        Ok(found)
    }

    fn read(&mut self, source: &Source, buffer: &mut [u8], stop: &Stop) -> Result<usize> {
        let most = buffer.len().min((self.end - self.at) as usize);
        if most == 0 {
            return Ok(0);
        }
        loop {
            let result = match &mut self.stream {
                None => self.open(source, &Call::transfer(stop)).map(|_| None),
                Some(stream) => match stream.read(&mut buffer[..most], stop) {
                    Ok(0) => Err(cut_short()),
                    result => result.map(Some),
                },
            };
            match result {
                Ok(None) => {}
                Ok(Some(got)) => {
                    self.at += got as u64;
                    self.failures = 0;
                    if self.at == self.end {
                        self.stream = None; // gives the connection back
                    }
                    return Ok(got);
                }
                Err(fault) => {
                    let can_go_on = matches!(
                        fault.problem,
                        Problem::Disconnected | Problem::NoAnswer | Problem::ServerError
                    );
                    self.stream = None;
                    self.failures += 1;
                    if !can_go_on || self.failures > TRIES {
                        return Err(fault);
                    }
                    log::debug!("{}: goes on at {} after {fault:?}", source.key, self.at);
                    stop.sleep(Duration::from_millis(100 << self.failures))?;
                }
            }
        }
    }
}

fn cut_short() -> Fault {
    Fault::new(Problem::Disconnected, "the answer ends too early")
}

/// The content of an object, or a part of it.
pub(crate) struct Download {
    source: Arc<Source>,
    stop: Stop,
    first: Body,
    start: u64,
    /// The next byte to give out.
    at: u64,
    end: u64,
    ahead: Option<Ahead>,
    /// What was fetched ahead and isn't given out yet.
    way: Arc<OnWay>,
    part: Vec<u8>,
    in_part: usize,
}

impl Download {
    /// Waits for the beginning of the answer, so that an error comes here and not with the first read. `version` is the
    /// ETag that the object must have.
    pub fn open(
        client: Arc<Client>,
        bucket: Arc<str>,
        key: String,
        version: Option<&str>,
        range: Option<Range<u64>>,
    ) -> Result<Self> {
        let stop = Stop::here();
        let Range { start, end } = range.unwrap_or(0..u64::MAX);
        let mut source = Source {
            client,
            bucket,
            key,
            etag: version.map(|version| format!("\"{version}\"")),
        };
        // An empty range is asked for one byte: that tells whether the object is there.
        let wanted = end.max(start.saturating_add(1));
        let mut first = Body::new(start, wanted.min(start.saturating_add(FIRST)));
        let size = match first.open(&source, &Call::start(&stop)) {
            Ok(found) => {
                let now = found.etag.as_deref().map(bare);
                if version.is_some() && now.is_some() && now != version {
                    // A server that doesn't know the condition.
                    return Err(Fault::new(Problem::Changed, "another version is there"));
                }
                source.etag = found.etag.or(source.etag);
                if found.is_all {
                    first.end = wanted;
                }
                found.size
            }
            Err(fault) if fault.status == 416 => start, // the object ends before this
            Err(fault) => return Err(fault),
        };
        let end = end.min(size).max(start);
        first.end = first.end.min(end);
        if start == end {
            first.stream = None;
        }
        Ok(Self {
            source: Arc::new(source),
            stop,
            first,
            start,
            at: start,
            end,
            ahead: None,
            way: OnWay::here(),
            part: Vec::new(),
            in_part: 0,
        })
    }

    fn next(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let stop = match Cancel::current() {
            Some(flag) => self.stop.and(&flag),
            None => self.stop.clone(),
        };
        stop.check()?;
        if buffer.is_empty() || self.at == self.end {
            return Ok(0);
        }
        if self.ahead.is_none()
            && self.first.end < self.end
            && self.at - self.start >= EAGER_AFTER.min(self.first.end - self.start)
        {
            let rest = self.first.end..self.end;
            self.ahead = Ahead::start(&self.source, &self.stop, &self.way, rest);
            if self.ahead.is_none() {
                self.first.end = self.end; // without threads it goes on as one stream
                self.first.stream = None;
            }
        }
        let got = if self.at < self.first.end {
            self.first.read(&self.source, buffer, &stop)?
        } else if let Some(ahead) = &self.ahead {
            if self.in_part == self.part.len() {
                self.part = ahead.take(self.at, std::mem::take(&mut self.part), &stop)?;
                self.in_part = 0;
            }
            let left = &self.part[self.in_part..];
            let got = left.len().min(buffer.len());
            buffer[..got].copy_from_slice(&left[..got]);
            self.in_part += got;
            self.way.take(got);
            got
        } else {
            0
        };
        self.at += got as u64;
        Ok(got)
    }
}

impl Read for Download {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.next(buffer)
            .map_err(|fault| io::Error::from(Error::from(fault)))
    }
}

/// Fetches parts before they are asked for. Dropping it stops that.
struct Ahead(Arc<Shared>);

struct Shared {
    source: Arc<Source>,
    way: Arc<OnWay>,
    /// Those of the reader, and `abandoned`.
    stop: Stop,
    abandoned: Cancel,
    range: Range<u64>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// The part that is fetched next.
    next: u64,
    /// The part that is read next.
    wanted: u64,
    done: HashMap<u64, Result<Vec<u8>>>,
    spare: Vec<Vec<u8>>,
}

impl Ahead {
    /// `None` if there can be no threads.
    fn start(
        source: &Arc<Source>,
        stop: &Stop,
        way: &Arc<OnWay>,
        range: Range<u64>,
    ) -> Option<Self> {
        let parts = (range.end - range.start).div_ceil(PART);
        let abandoned = Cancel::new();
        let shared = Arc::new(Shared {
            source: source.clone(),
            way: way.clone(),
            stop: stop.and(&abandoned),
            abandoned,
            range,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        let mut started = 0;
        for _ in 0..parts.min(PARALLEL) {
            let shared = shared.clone();
            let thread = thread::Builder::new().name("bex-s3-ahead".into());
            started += thread.spawn(move || shared.run()).is_ok() as u32;
        }
        (started > 0).then_some(Self(shared))
    }

    /// The part that begins at `at`, when it is there. `used` is a buffer for a later one.
    fn take(&self, at: u64, used: Vec<u8>, stop: &Stop) -> Result<Vec<u8>> {
        let shared = &*self.0;
        let part = (at - shared.range.start) / PART;
        let mut state = shared.state.lock();
        if used.capacity() > 0 {
            state.spare.push(used);
        }
        state.wanted = part;
        shared.changed.notify_all();
        loop {
            stop.check()?;
            match state.done.remove(&part) {
                Some(Ok(bytes)) => {
                    state.wanted = part + 1;
                    shared.changed.notify_all();
                    return Ok(bytes);
                }
                Some(Err(fault)) => {
                    state.done.insert(part, Err(fault.clone()));
                    return Err(fault);
                }
                None => {
                    let step = Duration::from_millis(50);
                    shared.changed.wait_for(&mut state, step);
                }
            }
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.0.abandoned.cancel();
        let _state = self.0.state.lock(); // nobody is between looking at the flag and waiting
        self.0.changed.notify_all();
    }
}

impl Shared {
    fn run(&self) {
        loop {
            let (part, mut bytes) = {
                let mut state = self.state.lock();
                loop {
                    if self.stop.is_set() || self.range.start + state.next * PART >= self.range.end
                    {
                        return;
                    }
                    if state.next < state.wanted + PARALLEL {
                        break;
                    }
                    self.changed.wait(&mut state);
                }
                state.next += 1;
                (state.next - 1, state.spare.pop().unwrap_or_default())
            };
            let result = self.fetch(part, &mut bytes).map(|()| bytes);
            let failed = result.is_err();
            self.state.lock().done.insert(part, result);
            self.changed.notify_all();
            if failed {
                return;
            }
        }
    }

    fn fetch(&self, part: u64, bytes: &mut Vec<u8>) -> Result<()> {
        let start = self.range.start + part * PART;
        let end = (start + PART).min(self.range.end);
        bytes.resize((end - start) as usize, 0);
        let mut body = Body::new(start, end);
        let mut at = 0;
        while at < bytes.len() {
            let got = body
                .read(&self.source, &mut bytes[at..], &self.stop)
                .inspect_err(|_| self.way.take(at))?;
            at += got;
            self.way.add(got);
        }
        Ok(())
    }
}
