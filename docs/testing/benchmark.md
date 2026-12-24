# How the Bex benchmark measures

This page belongs to the numbers of `BexBench` and is published with them. It says what is measured, from which moment to
which moment, what the numbers can and cannot say, and how anybody can repeat a run.

The kit compares **Bex**, **File Explorer** and, if the person names them, other file explorers, on the PC it runs on.

## The rules

1. **One yardstick for every program.** Every compared number is taken from outside the program. On the screen: from the
   input that starts an action, or the request to Windows to start the program, to pixels on the screen. Without a window:
   from the creation of a process to its end. The exceptions are named where they are: Explorer says nothing when it has
   made a zip, so the kit looks for the end, and Bex writes times into its own log, which the results show in rows of their
   own, marked "only to compare", and never instead of a measured number. It writes them when it draws the next picture, so
   its log can be later than the screen by up to one picture of the display (17 ms at 60 Hz).
2. **The kit asks no program for its elements.** Accessibility interfaces (UI Automation) slow programs down, each one
   differently, so the kit uses none, for Explorer neither. Windows are found by process and handle and driven with keys and
   clicks. Whether something else on the PC does (a screen reader, an automation tool) is asked before and after the run,
   stands among the facts, and gives a warning. If you can close it, close it and run again. If you can't (security software
   does this too, and a company may not let you close it), publish this warning with the numbers and leave out the rows about
   doing nothing. Before the measurements the kit asks Explorer through its own scripting
   objects to show the test folders in Details view, sorted by name, not grouped, and where its column headers are. After every
   run it asks which view the window really had; a run with another view has failed. No such question is asked while a clock
   runs.
3. **Taking turns.** Within a round every program is measured once. The order moves on from round to round, so that in the
   eight counted rounds each of two (or four) programs has every place equally often, and each of three two or three times.
   `results.json` has the place of every run. Doing nothing takes turns as well. The one exception is Explorer's memory
   (below).
4. **Nine runs.** The first one warms everything up and is shown apart. The table shows the median, the lowest and the highest
   of the other eight, and `results.json` has every single one. If one engine needs more than 20 seconds for a run, all
   engines of that table get four counted runs, and the table says so. A quick run (`--quick`) has four counted runs for
   everything, smaller files and no folder of 10,000 files. It says so at the top and is not for publishing.
