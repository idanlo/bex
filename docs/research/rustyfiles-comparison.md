# Bex compared with rustyfiles

24 December 2026. State of Bex at about 02:50. We ran the rustyfiles release 1.3.3. The source we read is one step newer: 1.3.4-beta.2, commit 6acc4c1.

**How claims are marked**

- **[seen]**: it ran in one of our Windows 11 test machines, or I looked at the picture. Logs come from the test lab and from Bex's engineers.
- **[read]**: found in source code or documents, not seen running.
- **[inferred]**: a conclusion nobody has tested.

**One warning first.** The lab that tested rustyfiles was stopped before it finished. Its logs and pictures cover starting, opening folders, memory, idle, scrolling, copying, recycling and Quick Look. They do not cover network drives, zip extraction, Office, vertical tabs, the Explorer theme, the storage map or S3.

## 1. Verdict

**Better or worse?** Today rustyfiles is better, because it works. Bex cannot show a folder yet [seen]. On paper Bex fits your list better. Most of what makes it better is not on screen.

**What rustyfiles lacks for you**

- A terminal tab [read].
- S3 without a separate add-on, which it downloads from the internet [read].
- Real Word and PowerPoint pages in its Quick Look popup. It shows text only [seen]. Its side pane can use Office's own preview, the same one File Explorer uses [read].

**Faster or slower?** Unknown for Bex as a whole. rustyfiles is really fast, and most of its claims held up in direction [seen]. Do not expect Bex to feel faster in local folders [inferred].

**What do you get today?**

- From rustyfiles: a complete, fast file explorer.
- From Bex: a window with tabs, an address bar and a menu bar that look close to Explorer, with the text "The file list goes here" in the middle [seen]. Behind it are tested engines. The screens for files, previews, storage, S3 and file operations were being written and not yet committed at 02:48. A first Terminal tab was committed at 02:48 [read].

## 2. Area by area

"By design" means it exists on paper or in an engine without a screen. You cannot use it today.

| Area | rustyfiles today | Bex | Ahead today | Ahead if the plan works | Basis |
| --- | --- | --- | --- | --- | --- |
| Usable now | Yes | No | rustyfiles | - | seen |
| Open a new window | Settled in 0.4 s, Explorer 3 s (100,000 files) | Empty window only | rustyfiles | Close | seen |
| Large folders | First rows 0.14 s, Explorer 0.37 s | Engine 47-133 ms without drawing | rustyfiles | Close | seen |
| Memory | 110-123 MB for a small folder | Empty window 44-49 MB, target 60 MB | rustyfiles | Bex | seen |
| Idle | Very low when unfocused; stays running after closing | Empty window: 0 ms; nothing stays | - | Bex | seen |
| Scrolling | Smooth with the wheel | No list yet | rustyfiles | Close | seen |
| Explorer look | Similar; Explorer theme is an option | Explorer's layout is the specification | rustyfiles | Bex | seen / read |
| Explorer keys | Several differ; can be changed | All as in Explorer | rustyfiles | Bex | read |
| Sort order | Differs for leading zeros and hyphens | Same as Windows | - | Bex | seen |
| Pinned locations | Yes | In the shell, with sample entries | rustyfiles | Level | seen |
| Tabs on top or vertical | Both | Both | rustyfiles | Level | partly seen |
| Terminal tab | No | Engine done, tab just written | - | Bex | read |
| S3 tab | With a downloaded add-on | Engine only, one serious fault | rustyfiles, if the add-on is allowed | Bex | read / seen |
| Storage map tab | Yes | Engine scans C: in about 1 s | rustyfiles | Level | read / seen |
| PDF | Real pages in pane and popup | First page in 2-20 ms in the engine | rustyfiles | Bex | seen |
| PowerPoint, popup | Text outline | Real slides, first in 10-26 ms | - | Bex | seen |
| Word, popup | Text and tables, no pages | Quick view, then exact pages | - | Bex | seen / read |
| Word and PowerPoint, side pane | Can host Office's own preview | Exact pages planned, not proven | rustyfiles, untested | Open | read |
| HTML | Cleaned text or source | Real page, not written | - | Bex | seen / read |
| Quick Look with a held key | Keeps up | Shows almost nothing until you stop | rustyfiles | Level | seen |
| Copying small files | Level with robocopy | 1.4 times slower than robocopy | rustyfiles | Close | seen |
| Recycling | 0.21-0.26 s, Explorer 1.6-3.8 s | Windows' own delete | rustyfiles, local drives | Level, if borrowed | seen |
| Zip extraction | Not tried by us | About 3 to 4.5 times faster than Explorer | Unknown | Unknown | seen (Bex) |
| Network drives | Dead-server check; no retry | Retry written; no dead-server check | Open | Open | read |
| Two panes, SFTP | Yes | Later, as agreed | rustyfiles | rustyfiles | read |
| One offline program | Folder with several programs | One exe | rustyfiles | Bex | read |
| Hebrew names | Has code for it | Rename field supports it since tonight | Open | Open | read |
| Tests and real users | About 7,650 tests, many users | No users | rustyfiles | rustyfiles | read |

