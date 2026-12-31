# Windows shell and filesystem playbook for Bex

Written 2026-12-23. How Bex should talk to Windows: which API, on which thread, what it costs, and what goes wrong.
Read `docs/research/gpui.md` first; this document only repeats GPUI facts where the two layers meet.

How each claim was checked:

- **[ran]** executed in the test VM (Windows 11 24H2, build 26100, ARM64, 8 vCPUs, NVMe-backed NTFS, Defender on).
- **[checked]** type-checked for `aarch64-pc-windows-msvc` with `windows` 0.62.2. Never executed.
- **[read]** read in source code (GPUI, Rust's std, the crates named).
- **[docs]** stated by Microsoft's documentation.
- **[inferred]** nobody has tested it. Test it before building on it.

This document is long because most of it is code. Read "The short version" and "Threads and COM", then the section you need.
All Rust below comes from one crate that compiles; appendix A has the imports. Unless a section says otherwise, its code is **[ran]**.
Timings are medians with a warm file cache, on a VM that other agents were using: trust ratios and orders of magnitude, not digits.
Nothing here was measured on a cold disk, a real network, or a PC with third-party shell extensions.

## The short version

1. Use `windows` 0.62.2, the version GPUI pins. Add 12 features (below).
2. List folders with `GetFileInformationByHandleEx` and a 64 KB buffer. Never `std::fs::read_dir` on a network path: over SMB it is
   about 4 times slower before any network latency, and sends 10 times as many packets.
3. Sort with `LCMapStringEx` keys. Same order as Explorer, 5 times faster than calling `StrCmpLogicalW`.
4. Icons and type names are per extension, not per file. Only `.exe`, `.lnk`, `.ico`, `.url` and customized folders need their own lookup, and only when visible.
5. Shell COM runs on our own STA threads, never on the UI thread, never on GPUI's pools.
6. Show our own context menu instantly. Build the native one in the background for "Show more options": the first build takes 60 to 630 ms.
7. Copy with `CopyFile2`, move within a volume with `MoveFileExW`, recycle with `IFileOperation`. Guard recycling, or it deletes for good (section 8).
8. Files that live only in the cloud must never be opened for preview, thumbnails, hashing or search. The listing already says which they are.
9. Storage analysis does not need the MFT, and so no admin rights. A parallel walk covered 546,000 files in 0.73 s; reading the MFT took 0.34 s.

## What GPUI covers, and what we add

GPUI means `main` at `c267f38`. The crates.io 0.3.0 lacks the rows marked †. **[read]**

| Need | GPUI has | We add |
| --- | --- | --- |
| COM on the UI thread | `OleInitialize`, so the UI thread is an STA | Our own STA workers |
| Mica, dark title bar, snap layouts, caption buttons | Yes | Nothing |
| Light/dark change events | Yes | Nothing |
| Text scale factor † | Yes | Nothing |
| Accent color, high contrast, transparency setting | No | `look()`, section 13 |
| Animations setting | `cx.set_reduce_motion` exists, nobody sets it | Set it from `look()` |
| Files dropped onto Bex | Real files only; always answers "copy", ignores Ctrl/Shift/Alt | Our own `IDropTarget`, section 10 |
| Files dragged out † | Copy only, no drag image | Shell data object with copy/move/link |
| Files on the clipboard † | Reads and writes paths; no cut/copy flag | Section 9 |
| Open, reveal, file dialogs, recent documents †, jump list | Yes | Verbs, "Open with", properties, errors |
| Manifest | PerMonitorV2, SegmentHeap, Common Controls 6 | Our own copy, plus `longPathAware` |
| Recycle bin, icons, thumbnails, change notifications, drives, ConPTY | No | All of it |

### Dependencies

`windows` 0.101 exists. Do not use it: Cargo would build a second copy next to GPUI's 0.62.2, and `HWND` from one is not `HWND` from the other.
Before adding any Windows crate, look at `cargo tree -d`.

```toml
[target.'cfg(windows)'.dependencies]
windows-core = "0.62.2"
windows = { version = "0.62.2", features = [
  # Already on because of GPUI, so free:
  "UI_ViewManagement", "Win32_Foundation", "Win32_Graphics_Dwm", "Win32_Graphics_Gdi", "Win32_Security",
  "Win32_Storage_FileSystem", "Win32_System_Com", "Win32_System_Com_StructuredStorage", "Win32_System_DataExchange",
  "Win32_System_Diagnostics_Debug", "Win32_System_IO", "Win32_System_LibraryLoader", "Win32_System_Memory",
  "Win32_System_Ole", "Win32_System_SystemServices", "Win32_System_Threading", "Win32_System_Variant",
  "Win32_UI_Controls", "Win32_UI_HiDpi", "Win32_UI_Shell", "Win32_UI_Shell_Common",
  "Win32_UI_Shell_PropertiesSystem", "Win32_UI_WindowsAndMessaging",
  # Added by Bex. All 12 are needed by the code in this document [checked]:
  "Foundation",                                # WinRT event handlers
  "Wdk_Storage_FileSystem",                    # cloud placeholder mode
  "Win32_Globalization",                       # sort keys
  "Win32_NetworkManagement_NetManagement",     # NetShareEnum
  "Win32_NetworkManagement_WNet",              # mapped drive -> UNC
  "Win32_System_Console",                      # ConPTY
  "Win32_System_Ioctl",                        # MFT
  "Win32_System_Pipes",                        # single instance
  "Win32_System_Registry",
  "Win32_System_RemoteDesktop",                # session id
  "Win32_System_WindowsProgramming",           # DRIVE_REMOTE
  "Win32_UI_Accessibility",                    # HIGHCONTRASTW
] }
```

## Threads and COM

This is the part that decides whether Bex ever freezes. The rule: **the UI thread never calls anything that can touch a disk, a network or somebody else's DLL.**

| Thread | COM | Work |
| --- | --- | --- |
| UI (GPUI's) | STA | Start drags, own the drop target, write the clipboard. Nothing else from this document |
| `bex-shell` | STA, ours | Icons, type names, Quick Access, launching, properties windows |
| `bex-thumbs`, two of them | STA, ours | Thumbnails |
| `bex-shell-far`, `bex-thumbs-far`, one and two | STA, ours | The same for items on other computers and on discs, so that a server that is gone holds up nothing on this one |
| `bex-menu` | STA, ours | Third-party context menus. If one hangs, abandon the thread and start another |
| `bex-fileop`, one per operation | STA, ours | `IFileOperation` |
| `bex_core::worker::Worker` (not GPUI's `spawn_blocking`, whose threads never end) | none | Listings, copies, volume info, shares |
| `bex-watch` | none | `ReadDirectoryChangesW` |

- GPUI's pools never initialize COM. **[read]** `background_spawn` runs on the Win32 thread pool and `dedicated()` is a bare `std::thread`: neither pumps messages.
  Shell objects created there fail, or work until some extension expects an STA.
- An STA must pump messages, or calls from other apartments hang. The worker below does.
- Shell objects stay on the thread that made them. Send back plain data: paths, strings, BGRA bytes.
- `call` blocks. Use it from other workers. From the UI use `post`, and send the answer back through a channel that a `cx.spawn` task awaits.
- Never enter a modal loop (`DoDragDrop`, `TrackPopupMenuEx`, a dialog) inside a GPUI `update`. Windows messages keep arriving, GPUI tries to borrow the app twice, and panics. **[read]**

```rust
type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
pub struct Sta {
    tx: mpsc::Sender<Job>,
    thread_id: u32,
}

impl Sta {
    pub fn spawn(name: &str) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let (id_tx, id_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || unsafe {
                // OleInitialize = STA + clipboard/DnD. MULTITHREADED would make every shell extension
                // go through a proxy into the host STA (slower, and some extensions simply fail).
                OleInitialize(None).unwrap();
                let mut msg = MSG::default();
                // Force creation of this thread's message queue before anyone posts to it.
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                id_tx.send(GetCurrentThreadId()).unwrap();
                // An STA must pump. Jobs arrive through the channel, WM_APP is only the wake-up.
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.hwnd.is_invalid() && msg.message == WM_APP {
                        while let Ok(job) = rx.try_recv() {
                            job()
                        }
                    } else {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                CoFreeUnusedLibraries();
                OleUninitialize();
            })
            .unwrap();
        Self { tx, thread_id: id_rx.recv().unwrap() }
    }
    pub fn post(&self, job: impl FnOnce() + Send + 'static) {
        if self.tx.send(Box::new(job)).is_ok() {
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }
    pub fn call<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        self.post(move || {
            let _ = tx.send(f());
        });
        rx.recv().unwrap()
    }
}
```

## 1. Listing a folder

**Use** `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)`, 64 KB buffer, on a blocking-pool thread.

One kernel call returns about 375 entries with name, attributes, size, allocated size, all dates, file ID and reparse tag. That is every column of the
details view except "Type", and it is what sections 3 and 15 need, with no further call per file.

```rust
#[derive(Clone, Copy, Default)]
pub struct Entry {
    pub name: u32,
    pub name_len: u16,
    pub attrs: u32,
    pub reparse_tag: u32,
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub file_id: u64,
}

#[derive(Default)]
pub struct Listing {
    pub names: Vec<u16>,
    pub entries: Vec<Entry>,
}

impl Listing {
    pub fn name(&self, e: &Entry) -> &[u16] {
        &self.names[e.name as usize..e.name as usize + e.name_len as usize]
    }
    #[inline]
    fn push(&mut self, name: &[u16], mut e: Entry) {
        if matches!(name, [46] | [46, 46]) {
            return;
        }
        e.name = self.names.len() as u32;
        e.name_len = name.len() as u16;
        self.names.extend_from_slice(name);
        self.entries.push(e);
    }
}

pub fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain([0]).collect()
}

/// Win32 path -> verbatim path (`\\?\C:\..`, `\\?\UNC\server\share\..`). Input must be absolute and normalized.
pub fn verbatim(p: &Path) -> Vec<u16> {
    let s: Vec<u16> = p.as_os_str().encode_wide().collect();
    let pre = |x: &str| x.encode_utf16().collect::<Vec<u16>>();
    let mut out = if s.starts_with(&pre(r"\\?\")) || s.starts_with(&pre(r"\\.\")) {
        s
    } else if s.starts_with(&pre(r"\\")) {
        [pre(r"\\?\UNC\"), s[2..].to_vec()].concat()
    } else {
        [pre(r"\\?\"), s].concat()
    };
    out.push(0);
    out
}

struct Dir(HANDLE);

impl Drop for Dir {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_dir(dir: &Path) -> Result<Dir> {
    let p = verbatim(dir);
    // FILE_FLAG_BACKUP_SEMANTICS is required to open a directory. Do NOT add OPEN_REPARSE_POINT
    // here: we want to follow a junction/symlink the user opened.
    let h = unsafe {
        CreateFileW(
            PCWSTR(p.as_ptr()),
            FILE_LIST_DIRECTORY.0 | SYNCHRONIZE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )?
    };
    Ok(Dir(h))
}

/// GetFileInformationByHandleEx. `on_batch` runs after every kernel round trip; return false to cancel.
/// `extd` = also ask for file ids and reparse tags; falls back by itself where the filesystem has none.
pub fn by_handle(dir: &Path, buf_len: usize, mut extd: bool, mut on_batch: impl FnMut(&Listing) -> bool) -> Result<Listing> {
    let h = open_dir(dir)?;
    let mut l = Listing::default();
    let mut buf = vec![0u64; buf_len / 8];
    loop {
        let class = if extd { FileIdExtdDirectoryInfo } else { FileFullDirectoryInfo };
        let r = unsafe { GetFileInformationByHandleEx(h.0, class, buf.as_mut_ptr().cast(), buf_len as u32) };
        if let Err(e) = r {
            let is = |codes: &[WIN32_ERROR]| codes.iter().any(|c| e.code() == c.to_hresult());
            if extd && l.entries.is_empty() && is(&[ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_INVALID_FUNCTION]) {
                extd = false;
                continue;
            }
            // FILE_NOT_FOUND on the first call = an empty drive root, which has no "." entry.
            return if is(&[ERROR_NO_MORE_FILES, ERROR_FILE_NOT_FOUND]) { Ok(l) } else { Err(e) };
        }
        let mut p = buf.as_ptr().cast::<u8>();
        loop {
            unsafe {
                let (next, name, e) = if extd {
                    let i = &*p.cast::<FILE_ID_EXTD_DIR_INFO>();
                    (
                        i.NextEntryOffset,
                        slice(p, offset_of!(FILE_ID_EXTD_DIR_INFO, FileName), i.FileNameLength),
                        Entry {
                            attrs: i.FileAttributes,
                            reparse_tag: i.ReparsePointTag,
                            size: i.EndOfFile as u64,
                            alloc: i.AllocationSize as u64,
                            mtime: i.LastWriteTime,
                            ctime: i.CreationTime,
                            file_id: u64::from_le_bytes(i.FileId.Identifier[..8].try_into().unwrap()),
                            ..Default::default()
                        },
                    )
                } else {
                    let i = &*p.cast::<FILE_FULL_DIR_INFO>();
                    (
                        i.NextEntryOffset,
                        slice(p, offset_of!(FILE_FULL_DIR_INFO, FileName), i.FileNameLength),
                        Entry {
                            attrs: i.FileAttributes,
                            reparse_tag: if i.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { i.EaSize } else { 0 },
                            size: i.EndOfFile as u64,
                            alloc: i.AllocationSize as u64,
                            mtime: i.LastWriteTime,
                            ctime: i.CreationTime,
                            ..Default::default()
                        },
                    )
                };
                l.push(name, e);
                if next == 0 {
                    break;
                }
                p = p.add(next as usize);
            }
        }
        if !on_batch(&l) {
            return Ok(l);
        }
    }
}

unsafe fn slice<'a>(p: *const u8, off: usize, bytes: u32) -> &'a [u16] {
    unsafe { std::slice::from_raw_parts(p.add(off).cast(), bytes as usize / 2) }
}
```

`Entry` plus one shared `names` buffer means two allocations for a folder, not one per file.

### Measured

100,000 files with 41-character names. **[ran]**

| Method | Local NTFS | SMB loopback | TCP segments sent |
| --- | --- | --- | --- |
| `std::fs::read_dir` + metadata | 52 ms | 467 ms | 16,650 |
| `FindFirstFileExW`, standard | 109 ms | 652 ms | |
| `FindFirstFileExW`, basic | 37 ms | 407 ms | 16,663 |
| the same + `LARGE_FETCH` | 33 ms | 72 ms | 1,044 |
| `GetFileInformationByHandleEx`, 4 KB | 29 ms | 317 to 342 ms | 16,656 |
| **the same, 64 KB** | 37 to 42 ms | 103 to 137 ms | 1,618 |
| the same, 1 MB | 31 ms | 61 ms, once | 1,616 |
| `NtQueryDirectoryFileEx`, 64 KB | 40 ms | 56 ms | 1,616 |

What follows from it:

- **Locally every method is fast enough** and the differences are noise. Explorer's slowness is not in the directory read.
- **Over SMB the buffer size decides.** Rust's std uses a small buffer (no `LARGE_FETCH` **[read]**), so it sends about ten times as many packets. That fits 4,400 round trips against 270. **[inferred]**
- A buffer over 64 KB buys nothing: NTFS returned at most about 64 KB per call whatever we offered, and the segment count did not change.
- `NtQueryDirectoryFileEx` is the same kernel path without the Win32 wrapper. It is not worth depending on an NT API for.
- We chose the handle API over `LARGE_FETCH` for the file IDs, the allocated size, and because we see each batch.

### Expected latency

| Folder | First rows | Complete | Basis |
| --- | --- | --- | --- |
| Local, 100 files | 0.1 ms | 0.1 ms | **[ran]** |
| Local, 25,000 files | 1.1 to 1.6 ms | about 20 ms | **[ran]** |
| Local, 100,000 files | 12 to 16 ms | 30 to 50 ms | **[ran]**; why the first call is slow is unknown |
| Office LAN, 0.5 ms round trip, 100,000 files | 2 ms | 0.3 s (std: 2.5 s) | **[inferred]** 270 against 4,400 round trips |
| VPN, 30 ms round trip, 100,000 files | 0.1 s | 8 s (std: over 2 min) | **[inferred]** |
| Dead server | | Error at our 1 s deadline | **[ran]** |

### Streaming and cancelling

- Send the first batch to the UI at once, then at most one update per frame. NTFS returns names in index order, so the first batch is close to the top of a name-sorted view. **[inferred]**
- Sort the first batch and show it. Sort everything when the listing ends, keeping the selection and scroll anchor by file ID.
- Cancel by returning `false` from `on_batch`. That works between calls; a call stuck on a dead server needs `with_deadline` (section 11).
- Navigating away must cancel. Otherwise fast clicking through a slow share stacks up blocked threads.

### Pitfalls

- **Some filesystems reject `FileIdExtdDirectoryInfo`** with `ERROR_INVALID_PARAMETER`. The VM's own `Z:` share does. `by_handle` falls back to
  `FileFullDirectoryInfo`, and then there are no file IDs: identify rows by name. **[ran]** on both.
- NTFS directory entries can be stale: for files being written **[docs]**, and for hard links changed through another name **[inferred]**. Re-read a file with `GetFileInformationByHandle` before relying on its size.
- `file_id` above keeps 64 of 128 bits. Right for NTFS, not for ReFS (Dev Drive). Store all 128 there. **[inferred]**

### Why Explorer is slow

**[inferred]**, from its architecture, not profiled: it builds a shell item per file, loads columns through property handlers that may open the file, runs icon overlay handlers per item,
guesses the folder's type from its contents, and hosts other people's DLLs in its process. Bex avoids all five: no per-file call before the rows are on screen.

## 2. Sorting like Explorer

Explorer orders names with `StrCmpLogicalW`: digits as numbers, case ignored, by the user's locale. **Use** `LCMapStringEx` to turn each name into bytes once, then compare bytes.

```rust
/// One byte key per name. memcmp order == linguistic order with digits compared as numbers.
pub fn sort_key(name: &[u16], out: &mut Vec<u8>) {
    let flags = LCMAP_SORTKEY | LINGUISTIC_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;
    let start = out.len();
    out.resize(start + name.len() * 8 + 32, 0);
    loop {
        // For LCMAP_SORTKEY the destination is bytes and cchDest is a BYTE count; the safe wrapper
        // takes &mut [u16] and passes its len, so hand it a slice whose len() is the byte count.
        let cap = out.len() - start;
        let dst = unsafe { std::slice::from_raw_parts_mut(out[start..].as_mut_ptr().cast::<u16>(), cap) };
        let n = unsafe { LCMapStringEx(PCWSTR::null(), flags, name, Some(dst), None, None, LPARAM(0)) };
        if n > 0 {
            out.truncate(start + n as usize);
            return;
        }
        let grow = out.len() * 2;
        out.resize(grow, 0);
    }
}
```

| 100,000 names | Time |
| --- | --- |
| Sort calling `StrCmpLogicalW` | 146 ms |
| **Build keys and sort them** | 31 ms on one thread, 87 bytes per name |
| A pure Rust key (lower case, digit runs by length) | 22 ms, wrong order |

- These exact flags matter. Order was identical to `StrCmpLogicalW` for 100,000 generated names, 24,931 real ones and over 2,800 deliberately nasty pairs. Adding
  `NORM_IGNOREKANATYPE`, `NORM_IGNOREWIDTH` or `SORT_STRINGSORT` breaks it. **[ran]**, US English only.
- The pure Rust key disagrees on punctuation, accents, Cyrillic and kana. Keep it for tests on the Mac.
- For sort keys `cchDest` counts **bytes**, though the wrapper takes `&mut [u16]`. The snippet deals with it.
- Microsoft reserves the right to change `StrCmpLogicalW` between releases. **[docs]** Never store keys on disk.
- Sort `u32` indices, not entries. Break ties with the name key, then the raw name, so that the order is stable between refreshes.
- Folders first is a separate leading comparison. What Explorer does when descending, per column, needs a look at the real thing. **[inferred]** Suggested default: folders first both ways.

## 3. Attributes, cloud files, links, names

Everything here comes from the `attrs` and `reparse_tag` of the listing. No file is opened.

| What | How |
| --- | --- |
| Hidden | `HIDDEN`: dim, or omit. `HIDDEN` and `SYSTEM` together: omit unless "protected files" are on |
| Explorer's own settings | `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced`: `Hidden` (1 show, 2 hide), `ShowSuperHidden`, `HideFileExt`. Defaults on a clean PC: 2, 0, 1 **[ran]**. Follow them on first run |
| Only in the cloud | `RECALL_ON_DATA_ACCESS`, `RECALL_ON_OPEN` or `OFFLINE` |
| Always keep on this device / free up space | `PINNED` 0x80000 / `UNPINNED` 0x100000 |
| Symlink, junction, app alias, cloud | Reparse tag |

```rust
/// Opening or reading content of such a file downloads it. Listing it does not.
pub fn is_dehydrated(attrs: u32) -> bool {
    attrs & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0
}

/// Reparse kinds that matter in a listing. Tag comes from the directory entry, no open needed.
#[derive(Debug, PartialEq)]
pub enum Link {
    None,
    Symlink,
    Junction,
    Cloud,
    AppExec,
    Other(u32),
}

pub fn link_kind(attrs: u32, tag: u32) -> Link {
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
        return Link::None;
    }
    match tag {
        0xA000_000C => Link::Symlink,
        0xA000_0003 => Link::Junction, // or a volume mount point
        0x8000_001B => Link::AppExec,
        t if t & 0xFFFF_0FFF == 0x9000_001A => Link::Cloud, // IO_REPARSE_TAG_CLOUD_0..F
        t => Link::Other(t),
    }
}

/// Most processes already see placeholders as placeholders, but Windows may disguise them for some. Make it explicit.
pub fn expose_placeholders() {
    unsafe {
        windows::Wdk::Storage::FileSystem::RtlSetProcessPlaceholderCompatibilityMode(2 /* PHCM_EXPOSE_PLACEHOLDERS */);
    }
}

/// Open for preview: metadata + data, but fail instead of recalling from the cloud / tape.
pub fn open_no_recall(p: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
        .open(p)
}

pub fn registry_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some((&raw mut v).cast()), Some(&mut n)) }.ok().ok()?;
    Some(v)
}
```

`link_kind` and `registry_dword` are **[ran]**; the cloud functions are **[checked]**.

### Never download by accident

- Listing a placeholder is safe. Reading one byte downloads it. **[docs]**
- Check `is_dehydrated` in **one** function that every content reader must go through: preview, our thumbnails, type sniffing, archive listing, hashing, content search. For these files show
  the icon, the cached shell thumbnail (`SIIGBF_INCACHEONLY`) and "Available when online".
- Copying, opening and dragging out do download. That is what the user asked for. Show it as progress.
- A folder can be a placeholder too; listing it asks the provider for its contents and can be slow. The storage analyzer must skip those. **[docs]**
- `FILE_FLAG_OPEN_NO_RECALL` is documented only for "remote storage systems". Pass it as a second line of defense, never as the only one. **[inferred]**
- No OneDrive account was available. None of this has been tested against real placeholders. This is the first thing to try on a real PC.

### Paths

- **Prefix our own Win32 calls with `\\?\`** (`verbatim` above). It lifts the 260-character limit and is the only way to open, rename or delete names such as `aux` or `file.` that other systems create.
- `longPathAware` in the manifest does nothing unless `LongPathsEnabled` is 1 in the registry **[docs]**, and it is 0 by default **[ran]**. Set it anyway for the libraries we load.
- Shell APIs (`SHParseDisplayName`, `IFileOperation`, `ShellExecuteExW`) want plain paths. Strip the prefix. The `trash` crate documents the rules it found. **[read]**
- `\\server` alone is not a folder. Use `NetShareEnum` (section 11).
- UNC paths with the prefix are `\\?\UNC\server\share`.

```rust
/// None = fine. Checks one path component, the way Win32 (and so Explorer) would reject or silently alter it.
pub fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() || name.chars().all(|c| c == '.' || c == ' ') {
        return Some("Type a name.");
    }
    if name.chars().any(|c| c < ' ' || r#"<>:"/\|?*"#.contains(c)) {
        return Some(r#"A name can't contain \ / : * ? " < > |"#);
    }
    if name.ends_with(['.', ' ']) {
        return Some("A name can't end with a dot or a space.");
    } // Win32 strips them silently
    if name.encode_utf16().count() > 255 {
        return Some("That name is too long.");
    }
    let stem = name.split('.').next().unwrap().trim_end().to_ascii_uppercase();
    let port = |p: &str| {
        stem.strip_prefix(p)
            .is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}"))
    };
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT") {
        return Some("Windows reserves that name.");
    }
    None
}
```

**[ran]** on the Mac, as a unit test.

### File identity

`(volume serial, file ID)` survives renames. Use it to keep a selection across a refresh, to detect hard links, and to notice that a folder was moved.

```rust
pub fn volume_serial_and_id(p: &Path) -> Result<(u64, u128)> {
    unsafe {
        let h = CreateFileW(
            PCWSTR(crate::enumerate::verbatim(p).as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )?;
        let mut i = FILE_ID_INFO::default();
        let r = GetFileInformationByHandleEx(h, FileIdInfo, (&raw mut i).cast(), size_of::<FILE_ID_INFO>() as u32);
        CloseHandle(h)?;
        r?;
        Ok((i.VolumeSerialNumber, u128::from_le_bytes(i.FileId.Identifier)))
    }
}
```

### Downloaded files

```rust
pub fn zone_id(p: &Path) -> Option<u32> {
    let mut s = p.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    std::fs::read_to_string(s).ok()?.lines().find_map(|l| l.strip_prefix("ZoneId=")?.trim().parse().ok())
}

pub fn unblock(p: &Path) -> std::io::Result<()> {
    let mut s = p.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    match std::fs::remove_file(s) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}
```

Zone 3 is the internet. "Unblock" deletes the stream; both are **[ran]**. When Bex extracts an archive that has this mark, copy the mark to every extracted file. Skipping
that removes SmartScreen and Office's protected view. 7-Zip had this bug, as CVE-2025-0411. **[inferred]**, from memory.

## 4. Icons and thumbnails

### Icons

**Use** `SHGetFileInfoW` with `SHGFI_USEFILEATTRIBUTES` to get an index into the system image list, once per extension. Then convert each `(index, size)` to pixels once.

```rust
pub struct Bgra {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
} // premultiplied, top-down

/// Per-extension icon index (no disk access: USEFILEATTRIBUTES). `ext` like "x.jpg"; directories via FILE_ATTRIBUTE_DIRECTORY.
pub fn index_for_ext(fake_name: &str, dir: bool) -> i32 {
    index(&HSTRING::from(fake_name), if dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL }, SHGFI_USEFILEATTRIBUTES)
}

/// Per-file icon index (.exe/.lnk/.ico/.url, folders with desktop.ini). Touches the file, may load handlers.
pub fn index_for_path(p: &Path) -> i32 {
    index(&HSTRING::from(p), FILE_FLAGS_AND_ATTRIBUTES(0), SHGFI_FLAGS(0))
}

fn index(name: &HSTRING, attrs: FILE_FLAGS_AND_ATTRIBUTES, extra: SHGFI_FLAGS) -> i32 {
    let mut i = SHFILEINFOW::default();
    let r = unsafe { SHGetFileInfoW(name, attrs, Some(&mut i), size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | extra) };
    if r == 0 { -1 } else { i.iIcon }
}

pub fn image_list(size: u32) -> Result<IImageList> {
    unsafe { SHGetImageList(size as i32) }
}

/// `size`: SHIL_SMALL(16) SHIL_LARGE(32) SHIL_EXTRALARGE(48) SHIL_JUMBO(256), scaled by the *system* DPI.
pub fn pixels(list: &IImageList, idx: i32) -> Result<Bgra> {
    unsafe {
        let icon = list.GetIcon(idx, ILD_TRANSPARENT.0 | ILD_PRESERVEALPHA.0)?;
        let r = icon_to_bgra(icon);
        DestroyIcon(icon)?;
        r
    }
}

pub fn icon_to_bgra(icon: HICON) -> Result<Bgra> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(icon, &mut ii)?;
        let mut bm = BITMAP::default();
        GetObjectW(ii.hbmColor.into(), size_of::<BITMAP>() as i32, Some((&raw mut bm).cast()));
        let out = bitmap_bits(ii.hbmColor, bm.bmWidth, bm.bmHeight.abs());
        let mask = bitmap_bits(ii.hbmMask, bm.bmWidth, bm.bmHeight.abs());
        let _ = DeleteObject(ii.hbmColor.into());
        let _ = DeleteObject(ii.hbmMask.into());
        let mut px = out;
        if px.chunks_exact(4).all(|p| p[3] == 0) {
            // Legacy icon without alpha: opacity comes from the AND mask (white = transparent).
            for (p, m) in px.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                p[3] = if m[0] == 0 { 255 } else { 0 }
            }
        }
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8
            }
        }
        Ok(Bgra { w: bm.bmWidth as u32, h: bm.bmHeight.unsigned_abs(), px })
    }
}

