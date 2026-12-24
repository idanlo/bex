Bex benchmark
=============

This folder compares how fast Bex and File Explorer are on this PC, and writes
the results into a folder that you bring back.


WHAT YOU DO

1. If the folder came as a zip: right click the zip, Properties, tick "Unblock"
   if it is there, OK. Then unpack it.
2. Copy the whole folder to the PC's own drive, for instance to C:\BexBench.
3. Put bex.exe into it, beside BexBench.exe. Take the bex.exe that you got
   together with this kit: copying, deleting and zips are measured with a copy
   of Bex's engine that is built into BexBench.exe, and the two should be of the
   same version. The results name both.
4. Plug in the charger. Restart the PC, sign in and wait two minutes. Close
   other programs, above all Outlook, Teams and everything that shows messages.
5. Sit at the PC itself if you can. In a Remote Desktop window the results are
   marked, because Windows draws differently there. If you must use Remote
   Desktop, keep its window open and visible the whole time: minimized or
   locked, there is nothing on the screen to measure.
6. Double click "Run benchmark.cmd". A black window opens. It asks you to close
   all windows of File Explorer, also the one you have just used. Close them. The
   run then goes on by itself.
7. Do not touch the mouse or the keyboard until it says "Done". Windows open and
   close by themselves.

A normal run takes 15 to 20 minutes, longer on a slow disk. As long as the times
in the black window move on, it is working. One part can take several minutes.
To stop it, click the black window (it is on the taskbar) and press Ctrl+C. It
then cleans up and ends.

If a blue window says "Windows protected your PC": the programs have no
signature. Click "More info", then "Run anyway". If there is no such button, or
Windows says that an administrator has blocked the app, your company allows only
approved programs, and your IT department has to allow BexBench.exe and bex.exe.


WHERE THE RESULTS ARE, AND WHAT TO SEND BACK

In the folder "results" beside this file, in a folder with the date and time:

    results.md       the tables, to read. The short one is at the top
    results.json     the same with every single run, to compute with
    pictures         what was on the screen when the clock stopped: the test
                     files in both programs

Send back the whole folder with the date.


BEFORE YOU PUBLISH A NUMBER

- Do two normal runs, each after a restart. Publish only what is about the same
  in both (within a fifth).
- Read the warnings at the top of results.md (the lines that begin with ">")
  and get rid of what they name, then run again. Two of them can stay, but then
  publish them with the numbers: that File Explorer opens its windows at a place
  of its own, and that a program asks others for the elements of their windows
  (security and remote control programs do that too).
- Don't quote a row that says "unsteady" or "failed", or a line of the short
  table that says "too unsteady to compare" or "the ranges overlap".
- Times under about 100 ms are only good to one picture of the display. Say
  "about 20 ms against about 130 ms", not "six times faster".
- Say what was measured: results.md says it above every table.
- Look through results.md and the pictures yourself. The kit takes out user
  name, computer name, folders and share names, and writes no address or serial
  number, but you know best what may leave your company.


OTHER WAYS TO RUN IT

"Quick look.cmd" is a short run to see whether everything works on this PC. Its
numbers are not for publishing.

For the others you need a Command Prompt in this folder: open the folder in File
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

    BexBench --also "Pathline=C:\Tools\Pathline.exe"
        Also measures another explorer: its start with a folder, its memory and
        what it uses while nothing is done, and opening folders if it answers to
        the same keys. Can be given several times.

    BexBench --first-start
        The first start of each program after a restart. For this one do not
        open a folder first, because Explorer would then be awake already:
        restart the PC, sign in, wait two minutes, press Windows+R, type
            C:\BexBench\BexBench.exe --first-start
        and press Enter. It takes a minute. One run says little: do it after
        five restarts.

    BexBench --data D:\Test
        Puts the test data into D:\Test\BexBench, to measure another drive.

    BexBench --clean
        Only removes test data that a run left behind because the PC was turned
        off in the middle. The next run does that too.


WHAT IT DOES TO THE PC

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
more to put its window back to the size and place that you had.


WHAT IT NEVER DOES

- It needs no administrator rights and installs nothing.
- It opens no network connection. Files on a share are used only if you name it.
- It does not read or list your own folders and files.
- It does not touch the recycle bin: the test files are deleted for good.
- It does not end explorer.exe and closes only windows that it opened itself.
- It does not change settings of Windows, of File Explorer or of Bex.


HOW IT MEASURES

results.md says for every number what the clock measured. The whole method is in
Method.txt, beside this file. Publish it with the numbers.
