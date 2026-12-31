//! What happens on the workers: opening a file, choosing the provider, running its tiers.

use std::{
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::AcqRel, Ordering::Release},
    },
};

use bex_core::{Backends, Entry, Location};
use crossbeam_channel::Sender;

use super::{Notify, Rules};
use crate::{
    api::{
        Bitmap, ByteSource, Cancel, Content, Cost, Fact, Fail, FileKind, Key, PagedDoc, Provider,
        Reach, Request, Tier,
    },
    docs,
    model::{CardReason, InfoCard, TableDoc, TextDoc},
    source::{self, BlockCache},
};

/// One listed item to preview.
#[derive(Clone, Debug)]
pub struct Item {
    /// Where it is.
    pub location: Location,
    /// What the listing says about it. A preview is made again when size or time change.
    pub entry: Entry,
}

/// What the person chose for an item.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Options {
    pub show_as: Option<FileKind>,
    /// Load it although it is large or has to be downloaded.
    pub asked: bool,
    pub password: Option<Arc<str>>,
}

/// One attempt to load one item. Shared between the session and the worker.
pub(super) struct Task {
    /// Tells attempts apart: answers of older ones are not shown.
    pub number: u64,
    pub item: Item,
    pub key: Key,
    pub options: Options,
    pub cancel: Cancel,
    /// Set by the worker once the file is open.
    pub opened: OnceLock<Opened>,
}

/// A file that has been looked at.
#[derive(Clone)]
pub(super) struct Opened {
    pub source: Arc<dyn ByteSource>,
    pub kind: FileKind,
    /// Who can show it, best first.
    pub providers: Vec<Arc<dyn Provider>>,
    pub cost: Cost,
}

/// Answers of the workers.
pub(super) enum Event {
    /// The file is open. With `goes_on` the same job loads the full tier.
    Opened {
        task: Arc<Task>,
        goes_on: bool,
    },
    Content {
        task: Arc<Task>,
        tier: Tier,
        content: Content,
    },
    Facts {
        task: Arc<Task>,
        facts: Vec<Fact>,
    },
    /// A tier has ended. Both have, after an error at opening.
    Done {
        task: Arc<Task>,
        tier: Tier,
        result: Result<(), Fail>,
    },
    /// Loading ahead stopped because it would cost too much.
    Skipped {
        task: Arc<Task>,
    },
    /// From the shell.
    Thumbnail {
        number: u64,
        bitmap: Bitmap,
        /// The colour of a poster.
        tint: Option<[u8; 3]>,
        poster: bool,
    },
    Page {
        number: u64,
        page: usize,
        px: (u16, u16),
        result: Result<Bitmap, Fail>,
    },
    /// A table has more rows than were known.
    Grown {
        number: u64,
    },
    /// Lines, rows or pages: whatever `Want` asked for is there or can't be had.
    Viewed {
        ticket: u64,
        ok: bool,
    },
}

/// The way back to the main thread.
#[derive(Clone)]
pub(super) struct Out {
    pub events: Sender<Event>,
    pub waiting: Arc<AtomicBool>,
    pub notify: Notify,
}

impl Out {
    pub fn send(&self, event: Event) {
        if self.events.send(event).is_ok() {
            self.wake();
        }
    }

    /// Tells the UI, once until it has looked.
    pub fn wake(&self) {
        if !self.waiting.swap(true, AcqRel) {
            (self.notify)();
        }
    }

    pub fn looked(&self) {
        self.waiting.store(false, Release);
    }
}

/// What jobs need besides the task.
#[derive(Clone)]
pub(super) struct Tools {
    pub backends: Backends,
    pub blocks: BlockCache,
    pub providers: Arc<[Arc<dyn Provider>]>,
    pub out: Out,
}

/// How far an opening job goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Depth {
    /// The selection moves on. What is quick, and the full tier if that takes no longer than the next key press. With
    /// `thumbnail` no small picture: there is one.
    Quick { thumbnail: bool },
    /// The full tier too, unless it is heavy.
    Full { thumbnail: bool },
    /// Loading ahead: only the full tier, and only if it is worth it.
    Ahead,
}

const HEAD: usize = 4096;

impl Opened {
    pub fn request(&self, task: &Task) -> Request {
        Request {
            source: self.source.clone(),
            key: task.key.clone(),
            kind: self.kind,
            name: task.item.entry.name.display().into(),
            password: task.options.password.clone(),
            cancel: task.cancel.clone(),
        }
    }
}

