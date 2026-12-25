# How long Bex takes to start on a real PC

[`tools/start-times.ps1`](../../tools/start-times.ps1) starts a `bex.exe` 20 times, then 20 times beside a Bex that is open, and
writes down how long that took. It needs nothing installed, no administrator and no network, and works with every version.

1. Copy the script and `bex.exe` into one folder on the PC. Close every Bex. Start `bex.exe` once by hand, in case Windows
   asks whether to run it, and close it again. If a card about Win+E appears at the bottom of its window, choose "Not now":
   the blue button points Win+E at this copy, and the key stops working once you delete it.
2. Open that folder in File Explorer, type `powershell` in its address bar and press Enter. Then type:

   ```text
   powershell -NoProfile -ExecutionPolicy Bypass -File .\start-times.ps1
   ```

3. Leave mouse and keyboard alone until it is done, two to five minutes. Windows open and close by themselves. "Done" says that it is over
   and names the text file, which is in the same folder.
4. The first start of the day matters as much. Choose Restart in the Start menu ("Shut down" keeps a part of Windows ready),
   sign in, wait a minute, and before anything else run the same line with `-Runs 1` at its end.
5. If people start Bex from a share, do both once more with `-Exe "\\server\folder\bex.exe"`.
6. Send back the text files, and say for each whether the PC was in use meanwhile.

The files name Windows, the processor, the graphics adapter, the disk and the antivirus. The names of the PC, the person
and the folders are not in them.

**The measuring leaves the PC as it was.** The Bex that the script starts gets empty settings in `%TEMP%`, which are deleted at the
end, so nobody's tabs, settings or Win+E are touched. The one start by hand in step 1 is not part of that. It is an ordinary start
of Bex, with the tabs and settings of the person who is signed in. And if Win+E opens a copy of Bex there that has been deleted or
moved, that start gives the key to this copy without asking. Settings has the switch for Win+E. A Bex that is open stays open; the starts are only quicker with it, and the file says so.
To end the measuring early, click on the PowerShell window and press Ctrl+C: that closes what it opened. The X of that window
would leave one Bex open.

**When it does not run.** "Running scripts is disabled" although the line has `Bypass` in it means that the company has decided it for all
its PCs. The same goes for "only a small part of its language", which the script says itself. Then ask IT, or
take another PC. When a measurement did not come to its end, the last lines on the screen say so and why, and the file has a line
with `STOPPED`. Send that file too.

## What the lines mean

All numbers count from the moment when Windows has created the process.

| | |
| --- | --- |
| a window on the screen, seen from outside | What the person waits for. The script sees it, up to 30 ms late, and it is there for every version of Bex |
| (asked, until Windows had the process) | The time before that, in which an antivirus may look at the file. For a `bex.exe` on a share this can be the longest part: more than a second in a test VM. Add it to the line above. Windows' own question whether to run a file is not in it |
| main | Windows has loaded `bex.exe` and its libraries |
| gpui: Direct3D device | The graphics driver is ready |
| first frame | Bex begins to draw its first picture. Until 0.1.5 this was taken for the end of the start |
| window shown | The picture is on the screen, as Bex itself knows it |
| drives known | Home shows its drives |

Bex 0.1.5 and older don't write all of them down. The file then says which are missing.

## In a test VM

[`tools/vm/starts.ps1`](../../tools/vm/starts.ps1) starts several builds in turns, also with an empty file cache,
`tools/vm/starts-table` makes the tables, and `tools/vm/starts-pairs` compares two ways round by round. Compare "window seen" or
"window shown", not "first frame": with an empty file cache there were 0.4 s between them on Home.
