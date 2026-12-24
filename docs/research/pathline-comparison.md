# Bex and Pathline compared

> Written on 24 December 2026, when Bex was foundation code and prototypes. Pathline is GPL-3.0: this document carries
> ideas and measurements only, and none of its code or text may be copied into Bex. Section 4 is the list of ideas to
> take over; the wave that builds each feature picks up its items from there.

## 1. The verdict

**Today Pathline is better, because it works and Bex can't be used yet.** As a design for what you asked for, Bex is better. It will probably also be faster, but that is a prediction.

**Is Bex more performant?** Probably, for start-up, memory, idle CPU and very large local folders. Bex loads no .NET or WinUI, and its test windows and engines are light. No finished Bex has been timed, so the size of the gap is unknown. Part of every gap we measured comes from our VM translating Pathline's x64 code.

**Is Bex's design better?** For your list, yes. Pathline has no storage map, terminal tab or side tabs, and its S3 support is a transfer form.

**Where is Pathline better, not just further along?**
- Slow network shares.
- SFTP, FTP and FTPS servers that open as folders. Bex has no plan for these.
- Word and PowerPoint previews close to the real layout, on PCs without Office.
- Thumbnails and Office conversion kept out of the main program.
- What Windows' own controls give for free: text input, menus, screen reader support and smooth scrolling.

**File Explorer is the harder rival.** It showed 100,000 files in about 0.2 s in our VM, well ahead of Pathline. Bex has to beat that, not only Pathline.

**If you need a file manager this week, use Pathline Build 35, with three cautions.**
- Files copied one by one lose their modified date. We saw this on disk.
- "Replace" deletes the old item first. For a folder, that means everything inside it, where Explorer would merge.
- The answer you give for the first conflict is applied to all of them.

The last two were read in the newer 43.1 source, not tested, and are not confirmed for Build 35.

**Is Bex worth continuing?** Yes, if you want those tabs in one app that feels like Explorer. No, if you mainly need previews and network access soon. Time the first Bex window that shows a real folder against Explorer and Pathline on a normal PC. If it doesn't clearly beat Explorer, the speed argument is gone and only the features remain.

## 2. Area by area

"Better design" compares plans and ignores that Bex doesn't exist yet. For features Pathline already has, Pathline leads today. Statements about Pathline marked *seen* come from Build 35 in our VM. Those marked *source* come from reading version 43.1, whose code may differ from Build 35.

| Area | Works in Pathline today? | Better design | How sure that the design is better |
| --- | --- | --- | --- |
| Start-up, memory, idle | Yes | Bex | High on direction, size unknown |
| Large local folders | Yes | Bex | Medium to high |
| Scrolling | Yes | Pathline on feel, cost unproven | Medium |
| Network shares | Yes | Pathline | High, speed unknown |
| File operations | Yes | Bex locally, Pathline for network copies | High |
| Archives | Yes | Bex for browsing | Medium |
| PDF and HTML previews | Yes, HTML as text | Bex | Medium |
| Office previews | Yes | Pathline | High without Office on the PC |
| S3 | A form only | Bex | High |
| SFTP, FTP, FTPS | Yes | Pathline | High |
| Terminal tab, storage map, side tabs | No | Bex | High |
| Explorer familiarity | Partly | Bex | Medium |
| Search | Yes | Split | Medium |
| Accessibility and input | Yes | Pathline | High |
| Deployment | Yes | Bex on size, Pathline on readiness | High |

Bex works today in none of these areas.

### Start-up, idle and memory
- **Pathline:** it loads .NET and WinUI and builds every view before the first window (*source*). It was using CPU while idle, even when its window was not in front (*seen*). Two suspects are an endless animation on the hidden settings page (`Views/SettingsModeView.xaml:416`, started at `SettingsModeView.xaml.cs:90`) and a drive check every 5 seconds (`MainWindow.xaml.cs:788`). Neither is proven, and the animation sits in a hidden panel. It could be one bug its author can fix.
- **Bex:** one native program that should do nothing when idle (architecture.md sections 1 and 7). Its own specification breaks that with a free-space refresh every 30 seconds (ux-spec.md section 8).
- **Ahead:** Bex, likely.
- **Bex's start-up target is in serious doubt.** Seen from outside, bare test windows took 182 to 336 ms against a target of 150 ms. Timed inside the app, an older version took 80 to 147 ms, with outliers of 275 and 848 ms and a first launch of 5 s. The target needs a stated end point.
- **Pathline has the same problem.** Its authors aim for under 200 ms warm and 150 MB, and say they don't claim to have reached that.

