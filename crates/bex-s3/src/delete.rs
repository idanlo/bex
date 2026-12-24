//! Deleting many objects.

use std::{
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::Duration,
};

use bex_core::job::Cancel;
use crossbeam_channel::{Receiver, SendTimeoutError, bounded};
use parking_lot::Mutex;

use crate::{
    client::{Call, Client},
    problem::{Fault, Problem, Result},
    wire::Stop,
};

/// The most that fits in one request.
const BATCH: usize = 1000;

/// Requests at the same time. S3 slows down everybody who sends more than 3,500 keys a second.
const PARALLEL: usize = 4;

/// When so many objects of one folder can't be deleted, the rest can't be either.
const ENOUGH_FAILURES: usize = 1000;

/// A folder or an object to delete: bucket and key. A key that ends in `/` means everything below it.
pub(crate) type Target<'a> = (&'a str, &'a str);

/// Bucket, key and reason.
pub(crate) type Failed = (String, String, Fault);

struct Deleter<'a> {
    client: &'a Client,
    stop: Stop,
    failed: Mutex<Vec<Failed>>,
    /// The server doesn't know how to delete many at once.
    one_by_one: AtomicBool,
}

/// Deletes everything and returns what is still there. `Err` if it was stopped.
pub(crate) fn delete(client: &Client, targets: &[Target], stop: &Stop) -> Result<Vec<Failed>> {
    let abandoned = Cancel::new();
    let deleter = Deleter {
        client,
        stop: stop.and(&abandoned),
        failed: Mutex::default(),
        one_by_one: AtomicBool::new(false),
    };
    let result = deleter.objects(targets, &abandoned).and_then(|markers| {
        // The objects that stand for the folders come last, the inner ones first: some servers keep real folders, and
        // delete only empty ones.
        for (bucket, mut keys) in markers {
            keys.reverse();
            keys.chunks(BATCH)
                .try_for_each(|keys| deleter.batch(bucket, keys))?;
        }
        Ok(())
    });
    result?;
    Ok(deleter.failed.into_inner())
}

impl Deleter<'_> {
    /// Deletes all but the markers of folders, which are returned by bucket.
    fn objects<'t>(
        &self,
        targets: &[Target<'t>],
        abandoned: &Cancel,
    ) -> Result<Vec<(&'t str, Vec<String>)>> {
        thread::scope(|scope| {
            let (jobs, waiting) = bounded::<(&str, Vec<String>)>(0);
            let mut threads = Vec::new();
            let mut send = |bucket: &'t str, keys: Vec<String>, is_last: bool| {
                if is_last && threads.is_empty() {
                    return self.batch(bucket, &keys);
                }
                if threads.len() < PARALLEL {
                    let waiting = waiting.clone();
                    let thread = thread::Builder::new().name("bex-s3-delete".into());
                    match thread.spawn_scoped(scope, move || self.work(waiting)) {
                        Ok(thread) => threads.push(thread),
                        Err(_) if threads.is_empty() => return self.batch(bucket, &keys),
                        Err(_) => {}
                    }
                }
                let mut job = (bucket, keys);
                loop {
                    self.stop.check()?;
                    match jobs.send_timeout(job, Duration::from_millis(50)) {
                        Ok(()) => return Ok(()),
                        Err(SendTimeoutError::Timeout(back)) => job = back,
                        Err(SendTimeoutError::Disconnected(_)) => {
                            return Err(Problem::Cancelled.into());
                        }
                    }
                }
            };
            let mut markers: Vec<(&str, Vec<String>)> = Vec::new();
            let mut keys = Vec::new();
            let mut current = "";
            let mut produce = || {
                for &(bucket, key) in targets {
                    if bucket != current && !keys.is_empty() {
                        send(current, std::mem::take(&mut keys), false)?;
                    }
                    current = bucket;
                    if !key.ends_with('/') {
                        keys.push(key.to_owned());
                        if keys.len() == BATCH {
                            send(bucket, std::mem::take(&mut keys), false)?;
                        }
                        continue;
                    }
                    let before = self.failed.lock().len();
                    let call = Call::browse(&self.stop);
                    let mut after = None;
                    loop {
                        let page =
                            self.client
                                .list(&call, bucket, key, false, BATCH, after.as_deref());
                        let page = match page {
                            Ok(page) => page,
                            Err(fault) if fault.is_cancelled() => return Err(fault),
                            Err(fault) => {
                                let failed = (bucket.to_owned(), key.to_owned(), fault);
                                self.failed.lock().push(failed);
                                break;
                            }
                        };
                        for object in page.objects {
                            if object.key.ends_with('/') {
                                match markers.last_mut() {
                                    Some((last, keys)) if *last == bucket => keys.push(object.key),
                                    _ => markers.push((bucket, vec![object.key])),
                                }
                                continue;
                            }
                            keys.push(object.key);
                            if keys.len() == BATCH {
                                send(bucket, std::mem::take(&mut keys), false)?;
                            }
                        }
                        after = page.next;
                        if after.is_none() || self.failed.lock().len() - before >= ENOUGH_FAILURES {
                            break;
                        }
                    }
                }
                if !keys.is_empty() {
                    send(current, std::mem::take(&mut keys), true)?;
                }
                Ok(())
            };
            let result = produce();
            if result.is_err() {
                abandoned.cancel();
            }
            drop(jobs);
            for thread in threads {
                match thread.join() {
                    Ok(done) => result.clone().and(done)?,
                    Err(_) => return Err(Fault::new(Problem::Other, "a worker crashed")),
                }
            }
            result.map(|()| markers)
        })
    }

    fn work(&self, waiting: Receiver<(&str, Vec<String>)>) -> Result<()> {
        for (bucket, keys) in waiting {
            self.batch(bucket, &keys)?;
        }
        Ok(())
    }

    /// Only a cancelled batch is an error. Everything else is noted.
    fn batch(&self, bucket: &str, keys: &[String]) -> Result<()> {
        let call = Call::transfer(&self.stop);
        let note = |key: &str, fault: Fault| {
            let failed = (bucket.to_owned(), key.to_owned(), fault);
            self.failed.lock().push(failed);
        };
        if keys.len() > 1 && !self.one_by_one.load(Relaxed) {
            match self.client.delete_many(&call, bucket, keys) {
                Ok(failed) => {
                    failed
                        .into_iter()
                        .for_each(|(key, fault)| note(&key, fault));
                    return Ok(());
                }
                Err(fault) if fault.is_cancelled() => return Err(fault),
                Err(fault) if fault.problem == Problem::Unsupported => {
                    self.one_by_one.store(true, Relaxed);
                }
                Err(fault) => {
                    keys.iter().for_each(|key| note(key, fault.clone()));
                    return Ok(());
                }
            }
        }
        for key in keys {
            match self.client.delete(&call, bucket, key) {
                Err(fault) if fault.is_cancelled() => return Err(fault),
                Err(fault) => note(key, fault),
                Ok(()) => {}
            }
        }
        Ok(())
    }
}
