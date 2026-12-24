//! What a preview shows, with the UI's pictures in it, and the store of finished ones.

use std::{
    any::Any,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use super::load::Task;
use crate::{
    api::{Bitmap, Content, Fact, FileKind, Identity, PagedDoc},
    model::{Block, InfoCard, Rich, TableDoc, TextDoc, TreeDoc, WebDoc},
};

/// What is on screen: [`Content`] with its pictures turned into the UI's own.
pub enum Preview<P> {
    /// A picture.
    Picture(Picture<P>),
    /// Pages or slides. Say which are visible with [`Session::show_pages`](super::Session::show_pages).
    Pages(Pages<P>),
    /// Lines. Say which are visible with [`Session::show_lines`](super::Session::show_lines).
    Text(Arc<dyn TextDoc>),
    /// Flowed blocks. Their pictures are still bitmaps.
    Blocks(Arc<[Block]>),
    /// A table. Say which rows are visible with [`Session::show_rows`](super::Session::show_rows).
    Table(Arc<dyn TableDoc>),
    /// A tree.
    Tree(Arc<dyn TreeDoc>),
    /// A page for the browser control.
    Web(WebDoc),
    /// Facts, or the reason why there is no preview.
    Card(Card<P>),
}

/// A picture as the UI holds it.
#[derive(Clone, Debug)]
pub struct Picture<P> {
    /// The UI's picture.
    pub image: P,
    /// Its size in pixels. Drawn at another size it is stretched, until a better one comes.
    pub size: (u32, u32),
    /// The store of small pictures has it too, and says when it is no longer used.
    pub(super) shared: bool,
}

/// A card and its picture.
pub struct Card<P> {
    /// The facts and the reason. `info.picture` is always `None`: it is in `picture`.
    pub info: InfoCard,
    /// A poster, a cover, a font sample, or the small picture of a file that can't be shown in full.
    pub picture: Option<Picture<P>>,
}

/// A document and the pages of it that have been drawn.
pub struct Pages<P> {
    /// For the number of pages, their sizes and titles.
    pub doc: Arc<dyn PagedDoc>,
    pub(super) drawn: HashMap<usize, Drawn<P>>,
    pub(super) failed: HashSet<usize>,
    /// Stands for the first page until that is drawn.
    pub(super) cover: Option<Picture<P>>,
}

pub(super) struct Drawn<P> {
    pub picture: Picture<P>,
    /// The box it was drawn for.
    pub px: (u16, u16),
}

impl<P> Picture<P> {
    pub(super) fn new(bitmap: Bitmap, convert: &dyn Fn(Bitmap) -> P) -> Self {
        Self {
            size: (bitmap.width(), bitmap.height()),
            image: convert(bitmap),
            shared: false,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        self.size.0 as usize * self.size.1 as usize * 4
    }

    fn let_go(self, dropped: &mut Vec<P>) {
        if !self.shared {
            dropped.push(self.image);
        }
    }
}

impl<P> Pages<P> {
    pub(super) fn new(doc: Arc<dyn PagedDoc>) -> Self {
        Self {
            doc,
            drawn: HashMap::new(),
            failed: HashSet::new(),
            cover: None,
        }
    }

    /// The picture of a page, if it has been drawn. It may be for another size: stretch it.
    pub fn page(&self, page: usize) -> Option<&Picture<P>> {
        let cover = || self.cover.as_ref().filter(|_| page == 0);
        self.drawn.get(&page).map(|d| &d.picture).or_else(cover)
    }

    /// Whether this page can't be drawn. Others may still be fine.
    pub fn is_broken(&self, page: usize) -> bool {
        self.failed.contains(&page)
    }

    /// Adds a page, and drops the ones farthest from what is visible when there are too many.
    pub(super) fn add(
        &mut self,
        page: usize,
        new: Drawn<P>,
        visible: &Range<usize>,
        most: usize,
        dropped: &mut Vec<P>,
    ) {
        if let Some(old) = self.drawn.insert(page, new) {
            old.picture.let_go(dropped);
        }
        if page == 0
            && let Some(cover) = self.cover.take()
        {
            cover.let_go(dropped);
        }
        let distance = |page: usize| {
            let before = visible.start.saturating_sub(page);
            before.max((page + 1).saturating_sub(visible.end))
        };
        while self.bytes() > most {
            let farthest = self.drawn.keys().copied().max_by_key(|p| distance(*p));
            let Some(farthest) = farthest.filter(|p| distance(*p) > 0) else {
                break;
            };
            if let Some(old) = self.drawn.remove(&farthest) {
                old.picture.let_go(dropped);
            }
        }
    }

    fn bytes(&self) -> usize {
        self.drawn.values().map(|d| d.picture.bytes()).sum()
    }
}

impl<P> Preview<P> {
    pub(super) fn new(content: Content, convert: &dyn Fn(Bitmap) -> P) -> Self {
        match content {
            Content::Image(bitmap) => Self::Picture(Picture::new(bitmap, convert)),
            Content::Pages(doc) => Self::Pages(Pages::new(doc)),
            Content::Text(doc) => Self::Text(doc),
            Content::Blocks(blocks) => Self::Blocks(blocks),
            Content::Table(doc) => Self::Table(doc),
            Content::Tree(doc) => Self::Tree(doc),
            Content::Web(doc) => Self::Web(doc),
            Content::Card(mut info) => {
                let picture = info.picture.take();
                let picture = picture.map(|p| Arc::try_unwrap(p).unwrap_or_else(|p| (*p).clone()));
                Self::Card(Card {
                    info,
                    picture: picture.map(|bitmap| Picture::new(bitmap, convert)),
                })
            }
        }
    }

    /// Whether this is an open document: it holds much, and its file.
    pub(super) fn is_document(&self) -> bool {
        matches!(self, Self::Pages(_) | Self::Table(_))
    }

    /// What it holds in memory.
    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Picture(picture) => picture.bytes(),
            Self::Pages(pages) => pages.doc.byte_len() + pages.bytes(),
            Self::Text(doc) => doc.byte_len(),
            Self::Table(doc) => doc.byte_len(),
            Self::Tree(doc) => doc.byte_len(),
            Self::Web(_) => 0,
            Self::Card(card) => card.picture.as_ref().map_or(0, Picture::bytes),
            Self::Blocks(blocks) => blocks.iter().map(block_bytes).sum(),
        }
    }

    /// Takes it apart. Pictures go where the UI collects them; what is left may close files and has to be dropped
    /// elsewhere.
    pub(super) fn let_go(self, dropped: &mut Vec<P>) -> Option<Box<dyn Any + Send>> {
        match self {
            Self::Picture(picture) => {
                picture.let_go(dropped);
                None
            }
            Self::Card(card) => {
                if let Some(picture) = card.picture {
                    picture.let_go(dropped);
                }
                None
            }
            Self::Pages(pages) => {
                for (_, drawn) in pages.drawn {
                    drawn.picture.let_go(dropped);
                }
                if let Some(cover) = pages.cover {
                    cover.let_go(dropped);
                }
                Some(Box::new(pages.doc))
            }
            Self::Text(doc) => Some(Box::new(doc)),
            Self::Table(doc) => Some(Box::new(doc)),
            Self::Tree(doc) => Some(Box::new(doc)),
            Self::Blocks(blocks) => Some(Box::new(blocks)),
            Self::Web(doc) => Some(Box::new(doc)),
        }
    }
}

