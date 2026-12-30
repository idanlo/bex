# Terminal tab and S3 backend

Research from 2026-12-23. Everything runnable was run on an Apple M4 Pro with macOS 27.0.1 and Rust 1.100.0. **Nothing here has run on Windows.** All of it type-checks for `aarch64-pc-windows-msvc`.

How to read the claims:

- **[ran]** executed, on the Mac
- **[checked]** compiles for the Mac and for Windows ARM64
- **[read]** taken from source code
- **[docs]** taken from vendor documentation
- **[VM]** taken from `windows-shell.md`, which ran it in the VM
- **[inferred]** reasoned, not tested

The appendix holds the tested source, about 1,950 lines. Skip it unless you are implementing.

## The short version

| Question | Decision |
| --- | --- |
| Emulator | `alacritty_terminal` 0.26 |
| PTY | Its own ConPTY code and event loop, behind a 40-line wrapper that also reads the shell's current folder |
| Drawing | Our own GPUI `Element`: cached glyphs, no per-row shaping. Do not adopt a GPUI terminal crate |
| S3 client | Our own, about 500 lines on `ureq` 3. No Tokio |
| TLS | `native-tls`, which is SChannel on Windows. Company CAs then work without setup |
| Storage abstraction | One blocking `Backend` trait with a commit-or-abort `Sink`, as `engines.md` asks |
| Test server | `versitygw` 1.12.0, one binary, native on macOS and Windows ARM64 |

This changes three things in the other documents:

1. **No Tokio runtime is needed.** `gpui.md` section 10, `engines.md` section 5 and `preview.md` section 8.6 all assume one for S3.
2. **ConPTY:** `windows-shell.md` section 16 recommends its own wrapper. I recommend Alacritty's for version 1 and that wrapper as the fallback. Reasons are in A2.
3. **The trait is called `Backend`,** because `preview.md` already has a `Provider`.

## Dependencies

```toml
# Terminal
alacritty_terminal = { version = "0.26", default-features = false }
polling = "3.8"      # only to name types in the PTY wrapper; alacritty_terminal already uses it
memchr = "2.8"
futures = "0.3"      # channel from the PTY thread to GPUI

# S3
ureq = { version = "3.6", default-features = false, features = ["native-tls-no-default"] }
quick-xml = "0.43"
hmac = "0.13"
sha2 = "0.11"
md-5 = "0.11"
base64 = "0.23"
percent-encoding = "2.3"
jiff = { version = "1.1", default-features = false, features = ["std"] }
```

- Resolved to: alacritty_terminal 0.26.0, vte 0.15.0, polling 3.12.0, ureq 3.6.0, native-tls 0.2.18, schannel 0.1.31, quick-xml 0.43.0, jiff 1.1.1. **[ran]**
- Neither half needs a C compiler, CMake, `ring` or `aws-lc` on Windows. **[read]**
- The grid was built against both GPUI versions: crates.io 0.3.0, and `main` at `c267f38`, which `gpui.md` recommends. The appendix has the `main` version.

---

# Part A: terminal

## A1. Emulator

| Option | Verdict |
| --- | --- |
| **`alacritty_terminal` 0.26.0** | **Use.** Apache-2.0, pure Rust, includes ConPTY, damage tracking, selection, scrollback and reflow |
| `libghostty-vt` 0.2.2 | Not yet. Needs Zig or a prebuilt library that `link.exe` rejects, and its README supports only macOS **[read]** |
| `wezterm-term` | Not on crates.io. `termwiz` alone is not a terminal |
| `vt100` 0.18.1 | No PTY, no damage tracking |

### GPUI terminal crates

None is worth depending on. I went through all 320 crates that depend on `gpui`, and no terminal component targets 0.3.0. **[read]**

| Crate | License | GPUI |
| --- | --- | --- |
| `gpui-terminal` 0.1.0, `sigmadock-terminal` 0.1.2 | MIT / Apache-2.0 | 0.2.2 |
| `boltz-terminal` 0.3.3 | Apache-2.0 | 0.2.2 |
| `bezel-terminal` 0.3.4 | MIT | a fork |
| `ely-terminal` 0.1.1 | MIT | a fork |

`gpui` allows only one copy per build, so each would need porting. `bezel-terminal` is a good MIT reference for drawing box characters. **Zed's own terminal crates are GPL: do not copy from them.**

## A2. PTY

**Use Alacritty's `tty` and `EventLoop`, wrapped in `TapPty`** (appendix, `session.rs`).

The wrapper is needed because the emulator throws away the sequences that report the shell's current folder. `EventLoop` accepts any PTY type, so the wrapper reads the bytes on their way past. No fork needed. **[ran]**

```
shell -> ConPTY -> reader thread -> EventLoop thread: TapPty::read -> parser -> Term (behind a lock)
                                                            |                    |
                                                  Cwd / Prompt events      Dirty, once per frame
                                                            \________ channel ___/
                                                                        |
                                              cx.spawn on the UI thread -> cx.notify() -> Element
```

### Why not our own wrapper

`windows-shell.md` has an 80-line wrapper that ran in the VM. It is better in two ways: it returns errors where Alacritty asserts, and it closes every handle. It would still need everything around it: reader, writer, child-exit watcher, synchronized-output timeout and shutdown order. Alacritty ships that code on Windows.

The assertions are containable:

| Where Alacritty panics | What to do |
| --- | --- |
| `CreatePseudoConsole` fails | Call `Session::spawn` on a worker thread. A panic becomes a failed join, shown as "Could not start the terminal". Starting there also keeps a slow network folder off the UI thread **[ran]** for the threading |
| `ResizePseudoConsole` fails | Runs on the PTY thread, so one terminal dies |
| Zero-sized grid | Clamp to 2 columns by 1 row (done in `Size::window`) |

**This only holds with `panic = "unwind"`.** `preview.md` needs that too.

Switch to the `windows-shell.md` wrapper if the VM checks show trouble. Only `session.rs` changes. `portable-pty` 0.9 offers nothing extra and uses the old `winapi` crate.

### Rules that prevent hangs

- **The listener must never lock the terminal.** Some events are sent while the lock is already held. Set a flag and send on a channel. **[read]**
- **Drop the `JoinHandle` right after `spawn()`.** It owns the PTY. If the UI drops it later, `ClosePseudoConsole` runs on the UI thread, and before Windows 11 24H2 that waits for output to drain. **[docs]**
- **Hold the lock only to copy damaged rows.** The PTY thread spins while waiting for it. **[read]**
- **Do not call `tty::setup_env()`.** It changes Bex's own environment. Pass variables through `Options::env`.
- **Call `SetDefaultDllDirectories` at startup.** Alacritty loads `conpty.dll` by plain name, which otherwise allows DLL planting. **[read]**

### ConPTY version

Start with the one built into Windows. If its resize or mouse behavior disappoints, ship Microsoft's newer one beside `bex.exe`: `conpty.dll` (114 KB) and `OpenConsole.exe` (1.15 MB), MIT licensed. Alacritty picks it up with no code change, because the ARM64 DLL exports the names it looks for. **[read]** Loading it is untested.

### Measurements **[ran]**

| | Result |
| --- | --- |
| Key press to character in the grid, no drawing | Median 0.03 to 0.06 ms in five of six runs and 0.27 ms in the other. Two runs had outliers of 7 and 13 ms, on a busy machine |
| Copying a full 200x50 grid under the lock | 0.014 ms |
| 60 MB of text, with a reader every 16 ms | 1.4 to 2.6 s (23 to 43 MB/s), about one frame per 20 ms |
| Idle for 5 s | At most 0.01 s of CPU |
| Closing a tab | 5 microseconds for the caller, and the shell is gone 0.5 s later |
| Memory, empty terminal | 3.8 MB for the whole test process |
| Memory, 10,000 lines at 80 columns | +20 MB |
| Memory, the same after widening to 200 columns | 84 MB for the whole process |

**Default scrollback: 5,000 lines,** with a setting. A cell takes 24 bytes, so full scrollback costs `lines x columns x 24`. Empty lines cost nothing until used.

These are macOS numbers. ConPTY adds its own process and parsing. The VM saw `cmd.exe` start in 10.5 ms. **[VM]**

## A3. Drawing the grid

The full element is in the appendix (`grid.rs`). It handles text, wide characters, emoji, colors, styles, box characters, cursor, selection, keyboard, IME, mouse and wheel.

1. **Prepaint:** measure the cell, resize if the grid size changed, lock, copy damaged rows, unlock.
2. **Row cache:** each row stores what to draw in cell units, so nothing is rebuilt when the pane moves.
3. **Glyph cache:** `(character, bold, italic)` to a glyph. Each character is shaped once, ever, then drawn with `paint_glyph` at its exact cell.
4. **Paint** in five layers: backgrounds, selection, cursor, box characters and lines, then text.

Why no line shaping: ligatures and fallback fonts have widths that don't match the grid, and shaping costs time on every change.

### Frame cost on GPUI `main`, 200x54 cells **[ran]**

`Window::draw` only: no GPU work and no presenting. Three runs of each.

| | After a pause | On a busy core |
| --- | --- | --- |
| Worst case: every cell colored, every row changed | 2.0 to 2.8 ms | 1.4 to 1.5 ms |
| One key typed | 0.86 ms | 0.18 ms |
| Redraw with nothing changed | 0.76 to 0.86 ms | 0.73 to 0.74 ms |

- A frame at 120 Hz is 8.3 ms. The left column is what a user gets, since a real terminal usually draws after a pause.
- crates.io 0.3.0 was faster on a busy core (1.0 ms worst case, 0.6 ms unchanged). I did not look into why.
- Wrap the terminal in `.cached(..)` so that other panes redrawing doesn't repaint it. **[read]**

### Things that will bite

- **A layer has one draw order.** Overlapping shapes need separate layers. Outside a layer, every primitive costs a tree insert. **[read]**
- **`baseline_offset` is wrong in crates.io 0.3.0:** text sits one descent too low. `main` fixes it. The appendix computes it directly. **[ran]**
- **Round cell sizes to whole device pixels,** or backgrounds and box lines show seams.
- **Selection is not part of damage.** Redraw when it changes. Any scroll damages everything. **[read]**
- **Moving from 0.3.0 to `main`** took three edits: `pixel_delta` takes the viewport size, the clipboard calls were renamed, and `HeadlessAppContext` became `TestAppContext::builder()`.

### Fonts

Default to **Cascadia Mono**, which Microsoft lists as included with Windows 11, then Consolas. **[docs]** Not Cascadia Code: we don't draw its ligatures.

### Missing from the prototype

- Combining characters. Shape those cells as one cluster, pinned to their column.
- The IME composition text. It is stored but not drawn.
- Double, heavy, dashed and diagonal box characters, and Braille.
- Mouse reporting: only left-button presses are sent. Drag, release, other buttons and wheel are not.
- Links, search, cursor blinking and a scrollbar.
- Replies to color and size queries. Vim uses the first to choose a light or dark theme.

## A4. Input

On Windows, GPUI sends the key press first, and text follows only if nobody handled it. **[read]** So:

- **Special keys** (arrows, Enter, Ctrl+letter, Alt+letter): encode in `on_key_down` and stop propagation.
- **Text, AltGr, dead keys and IME:** return early and let `EntityInputHandler` deliver them. Check `prefer_character_input`, or AltGr breaks.

| Keys | What happens |
| --- | --- |
| Ctrl+C | Copies if there is a selection, otherwise interrupts |
| Ctrl+Shift+C, Ctrl+Shift+V, Ctrl+V, Shift+Insert | Copy or paste, always |
| **Ctrl+Shift + anything else** | **Reserved for Bex** |
| Ctrl+T, Ctrl+W, Ctrl+L, Ctrl+F and so on | Go to the shell |
| Alt + key | ESC, then the key |
| Drag, double-click, triple-click, Alt+drag | Select text, word, line, block |
| Shift+drag when a program uses the mouse | Selects anyway |
| Wheel | Scrolls back, or sends arrow keys in full-screen programs |

**This needs a decision about shortcuts.** In a terminal tab, Ctrl+W must delete a word, not close the tab. Use Ctrl+Shift+T and Ctrl+Shift+W there, as Windows Terminal does.

**Paste** turns line breaks into CR and strips ESC, so pasted text can't end the bracket early or run sequences. Ask first when pasting several lines into a shell without bracketed paste.

**[ran]** through GPUI's simulated input against a live zsh, eight checks, all pass: typing with Hebrew text, Up and Backspace, drag then Ctrl+C, Ctrl+V with an ESC inside, Ctrl+C as interrupt, wheel, return to the bottom on typing, and wheel inside `less`. Not tested: a real keyboard, AltGr, dead keys, IME.

ConPTY starts by asking for a Windows-specific key format (`?9001h`). **[VM]** Alacritty ignores the request without printing it. **[ran]** The cost is that some combinations, such as Ctrl+Shift+letter inside a program, can't be told apart. Later work.

## A5. Shells

### Which shell

Order: the user's setting, `pwsh.exe` on `PATH`, `powershell.exe`, `%ComSpec%`. This matches `windows-shell.md`. Offer WSL distributions from `HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss`.

| Shell | Start |
| --- | --- |
| cmd | `cmd.exe`, with `PROMPT` in the environment |
| PowerShell | `-NoLogo -NoExit -Command "<snippet below>"` |
| WSL | `wsl.exe -d <name> --cd <folder>` |
| cmd in `\\server\share` | `cmd.exe /k pushd "\\server\share"`, because cmd can't start in a UNC folder |

Pass the folder through `Options::working_directory`, never inside a command string.

### Knowing the current folder

Ask the shell to report it with OSC 9;9. Reading the process's folder doesn't work: PowerShell never changes it. **[docs]**

cmd, as an environment variable:

```
PROMPT=$e]9;9;$P$e\$P$G
```

PowerShell, wrapping whatever prompt the user already has. Single quotes only, so it survives the command line:

```powershell
$global:__bex = $function:prompt
function global:prompt {
  $code = $global:LASTEXITCODE
  $p = $executionContext.SessionState.Path.CurrentLocation
  $osc = if ($p.Provider.Name -eq 'FileSystem') { [char]27 + ']9;9;' + $p.ProviderPath + [char]27 + '\' } else { '' }
  $text = & $global:__bex
  $global:LASTEXITCODE = $code
  $osc + $text
}
```

Neither has been run. The parser for these sequences is tested, including sequences split across any two read boundaries. **[ran]** Bash and zsh in WSL can send OSC 7, which the parser also reads.

