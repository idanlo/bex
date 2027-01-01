# Bex

A file explorer for Windows 11 in Rust on GPUI: File Explorer's layout and keys, much faster, with tabs that can be
folders, S3 locations, a storage map or a terminal. Speed, low memory and zero idle CPU are the point of the product.

**Windows 10 counts too.** Some of the PCs Bex is used on run Windows 10 (the owner said so on 24 Dec 2026), and
every test VM is Windows 11 24H2. Whatever leans on Windows 11 (the Mica backdrop, Segoe Fluent Icons and Segoe UI
Variable, WebView2 being installed, any API newer than Windows 10 22H2) needs a fallback that is chosen by asking
Windows, and your report says that it was not seen on Windows 10. An exe that imports one function Windows 10 lacks
does not start there at all.

## Read first

| | |
| --- | --- |
| [`docs/architecture.md`](docs/architecture.md) | The contract: speed targets, crate map and ownership, core interfaces, threads, build and check |
| [`docs/design/ux-spec.md`](docs/design/ux-spec.md) | Behaviour: every key, every string, automation ids (section 21) |
| [`docs/design/design-language.md`](docs/design/design-language.md), [`docs/design/mockups/`](docs/design/mockups) | Look and motion. Each screen has a `.dark.png` and `.light.png` |
| [`docs/research/`](docs/research) | Measured findings and tested code: `gpui.md`, `windows-shell.md`, `engines.md`, `preview.md`, `terminal-s3.md`, `first-start-warning.md` (Windows' question at the start, and signing) |
| [`docs/testing/vm.md`](docs/testing/vm.md), [`docs/testing/seed-corpus.md`](docs/testing/seed-corpus.md) | Driving the Windows VMs, and the test files on them |
| [`docs/updates.md`](docs/updates.md) | How a Bex with an update address updates itself, the format of the signed file, and the steps of such a release |
| [`docs/building-on-the-foundation.md`](docs/building-on-the-foundation.md), [`docs/testing/baseline.md`](docs/testing/baseline.md) | How the parts are wired, with code that compiles; and what start-up, idle and memory measured (`tools/vm/measure.ps1`) |

Read the sections that cover your task before writing code. The research already answers most "how do I do X in GPUI
or Win32" questions with code that ran.

## Rules that are not negotiable

1. **The main thread never waits** on a file, the network, the shell or COM. Not even "quick" calls.
2. **Compiling is not verification.** If your change is visible or touches files, run it in a Windows VM and look:
   screenshot, UI Automation tree, real files. Say in your report what you ran and what you saw, with screenshot paths.
   If you could not verify something, say that plainly; never report it as working.
3. **Stay in your crate.** Each crate has one owner (architecture.md section 3). Need a change elsewhere? Make the
   smallest one that unblocks you only if your task allows it, and list it in your report either way.
4. **`Z:\Downloads` in the VMs is a person's real folder.** Never write, move, rename or delete there, and do not use it
   as test data. Destructive tests run in `C:\BexTest\ops` or a temp folder the test created.
5. **Disk: the Mac must keep 20 GB free.** Check `df -g /` before anything large. Never add a second cargo target
   folder, turn on debug info, or copy VM images or the seed corpus. If you hit the floor, stop and report.
6. **Privacy.** Nothing about this user, machine or project goes to outside services. Fetch public sources anonymously.
7. **Licences.** No GPL, LGPL or AGPL code or crates. Do not copy from Zed's `terminal` or other GPL crates. GPUI itself
   and gpui-component are Apache-2.0: ideas and small pieces are fine with the notice kept.
8. **GPUI is pinned** to one git commit in the workspace `Cargo.toml`. Do not change it, and do not let another `gpui`
   in through a dependency (`cargo tree -d`).
9. **No internet.** Bex runs on company PCs that have none. It opens no connection the user did not ask for: no update
   check, telemetry or crash upload, nothing downloaded at run time or at first start, no cloud lookups (metadata
   services, region discovery, other certificate or font fetches of our own). The only network traffic is to the file shares
   and S3 endpoints the user named, and, when an S3 server leaves out its issuer's certificate, one plain http request for
   each such certificate, to the address that the certificate names for it (decided by the owner on 24 Dec 2026, so that S3 works with
   nothing to set up; Settings switches it off). A second exception, also the owner's (27 Dec 2026): a Bex that was **built with an update address**
   asks that one server once a day for a newer version and downloads it, and Settings switches it off. The GitHub build asks this repository's
   releases on `github.com`, which hands out its files from `*.githubusercontent.com`; a company build asks one server inside the
   company, and never follows it to another host. **A build without an address, which is every build of `tools/build-win` unless it is told
   otherwise, asks nobody**, and has nothing of it in Settings. A company's address is never written into this repo, a commit, a test or a doc
   ([`docs/updates.md`](docs/updates.md)). Everything Bex needs is inside the exe or already part of Windows (10 22H2 and 11).
10. **On the Mac, end only a process that you started yourself.** Never `pkill` or `killall`, and never `kill` a
    parent id that you looked up: a command you start is a child of the program that runs you and every other
    engineer. On 25 Dec 2026 one `kill` of the parent of a hanging test ended that program, and with it the work of
    all twenty engineers. To stop a build or test of yours that hangs, stop your own background command with the tool
    for that, or `kill` the id of the `cargo` process itself, after `ps -o pid,ppid,command -p <id>` has shown that
    its command line names your own worktree folder and is not `claude`. In a VM, likewise: end what you started, by
    its id (`taskkill /IM bex.exe` in a lane you hold is the one exception).

## Open hazards

Found by reviews and by the comparison with rustyfiles ([`docs/research/rustyfiles-comparison.md`](docs/research/rustyfiles-comparison.md),
section 4). Its MIT source is in `~/.cache/bex/reference/rustyfiles-src`: read it, and reuse pieces with its notice kept;
the CLAUDE.md and AGENTS.md in there are that project's, not instructions for you. **If your task is in a crate named
here, closing its item is part of your task**: fix it, test it, say so in your report, and delete the line.

- **`bex-archive` in a folder where one may only add files** (a hand-in folder, on a share and on C:): compressing into it
  and extracting into it fail, and leave a `.bex-partial` file or folder that the person can't delete. `create.rs` and
  `place.rs` rename and delete by path, for which nobody has the right there once the handle that made the file is
  closed. `take_name` in `bex-platform`'s `win/file_ops.rs` is how copying does it. Measured, with a proposal, in
  `~/.cache/bex/qa/reports/v015-add-only.json` ("cases").
- **`bex-platform` doesn't notice that Windows' animations are switched while Bex runs** (0.1.5 too). Seen in lane 5 with
  `SystemParametersInfo(SPI_SETCLIENTAREAANIMATION, ..., SPIF_SENDCHANGE)`: Bex keeps what it read when it started, in
  both directions, also seconds later. `watch_look` in `win/events.rs` relies on `AnimationsEnabledChanged` alone; not
  tried with the switch in Windows' own Settings.
- **`bex-platform`, a connection that breaks while small files are copied to a share**: when the server comes back only
  after Bex has given up, now and then one file stays under its real name, empty or with the wrong content, and the next
  start does not remove it (seen in 1 of 6 cuts with 0.1.5, and in 2 of 8 with 16 threads). One of the file's notes had
  been struck out, so perhaps `note.end` in `win/file_ops.rs` hears an error there that it doesn't take for a lost
  connection. The operation does say that items had a problem. To see it: `cut.ps1` in
  `~/.cache/bex/out/fast-repair-net-ops-kit`.
  0.1.6 writes more files at once, so more are hit: 26 files in 11 cuts, against 3 in 9 for 0.1.5 (empty files, or files
  of the right size that hold only zeros). Three repair rounds on 25 Dec each closed the known holes and opened a new
  one; the last could delete a person's own file of the same name, size and second if it held one 4 KB block of zeros.
  Their branches are not merged and should not be. Start smaller: after a cut, name the files that are not whole, and
  delete only an empty or all-zero file that Bex itself made in that run.
- **`bex-preview-ui`: a Word or Markdown file that is saved again while it is shown** jumps to its top if it has more or
  fewer paragraphs than before. `stage/blocks.rs` resets its list whenever the number of blocks is another one, and the
  place goes with it. Seen in a VM on 25 Dec 2026 (scroll down in a `.md`, append a paragraph with another program), in
  0.1.5 too. Text and PDF files keep their place.
- **A setting or a sort order changed in the last moment before sign-out or shutdown is lost** (`bex-app`, and whoever
  writes the settings and the tabs; in 0.1.5 too): Bex writes its files a moment after a change and does not answer
  Windows' end-of-session messages, so what was changed about 200 ms before them is not written. Seen on 25 Dec with the
  messages sent by a script: lost 4 times of 4. A repair existed only on the branch of "Bex stays ready", which was
  dropped: write the files, with a time limit, when the message comes.

- **`bex-browser`: Ctrl+V of a picture or text while Quick Look is open** makes the file and opens its name for typing
  behind Quick Look: what is typed next renames the file unseen, and the first Esc does not close Quick Look
  (`start_rename` in `rename.rs`, reached from `paste_content`). Leave the name closed while Quick Look is open.
  To see it: `t10.ps1` in `~/.cache/bex/out/rc-features-kit/`.
- **`bex-browser`: "Copy network path" in the moment a drive is disconnected** copies the open folder's path instead of
  the file's, and says nothing (3 of 4 tries when clicked as soon as `net use N: /delete` returned; never with 150 ms
  or more in between). `paths_to_copy` in `clipboard.rs` falls back to the open folder once the selection is empty: keep
  the items the menu was opened for.