/// Runs a part of a task so that a panic in a decoder ends as a damaged file.
fn guarded(task: &Arc<Task>, tier: Tier, out: &Out, run: impl FnOnce() -> Result<(), Fail>) {
    let result = catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| {
        log::error!("a decoder panicked; the file is shown as damaged");
        Err(Fail::Damaged)
    });
    out.send(Event::Done {
        task: task.clone(),
        tier,
        result,
    });
}

/// Opens a file and loads what `depth` says.
pub(super) fn open(task: Arc<Task>, depth: Depth, tools: &Tools, rules: &Rules) {
    let out = &tools.out;
    let mut goes_on = false;
    guarded(&task, Tier::Quick, out, || {
        let mut opened = look(&task, depth, tools, rules)?;
        if opened.kind == FileKind::Html
            && rules.warm_browser
            && opened.source.reach() == Reach::Local
        {
            opened.cost = Cost::Fast;
        }
        let kind = opened.kind;
        let request = opened.request(&task);
        let first = opened.providers.first().cloned();
        let cost = opened.cost;
        let reach = opened.source.reach();
        let _ = task.opened.set(opened);
        if depth == Depth::Ahead {
            goes_on = reach == Reach::Local && (Cost::Fast..=Cost::Slow).contains(&cost);
            if !goes_on {
                request.source.release(); // whoever wants it opens it anew, and nobody closes this one
                out.send(Event::Skipped { task: task.clone() });
                return Ok(());
            }
        }
        let thumbnail = match depth {
            Depth::Full { thumbnail } => {
                goes_on = cost < Cost::Heavy;
                thumbnail
            }
            Depth::Quick { thumbnail } => {
                // Text is there without the full tier, which then only adds colours.
                let full_only = first
                    .as_ref()
                    .is_none_or(|first| first.cost(Tier::Quick, &request).is_none());
                goes_on =
                    cost <= Cost::Fast && (full_only || is_picture(kind) || kind == FileKind::Html);
                thumbnail
            }
            Depth::Ahead => true,
        };
        out.send(Event::Opened {
            task: task.clone(),
            goes_on,
        });
        // A picture's quick tier is a thumbnail. Everything that is as fast itself goes without, unless the next key press
        // may come before it is done.
        let hurried = matches!(depth, Depth::Quick { .. }) && is_picture(kind);
        let as_fast = goes_on && cost <= Cost::Fast && !hurried;
        let quick = !as_fast && !(is_picture(kind) && thumbnail) && depth != Depth::Ahead;
        if let Some(first) = first
            && quick
            && first.cost(Tier::Quick, &request).is_some()
        {
            let result = first.load(Tier::Quick, &request, &mut |content| {
                out.send(Event::Content {
                    task: task.clone(),
                    tier: Tier::Quick,
                    content,
                });
            });
            // The full tier has its own say about errors.
            if let Err(Fail::Cancelled) = result {
                return Err(Fail::Cancelled);
            }
        }
        Ok(())
    });
    if goes_on && !task.cancel.is_cancelled() {
        full(task, tools, rules);
    } else {
        close_if_cancelled(&task);
    }
}

/// Nobody else will: whoever cancelled may have done so before the file was open.
fn close_if_cancelled(task: &Task) {
    if task.cancel.is_cancelled()
        && let Some(opened) = task.opened.get()
    {
        opened.source.release();
    }
}

fn is_picture(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(
        kind,
        Jpeg | Png | Gif | Bmp | Tiff | Ico | WebP | Heif | Avif | JpegXl | CameraRaw
    )
}

/// Opens the source and finds out what it is.
fn look(task: &Task, depth: Depth, tools: &Tools, rules: &Rules) -> Result<Opened, Fail> {
    task.cancel.check()?;
    let Item { location, entry } = &task.item;
    let source = source::open(
        &tools.backends,
        &tools.blocks,
        location,
        entry,
        task.options.asked,
    )?;
    examine(source, task, depth, tools, rules)
}