### Listing folders
- **Pathline:** on a first visit it reads a local folder completely, makes one object per file, sorts, and only then shows it. It also opens each local subfolder to decide whether to draw an arrow (`Helpers/FolderListing.cs:58-64`). A faster method with early rows exists, but it is used only for network paths (`ViewModels/FolderViewModel.Network.cs:43`). The author could extend it without a redesign.
- **Bex:** early rows and compact storage for every location (architecture.md section 4). The engine already runs on real folders, without a window.
- **Ahead:** Bex on very large folders. 100,000 files is also Pathline's worst case, because its memory of visited folders stops at 75,000 items.
- **Ordinary folders are a different story.** In four of eight, translated Pathline was within about 50 ms of Explorer or faster. In the other four it was 80 to 510 ms slower.

### Scrolling
- Pathline looked the smoothest. It used more CPU because it drew at least twice as many frames. By my calculation, each frame cost about the same as in Explorer.
- Bex would move in steps, as Explorer does (design-language.md section 10). Smooth scrolling could be added (research/gpui.md).
- The bare test list was cheaper per frame, but it had no icons or real data.
- **Ahead:** Pathline on feel. Cost is not proven.

### Network shares
- **Pathline** (*source*): one switch, on by default, reduces reads on shares. Going back within about 45 seconds shows the remembered rows and rechecks them, if the folder is sorted by name and unfiltered (`Services/FolderContentCache.cs:35`). After that it reads the folder again.
- **Bex:** locations carry a "remote" flag, and previews and folder sizes have their own network rules. There is no single policy, no user setting and no remembered lists. The rule for dead servers is in research/windows-shell.md section 11 and has not reached architecture.md.
- **Ahead:** Pathline. Neither has been measured on a real remote share. Pathline's authors used an NFS folder on the same machine, while most company servers use SMB.

### SFTP, FTP and FTPS
- **Pathline:** saved connections open as folders, with SSH keys (`Services/SftpProvider.cs`, `FtpProvider.cs`). I read this and did not run it.
- **Bex:** no document mentions them.
- **Ahead:** Pathline.

### File operations
- **Bex's design is safer for local work:**
  - Replace writes the new file first and swaps it in afterwards (research/engines.md section 5).
  - Each conflict gets its own choice, and folders merge (ux-spec.md section 13).
  - Windows' own copy call should keep dates. Bex's documents mark that as untested, so test it early.
- **Pathline has real faults here:**
  - Single files, and files over 1 MiB inside folders, get the date of copying. The loss was *seen* with five single files. Nothing in the 43.1 source sets file dates.
  - Replace deletes first, for copies and moves (`Services/FileOperations/CopyFileOperation.cs:120-122, 192-194`; `MoveFileOperation.cs:123-125, 203-205`; *source*).
  - Once more than 50 steps are kept (the default), Undo reverses an earlier operation instead of the latest (`Services/FileOperations/FileOperationHistory.cs:68-73`; *source*). It is a small fix.
- **Pathline is ahead on interrupted network copies.** It copies to a temporary name, tries three times with about 1.5 s of added pauses, and continues from the checked part (`Helpers/ResumeCopy.cs`). A share that is gone for minutes still fails. Its authors list this as needing work.
- **Bex promises "Resume"** (ux-spec.md section 13), but nothing says how it works inside one large file.
- **Locked files:** Pathline's File Locksmith is well designed but not proven. It arrived after Build 35 and found no owners under Wine, which doesn't support the call it needs. Bex has only the message text and one untested line.
- **About equal:** neither sends files on USB sticks to a Recycle Bin.

