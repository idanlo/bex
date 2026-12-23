//! What Explorer's "New" menu offers. Programs register it in the registry, below each extension, as `ShellNew`. Packaged
//! apps, such as Notepad and Paint, have it in their manifest only.

use std::{collections::BTreeSet, fs::File, io::Read, sync::Arc};

use bex_core::path::LocalPath;
use windows::{
    Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, WIN32_ERROR},
        Storage::Packaging::Appx::GetPackagePathByFullName,
        System::{
            Com::CoTaskMemFree,
            Registry::{
                HKEY, HKEY_CLASSES_ROOT, KEY_READ, RegCloseKey, RegEnumKeyExW, RegEnumValueW,
                RegOpenKeyExW, RegQueryValueExW,
            },
        },
        UI::Shell::{
            FOLDERID_CommonTemplates, FOLDERID_Templates, FOLDERID_Windows, KF_FLAG_DONT_VERIFY,
            SHGetKnownFolderPath, SHLoadIndirectString,
        },
    },
    core::{GUID, PWSTR},
};

use super::{
    super::{pcwstr, text},
    icons::IconCache,
};
use crate::{NewContent, NewItem, manifest::new_files};

/// Templates and manifests are some thousand bytes. More than this is damage.
const MOST: usize = 4 << 20;

/// All types that can be made, by name. Reads about a thousand registry keys, and a file for each packaged app that
/// opens files.
pub fn all(icons: &IconCache) -> Vec<NewItem> {
    let Some(classes) = Key::open(HKEY_CLASSES_ROOT, "") else {
        return Vec::new();
    };
    let extensions: Vec<_> = classes.keys().filter(|key| key.starts_with('.')).collect();
    let mut items: Vec<_> = extensions
        .iter()
        .filter_map(|dotted| item(&classes, dotted, icons))
        .collect();
    let packages: BTreeSet<_> = extensions
        .iter()
        .flat_map(|dotted| packages(&classes, dotted))
        .collect();
    for item in packages.iter().flat_map(|package| packaged(package, icons)) {
        if items.iter().all(|known| known.extension != item.extension) {
            items.push(item);
        }
    }
    items.sort_by_key(|item| item.type_name.to_lowercase());
    items
}

fn item(classes: &Key, dotted: &str, icons: &IconCache) -> Option<NewItem> {
    let key = Key::open(classes.0, dotted)?;
    // The program that owns the type can have its own entry, one level down.
    let owner = key.text("").filter(|owner| !owner.is_empty());
    let shell_new = Key::open(key.0, "ShellNew")
        .or_else(|| Key::open(key.0, &format!(r"{}\ShellNew", owner?)))?;
    // These two start an assistant, such as the one for shortcuts, or only have a place in some folders. Bex can't show
    // them, and what they have beside it (`NullFile`) is not what they make.
    if ["Handler", "Command"]
        .iter()
        .any(|name| shell_new.value(name).is_some())
    {
        return None;
    }
    let file = shell_new.text("FileName").and_then(|name| template(&name));
    let content = match file {
        Some(file) => NewContent::CopyOf(file),
        None => match shell_new.value("Data") {
            Some(data) => NewContent::Bytes(data),
            None if shell_new.value("NullFile").is_some() => NewContent::Empty,
            None => return None,
        },
    };
    let extension: Arc<str> = dotted[1..].to_lowercase().into();
    let type_name = icons.type_name(&extension);
    let stem = shell_new
        .text("ItemName")
        .and_then(|name| indirect(&name))
        .unwrap_or_else(|| format!("New {type_name}"));
    Some(NewItem {
        file_name: format!("{stem}.{extension}"),
        extension,
        type_name,
        content,
    })
}

/// The packaged apps that open files of a type.
fn packages(classes: &Key, dotted: &str) -> Vec<String> {
    let Some(owners) = Key::open(classes.0, &format!(r"{dotted}\OpenWithProgids")) else {
        return Vec::new();
    };
    owners
        .values()
        .filter(|owner| owner.starts_with("AppX"))
        .filter_map(|owner| {
            Key::open(classes.0, &format!(r"{owner}\Shell\open"))?.text("PackageId")
        })
        .collect()
}

/// What a packaged app adds to the menu.
fn packaged(package: &str, icons: &IconCache) -> Vec<NewItem> {
    let Some(folder) = package_folder(package) else {
        return Vec::new();
    };
    let read = |name: &str| {
        let path = name
            .split('\\')
            .try_fold(folder.clone(), |at, part| at.join(part));
        read(&path?)
    };
    let manifest = read("AppxManifest.xml").unwrap_or_default();
    new_files(&String::from_utf8_lossy(&manifest))
        .into_iter()
        .filter_map(|file| {
            // Read now: the folder has another name after the next update of the app.
            let bytes = read(&file.template)?;
            let extension: Arc<str> = file.extension.into();
            let type_name: Arc<str> = file
                .display_name
                .and_then(|name| resource(package, &name))
                .map_or_else(|| icons.type_name(&extension), Arc::from);
            Some(NewItem {
                file_name: format!("New {type_name}.{extension}"),
                extension,
                type_name,
                content: if bytes.is_empty() {
                    NewContent::Empty
                } else {
                    NewContent::Bytes(bytes)
                },
            })
        })
        .collect()
}

