# exr without OpenEXR

GPUI's feature `image` turns on every format of the crate `image`, OpenEXR with them, and with the crate `exr` come tables
and code of about 0.9 MB that stay in `bex.exe`. Bex can't show such a file: its previews know seven formats
(`crates/bex-preview/src/image/raster.rs`), and it gives GPUI finished pixels only. Cargo has no way to turn a feature off.

So the workspace `Cargo.toml` replaces [exr](https://github.com/johannesvollmer/exrs) with this crate
(`[patch.crates-io]`). It was written for Bex and has nothing of the original but the names that `image` 0.25.10 needs to
compile (`src/codecs/openexr.rs` there). Reading and writing always fail with "this program has no support for OpenEXR".

**When `image` gets a new version** and no longer compiles against this, add the missing names, or delete this folder and
its line in `Cargo.toml`: nothing depends on it but the size.