fn bitmap_bits(bmp: HBITMAP, w: i32, h: i32) -> Vec<u8> {
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    unsafe {
        let dc = GetDC(None);
        GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
    }
    px
}
```

| Call, on a warm STA | First time | After |
| --- | --- | --- |
| Any, first in the process | 10 ms | |
| Icon index for an extension | 0.35 to 2.7 ms | 0.01 to 0.04 ms |
| Icon index for one `.exe` | 1.3 to 2.8 ms | 0.1 to 0.35 ms |
| Icon index for one `.lnk` | 17 ms | 0.5 to 1.4 ms |
| Folder with `desktop.ini` | 6.3 ms | |
| Icon to BGRA, 16 to 48 px | 5 to 54 ms for a new size | 0.06 to 0.08 ms |
| Icon to BGRA, 256 px | | 0.5 ms |
| **500 files of System32, per file** | 529 ms | 103 ms |
| **The same 500, per extension** | 21 ms | |

The plan:

1. Rows paint at once with a generic file or folder icon that we ship. Never wait for an icon.
2. Collect the extensions in the listing and look them up on `bex-shell`. A typical folder has under 20.
3. For visible rows only, look up `.exe .lnk .ico .url .cur .ani .scr .msc`, and folders with `READONLY` or `SYSTEM` set (that is how Windows marks a customized folder **[inferred]**).
   Drop requests that scroll out of view.
4. Cache pixels by `(index, device px)`, not by file. `.jpg` and `.png` share one entry.
5. Clear the index caches on `SHCNE_ASSOCCHANGED` and `SHCNE_UPDATEIMAGE` (section 12).

Pitfalls:

- Never call the per-file version on a cloud-only file, a dead share, or in a loop over a whole folder.
- `SHIL_SMALL`, `LARGE`, `EXTRALARGE` and `JUMBO` are 16, 32, 48 and 256 px at 100%, scaled by the **system** DPI, not the monitor's. Ask the list for its real size, take the next
  larger one, and scale down once. **[inferred]** for mixed-DPI setups.
- Old icons have no alpha channel. The snippet falls back to the mask.
- Draw shortcut and link arrows ourselves. Skip overlay handlers: they are third-party, per file and slow. OneDrive's state comes from the attributes.
- `GetIcon` returns a handle we own. Leaking them hits the 10,000-handle limit and then every window breaks.

### Thumbnails

**Use** `IShellItemImageFactory::GetImage` on `bex-thumbs`. It shares Explorer's cache, applies photo rotation and uses whatever codecs are installed.

```rust
/// Shell thumbnail. `flags`: SIIGBF_THUMBNAILONLY (fail rather than return an icon),
/// SIIGBF_INCACHEONLY (never extract; use on the scroll path), SIIGBF_BIGGERSIZEOK (skip the resample).
pub fn thumbnail(p: &Path, edge: i32, flags: SIIGBF) -> Result<Bgra> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(p), None)?;
        let bmp = item.GetImage(SIZE { cx: edge, cy: edge }, flags)?;
        let mut bm = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&raw mut bm).cast()));
        let px = bitmap_bits(bmp, bm.bmWidth, bm.bmHeight.abs()); // BGRA with straight alpha, see below
        let _ = DeleteObject(bmp.into());
        Ok(Bgra { w: bm.bmWidth as u32, h: bm.bmHeight.unsigned_abs(), px })
    }
}
```

| 256 px thumbnail | First extraction | From the cache |
| --- | --- | --- |
| JPEG, 12 MP | 40 ms | 0.5 ms |
| JPEG, 48 MP | 82 to 103 ms | 0.5 ms |
| PNG, screenshot | 17 ms | 0.4 ms |
| PNG, 12 MP | 177 ms | 4 to 5 ms on `Z:` |
| WebP / AVIF, 12 MP | 155 / 160 ms | 4 to 5 ms on `Z:` |
| HEIC, 12 MP | 418 ms, including loading the codec | 4 to 5 ms on `Z:` |
| PDF, DOCX, PPTX, XLSX, ZIP, HTML | Fails with `0x8004B200` | |

- Ask twice: `INCACHEONLY | THUMBNAILONLY` first, on the scroll path; it returns or fails (`0x80030002`) in 0.5 ms. Extract only for rows still visible 100 ms later.
- **A clean Windows has no thumbnails for PDF or Office files.** Previews of those have to be ours.
- `THUMBNAILONLY` matters: without it a failure returns the icon and we would cache an icon as a picture.
- `IThumbnailCache` gives the same pictures, reports whether they were cached, and was slower (1.0 ms against 0.5 ms). Keep its `ISharedBitmap` alive while reading the bitmap;
  dropping it early returned 0 x 0.
- Thumbnail handlers are third-party code. Run two threads, and replace one that has not answered in 5 s.
- **The alpha is straight, not premultiplied**, whatever is said about it elsewhere. **[ran]** at 48, 96 and 256 px, made and from the cache alike, with pictures of one colour (60, 40, 20):
  PNG, WebP, TIFF and ICO at an alpha of 64, 128 and 200 give back 59, 39, 19 and that alpha. A premultiplied one would be 15, 10, 5 at 64. GIF gives 0 or 255. HEIC, AVIF and BMP come
  opaque, also if the file has alpha. Where nothing is visible, all four bytes are 0, so an empty picture says nothing about a codec without alpha.
- **The thumbnail of a `.lnk` is that of its target. [ran]** So look at the target first: it can be on a server that must not hear who is signed in here.
- Windows makes no picture from a file with the attribute `OFFLINE` (`0x8004B200`), and leaves such files out of the picture of their folder. **[ran]** Not tried with a real cloud provider, so
  Bex doesn't ask for those in the first place.
- A share that is gone costs 5 s and more per call. Remember the server for 15 s, and keep its items off the threads that serve this computer.

## 5. Type names and default apps

**Use** the same `SHGetFileInfoW` call, with `SHGFI_TYPENAME`. Cache by extension, next to the icon index.

```rust
pub fn type_name_shgfi(fake_name: &str, dir: bool) -> String {
    let mut i = SHFILEINFOW::default();
    let a = if dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    unsafe {
        SHGetFileInfoW(
            &HSTRING::from(fake_name),
            a,
            Some(&mut i),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        )
    };
    let n = i.szTypeName.iter().position(|&c| c == 0).unwrap_or(80);
    String::from_utf16_lossy(&i.szTypeName[..n])
}