**Treat reported folders as untrusted.** Any program can print one. Never touch a reported `\\server\share` automatically: merely checking whether it exists can send the user's credentials to that server.

### Git Bash

Measured on 31 Dec 2026 in lane 5 (Windows 11 24H2, ARM64) with Git for Windows 2.56.1.2 for ARM64 and a debug build of Bex. Not seen: Windows 10, an x64 PC, a Git installed for one person only, a portable Git.

**Finding it.** The first of these that has `bin\bash.exe`: `InstallPath` in `SOFTWARE\GitForWindows` (HKLM, then HKCU, each in the 64-bit and the 32-bit view); `%ProgramFiles%\Git`, `%ProgramFiles(x86)%\Git`, `%LocalAppData%\Programs\Git`; a folder above a `git.exe` on `PATH` that also has `cmd\git.exe`. Only files and the registry are looked at; all shells together took 0.4 ms. A `bash.exe` on `PATH` is never taken: the one in System32 starts Linux. MinGit, which the VM has on its `PATH`, has no bash and is passed over.

**Starting it.** `bin\bash.exe --login -i` in the folder, with `CHERE_INVOKING=1` (its profile goes to the home folder otherwise) and `TERM=xterm-256color`. `MSYSTEM`, colours, prompt and title are left to Git. The title is the prompt's: `MINGW64:/c/Users/me`, and `CLANGARM64:…` on ARM64.

**Following it.** A login shell takes no `--rcfile`, so Bex's part comes in as an exported function (`BASH_FUNC___bex%%`) that `PROMPT_COMMAND` names. It runs before the first prompt, after the person's own files, and sets up the rest: a last entry of `PROMPT_COMMAND` for the exit code, the prompt and the folder, `PS0` for "a command starts", and a mark in `PS1`, because Ctrl+L shows the prompt again without `PROMPT_COMMAND` and "Clear" waits for it. `/c/x` and `//server/x` are turned into Windows' paths by Bex. Others, such as `/tmp`, need `pwd -W` in a process of its own (26 ms), asked only when the folder has changed.

| `.bashrc` | What is left |
| --- | --- |
| adds to `PROMPT_COMMAND`, before or after, or makes a new `PS1` each time | Everything seen: folder, and `$?` in the person's prompt |
| replaces `PROMPT_COMMAND` | The folder still follows, from the title. Bex doesn't know when a command runs, so "Clear" empties only the history |
| `set -u`, `alias printf=…` | Everything |

**What does not work.** The names of running programs: MSYS starts a program through a process that ends at once, so nothing leads from `sleep.exe` to its shell. The question at closing says "A command is still running." without the name.

**Time to the first prompt** (`bex-cli term bench`, 8 rounds in turn): Git Bash 419 ms (382 to 449), Command Prompt 47 ms (23 to 51). Bex's part of a prompt takes 2 ms or less. The same login bash started inside a tab without Bex's part took 620 to 720 ms with its end, so the wait is Git Bash's own.

Closing a tab with `sleep 200 & sleep 100` in it left no `bash.exe` and no `sleep.exe`.

### Environment

- Bex runs for days, so its own environment goes stale. Build a fresh one with `CreateEnvironmentBlock` for each terminal.
- Set `COLORTERM=truecolor` and `TERM_PROGRAM=Bex`. Do not pretend to be Windows Terminal with `WT_SESSION`.
- Outside Windows, set `TERM=xterm-256color`. Without it `less` never entered full-screen mode. **[ran]**

### Closing

Dropping `Session` is enough. Before that, ask only when a program is running: compare the shell's child processes, or use prompt marks where available. Programs may write to the clipboard (OSC 52) but never read it. Open links only on Ctrl+click, and only `http` and `https`.

## A6. Version 1

**In:** the four shells, "Open terminal here", folder in the tab title, "Show in Bex" for the current folder, colors and styles, wide characters and emoji, scrollback, selection, copy and paste, IME, bracketed paste, full mouse reporting, font size, theme from Bex.

**Later:** search, links, split panes, prompt-to-prompt jumps, ligatures, images, the Windows key format, saved sessions, elevated terminals.

---

# Part B: S3

## B1. Client

| | Ours | `aws-sdk-s3` 1.166 | `object_store` 0.14.3 | `rusty-s3` 0.12 |
| --- | --- | --- | --- | --- |
| Clean release build | 19 s | 6 min 22 s, with other builds running | 2 min | not built |
| Test program | 1.4 MB | 10.6 MB | 5.4 MB | |
| Async runtime | none | Tokio | Tokio | none |
| C code | none | `aws-lc` | `aws-lc` | none |
| Lists buckets | yes | yes | no | no |
| Server-side copy | yes | yes | yes | no |

**[ran]** for the build rows, **[read]** for the rest.

Speed didn't separate them: listing 15,000 objects took 0.75 to 1.7 s with each, and the server was the limit.

**Why our own:** on-prem servers differ in small ways, and we need control over addressing, checksums, headers and error text. The size and build time matter too. The price is that we own the signing code. It reproduces three of AWS's published example signatures exactly. **[ran]**

**Switch to `aws-sdk-s3` if** AWS single sign-on, S3 Express or access points become requirements.

## B2. What was tested **[ran]**

| Check | versitygw 1.12 | MinIO 2025-09-07 |
| --- | --- | --- |
| List buckets, create bucket | pass | pass |
| Keys with spaces, `+`, `&`, `?`, `#`, `%20`, Hebrew, accents | pass | pass |
| HEAD, range, server copy, batch delete, presigned link | pass | pass |
| 13 MiB multipart upload | pass | pass |
| `NoSuchBucket`, `NoSuchKey` | pass | pass |
| `a//b` and `a/../b` keys | refused or hidden by the server | refused by the server |
| Virtual-host addressing | pass | not tried |
| Stale `If-Match` returns 412 | pass | not tried |
| HTTPS: private CA file, and verification off | pass | not tried |
| HTTPS: private CA not installed | refused, as it should be | not tried |
| Through an explicit proxy | pass | not tried |
| First page of 1,000, on localhost | 48 to 71 ms | 48 to 71 ms |

Not tested: AWS itself, Ceph, NetApp, Dell or any other appliance.

## B3. Connections

```
name, endpoint, region, addressing, credentials source, TLS trust, proxy
```

| Setting | Default |
| --- | --- |
| Region | `us-east-1` for custom endpoints. On an error naming another region, switch and retry once |
| Addressing | Path style for custom endpoints, virtual-host for AWS |
| TLS trust | Windows certificate store. Or this CA file. Or don't verify, with a permanent warning on the tab |
| Proxy | None for custom endpoints, system for AWS |

**TLS.** `native-tls` uses SChannel, so a company CA rolled out by policy works at once. `rustls` would ship its own certificate list and need a C compiler for its default crypto. With a CA file, **only** that CA is trusted. **[read]**

**Certificates on Windows 10.** Nobody has seen Bex refuse a server on Windows 10 yet. What follows was run on Windows 11 24H2, or read in Microsoft's documentation. How SChannel in Windows 10 numbers its errors is not known from a run.

- **A public server that Bex refused and browsers accepted.** Windows ships with only a few public authorities in its store. The others are in a list inside `crypt32.dll`, and Windows adds one to the store when a program first needs it. `CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE` turns off not only the download of a newer list but also the use of the one that is there. **[ran]** With the flag, a Sectigo chain was `CERT_E_UNTRUSTEDROOT` on a PC where nothing had needed it before. Without it, it was accepted. On Windows 11 too: it depends on what was used on that PC, not on the version.
- **Without that flag nothing goes to the network** as long as `CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL` and `CERT_CHAIN_DISABLE_AIA` are set. **[ran]** Windows' log of DNS questions and its table of connections had none to `ctldl.windowsupdate.com`, also with the downloaded list removed. The same call with neither flag asked for it twice and connected, so the watch would have seen it. `tests/authorities.rs` in `bex-s3` checks the flags and the verdict. A process that was once told no about an authority goes on hearing it, whatever flags it asks with, so compare flags in processes of their own. **[ran]**
- **S3 with nothing to set up: remember the first certificate, and stop when it changes.** The owner's decision of 24 Dec 2026, because S3 Browser "works flawlessly" on a Windows 10 PC where Bex 0.1.1 stopped and asked. What Bex does is in `ux-spec.md`, "Certificates"; the rules are one pure function, `decide` in `bex-s3/src/decide.rs`, and what acts on them is `Keeper` there.
  - *What it is worth.* As with SSH: whoever stands between the PC and the server the very first time is not noticed. Whoever comes later is, before a request, a key or a signature is sent. 0.1.1 asked the first time, and somebody who can't get a fingerprint presses Trust.
  - *After the handshake.* The verdict comes in the middle of the handshake, when the server has only shown a certificate, and anybody can show a copy. So it is remembered when the handshake is through, which only who has the key gets to.
  - *A renewal* needs the issuer's certificate from the server, both times: what is compared is the issuer's public key (SHA-256, `issuer_key` in `connections.json`), and the signature has to be right. The issuer's name alone is worth nothing, because anybody can write it. The names in the certificate have to be the same ones, or any other server of the company could stand in. A server that sends only its own certificate stops at a renewal, because nobody can know who signed it. `tests/decides.rs` has an impostor with the same name, one that sends the real issuer's certificate along, and another server of the same authority.
  - *Fetching by itself* is the `GET` below with 5 seconds instead of 15, once for each server's certificate and start of Bex, at most three times for one address (a server that makes a new certificate for every connection would otherwise make Bex ask without end), and only for the issuer of the server's own certificate: an address in a certificate that came from the network is only asked at a press.
  - *Seen on Windows 11 24H2* (a test VM, 24 Dec 2026, servers on 127.0.0.1 with a log of every connection). A server with a certificate of its own, one of an unknown authority, one for another name and one that leaves out an issuer nobody here knows listed their files with endpoint and keys alone. For the two that left the issuer out, one `GET /issuing.cer` with `user-agent`, `accept` and `host` arrived for each, some 5 ms after the refused handshake, and none with the setting off. A changed certificate, an impostor with the authority's name, and a server Windows had accepted until then were left with 0 requests. "Don't trust it" ended the open connection within the same second. Meanwhile no process of Bex asked for a name in the DNS.
  - *A server is all its addresses* (two reviews of 24 Dec 2026). With virtual-host addresses every bucket is a host. Taken one by one, somebody in between could wait for a bucket that was never opened and be remembered there. So what is known about the endpoint counts for `<bucket>.<endpoint>` and the other way round (`same_server` in `decide.rs`), and the endpoint of another saved location is never taken for a bucket.
  - *When it begins.* What Windows accepted (`vouched`) is written down from the first "Test connection" on, before the location is saved. Otherwise a server that passed the test and was changed before "Add" would have been met as new.
  - *Two copies of Bex on one data folder.* Before a decision the file is read again, and after it is written at once. Both sides' changes are merged by location and certificate; if both remembered another one for one address, the first on the disk stays. An entry that can't be read puts its address into `ask_at`: a damaged file makes Bex ask, not forget.
  - *What it doesn't cover.* For a location of 0.1.0 that was never opened since, Bex can't know that Windows used to accept the server. Several machines behind one address, each with a certificate that it made itself, look exactly like somebody in between: Bex remembers the first and stops at the second, until a person has trusted each.
- **Other programs fetch by themselves; until 0.1.1 Bex only when somebody asked.** A server should send the certificates between its own and the authority. When it doesn't, .NET (so PowerShell) and Edge follow the address in the certificate (AIA) and accept the server. **[ran]** Windows then keeps the fetched certificate in the user's store of intermediate authorities, and from then on Bex accepts the server as well. That is what .NET does. Edge fetches too, but leaves nothing behind. **[ran]** So "it works in Edge" says nothing about Bex, and the same server can work on one PC and not on the next. Bex says what is missing and whom it would ask, and does it when that button is pressed (next point).
- **"Fetch certificate": our own `GET`, not Windows' function for it.** **[ran]** Both were tried in the VM against a server that writes down every byte. `CryptRetrieveObjectByUrlW` (`cryptnet.dll`) with `CRYPT_WIRE_ONLY_RETRIEVAL` alone answered `401 WWW-Authenticate: Negotiate` with a log-on that holds the PC's name and its workgroup, before anybody was asked. With `CRYPT_NO_AUTH_RETRIEVAL` as well it didn't. In both cases it followed a redirect to another host. After the runs the user's cache of URLs held the answers. Ours (`bex-s3`, `issuer.rs`) sends one request with four lines, `GET <path>`, `user-agent: bex`, `accept: */*` and `host`, and leaves nothing outside Bex's settings. What the hostile server saw: one connection and one request for each press, nothing for any other host, no log-on after the `401`, nothing after `302` to `http://` elsewhere and to `file://`. With Bex alone at work, Windows' log of DNS questions stayed empty for all programs, and no certificate and no cached URL was left.
  - *Which addresses.* Only `http://`. Not `https://`: that server has a certificate too, which nobody has judged. Not `file:` or `\\server\share`, where Windows logs on by itself. Not `ldap://host/`, the same. Not `ldap:///` without a host either: it means the PC's own domain, where many companies' certificates do name one, but the call that does it (`ldap_init` with no host) means a log-on with the person's account as a rule, and no VM is in a domain to show whom it talks to. Bex then says that the certificate names an address "but none that starts with http://". An address with `user:password@` is not asked.
  - *Limits.* 64 KB, 10 seconds for an answer and 15 for all, no redirects, "Stop" in the tab. The answer must be one certificate or a small `.p7b` or `.pem`, and hold the one whose key signed the certificate it is for. Up to four in a row from the same server for one press. Another server is another press, with its name on the button.
  - *What it is worth.* A fetched certificate goes to `CertGetCertificateChain` in `hAdditionalStore`, which only helps to find the way to an authority. It never goes where the file of "Choose certificate…" goes. **[ran]** A chain that was completed and ends at an authority the PC doesn't know is refused with 0x800B0109 as before, and a self-signed certificate among the fetched changes nothing.
  - *A server on SChannel hides the fault.* **[ran]** Windows builds the whole chain for a *server* too, fetches what is missing for it, and sends it along. So a test server that uses SChannel can't show this case. `tests/issuers.rs` takes one in Python on Windows.
