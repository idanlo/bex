# How the Bex benchmark measures

This page belongs to the numbers of `BexBench` and is published with them. It says what is measured, from which moment to
which moment, what the numbers can and cannot say, and how anybody can repeat a run. The kit is built from this repository:
`crates/bex-bench`, put together by `tools/bench-kit`.

The kit compares **Bex**, **File Explorer** and, if the person names them, other file explorers, on the PC it runs on.

## The rules

1. **One yardstick for every program.** Every compared number is taken from outside the program. On the screen: from the
   input that starts an action, or the creation of the process, to pixels on the screen. Without a window: from the
   creation of a process to its end. Bex writes times into its own log; `results.md` shows them in rows of their own,
   marked "only to compare", and never instead of a measured number. It writes them when it draws the next picture, so its
   log can be later than the screen by up to one picture of the display (17 ms at 60 Hz).
2. **Nobody asks a program for its elements during a run.** Accessibility interfaces (UI Automation) slow programs down,
   each one differently, so none is used, for Explorer neither. Windows are found by process and handle and driven with
   keys and clicks. Before the measurements the kit asks Explorer through its own scripting objects to show the test
   folders in Details view, sorted by name, and where its column headers are. After a click on a header it asks which
   column the list is sorted by. No such question is asked while a clock runs.
3. **Taking turns.** Within a round every program is measured once, and the order is reversed from round to round, so that
   a warmer file cache or a warmer processor favours nobody.
4. **Eight runs.** The first one warms everything up and is shown apart. The table shows the median, the lowest and the
   highest of the other seven, and `results.json` has every single one. A program that needs more than 20 seconds for one
   run gets three runs instead of seven, and the table says so. A quick run (`--quick`) has three runs for everything,
   smaller files, no start with 1,000 files and no folder of 10,000 files. It says so at the top and is not for publishing.
5. **Every scenario is in the results**, also where Bex is slower and where a program failed. A failed run is written as
   "failed" with the reason and never left out silently. If one part can't be measured at all, that is written too and the
   others still have their turn.

## How the screen is read

The kit covers the desktop with a plain grey sheet and puts every measured window at the same place with the same size
(1240 x 820 pixels at a scale of 100%, or what fits on the screen). In the middle of the list it watches one rectangle, the
same for all programs (440 x 320 pixels at 100%). It copies that rectangle from the screen with `BitBlt`, compares it with the
copy before, and starts again at once. The column headers, the scroll bar, the navigation pane and the status bar are
not in it. Explorer is brought there by closing a window of its own at that place, because it opens the next one where the last one
was. Where it does not do that, the kit moves each new window as soon as it is on the screen, and the results say so.
The programs have columns of different widths, so the rectangle shows icons and names in Bex, and the end of the names,
dates and types in Explorer. It is the same rows of the same files in both.

- **The clock starts** right before `SendInput` sends the key or the click, or right before `CreateProcess`.
- **First rows** is the first copy with rows in it: at least one pixel in 200 differs clearly from its left neighbour. An
  empty list, a white window and a window that is still fading in have no such edges. Before an action the rectangle is
  empty, because the parent folder has only three rows, above it.
  They are rows with real names, but in a large folder not yet the right ones: both Bex and Explorer were seen to show what the
  disk gives first and to put the list in order when they have all of it. The ordered list is "settled".
- **First change** (for sorting) is the first copy that differs from the one before the click.
- **Settled** is the last copy that differed, after which nothing changed for 1,000 ms. These 1,000 ms are not in the number.
  When a program starts, its window fades in, and the end of that is in the number, for all programs.
- A time is taken when a copy is complete. So a number is never too small, and too large by at most one look. The table has
  the usual time between two looks and the longest one of the scenario ("looked every"). Windows itself shows a new
  picture only as often as the display refreshes; the refresh rate is among the facts about the computer. Differences
  smaller than one look or one picture of the display mean nothing.

The pictures of what counted as "first" and "settled" in the first counted round are beside the results, for the start with
the largest folder, for every folder that was opened, and for sorting.

## The scenarios

| Scenario | What happens | What the file cache holds |
| --- | --- | --- |
| Starting in a folder (1,000 and 100,000 files) | Bex: `bex.exe <folder>`. Explorer: Windows is asked to open the folder (`ShellExecute`), as by a double click on a shortcut to it, which opens a new window. To first rows, to settled | Programs and folder are in memory |
| First start after a restart (`--first-start`) | The same once, right after the person restarted the PC. The folder is made just before, the programs have not been read | Programs cold, folder warm |
| Memory | 3 seconds after the start with 100,000 files is settled | |
| Opening a folder (1,000, 10,000, 100,000 files) | In a window that is open: the folder is selected in its parent, Enter is sent. Back with Alt+Up, not measured | Warm |
| Sorting 100,000 files | A click on the header Size, then Date modified, then Name | Both programs have the list in memory |
| Doing nothing | The window with 100,000 files is in front. Processor cycles of the program in pieces of 10 seconds, one after the other, turned into milliseconds with the speed of a busy loop on the same PC | |
| Copying, and deleting for good | 5,000 files of 1 to 16 KB in 50 folders, and one file of 1,024 MB with random bytes | What is read is in memory |
| Extracting and making a zip | 2,000 text files of 1 to 16 KB, and one text file of 256 MB. The zips that are extracted are made by Windows' `tar.exe` | What is read is in memory |
| On a network share (`--share`) | Opening 1,000 and 10,000 files, copying to the share, deleting there | The folders were just made from this PC |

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

Bex's engine here is the code built into the kit, from the commit that the kit was built from. It is the same code as in
`bex.exe` of that commit, not the `bex.exe` in the folder.

Explorer's zip folder does its work after it has been asked and says nothing at the end. Its number for making a zip ends when
the zip is in its place with all its entries, looked at every 5 ms. It shows a small progress window that cannot be turned off. "Compress to" in the menu of Windows 11 24H2
uses another engine, which is not measured.

### Memory and processor time of File Explorer

Explorer's windows live in the process `explorer.exe` that is also the desktop and the taskbar. The results therefore have the
whole process and, beside it, how much larger it became since just before the window was opened. Neither is the "true" memory of
one window. The whole process also keeps what was done since the person signed in, earlier runs of this kit too: in a test VM
it went from 209 MB to 412 MB between two runs. So the README asks for a restart before a run that is to be published.

For the processor time there is a row with the same process while no Explorer window is open. If a person has set "Launch
folder windows in a separate process", the process is the one that the window lives in. Bex is one program with one window,
and everything it starts itself is counted.

## The test data

All files are made by the kit from the seed 20261224 with SplitMix64 (`crates/bex-bench/src/data.rs`), so that they are the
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
- **A finished copy** may still be on its way from memory to the disk, for every engine.
- **Only what is named here** was compared. A folder of pictures, a slow server, a hard disk or a busy PC can turn out differently.

## Repeating a run

The kit is a folder with `BexBench.exe`, `Run benchmark.cmd` and `README.txt`; `bex.exe` is copied into it. A normal run takes
about 15 minutes. `BexBench.exe --help` lists the options. The versions and SHA-256 sums of `bex.exe` and of the kit are
in the results.

To build the kit: `tools/bench-kit` on the Mac. The tests that belong to it: `cargo test -p bex-bench`.

## What it leaves behind

The results. Everything else is in one folder that has a mark of the kit in it and is removed at the end, after Ctrl+C and after
a failure. Windows ends the kit's programs with it, also when the kit itself is killed. File Explorer remembers how the
test folders were shown, as it does for every folder.
