//! Writing objects: small ones in one request, the others in parts.

use std::{
    io::{self, Write},
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

use bex_core::{
    backend::{Sink, WriteOpts},
    error::{Error, Result},
    job::Cancel,
    worker::Worker,
};
use crossbeam_channel::{Receiver, SendTimeoutError, Sender, bounded, unbounded};
use parking_lot::Mutex;

use crate::{
    client::{Call, Client, Making},
    names,
    problem::{Fault, Problem},
    wire::Stop,
};

/// S3 wants at least 5 MiB for every part but the last. More means fewer requests, less means less to send again after
/// a lost connection.
const PART: usize = 8 << 20;

/// S3 doesn't take more parts than this.
const MOST_PARTS: u64 = 10_000;

/// Parts on their way at the same time, if they are small. The server's distance limits what one connection carries.
const PARALLEL: usize = 4;

/// Memory for parts. With very large ones, fewer are sent at the same time.
const MEMORY: usize = 128 << 20;

/// An object being written. See [`Sink`].
pub(crate) struct Upload {
    client: Arc<Client>,
    bucket: Arc<str>,
    key: String,
    replace: bool,
    making: Making,
    size_hint: Option<u64>,
    stop: Stop,
    /// What was written and isn't on its way yet.
    buffer: Vec<u8>,
    written: u64,
    parts: Option<Parts>,
}

/// An upload in parts that the server knows about.
struct Parts {
    id: String,
    count: u32,
    jobs: Option<Sender<(u32, Vec<u8>)>>,
    waiting: Receiver<(u32, Vec<u8>)>,
    /// Buffers to be used again.
    spare: (Sender<Vec<u8>>, Receiver<Vec<u8>>),
    workers: Vec<JoinHandle<()>>,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    /// By number, from 1.
    etags: Mutex<Vec<String>>,
    /// The first thing that went wrong. Ends all the workers.
    fault: Mutex<Option<Fault>>,
    /// Set when nobody wants the parts any more.
    abandoned: Cancel,
}

/// The size of parts, so that all fit into the number S3 takes.
fn part_size(size_hint: Option<u64>, number: u32) -> usize {
    match size_hint {
        // With some room, for a file that grows while it is being read.
        Some(size) => {
            let least = size.div_ceil(MOST_PARTS - 500);
            (least.next_multiple_of(1 << 20) as usize).max(PART)
        }
        // Grows, because the end isn't in sight: up to 8 GB in parts of 8 MiB, up to 24 GB in parts of 16 MiB.
        None => PART << (number / 1000).min(9),
    }
}

impl Upload {
    pub fn new(client: Arc<Client>, bucket: Arc<str>, key: String, options: &WriteOpts) -> Self {
        let content_type = names::content_type(&key).to_owned();
        Self {
            client,
            bucket,
            key,
            replace: options.replace,
            making: Making {
                metadata: vec![("content-type".into(), content_type)],
                ..Making::default()
            },
            size_hint: options.size_hint,
            stop: Stop::here(),
            buffer: Vec::new(),
            written: 0,
            parts: None,
        }
    }

    /// The flag this was opened under and the one of this call.
    fn stop_now(&self) -> Stop {
        match Cancel::current() {
            Some(flag) => self.stop.and(&flag),
            None => self.stop.clone(),
        }
    }

    /// Fails if the key is taken and may not be replaced. The server checks that too at the end, if it is a modern one.
    fn check_free(&self, stop: &Stop) -> Result<(), Fault> {
        if self.replace {
            return Ok(());
        }
        match self
            .client
            .head(&Call::browse(stop), &self.bucket, &self.key)
        {
            Ok(_) => Err(Problem::AlreadyExists.into()),
            Err(fault) if fault.problem == Problem::NotFound => Ok(()),
            // May not read, but perhaps write. Then it is up to the server.
            Err(fault) if fault.problem == Problem::NoAccess => Ok(()),
            Err(fault) => Err(fault),
        }
    }

    /// Puts the buffer on its way as a part. Waits while enough others are.
    fn send_part(&mut self, stop: &Stop) -> Result<(), Fault> {
        if self.parts.is_none() {
            self.check_free(stop)?;
            stop.check()?;
            let id = self
                .client
                .create_upload(&self.bucket, &self.key, &self.making)?;
            let (jobs, waiting) = bounded(0);
            self.parts = Some(Parts {
                id,
                count: 0,
                jobs: Some(jobs),
                waiting,
                spare: unbounded(),
                workers: Vec::new(),
                shared: Arc::default(),
            });
        }
        let Some(parts) = &mut self.parts else {
            return Ok(());
        };
        let size = self.buffer.capacity().max(PART);
        let most = (MEMORY / size).clamp(1, PARALLEL);
        if parts.workers.len() < most && parts.spare.1.is_empty() {
            let worker = Work {
                client: self.client.clone(),
                bucket: self.bucket.clone(),
                key: self.key.clone(),
                id: parts.id.clone(),
                stop: self.stop.and(&parts.shared.abandoned),
                waiting: parts.waiting.clone(),
                spare: parts.spare.0.clone(),
                shared: parts.shared.clone(),
            };
            let thread = thread::Builder::new()
                .name("bex-s3-part".into())
                .spawn(move || worker.run());
            match thread {
                Ok(thread) => parts.workers.push(thread),
                Err(e) if parts.workers.is_empty() => {
                    let why = format!("can't start a thread: {e}");
                    return Err(Fault::new(Problem::Other, why));
                }
                Err(_) => {} // the others do it
            }
        }
        parts.count += 1;
        let next = parts.spare.1.try_recv().unwrap_or_default();
        let mut job = (parts.count, std::mem::replace(&mut self.buffer, next));
        let Some(jobs) = &parts.jobs else {
            return Ok(());
        };
        loop {
            stop.check()?;
            if let Some(fault) = &*parts.shared.fault.lock() {
                return Err(fault.clone());
            }
            match jobs.send_timeout(job, Duration::from_millis(50)) {
                Ok(()) => return Ok(()),
                Err(SendTimeoutError::Timeout(back)) => job = back,
                Err(SendTimeoutError::Disconnected(_)) => return Err(Problem::Cancelled.into()),
            }
        }
    }

    fn add(&mut self, mut data: &[u8]) -> Result<(), Fault> {
        let stop = self.stop_now();
        stop.check()?;
        while !data.is_empty() {
            let number = self.parts.as_ref().map_or(0, |parts| parts.count);
            let size = part_size(self.size_hint, number);
            if self.buffer.capacity() < size
                && self.buffer.len() + data.len() > self.buffer.capacity()
            {
                // Small files get what they need, larger ones the whole part at once.
                let hint = self.size_hint.map_or(usize::MAX, |hint| hint as usize);
                let want = if self.written == 0 {
                    hint.max(data.len())
                } else {
                    usize::MAX
                };
                self.buffer
                    .reserve_exact(want.min(size) - self.buffer.len());
            }
            let room = size.saturating_sub(self.buffer.len());
            if room == 0 {
                // Only now, when there is more: the last part must not be empty.
                self.send_part(&stop)?;
                continue;
            }
            let (now, later) = data.split_at(room.min(data.len()));
            self.buffer.extend_from_slice(now);
            self.written += now.len() as u64;
            data = later;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Fault> {
        let stop = self.stop_now();
        stop.check()?;
        if self.parts.is_none() {
            if !self.client.checks_conditions() {
                self.check_free(&stop)?;
            }
            let call = Call::transfer(&stop);
            let to = (&*self.bucket, self.key.as_str());
            return self
                .client
                .put(&call, to, &self.buffer, &self.making, !self.replace);
        }
        if !self.buffer.is_empty() {
            self.send_part(&stop)?;
        }
        let Some(parts) = &mut self.parts else {
            return Ok(());
        };
        parts.jobs = None; // the workers end when they have nothing left to do
        while parts.workers.iter().any(|worker| !worker.is_finished()) {
            stop.sleep(Duration::from_millis(2))?;
        }
        parts.join();
        if let Some(fault) = parts.shared.fault.lock().take() {
            return Err(fault);
        }
        let etags = std::mem::take(&mut *parts.shared.etags.lock());
        if etags.len() != parts.count as usize || etags.iter().any(String::is_empty) {
            return Err(Fault::new(Problem::NotS3, "a part has no ETag"));
        }
        stop.check()?;
        self.client.complete_upload(
            (&self.bucket, &self.key, &parts.id),
            &etags,
            self.written,
            !self.replace,
        )?;
        self.parts = None; // nothing to abort any more
        Ok(())
    }
}

impl Parts {
    fn join(&mut self) {
        self.workers.drain(..).for_each(|worker| {
            if worker.join().is_err() {
                let mut fault = self.shared.fault.lock();
                fault.get_or_insert_with(|| Fault::new(Problem::Other, "a worker crashed"));
            }
        });
    }
}

struct Work {
    client: Arc<Client>,
    bucket: Arc<str>,
    key: String,
    id: String,
    stop: Stop,
    waiting: Receiver<(u32, Vec<u8>)>,
    spare: Sender<Vec<u8>>,
    shared: Arc<Shared>,
}

impl Work {
    fn run(self) {
        let call = Call::transfer(&self.stop);
        for (number, mut part) in &self.waiting {
            if self.shared.fault.lock().is_some() {
                return;
            }
            let upload = (&*self.bucket, self.key.as_str(), self.id.as_str());
            match self.client.upload_part(&call, upload, number, &part) {
                Ok(etag) => {
                    let mut etags = self.shared.etags.lock();
                    let at = number as usize - 1;
                    if etags.len() <= at {
                        etags.resize(at + 1, String::new());
                    }
                    etags[at] = etag;
                }
                Err(fault) => {
                    self.shared.fault.lock().get_or_insert(fault);
                    self.shared.abandoned.cancel();
                    return;
                }
            }
            part.clear();
            _ = self.spare.send(part);
        }
    }
}

impl Write for Upload {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.add(data).map_err(Error::from)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for Upload {
    fn commit(mut self: Box<Self>) -> Result<()> {
        self.finish().map_err(Error::from)
    }
}

impl Drop for Upload {
    /// Leaves no parts on the server: they cost money, and no listing shows them.
    fn drop(&mut self) {
        let Some(mut parts) = self.parts.take() else {
            return;
        };
        parts.shared.abandoned.cancel();
        parts.jobs = None;
        parts.join();
        let left = Leftover {
            client: self.client.clone(),
            bucket: self.bucket.clone(),
            key: std::mem::take(&mut self.key),
            id: parts.id,
        };
        abandon(left);
    }
}

/// An upload that has to go.
pub(crate) struct Leftover {
    pub client: Arc<Client>,
    pub bucket: Arc<str>,
    pub key: String,
    pub id: String,
}

impl Leftover {
    fn remove(&self, call: &Call) -> Result<(), Fault> {
        let upload = (&*self.bucket, self.key.as_str(), self.id.as_str());
        let mut gone = Ok(());
        for _ in 0..3 {
            self.client.abort_upload(call, upload)?;
            // A part that was still arriving can survive: Amazon says to look and to do it again.
            gone = match self.client.upload_exists(call, upload) {
                Ok(false) => return Ok(()),
                Ok(true) => Err(Fault::new(Problem::Other, "the upload is still there")),
                // It may not list parts, or can't. There is no more to be learned.
                Err(fault) if fault.status != 0 => return Ok(()),
                Err(fault) => Err(fault),
            };
        }
        gone
    }
}

/// Aborts an upload now. If the server can't be reached, nobody has to wait for it: it is tried again later.
pub(crate) fn abandon(left: Leftover) {
    if let Err(fault) = left.remove(&Call::hurry()) {
        let error = Error::from(fault);
        log::warn!(
            "can't abort the upload to {}: {error}. Trying again later.",
            left.key
        );
        let worker = left.client.cleaner().clone();
        retry(worker, left, &[1, 5, 30, 120, 600]);
    }
}

fn retry(worker: Worker, left: Leftover, pauses: &'static [u64]) {
    let Some((pause, more)) = pauses.split_first() else {
        log::error!(
            "the upload to {} stays on the server with the parts it has: {}",
            left.key,
            left.id
        );
        return;
    };
    let again = worker.clone();
    worker.post_after(Duration::from_secs(*pause), move || {
        match left.remove(&Call::settle()) {
            Ok(()) => log::info!("aborted the upload to {}", left.key),
            Err(_) => retry(again, left, more),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_of_parts() {
        let count = |size: u64| size.div_ceil(part_size(Some(size), 0) as u64);
        assert_eq!(part_size(Some(0), 0), PART);
        assert_eq!(part_size(Some(50 << 30), 0), PART);
        for size in [80 << 30, 1 << 40, 5 << 40] {
            assert!(count(size) <= MOST_PARTS, "{size}");
            assert!(part_size(Some(size), 0) as u64 <= 5 << 30);
        }
        let total: u64 = (0..MOST_PARTS as u32)
            .map(|n| part_size(None, n) as u64)
            .sum();
        assert!(total > 5 << 40);
    }
}
