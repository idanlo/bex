Bex benchmark
=============

This folder compares how fast Bex and File Explorer are on this PC, and writes
the results into two files that can be published as they are.


WHAT YOU DO

1. Copy this whole folder to the PC's own drive, for instance to C:\BexBench.
2. Put bex.exe into it, beside BexBench.exe. (One folder up is found as well.)
3. Plug in the charger. Restart the PC, sign in and wait two minutes, so that
   File Explorer is as fresh as Bex. Close other programs, above all every
   window of File Explorer.
4. Sit at the PC itself if you can. In a Remote Desktop window the results are
   marked, because Windows draws differently there. If you must use Remote
   Desktop, keep its window open and visible the whole time: minimized or
   locked, there is nothing on the screen to measure.
5. Double click "Run benchmark.cmd", and do not touch the mouse or the keyboard
   until it says "Done". Windows open and close by themselves.

It takes about 15 minutes and says how far it is. To stop it, click its black
window (it is on the taskbar) and press Ctrl+C. It then cleans up and ends.

The very first start of programs that Windows has never seen can take several
seconds. If Windows says that an administrator has blocked the app, your company
allows only approved programs, and your IT department has to allow it.


WHERE THE RESULTS ARE, AND WHAT TO SEND BACK

In the folder "results" beside this file, in a folder with the date and time:

    results.md       the tables, to read
    results.json     the same with every single run, to compute with
    pictures         what was on the screen when the clock stopped, a few
                     pictures of the test files in both programs

Send back the whole folder with the date. No user name, computer name, address,
serial number or share name is in it. Have a look before you publish it.


OTHER WAYS TO RUN IT

Open a Command Prompt in this folder and type one of these:

    "Run benchmark.cmd" --quick
        A short run, about 5 minutes: three runs for each number instead of
        seven, smaller files, and two parts less. For a first look, not for
        publishing.

    "Run benchmark.cmd" --small
        Seven runs, but smaller files to copy and to pack. It needs 1.7 GB of
        free disk instead of 4.7 GB.

    "Run benchmark.cmd" --share \\server\share\folder
        Also measures on a network share. The kit makes one folder "BexBench"
        in there and removes it at the end. It opens nothing else on the server.
        Use a folder in which you may write, and expect 5 minutes more.

    "Run benchmark.cmd" --also "Pathline=C:\Tools\Pathline.exe"
        Also measures another explorer: its start with a folder, its memory and
        what it uses while nothing is done, and opening folders if it answers to
        the same keys. Can be given several times.

    "Run benchmark.cmd" --first-start
        Restart the PC, sign in, wait until it is quiet, and run this before
        anything else. It only measures the first start of each program and
        takes a minute. Repeat it after other restarts.

    "Run benchmark.cmd" --data D:\Test
        Puts the test data into D:\Test\BexBench, to measure another drive.

    BexBench.exe --clean
        Only removes test data that a run left behind because the PC was turned
        off or the window was closed in the middle. The next run does that too.


WHAT IT DOES TO THE PC

- It makes one folder, %LOCALAPPDATA%\BexBench, with about 120,000 test files in
  it, and removes it at the end. Before it deletes anything it checks that it is
  inside that folder. Without a mark of its own in a folder it refuses to use it.
- It covers the desktop with a plain grey sheet and opens windows of Bex and of
  File Explorer on it. It sends keys and mouse clicks to them, and looks at the
  part of the screen where their lists are.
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
docs/testing/benchmark.md of Bex, which is published beside the numbers.
