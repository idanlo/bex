# Bex architecture

Bex is a file explorer for Windows 11, written in Rust on GPUI. It should feel like File Explorer (same layout, same
keys) and be much faster at everything: listing, opening, previewing, extracting, deleting. One window holds tabs, and a
tab can be a folder, an S3 location, a storage map or a terminal.

This file is the contract between the people and agents building it. It settles the choices the research left open and
says who owns what. When documents disagree, the order is: this file, then [`design/ux-spec.md`](design/ux-spec.md) and
[`design/design-language.md`](design/design-language.md), then the research in [`research/`](research). If you need to
break a rule here, say so in your report; do not work around it silently.

How to add a tab, a command, a pane or a service call, with code that compiles:
[`building-on-the-foundation.md`](building-on-the-foundation.md).

## 1. What "fast" means

These are release-build targets on the test VM (4 cores, 6 GB). A change that misses one is a bug.

| | Target |
| --- | --- |
| Process start until the window is on the screen with the folder's first rows: the mark "window shown" of `BEX_PERF=1`. Until 25 December 2026 it was read at "first frame", which comes before GPUI draws | 150 ms |
| Idle, window visible | 0% CPU: no timers, no polling, no frames. One exception, in GPUI: see below the rules |
| Memory, one tab on a 1,000-item folder | 60 MB working set |
| Memory, 100,000-item folder open | 120 MB |
| Memory, folders kept for Back, Forward and Up | About 150 bytes an item: at most 30 MB for one tab (200,000 items in 8 folders) and 60 MB for all. No watcher, no handle, no thread. The selected folder that is read ahead: one, at most 200,000 items |
| Memory, each terminal tab | 24 bytes for each cell of its history: 24 MB when the 10,000 lines are full at 100 columns, 58 MB in a maximized window with 240. Nothing for lines that haven't come yet, and all of it back when the tab closes |
| Open a local folder of 1,000 items: first rows painted | 50 ms from the key press |
| Open a local folder of 100,000 items | First rows 50 ms, complete and sorted 300 ms |
| Scroll, any folder size | Under 4 ms of main-thread work per frame |
| Any key, click or hover | Visible result in the next frame |
| Switch tabs | Next frame, from memory |
| Space (Quick Look) | Panel with name and icon next frame; picture or first page within 50 ms for local files |
| Extract a zip | At least 5 times faster than File Explorer on the seed corpus |

Three rules follow from the table, and they apply to every crate:

1. **The main thread never waits.** No file, network, shell or COM call on it, however quick it looks. A dead network
   share can block a "quick" call for a minute. Work goes to a named worker thread and comes back over a channel.
2. **Show what you have.** First batch of a listing at once, the rest as it arrives. Name and icon before the preview.
   A placeholder before the real icon. Never a blank pane, never a spinner before 400 ms.
3. **Idle means idle.** Threads end a few seconds after their last job. Nothing ticks. Nothing is recomputed on a timer.

**The one exception to rule 3 is GPUI's.** Its thread `VSyncProvider` wakes twice a second for as long as Bex runs
(`IDLE_CHECK_INTERVAL`, 500 ms, in `gpui_platform_windows/src/vsync_worker.rs`).

- Why it is there: it looks whether the graphics device was lost, as after a driver update or reset, and catches a
  request for a frame whose notification was missed. Without it Bex could stay frozen or black after a driver reset.
- What it costs, measured on 24 December with a folder open and another window in front: 258 wakes and 17 ms of
  processor time in 125 s. That is about 82 ms in ten minutes, 0.014% of one core. It draws nothing.
- Everything of Bex's own is still at zero, and has to stay there: in those 125 s no other thread woke, except for a
  file that really changed in the open folder.