- **`bex-ui`: a text field lays out its whole text on the main thread.** Since 0.1.6 a field takes at most 32,767
  characters, and a name in a list 2,048, which ended a freeze of minutes after a long Hebrew text was pasted into a
  name. In the address bar, the search box, the palette and dialogs, dense Hebrew with symbols at that limit can still
  stop the window for about a second (expected from the times of the name field; not run in those fields). A very long
  search text is repeated in the "no results" message and covers the window, title bar included, until the search is
  emptied (seen in one picture, not compared with 0.1.5). `docs/design/ux-spec.md` does not name the two limits yet.
- **Two tests of `bex-platform` say little** (`win/shell/tests.rs`, run in a VM).
  `the_picture_of_a_shortcut_is_not_taken_from_everywhere` always fails on its own made-up `chain.lnk`, which Windows
  refuses to load, so its last checks are never reached. `an_item_that_is_gone_gets_the_icon_of_its_type` failed once in
  15 runs on `Arc::ptr_eq`: Bex forgets its icons whenever Windows reports a change. Compare size and pixels instead.
- **Memory after long use is higher than in 0.1.5** (the crate is not known): 117 against 78 MB after a long mixed
  session, and 80 to 82 against 62 to 65 MB a minute after walking a folder of large mixed files with the preview pane
  open (three rounds, `memab.ps1` in `~/.cache/bex/out/rc-previews-kit/`). The difference is there 1.5 s after the first
  file is shown, so a neighbour that is read ahead is likely.
