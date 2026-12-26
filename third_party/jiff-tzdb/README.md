# jiff-tzdb without the time zones

[jiff-tzdb](https://github.com/BurntSushi/jiff) (Unlicense OR MIT) puts the time zones of the whole world into every
Windows program that uses `jiff`: 0.2 MB in `bex.exe`. The workspace `Cargo.toml` replaces it with this crate, which was
written for Bex (only the 111 bytes for UTC are from the original) and knows nothing but UTC (`[patch.crates-io]`).

Bex itself does not use `jiff`: it asks Windows for times. GPUI does, in one place: the time in its debug information about
accessibility (`crates/gpui/src/window/a11y/debug.rs` of the pinned commit), which Bex shows nowhere. That time is UTC now.

**When GPUI's commit changes**, look for `jiff::` in it again. If a time that a person sees comes from there, or if Bex
starts to use `jiff`, delete this folder and its line in `Cargo.toml`.
