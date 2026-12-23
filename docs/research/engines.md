# Engines: archives, file operations, storage analysis, search, directory model

Written 2026-12-23. Five headless libraries that sit behind the UI. None of them may depend on GPUI.

How each claim was checked:

- **[ran]** compiled and executed on the Mac (M4 Pro, 12 cores, APFS, warm cache, other agents' builds running at the same time).
- **[checked]** type-checked for `aarch64-pc-windows-msvc`, not run.
- **[read]** read in source code or official documentation.
- **[inferred]** a conclusion nobody has tested. Test it on Windows before building on it.

**Nothing here was run on Windows.** NTFS and Defender will change the absolute numbers, above all for many small files.

## The short version

1. **Everything can be pure Rust.** The dependency set in section 2 type-checks for Windows ARM64 from the Mac with no C compiler [checked].
2. **Zip: use the `zip` crate to parse, our own pipeline to extract.** 593 MB / 5,003 files: 0.24 s, against 1.10 s for the usual `zip` loop, 1.24 s for the crate's own `par_extract`, and 1.35 s for 7-Zip 26.06 [ran].
3. **Do not add libdeflate.** It inflates 1.5-1.7x faster per core than zlib-rs, but whole-archive times are the same within noise [ran].
4. **Decode legacy zip names ourselves.** `chardetng` (which `rc-zip` depends on) reads Hebrew CP862 names as Russian. The `zip` crate reads them as CP437 [ran, read].
5. **File copies: `CopyFile2` for anything local or UNC**, our own read/write loop only between backends (local to S3).
6. **Sort by precomputed keys.** 500,000 names: 13-20 ms including key generation, against 380-460 ms for a comparator on strings, or 57-79 ms with that comparator on all cores [ran].
7. **Storage tree: 32 bytes per node plus names**, 44-61 bytes in total on real trees [ran].
8. **A folder's mtime does not tell you its size is still right.** It only changes when a direct child is added, removed or renamed. The inline-size cache must show stale values and revalidate; it cannot trust `(path, mtime)`.
9. **Search v1 is the in-folder filter plus a parallel recursive walk.** Everything's IPC comes next, our own machine-wide index much later.

## 1. Benchmarks

### Zip extraction [ran]

Corpus: 5,000 real `.rs` files (92 MB) in 700 folders, a 144 MB binary, 200 MB of text, 150 MB of random bytes. The archive was made by 7-Zip `-mx5` (240 MB). Medians of 12 interleaved rounds, output verified with `diff -r`.

| | All files (593 MB) | Small files only (92 MB) |
| --- | --- | --- |
| `zip` crate, one-thread loop with `io::copy` | 1.097 s | 0.449 s |
| `zip` crate `par_extract` (rayon feature) | 1.243 s | 1.087 s |
| 7-Zip 26.06 `7zz x` | 1.352 s | 0.557 s |
| **Our pipeline, 8 threads, zlib-rs** | **0.244 s** | **0.242 s** |
| Our pipeline, 8 threads, libdeflate | 0.255 s | 0.239 s |

Threads, our pipeline with zlib-rs (medians):

| Threads | 1 | 2 | 4 | 6 | 8 | 12 |
| --- | --- | --- | --- | --- | --- | --- |
| All files | 0.729 | 0.404 | 0.252 | 0.249 | 0.242 | 0.283 |
| Small files | 0.435 | 0.261 | 0.218 | 0.223 | 0.242 | 0.271 |

- Four threads get nearly all of the gain. File creation is the limit after that, not decompression.
- An earlier session on a heavily loaded machine (load average above 30) gave 3-6x worse absolute times. Our pipeline still came first; the order of the other three changed.
- I also timed the three large files alone. Disk write-back made those runs vary 2-5x, so I draw no conclusion from them.
- `par_extract` burns 4.8 s of CPU on the small files. I did not profile why. It is still useful as a reference implementation.

### Other archive work [ran]

| | Result |
| --- | --- |
| Create the same zip, parallel deflate -6, large files split in 1 MiB chunks | 0.61-0.82 s, 243.0 MB |
| 7-Zip `-tzip -mx5`, same input (machine under load) | 11.35 s, 240.3 MB |
| Open a zip and parse 5,806 entries | 4.9 ms |
| 7z, one solid LZMA2 block, decode only: `sevenz-rust2` | 1.04-1.27 s |
| Same, `7zz t` | 0.83 s |
| Same, full extraction: `sevenz-rust2::decompress_file` / `7zz x` | 1.8-2.7 s / 1.5-3.2 s |

### Codecs, one core, MB/s of uncompressed data [ran]

| | Text | Binary | Kind |
| --- | --- | --- | --- |
| inflate: libdeflate 1.27.1 | 3555 | 1335 | C |
| inflate: **flate2 + zlib-rs** | 2084 | 881 | Rust |
| inflate: zune-inflate | 1601 | 826 | Rust |
| inflate: miniz_oxide | 1042 | 583 | Rust |
| zstd decode: zstd 0.14.6 | 2789 | 1649 | C |
| zstd decode: structured-zstd 0.5.0 | 2203 | 1379 | Rust |
| zstd decode: ruzstd 0.9.1 | 824 | 384 | Rust |
| xz decode: liblzma 0.4.9 | 156-292 | 98-104 | C |
| xz decode: **lzma-rust2** | 193-208 | 80-83 | Rust |

### Sorting 500,000 entries [ran]

| | 1 thread | rayon |
| --- | --- | --- |
| Name: natural comparator on strings | 383-459 ms | 57-79 ms |
| Name: build keys | 11-29 ms | 2-6 ms |
| Name: sort by key | 41-49 ms | 7-15 ms |
| Modified, ties by name | 10 ms | 2-5 ms |
| Size, ties by name | 9 ms | 2-4 ms |
| Flip ascending/descending | 0.06 ms | |
| Stream in as 2,048-entry batches, keeping order | 73-88 ms in total | |
| Insert one entry from a change notification | 16-21 us average | |

### Filtering names [ran]

| | 100,000 names | 500,000 names |
| --- | --- | --- |
| Build the folded name arena, once per folder | 2.2 ms | 11.9 ms |
| Substring, 2 or more characters | 0.05-0.46 ms | 0.2-2.6 ms |
| Substring, one common letter (35% match) | 1.6 ms | 8.6 ms |
| Narrow the previous hits after another key | 0.05 ms | 0.4 ms |
| Fuzzy (`nucleo-matcher`), 1 thread / rayon | 5.8 / 2.3 ms | 29 / 6.8 ms |
| Glob `*report*.pdf` | 3.0 ms | 14 ms |
| `to_lowercase().contains()` on each name | 4.5 ms | 22.7 ms |

### Storage tree [ran]

| | Result |
| --- | --- |
| 3,000,009 synthetic nodes | 49.2 bytes per node: 32.0 fixed, 3.3 folder records, 13.9 names |
| Cargo sources (105,889 nodes), names stored / interned | 51.8 / 43.9 bytes |
| Xcode.app (166,836 nodes), stored / interned | 57.8 / 44.8 bytes |
| /System/Library (461,644 nodes, 35% folders), stored / interned | 60.6 / 50.6 bytes |
| Treemap 1400x800, tiles of 16 px² and up | 11,526 tiles in 0.56 ms |
| Treemap 1400x800, tiles of 4 px² and up | 25,978 tiles in 1.96 ms |
| Treemap 3840x2160, tiles of 16 px² and up | 86,232 tiles in 7.1 ms |
| Top 1,000 files of 3 million | 3.5 ms |
| Group 3 million files by extension | 6.9 ms |

The scanner's node count and byte total matched `find` and `os.walk` exactly on the Cargo tree. Interned figures leave out the temporary hash table, which is dropped after the scan. Scan speed on macOS says nothing about Windows (`lstat` per file here, sizes for free with the listing there), so I do not quote it as a target.

## 2. Dependencies

This exact set passes `cargo +1.100.0 check --target aarch64-pc-windows-msvc` on the Mac [checked]:

```toml
zip = { version = "=9.10.1", default-features = false, features = ["deflate-flate2-zlib-rs", "deflate64", "aes-crypto", "bzip2", "lzma", "xz", "ppmd"] }
flate2 = { version = "1.1.11", default-features = false, features = ["zlib-rs", "runtime_detection"] }
crc32fast = "1.5.6"
sevenz-rust2 = { version = "=0.30.0", default-features = false, features = ["aes256", "bzip2", "ppmd", "deflate"] }
lzma-rust2 = { version = "0.27.0", default-features = false, features = ["std", "xz", "optimization"] }
bzip2 = "0.6.1"              # libbz2-rs, pure Rust
ruzstd = "0.9.1"
tar = { version = "0.4.47", default-features = false }
rars = { version = "=0.13.6", default-features = false, features = ["encryption", "parallel"] }
encoding_rs = "0.8.44"
oem_cp = "2.1.2"             # CP862, CP437, CP850: encoding_rs has none of them
crossbeam-channel = "0.5.17"
rayon = "1.12.0"
memchr = "2.8.4"
nucleo-matcher = "0.3.1"
globset = "0.4.22"
hashbrown = "0.17"
redb = "5.0.1"               # folder-size cache
# later: content search, duplicate finder
ignore = "0.4.35"
grep-searcher = "0.1.18"
grep-regex = "0.1"
blake3 = { version = "1.8.9", default-features = false, features = ["std", "pure"] }
```

Licences: all MIT, Apache-2.0, BSD, Zlib, Unlicense or CC0, except `nucleo-matcher`, which is MPL-2.0 (fine to link; publish changes to its own files).

- **Pin `zip` and `sevenz-rust2` exactly.** Both released on 2026-12-22, one day before this was written, and both release often. Read the diff before each upgrade.
- `zip` still uses `lzma-rust2` 0.26 while `sevenz-rust2` uses 0.27, so two copies are linked for now.
- `cc` shows up in the tree only as a build dependency of `blake3`. The `pure` feature keeps it from compiling anything.
- **Do not turn on `zip`'s `zstd` feature.** It pulls in C. Route zstd entries (method 93) to `ruzstd` through `by_index_raw`.

Weighed and rejected:

| Crate | Why not |
| --- | --- |
| `libdeflater` | C, and no measurable gain end to end. Its build script needs only `cc`, so it stays an easy option |
| `zstd` 0.14.6 | C, needs only `cc`. Take it if tar.zst creation becomes a feature, or if zstd speed matters |
| `structured-zstd` | Fast, but young (129,000 recent downloads against 29 million for `ruzstd`), and this parses untrusted input |
| `liblzma`, `xz2` | C, and at most 1.5x faster |
| `rc-zip` | Depends on `chardetng` for name guessing (wrong for CP862; I did not run `rc-zip` itself), no gain over `zip` |
| `async_zip` | We want threads, not async |
| `libarchive2`, `compress-tools` | C library with its own dependency chain |
| `unrar` 0.5.8 | C++. Not updated since February 2025; `unrar-ng` is the live fork |
| `trash` | Its crates.io description now says "unmaintained". We need undo and progress anyway |
| `everything-sdk` | GPL-3.0-or-later |
| `icu_collator` | Windows already gives us Explorer's collation |

## 3. Shared kernel

All long work uses one small set of types, so every engine gets progress, pause and cancel in the same way.

```rust
pub struct JobCtl { cancel: AtomicBool, paused: Mutex<bool>, resume: Condvar, pub stats: Stats }
pub struct Stats {                       // written by workers, polled by the UI
    pub bytes_done: AtomicU64, pub bytes_total: AtomicU64,
    pub items_done: AtomicU64, pub items_total: AtomicU64,
    pub total_is_final: AtomicBool,      // false while the enumeration still runs
}
impl JobCtl {
    /// Call between chunks (1 MiB or less) and between items. Blocks while paused.
    pub fn checkpoint(&self) -> Result<(), Cancelled> { /* .. */ }
}
```

- **Threads, not async.** File I/O on Windows blocks. Each engine has its own named OS threads, never GPUI's background executor, so a stuck network share cannot starve the UI's own tasks.
- **The UI polls** `Stats` at 10 Hz while a job is visible. Workers never send one message per item.
- **Idle means idle.** Threads exit about 5 s after the last job. Nothing ticks.

## 4. Archives

### Formats

| Format | v1 | How |
| --- | --- | --- |
| zip (store, deflate, deflate64, bzip2, lzma, xz, ppmd, zstd; AES and ZipCrypto; zip64) | browse, extract, create | `zip` for parsing and rare methods; our pipeline for store and deflate |
| 7z (LZMA, LZMA2, solid, encrypted) | browse, extract | `sevenz-rust2`, one `BlockDecoder` per block |
| tar, tar.gz, tar.bz2, tar.xz, tar.zst | browse, extract | `tar` over the matching decoder |
| Single .gz, .bz2, .xz, .zst | extract | the same decoders |
| rar | extract, behind a flag | `rars` |
| iso, cab | later | Windows mounts iso itself; `cab` 0.6.0 and `hadris-iso` exist |
| Create 7z, tar.zst | later | 7-Zip needed 37 s of wall time for our corpus at `-mx5`; the parallel zip took under 1 s |

**RAR.** `rars` is pure Rust, Apache-2.0, first published in May 2026, and by its own README began as an "agentic development experiment". I ran it on 11 RAR4 and RAR5 archives from libarchive's tests. Every regular file matched `bsdtar`; the only differences were symlink and hard-link entries, which my test wrote out as data [ran]. That is a smoke test, not proof. Before it is on by default, run the full libarchive set plus real WinRAR archives. The fallback is `unrar-ng` 0.7.7 (C++ through `cc`). The unrar licence allows free use for reading RAR but forbids using the source to build a RAR-compatible archiver [read], so it would also need a notice in the app.

### Why Explorer is slow

Documented:

- Defender adds latency to the **close** of every file written. rustup's extraction code says so and hands `CloseHandle` to a thread pool for that reason [read].

Likely, but not proven here: extra scanning of files that carry Mark of the Web, one thread, small buffers, and going through the shell for each file [inferred]. Measure Explorer in the VM on the same archive before claiming a factor in public.

### Extraction pipeline

This is what the benchmark measured, except where marked.

```rust
enum Work {
    Batch { entries: Vec<Entry>, start: u64, end: u64 }, // neighbours in the file: at most 4 MiB, 64 files
    Big(Entry),                                          // more than 8 MiB
}
```

1. **Plan.** Parse the central directory once. Decode and sanitise names, apply the selection, find conflicts, check free space and bomb limits. Nothing has been written yet, so every question to the user can be asked here.
2. **Create all folders up front**, deduplicated and sorted.
3. **Sort entries by header offset and group neighbours into batches.** One positional read (`seek_read`) fetches a whole batch.
4. **Workers take from one queue, big entries first.** Four by default, up to 8. For each small entry: inflate in one call into a reused buffer, check CRC, create, one `write_all`, set times, close.
5. **Big entries stream.** One thread inflates into 1 MiB buffers and a helper thread writes them. The file is sized with `set_len` first. A single deflate stream cannot be decoded in parallel.
6. **Folder times last**, children before parents.

On Windows [inferred unless marked]:

- **Read with `seek_read`, do not memory-map.** A mapped file on a share or USB stick that disappears raises a structured exception, not an `io::Error`.
- Set times and attributes with one `SetFileInformationByHandle(FileBasicInfo)` on the handle that is still open.
- **Never fsync per file. Never use `SetFileValidData`**: it needs a privilege and can expose old disk contents [read].
- Because close blocks on Defender, small files may want more threads than cores. rustup's notes say Defender is CPU-limited and gains nothing past the core count [read]. Start at 8 on this VM and measure 4, 8 and 16.
- Do not add Defender exclusions for the user. On a Dev Drive, Defender's performance mode already scans asynchronously [read].

**Solid formats (7z, tar.*).** Decoding is sequential, but creating files is not. The decoder reads each file up to 1 MiB into memory and hands it to the same writer pool, with 64 MiB in flight at most. The gap between `sevenz-rust2`'s decode time (1.0-1.3 s) and its full extraction (1.8-2.7 s) is what this should win back [inferred].

**Encrypted or rare methods.** `ZipArchive::by_index_data(i)` followed by `ZipFileEntry::with_reader(reader, ZipReadOptions::new().password(..))` works on any reader [read], so these entries run on the same worker pool.

### Names

Order of trust:

1. The Unicode Path extra field, which the `zip` crate already parses.
2. The UTF-8 flag, or bytes that are valid UTF-8.
3. Otherwise guess **once for the whole archive**, from all undecided names together.

What the guessers did with Hebrew names [ran]:

| Bytes | `chardetng` | Range check below |
| --- | --- | --- |
| CP862 ("חשבונית מס 2019.pdf") | IBM866: "ЗЩБЕРЙЪ ОС 2019.pdf" | CP862, correct |
| windows-1255 | windows-1255, correct | windows-1255, correct |
| CP437 ("Übersicht.pdf") | windows-1252: "šbersicht.pdf" | not Hebrew, correct |

```rust
// CP862 has alef..tav at 0x80..=0x9A, windows-1255 has them at 0xE0..=0xFA.
// Split each name on ASCII, then look at runs of high bytes.
// Runs of two or more, all inside one range, and more of them than of anything else -> that code page.
```

If the check says "not Hebrew", use the system OEM code page (`GetOEMCP`), as Explorer does [inferred]. Decode with `MultiByteToWideChar` on Windows and with `oem_cp` in tests. The archive view needs an "Encoding" menu (OEM default, Hebrew DOS, Hebrew Windows, Western, UTF-8) that re-decodes at once. For this always use `name_raw()`: `ZipFile::name()` falls back to CP437 silently [read].

### Safety

| Threat | What we do |
| --- | --- |
| `..`, absolute paths, drive prefixes | Strip root and drive. Skip any entry containing `..` and report it |
| Reserved names (CON, NUL, COM1 ...) | Put `_` in front, as 7-Zip does [read] |
| Invalid characters, trailing dot or space | Replace with `_`. This also stops `name:stream` from writing an alternate stream |
| Names that differ only in case | Keep both, as `name (2)`. Never let one silently overwrite the other |
| Long paths | Use `\\?\` everywhere. Components over 255 UTF-16 units: shorten and keep the extension |
| Symlink and hard-link entries | Not created in v1; listed in the summary. With no links and a fresh root folder there is nothing to escape through |
| Bombs | Refuse if the declared total exceeds free space. Ask above 200:1 when the total is over 1 GB. Cap each entry at its declared size |
| Overlapping entries | Check on the sorted offsets, before starting. `has_overlapping_files` in the crate does the same |

The bomb and overlap checks are part of the design and were not in the benchmark.

**Atomicity.** Extract into a hidden sibling, `.<name>.bex-partial`, then rename it to its final name. Cancelling or failing deletes one folder, and a half-extracted folder never looks finished. If the destination exists already, move the top-level items in one at a time under the conflict policy. Risk: Defender or the indexer may hold a child open and make the rename fail. Retry for about 2 s, then fall back to moving the children [inferred, test in the VM].

**Mark of the Web.** 7-Zip's default is *not* to propagate; it offers None, All and Office files only, and writes the stream before setting times [read]. My recommendation is a middle setting as the default: when the archive itself has a `Zone.Identifier`, propagate it to file types that can run or carry macros (exe, msi, scripts including .js, .lnk, Office files, disk images, nested archives). That keeps SmartScreen and Protected View working without a second file create for every image and text file. Offer All and None in settings.

### What the UI calls

```rust
pub trait Archive: Send + Sync {
    fn info(&self) -> &ArchiveInfo;               // format, encrypted?, solid?, random access?
    fn entries(&self) -> &[ArcEntry];             // grows while a tar.* is still being indexed
    fn read_entry(&self, id: u32, out: &mut dyn Write, ctl: &JobCtl) -> Result<()>; // preview, drag-out
    fn extract(&self, sel: &Selection, dest: &Path, opt: &ExtractOptions, ask: &dyn Ask, ctl: &JobCtl) -> Result<Summary>;
}
pub enum Layout { Smart, NamedFolder, Direct }
```

- **Smart "Extract here"**: exactly one top-level item (ignoring `__MACOSX`, `.DS_Store`, `Thumbs.db`) extracts as it is. Anything else goes into a folder named after the archive.
- **Browsing**: build a normal directory model (section 8) from the entry list, so the file list, sorting and filtering work unchanged. Zip and 7z list at once from their index.
- **tar.gz and friends** have no index. Rows stream in while we read. Opening one entry means decoding from the start, so cache extracted entries in a temp folder with a size limit.
- **Solid 7z**: opening one file decodes everything before it in its block. Show progress above about 64 MB.
- **Creating zips**: our own writer. Files up to 1 MiB are deflated whole and in parallel. Larger ones are split into 1 MiB chunks with a 32 KiB dictionary and sync flush, and CRCs are combined. The output passed `unzip -t` [ran]. Store already-compressed types without deflate. Still to add: zip64, real timestamps, folder entries.

### Tests

- Round trips against `7zz` and `bsdtar` in both directions, comparing trees.
- A folder of hostile archives, one per row of the safety table, that must leave nothing outside the destination.
- CP862, CP1255, CP437, CP932 and UTF-8 name fixtures.
- Cancel at random points: the destination must be exactly as before.
- `cargo fuzz` on plan + extract into an in-memory sink.

## 5. File operations

### Backend trait

The other agent owns the location provider. This is what the engine needs from it. It is blocking; the S3 adapter waits on its own runtime inside these calls.

```rust
pub trait Backend: Send + Sync {
    fn caps(&self) -> Caps;       // RENAME | ATOMIC_PUT | STREAMS | TIMES | RECYCLE | SEEK_PENALTY | REMOTE
    fn volume(&self, loc: &Loc) -> VolumeKey;     // same key -> rename is possible; also the queue key
    fn stat(&self, loc: &Loc) -> Result<Meta>;
    fn list(&self, dir: &Loc, page: &mut dyn FnMut(&[Item]) -> Flow) -> Result<()>;
    fn open_read(&self, loc: &Loc, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>>;
    fn open_write(&self, loc: &Loc, opt: &WriteOpts) -> Result<Box<dyn Sink>>;
    fn create_dir(&self, loc: &Loc) -> Result<()>;
    fn rename(&self, from: &Loc, to: &Loc, replace: bool) -> Result<()>;
    fn delete(&self, loc: &Loc) -> Result<()>;
    /// Whole-file copy inside one backend: CopyFile2 locally, CopyObject on S3.
    fn copy_native(&self, from: &Loc, to: &Loc, opt: &CopyOpts, ctl: &JobCtl) -> Result<Copied>;
}
pub trait Sink: Write + Send { fn commit(self: Box<Self>, meta: &Meta) -> Result<()>; fn abort(self: Box<Self>); }
```

`Sink` exists because S3 multipart uploads and our temp-then-rename writes both need an explicit "finished" step. Dropping a sink without `commit` aborts.

### Pipeline

```
enumerator (1 thread) --> bounded queue of items --> workers (small / large lanes) --> journal
        \--> adds to items_total, bytes_total as it goes; sets total_is_final at the end
```

- **Copying starts with the first item found.** Until `total_is_final`, the UI shows counts and speed but no ETA.
- **ETA** from two costs, per item and per byte, fitted over recent work. Bytes alone are badly wrong for many small files.
- **Jobs on the same device queue up; jobs on different devices run at once.** Let the user start one anyway.
- **Workers** (starting values, to tune on Windows): SSD 8 small + 2 large, HDD 1, network 4 small + 1 large. "Small" is under 1 MiB.

### Fast paths on Windows

| Case | How |
| --- | --- |
| Move on one volume | `MoveFileExW` without `COPY_ALLOWED`. One call for a whole tree. On `ERROR_NOT_SAME_DEVICE`, copy, then delete each source once its copy succeeded |
| Move into a folder that exists | Merge: rename child by child |
| Copy, local or UNC | `CopyFile2` with `COPYFILE2_EXTENDED_PARAMETERS_V2` |
| ReFS / Dev Drive | Nothing to do: since KB5034848, block cloning happens inside Windows' own copy operations [read]. Calling `FSCTL_DUPLICATE_EXTENTS_TO_FILE` ourselves would add nothing |
| Large files | `COPY_FILE_NO_BUFFERING`. The docs recommend it for very large files and advise against pausing such copies [read]. Try 256 MiB as the threshold |
| Network | `COPY_FILE_REQUEST_COMPRESSED_TRAFFIC` (SMB 3.1.1 [read]), off for already-compressed types |
| Local to S3 | Our loop: 8 MiB parts, reader and uploader on separate threads |

Why not write our own copy loop for local files: `CopyFile2` also keeps attributes, times and alternate streams, and uses copy offload and server-side copy where it can. We would have to rebuild all of that to be no faster. If a benchmark shows it losing on many small files, the loop can replace it for files under 64 KiB only.

- **Progress and cancel** come through the callback. `COPYFILE2_PROGRESS_CANCEL` deletes the partial file [read].
- **Pause**: block inside the callback. This is simpler than `COPYFILE2_PROGRESS_PAUSE`, which ends the call and leaves a resume header in the file [read]. Unbuffered copies pause at the next file.
- **Folder times** are set after their contents, or they change again.

### Conflicts and errors

```rust
pub enum OnConflict { Ask, Replace, Skip, KeepBoth, ReplaceIfNewer }
pub enum OnError { Ask, Retry, Skip, SkipAll, Cancel }
```

- **A question never stops the job.** The item is parked, the rest goes on, and all open questions appear in one dialog with "do this for all".
- **Find conflicts by trying, not by checking first**: `COPY_FILE_FAIL_IF_EXISTS`, then handle the failure. Checking first leaves a race.
- **Keep both** gives `name (2).ext`. Copying into the same folder gives `name - Copy.ext`, as Explorer does.
- **Replace** copies to `name.bex-partial` beside the target, then renames over it. A failed copy must not cost the user the old file.
- **Retry by itself** on sharing violations (3 times within 1 s) and on network errors. Ask about everything else.

### Undo

An append-only journal in `%LOCALAPPDATA%\Bex`, one record per finished step, written before the UI reports it done.

| Operation | Undo |
| --- | --- |
| Rename, move | Rename back, if the target is still the same file |
| Copy, new | Recycle what we created, only if size and mtime are unchanged |
| Delete to Recycle Bin | Restore by the id the platform layer returned |
| Replace, permanent delete | Not undoable. Say so in the dialog |

Undo runs as an ordinary job, so it has progress and can be cancelled.

### Recycle Bin interface for the platform layer

```rust
pub trait RecycleBin: Send + Sync {
    fn can_recycle(&self, path: &Path) -> Recyclable;  // Yes | NoBinOnVolume | TooLarge
    fn recycle(&self, paths: &[PathBuf], ctl: &JobCtl) -> Vec<Result<RecycledId, OpError>>;
    fn restore(&self, id: &RecycledId) -> Result<PathBuf, OpError>;
}
```

`can_recycle` is needed **before** the dialog. On network shares there is no bin, and the user must be told the delete is permanent.

### Tests

An in-memory backend that can fail, stall or run out of space at the n-th call covers nearly all of it without a disk: cancel at every step, conflict matrix, undo of a half-finished job. A smaller suite runs in the VM on NTFS, a ReFS image and an SMB share, and checks streams, attributes and times.

## 6. Storage analysis

### Tree

```rust
pub struct Tree {                 // one Vec per field; index = node id
    parent: Vec<u32>, name_off: Vec<u32>, name_len: Vec<u8>, flags: Vec<u8>, ext: Vec<u16>,
    size: Vec<u64>, clusters: Vec<u32>, mtime: Vec<u32>,
    dir: Vec<u32>,                // index into dirs, or NONE for files
    names: Vec<u8>, dirs: Vec<Dir>,
}
pub struct Dir { node: u32, first: u32, count: u32, files: u32, subdirs: u32, state: u32, size: u64, alloc: u64 } // 40 bytes
```

- A folder's children are one contiguous range, because one listing is appended at once. No child pointers are needed.
- `clusters` is the on-disk size in 4 KiB units, good up to 16 TB per file.
- `name_len` as `u8` cut names at 255 bytes in my sketch. Windows names can be longer in UTF-8, so use `u16` (33 bytes per node).
- Interning names saves 8-13 bytes per node on real trees. Keep it on; the lookup table is dropped when the scan ends.
- Use chunked columns in production. A doubling `Vec` briefly needs up to three times its size while it grows.

### Scanner

```
workers: pop folder -> list it -> push subfolders -> send (ticket, children) --> aggregator owns the Tree
```

- **One shared LIFO stack with a condvar, not work-stealing deques.** Listing a folder takes far longer than the lock, sleeping workers cost nothing, and "done" is simply "stack empty and nobody busy". From 1 to 12 threads it scaled about 6x on the Cargo tree but only 1.4-1.6x on /System/Library, on a loaded machine [ran]. I did not look into why. Switch to `crossbeam-deque` only if a profile shows the lock.
- **Tickets.** A worker numbers each subfolder from an atomic counter and pushes it right away. The aggregator maps tickets to nodes later and parks listings that arrive before their parent's.
- **Totals are always live.** Each listing adds its sums to every ancestor, about 10 additions. The first listing usually arrived within about 2 ms of the start [ran].
- **UI updates**: 4-10 Hz, under a short lock, copying only the visible rows. Recompute the treemap at most twice a second while scanning.
- **Rescan a subtree**: subtract its totals from the ancestors, mark the old range dead, append the new one. Compact when a quarter is dead.

A request to the Windows agent: `FindFirstFileExW` does not return the on-disk size or the file id. `GetFileInformationByHandleEx` with `FileIdBothDirectoryInfo` returns both in the same listing [read]. Please make that the scanner's path.

### What counts as size

| Case | Rule |
| --- | --- |
| Default column | Size on disk; logical size beside it |
| Hard links | Count the first one, by file id, in a temporary set (about 40 MB for 3 million files) |
| Sparse, compressed | On-disk size comes from the listing. NTFS may update that value late [inferred] |
| Junctions, symlinks, mount points | Listed, never followed, size 0 |
| OneDrive placeholders | Logical size shown, 0 on disk. **Never open them**: that starts a download |
| Access denied | Shown as a node with an "unknown" flag, never silently left out |

### Views

Worth taking from others:

- **WizTree / WinDirStat**: size tree with percentage bars next to a treemap, linked selection, colour by file type.
- **TreeSize**: sizes shown in the ordinary tree while the scan runs.
- **DaisyDisk**: a "collect, then delete" tray. It suits our file-operations engine.

Skip the sunburst: it is hard to read and shows fewer items than a treemap.

**Treemap.** Squarified, and driven by visibility: children whose tile would be under 16 px² are left out, and folders under 3 px wide are drawn as one block. The cost follows visible tiles, not nodes, so zooming needs no extra code. Remaining space is drawn as "smaller files".

**Reports**: largest files (heap), largest folders, by type, by age. Each is one linear pass of a few ms, so compute on demand and store nothing. Duplicates (later): group by size, then hash the first and last 16 KiB, then the whole file.

### Folder sizes in the normal file list

The brief suggests a cache keyed by path and mtime. **That gives wrong sizes**: a folder's mtime does not change when a file deeper down changes, or when a direct child grows in place.

1. On opening a folder, show cached sizes at once, in a dimmed style.
2. Compute visible folders first, at background priority, and replace the dimmed values.
3. While Bex runs, recursive change notifications on watched drives mark ancestors as stale.
4. Later: the USN journal, to revalidate precisely after a restart. `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` may allow this without admin rights [inferred].

Store in `redb`: `(volume serial, path hash) -> (size, on disk, files, computed at)`, only for folders with over about 1,000 entries below them; smaller ones are quick to recount. Off by default on network drives and on battery.

### S3

Feed the pages of `ListObjectsV2` into the same `Tree`, splitting keys on `/`. Start one listing per common prefix for parallelism. The same views then work. Each page holds up to 1,000 keys, so show the request count and let the user cancel: large buckets cost money to list.

## 7. Search

### (a) Filter as you type: v1

- One folded copy of all names in a single buffer, separated by zero bytes. Build it on the first key press.
- `memchr::memmem` runs over the **whole buffer**, and hits are mapped back to entries. For the same query this was about 40x faster than testing each name [ran].
- When the query grows, test only the previous hits.
- Default is substring. A query containing `*` or `?` is a glob. Fuzzy is an option, not the default: in a file list, surprising matches cost more than they help.
- Everything stays under one 120 Hz frame at 100,000 names. For 500,000, run it on a background thread.

### (b) Search below this folder: v1

- The scanner's walker with a matcher instead of the aggregator, but **shallowest folders first**, so nearby results appear first.
- Hits go to a normal directory model in batches with an extra "Folder" column. Sorting, selection and file operations then work unchanged.
- Starts after 150 ms without typing. A new query cancels the old one.
- Do not follow links. Do not open cloud placeholders.

**Content search (v1.1, behind a toggle)**: `grep-searcher` + `grep-regex` on the same walker. Skip binaries and files above a size limit. Take only the `.gitignore` handling from `ignore`, and leave it off by default.

### (c) The whole machine: later

| Step | What | Cost |
| --- | --- | --- |
| v1.1 | Use Everything if it is running | About 200 lines, no admin rights |
| v2 | Our own index from the MFT, kept current through the USN journal | An elevated service, an installer, a security review |

Everything's IPC is a `WM_COPYDATA` message with an `EVERYTHING_IPC_QUERY2` struct to the window class `EVERYTHING_TASKBAR_NOTIFICATION`; the reply comes back the same way. It supports paging, sort order, and size and date fields, and its header defines an ARM64 target [read]. Everything must be running. The header states no licence and the Rust crate is GPL, so write our own structs from the protocol. I expect 1.5 alpha builds to use a different window class name [inferred].

## 8. The directory model

### Storage

```rust
/// Append-only. A slot number is an entry's identity for as long as the folder is open.
pub struct Entries {
    name_off: Vec<u32>, name_len: Vec<u16>, ext: Vec<u16>,      //  8
    size: Vec<u64>, modified: Vec<u64>,                         // 16  (FILETIME)
    attrs: Vec<u32>, flags: Vec<u16>, icon: Vec<u16>,           //  8
    key_off: Vec<u32>,                                          //  4  into keys
    names: Vec<u8>, keys: Vec<u8>,                              // names as WTF-8
}
pub struct View { order: Vec<u32>, dirs: u32, sort: Sort, filter: Option<Bits> }  // 4 per entry; folders first
pub struct Selection { selected: Bits, anchor: u32, focus: u32 }                  // slots, never positions
```

40 bytes per entry, plus the name (about 22 bytes in the test data) and its sort key (27 bytes with the scheme below). Created time and file id are optional columns of 8 bytes each, which brings it to 56. For 500,000 entries that is about 45-55 MB with keys. NLS sort keys are longer; measure them.

Names from Windows may hold unpaired surrogates, so store WTF-8, never `String`.

### Sort keys

Compute one byte string per name so that comparing bytes gives the right order, then sort `(first 8 bytes as u64, slot)` pairs and look at the full key only on ties. Skip the prefix that all names share first, or camera folders (`IMG_2024...`) tie on every comparison.

- **On Windows**: `LCMapStringEx` with `LCMAP_SORTKEY | SORT_DIGITSASNUMBERS | NORM_IGNORECASE` and the user's locale [read]. This gives real collation for every script, Hebrew included.
- **It must match Explorer**, which I expect to use `StrCmpLogicalW` [inferred]. Microsoft says that function's order can change between releases [read]. Test: sort 10,000 awkward names both ways in the VM and compare. If they differ, sort by key and settle neighbours with `StrCmpLogicalW`.
- **In pure Rust**, for tests, S3 and as a fallback:

```rust
fn natural_key(name: &str, out: &mut Vec<u8>) {
    // digit run  -> 0x40, number of digits without leading zeros, the digits
    // a-z, A-Z   -> 0x41..=0x5A, case folded
    // space, punctuation -> below 0x40, from a table with a distinct value for each
    // other scripts -> lowercased UTF-8, which is always above 0x80
}
```

This orders `file2 < file10`, `v1.2 < v1.10`, `דוח 2 < דוח 10` and numbers of any length [ran]. The benchmark version computes punctuation values with a formula that lets some characters collide; use a table. Break ties by the raw name, then by slot.

**Other columns.** After the name sort, every slot has a rank. Sort by `(value, rank)`, which gives name order inside equal values without touching a string. Ascending and descending only reverse each half, so folders stay first.

### Changes without losing the user's place

- **While listing**: append a batch, sort it, merge it in. Keep runs of growing size so that the total work stays small (73-88 ms for all 500,000 entries).
- **Publishing**: the first batch at once, then at most every 50 ms. The UI holds an `Arc` of an immutable snapshot; the model thread builds the next one.
- **Change notifications**: collect for 50-100 ms, then insert by binary search or drop the slot. Above about 1,000 changes, re-list and compare.
- **Renames keep their slot**, so selection and focus survive.
- **Scroll position**: remember the slot of the first visible row and its pixel offset. After an update, find that slot again and scroll there. If it is gone, use the next one that remains.
- **Selection** is a bit set by slot (62 KB for 500,000 entries), so sorting and filtering cannot disturb it.
- **A new or renamed item stays where it is** until the edit is committed, then moves. Otherwise the text box jumps away while typing.

### Formatting

Use the Windows APIs, and only for visible rows, with a small cache: about 40 rows are on screen, so speed does not matter and matching the user's regional settings does.

| | API |
| --- | --- |
| Size column ("1,234 KB") | `StrFormatKBSizeW` |
| Status bar, tooltips ("1.20 MB") | `StrFormatByteSizeW` |
| Date column | `GetDateFormatEx(DATE_SHORTDATE)` + `GetTimeFormatEx(TIME_NOSECONDS)` |

**Date groups** (Today, Yesterday, Earlier this week, Last week, Earlier this month, Last month, Earlier this year, A long time ago): compute the boundaries once in local time, then find each group's start by binary search in the date order. Recompute at midnight and when the time zone changes. The first day of the week comes from the locale (Sunday for he-IL).

### Tests

- Property test: any mix of batches, inserts, removals and renames must give the same order as sorting from scratch.
- Selection, focus and scroll anchor must name the same files before and after each step.
- Golden order lists recorded from Explorer in the VM.

## 9. Scope

| | v1 | Later |
| --- | --- | --- |
| Archives | zip in full; extract and browse 7z and tar.*; create zip; encoding menu; Mark of the Web | RAR on by default, create 7z and tar.zst, iso, cab, edit zips in place |
| File operations | All five, queue, pause, conflicts, undo, S3 through the trait | Resume after a crash, elevated helper, verify after copy |
| Storage | Scan, size tree, treemap, top files, by type, rescan, delete from the view | Duplicates, by age, snapshots over time, USN-backed folder sizes |
| Folder sizes in the list | Off by default, with cache and revalidation | On by default once the cost is known |
| Search | Filter, recursive names | Contents, Everything IPC, own index |
| Directory model | All of section 8 | |

Suggested crates: `bex-core` (job kernel, directory model, sort keys), `bex-archive`, `bex-ops`, `bex-scan` (tree, scanner, search walker). All are testable on the Mac.

Build order: the directory model first (every screen needs it), then file operations, zip, the scanner, and the rest.

## 10. Risks and what to test on Windows

1. **Small-file speed under Defender** is the largest unknown and decides whether extraction feels fast. Run the corpus from section 1 in the VM with 4, 8 and 16 workers, against Explorer and 7-Zip.
2. **Renaming the finished folder** while a scanner holds a file open in it.
3. **Sort order against Explorer**, and the cost of `LCMapStringEx` for 500,000 names.
4. **`CopyFile2` on many small files**, compared with a plain loop.
5. **`rars` is seven months old.** Keep it behind a flag until a large corpus passes.
6. **`zip` and `sevenz-rust2` move fast.** Pin them and run the hostile-archive tests on each upgrade.
7. **Mark of the Web is a security choice.** The user should confirm the default.

The benchmark sources are in the session scratch folder (`research/engines/bench`), not in the repository. They are measurements, not production code: no error handling, and `unwrap` throughout.