- **How Windows is asked for TLS.** `SCH_CREDENTIALS` is needed for TLS 1.3 and exists since 1809 **[read]**. .NET uses it from build 18836 on, curl only from 20348 on, and neither tries the older `SCHANNEL_CRED` when it fails **[read]**. Bex does, once, with TLS 1.2, and "Copy details" says which one it was and Windows' number for the first. **[ran]** With the newer one spoiled on purpose (0x8009030D), the older one made a TLS 1.2 connection on Windows 11. Whether any Windows 10 needs it is not known.
- **What IT can do about it**, best first: let the server send the whole chain; install the certificate in between on the PCs (Intermediate Certification Authorities); give out one `.pem` with **both** the authority's certificate and the one in between. The authority's file alone isn't enough when the one in between is what is missing. **[ran]** Bex reads `.pem`, `.crt` and `.cer`, not `.p7b`.
- **Windows 10 has no TLS 1.3 client.** **[read]** It appeared in build 20348. A server that only speaks 1.3 can't be reached from there, by nothing that uses Windows' TLS. Browsers bring their own and do reach it. Windows' number for it, `SEC_E_UNSUPPORTED_FUNCTION`, reads like a fault of Bex. Bex reads the version out of the greeting instead, which isn't encrypted, so it also knows which versions this Windows offered.
- **A failed handshake is no refused certificate.** SChannel turns alerts of the server into numbers that sound like its own verdict: `SEC_E_UNTRUSTED_ROOT` is also what it says when the server answers `unknown_ca`, because it doesn't know *this* PC. Only what Bex's own check of the chain says counts as one. Everything else is "Can't make a secure connection", without a trust button, because there is nothing to trust.
- **"Copy details"** has all of this for one refusal: the greeting, each certificate, where each issuer was found, and every flag of the chain by name. It is what to ask for when somebody reports a certificate problem.

**Proxy.** `ureq` reads `HTTP_PROXY` by itself unless told otherwise, so always pass the proxy explicitly. **[ran]** Two limits:

- It tunnels plain HTTP through `CONNECT` as well. **[ran]** Many company proxies allow that only on port 443, so `http://` endpoints behind one may fail. **[inferred]**
- Its Windows proxy support skips PAC scripts and the `<local>` exception. **[read]** Ask WinHTTP ourselves.

**Credentials.**

- Read `~/.aws/config` and `~/.aws/credentials` ourselves: profile, region, `endpoint_url`, `ca_bundle`, `addressing_style`, `credential_process`. Plus the usual environment variables.
- For SSO and assumed roles, run `aws configure export-credentials` if the AWS CLI is installed.
- Store typed keys in Windows Credential Manager through `CredWriteW`. Never in our settings file, never in logs.

**The "Test connection" button must list, not HEAD.** With a wrong secret, HEAD returned an empty 403. The same mistake on a list returned "SignatureDoesNotMatch". **[ran]**

## B4. How S3 behaves as folders

| Topic | Rule |
| --- | --- |
| Folders | Don't exist. Show common prefixes for `/`. "New folder" writes an empty object ending in `/`; hide that marker inside its own folder |
| Same name twice | An object `a` and a folder `a/` can both exist. Key rows by full key and kind |
| Order | Pages arrive by UTF-8 bytes, up to 1,000 at a time. Show them as they come |
| Sorting by date or size | Needs every page. Load on to a cap (start with 50,000), then say "Sorted among the first 50,000" |
| Filter box | On a partial listing, offer "Search this prefix on the server" |
| Folder size | Unknown until counted. Never automatic: large buckets cost money to list |
| Rename | Copy, then delete. A folder means one copy per object and can stop halfway. Say so in the dialog |
| Copy | On the server up to 5 GB per object, in parts above that. Resend the storage class or it resets |
| Delete | 1,000 keys per request, each with its own result. No recycle bin. Versioned buckets only hide the object |
| Upload | One PUT below 8 MiB, then 8 MiB parts, larger when needed to stay under 10,000. Abort on cancel |
| Download | To a temporary name, then rename. Clean names first (`local_name` in the appendix): keys may contain `..`, `:` or `NUL` |
| Share link | Signed locally, 7 days at most. Shorter with temporary credentials |

### Traps

- **An empty PUT or POST needs `Content-Length: 0`.** `ureq` leaves it out, and MinIO answers "MalformedXML". **[ran]**
- **A 200 can be an error.** Copy and complete-multipart may return 200 with an `<Error>` body. Always read it. **[docs]**
- **Batch delete needs `Content-MD5`** on older servers. We always send it.
- **Sign the payload over plain HTTP.** Over HTTPS, `UNSIGNED-PAYLOAD` avoids hashing everything twice.
- **Don't follow redirects.** The signature covers the host name.
- **Servers disagree about XML namespaces.** The parser ignores them.
- **Clock errors** show up as `RequestTimeTooSkewed`. Retry once with the offset from the response's `Date` header. Not written yet.

### Error text

| Error | Say |
| --- | --- |
| `SignatureDoesNotMatch`, `InvalidAccessKeyId` | "The access key or secret is wrong" |
| `AccessDenied` on the bucket list | "You can't list buckets. Type a bucket name to open it" |
| `AccessDenied` in a folder | "You don't have permission to list this folder" |
| Certificate failure | "This server's certificate isn't trusted", with a link to the TLS setting |
| Connection refused, timeout | "Can't reach `host:port`", with Retry |

Retry 500, 502, 503, 504, `SlowDown` and dropped connections up to four times with growing random delays. Never retry other 4xx. Not written yet.

## B5. Threads

The client blocks, so it needs threads, not a runtime.

| Work | Where |
| --- | --- |
| Listing, HEAD, previews | Threads of our own, at most 8 per connection. Not `spawn_blocking` on GPUI `main`: its threads never end (gpui.md, "Frames and idling") |
| Uploads and downloads | The engine's own workers, start with 8 per connection |

On crates.io 0.3.0 there is no `spawn_blocking`. Use our own threads there.

**Cancelling:** check the flag between reads. A read that is already waiting can't be interrupted and ends at its timeout. Use 5 s to connect and 10 s per read for anything interactive, 30 s for transfers. `preview.md` expects cancelling to abort the request at once; it won't, so a stalled server can hold a preview worker for up to 10 s.

## B6. Version 1

**In:** connections from AWS profiles or typed keys, bucket list or a typed bucket, browsing with streaming pages, upload, download, copy and delete through the shared engine, multipart, new folder, rename one object or a folder (with a warning), presigned links, properties, previews by range, custom CA, proxy.

**Later:** versions, tags, storage class changes, server-side encryption settings, resuming uploads after a restart, AWS SSO without the CLI, bucket creation and policies.

---

# Part C: the shared `Backend` trait

This is the shape `engines.md` asks for, implemented for local files and S3, and tested against a live server. The full code is in the appendix (`backend.rs`, `s3.rs`).

```rust
pub enum Location { Home, ThisPc, Local(PathBuf), S3 { conn: Arc<str>, bucket: Arc<str>, key: Arc<str> } }

/// Blocking and object safe: always called on a worker thread, never the UI thread.
pub trait Backend: Send + Sync {
    fn caps(&self) -> Caps;
    fn volume(&self, at: &Location) -> VolumeKey;
    fn list(&self, at: &Location, cancel: &Cancel, sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>) -> Result<()>;
    fn stat(&self, at: &Location) -> Result<Entry>;
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>>;
    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>>;
    fn create_dir(&self, at: &Location) -> Result<()>;
    fn delete(&self, at: &Location) -> Result<()>;
    fn delete_many(&self, items: &[Location], cancel: &Cancel) -> Result<Vec<(Location, Error)>>;
    fn rename(&self, from: &Location, to: &Location, replace: bool) -> Result<()>;          // default: Unsupported
    fn copy_native(&self, from: &Location, to: &Location, cancel: &Cancel, progress: &mut dyn FnMut(u64)) -> Result<()>; // same
}
/// Dropping a sink without `commit` aborts and leaves nothing behind.
pub trait Sink: Write + Send { fn commit(self: Box<Self>) -> Result<()>; }
```

A tab holds a `Location`, or is a terminal or an analyzer that holds one.

**Differences from the `engines.md` sketch:**

- `list` takes a `Cancel`.
- `delete_many` is new, because S3 deletes 1,000 objects in one request.
- `Sink` has no `abort`: dropping it does that.
- The metadata goes into `open_write`, because S3 needs it before the first byte.
- `engines.md` also wants pausing (`JobCtl`) and a richer copy result. Add them there; they change nothing here.

**Tested [ran]:** a 20 MB file went local, to S3, copied on the server, and back, byte for byte. A cancelled upload and a cancelled download left nothing behind. A file of exactly two parts works. Overwriting is refused unless asked for. Deleting "everything in the bucket" is refused.

**The local version here uses `std::fs` and only shows the contract.** Use the listing code from `windows-shell.md`, which keeps all names in one buffer. Let it fill its own structure instead of going through `Vec<Entry>`.

### Where the abstraction has to leak

| Feature | Local | S3 | How the UI knows |
| --- | --- | --- | --- |
| Recycle bin and undo of a delete | yes | no | `recycle_bin` |
| Live updates | yes | no: refresh by hand and after our own changes | `watch` |
| Shell icons, thumbnails, preview handlers, native menu, Properties | yes | no: use the extension's icon, our previews and our menu | `real_paths` |
| Open with another program | directly | download to a temporary file, then offer to upload changes | `real_paths` |
| Drag to Explorer | paths | download first | `real_paths` |
| Rename is instant and all-or-nothing | yes | no | `rename` |
| Keep modified time | yes | no: show the upload time | `set_times` |
| Names differing only in case | no | yes: ask when downloading both | `case_sensitive` |
| Share link | no | yes | `share_links` |
| Free space | yes | no | hide it |

UI code must ask `caps`, never "is this S3?".

---

# Part D: S3 test server

**`versitygw` 1.12.0,** Apache-2.0. Objects are plain files in a folder. Bind to 127.0.0.1 only, and stop it when done.

## macOS **[ran]**

```sh
mkdir -p ~/.cache/bex/s3/data && cd ~/.cache/bex/s3
curl -fLO https://github.com/versity/versitygw/releases/download/v1.12.0/versitygw_v1.12.0_Darwin_arm64.tar.gz
echo "82ac17ed41ab90feff4faf02c4e97ed9ef6bbfa5f20575171376deb54b40f6b3  versitygw_v1.12.0_Darwin_arm64.tar.gz" | shasum -a 256 -c
tar xzf versitygw_v1.12.0_Darwin_arm64.tar.gz
ROOT_ACCESS_KEY=test ROOT_SECRET_KEY=testsecret \
  ./versitygw_v1.12.0_Darwin_arm64/versitygw --port 127.0.0.1:7070 --keep-alive --quiet posix "$PWD/data"
```

Connect to `http://127.0.0.1:7070`, region `us-east-1`, key `test`, secret `testsecret`. Stop with Ctrl+C.

- `--keep-alive` is off by default. Without it, timings are wrong.
- Virtual-host addressing: add `--virtual-domain localhost:7070` and connect to `http://localhost:7070`.
- HTTPS: add `--cert` and `--key` with **absolute** paths.

## Windows ARM64 **[ran]**

```powershell
$dir = 'C:\dev\s3'; New-Item -ItemType Directory -Force "$dir\data", "$dir\meta" | Out-Null; Set-Location $dir
curl.exe -fLO https://github.com/versity/versitygw/releases/download/v1.12.0/versitygw_v1.12.0_Windows_arm64.zip
(Get-FileHash versitygw_v1.12.0_Windows_arm64.zip).Hash -eq '70C6C30319257779D4F57035D1602A704C21D053B8C34DEF10A62242D6B8121F'
Expand-Archive versitygw_v1.12.0_Windows_arm64.zip . -Force
$env:ROOT_ACCESS_KEY = 'test'; $env:ROOT_SECRET_KEY = 'testsecret'
$s3 = Start-Process .\versitygw_v1.12.0_Windows_arm64\versitygw.exe -PassThru -WindowStyle Hidden `
  -ArgumentList '--port','127.0.0.1:7070','--keep-alive','--quiet','posix','--sidecar',"$dir\meta","$dir\data"