fn package_folder(package: &str) -> Option<LocalPath> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let package = wide(package);
    // SAFETY: the name ends with a zero, and Windows is told the size of the buffer.
    let result = unsafe {
        let start = Some(PWSTR(buffer.as_mut_ptr()));
        GetPackagePathByFullName(pcwstr(&package), &mut length, start)
    };
    (result == ERROR_SUCCESS).then(|| LocalPath::parse(&text(&buffer)))?
}

fn read(path: &LocalPath) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = File::open(path.to_path_buf()).ok()?;
    file.take(MOST as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MOST).then_some(bytes)
}

/// A text of a packaged app, in the person's language.
fn resource(package: &str, name: &str) -> Option<String> {
    let Some(place) = name.strip_prefix("ms-resource:") else {
        return Some(name.to_owned());
    };
    let app = package.split('_').next()?;
    let place = match place.trim_start_matches('/') {
        whole if place.starts_with("//") => whole.to_owned(),
        inside if inside.contains('/') => format!("{app}/{inside}"),
        short => format!("{app}/Resources/{short}"),
    };
    indirect(&format!("@{{{package}?ms-resource://{place}}}"))
}

/// A template file. Usually only a name, to be found in one of the folders for templates.
fn template(name: &str) -> Option<LocalPath> {
    if let Some(path) = LocalPath::parse(name) {
        return path.to_path_buf().is_file().then_some(path);
    }
    let windows = known(&FOLDERID_Windows).and_then(|windows| windows.join("ShellNew"));
    [
        known(&FOLDERID_Templates),
        known(&FOLDERID_CommonTemplates),
        windows,
    ]
    .into_iter()
    .flatten()
    .filter_map(|folder| folder.join(name))
    .find(|path| path.to_path_buf().is_file())
}

fn known(id: &GUID) -> Option<LocalPath> {
    // SAFETY: Windows allocates the text, which is read once and then freed.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let found = LocalPath::from_utf16(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        found
    }
}

/// `@%SystemRoot%\system32\notepad.exe,-470` as the text it stands for, in the person's language.
fn indirect(name: &str) -> Option<String> {
    let mut buffer = [0u16; 260];
    // SAFETY: the name ends with a zero, and Windows is told the size of the buffer.
    unsafe { SHLoadIndirectString(pcwstr(&wide(name)), &mut buffer, None) }.ok()?;
    Some(text(&buffer)).filter(|text| !text.is_empty() && !text.starts_with('@'))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// An open registry key.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: ours, and not used any more.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(parent: HKEY, name: &str) -> Option<Self> {
        let mut key = HKEY::default();
        // SAFETY: the name ends with a zero. The key is ours if it could be opened.
        let result =
            unsafe { RegOpenKeyExW(parent, pcwstr(&wide(name)), None, KEY_READ, &mut key) };
        (result == ERROR_SUCCESS).then_some(Self(key))
    }

    /// The names of the keys below.
    fn keys(&self) -> impl Iterator<Item = String> {
        names(|at, buffer, length| {
            // SAFETY: Windows is told the size of the buffer.
            unsafe { RegEnumKeyExW(self.0, at, Some(buffer), length, None, None, None, None) }
        })
    }

    /// The names of the values.
    fn values(&self) -> impl Iterator<Item = String> {
        names(|at, buffer, length| {
            // SAFETY: as above.
            unsafe { RegEnumValueW(self.0, at, Some(buffer), length, None, None, None, None) }
        })
    }

    /// The bytes of a value, whatever its type. `""` is the default value.
    fn value(&self, name: &str) -> Option<Vec<u8>> {
        let name = wide(name);
        let mut bytes = vec![0u8; 512];
        loop {
            let mut length = bytes.len() as u32;
            // SAFETY: the name ends with a zero, and Windows is told the size of the buffer.
            let result = unsafe {
                let start = Some(bytes.as_mut_ptr());
                RegQueryValueExW(self.0, pcwstr(&name), None, None, start, Some(&mut length))
            };
            match result {
                ERROR_SUCCESS => {
                    bytes.truncate(length as usize);
                    return Some(bytes);
                }
                ERROR_MORE_DATA if bytes.len() < MOST => bytes.resize(length as usize, 0),
                _ => return None,
            }
        }
    }

    fn text(&self, name: &str) -> Option<String> {
        let bytes = self.value(name)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|unit| u16::from_le_bytes(*unit))
            .collect();
        Some(text(&units))
    }
}

fn names(
    mut next: impl FnMut(u32, PWSTR, &mut u32) -> WIN32_ERROR,
) -> impl Iterator<Item = String> {
    let mut at = 0;
    std::iter::from_fn(move || {
        loop {
            let mut buffer = [0u16; 256]; // the longest name a key can have, and a zero
            let mut length = buffer.len() as u32;
            let result = next(at, PWSTR(buffer.as_mut_ptr()), &mut length);
            at += 1;
            match result {
                ERROR_SUCCESS => return Some(text(&buffer)),
                ERROR_NO_MORE_ITEMS => return None,
                _ if at > 100_000 => return None,
                _ => {} // one that may not be read, or a value with a longer name
            }
        }
    })
}