**Notes**

- **Keys that differ in rustyfiles** [read]: F3 does nothing, F4 edits, F6 changes panes, Ctrl+Enter opens the popup, Shift+Enter is unused, and Ctrl+Shift+1 to 6 choose other views. A double-click on empty space goes up; that can be switched off.
- **Office in the side pane.** rustyfiles hosts the same Windows component as Explorer's pane [read]. So expect the same pages at a similar speed [inferred]. You already find Explorer's previews slow.
- **Bex and Office.** No program code drives Office yet. A check script for a work PC exists and has never been run with Office [read].
- **S3 in rustyfiles.** The add-on opens cloud folders in tabs. It reads a folder in one reply of at most 32 MB, so a very large folder can fail and rows do not arrive bit by bit [read]. An installed add-on is a plain folder, so copying it to an offline PC may work [inferred].
- **S3 in Bex.** The review found that a refused upload can be reported as a success. Two different files of the same size, sent to one new name, both "succeeded" and one was gone, 5 of 5 times [seen]. A move would then delete the source. A fix was being written at 02:45.
- **Sort order.** In the same folder rustyfiles starts with `-dash`. Explorer starts with `_underscore` and puts `-dash` after `Chapter 11`. The names `2026-1-9` and `2026-01-10` stand the other way round [seen].

## 3. Performance

### 3.1 Measured

Windows 11 on ARM in a virtual machine with 4 cores and 6 GB, on a busy Mac. rustyfiles ran as a native ARM program with default settings. Times were taken from outside by watching the screen. Medians, with the range in brackets. All [seen].

| Test | rustyfiles | File Explorer | Bex |
| --- | --- | --- | --- |
| New window, 100,000 files, first rows | 229 ms (201-497) | about 2,020 ms (979-2,524) | - |
| Same, settled | 395 ms (379-1,604) | about 3,010 ms (1,786-3,539) | - |
| New window, small folder, first picture | 269 ms (180-315) | 807 ms (677-2,285) | Empty window: 561 ms (181-1,270) |
| Same, settled | 431 ms (423-1,950) | 1,648 ms (1,466-3,860) | Empty window: 865 ms (418-1,509) |
| Enter 100,000 files, first rows | 138 ms (92-381) | 365 ms (241-528) | Engine: first files after 0.5-4 ms |
| Same, settled | 553 ms (299-847) | 846 ms (778-1,208) | Engine: 47-133 ms in most runs |
| Processor time for that | 329-844 ms | 1,391-1,969 ms | - |
| Enter Downloads, settled | 67 ms (55-223) | 367 ms (285-507) | - |
| Enter System32, settled | 129 ms (88-785) | 296 ms (186-331) | - |
| Memory, small folder | 110-123 MB | - | Empty window: 44-49 MB |
| Memory, 100,000 files | 121-157 MB | 163-200 MB per window | - |
| Memory after 17 previews | 267 MB in three processes | - | - |
| Idle for 20 s, in front | 156-312 ms | about 380 ms | Empty window: 31 ms |
| Idle for 20 s, not in front | 16-31 ms | 0-31 ms | Empty window: 0 ms |
| Window closed, 20 s | 94 ms, two processes stay | - | Nothing stays |
| Scrolling with the wheel | at least 58-59 pictures/s, 28-32% of a core | 30/s, 30-34% | - |
| Down key held in the list | about 30/s | about 30/s | - |
| Copy 10,000 files of 4 KB | 2.7 s (2.1-4.4) | 14.7 s (12.7-17.3) | See below. robocopy: 3.0 s |
| Recycle 20 folders with 20,000 files, gone from screen | 0.23 s (0.21-0.26) | 2.2 s (1.6-3.8) | - |
| Quick Look, most file types | 334-481 ms | - | - |

