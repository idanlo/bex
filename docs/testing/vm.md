# The Windows VMs: run and drive Bex

Bex is **built on the Mac** (`tools/build-win`, see [`../architecture.md`](../architecture.md) section 9) and run in
Windows 11 ARM64 VMs (24H2, build 26100) under VMPal, driven through the `mcp__vmpal__*` tools. There are four
VMs, called lanes: lane 1 is the person's own VM, and lanes 3 and 5 are copies of it for testing (lanes 2 and 4 were
deleted on 2026-12-25 and lane 6 on 2026-12-28 to give the Mac its disk back, and `tools/vm/lane status` lists the lanes that exist).
Take lane 1 only when no other is free, and change none of its settings. Work that makes a share, a firewall
rule, a registry key or a certificate must not run there at all: ask with `tools/vm/lane acquire --not 1`, and
lane 1 is never handed out. Take one with `tools/vm/lane acquire`, which prints its id, and give it back with
`tools/vm/lane release <n>`. Never use a VM you have not acquired.

Everything below was run on 2026-12-23 unless it says otherwise.

| | |
| --- | --- |
| VM id | Whatever `tools/vm/lane acquire` printed (pass it as `vm` to every tool) |
| Hardware | 4 vCPU, 6 GB, 1440x900 at 100% and 120 Hz, "VMPal VirtIO GPU 3D" (Direct3D feature level 12_1) |
| `Z:\bex-out\<stage>\` | What `tools/build-win` staged on the Mac (`~/.cache/bex/out/<stage>/`), read-only |
| `Z:\bex\tools\vm\run.ps1` | Starts a staged build: copies it to `C:\dev\run\<stage>`, empty data folder, launches it. Without the card of the first start, unless `-Offer` is given, and without the message box of a Bex that can't open its window, unless `-Box` is. `-NoA11y` for measuring speed ([Two speeds](#two-speeds)) |
| `C:\dev\launch.ps1` | What `run.ps1` uses to start a GUI app on the desktop (below) |
| `Z:\bex`, `Z:\bex-seed` | The Mac repo and test data, read-only |
| `Z:\Agent` | Read-write scratch shared with the Mac, 1 GB at most, one per VM |
| `Z:\Downloads` | Someone's real files. Never touch, never use as test data |

The VMs also hold a Rust and MSVC toolchain from the first day ([`tools/vm/provision.ps1`](../../tools/vm/provision.ps1)).
It is not part of the normal loop any more. The sections "Fetch and build a commit" and the build half of "Timings"
describe that older, slower path and are kept for reference only.

A Mac-built exe needs two things to start in the VM, both handled by the workspace: the application manifest
embedded by `bex-app` (without it the process exits at once with `0xC0000139`), and GPUI's precompiled shaders
(`third_party/gpui-shaders`). Measured with GPUI main built this way: less than 16 ms of CPU
over 20 s idle, 40 MB working set.

## Run a command

`vmpal_exec` runs as the signed-in user, not elevated; `vmpal_exec_admin` is elevated. Neither has a shell:

```json
{"vm": "<id>", "command": "powershell.exe", "args": ["-NoProfile", "-Command", "Get-Date"]}
```

- **At most two commands run at once, for all agents together.** A third is refused; retry shortly.
- Past `waitSeconds` you get a `jobId`. Poll it with `vmpal_exec_result`. Pass `stdoutOffset`/`stderrOffset` to get
  only new output. The default `timeoutSeconds` is 30, so raise it for builds.
- With `cmd.exe /c`, do not put double quotes inside the command string: they reach the program as literal
  characters. PowerShell's `-Command` takes them fine.
- In PowerShell, `2>&1` on cargo or git wraps stderr lines in error records. Use `2>&1 | % { "$_" }`.
- .NET methods (`[IO.File]::ReadAllText`) ignore `cd`. Give them absolute paths.
- For anything longer than a line or two, write a script to `Z:\Agent` from the Mac
  (`~/Library/Application Support/VMPal/Virtual Machines/Windows.vmpal/Agent`) and run it with
  `powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\Agent\...`. `vmpal_send_files` works too, but drops
  the files on the desktop and opens an Explorer window.

## Fetch and build a commit

Commit on the Mac (any local branch, including one in a worktree), then:

```json
{"command": "cmd.exe", "timeoutSeconds": 1800, "waitSeconds": 30,
 "args": ["/c", "git -C C:\\dev\\bex fetch mac && git -C C:\\dev\\bex checkout --detach mac/main && cargo build --manifest-path C:\\dev\\bex\\Cargo.toml"]}