/// `what`: ASSOCSTR_FRIENDLYDOCNAME (type), ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_EXECUTABLE, ASSOCSTR_PROGID, ...
pub fn assoc(ext_with_dot: &str, what: ASSOCSTR) -> Option<String> {
    let ext = HSTRING::from(ext_with_dot);
    let mut len = 0u32;
    unsafe {
        // First call returns S_FALSE and the needed length (incl. NUL).
        let _ = AssocQueryStringW(ASSOCF_NONE, what, &ext, PCWSTR::null(), None, &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        AssocQueryStringW(ASSOCF_NONE, what, &ext, PCWSTR::null(), Some(PWSTR(buf.as_mut_ptr())), &mut len).ok().ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize - 1]))
    }
}

/// Handlers registered for "Open with" on this extension, recommended ones only.
pub fn open_with(ext_with_dot: &str) -> Result<Vec<(String, IAssocHandler)>> {
    unsafe {
        let e = SHAssocEnumHandlers(&HSTRING::from(ext_with_dot), ASSOC_FILTER_RECOMMENDED)?;
        let mut v = Vec::new();
        loop {
            let mut one = [None];
            let mut got = 0;
            if e.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(h) = one[0].take() else { break };
            let name = h.GetUIName()?;
            v.push((name.to_string().unwrap_or_default(), h));
            windows::Win32::System::Com::CoTaskMemFree(Some(name.0.cast()));
        }
        Ok(v)
    }
}
```

| Call | First | Warm |
| --- | --- | --- |
| `SHGFI_TYPENAME` | with the icon | 0.011 ms |
| `AssocQueryStringW(FRIENDLYDOCNAME)` | | 0.17 ms, same text |
| `SHAssocEnumHandlers` for `.txt` | 6 ms | 3 ms |

- Ask for icon index and type name in one call, with both flags.
- For "Open with", `open_with` lists the recommended apps. Launch with `handler.Invoke(&data_object)`. Load the list when our submenu opens, not when the menu does.
- We can't set a default app: Windows protects that choice. Send people to `ms-settings:defaultapps`. **[inferred]**

## 6. Opening files

**Use** `ShellExecuteExW` on `bex-shell`. **[checked]**, not executed.

```rust
/// verb: None = default verb (NOT "open": the default may be "edit"/"play"), or "runas", "properties", "edit", "print".
/// Run on an STA thread that pumps; SEE_MASK_NOASYNC because that thread may end right after.
pub fn launch(owner: HWND, file: &Path, verb: Option<&str>, args: Option<&str>) -> Result<()> {
    let file_w = HSTRING::from(file);
    let dir = HSTRING::from(file.parent().unwrap_or(Path::new("")));
    let verb = verb.map(HSTRING::from);
    let args = args.map(HSTRING::from);
    let mut mask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    // "properties" is a shell-folder verb, not a registry one. Its window lives on THIS thread: keep it pumping.
    if verb.as_ref().is_some_and(|v| *v == "properties") {
        mask |= SEE_MASK_INVOKEIDLIST
    }
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: mask,
        hwnd: owner,
        lpVerb: verb.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: args.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // Err(ERROR_CANCELLED) = user said no to UAC: not an error to show.
    // Err(ERROR_NO_ASSOCIATION) = show the Open With dialog.
    unsafe { ShellExecuteExW(&mut i) }
}

pub fn open_with_dialog(owner: HWND, file: &Path) -> Result<()> {
    let f = HSTRING::from(file);
    let info = OPENASINFO { pcszFile: PCWSTR(f.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION };
    unsafe { SHOpenWithDialog(Some(owner), &info) }
}
```

- **No verb** means the file type's default verb. Do not pass `"open"`: some types have none.
- `"runas"` starts it elevated, `"properties"` shows the properties window. For several files use `SHMultiFileProperties` with the data object of section 10.
- The properties window belongs to the calling thread and dies with it. That is why this runs on a worker that lives as long as the app.

| Error | Show |
| --- | --- |
| `ERROR_CANCELLED` | Nothing. The user said no to the admin prompt |
| `ERROR_NO_ASSOCIATION` | The "Open with" dialog |
| `ERROR_FILE_NOT_FOUND`, `ERROR_PATH_NOT_FOUND` | "It was moved or deleted", and refresh |
| `ERROR_ACCESS_DENIED` | "You don't have permission", with "Open as administrator" for programs |
| `ERROR_SHARING_VIOLATION` | "Another program is using it" |

- Never set `SEE_MASK_NOZONECHECKS`: it turns off the warning for downloaded programs.
- Folders, and shortcuts to folders, open in Bex. Resolve the `.lnk` with `IShellLinkW` on `bex-shell`; do not hand it to `ShellExecuteExW`, which would open Explorer.
- GPUI's `cx.open_with_system` does "open" and logs failures. It is not enough. **[read]**

### The files around it

Photos goes on to the next picture of a folder only if whoever opened it says what is around it. With a path alone its arrows do nothing. What was tried on 31 Dec 2026, in Windows 11 24H2 (26100.4349) with Photos 2608.1401.21.0, in a folder whose orders by name, date and size all differ:

| Way | Next and previous | Their order |
| --- | --- | --- |
| File Explorer | yes | That of its window, also by date and by size **[ran]** |
| `ShellExecuteExW` with the path (Bex up to 0.1.11) | none | **[ran]** |
| `Launcher.LaunchFileAsync` with `NeighboringFilesQuery` | yes, also from a program that isn't packaged, on an STA thread of its own; 125 to 370 ms from PowerShell | **Always by name**, whatever `SortOrder` says, although the same query lists its files in the right order **[ran]** |
| `ShellExecuteExW` with a site that is a list | yes | That of the list **[ran]**. This is what Bex does: `win/shell/neighbours.rs` |

The site is `hInstApp` with `SEE_MASK_FLAG_HINST_IS_SITE`, an object with `IServiceProvider`. Windows asks it for about 25 services and is content without nearly all of them. For a packaged app it wants `SID_SFolderView` (`cde725b0-ccc9-4519-917e-325d72fab4ce`) as `IFolderView2`, and then asks the view, in this order **[ran]**:

1. `GetSelectedItem`. With an error, the file opens alone.
2. `IPersistIDList::GetIDList`: the folder. Without that interface, the file opens alone.
3. `GetViewModeAndIconSize`, `GetGroupBy` (its second argument is null), `GetSortColumnCount`, `GetSortColumns`, then `IColumnManager` with `GetColumnCount` and `GetColumns`. **An error in any of these makes the whole call fail and nothing opens**, with the error of the view (`E_NOTIMPL`, `E_NOINTERFACE`).

It never asks for the items: the app gets a query and Windows reads the folder. So a list of a hundred thousand files costs no more, and what a filter hides in Bex is among the neighbours.

- It costs no time: 10 runs each by turns, from the call to the window of Photos, middle 433 ms with the path alone and 434 ms with the list; the call itself 78 and 75 ms **[ran]**.
- Two sort columns are taken: the second one decides where the first is equal **[ran]**, by type in descending order.
- A hidden picture is passed by, as from File Explorer **[ran]**. A path over 260 characters works with the short names that `shell_name` gives; the title of Photos then says `PIC1~1.JPG` for the first one **[ran]**. So does a folder on a mapped drive **[ran]**, on the VM's `Z:`, not on a file server.
- The new Media Player (11.2610.16.0) takes no neighbours for a video, from File Explorer either: "next" is grey **[ran]**.
- The scripts are in `~/.cache/bex/out/photo-neighbours-kit`: `site.cs` is a site that writes down what it is asked, `walk.ps1` walks through Photos by its window's title.
- `IAssocHandler::Invoke` has no place for a site. For "Open with", the class of the handler (`IObjectWithProgID`) goes into `lpClass` with `SEE_MASK_CLASSNAME`.
- All of these interfaces are older than Windows 10, and File Explorer uses the same way there. Not run on Windows 10.

## 7. Context menu

**The plan holds**: our own menu at once, the native one behind "Show more options". The measurements support it:

| Building the native menu, in this order in one process | First build | Warm |
| --- | --- | --- |
| Folder | **627 ms** | 20 ms |
| `.ini` file | **313 ms** | 21 ms |
| `.exe` file | 59 ms | 17 ms |
| Folder on `Z:` (after the others) | 23 ms | 21 ms |

This VM has only Microsoft's extensions. Every sync client, archiver and antivirus adds to it, and one that hangs would hang us. **[inferred]**

Windows 11's own compact menu can't be hosted: Microsoft documents how to get entries **into** it (`IExplorerCommand` plus package identity), not how to show it. **[docs]** But hosting the
classic `IContextMenu` also returns the entries of modern packaged apps. Ours contained "Edit in Notepad", "Add to Favorites" and "Ask Copilot". **[ran]** So "Show more options" should lose nothing.

```rust
pub struct Pidl(pub *mut ITEMIDLIST);

impl Pidl {
    pub fn parse(p: &Path) -> Result<Self> {
        let mut out = std::ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(p), None, &mut out, 0, None)? };
        Ok(Self(out))
    }
    /// No disk/network access: attributes come from what the listing already knows.
    pub fn simple(p: &Path, attrs: u32) -> Result<Self> {
        let find = windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW { dwFileAttributes: attrs, ..Default::default() };
        unsafe {
            let bc = CreateBindCtx(0)?;
            let data: IFileSystemBindData = SimpleBind(find).into();
            bc.RegisterObjectParam(w!("File System Bind Data"), &data)?;
            let mut out = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(p), &bc, &mut out, 0, None)?;
            Ok(Self(out))
        }
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

#[implement(IFileSystemBindData)]
struct SimpleBind(windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW);

impl IFileSystemBindData_Impl for SimpleBind_Impl {
    fn SetFindData(&self, _: *const windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW) -> Result<()> {
        Ok(())
    }
    fn GetFindData(&self, p: *mut windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW) -> Result<()> {
        unsafe { *p = self.0 };
        Ok(())
    }
}

/// All paths must share one parent folder (they do: a selection inside one listing).
fn folder_and_children(paths: &[PathBuf]) -> Result<(IShellFolder, Vec<Pidl>, Vec<*const ITEMIDLIST>)> {
    let pidls: Vec<Pidl> = paths.iter().map(|p| Pidl::parse(p)).collect::<Result<_>>()?;
    let mut folder = None;
    let mut kids = Vec::with_capacity(pidls.len());
    for p in &pidls {
        let mut last = std::ptr::null_mut();
        let f: IShellFolder = unsafe { SHBindToParent(p.0, Some(&mut last))? };
        folder.get_or_insert(f);
        kids.push(last as *const ITEMIDLIST); // points into `p`
    }
    Ok((folder.unwrap(), pidls, kids))
}

const FIRST: u32 = 1;

const LAST: u32 = 0x7FFF;

pub struct NativeMenu {
    menu: IContextMenu,
    hmenu: HMENU,
}

impl Drop for NativeMenu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

impl NativeMenu {
    /// Slow part (loads every registered extension). Call on the menu STA thread.
    pub fn build(owner: HWND, paths: &[PathBuf], extended: bool) -> Result<Self> {
        let (folder, _pidls, kids) = folder_and_children(paths)?;
        unsafe {
            let menu: IContextMenu = folder.GetUIObjectOf(owner, &kids, None)?;
            let hmenu = CreatePopupMenu()?;
            let mut flags = CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME | CMF_ITEMMENU;
            if extended {
                flags |= CMF_EXTENDEDVERBS
            } // Shift+right-click
            menu.QueryContextMenu(hmenu, 0, FIRST, LAST, flags).ok()?;
            Ok(Self { menu, hmenu })
        }
    }
    /// Right-click on empty space in a folder ("New", "Paste", "Open in Terminal", third-party entries).
    pub fn background(owner: HWND, dir: &Path) -> Result<Self> {
        let p = Pidl::parse(dir)?;
        unsafe {
            let folder: IShellFolder = SHBindToObject(None, p.0, None)?;
            let menu: IContextMenu = folder.CreateViewObject(owner)?;
            let hmenu = CreatePopupMenu()?;
            menu.QueryContextMenu(hmenu, 0, FIRST, LAST, CMF_NORMAL | CMF_EXPLORE).ok()?;
            Ok(Self { menu, hmenu })
        }
    }
    pub fn count(&self) -> i32 {
        unsafe { GetMenuItemCount(Some(self.hmenu)) }
    }
    pub fn labels(&self) -> Vec<String> {
        (0..self.count())
            .map(|i| {
                let mut b = [0u16; 128];
                let n = unsafe { GetMenuStringW(self.hmenu, i as u32, Some(&mut b), MF_BYPOSITION) };
                String::from_utf16_lossy(&b[..n as usize])
            })
            .collect()
    }
    /// Canonical verb of a chosen id ("rename", "delete", "cut", ...): Bex handles these itself.
    pub fn verb(&self, id: u32) -> Option<String> {
        let mut b = [0u16; 128];
        unsafe { self.menu.GetCommandString((id - FIRST) as usize, GCS_VERBW, None, PSTR(b.as_mut_ptr().cast()), b.len() as u32).ok()? };
        let n = b.iter().position(|&c| c == 0)?;
        Some(String::from_utf16_lossy(&b[..n]))
    }
    /// `owner` must be a window of THIS thread whose wndproc forwards WM_INITMENUPOPUP, WM_DRAWITEM,
    /// WM_MEASUREITEM and WM_MENUCHAR to `handle_menu_msg`, or submenus ("Send to", "Open with") stay empty.
    pub fn track(&self, owner: HWND, screen: POINT) -> Option<u32> {
        unsafe {
            let _ = SetForegroundWindow(owner); // otherwise the menu does not close on outside click
            let id = TrackPopupMenuEx(self.hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, screen.x, screen.y, owner, None).0;
            let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
            (id != 0).then_some(id as u32)
        }
    }
    pub fn handle_menu_msg(&self, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            if let Ok(m3) = self.menu.cast::<IContextMenu3>() {
                let mut r = LRESULT(0);
                m3.HandleMenuMsg2(msg, w, l, Some(&mut r)).ok()?;
                Some(r)
            } else {
                self.menu.cast::<IContextMenu2>().ok()?.HandleMenuMsg(msg, w, l).ok()?;
                Some(LRESULT(0))
            }
        }
    }
    pub fn invoke(&self, owner: HWND, id: u32, at: POINT) -> Result<()> {
        let verb = (id - FIRST) as usize;
        let i = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: SEE_MASK_UNICODE | CMIC_MASK_PTINVOKE | SEE_MASK_ASYNCOK,
            hwnd: owner,
            lpVerb: PCSTR(verb as *const u8), // MAKEINTRESOURCE
            lpVerbW: PCWSTR(verb as *const u16),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: at,
            ..Default::default()
        };
        unsafe { self.menu.InvokeCommand((&raw const i).cast()) }
    }
}
```

`build`, `labels` and `verb` are **[ran]**. `background`, `track`, `handle_menu_msg` and `invoke` are **[checked]**: they need a visible window, which this task could not use.

Improvements to the plan:

1. **Start building when our menu has been open for 300 ms**, on `bex-menu`. By the time someone moves to "Show more options" it is usually ready. Don't do it at startup: it loads many DLLs.
2. **Give up after 3 s**, say so, abandon the thread and start a new one. A stuck extension can't be cancelled.
3. **Take over the verbs we implement.** When the user picks `cut`, `copy`, `paste`, `delete`, `rename`, `link` or `properties` in the native menu, `verb(id)` names it: run Bex's version. `rename` does
   nothing otherwise, because it needs a shell view.
4. **Show the menu from `bex-menu` too**, with a small hidden window of that thread as owner. The UI thread stays free. Don't make GPUI's window the owner: owner and owned on different
   threads share one input queue. **[inferred]**
5. Forward `WM_INITMENUPOPUP`, `WM_DRAWITEM`, `WM_MEASUREITEM` and `WM_MENUCHAR` to `handle_menu_msg`, or "Send to" and "Open with" stay empty. **[docs]**
6. `Shift` + right-click passes `extended: true`. `Shift+F10` opens the classic menu in Explorer. **[docs]**
7. Skip empty names and command ids that have no canonical verb: that is normal for third-party entries.
8. **Every menu that is built leaves a thread behind**, in Explorer as well: Windows' "Work Folders" (`WorkfoldersShell.dll`) starts one and never ends it. **[ran]** So never build one on a click
   or when the selection changes. Keep the DLL loaded (`GET_MODULE_HANDLE_EX_FLAG_PIN`), or it goes away under those threads.
9. Check that the hidden window really got the foreground before `TrackPopupMenuEx`. If somebody has gone on to another program meanwhile it doesn't, and the menu then stays open whatever they press
   or click. **[ran]**

Our menu for the common case: Open, Open with, Open in new tab, Cut, Copy, Paste, Copy path, Rename, Delete, Extract, Properties, Show more options. All of it comes from what the listing knows.
For "New", read `ShellNew` keys from the registry in the background; the native background menu's "New" needs a shell view. **[inferred]**

## 8. File operations

| Operation | Use | Why |
| --- | --- | --- |
| Rename, move within a volume | `MoveFileExW` | Atomic, no data moves. `IFileOperation` took 90 ms for its first rename |
| Copy, move between volumes | Our engine on `CopyFile2` | 2 to 6 times faster for small files. Our progress, pause, conflict and error UI |
| Recycle | `IFileOperation` | The supported way into the bin, so Explorer can restore |
| Delete for good | Our engine (`DeleteFileW`, `RemoveDirectoryW`) | Ask first |
| Anything that fails with access denied | The same operation through `IFileOperation` | It shows the admin prompt |
| Extract | Our engine | |

| Measured | Time |
| --- | --- |
| Copy 1,000 files of 20 KB, `CopyFile2` | 190 to 510 ms with 1 to 16 threads, no clear trend |
| The same, `IFileOperation` | 1,229 ms |
| Copy 4 files of 64 MB, `CopyFile2` / `IFileOperation` | 60 to 78 ms / 119 ms |
| Recycle 99 files | 965 ms, about 10 ms each |
| Undo one recycle by renaming it back | 0.5 ms |
| Create 100,000 small files, 8 threads | 48 s |

The last row is what extracting a large archive costs whatever the decompressor does. Defender is the likely reason. **[inferred]**

### Recycling safely

When a volume has no recycle bin (network shares, many USB sticks), `IFileOperation` **deletes permanently, without asking**, if we suppress its dialogs. **[read]** in the `trash` crate. If we do not,
it hangs on a modal box: our share test did exactly that without `FOF_NOCONFIRMATION`. **[ran]** The working combination, also **[ran]**:

- `FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION`, plus a progress sink.
- The sink's `PreDeleteItem` refuses when `TSF_DELETE_RECYCLE_IF_POSSIBLE` is missing. On `\\localhost\C$` the call returned `E_ABORT` and the file was still there; on `C:` it was recycled.
- On `E_ABORT`, ask "This will be deleted permanently" and use our own delete.
- Never `FOF_WANTNUKEWARNING`: also modal, and `FOF_NO_UI` does not suppress it. **[read]** in the `trash` crate.

**That guard is not enough.** **[ran]** later, with the tests of `bex-platform/src/win/file_operation.rs`: a file that is larger than the bin has the flag `TSF_DELETE_RECYCLE_IF_POSSIBLE` in
`PreDeleteItem`, and is then deleted for good. With other items in the same operation, the first of them is deleted for good too, however small it is. So Bex measures items against the size of the
bin before Windows sees them, gives `IFileOperation` one item at a time, and mostly doesn't use it: `win/bin_folder.rs` renames an item into `$Recycle.Bin\<SID>` as `$R…` and writes the `$I…`
record beside it. A rename can't lose anything, Explorer lists and restores such items like its own, and a folder with 10,000 files is one step instead of 15 to 23 s.

```rust
pub enum Op {
    Recycle,
    Delete,
    Move(PathBuf),
    Copy(PathBuf),
    Rename(String),
}

