//! `Shell IDList Array`: dragged files the way the shell itself names them.
//!
//! Copying and moving works without. But Explorer makes shortcuts only of files that come in this form, and so does
//! everything that a folder can be pinned to.
//!
//! The usual way to get such a name looks at the disk. Here the shell is told what it would find there, which takes some
//! microseconds and works for a drive that has gone to sleep.

use std::{
    cell::Cell,
    ptr::null_mut,
    slice,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_POINTER, FILETIME},
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, WIN32_FIND_DATAW},
        System::Com::{BIND_OPTS, CreateBindCtx, IBindCtx, STGM_CREATE},
        UI::Shell::{
            Common::ITEMIDLIST, IFileSystemBindData, IFileSystemBindData_Impl, ILFindLastID,
            ILFree, ILGetSize, SHParseDisplayName, STR_FILE_SYS_BIND_DATA,
        },
    },
    core::{ComObject, PCWSTR, Result, implement},
};

use crate::DragItem;

/// Making the names holds up the main thread. Nobody makes shortcuts of thousands of files.
const TIME: Duration = Duration::from_millis(8);
const MOST: usize = 500;

/// The bytes for these items. `None` if there are too many, or some that can't be named without asking a server.
pub fn encode(items: &[DragItem]) -> Option<Vec<u8>> {
    encode_within(items, TIME)
}

fn encode_within(items: &[DragItem], time: Duration) -> Option<Vec<u8>> {
    if items.is_empty() || items.len() > MOST || items.iter().any(|item| item.path.is_unc()) {
        return None;
    }
    let start = Instant::now();
    let namer = Namer::new()
        .inspect_err(|e| log::warn!("no names for the shell: {e}"))
        .ok()?;
    let parent = items[0].path.parent();
    let together = parent.is_some() && items.iter().all(|item| item.path.parent() == parent);
    // Without a folder in common they are relative to the desktop, whose name is empty.
    let mut folder = vec![0, 0];
    let mut names = Vec::with_capacity(items.len());
    for item in items {
        if start.elapsed() > time {
            log::debug!("dragging without names for the shell: it takes too long");
            return None;
        }
        let name = namer
            .name(item)
            .inspect_err(|e| log::debug!("no name for the shell: {}: {e}", item.path))
            .ok()?;
        if together {
            let (above, last) = name.split();
            folder = above;
            names.push(last);
        } else {
            names.push(name.bytes().to_vec());
        }
    }
    Some(layout(&folder, &names))
}

/// ```text
/// u32 how many items │ u32 where the folder is │ u32 where each item is … │ folder │ items
/// ```
fn layout(folder: &[u8], names: &[Vec<u8>]) -> Vec<u8> {
    let mut out = (names.len() as u32).to_le_bytes().to_vec();
    let mut at = 4 + 4 * (names.len() + 1);
    let all = || std::iter::once(folder).chain(names.iter().map(Vec::as_slice));
    for name in all() {
        out.extend((at as u32).to_le_bytes());
        at += name.len();
    }
    out.extend(all().flatten());
    out
}

/// A name of the shell's, from the desktop down.
struct ItemName(*mut ITEMIDLIST);

impl Drop for ItemName {
    fn drop(&mut self) {
        // SAFETY: made by the shell, and nobody else has it.
        unsafe { ILFree(Some(self.0)) };
    }
}

impl ItemName {
    fn bytes(&self) -> &[u8] {
        // SAFETY: the size is what the shell says about its own memory, which lives as long as `self`.
        unsafe { slice::from_raw_parts(self.0.cast(), ILGetSize(Some(self.0)) as usize) }
    }

    /// The folder's name and the item's own. Both end with two zeros.
    fn split(&self) -> (Vec<u8>, Vec<u8>) {
        let bytes = self.bytes();
        // SAFETY: points into the same memory.
        let last = unsafe { ILFindLastID(self.0) } as usize - self.0 as usize;
        let (above, last) = bytes.split_at(last.min(bytes.len()));
        ([above, &[0, 0]].concat(), last.to_vec())
    }
}

/// Makes names without looking at the disk.
struct Namer {
    context: IBindCtx,
    known: ComObject<Known>,
}

impl Namer {
    fn new() -> Result<Self> {
        let known = ComObject::new(Known::default());
        let told: IFileSystemBindData = known.to_interface();
        // SAFETY: the context keeps `known` alive, and the options are copied.
        let context = unsafe {
            let context = CreateBindCtx(0)?;
            context.SetBindOptions(&BIND_OPTS {
                cbStruct: size_of::<BIND_OPTS>() as u32,
                grfMode: STGM_CREATE.0,
                ..Default::default()
            })?;
            context.RegisterObjectParam(STR_FILE_SYS_BIND_DATA, &told)?;
            context
        };
        Ok(Self { context, known })
    }

