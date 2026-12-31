//! Icons and a shell for systems without Windows' own: enough to work on the UI there.

use std::{collections::HashMap, process::Command, sync::Arc};

use bex_core::{
    error::{Error, ErrorKind, Result},
    path::LocalPath,
    worker::Worker,
};
use parking_lot::Mutex;

use crate::{
    App, Changed, IconOf, Icons, Image, MenuChoice, MenuTarget, NewContent, NewItem, OpenAs, Owner,
    Registration, Reply, Shell, ThumbnailRequest, Thumbnails,
};

/// A yellow folder and a white page, one of each per size.
pub struct GenericIcons {
    worker: Worker,
    known: Arc<Mutex<Drawn>>,
}

type Drawn = HashMap<(Shape, u32), Arc<Image>>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Shape {
    Page,
    Folder,
    Arrow,
}

impl Default for GenericIcons {
    fn default() -> Self {
        Self {
            worker: Worker::new("bex-shell"),
            known: Arc::default(),
        }
    }
}

impl Icons for GenericIcons {
    fn icon(&self, of: IconOf, size: u32, reply: Reply<Arc<Image>>) {
        let known = self.known.clone();
        self.worker.post(move || {
            let shape = match of {
                IconOf::Folder | IconOf::NetworkDrive { .. } => Shape::Folder,
                IconOf::LinkArrow => Shape::Arrow,
                IconOf::Extension(_) | IconOf::RecycleBin | IconOf::Program { .. } => Shape::Page,
                IconOf::Item(path) if path.to_path_buf().is_dir() => Shape::Folder,
                IconOf::Item(_) => Shape::Page,
            };
            let size = size.clamp(8, 1024);
            let mut known = known.lock();
            let image = known
                .entry((shape, size))
                .or_insert_with(|| Arc::new(shape.draw(size)));
            let image = image.clone();
            drop(known);
            reply(Ok(image));
        });
    }

    fn clear(&self) {
        self.known.lock().clear();
    }
}

impl Shape {
    fn draw(self, size: u32) -> Image {
        let pixel = |x: f32, y: f32| -> [u8; 4] {
            let inside =
                |left, top, right, bottom| (left..right).contains(&x) && (top..bottom).contains(&y);
            match self {
                Self::Folder if inside(0.06, 0.32, 0.94, 0.84) => [90, 200, 250, 255],
                Self::Folder if inside(0.06, 0.18, 0.46, 0.32) => [40, 160, 220, 255],
                Self::Page if inside(0.20, 0.10, 0.80, 0.90) => [250, 250, 250, 255],
                Self::Page if inside(0.16, 0.06, 0.84, 0.94) => [150, 150, 150, 255],
                Self::Arrow if inside(0.0, 0.6, 0.4, 1.0) => [200, 100, 0, 255],
                _ => [0; 4],
            }
        };
        let middle = |i: u32| (i as f32 + 0.5) / size as f32;
        let all = (0..size).flat_map(|y| (0..size).map(move |x| (x, y)));
        Image {
            width: size,
            height: size,
            pixels: all.flat_map(|(x, y)| pixel(middle(x), middle(y))).collect(),
        }
    }
}

/// Says that there is no thumbnail for anything.
pub struct NoThumbnails;

impl Thumbnails for NoThumbnails {
    fn thumbnail(&self, request: ThumbnailRequest, reply: Reply<Image>) {
        reply(Err(if request.cached_only {
            ErrorKind::NotFound.into()
        } else {
            Error::unsupported()
        }));
    }
}

/// Type names as Windows makes them up for types it doesn't know, and `open` on macOS.
pub struct GenericShell;

impl Shell for GenericShell {
    fn type_names(&self, extensions: Vec<Arc<str>>, reply: Reply<Vec<(Arc<str>, Arc<str>)>>) {
        let name = |extension: Arc<str>| {
            let name = match extension.is_empty() {
                true => "File".into(),
                false => format!("{} File", extension.to_uppercase()).into(),
            };
            (extension, name)
        };
        reply(Ok(extensions.into_iter().map(name).collect()));
    }

    fn apps_for(&self, _: Arc<str>, reply: Reply<Vec<App>>) {
        reply(Ok(Vec::new()));
    }

    fn default_app(&self, _: Arc<str>, reply: Reply<Option<String>>) {
        reply(Ok(None));
    }

    fn new_items(&self, reply: Reply<Vec<NewItem>>) {
        reply(Ok(vec![NewItem {
            extension: "txt".into(),
            type_name: "Text Document".into(),
            file_name: "New Text Document.txt".into(),
            content: NewContent::Empty,
        }]));
    }

    fn open(&self, _: Owner, path: LocalPath, how: OpenAs, reply: Reply<()>) {
        reply(match how {
            OpenAs::Default => start(&path, false),
            _ => Err(Error::unsupported()),
        });
    }

    fn shortcut_target(&self, _: LocalPath, reply: Reply<LocalPath>) {
        reply(Err(Error::unsupported()));
    }

    fn properties(&self, _: Owner, _: Vec<LocalPath>, reply: Reply<()>) {
        reply(Err(Error::unsupported()));
    }

    fn reveal_in_explorer(&self, path: LocalPath, reply: Reply<()>) {
        reply(start(&path, true));
    }

    fn who_uses(&self, _: Vec<LocalPath>, reply: Reply<Vec<String>>) {
        reply(Ok(Vec::new()));
    }

    fn prepare_menu(&self, _: MenuTarget) {}

    fn show_menu(&self, _: MenuTarget, _: i32, _: i32, _: bool, reply: Reply<MenuChoice>) {
        reply(Err(Error::unsupported()));
    }

    fn on_types_changed(&self, _: Changed) -> Result<Registration> {
        Ok(Registration::new(|| {})) // they never do
    }
}

/// Opens a file, or shows it in Finder. Returns once the command runs, not when it is done.
fn start(path: &LocalPath, reveal: bool) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Err(Error::unsupported());
    }
    let mut command = Command::new("/usr/bin/open");
    if reveal {
        command.arg("-R");
    }
    command.arg(path.to_path_buf()).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn icons_are_shared() {
        let icons = GenericIcons::default();
        let icon = |of: IconOf, size| {
            let (tx, rx) = channel();
            icons.icon(of, size, Box::new(move |image| tx.send(image).unwrap()));
            rx.recv().unwrap().unwrap()
        };
        let page = icon(IconOf::Extension("txt".into()), 16);
        assert_eq!((page.width, page.pixels.len()), (16, 16 * 16 * 4));
        assert!(Arc::ptr_eq(
            &page,
            &icon(IconOf::Extension("pdf".into()), 16)
        ));
        assert_ne!(page, icon(IconOf::Folder, 16));
        assert_eq!(icon(IconOf::Folder, 40).height, 40);
    }

    #[test]
    fn made_up_type_names() {
        let (tx, rx) = channel();
        GenericShell.type_names(
            vec!["pdf".into(), "".into()],
            Box::new(move |names| tx.send(names).unwrap()),
        );
        let names = rx.recv().unwrap().unwrap();
        assert_eq!(names[0].1.as_ref(), "PDF File");
        assert_eq!(names[1].1.as_ref(), "File");
    }
}
