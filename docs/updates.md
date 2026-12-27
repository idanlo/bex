# How Bex updates itself

There are three kinds of `bex.exe`, and the difference is only what the build was given:

| Build | Whom it asks | How it is made |
| --- | --- | --- |
| Without an address. **Every ordinary build** | Nobody. No code of this runs, Settings shows nothing of it, no connection is opened | `tools/build-win` |
| For GitHub | `github.com`, for the newest release of this repository | `tools/build-win --updates-from <file>` with the address `https://github.com/idanlo/bex/releases/latest/download/` |
| For a company | One web server inside the company | The same, with the address of that server |

The address and the public half of a key are built into the exe, so nobody types anything. They come from a file outside the
repository. **The address of a company never gets into the repository**, not into a commit, a test, a document or an issue: it is an
internal name, and this repository is public. The address and key of the GitHub build may be known to anybody.

What the person sees is in [ux-spec.md](design/ux-spec.md), section 18, "Updates". The code is `crates/bex-update` (what happens) and
`crates/bex-app/src/update.rs` (when, and what Settings says).

## What Bex does

1. Ten seconds after the first window it asks for `bex-update.txt` in the folder of the address, and then every 24 hours for as long as
   it stays open. Between those moments nothing runs. "Check for updates" in Settings asks at once, and the switch there turns the
   rest off.
2. If the signature is right and the version is higher than its own, it fetches the exe for its own kind of processor into
   `bex-new.exe`, beside `bex.exe`, and compares size and SHA-256.
   The room for it is taken first, so a full disk is noticed before anything is fetched. If the `bex.exe` that is there by then has that
   version or a higher one, because another Bex was quicker or the person put it there, it stays and is what the card speaks of.
3. It starts that file once as `bex-new.exe --version`, without a window. It has to answer with the version that was signed and end
   with 0, within three minutes. A start that Windows refuses is tried again for two seconds: a virus scanner may have the file. **Every later `bex.exe` has to go on answering this**, because older ones ask.
4. `bex.exe` gets a second name, `bex.exe.old`, and the new file takes the name `bex.exe` in one step. So there is always a whole
   `bex.exe`, and every Bex that runs goes on with the old file. On a disk that knows no second names (FAT, some shares) the old file is
   moved aside first and moved back if the next step fails: only there is a moment without a `bex.exe`.
5. The card says that the new version is ready. A later start deletes `bex.exe.old`, once nothing runs from it.

If anything goes wrong on the way, the new file is deleted and `bex.exe` stays what it was. There is no message then, and no second try before
the next day: Settings, About, says what happened, and `bex.log` says more. A new version that didn't start on a PC is not fetched there again
by itself.

Bex asks nobody at all when it runs from a folder for temporary files, or when the person may not change `bex.exe` or its folder.

**What the server learns:** the request, with the user agent `bex/0.1.7 (x64)`. Nothing else about the PC or the person.

**Redirects.** From `https://github.com` one to `https://github.com` or to `https://<something>.githubusercontent.com` is followed,
because that is how GitHub hands out the files of a release (seen on 27 Dec 2026: the last one is
`release-assets.githubusercontent.com`). No other redirect is followed, not even to the same server.

**Proxies.** Bex asks for none and uses none. A PC that reaches the server only through a proxy isn't updated.

## The files on the server

Three, all in one folder. The same three go onto a company's server and among the files of a GitHub release:

```
bex-update.txt
bex-0.1.8-x64.exe
bex-0.1.8-arm64.exe
```

`bex-update.txt` has three lines of UTF-8:

```
bex-update 1
<the signature, 88 letters of base64>
{"version":"0.1.8","exes":{"x64":{"file":"bex-0.1.8-x64.exe","size":44368384,"sha256":"<64 letters 0-9 a-f>"},"arm64":{...}}}
```

