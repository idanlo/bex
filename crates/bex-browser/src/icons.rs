//! Icons from the shell, as pictures the list can draw at once.

use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc, time::Duration};

use bex_core::{error::Result, path::LocalPath};
use bex_platform::{IconOf, Image, Services};
use bex_ui::{IconName, IconSource};
use futures::{
    StreamExt as _,
    channel::mpsc::{self, UnboundedSender},
};
use gpui::{Context, ImageFrame, RenderImage, Task};

/// Icons of single files are forgotten when there are more than this and nobody shows them.
const MOST: usize = 3000;

/// An icon that may still be on its way.
#[derive(Clone)]
pub(crate) struct IconHandle(Rc<RefCell<IconSource>>);

impl IconHandle {
    pub fn new(source: impl Into<IconSource>) -> Self {
        Self(Rc::new(RefCell::new(source.into())))
    }

    /// What to draw now.
    pub fn source(&self) -> IconSource {
        self.0.borrow().clone()
    }
}

type Key = (IconOf, u32);
type Answer = (Key, Result<Option<Arc<RenderImage>>>);

/// Every icon that was asked for. Observe it to draw again when icons arrive.
pub(crate) struct Icons {
    platform: Services,
    icons: HashMap<Key, IconHandle>,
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
        let key = (of, size);
        if let Some(icon) = self.icons.get(&key) {
            return icon.clone();
        }
        if self.icons.len() >= MOST {
            self.icons.retain(|_, icon| Rc::strong_count(&icon.0) > 1);
        }
        let icon = IconHandle::new(self.stand_in(&key));
        self.icons.insert(key.clone(), icon.clone());
        let answers = self.answers.clone();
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
        icon
    }

    /// What to show until the icon is here: the general one of its type if that is known, and otherwise nothing. A
    /// glyph would be another picture that flashes by.
    fn stand_in(&self, (of, size): &Key) -> IconSource {
        let known = |of: IconOf| Some(self.icons.get(&(of, *size))?.source());
        let extension = |path: &LocalPath| {
            let name = path.file_name()?;
            Some(String::from_utf8_lossy(name.extension()).to_lowercase())
        };
        match of {
            IconOf::Folder | IconOf::LinkArrow | IconOf::NetworkDrive { .. } => None,
            IconOf::Item(path) => extension(path)
                .filter(|extension| IconOf::OWN_ICONS.contains(&extension.as_str()))
                .and_then(|extension| known(IconOf::Extension(extension.into())))
                .or_else(|| known(IconOf::Folder)),
            IconOf::Extension(_) => known(IconOf::Extension("".into())),
        }
        .unwrap_or_else(|| self.nothing.clone())
    }

    fn arrived(&mut self, batch: Vec<Answer>, cx: &mut Context<Self>) {
        let mut any = false;
        for (key, image) in batch {
            match image {
                Ok(Some(image)) => {
                    if let Some(icon) = self.icons.get(&key) {
                        *icon.0.borrow_mut() = image.into();
                        any = true;
                    }
                }
                // Too many were waiting: whoever shows it asks again.
                Err(error) if error.is_cancelled() => _ = self.icons.remove(&key),
                Ok(None) => {}
                Err(error) => log::debug!("no icon for {:?}: {error}", key.0),
            }
        }
        if any {
            cx.notify();
        }
    }

    /// Forgets everything: file associations changed.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.icons.clear();
        self.platform.icons.clear();
        cx.notify();
    }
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