# when done:  Stop-Process $s3
```

`--sidecar` is needed on NTFS: without it the program exits at once, and with `--nometa` uploads in parts fail.

## Test data

Write files straight into the server's folder: `data\<bucket>\...`. On macOS, 1,500 files created this way listed correctly in 45 ms. **[ran]**

```sh
cd ~/.cache/bex/s3/data && mkdir -p bex-test/flat bex-test/tree
seq -f "bex-test/flat/file-%05g.txt" 1 5000 | while read -r f; do echo "$f" > "$f"; done
for d in $(seq 1 50); do mkdir -p "bex-test/tree/dir-$d"; echo x > "bex-test/tree/dir-$d/a.txt"; done
```

```powershell
$b = 'C:\dev\s3\data\bex-test'; New-Item -ItemType Directory -Force "$b\flat" | Out-Null
1..5000 | ForEach-Object { [IO.File]::WriteAllText(('{0}\flat\file-{1:d5}.txt' -f $b, $_), "object $_") }
1..50 | ForEach-Object { New-Item -ItemType Directory -Force "$b\tree\dir-$_" | Out-Null; [IO.File]::WriteAllText("$b\tree\dir-$_\a.txt", 'x') }
```

The first loop ran as written and its 5,000 files listed correctly. **[ran]** The PowerShell one has not been run. For real uploads, 20,000 PUTs on 32 threads took 4.1 s. **[ran]**

**Second server: MinIO,** last release `RELEASE.2025-09-07T16-13-09Z`. It is stricter and caught the `Content-Length` bug. AGPL and no longer maintained, so use it for tests only and never ship it. There is no Windows ARM64 build; the x64 one would run emulated.

---

# Risks

| # | Risk | What to do |
| --- | --- | --- |
| 1 | **The terminal has never run on Windows** | Run `session.rs` in the VM first, before building any UI on it |
| 2 | **Built-in ConPTY repaints on resize** and may hold back mouse or OSC sequences **[inferred]** | Check in the VM. Fallback: ship `conpty.dll` |
| 3 | **The customer's S3 server behaves differently** | Ask which product it is. Keep addressing, region and TLS adjustable, and log requests without secrets |
| 4 | **We own the signing code** | Three AWS vectors in the tests. Add one for session tokens |
| 5 | **Alacritty panics take down more than one tab** | `panic = "unwind"`, spawn on a worker thread |
| 6 | **Stalled servers hold threads** for up to a timeout | Separate limits for browsing and transfers |
| 7 | **Closing a terminal hangs before 24H2** | It would hang the PTY thread, not the UI. Test on 23H2 if we support it |
| 8 | **Alacritty leaks two handles per terminal** **[read]** | Small. Report it upstream |
| 9 | **Company proxies refuse `CONNECT`** to other ports | Default to no proxy for custom endpoints |
| 10 | **Folder rename on S3 stops halfway** | Copy everything first, delete only after all copies succeed |

# To check in the VM

1. Port `session.rs`'s test program to `cmd.exe`: start, type, resize, exit code, close.
2. Do OSC 9;9 sequences get through the built-in ConPTY, from both cmd and PowerShell?
3. Resize while `Get-ChildItem -Recurse` is printing. Look for duplicated or missing lines.
4. `vim` in WSL: colors, mouse, wheel, exit.
5. Close a tab during heavy output. Are `conhost.exe` and the shell gone?
6. AltGr on a German layout, dead keys on a French one, a Japanese IME.
7. Frame time of `grid.rs` with DirectWrite and Cascadia Mono.
8. `versitygw.exe` on NTFS: does it need `--sidecar`?
9. S3 over HTTPS with the test CA in the Windows certificate store, then without it.
10. A PowerShell user with `oh-my-posh`: does the prompt survive our wrapper?

---

# Appendix: tested source

Prototype quality. The tests inside pass, and the terminal and S3 code passed the live checks above.

## `keys.rs`

Key, paste and mouse encoding.

```rust
//! Key -> bytes for keys that do not produce text. Text (incl. AltGr, dead keys, IME) arrives through the input handler.
#[derive(Clone, Copy, Default)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// `key` uses GPUI's names ("up", "pageup", "f5", "a"). None: let the text path or the app's bindings have it.
pub fn encode(key: &str, m: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let p = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let csi = |fin: char| {
        if p > 1 {
            format!("\x1b[1;{p}{fin}")
        } else if app_cursor {
            format!("\x1bO{fin}")
        } else {
            format!("\x1b[{fin}")
        }
    };
    let tilde = |n: u8| if p > 1 { format!("\x1b[{n};{p}~") } else { format!("\x1b[{n}~") };
    let f14 = |fin: char| if p > 1 { format!("\x1b[1;{p}{fin}") } else { format!("\x1bO{fin}") };
    let alt = |s: &str| if m.alt { format!("\x1b{s}") } else { s.to_string() };
    Some(
        match key {
            "up" => csi('A'),
            "down" => csi('B'),
            "right" => csi('C'),
            "left" => csi('D'),
            "home" => csi('H'),
            "end" => csi('F'),
            "insert" => tilde(2),
            "delete" => tilde(3),
            "pageup" => tilde(5),
            "pagedown" => tilde(6),
            "f1" => f14('P'),
            "f2" => f14('Q'),
            "f3" => f14('R'),
            "f4" => f14('S'),
            "f5" => tilde(15),
            "f6" => tilde(17),
            "f7" => tilde(18),
            "f8" => tilde(19),
            "f9" => tilde(20),
            "f10" => tilde(21),
            "f11" => tilde(23),
            "f12" => tilde(24),
            "enter" => alt("\r"),
            "escape" => alt("\x1b"),
            "tab" if m.shift => "\x1b[Z".into(),
            "tab" => alt("\t"),
            "backspace" => alt(if m.ctrl { "\x08" } else { "\x7f" }),
            "space" if m.ctrl => alt("\0"),
            k if m.ctrl && k.len() == 1 => {
                let c = match k.as_bytes()[0] {
                    c @ b'a'..=b'z' => c - b'a' + 1,
                    b'[' | b'3' => 0x1b,
                    b'\\' | b'4' => 0x1c,
                    b']' | b'5' => 0x1d,
                    b'6' | b'^' => 0x1e,
                    b'/' | b'-' | b'7' | b'_' => 0x1f,
                    b'8' => 0x7f,
                    b'2' | b'@' => 0,
                    _ => return None,
                };
                alt(&(c as char).to_string())
            }
            k if m.alt && k.chars().count() == 1 => format!("\x1b{}", if m.shift { k.to_uppercase() } else { k.to_string() }),
            _ => return None,
        }
        .into_bytes(),
    )
}
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    // Strip ESC so pasted text can neither end the bracket early nor run sequences.
    let t: String = text.replace("\r\n", "\r").replace('\n', "\r").chars().filter(|c| *c != '\x1b').collect();
    if bracketed { format!("\x1b[200~{t}\x1b[201~").into_bytes() } else { t.into_bytes() }
}
/// 1-based cell; `button` 0/1/2, 64/65 wheel, +32 for motion.
pub fn sgr_mouse(button: u8, m: Mods, col: usize, row: usize, press: bool) -> Vec<u8> {
    let b = button + 4 * m.shift as u8 + 8 * m.alt as u8 + 16 * m.ctrl as u8;
    format!("\x1b[<{b};{col};{row}{}", if press { 'M' } else { 'm' }).into_bytes()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn e(k: &str, s: bool, a: bool, c: bool, app: bool) -> String {
        String::from_utf8(encode(k, Mods { shift: s, alt: a, ctrl: c }, app).unwrap()).unwrap()
    }
    #[test]
    fn table() {
        assert_eq!(e("up", false, false, false, false), "\x1b[A");
        assert_eq!(e("up", false, false, false, true), "\x1bOA");
        assert_eq!(e("left", false, false, true, true), "\x1b[1;5D");
        assert_eq!(e("delete", true, false, false, false), "\x1b[3;2~");
        assert_eq!(e("f5", false, false, false, false), "\x1b[15~");
        assert_eq!(e("c", false, false, true, false), "\x03");
        assert_eq!(e("b", false, true, false, false), "\x1bb");
        assert_eq!(e("backspace", false, false, true, false), "\x08");
        assert!(encode("a", Mods::default(), false).is_none());
        assert_eq!(paste("a\r\nb\x1b[201~", true), b"\x1b[200~a\rb[201~\x1b[201~");
        assert_eq!(sgr_mouse(0, Mods { ctrl: true, ..Default::default() }, 3, 4, true), b"\x1b[<16;3;4M");
    }
}
```

## `osc.rs`

Finds the shell's folder and prompt marks in the byte stream.

```rust
//! alacritty_terminal drops OSC 7 / 9;9 / 133, so the byte stream is tapped before the parser.
use memchr::memchr;

#[derive(Debug, PartialEq, Clone)]
pub enum ShellMark {
    Cwd(String),
    Prompt(char),
}

/// Finds `ESC ] ... (BEL | ESC \)` across read boundaries. Costs one memchr(ESC) scan of plain output.
#[derive(Default)]
pub struct OscTap {
    state: State,
    buf: Vec<u8>,
}
#[derive(Default, PartialEq)]
enum State {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
}
const MAX: usize = 4096;

impl OscTap {
    pub fn feed(&mut self, mut b: &[u8], mut found: impl FnMut(ShellMark)) {
        while !b.is_empty() {
            match self.state {
                State::Ground => match memchr(0x1b, b) {
                    Some(i) => {
                        b = &b[i + 1..];
                        self.state = State::Esc
                    }
                    None => return,
                },
                State::Esc => {
                    self.state = match b[0] {
                        b']' => {
                            self.buf.clear();
                            State::Osc
                        }
                        0x1b => State::Esc,
                        _ => State::Ground,
                    };
                    b = &b[1..];
                }
                State::Osc => {
                    let i = b.iter().position(|c| matches!(c, 0x07 | 0x1b)).unwrap_or(b.len());
                    // Oversized strings (OSC 52, images) are skipped, not collected.
                    if self.buf.len() <= MAX {
                        self.buf.extend_from_slice(&b[..i.min(MAX + 1)]);
                    }
                    if i == b.len() {
                        return;
                    }
                    if b[i] == 0x07 {
                        self.emit(&mut found);
                        self.state = State::Ground
                    } else {
                        self.state = State::OscEsc
                    }
                    b = &b[i + 1..];
                }
                State::OscEsc => {
                    if b[0] == b'\\' {
                        self.emit(&mut found);
                        self.state = State::Ground;
                        b = &b[1..];
                    } else {
                        self.state = State::Esc
                    }
                }
            }
        }
    }
    fn emit(&mut self, found: &mut impl FnMut(ShellMark)) {
        if self.buf.len() > MAX {
            return;
        }
        let Ok(s) = std::str::from_utf8(&self.buf) else { return };
        if let Some(p) = s.strip_prefix("9;9;") {
            found(ShellMark::Cwd(p.trim_matches('"').to_string()))
        } else if let Some(u) = s.strip_prefix("7;") {
            if let Some(p) = file_url(u) {
                found(ShellMark::Cwd(p))
            }
        } else if let Some(m) = s.strip_prefix("133;").and_then(|m| m.chars().next()) {
            found(ShellMark::Prompt(m))
        }
    }
}
fn file_url(u: &str) -> Option<String> {
    let rest = u.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let (mut out, b, mut i) = (vec![], path.as_bytes(), 0);
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = path.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(h);
            i += 3
        } else {
            out.push(b[i]);
            i += 1
        }
    }
    let s = String::from_utf8(out).ok()?;
    // file:///C:/x -> C:/x
    Some(if s.as_bytes().get(2) == Some(&b':') { s[1..].to_string() } else { s })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(chunks: &[&[u8]]) -> Vec<ShellMark> {
        let (mut t, mut v) = (OscTap::default(), vec![]);
        for c in chunks {
            t.feed(c, |m| v.push(m));
        }
        v
    }
    #[test]
    fn marks() {
        let c = |s: &str| ShellMark::Cwd(s.into());
        assert_eq!(run(&[b"hi\x1b]9;9;C:\\Users\x1b\\PS>"]), [c("C:\\Users")]);
        assert_eq!(run(&[b"\x1b]9;9;\"C:\\a b\"\x07"]), [c("C:\\a b")]);
        assert_eq!(run(&[b"\x1b]7;file://host/C:/a%20b\x07"]), [c("C:/a b")]);
        assert_eq!(run(&[b"\x1b]133;A\x07\x1b[31mred"]), [ShellMark::Prompt('A')]);
        let whole = b"x\x1b[0m\x1b]9;9;\\\\srv\\share\x1b\\y\x1b]0;title\x07";
        for i in 0..whole.len() {
            for j in i..whole.len() {
                assert_eq!(run(&[&whole[..i], &whole[i..j], &whole[j..]]), [c("\\\\srv\\share")]);
            }
        }
        let mut big = b"\x1b]52;c;".to_vec();
        big.extend(vec![b'A'; 100_000]);
        big.extend(b"\x07\x1b]9;9;D:\\\x07");
        assert_eq!(run(&[&big]), [c("D:\\")]);
    }
}
```

## `session.rs`

PTY, event loop and shutdown. The channel is `std::sync::mpsc` because the tests block on it. In Bex use `futures::channel::mpsc::unbounded` and pass the receiver to `TerminalView::attach`.

```rust
use crate::osc::{OscTap, ShellMark};
use alacritty_terminal::{
    event::{Event, EventListener, OnResize, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::Dimensions,
    sync::FairMutex,
    term::{Config, Term},
    tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options},
};
use std::{
    io::{self, Read},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub enum TermEvent {
    Dirty,
    Title(Option<String>),
    Cwd(String),
    Prompt(char),
    CopyToClipboard(String),
    Exited(Option<i32>),
    Bell,
}

/// Called on the PTY thread, sometimes with the Term lock held: it must never lock the Term.
#[derive(Clone)]
pub struct Listener(Arc<Shared>);
struct Shared {
    tx: mpsc::Sender<TermEvent>,
    dirty: AtomicBool,
    pty: OnceLock<EventLoopSender>,
}
impl Listener {
    fn wake(&self) {
        if !self.0.dirty.swap(true, Ordering::AcqRel) {
            let _ = self.0.tx.send(TermEvent::Dirty);
        }
    }
    fn send(&self, e: TermEvent) {
        let _ = self.0.tx.send(e);
    }
}
impl EventListener for Listener {
    fn send_event(&self, e: Event) {
        match e {
            Event::Wakeup | Event::MouseCursorDirty | Event::CursorBlinkingChange => self.wake(),
            Event::PtyWrite(s) => {
                if let Some(p) = self.0.pty.get() {
                    let _ = p.send(Msg::Input(s.into_bytes().into()));
                }
            }
            Event::Title(t) => self.send(TermEvent::Title(Some(t))),
            Event::ResetTitle => self.send(TermEvent::Title(None)),
            Event::ClipboardStore(_, s) => self.send(TermEvent::CopyToClipboard(s)),
            Event::ChildExit(s) => self.send(TermEvent::Exited(s.code())),
            Event::Bell => self.send(TermEvent::Bell),
            _ => {} // ClipboardLoad stays unanswered; ColorRequest / TextAreaSizeRequest go to the UI in the app
        }
    }
}

/// Wraps the crate's Pty so shell marks can be read without forking its event loop.
struct TapPty {
    inner: tty::Pty,
    tap: OscTap,
    out: Listener,
}
impl Read for TapPty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.reader().read(buf)?;
        let out = &self.out;
        self.tap.feed(&buf[..n], |m| {
            out.send(match m {
                ShellMark::Cwd(p) => TermEvent::Cwd(p),
                ShellMark::Prompt(c) => TermEvent::Prompt(c),
            })
        });
        Ok(n)
    }
}
impl EventedReadWrite for TapPty {
    type Reader = Self;
    type Writer = <tty::Pty as EventedReadWrite>::Writer;
    unsafe fn register(&mut self, p: &Arc<polling::Poller>, i: polling::Event, m: polling::PollMode) -> io::Result<()> {
        unsafe { self.inner.register(p, i, m) }
    }
    fn reregister(&mut self, p: &Arc<polling::Poller>, i: polling::Event, m: polling::PollMode) -> io::Result<()> {
        self.inner.reregister(p, i, m)
    }
    fn deregister(&mut self, p: &Arc<polling::Poller>) -> io::Result<()> {
        self.inner.deregister(p)
    }
    fn reader(&mut self) -> &mut Self {
        self
    }
    fn writer(&mut self) -> &mut Self::Writer {
        self.inner.writer()
    }
}
impl EventedPty for TapPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        self.inner.next_child_event()
    }
}
impl OnResize for TapPty {
    fn on_resize(&mut self, s: WindowSize) {
        self.inner.on_resize(s)
    }
}

#[derive(Clone, Copy)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell: (u16, u16),
}
impl Size {
    /// ConPTY rejects empty sizes and alacritty_terminal asserts on its result, so clamp.
    fn window(self) -> WindowSize {
        WindowSize { num_cols: self.cols.max(2), num_lines: self.rows.max(1), cell_width: self.cell.0, cell_height: self.cell.1 }
    }
}
struct Dims(WindowSize);
impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.num_lines as usize
    }
    fn columns(&self) -> usize {
        self.0.num_cols as usize
    }
}