/// Finds out what a source is and what it costs to show it.
fn examine(
    source: Arc<dyn ByteSource>,
    task: &Task,
    depth: Depth,
    tools: &Tools,
    rules: &Rules,
) -> Result<Opened, Fail> {
    let (name, options) = (task.item.entry.name.display(), &task.options);
    let (kind, head) = if source.folder().is_some() {
        (FileKind::Folder, Vec::new())
    } else {
        // Also with a choice made: this is where a file that can't be read says so.
        let head = source.read_up_to(0, HEAD, &task.cancel)?;
        let found = FileKind::of(&name, &head);
        (options.show_as.unwrap_or(found), head)
    };
    let providers: Vec<_> = tools
        .providers
        .iter()
        .filter(|provider| provider.handles(kind))
        .cloned()
        .collect();
    let mut opened = Opened {
        source,
        kind,
        providers,
        cost: Cost::Instant,
    };
    let request = opened.request(task);
    let costs = opened.providers.iter();
    let mut costs = costs.filter_map(|provider| provider.cost(Tier::Full, &request));
    if let Some(cost) = costs.next() {
        opened.cost = cost;
    }
    if kind == FileKind::Docx {
        // What is read of it from here on is used for loading it.
        opened.source = docs::near(&opened.source, head);
        let source = &opened.source;
        // Of a large one the text says what it costs, and that takes a look at the list of its parts.
        if opened.cost == Cost::Heavy && docs::docx::has_own_text_size(&**source) {
            let passed = matches!(depth, Depth::Quick { .. });
            let reach = source.reach();
            let refused = !options.asked
                && reach != Reach::Local
                && source.len() > rules.largest(kind, reach);
            if depth == Depth::Ahead && reach != Reach::Local {
                // Nothing is loaded ahead from there, so nothing more is read either.
            } else if passed || refused {
                // The selection moves on, and nothing is read of a file that nobody stops at: a held key passes thirty in
                // a second, and one read can take a slow server that long. If it does rest here, the list comes first
                // anyway. Of one that is too large the same goes.
                opened.cost = Cost::Slow;
            } else if let Some((_, cost)) = docs::docx::text(source, &task.cancel) {
                opened.cost = cost;
            }
        }
    }
    Ok(opened)
}

/// Loads the full tier of a file that is open.
pub(super) fn full(task: Arc<Task>, tools: &Tools, rules: &Rules) {
    let out = &tools.out;
    guarded(&task, Tier::Full, out, || {
        let opened = task.opened.get().ok_or(Fail::Unsupported)?;
        let source = &opened.source;
        let len = source.len();
        let send = |content| {
            out.send(Event::Content {
                task: task.clone(),
                tier: Tier::Full,
                content,
            });
        };
        if len == 0 && opened.kind != FileKind::Folder {
            send(Content::Card(InfoCard {
                reason: Some(CardReason::Empty),
                ..InfoCard::default()
            }));
            return Ok(());
        }
        let most = rules.largest(opened.kind, source.reach());
        if len > most && !task.options.asked {
            // Of a Word file on this PC only the text counts. From a share all its pictures would come.
            let word = opened.kind == FileKind::Docx && source.reach() == Reach::Local;
            let text = word
                .then(|| docs::docx::text(source, &task.cancel))
                .flatten();
            task.cancel.check()?;
            if text.is_none_or(|(text, _)| text > most) {
                return Err(Fail::TooLarge(len));
            }
        }
        let request = opened.request(&task);
        let mut result = Err(Fail::Unsupported);
        for provider in &opened.providers {
            let mut any = false;
            let mut first_page = None;
            let mut table = None;
            let mut stays_open = false;
            let mut picture = false;
            result = provider.load(Tier::Full, &request, &mut |content| {
                any = true;
                match &content {
                    Content::Pages(doc) => first_page = Some(doc.clone()),
                    Content::Table(doc) => table = Some(doc.clone()),
                    _ => {}
                }
                picture = matches!(content, Content::Image(_));
                stays_open = matches!(
                    content,
                    Content::Pages(_) | Content::Text(_) | Content::Table(_)
                );
                send(content);
            });
            if matches!(result, Err(Fail::Unsupported)) && !any {
                continue;
            }
            if result.is_ok() {
                // Everybody wants to see the first page, so it doesn't wait for the UI to ask.
                if let Some(doc) = first_page {
                    page(&task, &*doc, 0, task.key.px, out);
                }
                // A picture is kept although it comes too late to be shown, but not without its facts. They take nothing
                // next to the picture, so they are looked up even if it was cancelled just now.
                let request = if picture && source.reach() == Reach::Local {
                    Request {
                        cancel: Cancel::new(),
                        ..request
                    }
                } else {
                    request
                };
                match provider.facts(&request) {
                    Err(Fail::Cancelled) => result = Err(Fail::Cancelled),
                    Ok(facts) if !facts.is_empty() => out.send(Event::Facts {
                        task: task.clone(),
                        facts,
                    }),
                    Ok(_) => {}
                    Err(e) => log::debug!("no facts about {}: {e}", request.name),
                }
            }
            // The scroll bar is only right when the last row is known. From a server that would load all of the file. In a
            // spreadsheet it takes half a second of work, so that waits until somebody looks at it for a while.
            let is_sheet = matches!(opened.kind, FileKind::Xlsx | FileKind::OtherSheet);
            if result.is_ok()
                && !is_sheet
                && source.reach() != Reach::Remote
                && let Some(doc) = table
            {
                let number = task.number;
                let read = doc.read_to_end(0, &task.cancel, &mut || {
                    out.send(Event::Grown { number });
                });
                match read {
                    Err(Fail::Cancelled) => result = Err(Fail::Cancelled),
                    Err(e) => log::debug!("the end of {}: {e}", task.item.entry.name.display()),
                    Ok(()) => out.send(Event::Grown { number }),
                }
            }
            if !stays_open {
                source.release(); // so that it can be renamed while its picture is shown
            }
            break;
        }
        result
    });
    close_if_cancelled(&task);
}

