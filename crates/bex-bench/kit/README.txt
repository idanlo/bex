Bex benchmark @VERSION@
===================

This folder compares how fast Bex and File Explorer are on this PC, and writes
the results into a folder that you bring back.

bex.exe is already in it: Bex @VERSION@, build @BUILD@.
It is the same file as in @PACKAGE@.
The SHA-256 of both programs is at the end of this page.

Copying, deleting and zips are measured with a copy of Bex's engine that is built
into BexBench.exe. It is the same code as in this bex.exe: that was checked when
the two were packed, and the results say it beside those numbers ("the same code
as in the bex.exe that is named above").

When you get a newer Bex, ask for the benchmark that belongs to it. The benchmark
takes any bex.exe that you put into this folder, but if it is not the one that
came with it, the results say that it is not known whether the engine is the
same. If it is of another version, they say so in their first lines.


WHAT YOU DO

1. If the folder came as a zip: right click the zip, Properties, tick "Unblock"
   if it is there, OK. Do this before you unpack it: the programs inside then
   carry no mark either, and Windows does not ask in the middle of a run.
2. Unpack it to the PC's own drive, for instance to C:\BexBench (right click the
   zip, "Extract All...", type the folder). It should hold BexBench.exe, bex.exe
   and "Run benchmark.cmd". (Windows often hides the ends of file names. Then
   they are shown as "BexBench", "bex" and "Run benchmark".)
3. The first time on a PC, do a short run to see whether everything works there:
   steps 4 to 7 with "Quick look.cmd" in place of "Run benchmark.cmd". It takes 5
   to 10 minutes, and its numbers are not for publishing. Look at its results
   (below), and then begin again with step 4.
4. Plug in the charger. Restart the PC, sign in and wait two minutes. Do this
   after "Quick look.cmd" and before every normal run: File Explorer keeps memory
   of every window that it ever had. In our tests a second run without a restart
   showed two to three times as much memory for it as the first run. Close other
   programs, above all Outlook, Teams and everything that shows messages.
5. Sit at the PC itself if you can. In a Remote Desktop window the results are
   marked, because Windows draws differently there. If you must use Remote
   Desktop, keep its window open and visible the whole time: minimized or
   locked, there is nothing on the screen to measure.
6. Double click "Run benchmark.cmd". A black window opens. It asks you to close
   all windows of File Explorer, also the one you have just used. Close them. The
   run then goes on by itself.
7. Do not touch the mouse or the keyboard until it says "Done". Windows open and
   close by themselves.

A normal run takes 15 to 20 minutes, longer on a slow disk. At the lower right of
the screen a line says which part it is at and for how long it has been running.
As long as that time moves on, it is working. It can stand still for a minute
while a large file is copied.

To stop it, press Ctrl+C, whichever window is in front. It then closes its
windows, removes the test files and ends, which can take half a minute. The tables
that were finished are in the results; if there was none yet, it says that there
are no results. If Windows asks "Terminate batch job (Y/N)?" after that, press Y
and Enter.


WHAT WINDOWS MAY ASK

The programs have no digital signature, so Windows does not know who made them.

- If the zip came by browser, mail or chat and was not unblocked (step 1), Windows
  asks before it starts BexBench.exe, and may ask again for bex.exe in the middle
  of the run. On a PC without internet it says "SmartScreen can't be reached right
  now": press Run. On a PC with internet it says "Windows protected your PC":
  press "More info", then "Run anyway". Better: delete the folder, unblock the zip
  and unpack it again.
- If it does not start at all, or a message says that your administrator has
  blocked the app: your company allows only approved programs (AppLocker, Smart
  App Control or an antivirus rule). There is no button for that. Your IT
  department has to allow BexBench.exe and bex.exe, and the SHA-256 at the end of
  this page is what they need for it.


WHERE THE RESULTS ARE, AND WHAT TO SEND BACK

In the folder "results" beside this file, in a folder with the date and time:

    results.html     OPEN THIS ONE, with a double click. The short table is at
                     the top
    results.md       the same as plain text
    results.json     the same with every single run, to compute with
    Method.html      how it measures
    pictures         what was on the screen when the clock stopped: the test
                     files in both programs

Send back the whole folder with the date. To publish: results.html and
Method.html together. They need no other file and no internet, and print well.


BEFORE YOU PUBLISH A NUMBER

- Do two normal runs, each after a restart. Publish only what is about the same
  in both (within a fifth).
- Read the warnings at the top of results.html (the coloured boxes), get rid of
  what they name, and run again.
- One of them may have to stay: that a program asks others for the elements of
  their windows. If you can close it, close it and run again. If you can't
  (security software does this too, and a company may not let you close it),
  publish this warning with the numbers and leave out the rows about doing
  nothing.
- Don't quote a row that says "unsteady" or "failed", or a line of the short
  table that says "too unsteady to compare" or "the ranges overlap". Where it
  says "lower in every run, but unsteady" you can say who was faster, but not
  by how much. A row that says "coarse" is good for "about" and no more. The page
  says when it uses these words.
- Memory: quote the line "Memory that one open window ... adds" first. Expect the
  two to be close there: in our tests they were from about the same to a fifth or
  so apart. Don't make much of this line, and say what your own PC gave.
  "Memory of the whole program" has the desktop and the taskbar in File Explorer's
  number. Say so when you quote it, and quote it only from a run right after a
  restart; the page says when it was not.
- Times under about 100 ms are only good to one picture of the display. Say
  "about 20 ms against about 130 ms", not "six times faster".