    fn name(&self, item: &DragItem) -> Result<ItemName> {
        let time = item.modified.filetime();
        self.known.0.set(WIN32_FIND_DATAW {
            dwFileAttributes: if item.is_folder {
                FILE_ATTRIBUTE_DIRECTORY.0
            } else {
                FILE_ATTRIBUTE_NORMAL.0
            },
            ftLastWriteTime: FILETIME {
                dwLowDateTime: time as u32,
                dwHighDateTime: (time >> 32) as u32,
            },
            nFileSizeHigh: (item.size >> 32) as u32,
            nFileSizeLow: item.size as u32,
            ..Default::default()
        });
        let path: Vec<u16> = item.path.to_shell();
        let mut name = null_mut();
        // SAFETY: the path ends with a zero, and the name belongs to us if there is one.
        unsafe {
            SHParseDisplayName(PCWSTR(path.as_ptr()), &self.context, &mut name, 0, None)?;
        }
        if name.is_null() {
            return Err(E_POINTER.into());
        }
        Ok(ItemName(name))
    }
}

/// What the shell would find on the disk.
#[implement(IFileSystemBindData, Agile = false)]
#[derive(Default)]
struct Known(Cell<WIN32_FIND_DATAW>);

#[allow(non_snake_case)]
impl IFileSystemBindData_Impl for Known_Impl {
    fn SetFindData(&self, _: *const WIN32_FIND_DATAW) -> Result<()> {
        Ok(()) // for callers that look something up themselves. Nobody does here.
    }

    fn GetFindData(&self, data: *mut WIN32_FIND_DATAW) -> Result<()> {
        if data.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: the shell passes room for one.
        unsafe { data.write(self.0.get()) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::{entry::Time, path::LocalPath};
    use windows::Win32::UI::Shell::{GPFIDL_DEFAULT, ILCombine, SHGetPathFromIDListEx};

    fn item(path: &str, is_folder: bool) -> DragItem {
        DragItem {
            path: LocalPath::parse(path).unwrap(),
            is_folder,
            size: 7,
            modified: Time::from_filetime(133_000_000_000_000_000),
        }
    }

    /// What a target makes of the bytes.
    fn read(bytes: &[u8]) -> Vec<String> {
        let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let list = |index: usize| bytes[number(4 + 4 * index)..].as_ptr().cast::<ITEMIDLIST>();
        (1..=number(0))
            .map(|index| {
                let mut path = [0u16; 1024];
                // SAFETY: the lists end with zeros inside `bytes`, and the path comes with its length.
                unsafe {
                    let whole = ItemName(ILCombine(Some(list(0)), Some(list(index))));
                    assert!(SHGetPathFromIDListEx(whole.0, &mut path, GPFIDL_DEFAULT).as_bool());
                }
                let length = path.iter().position(|&unit| unit == 0).unwrap();
                String::from_utf16_lossy(&path[..length])
            })
            .collect()
    }

    #[test]
    fn files_that_are_not_there() {
        let all = [
            item(r"C:\no such folder\ü.txt", false),
            item(r"C:\no such folder\folder", true),
        ];
        let paths = all.each_ref().map(|item| item.path.to_string());
        assert_eq!(read(&encode(&all).unwrap()), paths);
        // From different folders, as in the results of a search.
        let all = [
            item(r"C:\one\a.txt", false),
            item(r"C:\two\b", true),
            item(r"C:\", true),
        ];
        let paths = all.each_ref().map(|item| item.path.to_string());
        assert_eq!(read(&encode(&all).unwrap()), paths);
    }

    #[test]
    fn no_waiting() {
        assert_eq!(encode(&[item(r"\\no-such-server\share\a", false)]), None);
        let path = |i| item(&format!(r"C:\many\{i}.txt"), false);
        let many: Vec<_> = (0..MOST).map(path).collect();
        for part in [1, 10, 100, MOST] {
            let start = Instant::now();
            let bytes = encode_within(&many[..part], Duration::from_secs(5)).unwrap();
            println!("{part} items: {} bytes, {:?}", bytes.len(), start.elapsed());
            assert_eq!(read(&bytes).len(), part);
        }
        assert_eq!(encode_within(&many, Duration::ZERO), None);
        assert_eq!(encode(&[many.as_slice(), &many[..1]].concat()), None);
    }
}