- What else shows in a count and is not Bex's: Windows' own timers on its thread pool, about ten wakes and 1 to 3 ms in a
  minute (idle connections in `rpcrt4.dll`, `dcomp.dll`, the heap in `ntdll.dll`), and whoever reads the window through UI
  Automation. In the test VMs that is VMPal Tools, every five seconds, when Bex is in front: see
  [`testing/baseline.md`](testing/baseline.md#idle-thread-by-thread).
- What would remove it: a change in GPUI, such as a much longer wait while no window wants a frame, or being told
  about a lost device instead of asking. GPUI is pinned and not patched here, so that is to be proposed upstream or
  taken with the next pin.

## 2. Settled choices

| Question | Choice | Why |
| --- | --- | --- |
| GPUI version | Git `main` at `c267f389bcaee615f712d2dfcd9c6154471852d7`, not crates.io 0.3.0 | 0.3.0 redraws every window on every vsync on Windows. `main` draws on demand (measured in the VM: less than 16 ms of CPU in 20 s idle, 40 MB; what is left is in section 1), and has file drag-out, clipboard files and right-to-left text |
| UI kit | Our own, in `bex-ui`. Not `gpui-component` | It pins 0.3.0, doubles the binary and would need restyling. Borrow ideas with the license notice |
| Where it is built | On the Mac, cross-compiled with `cargo-xwin`; run in Windows VMs | See section 9 |
| Shaders | GPUI's own precompiled set, in `third_party/gpui-shaders` | `fxc.exe` runs only on Windows |
| App manifest | Bex embeds its own (GPUI's `windows-manifest` feature stays off) | We need `longPathAware` and our icon. **Without a manifest the exe does not start** (`STATUS_ENTRYPOINT_NOT_FOUND`: Common Controls v6 is missing) |
| C runtime | Static (`+crt-static`) | One exe, no redistributable to install |
| Async | Blocking code on our own threads. No Tokio anywhere | Windows file I/O blocks; every decoder we use blocks |
| S3 client | Our own blocking client on `ureq` 3, with the encrypted connection made in `bex-s3` (`src/tls.rs`) by Windows' SChannel (research/terminal-s3.md, tested against two servers) | Uses the Windows certificate store, so company proxies and private CAs work, and one certificate that Windows refuses can be accepted for one address; no async runtime. The `schannel` below it is our copy in `third_party/schannel`: the published one lets Windows go online to judge a certificate. This replaces the Tokio suggestions in research/gpui.md and research/preview.md |
| One backend interface | `Backend` in `bex-core` (section 4). Local disk, S3 and archives all implement it | The UI asks what a location can do (`caps`), never what it is |
| Quick Look | A panel drawn inside the window, above the list. Not a second window | The list keeps the keyboard, so arrows keep working with no focus hand-off. This overrides research/preview.md |
| Menus, dialogs, tooltips | Drawn inside the window by GPUI | They are clipped to the window; accepted for v1. "Show more options" opens the real shell menu |
| Terminal | The emulator of `alacritty_terminal` 0.26, our own ConPTY code (`bex-term/src/win/conpty.rs`), our GPUI grid element | Never copy code from Zed's terminal crates (GPL) |
| PDF | `hayro` first, `Windows.Data.Pdf` as fallback | 1-16 ms for a first page against 48-1,587 ms |
| PPTX, DOCX, XLSX | Two steps. Our own readers show a file at once (research/preview.md section 5). Then the exact layout replaces it: an office suite found on the PC turns the file into a PDF in a helper process, our PDF engine draws it, and the PDF is remembered for that version of the file. Two converters behind one interface: Microsoft Office, and LibreOffice | The user's work PCs have Office, and they asked for previews that match the real layout (24 December). They have no Office licence for the test VMs, so everything around the converter is built and verified with LibreOffice, and the step that drives Microsoft Office is checked on a work PC with a self-test they run. LibreOffice's layout is close to Office's, not identical; it is what a PC without Office gets. Bex never ships an office suite. This replaces "layer 2 only on request", "no COM automation" and "no LibreOffice" in research/preview.md section 5.1 |
| HTML | WebView2, locked down, created on first use, closed after 60 s unused | Only correct renderer available |
| Sort order | Windows sort keys (`LCMapStringEx`, digits as numbers), compared as bytes; a pure Rust key elsewhere | Matches Explorer in every script, and sorting 500,000 names takes about 20 ms |
| Settings format | JSON files in the data folder (section 8) | Readable, easy to reset in tests |
| Panics | `panic = "unwind"` in every profile | The terminal's parser thread and the preview workers must be able to fail without taking the app down |
| The PC it is for | Intel (x86-64) Windows 11. `x86_64-pc-windows-msvc` is the build that ships; ARM64 is built because the test VMs are ARM64 | The user's answer, 24 December. Speed is judged on a real Intel PC: the VMs run x64 code translated, so their x64 timings mean nothing |
| Network drives | First-class in version 1: mapped drives and `\\server\share` paths list, copy and preview without ever freezing the window, a copy survives a dropped connection, and one rule (`Caps::remote` plus a setting) decides what may be read unasked | The user works on network drives every day. Tested between two VMs over SMB, with the serving VM paused to play a dead server |
| SFTP, FTP | Not in version 1. `Backend` and `Location` leave room for another scheme | Asked on 24 December; the answer named network drives only |
| Two folders side by side | Later | The user: "not critical for the first version" |
| No internet | Bex opens no connection the user did not ask for: no update check, telemetry or crash upload, nothing downloaded at run time or first start, no cloud lookups. The only traffic is to file shares and S3 endpoints the user named; HTML previews load nothing from the network. The exceptions are in CLAUDE.md, rule 9: a missing certificate of an issuer, and a build that was given an update address, which asks that one server ([`updates.md`](updates.md)) | The user's PCs are on a company network with no internet (their definition of done, 24 December). Checked before a build is handed over by running it with outbound connections logged |
| How it ships | One `bex.exe` for x86-64 that runs from any folder with nothing to install. `BexSetup.exe` holds the same file, for those who want an installer (section 9) | The user's definition of done, 24 December: "ideally a standalone exe but an installer is fine", and it must "just work" on a PC with no internet |

## 3. Crates

```
crates/
  bex-core         Contracts and pure logic. No OS calls, no GPUI.
  bex-platform     Windows services behind traits, plus a plain fallback so everything builds and tests on the Mac.
  bex-ops          Copy, move, delete, rename, new: queue, progress, conflicts, undo.
  bex-archive      Zip, 7z, tar: fast extraction, creation, and browsing an archive as a folder.
  bex-s3           S3 client, the S3 backend, saved connections.
  bex-scan         Storage scan, size tree, treemap layout, search below a folder.
  bex-preview      Preview providers and the preview pipeline. Produces pixels and text, not GPUI elements.
  bex-tags         The tags of an MP3: reading ID3 of every version, writing ID3v2.3 (2.4 for several album artists), and the length of the sound.
  bex-term         Terminal sessions: PTY, emulator, grid snapshots. No GPUI.
  bex-update       Updating: the signed file on the server, the download, and the swap of bex.exe (updates.md).
  bex-settings     Settings, window and tab state, per-folder view state, pins. The data folder.
  bex-ui           Theme tokens and controls: button, text field, scrollbar, menu, dialog, tooltip, splitter, ...
  bex-workbench    The window: title bar, tabs (top or side), navigation row, command bar, navigation pane,
                   status bar, overlays, commands and keys, command palette, settings page.
  bex-browser      The Files tab: list and icon views, selection, rename, clipboard, drag and drop, context menu,
                   Home and This PC pages.
  bex-ops-ui       Operations flyout, conflict and delete dialogs, undo.
  bex-preview-ui   Preview pane and Quick Look.
  bex-storage-ui   The Storage tab.
  bex-terminal-ui  The Terminal tab.
  bex-s3-ui        "Add S3 location", the S3 section of the navigation pane, S3 commands.
  bex-app          The `bex` binary: wiring, manifest, icon, command line.
  bex-cli          The `bex-cli` binary: every engine from the command line, for VM tests and benchmarks.
  bex-bench        The `BexBench` binary: compares Bex with File Explorer on a real PC, from outside, for numbers that
                   can be published (testing/benchmark.md). No GPUI, and nothing of it is in `bex.exe`.
```

Rules:

- **Dependencies point down this list only.** `bex-core` depends on no other Bex crate. Engines (`bex-ops` to
  `bex-term`) depend on `bex-core` and, where they need an OS fast path, `bex-platform`. No engine depends on GPUI.
  `bex-s3` also depends on `bex-settings`, which holds the saved connections. UI crates depend on `bex-ui`,
  `bex-workbench` and the engines they show. `bex-workbench` itself uses `bex-settings`, which it hands on as
  `AppSettings` and `AppState`. Only `bex-app` knows every crate.
- **One owner per crate.** An agent changes files in its own crate. A change to another crate's public interface goes
  in the report as a request, with the smallest patch that would do, unless the task says otherwise.
- **Win32 lives in `bex-platform`**, except APIs that belong to one engine: WIC, Direct2D, DirectWrite, Windows' PDF
  renderer, media properties and playing sound (`Windows.Media.Playback`) in `bex-preview`, WebView2 in `bex-preview-ui`, ConPTY in `bex-term`, the proxy setting
  (WinHTTP) in `bex-s3`, the check of a signature (BCrypt) in `bex-update`. Those sit in a `win` module of that crate, in `bex-preview` also of a provider. The benchmark
  kit, which has to stand outside of Bex, has its own in `bex-bench/src/win`.
  `unsafe` appears nowhere else, and every `unsafe` block says in a comment why it is sound.
- **Everything compiles on macOS.** Windows-only code is behind `cfg(windows)` with a fallback that works well enough
  for tests (plain `std::fs` listing, generic icons). The Mac build exists for fast tests, not for users.
- **Dependencies are declared once**, in `[workspace.dependencies]`, and pinned as the research documents pin them.
  Before adding a crate, check its licence (MIT, Apache-2.0, BSD, Zlib, MPL-2.0 are fine; GPL, LGPL, AGPL are not) and
  that it needs no C compiler, cmake or nasm. Run `cargo tree -d` and make sure a second `gpui` did not come in.

## 4. Core contracts (`bex-core`)

The research proposed these types in two places with different names. This is the single version, shortened: the
documentation in `crates/bex-core/src` has the promises behind each call. Changes need the orchestrator's agreement,
because every crate builds on them.

```rust
/// Where a tab is. Cheap to clone. Parses from and prints to address-bar text:
/// `C:\Users\me`, `\\server\share\x`, `s3://bucket/prefix/`, `C:\a.zip\inner\dir`, "Home", "This PC".
pub enum Location {
    Home,
    ThisPc,
    Local(LocalPath),                                         // absolute; may hold unpaired surrogates
    S3 { conn: ConnId, bucket: Arc<str>, key: Arc<str> },      // empty bucket: the connection's bucket list
    Archive { file: Arc<Location>, inner: Arc<str> },          // a folder inside an archive file
}

/// One row. Names are WTF-8 bytes, never `String`: Windows names can hold unpaired surrogates.
pub struct Entry { pub name: Name, pub kind: Kind, pub size: u64, pub allocated: Option<u64>, pub modified: Time,
                   pub created: Time, pub attrs: Attrs, pub id: Option<FileId>, pub extra: Option<Arc<Extra>> }
// Attrs includes: hidden, system, read-only, reparse point, link, junction, compressed, encrypted,
// offline, and `dehydrated` (a cloud placeholder whose content is not on disk: never read it unasked).
// Extra is what only S3 has: the version and the storage class.

/// Set once, checked often. Every loop that can run longer than 5 ms checks it.
#[derive(Clone, Default)] pub struct Cancel(..);

/// Blocking and object safe. Always called on a worker thread, never on the UI thread.
pub trait Backend: Send + Sync {
    fn caps(&self) -> Caps;
    fn volume(&self, at: &Location) -> VolumeKey;          // same key: rename works; also the job queue key
    fn list(&self, at: &Location, cancel: &Cancel,
            sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>) -> Result<()>;   // batches, first one fast
    fn list_from(..) -> Result<Option<ListPlace>>;         // goes on after `Caps::list_limit` items; default: `list`
    fn walk(..) -> Result<()>;                             // everything below a folder; default: `list`, folder by folder
    fn stat(&self, at: &Location) -> Result<Entry>;
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>>;
    fn open_version(..) -> Result<Box<dyn Read + Send>>;   // this version or `ErrorKind::Changed`
    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>>;
    fn create_dir(&self, at: &Location) -> Result<()>;
    fn set_meta(&self, at: &Location, meta: &Meta) -> Result<()>;                       // default: Unsupported
    fn delete(&self, at: &Location) -> Result<()>;
    fn delete_many(&self, items: &[Location], cancel: &Cancel,
                   progress: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>) -> Result<Vec<(Location, Error)>>;
    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()>;      // default: Unsupported
    fn copy_native(&self, from: &Location, to: &Location, replace: bool, cancel: &Cancel,
                   progress: &mut dyn FnMut(u64) -> ControlFlow<()>) -> Result<()>;      // default: Unsupported
}
/// Dropping a sink without `commit` aborts and leaves nothing behind (temp file removed, multipart upload aborted).
pub trait Sink: Write + Send { fn commit(self: Box<Self>) -> Result<()>; }

/// What a location can do. The UI reads these and never asks "is this S3?".
pub struct Caps { recycle_bin, watch, real_paths, rename, set_times, case_sensitive, share_links, write, seek_penalty,
                  remote, list_limit }

/// Maps a location to the backend that serves it. Built once in `bex-app`, passed to whoever needs it.
pub struct Backends { .. }   // fn for_location(&self, at: &Location) -> Result<Arc<dyn Backend>>

/// Opens folders for the UI: `open(location, view, notify) -> Dir`, and `Dir::snapshot() -> Arc<Snapshot>`.
pub struct DirEngine { .. }  // DirEngine::new(backends, sort_keyer)
```

Also in `bex-core`:

- **`Error`**: a kind the UI can act on (`NotFound`, `AccessDenied`, `InUse`, `AlreadyExists`, `NoSpace`, `Offline`,
  `Cancelled`, `Unsupported`, `TooLong`, `Auth`, `Changed`, `Other`), sometimes a `Reason` that says more
  (`WriteProtected`, `NoDisk`, `NeedsPassword`, ...), the location, and the OS code and text. Messages shown to people are written in `bex-ui`/feature crates from the kind, not from debug strings.
- **Jobs** (research/engines.md section 3): `JobCtl` with pause, cancel and `Stats` counters that the UI polls at
  10 Hz while a job is visible. Workers never send a message per item.
- **The directory model**, `bex_core::dir` (research/engines.md section 8): append-only struct-of-arrays entries, `Slot`s
  as stable identity, `ViewOptions` (order, filter, hidden files), `Selection` by slot. A model thread per open folder
  merges batches and publishes immutable `Arc<Snapshot>`s: the first batch at once, then at most every 50 ms. Sort keys
  come from a `SortKeyer` the platform supplies; the pure Rust `NaturalKeyer` is the fallback and what tests use.
- **`Worker`**: a named thread that starts with its first job and ends five seconds after the last.
- **`testing`**: an in-memory `Backend` that can fail, stall or fill up at the n-th call. Engines test against it.

## 5. Platform services (`bex-platform`)

Small traits, one per service, each with a Windows implementation and a fallback. `bex-app` builds one `Services`
value holding an `Arc` of each. Engines get what they need through their constructors, feature crates through the
parameters of their `init`. It is no GPUI global: what a crate uses stands in its signature. On Windows every service
is real. On the Mac the recycle bin, drag and drop and the watcher are `Unsupported`, which answers every call with that
error, and the others are simple stand-ins; the first page of the crate says what each does.

| Service | Does | Research |
| --- | --- | --- |
| `LocalBackend` | `Backend` for disks and shares: `GetFileInformationByHandleEx` with a 64 KB buffer, falling back when a share refuses the extended class. Never `std::fs::read_dir` on Windows | windows-shell.md 1, 3 |
| `SortKeyer` | `LCMapStringEx` sort keys | 2 |
| `Places`, `VolumeProbe` | Known folders and drives; labels and free space without a dead server holding anything up; device arrival and removal | 11 |
| `Icons`, `Thumbnails` | Icon per extension without touching the file; shell thumbnails, cache-only first. On their own STA threads. A call that takes 5 s loses its thread and a new one goes on, so a dead share holds up nobody else | 4 |
| `Shell` | Type names, open, open with, properties, the native context menu, reveal | 5, 6, 7 |
| `Clipboard` | Files with cut or copy intent, both directions. After a move it is only emptied: telling Explorer that the paste moved the files makes it send them to the Recycle Bin | 9 |
| `DragDrop` | Our own `IDropTarget` and OLE drag source: move, copy, link, right-drag, drag image | 10 |
| `RecycleBin` | `can_recycle` before the dialog, recycle with the guard that refuses to delete permanently by accident, restore | 8 |
| `FastOps` | `MoveFileExW`, `CopyFile2` with progress, pause and cancel | 8 |
| `Watcher` | `ReadDirectoryChangesW`, coalesced to one event per 50 ms, up to 500 ms while changes keep coming. One folder, not what is below it | 12 |
| `Format` | Sizes and dates as Windows writes them for the user's region | engines.md 8 |
| `System` | Accent colour, light or dark, contrast theme, reduced motion, transparency, text size, caret, battery saver, and their change events. Light and dark reach the window through GPUI, which knows them before the first frame | 13 |
| `Secrets` | Windows Credential Manager, for S3 keys | terminal-s3.md B3 |

**A file that is written anew** (`bex_platform::rewrite`) is written beside the old one and then takes its place, with the
permissions, streams and dates of the old one. Where they can't be carried over it is refused and nothing has changed.
`bex-tags` saves with it.

**A file that is only looked at gives way** (`bex_platform::give_way`). Even a handle that shares everything stops
Windows from putting another file in its place and from renaming the folder around it, and the answer reads like a
missing permission. Whoever keeps a file open to read more of it later, as the sources of a preview do, registers it.
`FastOps::rename`, which also ends every copy, and the extraction ask all of them to close only when Windows has
refused, and try again before one is opened anew. `FastOps::delete` does the same.
Other people can't ask, so a preview also closes its file by itself when nothing has been read for three seconds, and
opens it again on the next read (`bex-preview`, `source/quiet.rs`: one thread that sleeps until then and ends). A new
kind of source that keeps a file open has to register too.

**In use means untouched.** On a server and on FAT, a delete is only a mark: it waits for the last handle, nobody can open
the file meanwhile, and nobody can take the mark back once the handle that set it is closed. So `FastOps::delete`, and
`delete_original` at the end of a move, first open a file there for themselves, sharing nothing. If anybody has it open,
that is refused and nothing has happened: "in use". Folders are not refused like that, because everybody who looks at one
has it open. NTFS and ReFS on this PC take the name away at once, so nothing changes there. What is marked all the same,
by somebody else or while a program holds only its attributes, is an error with `Reason::BeingDeleted`, never one about a
permission. That reason comes only from the status `STATUS_DELETE_PENDING`, which `disk::open_sharing` reads before
anything else runs on the thread. Win32 has "access denied" for it and for a real lack of permission, and nothing else
tells them apart: a guess would call a colleague's protected file deleted. A server that hides the status gets the words
about the permission. In a delete, `bex-ops` sets `Problem::goes_later` for it and counts the item in `Outcome::going`,
not in `skipped`.

**A copy has its final name only when it is complete.** From 1 MB on it is written as `<name>.<random>.bex-partial`, and
marked for deletion until the content is there, so that Windows or the server deletes it when Bex ends or the connection
breaks. On a server Bex keeps a second handle to the file (`kept` in `win/file_ops.rs`), and gives
it its name through that one after `CopyFile2` has returned. The handle matters in a folder that takes files and
lets nobody change them: whoever makes a file there may do everything with it until it is closed, and nothing afterwards.
**An old file is never replaced before `CopyFile2` is done**: after the content come the other streams, such as the mark
of the web, and a cancel or a full disk there deletes the file that was being written, whatever its name is by then. If
the name is taken, the file is closed and renamed by path. While another stream is copied the file is marked for deletion
again; only while one is opened it can't be. So a Bex that is ended by force while it copies files with other streams to a
share does leave a `.bex-partial` there: 10 of 31 such ends did in a test. With the fewest rights that let anybody add a file, a server refuses the new
name even to the handle: then the file is deleted through it and copied again under its own name.
It can't be found out before, because Windows itself answers "in use" for a file on a server that this PC has open. On
this PC's own disks a second handle keeps the file open and marked when `CopyFile2` is done with it, and the file gets
its name through that one, so that Bex can't be ended between the two. Where that doesn't work (FAT, a file with other
streams) it is closed and renamed by path, and a folder that only takes files is found out before the first byte: the
file is written under its own name there, marked in the same way. Files below 1 MB are written like that everywhere. The
price of that way: such a file has its name as soon as its content is complete, so a cancel or a failure in a later
stream takes it away again. And if Bex is ended by force just then, the file stays with its whole content, but perhaps
without its mark of the web.

**A copy that fails leaves nothing**, on any disk: not under the real name, and no `.bex-partial`. Windows says that a
stream is finished also just before it says that the rest could not be read, for example because another program has
locked a part of the file. So whether a new file may stay is decided only when `CopyFile2` has returned, through a second
handle that Bex has to every file it writes: after an error it is marked for deletion once more. And `CopyFile2` calls it
a success when the source was made shorter meanwhile, with zeros in the place of the rest. Bex compares what has arrived
with the size that Windows named at the start; if it is less, and the source is not as it was listed any more, the copy
has failed with "in use". A source that grows is copied as long as it was at the start.

COM threads are Bex's own and named: `bex-shell` for icons and names, `bex-shell-far` for icons of items on network
drives, two `bex-thumbs` and two `bex-thumbs-far` in the same way, one `bex-menu` per context menu, one `bex-open` per
file that is opened or whose properties are shown, one `bex-fileop-shell` per use of the Recycle Bin. A slow program that
extends the shell can so hold up only its own request.

`DoDragDrop` has to run on the main thread and has a message loop of its own. It is started from a posted window
message, as `DragDrop::start_drag` does. Neither an entity update nor a spawned task may start it: from a task it stops
every other task of the window until the drag ends (measured: 0 timer ticks in 2.35 s, against 27 in 2.1 s).
`TrackPopupMenuEx` runs on `bex-menu` and holds up nobody.

## 6. The window (`bex-ui`, `bex-workbench`, feature crates)

### Structure

- One `Workbench` entity per window. It owns the tab strip, the navigation row, the command bar, the navigation pane,
  the area that shows the current tab, the preview pane slot, the status bar and the overlay stack.
- **A tab is any view that implements `TabItem`**; the workbench holds object-safe handles. The trait gives the
  workbench what the chrome shows: title, icon, `Location` if it has one, whether back, forward and up are possible,
  which commands apply, status bar text, whether it may close, and state to save for the next start. Tab kinds
  register a factory with the workbench, so the "new tab" menu and session restore need no `match` in the workbench.
- Tab kinds in v1: **Files** (local folders, S3, archives, Home, This PC, all through `Backend`), **Storage**,
  **Terminal**, **Settings**. An S3 bucket is a Files tab with an S3 `Location`, not its own kind. Which kind opens a
  place is decided by the lowest `order` among those that serve it: Files (0) before Storage (200). What the lists need
  to know about S3 beside the listing comes from `bex-s3-ui` through `bex_browser::set_elsewhere`.
- The tab strip is horizontal at the top or vertical at the side (collapsible to icons). It is one component with two
  layouts; the setting applies to every window at once.
- Feature crates add themselves through extension points, not by editing the workbench: tab kinds, commands,
  navigation pane sections, status bar items, the preview, address resolving, drop targets, and overlays. `bex-app`
  calls each crate's `init(.., cx)`: `main.rs` the window and the Files tab, `tabs.rs` the other kinds of tab and what
  the address bar, the menus and the status bar say about them.
- An address resolver replaces the one before it. A crate that only knows a few words of its own ("Storage", `cmd`, a
  saved S3 address) calls `register_address_words`; those are asked first, also before a web address goes to the browser,
  and every crate's stay.
- What the person chose is `AppSettings`, what Bex remembers by itself `AppState`: globals of the workbench over the
  files of section 8. Changing them applies at once and saves later. `ShellLayout` is the arrangement all windows share.

### Commands and keys

- Every action is a GPUI action with a `Command` record: id, label, icon, default keys, automation id, and a
  function that says whether it is enabled now. The command bar, context menus and the command palette are all built
  from these records, so a command cannot exist in one and be missing from another.
- Default keys are File Explorer's (ux-spec.md section 2) and live in one file. Key contexts: `Workbench`,
  `FileList`, `NavPane`, `AddressBar`, `TextField`, `Terminal`, `Menu`, `Dialog`, `QuickLook`, `Palette`, `Storage`.
- Who gets a key is ux-spec.md section 2: overlay first, then a text field being edited, then the terminal, then the
  focused pane, then the window.

### Drawing rules

- Each pane is its own entity and is drawn with `.cached(..)`. A preview arriving must not re-render the list; a
  scroll must not re-render the navigation pane.
- The file list is a `uniform_list`. Building a row allocates nothing that could have been prepared when the
  snapshot was published: no string formatting, no sorting, no path joins in the row builder.
- Icons never hold up a row: draw the generic glyph for the file's category, then swap in the shell icon when the
  icon thread delivers it. Images are decoded to the exact size drawn and dropped with `cx.drop_image` on eviction.
- Anything clickable inside the title bar's drag area needs `.occlude()`.
- **Automation ids are a contract.** Every interactive element has `.id`, `.role`, `.aria_label` and
  `.accessibility_id` as listed in ux-spec.md section 21. The VM tests find controls by them.
- Look: design-language.md and the mockups. Colours, sizes and durations come from `bex-ui` tokens; no literal
  colours or pixel sizes in feature crates. One correction to the mockups: dark surfaces are Windows 11's neutral
  greys (`#202020` window, `#2B2B2B` cards), not blue-tinted.
- Motion: design-language.md section 10. Nothing moves in answer to a key press, except a tab in its strip. Hover and press states are instant.
  Honour the system's reduced-motion setting.
- Fonts: "Segoe UI Variable" then "Segoe UI"; icons "Segoe Fluent Icons" then "Segoe MDL2 Assets". No font files in
  the binary. Windows 10 gets a solid background where Mica is missing; do not spend more than that on it in v1.

## 7. Threads

| Thread | Owner | Lives |
| --- | --- | --- |
| Main | GPUI | Always. Budget 4 ms per frame |
| `bex-start` | `bex-app`: reads settings and state while GPUI starts | Until they are read |
| `bex-list-*` | Directory sessions: one listing at a time per tab, cancelled on navigation | For the listing |
| `bex-model` | Directory model, one per open folder: merge, sort, filter, publish snapshots | Ends 5 s after its last job |
| `bex-list-notices` | One per open folder: looks up what a watcher reported | Same |
| `bex-places`, `bex-look` | Known folders and drives; accent, text size and the other switches of Windows | Same |
| `bex-volume` | Label and free space of a drive, one thread per drive that is being asked | Until the drive answers |
| `bex-complete`, `bex-address` | What is typed into the address bar: folders to complete, and whether a place exists. One of each per drive or share that is asked | Until it answers, then as `bex-model` |
| `bex-spelling` | How the disk writes the folders above a path that was typed, asked while the folder opens already. One per drive or share, and only the latest question counts | 5 s at most, then as `bex-model` |
| `bex-run` | Finding and starting a program typed into the address bar, one per start | Until it has started, or the question of Windows is answered |
| `bex-instance` | Waits for other starts of Bex on a named pipe | Always. No processor time while it waits |
| `bex-update` | Only in a build with an update address: deletes the old `bex.exe`, and looks for a newer one 10 s after the first window and once a day | For the look |
| `bex-settings`, `bex-log` | Writing the files of section 8 | Same as `bex-model` |
| `bex-early` | The empty window that is on the screen before GPUI can draw (`crates/bex-app/src/early_window.rs`) | Until the first real window is shown, 10 s at most |
| `bex-events` | Platform: drives, network, colours and file types that change | While somebody listens |
| `bex-watch` | Platform: one per watched folder | Until its registration is dropped |
| `bex-watch-stop` | Platform: gets a `bex-watch` out of a call to a server that doesn't answer | Until that call has ended |
| `bex-clipboard` | Platform: reads the clipboard, because the program that owns it can be slow | For the read |
| `bex-cut-files` | Platform: after another program has changed the clipboard, waits until it stands still and looks for files that were cut. Reading at once made that program's copy fail | 0.3 s after a change, 5 s at most |
| `bex-shell`, `bex-shell-far`, two `bex-thumbs`, two `bex-thumbs-far` | Platform, COM single-threaded apartments: icons, type names, thumbnails | From first use, asleep between requests |
| `bex-look-ahead` | Files tab: asks once whether the selected folder is on the disk that its letter stands for, before it is read ahead | For the question |
| `bex-watchdog` | Platform: replaces a thread of the line above, or gives up a menu, that a call holds too long | While something is asked |
| `bex-menu`, `bex-open` | Platform: one per native menu, and per file opened or shown in Properties | For the request |
| `bex-fileop-*` | Copies, moves, deletes and archives: a few workers per operation (up to 8 for small files and 2 for large ones on a disk of this PC, 16 and 1 on a network drive, where each gets files from another folder and at most 5 add files to the same one: `turns.rs`), `-read` and `-write` beside a large file, `-shell` for the Recycle Bin | For the operation |
| Two `bex-preview`, `bex-prefetch` | Preview pipeline, one-job mailboxes: a new request replaces the waiting one. One that hangs for 2 s in a request nobody wants any more is replaced, up to two for each drive or share and 16 in all, so a server that doesn't answer holds up its own files only | End 30 s after the last preview |
| Up to two `bex-preview-tidy` and `bex-prefetch-tidy` | Close files and free memory for the line above. Closing a file on a server that is gone can take a minute, and no preview waits for that | End 30 s after the last one |
| Up to four `bex-pictures`, two while a file is loaded ahead | Decode the pictures of a Word document. What they take together is limited to 256 MB, and what they keep to 64 MB | End with the load of that document |
| `bex-player` | `bex-preview`: plays the sound of one player through Windows' `MediaPlayer`, which it feeds from Bex's own `ByteSource`. It looks at the place four times a second, and only while something plays | From Play until another file is shown, the pane closes, or 10 s after a pause. The next Play goes on at the same place |
| `bex-tags` | Preview pane: saves the tags of an MP3, reads a picture that was chosen for them, closes the programs that have the file open | For the request |
| `bex-preview-time` | Preview pipeline: "after 80 ms of rest", spinners, tidying up | While a moment is waited for |
| `bex-pdf` | One per open PDF: its fonts and glyphs can't change threads. At most two may be busy with a page nobody wants any more | Ends 5 s after its last page |
| `bex.exe --pdf-helper`, a process | Windows' own PDF renderer, for pages that hayro can't draw and for large files on shares. Nothing else can stop it or limit its memory (1 GB). `main` begins with `bex_preview::pdf::serve_if_asked`, which turns the process into it | Ends 5 s after its last page, when nobody wants that page any more, after 30 s with one page, and with Bex |
| `bex-drives`, `bex-storage-map` | Storage tab: which drives there are and hearing of new ones, and the last scan of a place on disk | For the request |
| `bex-scan` | Storage scan, up to `min(cores, 8)`; 8 on a server, 1 on a hard disk. Their priority is the lowest, so that the window stays quick | For the scan |
| `bex-search` | Search below a folder. One walk per search, half as many readers as cores but 2 to 4, on a server 6 once nobody has typed for 0.3 s and up to 12 if it is slow to answer, and one thread per word that looks through the names. The names stay in memory, at most 96 MB per search and twice that while old names are compared with the disk, until a minute after the last letter (`bex-browser`, `search/walk.rs`) | The readers until everything is read, the word until it is complete |
| `bex-s3-*` | Parts of an upload, reading ahead, copies, deletes, connecting, tidying up. Everything else runs on the caller's thread | For the request |
| `bex-term`, `-read`, `-write`, `-find` | Terminal: start and wait for the shell, its output, what is typed, searching | For the session or the search |
| `bex-shells`, `bex-programs`, `bex-term-end`, `bex-link` | Terminal tab: which shells there are, what runs in one before it is closed, ending it, opening a link | For the request |
| `bex-s3-ui` | S3 locations: saved connections, trying one, counting, one thread per question to a server | For the question |

Results reach the UI through a channel that a `cx.spawn` task drains completely before calling `notify` once.
GPUI's background executor is for short CPU work only; nothing that can block on a disk, a share or the network
goes there.

## 8. Data on disk

The data folder is `%LOCALAPPDATA%\Bex`, or `BEX_DATA_DIR` when set (the VM runner sets it, so runs do not share
state). All writes are off the main thread, debounced by 500 ms, and atomic (write a temp file, then rename). What is
still waiting when the last window closes is written then.

| File | Holds |
| --- | --- |
| `settings.json` | What the Settings page shows: theme, tab position, row height, show extensions, shell, ... |
| `state.json` | Windows, tabs, pane widths, pins, what was pinned in File Explorer last, closed sections of the navigation pane, recent places and files, the folders that were worked in, and those that were removed from "Recent" |
| `folders.json` | View, sort and column widths per folder, capped at 2,000 entries |
| `connections.json` | S3 connections without secrets. Secrets go to Credential Manager |
| `journal/` | Undo journal for file operations |
| `unfinished/` | One list per running Bex of the files it has not finished. A Bex that was ended leaves its list, and the next start deletes what is on it, if it still is what Bex wrote (`bex_platform::unfinished`). For that the next start contacts the shares that Bex was writing to when it was ended, by itself, for up to 30 days if they don't answer. Files are never looked for by name, and no operation takes over or empties a file or folder that it finds: an extraction always makes its hidden folder new, `.<name>.bex-partial` or the next number (`.<name> (2).bex-partial`), and one that is there stays as it is. A hidden folder that holds anything Bex did not leave there, a link too, is kept whole and struck off the list |
| `cache/` | Folder-size cache (off by default) |
| `cache/storage/` | The last scan of up to eight large places, 200 MB at most, whose map the Storage tab shows at once while it reads the place again |
| `logs/bex.log` | Log, rotated at 1 MB. `BEX_LOG=debug` raises the level. `BEX_PERF=1` adds start-up and navigation timings |

A corrupt file is renamed aside and replaced by defaults; Bex still starts. A file that can be neither read nor renamed,
because another program has it open, is never written over. It is tried again at each save. If it turns out to be fine,
`settings.json` and `connections.json` take the changes of this run in; `state.json` and `folders.json` stay as they are,
because their lists would be replaced, and the changes of this run are lost.

## 9. Build, run, check

Bex is compiled on the Mac and run in Windows 11 ARM64 VMs through the VMPal tools. Nothing is compiled in the VMs.
The user's own PC is most likely x86-64, so releases are built for both.

```
tools/check [-p <crate>]                 the next four, and `tools/notices --check`. Must be clean before a commit
                                         reaches `dev`
cargo fmt --all -- --check               formatting
tools/clippy --workspace                 lints, warnings as errors, on the Mac
tools/clippy --workspace --target aarch64-pc-windows-msvc    the same for the Windows code, which it type-checks
cargo test --workspace                   tests on the Mac (pure logic and GPUI's headless test window)
tools/build-win [--release] [--x64]      build bex.exe and bex-cli.exe, staged to ~/.cache/bex/out/<stage>/
tools/build-installer <bex.exe>          make BexSetup.exe from it
tools/sign-update sign | new-key         make the files that a Bex with an update address takes its updates from (updates.md)
tools/check-imports <exe>                whether Windows 10 has every function the exe needs to start. The build runs it
tools/notices                            write the licences of what is in bex.exe again, after `Cargo.lock` changed
tools/vm/lane acquire | release <n>      exclusive use of one test VM
```

In the VM, `Z:\bex-out\<stage>\` is that staged folder and `Z:\bex\` is the repository (read-only). Start the app
with `Z:\bex\tools\vm\run.ps1 -Stage <stage>`; details and pitfalls are in [`testing/vm.md`](testing/vm.md), and the
test files on the VMs are described in [`testing/seed-corpus.md`](testing/seed-corpus.md). What the foundation measured,
and how, is in [`testing/baseline.md`](testing/baseline.md). What is different on Windows 10, and what somebody with such a
PC should look at, is in [`testing/windows-10.md`](testing/windows-10.md).

**What `bex.exe` understands.** A path opens that folder, or the folder of that file with the file selected, in a new tab of the window that was used last. `--gallery` shows the
controls. `--from-windows` before a path is what Windows' registry has: the program that opens the folder may then also say which
file to select. `--version` writes the version to the standard output and ends with 0, without a window: an older Bex asks a new `bex.exe` that
before it takes its place. `--restarted=<process id>` is how Bex starts itself after an update: it waits until that process has ended and opens its
tabs. For an installer, without a window:

| Argument | |
| --- | --- |
| `--win-e=on`, `--win-e=off` | The switch "Open Bex with Win+E". Either also answers the card of the first start |
| `--folders=on`, `--folders=off` | The switch "Open folders from other apps in Bex" |
| `--restore-windows` | For an uninstaller, before it deletes `bex.exe`: both off, also when they belong to a `bex.exe` that is gone or can't be reached. A copy that still exists keeps them |

They change what the switches change, for the person who runs them: an installer that runs as an administrator has to start them
as that person. Several can be given at once; nothing else can stand beside them. The exit code is 0 when all of it worked, 1 when
some of it didn't, and 2 when an argument is not known and nothing was done. The standard error output says why, one line each:
`bex.exe --folders: Windows doesn't let Bex change this. It may be locked by your company.` "Off" is no error when it was off. Bex
is a program with windows, so a Command Prompt doesn't wait for it: `start /wait bex.exe --folders=on`.

**The installer.** `tools/build-installer <bex.exe> [<out folder>]` makes `BexSetup.exe` with NSIS (`brew install makensis`) from
`tools/installer/bex.nsi`; its words are in ux-spec.md, section 22. It needs no administrator and puts `bex.exe`, the notices and
`uninstall.exe` into `%LOCALAPPDATA%\Programs\Bex`, "Bex" into Start, and the entry for "Installed apps" into
`HKCU\...\Uninstall\Bex`. That is all it writes: the two switches, and that the card was answered, are `bex.exe`'s own doing, by the
arguments above. It opens no connection, starts nothing with Windows, never touches `%LOCALAPPDATA%\Bex`, and uses nothing but what
comes with NSIS. A Bex that updates itself also writes the new version into that entry, and may leave `bex.exe.old` beside `bex.exe` until
its next start; the uninstaller knows that name. `bex.exe` is replaced in one step, and goes last when it is removed: only after `--restore-windows` ended with 0.

For many PCs, as the person and not as an administrator: `BexSetup.exe /S [/WIN-E] [/FOLDERS]`. A switch that isn't named stays as it
is. Exit code 0 is done, 2 nothing was changed (Bex runs, for one), 3 installed, but a switch was refused. To remove it, use the
`QuietUninstallString` of the entry, `"...\Bex\uninstall.exe" /S _?=...\Bex`, with 0 or 2; `uninstall.exe` and the
folder go a moment after it has ended. Without `_?=` the uninstaller goes on in a
copy of itself, and the exit code comes before the work is done.

**Compiling is not verification.** A task that changes what the user sees or what happens to files is done when it
has been run in a VM and looked at: a screenshot for anything visible, the UI Automation tree for structure, real
files for operations. Measure speed only in a release build, on a process that no accessibility tool has read
(GPUI turns view caching off once one connects).

Profiles: `dev` builds dependencies optimized and without debug info, so the debug exe is usable and the target
folder stays small. `release` makes the smallest exe that is not slower: `opt-level "s"`, and 3 for the crates that work
per picture, row, pixel or byte, which the root `Cargo.toml` lists with the reason; fat LTO, one codegen unit, stripped. **A
new crate that does such work goes on that list**, or it is slow. See [`testing/baseline.md`](testing/baseline.md), "The size
of bex.exe".

**One target folder, many checkouts.** Every checkout and agent worktree builds into the same target folder, to
save disk. Cargo names a workspace crate's files after its place in the workspace, so without help two checkouts
write the same files, and Cargo links one checkout's `bex-core` into another's build whenever the sources there are
older. `.cargo/config.toml` therefore runs rustc for our crates through `tools/rustc-here`, whose path gives each
checkout its own file names; third-party crates stay shared. `cargo clippy` replaces that wrapper with its own, so
lints run through `tools/clippy`. `bex.exe` itself still lands in one place, which is why `tools/build-win` builds
and copies under a lock.

**Disk.** The Mac has a hard floor of 20 GB free, set by the user. `tools/build-win` refuses to run below it, and
the orchestrator clears build caches when it is reached. Do not add target folders, do not turn debug info on, do not
copy the seed corpus or VM images.

## 10. Conventions

- Rust 2024, toolchain 1.100.0. `tools/check` clean: formatting, clippy with warnings as errors, tests.
- No `unwrap` or `expect` on anything that depends on the outside world (files, COM, network, user input). A failed
  preview is a card, a failed listing is a message in the list, a failed worker is restarted. Bex does not crash
  because a file is odd.
- User-visible text follows ux-spec.md exactly (it gives the real strings). Sentence case, no jargon.
- Tests: pure logic gets unit and property tests on the Mac. UI behaviour gets `#[gpui::test]` tests (key routing,
  selection, focus). Windows behaviour gets a `bex-cli` subcommand or a VM run recorded in the report.
- Paths: never build one by string concatenation, never assume UTF-8, always allow more than 260 characters.
- Destructive operations in tests run only inside `C:\BexTest\ops` (reset with `seed-vm.ps1 -ResetOps`) or a temp
  folder the test made. `Z:\Downloads` in the VM is a person's real folder: never write, move or delete there.

## 11. Order of work

1. **Foundation**: workspace, `bex-core` contracts, tooling, a window that starts in the VM. Reviewed before anything
   builds on it.
2. **Engines and shell, in parallel**: every engine crate against the contracts, tested from `bex-cli`; `bex-ui`
   controls; the workbench with real tabs and a real file list.
3. **Feature screens, in parallel**: browser details, preview pane and Quick Look, operations, storage, terminal, S3,
   palette, settings.
4. **Integration**: everything wired in `bex-app`, the keyboard contract checked key by key against ux-spec.md.
5. **Polish**: speed against section 1, a design pass against the mockups, a bug hunt on the VMs, x86-64 release.
