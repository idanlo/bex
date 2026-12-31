//! Icons from the shell, as pictures the list can draw at once.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use bex_core::error::Result;
use bex_platform::{IconOf, Image, Services};
use bex_ui::{IconName, IconSource};
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedSender},
};
use gpui::{Context, EntityId, ImageFrame, RenderImage, Task};

use crate::rows::Row;

/// Icons of single files are forgotten when there are more than this and nobody shows them.
const MOST: usize = 3000;

/// Files on other computers whose icons are fetched at the same time. The shell has one thread for them, and what it was
/// asked for can't be taken back.
const FAR_AT_ONCE: usize = 2;
/// How long icons from other computers are gathered before they are drawn, twice as long each time while more are on their
/// way: a screen of them from a quick server is drawn in a few steps, and one from a slow server twice a second. The last
/// ones wait for nothing.
const GATHER: Duration = Duration::from_millis(100);
const GATHER_MOST: Duration = Duration::from_millis(500);

/// An icon that may still be on its way.
#[derive(Clone)]
pub(crate) struct IconHandle(Rc<Shown>);

struct Shown {
    source: RefCell<IconSource>,
    /// What the shell is to be asked for once the row has stayed in view.
    later: RefCell<Option<Key>>,
    /// It has stayed, and waits for its turn.
    queued: Cell<bool>,
    /// The size that `source` was made for, in physical pixels.
    made_for: Cell<u32>,
    /// `source` is what the shell answered, and not what stands in for it.
    arrived: Cell<bool>,
}

impl IconHandle {
    pub fn new(source: impl Into<IconSource>) -> Self {
        Self(Rc::new(Shown {
            source: RefCell::new(source.into()),
            later: RefCell::default(),
            queued: Cell::default(),
            made_for: Cell::default(),
            arrived: Cell::default(),
        }))
    }

    /// What to draw now.
    pub fn source(&self) -> IconSource {
        self.0.source.borrow().clone()
    }

    /// Whether it is as large as it was asked for. The largest icon of some types is smaller.
    pub fn fills(&self) -> bool {
        match &*self.0.source.borrow() {
            IconSource::Image(image) => {
                let size = image.size(0);
                size.width.max(size.height).0 as u32 >= self.0.made_for.get()
            }
            IconSource::Glyph(_) => true,
        }
    }

    /// Whether nobody has asked for the item's own icon yet: see [`Icons::get_later`].
    pub fn is_later(&self) -> bool {
        self.0.later.borrow().is_some() && !self.0.queued.get()
    }

    fn show(&self, image: Arc<RenderImage>, size: u32) {
        self.0.made_for.set(size);
        *self.0.source.borrow_mut() = image.into();
    }
}

type Key = (IconOf, u32);
type Answer = (Key, Result<Option<Arc<RenderImage>>>);

/// Every icon that was asked for. Observe it to draw again when icons arrive.
pub(crate) struct Icons {
    platform: Services,
    icons: HashMap<Key, IconHandle>,
    /// Files that show the icon of their type until their own is here.
    stand_ins: HashSet<Key>,
    /// Icons that nobody holds and that have to be here before somebody asks: see [`Icons::keep`].
    kept: HashSet<Key>,
    /// Icons to fetch from other computers, and the tab that shows them.
    queue: VecDeque<(EntityId, IconHandle)>,
    /// Those that are being fetched.
    fetching: HashSet<Key>,
    /// Those that are here and not drawn yet.
    gathered: Vec<(Key, Arc<RenderImage>)>,
    gather_for: Duration,
    gathering: Option<Task<()>>,
    /// The size in the icon views, or 0 before there were any, and the sizes before it that may still be here.
    large: u32,
    large_before: Vec<u32>,
    /// A transparent picture.
    nothing: IconSource,
    answers: UnboundedSender<Answer>,
    _receive: Task<()>,
}