### Archives
- **Pathline:** it extracts many formats, including RAR and CAB, but browses inside ZIP only (`Services/ArchiveReaderService.cs`). When it can't read a file while creating a zip, the archive can still get an empty or cut-short entry, and the operation reports success (`Services/FileOperations/CompressOperation.cs:85-125`; *source*).
- **Bex:** it plans to browse and extract zip, 7z and tar, with parallel zip extraction. The documents disagree about RAR, CAB and ISO in version 1.
- **Ahead:** Bex for browsing, Pathline for formats.
- **"Five times faster than Explorer" is in real doubt.** The fast result is from a Mac. On Windows, creating 100,000 small files took 48 s, probably because of antivirus. At that rate the same 5,003-file zip would need about 2.4 s instead of 0.24 s (my arithmetic).

### Previews
- **PDF:** in a fresh process Bex's engine is much faster than the Windows engine Pathline uses. Once loaded, the gap shrinks to tens of milliseconds. Bex's engine dropped Japanese text in 2 of 24 files, and the plan is to fall back to Windows' engine.
- **Word and PowerPoint:** Pathline shows a rough look, then LibreOffice's version of the layout, which can differ from Office. Bex plans a faster, simpler renderer, plus an exact preview only where Office is installed (research/preview.md section 5.1). Neither part exists.
- **HTML:** Bex plans the real page. Pathline shows formatted text without layout, images or scripts.
- **Pictures:** not proven either way. Pathline showed only file details for HEIC. Bex needs a Store codec for HEIC.
- **Audio and video:** Pathline has playback code. Bex postpones playback.
- **Quick Look:** Space did nothing in Build 35. It is on by default in the 43.1 source. Bex plans it for version 1.
- **Data files:** Pathline can also show headers of research files such as Parquet. Bex has no plan for those.

### S3
- **Pathline:** you type the keys each session, list 200 names at a time and move one file. Plain `http` works only on the same machine (`Helpers/ObjectStore.cs`), which rules out some on-prem servers.
- **Bex:** saved locations as tabs, keys in Windows Credential Manager, and support for company certificates and proxies (research/terminal-s3.md part B). It has not been tried on AWS, Ceph, NetApp or Dell.
- **Ahead:** Bex. Pathline asks the server to refuse overwrites, which works only where the server supports it.

### Terminal, storage map, tabs
- **Terminal:** Pathline opens Windows Terminal and rules out a built-in one by policy. Bex plans a tab, but it has never been drawn on Windows.
- **Storage map:** Pathline has none, and its folder sizes stop eight levels down (`Services/FolderSizeService.cs:18, 110`). Bex's scan was measured only with files already in memory.
- **Tabs:** Bex plans side tabs of four kinds. Pathline has tear-off windows, split view and column view, all "later" in Bex.

### File Explorer familiarity
- By default Pathline's Ctrl+D duplicates and Ctrl+1 to 4 change the view. Both can be changed. Backspace always goes up in Details view.
- Bex follows Explorer's keys (ux-spec.md section 2) and uses Windows' icons. I found no plan for changing shortcuts.
- Pathline rough edges *seen*: the sort arrow showed Size while rows were in name order, and after Enter in the address bar the keyboard was not on the file list.

### Search and everyday tools
- **Search:** Pathline has filters, wildcards and text search inside PDF and Office files. It ignores subfolders by default and just says "No results found". Bex includes subfolders but searches names only in version 1.
- **Only in Pathline:** pattern rename with preview, a basket for collecting files, colour tags, an action log, Git status and ten languages. Bex's version 1 is in English.
- **In both plans:** command palette, row height, light and dark themes, spreadsheets, Markdown and coloured code.

### Accessibility and input
- **Pathline:** Microsoft's controls bring text editing, input methods, menus and screen reader support. The app names few of its own controls.
- **Bex:** all written by hand. Menus stay inside the window and scroll if too tall. No way was found to announce events to a screen reader (ux-spec.md section 21). GPUI also slows down once a screen reader connects.
- **Hebrew:** Pathline makes it a priority but marks some behaviour uncertain. Bex covers it in previews, the terminal and zip names. I found nothing about Hebrew in the file list or text fields.
- **Ahead:** Pathline.

### Testing and deployment
- **Testing:** Pathline has 965 test methods and careful benchmarks. Recent runs are focused subsets on Linux, so that number overstates current proof. Newer builds may also start slower than Build 35, which the authors list as an open risk.
- **Deployment:** Pathline Build 35 is a 337 MB ZIP or 222 MB installer, 923 MB unpacked, of which 571 MB is LibreOffice. It works offline, is unsigned and is x64 only. Settings and logs go to several folders under `%LOCALAPPDATA%`.
- **Bex** is one file per processor type, 12 MB for ARM64 and 16 MB for x64 today, and will grow. There is no signing, installer or update plan.
- **WebView2:** both use it. Without it Bex loses HTML previews, and Pathline loses its introduction screen.
- **Licence:** Pathline is GPL-3.0. You can use it at work, but its code can't go into Bex.

