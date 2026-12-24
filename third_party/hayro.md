# hayro, patched

`hayro`, `hayro-syntax` and `hayro-font` here are the crates from crates.io (0.10.0, 0.10.0 and 0.6.0, by Laurenz
Stampfl, Apache-2.0 OR MIT, licence files in each folder) with changes of ours. The workspace `Cargo.toml` puts them in
the place of the originals (`[patch.crates-io]`). `hayro-interpret` and the decoders are used as published.

Why: a PDF of 4 KB could ask for 215 GB and end the program, nothing could stop a page once it was being drawn, and a
font that a file names without carrying it was always replaced by Arial, Times or Courier.

Every change is marked `// Bex:` or lives in a file that starts with `//! Bex:`.

| Crate | Change |
| --- | --- |
| `hayro-syntax` | `src/limit.rs`: what a stream (256 MB), a picture (512 MB), the contents of a page (256 MB) and all object streams together (512 MB) may unpack to, and how many objects and pages there may be. and how many objects and pages there may be. Each filter gets the limit. Fax pictures without a height stop there too |
| `hayro` | `src/bound.rs`: a page that holds more than 96 MB of recorded drawing is painted in between. `RenderCache::bounds.watch` is called before each thing that is drawn, with an estimate of the bytes held, and may unwind to stop. `RenderCache::byte_len` |
| `hayro-font` | The font resolver is asked for the font by its name before a standard font takes its place. Symbol fonts such as Wingdings are read through their own table of codes. `is_fixed_pitch` was always false |

## Changing or updating them

- **Give the crate a new version with every change** (`0.10.0+bex.2`, and so on), and run `cargo update -p <crate>`. All
  checkouts of Bex build into one folder, and cargo tells two copies of a crate apart by name, version and path inside
  the checkout, not by their contents. With the same version, one checkout may link the other's.
- See what is ours: `diff -ru ~/.cargo/registry/src/*/hayro-syntax-0.10.0/src third_party/hayro-syntax/src`.
- For a new release: replace the folder, take over the changes, set the version, and run
  `cargo test -p bex-preview`: `tests/limits.rs` has the files that made each limit necessary.
- They are not members of the workspace (`exclude`), so `cargo fmt` and clippy leave them alone. Keep their style, so
  that the difference stays small.
- If upstream gets limits, a way to stop and a lookup by name, delete this folder and the three lines in `Cargo.toml`.
