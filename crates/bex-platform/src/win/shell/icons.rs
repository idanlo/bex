//! Icons and type names (windows-shell.md, sections 4 and 5).
//!
//! Windows keeps the icons of all file types in a list, the "system image list", in four sizes. Asking for a type gives
//! a position in that list, and the position gives the pixels. Everything here runs on `bex-shell`, except for items on
//! other computers, which may be switched off: they have a thread that others don't wait for.
//!
//! Before the shell may open an item, [`reach`](super::reach) looks at it and at whatever it takes its icon from.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

use bex_core::{
    entry::Attrs,
    error::{Error, Result},
    name::NameRef,
    path::LocalPath,
};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::SIZE,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            Environment::ExpandEnvironmentStringsW,
            SystemServices::SFGAO_LINK,
        },
        UI::{
            Controls::{IImageList, ILD_PRESERVEALPHA, ILD_TRANSPARENT},
            Shell::*,
        },
    },
    core::PWSTR,
};

use super::{
    super::{error, places::drive_kind},
    bitmap::{Bitmap, Icon},
    launch::{APPS, Shortcut, association, expand},
    reach::{Look, is_shortcut, is_trusted, look, path_of, would_download},
};
use crate::{
    DriveKind, IconOf, Image,
    hangs::{StuckFiles, WaitsFor},
    win::pcwstr,
};

/// The most bytes of pixels kept for icons nobody else holds on to. About 4,000 icons at 16 pixels, or 16 at 256.
const MOST_BYTES: usize = 4 << 20;

/// What is known already.
#[derive(Default)]
pub struct IconCache {
    known: Mutex<Known>,
    /// Items that get the icon of their type because looking at them never ends.
    pub stuck: StuckFiles,
}

#[derive(Default)]
struct Known {
    /// Counts [`IconCache::clear`]. An answer that was on its way then must not come in again.
    round: u64,
    classes: HashMap<Class, Found>,
    pictures: Pictures,
}

/// Items that look the same without a look at each.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
    Extension(Arc<str>),
    Folder,
    /// A picture Windows has for a purpose of its own, by its number.
    Stock(i32),
}

const LINK_ARROW: Class = Class::Stock(SIID_LINK.0);
/// A program without an icon of its own.
const PROGRAM: Class = Class::Stock(SIID_APPLICATION.0);

/// What Windows says about an item or a class.
#[derive(Clone, Debug)]
struct Found {
    /// Position in the system image list.
    index: i32,
    type_name: Arc<str>,
    source: Source,
    /// Whether Explorer draws the arrow of shortcuts over it.
    link: bool,
}