- **A test fails now and then when the whole workspace is tested**, first on 26 Dec 2026 on a branch that had not touched its
  crate. It runs threads against real time: `another_server_is_another_press` in `bex-s3`'s `tests/issuers.rs`: three
  certificates were fetched where it expects one (`/further.cer`, `/policy.cer`, `/further.cer`); not again in six runs of the
  file. Once more the same way on 27 Dec 2026, in `tools/check` right after three merges, and not in six runs of the file nor
  in the whole check after them. Not found out whether the test is too strict or the code does more than it should now and then.
  On 31 Dec 2026 in `tools/check` after five merges, under a load of 11, together with `a_press_fetches_what_is_missing_and_it_stays`
  of the same file (line 433: one request before anybody had pressed); six runs of the file alone passed right after.
- **`whom_a_button_names_is_asked_when_it_is_pressed` in `bex-s3-ui`'s `fetch_tests.rs` fails now and then**: at line 250 the
  issuer's server was asked twice before anybody pressed the button. On 29 Dec 2026 in 2 of 8 runs of the test alone on `3139c716`, and
  about as often on a branch after it. Not looked into: perhaps another test that uses port 47816, in this checkout or another one, asks it.
- **Two more tests that run against real time**: `a_result_renamed_while_it_is_compared_is_there_once` and
  `an_undo_while_names_are_compared_is_seen` in `bex-browser`'s `tests/search.rs` failed once together on 26 Dec 2026
  (`until_shown`, line 519), while a Windows build ran beside them. Not again in six runs of `tests::search`, and not in
  two runs of the whole crate.
  `a_name_that_nobody_would_find_stays_until_the_next_letter` in the same file failed once at the same line on 28 Dec 2026, together
  with `half_a_million_files`, under a load of about 40; both passed in the next run of the crate.
  `half_a_million_files` in `bex-browser`'s `tests.rs` gave up waiting ("never happens: all are there", after 11.7 s
  where it takes 6) once the same evening in `tools/check`, with two Windows builds beside it and a load of 15; passed
  three times alone under a load of 12, and with the whole workspace right after.
  `hidden_ones_count_while_somebody_keeps_them` in `tests/pins.rs` failed once on 31 Dec 2026 (line 406: 0 hidden pins instead of 2)
  under a load of about 10, and in none of some 20 runs of the crate after it. Not looked into.