#[derive(Debug, Default, Clone)]
pub struct Outcome {
    pub aborted: bool,
    pub failed: Vec<(PathBuf, HRESULT)>,
    pub recycled: Vec<(PathBuf, PathBuf)>,
}

/// STA thread only. One IFileOperation = one entry in Explorer's undo stack.
pub fn run(
    owner: HWND,
    items: &[PathBuf],
    op: &Op,
    cancel: std::sync::Arc<AtomicBool>,
    on_progress: Box<dyn Fn(u32, u32)>,
) -> Result<Outcome> {
    unsafe {
        let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        let mut flags = FOF_NOCONFIRMMKDIR | FOF_NOERRORUI | FOF_SILENT | FOFX_ADDUNDORECORD | FOFX_SHOWELEVATIONPROMPT;
        match op {
            // RECYCLEONDELETE (Win8+) replaces ALLOWUNDO for deletes. NOCONFIRMATION is required too: without it
            // a volume with no bin opens a modal "permanently delete?" box even with FOF_SILENT. The sink's
            // PreDeleteItem is what stops the permanent delete. Never WANTNUKEWARNING (also modal).
            Op::Recycle => flags |= FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION,
            Op::Delete => flags |= FOF_NOCONFIRMATION,
            _ => flags |= FOF_ALLOWUNDO,
        }
        fo.SetOwnerWindow(owner)?;
        fo.SetOperationFlags(flags)?;
        let sink: IFileOperationProgressSink =
            Sink { recycle: matches!(op, Op::Recycle), cancel, on_progress, out: Default::default() }.into();
        let cookie = fo.Advise(&sink)?;
        for p in items {
            let it: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(p.as_path()), None)?;
            match op {
                Op::Recycle | Op::Delete => fo.DeleteItem(&it, None)?,
                Op::Move(to) => fo.MoveItem(&it, &folder(to)?, PCWSTR::null(), None)?,
                Op::Copy(to) => fo.CopyItem(&it, &folder(to)?, PCWSTR::null(), None)?,
                Op::Rename(n) => fo.RenameItem(&it, &HSTRING::from(n.as_str()), None)?,
            }
        }
        let r = fo.PerformOperations(); // blocks; pumps this STA
        fo.Unadvise(cookie)?;
        let mut out = sink.cast_object_ref::<Sink>().unwrap().out.borrow().clone();
        out.aborted |= fo.GetAnyOperationsAborted()?.as_bool();
        if let Err(e) = r
            && e.code() != COPYENGINE_E_USER_CANCELLED
            && e.code() != ERROR_CANCELLED.to_hresult()
        {
            return Err(e);
        }
        Ok(out)
    }
}

unsafe fn folder(p: &Path) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(p), None) }
}

#[implement(IFileOperationProgressSink)]
struct Sink {
    recycle: bool,
    cancel: std::sync::Arc<AtomicBool>,
    on_progress: Box<dyn Fn(u32, u32)>,
    out: std::cell::RefCell<Outcome>,
}

impl Sink {
    fn note(&self, item: Ref<IShellItem>, hr: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        unsafe {
            let path = |i: &IShellItem| {
                i.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|s| {
                    let p = PathBuf::from(s.to_string().unwrap_or_default());
                    CoTaskMemFree(Some(s.0.cast()));
                    p
                })
            };
            let src = path(item.ok()?)?;
            if hr.is_err() {
                self.out.borrow_mut().failed.push((src, hr))
            }
            // On recycle psiNewlyCreated is the item inside $Recycle.Bin: keep it for our own Undo.
            else if let Some(n) = new.as_ref() {
                self.out.borrow_mut().recycled.push((src, path(n)?))
            }
        }
        Ok(())
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, i: Ref<IShellItem>, _: &PCWSTR, hr: HRESULT, n: Ref<IShellItem>) -> Result<()> {
        self.note(i, hr, n)
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(&self, _: u32, i: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, hr: HRESULT, n: Ref<IShellItem>) -> Result<()> {
        self.note(i, hr, n)
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, i: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, hr: HRESULT, n: Ref<IShellItem>) -> Result<()> {
        self.note(i, hr, n)
    }
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
        // Not set = no bin here (network share, bin disabled, too big): the shell would destroy the item.
        // Abort instead, then let the user confirm a permanent delete. (Same guard as Electron.)
        if self.recycle && flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, i: Ref<IShellItem>, hr: HRESULT, n: Ref<IShellItem>) -> Result<()> {
        self.note(i, hr, n)
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, total: u32, done: u32) -> Result<()> {
        (self.on_progress)(done, total);
        if self.cancel.load(Relaxed) { Err(COPYENGINE_E_USER_CANCELLED.into()) } else { Ok(()) }
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}
```

Recycle, move, copy and rename are **[ran]**. Permanent delete, cancelling and the admin prompt are **[checked]**.

- Recycling a folder is one item however much is in it. Recycling 1,000 selected files takes about 10 s: show progress.
- One `run` is one undo step.

### Undo

- The sink reports where each item went (`C:\$Recycle.Bin\<user>\$Rxxxxxx.txt`). Keep the pairs. To undo, rename `$R…` back **[ran]** and delete its `$I…` twin, or the bin keeps a dead entry **[inferred]**.
- `FOFX_ADDUNDORECORD` also puts the operation on Explorer's undo stack. **[docs]** Our own copies and moves are not on it, so Ctrl+Z in Explorer won't undo them. Bex needs its own stack for all operations.
- Undo of a copy deletes the copies: only if size and date are unchanged. Undo must never overwrite.
- For a recycle bin view, list `FOLDERID_RecycleBinFolder` as a shell folder and restore with `MoveItem`. Take the name from `PKEY_FileName`, not the display name, which may lack the extension. **[read]** in `trash`.

### Our copy engine

```rust
pub struct CopyCtx {
    pub done: AtomicU64,
    pub cancel: AtomicBool,
}

/// One file. Copies data, ADS (incl. Zone.Identifier) and attributes; not ACLs (inherited from the target folder).
/// Windows may turn this into a block clone (Dev Drive) or a server-side copy (same SMB server) by itself.
pub fn copy_file(from: &Path, to: &Path, overwrite: bool, size: u64, ctx: &CopyCtx) -> Result<()> {
    unsafe extern "system" fn progress(m: *const COPYFILE2_MESSAGE, c: *const c_void) -> COPYFILE2_MESSAGE_ACTION {
        unsafe {
            let ctx = &*c.cast::<CopyCtx>();
            if (*m).Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
                ctx.done.fetch_add((*m).Info.ChunkFinished.uliChunkSize, Relaxed);
            }
            if ctx.cancel.load(Relaxed) { COPYFILE2_PROGRESS_CANCEL } // deletes the partial target
            else { COPYFILE2_PROGRESS_CONTINUE }
        }
    }
    let mut cancel = BOOL(0);
    let mut flags = COPYFILE_FLAGS(0);
    if !overwrite {
        flags |= COPY_FILE_FAIL_IF_EXISTS
    }
    // Unbuffered only pays off for files that would flush the cache, and needs an aligned pipeline inside CopyFile2.
    if size >= 256 << 20 {
        flags |= COPY_FILE_NO_BUFFERING
    }
    let p = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: flags,
        pfCancel: &mut cancel,
        pProgressRoutine: Some(progress),
        pvCallbackContext: (ctx as *const CopyCtx).cast_mut().cast(),
    };
    unsafe { CopyFile2(PCWSTR(crate::enumerate::verbatim(from).as_ptr()), PCWSTR(crate::enumerate::verbatim(to).as_ptr()), Some(&p)) }
}

/// Same-volume move/rename: atomic, no data copied. ERROR_NOT_SAME_DEVICE => copy + delete.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    unsafe {
        MoveFileExW(PCWSTR(crate::enumerate::verbatim(from).as_ptr()), PCWSTR(crate::enumerate::verbatim(to).as_ptr()), MOVE_FILE_FLAGS(0))
    }
}
```

Copying is **[ran]** with files up to 64 MB. Cancelling, overwriting and the unbuffered path for large files are **[checked]**.

- `CopyFile2` copies data, alternate streams (so the download mark too) and attributes, but not ACLs. **[docs]** The modified date is kept, the creation date is new. **[inferred]**
- It can use server-side copy between folders of one server, and block cloning on Dev Drive, without our help. **[inferred]**
- Use 4 workers locally, 1 on a hard disk, 8 over a network. **[inferred]** Our numbers were too noisy to prefer one.
- Walk the source first, but start copying at once. Show "calculating" rather than wait for a total.
- Write to the final name; a cancelled `CopyFile2` removes its partial file and returns `ERROR_REQUEST_ABORTED`. **[docs]** Set folder dates after their contents.
- Conflicts: `COPY_FILE_FAIL_IF_EXISTS` reports `ERROR_FILE_EXISTS`. Don't check first, then copy: something can appear in between.
- Links: `COPY_FILE_COPY_SYMLINK` copies the link itself, and needs admin rights or Developer Mode. Junctions we recreate. Never walk into either while moving or deleting.
- For "in use by", the Restart Manager (`RmGetList`) names the program. Feature `Win32_System_RestartManager`. **[inferred]**

## 9. Clipboard

**Use** `CF_HDROP` for the paths plus `Preferred DropEffect` for cut or copy. GPUI ignores the second, so a cut in Explorer pasted through GPUI becomes a copy. **[read]**

```rust
fn hglobal<T: Copy>(head: &[u8], data: &[T]) -> Result<HGLOBAL> {
    unsafe {
        let n = std::mem::size_of_val(data);
        let g = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, head.len() + n)?;
        let p = GlobalLock(g).cast::<u8>();
        std::ptr::copy_nonoverlapping(head.as_ptr(), p, head.len());
        std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), p.add(head.len()), n);
        let _ = GlobalUnlock(g);
        Ok(g)
    }
}

pub fn hdrop(paths: &[PathBuf]) -> Result<HGLOBAL> {
    let mut wide: Vec<u16> = paths.iter().flat_map(|p| crate::enumerate::wide(p)).collect();
    wide.push(0);
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: BOOL(1), ..Default::default() };
    let head = unsafe { std::slice::from_raw_parts((&raw const head).cast::<u8>(), size_of::<DROPFILES>()) };
    hglobal(head, &wide)
}

pub fn fmt(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

/// Copy/cut files so Explorer can paste them. `owner` must be a window of the calling thread.
pub fn clipboard_put(owner: HWND, paths: &[PathBuf], cut: bool) -> Result<()> {
    let files = hdrop(paths)?;
    let effect = hglobal::<u8>(&(if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY | DROPEFFECT_LINK }).0.to_ne_bytes(), &[])?;
    unsafe {
        OpenClipboard(Some(owner))?;
        let r = (|| {
            EmptyClipboard()?;
            SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(files.0)))?;
            SetClipboardData(fmt(CFSTR_PREFERREDDROPEFFECT), Some(HANDLE(effect.0)))?;
            Ok(())
        })();
        CloseClipboard()?;
        r
    }
}

/// (paths, is_cut). Call off the UI thread: delayed rendering can block on the owner app.
pub fn clipboard_get() -> Result<(Vec<PathBuf>, bool)> {
    unsafe {
        OpenClipboard(None)?;
        let r = (|| {
            let h = HDROP(GetClipboardData(CF_HDROP.0 as u32)?.0);
            let paths = hdrop_paths(h);
            let cut = GetClipboardData(fmt(CFSTR_PREFERREDDROPEFFECT)).ok().is_some_and(|h| {
                let g = HGLOBAL(h.0);
                let v = *GlobalLock(g).cast::<u32>();
                let _ = GlobalUnlock(g);
                v & DROPEFFECT_MOVE.0 != 0 && v & DROPEFFECT_COPY.0 == 0
            });
            Ok((paths, cut))
        })();
        let _ = CloseClipboard();
        r
    }
}

pub fn hdrop_paths(h: HDROP) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    unsafe {
        (0..DragQueryFileW(h, u32::MAX, None))
            .map(|i| {
                let mut b = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
                let n = DragQueryFileW(h, i, Some(&mut b)) as usize;
                std::ffi::OsString::from_wide(&b[..n]).into()
            })
            .collect()
    }
}

/// DO NOT USE. Kept as what the documentation suggests: it loses files. See the third point below.
pub fn paste_succeeded(data: &IDataObject) -> Result<()> {
    set_u32(data, CFSTR_PASTESUCCEEDED, DROPEFFECT_MOVE.0)?;
    unsafe { OleSetClipboard(None) }
}

fn set_u32(data: &IDataObject, name: PCWSTR, v: u32) -> Result<()> {
    let g = hglobal::<u8>(&v.to_ne_bytes(), &[])?;
    let (f, m) = medium(fmt(name) as u16, g);
    unsafe { data.SetData(&f, &m, true) }
}

fn medium(cf: u16, g: HGLOBAL) -> (FORMATETC, STGMEDIUM) {
    (
        FORMATETC { cfFormat: cf, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 },
        STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: g }, pUnkForRelease: std::mem::ManuallyDrop::new(None) },
    )
}
```

Writing takes 0.02 ms, reading 0.005 ms, and the cut flag survives the round trip. **[ran]**, in a private clipboard so that nobody's real one was touched.
Copying, cutting and pasting between Bex and Explorer have been run since, in both directions, with the code in `crates/bex-platform/src/win/clipboard.rs`.

- After a cut, dim the rows. Restore them when the clipboard changes (`AddClipboardFormatListener`, `WM_CLIPBOARDUPDATE`).
- `OpenClipboard` fails while another program holds it. Retry for about 100 ms.
- **When we have moved the files, only empty the clipboard. Send neither `Paste Succeeded` nor `Performed DropEffect`.** After `Paste Succeeded = MOVE`, Explorer puts the originals in the Recycle Bin, even with nothing else sent. **[ran, 24 December, in the VM]** `Clipboard::files_were_moved` in `bex-platform` does it right.
- Reading can block on the program that owns the clipboard. Read on `bex-shell`, except for the cheap test "is there something to paste": `IsClipboardFormatAvailable`.
- Attachments from Outlook, files from a remote desktop session and entries of a zip open in Explorer arrive as `FileGroupDescriptorW` and `FileContents`, not `CF_HDROP`. Second milestone.
- Keep GPUI's clipboard for text.

## 10. Drag and drop

All of this section is **[checked]** only. Dragging needs a real pointer. Test it by hand in the VM first.

### Out of Bex

```rust
/// Shell data object: CF_HDROP + "Shell IDList Array" + FileGroupDescriptor..., i.e. what Explorer itself drags.
pub fn data_object(paths: &[PathBuf]) -> Result<IDataObject> {
    let (folder, _p, kids) = folder_and_children(paths)?;
    unsafe { folder.GetUIObjectOf(HWND::default(), &kids, None) }
}

/// Blocks in a modal loop until drop/cancel. Call from a foreground task, NEVER inside App/Window update.
pub fn drag_out(hwnd: HWND, paths: &[PathBuf]) -> Result<DROPEFFECT> {
    let data = data_object(paths)?;
    set_u32(&data, CFSTR_PREFERREDDROPEFFECT, DROPEFFECT_COPY.0)?;
    // Default IDropSource + default drag image (via WM_GETDRAGIMAGE / DragSourceHelper) come for free.
    let e = unsafe { SHDoDragDrop(Some(hwnd), &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)? };
    Ok(e) // on an optimized move the target did the delete and this returns NONE/COPY: just let the watcher refresh
}
```

- The shell's own data object carries every format Explorer offers, so all targets work. Building it took 0.2 to 0.5 ms. **[ran]**
- Start it from a `cx.spawn` task after GPUI's drag threshold. It blocks until the drop, but Windows keeps delivering messages and GPUI keeps drawing. **[read]**
- Do not delete anything afterwards, whatever it returns. Explorer moves the files itself. Let the watcher update the list.
- S3 objects and archive entries have no path. Either download to a temporary folder first (simple, delays the drop) or offer `FileGroupDescriptorW` with streams. **[inferred]** Start with the first.

### Into Bex

GPUI registers a drop target per window that always answers "copy". Replace it:

```rust
/// `allowed` is what the source permits. `keys` also carries MK_RBUTTON: remember it, and on Drop show
/// "Copy here / Move here / Create shortcuts here / Cancel" (the button is already up by then).
#[derive(Clone, Copy)]
pub struct Hover {
    pub at: POINT,
    pub keys: MODIFIERKEYS_FLAGS,
    pub allowed: DROPEFFECT,
}

