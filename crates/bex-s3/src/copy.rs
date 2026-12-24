//! Copying within a server, without the content coming here.

use std::{
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

use bex_core::job::Cancel;
use crossbeam_channel::{RecvTimeoutError, unbounded};

use crate::{
    client::{Call, Client, Head, Making},
    parts::{Multipart, Started},
    problem::{Fault, Problem, Result},
    wire::{Stop, see_through},
};

/// Up to here one request does it. S3 would take 5 GB, but it answers only at the end, and can't be stopped.
const AT_ONCE: u64 = 256 << 20;

/// The size of the parts of larger objects.
const PART: u64 = 128 << 20;

/// Parts copied at the same time. The work is the server's, so it is more than for an upload.
const PARALLEL: u32 = 6;

/// Bucket and key.
type At<'a> = (&'a Arc<str>, &'a str);

/// Copies an object of any size. Unless it may `replace` it, fails with [`Problem::AlreadyExists`] if the target is
/// there.
///
/// When a flag is set, this returns at once. If the server was at the last step, it goes on, and the copy can still
/// appear, complete.
pub(crate) fn copy(
    client: &Arc<Client>,
    from: At,
    to: At,
    replace: bool,
    stop: &Stop,
    progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
) -> Result<()> {
    let browse = Call::browse(stop);
    let source = client.head(&browse, from.0, from.1)?;
    if !replace {
        match client.head(&browse, to.0, to.1) {
            Ok(_) => return Err(Problem::AlreadyExists.into()),
            Err(fault) if matches!(fault.problem, Problem::NotFound | Problem::NoAccess) => {}
            Err(fault) => return Err(fault),
        }
    }
    if source.size > AT_ONCE {
        return in_parts(client, &source, from, to, replace, stop, progress);
    }
    let size = source.size;
    let busy = client.pending().begin();
    let own = |(bucket, key): At| (bucket.clone(), key.to_owned());
    let (client, from, to) = (client.clone(), own(from), own(to));
    let key = to.1.clone();
    let work = move || client.copy((&from.0, &from.1), (&to.0, &to.1), &source, !replace);
    see_through(stop, work, move |late| {
        if late.is_ok() {
            log::info!("the copy {key} was there before it could be cancelled");
        }
        drop(busy);
    })?;
    _ = progress(size); // too late to stop
    Ok(())
}

fn in_parts(
    client: &Arc<Client>,
    source: &Head,
    from: At,
    to: At,
    replace: bool,
    stop: &Stop,
    progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
) -> Result<()> {
    let tags = if source.tags > 0 {
        client
            .tags(&Call::browse(stop), from.0, from.1)
            .unwrap_or_else(|fault| {
                log::warn!("the copy of {} has no tags: {fault:?}", from.1);
                String::new()
            })
    } else {
        String::new()
    };
    let making = Making {
        metadata: source.metadata.clone(),
        storage_class: source.storage_class.clone(),
        tags,
    };
    let upload = Multipart::begin(client, to.0, to.1, &making, stop)?;
    let etags = copy_parts(upload.started(), source, from, stop, progress)?;
    upload.complete(etags, !replace, stop)
}

fn copy_parts(
    upload: &Started,
    source: &Head,
    from: At,
    stop: &Stop,
    progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
) -> Result<Vec<String>> {
    let size = source
        .size
        .div_ceil(9_500)
        .next_multiple_of(1 << 20)
        .max(PART);
    let count = source.size.div_ceil(size) as u32;
    let mut etags = vec![String::new(); count as usize];
    let next = AtomicU32::new(0);
    let abandoned = Cancel::new();
    let call = Call::slow(&stop.and(&abandoned));
    let (sender, receiver) = unbounded();
    let work = || {
        loop {
            let part = next.fetch_add(1, Relaxed);
            if part >= count || call.stop.is_set() {
                return;
            }
            let start = u64::from(part) * size;
            let range = (start, (start + size).min(source.size));
            let from = (&**from.0, from.1);
            let result =
                upload
                    .client
                    .copy_part(&call, upload.names(), part + 1, from, range, &source.etag);
            let failed = result.is_err();
            _ = sender.send((part, range.1 - range.0, result));
            if failed {
                return;
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..PARALLEL.min(count) {
            let thread = thread::Builder::new().name("bex-s3-copy".into());
            if thread.spawn_scoped(scope, work).is_err() {
                break;
            }
        }
        let mut copied = 0;
        let result = (0..count).try_for_each(|_| {
            let (part, bytes, result) = loop {
                stop.check()?;
                match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(done) => break done,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Err(Problem::Other.into()),
                }
            };
            etags[part as usize] = result?;
            copied += bytes;
            if progress(copied).is_break() {
                return Err(Fault::from(Problem::Cancelled));
            }
            Ok(())
        });
        if result.is_err() {
            abandoned.cancel();
        }
        result
    })?;
    Ok(etags)
}