**How to read this**

- **Memory** is the working set of all processes of the program. rustyfiles used about a quarter less than an Explorer window. Counting only memory that is not shared: rustyfiles 33-43 MB with 100,000 files, Explorer windows 36-63 MB, Bex's empty window 6 MB.
- **First visits are different.** In five runs, one was the first visit and four were returns. On the first visit rustyfiles showed rows sooner in three of four folders. With 100,000 files Explorer was sooner (280 against 381 ms). rustyfiles finished drawing much later in System32 (785 against 331 ms) and in a folder with 10,000 subfolders (1,137 against 229 ms). Its folder icons look inside each folder. These are single runs.
- **Bex's start.** The median was twice as slow as rustyfiles, with nothing in the window. The best runs were equal (181 and 180 ms). It was an early placeholder build, and its slow runs came right after Explorer's slowest runs, so noise explains part of it. It is still Bex's weakest measured point.
- **Scrolling.** Our script turned the wheel 30 steps a second. Explorer probably drew one picture per step. rustyfiles smooths each step.
- **Recycling** means 20 quick renames here. Thousands of single files were not tested. On network drives rustyfiles uses Windows' own delete [read].

**Bex's engines, measured by its engineers** [seen]

| Piece | Result |
| --- | --- |
| PDF first page | 2-20 ms. Windows' own PDF code, which rustyfiles' popup uses, took 56-425 ms on the same files |
| Slides | A deck opens in 2-4 ms, the first slide takes 10-26 ms |
| Copy 10,000 small files (80 MB) | 3.3 s. robocopy 2.4 s, Explorer's engine without its window 4.0 s |
| Copy 326 files (637 MB) | 0.41 s in three runs, 1.7 s in one earlier run. robocopy 0.50 s, Explorer's engine 0.64 s |
| Zip with 5,000 small files | 3.5-3.9 s. Explorer 10.7 s, Windows' tar.exe 1.5 s |
| Zip with 3 large files (851 MB) | 1.6 s. Explorer 7.4 s, tar.exe 3.1 s |
| Scan of C: (427,867 files) | 0.8-1.3 s, 2.4 s the first time |
| S3, 10,000 names from a local test server | First 1,000 in 111-241 ms, all in 1.2-1.8 s |
| 100,000 files on a share between two machines | 165-372 ms. Explorer with its window: 326-1,223 ms |

Bex's target of 5 times faster extraction than Explorer is not met. Earlier builds and busier moments gave 5.8 to 9.8 seconds for the small-file zip.

The two copy tests cannot be compared directly. They used different files in different sessions. robocopy ran in both, and against it rustyfiles is level and Bex is behind.

### 3.2 rustyfiles' claims against what we saw

| Claim | Our result |
| --- | --- |
| 100,000 files in 0.1 s | That needs a rustyfiles already running in the background. From scratch its own figure is 0.24 s, on a very fast PC. We saw about 0.4-0.5 s either way |
| 11 times faster than Explorer at that | About 7 times. The lead is real, its size is uncertain: Explorer's first picture took only 0.64-0.73 s in an earlier session |
| Copying 17 times faster | About 5.5 times on a local disk. The tie with robocopy is confirmed |
| Recycling in 0.02 s against 2.3 s | Right in kind, on local drives |
| Extraction 3.2 s against 26.2 s | Not tested |

Running in the background gained nothing with 100,000 files. A small folder's first picture came about 0.1 s sooner.

### 3.3 What cannot be concluded

- Anything about your Intel PCs, company security software or real network drives.
- That Bex will be faster or slower as a whole. Engines without a screen are not a program.
- Exact ratios. The Mac was busy, and single runs were up to four times slower than others.
- Idle use of a window in front. Our tool causes part of it.

**The earlier rival, Pathline.** Its folder times come from another session and cannot be compared. Its idle and scrolling numbers can, because Explorer's matched in both sessions. Pathline used 1.7-2.3 s of processor time per 20 s when idle, and 53-64% of a core when scrolling. It ran translated from Intel code, which is a handicap. rustyfiles is the much stronger rival.

## 4. What Bex should take

