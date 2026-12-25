# Bex on Windows 10

Some of the PCs Bex is used on run Windows 10. Every test VM is Windows 11 24H2, and none of us has seen Bex on Windows
10. What a person has seen there, with the package of the morning of 24 December 2026: Bex starts and is used, and the bar
at the top of the window is see-through. **Everything else on this page is a deduction**, from Microsoft's documentation,
from Windows 10's own files, or from the source of Bex, GPUI and the crates.

"Windows 10" is 22H2 here (build 19045). Version 1809 (17763, which is also LTSC 2019) is named where it differs. Older
ones can't start Bex: `CreatePseudoConsole` came with 1809.

## Ten minutes at a Windows 10 PC

For somebody with a Windows 10 PC and the package. Go from the top, and stop where you like: the most important comes
first. Write down the number of each step that goes wrong, with a photo or a screenshot (Windows+Shift+S).

This list is for version 0.1.3 or newer: Settings, About says which one you have. With an older one, take the new one
first. In every package before 0.1.2, Delete on a share in a server's list of shares (what `\\server` in the address bar
shows) deletes every file in that share. Don't try that out on a share that somebody needs. Steps 23 to 29 are about things
that came with 0.1.1, and steps 30 to 38 about what 0.1.3 does. In the packages called 0.1.0, steps 2, 4, 6 and 12 are known
to go wrong, and step 8 does where the server has a certificate of a public authority. Steps that say "from 0.1.5 on"
show something else in an older package.

Two things that are not where you may look for them: **Settings** is behind the three dots in the row of buttons
above the files, and a **terminal** opens with the small arrow beside the + of the tabs.

First press Windows+R, type `winver`, press Enter, and note the version and the build, such as "22H2, 19045.6456".