```

`cmd /c` with `&&` stops at the first failure and returns its exit code. Use `mac/<branch>` or a SHA the fetch
brought in. Uncommitted changes on the Mac are not visible this way.

Always go through git rather than copying files over: checkout rewrites only the files that changed, so cargo's
timestamps stay right and incremental builds stay incremental. A fetch with nothing new takes 0.1 s.

## Launch a GUI app

```json
{"command": "powershell.exe",
 "args": ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\dev\\launch.ps1", "C:\\dev\\target\\debug\\bex.exe",
          "-Env", "RUST_LOG=info,BEX_EXAMPLE=1"]}
```

It prints `pid=6188 title=GPUI probe focused=True` once the window is up, and the app keeps running. Optional:
`-Arguments "..."`, `-Env K=V,K2=V2`, `-NoFocus`, `-TimeoutSeconds 20`.

Why not simply start it:

- **A process started from `vmpal_exec` dies when the exec call ends**, `Start-Process` included. (Starting a Store
  app such as Notepad that way hangs the call until its timeout instead.) The script creates the process through WMI,
  outside that tree. It still runs as the user, not elevated, on the visible desktop, with a fresh environment.
- **An app started in the background opens behind the focused window**, and GPUI's `cx.activate(true)` cannot
  change that: Windows refuses. `WScript.Shell.AppActivate` returns True and does nothing. The script taps Alt and then
  calls `SetForegroundWindow`, which works.
- `explorer.exe <path to exe>` also outlives the call, but gives no PID and leaves an extra explorer process.

Give the binary `#![windows_subsystem = "windows"]` in debug builds as well. Without it a Windows Terminal window
opens first and takes the focus. Log to a file: a GUI-subsystem app started this way has no stdout.

## Kill it

```
taskkill /IM bex.exe        closes the window like the X button (the probe was gone in 0.4 s)
taskkill /F /IM bex.exe     kills it
```

The exe cannot be relinked while it runs, so kill it before building.

## Clipboard and locks

- **The copies (lanes 3 and 5) do not share their clipboard with the Mac, and that stays so**: leave the setting off, it is not
  something to clean up. With it on, a copy in one VM reaches the Mac, where somebody works, and from there the other
  VMs. Lane 1 is the person's own VM and does share its clipboard: run tests that copy, cut or read the clipboard on
  a copy (`tools/vm/lane acquire --lane <n>`), and do not change lane 1's settings.
- **The VM images are most of what fills the Mac's disk, and they only shrink when asked.** What Windows deletes
  comes back to the Mac after a trim, not before. `tools/vm/free-disk.ps1` (as administrator, while you hold the lane
  and nothing of a test runs) deletes Windows' update download caches, temp folders, crash dumps, old `C:\dev\run`
  folders and Edge versions that are no longer run; `-Clone` adds restore points and the Recycle Bin, for the copies
  only, never lane 1. Then restart the VM (the page file, which grows to 8 to 11 GB, starts again at about 1.5 GB)
  and run `tools/vm/trim-disk.ps1` as administrator. Copy both scripts to `C:\dev` first: the administrator has no
  Z:. On 2026-12-25 this took one image from 45 GB to 28 GB (`du -m` on its `disk.qcow2`). The copies share most of
  their disk blocks, so deleting one gives back only what was its own: 8 and 21 GB for the two that went.
- **While others wait, a lane is yours for 20 minutes.** The `touch` after that gives a last 5 minutes and says so:
  finish the step, close what you started, release, and acquire again for the rest. The touch after those 5 minutes
  is refused, and the lane goes to the next in line. `tools/vm/lane status` lists who waits.
- A lane's lock counts as abandoned after 15 minutes, and somebody else takes it. During a longer run call
  `tools/vm/lane touch <n>` every few minutes, and look at `tools/vm/lane status` before you clean up: by then the VM can
  be somebody else's. Stop only the processes you started, by id, not every `bex-cli.exe`.

## See it: UI Automation first, screenshots for looks

`vmpal_tree` reads windows and elements through UI Automation in milliseconds and gives references (`e75`) to click.
**GPUI elements do show up, if they are annotated:**

| In the GPUI code | In `vmpal_tree` |
| --- | --- |
| `div().id("x")`, plain text children | nothing |
| `.id("x").role(Role::Button)` | a button with no name, even if it has a text child |
| `.id("x").role(Role::Button).aria_label("Extract")` | `button "Extract"`: found and clickable by name |
| `text!("Clicks: 0")` | `text "Clicks: 0"` |