The licence is MIT, "Copyright (c) 2026 Özer Güzel (gelenmedya)". Code may be reused if that notice ships with Bex. The GPUI changes are Apache-2.0. Paths below are inside the rustyfiles repository. I found no GPL code in what is proposed here.

### First: protect files

1. **Recycle Bin guard** (`crates/rf-win/src/fileops.rs:337-457, 914-929`). They measured that Windows refused a file too large for the bin, tried it again, announced it as recyclable, and deleted it for good. Bex trusts Windows' word and checks no sizes. Into bex-platform and bex-ops. Small.
2. **Same file under two names, and a check before the source is removed** (`fastcopy.rs:145-167, 1008-1011`). Bex already resolves links and mapped drives. One server under two names is not caught. Small.
3. **End the PDF helper hard** (`rf-win/src/look/pdf.rs:67-86`). After Windows' PDF code was used on Intel Iris Xe graphics, they saw processes that never end, keep one core busy and cannot be killed. Bex falls back to that code, and your PCs are Intel. Small.

### Second: network drives and starting

4. **Dead-server check** (`netprobe.rs`, 390 lines). Bex has a design and tried parts of it. Nothing is built. Small to medium.
5. **A test for a server that dies while its folder is open.** As we read `folder_view.rs:4715-4749`, a refresh can then show an empty folder without a message. Small.
6. **Fast start** (their GPUI fork). The first picture is drawn without waiting for the graphics card. It aims at Bex's weakest point. It needs a decision, because Bex's GPUI version is fixed by rule 8. Begin with their start-up trace. Medium.
7. **Crash fix for accessibility clients.** It is a changed copy of a separate library (MIT or Apache-2.0) that Bex uses in the same version. GPUI's version need not move. Small.
8. **Sign-in to shares, and re-reading after our own changes** (`network.rs`, `rf-core/src/touched.rs`). Medium.
9. **Time limit for thumbnail calls** (`thumb_limit.rs`, 236 lines). 8 seconds each, and a share with two lost calls is left alone. Small.

### Third: speed

10. **One thread for moves on the same drive** (`fastcopy.rs:951-956`). 42.7 s with four threads, 0.59 s with one, by their measurement. Bex uses eight. Small.
11. **Fast recycling** (`fastrecycle.rs`, 509 lines), local drives only. Medium.
12. **Small files:** one thread for USB sticks, up to 16 for NVMe, files taken from each folder in turn (`fastcopy.rs:469-496, 1466-1480`). Bex already chooses by kind of disk. Medium.
13. **Pictures while an arrow key is held.** Bex's own plan asks for this, and the engine misses it. Small to medium.
14. **Read the first folder while the window opens** (`launch_prefetch.rs`, 132 lines). Small.

### Fourth: comfort

15. **Host for Office's own preview** (`preview_host.rs`, 1,922 lines, and `sta.rs`, 507 lines). Decide after the Office check. Medium to large.
16. **What holds a folder open, and letting go of a previewed file** (`lockers.rs`, 700 lines). Bex already names programs that hold a file. Small to medium.
17. **After a crash during a copy** (`journal.rs`). Medium.
18. **Attachments dragged from Outlook** (`vfiles.rs`, 1,720 lines). Compare with Bex's own code first. Medium.
19. **Old zip names by language** (`rf-archive/src/names.rs`, 173 lines). Small.

### Methods and warnings

20. Measure from outside the program. Our scripts are in a temporary folder and should move into the repository: `/private/tmp/claude-501/-Users-idanlo--t3-projects-bex/48a03497-62ef-4257-9a92-ba426660d9e1/scratchpad/rf-harness`.
21. Random-input tests (`fuzz/`) and the licence check (`deny.toml`). Small.
22. RAR support (`rarchive`): clear its origin first. Their README says it learned the format from the UnRAR source.
23. Do not copy the checks that wake up every 1 to 10 seconds, the process that stays after closing, or the very large number of settings.

## 5. The decision

### A. Keep building Bex, borrow, and use rustyfiles until then

- **You get:** the whole list in one offline program that behaves like Explorer, and a fast tool while you wait.
- **It costs:** you give up what rustyfiles learned from real users. Early versions must not be trusted with the only copy of a file.
- **When:** rustyfiles today. For Bex, earlier rounds took about two to three hours each, so a first build that shows files is plausible this morning [inferred]. Joining the parts, the key check, speed work and the bug hunt come after that and have no date.