pub enum DropEvent {
    Enter(Vec<PathBuf>, Hover),
    Over(Hover),
    Leave,
    Drop(Hover, IDataObject),
}

/// Replaces GPUI's target: RevokeDragDrop(hwnd); RegisterDragDrop(hwnd, &our).
#[implement(IDropTarget)]
pub struct BexDropTarget {
    pub hwnd: HWND,
    pub helper: IDropTargetHelper,
    pub on: Box<dyn Fn(DropEvent) -> DROPEFFECT>,
}

impl BexDropTarget {
    fn hover(&self, p: &POINTL, keys: MODIFIERKEYS_FLAGS, effect: *mut DROPEFFECT) -> Hover {
        let mut at = POINT { x: p.x, y: p.y };
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut at);
            Hover { at, keys, allowed: *effect }
        }
    }
}

/// Explorer rules: Ctrl=copy, Shift=move, Alt or Ctrl+Shift=link, else move on the same volume, copy otherwise.
pub fn effect_for(keys: MODIFIERKEYS_FLAGS, same_volume: bool, allowed: DROPEFFECT) -> DROPEFFECT {
    let (c, s, alt) = (keys.contains(MK_CONTROL), keys.contains(MK_SHIFT), keys.0 & 0x20 != 0);
    let want = if alt || (c && s) {
        DROPEFFECT_LINK
    } else if c {
        DROPEFFECT_COPY
    } else if s || same_volume {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    [want, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_LINK].into_iter().find(|&e| allowed.contains(e)).unwrap_or(DROPEFFECT_NONE)
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for BexDropTarget_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?;
        unsafe {
            let (f, _) = medium(CF_HDROP.0, HGLOBAL::default());
            // No CF_HDROP = virtual files (Outlook, zip, browser): read FileGroupDescriptorW/FileContents instead.
            let paths = data
                .GetData(&f)
                .map(|mut m| {
                    let v = hdrop_paths(HDROP(m.u.hGlobal.0));
                    ReleaseStgMedium(&mut m);
                    v
                })
                .unwrap_or_default();
            *effect = (self.on)(DropEvent::Enter(paths, self.hover(pt, keys, effect)));
            self.helper.DragEnter(self.hwnd, data, &POINT { x: pt.x, y: pt.y }, *effect)
        }
    }
    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            *effect = (self.on)(DropEvent::Over(self.hover(pt, keys, effect)));
            self.helper.DragOver(&POINT { x: pt.x, y: pt.y }, *effect)
        }
    }
    fn DragLeave(&self) -> Result<()> {
        (self.on)(DropEvent::Leave);
        unsafe { self.helper.DragLeave() }
    }
    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let data = data.ok()?;
        unsafe {
            let hover = self.hover(pt, keys, effect);
            self.helper.Drop(data, &POINT { x: pt.x, y: pt.y }, *effect)?;
            // Queue the copy/move and return at once: the source app is blocked until we do. We did the whole
            // move ourselves ("optimized move"), so never answer MOVE: the source would delete the originals.
            *effect = match (self.on)(DropEvent::Drop(hover, data.clone())) {
                DROPEFFECT_MOVE => {
                    let _ = set_u32(data, CFSTR_PERFORMEDDROPEFFECT, DROPEFFECT_NONE.0);
                    DROPEFFECT_NONE
                }
                e => e,
            };
        }
        Ok(())
    }
}

pub fn install_drop_target(hwnd: HWND, on: Box<dyn Fn(DropEvent) -> DROPEFFECT>) -> Result<()> {
    unsafe {
        let helper: IDropTargetHelper = CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)?;
        let _ = RevokeDragDrop(hwnd); // drops GPUI's handler
        let t: IDropTarget = BexDropTarget { hwnd, helper, on }.into();
        RegisterDragDrop(hwnd, &t)
    }
}
```

- Call `install_drop_target` on the UI thread right after the window opens. GPUI calls `RevokeDragDrop` for its window when it closes, which then removes ours. **[read]**
- `on` runs on the UI thread, inside a Windows callback. It must not call `update` if GPUI is already in one: use `AsyncApp`, treat a failed borrow as "keep the last answer", and forward positions with
  `window.dispatch_event(PlatformInput::FileDrop(..), cx)` so that `drag_over` styles keep working.
- Return the effect from the last known hover target. Never touch the disk in `DragOver`; "same volume" comes from the drive list.
- Explorer's rules: Ctrl copies, Shift moves, Alt or Ctrl+Shift links. Otherwise move on the same volume, copy across volumes. `effect_for` does that. **[inferred]** from long-standing behavior.
- Dropping on an `.exe` or a zip means "open with" or "add to". Later.

## 11. Places

| What | Use | Time, first / warm |
| --- | --- | --- |
| Desktop, Downloads, OneDrive, ... | `SHGetKnownFolderPath` + `KF_FLAG_DONT_VERIFY` | 1 ms / 0.002 ms |
| Drive letters and types | `GetLogicalDrives`, `GetDriveTypeW` | 0.013 ms / 0.001 ms |
| Label, filesystem, free space | `GetVolumeInformationW`, `GetDiskFreeSpaceExW` | 0.04 to 0.5 ms; **unbounded on a dead share** |
| Quick Access | Shell folder `679f85cb-...` | 17 to 40 ms / 3 ms |
| Shares of a server | `NetShareEnum` | 4 ms / 1 ms on localhost |

```rust
pub fn known_folder(id: &GUID) -> Result<PathBuf> {
    unsafe {
        // DONT_VERIFY: do not touch the disk (Documents may be redirected to a dead server).
        let p = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None)?;
        let r = p.to_string().unwrap_or_default().into();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(r)
    }
}

#[derive(Debug, Clone)]
pub struct Drive {
    pub root: String,
    pub kind: u32,
    pub remote: Option<String>,
}

/// Cheap, never touches a server: letters, type, and the UNC target of mapped drives.
pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask >> i & 1 == 1)
        .map(|i| {
            let root = format!("{}:\\", (b'A' + i) as char);
            let kind = unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) };
            let remote = (kind == DRIVE_REMOTE)
                .then(|| {
                    let mut b = [0u16; 1024];
                    let mut n = b.len() as u32;
                    unsafe { WNetGetConnectionW(&HSTRING::from(&root[..2]), Some(PWSTR(b.as_mut_ptr())), &mut n) }.ok().ok()?;
                    Some(String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0)?]))
                })
                .flatten();
            Drive { root, kind, remote }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Volume {
    pub label: String,
    pub fs: String,
    pub serial: u32,
    pub flags: u32,
    pub total: u64,
    pub free: u64,
}

/// CAN BLOCK for tens of seconds on a dead share or a sleeping USB disk: worker thread + timeout only.
pub fn volume(root: &str) -> Result<Volume> {
    let r = HSTRING::from(root);
    let (mut label, mut fs, mut v) = ([0u16; 261], [0u16; 261], Volume::default());
    unsafe {
        // No "insert a disk" dialogs from an empty card reader.
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, None);
        GetVolumeInformationW(&r, Some(&mut label), Some(&mut v.serial), None, Some(&mut v.flags), Some(&mut fs))?;
        GetDiskFreeSpaceExW(&r, None, Some(&mut v.total), Some(&mut v.free))?;
    }
    let s = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
    v.label = s(&label);
    v.fs = s(&fs);
    Ok(v)
}

/// Quick Access pins (Explorer's Home). STA thread. `shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}` lists pinned + frequent folders.
pub fn quick_access() -> Result<Vec<(PathBuf, bool)>> {
    const PINNED: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x30c8eef4_a832_41e2_ab32_e3c3ca28fd29), pid: 4 }; // System.Home.IsPinned
    unsafe {
        let f: IShellItem = SHCreateItemFromParsingName(w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"), None)?;
        let e: IEnumShellItems = f.BindToHandler(None, &BHID_EnumItems)?;
        let mut v = Vec::new();
        loop {
            let mut one = [None];
            let mut n = 0;
            if e.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(i) = one[0].take() else { break };
            let Ok(p) = i.GetDisplayName(SIGDN_FILESYSPATH) else { continue };
            let path = PathBuf::from(p.to_string().unwrap_or_default());
            CoTaskMemFree(Some(p.0.cast()));
            let pinned = i.cast::<IShellItem2>().and_then(|i| i.GetBool(&PINNED)).map(|b| b.as_bool()).unwrap_or(false);
            v.push((path, pinned));
        }
        Ok(v)
    }
}

/// Shares of `\\server`. Blocks on DNS + SMB: worker thread only.
pub fn shares(server: &str) -> std::result::Result<Vec<String>, u32> {
    unsafe {
        let (mut buf, mut read, mut total) = (std::ptr::null_mut(), 0, 0);
        let r = NetShareEnum(&HSTRING::from(server), 1, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, None);
        if r != 0 && r != ERROR_MORE_DATA.0 {
            return Err(r);
        }
        let v = std::slice::from_raw_parts(buf.cast::<SHARE_INFO_1>(), read as usize)
            .iter()
            .filter(|s| s.shi1_type.0 & 0xFF == STYPE_DISKTREE.0 && s.shi1_type.0 & STYPE_SPECIAL.0 == 0)
            .map(|s| s.shi1_netname.to_string().unwrap_or_default())
            .collect();
        NetApiBufferFree(Some(buf.cast()));
        Ok(v)
    }
}

/// Run blocking filesystem work with a deadline; the thread is abandoned, not killed.
/// `cancel_io(thread)` can free most of them early.
pub fn with_deadline<T: Send + 'static>(d: std::time::Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    use std::os::windows::io::AsRawHandle;
    let (tx, rx) = mpsc::channel();
    let t = std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(d) {
        Ok(v) => Some(v),
        Err(_) => {
            unsafe {
                let _ = CancelSynchronousIo(HANDLE(t.as_raw_handle()));
            }
            None
        }
    }
}
```

No mapped drive was available, so `Drive::remote` is only **[checked]**.

- `GetDriveTypeW` and the drive mask never contact a server. Draw the nav pane from those, then fill in labels and free space one drive at a time.
- **A dead server blocked for longer than our 1 s deadline**, both for `NetShareEnum` and for a plain `exists()`. **[ran]** Anything that takes a path goes through `with_deadline`. The thread may live on, so allow
  one pending probe per server and remember the failure for 30 s.
- OneDrive's "back up my folders" moves Desktop, Documents and Pictures. Always ask for the known folder, never build `%USERPROFILE%\Desktop`.
- Quick Access returns pinned folders and frequent ones, and recent files. `System.Home.IsPinned` tells them apart; the snippet has the right key. **[ran]**
- Pin and unpin with the verbs `pintohome` and `unpinfromhome`. **[ran]** Undocumented, so also keep Bex's own list.
- Mapped drives that are offline still appear. Show them at once, grayed when the probe fails.
- `Network` discovery is slow by design. Accept typed `\\server` and remember servers. Don't browse.
- A mapped drive is invisible to an elevated Bex. **[inferred]** Store the UNC path (`Drive::remote`) in saved tabs.

### Pins of Explorer, and bookmarks of Clover

Bex shows what is pinned elsewhere (ux-spec.md, "Pins of File Explorer and Clover") and never writes to it.

**Explorer.** The folder above, with `System.Home.IsPinned`, kept to items that are `SFGAO_FILESYSTEM | SFGAO_FOLDER` and not
`SFGAO_STREAM` (a zip). Explorer keeps the list in `%APPDATA%\Microsoft\Windows\Recent\AutomaticDestinations\
f01b4d95cf55d32a.automaticDestinations-ms`. Its format is not documented, so Bex does not read it: size and date only say
whether the shell must be asked again. Code: `crates/bex-platform/src/win/shell/quick_access.rs`.

- Pinning or unpinning changes that file within 0.04 to 0.9 s, also with the verbs `pintohome` and `unpinfromhome`. **[ran]**
- **The order** is `System.Home.SortOrder` (`30c8eef4-a832-41e2-ab32-e3c3ca28fd29`, 3; a `VT_UI4`): 0 for the first pin, 1 for
  the next, and 0xFFFFFFFF for what isn't pinned. Explorer's own view of the folder says that it sorts by
  `prop:System.Home.SortOrder;System.ItemNameDisplay;` (`SortColumns` of its `ShellFolderView`), so Bex sorts the pins by it
  too. `IShellFolder::CompareIDs` is no help: it calls any two pins equal, and with `SHCIDS_CANONICALONLY` it gives an order
  of its own. **[ran]**
- The enumeration came in that same order each time on Windows 11 24H2, with 18 pins (27 Dec 2026): pinned one after the other
  with names that sort differently, moved by dragging in the navigation pane, some opened often, unpinned and pinned again,
  one of them by a `\\localhost\c$` path, and after a restart of Explorer. **[ran]** An enumeration promises no order, so the
  sort is a safeguard. Explorer's Home page itself shows the old order after a drag until F5.
- Dragging a pin in an Explorer window that isn't in front leaves the other program in front. Bex then doesn't come to the
  front and doesn't ask again, until somebody switches to it from another window or presses F5 on Home. **[ran]**
- None of the folders is looked at: a deleted one still counts as a folder, and with
  a pin on a server that gave no answer at all the list took 0.3 s, where a look at that folder took 21 s. **[ran]**
- 11 pins take 30 to 60 ms on a worker, up to 250 ms on a busy PC. **[ran]** 18 pins: 33.0 ms before the sort
  and 33.3 ms with it (medians of 11 each, taking turns, `bex-cli places` in a VM, a debug build). **[ran]**
- **Recent files and frequent folders** are in the same folder, not pinned: a file has no `SFGAO_FOLDER` (a zip has it with
  `SFGAO_STREAM`). For a file `System.DateAccessed` is when it was opened, in UTC: the same second as its link in
  `%APPDATA%\Microsoft\Windows\Recent`, also for files on drives that are gone. For a frequent folder it is 1601, so there is
  only an order. The recent files are kept in `5f7b5f1e01b83767.automaticDestinations-ms`. **[ran]**
- Windows 10: not seen. The file manager [Files](https://github.com/files-community/Files) 3.0 reads the same property of the
  same folder and asks for Windows 10 2004 (`QuickAccessService.cs`, `TargetPlatformMinVersion` 10.0.19041), so it should be
  there. **[inferred]** If it is not, the log says "none of the 12 items in Quick access says whether it is pinned". Whether
  `System.Home.SortOrder` is there is not known either. If a pin has none, all stay in the order of the enumeration, and the log
  and "Copy diagnostic info" say "18 have no place, so all are in the order of the list".

**Clover** ("Chrome tabs for Explorer", ejie.me). There is no description of its files, and it was not run for this: it
hooks into explorer.exe. What was found, from its installer taken apart (`setup_clover@3.5.4.exe` from
[ejie.me](http://en.ejie.me/download.html), 12,424,408 bytes, Clover.exe 3.5.4.20416) and from two public pages:

| Finding | Seen in |
| --- | --- |
| It uses Chromium's bookmarks: `BookmarkModel`, `BookmarkNode`, `bookmark\bookmark_model.cpp` | names inside Clover.exe |
| The words of Chrome's bookmark file stand together: `bookmark_bar`, `other`, `roots`, `checksum`, `version`, `date_added`, `type`, `name`, `folder`, `children` | strings in Clover.exe |
| The pieces of the path: `Clover`, `User Data`, `Default\`, `Bookmarks` | strings in Clover.exe |
| Addresses are written as `file:///`, and This PC as `::{20D04FE0-...}` | strings in Clover.exe |
| `%LOCALAPPDATA%\Clover\User Data\Default\` holds `Preferences` and `Current Tabs` in version 3.0 | [advanceduninstaller.com](https://www.advanceduninstaller.com/Clover-3_0-7f7c688fb0b755bc347bda9a4984d311-application.htm) |
| `Bookmarks.bak` lies in the same folder: Chromium writes that beside `Bookmarks` | [shouldicleanit.com](https://shouldicleanit.com/apps/clover-bookmarks-backup) |

So Bex reads `%LOCALAPPDATA%\Clover\User Data\Default\Bookmarks` as Chrome's JSON: `roots.bookmark_bar` and then
`roots.other`, nodes of `type` `url` (with `name` and `url`) or `folder` (with `name` and `children`). **[inferred]** Nobody
has tried it beside a real Clover. The log and "Copy diagnostic info" name the first part of that path that isn't there. Version 3.5 can also sign in to an account of its own (it has a `user.db`); whether the
bookmarks then lie elsewhere is not known.

What its order can look like (the same Clover.exe, read again on 27 Dec 2026, not run): the code is of a Chromium from about
2011 (it has ICU 4.6), and it knows two roots only, `bookmark_bar` and `other`; there is no `synced`, and a check in it says
`type == BookmarkNode::BOOKMARK_BAR ||type == BookmarkNode::OTHER_NODE`. **[read in the exe]** In Chromium the array `children`
is the order on the bar, and nothing in the exe hints at another one or at a field for a place. **[inferred]** `push_url` stands
among the keys and is no key of Chromium's; what it is for is not known, and Bex passes it over. Code: `crates/bex-platform/src/pins.rs`, which takes any of the forms
`file:///C:/a%20b`, `file://server/share`, `C:\a` and `\\server\share`, and leaves out everything that is no folder address.

## 12. Noticing changes

**Use** `ReadDirectoryChangesW` on the visible folder only, and `SHChangeNotifyRegister` for drives and file associations.