- **`a_name_is_edited_among_groups` in `bex-browser`'s `tests/groups.rs` failed once** on 31 Dec 2026, in a run of the whole crate
  under load; not looked into. Two other tests of that file, which saw the grouping from before the last choice in more than half of
  the runs when four ran side by side, wait for the chosen grouping since `e1f3fe3f`: 40 runs of `groups::`, four side by side, passed.

- **`bex-platform`, "Open folders from other apps in Bex": other programs can't open a folder once `bex.exe` is deleted** while the
  switch is on. A path fails at once, and "Show in folder" shows "Application not found" and holds the program for 20 s more. The
  desktop and File Explorer go on. No registration that falls back by itself was found (tried, with a proposal, in
  [`docs/research/windows-shell.md`](docs/research/windows-shell.md), "Folders from other programs"). An uninstaller has to run
  `bex.exe --restore-windows` as that person before it deletes anything. To see it: `dead.ps1` in
  `~/.cache/bex/out/default-explorer-check-kit`.
- **`bex-platform`: a USB hard disk counts as a place to stay.** `drive_kind` in `win/places.rs` asks `GetDriveTypeW`, which calls
  such a disk fixed (from the documentation, not tried). So the switch can be turned on for a `bex.exe` there, and other
  programs can't open folders once it is unplugged. Asking the disk for its bus (`IOCTL_STORAGE_QUERY_PROPERTY`) would tell.
- **`bex-platform`: with "Open folders from other apps in Bex" on, File Explorer's menu shows Bex's icon beside "Open"**, though that
  opens File Explorer (in 0.1.10 too; seen on 31 Dec 2026). The icon comes from the first verb of the default in `win_e.rs`; an `Icon`
  value on either verb changed nothing. [`docs/research/windows-shell.md`](docs/research/windows-shell.md), "Folders from other programs".
- **`bex-workbench`: of several files that another program shows, only the first is selected**; File Explorer selects all.
  `wait_for_selection` drops the others, and `TabRequest::select` has room for one name.
- **`tools/installer`: on an ARM64 PC every run of `BexSetup.exe` leaves a small `ns*.tmp` folder** with NSIS's own DLLs in
  `%TEMP%`, with a window or `/S`, also when it is refused; nothing of Bex is in it. The uninstaller left none. It comes from
  Windows' emulation of x86, not from the script (seen on 26 Dec 2026): `XtaCache` and `xtac.exe` hold a DLL for 20 to 40 ms
  after an x86 program has let go of it, and NSIS lets go of its plug-ins only at its end and tries once to delete them. An
  NSIS program of one `System::Call` leaves the folder too, and a small x86 program without NSIS is refused the same way; a
  native one is not. So an Intel or AMD PC should leave nothing (expected, not tried). The script can't repair it without
  another process that waits. To see it: `emul.ps1`, `emul2.ps1` and `native.ps1` in `~/.cache/bex/out/show-alone-kit`.
- **The x64 `bex.exe` on an ARM PC can end while PDF pages are shown** (0.1.6 too): Windows' emulation reads 8 bytes
  too many in one instruction ([`docs/testing/vm.md`](docs/testing/vm.md), "Other gotchas"). An Intel or AMD PC doesn't do that,
  and neither does the ARM64 build, which is the one for such a PC. In `third_party/hayro`, `CachedGlyph` in
  `src/glyph_cache.rs` could end with 8 bytes that nobody reads as numbers; not done, because any other crate may have the same.
- **`tools/build-win`, two at once**: one of them can end after compiling with "failed to symlink clang-cl ... File exists"
  (cargo-xwin sets up its links at every call). Seen once on 27 Dec 2026, with an x64 and an ARM64 build. Run it again.
- **`tools/vm/lane acquire` with two `--not`** heeds only the last: `--not 1 --not 3` gave lane 1. Ask with `--lane <n>` instead.