### B. Fork rustyfiles and put Bex's engines into it

My draft said the missing parts would all have to be written again. That was wrong. Bex's engines do not depend on GPUI, so they could be used there [read]. rustyfiles also has room for them:

- Its storage map, settings and downloads are already tabs that are not folders. Adding one touches about 30 to 40 lines in 7 files, by my count.
- Quick Look has a clear place to add new viewers.

- **You get:** a working explorer from the first day, with fast copying, two panes and SFTP, plus Bex's extras.
- **It costs:** about 547,000 lines to own, about 150,000 of them for a dock, desktop and similar parts. The original gets about 100 commits a day. You also inherit a private GPUI fork.
- **When:** the unchanged part today. The rest has no basis for a number, because nobody has tried. A build of it probably does not fit on this Mac now: 26 GB are free and the floor is 20 [inferred].

### C. Use rustyfiles as it is and build only the missing tools

- **You get:** the least work. S3 can be a tab through the add-on. The side pane may show exact Office pages.
- **It costs:** the terminal stays outside the window. The popup shows Office files as text. You depend mainly on one author.
- **When:** files today. A slide viewer needs a screen first; the engines exist.

### D. Ask the author for a terminal tab, and send fixes

An addition to A or C. It is contact with an outside project, so it is your decision. Nothing has been sent.

### Recommendation

**Option A.** The reason is fit, not speed.

A fork would mainly save the screens. Those are being written tonight: the six main ones had about 22,000 lines after a quarter of an hour. Writing is not the slow part. Making a file explorer reliable is, and that is the honest argument for rustyfiles. I still decide against the fork, because you would have to look after a very large, fast-moving program to get parts that Bex is about to have.

**Do these first**

1. **You, on a work PC:** run `/Users/idanlo/.cache/bex/reports/office-exact/office-check.ps1` with the three sample files beside it. It takes about two minutes and sends nothing. Then, if IT allows it, try rustyfiles with ten of your own Word and PowerPoint files in the side pane, and one real network drive.
2. **Bex, before it touches real files:** finish the S3 upload fix, and items 1 to 3 above.
3. **Bex:** items 4 and 6.

**The bar, by 31 December, on one of your Intel PCs**

- At least level with rustyfiles: opening folders (first and later visits), memory of all processes together, idle, copying 10,000 small files on the local disk.
- Better than rustyfiles: a real network drive with a lost connection, Word, PowerPoint and PDF in the popup, and nothing left running after closing.

**What would change this**

- The side pane is good enough, the S3 add-on is allowed, and a terminal outside the window is fine. Then choose C. Bex would mainly add the terminal tab, real pages in the popup and one offline program.
- Bex misses the bar. Then try B: one terminal tab and one slide viewer inside rustyfiles, with a time limit.
- The Office check fails. Then Bex's route to exact pages needs another answer.
- rustyfiles gets terminal tabs and built-in S3. Then compare again.

**If you use rustyfiles meanwhile**

- Download it only from the project's GitHub Releases or rustyfiles.com. Its README warns that rustyfiles.org serves a copy with a hidden cryptocurrency miner.
- It is unsigned, and Defender may report it as a trojan. The project calls that a false alarm. Ask IT.
- Switch off: automatic updates, running in the background, both search indexes, and double-click on empty space.
- Set folder sizes to be measured only on request. By default, selecting a folder on a share adds up its whole tree. If shares feel slow, switch off thumbnails in the list too.
- Switch on: the Explorer theme and Explorer's row sizes.

## 6. Where each is weaker or riskier

### Bex

- It is not a program you can use yet. All its good numbers come from engines or an empty window.
- File handling is young. See the Recycle Bin guard and the S3 upload.
- Its start is slower than rustyfiles' in the only shared test.
- Small-file copying is behind robocopy, and zip extraction misses its target.
- Exact Office pages, a wish you were clear about, depend on a step nobody has run.
- HTML pages inside the window are neither written nor tested.
- No dead-server check, and no answer to a crash during a copy.
- It has no users, and it is unsigned.

### rustyfiles