So the minimum is **`.id()` + `.role()` + `.aria_label()`** on everything a test or a screen reader should find. For
rows, use `Role::ListItem` with `aria_selected`, `aria_position_in_set` and `aria_size_of_set`. A `uniform_list` exposes
only the rows it has rendered. `.accessibility_id("...")` sets the UIA AutomationId (not tried here).

- **Read a freshly started app twice.** The first read is what turns GPUI's accessibility on, and returns only the
  title bar; the elements are there from the next frame.
- **Never read an app you are about to measure**, see [Two speeds](#two-speeds) below. `vmpal_act` reads the tree by
  default too; pass `"observe": "none"`. To measure, start a fresh process.
- **Measure idle CPU with `run.ps1 -NoFocus`.** VMPal's own tools ask the focused window for its elements from time to
  time, also when nobody calls `vmpal_tree`. That turns accessibility on, and the CPU time it costs looks like Bex's:
  about 100 ms in a minute. `tools/vm/idle-threads.ps1 -Id <process id>` counts per thread and tells it apart.
- `vmpal_tree` lists the focused window's elements. For another window, pass its `id` from the list as `window`.

### Two speeds

Bex has two speeds, and every number has to say which of them it is about.

| State | How it comes about | What it costs |
| --- | --- | --- |
| **Not asked** | No program has asked the window for its elements. `run.ps1 -NoA11y` (`BEX_NO_A11Y=1`) makes sure of it: no program can | Views that didn't change are used again from the last picture |
| **Asked** | Any program asked once: `vmpal_tree`, `vmpal_act` without `"observe": "none"`, VMPal's own look at the window in front every few seconds, Narrator. It holds until that window closes, also when the program is long gone | Everything is drawn anew for each picture, and the tree is built with it: the main thread works 1.9 to 3 times as long (wheel 5.3 against 12.9 ms, a held arrow 6.1 against 13.5, on 2026-12-25) |

- **Measure speed with `-NoA11y`**, and say "accessibility off" with the number. Because VMPal looks by itself, a Bex that
  is in front is in the slow state after about two seconds without the switch, whatever you did or didn't call.
- Some parts of Windows ask as well: the on-screen keyboard, Magnifier, Voice Access, and the touch keyboard's process
  (`TabTip.exe`), which asks every new window for as long as it runs, also without a keyboard on the screen. The emoji
  panel, clipboard history, Snap layouts and the search of Start did not seem to (Windows 11 24H2, 2026-12-25). That is
  judged by the rhythm of the requests, because a window can seldom learn who asked: in ten minutes of plain use 440 of
  455 requests had no name, but all came in groups of five about every 5.6 seconds, which is VMPal Tools. `TabTip.exe` did
  not run by itself in that VM.
- To measure the slow state, start without the switch and call `vmpal_tree` once before the first key.
- Compare two builds in the same state only. A build from before the switch (0.1.5 and older) ignores it. Then compare
  both in the slow state, or say that the older one was probably asked.
- Settings, About, "Copy diagnostic info" says which state it is: "Accessibility not asked for", "Accessibility asked for by
  another program", or "Accessibility off for this run".
- With the switch nothing in the window can be found by name, and no screen reader works. It is not for people. So Bex obeys
  it only together with `BEX_DATA_DIR`, which `run.ps1` always sets: a `BEX_NO_A11Y` that was set for a whole PC by mistake
  silences nobody. The log says when it was not obeyed.

`vmpal_screenshot` with `"maxWidth": 1440` gives real pixels. The default of 1280 scales the picture **and the
coordinates of every other tool** until the next screenshot. `region` zooms in; use `"format": "png"` to judge text.

## Send input

```json
{"vm": "<id>", "mask": "Testing Bex", "actions": [
  {"action": "left_click", "target": "e75"},
  {"action": "left_click", "target": {"text": "Document 00005.txt"}},
  {"action": "key", "text": "ctrl+a"},
  {"action": "scroll", "coordinate": [700, 600], "scroll_direction": "down", "scroll_amount": 10}]}
```

That is `vmpal_act`. A target is a tree reference, visible text (found by OCR, so it also works on elements that are
not annotated), or a coordinate. Clicks, hover and the wheel were checked against the probe; keys were not, as it binds none. One wheel notch scrolls a
GPUI list by about 58 px.

To resize a window, press just **outside** its visible edge (3-5 px), where Windows puts the resize border, and use
`left_mouse_down` / `mouse_move` / `left_mouse_up`. A `left_click_drag` starting 2 px inside the corner did nothing.

## Does GPUI render here?

Yes, with default settings: no software fallback, no flags, no patches. GPUI 0.3.0 creates a Direct3D 11.1 device on the
virtual GPU (`is_software_emulated: false`) and holds 120 fps while scrolling 10,000 rows. Text is ClearType, following the
Windows setting. Rounded corners, shadows, colour emoji, Hebrew and Japanese are right, and maximizing, restoring and
resizing leave no artifacts. Two things in the log are harmless: `0x887A002D` in debug builds (the optional
Direct3D debug layer is not installed) and the driver's `neptune: ...` lines on stderr.

## Timings

The probe is one window with a 10,000-row list, on gpui 0.3.0 from crates.io (277 crates). The Mac was busy with other
builds throughout (load 7-19 on 12 cores), so treat these as upper bounds; repeats varied by up to a factor of two.

| Build | Debug | Release |
| --- | --- | --- |
| Cold, crates already downloaded | 163 s and 197 s | 214 s |
| Edit `main.rs`, rebuild | 4.9-9.5 s, median 6.9 s | 1.6-3.9 s |
| Same, without linking | 6.2-9.3 s | 2.4-3.0 s |
| exe / pdb | 29.5 / 313 MB | 10.9 / 6.1 MB |
| Target dir | 3.3 GB | 1.1 GB |

- Linking is not the bottleneck, and `rust-lld` was no faster than `link.exe` (5.0-6.4 s against 4.9-7.2 s). **Changing the
  linker makes cargo rebuild every dependency**, so do not switch back and forth. Stay on the default.
- The `windows` crate (85 s) and `gpui` (44 s) dominate a cold build. An incremental one goes mostly into compiling the
  edited crate, even at 170 lines, which suggests keeping the crates that change often small (not measured on a larger app).
- Downloading the crates took 25 s; the registry cache is 0.65 GB.

| Run time | Debug | Release |
| --- | --- | --- |
| Process start to the frame after the first paint | 91-213 ms | 80-147 ms, with outliers of 275 and 848 ms |
| Idle, window visible | 2.1-2.6% of one core | 0.8-1.2% of one core |
| Scrolling one row per frame at 120 fps | 42% of one core | 12% of one core |
| Private working set / working set / commit | 5 / 45 / 31 MB | 5 / 38 / 31 MB |

- The very first launch took 5 s (cold caches, driver start, and a console window that the probe no longer opens). The outliers were spent before the app's
  `run` callback, where GPUI creates the Direct3D device.
- **Idle is not zero because GPUI 0.3.0 invalidates every visible window on every vsync**, 120 times a second here. GPUI
  main (c267f38) asks for frames only when needed (`release_notes/changed/windows-frames-on-demand.md`). That is from
  reading its source; main has not been built or measured in the VM.
- GPUI 0.3.0 runs the SDK's `fxc.exe` in debug builds too, although its docs say only release builds need it.

## Disk

The VM image grows on the Mac's own drive. Before a big build, check `df -g /` on the Mac (stop under 20 GB) and
`diskUsedGB` in `vmpal_list_vms`. Space freed in Windows is reused and mostly given back: building and deleting a 3.3 GB
target dir moved `diskUsedGB` by about 0.5 GB. After deleting something big, `Optimize-Volume -DriveLetter C -ReTrim` as
administrator helps it along. Delete `C:\dev\target\debug` or `\release` when you are done with a profile.

## Other gotchas

- **An x64 build can end with an access violation here that an Intel or AMD PC doesn't have.** The VMs run x64 programs in
  Windows' emulation, and there `cvtdq2pd xmm, [8 bytes]` reads 16: if the 8 bytes are the last ones before memory that isn't
  mapped, the process ends with 0xc0000005. Bex meets it when a PDF page draws text (`fill_cached_glyph` of hayro, the last two
  numbers of a 32-byte block): in 1 of 5 walks through a folder of mixed previews, in 0.1.6 and after it alike (27 Dec 2026).
  `edge.ps1` in `~/.cache/bex/out/exe-size-check-kit` shows it with five bytes of machine code. An ARM64 build has no such
  instruction. So look at the fault offset before you take a crash of an x64 build for one of Bex's, and try the ARM64 build.
- **winget hangs.** Installing its package index never finishes (`AddPackage` blocks), so any `winget install` runs into its
  timeout. Download installers directly, as the provisioning script does.
- Windows Update is paused until 2027-01-27, the most the Settings app allows. Re-run the Admin stage to extend it. Edge and
  Copilot update themselves regardless, and took several GB on the first day.
- Defender is on, with `C:\dev`, `.cargo`, `.rustup` and cargo/rustc/link excluded. Performance tests on files elsewhere
  include its scanning, as they would for a real user.
- Run the User stage of the provisioning script, and git and cargo in general, without elevation. Elevated processes
  create files owned by Administrators.