```rust
#[derive(Debug)]
pub enum Change {
    Batch(Vec<(u32, String)>),
    Rescan,
    Gone,
}

/// One folder, not recursive. Runs until `stop` is signalled.
pub fn watch(dir: &Path, stop: HANDLE, on: impl Fn(Change)) -> Result<()> {
    unsafe {
        let h = CreateFileW(
            PCWSTR(crate::enumerate::verbatim(dir).as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        )?;
        let ev = CreateEventW(None, false, false, None)?;
        // 64 KB is the hard maximum for SMB; bigger fails with ERROR_INVALID_PARAMETER there.
        let mut buf = vec![0u32; 16 * 1024];
        let mask = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_ATTRIBUTES;
        loop {
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            if ReadDirectoryChangesW(h, buf.as_mut_ptr().cast(), (buf.len() * 4) as u32, false, mask, None, Some(&mut ov), None).is_err() {
                on(Change::Gone);
                break;
            }
            if WaitForMultipleObjects(&[ev, stop], false, INFINITE) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(h, Some(&ov));
                let mut n = 0;
                let _ = GetOverlappedResult(h, &ov, &mut n, true); // the kernel still owns buf until this returns
                break;
            }
            let mut n = 0;
            match GetOverlappedResult(h, &ov, &mut n, false) {
                Ok(()) if n == 0 => on(Change::Rescan), // overflow
                Ok(()) => {
                    let mut v = Vec::new();
                    let mut p = buf.as_ptr().cast::<u8>();
                    loop {
                        let i = &*p.cast::<FILE_NOTIFY_INFORMATION>();
                        v.push((
                            i.Action.0,
                            String::from_utf16_lossy(std::slice::from_raw_parts(i.FileName.as_ptr(), i.FileNameLength as usize / 2)),
                        ));
                        if i.NextEntryOffset == 0 {
                            break;
                        }
                        p = p.add(i.NextEntryOffset as usize);
                    }
                    on(Change::Batch(v));
                }
                Err(e) if e.code() == ERROR_NOTIFY_ENUM_DIR.to_hresult() => on(Change::Rescan),
                Err(_) => {
                    on(Change::Gone);
                    break;
                } // folder deleted, share dropped, USB pulled
            }
        }
        let _ = CloseHandle(ev);
        CloseHandle(h)
    }
}

/// Shell notifications: drives added/removed, media, rename across the namespace, association changes.
pub fn shell_notify(hwnd: HWND, msg: u32) -> u32 {
    let entry = SHChangeNotifyEntry { pidl: std::ptr::null_mut(), fRecursive: true.into() }; // desktop root
    let events = SHCNE_DRIVEADD.0
        | SHCNE_DRIVEREMOVED.0
        | SHCNE_MEDIAINSERTED.0
        | SHCNE_MEDIAREMOVED.0
        | SHCNE_NETSHARE.0
        | SHCNE_NETUNSHARE.0
        | SHCNE_ASSOCCHANGED.0
        | SHCNE_UPDATEIMAGE.0
        | SHCNE_FREESPACE.0;
    unsafe { SHChangeNotifyRegister(hwnd, SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery, events as i32, msg, 1, &entry) }
}
```

`watch` is **[ran]**: first event 0.5 ms after a file appears. `shell_notify` is **[checked]**.

- **Creating 5,000 files produced 4,782 separate wake-ups.** Collect changes and apply them at most every 50 ms, and at most every 500 ms while they keep coming.
- More than about 500 changes, or an overflow (0 bytes returned **[docs]**): list the folder again. It takes 20 ms.
- Records carry a name and an action, nothing else. Look up size and date for changed names in one batch, off the UI thread.
- Over a network the buffer may not exceed 64 KB **[docs]**, and events can be missing. Also list again on `F5`, on window activation, and after our own operations. **[inferred]**
- Our handle does not stop anyone from deleting or renaming the folder (`FILE_SHARE_DELETE`). On a USB drive it does block "Safely remove": close it on `WM_DEVICECHANGE`/`DBT_DEVICEQUERYREMOVE`,
  after `RegisterDeviceNotification` on the handle. **[inferred]**
- Give `shell_notify` a hidden window on `bex-shell`. Its messages must be opened with `SHChangeNotification_Lock`. **[docs]**
- It is Explorer that keeps the list of who wants to hear about changes. After it was restarted, nothing comes any more. Register again on the message `TaskbarCreated`, if `Shell_TrayWnd` belongs to another
  process than before. **[ran]**
- The `notify` crate (9.0.1) does the same with one thread and a 64 KB buffer, and reports overflow as a rescan. **[read]** Fine to use, but the code above is all we need.

## 13. Look and feel

```rust
#[derive(Debug, Default)]
pub struct Look {
    pub dark: bool,
    pub accent: [(u8, u8, u8); 7],
    pub animations: bool,
    pub transparency: bool,
    pub text_scale: f64,
    pub high_contrast: bool,
}

pub fn look() -> Result<Look> {
    let s = UISettings::new()?;
    let c = |t| s.GetColorValue(t).map(|c| (c.R, c.G, c.B));
    let fg = c(UIColorType::Foreground)?;
    let mut hc = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, Some((&raw mut hc).cast()), Default::default())? };
    Ok(Look {
        dark: 5 * fg.1 as u32 + 2 * fg.0 as u32 + fg.2 as u32 > 8 * 128,
        accent: [
            c(UIColorType::AccentDark3)?,
            c(UIColorType::AccentDark2)?,
            c(UIColorType::AccentDark1)?,
            c(UIColorType::Accent)?,
            c(UIColorType::AccentLight1)?,
            c(UIColorType::AccentLight2)?,
            c(UIColorType::AccentLight3)?,
        ],
        animations: s.AnimationsEnabled()?,        // == SPI_GETCLIENTAREAANIMATION
        transparency: s.AdvancedEffectsEnabled()?, // "Transparency effects": use an opaque colour when off
        text_scale: s.TextScaleFactor()?,
        high_contrast: hc.dwFlags.contains(HCF_HIGHCONTRASTON),
    })
}

/// Fires on a threadpool thread; keep both the UISettings and the tokens alive.
pub fn on_look_changed(f: impl Fn() + Send + Sync + Clone + 'static) -> Result<UISettings> {
    use windows::Foundation::TypedEventHandler;
    let s = UISettings::new()?;
    let g = f.clone();
    s.ColorValuesChanged(&TypedEventHandler::new(move |_, _| {
        g();
        Ok(())
    }))?;
    let g = f.clone();
    s.AnimationsEnabledChanged(&TypedEventHandler::new(move |_, _| {
        g();
        Ok(())
    }))?;
    s.AdvancedEffectsEnabledChanged(&TypedEventHandler::new(move |_, _| {
        f();
        Ok(())
    }))?;
    Ok(s)
}

pub fn corners(hwnd: HWND, pref: DWM_WINDOW_CORNER_PREFERENCE) -> Result<()> {
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const pref).cast(), 4) }
}
```

| Setting | Source | In Bex |
| --- | --- | --- |
| Light or dark | GPUI's `window.appearance()` | Theme |
| Accent and its six shades | `look().accent` | Selection, focus, progress. In dark mode use `Light2`, in light mode `Dark1` for fills **[inferred]** |
| Transparency effects off | `look().transparency` | Opaque background instead of Mica |
| Animation effects off | `look().animations` | `cx.set_reduce_motion(true)` |
| Text size | `cx` text scale from GPUI, or `look().text_scale` | Scale fonts and row height |
| High contrast | `look().high_contrast` | System colors from `GetSysColor`, no Mica, visible borders |
| Mica, rounded corners, snap layouts | GPUI and DWM | Nothing |

- `look()` costs 2.1 ms the first time and 0.02 ms after. Call it on a worker during startup. **[ran]**
- `on_look_changed` fires on a thread-pool thread, sometimes several times for one change. Hop to the UI thread and coalesce. **[checked]**
- Pop-ups that should have square or small corners: `corners(hwnd, DWMWCP_ROUNDSMALL)`. Main windows need nothing.
- Fonts: "Segoe UI Variable" for text, "Segoe Fluent Icons" for symbols. Both ship with Windows 11.

## 14. Process and startup

### One process

The second `bex.exe` hands its arguments to the first and exits. It must do so before it touches GPUI or COM.

```rust
fn pipe_name() -> String {
    let mut s = 0;
    unsafe {
        let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut s);
    }
    format!(r"\\.\pipe\bex-{s}") // per logon session: RDP + console users must not share
}

pub enum Role {
    First(OwnedHandle),
    Forwarded,
}

/// First thing in main(), before GPUI/COM. ~100 us when we are the first instance.
pub fn claim(args: &str) -> Result<Role> {
    unsafe {
        let m = CreateMutexW(None, false, w!("Local\\bex-single-instance"))?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Ok(Role::First(OwnedHandle::from_raw_handle(m.0)));
        }
        let name = HSTRING::from(pipe_name());
        for _ in 0..50 {
            // SECURITY_IDENTIFICATION: the server may not impersonate us.
            match CreateFileW(
                &name,
                GENERIC_WRITE.0 | FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                None,
            ) {
                Ok(h) => {
                    let mut pid = 0;
                    GetNamedPipeServerProcessId(h, &mut pid)?;
                    let _ = AllowSetForegroundWindow(pid); // we own the foreground right now: hand it over
                    std::fs::File::from_raw_handle(h.0).write_all(args.as_bytes()).map_err(|_| windows::core::Error::from_thread())?;
                    return Ok(Role::Forwarded);
                }
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let _ = WaitNamedPipeW(&name, 2000);
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)), // server thread not up yet
            }
        }
        Err(ERROR_TIMEOUT.into())
    }
}

/// Background thread in the first instance.
pub fn serve(on_open: impl Fn(String)) -> Result<()> {
    let name = HSTRING::from(pipe_name());
    let mut first = FILE_FLAG_FIRST_PIPE_INSTANCE; // fail if somebody squats the name
    loop {
        unsafe {
            let h = CreateNamedPipeW(
                &name,
                PIPE_ACCESS_INBOUND | first,
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                0,
                4096,
                0,
                None,
            );
            if h == INVALID_HANDLE_VALUE {
                return Err(windows::core::Error::from_thread());
            }
            first = Default::default();
            if let Err(e) = ConnectNamedPipe(h, None)
                && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                CloseHandle(h)?;
                continue;
            }
            let mut s = String::new();
            if std::fs::File::from_raw_handle(h.0).take(64 << 10).read_to_string(&mut s).is_ok() {
                on_open(s)
            }
        }
    }
}
```

Claiming takes 0.02 ms; handing over takes 0.1 ms and arrived 3 times out of 3. **[ran]**

- `AllowSetForegroundWindow` is what lets the running window come to the front. Without it the taskbar button only flashes. **[inferred]**
- Treat what arrives as untrusted: any program of the same user can write to the pipe. Accept paths to open. Never verbs.
- A running elevated Bex should not accept requests from a normal one. Include elevation in the pipe's name. **[inferred]**

### "Open in Bex"

```rust
/// "Open in Bex" for folders, drives and folder background. HKCU: no admin, easy to remove.
pub fn register_folder_verb(exe: &Path) -> Result<()> {
    for (class, arg) in [("Directory", "%1"), ("Drive", "%1"), ("Directory\\Background", "%V")] {
        let base = format!("Software\\Classes\\{class}\\shell\\Bex");
        set(&base, None, "Open in Bex")?;
        set(&base, Some("Icon"), &format!("\"{}\",0", exe.display()))?;
        // Trailing backslash problem: "C:\" -> `C:"`. Parse the raw command line, or append a dot-less `\.`.
        set(&format!("{base}\\command"), None, &format!("\"{}\" \"{arg}\"", exe.display()))?;
    }
    unsafe {
        windows::Win32::UI::Shell::SHChangeNotify(
            windows::Win32::UI::Shell::SHCNE_ASSOCCHANGED,
            windows::Win32::UI::Shell::SHCNF_IDLIST,
            None,
            None,
        )
    };
    Ok(())
}

fn set(key: &str, name: Option<&str>, v: &str) -> Result<()> {
    let v: Vec<u16> = v.encode_utf16().chain([0]).collect();
    let name = name.map(HSTRING::from);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
            REG_SZ.0,
            Some(v.as_ptr().cast()),
            (v.len() * 2) as u32,
        )
    }
    .ok()
}
```

**[checked]**. In Windows 11 a registry verb appears under "Show more options" only. The short menu needs an `IExplorerCommand` DLL and a signed sparse package. **[docs]** Later.

`"%1"` for a drive is `"C:\"`, and the usual argument parser turns that into `C:"`. Strip a trailing quote.

### Win+E

Since 24 December Bex can take it, when the person turns on "Open Bex with Win+E" (`bex_platform::win_e`). Tried on Windows 11 24H2 (26100.4349, ARM64) with `reg.exe` and a small program that logs how it was started.

**How.** Explorer owns the key. At each press it starts the verb `opennewwindow` of its own class, and the person's part of the registry goes before that of Windows. Two values are enough **[ran]**:

```
HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command
    (Default)         REG_SZ    "C:\Tools\Bex\bex.exe"
    DelegateExecute   REG_SZ    (empty: hides the one of Windows, which is File Explorer's class)
```

It holds from the next press on, and so does deleting it: no restart of Explorer, no sign-out, no administrator. On a clean Windows the key does not exist, and this puts any PC back: `reg delete "HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}" /f`

**What else follows the key** **[ran]**, except where it says otherwise:

| Opens the command | Still opens File Explorer |
| --- | --- |
| Win+E | File Explorer in Start; Win+X, then E |
| The File Explorer button on the taskbar, when it has no window below it (see below) | A folder from another program (`open`, `explore` and `opennewwindow` of the folder), unless [the other switch](#folders-from-other-programs) is on |
| `explorer` and `explorer.exe` without an argument, also from Win+R | `explorer.exe C:\folder`, `/select,file`, `/e`, `shell:MyComputerFolder` |
| | `SHOpenFolderAndSelectItems`, which is "Open file location" of most programs |
| | Control Panel, the Recycle Bin, This PC, a zip (each opened with ShellExecute, as a double-click or a browser does) |

So a program that wants File Explorer must name a place: `explorer.exe` alone can open Bex, and from Bex that would be windows without end. "Open in File Explorer" does (`crates/bex-workbench/src/file_explorer.rs`).

**The File Explorer button and the windows below it** **[ran]**, with a test program and with Bex. The button starts the program with its own link as the title (`STARTF_TITLEISLINKNAME`, `...\User Pinned\TaskBar\File Explorer.lnk`), and Windows then puts the windows of that program below the yellow icon. The next press only shows them. `SetCurrentProcessExplicitAppUserModelID` before the first window takes them out, and each press opens one more. Which name it is given matters:

| Name | |
| --- | --- |
| One of our own, at every start | Whoever has pinned the program before gets a second icon beside the pinned one: the pinned link doesn't know that name |
| The path of the `.exe`, only when the button started it | What Windows takes itself for a program without a name. The windows are below the pinned icon of the program, if there is one, and otherwise have one of their own. **Bex does this** (`bex_platform::process::leave_file_explorer_button`) |

In `Program Files` Windows writes the start of the path as the GUID of the folder, so a Bex pinned from there would still get a second icon after such a start **[inferred]**. A name may have 128 characters **[docs]**; from a longer path the windows stay below the yellow icon.

**When the program can't be started** **[ran]**

| `bex.exe` is | A press gives |
| --- | --- |
| deleted, moved, or on a drive letter that is not there | At once a box of Explorer: title "Explorer.EXE", text "Application not found", button OK. The same at the next press. Now and then nothing at all: two presses of one test gave no box within 6 s, and 16 more, made in the same ways to find out why, all gave it within 0.2 s. The taskbar's button has another box: "This file does not have an app associated with it for performing this action..." |
| on a server that doesn't answer | Nothing for 21 s, then the same box. Win+E works again at once when the key is removed |
| slow (5 s to its window) | Nothing until the window comes, with the keyboard in it. A second press starts it a second time |

**How fast** **[ran]**, release build, no accessibility client, from the key press until the new window is in front with the keyboard, Bex or Explorer already running. Two people measured it on two VMs, 12 and 5 presses each: Bex median 100 and 89 ms (79 to 142), File Explorer 356 and 188 ms (172 to 590). So about 0.1 s against 0.2 to 0.4 s. When Bex is not running, 0.2 to 0.5 s, now and then 0.9 to 1.4 s. With `bex.exe` itself on a network share a press took 1.4 s, because each one reads the program again: keep it on the PC's own disk.

- The process that Windows starts hands over through the pipe and ends; it calls `AllowSetForegroundWindow` before it says anything, and that right outlives it. It need not stay until the window is there.
- 20 presses in 2 s: with Bex running 11 to 20 new windows and at most 2 to 4 processes at a time; from nothing 7 to 17 windows and at most 5 to 12 processes, more of them the busier the PC. One process is left at the end each time. File Explorer made 13 windows of it. Presses that arrive while a window is on its way open no other.
- A second press takes the right to the front away from the window that the first one is opening. So the press that opens nothing brings that window forward instead.
- While Bex copies 20,000 small files a press can take 0.7 to 3.8 s, and 0.15 to 0.25 s again once it is done. Its main thread answers within 81 ms all the while, so the time goes before or beside it (the start of the second process, or the disk); which was not looked into. File Explorer took 0.5 to 1.3 s in such a test.
- On another virtual desktop the new window opens there, and the desktop does not change.

**The path** **[ran]**. Spaces, commas, Hebrew, `a=b;c&d^e` and a drive that is a share need only the quotes. Percent signs need nothing: Windows reads which program to start *before* it replaces `%1`, `%L`, `%V` and names of variables, so `100%Lab` and even `%TEMP%` as names of folders start the right program. Only the program's own command line is garbled (`...\100::{52205FD8-...}ab\bex.exe`), so ask `GetModuleFileName`, never `argv[0]`. Doubling the percent signs breaks it. A path of 310 characters gives "Application not found", with `\\?\` too; 210 works, and Bex refuses from 260 on. The current folder is `C:\Windows\System32`.

**Why not `explorer.exe "C:\...\bex.exe"` as the command.** It is tempting: when `bex.exe` is gone, File Explorer opens (in Documents) instead of the box **[ran]**. But it takes about 290 ms longer at every press (median of 8: 622 against 328 ms with the test program), and a `bex.exe` that carries the mark of a download is stopped by SmartScreen, "Windows protected your PC", which the direct command is not **[ran]**. Starting programs through `explorer.exe` is also a known way to hide them (LOLBAS), which security software looks for **[docs]**.

**The other ways**

| | |
| --- | --- |
| `RegisterHotKey(MOD_WIN, 'E')` | Refused beside a running Explorer: error 1409, already registered **[ran]**. Explorer lets go of the key when `E` is in `DisabledHotkeys` (`HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced`), which it reads only when it starts as the shell ([Geoff Chappell](https://geoffchappell.com/notes/windows/shell/explorer/globalhotkeys.htm)) **[docs]**, not tried. Then the key works only while Bex runs, and does nothing at all otherwise |
| A low-level keyboard hook | Not to be built. Every key pressed on the PC would pass through Bex, security software treats that as a key logger, and it works only while Bex runs |
| Bex as the first button on the taskbar | Win+1 opens it. Changes nothing in Windows, and is the thing to recommend where the switch is not wanted |

**Other versions of Windows.** Windows 10 has the same key: it is described for it since [2017](https://www.hexacorn.com/blog/?p=4480), with the same effect on `explorer.exe` without an argument, and the Files app writes the same two values **[docs]**. For Windows Server nothing was found; from 2016 on it has the shell of Windows 10, so the same is to be expected **[inferred]**. Directory Opus and FreeCommander offer Win+E too, each by a means of its own. The Files app also takes over `Folder\shell\open\command` and `explore`, for all folders. Bex takes less, so that File Explorer goes on without it: see below.

**On a company PC**

- No administrator is needed, and other people on the PC are not touched **[ran]**.
- The policy "Turn off Windows Key hotkeys" (`NoWinKeys`) turns off Win+E altogether, for File Explorer and for Bex **[docs]**. "Prevent access to registry editing tools" stops `reg.exe`, not Bex **[ran]**: the line above then says "Registry editing has been disabled by your administrator", and the key stays. The way back there is any `bex.exe`: started from another folder on the PC it takes the key of one that is gone, or turn the switch on, and "off" removes it. Where AppLocker or App Control allows only known programs, `bex.exe` doesn't start at all, and this is no exception **[docs]**.
- **Security software may report it.** A class of the person's own that goes before one of Windows is what attackers use to stay on a PC: MITRE lists it as [T1546.015](https://attack.mitre.org/techniques/T1546/015/), "COM hijacking", and Hexacorn describes this very key as such. Elastic's rule ["Component Object Model Hijacking"](https://www.elastic.co/guide/en/security/8.19/component-object-model-hijacking.html) reports every `DelegateExecute` written for a person, unless the program is signed by a known publisher or lies in `Program Files`; severity low **[docs]**. Bex is not signed, and the row in Settings says to ask IT first. Microsoft Defender in the VM (on, `C:\BexTest` not excluded) reported nothing **[ran]**; what a managed product with its own rules says is not known. So the IT department should hear of it before colleagues turn it on: which program (`bex.exe`), which key, and that a person does it with a switch.

**What Bex keeps in the key.** `Bex.Exe`, `Bex.KeysMade`, and `Bex.Before` and `Bex.BeforeDelegateExecute` when another program had the key, all beside the two values. So the switch asks the registry and nothing else, "off" restores exactly what was there, and the one `reg delete` above removes every trace.

**For the README of the package.** Both ways back are needed: `reg delete` is refused where the registry tools are blocked. Each was run as it is written here. "On if it is off" is for a `bex.exe` that was on a drive or server that doesn't answer: a new copy doesn't take the key from that one by itself.

```
OPENING BEX WITH WIN+E

Settings, Startup, "Open Bex with Win+E" makes Win+E open Bex instead of File
Explorer. It is off until you turn it on, and it is for you only, not for others
on the same PC. The File Explorer button on the taskbar then opens Bex too, while
no File Explorer window is open. Folders that other programs open have a switch
of their own, below. File Explorer stays in Start, and in Bex as "Open in File Explorer"
(Ctrl+Shift+P). Keep bex.exe on the PC's own drive for this.

On a company PC, ask your IT department before you turn it on. Security software
may report it, because harmful programs use the same setting. What to tell them:
bex.exe, which is not signed, writes the command for Win+E under
HKEY_CURRENT_USER\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}
and only when a person turns the switch on. If they object, pin Bex to the
taskbar and drag it to the first place: Win+1 opens it, and nothing in Windows
is changed.