impl Icons {
    pub fn new(platform: &Services, cx: &mut Context<Self>) -> Self {
        let (answers, mut arrived) = mpsc::unbounded::<Answer>();
        let receive = cx.spawn(async move |this, cx| {
            while let Some(first) = arrived.next().await {
                // They come in bursts. One redraw for all that are here.
                let mut batch = vec![first];
                while let Ok(next) = arrived.try_recv() {
                    batch.push(next);
                }
                if this
                    .update(cx, |icons, cx| icons.arrived(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            platform: platform.clone(),
            icons: HashMap::new(),
            stand_ins: HashSet::new(),
            kept: HashSet::new(),
            queue: VecDeque::new(),
            fetching: HashSet::new(),
            gathered: Vec::new(),
            gather_for: GATHER,
            gathering: None,
            large: 0,
            large_before: Vec::new(),
            nothing: to_render_image(&Image {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            })
            .map_or(IconName::Folder.into(), IconSource::from),
            answers,
            _receive: receive,
        }
    }

    /// The icon of something, `size` physical pixels wide. Asks the shell the first time.
    pub fn get(&mut self, of: IconOf, size: u32) -> IconHandle {
        let icon = self.get_later(of, size);
        let key = icon.0.later.take();
        if let Some(key) = key {
            self.ask(key);
        }
        icon
    }

    /// Asks for an icon that a menu will show, and keeps it: a menu is drawn once, when it opens, and waits for nothing.
    /// [`arrived_icon`](Self::arrived_icon) has it from then on, also after the types of files have changed.
    pub fn keep(&mut self, of: IconOf, size: u32) {
        self.kept.insert((of.clone(), size));
        self.get(of, size);
    }

    /// The icon if the shell has answered, and never one that stands in for it. Asks for nothing.
    pub fn arrived_icon(&self, of: &IconOf, size: u32) -> Option<IconSource> {
        let icon = self.icons.get(&(of.clone(), size))?;
        icon.0.arrived.get().then(|| icon.source())
    }

    /// The same for something on another computer. What an item there looks like by itself is only asked for by
    /// [`fetch`](Self::fetch); until then it shows the icon of its type. Icons of types come at once.
    pub fn get_later(&mut self, of: IconOf, size: u32) -> IconHandle {
        let key = (of, size);
        if let Some(icon) = self.icons.get(&key) {
            return icon.clone();
        }
        if self.icons.len() >= MOST {
            let kept = &self.kept;
            self.icons
                .retain(|key, icon| Rc::strong_count(&icon.0) > 1 || kept.contains(key));
            self.stand_ins.retain(|key| self.icons.contains_key(key));
        }
        if let Some(extension) = own_icon(&key.0) {
            // Touches no file, and comes before the icons of single files.
            self.get(IconOf::Extension(extension), size);
            self.stand_ins.insert(key.clone());
        }
        let (source, made_for) = self.stand_in(&key);
        let icon = IconHandle::new(source);
        icon.0.made_for.set(made_for);
        self.icons.insert(key.clone(), icon.clone());
        match &key.0 {
            IconOf::Item(_) => *icon.0.later.borrow_mut() = Some(key),
            _ => self.ask(key),
        }
        // What stands in for types that nobody has seen yet. Asked for before a folder has one, and after the icon that
        // somebody is waiting for.
        let any_file = (IconOf::Extension("".into()), size);
        if !self.icons.contains_key(&any_file) {
            self.get(any_file.0, size);
        }
        icon
    }

    /// Fetches the own icons of rows that have stayed in view, a few at a time and drawn together. `tab` shows them.
    pub fn fetch(&mut self, tab: EntityId, icons: Vec<IconHandle>) {
        for icon in icons {
            if !icon.0.queued.replace(true) {
                self.queue.push_back((tab, icon));
            }
        }
        self.fetch_next();
    }

    /// Asks for all icons that were left for later: their rows are on this computer after all.
    pub fn fetch_now(&mut self, rows: &[Rc<Row>]) {
        for row in rows {
            let key = row.icon.0.later.take();
            if let Some(key) = key {
                self.ask(key);
            }
        }
    }

    /// The tab shows these rows now. Icons of others that it asked for are not fetched any more.
    pub fn only_for(&mut self, tab: EntityId, rows: &[Rc<Row>]) {
        self.queue.retain(|(whose, icon)| {
            let shows = |row: &Rc<Row>| Rc::ptr_eq(&row.icon.0, &icon.0);
            let stays = *whose != tab || rows.iter().any(shows);
            icon.0.queued.set(stays);
            stays
        });
    }

    fn fetch_next(&mut self) {
        while self.fetching.len() < FAR_AT_ONCE {
            let Some((_, icon)) = self.queue.pop_front() else {
                return;
            };
            icon.0.queued.set(false);
            // Somebody else may have asked for it meanwhile.
            let key = icon.0.later.take();
            if let Some(key) = key {
                self.fetching.insert(key.clone());
                self.ask(key);
            }
        }
    }

    fn ask(&self, key: Key) {
        let answers = self.answers.clone();
        let size = key.1;
        let of = key.0.clone();
        self.platform.icons.icon(
            of,
            size,
            Box::new(move |image| {
                // Here and not on the main thread: it copies the pixels.
                let image = image.map(|image| to_render_image(&image));
                answers.unbounded_send((key, image)).ok();
            }),
        );
    }

    /// What to show until the icon is here: the one of its type if that is known, or else the one of any file, and
    /// otherwise nothing. A glyph would be another picture that flashes by. Only folders look like folders.
    fn stand_in(&self, (of, size): &Key) -> (IconSource, u32) {
        // In the icon views: the one that was there before the size changed.
        if *size == self.large {
            let before = self.large_before.iter().rev();
            let mut before = before.filter_map(|size| self.icons.get(&(of.clone(), *size)));
            if let Some(before) = before.next() {
                return (before.source(), before.0.made_for.get());
            }
        }
        let known = |of: IconOf| Some((self.icons.get(&(of, *size))?.source(), *size));
        match of {
            IconOf::Folder
            | IconOf::LinkArrow
            | IconOf::NetworkDrive { .. }
            | IconOf::RecycleBin
            | IconOf::Program { .. } => None,
            IconOf::Item(_) => match own_icon(of) {
                Some(extension) => known(IconOf::Extension(extension)),
                None => known(IconOf::Folder),
            },
            IconOf::Extension(_) => known(IconOf::Extension("".into())),
        }
        .unwrap_or_else(|| (self.nothing.clone(), 1))
    }

    /// The icon views show icons of this size from now on. Those of the sizes before are only kept until the new ones are
    /// here: a hundred types in all sizes that the wheel goes through would be 100 MB.
    pub fn show_large(&mut self, size: u32) {
        let before = std::mem::replace(&mut self.large, size);
        if before != size {
            self.large_before
                .retain(|other| *other != size && *other != before);
            if before != 0 {
                self.large_before.push(before);
            }
        }
    }

    /// Lets go of icons of other sizes that no row holds any more.
    fn drop_large(&mut self, cx: &mut Context<Self>) {
        if self.large_before.is_empty() {
            return;
        }
        let (sizes, kept) = (&self.large_before, &self.kept);
        let mut dropped = Vec::new();
        self.icons.retain(|key, icon| {
            let is_free = || {
                Rc::strong_count(&icon.0) == 1
                    && match &*icon.0.source.borrow() {
                        // Another one shows it until its own is here.
                        IconSource::Image(image) => Arc::strong_count(image) == 1,
                        IconSource::Glyph(_) => true,
                    }
            };
            let stays = !sizes.contains(&key.1) || kept.contains(key) || !is_free();
            if !stays && let IconSource::Image(image) = icon.source() {
                dropped.push(image);
            }
            stays
        });
        for image in dropped {
            cx.drop_image(image, None);
        }
        let left: HashSet<u32> = self.icons.keys().map(|(_, size)| *size).collect();
        self.large_before.retain(|size| left.contains(size));
    }

    fn arrived(&mut self, batch: Vec<Answer>, cx: &mut Context<Self>) {
        let mut any = false;
        for (key, image) in batch {
            let far = self.fetching.remove(&key);
            match image {
                Ok(Some(image)) if far => self.gathered.push((key, image)),
                Ok(Some(image)) => any |= self.show(&key, image),
                Err(error) if far && error.is_cancelled() => {
                    if let Some(icon) = self.icons.get(&key) {
                        *icon.0.later.borrow_mut() = Some(key);
                    }
                }
                // Too many were waiting: whoever shows it asks again.
                Err(error) if error.is_cancelled() => {
                    self.icons.remove(&key);
                    if self.kept.contains(&key) {
                        self.get(key.0, key.1);
                    }
                }
                Ok(None) => {}
                Err(error) => log::debug!("no icon for {:?}: {error}", key.0),
            }
        }
        self.fetch_next();
        if self.fetching.is_empty() && self.queue.is_empty() {
            self.gather_for = GATHER;
            any |= self.show_gathered();
        } else if !self.gathered.is_empty() && self.gathering.is_none() {
            let wait = cx.background_executor().timer(self.gather_for);
            self.gather_for = (self.gather_for * 2).min(GATHER_MOST);
            self.gathering = Some(cx.spawn(async move |this, cx| {
                wait.await;
                this.update(cx, |icons, cx| {
                    if icons.show_gathered() {
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
        self.drop_large(cx);
        if any {
            cx.notify();
        }
    }

    /// Puts a picture into its icon, and into those that it stands in for. Returns whether anybody has one of them.
    fn show(&mut self, key: &Key, image: Arc<RenderImage>) -> bool {
        self.stand_ins.remove(key);
        let Some(icon) = self.icons.get(key) else {
            return false;
        };
        icon.show(image.clone(), key.1);
        icon.0.arrived.set(true);
        if let (IconOf::Extension(extension), size) = key {
            for waiting in &self.stand_ins {
                if waiting.1 == *size
                    && own_icon(&waiting.0).as_ref() == Some(extension)
                    && let Some(icon) = self.icons.get(waiting)
                {
                    icon.show(image.clone(), *size);
                }
            }
        }
        true
    }

    fn show_gathered(&mut self) -> bool {
        self.gathering = None;
        let all = std::mem::take(&mut self.gathered).into_iter();
        all.fold(false, |any, (key, image)| self.show(&key, image) | any)
    }

    /// Forgets everything: file associations changed. Asks again for what is kept.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.icons.clear();
        self.stand_ins.clear();
        self.queue.clear();
        self.gathered.clear();
        self.platform.icons.clear();
        for (of, size) in self.kept.clone() {
            self.get(of, size);
        }
        cx.notify();
    }
}

/// The extension of an item whose type gives each file an icon of its own. `None` for folders and drives, and for whatever
/// is no single item.
fn own_icon(of: &IconOf) -> Option<Arc<str>> {
    let IconOf::Item(path) = of else {
        return None;
    };
    let extension = String::from_utf8_lossy(path.file_name()?.extension()).to_lowercase();
    let own = IconOf::OWN_ICONS.contains(&extension.as_str());
    own.then(|| extension.into())
}

/// `None` for an empty picture.
pub(crate) fn to_render_image(image: &Image) -> Option<Arc<RenderImage>> {
    let frame = ImageFrame::from_bgra(
        image.width,
        image.height,
        image.pixels.clone(),
        Duration::ZERO,
    );
    match frame {
        Ok(frame) => Some(Arc::new(RenderImage::from_frames([frame]))),
        Err(error) => {
            log::warn!("cannot show an icon: {error:#}");
            None
        }
    }
}
