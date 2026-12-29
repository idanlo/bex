<img src="assets/icon.svg" width="64" height="64" alt="">

# Bex

File Explorer, but better. Written from scratch with performance in mind, for Windows 10 and 11.

**[Download bex.exe](https://github.com/idanlo/bex/releases/latest/download/bex.exe)** ·
[Installer](https://github.com/idanlo/bex/releases/latest/download/BexSetup.exe) ·
[bex-app.com](https://bex-app.com)

![The Bex window: tabs along the top, pinned folders on the left, a folder of project files in the middle, and the preview pane on the right showing a Word document.](docs/screenshots/main-window.png)

- **File Explorer's layout and keys**, with tabs. A tab can be a folder, an S3 location, a map of what fills a drive,
  or a terminal.
- **Fast.** A folder of 100,000 files shows its first rows in 30 to 76 ms, where File Explorer took 200 to 244 ms on
  the same test machine.
- **Quick Look.** Space opens the selected file over the list: PDF, Word, Excel, PowerPoint, pictures, code and
  Markdown, with no Office on the PC.
- **One file, no internet needed.** `bex.exe` is about 43 MB and needs no installer and no administrator rights. It
  connects only to the shares and S3 servers you open, and once a day asks github.com for a newer version until you
  turn that off in Settings.

## Known problems

Bex is new and has [faults](docs/manual.md#known-problems), so try it on copies of your files first. It is not signed
yet, so Edge and Windows [ask before the first start](docs/manual.md#getting-it).

Everything else is in the [manual](docs/manual.md): features, keys, updates, what Bex does on the network, and how to
remove it.

## For developers

Rust on [GPUI](https://github.com/zed-industries/gpui), built on a Mac and run in Windows virtual machines. Start with
[docs/architecture.md](docs/architecture.md) and [CLAUDE.md](CLAUDE.md).

```
tools/build-win --release --x64     cross-build bex.exe for Intel and AMD PCs
tools/check                         format, lints and tests
```

Licences of everything inside `bex.exe` are in
[third-party-notices.txt](crates/bex-app/resources/third-party-notices.txt); [credits](docs/manual.md#credits).

---

Created in [T3 Code](https://t3.codes).