Turn the switch off before you delete bex.exe. If you forgot, Win+E does nothing
or says "Application not found". Either of these puts it right:

- Put bex.exe back into any folder and start it. In Settings, Startup, turn "Open
  Bex with Win+E" on if it is off, and then off.
- Or paste this line into a Command Prompt. It is refused where the company has
  blocked the registry tools; use the first way there.
  reg delete "HKCU\Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}" /f
```

### Folders from other programs

Since 26 December Bex can open them, when the person turns on "Open folders from other apps in Bex" (`bex_platform::win_e`, the same code as for the key). Tried on Windows 11 24H2 (26100.4349, ARM64), first with a small program that logs how it was started, then with Bex and Edge. **Not seen on Windows 10.**

**How.** For the person only, no administrator, nothing of Bex loaded into another program:

```
HKCU\Software\Classes\Directory\shell                  (Default) = bex,open
HKCU\Software\Classes\Directory\shell\bex              ProgrammaticAccessOnly = (empty)
HKCU\Software\Classes\Directory\shell\bex\command      (Default) = "C:\Tools\Bex\bex.exe" --from-windows "%1"
                                                        DelegateExecute = (empty)
HKCU\Software\Classes\Directory\shell\explore          the same two keys
HKCU\Software\Classes\Directory\shell\open             MultiSelectModel = Document
HKCU\Software\Classes\Directory\shell\open\command     (Default) = %SystemRoot%\Explorer.exe  (REG_EXPAND_SZ)
                                                        DelegateExecute = {11dbb47c-a525-400b-9e80-a54615a090c0}
HKCU\Software\Classes\Drive\shell                      all of it once more: a drive's root is no Directory
```

Windows' own default there is `none`, which leads on to the class `Folder` and File Explorer. It holds from the next folder on, and so does removing it: no restart, no sign-out. `open` is a copy of the one that Windows has in the class `Folder`: File Explorer. Why it is there comes next. Up to 0.1.10 the default was `open`, and `open` was Bex's hidden verb.

**What other programs' verbs do, and the bug of 0.1.10** (reported by a user, and seen on 31 December 2026 **[ran]**). File Explorer doesn't see a verb with `ProgrammaticAccessOnly`. When the default names only such a verb, it does not go on to the class `Folder`: it takes the first verb of `Directory` or `Drive` that it does see, whoever's that is. With VLC installed, a double-click on a folder added it to the playlist (`AddToPlaylistVLC`). On a drive it was `encrypt-bde-elev`, BitLocker, which Windows itself brings in `HKLM` (the test VM has it too). A PC without such a verb shows nothing of this, which is how the first tests missed it: **test with a visible verb of another program under both keys**. A second name in the default that File Explorer does see ends that search, so the default is `bex,open`.

Measured with a visible verb `AddToPlaylistTest` under both keys. "Other" is that verb, "Explorer" is what happens with the switch off. "Not written" lets the `none` of `HKLM` show through:

| Way of opening | `open` (0.1.10) | empty | not written, or `none` | `open,none` | `bex,none` | **`bex,open` (Bex now)** |
| --- | --- | --- | --- | --- | --- | --- |
| Double-click or Enter in a window, on the desktop, on a drive in This PC | Other | Other | Explorer | Other | not tried | **Explorer** |
| "Open" in File Explorer's menu, folder and drive | Bex | not seen | Bex | Bex | not tried | **Explorer** |
| Shortcut, `ShellExecute` with an id list | Other | Other | Explorer | not tried | Other | **Explorer** |
| `ShellExecute` with a path and no verb, `start` | Bex | Bex | Explorer | not tried | Bex | **Bex** |
| "Show in folder" (`SHOpenFolderAndSelectItems`) | Bex | Bex | Explorer | not tried | Bex | **Bex** |
| The verb `explore` | Bex | Bex | Bex | not tried | Explorer (not registered there) | **Bex** |
| The verb `open` | Bex | Bex | Bex | not tried | Explorer (not registered there) | **Explorer** |

- **The price is the verb `open`**: a program that names it gets File Explorer. "Open" in File Explorer's menu calls the same verb, so a hidden `open` of Bex took that too, with any default. Nothing was found that tells the two apart.
- The second verb has to be one that File Explorer sees. With `Extended` or `LegacyDisable` it is passed over, and the other program's verb runs again **[ran]**. So Bex takes these two and `ProgrammaticAccessOnly` out of an `open` that another program left there for the person, and "off" puts them back. One in `HKLM` stays as it is (not tried).
- Under the name `open` it takes the place of Windows' own in the menu, which has the same entries as with the switch off. Two things look different: "Show more options" has the other programs' verbs above "Pin to Quick access", and in the first menu the picture beside "Open" is that of Bex, as with 0.1.10. That picture comes from the first name of the default; `Icon` on either verb did not change it **[ran]**.
- Two folders and Enter, Ctrl and a double-click, a shortcut in a window and a folder in an "Open" dialog do the same as with the switch off **[ran]**.

**What 0.1.10 left is repaired at the next start** of the new `bex.exe` in the same place (`Key::follow_move`): the old registration is taken out, with what was there before put back, and the new one is written. When the default is no longer the `open` that Bex wrote, somebody changed it by hand, mostly to `none` against this very bug. It stays, all the rest of Bex's is taken out, and the switch is off: beside a `none`, only `explore` would still reach Bex. Another copy of Bex that still exists keeps its old registration until it is updated itself. Seen with the released 0.1.10 (x64) **[ran]**.

**Which registration takes what** **[ran]**, each with the test program, on 26 December and without another program's verb. The two columns in the middle are about a verb `open`, as 0.1.10 had it:

| Way of opening | `Directory` and `Drive`, without a default | with the default `open` | and with `ProgrammaticAccessOnly` (Bex up to 0.1.10) | `Folder` (the Files app) |
| --- | --- | --- | --- | --- |
| Another program: `ShellExecute` with a path and no verb, `start` | Explorer | yes | **yes** | yes |
| with the verb `open` or `explore`, also a drive's root, a share, a `file:///` address | yes | yes | **yes** | yes |
| "Show in folder" (`SHOpenFolderAndSelectItems`) | not noted | yes | **yes** | yes |
| Double-click on the desktop, the Run box, a shortcut to a folder, `ShellExecute` with an id list | Explorer | yes | **Explorer** | yes |
| Double-click inside a File Explorer window | stays there | leaves for the program | **stays there** | leaves for the program |
| The verb `opennewwindow` | Explorer | Explorer | **Explorer** | not looked at |
| Control Panel, Recycle Bin, This PC, libraries, Network, Apps, `\\server`, inside a zip | Explorer | Explorer | **Explorer** | yes, with a `::{...}` no program can use |
| `explorer.exe C:\folder`, `/e,`, `/select,`, `shell:` | Explorer | Explorer | **Explorer** | Explorer |

- `ProgrammaticAccessOnly` keeps Bex's verb out of File Explorer, together with the second name in the default: its own windows and the desktop don't see the verb, so they work also when `bex.exe` is gone: a folder on the desktop, a folder inside a window, `explorer.exe C:\folder` and an id list **[ran]**. The price is the desktop, the Run box and shortcuts. `OnlyInBrowserWindow` is the only other value of this kind found among the strings of `shell32`, `windows.storage` and `explorerframe`, and it does the reverse of what would be needed. The Files app takes everything and then sends File Explorer's own navigation back through COM; that is much more to go wrong.
- An id list whose path has more than 260 characters did reach Bex **[ran]**. Why was not looked into.

**What is handed over** **[ran]**. The path between the quotes; spaces, commas and Hebrew need nothing. A trailing backslash is removed, except that a root comes as `"C:\"`, which every parser of arguments reads as `C:"`: `LaunchRequest::new` drops that quote. Over 260 characters the short names come, `C:\...\LLLLLL~1\MMMMMM~1`; where a folder has none, the long path comes as it is. Bex shows the real names either way.

**"Show in folder"** is Chrome's, Edge's and most programs' way, and there is no file on the command line. `SHOpenFolderAndSelectItems` starts the verb for the folder, then waits until an entry in `IShellWindows` says that it shows that folder, and calls it. When none comes, **the program that asked stands still for 20 s** and gets `E_ABORT`. A dead command gives the box first, and the 20 s after it. So Bex's process registers a small COM object of its own, and what is needed was found by logging each call **[ran]**:

1. `RegisterPending` with the thread and the folder, *then* `Register` with a window of that same thread, then `OnNavigate`. The caller looks at the entry only when it is registered, and without the announcement the folder isn't known yet: 20 s.
2. `IWebBrowserApp` of the object, or the call fails with `E_NOINTERFACE`. `get_HWND` may refuse. With a real window there, Windows shows that one and brings it forward, also when it was hidden.
3. `get_Document`, from that `IServiceProvider`, from that `IShellView`, and there `SelectItem`, once for each file.
4. The window has to be Bex's own, and hidden. An entry whose process was killed stays in the list as long as its window exists: registered with the desktop's window, every later "Show in folder" of that folder failed (`0x800706BA`) until Explorer was restarted.

Bex opens the folder at once and sends the file after it, through the same pipe as a second start. It waits 3 s for a file; the helper process is invisible and then gone. From the call to its answer: 30 to 160 ms, with Bex running or not (debug build; 1.8 s once, right after Explorer had been restarted); File Explorer 150 to 460 ms. If a File Explorer window shows the folder already, the file is selected there, and Bex isn't asked. That a Windows process and not a window of the Files app is enough was learned from its `OpenInFolder.cpp` (MIT).

**When `bex.exe` can't be started** **[ran]**. `ShellExecute` fails with `0x800401F5`, and what the person sees is up to the program. "Show in folder" gives a box with the program's name as title, "Application not found", OK; in Edge nothing opened after that. The ways back: any `bex.exe` started from a folder on the PC takes over from the one that is gone; `bex.exe --restore-windows` from anywhere, also a temporary folder; or by hand. On a clean Windows neither key exists for a person, but OneDrive has `Directory\shellex` there, so delete no more than `shell`:

```
reg delete "HKCU\Software\Classes\Directory\shell" /f
reg delete "HKCU\Software\Classes\Drive\shell" /f
```

