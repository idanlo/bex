# Remote Desktop in Bex: the design

24 December 2026. This document decides how Remote Desktop comes into Bex. It rests on three studies in
`/Users/idanlo/.cache/bex/reports/remote-desktop/`: `study-control.md` (Windows' own Remote Desktop control),
`study-alternatives.md` (every other way) and `study-security.md` (what a company would demand).

**Nothing in this design has been run.** No Remote Desktop session has been opened by this project yet, with any
program. Section 8 is the plan for finding out, and section 10 lists what is unproven.

**How claims are marked.** `[measured]` means somebody on this project ran it and saw the result. `[read]` means
documentation, source code or a public report, with the link. `[inferred]` means a conclusion that nobody has tested.
A sentence that says what Bex will do is a decision and carries no mark. Every number that is a goal is called a
target; all targets here are `[inferred]`.

**Words used**

| Word | Meaning |
| --- | --- |
| Computer | A machine the person connects to. The interface says "computer", as Windows' own dialog does |
| mstsc | `mstsc.exe`, "Remote Desktop Connection", the program the person starts by hand today |
| The control | `mstscax.dll`, the part of Windows that draws a session. mstsc is a window around it, and other programs may use it too |
| Child window | A window that lives inside another window and is cut off at its edges |
| Main thread | Bex's thread that draws the interface and must never wait |
| Helper | A second process of the same `bex.exe`, started for one session and gone when the session ends |
| Slot | An empty child window that Bex owns. It marks the place in the tab where the session appears |
| Stage | The helper's window inside the slot. The control lives in it |

---

## 1. The answer

> Yes, a Remote Desktop session can be a tab in Bex: Windows 11 already contains the part that draws a session, and
> Microsoft's own connection manager uses it to show sessions inside its window. You get the saved computers first: add a
> computer once, or take over the ones you already used, then connect with one click or by typing a few letters, and the
> session opens in the Remote Desktop window you know today. From the same entry you can also open that computer's shared
> folders in Bex. The tab comes after that, and only if a test between two computers passes, because we have not yet seen
> a session draw and take keys correctly inside Bex's kind of window. Two things at your company can get in the way:
> Windows may still ask for the password each time, because some company settings block saved ones, and a session inside
> Bex can set off a security alert, so your IT department should hear about it before you turn the tab on.

Where the facts in it come from: the control is in System32 on every Windows 11 release [read, a public index of Windows
files, study-control.md section 1]. Microsoft's Remote Desktop Connection Manager shows sessions in its own window
[[read](https://learn.microsoft.com/en-us/sysinternals/downloads/rdcman)]. The password limit is Credential Guard
[[read](https://learn.microsoft.com/en-us/windows/security/identity-protection/credential-guard/considerations-known-issues)].
The alert is a public detection rule that rates any unlisted program connecting to the Remote Desktop port as "high"
[[read](https://github.com/SigmaHQ/sigma/blob/master/rules/windows/network_connection/net_connection_win_rdp_outbound_over_non_standard_tools.yml)].

### The decisions in one table

| Question | Decision |
| --- | --- |
| What ships first | Saved computers that open in mstsc, started as `mstsc.exe /v:<address>` |
| Can a session be a tab | Yes, as the second step, if questions 2 to 7 of section 8 pass |
| Where the control runs | In a helper process, one per session, never in the `bex.exe` that draws the window |
| How the session gets into the tab | The helper's stage sits inside a slot that Bex owns. Bex moves, cuts and hides only its own slot |
| If the test fails | There is no tab. Bex stays with mstsc. We do not build a third variant (a helper with a window of its own), because it would look like mstsc and still raise the security alert |
| Passwords | Bex never asks for, stores or passes on a password. Windows does all of it |
| Generated `.rdp` files | Never. Windows shows a warning at each one since April 2026 |
| A Remote Desktop client of our own (IronRDP, FreeRDP) | No |

---

## 2. What the first version contains, and what waits

### 2.1 In the first version

1. **Saved computers** in a "Remote Desktop" section of the navigation pane, with one level of groups.
2. **Connect with one click.** Click or Enter starts mstsc for that computer. If Bex already opened a window to it, that
   window comes to the front instead.
3. **Connect by typing.** In the command palette (Ctrl+Shift+P), "dc1" and Enter is enough. A name that isn't saved can be
   connected to as well. Typing `mstsc dc1-files` into the address bar or the palette does the same, because that is what
   the person's fingers already know.
4. **"Add computers you used recently…"** reads the names that mstsc itself remembers, so the list is nearly full after one
   dialog.
5. **"Add to Remote Desktop"** in the menu of `.rdp` files. Bex reads such a file as data and never opens it for this.
6. **The computer's files.** "Open shared folders" goes to `\\dc1-files`, and "Open drive C" to `\\dc1-files\c$`, as ordinary
   network folders. This is nearly free, because network folders are already a main feature of version 1.

### 2.2 What waits, and for what

| Later | Waits for |
| --- | --- |
| A session as a tab (sections 3 and 4) | The prototype |
| A terminal on the computer ("PowerShell on dc1-files", "ssh to dc1-files") | The tab release. It is one command typed into a normal terminal tab. PowerShell remoting is off on ordinary Windows and on for Windows Server [read, study-alternatives.md section 6] |
| Sharing chosen per computer (clipboard, single drives, printers) | The tab. mstsc has no switches for these [[read](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/mstsc)]; until then the person's own last mstsc settings apply |
| Saved entries that open an `.rdp` file from IT unchanged | The person's answer to question 4 in section 9 |
| Adding many computers at once (`server[01-20]`), lists from RDCMan or mRemoteNG, "connect when it is back" | Someone asking for them |
| Particular monitors, for example two of three | The tab release, if wanted |
| Sign-in with a web account | Not planned. The person's PCs have no internet, and that sign-in needs it [inferred] |

Not planned at all: previews of running sessions, status by ping, port scans, settings inherited through several levels of
folders. They cost idle work or attention and nobody asked for them.

### 2.3 What is stored, and where

A new file, `computers.json`, in Bex's data folder, written like the others (off the main thread, delayed by 500 ms, to a
temporary name and then renamed). It is not part of `connections.json`, because that file belongs to S3.

```json
{ "computers": [
  { "id": "c-51f0a2", "name": "dc1-files", "address": "dc1-files.corp.example", "group": "Datacenter 1",
    "window": "as-last-time", "gateway": null, "admin_session": false, "always_ask": false, "windows_sign_in": false }
]}
```

| Field | Rules |
| --- | --- |
| `id` | Random, never changes. Logs and tabs use it |
| `name` | What the list shows. Must be unique. Filled with the first part of the address until edited |
| `address` | Name or address, with a port only when it isn't 3389. Letters, digits, `.`, `-`, `_`, `:` and `[ ]` only, never starting with `-` or `/` |
| `group` | Optional text. A group exists while a computer names it |
| `window` | `as-last-time`, `full-screen`, `all-monitors`, or a size in pixels |
| `gateway` | Address of a company gateway, or nothing |
| `admin_session`, `always_ask`, `windows_sign_in` | The switches `/admin`, `/prompt`, `/remoteGuard` |

The file never holds a password and Bex never writes one anywhere for Remote Desktop. A user name is not stored in the first
version, because mstsc has no switch for it and a field that does nothing would be a lie. The tab release adds `user` and
`open_in`.

**The address is checked once, when it enters Bex**, and kept in a type that cannot hold anything else. Names come from
imported files too, and an unchecked "address" could add switches to the command line.

### 2.4 Adding and importing

**"Add computer" dialog**

| Field | Rules |
| --- | --- |
| Computer | The address. Hint: "Name or address, for example dc1-files.corp.example" |
| Name | Filled from Computer until edited |
| Group | Optional. A text box that suggests the existing groups |
| Window | "Same as last time" · "Full screen" · "All monitors" · "A size…" |
| More options | "Gateway", "Connect to the administration session", "Always ask for the password", "Use my Windows sign-in, and never send my password" |

- Below the fields: "Windows asks for the password. Bex never sees it."
- The last option has an explanation: "Works with computers in your company's domain that allow it. You aren't asked for a
  password." Behind it is Remote Credential Guard
  [[read](https://learn.microsoft.com/en-us/windows/security/identity-protection/remote-credential-guard)].
- Buttons: "Add" and "Cancel". When editing: "Save" and "Cancel".
- Not an address: "“dc1 files” isn't a computer name or address." Already saved: "dc1-files is already in the list."

**"Add computers you used recently"** lists the names found under `HKCU\Software\Microsoft\Terminal Server Client`
(`Default\MRU0` to `MRU9`, and the names below `Servers`)
[[read](https://learn.microsoft.com/en-us/troubleshoot/windows-server/remote/remove-entries-from-remote-desktop-connection-computer)],
all ticked, without those already saved. Bex reads this only when the person opens the dialog, and never changes it. Empty:
"Remote Desktop Connection hasn't been used on this PC yet."

**"Add to Remote Desktop"** reads at most 256 KB, in UTF-16 or UTF-8, and takes the address, the port, the window setting and,
from the tab release on, the user name. A gateway is shown and asked about. Everything else is dropped, and the message says
what: "Added dc1-files. The file also asked for your drives and clipboard. These are off." Files that start a single remote
program, or whose second address differs from the first, are refused: "“app.rdp” starts a single program. Open it with
Remote Desktop Connection." The full list of accepted lines is in study-security.md section 7.3. Double-clicking an `.rdp`
file still hands it to Windows, unchanged.

### 2.5 The section in the navigation pane

It sits after "This PC" and before "S3". Groups come first, then computers without a group, both in name order; the order
never changes by itself. "Add computer…" is always last. While the list is empty, "Add computers you used recently…" is
shown above it.

| Item | Menu |
| --- | --- |
| Computer | Connect — Open shared folders · Open drive C — Copy address · Edit… · Remove… |
| Computer whose window is open | Show window · Connect again — then the same |
| Group | Rename… · Ungroup |
| Header | Add computer… · Add computers you used recently… |

- A single click connects, although a wrong click costs a window. The person asked for one click. A second click while
  the first is starting does nothing.
- A computer whose window Bex opened shows "Open" at the right end of its row. Windows tells Bex when that process ends, so
  nothing polls.
- The row's tooltip and description give the real address: "dc1-files.corp.example". A label must never be the only thing seen.
- Removing asks: "Remove “dc1-files” from Bex? The computer, and passwords saved in Windows, stay as they are." with "Remove"
  and "Cancel".

### 2.6 What the person sees when connecting with mstsc

| Moment | Bex shows |
| --- | --- |
| Click, or Enter | Next frame: "Opening dc1-files…" in the status bar |
| mstsc's window appears | The text goes away. The row says "Open" |
| Windows refuses to start it | "Windows didn't start Remote Desktop Connection. Windows says: *text* (0x800704EC)." with "Try again" |
| "Open drive C" is refused | "Drive C on dc1-files needs an administrator account on that computer." with "Sign in" |
| Bex runs as administrator | Connect is disabled: "Remote Desktop isn't available in an administrator window. Open Bex normally." |

Bex cannot say why an mstsc session failed. mstsc explains that in its own window, as today.

**How it is started.** On a worker thread, with the full path `%SystemRoot%\System32\mstsc.exe` as the program, the system
folder as the working folder, no inherited handles, and arguments built from the checked fields. mstsc is not tied to Bex:
closing Bex leaves the sessions open.

**Why `/v:` and not a file.** Since the April 2026 update (CVE-2026-26151) every opened `.rdp` file shows a security dialog
with all sharing off, while "if you type a computer name directly … the experience is unchanged"
[[read](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/remotepc/understanding-security-warnings)].
Users report that `/v:` shows no dialog either [[read](https://github.com/1Remote/1Remote/issues/1089)]. It is the first
prototype question.

---

## 3. The parts

### 3.1 Crates

Two new crates, following section 3 of `architecture.md`:

| Crate | Place in the list | Owns |
| --- | --- | --- |
| `bex-remote` | After `bex-term`, with the engines. No GPUI | The computer record and the checked address, the `.rdp` reader, the list of recent computers, starting and finding mstsc, and from the tab release on both ends of the helper: the part that starts and watches it, and the part that runs inside it. The control's COM code is in its `win` module, because it belongs to this engine alone |
| `bex-remote-ui` | After `bex-s3-ui` | The navigation section, the dialogs, the palette rows, the commands, the tab |

What other owners are asked for, as small as possible:

| Crate | Request |
| --- | --- |
| `bex-settings` | `computers.json` as one more `Document` |
| `bex-platform` | `ChildSlot`: create, place, cut holes, show, hide, enable a child window of Bex. The HTML preview needs the same thing, so it should exist once |
| `bex-workbench` | The rectangles of all open overlays with an event when they change, and a notice when the mouse is pressed anywhere in Bex's own drawing |
| The palette and address bar | A way for a crate to add rows and to claim `mstsc …` |
| `bex-app` | One check at the very start of `main`: with `--remote-session`, run the helper and nothing else |

`architecture.md` needs: a row in section 2 for this decision, the two crates, the threads below, `computers.json`, and a
sentence in the "No internet" rule. That rule allows traffic only to file shares and S3 endpoints the user named; computers the
user connects to must be added.

### 3.2 The variant chosen: a helper whose window sits in the tab

The control could run in the `bex.exe` that draws the window, or in a helper. **The helper is chosen**, for one reason above
all: closing a session can block for good. A program that hosts the control hung inside `InPlaceDeactivate` on Windows 11
24H2 [[read](https://github.com/FilipB97/Waypoint/issues/238), its author did not reproduce it]. A stuck thread inside Bex cannot
be ended safely. A stuck process can. The helper also keeps the control's crashes, leaks and memory out of the explorer.

**The helper alone does not make Bex safe from a hang.** When a window of one process is a child of another process's window,
Windows joins the keyboard and mouse queues of both threads
[[read](https://devblogs.microsoft.com/oldnewthing/20130412-00/?p=4683)]. A stuck helper can then stop keys and clicks from
reaching Bex. Firefox had this with its plug-ins [[read](https://bugzilla.mozilla.org/show_bug.cgi?id=818059)]. Two things
answer it, and both are new parts of this design:

1. **The slot.** Bex never touches a window that belongs to the helper. It owns an empty child window, the slot, on its own
   main thread, and the stage lives inside that. Moving, cutting and hiding the slot sends messages only to the slot. Chrome
   did exactly this for plug-ins in another process. Its source says: "We move the intermediate parent window which doesn't
   result in cross-process synchronous Windows messages"
   [[read](https://chromium.googlesource.com/chromium/src.git/+/20.0.1111.0/content/browser/renderer_host/render_widget_host_view_win.cc)].
2. **The watchdog.** A background thread of Bex, not the main thread, notices a stuck helper and ends it (section 3.5).

**For this choice to stand, the prototype must show** that a session draws inside a slot in a window like GPUI's, that every
call on the slot returns at once while the helper is stuck, that ending the helper gives Bex its keys and clicks back, and that
Bex can take the keyboard out of the session. These are questions 2 to 7 in section 8.

### 3.3 What runs where

```
bex.exe  (draws the window, opens no Remote Desktop connection, never loads the control)
  main thread             GPUI, the tab, the slot. Sends requests into a mailbox and never waits
  bex-remote-launch       starts mstsc and helpers, finds and raises windows. Ends 5 s after its last job
  bex-remote-write-<n>    one per session: takes the newest request from the mailbox, writes it to the pipe
  bex-remote-read-<n>     one per session: reads the pipe, hands events to the main thread through a channel
  bex-remote-watch        one for all sessions, only while a session exists

bex.exe --remote-session  (one per session, held in a job so that it cannot outlive Bex)
  control thread          COM and a message loop. Creates the stage and the control. All calls to the control are here
  pipe thread             reads requests and posts them to the control thread, writes events
  the control's own threads
```

The helper is the same file, not a second exe: one program to explain, one entry in a company's allow list, and the "one exe"
rule holds. It is started by full path with two private pipe ends that only it inherits. The command line carries their numbers
and never an address, a user name or an option. Without the pipes it exits. It looks for DLLs only in the system folder, and
it refuses to run as administrator.

### 3.4 How they talk

Short messages of a fixed set of types, encoded as JSON with a length in front. Both ends are the same build, so there is
nothing to version.

| From Bex | From the helper |
| --- | --- |
| `Start` (address, options, the slot's window, size, scale) | `Ready`, `Connecting`, `Connected`, `SignedIn` |
| `Place` (width, height, scale). Only the newest one waiting is sent | `Size` (what the remote desktop now has, and whether it is scaled) |
| `Front` (yes or no) | `Asking`, `Answered`: Windows shows a question of its own |
| `TakeKeyboard`, `LeaveKeyboard` | `KeyboardIsHere`, `KeyboardLeft`, `BexKey` (which one) |
| `FullScreen` (yes or no), `SendKeys` | `FullScreen` (yes or no) |
| `ShareClipboard` | `Reconnecting` (try, of how many), `Reconnected` |
| `Ping` (number) | `Pong` (number), answered by the control thread |
| `Close` | `Ended` (code, extended code, Windows' own sentence), `Failed` (step, code) |

### 3.5 When the helper hangs or dies

**It dies.** The pipe breaks, the read thread reports it, and the tab shows "Remote Desktop stopped unexpectedly." with
"Connect again". Nothing else in Bex is affected.

**It hangs.** `Ping` goes through the helper's pipe thread to its control thread, which must answer. Three seconds without an
answer means stuck. The watch thread then ends the process. Windows removes its windows, the queues separate, and the tab says:
"The session with dc1-files stopped responding, so Bex closed it. Programs there usually keep running." with "Connect again".
The worst case is that keys and clicks in Bex pause for about four seconds [inferred, question 4].

The watchdog is the one thing in this design that ticks, once a second, and `architecture.md` says nothing may. It is allowed
under these limits: it runs only while a session exists and a Bex window that contains one is the active window; it never runs
on the main thread; without a session there is no such thread.

**After ending a helper, Bex checks that its own window still accepts input.** A Windows password dialog can switch off the
window it belongs to. If the helper dies while such a dialog is open, nobody switches it on again [inferred].

**Closing a tab.** The tab disappears in the next frame. The helper is asked to close and has five seconds; then it is ended.
The slot is removed only after the helper's process is gone, because removing a window also sends messages to the windows inside
it [[read](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features)], and those would wait for a stuck helper.
Closing the whole Bex window hides it at once and then follows the same order.

### 3.6 How the main thread never waits

- It never calls the control, never starts a process, never writes to a pipe and never waits for an answer.
- The only windows it touches are its own. Moving or hiding the slot is a local call [read, Chrome's source above; question 4
  measures it].
- **It never calls `SetFocus` to take the keyboard back.** That call sends a message to the window that loses the keyboard and
  waits for it [[read](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setfocus); the waiting is
  inferred]. The helper makes the call instead, and it is the helper that waits, for Bex.

---

## 4. The session tab

### 4.1 Placing it

The slot covers exactly the content area of the tab: below the command bar, right of the navigation pane, above the status
bar. A `canvas` element in the tab reports its rectangle, multiplied by the window's scale. When it changes, and only then, Bex
moves the slot. The stage always starts at 0,0 in the slot.

**The drawing problem.** An ordinary child window draws into a hidden picture that Windows keeps for the top-level window.
GPUI asks Windows not to keep one (`WS_EX_NOREDIRECTIONBITMAP`) [read: GPUI source at the pinned commit, `window.rs`]. The same
setting in Chrome 139 made another program's ActiveX control invisible, and the cure was to make the child window *layered*,
which gives it a picture of its own
[[read](https://groups.google.com/a/chromium.org/g/chromium-dev/c/hIJazxXfUD4)]. So the slot gets `WS_EX_LAYERED` with full
opacity. Bex's manifest already names Windows 10 and 11 as supported [read: the workbench branch], which such child windows are
said to need [inferred]. Whether it works with this control is question 3.

**One correction to what was believed.** The task for this design said that a child window over GPUI "works and was measured
with WebView2". `docs/research/preview.md` section 12 says otherwise: WebView2's speed and memory were measured, but "WebView2
or any child window inside a GPUI window" was "not tested at all". This design therefore treats it as unproven.

### 4.2 When something of Bex must appear over the session

GPUI draws behind child windows [read: `directx_renderer.rs`], so a menu that reaches over the session would be hidden. The
answer is **a hole**: Bex cuts the menu's rectangle out of the slot with `SetWindowRgn`, and GPUI's drawing shows through. "The
system does not display any portion of a window that lies outside of the window region"
[[read](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowrgn)]. The session keeps running and
nothing moves. Chrome cut rectangles out of its plug-in windows in the same way [read, same source file as above]. No picture of the session
is ever taken, which the security study also asks for.

| Over the session | What happens |
| --- | --- |
| Menu, flyout, command palette | A hole of its exact shape. The slot is disabled, so a click on the session goes to Bex, closes the menu and does nothing else, as ux-spec.md section 12 demands. Windows passes clicks on a disabled child window to its parent [[read](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features)] |
| Tooltip, "Undo" message | A hole. The slot stays enabled |
| Dialog of Bex | A hole, and the slot is disabled. The rest of the session is not darkened, because Bex cannot draw there |
| Windows' own dialog (password, certificate, security) | An ordinary window on top. Nothing to do |
| Dragging files or a tab across it | The dragged picture is hidden there, and the session accepts no drop in this version |

- Over a session, menus open without the fade. Otherwise the person would see the empty tab through the half-drawn menu.
- The menu loses its shadow where the hole ends. That is accepted.
- The order is: draw the menu and cut the hole in the same frame, ask the helper to leave the keyboard, and disable the slot when
  it has. Disabling a window whose inside has the keyboard would make Windows take it away by force, and that could wait for
  the helper.

If holes don't work with a layered slot (question 10), the fallback is to hide the session while a menu is open and show the tab's
background. It is uglier and always works.

### 4.3 Switching tabs

1. **Leaving.** The slot's region becomes empty in the same frame, so the picture is gone at once, also when the helper is
   slow. Then the helper gives up the keyboard. Then the slot is hidden. The order matters: a window that is hidden while it has the
   keyboard can leave no window with the keyboard at all [read, study-control.md section 5.6].
2. **While hidden.** The session stays connected. The helper is told `Front: no`, shares no clipboard and draws nothing. Whether the
   control then also stops decoding is not documented; the protocol has a message for it that clients typically send when minimized
   [[read](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/79202daa-76b8-4a09-ac67-fc3cae7d895f)].
   Question 16 measures it.
3. **Coming back.** The slot is shown, its region restored, and the helper repaints the stage, because the control does not do so by
   itself [read, study-control.md section 6.3]. If the session had the keyboard when the person left, it gets it again.

"Duplicate tab" and "Open in new window" are left out of a session's tab menu. A second connection with the same account would
take the session away from the first [inferred].

### 4.4 The size of the remote desktop

| Situation | What happens |
| --- | --- |
| Connecting | The remote desktop is created with the tab's size and the monitor's scale |
| While the person drags the window or a splitter | Only the slot and stage change size. The picture stays at the top left, and new space is plain background |
| 250 ms after the last change | The new size is sent once with `UpdateSessionDisplaySettings`. Width even, both sides at least 200 and at most 8192 [[read](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpedisp/)] |
| Shortly after sign-in | Compared once and corrected. The call can fail for some seconds; it is repeated every 250 ms for at most 5 s. Chrome's remote desktop does the same [[read](https://chromium.googlesource.com/chromium/src/+/80.0.3987.116/remoting/host/win/rdp_client_window.cc)] |
| The tab is smaller than 1024 × 640 | The remote desktop stays at 1024 × 640 and the picture is scaled down. Otherwise a small Bex window would rearrange the windows on the remote computer |
| The remote computer can't change its size (older than Windows 8.1 or Server 2012 R2 [read, same page]) | The picture is scaled to fit. The status bar says "Scaled to 84%" |
| Bex moves to a monitor with another scale | The new scale is sent with the new size |

### 4.5 Full screen, and more than one monitor

- **"Full screen"** in the command bar, or Ctrl+Alt+Break, fills the monitor that shows most of the Bex window. Microsoft's own full
  screen is used, with its connection bar and the computer's name in it, so it behaves exactly like mstsc. Microsoft writes that
  most programs should do it this way
  [[read](https://learn.microsoft.com/en-us/windows/win32/termserv/imstscadvancedsettings-containerhandledfullscreen)].
- Meanwhile the tab says "dc1-files is in full screen." with "Bring it back". On a second monitor Bex stays usable.
- **A tab uses one monitor.** A desktop across all monitors must be asked for before connecting [read], and it makes no sense in a
  tab. A computer set to "All monitors" always opens in mstsc, whatever the setting says.
- **"Open on all monitors"** in the tab's menu ends the connection of the tab and starts mstsc with `/multimon`. Windows picks up
  the same remote session, so programs stay open [inferred, normal for Remote Desktop].

### 4.6 The keyboard

The rule in one sentence, which the settings page also shows: **"Everything you type goes to the remote computer, except Ctrl+Tab
and Ctrl+Alt+Home."**

| Keys, while the session has the keyboard in a tab | Go to |
| --- | --- |
| Ctrl+Tab, Ctrl+Shift+Tab | Bex: next and previous tab |
| **Ctrl+Alt+Home** | Bex: takes the keyboard back. After this every shortcut of Bex works, and Enter returns to the session |
| Ctrl+Alt+Break | The control: full screen on and off |
| Alt+Tab, the Windows key and its combinations, Ctrl+Alt+Del | This PC, as in an mstsc window today |
| Ctrl+Alt+End | The remote computer, as Ctrl+Alt+Del |
| Alt+Page Up, Alt+Home, Alt+Insert, Alt+Delete | The remote computer, as Alt+Tab, Start, Alt+Esc and the window menu [[read](https://learn.microsoft.com/en-us/windows/win32/termserv/terminal-services-shortcut-keys)] |
| Everything else, including Ctrl+W, Ctrl+T, Ctrl+Shift+P, Ctrl+Shift+W, F6, F11 and Alt+F4 | The remote computer |

The rows about Windows' own combinations and the replacement keys are [read, same page]. That every other key, Alt+F4 among them,
reaches the remote computer from a tab is [inferred]; question 5 logs it.

In full screen nothing belongs to Bex. Windows keys then go to the remote computer, and Ctrl+Alt+Home opens the connection bar.

Why so few keys: a remote browser, editor and Explorer use the same shortcuts as Bex. A list that is longer than two entries can't
be remembered, and Ctrl+Shift+W closing the wrong thing costs more than one extra key press. Why Ctrl+Alt+Home: in mstsc it already
means "leave the session and go to the bar around it" [read, same page]. The control offers Ctrl+Alt+Left and Right for the same
purpose, but JetBrains editors use those for "back" and "forward"
[[read](https://www.jetbrains.com/help/idea/navigating-through-the-source-code.html)], and Intel's graphics software can turn the
screen with Ctrl+Alt+arrow keys when its hotkeys are on
[[read](https://community.intel.com/t5/Graphics/Ctrl-Alt-Arrow-Keys-do-not-rotate-the-screen/m-p/1555572), an answer from Intel's support].
They remain the fallback if question 5 fails.

A setting changes the first row: "Ctrl+Tab in a Remote Desktop tab": "Switches Bex tabs" (default) or "Goes to the remote computer".
"Send keys" in the command bar sends Ctrl+Alt+Del, Ctrl+Tab, Ctrl+Alt+Home and the Windows key to the remote computer by mouse.

**How Bex gets its keys.** The control takes keys through a window of its own (`IHWindowClass`) [read, Chrome's host above], from the
message loop that the helper runs. The helper looks at each key first. For one of Bex's keys it does not pass it on, gives the
keyboard to Bex, and only then reports the key. In that order the next letter typed cannot land in the session. No system-wide
keyboard hook is used; security products watch for those.

### 4.7 Who has the keyboard

The most repeated complaints about other managers are typing that goes nowhere after Alt+Tab, and typing that goes into a hidden
session [read, study-alternatives.md section 5.4]. Reading GPUI and Windows' documentation shows why Bex would have the same faults
without extra work:

| Fact | Consequence | What Bex does |
| --- | --- | --- |
| GPUI never calls `SetFocus`. A search of its Windows source finds no use [read: pinned commit] | After a click in the session, a click on Bex's own list or tabs would *not* bring the keyboard back | Any press in Bex's own drawing asks the helper to leave the keyboard |
| When a window becomes active, Windows gives the keyboard to that window, not to a window inside it [[read](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-activate)] | After Alt+Tab back to Bex, typing would not reach the session | Bex remembers that the session had the keyboard and gives it back |
| The remote computer saw Ctrl go down before Ctrl+Tab left | Ctrl could stay pressed there | The control must release held keys when it loses the keyboard. Question 5 checks it |

The status bar always says where typing goes: "Keyboard: dc1-files. Ctrl+Alt+Home for Bex." or "Keyboard: Bex. Press Enter for
dc1-files."

A session takes the keyboard only when its tab is in front and Bex's window is active. The control's own "take the keyboard when
connected" is switched off.

### 4.8 The frame around it

- **Tab:** the icon `E977` (PC1), and the computer's name as title. The tooltip is the address. While connecting or lost the tab
  looks the same: no moving icon.
- **Address bar:** "Remote Desktop > dc1-files". Back, Forward and Up are off. Typing a folder opens a folder tab.
- **Command bar:** Disconnect (or Connect) · Full screen **|** Send keys ▾ · Shared folders, *See more*.
- **See more, and the tab's menu, add:** Open in Remote Desktop window · Open on all monitors · Edit computer…
- **Status bar:** the real address, then who has the keyboard. If Windows could not confirm the computer's identity: "Windows
  couldn't confirm this computer." stays visible for the whole session.

**Which way a computer opens.** A setting, "Open computers in": "Remote Desktop window" (default) or "A tab in Bex", with the
explanation "Some companies get a security alert when a program other than Remote Desktop Connection connects. Tell your IT
department first." Each computer can differ from it, and each menu offers the other way once. The default stays the window, because an
update of Bex must not raise an alarm at someone's company by itself.

### 4.9 States and their texts

Messages follow ux-spec.md section 20: in the middle of the tab, one sentence, a second if it helps, at most two buttons. The slot is
hidden in all of them. It appears when the network connection is made, not after sign-in, because the remote computer may ask
something first ("someone else is signed in", "change your password").

**Before and during**

| State | Text | Buttons |
| --- | --- | --- |
| Not connected: new after a restart, or ended by the person | "Not connected to dc1-files." | Connect |
| Connecting, from the first frame | "Connecting to dc1-files…" and the waiting bar | Cancel |
| Over 10 seconds | "Still waiting for dc1-files…" | Cancel |
| Windows asks something | "Windows is asking about dc1-files. Answer in the window in front." | Cancel |
| Connected, not signed in | The session is visible. Status bar: "Signing in to dc1-files" | |
| Connection broke, the control is trying | The session stays visible. Status bar: "Connection lost. Trying again (2 of 20)" | Stop, in the command bar as Disconnect |
| In full screen | "dc1-files is in full screen." | Bring it back |

**When it could not connect, or ended.** The numbers are the codes of `OnDisconnected`, those with "x" the extended reason, which is
read first [read, study-control.md section 3]. Every ending writes both numbers to the log.

| Situation | Codes | Text | Buttons |
| --- | --- | --- | --- |
| Name not found | 260, 520, 1288, 1540 | "Can't find dc1-files.corp.example. Check the name, or connect to the VPN." | Try again, Edit… |
| Bad address | 776, 2052 | "“10.0.0.999” isn't a valid address." | Edit… |
| No answer | 264, 516, 1796 | "Can't reach dc1-files. It may be off, or Remote Desktop may not be allowed on it." | Try again, Edit… |
| Connection broke | 772, 1028, 2308 | "The connection to dc1-files was lost. Programs there usually keep running." | Connect again |
| Wrong name or password | 2055, 2567, x768 | "dc1-files didn't accept the user name or password." | Try again |
| Account disabled | 2823 | "This account is disabled. An administrator has to turn it on." | Try again |
| Account restricted | 3079 | "This account isn't allowed to sign in to dc1-files now." | Try again |
| Account locked | 3335 | "This account is locked. Wait, or ask an administrator to unlock it." | Try again |
| Account expired | 3591 | "This account has expired." | Try again |
| Password must be changed | 3847, 4615 | "The password for this account has to be changed before you can sign in to dc1-files." | Open in Remote Desktop window |
| Saved password not allowed | 5639, 8455, x10 | "Windows isn't allowed to send a saved password to dc1-files. Enter it when Windows asks." | Sign in |
| Identity not confirmed, so saved password not sent | 5895 | "Windows couldn't confirm that this is dc1-files, so it didn't send the saved password. The computer's full name may help, for example dc1-files.corp.example." | Sign in, Edit… |
| No sign-in server | 6151 | "Windows couldn't check this account. Your organization's sign-in server can't be reached." | Try again |
| Certificate expired | 6919 | "The certificate of dc1-files has expired. Its administrator has to renew it." | Try again |
| Smart card | 7175, 8711 | "Wrong PIN." or "This smart card is blocked." | Try again |
| License | 2056, 2312, x256 to x267 | "dc1-files couldn't get a Remote Desktop license. Its administrator has to fix this." | Try again |
| No permission | x7, x9 | "This account isn't allowed to use Remote Desktop on dc1-files." | Try again |
| Encryption too weak | x8 | "dc1-files requires stronger encryption than this connection offers." | Try again |
| Idle or time limit | x3, x4 | "dc1-files ended the session because it was idle." or "… because its time limit was reached." | Connect again |
| Someone else connected | x5 | "Someone connected to dc1-files from another place, so this session ended." | Connect again |
| Out of memory there | x6 | "dc1-files is out of memory." | Try again |
| Security or protocol error | 1030, 1286, 1542, 1798, 2310, 2566, 2822, 3078, 3080, x4096 and up | "Couldn't make a secure connection to dc1-files. Windows says: *text* (2822)." | Try again, Copy details |
| Ended by the other side | 0, 3 | "dc1-files ended the session." | Connect again |
| Ended by the person | 1, 2, x1, x2, x11, x12 | As "Not connected" above | Connect |
| Helper stuck, helper died | | The two texts in section 3.5 | Connect again |
| The control can't be created | | "Windows couldn't start Remote Desktop in a tab. Windows says: *text* (0x80040154)." | Open in Remote Desktop window |
| Anything else | | "The session with dc1-files ended. Windows says: *text* (code)." | Connect again, Copy details |

"Sign in" connects again and makes Windows ask for the password. *text* is Windows' own sentence for the code, in the user's
language.

### 4.10 Reconnecting and closing

- The control reconnects by itself, up to 20 times. Bex adds no second mechanism and no second message over the picture. Two
  competing "reconnecting" screens is a known complaint about another manager
  [[read](https://github.com/1Remote/1Remote/issues/1142)].
- When it gives up, the tab stays and shows "Connect again". Enter presses it.
- **Bex never connects by itself**, not at start, not for restored tabs, not with "Reopen closed tab". Those show "Not connected"
  with the button focused, so it is one key.
- Closing a session's tab asks nothing. The status bar says for 8 seconds: "Disconnected from dc1-files. Programs there usually keep
  running."
- After sleep the control finds its connection broken and does the same as above.

---

## 5. Credentials and safety

**The rule: Bex never holds a Remote Desktop password.** There is no password field. Windows asks, Windows remembers if the person
ticks its box, Windows sends it.

The two studies disagreed here. The study of alternatives proposed an optional password that Bex stores as a "generic" entry in
Windows' password store, because that is reported to work even where Credential Guard blocks normal saved passwords. The
security study shows that any program running as the person can read such an entry, and that it exists to get around a control the
company relies on. **The security study wins.** Bex does not write such entries, does not offer it and does not mention it.

**What the person must be told honestly:** on a PC with Credential Guard, one click may still lead to a password prompt, and Bex can't
change that. The clean way to a true single click is "Use my Windows sign-in, and never send my password", where the other computer
allows it. If that fails, Bex says so and never quietly tries again by sending the password.

### 5.1 Defaults

"mstsc" is the first version, "Tab" the second.

| Setting | mstsc | Tab |
| --- | --- | --- |
| Password | Windows asks | Windows asks |
| Sign-in before the remote screen appears (NLA) | As Windows does it | Always on, no switch |
| Identity of the remote computer | As Windows does it | Warn and ask. Per computer: "Only connect if Windows can confirm this computer". Never "don't check" |
| Clipboard | The person's last mstsc setting | On for text and pictures, only while the tab is in front. Off for computers added from a file |
| Files on the clipboard | The same | Off. One tick per computer |
| Drives | The same | Off. Single drives by hand, never "all drives" |
| Printers, smart cards, security keys | The same | Off. One tick each per computer |
| Microphone, camera, location, USB | The same | Off, not offered |
| Sound | The same | Plays here |
| Pieces of the remote screen kept on disk | The same | Off |

In the tab each of these is set explicitly for every connection and never left to the control's own default.

With mstsc, Bex does not control sharing: someone who once ticked "Drives" in mstsc probably shares drives with each computer started
from Bex [inferred, question 1]. That is exactly what happens today. "Remote Desktop settings…" in the section's menu opens mstsc so
that they can be changed; Bex never edits the hidden file they live in.

If the control cannot keep a session in the background from seeing what is copied (question 17), the clipboard default becomes off.

### 5.2 Prompts

- Windows' password, certificate and security dialogs are never hidden, answered or covered by Bex. They belong to the stage, so that
  they block the session and not the whole explorer [inferred, question 9].
- The newer security dialog of April 2026 stays on. Bex does not use the property that brings back the old one.
- How Windows confirmed the computer is read afterwards. "Not at all" stays visible in the status bar.

### 5.3 Never stored, never logged

- **Never, anywhere:** passwords, PINs, tokens, their length or a hash of them; clipboard contents; keys typed in a session; pictures of
  a session, also not for tab previews; lines of an `.rdp` file as they are.
- **Log, normal level:** the computer's id, mstsc or tab, steps with times, end codes, how the identity was confirmed, what was
  shared, imports with the number of dropped settings.
- **Log, `BEX_LOG=debug` only:** computer and user names. "Copy diagnostic info" replaces them with ids.
- Bex never lists Windows' password store and never starts `cmdkey.exe`; both are what password thieves do.
- Bex never offers to send a crash dump of a helper.

### 5.4 What the company will notice

| What Bex does | Public rule | Level |
| --- | --- | --- |
| Starts `mstsc.exe /v:…` | Sigma, "New Remote Desktop Connection Initiated Via Mstsc.EXE" | Medium. The same happens whoever starts it [read] |
| `bex.exe` connects to port 3389 (tab only) | Sigma, "Outbound RDP Connections Over Non-Standard Tools" | High [read] |

Whether the person's company uses these rules is unknown. The text for its IT department: "`bex.exe` shows Remote Desktop sessions with
Microsoft's own control and connects to port 3389 of computers the user chose."

Bex is not signed today, and by the project's rule it runs from any folder. A company that allows only approved programs, or only
programs in Program Files, will not start it at all. That concerns Bex as a whole, not this feature, and it can't be solved here.

---

## 6. What it costs

| | bex.exe | Other processes |
| --- | --- | --- |
| **No session** | Under 100 KB for the list. No thread, no timer, 0% CPU. Target | None |
| **One, in mstsc** | One wait for the process to end. 0% CPU. Target | One mstsc.exe, as today. Not measured |
| **Five, in mstsc** | The same | Five mstsc.exe, as today |
| **One, as a tab** | Under 5 MB more, under 0.1% of one core: the watchdog wakes once a second. Target | One helper, 100 to 200 MB [inferred from reports of 140 to 180 MB in 2013 and of higher use in 2025, [read](https://forum.devolutions.net/topics/2575/rdm-8015--chews-through-memory)]. Close to 0% CPU for a still picture [inferred] |
| **Five, as tabs** | Under 10 MB more, still one watchdog. Target | Five helpers, 0.5 to 1 GB together [inferred] |

- Five sessions take about ten times the memory of all of Bex, and nothing we do changes that. mstsc would take a similar amount
  [inferred]. The memory belongs to the helpers, is visible as such in Task Manager, and is given back when each session ends.
- One picture of the session is 8.3 MB at 1920 × 1080 and 14.7 MB at 2560 × 1440 (width × height × 4 bytes). The layered slot adds about
  one more per visible session [inferred].
- **Start-up time: no effect.** `computers.json` is read on a worker after the first frame. The control is never loaded into the `bex.exe`
  that draws the window. The check for the helper's switch is one comparison of text. Section 9 tests both.
- Targets for the tab: "Connecting to dc1-files…" in the next frame after the click; the helper calls `Connect` within 200 ms of the
  click. How long Windows and the network then take is not in our hands.

---

## 7. Accessibility and automation names

These extend ux-spec.md section 21 and follow its rules.

| AutomationId | Name | Role in GPUI | Control type |
| --- | --- | --- | --- |
| **Navigation pane** | | | |
| `nav.remote` | "Remote Desktop" | `TreeItem`, expanded | TreeItem |
| `nav.remote.group:Datacenter 1` | "Datacenter 1" | `TreeItem`, expanded | TreeItem |
| `nav.remote:dc1-files` | "dc1-files". Description: "dc1-files.corp.example", and "open" when it is | `TreeItem`, selected | TreeItem |
| `nav.remote.recent` | "Add computers you used recently" | `TreeItem` | TreeItem |
| `nav.remote.add` | "Add computer" | `TreeItem` | TreeItem |
| **Menus** | | | |
| `menu.connect`, `menu.showwindow`, `menu.connectagain` | "Connect", "Show window", "Connect again" | `MenuItem` | MenuItem |
| `menu.sharedfolders`, `menu.drivec`, `menu.copyaddress` | "Open shared folders", "Open drive C", "Copy address" | `MenuItem` | MenuItem |
| `menu.addtoremote` | "Add to Remote Desktop" | `MenuItem` | MenuItem |
| `menu.openintab`, `menu.openinwindow`, `menu.allmonitors` | "Open in a tab", "Open in Remote Desktop window", "Open on all monitors" | `MenuItem` | MenuItem |
| **Dialogs** | | | |
| `dialog.computer` | "Add computer" or "Edit computer" | `Dialog` | Window |
| `computer.address`, `.name`, `.gateway`, `.user` | The field's label | `TextInput` | Edit |
| `computer.group`, `computer.window` | "Group", "Window" | `ComboBox` | ComboBox |
| `computer.more` | "More options" | `Button`, expanded | Button |
| `computer.admin`, `.alwaysask`, `.windowssignin` | The option's text | `CheckBox` | CheckBox |
| `computer.error` | The message | `Alert` | Text |
| `dialog.recentcomputers`, `recentcomputers.row:0` | "Add computers you used recently", the address | `Dialog`, `CheckBox` | Window, CheckBox |
| **Tab** | | | |
| `remote` | "Remote Desktop, dc1-files". Description: the state and the address | `Region` | Group |
| `remote.message` | The text of the state | `Label` | Text |
| `remote.message.action:0` | The button's text | `Button` | Button |
| `remote.progress` | "Connecting" | `ProgressIndicator` | ProgressBar |
| `commands.connect`, `.disconnect` | "Connect", "Disconnect" | `Button` | Button |
| `commands.fullscreen` | "Full screen" | `Button` | Button |
| `commands.sendkeys` | "Send keys" | `Button`, expanded | Button |
| `commands.sharedfolders` | "Shared folders" | `Button` | Button |
| **Status bar** | | | |
| `status.remote` | The address, and the state while it changes | `Label` | Text |
| `status.keyboard` | "Keyboard: dc1-files. Ctrl+Alt+Home for Bex." | `Label` | Text |
| **Palette and settings** | | | |
| `palette.row:0` | "Connect to dc1-files" | `ListItem` | ListItem |
| `settings.openremote`, `settings.remotetabkey` | "Open computers in", "Ctrl+Tab in a Remote Desktop tab" | `ComboBox` | ComboBox |

- The stage's window title is "Remote Desktop session, dc1-files", so a screen reader announces something useful when the keyboard moves into
  it. What is inside the session comes from the control and is not in Bex's tree.
- In the palette, saved computers match by name, address and group, and rank after open tabs. A name that isn't saved appears as the last row,
  "Connect to “dc1-new” with Remote Desktop", only when the text is a valid address and nothing else matches, or when it starts with `mstsc `.
  After such a connection the status bar offers: "Save dc1-new?" with "Save", for 8 seconds.

---

## 8. The prototype plan

The purpose is to find out, in this order, whether the design is possible, whether it is safe, and what it costs. The code is thrown away. It
goes under `/Users/idanlo/.cache/bex/prototypes/remote-desktop/` and uses the one shared cargo target folder.

**Before the first question**, record these, because each can waste the whole run:

- Two VMs at once: one connects (the client), the other is connected to (the target). Use lanes 2 to 4. Lane 1 is the user's own machine;
  don't switch Remote Desktop on there.
- The Windows edition of the target. Windows Home can't be connected to
  [[read](https://learn.microsoft.com/en-us/answers/a/12753520), an answer on Microsoft's question site]. If all lanes are Home, stop and report.
- The exact Windows build. Question 1 means nothing on a build without the April 2026 update (KB5083769).
- Can the VMs reach each other by name and address on port 3389 (`Test-NetConnection`)?
- A separate local test account on the target, with a generated password, in "Remote Desktop Users". Accounts without a password are refused
  over the network by default
  [[read](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/security-policy-settings/accounts-limit-local-account-use-of-blank-passwords-to-console-logon-only)].
  Connecting takes over or locks the target's own screen, so don't drive the target with screen tools meanwhile.
- Afterwards: remove the account, switch Remote Desktop off, delete saved passwords and the marks under
  `HKCU\Software\Microsoft\Terminal Server Client` on the client, and release both lanes.

The VMs have ARM processors. What they show about drawing, keys and hanging is likely to hold on Intel [inferred]; their memory and speed figures
are only a first idea. Build for ARM64, as the control must have the same kind as the program that loads it.

**Setup A is a plain Win32 program** of two processes: a window with the same style as GPUI's (`WS_EX_NOREDIRECTIONBITMAP` and a DirectComposition
picture) with a slot and an ordinary edit box beside it, and a helper with the stage. **Setup B** is the same helper with a real GPUI window.
Use the host in `study-control-host.rs`, which has never been compiled, and `AtlAxWin` from `atl.dll` as a comparison when it fails.

### The questions that can end it

1. **Does `mstsc.exe /v:<name>` open a session without the new security warning, and does it use the person's last mstsc settings?** The first
   version depends on it. Use a target visited before; then tick and untick the clipboard in mstsc and compare.
   - *Pass:* nothing but the password prompt, and on a first visit the certificate question. The clipboard follows the last setting.
   - *Fail:* a warning at each start. The saved list still ships, the person is told that it is two clicks, and we look for what differs from
     typing the name into mstsc.

2. **Can our own host create the control, connect and sign in, in an ordinary window of its own process?** Setup A without the slot. Note which class was
   created and its threading model.
   - *Pass:* the remote desktop is visible, takes keys and mouse, and the events for connected, signed in and ended arrive.
   - *Fail:* try `AtlAxWin`. If that works, our host has a mistake and gets fixed. If neither shows a session, there is no tab.

3. **Does the session draw inside the slot of another process, in a window without a redirection surface?** Try the plain slot, then
   `WS_EX_LAYERED` on the slot, then on the stage. Look at the text while connecting, the desktop, a playing video, and the picture after a resize.
   As a cross-check, remove `WS_EX_NOREDIRECTIONBITMAP` from the window.
   - *Pass:* one of the three shows everything, with no black or frozen areas.
   - *Fail:* none does. There is no tab. A borderless window that follows Bex around is not accepted, because it trails behind when the window is
     dragged and joins the queues all the same.

4. **Does a stuck helper stop Bex, and does ending it bring Bex back?** Suspend the helper with the keyboard in the session. Type into the edit box, click,
   drag the window. Time every call on the slot: move, region, hide. Then end the helper. Repeat with only the control thread blocked, and with
   a password dialog open.
   - *Pass:* every call on the slot returns within 4 ms while the helper is stuck. Within half a second after the helper has ended, keys, clicks,
     dragging and closing work, each of 20 times.
   - *Fail:* if a slot call waits, find out which and move that step into the helper; if none can be avoided, or the window does not recover
     every time, there is no tab.

5. **Can the helper see Ctrl+Tab, Ctrl+Shift+Tab and Ctrl+Alt+Home before the control, and give the keyboard to Bex?** `KeyboardHookMode` 2. Log
   keys on the target too, and press Alt+F4 once with only a test window open there.
   - *Pass:* the three keys never reach the target, letters typed right after them arrive in the edit box, and no Ctrl, Alt or Shift stays
     pressed on the target.
   - *Fail:* try the control's own Ctrl+Alt+Left and Right with `AllowAxToContainerEvents`, then `RegisterHotKey` only while the session has the
     keyboard. If one of them works, the design continues with that key. If the keyboard can't be taken back by any key, there is no tab.

6. **Do 3, 4 and 5 give the same results in a real GPUI window at the pinned commit?** Setup B, ARM64 release build.
   - *Pass:* yes, GPUI's own drawing around the slot stays correct, and it stays at 0% CPU while the session's picture is still.
   - *Fail:* compare with `GPUI_DISABLE_DIRECT_COMPOSITION=1`. If only that helps, there is no tab, because all of Bex would have to run that way.

7. **Does typing always go where the status bar says?** 50 changes in random order: click into the session, click Bex's list, Ctrl+Tab, Alt+Tab
   away and back, minimize and restore, open and close a menu, lock and unlock the PC. Type a numbered word after each.
   - *Pass:* all 50 words are in the right place, complete.
   - *Fail:* fix and repeat. If a word still gets lost or lands in the wrong computer, the tab does not ship. This is the fault people hate
     most in other managers.

### The questions that shape it

8. **Is it really one click?** With the defaults of section 5.1, connect twice, ticking "remember" the first time. Note every dialog. Repeat with the
   clipboard off, with a password saved by mstsc, and with the policy that forbids saving.
   - *Pass:* the second connection shows no dialog, and a password that mstsc saved is found.
   - *Fail:* if only sharing causes a dialog, sharing is off by default. If one appears every time regardless, the tab is described as two clicks and
     the window stays the recommended way.

9. **Where do Windows' own dialogs appear, and what do they block?** Password, certificate, security; with the stage as their owner.
   - *Pass:* in front of Bex, on the right monitor; other tabs can be used; ending the helper leaves Bex usable.
   - *Fail:* try Bex's window as owner. If Bex is blocked while Windows asks, that is accepted and "Cancel" is left out of that state.

10. **Do holes work?** Cut a menu-sized region out of the slot while a video plays, move it, close it; click on the session while the slot is
    disabled.
    - *Pass:* Bex's drawing shows in the hole in the same or the next frame, the rest keeps playing, and the click arrives in Bex and not in the session.
    - *Fail:* the session is hidden while a menu or dialog is open.

11. **Does switching tabs look right?** 100 switches, also after ten minutes hidden, after minimizing, and after locking the PC.
    - *Pass:* the picture is gone in the next frame, and back within 100 ms, complete, each time.
    - *Fail:* use the repaint steps of study-control.md section 6.3. If parts stay blank, reconnecting on return is not acceptable and the cause must be found
      before the tab ships.

12. **Does the size follow?** Drag the window and the navigation pane, go below 1024 × 640, change the scale to 150%.
    - *Pass:* one size change per drag, sharp text within a second, no lost connection.
    - *Fail:* scale the picture and offer "Fit to tab", which connects again.

13. **Does the control's own full screen work from a stage in another process?** Enter and leave by button and by Ctrl+Alt+Break. A second monitor if the VM can
    have one.
    - *Pass:* it covers one monitor, the connection bar works, and leaving puts the picture back into the slot.
    - *Fail:* "Full screen" ends the connection of the tab and opens mstsc with `/f`.

14. **How long does closing take, and does it hang?** 20 times each from connecting, password prompt, signed in, and with the target paused.
    - *Pass:* the helper is gone within five seconds in each case, and Bex notices nothing.
    - *Fail:* the helper is ended at once, without asking the control. The remote session only sees a lost connection.

15. **What happens when the target disappears?** Pause the target VM for 10 seconds, for 2 minutes, and for good. Put the client to sleep once.
    - *Pass:* `Reconnecting` arrives, the session returns by itself in the first two cases, and `Ended` arrives with a code from section 4.9 in the third.
      The longest gap between `Ping` and `Pong` stays under one second.
    - *Fail:* note the real gaps and set the watchdog's limit above them. If the control thread is silent for longer than ten seconds in normal
      trouble, the watchdog asks before it ends the helper.

16. **What does a session cost?** One session, and two at once: busy, still, and hidden with a video playing on the target. After 1 and after 30 minutes. Working
    set, private memory, graphics memory, CPU, of bex.exe and of the helper; and mstsc.exe in the same situations.
    - *Pass:* the helper needs no more than mstsc plus 30 MB, under 1% of a core when still, and under 1% when hidden. bex.exe stays within section 6.
    - *Fail:* when hidden sessions work, hide the stage as well and measure again. If memory exceeds 300 MB, the tab ships with a note in its setting.

17. **Can a session in the background see what is copied on this PC?** With manual clipboard sync, watch the clipboard formats on the target while text
    and files are copied on the client.
    - *Pass:* nothing arrives until the tab is in front, and files never.
    - *Fail:* the clipboard is off by default.

18. **What does a screen reader see, and does Bex's own tree survive?** Read the window with `vmpal_tree` with a session open.
    - *Pass:* all of Bex's elements are there, and the session is one named element.
    - *Fail:* report it. It does not stop the tab.

**The decision.** The tab is built only if 2 to 7 pass. After a failure whose cures are used up, stop, write down what was seen and leave the
remaining questions.

---

## 9. Tests for the finished feature, and questions for the person

### 9.1 First version

1. Save, edit, group and remove computers; restart; the list is the same. A damaged `computers.json` is set aside and Bex starts.
2. Click, Enter, palette and `mstsc dc1-files` in the address bar each open the right computer. Task Manager shows exactly the expected
   arguments for each option.
3. A second click brings the open window forward, also from full screen and when minimized. Closing mstsc clears "Open".
4. Closing Bex leaves mstsc sessions open. After a restart of Bex, a click finds a window that is still open.
5. Names with spaces, quotes, `/shadow:1`, `-x`, IPv6 with a port, and direction-changing characters are refused or shown as they are, in
   the dialog and from imported files.
6. A set of hostile `.rdp` files: drives, gateway, two different addresses, a program to start, `password 51`, 10 MB, repeated lines. None opens a
   connection or reads a path from the file, and the message lists what was dropped.
7. "Open shared folders" and "Open drive C" with and without permission, and with the target switched off: the window never stops.
8. In an administrator window, Connect is off and says why. With outbound connections logged, Bex itself opens none for this feature.
9. Start-up time with no computers and with 200: no difference beyond the usual spread. `tasklist /m mstscax.dll` never lists the `bex.exe` that draws the
   window. 0% CPU over 60 seconds with mstsc sessions open.
10. Everything by keyboard alone, and with Narrator.

### 9.2 The tab

1. All of section 8 again, with the real code, and on an Intel PC for memory, speed and drawing.
2. Every row of section 4.9 that can be produced: wrong password, unknown name, no answer, taken over by another connection, idle limit, account
   disabled, target restarted, helper ended in Task Manager, helper suspended.
3. Five sessions open for a working day: memory does not keep growing, hidden ones stay quiet, bex.exe stays within section 6.
4. Close Bex with five sessions, one of them stuck: the window is gone at once, and no helper is left after ten seconds.
5. Two Bex windows with a session each. Monitors with 100% and 150% scale. Tabs at the top and at the side.
6. Marker words as password, clipboard text and user name, then a search of the whole data folder: only the user name may be found, and only in
   `computers.json` or a debug log.
7. Bex itself used inside a Remote Desktop session.
8. The "Open computers in" setting is still "Remote Desktop window" after an update.
9. A PC without internet: connecting takes no longer than with mstsc, also when Windows would like to check a certificate online.
10. A work PC whose IT department has agreed: does the alert come, and what do they see?

### 9.3 Questions only the person can answer

1. **On your work PC, does Windows remember the password?** Connect with mstsc, tick "Remember me", close it and connect again. If it asks again, a company
   setting blocks it, and "Use my Windows sign-in" is the way to a real single click.
2. **Do you usually work full screen or in a window, and on how many monitors?** Full screen on several monitors stays with the Remote Desktop
   window, so the tab would matter less to you.
3. **Can you tell your IT department that a program other than Remote Desktop Connection will connect to other computers?** Until they agree, leave the tab off.
4. **Does your IT give you `.rdp` files or a gateway address?** If so, saved entries that open such a file unchanged move into the first version.

None of these holds up the first version or the prototype.

---

## 10. What is still unproven

1. A session has never been drawn inside a GPUI window, and neither has any other child window (questions 3 and 6).
2. The host code has never been compiled or run (question 2).
3. That a stuck helper only pauses Bex, and that ending it always frees it (question 4).
4. That the helper sees Bex's keys before the control does (question 5).
5. That `mstsc /v:` shows no warning on a fully updated PC, and which settings it uses (question 1).
6. That a click leads to a session without a dialog (question 8). On a PC with Credential Guard it probably does not.
7. That holes work in a layered slot over a live session (question 10).
8. All figures for memory, processor and time in section 6.
9. That a session in the background can be kept from the clipboard (question 17).
10. How the person's company reacts to `bex.exe` connecting to port 3389.
11. Everything on a real Intel PC. The test VMs have ARM processors.
