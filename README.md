<img src="assets/icon.svg" width="64" height="64" alt="">

# Bex

A file explorer for Windows 11. It has File Explorer's layout and keys, and it exists for one reason: opening,
previewing and copying files should not make you wait. A tab can be a folder, an S3 location, a map of what fills your
disk, or a terminal.

![The Bex window: folder tabs along the top, drives and pinned folders on the left, a folder of project files in the middle, and the preview pane on the right showing a Word document with headings, text and a table.](docs/screenshots/main-window.png)
*A project folder with the preview pane open on a Word file. The other tabs hold a second folder, a storage map and
PowerShell.*

Bex is one program file, `bex.exe`. It needs no installer, no administrator rights and no internet. What it does on the
network is under [No internet](#no-internet), and how to remove it completely is under [Getting it](#getting-it).

1. Copy `bex.exe` to any folder on the PC.
2. Double-click it. It opens on Home, with your drives and pinned folders.
3. Use it like File Explorer. Then try **Space** on a file for a quick look, and **Ctrl+\`** for a terminal in the
   folder you are in.

## How fast it is

This is what was measured on 24 December 2026:

| | Measured |
| --- | --- |
| Open a folder of 100,000 files | First rows on screen after 41 ms, the whole list sorted and on screen after 155 ms |
| Next file in the preview pane, going down a folder about one file a second | 3 to 15 ms for most files |
| Jump to a file that was not loaded ahead | 17 ms for a PDF of 300 pages, 36 ms for a deck of 30 slides, 156 ms for a photo of 48 megapixels |
| Copy 20,000 small files (66 MB) to another folder on the same drive | 4.8 seconds |
| Map what fills a folder | 1.5 seconds for 260,545 files. At a busier moment, 3.4 seconds for 295,551 files |
| Start, until the window shows its first picture | 96 to 201 ms in five starts, 772 and 914 ms in two others |
| Memory with Home open | 56 MB. After long use 88 to 94 MB, and up to 223 MB while previewing large files |
| Processor time with the window open and nobody touching it | 141 ms in 10 minutes |

These come from release builds in a Windows 11 ARM virtual machine (4 cores, 6 GB) on a Mac that was busy with other
work. They are single measurements by testers, not a benchmark, and not a race against File Explorer. **Bex has not been
measured on an Intel PC yet.** How the measuring is done is in [docs/testing/baseline.md](docs/testing/baseline.md).

## What you can do with it

### Folders in tabs

Tabs work as in a browser: Ctrl+T opens one, Ctrl+Shift+T brings back the one you closed, and you can drag them into
another order. They sit along the top or down the side. When you start Bex again, the tabs from last time are back.

Everything else is where File Explorer has it: the address bar with its path, the search box, Home, pinned folders and
drives on the left, and Windows' own menu behind "Show more options".

![Bex in dark colours with its tabs in a column down the left side: three folders, a storage map and PowerShell. The preview pane shows a source file with coloured code.](docs/screenshots/side-tabs-dark.png)
*Tabs down the side, in the dark theme. Bex follows Windows' light or dark setting, or keeps the one you choose.*

![The Home page of Bex, with tiles for two drives and their free space, four pinned folders, and a list of recently opened files.](docs/screenshots/home.png)
*Home: drives with their free space, pinned folders, and the files you opened last.*

### Look inside files without opening them

Select a file and press **Space** for Quick Look, or press **Alt+P** to keep a preview pane open beside the list. The
arrow keys go on to the next file while either is open.

- **Documents:** PDF, Word, PowerPoint and Excel files. Bex draws them itself, so Office does not have to be installed.
- **Pictures:** JPEG, PNG, GIF, WebP, AVIF, HEIC, BMP, TIFF, ICO and SVG.
- **Text and code** with colours, also log files of more than 100 MB.
- **Web pages,** as a page. Scripts do not run and nothing is loaded from the network.
- **Archives,** as a tree of what is inside.

![Quick Look over a folder: a slide with a chart from a board deck, with small pictures of the other slides in a strip on the left.](docs/screenshots/quick-look.png)
*Quick Look on a slide deck. Space opens it, Space closes it.*

### Copy and move, and change your mind

A copy that takes longer than two seconds shows its progress, speed and time left, and you can pause or cancel it. If
names clash, Bex first copies everything that does not clash, then asks once about the rest: replace, skip, or keep
both. If a file is open in another program, Bex names the program, and the other files go on. Ctrl+Z takes back a
copy, a move, a rename or a delete to the Recycle Bin. Copy and paste, and drag and drop, work between Bex and File
Explorer in both directions.

![A folder window with the File operations panel in the lower right corner: a copy of a folder of sensor logs, its progress bar, amount, speed, time left, and buttons to pause and cancel.](docs/screenshots/copy-progress.png)
*A copy of 20,000 small files, a third of the way through.*

### Open an archive like a folder

Press Enter on a ZIP, 7z or TAR file (also `.tar.gz`, `.tar.xz` and `.tar.zst`) and look around in it without unpacking
it first. Files inside have previews too. The Extract button unpacks it into a folder of its own.

![A zip file opened as if it were a folder. The address bar ends in invoices-november.zip, the list shows the invoices inside, and the preview pane shows one of them.](docs/screenshots/archive-as-folder.png)
*Inside a zip file. The invoice on the right was not unpacked first.*

### Find out what takes up the space

A Storage tab draws a drive or a folder as a map: the larger the tile, the more disk space it takes. Colours are kinds
of files, and a list beside the map names the largest items. Double-click to go inside, and delete from the map what
you no longer need.

![The Storage tab: coloured tiles sized by disk use, a bar and legend with the kinds of files above them, and a list of the largest items on the right.](docs/screenshots/storage.png)
*Storage on a test folder with 295,551 files. Colours show what they are, and the list on the right names the largest.*

### Keep a terminal next to your folders

**Ctrl+\`** opens PowerShell in the current folder, as a tab. Command Prompt is in the menu beside the new-tab button.
You can also type `cmd` or `powershell` in the address bar.

![A PowerShell tab beside two folder tabs, listing the largest files of the folder.](docs/screenshots/terminal.png)
*PowerShell in a tab of its own, started in the folder of the tab before it.*

### Work on network drives and S3

Type `\\server` in the address bar to see its shares, or `\\server\share\folder` to go straight there. Connected
network drives are listed with the others. When a server does not answer, Bex says so and offers to stop or to try
again, and the rest of the window stays usable.

S3 locations are added with a name, an address and a key, and then look like folders: browse, preview, upload and
download. The secret key goes to Windows Credential Manager, not into Bex's settings.

![An S3 location opened in a tab: folders and release files with date, type and size. The preview pane shows a PDF from the bucket, and the status bar shows the server's address.](docs/screenshots/s3-location.png)
*A bucket on an S3 server, in the same list as any folder, with a PDF from the bucket in the preview pane.*

## Getting it

Bex runs on Windows 11. There are two builds of the same program: **x86-64** for PCs with an Intel or AMD processor,
which is the one for the company PCs, and **ARM64**.

Copy `bex.exe` to a folder of your choice and double-click it. Everything it needs is inside that one file or already
part of Windows 11, and it writes nothing next to itself. It also starts from a network share or from a folder where
you have no write permission. The very first start can take a few seconds, most likely because Windows checks the new
file for viruses.

**If Windows stops it.** Bex is not signed yet. If the file came by download, mail or chat, Windows shows "Windows
protected your PC", with "Unknown publisher". Choose **More info**, then **Run anyway**. Or avoid the message beforehand:
right-click the file, choose **Properties**, tick **Unblock**, and press OK. A file copied from a USB stick or a network
share normally has no such mark and starts without the question. A company can block unsigned programs altogether. Then
only the IT department can allow it.

**Where it keeps things.** Settings, open tabs, pinned folders and the log are in `%LOCALAPPDATA%\Bex`.

**Removing it.** Close Bex, then delete `bex.exe` and these:

- the folder `%LOCALAPPDATA%\Bex`
- the folder `%TEMP%\Bex`, with copies of files you opened from inside archives and of web pages you previewed
- if you added S3 locations: the entries that begin with `Bex/` in Windows' Credential Manager, under Windows
  Credentials

## No internet

Bex is made for PCs without an internet connection. The rule is simple: **Bex opens no connection that you did not ask
for.** No update check, no usage data, no crash upload, nothing downloaded at the first start. The only network traffic
is to the file shares and S3 servers you name yourself. Previews of web pages load nothing from the network either.

This was checked on 24 December 2026, on the ARM64 release build of commit `a5f2068`:

- **With the firewall shut** for Bex and the browser component it uses for web pages, and every blocked attempt logged:
  about seven minutes of folders, previews, an archive, Storage, a terminal and Settings. No attempt came from that use.
  Two connections to an S3 server were started on purpose, and the log showed both, so the logging worked.
- **With the firewall open** and all connections and name lookups watched: five minutes idle and a tour of the same
  parts. Bex opened no connection and looked up no name.
- **With bait:** 21 files that point to servers, such as web pages, documents and shortcuts with remote pictures and
  icons. Listing and previewing them contacted none.
- **With every network adapter switched off:** Bex started and brought back its tabs, and previews worked.

Not part of that check: the x86-64 build, a PC with PowerShell 7 (which has an update check of its own), and a network
with IPv6. Windows itself goes online for its own reasons, for example to report a program that crashed, and Bex does
not change that.

## Keys

They are File Explorer's where File Explorer has one. The ones you need all day:

| Keys | What they do |
| --- | --- |
| Alt+Left, Alt+Right, Alt+Up | Back, forward, up to the parent folder |
| Ctrl+L or Alt+D | Edit the address |
| Ctrl+T, Ctrl+W, Ctrl+Shift+T | New tab, close tab, reopen the closed tab |
| Ctrl+Tab, Ctrl+1, Ctrl+2 … | Next tab, or that tab |
| Ctrl+N | New window |
| Letters | Jump to the item that starts with them |
| Space | Quick Look on the selected file |
| Alt+P | Preview pane on or off |
| F2 | Rename. With several files selected, all of them |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste |
| Delete, Shift+Delete | To the Recycle Bin, or delete for good after a question |
| Ctrl+Z | Undo the last file operation |
| Ctrl+Shift+N | New folder |
| Alt+Enter | Properties |
| Ctrl+E or Ctrl+F | Search |
| Ctrl+\` | Terminal in this folder |
| Ctrl+Shift+P | Every command, by name |

The full list is in [the UX spec, section 2](docs/design/ux-spec.md#2-keyboard).

## Not there yet

Bex is young. These parts are missing as of 24 December 2026:

- **Views with icons and thumbnails.** Folders are shown as a list with details.
- **Search below the open folder.** The search box filters the folder you are in.
- **Sound and video** in previews.
- **Office files exactly as Office shows them.** Text, tables, pictures and charts are there, but line and page breaks
  can differ.
- **RAR, CAB and ISO files** cannot be opened as folders.
- **Dragging or copying files out of an open archive.** Extract unpacks them into a folder instead.
- **A signature** on `bex.exe`, so that Windows does not ask, and **an installer** for those who want one.
- **Experience on real hardware.** Until now Bex has run in virtual machines only: not on an Intel PC, and with network
  drives only from shares on the same machine. Try it on copies before you trust it with the only version of something.

## For developers

Bex is written in Rust on [GPUI](https://github.com/zed-industries/gpui), the UI framework of the Zed editor.
Everything is built on a Mac and run in Windows virtual machines.

```
tools/build-win --release --x64     cross-build bex.exe and bex-cli.exe for Intel and AMD PCs
tools/build-win --release           the same for ARM64
tools/check                         format, lints for the Mac and for Windows, and the tests
cargo test -p bex-core              the tests of one crate
```

You need the toolchain from [rust-toolchain.toml](rust-toolchain.toml), Homebrew's LLVM and `cargo-xwin`. The programs
end up in `~/.cache/bex/out/<name of your checkout>/`. GPUI is pinned to one commit in [Cargo.toml](Cargo.toml). Its
Windows shaders are in [third_party/gpui-shaders](third_party/gpui-shaders) already compiled, because their compiler
runs only on Windows.

| Crates | Own |
| --- | --- |
| `bex-core` | The contracts between all others, and logic that needs neither Windows nor a window |
| `bex-platform` | Windows services: disks, icons, clipboard, drag and drop, Recycle Bin, drives |
| `bex-ops`, `bex-archive`, `bex-s3`, `bex-scan`, `bex-preview`, `bex-term` | The engines, without any UI: file operations, archives, S3, storage scan, previews, terminal sessions |
| `bex-settings` | Settings, open tabs, pins, and the folder they are saved in |
| `bex-ui` | Colours, sizes and controls |
| `bex-workbench` | The window: tabs, address bar, command bar, navigation pane, commands and keys |
| `bex-browser`, `bex-ops-ui`, `bex-preview-ui`, `bex-storage-ui`, `bex-terminal-ui`, `bex-s3-ui` | What is shown in the window, one crate per feature |
| `bex-app`, `bex-cli` | The program, and the same engines on the command line for tests |

Where to read on:

- [docs/architecture.md](docs/architecture.md): speed targets, who owns what, threads, and how to build and check
- [docs/building-on-the-foundation.md](docs/building-on-the-foundation.md): how to add a tab, a command or a pane
- [docs/design/ux-spec.md](docs/design/ux-spec.md) and [docs/design/design-language.md](docs/design/design-language.md):
  behaviour and look, with [mockups](docs/design/mockups)
- [docs/research](docs/research): what was tried and measured before each decision
- [docs/testing/vm.md](docs/testing/vm.md): how to run Bex in the test machines
- [CLAUDE.md](CLAUDE.md): the rules of the project, for people and for coding agents

## Credits

- [GPUI](https://github.com/zed-industries/gpui) (Apache-2.0) draws the window. Its compiled shaders are included.
- [gpui-component](https://github.com/longbridge/gpui-kit) (Apache-2.0) was a source of ideas for the controls.
- [hayro](third_party/hayro.md) by Laurenz Stampfl (Apache-2.0 or MIT) draws PDF pages. Bex includes a changed copy,
  with the substitute fonts from PDFium.
- [schannel](third_party/schannel/README.md) (MIT) connects to S3 servers with Windows' own TLS. Bex includes a copy
  changed so that Windows does not go online to check a certificate.
- `alacritty_terminal` (Apache-2.0) is the emulator behind the terminal tab.
- The outlines of PowerPoint's shapes come from Apache POI (Apache-2.0).
- [rustyfiles](docs/research/rustyfiles-comparison.md) (MIT) was the source of several findings about Windows.

All other libraries are listed in [Cargo.toml](Cargo.toml).

---

Created in [T3 Code](https://t3.codes).