5. **When a number may be quoted.** A row is "unsteady" when its highest run is more than one and a half times its lowest
   plus an allowance: for a time from the screen two looks at the screen (each of the two runs can be off by one; "looked
   every" says how long one is), for every other number 2 ms or 2 MB. Don't quote such a row. A row is "coarse" when its
   highest run is more than one and a half times its lowest and only the allowance keeps it from being unsteady: the kit
   can't see such short times any finer. Say "about", and compute nothing from it. The rule is the same for every program.
   An example with looks every 17 ms: runs from 24 to 48 ms are coarse (the limit is 24 x 1.5 + 34 = 70 ms), and runs from
   87 to 183 ms are unsteady (the limit is 164.5 ms). Without the allowance, one picture of the display against two would
   already be "unsteady", and the word would be about the display and not about the program. It helps whoever is quick, and
   in the tests that was mostly Bex: that is why such rows are marked. The short table at the top of the results names no
   winner when the ranges of two programs overlap. When a row is unsteady it can say who was lower in every run, but that no
   number should be quoted. For memory, where File Explorer is read only once, it says "about the same" when the two are less
   than a fifth apart.
6. **Every scenario is in the results**, also where Bex is slower and where a program failed. A failed run is written as
   "failed" with the reason and never left out silently. If one part can't be measured at all, that is written too and the
   others still have their turn.

## How the screen is read

The kit covers the desktop with a plain grey sheet and puts every measured window at the same place with the same size
(1240 x 820 pixels at a scale of 100%, or what fits on the screen). In the list it watches one rectangle (440 x 320 pixels at
100%), of the same size and at the same height in all programs, at the left end of the list, where the icons and the names
are. It copies that rectangle from the screen with `BitBlt`, compares it with the copy before, and starts again at once. The
column headers, the scroll bar, the navigation pane and the status bar are not in it. Explorer is brought there by closing a
window of its own at that place, because it opens the next one where the last one was. Where it does not do that, the kit
moves each new window as soon as it is on the screen, and the results say so.

Before every key and click the kit looks whether the measured window is in front, and sends nothing if it is not. With every
change of the picture it looks whose window is at the corners and in the middle of the rectangle. If that is ever another one
than the measured, the run has failed and no picture of it is kept.

- **The clock starts** right before `SendInput` sends the key or the click, or right before Windows is asked to start the
  program. A look at the screen comes back in step with the display, so there is a wait by chance, up to one picture long,
  between the last look and the input: a person's key comes at any moment too.
- **First rows** is the first copy with rows in it: at least one pixel in 200 differs clearly from its left neighbour. An
  empty list, a white window and a window that is still fading in have no such edges. Before an action the rectangle is
  empty, because the parent folder has only three rows, above it.
  They are rows with real names, but in a large folder not yet the right ones: both Bex and Explorer were seen to show what the
  disk gives first and to put the list in order when they have all of it. The ordered list is "settled", and that is the number
  to quote.
- **Rows fully visible** (for a start) is the first copy in which the text is as strong as in the last one (the difference
  between neighbouring pixels that one pixel in 200 exceeds is within 5%). A new window fades in, and its first rows are so
  faint that nobody could read them.
- **First change** (for sorting) is the first copy that differs from the one before the click.
- **Settled** is the last copy that differed, after which nothing changed for 1,000 ms. These 1,000 ms are not in the number.
  For a start this is called "last change", because it is mostly the end of the fade, an animation of Windows, and not of the
  program's work.
- **A list that only seemed settled.** A program could put its list in order after more than a second of rest, and its
  time would then be too low. So in the first two rounds the kit looks once more two seconds later: if more than one pixel in
  a hundred has changed, the run has failed. In the rounds after that every run has to end with the picture that was there at
  that second look (for starts and for opening folders). The two pictures of the first such case are kept ("doubt"). A list that still changes after 30 seconds is a failed run too, and
  no key or click is sent while something still moves. Other programs than Bex and Explorer get no second look.
- A time is taken when a copy is complete, so it can be too large by one look. It can also be too small by about one picture:
  the copy is what Windows has put together, a moment before the display shows it. The table has the usual time between two
  looks and the longest one of the scenario ("looked every"), and a "±" beside every time under 100 ms. Differences smaller
  than one look or one picture of the display mean nothing, and no factor should be computed from such short times.

The pictures of what counted as "first" and "settled" in the first counted round are beside the results, for the start with
the largest folder, for every folder that was opened, and for sorting. The ones with "settled" or "with headers" in the name
show a list at rest, in the same order in both programs. The ones with "first" can be grey, because a new window is still
fading in, and can have another order in each program, because a large folder is not in order yet.

## The scenarios

| Scenario | What happens | What the file cache holds |
| --- | --- | --- |
| Starting in a folder (1,000 and 100,000 files) | Windows is asked with `ShellExecuteEx`, as by a double click on a shortcut: to start `bex.exe <folder>`, or to open the folder, which gives a new window of Explorer. To first rows, to rows fully visible, to the last change | Programs and folder are in memory |
| First start after a restart (`--first-start`) | The same once, right after the person restarted the PC, in an order left to chance. The kit moves Explorer's window to the common place as soon as it is there | Bex cold, folder warm. Explorer's process has been running since the sign-in |
| Memory | About 3 seconds after the list of 100,000 files is settled. Bex: in every run of the start. Explorer: once, see below | |
| Opening a folder (1,000, 10,000, 100,000 files) | In a window that is open: the folder is selected in its parent, Enter is sent. Back with Alt+Up, not measured | Warm |
| Sorting 100,000 files | A click on the header Size, then Date modified, then Name. Explorer is asked afterwards which column it is sorted by. Bex is not asked: its three lists must differ from each other and each be the same in every run, and pictures with the headers are kept | Both programs have the list in memory |
| Doing nothing | Every program has a window with 100,000 files. Each comes to the front in turn; two seconds later its processor cycles are counted for 7.5 seconds, eight times, and turned into milliseconds with the speed of a busy loop on the same PC | |
| Copying | 5,000 files of 1 to 16 KB in 50 folders, and one file of 512 MB with random bytes | What is read is in memory, but see "One large file" |
| Deleting for good | The copies of the 5,000 files | Warm |
| Extracting and making a zip | 1,000 text files of 1 to 16 KB, and one text file of 128 MB. The zips that are extracted are made by Windows' `tar.exe` | What is read is in memory |
| On a network share (`--share`) | Opening 1,000 and 10,000 files, copying to the share, deleting there | Not known. Windows keeps the list of a folder on a server for ten seconds by default, so twelve seconds pass before the same folder is opened again |

In `--small` runs the large file has 256 MB and the zips have 1,000 files and 64 MB; in quick runs 2,000 files and 256 MB are
copied, the zips have 500 files and 32 MB, and doing nothing is counted in pieces of 4 seconds. The titles in the results
have the real numbers.

### Engines without a window

Copying, deleting and zips are compared by engine, because progress windows and questions differ too much to be timed
fairly. Each run is a process that does one thing and ends, and the number is the time from its creation to its end, for
all of them. After every run the kit counts files and bytes, and a run in which one is missing has failed.

| | Copy | Delete for good | Extract | Make a zip |
| --- | --- | --- | --- | --- |
| Bex's engine | `bex-ops`, as the window uses it, with the journal for undo | the same | `bex-archive` | `bex-archive` |
| Explorer's engine | `IFileOperation`, without progress window and questions | the same | `IFileOperation` out of the zip folder, as when files are dragged out of a zip | the zip folder (`CopyHere`), as when files are dropped on a zip |
| Reference | `robocopy /E /MT:8` | `rd /s /q` | `tar.exe -xf` | `tar.exe -a -cf` |

Bex's engine here is the code built into the kit, and the rows are called "Bex's engine (in this kit)". It is the same code as
in the `bex.exe` that comes with the kit. The two can be of different commits, so the script that packs the kit compares
everything the engine is made of between them, and packs nothing if there is a difference. It leaves the SHA-256 of that
`bex.exe` in the kit. The results say "the same code" only when the `bex.exe` that was measured has this SHA-256, and
otherwise that it is not known. Whoever has the source can compare again: the results name both commits.

Each run also starts and ends a process. How much that is stands in the table of the small files: the same engine copies an
empty folder in every round. A person who copies something in Explorer or in Bex does not wait for it, because the program
is already there. So the shorter a time is, the less it says. That is why deleting one large file is not in the results: the
number would be the start of a process.

Explorer's zip folder does its work after it has been asked and says nothing at the end. Its number for making a zip ends when
the kit sees the zip in its place with all its entries. It looks every 5 ms and wants the same twice, so up to 10 ms are the
kit's own. The files are counted, and the empty zip is made, before the clock starts. It shows a small progress window that cannot be turned off. "Compress to" in the menu of Windows 11 24H2
uses another engine, which is not measured.

### One large file

Engines do not mean the same by "done". Bex's engine goes around the file cache for files from 256 MB on, on local disks: it
reads from the disk and writes to it, so at its end the file is there. `robocopy` copies through memory and can end while most
of the file is still on its way; with `/J` it goes around the cache as well, so there are two rows of it. What Explorer's
engine does was not looked into. So the table has two numbers: to the end of the engine, and until the data is on the disk.
For the second one the kit opens the copy right after the engine has ended, has Windows write what is still in memory
(`FlushFileBuffers`), and adds that time. The second number is the fair one.

### Memory and processor time of File Explorer

Explorer's windows live in the process `explorer.exe` that is also the desktop and the taskbar, and that process keeps part of
the memory of every window it ever had. In a test VM it grew by about 12 MB with each window that the kit opened, and its
growth by one window was 37 MB for a rested process and 12 MB right after another window had been closed. So a median of eight
such readings would measure the kit. Explorer is therefore read once in a run of the kit, as the first thing: before
the kit has opened a window of it, and then with the first one that the kit opens, which shows the 100,000 files. The results
have the whole process and what that window added. Neither is the "true" memory of one window. Whoever starts the kit has
opened its folder in a window before, so what Explorer loads for its very first window may be missing from what was added. Whoever wants more readings restarts the PC and runs the kit again.

The whole process is only worth quoting from a run right after a restart. In a test VM it had 188 MB in a first run and 383 MB
in a second one ten minutes later, without a restart in between, while Bex had 36 and 37 MB. In another test it had
107 MB after a restart and 367 MB in the next run. What the window added hardly changed: 36 and 38 MB in the first test, 38 and
33 MB in the other. So that number stands first, and in it Bex, whose number is the whole program, and Explorer are close to
each other. The kit leaves a mark on the window of the desktop, in memory only, which goes with Explorer's
process. It says in the results when it has already run since that process started, or when the process is older than an hour.

The private part of the memory is the number in Task Manager. Windows 10 says it only in 22H2 with the update of
September 2023, and in 1809 not at all. The kit looks at what Windows has filled in, and where the number is missing the
table says "not available on this Windows" for every program. The memory that Windows has promised a program ("committed") is
known everywhere and stands in the short table then.

Memory on the graphics card is in neither number. On many PCs it is ordinary memory. Bex draws everything through Direct3D, so
its true use is higher than its number.

For the processor time there is a row with Explorer's process while Bex's window is in front of Explorer's, and a note with what
the process of the desktop did before the kit had opened any window. If a person has set "Launch folder windows in a separate
process", the process is the one that the window lives in, and "added by the kit's first window" says that it can't be compared: that
process was not there before. Bex is one program with one window,
and everything it starts itself is counted.

## The test data

All files are made by the kit from the seed 20261224 with SplitMix64, so that they are the
same on every PC: names, sizes, dates and contents. The files in the folders that are opened have names like
`123 report budget.txt`, which a disk gives in another order (1, 10, 100) than a person reads them (1, 2, 3), six kinds of
endings, sizes of 1 to 600 bytes with one in 200 up to 64 KB, and dates over five years. They have their size but were never filled, which no list can see.

They lie in `%LOCALAPPDATA%\BexBench` unless the person chose another place. Windows' search does not index that folder.
The antivirus of the PC stays as it is, as it would be for a person.

## What the numbers cannot say

- They are from one PC, whose facts are at the top of the results. Another PC gives others.
- **Remote Desktop.** Inside a session Windows draws without the display and sends the picture away. Times from input to pixels then
  say little about the PC itself. The results say in their first lines if that was so.
- **First start.** Windows may check a program that it has never seen for seconds before it exists. That happens once and is
  in the first run at most.
- **Bex starts, Explorer opens a window.** Explorer runs all the time. The comparison is what a person waits for, not how
  much work each one does.
- **Many small copies** may still be on their way from memory to the disk when an engine ends, for every engine.
- **Test VMs.** Numbers from a virtual machine say little about a PC, and none from the ones that Bex is tested in were
  published. The kit says so when Windows translates it (the kit for Intel processors on a PC with an ARM64 one).
- **Only what is named here** was compared. A folder of pictures, a slow server, a hard disk or a busy PC can turn out differently.

## Windows 10

The kit uses nothing that Windows 10 1809 lacks, but it was tried on Windows 11 only. What is known to differ: the private
memory (above); Explorer's file has the version 10.0.19041 on every Windows 10 from 2004 to 22H2; `tar.exe`, which makes the
zips that are extracted, is an older one, so the zip tables of a PC with Windows 10 and one with Windows 11 are not about the
same zip; and the console stops a program when somebody clicks in its text, which the kit turns off while it runs.

## Repeating a run

The kit is a folder with `BexBench.exe`, the `bex.exe` that belongs to it, `Run benchmark.cmd`, `Quick look.cmd` and
`README.txt`. A normal run takes 15 to 20 minutes. `BexBench.exe --help` lists the options. The versions, builds and SHA-256
sums of `bex.exe` and of the kit are in the results, with a warning if the two are of different versions. Ctrl+C stops a run,
whichever window is in front.

## What is not measured

- Deleting one large file, and Explorer's memory more than once in a run: they could not be made fair (above).
- Graphics memory.
- Scrolling, finding a name, the size of a folder tree, and previews.
- "Compress to" in the menu of Windows 11 24H2.

The results list them too, with what the person left out by an option and what a stopped run did not come to. A run that is
stopped before its first table is finished writes no results and says so.

## What it leaves behind

The results. Everything else is in one folder that has a mark of the kit in it and is removed at the end, after Ctrl+C and after
a failure. Windows ends the kit's programs with it, also when the kit itself is killed. File Explorer remembers how the
test folders were shown, as it does for every folder, and has the mark of the kit (above) until the PC is restarted.

<!-- The published page ends here. -->

## Packing the kit

The kit and the `bex.exe` in it must be of one version: copying, deleting and zips are measured with the engine that is built
into `BexBench.exe`. So the kit is packed again for every version of Bex, after the package of that version, from a checkout
of the same commit (or a later one with the same engine crates; the script compares them):

```
tools/bench-kit x64 --bex ~/.cache/bex/ship/Bex-<version>-x64/bex.exe
tools/bench-kit arm64 --bex ~/.cache/bex/out/<stage of the same commit>/bex.exe
```

It builds `BexBench.exe`, checks both programs (processor, version, engine, names of whoever built it, functions that Windows
10 lacks), and makes `~/.cache/bex/bench/BexBench-<version>-<x64|arm64>/`, the zip beside it and a file with the SHA-256 sums.
`--pack` in front of the kind takes the `BexBench.exe` that is there and makes only the texts and the zip again, with the same
`bex.exe`: the program has its SHA-256 inside. `--to <folder>` puts the kit into another folder than `~/.cache/bex/bench/`, for
trying out a change of the kit itself. Then run
`Quick look.cmd` out of the zip once in a VM: the page must have no line about two versions, the words "the same code as in
the bex.exe" under copying, and no "failed". Kits of older
versions go to `~/.cache/bex/bench/older/` with `mv`.

The page for the kit (`Method.html`) is this file up to the line "The published page ends here". The rule for "unsteady" and
the sentence about programs that ask for elements stand in `crates/bex-bench/src/report.rs` too, and a test compares them.
The tests: `cargo test -p bex-bench`.