## 3. Performance

**Kinds of number**

| Kind | Meaning |
| --- | --- |
| VM, translated | Pathline Build 35 in our Windows 11 ARM64 VM (4 cores, 6 GB), as an x64 program. Slower than on a normal PC by an unknown amount |
| VM | Native program in the same VM |
| VM, prototype | A test window or separate engine, not Bex. "Research VM" had 8 cores and 16 GB |
| Mac, prototype | A test on a Mac, not Windows |
| Authors, Windows | Pathline's authors, Build 35, GitHub-hosted Windows Server 2022, 10,000 items in an NFS folder on the same machine |
| Authors, Linux | Pathline's authors, components only |
| Target / Estimate | A goal / expected or calculated. Neither is a result |

Don't divide a Pathline number by a Bex number. Machines, end points and amounts of work differ.

| What | Who | Value | Kind |
| --- | --- | --- | --- |
| **Start-up** | | | |
| To a window with rows | Pathline | 1.66 s median, 1.55 to 2.05 (8 runs) | VM, translated |
| File cache cleared | Pathline | 2.62 to 2.91 s (3 runs) | VM, translated |
| Very first launch | Pathline | 9.63 s (1 run) | VM, translated |
| To first responsive window | Pathline | 777 to 1,064 ms, medians of four jobs | Authors, Windows |
| New window, first pixels | Explorer | 638 to 728 ms (4 runs) | VM |
| Empty window | GPUI test window | 182, 186, 229 ms; first run 715 ms | VM, prototype |
| 100,000 invented rows | GPUI test window | 236 to 336 ms (5 runs) | VM, prototype |
| Timed inside the app, older GPUI | GPUI test window | 80 to 147 ms, outliers 275 and 848 ms; first launch ever 5 s | VM, prototype |
| First frame with rows | Bex | 150 ms | Target |
| **Idle, CPU time over 20 s** | | | |
| Window in front | Pathline / Explorer | 1.7 to 2.3 s / 0.33 to 0.41 s | VM, translated / VM |
| Window not in front | Pathline / Explorer | 1.36 to 1.59 s / 0 to 0.03 s | VM, translated / VM |
| Empty window / list | GPUI test window | 0.03 s / 0.05 to 0.14 s; an earlier run recorded 0 | VM, prototype |
| Window visible | Bex | 0% | Target |
| **Memory, working set** | | | |
| After start | Pathline | 179 to 181 MiB | Authors, Windows |
| After start | Pathline | 240 to 268 MB, plus 43 MB in a helper | VM, translated |
| After start | Explorer | 163 to 171 MB | VM |
| Empty window | GPUI test window | 38 to 39 MB | VM, prototype |
| 100,000 files open | Pathline / Explorer | 363 MB / 217 MB | VM, translated / VM |
| After 15 previews | Pathline | 358 MB, plus 89 MB in a helper | VM, translated |
| One HTML preview adds | WebView2 | 83 MB private | VM, prototype (research VM) |
| 1,000 / 100,000 items | Bex | 60 MB / 120 MB, previews not mentioned | Target |
| **100,000 local files** | | | |
| First rows, repeated | Pathline | 655 to 1,827 ms, complete at the same moment | VM, translated |
| First rows / complete count | Explorer | 209 to 226 ms / 341 to 400 ms | VM |
| Window frozen meanwhile | Pathline / Explorer | 107 to 512 ms / 26 to 39 ms | VM, translated / VM |
| Listed and sorted, nothing drawn | Bex engine | 47 to 133 ms | VM, prototype |
| First rows / complete | Bex | 50 ms / 300 ms | Target |
| **Smaller folders, first rows** | | | |
| 10,000 folders, first visit | Pathline / Explorer | 581 and 894 ms / 420 ms | VM, translated / VM |
| 10,000 folders, return visit | Pathline / Explorer | 206 and 299 ms / 161 and 178 ms | VM, translated / VM |
| Downloads | Pathline / Explorer | 463 / 430 ms | One pass each |
| Documents | Pathline / Explorer | 222 / 140 ms | One pass each |
| Projects | Pathline / Explorer | 119 / 104 ms | One pass each |
| Wallpapers | Pathline / Explorer | 202 / 253 ms | One pass each |
| Two photo folders | Pathline / Explorer | 602 / 204 ms and 213 / 193 ms | One pass each |
| Second Downloads folder | Pathline / Explorer | 408 / 147 ms | One pass each |
| System32 | Pathline / Explorer | 635 / 127 ms | One pass each |
| **Network folder, 10,000 items (NFS, same machine)** | | | |
| First row, job that included Explorer | Pathline / Explorer | 451 ms / 836 ms | Authors, Windows |
| First row, three other jobs | Pathline | 273 to 317 ms | Authors, Windows |
| Going back | Pathline / Explorer | 231 ms / 488 ms | Authors, Windows |
| Complete list | Pathline | 310 to 1,359 ms, medians of four jobs | Authors, Windows |
| **100,000 files over SMB, same machine, nothing drawn** | Bex's call | 103 to 137 ms | VM, prototype (research VM) |
| **Scrolling 100,000 rows** | | | |
| CPU, share of one core | Pathline / Explorer | 53 to 64% / 27 to 30% | VM, translated / VM |
| Frames per second | Pathline / Explorer | at least 58 / 30 | VM, translated / VM |
| CPU, no icons or real data | GPUI test window | 9 to 14% at about 30 frames | VM, prototype |
| Work per frame | Bex | Under 4 ms | Target |
| **Click to visible selection** | Pathline / Explorer | 15.0 / 16.0 ms | Authors, Windows |
| **Copying** | | | |
| 100 tiny files, version 43.1 | Pathline | 29 ms (Build 35: 79 ms) | Authors, Linux |
| 1,000 files of 20 KB, Bex's planned call | Test program | 190 to 510 ms; extra threads made no clear difference | VM, prototype (research VM) |
| Same, Explorer's copy engine, which Pathline doesn't use | Test program | 1,229 ms | VM, prototype (research VM) |
| **Zip, 593 MB in 5,003 files** | Bex engine / 7-Zip | 0.24 s / 1.35 s | Mac, prototype |
| **Previews** | | | |
| PDF, click to picture | Pathline | 191 to 331 ms (3 files) | VM, translated |
| PDF first page, fresh process | Bex's engine / Windows' engine | 1 to 16 / 48 to 1,587 ms | VM, prototype (research VM) |
| PDF page again, engine loaded | Bex's engine / Windows' engine | 5 to 7 / 20 to 54 ms | VM, prototype (research VM) |
| 48-megapixel photo, click to picture | Pathline | 312 ms | VM, translated |
| 48-megapixel photo, decoding only | Bex's method | 86 ms | VM, prototype (research VM) |
| PowerPoint, rough / full layout / again | Pathline | about 0.2 s / 1.8 to 8.2 s / 0.28 s | VM, translated |
| PowerPoint first slide | Bex | 20 to 40 ms | Estimate |
| HTML as text, click to final change | Pathline | 1,215 ms (1 run) | VM, translated |
| HTML, first ever / new process / reopened / warm | WebView2 | 386 to 559 / 218 to 284 / 60 to 715 / 5 to 13 ms. Bex adds a planned 250 ms wait unless it is warm | VM, prototype (research VM) |
| **Search by name, 10,000 network items** | Pathline / Explorer | 61.5 ms / 1,928 ms (2 runs each) | Authors, Windows |
| **Filter 100,000 names** | Bex engine | 0.05 to 1.6 ms | Mac, prototype |
| **Switching tab** | Pathline | 190 ms (1 run) | VM, translated |
| **Scan 546,000 files, in memory** | Bex engine | 0.73 s | VM, prototype (research VM) |

