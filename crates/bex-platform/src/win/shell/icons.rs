//! Icons and type names (windows-shell.md, sections 4 and 5).
//!
//! Windows keeps the icons of all file types in a list, the "system image list", in four sizes. Asking for a type gives
//! a position in that list, and the position gives the pixels. Everything here runs on `bex-shell`, except for items on
//! other computers, which may be switched off: they have a thread that others don't wait for.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

use bex_core::{
    error::{Error, Result},
    name::NameRef,
    path::LocalPath,
};
use parking_lot::Mutex;
use windows::{
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
            GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree,
                Urlmon::{CoInternetCreateSecurityManager, URLZONE_TRUSTED},
            },
            Environment::ExpandEnvironmentStringsW,
            SystemServices::SFGAO_LINK,
        },
        UI::{
            Controls::{IImageList, ILD_PRESERVEALPHA, ILD_TRANSPARENT},
            Shell::*,
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::{
    super::{
        error,
        places::{WindowsPlaces, drive_kind},
    },
    bitmap::Icon,
    launch::{Shortcut, association},
};
use crate::{DriveKind, IconOf, Image, Places, win::pcwstr};

/// The most bytes of pixels kept for icons nobody else holds on to. About 4,000 icons at 16 pixels, or 16 at 256.
const MOST_BYTES: usize = 4 << 20;

/// What is known already.
#[derive(Default)]
pub struct IconCache(Mutex<Known>);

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
    LinkArrow,
}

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
        let mut known = self.0.lock();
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

    /// The icon, from memory or from Windows. `None` if another computer has to be asked for it and `may_wait` is not
    /// set, as that can take 20 seconds.
    pub fn icon(&self, of: &IconOf, size: u32, may_wait: bool) -> Option<Result<Arc<Image>>> {
        let size = size.clamp(8, 1024);
        let found = match of {
            IconOf::Extension(extension) => self.class(Class::Extension(extension.clone())),
            IconOf::Folder => self.class(Class::Folder),
            IconOf::LinkArrow => self.class(Class::LinkArrow),
            IconOf::Item(path) => self.item(path, may_wait)?,
        };
        Some(self.picture(&found, size).or_else(|e| {
            // An icon that can't be read must not leave a hole. Every type has at least this one.
            log::debug!("no icon for {of:?}: {e}");
            self.picture(&self.class(Class::Extension("".into())), size)
        }))
    }

    fn class(&self, class: Class) -> Found {
        let round = {
            let known = self.0.lock();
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
            Class::LinkArrow => link_arrow(),
        };
        let mut known = self.0.lock();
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

    /// One item. Falls back to its class where looking at it is impossible or not wise. `None` as in [`Self::icon`].
    fn item(&self, path: &LocalPath, may_wait: bool) -> Option<Found> {
        if !may_wait && is_far(path) {
            return None;
        }
        // SAFETY: the path ends with a zero.
        let attributes = unsafe { GetFileAttributesW(pcwstr(&path.to_win32())) };
        let gone = attributes == INVALID_FILE_ATTRIBUTES;
        let folder = !gone && attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 || path.is_root();
        let extension = path.file_name().map_or(String::new(), extension);
        let class = || Some(self.class_of(path.file_name(), folder));
        let away = bex_core::entry::Attrs::from_windows(attributes, 0).is_dehydrated();
        if gone && !path.is_root() || away || !path.works_without_prefix() {
            return class();
        }
        if !folder && !IconOf::OWN_ICONS.contains(&extension.as_str()) {
            return class();
        }
        if folder && let Some(found) = known_folder(path) {
            return Some(found);
        }
        // Shortcuts and folders can say that their icon is on some server. Looking there tells the server who is
        // signed in here, and all it takes is a folder that has such a file in it. So ask where before looking.
        if !folder
            && extension == "lnk"
            && let Ok(shortcut) = Shortcut::read(path)
            && let Some(target) = shortcut.target
        {
            if !is_trusted(&target.to_shell(), path) {
                log::debug!("{} leads to an unknown computer", path.display());
                let found = self.class_of(target.file_name(), shortcut.to_folder);
                return Some(Found {
                    link: true,
                    ..found
                });
            }
            if !may_wait && is_far(&target) {
                return None;
            }
        }
        let shell = path.to_shell();
        if (folder || matches!(extension.as_str(), "lnk" | "url"))
            && let Some((source, _)) = source_of(&shell, None)
        {
            if !is_trusted(&source, path) {
                log::debug!("the icon of {} is on an unknown computer", path.display());
                let link = !folder;
                return class().map(|found| Found { link, ..found });
            }
            if !may_wait && path_of(&source).is_some_and(|source| is_far(&source)) {
                return None;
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
            let known = self.0.lock();
            if let Some(image) = known.pictures.get(&key) {
                return Ok(image);
            }
            known.round
        };
        let mut image = draw(found, size)?;
        if found.link {
            let arrow = self.class(Class::LinkArrow);
            // Of the same size as the icon, which can be smaller than what was asked for.
            match self.picture(&arrow, image.width) {
                Ok(arrow) => image.draw_over(&arrow),
                Err(e) => log::debug!("no arrow for shortcuts: {e}"),
            }
        }
        let image = Arc::new(image);
        let mut known = self.0.lock();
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

/// Whether it is on another computer. Doesn't touch that.
fn is_far(path: &LocalPath) -> bool {
    drive_kind(&path.root()) == DriveKind::Network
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

/// A text from Windows, with a zero at the end, as a path.
fn path_of(text: &[u16]) -> Option<LocalPath> {
    LocalPath::from_utf16(text.split(|&unit| unit == 0).next()?)
}

/// Whether looking at a file tells nobody outside who is signed in: it is on this computer, or on a server that Windows
/// counts as part of the company's network, or on one that this item or a drive is on as well.
fn is_trusted(file: &[u16], item: &LocalPath) -> bool {
    let is = |unit: u16, c: char| unit == c as u16 || c == '\\' && unit == '/' as u16;
    let server = file.len() > 2 && is(file[0], '\\') && is(file[1], '\\');
    let address = file.windows(3).any(|w| {
        is(w[0], ':') && w[1] == '/' as u16 && w[2] == '/' as u16 // http://, file://
    });
    if !server && !address {
        return true; // a drive letter: whoever mapped it is signed in there already
    }
    let server = |path: &LocalPath| Some(path.server()?.display().to_lowercase());
    if let Some(wanted) = path_of(file).as_ref().and_then(server) {
        let drives = WindowsPlaces
            .drives()
            .into_iter()
            .filter_map(|drive| drive.remote);
        if drives
            .chain([item.clone()])
            .any(|known| server(&known).as_ref() == Some(&wanted))
        {
            return true;
        }
    }
    let mut manager = None;
    let mut zone = u32::MAX;
    // SAFETY: the text ends with a zero, and the rest are variables of ours.
    unsafe {
        if CoInternetCreateSecurityManager(None, &mut manager, 0).is_err() {
            return false;
        }
        let Some(manager) = manager else { return false };
        if manager
            .MapUrlToZone(PCWSTR(file.as_ptr()), &mut zone, 0)
            .is_err()
        {
            return false;
        }
    }
    zone <= URLZONE_TRUSTED.0 as u32
}

/// The arrow that marks shortcuts, which is an icon as well.
fn link_arrow() -> Found {
    let mut info = SHSTOCKICONINFO {
        cbSize: size_of::<SHSTOCKICONINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a structure of ours, which knows its size.
    let result = unsafe {
        SHGetStockIconInfo(
            SIID_LINK,
            SHGSI_SYSICONINDEX | SHGSI_ICONLOCATION,
            &mut info,
        )
    };
    if let Err(e) = result {
        log::warn!("no icon for links: {e}");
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
    use crate::win::shell::apartment::{Apartment, Waker};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn unknown_servers_are_left_alone() {
        let _com = Apartment::enter(Waker::new());
        let here = LocalPath::parse(r"C:\a\b.lnk").unwrap();
        let there = LocalPath::parse(r"\\192.0.2.1\other\b.lnk").unwrap();
        assert!(is_trusted(&wide(r"C:\a.ico"), &here));
        assert!(!is_trusted(&wide(r"\\192.0.2.1\share\a.ico"), &here));
        assert!(!is_trusted(&wide("//192.0.2.1/share/a.ico"), &here));
        assert!(!is_trusted(&wide("http://192.0.2.1/a.ico"), &here));
        assert!(is_trusted(&wide(r"\\192.0.2.1\share\a.ico"), &there));
    }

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
