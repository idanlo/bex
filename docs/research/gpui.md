# GPUI field guide for Bex

Written 2026-12-23 against GPUI `main` at `c267f389bcaee615f712d2dfcd9c6154471852d7`. File references are relative to that
repository unless they start with `docs/`. Your training data probably predates this API: when this guide and your memory
disagree, trust the guide, and when the guide is silent, read the source.

How each claim was checked:

- **[ran]** compiled and executed on macOS (headless tests, GPUI's real Metal renderer where pixels matter).
- **[checked]** type-checked, for macOS and `aarch64-pc-windows-msvc`. Not run on Windows.
- **[read]** read in the source.
- **[inferred]** a conclusion nobody has tested. Test it before building on it.

Nothing here was run on Windows. The render probe covers that separately.

Compiled samples are in `docs/research/gpui-samples/`:

| File | What it shows |
| --- | --- |
| `hello_window.rs` | Custom title bar with native caption buttons, Mica, dark/light |
| `file_list.rs` | 100,000-row details view: selection, keyboard, type-ahead, scrollbar, UIA names |
| `file_list_tests.rs` | Headless tests for it, plus a frame-time and allocation probe |
| `snippets.rs` | Every other snippet below, in one file that compiles |
| `snippets_tests.rs` | Tests of caching, idling, menu dismissal, streaming, easing |

## The short version

1. Pin git `main` at the commit above. Do not use 0.3.0 from crates.io: on Windows it redraws every window on every vsync.
2. On Windows depend on `gpui_platform_windows` directly, not `gpui_platform`. Then `cargo check` for Windows works from the Mac.
3. Write our own components. Do not adopt gpui-component; borrow from it (Apache-2.0).
4. Use `uniform_list` for files, `SharedString` for every cell, and one entity per independently changing pane.
5. Any element that sits on a `WindowControlArea::Drag` region and must be clickable needs `.occlude()`.
6. GPUI gives us file drops and copy-only drags. Explorer-grade move/copy/link, right-drag, cut/paste and drag images are ours to write.
7. Context menus and popovers cannot leave the window on Windows.

## 1. Versions and dependencies

### Which version

`main` still calls itself 0.3.0, but it is two weeks past the published 0.3.0 (2026-12-09) and the difference matters to us.
Read from both trees:

| Topic | 0.3.0 on crates.io | `main` at `c267f38` |
| --- | --- | --- |
| Idle CPU on Windows | A thread loops on `DwmFlush` and invalidates every window at every vsync, forever | `VsyncWorker` parks unless a window asked for a frame |
| Minimized or covered windows | Keep getting frames | Paused |
| Dragging files out to Explorer | Not available | `.external_drag_payload(..)` |
| Putting files on the clipboard | Read only | Read and write |
| Large `uniform_list` offsets | `f32` pixel rounding | Precise offsets |
| Row geometry from a `uniform_list` scroll handle | No | Yes |
| "Segoe UI Variable" by family name | Not found | Found |
| Window shown before its first frame | Yes, so it flashes | No |
| Blocking work | Shares the async pool | `spawn_blocking` pool, which never sleeps again: see "Frames and idling" |

`docs/src/reference/release-notes.md` lists the unreleased changes. Upgrade deliberately: pick a new commit, read the notes,
run the tests. When 0.4.0 is published with these changes, switch to it.

### Cargo.toml **[checked]**

```toml
[package]
name = "bex"
edition = "2024"
rust-version = "1.100"

[dependencies]
gpui = { git = "https://github.com/zed-industries/gpui", rev = "c267f389bcaee615f712d2dfcd9c6154471852d7", default-features = false, features = ["image"] }

[target.'cfg(windows)'.dependencies]
gpui_platform_windows = { git = "https://github.com/zed-industries/gpui", rev = "c267f389bcaee615f712d2dfcd9c6154471852d7", default-features = false, features = ["d3d11"] }
windows = { version = "0.62", features = ["UI_ViewManagement", "Win32_UI_Shell"] } # same version as GPUI's
raw-window-handle = { version = "0.6", features = ["std"] }

# Only so that agents can run the UI and its tests on the Mac.
[target.'cfg(target_os = "macos")'.dependencies]
gpui_platform = { git = "https://github.com/zed-industries/gpui", rev = "c267f389bcaee615f712d2dfcd9c6154471852d7", default-features = false, features = ["image", "font-kit", "runtime_shaders"] }

[dev-dependencies]
gpui = { git = "https://github.com/zed-industries/gpui", rev = "c267f389bcaee615f712d2dfcd9c6154471852d7", default-features = false, features = ["image", "test-support"] }

[target.'cfg(target_os = "macos")'.dev-dependencies]
gpui_platform = { git = "https://github.com/zed-industries/gpui", rev = "c267f389bcaee615f712d2dfcd9c6154471852d7", default-features = false, features = ["image", "font-kit", "runtime_shaders", "test-support"] }
```

- `runtime_shaders` compiles Metal shaders at startup, so the Mac build needs no Xcode Metal toolchain. **[ran]**
- `font-kit` is required on macOS or text has no glyphs. It does nothing on Windows.
- `gpui` declares `links = "gpui"`, so a dependency graph can hold only one copy. A crate that depends on crates.io `gpui` needs a
  `[patch.crates-io]` entry and must compile against `main`.
- None of the README's `[patch]` entries apply to us: they cover Linux, the web, and screen capture in 0.3.0.

### Starting the app without `gpui_platform` on Windows

`gpui_platform` always turns on GPUI's `windows-manifest` feature, whose build script needs a resource compiler. From the Mac it
fails with `NotAttempted("llvm-rc")`. Depending on `gpui_platform_windows` directly avoids it. **[checked]**

```rust
fn application() -> Application {
    #[cfg(windows)]
    {
        Application::with_platform(std::rc::Rc::new(
            gpui_platform_windows::WindowsPlatform::new(false).expect("start the Windows platform"),
        ))
    }
    #[cfg(not(windows))]
    { gpui_platform::application() }
}
```

The price is that Bex must embed its own manifest and icon, from a `build.rs` that runs only when the build host is Windows. We want
that anyway. Start from `crates/gpui_platform_windows/resources/gpui.manifest.xml` and keep everything in it:

- Common Controls v6. GPUI links `TaskDialogIndirect`, and the process does not start without it. **[inferred]** from the import
- `PerMonitorV2` DPI awareness, `SegmentHeap`, `asInvoker`, and the Windows 10/11 `supportedOS` GUID.
- Add `<longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>`. GPUI's has none.

The window icon is resource ID **1** (`1 ICON "bex.ico"`). `WindowOptions::icon` is for X11 only. **[read]**

### Building

| Where | Command | Needs |
| --- | --- | --- |
| Mac, type-check Windows code | `cargo +1.100.0 check --target aarch64-pc-windows-msvc` | Only `rustup target add`. No MSVC, `fxc` or `llvm-rc`. **[checked]** |
| Mac, run and test | `cargo +1.100.0 test` | Nothing else. **[ran]** |
| Windows, build | `cargo build` | MSVC C++ tools for the target architecture, and a Windows SDK |

- Rust 1.100.0 is the version GPUI pins, and it uses features of it. The `stable` alias on this Mac is older.
- On a Windows host GPUI runs the SDK's `fxc.exe` for debug **and** release builds (`crates/gpui_renderer_d3d11/build.rs`). GPUI's own docs
  say debug builds skip it; they are out of date. If it isn't found, set `GPUI_FXC_PATH`.
- A debug cross-build from another host writes placeholder shaders: good for `check`, useless to run. A release cross-build panics unless
  `GPUI_SHADERS_DIR` points at `.cso` files from a Windows build of the same commit.
- Crates that compile C (`ring`, `aws-lc-rs`, `zstd-sys`) may break the Mac cross-check. Not tested. Prefer pure Rust or Windows APIs, and
  check when adding one.

## 2. App and windows

`docs/research/gpui-samples/hello_window.rs` is the full version. The parts that matter:

```rust
application().with_quit_mode(QuitMode::LastWindowClosed).run(|cx: &mut App| {
    let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(480.), px(320.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Bex".into()),      // taskbar and Alt+Tab
                appears_transparent: true,      // removes the native caption, keeps frame, shadow, snapping
                ..Default::default()
            }),
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Shell::new(window, cx)),
    )
    .detach_and_log_err(cx);                    // open_window returns a Task
    cx.activate(true);
});
```

### Title bar

Draw the caption buttons yourself and mark each with an area:

```rust
div().id("maximize").role(Role::Button).aria_label("Maximize")
    .window_control_area(WindowControlArea::Max)   // Close, Max, Min, Drag
    .occlude()
    .w(px(46.)).h_full()
    .font_family("Segoe Fluent Icons").text_size(px(10.))
    .child("\u{E922}")   // restore E923, minimize E921, close E8BB
```

- **`.occlude()` is not optional.** GPUI returns the first area in paint order that contains the pointer (`window.rs`,
  `on_hit_test_window_control`), and a parent paints before its children. A button inside a drag region without `.occlude()` drags the window.
  Tabs, the address bar and search box need it too. `.block_mouse_except_scroll()` does not work for this. **[read]**
- The areas become `HTCLOSE`, `HTMAXBUTTON`, `HTMINBUTTON` and `HTCAPTION`. Windows does the minimizing, maximizing and closing, so do not
  also handle the click. Double-click to maximize and right-click for the system menu come free on the drag area. **[read]**
- `HTMAXBUTTON` is what triggers the Windows 11 snap flyout. **[inferred]** Confirm it in the VM.
- `:hover` styles work on these areas: GPUI turns non-client mouse messages into normal events.
- Read `window.is_maximized()` and `window.is_fullscreen()` during render. Do not cache them.

### Window options worth knowing

- `show: false` creates a hidden window. Windows are never shown before their first frame, so there is no white flash.
- `inactive_frame_interval` caps background windows at about 30 fps by default.
- `WindowKind::PopUp` is a topmost tool window: right for the Quick Look popup. `Floating` and `Dialog` are owned by the active window.
- `WindowKind::AnchoredPopup` returns an error on Windows.
- Save `window.window_bounds()` on close and pass it back to restore size and maximized state.

### Backdrop, theme, accent

| Want | Use |
| --- | --- |
| Mica | `WindowBackgroundAppearance::MicaBackdrop` (needs build 22621 or later) |
| Stronger tint for a tab strip | `MicaAltBackdrop` |
| Acrylic | `Blurred`. It uses an undocumented API; avoid it |

Leave the area that shows Mica unpainted. Any `.bg(..)` with alpha blends over it.

`window.appearance()` gives light or dark, and `cx.observe_window_appearance(window, ..)` tells you when it changes. There is no accent color
API. Read `UISettings::GetColorValue(UIColorType::Accent)` (`snippets.rs`, `win::accent_color`), and again on `ColorValuesChanged`.

The app must also apply the system's reduced-motion setting itself: read `SPI_GETCLIENTAREAANIMATION` and call `cx.set_reduce_motion(true)`. GPUI's
animations then respect it.

## 3. State and rendering

A window is a tree of **elements**, rebuilt on each draw from **entities**, which hold the state. There is no diffing: a draw runs `render`
for every view that isn't cached, lays it out and paints it.

```rust
struct Folder { path: PathBuf, names: Vec<SharedString>, load: Option<Task<()>> }
enum FolderEvent { Navigated(PathBuf) }
impl EventEmitter<FolderEvent> for Folder {}

// Mutate, then notify. Forgetting cx.notify() is the usual reason "nothing happens".
folder.update(cx, |folder, cx| { folder.names.clear(); cx.notify(); });

struct StatusBar { folder: Entity<Folder>, _subscriptions: [Subscription; 2] }
// In its constructor:
cx.observe(&folder, |_, _, cx| cx.notify());                       // any notify() on folder
cx.subscribe(&folder, |this, folder, event: &FolderEvent, cx| ..); // a typed event
```

- Keep every `Subscription`. Dropping it unsubscribes.
- `Entity<T>` is a strong reference. Children hold `WeakEntity<Parent>`, or you leak both.
- Never update an entity inside its own `update`: it panics. Use `cx.defer(..)` or an event.
- `Render` is for entities, which have state. `#[derive(IntoElement)]` with `RenderOnce` is for stateless pieces such as a button.
- `impl Global for Theme {}` with `cx.set_global(..)` and `cx.global::<Theme>()` suits the theme and settings. Nothing that changes often.
- `window.use_keyed_state(key, cx, |_, _| ..)` stores small state against an element, such as whether a section is open.

### Redrawing less

`notify` redraws the window, and by default every view in it. Make each pane its own entity and cache it:

```rust
status.clone().cached(StyleRefinement::default().w_full().h(px(28.)).flex_none())
```

A cached view that didn't notify is replayed from the previous frame, without calling its `render`. **[ran]** The test shows 0 renders cached
against 1 uncached when only the parent changes.

- The style must give it a definite size, because its children are not consulted.
- It re-renders when its bounds, text style or rem size change.
- **Caching is off while an accessibility client is connected.** Never measure performance while the VM test driver is reading the UIA tree.

Cache the navigation pane, toolbar, tab strip, preview and status bar. The file list notifies on every scroll, so caching it gains nothing.

### Frames and idling

A window asks for a frame only when something is dirty, an animation is running, or a callback is queued. After a draw there is one follow-up tick,
then nothing. **[ran]** On Windows the vsync thread then parks. **[read]**

What keeps an app awake: a repeating `with_animation`, a focused caret that blinks by timer, a GIF, or calling `request_animation_frame()`
unconditionally in `render`. Search for these first when idle CPU is above zero.

What kept Bex awake until 0.1.4, found on 25 December by counting thread by thread (`tools/vm/idle-threads.ps1`). **[ran]**

- **`BackgroundExecutor::spawn_blocking`.** One call, and a thread `blocking-N` wakes twice a second until the process ends;
  three of them after the first Storage tab. The pool is the crate `blocking` 1.7.0, whose `main_loop` lets an idle thread go
  only if there are more threads than the limit, which is never. The crate and GPUI are pinned, so Bex doesn't call it, and
  `clippy.toml` refuses it: use `bex_core::worker::Worker`, whose thread ends. GPUI itself calls it in
  `App::add_recent_document` on Windows, which Bex doesn't use either.
- **A timer that asks a job how far it is, for as long as there is a job.** A copy that asks "Replace or skip files", is paused
  or waits for another one doesn't move, perhaps overnight. The status bar was redrawn ten times a second meanwhile, dialog and
  all: 4 s of processor time in a minute, 7% of a core. Ask what the job does before arming the next timer, and let its change
  of state start the timer again (`Work::moves` in `crates/bex-browser/src/work.rs`).

## 4. Layout and styling

Elements use Tailwind-style names over CSS flexbox and grid: `.flex()`, `.flex_col()`, `.items_center()`, `.justify_between()`, `.gap_2()`,
`.grid().grid_cols(4)`, `.col_span(2)`, `.absolute()`, `.inset_0()`. The default is `block`, so call `.flex()` before anything flex-related.

- `px(8.)` is a logical pixel, `rems(1.)` follows `window.set_rem_size`, `relative(0.5)` is a fraction of the parent.
  `_2` suffixes are quarter-rems: `.p_2()` is 8 px. Use explicit `px` for Windows metrics.
- A flex child that scrolls or truncates needs `.min_w_0()` or `.min_h_0()`, exactly as in CSS.
- `.hover(|style| ..)`, `.active(..)`, `.focus_visible(..)` and `.group_hover("name", ..)` take a `StyleRefinement`, which has `.bg()` and so on
  but **not** `.when()`. Use a plain `if`. Each may be set once per element, or debug builds panic.
- `.active`, `.on_click`, `.tooltip`, `.role` and scrolling need `.id(..)`. Give repeated items an integer or `("row", ix)`. A `format!` allocates.
- Colors: `rgb(0x0067c0)`, `rgba(0x0067c026)`, `hsla(..)`, `.opacity(0.5)`.
- `linear_gradient(90., linear_color_stop(a, 0.), linear_color_stop(b, 1.))` takes exactly two stops. There are no radial gradients.
- `.shadow_sm()` to `.shadow_2xl()`, or `.shadow(vec![BoxShadow { .. }])`.

### Text

```rust
div().flex_1().min_w_0().whitespace_nowrap().text_ellipsis_middle().child(name)  // keeps the extension

const TABULAR: FontFeatureTag = FontFeatureTag::expect_valid(*b"tnum");
div().font_features(FontFeatures::new([(TABULAR, 1)])).child(size)               // digits line up
```

- Use `"Segoe UI Variable Text"` for body text and `"Segoe UI Variable Display"` for large titles. Windows splits the family by optical size,
  and naming the cut is the predictable choice. Windows 10 has neither. An unknown family resolves to whichever of GPUI's fixed list is installed, starting with Lilex and
  IBM Plex Sans, so pick the family at startup from `cx.text_system().all_font_names()` and use `"Segoe UI"` if it's missing.
- `prewarm_fonts(&[..])` on the background executor avoids a slow first frame. `add_fonts(vec![bytes.into()])` embeds a font.
- GPUI follows the system's ClearType settings.

### Icons and drawing

`svg().path("icons/x.svg").text_color(..)` paints a **one-color mask**. Color SVGs go through `img(..)`. Paths come from the `AssetSource`
passed to `Application::with_assets`. For Windows glyphs, use Segoe Fluent Icons by codepoint: it's native and needs no assets.

`canvas(prepaint, paint)` gives raw painting: `window.paint_quad`, `paint_path`, `paint_image`, `shape_line(..).paint(..)`. Use it for usage bars,
the treemap and the scrollbar. It beats hundreds of `div`s.

### Scrolling

`.id(..).overflow_y_scroll().track_scroll(&ScrollHandle)`. **GPUI has no scrollbar element**, and no smooth scrolling: the mouse wheel jumps by
whole notches. Copy the scrollbar from `file_list.rs`. It handles thumb drag and track clicks, and works with any `ScrollHandle`.

## 5. Big lists

Use `uniform_list`. It builds only visible rows, so the row count costs nothing. **[ran]**

```rust
uniform_list("files", self.rows.len(), cx.processor(Self::render_rows))
    .track_scroll(&self.scroll).flex_1().min_h_0()

// `+ use<>` is required in edition 2024, or `cx.processor` fails with "implementation of `Fn` is not general enough".
fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>)
    -> Vec<impl IntoElement + use<>>
```

Measured with `frame_cost` (in `file_list_tests.rs`): a release build on this Mac, 1100x1000 window, about 30 rows of 4 columns. Each number is the median CPU
time to build, lay out and paint one frame, without the GPU: **[ran]**

| Rows | Same rows | Scrolling 97 px a frame | Jumping 5,000 px a frame |
| --- | --- | --- | --- |
| 1,000 | 0.23 ms | 0.32 ms | 0.98 ms |
| 100,000 | 0.23 ms | 0.32 ms | 1.00 ms |
| 500,000 | 0.23 ms | 0.32 ms | 1.05 ms |
| Allocations per frame, any row count | 727 | 895 | 2,400 |

Jumps cost more because every row's text is shaped for the first time. Other agents were using all cores, so the slowest frames (up to 69 ms) say nothing. A debug
build is more than 10 times slower. Windows shapes text with DirectWrite and will differ: rerun it there.

Rules:

- Format sizes and dates once, when the folder loads, into `SharedString`. Cloning one is a refcount bump.
- GPUI calls the row builder an extra time per frame with a one-row range to measure the height. Keep it cheap and free of side effects.
- All rows have the first row's height. For mixed heights use `list` with `ListState`, which is slower and measures as it goes.
- `scroll.scroll_to_item(ix, ScrollStrategy::Nearest)` for the keyboard, `Center` for "reveal". It applies at the next layout.
- `scroll.0.borrow().base_handle` has `offset()` (negative as you scroll down), `max_offset()`, `bounds()` and `set_offset()`.
- A sticky header is a sibling above the list. For horizontal scrolling, share one x offset between the header and the rows.
- Keep selection as a bitmap by row, and re-map it by file identity after a sort.
- Do not sort or filter in `render`. Do it in the background and swap the result in.

`crates/gpui/examples/data_table.rs` and `tree.rs` are demos to read, not to copy.

## 6. Input

### Keys

```rust
actions!(file_list, [SelectAll, Open]);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = file_list, no_json)]     // no_json: no serde or schemars needed
struct Move(To, Selecting);

cx.bind_keys([KeyBinding::new("ctrl-a", SelectAll, Some("FileList"))]);

div().key_context("FileList").track_focus(&self.focus_handle).on_action(cx.listener(Self::on_move))
```

- An action goes to the focused element, then up through its ancestors. If nothing is focused, only the root of the tree gets it, and shortcuts seem
  dead. Focus something when a window opens, and restore focus when a menu closes.
- The deepest matching context wins. That is how `delete` edits text in the rename box and deletes files in the list. Predicates support
  `"FileList && !renaming"` and `"Pane > List"`.
- `KeyBinding::new` takes a literal. Build dynamic ones with `KeyBinding::load`.
- Type-ahead goes in `.on_key_down`, using `event.keystroke.key_char`. Bound keys never reach it. `file_list.rs` cycles on repeated letters, like Explorer.
- `.tab_index(0)`, `.tab_stop(true)` and `window.focus_next(cx)` do Tab order. You bind Tab yourself.
- `window.last_input_was_keyboard()` decides whether to draw a focus rectangle.
- `cx.set_menus` compiles on Windows and does nothing. **[read]**

### Mouse

- `.on_mouse_down(MouseButton::Left, ..)` for selection, so it responds on press. `.on_click` fires on release, and also for Enter, Space and UIA
  Invoke. `event.click_count() == 2` is a double-click.
- Back and forward buttons are `MouseButton::Navigate(NavigationDirection::Back)`.
- Hover styles are suppressed after keyboard input until the mouse moves. That is intended.
- For marquee selection, start on mouse down in empty space and follow with `window.on_mouse_event` inside a `canvas`, as the scrollbar does.
  Window-level listeners keep getting moves outside the element.

### Dragging files

Within Bex: `.on_drag(value, |value, _, _, cx| cx.new(..))`, `.drag_over::<T>(..)`, `.on_drop::<T>(..)`. Files from other apps arrive as
`ExternalPaths`. To let a drag continue into Explorer, add this **after** `.on_drag`:

```rust
.external_drag_payload(|files: &DraggedFiles, _, _| {
    Some(ExternalDragPayload::Files(FileDragPaths::new(files.0.iter().cloned())))   // (path, is_directory)
})
```

What the built-in version lacks **[read]**:

| Direction | Limits |
| --- | --- |
| In | Real files only. Always reports "copy", ignores Ctrl, Shift and Alt, and does not negotiate |
| Out | Copy only: no move or link. No drag image. No virtual files, so no dragging from S3 or from inside a zip |

Bex needs its own OLE layer: `DoDragDrop` with an `IDataObject` from the shell, and an `IDropTarget` that replaces GPUI's (`RevokeDragDrop`, then `RegisterDragDrop`)
and feeds it through `window.dispatch_event(PlatformInput::FileDrop(..), cx)`. Start native drags from a posted task, never inside an `update`: `DoDragDrop` runs
its own message loop.

### Clipboard

`cx.read_clipboard(ClipboardKind::Standard)` returns entries of `String`, `Image` or `ExternalPaths`. Paths can be written too. GPUI knows nothing of
`Preferred DropEffect`, so it can't tell cut from copy. Use the shell's data object for file cut, copy and paste, and GPUI's clipboard for text.

### Text input

There is no text field. `crates/gpui/examples/input.rs` has the skeleton: `EntityInputHandler`, `window.handle_input(..)` in `paint`, and `ShapedLine` for
caret positions. The platform side, including IME composition and candidate placement, works on Windows. **[read]**

Rename, the address bar and search need more than the example. Add: horizontal scrolling to the caret, Ctrl+arrows and Ctrl+Backspace by word, double-click
to select a word, triple-click for all, Shift+Home/End, undo, caret blink that stops when unfocused, a context menu, and `Role::TextInput` with its value.
Rename must select the name without the extension. Expect 500 to 700 lines in one module that every field shares.

Two rules that are easy to miss: offsets in the handler are **UTF-16** while Rust strings are UTF-8, and you must call
`window.notify_text_input_changed(&focus)` after your own edits.

## 7. Overlays

```rust
deferred(
    anchored().position(pointer).anchor(Anchor::TopLeft).snap_to_window_with_margin(px(8.))
        .child(menu.occlude().on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))),
)
.with_priority(1)
```

`deferred` paints above everything else, `anchored` keeps the menu inside the window, `.occlude()` stops clicks and hovers falling through. A submenu is a
nested `deferred` with a higher priority and `.attach(row_bounds, Anchor::TopRight)`. `snippets.rs` has the whole pattern with focus restoration, and
the outside press is tested. **[ran]**

- Give the menu its own entity, focus handle and key context. Implement arrows, Enter, Escape and Left/Right yourself.
- A press outside dismisses the menu and still reaches what's below it. To swallow it, put an occluding full-window layer behind the menu.
- **Menus are clipped to the window.** In a small window the file context menu won't fit. Options are a scrolling menu or a native one: `TrackPopupMenuEx` on the
  HWND also hosts shell extensions (`IContextMenu`). Use the native one for "Show more options".
- `.tooltip(|window, cx| view.into())` with `.tooltip_show_delay(..)`.
- `window.prompt(..)` is a native task dialog.

## 8. Animation

GPUI has no CSS-like transitions. Hover styles switch instantly, which is what Windows 11 does for list rows.

```rust
// Enter once. Reruns only if the element disappears and comes back.
menu.with_animation("menu-enter",
    Animation::new(Duration::from_millis(120)).with_easing(cubic_bezier(0.1, 0.9, 0.2, 1.)),
    |menu, progress| menu.opacity(progress).mt(px(4. * (1. - progress))))

// Interruptible: reversing halfway continues from the current value and speed.
sidebar.with_spring("sidebar",
    SpringAnimation::new(SpringConfig::new(900., 60., 1.)).to(px(if open { 240. } else { 0. })),
    |el, width: Pixels| el.w(width.max(px(0.))))
```

- There is no `cubic-bezier`. `snippets.rs` has one, tested against CSS values. **[ran]**
- Each frame of either kind re-renders the **view that contains it**. Put animated things in their own small entity.
- There is no exit animation. Keep the element for its duration, then remove it.
- For spinners use `svg().with_timed_transformation(TimedTransformation::rotation(..))`. It moves the image without rendering any view.
- Animate opacity and offset. Animating width re-lays out the subtree.
- Never animate navigation, selection or keyboard-driven actions. Keep the rest at 100 to 160 ms.

## 9. Images

```rust
let frame = ImageFrame::from_bgra(width, height, pixels, Duration::ZERO)?;   // straight alpha, tightly packed, not copied
let image = Arc::new(RenderImage::from_frames([frame]));
img(image).size_full().object_fit(ObjectFit::ScaleDown)
```

**For previews and thumbnails, always decode ourselves and use `RenderImage`.** `img(path)` is convenient, but:

- It decodes at full size. A 48-megapixel photo is 192 MB for a 600-pixel pane.
- The decoded image stays in an app-wide cache **forever**, until you call `remove_asset`. `RetainAllImageCache` also never evicts, although its doc comment says LRU.
- Its decoder is the `image` crate. WIC is faster, reads HEIC and RAW where codecs are installed, and scales while decoding.

Memory exists twice: pixels in the `Arc`, and a texture per window. Dropping the `Arc` frees the pixels, and the texture goes at the next draw. Unused textures are kept
up to 64 MB. Call `cx.drop_image(old, Some(window))` when a preview changes. Premultiplied pixels (WIC `PBGRA`, PDF renderers) go through
`BgraImage::from_premultiplied_bgra`.

GIFs animate if the element has an `.id(..)`, and redraw their view for as long as they're visible.

## 10. Async and threads

| Work | Use |
| --- | --- |
| Awaiting and updating entities | `cx.spawn(async move \|this, cx\| ..)`: main thread, weak `this` |
| The same, with a window | `cx.spawn_in(window, ..)` |
| CPU work that yields | `cx.background_spawn(async move { .. })` |
| Blocking calls: directory listings, network shares, archives | `bex_core::worker::Worker`. Not `spawn_blocking`, whose threads never end: see "Frames and idling" |
| A thread with COM state | `cx.background_executor().dedicated().name("bex-shell").spawn(..)` |

- **Dropping a `Task` cancels it** at its next await. Store it in the entity so that navigating away cancels the old load, or `.detach()` it.
- Blocking code can't be cancelled that way. Give it a channel or an `AtomicBool` to check. A dead network share can block for a minute, so it must not
  hold a slot in the async pool.
- Batch results. One `notify` per file is slow; one per 1,000 files or per frame is not. `snippets.rs` streams a directory this way. **[ran]**
- `cx.background_executor().timer(duration).await` for delays. Never `std::thread::sleep` on the main thread.
- **There is no Tokio.** Futures that need its reactor (the AWS SDK, `reqwest`) panic on GPUI's executors. Run one Tokio runtime with a couple of worker threads, created
  on first S3 use, and `await` its `JoinHandle` from `cx.spawn`. Awaiting a handle works anywhere. Dropping it does not cancel; call `abort()`.
- `cx.http_client()` is a stub that fails unless you install an implementation. Only `img(url)` uses it. Skip it.

## 11. Native Windows interop

`snippets.rs`, module `win`, has HWND access, the accent color and a message hook. **[checked]**

- `HasWindowHandle::window_handle(window)`. Write it fully qualified: `Window` has its own `window_handle()` that returns something else.
- GPUI has no message hook. `SetWindowSubclass` from the window's thread works for messages it ignores, such as `WM_DEVICECHANGE` or shell notifications.
  For messages it handles, forward them.
- GPUI borrows the app while it runs your code. A native modal loop (`DoDragDrop`, `TrackPopupMenuEx`, a file dialog) entered inside an `update` leads to re-entrancy panics.
  Start it from a spawned task.
- `crates/gpui/examples/native_view.rs` is **macOS only**. `NativeView::new` fails on Windows.
- For WebView2, terminals and Office preview handlers, create a child HWND and move it yourself from a `canvas` prepaint, multiplying bounds by `window.scale_factor()`.
  GPUI composes below child windows, so the child covers GPUI content, and our menus can't appear over it. **[inferred]** Hide the child while a menu overlaps, or avoid
  child windows: render PDFs to `RenderImage`, and use WebView2's composition hosting.
- DPI changes are handled. Anything you sized in device pixels must be recreated when `scale_factor()` changes.

Already in GPUI: `cx.prompt_for_paths`, `cx.reveal_path`, `cx.open_with_system`, jump lists, notifications, credentials.

## 12. Accessibility, and how tests find things

GPUI publishes a UI Automation tree. An element is in it only if it has **both** `.id(..)` and `.role(..)`.

```rust
div().id("up").role(Role::Button).aria_label("Up").accessibility_id("toolbar.up")
```

| GPUI | UI Automation |
| --- | --- |
| `Role::Button`, `ListItem`, `TreeItem`, `MenuItem`, `TextInput`, `Tab` | Control type |
| `Role::Row`, `Cell`, `ColumnHeader` | `DataItem`, not header types |
| `.aria_label("Up")` | Name |
| `.accessibility_id("toolbar.up")` | AutomationId |
| `.on_click(..)` | Invoke |
| `.aria_selected(true)`, `.aria_expanded(..)`, `.aria_toggled(..)` | Selection, expand and toggle states |

- Plain string children are not exposed. Label the control, or use `text!("..")` for text that must be readable.
- `uniform_list` can't take a role. Put `Role::List` on its focused wrapper and `.aria_active_descendant()` on the current row. Only visible rows exist in the tree, so set
  `.aria_position_in_set(ix + 1)` and `.aria_size_of_set(count)`.
- Every control in Bex gets a role, a label and, where a test needs it, a stable `accessibility_id`. The VM driver depends on it.
- `window.debug_a11y_tree_json()` prints the tree in a test. **[ran]**

## 13. Testing

```rust
#[gpui::test]
fn arrows_select(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (list, mut cx) = cx.add_window_view(|window, cx| { .. });
    cx.simulate_keystrokes("down shift-down");
    cx.simulate_click(point(px(50.), px(100.)), Modifiers::control());
    cx.run_until_parked_with_frame();
}
```

Real layout, focus, key dispatch and hit testing, no window, about 50 ms a test. **[ran]** This is where most of Bex's behavior should be tested.

- Nothing draws until you ask: `run_until_parked_with_frame()` before reading layout or scroll position.
- The default test text system has fake metrics. For real text and pixels, build the context with `gpui_platform::current_text_system()` and `current_headless_renderer`,
  then `cx.capture_screenshot(window)`. It uses Metal offscreen and works from an agent's shell. **[ran]** Segoe glyphs show as boxes on the Mac.
- Real threads need `cx.executor().allow_parking()`.
- Set `GPUI_LEAK_DETECTION=1` when building to find leaked entities.
- `crates/gpui_visual_tests` is GPUI's own rendering catalog. We don't need it.
- Mac tests can't cover Mica, caption buttons, DirectWrite, IME, OLE or UIA. Those need the VM.

## 14. gpui-component: borrow, don't adopt

[gpui-component](https://github.com/longbridge/gpui-kit) 1.1.0 (2026-12-21, Apache-2.0) is alive, large and well made. It sits on `gpui-base`, an unstyled layer with
text input, virtual lists, scrollbars, menus and resizable panels. Reasons not to depend on it:

| | |
| --- | --- |
| Version | Pins `gpui = "=0.3.0"`, the release with the vsync loop. Patched onto `main`, `gpui-base` fails with 9 errors, and `gpui-component` was never reached. **[checked]** The fixes look small, but we would carry them at every GPUI update. It does build on crates.io 0.3.0 |
| Size | 345,000 lines of Rust in the two crates, and about 100 more packages than GPUI alone: an HTML parser, a Markdown parser, LSP types, localization. A release build with one text field is 22.4 MB, against 10.8 MB for GPUI alone (macOS, not stripped). **[ran]** |
| Look | shadcn styling. Every control would be restyled to look like Windows 11 |
| Fit | Its text input is part of a 46,000-line code editor. We need three single-line fields |

Its effect on cold start is not measured.

Read these before writing our own version, and keep the license notice on anything copied:

- `crates/base/src/input/base/` for IME, undo and caret behavior
- `crates/component/src/native_menu/` for Win32 popup menus from GPUI
- `crates/component/src/title_bar.rs` for how presses on caption buttons can be lost
- `crates/webview/` for positioning WebView2 (through `wry`)

No other maintained crate provides a text field on its own. **If our field isn't solid after a few days**, port `gpui-base`'s input rather than adopting the kit.

## 15. Windows rendering notes

All **[read]** in `crates/gpui_renderer_d3d11` and `crates/gpui_platform_windows`.

- Needs Direct3D feature level 10.1 or higher, with structured buffers. It tries each adapter in turn. The software renderer (WARP) is only used if Windows lists it as an
  adapter. VMs and RDP sessions may end up on it **[inferred]**, so performance there says little about real hardware.
- Presents through DirectComposition with no sync interval; the vsync worker paces frames. `GPUI_DISABLE_DIRECT_COMPOSITION=1` turns composition off, which helps when
  a remote session shows a black window. Mica needs it on.
- A lost device (driver update, GPU switch, RDP) is recovered up to five times, then the app panics. Save state continuously, not on exit.
- A long task on the main thread freezes input, painting and window dragging together. There is no compositor to hide it. Keep updates under 4 ms.
- `window.debug_frame_overlay_mode`, and `frame_duration_snapshot` with the `profiler` feature, measure frames in a real build.

## What GPUI does not give us

Bex has to build or bind:

1. A text field
2. A scrollbar, and smooth wheel scrolling if we want it
3. Menus: keyboard navigation, submenus, and anything that leaves the window
4. File drag and drop with move, link, right-drag, drag images and virtual files
5. File cut, copy and paste with the drop effect
6. Accent color, reduced motion, and shell change notifications
7. Hosting WebView2, preview handlers, or any child window
8. A Tokio runtime for S3
9. Image decoding that scales, and a cache that evicts
10. Easing curves, hover transitions and exit animations
11. Column resizing and reordering, split panes, tabs, trees, dialogs

## Mistakes that cost an hour

- `cx.notify()` missing after a change.
- A `Task` or `Subscription` dropped at the end of the function that made it.
- A clickable thing in the title bar without `.occlude()`.
- `.min_h_0()` missing on a `uniform_list` in a flex column, so it doesn't shrink to its pane.
- `.when(..)` inside `.hover(..)`.
- Formatting strings in the row builder.
- Benchmarking while a UIA client is attached, or in a debug build.
- `gpui` from crates.io sneaking in through another crate. Check with `cargo tree -d`.