/// What a block holds, about.
fn block_bytes(block: &Block) -> usize {
    let rich = |text: &Rich| size_of::<Rich>() + text.text.len() + size_of_val(&*text.runs);
    let content = match block {
        Block::Heading(_, text) | Block::Paragraph(text) | Block::ListItem { text, .. } => {
            rich(text)
        }
        Block::Quote(blocks) => blocks.iter().map(block_bytes).sum(),
        Block::Code(_, text) => text.len(),
        Block::Table { rows, .. } => rows.iter().flatten().map(rich).sum(),
        Block::Picture(bitmap, _) => bitmap.byte_len(),
        Block::PictureMissing(_) | Block::Rule | Block::PageBreak => 0,
    };
    size_of::<Block>() + content
}

/// Which preview of which file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Slot {
    pub id: Identity,
    /// Shown as something else than what it is.
    pub show_as: Option<FileKind>,
}

/// A finished preview that nobody looks at.
pub(super) struct Kept<P> {
    pub preview: Preview<P>,
    pub facts: Vec<Fact>,
    /// With the size and the theme it was made for, and the source.
    pub task: Arc<Task>,
}

/// What a preview costs that holds nothing: the names, the facts and the places it is remembered in.
const ENTRY: usize = 2 << 10;

impl<P> Kept<P> {
    /// Everything that goes away with it.
    fn bytes(&self) -> usize {
        // These read on, so they count their source themselves.
        let counted = matches!(
            self.preview,
            Preview::Text(_) | Preview::Table(_) | Preview::Pages(_)
        );
        let source = self.task.opened.get().filter(|_| !counted);
        ENTRY + self.preview.bytes() + source.map_or(0, |opened| opened.source.held_bytes())
    }
}

/// Finished previews, the least recently used dropped first, counted in bytes. Used on one thread only.
pub(super) struct Store<P> {
    kept: HashMap<Slot, (Kept<P>, usize, u64)>,
    bytes: usize,
    tick: u64,
}

impl<P> Default for Store<P> {
    fn default() -> Self {
        Self {
            kept: HashMap::new(),
            bytes: 0,
            tick: 0,
        }
    }
}

