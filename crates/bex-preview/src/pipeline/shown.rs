//! What a preview shows, with the UI's pictures in it, and the store of finished ones.

use std::{
    any::Any,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use super::load::Task;
use crate::{
    api::{Bitmap, Cancel, Content, Fact, Fail, FileKind, Identity, PagedDoc},
    audio::SoundInfo,
    model::{Block, InfoCard, TableDoc, TextDoc, TreeDoc, WebDoc},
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
    /// A sound, for a player.
    Sound(Sound<P>),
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

/// A sound and its cover.
pub struct Sound<P> {
    /// What it says about itself, and its file.
    pub info: Arc<SoundInfo>,
    /// The cover.
    pub cover: Option<Picture<P>>,
    /// There is a cover, and it follows.
    pub cover_follows: bool,
    /// The colour of the cover, as red, green and blue.
    pub tint: Option<[u8; 3]>,
}

/// A document and the pages of it that have been drawn.
pub struct Pages<P> {
    /// For the number of pages, their sizes and titles.
    pub doc: Arc<dyn PagedDoc>,
    pub(super) drawn: HashMap<usize, Drawn<P>>,
    pub(super) failed: HashSet<usize>,
    /// Pages that can't get any better.
    pub(super) finished: HashSet<usize>,
    /// Stands for the first page until that is drawn.
    pub(super) cover: Option<Picture<P>>,
    /// `cover` is from the last time that the document was open.
    pub(super) cover_is_kept: bool,
    /// The document is closed, and this is what was kept of it: what kind it is, `cover`, and the sizes of its pages.
    pub(super) remembered: Option<FileKind>,
}

/// More pages than this are not remembered: 80 KB.
const MOST_PAGES: usize = 10_000;

/// The sizes of the pages of a document that is closed, so that it is laid out as it was. Nothing can be drawn from it.
struct Remembered(Box<[(f32, f32)]>);

impl PagedDoc for Remembered {
    fn page_count(&self) -> usize {
        self.0.len()
    }

    fn page_size(&self, page: usize) -> (f32, f32) {
        self.0.get(page).copied().unwrap_or((595.0, 842.0))
    }

    fn render(&self, _: usize, _: (u16, u16), _: &Cancel) -> Result<Bitmap, Fail> {
        Err(Fail::Unsupported)
    }

    fn text(&self, _: usize, _: &Cancel) -> Result<String, Fail> {
        Err(Fail::Unsupported)
    }

    fn byte_len(&self) -> usize {
        size_of_val(&*self.0)
    }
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
            finished: HashSet::new(),
            cover: None,
            cover_is_kept: false,
            remembered: None,
        }
    }

    /// Whether only the first page is there, from the last time, while the document is opened again. Nothing else can be
    /// drawn until then.
    pub fn is_remembered(&self) -> bool {
        self.remembered.is_some()
    }

    /// The picture of the first page, taken out.
    pub(super) fn take_first(&mut self) -> Option<Picture<P>> {
        let drawn = self.drawn.remove(&0).map(|drawn| drawn.picture);
        drawn.or_else(|| self.cover.take())
    }

    /// What is worth keeping of a document that is about to be closed: how its first page looks. The picture is taken
    /// out of this one.
    pub(super) fn remember(&mut self, kind: FileKind) -> Option<Self> {
        let count = self.doc.page_count();
        if !(1..=MOST_PAGES).contains(&count) {
            return None;
        }
        let first = self.take_first()?;
        let sizes = (0..count).map(|page| self.doc.page_size(page)).collect();
        Some(Self {
            cover: Some(first),
            remembered: Some(kind),
            ..Self::new(Arc::new(Remembered(sizes)))
        })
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

    /// A page can't be drawn. What was kept of the first one from the last time doesn't stay behind the words that say so:
    /// it may be of another file.
    pub(super) fn fail(&mut self, page: usize, dropped: &mut Vec<P>) {
        self.failed.insert(page);
        if page == 0
            && self.cover_is_kept
            && let Some(cover) = self.cover.take()
        {
            cover.let_go(dropped);
        }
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
        self.finished.remove(&page);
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
        let cover = self.cover.as_ref().map_or(0, Picture::bytes);
        let drawn = self.drawn.values().map(|d| d.picture.bytes());
        cover + drawn.sum::<usize>()
    }

    fn let_go(self, dropped: &mut Vec<P>) -> Arc<dyn PagedDoc> {
        for (_, drawn) in self.drawn {
            drawn.picture.let_go(dropped);
        }
        if let Some(cover) = self.cover {
            cover.let_go(dropped);
        }
        self.doc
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
            Content::Sound(sound) => Self::Sound(Sound {
                tint: sound.info.tint,
                info: sound.info,
                cover: sound.cover.map(|cover| Picture::new(cover, convert)),
                cover_follows: sound.cover_follows,
            }),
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
            Self::Web(doc) => doc.bytes.len() + doc.source.byte_len(),
            Self::Sound(sound) => {
                sound.info.byte_len() + sound.cover.as_ref().map_or(0, Picture::bytes)
            }
            Self::Card(card) => card.picture.as_ref().map_or(0, Picture::bytes),
            Self::Blocks(blocks) => blocks.iter().map(Block::byte_len).sum(),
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
            Self::Sound(sound) => {
                if let Some(cover) = sound.cover {
                    cover.let_go(dropped);
                }
                Some(Box::new(sound.info))
            }
            Self::Pages(pages) => Some(Box::new(pages.let_go(dropped))),
            Self::Text(doc) => Some(Box::new(doc)),
            Self::Table(doc) => Some(Box::new(doc)),
            Self::Tree(doc) => Some(Box::new(doc)),
            Self::Blocks(blocks) => Some(Box::new(blocks)),
            Self::Web(doc) => Some(Box::new(doc)),
        }
    }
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
        // A text counts its source itself: it may read from another one, such as what a .gz unpacks to.
        let counted = matches!(self.preview, Preview::Text(_));
        let source = self.task.opened.get().filter(|_| !counted);
        ENTRY + self.preview.bytes() + source.map_or(0, |opened| opened.source.held_bytes())
    }
}