- Say what was measured: results.html says it above every table.
- Look through results.html and the pictures yourself. The kit takes out user
  name, computer name, folders and share names, and writes no address or serial
  number, but you know best what may leave your company.


ON WINDOWS 10

The kit is made for Windows 10 as well, from version 1809 on, but it was tried on
Windows 11 only. So run "Quick look.cmd" first and look at its results.

What is different there:

- Memory. "Private memory" exists only in Windows 10 22H2 with the update of
  September 2023 or a newer one. To see what you have, press Windows+R, type
  winver and press Enter: 19045.3448 or higher has it. Without it the table says
  "not available on this Windows" for both programs. Then compare "committed",
  and call it that: it is not the number in Task Manager.
- File Explorer has no tabs there and can have a ribbon. If its rows in "Opening a
  folder" say "the parent folder was not on the screen before Enter", fold the
  ribbon up (Ctrl+F1 in any window of File Explorer) and run again.
- The version of File Explorer is 10.0.19041 and something, also when Windows says
  19045. That is right: they are the same Windows.
- Windows' own tar.exe is an older one. It makes the zips that all programs
  extract, so don't compare the zip tables of two PCs with different Windows. Its
  version is in the results.
- If the title of the black window begins with "Select" (or that word in your
  language), a click has stopped it before the kit had started: press Esc.


WHAT TO LOOK AT IN THE RESULTS THE FIRST TIME

- "failed". The kit writes it where it could not be sure: when File Explorer did
  not show the folder as asked, when a list never came to rest, or when a list
  changed again after it had seemed finished. The reason stands beside it, and for
  the last one there are pictures whose names begin with "doubt". If one program
  has it often, don't publish that table, and send the folder back.
- "Making a zip of one file": File Explorer's zip folder should have a number.
- The pictures, but only the ones with "settled" or "with headers" in their name.
  They should show rows of text with icons, and the same rows in the same order in
  both programs. If one of these is grey, black or half drawn, the kit can't read
  this PC's screen, and none of the times means anything.
- The pictures with "first" in their name may be grey (a new window is still
  fading in) and may show another order in each program (a large folder is not in
  order yet). That is normal and no reason to doubt the run.


OTHER WAYS TO RUN IT

For these you need a Command Prompt in this folder: open the folder in File
Explorer, click into the address bar at the top, type cmd and press Enter. (The
entry "Open in Terminal" opens PowerShell, where these lines do not work.) Then
type one of these lines and press Enter:

    BexBench --small
        As many runs, but a smaller large file. It needs 1.8 GB of free disk
        instead of 2.8 GB.

    BexBench --share \\server\share\folder
        Also measures on a network share. The kit makes one folder "BexBench"
        in there and removes it at the end. It opens nothing else on the server.
        Use a folder in which you may write, and expect 10 minutes more: it
        waits between two visits, so that Windows forgets the folder.

    BexBench --also "Name=C:\Tools\Explorer2.exe"
        Also measures another file explorer that you have on this PC. "Name" is
        what the results call it, and after the = comes its program. Measured are
        its start with a folder, its memory and what it uses while nothing is
        done, and opening folders if it answers to the same keys. Can be given
        several times.

    BexBench --first-start
        The first start of each program after a restart. For this one do not
        open a folder first, because Explorer would then be awake already:
        restart the PC, sign in, wait two minutes, press Windows+R, type
            C:\BexBench\BexBench.exe --first-start
        (or the folder that you unpacked it to) and press Enter. It takes a
        minute. One run says little: do it after five restarts.

    BexBench --data D:\Test
        Puts the test data into D:\Test\BexBench, to measure another drive.

    BexBench --clean
        Only removes test data that a run left behind because the PC was turned
        off in the middle. The next run does that too.


WHAT IT DOES TO THE PC

- While it runs, a click in the black window does not select text there, and
  Ctrl+C stops the run in every window and copies nothing. Both are put back at
  the end.
- It makes one folder, %LOCALAPPDATA%\BexBench, with about 120,000 test files in
  it, and removes it at the end. Before it deletes anything it checks that it is
  inside that folder. Without a mark of its own in a folder it refuses to use it.
- It covers the desktop with a plain grey sheet and opens windows of Bex and of
  File Explorer on it. It sends keys and mouse clicks to them, and looks at the
  part of the screen where their lists are. Before every key and click it looks
  whether its own window is in front: if a reminder or a call came up, it sends
  nothing, and that run counts as failed.
- It starts Bex with a data folder of its own. Your settings and tabs in Bex are
  not read or changed.
- It starts the programs robocopy, tar and cmd, which are part of Windows.

What stays behind: the results. And File Explorer remembers by itself, as for
every folder that you open, how the test folders were shown (Details, sorted by
name), and it may list them under its recent folders for a while. They are only
names of folders that no longer exist. At the end the kit opens Explorer once
more to put its window back to the size and place that you had. Until the next
restart, File Explorer's desktop window carries a mark in memory that the kit has
run, so that a second run without a restart can say so.


WHAT IT NEVER DOES

- It needs no administrator rights and installs nothing.
- It opens no network connection. Files on a share are used only if you name it.
- It does not read or list your own folders and files.
- It does not touch the recycle bin: the test files are deleted for good.
- It does not end explorer.exe and closes only windows that it opened itself.
- It does not change settings of Windows, of File Explorer or of Bex.


HOW IT MEASURES

results.html says for every number what the clock measured. The whole method is in
Method.html, beside this file and beside every result. Publish it with the
numbers.

"Third-party notices.txt" has the licences of the free software that is inside
Bex. What is inside BexBench.exe is a part of that list.


SHA-256
@KITSHA@  BexBench.exe
@SHA@  bex.exe