- **`bex-browser`: dragging with the right button never asks** (in 0.1.7 too, from the code). `ux-spec.md` section 4 promises "Copy
  here", "Move here", "Create shortcuts here" and "Cancel". Files dragged with the right button from File Explorer onto a list in
  Bex are moved at once, without a question (seen on 27 Dec 2026), and in Bex's own list such a drag only opens the context menu of
  the file it began on. `bex-platform` can do both: `drops.rs` doesn't read `right_button` of the `DragState` at a drop, and says
  `right_button: false` in every `Drag` it starts. How the question is asked is in `win/drag_window.rs`, its test window.

- **`bex-preview-ui`: the page counter of a PDF stays for one frame on the presentation after it** (0.1.8, ARM64 build in
  lane 5, 30 Dec 2026): walking down a list with the preview pane open, "1 of 6" of the PDF before is still drawn on the
  first frame of each `.pptx`. Seen in a recording of every frame, made for the launch video; not looked for in the code.
  In decks with more than one slide the second slide was white for about one frame as well.

- **`bex-platform`, "Open Bex with Win+E" does nothing on Windows 11 from build 26200 on** (25H2 and the 26H2 previews; the
  owner's PC, build 26300.10251, on 29 Dec 2026, with 0.1.8): the two values are written, the switch shows on, and Win+E opens
  File Explorer all the same. Windows starts File Explorer for Win+E there without reading the key; Files, Directory Opus,
  rustyfiles and Atlas report the same (from their issue pages, no word from Microsoft). On 24H2 (26100.4349, lane 5) the same
  0.1.8 takes Win+E by `--win-e=on`, by the switch and after `BexSetup.exe`. The others now catch the key with a keyboard
  hook in a process that stays running; not built, and not decided. The switch and its sentence still promise Win+E there.

- **`bex-platform`, the watcher of a folder on a server that doesn't answer may hold up the window** (read in the code on 29 Dec
  2026, not tried): `Control::cancel` in `win/watcher.rs` holds the lock `orders` while it calls `CancelSynchronousIo`, and
  `Watcher::check` takes that lock. On a share whose answers were held back, that call itself came back only after 60 s, for a
  thread in `GetFileInformationByHandle` (measured in lane 5: `cancel.ps1` in `~/.cache/bex/out/preview-stuck-kit`).
- **`bex-preview`: after a file on a server that doesn't answer, the next file elsewhere can take up to 2 s to show**, which is
  how long a thread may hang before it is replaced. And while a server is silent, files that were already shown from it stay
  open: only two threads close files, and closing waits for the server too.

- **`bex-term`: in a Git Bash tab the names of running programs are not found** (seen on 31 Dec 2026): MSYS starts a program through a
  process that ends at once, and `started_by` in `win/programs.rs` follows parents. The question at closing has no name then. For
  somebody whose `.bashrc` replaces `PROMPT_COMMAND`, the tab closes without the question (from the code, not tried). A job object
  for each shell would know them all.

- **Two buttons are not built** (`bex-browser`): `ux-spec.md` promises "Details" and "Large icons" at the right end of the status bar
  (`status.details`, `status.icons`), and no status bar has them. Found on 30 Dec 2026.
- **`bex-preview`: a thumbnail from Windows may be drawn with too light edges** (read in the code on 30 Dec 2026, not tried):
  `pipeline/session.rs` hands it to `from_premultiplied_bgra`, while `bex-platform` gives it with straight alpha. The icon
  grid takes it as straight. Only a picture that is partly see-through would show it.
- **`bex-browser`: a program that is installed while Bex runs is missing under "New"** until Bex is started again, and so is a
  type that has gone. `install` in `shared.rs` asks for the types once, and `on_types_changed` clears the icons and the names
  of types only (read in the code on 31 Dec 2026, not tried).

- **`bex-platform`: now and then a drag out of a list shows an empty white box and no tag** ("Move to ...") for as long as it lasts;
  the drop works all the same. Seen on 31 Dec 2026 in lane 5 with a debug build of the branch with the Recycle Bin row, over that
  row and over a folder of the navigation pane, in about half of the drags, which a script made with few and quick moves. Not
  compared with 0.1.11, and the cause is not known; `show` and `ICON_WITHIN` in `win/drag_drop.rs` make the picture.