pub struct Session {
    pub term: Arc<FairMutex<Term<Listener>>>,
    pty: EventLoopSender,
    shared: Listener,
}
impl Session {
    pub fn spawn(options: Options, size: Size, scrollback: usize) -> io::Result<(Self, mpsc::Receiver<TermEvent>)> {
        let (tx, rx) = mpsc::channel();
        let l = Listener(Arc::new(Shared { tx, dirty: AtomicBool::new(false), pty: OnceLock::new() }));
        let term = Term::new(Config { scrolling_history: scrollback, ..Default::default() }, &Dims(size.window()), l.clone());
        let term = Arc::new(FairMutex::new(term));
        let pty = TapPty { inner: tty::new(&options, size.window(), 0)?, tap: OscTap::default(), out: l.clone() };
        let el = EventLoop::new(term.clone(), l.clone(), pty, true, false)?;
        let _ = l.0.pty.set(el.channel());
        let pty = el.channel();
        // Detach: the loop's result owns the Pty, so it (and ClosePseudoConsole) is dropped on the PTY thread, never the UI thread.
        drop(el.spawn());
        Ok((Self { term, pty, shared: l }, rx))
    }
    /// Before reading the grid for a frame: later output will send a new Dirty.
    pub fn begin_frame(&self) {
        self.shared.0.dirty.store(false, Ordering::Release);
    }
    pub fn input(&self, bytes: impl Into<std::borrow::Cow<'static, [u8]>>) {
        let b = bytes.into();
        if !b.is_empty() {
            let _ = self.pty.send(Msg::Input(b));
        }
    }
    pub fn resize(&self, size: Size) {
        self.term.lock().resize(Dims(size.window()));
        let _ = self.pty.send(Msg::Resize(size.window()));
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.pty.send(Msg::Shutdown);
    }
}
```

## `grid.rs`

The GPUI view and element, for GPUI `main` at `c267f38`.

```rust
use crate::{
    keys,
    session::{Session, Size as TermSize},
};
use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as Cell, Side},
    selection::{Selection, SelectionRange, SelectionType},
    term::{TermDamage, TermMode, cell::Flags},
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use gpui::*;
use std::{collections::HashMap, ops::Range};

pub struct Theme {
    pub fg: Hsla,
    pub bg: Hsla,
    pub cursor: Hsla,
    pub selection: Hsla,
    pub ansi: [u32; 16],
}
impl Default for Theme {
    fn default() -> Self {
        Self {
            fg: rgb(0xcccccc).into(),
            bg: rgb(0x0c0c0c).into(),
            cursor: rgb(0xffffff).into(),
            selection: rgba(0x3a6ea580).into(),
            ansi: [
                0x0c0c0c, 0xc50f1f, 0x13a10e, 0xc19c00, 0x0037da, 0x881798, 0x3a96dd, 0xcccccc, 0x767676, 0xe74856, 0x16c60c, 0xf9f1a5, 0x3b78ff,
                0xb4009e, 0x61d6d6, 0xf2f2f2,
            ],
        }
    }
}
impl Theme {
    fn color(&self, c: Color, fg: bool) -> Hsla {
        let i = match c {
            Color::Spec(Rgb { r, g, b }) => return rgb((r as u32) << 16 | (g as u32) << 8 | b as u32).into(),
            Color::Indexed(i) => i as usize,
            Color::Named(NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground) => return self.fg,
            Color::Named(NamedColor::Background) => return self.bg,
            Color::Named(NamedColor::Cursor) => return self.cursor,
            Color::Named(n) => {
                let n = n as usize;
                if n < 16 {
                    n
                } else if (259..267).contains(&n) {
                    n - 259
                } else {
                    return if fg { self.fg } else { self.bg };
                }
            }
        };
        rgb(match i {
            0..16 => self.ansi[i],
            16..232 => {
                let (i, l) = (i - 16, |v: usize| if v == 0 { 0u32 } else { 55 + 40 * v as u32 });
                l(i / 36) << 16 | l(i / 6 % 6) << 8 | l(i % 6)
            }
            _ => {
                let v = 8 + 10 * (i as u32 - 232);
                v << 16 | v << 8 | v
            }
        })
        .into()
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    font: FontId,
    id: GlyphId,
    emoji: bool,
}
struct Metrics {
    cell: Size<Pixels>,
    baseline: Pixels,
    size: Pixels,
    scale: f32,
}
/// What one row draws, in cell units, so a scroll or a window move never rebuilds it.
#[derive(Default)]
struct Row {
    bg: Vec<(Range<u16>, Hsla)>,
    glyphs: Vec<(u16, Glyph, Hsla)>,
    boxes: Vec<(u16, char, Hsla)>,
    lines: Vec<(Range<u16>, Hsla, bool)>,
}

pub struct TerminalView {
    pub session: Session,
    pub focus: FocusHandle,
    theme: Theme,
    fonts: [Font; 4],
    font_px: Pixels,
    metrics: Option<Metrics>,
    ascii: [[Option<Glyph>; 128]; 4],
    other: HashMap<(char, u8), Option<Glyph>>,
    rows: Vec<Row>,
    size: (u16, u16),
    cursor: Option<(u16, u16, CursorShape, bool)>,
    selection: Option<SelectionRange>,
    offset: usize,
    mode: TermMode,
    preedit: String,
    origin: Point<Pixels>,
    dragging: bool,
    wheel: f32,
}
impl TerminalView {
    pub fn new(session: Session, family: &str, px_size: f32, cx: &mut Context<Self>) -> Self {
        let f = |b, i| Font {
            family: family.to_string().into(),
            features: FontFeatures::disable_ligatures(),
            fallbacks: Some(FontFallbacks::from_fonts(vec!["Consolas".into(), "Menlo".into()])),
            weight: if b { FontWeight::BOLD } else { FontWeight::NORMAL },
            style: if i { FontStyle::Italic } else { FontStyle::Normal },
        };
        Self {
            session,
            focus: cx.focus_handle(),
            theme: Theme::default(),
            fonts: [f(false, false), f(true, false), f(false, true), f(true, true)],
            font_px: px(px_size),
            metrics: None,
            ascii: [[None; 128]; 4],
            other: HashMap::new(),
            rows: vec![],
            size: (0, 0),
            cursor: None,
            selection: None,
            offset: 0,
            mode: TermMode::empty(),
            preedit: String::new(),
            origin: Point::default(),
            dragging: false,
            wheel: 0.,
        }
    }
    /// PTY thread -> UI. Dirty is sent once per frame at most, so a flood of output cannot queue repaints.
    pub fn attach(mut rx: futures::channel::mpsc::UnboundedReceiver<crate::session::TermEvent>, cx: &mut Context<Self>) {
        use crate::session::TermEvent as E;
        cx.spawn(async move |view, cx| {
            while let Some(e) = futures::StreamExt::next(&mut rx).await {
                let alive = view.update(cx, |_, cx| match e {
                    E::Dirty => cx.notify(),
                    E::CopyToClipboard(s) => cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(s)),
                    _ => {} // the app forwards title, cwd, prompt marks, bell and exit to the tab
                });
                if alive.is_err() {
                    break;
                } // tab closed
            }
        })
        .detach();
    }
    fn glyph(&mut self, c: char, style: usize, window: &Window) -> Option<Glyph> {
        if (c as usize) < 128
            && let Some(g) = self.ascii[style][c as usize]
        {
            return Some(g);
        }
        if (c as usize) >= 128
            && let Some(g) = self.other.get(&(c, style as u8))
        {
            return *g;
        }
        let mut b = [0; 4];
        let s = c.encode_utf8(&mut b);
        let run = TextRun {
            len: s.len(),
            font: self.fonts[style].clone(),
            color: self.theme.fg,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().layout_line(&*s, self.font_px, &[run], None);
        let g = line.runs.first().and_then(|r| r.glyphs.first().map(|g| Glyph { font: r.font_id, id: g.id, emoji: g.is_emoji }));
        if (c as usize) < 128 {
            self.ascii[style][c as usize] = g
        } else {
            self.other.insert((c, style as u8), g);
        }
        g
    }
    fn measure(&mut self, window: &Window) {
        let scale = window.scale_factor();
        if self.metrics.as_ref().is_some_and(|m| m.scale == scale) {
            return;
        }
        let ts = window.text_system();
        let id = ts.resolve_font(&self.fonts[0]);
        // Whole device pixels, so backgrounds and box drawing meet without seams.
        let snap = |v: Pixels| px((f32::from(v) * scale).round().max(1.) / scale);
        let w = snap(ts.advance(id, self.font_px, 'M').map(|s| s.width).unwrap_or(self.font_px * 0.6));
        let (asc, desc) = (ts.ascent(id, self.font_px), ts.descent(id, self.font_px).abs());
        let h = snap((asc + desc) * 1.1);
        // `baseline_offset` does this on GPUI main. In crates.io 0.3.0 it lands one descent too low (wrong sign).
        let baseline = snap((h - asc - desc) / 2. + asc);
        self.metrics = Some(Metrics { cell: size(w, h), baseline, size: self.font_px, scale });
        self.size = (0, 0);
    }
    /// Holds the terminal lock only while damaged cells are copied into `rows`.
    fn sync(&mut self, bounds: Bounds<Pixels>, window: &Window) {
        self.measure(window);
        let m = self.metrics.as_ref().unwrap();
        let cell = m.cell;
        self.origin = bounds.origin;
        let new = (((bounds.size.width / cell.width) as u16).max(2), ((bounds.size.height / cell.height) as u16).max(1));
        if new != self.size {
            self.session.resize(TermSize {
                cols: new.0,
                rows: new.1,
                cell: ((f32::from(cell.width) * m.scale) as u16, (f32::from(cell.height) * m.scale) as u16),
            });
            self.size = new;
            self.rows.clear();
            self.rows.resize_with(new.1 as usize, Row::default);
        }
        self.session.begin_frame();
        let term = self.session.term.clone();
        let mut t = term.lock();
        let full = self.rows.iter().all(|r| r.bg.is_empty() && r.glyphs.is_empty() && r.boxes.is_empty());
        let dirty: Vec<usize> = match t.damage() {
            TermDamage::Partial(it) if !full => it.map(|d| d.line).collect(),
            _ => (0..self.rows.len()).collect(),
        };
        t.reset_damage();
        self.offset = t.grid().display_offset();
        self.mode = *t.mode();
        for l in dirty {
            if l < self.rows.len() {
                self.build_row(l, &t, window);
            }
        }
        let rc = t.renderable_content();
        self.selection = rc.selection;
        let line = rc.cursor.point.line.0 + self.offset as i32;
        let wide = t.grid()[rc.cursor.point].flags.contains(Flags::WIDE_CHAR);
        self.cursor = (rc.cursor.shape != CursorShape::Hidden && (line as usize) < self.rows.len() && line >= 0).then_some((
            rc.cursor.point.column.0 as u16,
            line as u16,
            rc.cursor.shape,
            wide,
        ));
    }
    fn build_row<T>(&mut self, l: usize, t: &alacritty_terminal::Term<T>, window: &Window) {
        let mut row = std::mem::take(&mut self.rows[l]);
        row.bg.clear();
        row.glyphs.clear();
        row.boxes.clear();
        row.lines.clear();
        let cells = &t.grid()[Line(l as i32 - self.offset as i32)];
        for c in 0..self.size.0 {
            let cell = &cells[Column(c as usize)];
            let f = cell.flags;
            let (mut fg, mut bg) = (cell.fg, cell.bg);
            if f.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if bg != Color::Named(NamedColor::Background) {
                let col = self.theme.color(bg, false);
                match row.bg.last_mut() {
                    Some((r, k)) if r.end == c && *k == col => r.end += 1,
                    _ => row.bg.push((c..c + 1, col)),
                }
            }
            if f.intersects(Flags::WIDE_CHAR_SPACER | Flags::HIDDEN) {
                continue;
            }
            if cell.c == ' ' && !f.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT) {
                continue;
            }
            // "Bold is bright" for the 8 base colours is a setting in the app; dim halves the alpha.
            let mut col = self.theme.color(fg, true);
            if f.contains(Flags::DIM) {
                col.a *= 0.6
            }
            for (on, strike) in [(f.intersects(Flags::ALL_UNDERLINES), false), (f.contains(Flags::STRIKEOUT), true)] {
                if on {
                    match row.lines.last_mut() {
                        Some((r, k, s)) if r.end == c && *k == col && *s == strike => r.end += 1,
                        _ => row.lines.push((c..c + 1, col, strike)),
                    }
                }
            }
            if cell.c == ' ' {
                continue;
            }
            if box_segments(cell.c).is_some() {
                row.boxes.push((c, cell.c, col));
                continue;
            }
            let style = f.contains(Flags::BOLD) as usize + 2 * f.contains(Flags::ITALIC) as usize;
            if let Some(g) = self.glyph(cell.c, style, window) {
                row.glyphs.push((c, g, col));
            }
        }
        self.rows[l] = row;
    }
    fn write(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.offset > 0 {
            self.session.term.lock().scroll_display(Scroll::Bottom);
        }
        self.session.input(bytes);
        cx.notify();
    }
    #[allow(dead_code)] // tests
    pub fn cell_size(&self) -> Size<Pixels> {
        self.metrics.as_ref().unwrap().cell
    }
    fn cell_at(&self, p: Point<Pixels>) -> (Cell, Side) {
        let c = self.metrics.as_ref().unwrap().cell;
        let (x, y) = (f32::from(p.x - self.origin.x) / f32::from(c.width), f32::from(p.y - self.origin.y) / f32::from(c.height));
        let col = (x.max(0.) as usize).min(self.size.0 as usize - 1);
        let row = (y.max(0.) as i32).min(self.size.1 as i32 - 1);
        (Cell::new(Line(row - self.offset as i32), Column(col)), if x.fract() < 0.5 { Side::Left } else { Side::Right })
    }
    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let mut t = self.session.term.lock();
        let s = t.selection_to_string().filter(|s| !s.is_empty());
        t.selection = None;
        drop(t);
        s.map(|s| {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(s));
            cx.notify()
        })
        .is_some()
    }
    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = cx.read_clipboard(ClipboardKind::Standard).and_then(|c| c.text()) {
            let b = keys::paste(&s, self.mode.contains(TermMode::BRACKETED_PASTE));
            self.write(b, cx)
        }
    }
    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.prefer_character_input || !self.preedit.is_empty() {
            return;
        } // AltGr and IME go through the input handler
        let (k, m) = (&e.keystroke.key, &e.keystroke.modifiers);
        if m.platform {
            return;
        }
        match (m.control, m.shift, k.as_str()) {
            (true, _, "c") if self.copy(cx) => return cx.stop_propagation(),
            (true, true, "c") => return cx.stop_propagation(),
            (true, _, "v") | (false, true, "insert") => {
                self.paste_clipboard(cx);
                return cx.stop_propagation();
            }
            (true, true, _) => return, // Ctrl+Shift is reserved for the app
            _ => {}
        }
        if let Some(b) = keys::encode(k, keys::Mods { shift: m.shift, alt: m.alt, ctrl: m.control }, self.mode.contains(TermMode::APP_CURSOR)) {
            self.write(b, cx);
            cx.stop_propagation()
        }
    }
    fn mouse_down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        w.focus(&self.focus, cx);
        let (p, side) = self.cell_at(e.position);
        if self.mode.intersects(TermMode::MOUSE_MODE) && !e.modifiers.shift {
            let b = keys::sgr_mouse(0, Default::default(), p.column.0 + 1, p.line.0 as usize + 1, true);
            return self.write(b, cx);
        }
        let ty = match e.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ if e.modifiers.alt => SelectionType::Block,
            _ => SelectionType::Simple,
        };
        self.session.term.lock().selection = Some(Selection::new(ty, p, side));
        self.dragging = true;
        cx.notify();
    }
    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        let (p, side) = self.cell_at(e.position);
        if let Some(s) = &mut self.session.term.lock().selection {
            s.update(p, side)
        }
        cx.notify();
    }
    fn scroll(&mut self, e: &ScrollEvent, w: &mut Window, cx: &mut Context<Self>) {
        let h = self.metrics.as_ref().unwrap().cell.height;
        self.wheel += f32::from(e.delta.pixel_delta(h, w.viewport_size()).y) / f32::from(h);
        let n = self.wheel.trunc() as i32;
        self.wheel -= n as f32;
        if n == 0 {
            return;
        }
        if self.mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !self.mode.intersects(TermMode::MOUSE_MODE) {
            let b = keys::encode(if n > 0 { "up" } else { "down" }, Default::default(), self.mode.contains(TermMode::APP_CURSOR))
                .unwrap()
                .repeat(n.unsigned_abs() as usize);
            return self.write(b, cx);
        }
        self.session.term.lock().scroll_display(Scroll::Delta(n));
        cx.notify();
    }
}
impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(self.theme.bg)
            .track_focus(&self.focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|t, _, _, _| t.dragging = false))
            .on_scroll(cx.listener(Self::scroll))
            .child(Grid(cx.entity()))
    }
}
/// Printable text, dead keys, AltGr and IME.
impl EntityInputHandler for TerminalView {
    fn text_for_range(&mut self, _: Range<usize>, _: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        None
    }
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.preedit.is_empty()).then(|| 0..self.preedit.encode_utf16().count())
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        cx.notify()
    }
    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        self.write(text.as_bytes().to_vec(), cx)
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = text.into();
        cx.notify()
    }
    fn bounds_for_range(&mut self, _: Range<usize>, b: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let (c, l, ..) = self.cursor?;
        let s = self.metrics.as_ref()?.cell;
        Some(Bounds::new(b.origin + point(s.width * c as f32, s.height * l as f32), s))
    }
    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

