# accesskit_windows 0.35.3, with one change

[accesskit_windows](https://github.com/AccessKit/accesskit/tree/main/adapters/windows) (MIT OR Apache-2.0, both texts are
here, with the one of Chromium for a part of `src/node.rs`) is what GPUI answers screen readers and other accessibility
clients with. The workspace `Cargo.toml` replaces the published crate with this copy (`[patch.crates-io]`).

**A window that closes no longer ends Bex.** Clients ask on threads of their own. When one asked where an element is while
its window was being destroyed, `ClientToScreen` failed, `client_top_left` in `src/util.rs` unwrapped that, and a panic
can't leave a COM call: the process ended, with all its other windows. Now the client hears `UIA_E_ELEMENTNOTAVAILABLE`,
which is what UI Automation says of an element that is gone. `QueuedEvents::raise` in `src/adapter.rs` ignores an error for
the same reason instead of unwrapping it.

It was seen on 25 December 2026 with nobody using a screen reader: the tools of the test VM ask the window in front now and
then. Bex 0.1.5 has the fault too. It counts for more in a Bex that stays after its last window, which every such close could
end unseen.

Every change is marked `// Bex:`. The tests of the published crate, and what only they need, are left out. See what is ours:
`diff -ru ~/.cargo/registry/src/*/accesskit_windows-0.35.3/src third_party/accesskit_windows/src`.

**Changing it:** give it a new version each time (`0.35.3+bex.2`) and run `cargo update -p accesskit_windows`; why is in
`third_party/hayro.md`. **When GPUI moves to a later version,** look whether `client_top_left` still unwraps. It did on the
main branch of the project on 25 December 2026. If not, delete this folder and the line in `Cargo.toml`.