/// The file an icon comes from. Only needed for sizes that are not in the list.
#[derive(Clone, Debug)]
enum Source {
    /// Ask with this name, and these attributes if it is for a whole class.
    Ask(Arc<[u16]>, Option<FILE_FLAGS_AND_ATTRIBUTES>),
    /// This file, and the number of the icon in it.
    Known(Arc<[u16]>, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Picture {
    index: i32,
    link: bool,
    size: u32,
}

/// Pixels that were made before. Pictures somebody still shows are found again however long ago that was, so that
/// everyone gets the same `Arc`.
#[derive(Default)]
struct Pictures {
    all: HashMap<Picture, Weak<Image>>,
    /// Newest last.
    recent: VecDeque<Arc<Image>>,
    bytes: usize,
}

impl Pictures {
    fn get(&self, key: &Picture) -> Option<Arc<Image>> {
        self.all.get(key)?.upgrade()
    }

    fn put(&mut self, key: Picture, image: Arc<Image>) {
        self.bytes += image.pixels.len();
        self.recent.push_back(image.clone());
        self.all.insert(key, Arc::downgrade(&image));
        while self.bytes > MOST_BYTES
            && self.recent.len() > 1
            && let Some(old) = self.recent.pop_front()
        {
            self.bytes -= old.pixels.len();
        }
        if self.all.len() > 2 * self.recent.len() + 1000 {
            self.all.retain(|_, image| image.strong_count() > 0);
        }
    }
}

impl IconCache {
    /// Forgets everything.
    pub fn clear(&self) {
        self.stuck.clear();
        let mut known = self.known.lock();
        let round = known.round + 1;
        *known = Known {
            round,
            ..Known::default()
        };
    }

    /// How Windows names files with this extension. Takes 0.3 to 3 ms the first time.
    pub fn type_name(&self, extension: &Arc<str>) -> Arc<str> {
        self.class(Class::Extension(extension.clone())).type_name
    }

    /// The icon, from memory or from Windows. `None` if a computer has to be asked for it that may not answer for a
    /// while and there is no time for that. `waits` is there if there is, and says who is being waited for.
    pub fn icon(
        &self,
        of: &IconOf,
        size: u32,
        waits: Option<&WaitsFor>,
    ) -> Option<Result<Arc<Image>>> {
        let size = size.clamp(8, 1024);
        let found = match of {
            IconOf::Extension(extension) => self.class(Class::Extension(extension.clone())),
            IconOf::Folder => self.class(Class::Folder),
            IconOf::LinkArrow => self.class(LINK_ARROW),
            IconOf::RecycleBin => self.class(Class::Stock(SIID_RECYCLER.0)),
            IconOf::NetworkDrive { connected } => self.class(Class::Stock(match connected {
                true => SIID_DRIVENET.0,
                false => SIID_DRIVENETDISABLED.0,
            })),
            IconOf::Item(path) => {
                if !self.stuck.contains(path) {
                    let found = self.item(path, waits)?;
                    let icon = self.picture_or_any(of, &found, size);
                    self.stuck.remove(path); // if it was put there meanwhile: it only took long
                    return Some(icon);
                }
                self.type_of_item(path, waits)?
            }
            IconOf::Program { place, number } => {
                let icon = program(place, *number, size, waits)?;
                return Some(match icon {
                    Some(icon) => Ok(Arc::new(icon)),
                    None => self.picture_or_any(of, &self.class(PROGRAM), size),
                });
            }
        };
        Some(self.picture_or_any(of, &found, size))
    }

    fn picture_or_any(&self, of: &IconOf, found: &Found, size: u32) -> Result<Arc<Image>> {
        self.picture(found, size).or_else(|e| {
            // An icon that can't be read must not leave a hole. Every type has at least this one.
            log::debug!("no icon for {of:?}: {e}");
            self.picture(&self.class(Class::Extension("".into())), size)
        })
    }

    fn class(&self, class: Class) -> Found {
        let round = {
            let known = self.known.lock();
            if let Some(found) = known.classes.get(&class) {
                return found.clone();
            }
            known.round
        };
        let found = match &class {
            Class::Extension(extension) => {
                // An extension from an odd name can hold characters Windows takes for a pattern or a path.
                let odd = |c: char| c < ' ' || r#"\/:*?"<>|"#.contains(c);
                let name = match extension.contains(odd) || extension.len() > 200 {
                    true => "x".into(),
                    false if extension.is_empty() => "x".into(),
                    false => format!("x.{extension}"),
                };
                of_class(&name, false)
            }
            Class::Folder => of_class("x", true),
            Class::Stock(number) => stock(SHSTOCKICONID(*number)),
        };
        let mut known = self.known.lock();
        if known.round == round {
            known.classes.insert(class, found.clone());
        }
        found
    }

    fn class_of(&self, name: Option<NameRef<'_>>, folder: bool) -> Found {
        self.class(match folder {
            true => Class::Folder,
            false => Class::Extension(name.map_or(String::new(), extension).into()),
        })
    }

    /// The type of an item, whatever icon it may have itself. `None` as in [`Self::icon`].
    fn type_of_item(&self, path: &LocalPath, waits: Option<&WaitsFor>) -> Option<Found> {
        let folder =
            matches!(look(path, waits)?, Look::Is(attrs) if attrs.contains(Attrs::DIRECTORY));
        Some(self.class_of(path.file_name(), folder || path.is_root()))
    }

    /// One item. Falls back to its class where looking at it is impossible or not wise. `None` as in [`Self::icon`].
    fn item(&self, path: &LocalPath, waits: Option<&WaitsFor>) -> Option<Found> {
        let looked = look(path, waits)?;
        let is_folder = matches!(&looked, Look::Is(attrs) if attrs.contains(Attrs::DIRECTORY));
        let folder = is_folder || path.is_root();
        let class = || Some(self.class_of(path.file_name(), folder));
        match &looked {
            Look::Is(attrs) if attrs.is_dehydrated() => return class(),
            Look::Is(_) => {}
            // The shell would wait for the server as well, only to show this icon in the end.
            looked if path.drive_letter().is_some() && path.is_root() => {
                match (drive_kind(path), looked) {
                    (DriveKind::Network, _) => {
                        return Some(self.class(Class::Stock(SIID_DRIVENETDISABLED.0)));
                    }
                    (_, Look::Silent) => return Some(self.class(Class::Stock(SIID_DRIVECD.0))),
                    _ => {} // no disc in it, which doesn't change what the drive looks like
                }
            }
            _ => return class(),
        }
        let extension = path.file_name().map_or(String::new(), extension);
        if !folder && !IconOf::OWN_ICONS.contains(&extension.as_str())
            || !path.works_without_prefix()
        {
            return class();
        }
        if folder && let Some(found) = known_folder(path) {
            return Some(found);
        }
        if let Look::Is(attrs) = looked
            && would_download(path, attrs)
        {
            return class();
        }
        // Shortcuts and folders can say that their icon is on some server. Looking there tells the server who is
        // signed in here, and all it takes is a folder that has such a file in it. So ask where before looking.
        // Where it is on this computer, it can still be a file whose content is somewhere else.
        if !folder
            && is_shortcut(path)
            && let Ok(shortcut) = Shortcut::read(path)
            && let Some(target) = shortcut.target
        {
            let trusted = !is_shortcut(&target) && is_trusted(&target.to_shell(), path);
            let reachable = trusted
                && match look(&target, waits)? {
                    Look::Is(attrs) => !would_download(&target, attrs),
                    gone => !gone.is_out_of_reach(),
                };
            if !reachable {
                log::debug!("the target of {} is out of reach", path.display());
                let found = self.class_of(target.file_name(), shortcut.to_folder);
                return Some(Found {
                    link: true,
                    ..found
                });
            }
        }
        let shell = path.to_shell();
        if (folder || matches!(extension.as_str(), "lnk" | "url"))
            && let Some((source, _)) = source_of(&shell, None)
        {
            let mut reachable = is_trusted(&source, path);
            if reachable && let Some(source) = path_of(&source) {
                reachable = match look(&source, waits)? {
                    Look::Is(attrs) => !attrs.is_dehydrated(),
                    gone => !gone.is_out_of_reach(),
                };
            }
            if !reachable {
                log::debug!("the icon of {} is out of reach", path.display());
                let link = !folder;
                return class().map(|found| Found { link, ..found });
            }
        }
        let mut info = SHFILEINFOW::default();
        let flags = SHGFI_SYSICONINDEX | SHGFI_ATTRIBUTES;
        if !ask(&shell, None, flags, &mut info) {
            return class();
        }
        Some(Found {
            index: info.iIcon,
            type_name: "".into(), // only asked for by class
            source: Source::Ask(shell.into(), None),
            link: info.dwAttributes & SFGAO_LINK.0 != 0,
        })
    }

    fn picture(&self, found: &Found, size: u32) -> Result<Arc<Image>> {
        let key = Picture {
            index: found.index,
            link: found.link,
            size,
        };
        let round = {
            let known = self.known.lock();
            if let Some(image) = known.pictures.get(&key) {
                return Ok(image);
            }
            known.round
        };
        let mut image = draw(found, size)?;
        if found.link {
            let arrow = self.class(LINK_ARROW);
            // Of the same size as the icon, which can be smaller than what was asked for.
            match self.picture(&arrow, image.width) {
                Ok(arrow) => image.draw_over(&arrow),
                Err(e) => log::debug!("no arrow for shortcuts: {e}"),
            }
        }
        let image = Arc::new(image);
        let mut known = self.known.lock();
        if known.round == round {
            known.pictures.put(key, image.clone());
        }
        Ok(image)
    }
}

/// In lower case, without a dot.
fn extension(name: NameRef<'_>) -> String {
    String::from_utf8_lossy(name.extension()).to_ascii_lowercase()
}

/// `SHGetFileInfoW`. With `attributes` the item doesn't have to exist, and no disk is touched.
fn ask(
    name: &[u16],
    attributes: Option<FILE_FLAGS_AND_ATTRIBUTES>,
    flags: SHGFI_FLAGS,
    info: &mut SHFILEINFOW,
) -> bool {
    let flags = match attributes {
        Some(_) => flags | SHGFI_USEFILEATTRIBUTES,
        None => flags,
    };
    // SAFETY: the name ends with a zero, and the structure is ours, with its size passed along.
    let result = unsafe {
        SHGetFileInfoW(
            pcwstr(name),
            attributes.unwrap_or_default(),
            Some(info),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    result != 0
}

fn attributes(folder: bool) -> FILE_FLAGS_AND_ATTRIBUTES {
    if folder {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    }
}

/// Everything about a class, by the name of a file that doesn't have to exist.
fn of_class(name: &str, folder: bool) -> Found {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut info = SHFILEINFOW::default();
    let flags = SHGFI_SYSICONINDEX | SHGFI_TYPENAME;
    ask(&name, Some(attributes(folder)), flags, &mut info);
    Found {
        index: info.iIcon,
        type_name: super::super::text(&{ info.szTypeName }).into(),
        source: Source::Ask(name.into(), Some(attributes(folder))),
        link: false,
    }
}

/// The file an icon comes from, and which one in it. Doesn't open that file.
fn source_of(
    name: &[u16],
    attributes: Option<FILE_FLAGS_AND_ATTRIBUTES>,
) -> Option<(Arc<[u16]>, i32)> {
    let mut info = SHFILEINFOW::default();
    if !ask(name, attributes, SHGFI_ICONLOCATION, &mut info) {
        return None;
    }
    let place = { info.szDisplayName };
    let end = place.iter().position(|&unit| unit == 0)?;
    (end > 0).then(|| (place[..=end].into(), info.iIcon))
}

/// Desktop, Downloads and so on, which have an icon of their own even if their `desktop.ini` is gone.
fn known_folder(path: &LocalPath) -> Option<Found> {
    // SAFETY: the texts end with a zero, and those Windows gives us are freed after they were read.
    unsafe {
        let all: IKnownFolderManager =
            CoCreateInstance(&KnownFolderManager, None, CLSCTX_INPROC_SERVER).ok()?;
        let folder = all.FindFolderFromPath(pcwstr(&path.to_shell()), FFFP_EXACTMATCH);
        let mut about = KNOWNFOLDER_DEFINITION::default();
        folder.ok()?.GetFolderDefinition(&mut about).ok()?;
        let icon = (!about.pszIcon.is_null()).then(|| about.pszIcon.as_wide().to_vec());
        for text in [
            about.pszName,
            about.pszDescription,
            about.pszRelativePath,
            about.pszParsingName,
            about.pszTooltip,
            about.pszLocalizedName,
            about.pszIcon,
            about.pszSecurity,
        ] {
            CoTaskMemFree(Some(text.0.cast()));
        }
        let (file, number) = icon_in_file(&String::from_utf16_lossy(&icon?))?;
        let index = Shell_GetCachedImageIndexW(pcwstr(&file), number, 0);
        (index >= 0).then(|| Found {
            index,
            type_name: "".into(),
            source: Source::Known(file, number),
            link: false,
        })
    }
}

/// `%SystemRoot%\system32\imageres.dll,-184` as a file, with a zero at the end, and the number of the icon in it.
fn icon_in_file(text: &str) -> Option<(Arc<[u16]>, i32)> {
    let mut buffer = [0u16; 1024];
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the text ends with a zero, and both calls stay within the buffer: the second only makes it shorter.
    let number = unsafe {
        let length = ExpandEnvironmentStringsW(pcwstr(&wide), Some(&mut buffer)) as usize;
        if length == 0 || length > buffer.len() {
            return None;
        }
        PathParseIconLocationW(PWSTR(buffer.as_mut_ptr()))
    };
    let end = buffer.iter().position(|&unit| unit == 0)?;
    // `%1` stands for the file itself, and `@{...}` for a picture in a packaged app.
    let is_file = end > 3 && buffer[1] == ':' as u16;
    is_file.then(|| (buffer[..=end].into(), number))
}

/// One of the icons Windows keeps for itself, such as the arrow that marks shortcuts.
fn stock(which: SHSTOCKICONID) -> Found {
    let mut info = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a structure of ours, which knows its size.
    let result =
        unsafe { SHGetStockIconInfo(which, SHGSI_SYSICONINDEX | SHGSI_ICONLOCATION, &mut info) };
    if let Err(e) = result {
        log::warn!("no stock icon {}: {e}", which.0);
        info.iSysImageIndex = -1;
    }
    let path = { info.szPath };
    let end = path.iter().position(|&unit| unit == 0).unwrap_or(0);
    Found {
        index: info.iSysImageIndex,
        type_name: "".into(),
        source: Source::Known(path[..=end].into(), info.iIcon),
        link: false,
    }
}

/// The picture at exactly `size` pixels, or smaller if the icon was never drawn that large.
fn draw(found: &Found, size: u32) -> Result<Image> {
    if found.index < 0 {
        return Err(Error::other("no icon"));
    }
    let lists = [SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE, SHIL_JUMBO];
    let mut usual = 48; // the largest size that every icon has
    for which in lists {
        // SAFETY: gives a shared list that Windows keeps.
        let list: IImageList = unsafe { SHGetImageList(which as i32) }.map_err(error)?;
        let (mut width, mut height) = (0, 0);
        // SAFETY: fills two numbers.
        unsafe { list.GetIconSize(&mut width, &mut height) }.map_err(error)?;
        let width = width as u32;
        if which == SHIL_EXTRALARGE {
            usual = width;
        }
        if width < size && which != SHIL_JUMBO {
            continue;
        }
        // From the file only up to the size of the third list: if a larger one is missing in the file, Windows blows up
        // a small one.
        if width != size
            && which != SHIL_JUMBO
            && let Some(image) = extract(&found.source, size)
        {
            return Ok(image);
        }
        // SAFETY: the icon is a copy that belongs to us.
        let icon = unsafe { list.GetIcon(found.index, (ILD_TRANSPARENT | ILD_PRESERVEALPHA).0) };
        let mut image = Icon(icon.map_err(error)?).image()?;
        if which == SHIL_JUMBO && image.is_empty_outside(usual) {
            // An icon without a large version. Windows puts the largest there is in the corner of an empty picture.
            image = image.corner(usual);
        }
        return Ok(match image.width > size {
            true => image.scaled_down(size, size),
            false => image,
        });
    }
    Err(Error::other("Windows has no image lists"))
}

/// The icon that is registered for the type of a made-up file, `x.pdf`.
fn registered(name: &[u16]) -> Option<(Arc<[u16]>, i32)> {
    let dot = name.iter().position(|&unit| unit == '.' as u16)?;
    icon_in_file(&association(&name[dot..], ASSOCSTR_DEFAULTICON)?)
}

/// The icon of a program, or `Some(None)` if it has none that can be looked at. `None` as in [`IconCache::icon`].
fn program(place: &str, number: i32, size: u32, waits: Option<&WaitsFor>) -> Option<Option<Image>> {
    let name: Vec<u16> = place.encode_utf16().chain([0]).collect();
    if place.starts_with(APPS) {
        let image = packaged(&name, size);
        return Some(
            image
                .inspect_err(|e| log::debug!("no icon for {place}: {e}"))
                .ok(),
        );
    }
    let Some(file) = LocalPath::from_utf16(&expand(&name)) else {
        return Some(None);
    };
    // A program can be on a server that is switched off.
    Some(match look(&file, waits)? {
        Look::Is(attrs) if !attrs.is_dehydrated() => {
            extract(&Source::Known(file.to_shell().into(), number), size)
        }
        _ => None,
    })
}

/// The picture of a packaged app. The shell chooses the one without a plate where the app has one.
fn packaged(name: &[u16], size: u32) -> Result<Image> {
    let side = size as i32;
    // SAFETY: the name ends with a zero. The bitmap belongs to us.
    let bitmap = unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(pcwstr(name), None).map_err(error)?;
        item.GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)
            .map_err(error)?
    };
    // Its alpha is straight already.
    let image = Bitmap(bitmap).image()?;
    Ok(match image.width.max(image.height) > size {
        true => image.scaled_down(size, size),
        false => image,
    })
}

/// The icon straight from its file at a size that is not in the lists.
fn extract(source: &Source, size: u32) -> Option<Image> {
    let (file, number) = match source {
        Source::Ask(name, attributes) => source_of(name, *attributes)
            // For most types the shell only gives the place in its list. The registry knows more.
            .or_else(|| attributes.and_then(|_| registered(name)))?,
        Source::Known(file, number) => (file.clone(), *number),
    };
    let mut icon = Default::default();
    // SAFETY: the name ends with a zero. The icon is ours afterwards.
    let result =
        unsafe { SHDefExtractIconW(pcwstr(&file), number, 0, Some(&mut icon), None, size) };
    if result.is_err() || icon.is_invalid() {
        return None;
    }
    Icon(icon).image().ok().filter(|image| image.width == size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_locations() {
        let (file, number) = icon_in_file(r"%SystemRoot%\system32\shell32.dll,-4").unwrap();
        assert!(
            String::from_utf16_lossy(&file)
                .to_lowercase()
                .ends_with("shell32.dll\0")
        );
        assert_eq!(number, -4);
        for none in ["", "%1", "@{App_1.0?ms-resource://App/Files/a.png}"] {
            assert_eq!(icon_in_file(none), None, "{none}");
        }
    }
}
