//! What single files look like in the icon views: thumbnails, and the large icons that programs and shortcuts have of
//! their own. The icon of the type is there at once (`icons.rs`), and this is drawn in its place when it arrives.
//!
//! Only cells on the screen ask for anything, and what has not begun when they have left it is dropped. Finished pictures
//! stay up to [`MOST_BYTES`]. What is on the screen always stays, so nothing is fetched twice in a circle.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_core::{
    entry::Time,
    error::{Error, ErrorKind, Result},
    job::Cancel,
    path::LocalPath,
};
use bex_platform::{IconOf, Image, Services, ThumbnailRequest};
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedSender},
};
use gpui::{Context, EntityId, ImageFrame, RenderImage, Task};

use crate::listing::IN_VIEW_FOR;

/// The most bytes of pixels that are kept, unless the screen alone has more: some 140 thumbnails of 256 pixels, or 3,600
/// of 48. The graphics card has a copy of those that were drawn.
pub(crate) const MOST_BYTES: usize = 32 << 20;
/// After this long without an icon view on the screen none are kept.
const KEPT_FOR: Duration = Duration::from_secs(30);
/// More files than this without a picture are not remembered once they are out of sight.
const MOST_WITHOUT: usize = 10_000;
/// So many files of a type for which Windows has no thumbnail, and not one for which it has: it is not asked about this
/// type again. It opens each file to find out.
const NONE_FOR_TYPE: u32 = 8;
/// A server that doesn't answer is asked again after this.
const ASK_AGAIN: Duration = Duration::from_secs(15);
/// Icons that are fetched at the same time, from this computer and from others. What the shell was asked for can't be
/// taken back, so only those that will be drawn in a moment are.
const ICONS_AT_ONCE: [usize; 2] = [8, 2];

/// What a file may look like by itself.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct Wanted {
    pub path: LocalPath,
    /// Another time or size is another picture.
    pub modified: Time,
    pub bytes: Option<u64>,
    /// In lower case.
    pub extension: Arc<str>,
    /// The icon of the file, and not a thumbnail of what is in it.
    pub is_icon: bool,
}

/// The size is the longest side, in physical pixels.
type Key = (Rc<Wanted>, u32);

/// A picture to draw.
#[derive(Clone)]
pub(crate) struct Picture {
    pub image: Arc<RenderImage>,
    /// It fills the square it is for. A smaller one is drawn in its own size.
    pub fills: bool,
    /// Of what is in the file. It gets an edge, which an icon doesn't need.
    pub is_thumbnail: bool,
}

#[derive(Default)]
struct Entry {
    image: Option<Arc<RenderImage>>,
    bytes: usize,
    asked: Option<Asked>,
    /// There is none. With a time: perhaps there is one then.
    nothing: Option<Option<Instant>>,
    /// When it was drawn last, by [`Pictures::clock`].
    used: u64,
}

struct Asked {
    number: u64,
    cancel: Cancel,
}

/// What a tab shows.
#[derive(Default)]
struct View {
    /// What it wants, from the top down.
    keys: Vec<Key>,
    /// What it draws, and so what may not be taken away: also pictures of another size, for a moment.
    drawn: HashMap<LocalPath, Key>,
    /// The files are on another computer, and are left alone until they have stayed in sight.
    waits: Option<Task<()>>,
    stayed: bool,
}

struct Arrived {
    number: u64,
    image: Result<Option<Arc<RenderImage>>>,
}

pub(crate) struct Pictures {
    platform: Services,
    known: HashMap<Key, Entry>,
    bytes: usize,
    views: HashMap<EntityId, View>,
    clock: u64,
    /// What was asked for, by its number, and whether it is an icon from this computer or another one.
    asked: HashMap<u64, (Key, Option<bool>)>,
    numbers: u64,
    /// Icons that wait for their turn: on this computer, and on others.
    queues: [VecDeque<Key>; 2],
    /// For each type how many files had no thumbnail. `None`: some have.
    without: HashMap<Arc<str>, Option<u32>>,
    answers: UnboundedSender<Arrived>,
    /// Lets go of everything when nobody looks at icons any more.
    ends: Option<Task<()>>,
    _receive: Task<()>,
}

