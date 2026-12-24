//! An upload in parts, from its beginning to its end. Either all of it becomes an object, or nothing stays behind.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::error::Error;
use crossbeam_channel::bounded;
use parking_lot::{Condvar, Mutex};

use crate::{
    client::{Call, Client, Making},
    problem::{Fault, Problem, Result},
    wire::{Stop, see_through},
};

/// How long somebody who cancels waits for the parts to be removed. Enough for a server nearby. The others, and those
/// that don't answer any more, are dealt with in the background.
const REMOVED_WITHIN: Duration = Duration::from_millis(500);

/// An upload in parts that the server knows about. Dropping it removes it from there: parts cost money, and no listing
/// shows them.
pub(crate) struct Multipart {
    started: Arc<Started>,
    /// There is nothing to remove any more.
    done: bool,
}

/// What it takes to send a part.
pub(crate) struct Started {
    pub client: Arc<Client>,
    pub bucket: Arc<str>,
    pub key: String,
    pub id: String,
}

impl Started {
    pub fn names(&self) -> (&str, &str, &str) {
        (&self.bucket, &self.key, &self.id)
    }
}

impl Multipart {
    /// Begins one. When a flag is set meanwhile, this returns at once, and the upload is removed as soon as its id is
    /// known.
    pub fn begin(
        client: &Arc<Client>,
        bucket: &Arc<str>,
        key: &str,
        making: &Making,
        stop: &Stop,
    ) -> Result<Self> {
        let busy = client.pending().begin();
        let (client, bucket, key) = (client.clone(), bucket.clone(), key.to_owned());
        let making = making.clone();
        let work = move || {
            let id = client.create_upload(&bucket, &key, &making)?;
            Ok(Self {
                started: Arc::new(Started {
                    client,
                    bucket,
                    key,
                    id,
                }),
                done: false,
            })
        };
        see_through(stop, work, move |late| {
            drop(late);
            drop(busy);
        })
    }

    pub fn started(&self) -> &Arc<Started> {
        &self.started
    }

    /// Makes the object. `only_new` refuses with [`Problem::AlreadyExists`] if the key is taken. If it fails, the parts
    /// are removed.
    ///
    /// When a flag is set, this returns at once. The server may be done by then or go on: so the object can still appear,
    /// complete. It is not deleted again, because by then somebody else's could be there.
    pub fn complete(self, etags: Vec<String>, only_new: bool, stop: &Stop) -> Result<()> {
        stop.check()?;
        let busy = self.started.client.pending().begin();
        let started = self.started.clone();
        let work = move || {
            let mut upload = self;
            let started = &upload.started;
            let result = started
                .client
                .complete_upload(started.names(), &etags, only_new);
            upload.done = result.is_ok();
            result
        };
        see_through(stop, work, move |late| {
            if late.is_ok() {
                log::info!("{} was there before it could be cancelled", started.key);
            }
            drop(busy);
        })
    }
}

impl Drop for Multipart {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let started = self.started.clone();
        let client = started.client.clone();
        let busy = client.pending().begin();
        let (sender, receiver) = bounded(1);
        let is_running = client.cleaner().post(move || {
            remove_or_retry(started, &Call::hurry(), busy, PAUSES);
            _ = sender.send(());
        });
        if is_running {
            _ = receiver.recv_timeout(REMOVED_WITHIN);
        }
    }
}

/// Seconds until it is tried again, if the server can't be reached.
const PAUSES: &[u64] = &[1, 5, 30, 120, 600];

fn remove_or_retry(started: Arc<Started>, call: &Call, busy: Busy, pauses: &'static [u64]) {
    let Err(fault) = remove(&started, call) else {
        log::debug!("removed the parts of {}", started.key);
        drop(busy); // nobody has to wait any longer
        return;
    };
    let (key, id, error) = (&started.key, &started.id, Error::from(fault));
    let Some((pause, more)) = pauses.split_first() else {
        log::error!("the upload to {key} stays on the server with the parts it has: {id}, {error}");
        return;
    };
    log::warn!("can't remove the parts of {key}: {error}. Trying again in {pause} s.");
    let worker = started.client.cleaner().clone();
    worker.post_after(Duration::from_secs(*pause), move || {
        remove_or_retry(started, &Call::settle(&Stop::default()), busy, more);
    });
}

fn remove(started: &Started, call: &Call) -> Result<()> {
    let mut gone = Ok(());
    for _ in 0..3 {
        started.client.abort_upload(call, started.names())?;
        // A part that was still arriving can survive: Amazon says to look and to do it again.
        gone = match started.client.upload_exists(call, started.names()) {
            Ok(false) => return Ok(()),
            Ok(true) => Err(Fault::new(Problem::Other, "the upload is still there")),
            // It may not list parts, or can't. There is no more to be learned.
            Err(fault) if fault.status != 0 => return Ok(()),
            Err(fault) => Err(fault),
        };
    }
    gone
}

/// Counts what goes on in the background, so that a program doesn't end in the middle of it.
#[derive(Default)]
pub(crate) struct Pending {
    count: Mutex<usize>,
    changed: Condvar,
}

/// One such thing. Dropping it says that it is over.
pub(crate) struct Busy(Arc<Pending>);

impl Pending {
    pub fn begin(self: &Arc<Self>) -> Busy {
        *self.count.lock() += 1;
        Busy(self.clone())
    }

    /// Waits until nothing goes on any more, at most so long. Says whether that is so.
    pub fn wait(&self, most: Duration) -> bool {
        let end = Instant::now() + most;
        let mut count = self.count.lock();
        while *count > 0 {
            if self.changed.wait_until(&mut count, end).timed_out() {
                return *count == 0;
            }
        }
        true
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        *self.0.count.lock() -= 1;
        self.0.changed.notify_all();
    }
}