fn page(task: &Task, doc: &dyn PagedDoc, page: usize, px: (u16, u16), out: &Out) {
    if page >= doc.page_count() {
        return;
    }
    let result = doc.render(page, px, &task.cancel);
    if !matches!(result, Err(Fail::Cancelled)) {
        out.send(Event::Page {
            number: task.number,
            page,
            px,
            result,
        });
    }
}

/// A part of a document that is on screen but not in memory.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Want {
    Lines(Range<u64>),
    Rows(usize, Range<u64>),
    /// All rows of a sheet, after its first ones.
    End(usize),
    /// In this order.
    Pages(Vec<usize>, (u16, u16)),
    /// Pages that are on screen, once more: something may be missing in them that Windows can draw. It can take long, so
    /// anything else comes first.
    Better(Vec<usize>, (u16, u16)),
}

impl Want {
    /// Whether what is being loaded for one is of use for the other.
    pub fn overlaps(&self, other: &Want) -> bool {
        let both = |a: &Range<u64>, b: &Range<u64>| a.start < b.end && b.start < a.end;
        match (self, other) {
            (Self::Lines(a), Self::Lines(b)) => both(a, b),
            (Self::Rows(s, a), Self::Rows(t, b)) => s == t && both(a, b),
            (Self::End(s), Self::End(t)) => s == t,
            // The page that is being drawn is one of the first.
            (Self::Pages(a, px), Self::Pages(b, other)) => {
                px == other && a.iter().any(|page| b.contains(page))
            }
            _ => false,
        }
    }
}

/// The document that a [`Want`] is about.
pub(super) enum Doc {
    Text(Arc<dyn TextDoc>),
    Table(Arc<dyn TableDoc>),
    Pages(Arc<dyn PagedDoc>),
}

/// Loads a part of a document.
pub(super) fn view(task: &Task, doc: &Doc, want: &Want, ticket: u64, cancel: &Cancel, out: &Out) {
    let run = || match (doc, want) {
        (Doc::Text(doc), Want::Lines(range)) => doc.fetch(range.clone(), cancel),
        (Doc::Table(doc), Want::Rows(sheet, range)) => doc.fetch(*sheet, range.clone(), cancel),
        (Doc::Table(doc), Want::End(sheet)) => {
            let number = task.number;
            doc.read_to_end(*sheet, cancel, &mut || out.send(Event::Grown { number }))
        }
        (Doc::Pages(doc), Want::Pages(pages, px)) => {
            for page in pages {
                cancel.check()?;
                let result = doc.render(*page, *px, cancel);
                if matches!(result, Err(Fail::Cancelled)) {
                    return Err(Fail::Cancelled);
                }
                out.send(Event::Page {
                    number: task.number,
                    page: *page,
                    px: *px,
                    result,
                });
            }
            Ok(())
        }
        (Doc::Pages(doc), Want::Better(pages, px)) => {
            for page in pages {
                match doc.refine(*page, *px, cancel) {
                    Ok(Some(better)) => out.send(Event::Page {
                        number: task.number,
                        page: *page,
                        px: *px,
                        result: Ok(better),
                    }),
                    Ok(None) => {}
                    Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                    Err(e) => log::debug!("page {page} stays as it is: {e}"),
                }
            }
            Ok(())
        }
        _ => Ok(()),
    };
    let result = catch_unwind(AssertUnwindSafe(run)).unwrap_or(Err(Fail::Damaged));
    if let Err(e) = &result {
        log::debug!("part of {}: {e}", task.item.entry.name.display());
    }
    if !cancel.is_cancelled() {
        out.send(Event::Viewed {
            ticket,
            ok: result.is_ok(),
        });
    }
}