struct Grid(Entity<TerminalView>);
impl Element for Grid {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, w: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (w.request_layout(Style { size: size(relative(1.).into(), relative(1.).into()), ..Default::default() }, [], cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        b: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.0.update(cx, |t, _| t.sync(b, w));
        w.insert_hitbox(b, HitboxBehavior::Normal)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        b: Bounds<Pixels>,
        _: &mut (),
        hit: &mut Hitbox,
        w: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.0.read(cx).focus.clone();
        w.set_cursor_style(CursorStyle::IBeam, hit);
        w.handle_input(&focus, ElementInputHandler::new(b, self.0.clone()), cx);
        let focused = focus.is_focused(w);
        let t = self.0.read(cx);
        let m = t.metrics.as_ref().unwrap();
        let (cw, ch, hair) = (m.cell.width, m.cell.height, px(1. / m.scale));
        let at = |c: u16, l: usize| b.origin + point(cw * c as f32, ch * l as f32);
        let span = |r: &Range<u16>, l: usize| Bounds::new(at(r.start, l), size(cw * r.len() as f32, ch));
        // One layer per kind. A layer shares one draw order, so its contents must not overlap; outside a layer every primitive does a bounds-tree insert.
        w.paint_layer(|w| {
            for (l, r) in t.rows.iter().enumerate() {
                for (s, c) in &r.bg {
                    w.paint_quad(fill(span(s, l), *c));
                }
            }
        });
        w.paint_layer(|w| {
            if let Some(s) = &t.selection {
                for l in 0..t.rows.len() {
                    let line = Line(l as i32 - t.offset as i32);
                    if line < s.start.line || line > s.end.line {
                        continue;
                    }
                    let from = if s.is_block || line == s.start.line { s.start.column.0 as u16 } else { 0 };
                    let to = if s.is_block || line == s.end.line { s.end.column.0 as u16 + 1 } else { t.size.0 };
                    w.paint_quad(fill(span(&(from..to), l), t.theme.selection));
                }
            }
        });
        w.paint_layer(|w| {
            if let Some((c, l, shape, wide)) = t.cursor {
                let s = Bounds::new(at(c, l as usize), size(cw * (1 + wide as u8) as f32, ch));
                let thick = (hair * 2.).max(px(1.));
                if !focused {
                    w.paint_quad(outline(s, t.theme.cursor, BorderStyle::Solid))
                } else {
                    w.paint_quad(fill(
                        match shape {
                            CursorShape::Beam => Bounds::new(s.origin, size(thick, ch)),
                            CursorShape::Underline => Bounds::new(s.origin + point(px(0.), ch - thick), size(s.size.width, thick)),
                            _ => s,
                        },
                        t.theme.cursor,
                    ))
                }
            }
        });
        w.paint_layer(|w| {
            for (l, r) in t.rows.iter().enumerate() {
                for (c, ch_, col) in &r.boxes {
                    for (x0, y0, x1, y1, a) in box_segments(*ch_).unwrap() {
                        let o = at(*c, l);
                        let snap = |v: Pixels| px((f32::from(v) * m.scale).round() / m.scale);
                        let (p, q) = (o + point(snap(cw * x0), snap(ch * y0)), o + point(snap(cw * x1), snap(ch * y1)));
                        let s = size((q.x - p.x).max(hair), (q.y - p.y).max(hair));
                        w.paint_quad(fill(Bounds::new(p, s), col.opacity(a)));
                    }
                }
                for (s, c, strike) in &r.lines {
                    let r = span(s, l);
                    let y = if *strike { ch * 0.55 } else { m.baseline + hair * 2. };
                    w.paint_quad(fill(Bounds::new(r.origin + point(px(0.), y), size(r.size.width, hair.max(px(1.)))), *c));
                }
            }
        });
        w.paint_layer(|w| {
            for (l, r) in t.rows.iter().enumerate() {
                for (c, g, col) in &r.glyphs {
                    let o = at(*c, l) + point(px(0.), m.baseline);
                    // The glyph under a focused block cursor takes the background colour.
                    let col = if focused && matches!(t.cursor, Some((cc, cl, CursorShape::Block, _)) if cc == *c && cl as usize == l) {
                        t.theme.bg
                    } else {
                        *col
                    };
                    let _ = if g.emoji { w.paint_emoji(o, g.font, g.id, m.size) } else { w.paint_glyph(o, g.font, g.id, m.size, col) };
                }
            }
        });
    }
}

/// Rectangles in cell fractions for the light box-drawing set and block elements (prototype subset).
fn box_segments(c: char) -> Option<Vec<(f32, f32, f32, f32, f32)>> {
    const T: f32 = 0.045;
    let (lo, hi, m) = (0.5 - T, 0.5 + T, 0.5);
    let arms = |l: bool, r: bool, u: bool, d: bool| {
        let mut v = vec![];
        if l || r {
            v.push((if l { 0. } else { lo * 2. - m + T }, m - T / 2., if r { 1. } else { hi - T / 2. }, m + T / 2., 1.))
        }
        if u || d {
            v.push((lo, if u { 0. } else { m - T / 2. }, hi, if d { 1. } else { m + T / 2. }, 1.))
        }
        v
    };
    Some(match c {
        '─' => arms(true, true, false, false),
        '│' => arms(false, false, true, true),
        '┌' | '╭' => arms(false, true, false, true),
        '┐' | '╮' => arms(true, false, false, true),
        '└' | '╰' => arms(false, true, true, false),
        '┘' | '╯' => arms(true, false, true, false),
        '├' => arms(false, true, true, true),
        '┤' => arms(true, false, true, true),
        '┬' => arms(true, true, false, true),
        '┴' => arms(true, true, true, false),
        '┼' => arms(true, true, true, true),
        '█' => vec![(0., 0., 1., 1., 1.)],
        '▀' => vec![(0., 0., 1., 0.5, 1.)],
        '▄' => vec![(0., 0.5, 1., 1., 1.)],
        '▌' => vec![(0., 0., 0.5, 1., 1.)],
        '▐' => vec![(0.5, 0., 1., 1., 1.)],
        '░' => vec![(0., 0., 1., 1., 0.25)],
        '▒' => vec![(0., 0., 1., 1., 0.5)],
        '▓' => vec![(0., 0., 1., 1., 0.75)],
        _ => return None,
    })
}
#[allow(dead_code)]
pub fn dims(s: &Session) -> (usize, usize) {
    let t = s.term.lock();
    (t.columns(), t.screen_lines())
}
```

## `sigv4.rs`

Request signing and presigned links.

```rust
//! AWS Signature V4 for S3: header signing and presigned URLs, one code path.
use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest, Sha256};

const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const PATH: &AsciiSet = &UNRESERVED.remove(b'/');
pub const UNSIGNED: &str = "UNSIGNED-PAYLOAD";

#[derive(Clone)]
pub struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
}

pub fn encode_path(p: &str) -> String {
    utf8_percent_encode(p, PATH).to_string()
}
fn enc(s: &str) -> String {
    utf8_percent_encode(s, UNRESERVED).to_string()
}
pub fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    b.iter().flat_map(|b| [H[(b >> 4) as usize] as char, H[(b & 15) as usize] as char]).collect()
}
pub fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}
fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap();
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

pub fn canonical_query(q: &[(String, String)]) -> String {
    let mut v: Vec<_> = q.iter().map(|(k, v)| (enc(k), enc(v))).collect();
    v.sort();
    v.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

/// `amz_date` is `YYYYMMDDTHHMMSSZ`. `headers` must be lowercase, sorted, and include `host`.
#[allow(clippy::too_many_arguments)]
pub fn signature(
    c: &Credentials,
    region: &str,
    amz_date: &str,
    method: &str,
    path: &str,
    query: &str,
    headers: &[(String, String)],
    payload_hash: &str,
) -> (String, String, String) {
    let signed = headers.iter().map(|h| h.0.as_str()).collect::<Vec<_>>().join(";");
    let canon_headers: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let canonical = format!("{method}\n{path}\n{query}\n{canon_headers}\n{signed}\n{payload_hash}");
    let scope = format!("{}/{region}/s3/aws4_request", &amz_date[..8]);
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(canonical.as_bytes()));
    let k = hmac(format!("AWS4{}", c.secret_key).as_bytes(), amz_date[..8].as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, b"s3");
    let k = hmac(&k, b"aws4_request");
    (hex(&hmac(&k, to_sign.as_bytes())), scope, signed)
}