impl Pictures {
    pub fn new(platform: &Services, cx: &mut Context<Self>) -> Self {
        let (answers, mut arrived) = mpsc::unbounded::<Arrived>();
        let receive = cx.spawn(async move |this, cx| {
            while let Some(first) = arrived.next().await {
                // They come in bursts. One redraw for all that are here.
                let mut batch = vec![first];
                while let Ok(next) = arrived.try_recv() {
                    batch.push(next);
                }
                if this
                    .update(cx, |pictures, cx| pictures.arrived(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            platform: platform.clone(),
            known: HashMap::new(),
            bytes: 0,
            views: HashMap::new(),
            clock: 0,
            asked: HashMap::new(),
            numbers: 0,
            queues: Default::default(),
            without: HashMap::new(),
            answers,
            ends: None,
            _receive: receive,
        }
    }

    /// The tab shows these files now, from the top down, and nothing else: asks for the pictures that aren't here, and
    /// says what to draw. `far`: they are on another computer.
    pub fn in_view(
        &mut self,
        tab: EntityId,
        files: &[Option<Rc<Wanted>>],
        size: u32,
        far: bool,
        cx: &mut Context<Self>,
    ) -> Vec<Option<Picture>> {
        self.clock += 1;
        self.ends = None;
        let clock = self.clock;
        let mut view = self.views.remove(&tab).unwrap_or_default();
        let keys: Vec<Key> = (files.iter().flatten())
            .map(|wanted| (wanted.clone(), size))
            .collect();
        let is_new = keys != view.keys;
        let before = std::mem::replace(&mut view.keys, keys);
        if is_new {
            (view.waits, view.stayed) = (None, false);
        }
        let mut drawn = HashMap::with_capacity(view.keys.len());
        let pictures = files.iter().map(|wanted| {
            let key = (wanted.clone()?, size);
            // What was drawn for this file so far, in another size or before it changed.
            let key = match self.known.get(&key) {
                Some(Entry { image: Some(_), .. }) => key,
                Some(Entry {
                    nothing: Some(_), ..
                }) => return None,
                _ => view.drawn.get(&key.0.path)?.clone(),
            };
            let entry = self.known.get_mut(&key)?;
            entry.used = clock;
            let image = entry.image.clone()?;
            let pixels = image.size(0);
            let longest = pixels.width.max(pixels.height).0;
            let picture = Picture {
                fills: longest >= key.1 as i32,
                is_thumbnail: !key.0.is_icon,
                image,
            };
            drawn.insert(key.0.path.clone(), key);
            Some(picture)
        });
        let pictures = pictures.collect();
        view.drawn = drawn;
        let wanted = view.keys.clone();
        let asks = !far || view.stayed;
        if !asks && view.waits.is_none() && wanted.iter().any(|key| self.is_missing(key, cx)) {
            let wait = cx.background_executor().timer(IN_VIEW_FOR);
            view.waits = Some(cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |pictures, cx| {
                    if let Some(view) = pictures.views.get_mut(&tab) {
                        view.stayed = true;
                        let keys = view.keys.clone();
                        pictures.ask(keys, true, cx);
                    }
                })
                .ok();
            }));
        }
        self.views.insert(tab, view);
        if is_new {
            self.drop_unseen(before);
        }
        if asks {
            self.ask(wanted, far, cx);
        }
        pictures
    }

    /// The tab shows no icons any more.
    pub fn leave(&mut self, tab: EntityId, cx: &mut Context<Self>) {
        let Some(view) = self.views.remove(&tab) else {
            return;
        };
        self.drop_unseen(view.keys);
        if self.views.is_empty() {
            let wait = cx.background_executor().timer(KEPT_FOR);
            self.ends = Some(cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |pictures, cx| pictures.let_go(0, cx)).ok();
            }));
        }
    }

    /// Forgets everything: another program may make thumbnails now.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        for (_, entry) in self.known.drain() {
            if let Some(asked) = entry.asked {
                asked.cancel.cancel();
            }
            if let Some(image) = entry.image {
                cx.drop_image(image, None);
            }
        }
        self.bytes = 0;
        self.without.clear();
        self.queues = Default::default();
        for view in self.views.values_mut() {
            (view.keys, view.drawn) = Default::default();
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        let all = self.known.values().map(|entry| entry.bytes).sum();
        assert_eq!(self.bytes, all);
        all
    }

    /// How many pictures the tabs draw.
    #[cfg(test)]
    pub fn drawn(&self) -> usize {
        self.views.values().map(|view| view.drawn.len()).sum()
    }

    fn is_seen(&self, key: &Key) -> bool {
        self.views.values().any(|view| view.keys.contains(key))
    }

    /// Whether somebody has to be asked for it.
    fn is_missing(&self, (wanted, size): &Key, cx: &Context<Self>) -> bool {
        if !wanted.is_icon && self.without.get(&wanted.extension) == Some(&Some(NONE_FOR_TYPE)) {
            return false;
        }
        let Some(entry) = self.known.get(&(wanted.clone(), *size)) else {
            return true;
        };
        let nothing = entry
            .nothing
            .is_some_and(|until| until.is_none_or(|until| cx.background_executor().now() < until));
        entry.image.is_none() && entry.asked.is_none() && !nothing
    }

    /// Asks for those of these that nobody has asked for.
    fn ask(&mut self, keys: Vec<Key>, far: bool, cx: &mut Context<Self>) {
        // The newest request goes first, so the last one is for the top of the list.
        for key in keys.into_iter().rev() {
            if !self.is_missing(&key, cx) {
                continue;
            }
            let queue = &mut self.queues[usize::from(far)];
            if key.0.is_icon {
                if !queue.contains(&key) {
                    queue.push_front(key);
                }
                continue;
            }
            let cancel = Cancel::new();
            let number = self.note(&key, cancel.clone(), None);
            let request = ThumbnailRequest {
                path: key.0.path.clone(),
                size: key.1,
                cached_only: false,
                cancel,
            };
            let answers = self.answers.clone();
            let reply = move |image: Result<Image>| {
                // Here and not on the main thread.
                let image = image.map(to_render_image);
                answers.unbounded_send(Arrived { number, image }).ok();
            };
            self.platform.thumbnails.thumbnail(request, Box::new(reply));
        }
        self.next_icons();
    }

    fn next_icons(&mut self) {
        for far in [false, true] {
            let place = usize::from(far);
            let is_one = |(_, icon): &&(Key, Option<bool>)| *icon == Some(far);
            let mut fetching = self.asked.values().filter(is_one).count();
            while fetching < ICONS_AT_ONCE[place]
                && let Some(key) = self.queues[place].pop_front()
            {
                fetching += 1;
                let number = self.note(&key, Cancel::new(), Some(far));
                let answers = self.answers.clone();
                let reply = move |image: Result<Arc<Image>>| {
                    let image = image.map(|image| to_render_image(Image::clone(&image)));
                    answers.unbounded_send(Arrived { number, image }).ok();
                };
                let of = IconOf::Item(key.0.path.clone());
                self.platform.icons.icon(of, key.1, Box::new(reply));
            }
        }
    }

    fn note(&mut self, key: &Key, cancel: Cancel, icon: Option<bool>) -> u64 {
        self.numbers += 1;
        let number = self.numbers;
        let entry = self.known.entry(key.clone()).or_default();
        entry.asked = Some(Asked { number, cancel });
        entry.nothing = None;
        self.asked.insert(number, (key.clone(), icon));
        number
    }

    /// Takes requests back for what nobody sees any more.
    fn drop_unseen(&mut self, keys: Vec<Key>) {
        let seen: HashSet<Key> = (self.views.values())
            .flat_map(|view| view.keys.iter().cloned())
            .collect();
        for queue in &mut self.queues {
            queue.retain(|key| seen.contains(key));
        }
        for key in keys {
            if seen.contains(&key) {
                continue;
            }
            // An icon comes anyway, and is kept for the way back.
            if let Some(entry) = self.known.get_mut(&key)
                && !key.0.is_icon
                && let Some(asked) = entry.asked.take()
            {
                asked.cancel.cancel();
                self.known.remove(&key);
            }
        }
    }

    fn arrived(&mut self, batch: Vec<Arrived>, cx: &mut Context<Self>) {
        let mut any = false;
        for Arrived { number, image } in batch {
            let Some((key, _)) = self.asked.remove(&number) else {
                continue;
            };
            let seen = self.is_seen(&key);
            let Some(entry) = self.known.get_mut(&key) else {
                continue;
            };
            if entry.asked.as_ref().map(|asked| asked.number) != Some(number) {
                continue; // it was taken back, and perhaps asked for again since
            }
            entry.asked = None;
            let image = image.and_then(|image| image.ok_or_else(Error::unsupported));
            match image {
                Ok(image) => {
                    entry.bytes = image.as_bytes(0).map_or(0, <[u8]>::len);
                    self.bytes += entry.bytes;
                    entry.used = self.clock;
                    entry.image = Some(image);
                    if !key.0.is_icon {
                        self.without.insert(key.0.extension.clone(), None);
                    }
                    any |= seen;
                }
                // Too many were waiting. Whoever sees it asks again.
                Err(error) if error.is_cancelled() => {
                    self.known.remove(&key);
                    any |= seen;
                }
                Err(error) => {
                    let again = error.kind() == ErrorKind::Offline;
                    let again = again.then(|| cx.background_executor().now() + ASK_AGAIN);
                    entry.nothing = Some(again);
                    if error.kind() == ErrorKind::Unsupported && !key.0.is_icon {
                        let type_ = key.0.extension.clone();
                        if let Some(count) = self.without.entry(type_).or_insert(Some(0)) {
                            *count = (*count + 1).min(NONE_FOR_TYPE);
                        }
                    }
                }
            }
        }
        self.next_icons();
        self.let_go(MOST_BYTES, cx);
        if any {
            cx.notify();
        }
    }

    /// Lets go of the pictures that were not seen for the longest time, until no more than so many bytes are left. Those on
    /// the screen stay.
    fn let_go(&mut self, most: usize, cx: &mut Context<Self>) {
        if self.bytes <= most && self.known.len() <= MOST_WITHOUT {
            return;
        }
        let seen: HashSet<&Key> = (self.views.values())
            .flat_map(|view| view.keys.iter().chain(view.drawn.values()))
            .collect();
        let unseen = |(key, entry): &(&Key, &Entry)| entry.asked.is_none() && !seen.contains(key);
        let mut unseen: Vec<_> = (self.known.iter().filter(unseen))
            .map(|(key, entry)| (entry.used, key.clone()))
            .collect();
        unseen.sort_by_key(|(used, _)| *used);
        for (_, key) in unseen {
            let with_picture = self.known.get(&key).is_some_and(|entry| entry.bytes > 0);
            if with_picture && self.bytes <= most {
                continue;
            }
            if !with_picture && self.known.len() <= MOST_WITHOUT {
                continue;
            }
            let entry = self.known.remove(&key).unwrap_or_default();
            self.bytes -= entry.bytes;
            if let Some(image) = entry.image {
                // Or its texture stays on the graphics card for good.
                cx.drop_image(image, None);
            }
        }
    }
}

/// `None` for an empty picture. Takes the pixels as they are.
fn to_render_image(image: Image) -> Option<Arc<RenderImage>> {
    let (width, height) = (image.width, image.height);
    match ImageFrame::from_bgra(width, height, image.pixels, Duration::ZERO) {
        Ok(frame) => Some(Arc::new(RenderImage::from_frames([frame]))),
        Err(error) => {
            log::warn!("cannot show a picture: {error:#}");
            None
        }
    }
}
