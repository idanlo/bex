<img src="assets/icon.svg" width="64" height="64" alt="">

# Bex

A file explorer for Windows 10 and 11. It has File Explorer's layout and keys, and it exists for one reason: opening,
previewing and copying files should not make you wait. A tab can be a folder, an S3 location, a map of what fills your
disk, or a terminal.

![The Bex window: folder tabs along the top, drives and pinned folders on the left, a folder of project files in the middle, and the preview pane on the right showing a Word document with headings, text and a table.](docs/screenshots/main-window.png)
*A project folder with the preview pane open on a Word file. The other tabs hold a second folder, a storage map and
PowerShell.*

Bex is one program file, `bex.exe`. It needs no installer, no administrator rights and no internet. What it does on the
network is under [No internet](#no-internet), and how to remove it completely is under [Getting it](#getting-it). It is
new and has faults: read [Known problems](#known-problems) before you use it for real work.

**[Download bex.exe](https://github.com/idanlo/bex/releases/latest/download/bex.exe)** for Windows 10 and 11 on Intel
and AMD PCs. The [latest release](https://github.com/idanlo/bex/releases/latest) also has a zip with a README and
checksums, and there is a short [website](https://idanlo.github.io/bex/).

1. Download `bex.exe` and copy it to any folder on the PC. If Edge holds the download back, see
   [Getting it](#getting-it).
2. Double-click it. It opens on Home, with your drives and pinned folders.
3. Use it like File Explorer. Then try **Space** on a file for a quick look, and **Ctrl+\`** for a terminal in the
   folder you are in.

## How fast it is

The same folder of 100,000 files, on the same Windows 11 virtual machine, measured on 24 December 2026:

| | Bex | File Explorer |
| --- | --- | --- |
| From Enter to the first rows | 30 to 76 ms | 200 to 244 ms |
| From Enter to the whole list, sorted | 80 to 134 ms | 617 to 720 ms |
| Sort it by size | 74 to 116 ms | 704 to 1,082 ms |

The rest was measured for Bex alone, on the same day:

| | Measured |
| --- | --- |
| Next file in the preview pane | 11 to 35 ms for text, a large photo, a PDF of 300 pages and a screenshot |
| A file that was not loaded ahead | 17 ms for a PDF of 300 pages, 36 ms for a deck of 30 slides, 156 ms for a photo of 48 megapixels. Web pages take 0.3 to 0.7 seconds, the first one sometimes more than a second |
| Copy 20,000 small files (66 MB) to another folder on the same drive | 4.8, 4.9 and 11 seconds in three runs |
| Map a whole drive in a Storage tab | 3.1 seconds for 477,850 files |
| Start with a folder of 4,483 files | Half of 31 starts within 158 ms, the slowest 421 ms. With nothing in Windows' memory yet, as after a restart, 0.7 to 0.8 seconds. While the Mac was busiest, up to 1.5 seconds |
| Memory (working set) | 56 MB with Home open, 76 MB with ten tabs, 85 MB with the 100,000 files, up to 223 MB while previewing about 85 files |
| Processor time with the window open and nobody touching it | 141 ms in 10 minutes |

These come from ARM64 release builds of that day, made before version 0.1.2, in virtual machines (4 cores, 6 GB) on a
Mac that was busy with other work. **Bex has not been measured on an Intel PC yet.** Not everything is faster: archives
with thousands of small files take as long to extract as in File Explorer. How the measuring is done is in
[docs/testing/baseline.md](docs/testing/baseline.md).

## What you can do with it

### Folders in tabs

Tabs work as in a browser: Ctrl+T opens one, Ctrl+Shift+T brings back the one you closed, and you can drag them into
another order. They sit along the top or down the side. When you start Bex again, the tabs that were open when you
closed it are back.

The rest is where File Explorer has it: the address bar with its path, the search box, Home, pinned folders and drives
on the left, and Windows' own menu behind "Show more options".

![Bex in dark colours with its tabs in a column down the left side: three folders, a storage map and PowerShell. The preview pane shows a source file with coloured code.](docs/screenshots/side-tabs-dark.png)
*Tabs down the side, in the dark theme. Bex follows Windows' light or dark setting, or keeps the one you choose.*

![The Home page of Bex, with tiles for two drives and their free space, four pinned folders, and a list of recently opened files.](docs/screenshots/home.png)
*Home: drives with their free space, pinned folders, and the files you opened last.*

### Look inside files without opening them

Select a file and press **Space** for Quick Look, or press **Alt+P** to keep a preview pane open beside the list. The
arrow keys go on to the next file while either is open.

- **Documents:** PDF, Word (`.docx`), PowerPoint (`.pptx`) and Excel files. Bex draws them itself, so Office does not
  have to be installed.
- **Pictures:** JPEG, PNG, GIF (the first picture), WebP, BMP, TIFF, ICO and SVG. HEIC and AVIF only if Windows has the
  codec for them, "HEVC Video Extensions" or "AV1 Video Extension" from the Microsoft Store. Not every PC has them.
- **Text, Markdown and code** with colours, also a log file of 143 MB.
- **Web pages,** as a page. Scripts do not run and nothing is loaded from the network.
- **Archives,** as a tree of what is inside.

![Quick Look over a folder: a slide with a chart from a board deck, with small pictures of the other slides in a strip on the left.](docs/screenshots/quick-look.png)
*Quick Look on a slide deck. Space opens it, Space closes it.*

### Copy and move, and change your mind

A copy that takes longer than two seconds shows its progress, speed and time left, and you can pause or cancel it. If
names clash, Bex first copies everything that does not clash, then asks once about the rest: replace, skip, or keep
both. If a file is open in another program, Bex names the program, and the other files go on. Copy and paste, and drag
and drop, work between Bex and File Explorer in both directions.

Ctrl+Z takes back a copy, a move, a rename or a delete to the Recycle Bin, until you close Bex. It does not bring back a
file that you chose to replace.

![A folder window with the File operations panel in the lower right corner: a copy of a folder of sensor logs, its progress bar, amount, speed, time left, and buttons to pause and cancel.](docs/screenshots/copy-progress.png)
*A copy of 20,000 small files, a third of the way through.*

### Open an archive like a folder

Press Enter on a ZIP, 7z or TAR file (also `.tar.gz`, `.tar.xz` and `.tar.zst`) and look around in it without unpacking
it first. Files inside have previews too. **Extract** unpacks it into a folder of its own, into this folder, or to a
place you choose.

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
*PowerShell in a tab of its own, in the folder that the first tab shows.*

### Work on network drives and S3

Type `\\server` in the address bar to see its shares, or `\\server\share\folder` to go straight there. Connected
network drives are listed with the others. When a server does not answer, Bex says so and offers to stop or to try
again, and the rest of the window stays usable.

Not everything works on network drives and in S3 yet: see [Known problems](#known-problems).

S3 locations are added with a name, an address and a key, and then look like folders: browse, preview, upload and
download. The secret key goes to Windows Credential Manager, not into Bex's settings.

![An S3 location opened in a tab: folders and release files with date, type and size. The preview pane shows a PDF from the bucket, and the status bar shows the server's address.](docs/screenshots/s3-location.png)
*A bucket on a small test server, in the same list as any folder, with a PDF from the bucket in the preview pane.*

## Getting it

Bex runs on Windows 10 (version 1809 or later) and Windows 11. All of our own testing is on Windows 11; what to look
at on a Windows 10 PC is in [`docs/testing/windows-10.md`](docs/testing/windows-10.md).

The [latest release](https://github.com/idanlo/bex/releases/latest) has `bex.exe` for PCs with an Intel or AMD
processor (**x86-64**), the same file in a zip with a README, and `SHA256SUMS.txt` to check the download against. That
file also runs on a PC with an ARM processor, where Windows translates it and it is slower; an **ARM64** build can be
made from the source ([For developers](#for-developers)). If a PC has a Bex older than 0.1.2, replace it: the older ones
could delete every file of a shared folder (the release notes say how).

Everything Bex needs is inside `bex.exe` or already part of Windows, and it writes nothing next to itself. It also
starts from a network share or from a folder where you have no write permission.

**The very first start can take 5 to 12 seconds with nothing on the screen,** above all on a PC without internet. Windows
holds up a program file that it has never seen, most likely to check it for viruses. Wait, and do not click again. Later
starts are much quicker.

**If the browser holds it back.** Bex is not signed yet, so Edge says "bex.exe isn't commonly downloaded. Make sure you
trust bex.exe before you open it." and shows no button. Move the mouse over that message and click the three dots, then
**Keep**. In the next box click the small arrow beside the blue **Delete**, then **Keep anyway**. That is Edge 159 on
Windows 11; other versions and browsers may word it differently. The zip from the release page came through Edge without
this warning when we tried it on 24 December 2026.

**If Windows stops it.** If the file came by download, mail or chat, Windows may show "Windows
protected your PC", with "Unknown publisher". Choose **More info**, then **Run anyway**. On a PC without internet it
says "SmartScreen can't be reached right now" instead: choose **Run**. Windows can ask again at every start until you
unblock the file: right-click it, choose **Properties**, tick **Unblock**, and press OK. A file copied from a USB stick
or a network share normally has no such mark and starts without the question. A company can block unsigned programs
altogether. Then only the IT department can allow it.

**Where it keeps things.** Settings, open tabs, pinned folders and the log are in `%LOCALAPPDATA%\Bex`.

**Removing it.** If you turned on "Open Bex with Win+E" (Settings, Startup), turn it off first, or Win+E stops working.
Then close Bex, and delete `bex.exe` and these:

- the folder `%LOCALAPPDATA%\Bex`
- the folder `%TEMP%\Bex`, with copies of files you opened from inside an archive or from S3
- if you added S3 locations: the entries that begin with `Bex/` in Windows' Credential Manager, under Windows
  Credentials

## No internet

Bex is made for PCs without an internet connection. The rule is simple: **Bex opens no connection that you did not ask
for.** No update check, no usage data, no crash upload, nothing downloaded at the first start. The only network traffic
is to the file shares and S3 servers you name yourself. Previews of web pages load nothing from the network either.

This was checked on 24 December 2026, on the ARM64 release build of commit `a5f2068`, which is older than version 0.1.2:

- **With the firewall shut** for Bex and the browser component it uses for web pages, and every blocked attempt logged:
  about seven minutes of folders, previews, an archive, Storage, a terminal and Settings. No attempt came from that use.
  Two connections to an S3 server were started on purpose, and the log showed both, so the logging worked.
- **With the firewall open,** Bex's connections looked at about twice a second and all name lookups logged: five minutes
  idle and a tour of the same parts except the archive. Bex opened no connection and looked up no name.
- **With bait:** 21 files that point to servers, such as web pages, documents and shortcuts with remote pictures and
  icons. Listing and previewing them contacted none.
- **With every network adapter switched off:** Bex started and brought back its tabs, and previews worked.

The x86-64 build had a shorter check: ten minutes of folders, previews, an archive and a terminal while Windows logged
all connections. Bex made none. Not checked at all: a network with IPv6, and a terminal tab with PowerShell 7, which looks
for updates and sends usage data to Microsoft unless it is told not to.

Two things that a company's network team may see: the browser component of Windows opens a UDP port for a moment when
Bex previews a web page, and nothing was sent through it in this check. And Windows itself goes online for its own
reasons, for example to report a program that crashed. Bex does not change that.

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

## Known problems

These are known in version 0.1.2, from our own testing in virtual machines with Windows 11. The `README.txt` in the
release's zip has the same list. If you meet another one, [tell us](https://github.com/idanlo/bex/issues). That page is
public: take server names and addresses out of what you paste there.

These can cost you a file or a change:

- **What you replace on purpose** while copying, moving or extracting is gone. It is not in the Recycle Bin, and Ctrl+Z
  does not bring it back.
- **After Ctrl+V, look before you click.** If files with the same names are there already, Bex asks what to do. Keys
  that you typed before you could see the question no longer answer it, but a mouse click that lands on it just as it
  appears still does.
- **If the PC loses power, or Bex is ended by force,** while it copies many small files, some of the copies can be empty
  although their names look right. The originals are not touched. Copy them again.
- **A file that you open from S3 is a read-only copy,** and Bex says so. What you change does not go back to S3.
  Download the file, change it, and upload it again.
- **A network drive has no Recycle Bin.** Delete there is for good, after one question that says so.

These are only in the way:

- **Bex sometimes closes by itself while it shows PDF files** on our test PCs, which imitate an Intel processor. A small
  test program showed that the imitation makes the mistake, so a real Intel PC should not have it. If you see it, turn
  the preview pane off with Alt+P and tell us.
- **If Bex opens behind another window,** its pinned folders and the free space of the drives stay as old as the start.
  Press F5, or go to another window and come back.
- **If a pinned folder is on a server that hangs,** the other pins of File Explorer may be missing in Bex too. F5 on
  Home asks again.
- **Deleting in a folder that only an administrator may change** offers "Continue as administrator". Look whether the
  files are really gone. On a drive whose Recycle Bin was never used it ends with an error, and the files stay.
- **Delete on a drive letter made with `subst`** fails with "The parameter is incorrect". Shift+Delete works there.
- **Copying thousands of files over files with the same names on a network drive** can stand at 0% for close to a minute
  before Bex asks what to do with them.
- **While Bex is open, another program that copies files to the clipboard** can get an error now and then. Copy again.
  Copying text is not affected.
- **In Storage, with a filter on,** deleting a folder on a network drive asks twice.
- **A number in a table** of a Word, Markdown or RTF file can break in the middle in the preview pane (98,765.4 and the
  3 on the next line). Make the pane wider or use Quick Look (Space) before you read a sum from it.
- **After a search,** "Open file location" for a file in the very folder you searched leaves no way Back to the results.
  Search again.
- **Win+E,** if you turned it on, can take one to four seconds while Bex copies thousands of small files.
- **A tab that you bring back with Ctrl+Shift+T** comes back as the last one, not in its old place.
- **The buttons on a page that shows an error** ("Try again", "Show certificate...") cannot be reached with the Tab key.
  Use the mouse.
- **In the Properties of an S3 location whose certificate you trusted,** the keyboard starts on "Forget". Do not press
  Enter there unless you mean it.
- **Hebrew text in the fields of a PDF form** can be drawn backwards.

## Not there yet

Bex is young. These parts do not exist yet:

- **Large icons, thumbnails, grouping and the sizes of folders.** The list has one form, with columns.
- **Sound and video** in previews; animated pictures stand still. The old formats `.doc` and `.ppt`, and Office files
  with a password, have no preview.
- **Office files exactly as Office shows them.** Bex draws Word, Excel and PowerPoint files itself, without Office:
  close to the original, not exact. Charts in Excel files are not drawn, and Bex says so under the sheet. Old `.xls`
  files show plain numbers without their format, and right-to-left sheets are right in `.xlsx` files only.
- **RAR, CAB and ISO files** do not open in Bex; it hands them to Windows. New archives are always ZIP.
- **Dragging files out of an open archive,** or pasting them into another program. Ctrl+C there and Ctrl+V in another
  folder in Bex works.
- **Dragging files from S3 to other programs.** Use Download. An upload that loses the server for more than about a
  minute and a half starts again from the beginning.
- **A signature** on `bex.exe`, so that Windows does not ask, and **an installer** for those who want one.
- **Experience on real hardware.** Earlier versions run on a few PCs, some of them with Windows 10. Version 0.1.2 itself
  was tried only in virtual machines with Windows 11 that imitate an Intel processor, with network drives only from
  shares on the same machine, and with S3 only on small test servers. Try it on copies before you trust it with the only
  version of something.

## For developers

Bex is written in Rust on [GPUI](https://github.com/zed-industries/gpui), the UI framework of the Zed editor.
Everything is built on a Mac and run in Windows virtual machines.

```
tools/build-win --release --x64     cross-build bex.exe and bex-cli.exe for Intel and AMD PCs
tools/build-win --release           the same for ARM64
tools/check                         format, lints for the Mac and for Windows, and the tests
cargo test -p bex-core              the tests of one crate
```

You need the toolchain from [rust-toolchain.toml](rust-toolchain.toml), Homebrew's LLVM, and `cargo-xwin`, which
downloads Microsoft's libraries for Windows the first time. `tools/build-win` ends by printing the folder with the
finished programs. It refuses to start with less than 20 GB free on the disk. GPUI is pinned to one commit in
[Cargo.toml](Cargo.toml). Its Windows shaders are in [third_party/gpui-shaders](third_party/gpui-shaders) already
compiled, because their compiler runs only on Windows.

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

Everything that is in `bex.exe`, with its licence and notices, is in
[third-party-notices.txt](crates/bex-app/resources/third-party-notices.txt), which `tools/notices` writes. In Bex it is
under Settings, About, "Open-source licences".

---

Created in [T3 Code](https://t3.codes).