pub fn presign_query(
    c: &Credentials,
    region: &str,
    amz_date: &str,
    method: &str,
    host: &str,
    path: &str,
    mut q: Vec<(String, String)>,
    expires_secs: u32,
) -> String {
    let scope = format!("{}/{region}/s3/aws4_request", &amz_date[..8]);
    q.push(("X-Amz-Algorithm".into(), "AWS4-HMAC-SHA256".into()));
    q.push(("X-Amz-Credential".into(), format!("{}/{scope}", c.access_key)));
    q.push(("X-Amz-Date".into(), amz_date.into()));
    q.push(("X-Amz-Expires".into(), expires_secs.to_string()));
    q.push(("X-Amz-SignedHeaders".into(), "host".into()));
    if let Some(t) = &c.session_token {
        q.push(("X-Amz-Security-Token".into(), t.clone()));
    }
    let query = canonical_query(&q);
    let headers = [("host".to_string(), host.to_string())];
    let (sig, _, _) = signature(c, region, amz_date, method, path, &query, &headers, UNSIGNED);
    format!("{query}&X-Amz-Signature={sig}")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn creds() -> Credentials {
        Credentials { access_key: "AKIAIOSFODNN7EXAMPLE".into(), secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(), session_token: None }
    }
    // Published AWS examples: "Authenticating Requests: Using the Authorization Header" (GET Object, GET Bucket)
    // and "Authenticating Requests: Using Query Parameters".
    #[test]
    fn aws_get_object_range() {
        let empty = sha256_hex(b"");
        let h: Vec<(String, String)> = [
            ("host", "examplebucket.s3.amazonaws.com"),
            ("range", "bytes=0-9"),
            ("x-amz-content-sha256", &empty),
            ("x-amz-date", "20130524T000000Z"),
        ]
        .map(|(a, b)| (a.into(), b.into()))
        .into();
        let (sig, _, _) = signature(&creds(), "us-east-1", "20130524T000000Z", "GET", "/test.txt", "", &h, &empty);
        assert_eq!(sig, "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41");
    }
    #[test]
    fn aws_list_objects() {
        let empty = sha256_hex(b"");
        let h: Vec<(String, String)> =
            [("host", "examplebucket.s3.amazonaws.com"), ("x-amz-content-sha256", &empty), ("x-amz-date", "20130524T000000Z")]
                .map(|(a, b)| (a.into(), b.into()))
                .into();
        let q = canonical_query(&[("prefix".into(), "J".into()), ("max-keys".into(), "2".into())]);
        let (sig, _, _) = signature(&creds(), "us-east-1", "20130524T000000Z", "GET", "/", &q, &h, &empty);
        assert_eq!(sig, "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7");
    }
    #[test]
    fn aws_presign() {
        let q = presign_query(&creds(), "us-east-1", "20130524T000000Z", "GET", "examplebucket.s3.amazonaws.com", "/test.txt", vec![], 86400);
        assert!(q.ends_with("X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"), "{q}");
    }
}
```

## `client.rs`

The S3 client.

```rust
//! Thin blocking S3 client: ureq 3 + native-tls (SChannel on Windows, Security.framework on macOS).
use crate::sigv4::{self, Credentials};
use base64::Engine;
use md5::{Digest, Md5};
use quick_xml::{Reader, events::Event};
use std::{io::Read, time::Duration};
use ureq::{
    Agent, Body, SendBody, http,
    tls::{RootCerts, TlsConfig, TlsProvider},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Addressing {
    Path,
    VirtualHost,
}

pub enum Trust {
    SystemStore,
    CaFile(Vec<u8>),
    Insecure,
}

pub struct Connection {
    agent: Agent,
    scheme: String,
    authority: String,
    base_path: String,
    pub region: String,
    pub addressing: Addressing,
    pub creds: Option<Credentials>,
}

#[derive(Debug)]
pub enum S3Error {
    Service { status: u16, code: String, message: String, server_date: Option<String>, region: Option<String> },
    Transport(ureq::Error),
    BadResponse(String),
}
impl From<ureq::Error> for S3Error {
    fn from(e: ureq::Error) -> Self {
        Self::Transport(e)
    }
}
impl From<std::io::Error> for S3Error {
    fn from(e: std::io::Error) -> Self {
        Self::Transport(e.into())
    }
}
pub type R<T> = Result<T, S3Error>;

#[derive(Debug, Default, Clone)]
pub struct Object {
    pub key: String,
    pub size: u64,
    pub modified: String,
    pub etag: String,
    pub storage_class: String,
}
#[derive(Debug, Default)]
pub struct Page {
    pub objects: Vec<Object>,
    pub prefixes: Vec<String>,
    pub next: Option<String>,
}

pub struct Req<'a> {
    pub method: &'a str,
    pub bucket: Option<&'a str>,
    pub key: &'a str,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub payload_hash: Option<String>,
}
impl<'a> Req<'a> {
    pub fn new(method: &'a str, bucket: Option<&'a str>, key: &'a str) -> Self {
        Req { method, bucket, key, query: vec![], headers: vec![], payload_hash: None }
    }
    pub fn q(mut self, k: &str, v: &str) -> Self {
        self.query.push((k.into(), v.into()));
        self
    }
    pub fn h(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
}

pub fn now_amz() -> String {
    jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string()
}

impl Connection {
    pub fn new(endpoint: &str, region: &str, addressing: Addressing, creds: Option<Credentials>, trust: Trust, proxy: Option<ureq::Proxy>) -> Self {
        let uri: http::Uri = endpoint.parse().unwrap();
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls);
        let tls = match trust {
            Trust::SystemStore => tls.root_certs(RootCerts::PlatformVerifier),
            Trust::CaFile(pem) => tls.root_certs(RootCerts::new_with_certs(&[ureq::tls::Certificate::from_pem(&pem).unwrap()])),
            Trust::Insecure => tls.disable_verification(true),
        }
        .build();
        let agent = Agent::config_builder()
            .tls_config(tls)
            .proxy(proxy) // never the implicit env default: resolved per connection by the app
            .http_status_as_error(false)
            .max_redirects(0) // a redirected SigV4 request has a wrong Host; handle region redirects ourselves
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .timeout_per_write(Some(Duration::from_secs(30)))
            .max_idle_connections_per_host(16)
            .user_agent("bex")
            .build()
            .new_agent();
        Connection {
            agent,
            scheme: uri.scheme_str().unwrap().into(),
            authority: uri.authority().unwrap().to_string(),
            base_path: uri.path().trim_end_matches('/').into(),
            region: region.into(),
            addressing,
            creds,
        }
    }
    fn host_path(&self, bucket: Option<&str>, key: &str) -> (String, String) {
        let key = sigv4::encode_path(key);
        match bucket {
            None => (self.authority.clone(), format!("{}/", self.base_path)),
            Some(b) if self.addressing == Addressing::VirtualHost => (format!("{b}.{}", self.authority), format!("{}/{key}", self.base_path)),
            Some(b) if key.is_empty() => (self.authority.clone(), format!("{}/{b}", self.base_path)),
            Some(b) => (self.authority.clone(), format!("{}/{b}/{key}", self.base_path)),
        }
    }
    pub fn send(&self, r: Req, body: SendBody<'_>) -> R<http::Response<Body>> {
        let (host, path) = self.host_path(r.bucket, r.key);
        let query = sigv4::canonical_query(&r.query);
        let url = if query.is_empty() { format!("{}://{host}{path}", self.scheme) } else { format!("{}://{host}{path}?{query}", self.scheme) };
        let hash = r.payload_hash.unwrap_or_else(|| sigv4::UNSIGNED.into());
        let date = now_amz();
        let mut b = http::Request::builder().method(r.method).uri(url);
        let mut signed: Vec<(String, String)> = vec![("host".into(), host)];
        // ureq sends an empty PUT/POST as chunked, which MinIO answers with MalformedXML.
        if matches!(r.method, "PUT" | "POST") && !r.headers.iter().any(|h| h.0 == "content-length") {
            b = b.header("content-length", "0");
        }
        for (k, v) in &r.headers {
            b = b.header(k, v);
            if k.starts_with("x-amz-") || k == "content-md5" || k == "content-type" {
                signed.push((k.clone(), v.clone()));
            }
        }
        if let Some(c) = &self.creds {
            signed.push(("x-amz-content-sha256".into(), hash.clone()));
            signed.push(("x-amz-date".into(), date.clone()));
            b = b.header("x-amz-content-sha256", &hash).header("x-amz-date", &date);
            if let Some(t) = &c.session_token {
                signed.push(("x-amz-security-token".into(), t.clone()));
                b = b.header("x-amz-security-token", t);
            }
            signed.sort();
            let (sig, scope, names) = sigv4::signature(c, &self.region, &date, r.method, &path, &query, &signed, &hash);
            b = b.header("authorization", format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={sig}", c.access_key));
        }
        let resp = self.agent.run(b.body(body).map_err(|e| S3Error::BadResponse(e.to_string()))?)?;
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let hdr = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(String::from);
        let (server_date, region) = (hdr("date"), hdr("x-amz-bucket-region"));
        let xml = resp.into_body().read_to_string().unwrap_or_default();
        let (mut code, mut message) = (String::new(), String::new());
        for_each_leaf(&xml, |path, t| match path {
            ["Error", "Code"] => code = t,
            ["Error", "Message"] => message = t,
            _ => {}
        })?;
        Err(S3Error::Service { status, code, message, server_date, region })
    }
    fn xml(&self, r: Req) -> R<String> {
        Ok(self.send(r, SendBody::none())?.into_body().with_config().limit(64 << 20).read_to_string()?)
    }

    pub fn list_buckets(&self) -> R<Vec<String>> {
        let x = self.xml(Req::new("GET", None, ""))?;
        let mut v = vec![];
        for_each_leaf(&x, |p, t| {
            if p.ends_with(&["Bucket", "Name"]) {
                v.push(t)
            }
        })?;
        Ok(v)
    }
    pub fn create_bucket(&self, b: &str) -> R<()> {
        self.send(Req::new("PUT", Some(b), ""), SendBody::none()).map(drop)
    }
    pub fn list_page(&self, bucket: &str, prefix: &str, delimiter: Option<&str>, token: Option<&str>) -> R<Page> {
        let mut r = Req::new("GET", Some(bucket), "").q("list-type", "2").q("prefix", prefix).q("encoding-type", "url");
        if let Some(d) = delimiter {
            r = r.q("delimiter", d);
        }
        if let Some(t) = token {
            r = r.q("continuation-token", t);
        }
        parse_list(&self.xml(r)?)
    }
    pub fn head(&self, bucket: &str, key: &str) -> R<http::HeaderMap> {
        Ok(self.send(Req::new("HEAD", Some(bucket), key), SendBody::none())?.headers().clone())
    }
    /// `etag` makes the read fail with 412 if the object changed in between.
    pub fn get_range(&self, bucket: &str, key: &str, range: Option<(u64, u64)>, etag: Option<&str>) -> R<impl Read + use<>> {
        let mut r = Req::new("GET", Some(bucket), key);
        if let Some((a, b)) = range {
            r = r.h("range", &format!("bytes={a}-{}", b - 1));
        }
        if let Some(e) = etag {
            r = r.h("if-match", e);
        }
        Ok(self.send(r, SendBody::none())?.into_body().into_reader())
    }
    pub fn put(&self, bucket: &str, key: &str, data: &[u8]) -> R<()> {
        let mut d = data;
        let r = Req::new("PUT", Some(bucket), key).h("content-length", &data.len().to_string());
        self.send(self.hash(r, data), SendBody::from_reader(&mut d)).map(drop)
    }
    fn hash<'a>(&self, mut r: Req<'a>, data: &[u8]) -> Req<'a> {
        if self.scheme == "http" {
            r.payload_hash = Some(sigv4::sha256_hex(data));
        }
        r
    }
    pub fn copy(&self, bucket: &str, from: &str, to: &str) -> R<()> {
        let src = format!("/{bucket}/{}", sigv4::encode_path(from));
        // CopyObject may answer 200 with an <Error> body: the body has to be read.
        let x = self.send(Req::new("PUT", Some(bucket), to).h("x-amz-copy-source", &src), SendBody::none())?.into_body().read_to_string()?;
        if x.contains("<Error>") {
            return Err(S3Error::BadResponse(x));
        }
        Ok(())
    }
    pub fn delete(&self, bucket: &str, key: &str) -> R<()> {
        self.send(Req::new("DELETE", Some(bucket), key), SendBody::none()).map(drop)
    }
    /// Up to 1000 keys. Returns per-key failures.
    pub fn delete_many(&self, bucket: &str, keys: &[&str]) -> R<Vec<(String, String)>> {
        let mut x = String::from("<Delete xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Quiet>true</Quiet>");
        for k in keys {
            x += &format!("<Object><Key>{}</Key></Object>", quick_xml::escape::escape(*k));
        }
        x += "</Delete>";
        let md5 = base64::engine::general_purpose::STANDARD.encode(Md5::digest(x.as_bytes()));
        let r = Req::new("POST", Some(bucket), "").q("delete", "").h("content-md5", &md5).h("content-length", &x.len().to_string());
        let mut body = x.as_bytes();
        let out = self.send(self.hash(r, x.as_bytes()), SendBody::from_reader(&mut body))?.into_body().read_to_string()?;
        let (mut fails, mut key) = (vec![], String::new());
        for_each_leaf(&out, |p, t| match p {
            [.., "Error", "Key"] => key = t,
            [.., "Error", "Code"] => fails.push((key.clone(), t)),
            _ => {}
        })?;
        Ok(fails)
    }
    pub fn create_upload(&self, bucket: &str, key: &str) -> R<String> {
        let x = self.xml(Req::new("POST", Some(bucket), key).q("uploads", ""))?;
        let mut id = String::new();
        for_each_leaf(&x, |p, t| {
            if p.ends_with(&["UploadId"]) {
                id = t
            }
        })?;
        if id.is_empty() { Err(S3Error::BadResponse("no UploadId".into())) } else { Ok(id) }
    }
    /// Returns the part's ETag. `progress` gets the bytes of this part handed to the socket so far.
    pub fn upload_part(&self, bucket: &str, key: &str, id: &str, n: usize, data: &[u8], mut progress: impl FnMut(u64)) -> R<String> {
        let r = Req::new("PUT", Some(bucket), key).q("partNumber", &n.to_string()).q("uploadId", id).h("content-length", &data.len().to_string());
        let mut sent = 0;
        let mut body = Counting { inner: data, sent: &mut sent, cb: &mut progress };
        let resp = self.send(self.hash(r, data), SendBody::from_reader(&mut body))?;
        Ok(resp.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string())
    }
    pub fn complete_upload(&self, bucket: &str, key: &str, id: &str, etags: &[String]) -> R<()> {
        let mut x = String::from("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">");
        for (i, e) in etags.iter().enumerate() {
            x += &format!("<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>", i + 1, quick_xml::escape::escape(e.as_str()));
        }
        x += "</CompleteMultipartUpload>";
        let r = Req::new("POST", Some(bucket), key).q("uploadId", id).h("content-length", &x.len().to_string());
        let mut body = x.as_bytes();
        // Like CopyObject, this may answer 200 with an <Error> body.
        let out = self.send(self.hash(r, x.as_bytes()), SendBody::from_reader(&mut body))?.into_body().read_to_string()?;
        if out.contains("<Error>") { Err(S3Error::BadResponse(out)) } else { Ok(()) }
    }
    pub fn abort_upload(&self, bucket: &str, key: &str, id: &str) -> R<()> {
        self.send(Req::new("DELETE", Some(bucket), key).q("uploadId", id), SendBody::none()).map(drop)
    }
    pub fn presign_get(&self, bucket: &str, key: &str, secs: u32) -> String {
        let (host, path) = self.host_path(Some(bucket), key);
        let q = sigv4::presign_query(self.creds.as_ref().unwrap(), &self.region, &now_amz(), "GET", &host, &path, vec![], secs);
        format!("{}://{host}{path}?{q}", self.scheme)
    }
}

struct Counting<'a, F> {
    inner: &'a [u8],
    sent: &'a mut u64,
    cb: &'a mut F,
}
impl<F: FnMut(u64)> Read for Counting<'_, F> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(b)?;
        *self.sent += n as u64;
        (self.cb)(*self.sent);
        Ok(n)
    }
}