impl<P> Store<P> {
    /// Keeps a preview, and returns what has to go for it: possibly itself.
    pub fn put(&mut self, slot: Slot, new: Kept<P>, limit: usize, most: usize) -> Vec<Kept<P>> {
        let bytes = new.bytes();
        if bytes > limit / 3 {
            return vec![new];
        }
        self.tick += 1;
        self.bytes += bytes;
        let mut gone = Vec::new();
        if let Some((old, bytes, _)) = self.kept.insert(slot, (new, bytes, self.tick)) {
            self.bytes -= bytes;
            gone.push(old);
        }
        gone.extend(self.shrink(limit, most));
        gone
    }

    /// Takes a preview out, to be shown.
    pub fn take(&mut self, slot: &Slot) -> Option<Kept<P>> {
        let (kept, bytes, _) = self.kept.remove(slot)?;
        self.bytes -= bytes;
        Some(kept)
    }

    pub fn has(&self, slot: &Slot) -> bool {
        self.kept.contains_key(slot)
    }

    /// Drops the oldest until no more than `limit` bytes and `most` previews are left.
    pub fn shrink(&mut self, limit: usize, most: usize) -> Vec<Kept<P>> {
        let mut gone = Vec::new();
        while self.bytes > limit || self.kept.len() > most {
            let Some(oldest) = self.oldest(|_| true) else {
                break;
            };
            gone.extend(self.take(&oldest));
        }
        gone
    }

    /// Drops the oldest documents until no more than `most` are left.
    pub fn close_documents(&mut self, most: usize) -> Vec<Kept<P>> {
        let mut gone = Vec::new();
        while self.documents() > most {
            let Some(oldest) = self.oldest(|kept| kept.preview.is_document()) else {
                break;
            };
            gone.extend(self.take(&oldest));
        }
        gone
    }

    /// How many open documents there are.
    pub fn documents(&self) -> usize {
        let all = self.kept.values();
        all.filter(|(kept, ..)| kept.preview.is_document()).count()
    }

    /// Takes out everything that fits.
    pub fn take_all(&mut self, fits: impl Fn(&Slot, &Kept<P>) -> bool) -> Vec<Kept<P>> {
        let fitting = self
            .kept
            .iter()
            .filter(|(slot, (kept, ..))| fits(slot, kept));
        let fitting: Vec<Slot> = fitting.map(|(slot, _)| slot.clone()).collect();
        fitting.iter().filter_map(|slot| self.take(slot)).collect()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.kept.len()
    }

    fn oldest(&self, of: impl Fn(&Kept<P>) -> bool) -> Option<Slot> {
        let of = self.kept.iter().filter(|(_, (kept, ..))| of(kept));
        of.min_by_key(|(_, (.., used))| *used)
            .map(|(slot, _)| slot.clone())
    }
}

/// Small pictures by file, to show something while scrolling back.
pub(super) struct Thumbs<P> {
    all: HashMap<Identity, (Picture<P>, u64)>,
    bytes: usize,
    tick: u64,
}

impl<P> Default for Thumbs<P> {
    fn default() -> Self {
        Self {
            all: HashMap::new(),
            bytes: 0,
            tick: 0,
        }
    }
}

impl<P: Clone> Thumbs<P> {
    /// Keeps a picture, and returns it for showing.
    pub fn put(
        &mut self,
        id: Identity,
        picture: Picture<P>,
        limit: usize,
        dropped: &mut Vec<P>,
    ) -> Picture<P> {
        if picture.bytes() > limit / 3 {
            return picture;
        }
        self.tick += 1;
        self.bytes += picture.bytes();
        let picture = Picture {
            shared: true,
            ..picture
        };
        if let Some((old, _)) = self.all.insert(id, (picture.clone(), self.tick)) {
            self.bytes -= old.bytes();
            dropped.push(old.image);
        }
        self.shrink(limit, dropped);
        picture
    }

    pub fn get(&mut self, id: &Identity) -> Option<Picture<P>> {
        self.tick += 1;
        let (picture, used) = self.all.get_mut(id)?;
        *used = self.tick;
        Some(picture.clone())
    }

    /// Forgets a picture because somebody else owns it now.
    pub fn give(&mut self, id: &Identity) {
        if let Some((picture, _)) = self.all.remove(id) {
            self.bytes -= picture.bytes();
        }
    }

    pub fn shrink(&mut self, limit: usize, dropped: &mut Vec<P>) {
        while self.bytes > limit {
            let oldest = self.all.iter().min_by_key(|(_, (_, used))| *used);
            let Some(oldest) = oldest.map(|(id, _)| id.clone()) else {
                break;
            };
            if let Some((old, _)) = self.all.remove(&oldest) {
                self.bytes -= old.bytes();
                dropped.push(old.image);
            }
        }
    }
}
