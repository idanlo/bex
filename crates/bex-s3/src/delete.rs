//! Deleting many objects.

use std::{
    collections::BTreeSet,
    ops::ControlFlow,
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
    xml,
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

/// Gets the number of keys that are gone since the last call, and the latest of them: bucket and key.
pub(crate) type Progress<'a> = dyn FnMut(u64, &str, &str) -> ControlFlow<()> + 'a;

struct Deleter<'a> {
    client: &'a Client,
    stop: Stop,
    failed: Mutex<Vec<Failed>>,
    /// What `Progress` hasn't been told yet.
    gone: Mutex<(u64, String, String)>,
    /// The server doesn't know how to delete many at once.
    one_by_one: AtomicBool,
}

/// Deletes everything and returns what is still there. `Err` if it was stopped.
pub(crate) fn delete(
    client: &Client,
    targets: &[Target],
    stop: &Stop,
    progress: &mut Progress<'_>,
) -> Result<Vec<Failed>> {
    let abandoned = Cancel::new();
    let deleter = Deleter {
        client,
        stop: stop.and(&abandoned),
        failed: Mutex::default(),
        gone: Mutex::default(),
        one_by_one: AtomicBool::new(false),
    };
    let markers = deleter.objects(targets, &abandoned, progress)?;
    // The objects that stand for the folders come last, the inner ones first: some servers keep real folders, and
    // delete only empty ones. Those above something that couldn't be deleted stay with it.
    let stays: BTreeSet<(String, String)> = {
        let failed = deleter.failed.lock();
        failed
            .iter()
            .map(|(bucket, key, _)| (bucket.clone(), key.clone()))
            .collect()
    };
    for (bucket, mut keys) in markers {
        keys.retain(|folder| {
            let mut from = stays.range((bucket.to_owned(), folder.clone())..);
            !from
                .next()
                .is_some_and(|(b, key)| b == bucket && key.starts_with(folder))
        });
        keys.reverse();
        for keys in keys.chunks(BATCH) {
            deleter.batch(bucket, keys)?;
            deleter.report(progress)?;
        }
    }
    Ok(deleter.failed.into_inner())
}

impl Deleter<'_> {
    fn count(&self, bucket: &str, keys: u64, last: &str) {
        let mut gone = self.gone.lock();
        *gone = (gone.0 + keys, bucket.to_owned(), last.to_owned());
    }

    /// Passes on what was counted. On the caller's thread only, and it can take as long as the caller likes.
    fn report(&self, progress: &mut Progress<'_>) -> Result<()> {
        let (count, bucket, key) = std::mem::take(&mut *self.gone.lock());
        if count > 0 && progress(count, &bucket, &key).is_break() {
            return Err(Problem::Cancelled.into());
        }
        Ok(())
    }

    /// Deletes all but the markers of folders, which are returned by bucket.
    fn objects<'t>(
        &self,
        targets: &[Target<'t>],
        abandoned: &Cancel,
        progress: &mut Progress<'_>,
    ) -> Result<Vec<(&'t str, Vec<String>)>> {
        thread::scope(|scope| {
            let (jobs, waiting) = bounded::<(&str, Vec<String>)>(0);
            let mut threads = Vec::new();
            let mut send = |bucket: &'t str, keys: Vec<String>, is_last: bool| {
                if is_last && threads.is_empty() && keys.len() == 1 {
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
                    self.report(progress)?;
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
            let mut result = result;
            while result.is_ok() && threads.iter().any(|thread| !thread.is_finished()) {
                thread::park_timeout(Duration::from_millis(5));
                result = self.stop.check().and_then(|()| self.report(progress));
            }
            if result.is_err() {
                abandoned.cancel();
            }
            for thread in threads {
                match thread.join() {
                    Ok(done) => result.clone().and(done)?,
                    Err(_) => return Err(Fault::new(Problem::Other, "a worker crashed")),
                }
            }
            result?;
            self.report(progress)?;
            Ok(markers)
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
        let (good, odd): (Vec<&String>, _) = keys.iter().partition(|key| xml::can_hold(key));
        // The odd ones first: what is in a folder with an odd name is odd too, but not the other way round.
        self.each(bucket, &odd)?;
        if good.len() > 1 && !self.one_by_one.load(Relaxed) {
            self.together(bucket, &good)
        } else {
            self.each(bucket, &good)
        }
    }

    fn note(&self, bucket: &str, key: &str, fault: Fault) {
        let failed = (bucket.to_owned(), key.to_owned(), fault);
        self.failed.lock().push(failed);
    }

    /// All in one request.
    fn together(&self, bucket: &str, keys: &[&String]) -> Result<()> {
        let call = Call::transfer(&self.stop);
        match self.client.delete_many(&call, bucket, keys) {
            Ok(failed) => {
                let failed_keys: BTreeSet<&str> = failed.iter().map(|f| f.0.as_str()).collect();
                let last = keys.iter().rfind(|key| !failed_keys.contains(key.as_str()));
                if let Some(last) = last {
                    let gone = keys.len().saturating_sub(failed_keys.len());
                    self.count(bucket, gone as u64, last);
                }
                for (key, fault) in failed {
                    self.note(bucket, &key, fault);
                }
                Ok(())
            }
            Err(fault) if fault.is_cancelled() => Err(fault),
            Err(fault) if fault.problem == Problem::Unsupported => {
                self.one_by_one.store(true, Relaxed);
                self.each(bucket, keys)
            }
            // One key that this server doesn't like in there. Which one is only known by trying.
            Err(fault) if matches!(fault.code.as_str(), "MalformedXML" | "InvalidRequest") => {
                self.each(bucket, keys)
            }
            Err(fault) => {
                for key in keys {
                    self.note(bucket, key, fault.clone());
                }
                Ok(())
            }
        }
    }

    /// One request for each.
    fn each(&self, bucket: &str, keys: &[&String]) -> Result<()> {
        let call = Call::transfer(&self.stop);
        for key in keys {
            match self.client.delete(&call, bucket, key) {
                Err(fault) if fault.is_cancelled() => return Err(fault),
                Err(fault) => self.note(bucket, key, fault),
                Ok(()) => self.count(bucket, 1, key),
            }
        }
        Ok(())
    }
}