/// What was on screen of a document that is closed: its first page, and the facts.
pub(super) struct Cover<P> {
    pub pages: Pages<P>,
    pub facts: Vec<Fact>,
}

/// Finished previews and covers, the least recently used dropped first, counted in bytes together. Used on one thread
/// only.
pub(super) struct Store<P> {
    kept: HashMap<Slot, (Kept<P>, usize, u64)>,
    covers: HashMap<Slot, (Cover<P>, usize, u64)>,
    bytes: usize,
    tick: u64,
}

impl<P> Default for Store<P> {
    fn default() -> Self {
        Self {
            kept: HashMap::new(),
            covers: HashMap::new(),
            bytes: 0,
            tick: 0,
        }
    }
}

impl<P> Store<P> {
    /// Keeps a preview, and returns what has to go for it: possibly itself.
    pub fn put(
        &mut self,
        slot: Slot,
        new: Kept<P>,
        limit: usize,
        most: usize,
        dropped: &mut Vec<P>,
    ) -> Vec<Kept<P>> {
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
        gone.extend(self.shrink(limit, most, dropped));
        gone
    }

    /// Keeps the first page of a document, and returns what has to go for it.
    pub fn put_cover(
        &mut self,
        slot: Slot,
        new: Cover<P>,
        limit: usize,
        most: usize,
        dropped: &mut Vec<P>,
    ) -> Vec<Kept<P>> {
        let bytes = ENTRY + new.pages.doc.byte_len() + new.pages.bytes();
        if bytes > limit / 3 {
            new.pages.let_go(dropped);
            return Vec::new();
        }
        self.tick += 1;
        self.bytes += bytes;
        if let Some((old, bytes, _)) = self.covers.insert(slot, (new, bytes, self.tick)) {
            self.bytes -= bytes;
            old.pages.let_go(dropped);
        }
        self.shrink(limit, most, dropped)
    }

    pub fn has_cover(&self, slot: &Slot) -> bool {
        self.covers.contains_key(slot)
    }

    /// Takes a cover out, to be shown.
    pub fn take_cover(&mut self, slot: &Slot) -> Option<Cover<P>> {
        let (cover, bytes, _) = self.covers.remove(slot)?;
        self.bytes -= bytes;
        Some(cover)
    }

    /// Drops the covers of what this file was before it changed.
    pub fn forget_older(&mut self, now: &Identity, dropped: &mut Vec<P>) {
        let older = |slot: &&Slot| slot.id.location == now.location && slot.id != *now;
        let older: Vec<Slot> = self.covers.keys().filter(older).cloned().collect();
        for slot in older {
            if let Some(cover) = self.take_cover(&slot) {
                cover.pages.let_go(dropped);
            }
        }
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
    pub fn shrink(&mut self, limit: usize, most: usize, dropped: &mut Vec<P>) -> Vec<Kept<P>> {
        let mut gone = Vec::new();
        while self.bytes > limit || self.kept.len() + self.covers.len() > most {
            let covers = self.covers.iter().map(|(slot, (.., used))| (*used, slot));
            let cover = covers.min_by_key(|(used, _)| *used);
            let kept = self.oldest(|_| true);
            let used = |slot: &Slot| self.kept.get(slot).map_or(u64::MAX, |(.., used)| *used);
            match (kept, cover) {
                (Some(kept), cover) if cover.is_none_or(|(than, _)| used(&kept) < than) => {
                    gone.extend(self.take(&kept));
                }
                (_, Some((_, cover))) => {
                    let cover = cover.clone();
                    if let Some(cover) = self.take_cover(&cover) {
                        cover.pages.let_go(dropped);
                    }
                }
                _ => break,
            }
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