Verbs that other programs have put there for the person (some editors' "Open with ...") go with it. The switch and `--restore-windows` leave those alone.

**No registration goes back to File Explorer by itself** **[ran]**, each with a program that is gone. All failed with `0x800401F5`: the default as `open,none` and as `open none`, no `DelegateExecute`, a `TryExec` beside the command. A `DelegateExecute` with a class of a program that is gone, beside a command that starts `explorer.exe`, fails with `0x80040154`: Windows doesn't go on to the command. What would be left is a second name (a hard link) of `bex.exe` in the person's own folder that is registered instead, looks for the real one, and puts Windows back when that is gone. Not built: it is one more process at each start, needs the same disk, and rules that allow programs by their folder may block it.

**Scripts that list the shell's windows** see the hidden window for up to 3 s. It answers every question with nothing; until 26 December it refused, and a VBScript with `For Each w In shell.Windows` ended with an error there **[ran]**. The entry goes after 3 s, when the file was told, and when the process or Explorer is ended **[ran]**.

**A name is not a command** **[ran]**: folders called `--restore-windows`, `--folders=off`, `100% sure`, `%TEMP%`, `~`, `box.zip` open as what they are. What follows `--from-windows` is taken as it is, for `%TEMP%` opened Home before. A folder whose name ends with a space or a dot is refused by Windows (error 2) before Bex hears of it.

**Other versions of Windows.** `Directory\shell`, `Drive\shell`, a verb's `command` and `DelegateExecute` are documented and older than Windows 10, and so are `IShellWindows`, `RegisterPending` and `SHOpenFolderAndSelectItems` **[docs]**. [`ProgrammaticAccessOnly`](https://learn.microsoft.com/en-us/windows/win32/shell/context-menu-handlers) is documented too, and guides for Windows 10 use it to hide a verb of the folder menu; one reader there wrote that it no longer hid one in 21H2 **[docs]**. So that its desktop, its Run box and File Explorer treat it as 24H2 does is only expected **[inferred]**. If not, the worst is that they open Bex too, or that a double-click inside File Explorer does. Somebody with a Windows 10 PC has to look at: Chrome's "Show in folder", a folder on the desktop, a folder inside File Explorer.

**On a company PC** the same holds as for the key. It is no "COM hijacking" (no `CLSID`), but a changed `shell\open\command` is on the lists too ([T1546.001](https://attack.mitre.org/techniques/T1546/001/)), and `DelegateExecute` is what Elastic's rule above looks for **[docs]**. The text in Settings says to ask IT first.

**For the README of the package.** The switch only; the two `reg delete` lines above belong below it.

```
OPENING FOLDERS OF OTHER PROGRAMS WITH BEX

Settings, Startup, "Open folders from other apps in Bex" makes "Show in folder"
in a browser, and folders that other programs open, open in Bex, with the file
selected. It is off until you turn it on, and it is for you only. Folders on the
desktop, in the Run box and in File Explorer still open in File Explorer.

On a company PC, ask your IT department before you turn it on. Turn it off before
you delete bex.exe, or other programs can't open folders. If you forgot, start any
bex.exe from a folder on this PC, and turn the switch off there.
```

### Startup

- Manifest: ours, starting from GPUI's, as `gpui.md` describes. The icon is resource ID **1**.
- Before the first frame do only: claim the instance, read our settings file, open the window. Icons, Quick Access, drives with labels, accent and jump list come after.
- Start the listing of the first folder **before** creating the window, on a thread. 0.1 to 20 ms of work is then done by the time there is something to draw on.
- `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` early, so that a DLL planted next to `bex.exe` in Downloads is not loaded. **[inferred]** Check that WebView2 and codecs still load.
- `SetErrorMode(SEM_FAILCRITICALERRORS)` stops "insert a disk" boxes from empty card readers.
- Jump list: GPUI's `cx.set_dock_menu` and recent documents. Nothing to write.

## 15. Storage analysis

**Use** a parallel walk with the lister of section 1. No admin rights needed.

```rust
#[derive(Default)]
pub struct Totals {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub logical: AtomicU64,
    pub alloc: AtomicU64,
    pub errors: AtomicU64,
}

/// Work queue of directories, N threads, one GetFileInformationByHandleEx loop per directory.
pub fn walk(root: &Path, threads: usize, buf: usize) -> Totals {
    let t = Totals::default();
    let q = (Mutex::new(vec![root.to_path_buf()]), Condvar::new());
    let busy = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let dir: PathBuf = {
                        let mut g = q.0.lock().unwrap();
                        loop {
                            if let Some(d) = g.pop() {
                                busy.fetch_add(1, SeqCst);
                                break d;
                            } // LIFO: depth first, small queue
                            if busy.load(SeqCst) == 0 {
                                q.1.notify_all();
                                return;
                            }
                            g = q.1.wait(g).unwrap();
                        }
                    };
                    let mut sub = Vec::new();
                    match enumerate::by_handle(&dir, buf, true, |_| true) {
                        Ok(l) => {
                            let (mut files, mut lo, mut al) = (0, 0, 0);
                            for e in &l.entries {
                                // Never follow links: double counting and cycles.
                                if e.attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                                    && !matches!(
                                        crate::places::link_kind(e.attrs, e.reparse_tag),
                                        crate::places::Link::Cloud | crate::places::Link::Other(_)
                                    )
                                {
                                    continue;
                                }
                                if e.attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                                    sub.push(dir.join(String::from_utf16_lossy(l.name(e))));
                                } else {
                                    files += 1;
                                    lo += e.size;
                                    al += e.alloc;
                                }
                            }
                            t.files.fetch_add(files, Relaxed);
                            t.logical.fetch_add(lo, Relaxed);
                            t.alloc.fetch_add(al, Relaxed);
                            t.dirs.fetch_add(1, Relaxed);
                        }
                        Err(_) => {
                            t.errors.fetch_add(1, Relaxed);
                        }
                    }
                    let mut g = q.0.lock().unwrap();
                    g.append(&mut sub);
                    busy.fetch_sub(1, SeqCst);
                    q.1.notify_all();
                }
            });
        }
    });
    t
}

/// Hardlinks: only files with nNumberOfLinks > 1 can be double counted, and asking costs an open per file.
/// So collect candidates (size >= threshold) and dedupe by FileId afterwards.
pub fn dedupe_links(files: &[(PathBuf, u64)]) -> u64 {
    let mut seen = HashSet::new();
    files
        .iter()
        .filter_map(|(p, sz)| {
            let id = crate::places::volume_serial_and_id(p).ok()?;
            (!seen.insert(id)).then_some(*sz)
        })
        .sum()
}

pub fn size_on_disk(p: &Path) -> Result<u64> {
    let mut hi = 0;
    let lo = unsafe { GetCompressedFileSizeW(PCWSTR(enumerate::verbatim(p).as_ptr()), Some(&mut hi)) };
    if lo == INVALID_FILE_SIZE {
        windows::core::Error::from_thread().code().ok()?;
    }
    Ok(((hi as u64) << 32) | lo as u64)
}
```

| Volume `C:`: 546,000 files, 58,000 folders, warm | Time |
| --- | --- |
| Walk, 1 thread | 1.52 s |
| Walk, 2 / 4 / **8** / 16 threads | 1.29 / 0.83 / **0.73** / 0.82 s |
| `FSCTL_ENUM_USN_DATA`, admin (names and parents only) | 0.42 s, first run 0.70 s |
| Reading `$MFT`, admin | 0.34 s, first run 1.07 s |
| Walk of `Z:` (2,102 files in 345 folders) | 0.12 s |

- The `C:` walks ran elevated, next to the MFT runs, and 18 folders still refused. The same code runs without admin (the `Z:` row did), but is refused more folders and may differ in time.
- Eight threads is the sweet spot here. Use `min(cores, 8)`.
- A million files would take about 1.4 s warm. **[inferred]** Cold is unknown and matters most: an analyzer is usually run once. Measure after a reboot on real hardware before promising anything.
- The famous advantage of WizTree and Everything is reading the MFT. Against a parallel walk on an SSD with a warm cache it was only 2 times faster. It should matter far more on hard disks. **[inferred]**
- **Decision: ship the walk. Do not ask for admin rights in version 1.** If cold scans disappoint, add "Scan faster as administrator": a separate elevated helper that sends results through a pipe. Never elevate Bex itself.

Counting correctly:

| Question | Answer |
| --- | --- |
| Which size | **Allocated**, with logical as a second column. On this volume logical was 393 GB and allocated 47 GB, on a disk with 42 GB in use. Sparse files do that |
| Compressed, sparse, cloud files | `AllocationSize` from the listing is right for all three, without opening them **[inferred]** for cloud |
| Tiny files | NTFS stores them in the MFT. The listing said 8 bytes for a 2-byte file. Fine |
| Hard links | Counted once per name. `WinSxS` is full of them, so `C:\Windows` looks several GB too large **[inferred]**. Keep the listing's file IDs in a set: about 20 MB for a million files, and no opens. `dedupe_links` is for filesystems without IDs in the listing: it opens each file, so run it over large ones only |
| Junctions, symlinks | Never follow |
| Folders we may not read | Count and show "18 folders could not be read" |

Show results while scanning: send per-folder totals every 100 ms and re-lay out the treemap at that rate, not per folder.

## 16. Terminal: ConPTY

**Write our own wrapper**, about 80 lines. `portable-pty` 0.9 uses the old `winapi` crate and passes flags we may not want; `conpty` 0.7 pulls in a second `windows` version. **[read]**

```rust
pub struct Pty {
    pc: HPCON,
    pub input: std::fs::File,
    pub output: std::fs::File,
    pub process: OwnedHandle,
}

unsafe impl Send for Pty {}

impl Pty {
    pub fn spawn(cmdline: &str, cwd: &Path, cols: i16, rows: i16, env_block: Option<&[u16]>) -> Result<Self> {
        unsafe {
            let (mut in_r, mut in_w, mut out_r, mut out_w) = Default::default();
            CreatePipe(&mut in_r, &mut in_w, None::<*const SECURITY_ATTRIBUTES>, 0)?;
            CreatePipe(&mut out_r, &mut out_w, None, 0)?;
            let pc = CreatePseudoConsole(COORD { X: cols, Y: rows }, in_r, out_w, 0)?;
            CloseHandle(in_r)?;
            CloseHandle(out_w)?; // conhost duplicated them; keeping ours open would hide EOF
            let mut n = 0;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut n);
            let mut attrs = vec![0usize; n.div_ceil(size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(attrs.as_mut_ptr().cast());
            InitializeProcThreadAttributeList(Some(list), 1, None, &mut n)?;
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(pc.0 as *const _),
                size_of::<HPCON>(),
                None,
                None,
            )?;
            let si = STARTUPINFOEXW {
                // USESTDHANDLES with null handles: do not leak our own redirected stdio into the child.
                StartupInfo: STARTUPINFOW { cb: size_of::<STARTUPINFOEXW>() as u32, dwFlags: STARTF_USESTDHANDLES, ..Default::default() },
                lpAttributeList: list,
            };
            let mut cmd: Vec<u16> = cmdline.encode_utf16().chain([0]).collect();
            let mut pi = PROCESS_INFORMATION::default();
            let r = CreateProcessW(
                None,
                Some(PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_block.map(|e| e.as_ptr().cast()),
                &HSTRING::from(cwd),
                &si.StartupInfo,
                &mut pi,
            );
            DeleteProcThreadAttributeList(list);
            if let Err(e) = r {
                ClosePseudoConsole(pc);
                return Err(e);
            }
            CloseHandle(pi.hThread)?;
            Ok(Self { pc, input: file(in_w), output: file(out_r), process: OwnedHandle::from_raw_handle(pi.hProcess.0) })
        }
    }
    pub fn resize(&self, cols: i16, rows: i16) -> Result<()> {
        unsafe { ResizePseudoConsole(self.pc, COORD { X: cols, Y: rows }) }
    }
    pub fn exit_code(&self) -> Option<u32> {
        let mut c = 0;
        unsafe { GetExitCodeProcess(HANDLE(self.process.as_raw_handle()), &mut c).ok()? };
        (c != STILL_ACTIVE.0 as u32).then_some(c)
    }
}

unsafe fn file(h: HANDLE) -> std::fs::File {
    unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) }
}

impl Drop for Pty {
    /// Pre-24H2 this BLOCKS until the output pipe is drained: another thread must still be reading.
    fn drop(&mut self) {
        unsafe { ClosePseudoConsole(self.pc) }
    }
}
```

Starting `cmd.exe` took 10.5 ms, first output 11 ms, exit seen after 33 ms, resize works, closing took no time. **[ran]**

- **Before Windows 11 24H2, `ClosePseudoConsole` waits until the output is drained.** **[docs]** Close on a thread other than the reader and keep reading until the pipe ends. Windows 11 23H2 is still around.
- Pipes are synchronous: one reader thread and one writer thread per terminal. Never write from the UI thread, because a program that does not read its input blocks us.
- The first bytes are `ESC[?9001h` and `ESC[?1004h`: ConPTY asks for win32 key events and focus reports. The terminal must understand or ignore them.
- Batch output per frame. `cat` of a large file must not trigger one repaint per read.
- Resize at most once per frame, and only when the cell count changes.
- Shell choice: `pwsh.exe` if on `PATH`, else `powershell.exe`, then `cmd.exe`, then WSL distributions. Start in the tab's folder. `cmd.exe` can't start in a UNC folder.

## Riskiest first

| # | Risk | What to do |
| --- | --- | --- |
| 1 | **Cloud files download because we looked at them.** Untested, silent, costs people money and disk | One gate for all content reads. Test with a real OneDrive before anyone else uses Bex |
| 2 | **Recycle becomes permanent delete** on shares and USB sticks | Section 8's guard. Keep it under test, on a share |
| 3 | **Modal loops re-enter GPUI** during drags and native menus, and panic | Spawned tasks, separate threads. Test by dragging while a listing is streaming |
| 4 | **Drag and drop, native menu display and Explorer paste have only been compiled** | First thing to try by hand in the VM |
| 5 | **Dead servers.** Each blocked call pins a thread | Deadlines, one probe per server, a remembered failure |
| 6 | **Third-party extensions** hang or crash. In-process, a crash takes Bex with it | Only behind "Show more options", on a thread we can abandon. If crash reports show it, move it to a helper process |
| 7 | **Network numbers are from loopback.** Packets were counted, latency was not simulated | Test against a real NAS over Wi-Fi |
| 8 | **Cold-cache times are unknown** for listings, icons and storage scans | Measure after reboot on a real PC |
| 9 | **Undo that overwrites or deletes changed files** | Check size and date first. Never overwrite |
| 10 | **Win+E finds nothing** when `bex.exe` is deleted while "Open Bex with Win+E" is on: a box says "Application not found", or nothing happens. Folders still open | The setting says so. A moved `bex.exe` puts its new path in at its next start, unless it is on a share, a removable drive or in a temporary folder then. When the drive of the old one is away, a card says so. Any `bex.exe` puts Windows back with the switch, and so does one `reg delete` (section 14). Never take over `Folder\shell\open`: then no folder would open |
| 11 | **Other programs can't open folders** when `bex.exe` is deleted while "Open folders from other apps in Bex" is on: "Application not found". The desktop and File Explorer itself still open them | As for 10, and the switch refuses a `bex.exe` on a share, a removable drive or in a temporary folder. An installer's uninstall step runs `bex.exe --restore-windows` first |

## Appendix A: imports

The snippets form a complete crate, one module per block of imports. Put them back in these files and it compiles **[checked]**, with `mod` lines in `main.rs` for each.

```rust
// com.rs
use std::sync::mpsc;
use windows::Win32::{
    Foundation::*,
    System::{Com::*, Ole::*, Threading::*},
    UI::WindowsAndMessaging::*,
};

// enumerate.rs
use std::{
    ffi::c_void,
    mem::{offset_of, size_of},
    os::windows::ffi::OsStrExt,
    path::Path,
};
use windows::{
    Wdk::Storage::FileSystem::{
        FILE_DIRECTORY_INFORMATION, FILE_ID_EXTD_DIR_INFORMATION, FILE_INFORMATION_CLASS, FileDirectoryInformation,
        FileIdExtdDirectoryInformation, NtQueryDirectoryFileEx,
    },
    Win32::{Foundation::*, Storage::FileSystem::*, System::IO::IO_STATUS_BLOCK},
    core::{HRESULT, PCWSTR, Result},
};

// sort.rs
use windows::{
    Win32::{Foundation::LPARAM, Globalization::*, UI::Shell::StrCmpLogicalW},
    core::PCWSTR,
};

// places.rs
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};
use windows::{
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        NetworkManagement::{NetManagement::*, WNet::*},
        Storage::FileSystem::*,
        System::{Com::*, Diagnostics::Debug::*, IO::*, Registry::*, Threading::*, WindowsProgramming::DRIVE_REMOTE},
        UI::{Accessibility::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{GUID, HSTRING, PCWSTR, PWSTR, Result, w},
};
use windows::core::Interface;

// icons.rs
use std::path::Path;
use windows::{
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::*,
        Storage::FileSystem::*,
        UI::{Controls::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};

// shell.rs
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::ScreenToClient,
        System::{Com::*, DataExchange::*, Memory::*, Ole::*, SystemServices::*},
        UI::{
            Shell::{Common::ITEMIDLIST, *},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, Interface, PCSTR, PCWSTR, PSTR, Ref, Result, implement, w},
};

// fileops.rs
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::Com::*,
        UI::Shell::{PropertiesSystem::*, *},
    },
    core::{BOOL, HRESULT, HSTRING, PCWSTR, Ref, Result, implement},
};
use windows::core::Interface as _;

// scan.rs
use crate::enumerate;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering::*},
    },
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{IO::DeviceIoControl, Ioctl::*},
    },
    core::{HSTRING, PCWSTR, Result},
};

// proc.rs
use std::{
    io::{Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::*,
        System::{Console::*, Pipes::*, Registry::*, RemoteDesktop::ProcessIdToSessionId, Threading::*},
        UI::WindowsAndMessaging::AllowSetForegroundWindow,
    },
    core::{HSTRING, PCWSTR, PWSTR, Result, w},
};
```

## Appendix B: reading the MFT

Not needed for version 1. Needs admin and NTFS. Two ways, both **[ran]**.

**Names and parents**, 0.42 s for 503,000 files. No sizes, so by itself it is only good for search:

```rust
/// Admin only. Names + parent ids for every file on an NTFS volume, no sizes: they come from $MFT itself.
pub fn enum_usn(volume: &str) -> Result<(u64, u64)> {
    unsafe {
        let h = CreateFileW(
            &HSTRING::from(volume),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )?;
        let mut med = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: 0, LowUsn: 0, HighUsn: i64::MAX };
        let mut buf = vec![0u64; (1 << 20) / 8];
        let (mut files, mut dirs) = (0, 0);
        loop {
            let mut n = 0;
            let r = DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                Some((&raw const med).cast()),
                size_of_val(&med) as u32,
                Some(buf.as_mut_ptr().cast()),
                1 << 20,
                Some(&mut n),
                None,
            );
            if let Err(e) = r {
                CloseHandle(h)?;
                return if e.code() == ERROR_HANDLE_EOF.to_hresult() { Ok((files, dirs)) } else { Err(e) };
            }
            med.StartFileReferenceNumber = buf[0];
            let base = buf.as_ptr().cast::<u8>();
            let mut off = 8;
            while off < n as usize {
                let r = &*base.add(off).cast::<USN_RECORD_V2>();
                if r.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                    dirs += 1
                } else {
                    files += 1
                }
                off += r.RecordLength as usize;
            }
        }
    }
}
```

**Sizes too**, 0.34 s. We read `$MFT` straight from the volume in 4 MB pieces and parsed it. For whoever builds it:

1. Open `\\.\C:` with `FILE_FLAG_NO_BUFFERING`. `FSCTL_GET_NTFS_VOLUME_DATA` gives record size, cluster size and where `$MFT` starts.
2. Record 0 describes `$MFT` itself. Decode the run list of its `0x80` attribute to find the other pieces.
3. For each record: check the `FILE` signature, undo the fix-ups (the last two bytes of each sector), and skip it unless flag 1 ("in use", at `0x16`) is set.
4. Walk the attributes. In the unnamed `0x80`: resident, size at `+0x10` and no clusters; otherwise size at `+0x30`, allocated at `+0x28`, or at `+0x40` if compressed or sparse.
5. **Merge extension records** (base reference at `0x20` is not 0) into their base record. Our test skipped them, so its totals were too low.
6. Each record is one file, however many hard links it has. The walk counts names, which is why it finds 546,000.
