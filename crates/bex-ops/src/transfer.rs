//! Getting the content of one file from one place to another.

use std::{
    io::{Read, Write},
    ops::ControlFlow,
    sync::mpsc,
    thread,
};

use bex_core::{
    backend::{Backend, Meta, WriteOpts},
    entry::Attrs,
    error::{Error, ErrorKind, Result},
    job::Cancel,
    location::Location,
};

use crate::{
    job::Inner,
    work::{Item, Sides},
};

/// How much is read at once. Between two reads the job can be paused.
const CHUNK: usize = 1 << 20;
/// Chunks that are read ahead of the writer. Reading and writing at the same time is what makes S3 quick.
const AHEAD: usize = 4;

/// Copies a file and counts its bytes. A copy that doesn't finish leaves nothing behind, neither at the target nor in
/// the counters.
///
/// `begun` becomes true once something was written: a connection can break after the last byte, and then the file is
/// complete at the target although this fails.
pub(crate) fn copy(
    job: &Inner,
    item: &Item,
    sides: &Sides,
    target: &Location,
    begun: &mut bool,
) -> Result<()> {
    let stats = &job.ctl.stats;
    let mut counted = 0;
    let mut count = |done: u64| {
        *begun = true;
        if done >= counted {
            stats.add_bytes(done - counted);
        } else {
            stats.undo_bytes(counted - done);
        }
        counted = done;
        match job.ctl.checkpoint() {
            Ok(()) => ControlFlow::Continue(()),
            Err(_) => ControlFlow::Break(()),
        }
    };
    let copied = match (item.from.local(), target.local()) {
        (Some(from), Some(to)) if sides.real => {
            let fast = &job.tools.fast;
            let replace = item.may_replace();
            fast.copy_known(from, &item.entry, to, replace, &job.ctl, &mut |done| {
                count(done)
            })
        }
        // Watched, so that a request to S3 that is under way ends with the job.
        _ => job
            .cancel_flag()
            .watch(|| copy_elsewhere(job, item, sides, target, &mut count)),
    };
    match &copied {
        // The size in the listing is what the totals were made of, also if the file has grown since.
        Ok(()) if counted <= item.entry.size => stats.add_bytes(item.entry.size - counted),
        Ok(()) => stats.undo_bytes(counted - item.entry.size),
        Err(_) => stats.undo_bytes(counted),
    }
    copied
}

fn copy_elsewhere(
    job: &Inner,
    item: &Item,
    sides: &Sides,
    target: &Location,
    count: &mut dyn FnMut(u64) -> ControlFlow<()>,
) -> Result<()> {
    let to = sides.to.as_ref().ok_or_else(Error::unsupported)?;
    let replace = item.may_replace();
    // Within S3 the content doesn't have to come here.
    if item.from.scheme() == target.scheme() {
        let copied = sides
            .from
            .copy_native(&item.from, target, replace, job.cancel_flag(), count);
        match copied {
            Err(e) if e.kind() == ErrorKind::Unsupported => {}
            other => return other,
        }
    }
    let options = WriteOpts {
        replace,
        size_hint: Some(item.entry.size),
        modified: item
            .entry
            .modified
            .is_known()
            .then_some(item.entry.modified),
    };
    // First the target: if the name is taken, nothing has to be read.
    let mut sink = to.open_write(target, &options)?;
    if item.entry.size <= CHUNK as u64 {
        let mut source = sides.from.open_read(&item.from, None)?;
        let mut content = Vec::with_capacity(item.entry.size as usize + 1);
        source.read_to_end(&mut content)?;
        sink.write_all(&content)?;
        if count(content.len() as u64).is_break() {
            return Err(Error::cancelled());
        }
    } else {
        stream(&*sides.from, &item.from, &mut *sink, count)?;
    }
    sink.commit()?;
    finish(item, sides, target, &**to);
    Ok(())
}

/// What a file on a disk has besides its content.
fn finish(item: &Item, sides: &Sides, target: &Location, to: &dyn Backend) {
    const LOOK: Attrs = Meta::SETTABLE.difference(Attrs::ARCHIVE);
    let entry = &item.entry;
    let mut late = false;
    if let (Some(mark), Some(path)) = (&sides.mark, target.local()) {
        match mark.write(path) {
            Ok(()) => late = true, // the date is that of the last write, and this was one
            // On a disk that can't keep marks there are none.
            Err(e) if e.kind() == ErrorKind::Unsupported => {}
            Err(e) => log::warn!("a file has no mark that it is from elsewhere: {e}"),
        }
    }
    let look = entry.attrs.intersects(LOOK);
    if !sides.to_caps.set_times || !(look || late && entry.modified.is_known()) {
        return;
    }
    let meta = Meta {
        created: None, // it was created now
        attrs: look.then_some(entry.attrs),
        ..Meta::of(entry)
    };
    if let Err(e) = to.set_meta(target, &meta) {
        log::debug!("a file keeps today's date: {e}");
    }
}

/// Reads on another thread, so that a slow reader and a slow writer don't add up.
fn stream(
    backend: &dyn Backend,
    from: &Location,
    sink: &mut dyn Write,
    count: &mut dyn FnMut(u64) -> ControlFlow<()>,
) -> Result<()> {
    let mut source = backend.open_read(from, None)?;
    let (full, chunks) = mpsc::sync_channel::<Result<Vec<u8>>>(AHEAD);
    let (empty, spare) = mpsc::channel::<Vec<u8>>();
    let cancel = Cancel::current().unwrap_or_default();
    let read = move || {
        loop {
            let mut chunk = spare.try_recv().unwrap_or_default();
            chunk.clear();
            chunk.reserve_exact(CHUNK);
            let read = (&mut source).take(CHUNK as u64).read_to_end(&mut chunk);
            let last = !matches!(read, Ok(count) if count > 0);
            // It fails when the writer has given up.
            if full.send(read.map(|_| chunk).map_err(Error::from)).is_err() || last {
                return;
            }
        }
    };
    // Not a scoped thread: after a cancel, nobody waits for a server that doesn't answer.
    thread::Builder::new()
        .name("bex-fileop-read".into())
        .spawn(move || cancel.watch(read))
        .map_err(Error::from)?;
    let mut done = 0;
    loop {
        // The reader ends with an empty chunk or an error. If it just vanishes, it panicked.
        let chunk = chunks
            .recv()
            .map_err(|_| Error::other("reading stopped"))??;
        if chunk.is_empty() {
            return Ok(());
        }
        sink.write_all(&chunk)?;
        done += chunk.len() as u64;
        if count(done).is_break() {
            return Err(Error::cancelled());
        }
        let _ = empty.send(chunk);
    }
}