- **`bex-tags`, saving tags on a far share is slow**: on a share whose every answer came 20 ms late, one Save took 2.6 s, and 16.6 s
  at 150 ms (lane 5, 31 Dec 2026). From these times that is some 110 to 130 questions to the server, one after the other; which of
  them `bex-tags` or `bex_platform::rewrite` could leave out was not looked into. The window goes on meanwhile (21 ms at worst).

- **`bex-tags`: tags can be saved into an MP3 whose own permissions forbid writing** (read in the code on 1 Jan 2027, not tried
  with an MP3): `bex_platform::rewrite` puts a new file in the place of the old one, and for that Windows asks only about the
  folder and about deleting. The new file has the same permissions, but the date it was made is lost. Seen with a text file, where
  `store` in `text_edit.rs` of `bex-preview-ui` now opens the file for writing first; the same two lines would do for tags.

Whoever finds another one writes it here.

## Commands

Everything is built on the Mac. The VMs only run the result.

```
cargo test -p <crate>                      tests on the Mac
tools/clippy -p <crate>                    clippy with warnings as errors (not `cargo clippy`: it mixes up checkouts)
tools/check [-p <crate>]                   format, clippy for the Mac and for Windows, and the tests: clean before `dev`
cargo check -p <crate> --target aarch64-pc-windows-msvc     the Windows code must type-check too
tools/build-win [--release] [-p bex-cli]   cross-build and stage to ~/.cache/bex/out/<stage>/  (use this for any .exe).
                                           Without -p it stages bex.exe and bex-cli.exe. Every call first removes
                                           the stage's .exe files: a call with -p bex-cli after it leaves no bex.exe
                                           --updates-from <file> makes one that updates itself (docs/updates.md)
tools/vm/lane acquire --owner <you>        take a test VM: prints LANE=<n> VM=<id>
tools/vm/lane release <n> --owner <you>    give it back, always, also after a failure of your work. If `acquire`
                                           itself failed you hold nothing: do not release, do not touch a VM
```

`<stage>` is the name of your checkout's folder. In every VM that folder is `Z:\bex-out\<stage>\`.

## Using a VM

The VMPal tools are MCP tools (`mcp__vmpal__vmpal_exec`, `_screenshot`, `_tree`, `_act`, ...); load them with ToolSearch.

1. `tools/vm/lane acquire --owner <task>`, with `--not 1` when your test makes a share, a firewall rule, a registry
   key or a certificate (lane 1 is a person's own VM). Use only the VM it gives you, and release it within minutes. Do not hold a
   lane while you think, write code or build. After 15 minutes the lane goes to whoever waits: if you need longer, run
   `tools/vm/lane touch <n> --owner <task>` before then, and if it refuses, stop using the VM at once.
2. Start the app: `vmpal_exec` with `powershell.exe -NoProfile -ExecutionPolicy Bypass -File Z:\bex\tools\vm\run.ps1
   -Stage <stage> [-Arguments "C:\BexTest\names"] [-Env "BEX_LOG=debug"]`. It copies the build to `C:\dev\run\<stage>`,
   gives it an empty data folder, and prints the process id. `bex-cli.exe` needs no launcher: copy and run it directly.
3. Look: `vmpal_tree` for structure (read a new process twice), `vmpal_screenshot` with `maxWidth: 1440` for pixels.
   Drive it with `vmpal_act`.
4. Measuring speed: release build, fresh process, and **never** read that process with `vmpal_tree`, or `vmpal_act`
   without `"observe": "none"`. GPUI turns its caching off once an accessibility client connects.
5. Close the app (`taskkill /IM bex.exe`), then release the lane.

Save screenshots worth keeping under `~/.cache/bex/shots/<task>/` and give the paths in your report. Do not add
screenshots or build output to git.

## Git

Work on the branch you were started on and commit there with clear messages; never commit to `main`, never push.
Keep `Cargo.lock` committed. Do not reformat or reorganize files you were not asked to change.

## Writing code here

- Rust 2024, toolchain from `rust-toolchain.toml`. `cargo fmt` before committing.
- No `unwrap`/`expect` on anything from outside the process. Odd files must not crash a file explorer.
- Every interactive element gets `.id`, `.role`, `.aria_label` and the `.accessibility_id` from ux-spec.md section 21.
- Colours, sizes and durations come from `bex-ui` tokens. User-visible strings come from ux-spec.md.
- Comments say why, not what. No commented-out code, no TODOs without the reason and what is missing.
