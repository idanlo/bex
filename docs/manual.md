<img src="../assets/icon.svg" width="64" height="64" alt="">

# Bex

A file explorer for Windows 10 and 11. It has File Explorer's layout and keys, and it exists for one reason: opening,
previewing and copying files should not make you wait. A tab can be a folder, an S3 location, a map of what fills your
disk, or a terminal.

![The Bex window: tabs along the top, pinned folders on the left, a folder of project files in the middle, and the preview pane on the right showing a Word document with headings, text and a table.](screenshots/main-window.png)
*A project folder with the preview pane open on a Word file. The other tabs hold a second folder, a storage map and
PowerShell.*

Bex is one program file, `bex.exe`. It needs no installer, no administrator rights and no internet. What it does on the
network is under [No internet](#no-internet), and how to remove it completely is under [Getting it](#getting-it). It is
new and has faults: read [Known problems](#known-problems) before you use it for real work.

**[Download bex.exe](https://github.com/idanlo/bex/releases/latest/download/bex.exe)** for Windows 10 and 11 on Intel
and AMD PCs. Whoever prefers one can take the installer,
[BexSetup.exe](https://github.com/idanlo/bex/releases/latest/download/BexSetup.exe): it holds the same program, puts it
into Start and "Installed apps", and can make Bex open with Win+E and for folders that other apps open. The
[latest release](https://github.com/idanlo/bex/releases/latest) also has a zip with a README and checksums, and there is
a short [website](https://idanlo.github.io/bex/).

1. Download `bex.exe` and copy it to any folder on the PC. If Edge holds the download back, see
   [Getting it](#getting-it).
2. Right-click it, **Properties**, tick **Unblock** if it is there, OK. That saves a question from Windows and, on a PC
   without internet, most of the waiting.
3. Double-click it. It opens on Home, with your drives and pinned folders. The very first time, Windows can hold it back
   with nothing on the screen, on a PC without internet for up to half a minute, and longer if it was not unblocked.
   Wait, and do not click again: [Getting it](#getting-it) says why, and what shortens it.
4. A card at the bottom of the window offers to open Bex with Win+E. Nothing changes unless you say yes.
5. Use it like File Explorer. Then try **Space** on a file for a quick look, and **Ctrl+\`** for a terminal in the
   folder you are in.

## How fast it is

Version 0.1.6 was about speed, and 0.1.7 made `bex.exe` a fifth smaller (42 MB) without giving any of it back. In
seconds, the middle of several tries, measured on 25 December 2026. For each line 0.1.5 and 0.1.6 took turns on the
same Windows 11 virtual machine:

| | 0.1.5 | 0.1.6 |
| --- | --- | --- |
| Start: the window is there, still empty | 0.25 | 0.09 |
| Start: Home is complete | 0.47 | 0.22 |
| Back to a folder of 100,000 files | 0.12 | 0.04 |
| Search drive C: for "report": the first result | 0.36 | 0.08 |
| Right-click menu | 0.18 | 0.05 |
| Word report of 37 MB with photos: its text in the preview pane | 0.29 | 0.09 |
| Excel sheet of 200,000 rows: the table stands still | 0.68 | 0.09 |
| PDF of a large plan on this PC, when you come back to it | 0.21 | 0.05 |
| PNG picture of 47 MB on a network drive | 5.2 | 1.1 |
| 500 small files in 25 folders, copied to a network drive | 8.2 | 1.9 |

The network drives were on test machines too, with a delay of a thousandth of a second added to each answer. With
Windows' file memory emptied, as after a restart, the empty window came after 0.6 to 0.8 instead of 1.1 to 1.5 seconds,
but Home was not reliably complete any sooner: after 1.7 to 2.0 seconds, against 1.4 to 2.0 with 0.1.5. Small folders,
the first look at a PDF or a photo, copying on the PC's own drive, and copying many files into one single folder of a
network drive are as fast as in 0.1.5. All lines were measured with builds from shortly before the finished one, and
none of them on Windows 10, on a spinning disk or with a real file server. The two start times are from films of the
screen; counted again on the finished build, by Bex's own marks, something of Bex was on the screen about 0.07 seconds
sooner in 20 of 20 starts, and the moment the full window opens was the same in both versions, about 0.11 seconds. What the speed costs is under [Known
problems](#known-problems).

**Beside File Explorer,** with an older version of Bex: the same folder of 100,000 files, on the same Windows 11 virtual
machine, measured on 24 December 2026:

| | Bex | File Explorer |
| --- | --- | --- |
| From Enter to the first rows | 30 to 76 ms | 200 to 244 ms |
| From Enter to the whole list, sorted | 80 to 134 ms | 617 to 720 ms |
| Sort it by size | 74 to 116 ms | 704 to 1,082 ms |

This was measured for Bex alone, on the same day and with the same older version:

| | Measured |
| --- | --- |
| Next file in the preview pane | 11 to 35 ms for text, a large photo, a PDF of 300 pages and a screenshot |
| A file that was not loaded ahead | 17 ms for a PDF of 300 pages, 36 ms for a deck of 30 slides, 156 ms for a photo of 48 megapixels. Web pages take 0.3 to 0.7 seconds, the first one sometimes more than a second |
| Copy 20,000 small files (66 MB) to another folder on the same drive | 4.8, 4.9 and 11 seconds in three runs |
| Map a whole drive in a Storage tab | 3.1 seconds for 477,850 files |
| Memory (working set) | 56 MB with Home open, 76 MB with ten tabs, 85 MB with the 100,000 files, up to 223 MB while previewing about 85 files |
| Processor time with the window open and nobody touching it | 141 ms in 10 minutes |

The last two tables come from ARM64 release builds of 24 December, made before version 0.1.2. All tables were measured with
ARM64 builds in virtual machines (4 cores, 6 GB) on a Mac that was busy with other work. In the last two, the preview pane
was closed where no preview is named. **Bex has not been measured on an Intel PC yet.** Not everything is faster: archives
with thousands of small files take as long to extract as in File Explorer.

Up to version 0.1.4 Bex was not at rest in two cases: while a copy waited for your answer it used about 7% of a processor
core, and after a Storage tab had been opened it woke up a few times a second until you closed Bex. Since 0.1.5 it does
neither. How the measuring is done is in [docs/testing/baseline.md](testing/baseline.md).

## What you can do with it

### Folders in tabs

Tabs work as in a browser: Ctrl+T opens one, Ctrl+Shift+T brings back the one you closed, and you can drag them into
another order. They sit along the top or down the side. When you start Bex again, the tabs that were open when you
closed it are back.

Win+E can open Bex instead of File Explorer. Bex asks about that once, on a card at the bottom of the window: "Open Bex
with Win+E" or "Not now". It is for you only, and you can undo it on the card or later under Settings, Startup. On a
company PC, ask IT first: security software may report the change. If Bex runs from a zip, a network drive or a USB
stick, the card asks you to copy `bex.exe` to a folder on the PC first. If the copy of Bex that Win+E opens is gone, the
card says so.

Folders that other apps open can open in Bex too: "Show in folder" in a browser's downloads, with the file selected, and
a folder that another program opens. The switch is under Settings, Startup, "Open folders from other apps in Bex", and
it is off until you turn it on there or in the installer. Like Win+E it is for you only, needs no administrator rights,
and turning it off puts back exactly what was there. Folders that you double-click on the desktop or inside File
Explorer, the Run box, the Control Panel, the Recycle Bin and This PC stay with File Explorer. So do folders from the few
apps that ask Windows for its "open" command by name, because File Explorer's own menu uses the same one. **Turn it off before you
delete a `bex.exe` that you use without the installer:** otherwise other apps can't open folders until a copy of Bex is
started again.

Pinned starts with the folders you pinned in File Explorer, in File Explorer's order. Folders that you pin only in Bex
come after them, and then the bookmarks of Clover, if you use it. Bex only reads the other two: unpinning one of theirs
hides it in Bex and leaves it where it is.

Drag a pinned folder up or down to put it elsewhere; a line shows where it lands. "Move up" and "Move down" in its menu,
or Alt+Shift+Up and Alt+Shift+Down, do the same. From then on Bex keeps your order, and File Explorer keeps its own. To go
back, choose "Use File Explorer's order" in Settings, Files and folders. To pin a folder, drag it between two pinned ones,
where the line appears. Dropped **on** a pinned folder, it is moved or copied into it. The bookmark folders of Clover can't
be moved.

"Recycle Bin", above Pinned, opens Windows' Recycle Bin in File Explorer. Files that you drop on it are deleted as with
the Delete key, and "Empty Recycle Bin" is in its menu.

Open a picture, and the arrows in Windows' Photos go on to the next and the previous one of the folder, in the order in
which Bex shows them. That works with Photos and other apps that ask Windows for the files around a picture.

Below Pinned, the navigation pane has "Recent": the last five folders you worked in, filled up with File Explorer's
frequent folders while there are fewer. Home lists the files you opened from Bex together with those File Explorer
knows as recent. Bex only reads File Explorer's lists.

A folder can be grouped by name, date modified, type or size, as in File Explorer: "Group by" is in the Sort and View
menus and in the menu of the empty space. Bex remembers it for each folder, and Downloads starts grouped by date. A click
on the arrow in front of a group closes it, and a right-click on its header closes or opens all of them.

The rest is where File Explorer has it: the address bar with its path, the search box, Home, pinned folders and drives
on the left, and Windows' own menu behind "Show more options".

![Bex in dark colours with its tabs in a column down the left side: three folders, a storage map and PowerShell. The preview pane shows a source file with coloured code.](screenshots/side-tabs-dark.png)
*Tabs down the side, in the dark theme. Bex follows Windows' light or dark setting, or keeps the one you choose.*

![The Home page of Bex, with four pinned folders as tiles and a list of recently opened files with their date, folder and size. The Drives section above them is closed.](screenshots/home.png)
*Home: pinned folders and the files you opened last. The drives with their free space are in the section above, closed
here.*

### Look inside files without opening them

Select a file and the preview pane beside the list shows it. **Alt+P** closes the pane and opens it again. **Space** opens
Quick Look, a larger preview over the window. The arrow keys go on to the next file while either is open. If you had a
Bex older than 0.1.4, the pane opens once after the update. If you close it, it stays closed.

A file that Bex shows in a preview is not locked by it: in Bex you can replace, move, rename and delete it like any
other, and the preview then shows the new file. Other programs and other PCs can do so on a network drive, too, about
three seconds after you last looked through the preview. Until then it can keep them from replacing the file there.

- **Documents:** PDF, Word (`.docx`), PowerPoint (`.pptx`) and Excel files. Bex draws them itself, so Office does not
  have to be installed.
- **Pictures:** JPEG, PNG, GIF (the first picture), WebP, BMP, TIFF, ICO and SVG. HEIC and AVIF only if Windows has the
  codec for them, "HEVC Video Extensions" or "AV1 Video Extension" from the Microsoft Store. Not every PC has them.
- **Text, Markdown and code** with colours, also a log file of 143 MB.
- **Web pages,** as a page. Scripts do not run and nothing is loaded from the network.
- **Sound,** in a player: MP3, M4A, AAC, FLAC, WAV, WMA, OGG and Opus, as far as Windows can play what is inside. See
  [below](#listen-to-music-and-correct-its-tags).
- **Archives,** as a tree of what is inside. On a network drive one click on a large `.tar.gz`, `.tar.xz`, `.tar.bz2` or
  `.tar.zst` reads 16 MB at most: the preview shows the files found so far and says, for example, "More than 836 files".
  Open or extract the archive to get everything in it. A plain `.tar` in S3 is read in the same way: usually far less
  than 16 MB for each click, and never more.

![Quick Look over a folder: a slide titled Revenue with a bar chart of three quarters in three years, and a strip with small pictures of the first seven slides on its left.](screenshots/quick-look.png)
*Quick Look on a slide deck. Space opens it, Space closes it.*

### Edit a text without opening it

Text, code, Markdown, CSV and TSV tables and web pages have a pencil, "Edit text", at the top of the preview pane and of
Quick Look. Press it, and the text can be changed right there. **Ctrl+S** or "Save" saves it, and Esc or "Cancel" goes back
to the preview. Of a Markdown document, a table or a web page you edit the text that it is made of, and after you save Bex
draws it again.

The file keeps its encoding and its line endings, and who may open it. Nothing is saved by itself: if you go to another
file or close the pane, the tab or the window, Bex asks whether to save first. If another program changed the file in the
meantime, Bex asks before it overwrites that. Undo (Ctrl+Z) works while you edit. Once you have saved and the preview is
back, Bex can't bring the old text back.

The pencil is there for files up to 1 MB in UTF-8, or in UTF-16 with a byte order mark. It is grey for a read-only file, in
an archive and in S3, and its tooltip says why. While you edit, the text has no colours; they come back with the preview.

### Listen to music, and correct its tags

Select a sound file, and the preview pane shows its cover, title, artist and album, with a button to play it. Nothing plays
until you press it. You can jump to any place, set the volume, and go to the sound before or after this one in the list.
Windows' media keys work too. The volume is Bex's own and is kept. The sound stops when you select another file or close the
pane, and at its end Bex does not go on to the next one. In Quick Look, Space plays and pauses, and Esc closes.

MP3 files have a pencil, "Edit tags", for the title, artists, album, album artists, track, disc, year, genre, composer,
comment and picture. The plus beside an artist adds another one. Track and disc take "3" or "3/12". Choose a JPEG or PNG
as the picture, drop one on it, or paste one. Ctrl+S saves, Esc cancels, and Bex asks before changes are lost. What
the form does not show stays in the file.

The tags are written as ID3v2.3, which most programs read, and as ID3v2.4 only when there is more than one album artist.

### Copy and move, and change your mind

A copy that takes longer than two seconds shows its progress, speed and time left, and you can pause or cancel it. If
names clash, Bex first copies everything that does not clash, then asks once about the rest: replace, skip, or keep
both. The other files go on. Copy and paste, and drag and drop, work between Bex and File Explorer in both directions.

**A file is open in another program.** When you delete, move, rename or replace it, Bex says which program that is. "Close
PowerPoint" asks that program to close, like a click on its X, and Bex then goes on by itself. If you have not saved your
work, the program asks you first; if you press Cancel there, nothing happens to the file. All windows of that program
close, not only the one with the file. Bex never ends a program by force. There is no such button for a program without a
window, for a part of Windows, or for one that runs as administrator; close that one yourself and press "Try again". What
somebody has open on another PC is only "another program".

**Paste a screenshot as a file.** With a picture or text on the clipboard instead of files, Ctrl+V in a folder makes a
file of it: `Pasted picture.png` or `Pasted text.txt`, selected, with its name ready to type over. Ctrl+Z takes it away
again (twice, if you typed a name). It works in folders on this PC and on network drives.

Ctrl+Z takes back a copy, a move, a rename or a delete to the Recycle Bin, until you close Bex. It does not bring back a
file that you chose to replace.

![A folder window with the File operations panel in the lower right corner: a copy of a folder of sensor logs, its progress bar, amount, speed, time left, and buttons to pause and cancel.](screenshots/copy-progress.png)
*A copy of 20,000 small files, three quarters of the way through.*

### Open an archive like a folder

Press Enter on a ZIP, 7z or TAR file (also `.tar.gz`, `.tar.xz` and `.tar.zst`) and look around in it without unpacking
it first. Files inside have previews too. **Extract** unpacks it into a folder of its own, into this folder, or to a
place you choose.

To take out only one file, drag it: from the open archive, or straight from the list that the preview pane shows of an
archive. Drop it on a folder in Bex, the desktop, File Explorer or another program. The file is unpacked while you hold
the button; when that takes a while, the status bar says so. Folders can't be dragged out.

![A zip file opened as if it were a folder. The address bar ends in invoices-november.zip, the list shows the invoices inside, and the preview pane shows one of them.](screenshots/archive-as-folder.png)
*Inside a zip file. The invoice on the right was not unpacked first.*

### Find out what takes up the space

A Storage tab draws a drive or a folder as a map: the larger the tile, the more disk space it takes. Colours are kinds
of files, and a list beside the map names the largest items. Double-click to go inside, and delete from the map what
you no longer need.

![The Storage tab: coloured tiles sized by disk use, a bar and legend with the kinds of files above them, and a list of the largest items on the right.](screenshots/storage.png)
*Storage on a test folder with 280,233 files. Colours show what they are, and the list on the right names the largest.*

### Keep a terminal next to your folders

**Ctrl+\`** opens PowerShell in the current folder, as a tab. Command Prompt is in the menu beside the new-tab button,
and so is Git Bash if Git for Windows is installed. You can also type `cmd`, `powershell` or `bash` in the address bar.
Which one opens first is up to you: **Settings > Terminal > Default shell**.

![A PowerShell tab beside two folder tabs, listing the largest files of the folder.](screenshots/terminal.png)
*PowerShell in a tab of its own, in the folder that the first tab shows.*

### Work on network drives and S3

Type `\\server` in the address bar to see its shares, or `\\server\share\folder` to go straight there. Connected
network drives are listed with the others. When a server does not answer, Bex says so and offers to stop or to try
again, and the rest of the window stays usable.

For anything on a network drive with a letter, the right-click menu has **Copy network path** below "Copy as path". It
copies `\\server\share\Projects\plan.docx` for `S:\Projects\plan.docx`, without quotes: the path a colleague can paste into
File Explorer whatever letter their drive has.

Not everything works on network drives and in S3 yet: see [Known problems](#known-problems).

S3 locations are added with a name, an address and a key, and then look like folders: browse, preview, upload and
download. The secret key goes to Windows Credential Manager, not into Bex's settings.

![An S3 location opened in a tab. A line above the files says that Windows doesn't know the server's certificate and that Bex has remembered it, with the buttons "Show certificate…" and "Don't trust it". Below it are folders and release files, and the preview pane shows a PDF from the bucket, an administrator guide.](screenshots/s3-location.png)
*A bucket on a small test server that made its certificate itself. Bex says so once, above the files.*

**If Windows doesn't know the server's certificate,** as with many company servers, there is still nothing to set up.
Bex remembers that certificate, connects, and tells you in a notice above the files. "Show certificate…" shows what was
remembered, and "Don't trust it" takes it back and ends the connection. The notice is there again at each start of Bex
until you close it with its cross. After that it doesn't come back for that certificate.

From then on Bex stops if the server shows a different certificate. It sends no key and no request, and a page asks you
to look at the new one. It goes on without asking only if the same authority has provably issued both, and then a
notice above the files tells you about it. Bex also stops if Windows trusted the server until now and suddenly doesn't, or
if the certificate was withdrawn.

This is how SSH does it: **the first connection is believed.** Bex does not notice somebody who already stands between
your PC and the server at that moment, only somebody who comes later. To be sure about the first time, choose "Show
certificate…" and compare the SHA-256 fingerprint with the one your IT department gives you.

Two choices are under **Settings, S3 locations**. "A certificate Windows doesn't know" can also be "Ask me first", or
"Refuse". "Refuse" takes effect at once for listings, also in locations that are open. Only while the preview pane shows a
file from such a location does the connection Bex already had stay open for some seconds.
"Fetch a missing issuer certificate" is for servers that leave out part of their proof. Bex then gets that
part itself, which is the one request described under [No internet](#no-internet).

Several machines behind one address, each with a certificate it made itself, stop Bex at every machine that it hasn't
met, until you have trusted each one.

## Getting it

Bex runs on Windows 10 (version 1809 or later) and Windows 11. All of our own testing is on Windows 11; what to look
at on a Windows 10 PC is in [`docs/testing/windows-10.md`](testing/windows-10.md).

The [latest release](https://github.com/idanlo/bex/releases/latest) has `bex.exe` for PCs with an Intel or AMD
processor (**x86-64**), the same file in a zip with a README, the installer `BexSetup.exe`, and `SHA256SUMS.txt` to
check the downloads against. That
file also runs on a PC with an ARM processor, where Windows translates it and it is slower; an **ARM64** build can be
made from the source ([For developers](#for-developers)). If a PC has a Bex older than 0.1.2, replace it: the older ones
could delete every file of a shared folder (the release notes say how).

Everything Bex needs is inside `bex.exe` or already part of Windows, and it writes nothing next to itself. It also
starts from a network share or from a folder where you have no write permission.

**The installer** is for those who want Bex in Start and in "Installed apps", or who want to hand it to many PCs.
`BexSetup.exe` installs for you only, into `%LOCALAPPDATA%\Programs\Bex`, without administrator rights and without
internet, in a few seconds. Its one page has two boxes, both ticked: "Open Bex with Win+E" and "Open folders from other
apps in Bex"; untick what you do not want. A newer `BexSetup.exe` updates the installed Bex and leaves the two switches
as they are. Without a window: `BexSetup.exe /S`, with `/WIN-E` and `/FOLDERS` to turn the switches on; it ends with 0
when done, 2 when nothing was changed, and 3 when Bex is installed but Windows refused a switch. The installer is not
signed either, so Windows asks about it as it does about `bex.exe`.

Keep `bex.exe` in a folder with a short path, such as `C:\Tools`. From a path of 260 characters or more Bex mostly can't
open its window. It then says so in a message. There is a message with the reason, too, when something else is in the
way, such as the graphics driver.

**The very first start can show nothing for a long time.** Before Windows runs a program file that it has never seen, it
asks Microsoft's servers about it. On a PC without internet it waits for an answer that never comes. Bex can't show
anything in that time, because Windows has not started it yet. **Wait, and do not click again.** What we measured:

| The PC, and the file | First start | The same file again |
| --- | --- | --- |
| With internet, file unblocked (see below) | 1.3 to 2.1 seconds | At once |
| With internet, **not** unblocked | About 6 seconds, with Windows' question at once and our click right after it | 4 to 5 seconds, with the question again |
| No internet, file unblocked | 24 seconds | At once |
| No internet, **not** unblocked | About 80 seconds: 22 seconds of nothing, the blue window of Windows, and after **Run** almost another minute of nothing | 47 seconds, with the blue window again |

*Measured on 25 December 2026 with version 0.1.5 (the ARM64 build) in Windows 11 test PCs, virtual machines on a busy Mac,
with Smart App Control in its evaluation mode. "No internet" means a network that swallows everything sent to Microsoft
without an answer. The rows "not unblocked" are starts as with a double-click, one or two of each, until Bex's window,
where we pressed Run within a second or two. The rows "unblocked" are until Bex began to run, for files without a mark
that a script started; the window comes a moment later. "At once" is under 0.1 seconds.*

**What shortens it:**

- **Unblock the file before the first start:** right-click it, **Properties**, tick **Unblock**, OK. A zip is unblocked
  the same way before you unpack it. Then the blue window and its waits are gone, at every start and not only the first.
- **On an internal web page,** the IT department can do the same for everybody: see "Giving Bex to colleagues" below.
- **The IT department can make Windows get its answer at once,** by letting the company's name server refuse four
  Microsoft names, or say that they don't exist. In our tests the start of 80 seconds then took 4 to 12, and the second
  one 4 to 8 instead of 47. The name server was a small one of our own. The names, and why it has to be all four, are in
  [the note on the first start](research/first-start-warning.md#what-ends-the-waits).

**How long to wait.** If nothing has come after about two minutes, look in the Task Manager for `bex.exe`. If it is not
there, start it once more. If that ends the same way, ask your IT department: a company can block programs without a message.

**Your PC may behave differently.** The 24 seconds come from Smart App Control, a part of Windows 11. Microsoft says it is
off on PCs that a company manages, and Windows 10 does not have it. Where it is off, we expect no such wait for an
unblocked file, and for a file that is not unblocked about 10 seconds plus the blue window with its waits. That is
reasoned: we have seen neither a managed PC nor Windows 10. Each new version of Bex is a new file, so its first start
waits again.

**A quick test** shows whether a PC without internet has these waits. Open PowerShell and run
`Test-NetConnection wdcp.microsoft.com -Port 443`. What it says, and what we conclude from our tests:

- "Name resolution of wdcp.microsoft.com failed", at once: the waits should be small.
- The same words, but only after several seconds: the name server does not answer. Expect waits that differ from start to
  start; an unblocked file took 1, 13 and 20 seconds in three tries.
- "TCP connect to … failed", after 20 to 30 seconds: expect the waits of the table.
- "TCP connect to … failed", within a few seconds: the network refuses the connection. That shortens the waits around the
  blue window, but not the others: 43 seconds instead of about 80 at the first start of a file that was not unblocked, and
  11 instead of 47 at the second (one start each). An unblocked file still took 24.

**If the browser holds it back.** Bex is not signed yet, so Edge says "bex.exe isn't commonly downloaded. Make sure you
trust bex.exe before you open it." and shows no button. Move the mouse over that message and click the three dots, then
**Keep**. In the next box click the small arrow beside the blue **Delete**, then **Keep anyway**. That is Edge 159 on
Windows 11; other versions and browsers may word it differently. The zip from the release page came through Edge without
this warning when we tried it on 24 December 2026. On a PC without internet Edge says "Microsoft Defender
SmartScreen was not able to scan bex.exe" instead: click the three dots there, then **Keep**. It said nothing about the
zip there either.

**If Windows stops it.** If the file came by download, mail or chat, Windows may show "Windows
protected your PC", with "Unknown publisher". Choose **More info**, then **Run anyway**. On a PC without internet it
says "SmartScreen can't be reached right now" instead: choose **Run**, once, and wait. In our test that window took 22
seconds to come, and after **Run** nothing showed for almost a minute at the first start. Windows may also show a small
notice, "Security scan required". In our tests it asked at every start, and without internet it made us wait each time.
Unblocking the file ends that: right-click it, choose **Properties**, tick **Unblock**, and press OK. Unblock a zip in the
same way **before** you unpack it, or the unpacked `bex.exe` asks too. A company can block unsigned programs altogether.
Then only the IT department can allow it.

**Giving Bex to colleagues without that question.**

- *From an internal web page:* offer the zip, because Edge has a message of its own about `bex.exe`. The IT department adds
  the page's address to the group policy "Site to Zone Assignment List" with the value 1 (Local intranet). Take 1 and not
  2 (Trusted sites): with 2 the file keeps a mark, and any mark cost about 10 seconds at the first start without internet.
  Then close Edge, open it again and download Bex again. In our test nothing asked any more, neither Edge nor Windows.
  Without the IT department, each person unblocks the zip before unpacking it.
- *From a network share:* unblock `bex.exe`, put it on the share, and let people copy it to their own disk. A share whose
  name has dots, or is an IP address, counts as the internet, also behind a drive letter: Windows asks at every start from
  there, and File Explorer marks the copies, so unblock the copy. A short name such as `\\server\share` counts as local by
  default only on PCs in the company's domain or on a network that the company manages (documented by Microsoft, not seen
  by us). On our test PC, which is in none and was set the way Windows ships, Windows asked there too. The same policy
  should end this, with the server's exact name; we tried the name only as a registry entry. Use the name, not the IP
  address: Microsoft says that an IP address has no effect for shares, although the policy worked with one on our Windows 11
  test PC.

We tried this on Windows 11 only, outside a company domain. The details, a mail for the IT department, and every
measurement of the waits are in
[`docs/research/first-start-warning.md`](research/first-start-warning.md).

**Where it keeps things.** Settings, open tabs, pinned folders and the log are in `%LOCALAPPDATA%\Bex`.

### Updates

What Bex does depends on how your copy was built, and **Settings, About** tells you:

- **It has no line about updates:** this Bex never looks for a newer version. Download the new `bex.exe` yourself and put it
  in the place of the old one while Bex is closed, or run the newer `BexSetup.exe`.
- **It has "Update Bex by itself":** this Bex asks one server for a newer version, a few seconds after it starts and then
  once a day, and the line names that server. A Bex from this page asks `github.com`, which hands out its files from
  `githubusercontent.com`. A Bex from your company asks a server inside the company, and nobody else. The request says which
  version of Bex asks and for which kind of processor, and nothing about you. **The switch turns it off.**

A newer version is taken only if it is signed with the key that your Bex was built with. It is put beside the old one,
checked and tried, and then takes its place. Bex says so in one line with a "Restart" button that brings your tabs back; if you
ignore it, the next start is the new version. If you may not change the folder that `bex.exe` is in, nothing happens. For
a moment there is a `bex.exe.old` beside it, which a later start deletes.

For a company: how to build such a Bex, sign a version and put it on a web server of your own is in
[`docs/updates.md`](updates.md).

**Removing it.** If you used the installer, uninstall Bex from "Installed apps" in Windows' Settings: it gives Win+E
and folders back to what opened them before, and only then removes the program. If Windows refuses that, it removes
nothing and says so. Without the installer: if you turned on "Open Bex with Win+E" or "Open folders from other apps in
Bex", turn them off under Settings, Startup first, or Win+E stops working and other apps can't open folders.
Then close Bex, and delete `bex.exe`, and `bex.exe.old` if there is one. Either way these stay until you delete them:

- the folder `%LOCALAPPDATA%\Bex`
- the folder `%TEMP%\Bex`, with copies of files you opened from inside an archive or from S3, or dragged out of an
  archive
- if you added S3 locations: the entries that begin with `Bex/` in Windows' Credential Manager, under Windows
  Credentials

## No internet

Bex is made for PCs without an internet connection. The rule is simple: **Bex opens no connection that you did not ask
for,** with one exception, described next, and a second one for a Bex that was built to update itself: see
[Updates](#updates). No usage data, no crash upload, nothing downloaded at the
first start. All other traffic is to the file shares and S3 servers you name yourself. Previews of web pages load
nothing from the network either.

**The one request Bex makes by itself.** Some S3 servers leave out the certificate of whoever issued theirs, and then
Windows can't check them. The server's own certificate says at which `http` address the missing one is, and Bex asks
there. Whoever made the certificate chose that address; in a company it is normally a server of its own. The request
holds the address, the word `bex`, and nothing about you: no name, no key, nothing from your bucket. Bex asks once for
each such certificate while it runs, at most three times for one S3 server, and follows no redirects. A certificate that
helps is kept with the S3 location, so that Bex doesn't need to ask again for it; another location for the same server
asks once more.

To switch this off, turn off "Fetch a missing issuer certificate" under Settings, S3 locations. Then Bex never asks by
itself. With "Ask me first" a page has a button for it; with "Remember it the first time" Bex remembers the server's own
certificate and connects. Without S3 locations it never happens.

Apart from that request, which is newer, this was checked on 24 December 2026, on the ARM64 release build of commit
`a5f2068`, which is older than version 0.1.2:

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

The request for a missing certificate was checked by the engineer who built it, on the same day, on the ARM64 release
build of commit `4a807aa` (version 0.1.3). All servers were test servers on the same virtual machine, and their logs are
the evidence:

- The server that had the missing certificate got one request for each certificate, with its address, the word `bex` and
  `accept: */*`, and nothing else.
- Servers that Bex refused, because their certificate had changed or was no longer trusted, got no request at all.
- The connections to other computers were not watched on this build. On an earlier build of the same work they were: with
  Windows' log of name lookups on, Bex looked up no name. When a certificate gives the address by name, Bex does look up
  that name.
- Not checked: Windows 10, the x86-64 build, a real company server, and the limit of three.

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
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste. A picture or text is pasted as a new file |
| Delete, Shift+Delete | To the Recycle Bin, or delete for good after a question |
| Ctrl+Z | Undo the last file operation |
| Ctrl+Shift+N | New folder |
| Alt+Enter | Properties |
| Ctrl+E or Ctrl+F | Search |
| Ctrl+\` | Terminal in this folder |
| Ctrl+Shift+P | Every command, by name |

The full list is in [the UX spec, section 2](design/ux-spec.md#2-keyboard).

## Known problems

These are known in version 0.1.12, from our own testing in virtual machines with Windows 11. The `README.txt` in the
release's zip has them too. If you meet another one, [tell us](https://github.com/idanlo/bex/issues). That page is
public: take server names and addresses out of what you paste there.

These can cost you a file or a change:

- **What you replace on purpose** while copying, moving or extracting is gone. It is not in the Recycle Bin, and Ctrl+Z
  does not bring it back.
- **After Ctrl+V, look before you click.** If files with the same names are there already, Bex asks what to do. Keys
  that you typed before you could see the question no longer answer it, but a mouse click that lands on it just as it
  appears still does.
- **When you extract an archive over existing files,** Replace does not notice that somebody changed one of them while
  the question was open. We read this in the code and did not try it. When you copy or move, Bex asks again about such a
  file.
- **If somebody saves a file while Bex is replacing it with a very large one,** that change can be lost. Bex looks at
  the file right before the copy starts, and not again when it ends. This too we read in the code and did not try.
- **If the PC loses power** while Bex copies many small files, some of the copies can be empty or unreadable although
  their names look right. The next start of Bex removes those it can be sure about; we did not try this with a real
  power cut. The originals are not touched. Copy them again.
- **If the connection to a network drive breaks while Bex copies to it,** empty files can stay there under their real
  names, or files of the right size with only zeros in them. Bex does not always say so, and the next start does not
  remove them. Your originals are untouched. Copy the same files again and choose Replace, not Skip or "Keep both". To
  find empty ones, compare the sizes; a file of zeros shows only when you open it. Version 0.1.5 has this fault too, but
  0.1.6 writes more small files at once, so a break hits more of them: 26 files in 11 breaks in our test, against 3 files
  in 9.
- **If you change a setting or the sort order and sign out or shut the PC down in the same moment,** that change can be
  lost. Bex writes it down a moment later. A text or tags that you are editing and have not saved are lost too if you
  sign out or shut down: Bex does not ask then. We read that in the code and did not try it.
- **A file that you open from S3 is a read-only copy,** and Bex says so. What you change does not go back to S3.
  Download the file, change it, and upload it again.
- **A network drive has no Recycle Bin,** and neither has a drive letter made with `subst`. Delete there is for good,
  after one question that says so.

These are only in the way:

- **Win+E on the newest Windows 11.** From build 26200 on (25H2 and the 26H2 previews) Windows opens File Explorer for
  Win+E whatever "Open Bex with Win+E" says; other file managers report the same. The switch still shows on. On
  Windows 10 and on Windows 11 24H2 it works.
- **Editing a text** (new in 0.1.12): the text has no colours while you edit it, and there is no search and replace. Files
  over 1 MB, and files in an older encoding than UTF-8 or UTF-16, have no pencil; of a Markdown file or a table in such an
  encoding Bex says so after you press it. In a file of 1 MB a letter that you typed showed after 17 to 30 ms. A file that
  has a second name (a hard link) is a file of its own after you save, and the other name keeps the old text. Tried on a
  PC's own disk and on a share inside a test PC, not on a real file server. Hebrew was not typed with a real keyboard.
- **The tags of an MP3** (new in 0.1.12): saving on a slow server takes seconds: 2.6 when each answer came 0.02 seconds
  late, and 16.6 with 0.15 seconds. The window stays usable. In ID3v2.3, an artist with a slash in the name, such as
  AC/DC, is read as two artists, by other programs too; the form says so when you change the artists. Of several album
  artists, Windows shows only the first. If a file had ID3v2.4 tags and is written as ID3v2.3, a few rare entries that
  only the newer kind has are dropped. Other kinds of sound files have no pencil.
- **Closing the program that has a file open** (new in 0.1.12) closes all its windows. On a network drive Bex does not find
  out who has something in a folder open, and what is open on another PC is only "another program".
- **Recycle Bin in the navigation pane** (new in 0.1.12): Bex has no view of the bin and opens File Explorer for it. The icon
  is always that of an empty bin.
- **The arrows in Photos** (new in 0.1.12) also go to pictures that a search in "This folder only" leaves out, and don't
  follow groups. A picture that you open from search results, an archive, S3 or the rows of a folder in the preview pane
  is shown alone. Tried with the Photos of Windows 11, not with the older one of Windows 10.
- **Dragging files out of a list** sometimes showed an empty white box in our test, in place of the files' picture and the
  words "Move to …". The drop worked all the same. We did not check whether older versions do it too.
- **Rows of a folder in the preview pane** take one selection at a time, files can't be dropped onto them, and Space
  does not open Quick Look for them.
- **Tabs that open or close very quickly on a full tab strip** can shift sideways by a few pixels for a moment.
- **Icon views** (new in 0.1.10) show thumbnails only where Windows has them: on a PC without Office or a PDF reader, such
  files show the icon of their type. In S3 and inside archives there are icons only. Search results shown as icons don't
  say which folder a file is in. Tried on a PC's own disk; not on a real file server, and not with more than 100,000 files.
- **Paste as a file:** cells copied in Excel will probably become a picture, because Excel offers both and Bex takes the
  picture. We did not try Excel, a browser or Paint. Old kinds of pictures with fewer than 24 bits a pixel are refused
  ("The picture on the clipboard can't be read."), and so is more than 256 MB on the clipboard.
- **If you press Ctrl+V with a picture or text while Quick Look is open,** the new file's name is open for typing behind
  Quick Look, where you can't see it. What you type then becomes its name. Press Esc twice, or close Quick Look first.
- **Right after Back to a folder on a very slow server,** dragging a file by its name can open the box for a new name
  instead of dragging. Press Esc and drag again once the bar above the list has gone.
- **"Copy network path"** names what the drive letter was mapped to, as Windows says it. With DFS that is the DFS name,
  not the server behind it. The menus of the navigation pane do not have the entry.
- **The speed of 0.1.6 costs memory:** about 100 MB instead of 77 after some use in our test, and 117 instead of 78
  after a longer one. While a search is open it
  is about 85 MB instead of 50 on drive C:, and 62 instead of 45 on a network drive. While you go quickly through many
  documents with pictures it can be about 240 MB instead of 162 for a moment (measured once).
- **If you hold Down over large Word files on a network drive,** Bex can read more from it than 0.1.5 did: 29 to 43 MB
  instead of 23 for 15 files of 22 MB.
- **A few things come a little later than in 0.1.5:** letters typed very fast into a search of drive C: (after about 0.06
  instead of 0.02 seconds), the last photo of 24 megapixels after a held Down key (0.06 instead of 0.02), and the icons of
  programs on a network drive.
- **If you go Back and press Delete at once,** Bex can ask although nothing is wrong, for example when you have just deleted
  something inside that folder yourself.
- **The preview asks before it loads a large file:** above 128 MB on this PC and on network drives, and in S3 above 8
  MB, or 64 MB for PowerPoint. "Preview anyway" shows it. PowerPoint files, texts and archives on this PC and on network
  drives have no such limit. A PDF on a network drive that Windows can't open asks above 64 MB already. On this PC a
  Word file counts without its pictures.
- **At the end of a log that grows,** the preview stays where you are and does not run along.
- **In S3, and on a server that does not report changes,** the preview does not notice that a file has changed. Press F5 or
  select it again. We read this in the code and did not try it.
- **A PowerPoint file whose pictures state a wrong size** shows grey boxes in their place.
- **Ctrl+Z does nothing while the preview pane has the keyboard,** except in a text that you edit there. Click into the list
  first.
- **If you press Delete twice,** Bex can say that there was a problem, although the file is in the Recycle Bin as it should
  be.
- **While Bex asks what to do because a drive is full,** the status bar still shows the free space from before the copy.
- **If you stop a copy or move right after it began,** the total in the message can be too small, for example "Stopped
  after 3 of 406 items" when there were 526. The number of finished items is right.
- **"This file is open in another program" stays in the preview** after that program has closed the file. Select another
  file and come back.
- **If the animations of Windows are switched on or off** while Bex is open, it notices only at its next start.
- **Bex sometimes closes by itself while it shows PDF files** on our test PCs, which imitate an Intel processor. A small
  test program showed that the imitation makes the mistake, so a real Intel PC should not have it. If you see it, turn
  the preview pane off with Alt+P and tell us.
- **If Bex is ended by force** (Task Manager, or the PC is switched off) while it copies, moves, extracts or compresses,
  unfinished items can stay behind: files whose names end in `.bex-partial`, hidden folders of that kind, and some empty
  files under their normal names. The next start of Bex on that PC, by the same person, removes them. For that it
  contacts the shares it was writing to, for up to 30 days if they do not answer. It only removes what it wrote down
  itself and nobody has changed since. When it is not sure, for example on a USB stick with FAT or exFAT, on a server
  whose clock is wrong, or when another program has the file open, the item stays. So do items that older versions left.
  You can delete those yourself once no Bex on any PC is copying into that folder. Your originals, and the files that
  were to be replaced, are not damaged; run the copy again and choose Replace.
  One rare kind can stay too: a copy of the right size with only zeros in it, if the file was saved in the last seconds
  before it was copied and the copy goes to a disk or server that keeps only rough dates (FAT, exFAT, some network
  storage). If a copy that was interrupted does not open, copy it again.
- **While an archive is being extracted,** leave the hidden folder whose name ends in `.bex-partial` alone. A new file
  that you save in there can be deleted if the extraction is cancelled or fails.
- **If a pinned folder is on a server that hangs,** the other pins of File Explorer may be missing in Bex too. F5 on
  Home asks again.
- **Deleting in a folder that only an administrator may change** offers "Continue as administrator". Look whether the
  files are really gone. On a drive whose Recycle Bin was never used it ends with an error, and the files stay.
- **In Storage, with a filter on,** deleting a folder on a network drive asks twice.
- **On a network drive or a FAT disk, Bex does not replace or delete a file that another program has open.** It says that
  the file is in use. If you choose "Skip", the file stays as it is, also after the other program closes it. "Try again"
  deletes it once it is closed. This also goes for a file with several names (hard links) that is open under any of them.
  A few programs hold a file in a way that can't be seen beforehand. Bex then deletes it, it goes when that program closes
  it, and Bex says so: "will be deleted when it is closed". So does an empty folder that somebody is looking at.
- **A folder on a network drive where you may add files but not change or delete them** (a hand-in folder) takes files of
  any size from Bex. Extracting or compressing an archive into such a folder still fails, there and on the PC's own
  disks, and leaves an unfinished item that you can't delete: do it in another folder and copy the result. New files and
  folders there keep their first name, and Undo can't take a copy back.
  If Bex is ended by force while it copies into such a folder, a few empty or unfinished files can stay there, because
  you may not delete in it. No complete file is lost, and the files you copied from are untouched.
  If such a folder on a server gives you even less (the right "Synchronize" is missing), files from 1 MB on are copied
  twice, and files that carry a mark of the web (downloads, mail attachments) are refused, by Windows' own copy command
  too.
- **The list of a large `.tar.gz`** (or `.tar.xz`, `.tar.bz2`, `.tar.zst`) in the preview pane can end early on a network
  drive: after 16 MB or one second, and after five seconds if the file itself has 16 MB or less. In S3 the limit is 16 MB
  or five seconds, also for a plain `.tar`. It then says "More than … files".
- **If somebody replaces an archive while a tab is inside it,** the new content shows when you come back to the tab or
  press F5, not at once. A text or table that you are looking at just then can show old and new lines together without
  saying so. Nothing on the disk is wrong.
- **Replacing thousands of small files on a network drive** is slow: 15,000 took more than a minute in our test. That was
  with an older version, and we have not measured it again.
- **Files cut in another program** turn pale in Bex a third of a second later than before. If that program hangs, they
  do not turn pale at all. Pasting works.
- **The open preview pane takes room and memory.** In a window of the first size, the list leaves out the "Type" column
  while the pane is open. Going through 380 documents with it took about 145 MB of memory in our test, and 73 MB without.
  Alt+P closes it.
- **Tables of many columns** in previews of Word, Markdown and RTF files can be wider than the pane. Numbers and dates
  stay whole, and you scroll sideways for the rest, with Shift and the wheel. A number at the edge that does not fit is
  shown as ####.
- **In a right-to-left table that is wider than the preview pane,** Shift with the wheel turned down does nothing. Turn
  the wheel up.
- **After a search,** "Open file location" for a file in the very folder you searched leaves no way Back to the results.
  Search again.
- **Win+E,** if you turned it on, can take one to four seconds while Bex copies thousands of small files.
- **"Open folders from other apps in Bex":** when a program shows several files at once, Bex selects only the first.
  If you delete `bex.exe` while the switch is on, "Show in folder" in other apps says "Application not found" and that
  app can hang for half a minute; start any copy of Bex, or run `bex.exe --restore-windows`. It was tried with Edge and
  with test programs, not with Chrome and not on Windows 10, where folders that you double-click on the desktop may
  open in Bex too.
  With 0.1.10 and older, a double-click on a folder in File Explorer could do something else while the switch was on, such as
  add the folder to VLC's playlist. Newer versions repair that when they start. If you had changed Windows' settings for
  that by hand, they stay as they are and the switch is off: turn it on again. While the switch is on, File Explorer's menu
  shows Bex's icon beside "Open", which opens File Explorer as before.
- **Groups** (new in 0.1.11): while you scroll, the header of a group moves out of view with its first rows. Groups by date
  are not made anew at midnight; press F5. A double-click on a header does nothing. Tried on a PC's own disk with up to
  100,000 files; not in S3 and not on a network drive.
- **Git Bash** (new in 0.1.11): when you close its tab while a program runs in it, the question does not name the program,
  and if your `.bashrc` sets `PROMPT_COMMAND` itself, the tab may close without a question (the second was read in the
  program, not tried). Tried with Git for Windows 2.56 in a virtual machine with an ARM processor.
- **A program that is installed while Bex is open** is missing under "New" until Bex is started again.
- **A folder in "Recent" that was deleted or renamed** stays there until you click it or remove it.
- **Dragging with the right mouse button** never shows the menu "Copy here / Move here". Inside Bex it opens the menu of
  the file, and files dragged that way from File Explorer onto a list in Bex are moved at once, without a question.
- **A file of your own called `bex.exe.old` or `bex-new.exe`** beside `bex.exe` is deleted at some point by a Bex that
  updates itself: those two names are its own. On a FAT disk and on some network shares there is a short moment during
  an update in which no `bex.exe` is there.
- **On a PC with an ARM processor,** where Windows translates `bex.exe`, Bex can end while it shows PDF pages (once in
  five walks through a folder of mixed files in one of our tests; 0.1.6 does it too). It comes from Windows' translation, so
  we expect none of it on an Intel or AMD PC.
- **The installer** always has a light window. On a PC with an ARM processor each run leaves a small folder
  `ns….tmp` with its own helper files in your temp folder.
- **A tab that you bring back with Ctrl+Shift+T** comes back as the last one, not in its old place.
- **An S3 service of several machines behind one address,** each with a certificate it made itself, stops Bex at every
  machine that it has not met, until you have trusted each one.
- **"Don't trust it" on one S3 location** does not stop another location that already remembers the same certificate.
  Press "Forget" there too: right-click it, "Properties".
- **A server that made its certificate itself** stops Bex each time it gets a new one. Ask IT, then trust the new one.
- **If only a part of the file in which Bex keeps the S3 locations is damaged,** Bex leaves that part out without a
  word. If none of the locations in it can be read, Bex says so.
- **If another program has the file with your tabs locked while Bex starts,** Bex opens without them and doesn't say so.
  The file stays as it is and your old tabs come back at the next start, but the tabs of that one run are not kept. If the
  file was damaged, Bex keeps it aside and saves your tabs as soon as the other program lets go; the same goes for the
  settings.
- **If you rename a folder that is open in another tab,** that tab keeps the old address and the old list, and files do not
  open from there. Go to the folder again under its new name.
- **A `.zst` file that was put together from several parts** shows only its first part in the preview, without saying so.
- **With more than 5,000 items selected, or with a folder among them,** the preview pane shows no total size. The status
  bar has the size of the files.
- **After you change "Refuse" in Settings back to another choice,** S3 tabs that show the page about it stay as they
  are. Press F5 there. We read this in the code and did not try it.
- **Terminal tabs on Windows 10** use an older console of Windows. From what we could imitate on Windows 11: a long
  line that you copy can sometimes still come out as two, or with the next line attached. Shift+Enter in PowerShell runs
  the command, and Ctrl+Backspace in Command Prompt deletes one character and not a word.
- **Hebrew text in the fields of a PDF form** can be drawn backwards.

## Not there yet

Bex is young. These parts do not exist yet:

- **The sizes of folders, and the views Small icons, List and Tiles.** The list has columns (Details) or icons
  with thumbnails, from 48 to 256 pixels: Ctrl and the mouse wheel changes between them, as does the View menu.
- **Video** in previews; animated pictures stand still. The old formats `.doc` and `.ppt`, and Office files
  with a password, have no preview.
- **Office files exactly as Office shows them.** Bex draws Word, Excel and PowerPoint files itself, without Office:
  close to the original, not exact. Charts in Excel files are not drawn, and Bex says so under the sheet. Old `.xls`
  files show plain numbers without their format, and right-to-left sheets are right in `.xlsx` files only.
- **RAR, CAB and ISO files** do not open in Bex; it hands them to Windows. New archives are always ZIP.
- **Pasting files from an open archive into another program.** Ctrl+C there and Ctrl+V in another folder in Bex works,
  and so does dragging them out.
- **Dragging files from S3 to other programs.** Use Download. An upload that loses the server for more than about a
  minute and a half starts again from the beginning.
- **A signature** on `bex.exe` and on the installer, so that Windows does not ask.
- **Experience on real hardware.** Earlier versions run on a few PCs, some of them with Windows 10. Version 0.1.12 itself
  was tried only in virtual machines with Windows 11, which have ARM processors and imitate an Intel one, with network
  drives only from such machines, and with S3 only on small test servers. Try it on copies before you trust it with the
  only version of something.

## For developers

Bex is written in Rust on [GPUI](https://github.com/zed-industries/gpui), the UI framework of the Zed editor.
Everything is built on a Mac and run in Windows virtual machines.

```
tools/build-win --release --x64     cross-build bex.exe and bex-cli.exe for Intel and AMD PCs
tools/build-win --release           the same for ARM64
tools/check                         format, lints for the Mac and for Windows, and the tests
cargo test -p bex-core              the tests of one crate
```

You need the toolchain from [rust-toolchain.toml](../rust-toolchain.toml), Homebrew's LLVM, and `cargo-xwin`, which
downloads Microsoft's libraries for Windows the first time. `tools/build-win` ends by printing the folder with the
finished programs. It refuses to start with less than 20 GB free on the disk. GPUI is pinned to one commit in
[Cargo.toml](../Cargo.toml). Its Windows shaders are in [third_party/gpui-shaders](../third_party/gpui-shaders) already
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

- [docs/architecture.md](architecture.md): speed targets, who owns what, threads, and how to build and check
- [docs/building-on-the-foundation.md](building-on-the-foundation.md): how to add a tab, a command or a pane
- [docs/design/ux-spec.md](design/ux-spec.md) and [docs/design/design-language.md](design/design-language.md):
  behaviour and look, with [mockups](design/mockups)
- [docs/research](research): what was tried and measured before each decision
- [docs/testing/vm.md](testing/vm.md): how to run Bex in the test machines
- [CLAUDE.md](../CLAUDE.md): the rules of the project, for people and for coding agents

## Credits

- [GPUI](https://github.com/zed-industries/gpui) (Apache-2.0) draws the window. Its compiled shaders are included.
- [gpui-component](https://github.com/longbridge/gpui-kit) (Apache-2.0) was a source of ideas for the controls.
- [hayro](../third_party/hayro.md) by Laurenz Stampfl (Apache-2.0 or MIT) draws PDF pages. Bex includes a changed copy,
  with the substitute fonts from PDFium.
- [schannel](../third_party/schannel/README.md) (MIT) connects to S3 servers with Windows' own TLS. Bex includes a copy
  changed so that Windows does not go online to check a certificate.
- `alacritty_terminal` (Apache-2.0) is the emulator behind the terminal tab.
- The outlines of PowerPoint's shapes come from Apache POI (Apache-2.0).
- [rustyfiles](research/rustyfiles-comparison.md) (MIT) was the source of several findings about Windows.

Everything that is in `bex.exe`, with its licence and notices, is in
[third-party-notices.txt](../crates/bex-app/resources/third-party-notices.txt), which `tools/notices` writes. In Bex it is
under Settings, About, "Open-source licences".

---

Created in [T3 Code](https://t3.codes).
