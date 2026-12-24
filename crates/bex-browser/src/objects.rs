//! What the names of S3 stand for: how many objects are in a folder, and whether there is anything at all.
//!
//! S3 has no folders, only objects whose names start the same. So nothing says how much is in one, and one that doesn't
//! exist looks like an empty one. Both have to be asked, which takes a request for every 1,000 objects.

use std::ops::ControlFlow;

use bex_core::{
    Error, Location,
    backend::Backends,
    entry::Kind,
    error::{ErrorKind, Result},
    job::Cancel,
};
use bex_ops::Source;
use bex_platform::Format;
use bex_ui::ControlExt as _;
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Role, SharedString, Task,
    Window, div,
};
use std::sync::Arc;

use crate::words;

/// How many objects, and their bytes together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Objects {
    pub count: u64,
    pub bytes: u64,
}

/// How far the counting is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Counted {
    SoFar(Objects),
    All(Objects),
    Failed,
}

/// Whether an item is a folder of S3.
pub(crate) fn is_prefix(item: &Source) -> bool {
    let entry = item.entry.as_ref();
    matches!(item.at, Location::S3 { .. }) && entry.is_none_or(|e| e.kind.is_container())
}

/// Counts what these items are made of. Folders without a name of their own in S3 don't count. **Blocks.**
fn count(
    backends: &Backends,
    items: &[Source],
    cancel: &Cancel,
    progress: &mut dyn FnMut(Objects) -> ControlFlow<()>,
) -> Result<Objects> {
    let mut all = Objects::default();
    for item in items {
        if !is_prefix(item) {
            all.count += 1;
            all.bytes += item.entry.as_ref().map_or(0, |entry| entry.size);
            continue;
        }
        let mut failed = None;
        let mut enough = false;
        let place = backends.for_location(&item.at)?;
        place.walk(&item.at, cancel, &mut |_, found| {
            let found = match found {
                Ok(found) => found,
                Err(error) => {
                    failed = Some(error); // a sum without one of the folders would be wrong
                    return ControlFlow::Break(());
                }
            };
            for entry in found.iter().filter(|entry| entry.kind == Kind::File) {
                all.count += 1;
                all.bytes += entry.size;
            }
            let goes_on = progress(all);
            enough = goes_on.is_break();
            goes_on
        })?;
        if let Some(error) = failed {
            return Err(error);
        }
        if enough {
            break;
        }
    }
    Ok(all)
}

/// Whether there is an object below one of these folders. **Blocks.**
pub(crate) fn holds_any(backends: &Backends, folders: &[Source]) -> Result<bool> {
    let first = &mut |found: Objects| match found.count {
        0 => ControlFlow::Continue(()),
        _ => ControlFlow::Break(()),
    };
    Ok(count(backends, folders, &Cancel::new(), first)?.count > 0)
}

/// What a name in S3 leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stands {
    /// Something is in it, or an empty object stands for it.
    Folder,
    /// It is the name of an object.
    Object,
    Nothing,
}

/// Finds out what is at an address that lists as an empty folder. **Blocks.**
pub(crate) fn what_is_at(backends: &Backends, at: &Location) -> Result<Stands> {
    let place = backends.for_location(at)?;
    let look = |at: &Location| match place.stat(at) {
        Ok(entry) if entry.kind.is_container() => Ok(Stands::Folder),
        Ok(_) => Ok(Stands::Object),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Stands::Nothing),
        Err(error) => Err(error),
    };
    match look(at)? {
        // Somebody may have put a slash after the name of an object.
        Stands::Nothing => match without_slash(at) {
            Some(object) => look(&object),
            None => Ok(Stands::Nothing),
        },
        found => Ok(found),
    }
}

/// The object with the name of a folder.
fn without_slash(at: &Location) -> Option<Location> {
    let Location::S3 { conn, bucket, key } = at else {
        return None;
    };
    let key = key.strip_suffix('/').filter(|key| !key.is_empty())?;
    Some(Location::S3 {
        conn: conn.clone(),
        bucket: bucket.clone(),
        key: key.into(),
    })
}

/// A line in a question that counts while the question is open. It stops when the question goes away.
pub(crate) struct Counting {
    counted: Counted,
    format: Arc<dyn Format>,
    say: fn(Counted, &dyn Format) -> String,
    cancel: Cancel,
    _task: Task<()>,
}

impl Counting {
    /// Starts to count. `say` makes the line of what is known by then.
    pub fn new(
        backends: Backends,
        items: Vec<Source>,
        format: Arc<dyn Format>,
        say: fn(Counted, &dyn Format) -> String,
        cx: &mut Context<Self>,
    ) -> Self {
        let cancel = Cancel::new();
        let (found, mut news) = mpsc::unbounded();
        let stop = cancel.clone();
        cx.background_spawn(async move {
            let all = count(&backends, &items, &stop, &mut |objects| {
                match found.unbounded_send(Counted::SoFar(objects)) {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(_) => ControlFlow::Break(()), // nobody asks any more
                }
            });
            let end = all.map_or_else(
                |error: Error| {
                    if !error.is_cancelled() {
                        log::warn!("can't count what is in a folder: {error}");
                    }
                    Counted::Failed
                },
                Counted::All,
            );
            found.unbounded_send(end).ok();
        })
        .detach();
        let task = cx.spawn(async move |this, cx| {
            while let Some(mut counted) = news.next().await {
                while let Ok(newer) = news.try_recv() {
                    counted = newer;
                }
                let told = this.update(cx, |this, cx| {
                    this.counted = counted;
                    cx.notify();
                });
                if told.is_err() {
                    break;
                }
            }
        });
        Self {
            counted: Counted::SoFar(Objects::default()),
            format,
            say,
            cancel,
            _task: task,
        }
    }

    /// The number is known, or will never be.
    pub fn is_over(&self) -> bool {
        !matches!(self.counted, Counted::SoFar(_))
    }

    pub fn text(&self) -> SharedString {
        match self.counted {
            Counted::SoFar(Objects { count: 0, .. }) => "Counting\u{2026}".into(),
            Counted::SoFar(so_far) => {
                let objects = words::objects(so_far.count, &*self.format);
                format!("Counting\u{2026} {objects} so far").into()
            }
            counted => (self.say)(counted, &*self.format).into(),
        }
    }
}

impl Drop for Counting {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Render for Counting {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = self.text();
        div()
            // A screen reader reads it out again when the number is there.
            .control("dialog.objects", Role::Status, text.clone())
            .child(text)
    }
}