- **Network** [read]: no retry after a lost connection, whole folder trees read by default, and the refresh fault. Copies use two threads, and a cut-off file starts again.
- **Safety** [read]: extracted files are not marked as coming from the internet. A cancelled extraction leaves files behind. If a preview handler cannot run separately, it runs inside the program. Any internal fault ends the whole program.
- **Copying** [seen]: the window was blocked for 110-166 ms, and once for 1,090 ms.
- **Background** [read]: it stays running after closing and looks for updates every two hours. Both can be switched off. It has no telemetry.
- **Project** [read]: seven weeks old, mainly one author, very fast change, 1,411 open issues. It is unsigned too.

## 7. What we do not know, and how to find out

| Question | How to find out |
| --- | --- |
| Does Bex's route to exact Office pages work? | Run the check script on a work PC |
| Is Office's preview in rustyfiles' pane good enough? | Ten of your own files on the same PC |
| Both on a real network drive, with a lost connection | Your PC first; then finish the two-machine test and add rustyfiles |
| rustyfiles on your Intel PC | Its built-in speed test: Settings, then Speed test |
| Is an unsigned program allowed? | Ask IT. It decides about both |
| Bex's start time | Repeat with the current build on a quiet machine |
| First visits to folders | Repeat with a restart between runs |
| Whether Bex's Recycle Bin guard is safe | One test with mixed and too-large files |
| Zip extraction | One zip in rustyfiles, Explorer, Bex and tar.exe |
| Bex's slides against real PowerPoint | Same PC, same files |
| The S3 add-on without internet | Install it on one PC, copy its folder to another |
| Explorer theme, vertical tabs, Hebrew renaming | Look at the running program |

**Left over from the stopped lab.** Test machine 3 may still contain rustyfiles, 12 firewall rules (group `rf-lab`), connection logging and the folder `C:\BexTest\ops\rf`. I did not touch it. Running `Z:\Agent\rf\setup-admin.ps1 -Do remove` as administrator undoes the rules and the logging.

**Pictures**

- `/Users/idanlo/.cache/bex/shots/rustyfiles/many-100k.png`
- `/Users/idanlo/.cache/bex/shots/rustyfiles/explorer-many-100k.png`
- `/Users/idanlo/.cache/bex/shots/rustyfiles/quicklook-nine-kinds.png`
- `/Users/idanlo/.cache/bex/shots/foundation-shell-fixes/light-home.png` (Bex's window at 02:33)
- `/Users/idanlo/.cache/bex/shots/pptx/compare-Q3-Board-Deck.png` (Bex's slides beside LibreOffice's)

## 8. How this version was checked

Three reviewers challenged the draft: one arguing for rustyfiles, one for Bex, one checking facts. I compared their main corrections with the lab's raw logs, the rustyfiles source, Bex's branches and the newest engine runs. I ran nothing from rustyfiles and used no test machine.

**What changed because of them**

- The fork was rejected for a wrong reason. It is now described fairly and is the named fallback.
- "About half of Explorer's memory" was wrong. It is about a quarter less.
- Bex's start is now compared like with like, and looks worse.
- S3 in rustyfiles can be a tab. The draft said it could not.
- Bex's S3 upload fault, the Intel graphics problem and the miner warning were missing.
- The table now separates "today" from "if the plan works".

**What I added:** Bex's first timing with 10,000 small files, Hebrew support in its rename field, the first Terminal tab, and the ready-made Office check. The first three are from after 02:30 tonight.

**What I rejected, and why**

- **"Try the fork before building more of Bex's screens."** The screens are being written now, and rustyfiles probably cannot be built on this Mac today. The trial makes sense if Bex misses the bar.
- **"Bex's slow start points away from performance."** The best runs were equal, the build was an early placeholder, and the machine was noisy. It is a problem to fix, not a verdict.
- **"Ten million downloads show real use."** That count includes automatic updates and update checks. **"About 30 contributors"** is the first page of a longer list.
- **"rustyfiles is slower on first visits."** True for finishing two folders. In three of four folders its first rows came sooner.
- **"Bex's copying already shows the same gain."** Tonight's test says otherwise: it was slower than robocopy.
- **"Memory, idle and network drives are reasons for Bex."** Those are still targets, or results of an empty window. The reason stays fit.
- **"Background running gives rustyfiles no gain."** True with 100,000 files. With a small folder it gained about 0.1 s.

**Not checked again by me:** the list of differing keys, the marking of extracted files and leftovers after a cancelled extraction, Bex's sort order test, the 90 changes in their GPUI fork, and the comparison of slides with LibreOffice.