#[cfg(test)]
mod tests {
    use bex_core::LocalPath;

    use super::*;
    use crate::{
        api::Identity,
        docs::{Counting, noise, pack},
        registry,
    };

    /// What examining a Word file with a photo of `photo` bytes comes to: its cost, reads, and bytes that were read.
    fn examined(photo: usize, reach: Reach, depth: Depth, rules: &Rules) -> (Cost, usize, usize) {
        let text =
            b"<w:document><w:body><w:p><w:r><w:t>Report</w:t></w:r></w:p></w:body></w:document>";
        let file = pack(&[
            ("word/document.xml", text),
            ("word/media/image1.jpg", &noise(photo)),
        ]);
        let len = file.len() as u64;
        let location = Location::Local(LocalPath::parse(r"C:\report.docx").unwrap());
        let task = Task {
            number: 1,
            key: Key {
                id: Identity {
                    location: location.clone(),
                    len,
                    modified: bex_core::Time::UNKNOWN,
                    version: None,
                },
                part: 0,
                px: (300, 300),
                dark: false,
                cover: 360,
            },
            item: Item {
                location,
                entry: Entry::file("report.docx", len),
            },
            options: Options::default(),
            cancel: Cancel::new(),
            opened: OnceLock::new(),
        };
        let tools = Tools {
            backends: Backends::new(),
            blocks: BlockCache::default(),
            providers: registry::providers().into(),
            out: Out {
                events: crossbeam_channel::unbounded().0,
                waiting: Arc::default(),
                notify: Arc::new(|| {}),
            },
        };
        let source = Counting::new(file, reach);
        let opened = examine(source.clone(), &task, depth, &tools, rules).unwrap();
        assert_eq!(opened.kind, FileKind::Docx);
        let count =
            |of: &std::sync::atomic::AtomicUsize| of.load(std::sync::atomic::Ordering::Relaxed);
        (opened.cost, count(&source.reads), count(&source.read))
    }

    #[test]
    fn little_is_read_of_a_word_file_to_tell_what_it_costs() {
        let rules = Rules::default();
        let passed = Depth::Quick { thumbnail: true };
        let rests = Depth::Full { thumbnail: true };
        let head = (Cost::Slow, 1, HEAD);
        for reach in [Reach::Share, Reach::Local] {
            // The size says enough.
            assert_eq!(examined(5 << 20, reach, passed, &rules), head);
            assert_eq!(examined(5 << 20, reach, rests, &rules), head);
            // It doesn't, but the selection moves on.
            assert_eq!(examined(17 << 20, reach, passed, &rules), head);
            // The list of the parts, at the end of the file.
            let (cost, reads, read) = examined(17 << 20, reach, rests, &rules);
            assert_eq!(cost, Cost::Slow);
            assert!(read <= HEAD + (256 << 10), "{read}");
            assert!(reach == Reach::Local || reads == 2);
        }
        assert_eq!(examined(5 << 20, Reach::Local, Depth::Ahead, &rules), head);
        // Nothing is loaded ahead from a share.
        let ahead = examined(17 << 20, Reach::Share, Depth::Ahead, &rules);
        assert_eq!(ahead, (Cost::Heavy, 1, HEAD));
        // It is too large in any case.
        let strict = Rules {
            largest_local: 1 << 20,
            ..Rules::default()
        };
        assert_eq!(examined(17 << 20, Reach::Share, rests, &strict), head);
        // From a server that asks for each request everything is as it was.
        let far = (Cost::Heavy, 1, HEAD);
        assert_eq!(examined(17 << 20, Reach::Remote, rests, &rules), far);
    }
}