| | |
| --- | --- |
| Line 1 | The number of the format |
| Line 2 | The signature: ECDSA with the curve P-256 over SHA-256, as the numbers r and s of 32 bytes each, the largest byte first, in base64 |
| Line 3 | JSON on one line. `version` is three numbers. `exes` has an entry for each kind of processor, `x64` and `arm64`; one may be missing. `file` is a name in the same folder, never a path or an address, of letters, digits, `-`, `_` and `.`. `size` is in bytes |

What is signed is line 1, one line feed (byte 10), and line 3. The ends of the lines, spaces at them, a byte order mark, and further lines don't
matter.

**This format is for ever.** A Bex that nobody started for years has to understand what is published by then:

- What is there may not be renamed, taken away, or mean something else.
- New fields can be added at any time, and new lines behind the third. Older ones skip them.
- What an old Bex can't understand at all needs another file beside this one. Then `bex-update.txt` stays, and leads the old ones to a
  version that knows the new file.
- The key can be changed only with a version in between: signed with the old key, and built with the new one.

**Why this signature.** Windows' own crypto (BCrypt) checks it, on Windows 10 too, so it adds nothing to `bex.exe`, and the `openssl` that is part
of macOS makes it. Ed25519, the other usual choice, isn't in the BCrypt of Windows 10 22H2, and would need a crate.

**Why certificates don't matter.** Bex believes the signature and not the server. So `http://` will do, and so will a certificate that Windows
refuses. Somebody between a PC and the server can keep an update away, or show an older file. They can't bring in a program, and Bex
takes no version that isn't higher than its own.

## The key, once

```
tools/sign-update new-key <folder outside the repository>
```

`bex-update.key` is the private half. **Whoever has it can run any program on every PC with such a Bex**, and without it no copy in the field can
ever be updated again. Keep it off every server and out of every repository, and keep a second copy in a safe place. Use one key for GitHub and
another one for a company. `bex-update.pub` is the public half.

## A release

1. A file outside any git repository, once for each address. The address is that of a folder and ends in `/`:

   ```
   address=https://updates.example/bex/
   key=<the text in bex-update.pub>
   ```

2. Raise the version in the root `Cargo.toml`: Bex takes only a higher one. Then build, with a folder of its own for each:

   ```
   tools/build-win --release --x64 -p bex-app --stage updates-x64 --updates-from <file>
   tools/build-win --release -p bex-app --stage updates-arm64 --updates-from <file>
   ```

   Under Properties, Details, in File Explorer such a `bex.exe` says "0.1.8, updates from updates.example".
3. Sign:

   ```
   tools/sign-update sign <out folder> --key <bex-update.key> \
       --x64 ~/.cache/bex/out/updates-x64/bex.exe --arm64 ~/.cache/bex/out/updates-arm64/bex.exe
   ```

   It writes the three files, and refuses a `bex.exe` that was built without an address or for another key: whoever got that one
   would never be updated again. It can't see for which address an exe was built, so don't mix up the folders.
4. **On a company's server:** copy the exes into the folder first, and `bex-update.txt` last. Leave the exes of the version before for a day: a
   PC may be fetching one. Any web server will do that hands out `.txt` and `.exe` files; it needs no sign-in, and no redirect.
   **On GitHub:** attach all three to the release, before it is published. `releases/latest` leads to the newest release that is neither a draft nor
   a pre-release, so a release without these files stops the updates until the next one with them.
5. The first copy a person gets has to be such a build too. A `BexSetup.exe` made from it (`tools/build-installer`) installs a Bex that
   updates itself, and "Installed apps" then shows the new version.

What is left out on purpose: going back to an older version, some PCs before others, a download that goes on where it stopped, and changing
the address of a Bex that was built already.

## Trying it in a VM

Tests on the Mac cover what is logic (`cargo test -p bex-update`), among them that this tool and Bex agree. The rest needs Windows: a web server
on `127.0.0.1` inside the VM, an address that names it, a key made for the test, and a second build with a higher version that is never committed.
Never point a test build at GitHub.