**What the table supports**
- Bex's foundation is light. Pathline needed 0.8 to 1.1 s on x64 before showing any rows, so Bex could add a good deal of work and still start sooner. That is an inference.
- Pathline beats Explorer on network folders in its authors' tests. It loses to Explorer on very large local folders in our VM, where translation counts against it.
- The search row doesn't show a faster search engine. Pathline filtered a list already in memory. Explorer ran its own search, probably including subfolders.

**What it doesn't support:** any ratio between Bex and Pathline, or any claim about real remote shares, zip on Windows, or complete previews in Bex.

## 4. What Bex should take from Pathline

These are ideas only. No Pathline code can be used.

1. Measure from click to visible row beside Explorer, on an ordinary PC, and define where start-up ends.
2. Network copies that continue after a dropped connection.
3. One rule for remote folders, with a user setting.
4. Remembered lists for shares, kept longer than Pathline's 45 seconds.
5. An early decision on SFTP, FTP and FTPS.
6. A helper process for thumbnails and picture decoding.
7. Early tests for dates, Replace and folder merging.
8. Rough look first, exact look second for Office files, with the result remembered.
9. The whole locked-file path, tested on real Windows.
10. Split view earlier than "later".
11. A deliberate decision on smooth scrolling.
12. Pasting Outlook attachments and remote desktop files in version 1.
13. S3 uploads where the server refuses overwrites.
14. Changeable shortcuts, folder nicknames, Unix-style path copying and a count of skipped folders.