| | Do this | Right | Wrong |
| --- | --- | --- | --- |
| 1 | Double-click `bex.exe` | A window opens. The very first time nothing may show for a while: we expect 1 to 12 seconds, and a minute or so if the file was not unblocked and the PC has no internet. Don't click again, and write down how long it took. Steps 39 to 46 find out why. From 0.1.5 on a card along its lower edge offers "Open Bex with Win+E": press "Not now". Steps 28 to 29a are about it | A box about an "entry point" that "could not be located": photograph all of it, it names what is missing. From 0.1.5 on, a box titled "Bex" that says why it can't open its window: photograph it too |
| 2 | Put a colourful window behind Bex and look at the bar with the tabs. Then click the window behind, and look again | Plain light grey, or nearly black in the dark theme | You see what is behind. If so: in Bex, Settings, Appearance, "Window background", choose "Solid", and say whether that helps. If not: Windows Settings, Personalization, Colors, turn "Transparency effects" off. Say also whether you sit at that PC or use it through Remote Desktop |
| 3 | Look at all the small pictures in the row of buttons above the files, and at minimize, maximize and close at the top right | Each is a picture | An empty little box, or a gap, instead of one. Which? |
| 4 | Click a `.zip` file once, then right-click it. Look at the picture beside "Extract" | A page or folder with an arrow | An empty box |
| 5 | Open a terminal tab, type `dir`, press Enter. Then type `ping -t localhost`, press Enter, wait a little, and close the tab while it runs. Bex asks "Close this tab?", because `ping` still runs: say yes | Text appears as you type, and after your yes the tab closes within a second | Nothing appears, strange characters stand in front of the line, or Bex hangs |
| 6 | Click an `.html` file, with the preview pane open beside the list. (From 0.1.4 on it is open by itself. If it isn't there, make the window wide and press Alt+P) | The page as in a browser, exactly inside the pane | Its source text. A line below says why. Note the version of "Microsoft Edge WebView2 Runtime" in Windows Settings, Apps, or that it isn't there |
| 7 | Click a PDF file | Its first page, sharp | Nothing, an error, or Bex closes |
| 7a | From 0.1.4 on: with that PDF still shown in the pane, copy another PDF with the same name from a second folder and paste it there. Choose "Replace". Once on the PC and once on a network drive | The file is replaced, and the pane shows the new one | "You need administrator permission", or "is open in Bex". (On a network drive "is open in ..." is right if another program has the file open, or if somebody looked at it in another Bex within the last seconds: close it there or wait, then "Try again") |
| 7b | From 0.1.5 on: on a network drive, open a copy of a Word document in Word. In Bex, press Delete on it and confirm. First "Try again", then "Skip". Close Word | "… is open in …", or "is open in another program", with "Try again" and "Skip". After "Skip" the file is still there, also once Word is closed, and can be opened. Then Delete removes it | The file is gone or can't be opened after "Skip", or "You need administrator permission" |
| 8 | Open an S3 location | The buckets or files | A message about the certificate: do "If S3 refuses the certificate" below |
| 9 | Settings, About, "Copy diagnostic info", and paste it into your answer | Some lines with the version of Bex, the size of the window and the graphics card | Nothing to paste. If the line about graphics says "in software", scrolling will be slower on that PC |
| 10 | Copy a few files, one of them read-only, to a network drive. Delete the copies, press Ctrl+Z | All arrive, the originals stay, and Ctrl+Z brings the copies back or Bex has said before that it can't | An error about a wrong parameter, or a file missing |
| 11 | Copy one file of some GB to a network drive and back | It ends, and both have the same size | It stops, or the sizes differ |
| 12 | In a PowerShell tab, make the window narrow. Copy this line with its quotes, paste it into the tab and press Enter: `echo 'this-is-one-long-line-without-a-space-and-it-goes-past-the-right-edge-of-the-window-so-that-the-terminal-breaks-it-into-several-rows-but-copied-it-has-to-be-one-line-again-up-to-the-last-word-which-is-finished'`. Select what it printed, copy it, and paste it into Notepad (without "Word wrap") | One line. (It has no spaces on purpose: see "What stays different" below) | A line break where the window ended |
| 13 | In the same tab, print many long lines with the window narrow: `foreach ($n in 1..40) { "$n" + '-one-two-three-four-five' * 8 }`. Then make the window wider, narrower, and maximize it. (Not with a table such as `Get-Process`: PowerShell itself cuts that to the window, and it stays cut) | The text rearranges, and you type on the last line | Rows twice, rows missing, or the place where you type is in the middle of old text |
| 14 | Drag the window larger at its top edge, a top corner, the right edge and the bottom | The pointer turns into an arrow and the window follows | No arrow at the top, or a strip that flashes with what is behind |
| 15 | Maximize Bex and click the close button at the very top of the screen | It closes | Nothing happens there |
| 16 | Right-click a file, "Show more options" | The same menu as in File Explorer, with 7-Zip and the others | Another menu, an empty one, or Bex hangs |
| 17 | While Bex is open, change Windows from light to dark, and choose another accent colour | Bex follows within a second or two | It doesn't, or only after a restart |

**If S3 refuses the certificate.** Open the same address in Edge, click the lock, and look at who issued the certificate at
the top of its path. A public name, such as DigiCert, Sectigo or GlobalSign: tell us, Bex should accept it. The company's
own name: press Windows+R, `certlm.msc`, and look for it under Trusted Root Certification Authorities. If it isn't there,
that is the reason, and IT can add it. From 0.1.3 on, do steps 30 to 38 as well.

**With more time**

| | Do this | Right | Wrong |
| --- | --- | --- | --- |
| 18 | S3: add a location, type a secret key, press the eye beside it, and look at the eye | An eye | An empty box |
| 19 | Windows+R, `charmap`, font "Segoe MDL2 Assets", tick "Advanced view", and type `E8DE`, then `E890`, at "Go to Unicode" | A page with an arrow, and an eye. (`F012` and `ED1A` show nothing on Windows 10. That is why Bex uses these two) | A box |
| 20 | If the taskbar hides itself on that PC: maximize Bex and push the mouse against that edge | The taskbar comes up | It stays hidden |
| 21 | Drag Bex to a second screen with another scale while an `.html` file is shown | The page stays inside its pane | It is shifted, or blank |
| 22 | Command Prompt and PowerShell: go to another folder with `cd` | The address above the terminal follows. The tab keeps its name, "Command Prompt" or "Windows PowerShell" | The address stays |
| 22a | In a Command Prompt tab type `dir` and Enter, then half a word, and press "Clear" in the row of buttons above | The tab is empty but for the prompt, and there is nothing to scroll back to | The screen stays full, or `cls` stands there and did not run |
| 22b | In a PowerShell tab type `alpha beta gamma` without Enter, then Ctrl+Backspace | "gamma" is gone | Only its last letter is, or strange characters appear |

**Pins and Windows+E, and S3 in 0.1.3.** If you came for one of the four things you asked for, do its steps first: the bar
at the top is 2 and 23, the pins are 24 to 27, Windows+E is 28 and 29, and S3 is 30 to 38, which need 0.1.3.

| | Do this | Right | Wrong |
| --- | --- | --- | --- |
| 23 | Settings, About, "Copy diagnostic info" | It says "Window background solid: Windows is older than Windows 11 22H2" | Anything else about the background |
| 24 | Compare Bex's Pinned with Quick access in File Explorer. Pin a folder there, and click on Bex | The same folders, those with a pin mark, and the new one within two seconds | Missing ones, or folders that are only often used |
| 25 | The same on a PC where a pinned folder is on a server that is switched off | The other pins appear | None appear |
| 26 | On a PC with Clover: compare Bex's Pinned with the bookmarks in Clover | Those that are folders are there. More than ten that are in no bookmark folder sit in one closed row, "Clover bookmarks" | None are there |
| 27 | If pins or bookmarks are missing: Settings, About, "Copy diagnostic info", and send it. It names no folder of yours | A line "Quick access has 19 items: 6 pinned", and one that says which part of Clover's folder isn't there | No such line, or all items "don't say" whether they are pinned |
| 28 | Ask IT first. Then Settings, Startup, turn on "Open Bex with Win+E". Press Windows+E, and click File Explorer on the taskbar. Turn it off and do both again | With it on, Windows+E opens a new window of Bex. With it off, both open File Explorer | An error box, or File Explorer doesn't come back. We don't know yet what the taskbar button does on Windows 10 while it is on: write it down |
| 29 | With it on: open File Explorer from Start, and with "Open in File Explorer" in the menu of the three dots in Bex. Turn it off again before `bex.exe` is deleted or moved away | File Explorer opens, both times | Bex opens, or nothing |
| 29a | With 28 off again: close Bex, rename its data folder `%LOCALAPPDATA%\Bex`, and start `bex.exe` from a folder on this PC. Afterwards close it, delete the new `Bex` folder there and give the old one its name back | A card along the lower edge, above the status bar: two drawn keys "Win" and "E", "Win+E can open Bex instead of File Explorer.", "Open Bex with Win+E" and "Not now". The list has the keyboard: arrow keys move in it at once. After "Not now" and another start the card doesn't come back. This card was never seen on Windows 10 | No card, a card with holes or without borders, or arrow keys that do nothing |
| 30 | S3 locations, "Add S3 location": type the endpoint and the two keys, nothing else. "Test connection", then "Add", and open it | Files are listed. Nobody has to decide anything, find a button or have a file. If Windows doesn't know the certificate, a notice above the list says why, and that Bex has remembered it | A page instead of files. Press "Show certificate…" there, then "Copy details" (on a page about encryption "Copy details" is on the page itself), and send that text, with a picture of the page. It has no keys, no passwords and nothing from a bucket |
| 31 | If there is such a notice: "Show certificate…", and compare the SHA-256 with IT. Then "Copy details" there, and paste into Notepad | A window with the server's name and Windows' reason. The text's first line names Windows 10 build 19045, "This PC offered" has TLS 1.2 without TLS 1.3, and at the end it says what Bex remembered or fetched, when and why | No window, empty rows, or TLS 1.3 in the list. Send the text |
| 32 | Close the notice with its cross. Close Bex, open it and the location again | Files, and no notice | The notice is back, or it asks something |
| 33 | Copy a file from that location to the PC, and one back | Both arrive | "The certificate of … isn't trusted", although the list worked a moment ago |
| 34 | Right-click the location in the pane at the left, Properties | "Trusted certificate", with "Remembered by Bex on", the day and why, below it, or "Fetched certificate" with the server it came from; or neither, if Windows accepts the server by itself. Write down which | A notice above the list spoke of it, and there is nothing here |
| 35 | "Forget" there | The location stops: a page about the certificate, with "Show certificate…". After "Trust this certificate" the files are back | Files are still listed after F5. (If only a "Fetched certificate" was forgotten, Windows may have it from another program by now) |
| 36 | "Show certificate…" of any refusal, then "Copy details", and look for "Windows was asked with" | "SCH_CREDENTIALS" | "SCHANNEL_CRED, after it refused …": S3 works all the same. Send that line, please: nobody has seen it yet |
| 36a | Settings, S3 locations, "A certificate Windows doesn't know": "Ask me first". Remove the location, and add it again | A page with "Show certificate…", and nothing listed before you trust it. Put the setting back | Files are listed at once, although Windows doesn't know the certificate |
| 37 | "Choose certificate…" with a file from IT: one `.pem` that holds the company's root certificate and the one in between | Files are listed | "one in between is missing, or it is the wrong file": the file has only the root, or belongs to another server |
| 37a | Some weeks later, when IT has renewed the server's certificate | Files, and at most a notice "has a new certificate from the same authority". If the server made its certificate itself, a red page: ask IT, then trust the new one | A red page although the same authority issued it. Send "Copy details": the server may not send its issuer's certificate, and then Bex can't know |
| 38 | If the tab says "Can't make a secure connection": press "Copy details" on that page | "The server ended it" or "Windows says" has a reason, and there is no button to trust anything | The pane at the left says "Not trusted" for it |

**How long the first start takes, and why.** Before Windows runs a program it has never seen, it asks Microsoft's servers
about it, and without internet it waits. On our Windows 11 test PCs that was 24 to 80 seconds, from five waits
([first-start-warning.md, section 11](../research/first-start-warning.md#11-the-wait-at-the-first-start)). Which of them
Windows 10 has, nobody has seen: "Expected" below is reasoned from Microsoft's pages. The steps take ten minutes. They matter
most on a PC **without** internet, and are useful on any. Ask IT first: they make three copies of `bex.exe` that Windows has not
seen, which security software may report.

Have `bex.exe` on the PC's own disk and close Bex. Open PowerShell from the Start menu (not as administrator, and not in a tab
of Bex), and paste this. Change the path in the first line if `bex.exe` is somewhere else:

```powershell
$from = "$HOME\Downloads\bex.exe"
$to = "$env:TEMP\BexFirst"; New-Item -ItemType Directory -Force $to | Out-Null
function New-Bex($name, $zone) {
  $b = [IO.File]::ReadAllBytes($from); $r = New-Object byte[] 64; (New-Object Random).NextBytes($r)
  $f = [IO.File]::Create("$to\$name.exe"); $f.Write($b, 0, $b.Length); $f.Write($r, 0, 64); $f.Close()
  if ($zone) { Set-Content "$to\$name.exe" -Stream Zone.Identifier -Value '[ZoneTransfer]', "ZoneId=$zone" }
}
function Start-Bex($name) {
  $w = [Diagnostics.Stopwatch]::StartNew(); & "$to\$name.exe"
  "{0:N1} s until Windows let {1} start" -f $w.Elapsed.TotalSeconds, $name
}
```

`New-Bex` makes a copy with 64 random bytes at its end, so that Windows has never seen it; with a `3` after the name it also
gets the mark of a downloaded file. **Close Bex after each start.** Steps 39 to 43 were run like this on a Windows 11 test
PC with internet: 1.9 seconds for step 41, 2.9 for step 42, and 0.0 for each second start. If PowerShell refuses this because the company restricts
it, do steps 39, 44 and 45 with a freshly downloaded `bex.exe` and a watch.

| | Do this | Expected on Windows 10 | It says something else |
| --- | --- | --- | --- |
| 39 | `foreach ($n in 'wdcp.microsoft.com', 'wdcpalt.microsoft.com', 'checkappexec.microsoft.com', 'sfdataservice.microsoft.com') { $w = [Diagnostics.Stopwatch]::StartNew(); $r = Test-NetConnection $n -Port 443; "{0}: name found {1}, connected {2}, {3:N0} s" -f $n, [bool]$r.RemoteAddress, $r.TcpTestSucceeded, $w.Elapsed.TotalSeconds }` | Connected: the PC has internet, and all waits below should be short. Name not found, at once: short too. Not connected after 20 to 30 seconds: the waits below should be there | Name found, and not connected within a few seconds: the network refuses. Then the waits around the blue window (steps 44 and 45) should be short, and step 42 still waits. Name not found, but only after several seconds: the name server doesn't answer, and the waits may differ from start to start. Write down all lines |
| 40 | `Get-MpComputerStatus \| Select-Object AMRunningMode, RealTimeProtectionEnabled; Get-MpPreference \| Select-Object MAPSReporting` | `Normal`, `True`, and `2` (cloud protection on) | Another mode, or an error: another antivirus does the work, and its waits are its own. Note its name from Windows Security. `0`: cloud protection is off, so step 42 should not wait |
| 41 | `New-Bex one; Start-Bex one` and, after closing Bex, `Start-Bex one` again | 1 to 2 seconds, then almost nothing. Windows 10 has no Smart App Control, which was the 24 seconds on our PCs | 8 seconds or more: Windows 10, or the antivirus, has a wait that we don't know. This is the most important answer on this page |
| 42 | `New-Bex two 3; Start-Bex two` | Without internet about 10 seconds more than step 41: Defender's check of downloaded files. Perhaps a small notice "Security scan required" | No difference to step 41: Defender doesn't hold it here |
| 43 | Close Bex, `Start-Bex two` again | Almost nothing: Defender asks once per file | It waits again |
| 44 | Close Bex. `New-Bex three 3; explorer $to`. **Double-click** `three` in that window and start a watch. When a blue window comes, note the time, press **Run** at once, and note when Bex is there. (If it says "Windows protected your PC": More info, Run anyway) | Without internet, where step 39 took 20 to 30 seconds: about 20 seconds to the blue window, and 30 after Run. Ours: 22 and 60, with the 24 of Windows 11 in it | No blue window: note that too, and what comes instead |
| 45 | Close Bex, double-click `three` once more, with the watch | The blue window and its waits again, without Defender's 10 seconds: about 20 before it and 20 after Run. The 20 after Run are a question to `sfdataservice.microsoft.com`, and nobody knows whether Windows 10 asks it | It starts at once: then Windows 10 remembers the answer, and Windows 11 doesn't |
| 46 | Close Bex. In that folder right-click `three`, Properties, tick "Unblock", OK, and double-click it | It starts at once, without a question | It still asks or waits. If there is no "Unblock", IT has hidden it |

At the end close Bex, and run `Remove-Item $to -Recurse`. If it says that a file is in use, a copy still runs: end `one`, `two` and
`three` in the Task Manager and run it again. If Bex offered to open with Win+E, "Not now" was the right answer:
these copies are gone now.

If IT tries what [the README](../../README.md#getting-it) says about the name server, on one PC: restart that PC, then do steps 39, 42 and 44 again
with new names in place of `two` and `three`. Expected: a few seconds each.

**Before you measure with the benchmark kit**: the build from `winver` should be 19045.3448 or higher. Below that, and on
LTSC 2019, Windows can't say how much memory is private, and "0.0 MB private" in the table of an older kit means "not
known". With such a kit, don't click into the black window while it runs: Windows 10 then holds the program until a key is
pressed. Kits from 24 December 16:20 on have neither fault.

## What differs, and what Bex does

| Bex uses | On Windows 10 | What Bex does | Known from |
| --- | --- | --- | --- |
| 560 functions of 40 DLLs | All there, on 1809 too. One missing function, and Bex would not start | `tools/check-imports` compares every build with what the DLLs of 1809 and 22H2 export, and `tools/build-win` fails if one is missing | The DLLs of both, from Microsoft's symbol server |
| Mica behind the tabs and the address | Not there before Windows 11 22H2 (22621). What isn't painted is see-through | A solid colour wherever Mica can't be, chosen by the build of Windows, and also where something takes the Mica away. Since 0.1.1. In an older package: turn "Transparency effects" off | A person saw it. GPUI's `window.rs`, Microsoft's page on `DWM_SYSTEMBACKDROP_TYPE` |
| Segoe Fluent Icons | Not installed | Segoe MDL2 Assets, chosen by asking for the font. It lacks two of 83: `Extract` and `Hide` have a substitute there, and a test holds every glyph against Microsoft's list | Microsoft's list; the fonts' own tables up to 1.78. Nobody has read the font of 22H2 (1.82) |
| Segoe UI Variable, Cascadia Mono | Not installed | Segoe UI and Consolas, chosen the same way. 12 px text is 3 to 4 percent narrower | Microsoft's font lists; the fonts' tables |
| WebView2, for web pages | Comes with Edge, Office or an update. A PC without internet may have none or an old one. Bex needs about version 114 (June 2023) | Shows the source of the page and says why below it. The version is in `bex.log` | Microsoft's pages on distribution and versioning; `win/webview.rs` |
| Terminal: `CreatePseudoConsole` | The console is an older one. It ends every row it draws, says nothing of full-screen programs or the mouse, and keeps `ESC[3J` to itself | Rows that are full to the last cell are joined for copying, search and links. Asked by a sequence that the newer console sends first (`ESC[?9001h`), not by the version of Windows. The rest: next section | `conhost.exe` and its symbols of 22H2; Microsoft's source |
| Closing a terminal | `ClosePseudoConsole` waits until the output has been read (it doesn't on 24H2) | One thread reads to the end while another closes | Documentation, source |
| TLS for S3 | TLS 1.2 at most. A server that only speaks 1.3 can't be reached | Asks for 1.3 from build 20348 on, where it is finished. Otherwise it says what IT has to change on the server | Documentation. Seen on Windows 11 with TLS 1.3 switched off |
| `SCH_CREDENTIALS`, how Windows is asked for TLS | There since 1809, says Microsoft. .NET uses it on Windows 10, curl only from build 20348 on | If Windows refuses it, asks once more with `SCHANNEL_CRED`, the older one, with TLS 1.2. "Copy details" says which it was | Microsoft's page, the source of .NET and curl |
| Public root certificates | Windows, 10 and 11, puts one into the PC's store when it is first needed | Lets Windows look among those inside `crypt32.dll`, without going online (below) | `crypt32.dll` of 22H2 and 24H2 |
| `CopyFile2` with sparse copy and compressed traffic | The first is refused, on 1809 both | Copies again without them. A sparse file arrives at its full size | `kernelbase.dll` of both |
| Deleting with `FileDispositionInfoEx` | There | Older way where a server refuses it | Documentation, source |
| Dark native menus | There. Not on 1809: light menus | Asks for the build number, because the function has only a number | Source |
| Live changes of accent colour and text size | There. On 1809 one event is missing (`AnimationsEnabledChanged`), and the rest is lost with it | The event is optional, so the rest works without it | Microsoft's page; `windows.ui.dll` of both |
| Snap layouts at the maximize button, round corners, the thin line at the top edge | Not there | Nothing. That is how windows look on Windows 10 | GPUI's `events.rs`, `window.rs` |
| HEIF, AVIF, camera RAW | Extensions from the Store, often missing | "Windows needs the … to show this file." | Source |

## What stays different on Windows 10

- **Full-screen and mouse programs in a terminal** (`less`, `git log`, `vim` in Linux). The wheel moves Bex's own history,
  because the console doesn't say that such a program runs. The arrow keys and PageUp and PageDown work.
- **Closing a Linux tab with an open editor** doesn't ask, for the same reason. For Windows programs it does, because Bex
  finds their names.
- `clear` in Linux doesn't empty Bex's history. The command "Clear" of Bex does.
- **A line exactly as wide as the terminal**, such as a ruler, is always joined with the next one when it is copied. The
  console of Windows 11 does that by itself, but not each time: measured on 24H2, `cmd` 10 times of 10, PowerShell 7 of 15.
- **A copied line that is a guess.** Where a row ends in one space with words on both sides, Bex takes it for one line. A
  line of its own that is just one character shorter than the terminal can get the next one attached for that reason. And
  a long line is still cut where a row ends in two spaces, in a space after "...", or in a space right after the whole
  screen was drawn anew.
- **Shift+Enter** in PowerShell runs the command and doesn't begin a new line: the console can't be told of Shift there.
- **Ctrl+Backspace** deletes a word at the prompt of PowerShell, but one character in Command Prompt and in programs that
  run in either.
- On 1809 the picture of "Eject" is probably an empty box: the icon font of that time doesn't have it.

Shipping Microsoft's own newer console (`conpty.dll` and `OpenConsole.exe`, MIT) would cure the first three. It is two more
files, so it is a decision and not a fix.

## How the certificate flag was looked at

`third_party/schannel` had `CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE` to stay offline. In `crypt32.dll` of 22H2
(10.0.19041.6157) and 24H2 (10.0.26100.10248) that flag also skips the roots that are inside the file, so a server with a
certificate of a public authority was refused on every PC where no program had met that authority. The other flag,
`CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL`, is asked before Windows fetches the list and before it fetches a single root.

On a Windows 11 24H2 (a test VM), with the flags of Bex and from PowerShell, so not by Bex itself: of the certificates of 25
public servers, 20 were refused with the flag and all 25 accepted without it. Among the 20 were ones of GlobalSign,
Starfield, Certum, Actalis and SSL.com. Windows' own log of DNS questions, of all programs, had no question for
`ctldl.windowsupdate.com` in that time. The same on Windows 10 is read from its `crypt32.dll`, not run.

The policy "Turn off Automatic Root Certificates Update" hides those roots from every program, also from Bex. Then the
root has to be installed, or chosen in the S3 location.

## Checking without a Windows 10 PC

- `tools/check-imports <exe>` for what stops the start. It can't see interfaces of COM and WinRT that are missing: those
  are errors while running, and the code has to live with them.
- A Windows 11 VM that is made to use Segoe MDL2 Assets proves nothing about missing icons: Windows 11 has a newer version
  of that font, with both of the missing ones. The test in `crates/bex-ui/src/icons.rs` is the check.
- For the line below a web page: start Bex with `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER` set to an empty folder.