/// Calls `f(path, text)` for each leaf element; namespaces are ignored on purpose (servers disagree about xmlns).
fn for_each_leaf(xml: &str, mut f: impl FnMut(&[&str], String)) -> R<()> {
    let bad = |e: String| S3Error::BadResponse(e);
    let mut r = Reader::from_str(xml);
    let (mut stack, mut text): (Vec<String>, String) = (vec![], String::new());
    loop {
        match r.read_event().map_err(|e| bad(e.to_string()))? {
            Event::Start(e) => {
                stack.push(e.local_name().as_ref().to_string());
                text.clear();
            }
            Event::Text(t) => text += &t.xml10_content(),
            Event::CData(t) => text += &t.xml10_content(),
            Event::GeneralRef(g) => {
                let s = format!("&{};", &*g);
                text += &quick_xml::escape::unescape(&s).map_err(|e| bad(e.to_string()))?;
            }
            Event::End(_) => {
                let p: Vec<&str> = stack.iter().map(String::as_str).collect();
                f(&p, std::mem::take(&mut text));
                stack.pop();
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

pub fn parse_list(xml: &str) -> R<Page> {
    let (mut page, mut cur, mut truncated, mut token, mut url_enc) = (Page::default(), Object::default(), false, None, false);
    for_each_leaf(xml, |p, t| match p {
        [_, "EncodingType"] => url_enc = t == "url",
        [_, "IsTruncated"] => truncated = t == "true",
        [_, "NextContinuationToken"] => token = Some(t),
        [_, "CommonPrefixes", "Prefix"] => page.prefixes.push(t),
        [_, "Contents", "Key"] => cur.key = t,
        [_, "Contents", "Size"] => cur.size = t.parse().unwrap_or(0),
        [_, "Contents", "LastModified"] => cur.modified = t,
        [_, "Contents", "ETag"] => cur.etag = t,
        [_, "Contents", "StorageClass"] => cur.storage_class = t,
        [_, "Contents"] => page.objects.push(std::mem::take(&mut cur)),
        _ => {}
    })?;
    if url_enc {
        // EncodingType may come after the keys, so decode at the end
        let dec = |s: &mut String| *s = percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
        page.objects.iter_mut().for_each(|o| dec(&mut o.key));
        page.prefixes.iter_mut().for_each(dec);
    }
    if truncated {
        page.next = Some(token.ok_or_else(|| S3Error::BadResponse("truncated listing without a token".into()))?);
    }
    Ok(page)
}
```

## `backend.rs`

The trait, the copy routine and Windows-safe names.

```rust
use std::{
    io::{self, Read, Write},
    ops::{ControlFlow, Range},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

/// What a tab shows and what history, bookmarks and the address bar store. Terminals and the analyzer are tab kinds that hold one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Location {
    Home,
    ThisPc,
    Local(PathBuf),
    S3 { conn: Arc<str>, bucket: Arc<str>, key: Arc<str> },
} // empty bucket = bucket list; folders end in '/'

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    File,
    Folder,
    Bucket,
    Link,
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: Box<str>,
    pub kind: Kind,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub at: Location,
}

#[derive(Debug)]
pub enum Error {
    NotFound,
    Denied(String),
    Exists,
    Offline(String),
    Auth(String),
    Unsupported,
    Cancelled,
    Other(String),
}
pub type Result<T> = std::result::Result<T, Error>;

/// Drives menus and the cheapest correct plan, so UI code never asks "is this S3?".
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    pub recycle_bin: bool,
    pub watch: bool,
    pub rename: bool,
    pub set_times: bool,
    pub real_paths: bool,
    pub share_links: bool,
    pub case_sensitive: bool,
    pub remote: bool,
}
/// Equal keys: rename works between the two, and jobs share one queue.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct VolumeKey(pub Arc<str>);
#[derive(Clone, Debug, Default)]
pub struct WriteOpts {
    pub replace: bool,
    /// Lets S3 pick a part size that stays under 10,000 parts.
    pub size_hint: Option<u64>,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        if self.0.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
    }
}

/// Blocking and object safe: always called on a worker thread, never the UI thread.
pub trait Backend: Send + Sync {
    fn caps(&self) -> Caps;
    fn volume(&self, at: &Location) -> VolumeKey;
    /// Sends entries in arrival order as they come. `Break` stops early (cap reached, tab closed).
    fn list(&self, at: &Location, cancel: &Cancel, sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>) -> Result<()>;
    fn stat(&self, at: &Location) -> Result<Entry>;
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>>;
    /// The target appears complete on `commit`, or not at all.
    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>>;
    fn create_dir(&self, at: &Location) -> Result<()>;
    /// One file, empty folder or object. Folder trees are the engine's job, except where `delete_many` does better.
    fn delete(&self, at: &Location) -> Result<()>;
    /// Whole trees, permanently. Returns the failures. S3 sends 1,000 keys per request.
    fn delete_many(&self, items: &[Location], cancel: &Cancel) -> Result<Vec<(Location, Error)>>;
    /// Fast paths. `Unsupported` makes the caller fall back to copy + delete, or to read + write.
    fn rename(&self, _from: &Location, _to: &Location, _replace: bool) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn copy_native(&self, _from: &Location, _to: &Location, _cancel: &Cancel, _progress: &mut dyn FnMut(u64)) -> Result<()> {
        Err(Error::Unsupported)
    }
}
/// Dropping a sink without `commit` aborts and leaves nothing behind.
pub trait Sink: Write + Send {
    fn commit(self: Box<Self>) -> Result<()>;
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::PermissionDenied => Self::Denied(e.to_string()),
            io::ErrorKind::AlreadyExists => Self::Exists,
            _ => Self::Other(e.to_string()),
        }
    }
}

/// The one copy routine. Knows nothing about either side.
pub fn copy(src: &dyn Backend, from: &Location, dst: &dyn Backend, to: &Location, cancel: &Cancel, progress: &mut dyn FnMut(u64)) -> Result<()> {
    if src.volume(from) == dst.volume(to) {
        match src.copy_native(from, to, cancel, progress) {
            Err(Error::Unsupported) => {}
            r => return r,
        }
    }
    let e = src.stat(from)?;
    let mut out = dst.open_write(to, &WriteOpts { replace: true, size_hint: e.size, modified: e.modified })?;
    let (mut r, mut buf, mut done) = (src.open_read(from, None)?, vec![0; 1 << 20], 0);
    loop {
        cancel.check()?;
        let n = r.read(&mut buf)?;
        if n == 0 {
            return out.commit();
        }
        out.write_all(&buf[..n])?;
        done += n as u64;
        progress(done);
    }
}
/// Object keys allow names Windows does not. Also stops `..` and `C:` in a key from leaving the target folder.
pub fn local_name(segment: &str) -> String {
    let mut s: String = segment.chars().map(|c| if c < ' ' || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
        s.push('_');
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|d| d.len() == 1 && d != "0" && d.as_bytes()[0].is_ascii_digit());
    if s.is_empty() || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        s.insert(0, '_')
    }
    s
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        for (a, b) in [
            ("ok.txt", "ok.txt"),
            ("..", "._"),
            ("a:b?.txt", "a_b_.txt"),
            ("NUL.txt", "_NUL.txt"),
            ("com1", "_com1"),
            ("COM10", "COM10"),
            ("x.", "x_"),
            ("", "_"),
            ("a\\b", "a_b"),
        ] {
            assert_eq!(local_name(a), b);
        }
    }
}
```

## `s3.rs`

`Backend` for S3.

```rust
use crate::{backend::*, client::*};
use std::{
    io::{self, Read, Write},
    ops::{ControlFlow, Range},
    sync::Arc,
};
pub struct S3 {
    pub id: Arc<str>,
    pub c: Connection,
}
const PART: usize = 8 << 20;
impl From<S3Error> for Error {
    fn from(e: S3Error) -> Self {
        match e {
            S3Error::Service { status, code, message, .. } => match (status, code.as_str()) {
                (404, _) => Error::NotFound,
                (_, "InvalidAccessKeyId" | "SignatureDoesNotMatch" | "ExpiredToken" | "RequestTimeTooSkewed") => {
                    Error::Auth(format!("{code}: {message}"))
                }
                (401 | 403, _) => Error::Denied(message),
                _ => Error::Other(format!("{status} {code} {message}")),
            },
            S3Error::Transport(e) => Error::Offline(e.to_string()),
            S3Error::BadResponse(s) => Error::Other(s),
        }
    }
}
impl S3 {
    fn at<'a>(&self, l: &'a Location) -> Result<(&'a str, &'a str)> {
        match l {
            Location::S3 { conn, bucket, key } if *conn == self.id => Ok((bucket, key)),
            _ => Err(Error::Unsupported),
        }
    }
    fn loc(&self, b: &str, k: &str) -> Location {
        Location::S3 { conn: self.id.clone(), bucket: b.into(), key: k.into() }
    }
    /// Every key under a folder, or the one key.
    fn keys(&self, b: &str, k: &str, cancel: &Cancel, f: &mut dyn FnMut(Vec<String>) -> Result<()>) -> Result<()> {
        if !k.is_empty() && !k.ends_with('/') {
            return f(vec![k.into()]);
        }
        let mut t = None;
        loop {
            cancel.check()?;
            let p = self.c.list_page(b, k, None, t.as_deref())?;
            f(p.objects.into_iter().map(|o| o.key).collect())?;
            t = p.next;
            if t.is_none() {
                return Ok(());
            }
        }
    }
}
fn time(s: &str) -> Option<std::time::SystemTime> {
    let t = s.parse::<jiff::Timestamp>().ok().or_else(|| jiff::fmt::rfc2822::parse(s).ok().map(|z| z.timestamp()))?;
    std::time::SystemTime::try_from(t).ok()
}
impl Backend for S3 {
    fn caps(&self) -> Caps {
        Caps {
            recycle_bin: false,
            watch: false,
            rename: false,
            set_times: false,
            real_paths: false,
            share_links: true,
            case_sensitive: true,
            remote: true,
        }
    }
    fn volume(&self, at: &Location) -> VolumeKey {
        VolumeKey(match at {
            Location::S3 { conn, bucket, .. } => format!("s3:{conn}/{bucket}").into(),
            _ => "".into(),
        })
    }
    fn list(&self, at: &Location, cancel: &Cancel, sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>) -> Result<()> {
        let (b, k) = self.at(at)?;
        if b.is_empty() {
            let _ = sink(
                self.c
                    .list_buckets()?
                    .into_iter()
                    .map(|n| Entry { at: self.loc(&n, ""), name: n.into(), kind: Kind::Bucket, size: None, modified: None })
                    .collect(),
            );
            return Ok(());
        }
        let mut t = None;
        loop {
            cancel.check()?;
            let p = self.c.list_page(b, k, Some("/"), t.as_deref())?;
            let mut v = Vec::with_capacity(p.prefixes.len() + p.objects.len());
            for x in p.prefixes {
                v.push(Entry { name: x[k.len()..].trim_end_matches('/').into(), kind: Kind::Folder, size: None, modified: None, at: self.loc(b, &x) })
            }
            for o in p.objects {
                if o.key != k
                /* the folder's own marker */
                {
                    v.push(Entry {
                        name: o.key[k.len()..].into(),
                        kind: Kind::File,
                        size: Some(o.size),
                        modified: time(&o.modified),
                        at: self.loc(b, &o.key),
                    })
                }
            }
            t = p.next;
            if sink(v).is_break() || t.is_none() {
                return Ok(());
            }
        }
    }
    fn stat(&self, at: &Location) -> Result<Entry> {
        let (b, k) = self.at(at)?;
        let h = self.c.head(b, k)?;
        let g = |n: &str| h.get(n).and_then(|v| v.to_str().ok());
        Ok(Entry {
            name: k.rsplit('/').find(|s| !s.is_empty()).unwrap_or(k).into(),
            kind: if k.ends_with('/') { Kind::Folder } else { Kind::File },
            size: g("content-length").and_then(|s| s.parse().ok()),
            modified: g("last-modified").and_then(time),
            at: at.clone(),
        })
    }
    fn open_read(&self, at: &Location, r: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        let (b, k) = self.at(at)?;
        Ok(Box::new(self.c.get_range(b, k, r.map(|r| (r.start, r.end)), None)?))
    }
    fn open_write(&self, at: &Location, opt: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        let (b, k) = self.at(at)?;
        // Check then write: another client can still get in between. If-None-Match would close that gap where the server supports it.
        if !opt.replace && !matches!(self.stat(at), Err(Error::NotFound)) {
            return Err(Error::Exists);
        }
        let part = PART.max(opt.size_hint.unwrap_or(0).div_ceil(10_000) as usize);
        Ok(Box::new(Upload { c: &self.c, b: b.into(), k: k.into(), part, buf: vec![], id: None, etags: vec![] }))
    }
    fn create_dir(&self, at: &Location) -> Result<()> {
        let (b, k) = self.at(at)?;
        if k.is_empty() { Ok(self.c.create_bucket(b)?) } else { Ok(self.c.put(b, k, b"")?) }
    }
    fn delete(&self, at: &Location) -> Result<()> {
        let (b, k) = self.at(at)?;
        Ok(self.c.delete(b, k)?)
    }
    fn delete_many(&self, items: &[Location], cancel: &Cancel) -> Result<Vec<(Location, Error)>> {
        let mut bad = vec![];
        for i in items {
            let (b, k) = self.at(i)?;
            if k.is_empty() {
                return Err(Error::Unsupported);
            } // never empty a whole bucket through this path
            self.keys(b, k, cancel, &mut |keys| {
                if !keys.is_empty() {
                    bad.extend(
                        self.c
                            .delete_many(b, &keys.iter().map(String::as_str).collect::<Vec<_>>())?
                            .into_iter()
                            .map(|(k, e)| (self.loc(b, &k), Error::Other(e))),
                    )
                }
                Ok(())
            })?;
        }
        Ok(bad)
    }
    fn copy_native(&self, from: &Location, to: &Location, _: &Cancel, _: &mut dyn FnMut(u64)) -> Result<()> {
        let ((b, k), (b2, k2)) = (self.at(from)?, self.at(to)?);
        if b != b2 {
            return Err(Error::Unsupported);
        }
        Ok(self.c.copy(b, k, k2)?)
    }
}
/// Holds one part in memory. Small objects go up as a single PUT; the multipart upload starts when the first part is full.
struct Upload<'a> {
    c: &'a Connection,
    b: String,
    k: String,
    part: usize,
    buf: Vec<u8>,
    id: Option<String>,
    etags: Vec<String>,
}
impl Upload<'_> {
    fn send_part(&mut self) -> std::result::Result<(), S3Error> {
        if self.id.is_none() {
            self.id = Some(self.c.create_upload(&self.b, &self.k)?)
        }
        self.etags.push(self.c.upload_part(&self.b, &self.k, self.id.as_ref().unwrap(), self.etags.len() + 1, &self.buf, |_| ())?);
        self.buf.clear();
        Ok(())
    }
}
impl Write for Upload<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.buf.len() == self.part {
            self.send_part().map_err(|e| io::Error::other(format!("{e:?}")))?
        }
        let n = b.len().min(self.part - self.buf.len());
        self.buf.extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Sink for Upload<'_> {
    fn commit(mut self: Box<Self>) -> Result<()> {
        if self.id.is_none() {
            return Ok(self.c.put(&self.b, &self.k, &self.buf)?);
        }
        if !self.buf.is_empty() {
            self.send_part()?
        }
        self.c.complete_upload(&self.b, &self.k, self.id.as_ref().unwrap(), &self.etags)?;
        self.id = None; // done: nothing for Drop to abort
        Ok(())
    }
}
impl Drop for Upload<'_> {
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            let _ = self.c.abort_upload(&self.b, &self.k, id);
        }
    }
}
```