## 5. Where Bex is weaker or riskier

- **Almost everything is unbuilt.** On 24 December the main development branch held only empty crates. Two unmerged lines of work held about 29,000 lines: the core model, disk listing, settings, controls and window frame. Icons, thumbnails, clipboard, drag and drop, Recycle Bin, copying and change watching still answer "unsupported". Archives, S3, terminal and storage had no product code, and previews had only their interface.
- **What must exist before you can use it:** a real file list, icons, copying, clipboard and Recycle Bin. Then come previews, S3, terminal and storage (architecture.md section 11).
- **A hand-built interface on a young framework.** Text fields, menus, scrollbars, drag and drop and screen reader labels are Bex's to write. GPUI is pinned to an unreleased version.
- **Windows codecs and thumbnail handlers share Bex's process.** A crash there closes every tab and terminal. Web pages and shells run separately.
- **Remote desktop.** GPUI gives up after five failed recoveries of a lost graphics device (research/gpui.md). Remote sessions can cause such losses, and this is untested.
- **The Office renderer is the biggest unwritten piece.**
- **The documents disagree, or leave gaps:**
  - No timers when idle, against a 30-second free-space refresh.
  - Which calls give up after 1 second.
  - Which archive formats are in version 1.
  - Folder sizes on by default or off.
  - Undo until Bex closes, or kept on disk.
  - Video playback in Quick Look now or later.
  - "Check for updates" with no plan behind it.
  - "Ten times faster as administrator". Research measured about twice. The specification does say to measure it before shipping.

## 6. What we do not know, and how to find out

| Question | How to answer it |
| --- | --- |
| How large is the speed gap on a normal PC? | Run Pathline Build 35, Explorer and Bex on one Intel or AMD PC |
| Is finished Bex as fast as its parts? | Time the first build with a real file list, then every release |
| Do the faults read in 43.1 exist in Build 35? | Try Replace, several conflicts, undo after 50 steps and a locked file in a zip |
| Who is faster on real shares? | Use a real SMB server with added delay, then disconnect it during a listing and a copy |
| Is Bex's zip and small-file copying fast on Windows? | Test against Explorer and 7-Zip with antivirus on |
| How good must Office previews be? | Compare both on 20 to 30 of your own documents |
| What happens on a cold disk? | Measure after a restart on real hardware |
| Does S3 work with your servers? | Run the Bex test client against your storage system |
| Do remote desktop, Hebrew, high scaling and Narrator work? | Try each by hand early |

**Your answers that would change priorities:** which processor your PC has, how often you use slow shares or SFTP, whether Office previews must match the real layout, whether you need RAR, and whether you want two panes side by side.

## 7. How this version was checked

- I rechecked the main disputed points in Pathline's source and Bex's documents. The timings come from the VM test report and were not repeated.
- One challenge listed command palette, themes and row height as missing from Bex. They are planned (ux-spec.md sections 6, 9 and 18), so I left that out.
- One challenge gave Explorer's time for the second Downloads folder as 183 ms. The test report says 147 ms, which is used here.
- Build 35's source is not in the clone, so faults found by reading apply to 43.1.