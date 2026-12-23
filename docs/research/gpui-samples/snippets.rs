//! Compile-checked snippets for docs/research/gpui.md. Not an app.
#![allow(dead_code)]

use std::{path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    Anchor, Animation, AnimationExt as _, AnyElement, App, Bounds, ClipboardEntry, ClipboardItem,
    ClipboardKind, Context, Entity, EventEmitter, ExternalDragPayload, ExternalPaths,
    FileDragPaths, FocusHandle, Global, ImageFrame, ObjectFit, Pixels, Point, RenderImage,
    SharedString, SpringAnimation, SpringConfig, StyleRefinement, StyledImage as _, Subscription,
    Task, TaskExt as _, WeakEntity, Window, anchored, canvas, deferred, div, fill, img,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, rgba, size,
};

// ---- state ----------------------------------------------------------------------------------

struct Theme {
    accent: gpui::Hsla,
}
impl Global for Theme {}

struct Folder {
    path: PathBuf,
    names: Vec<SharedString>,
    load: Option<Task<()>>,
}
enum FolderEvent {
    Navigated(PathBuf),
}
impl EventEmitter<FolderEvent> for Folder {}

impl Folder {
    /// Replacing `self.load` drops the previous task, which cancels it at its next await.
    fn navigate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path.clone();
        self.names.clear();
        cx.emit(FolderEvent::Navigated(path.clone()));
        cx.notify();

        let (sender, mut batches) = futures::channel::mpsc::channel::<Vec<SharedString>>(4);
        // The producer blocks in the OS, so it belongs on the blocking pool. It stops when the
        // receiver goes away with the task below.
        cx.background_executor()
            .spawn_blocking(move || list_in_batches(path, sender))
            .detach();
        self.load = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(batch) = batches.next().await {
                let updated = this.update(cx, |this, cx| {
                    this.names.extend(batch);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        }));
    }
}

fn list_in_batches(path: PathBuf, mut sender: futures::channel::mpsc::Sender<Vec<SharedString>>) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    let mut batch = Vec::with_capacity(1024);
    for entry in entries.flatten() {
        batch.push(SharedString::from(
            entry.file_name().to_string_lossy().into_owned(),
        ));
        if batch.len() == 1024
            && futures::executor::block_on(futures::SinkExt::send(
                &mut sender,
                std::mem::take(&mut batch),
            ))
            .is_err()
        {
            return;
        }
    }
    let _ = futures::executor::block_on(futures::SinkExt::send(&mut sender, batch));
}

struct StatusBar {
    folder: Entity<Folder>,
    _subscriptions: [Subscription; 2],
}
impl StatusBar {
    fn new(folder: Entity<Folder>, cx: &mut Context<Self>) -> Self {
        Self {
            _subscriptions: [
                cx.observe(&folder, |_, _, cx| cx.notify()),
                cx.subscribe(&folder, |_, _, event, _| match event {
                    FolderEvent::Navigated(path) => println!("{}", path.display()),
                }),
            ],
            folder,
        }
    }
}
impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().child(format!("{} items", self.folder.read(cx).names.len()))
    }
}

/// Siblings that did not notify are replayed from the previous frame.
fn cached_panes(status: &Entity<StatusBar>) -> impl IntoElement {
    div().flex().flex_col().size_full().child(
        status
            .clone()
            .cached(StyleRefinement::default().w_full().h(px(28.)).flex_none()),
    )
}

/// Coalesces a burst of events into one update.
fn debounce(this: &mut Option<Task<()>>, cx: &mut Context<Folder>) {
    *this = Some(cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(80))
            .await;
        this.update(cx, |_, cx| cx.notify()).ok();
    }));
}

/// A long-lived named thread, for APIs with thread affinity such as COM apartments.
fn shell_thread(cx: &App) -> Task<()> {
    cx.background_executor()
        .dedicated()
        .name("bex-shell")
        .spawn(|_| async move { /* CoInitializeEx, then loop over a channel */ })
}

// ---- motion ---------------------------------------------------------------------------------

/// CSS `cubic-bezier(x1, y1, x2, y2)`. GPUI has no equivalent.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> impl Fn(f32) -> f32 {
    let axis = |a: f32, b: f32, t: f32| {
        ((1. - 3. * b + 3. * a) * t + (3. * b - 6. * a)) * t * t + 3. * a * t
    };
    move |x| {
        if x <= 0. || x >= 1. {
            return x.clamp(0., 1.);
        }
        let (mut low, mut high) = (0f32, 1f32);
        for _ in 0..16 {
            let middle = (low + high) / 2.;
            if axis(x1, x2, middle) < x {
                low = middle
            } else {
                high = middle
            }
        }
        axis(y1, y2, (low + high) / 2.)
    }
}

/// Enter animation: fade and rise 4 px over 120 ms.
fn menu_enter(menu: gpui::Div) -> impl IntoElement {
    menu.with_animation(
        "menu-enter",
        Animation::new(Duration::from_millis(120)).with_easing(cubic_bezier(0.1, 0.9, 0.2, 1.)),
        |menu, progress| menu.opacity(progress).mt(px(4. * (1. - progress))),
    )
}

/// Interruptible: reversing halfway starts from the current value and velocity.
fn sidebar(open: bool) -> impl IntoElement {
    div().h_full().overflow_hidden().with_spring(
        "sidebar",
        SpringAnimation::new(SpringConfig::new(900., 60., 1.)).to(px(if open { 240. } else { 0. })),
        |el, width: Pixels| el.w(width.max(px(0.))),
    )
}

// ---- overlays -------------------------------------------------------------------------------

struct ContextMenu {
    focus: FocusHandle,
    position: Point<Pixels>,
}
impl EventEmitter<gpui::DismissEvent> for ContextMenu {}
impl Render for ContextMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        deferred(
            anchored()
                .position(self.position)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("context-menu")
                        .role(gpui::Role::Menu)
                        .track_focus(&self.focus)
                        .key_context("Menu")
                        .occlude()
                        .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(gpui::DismissEvent)))
                        .min_w(px(200.))
                        .p(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgba(0x0000001a))
                        .bg(rgb(0xf9f9f9))
                        .shadow_lg()
                        .child(
                            div()
                                .id("open")
                                .role(gpui::Role::MenuItem)
                                .aria_label("Open")
                                .h(px(32.))
                                .px_3()
                                .flex()
                                .items_center()
                                .rounded(px(4.))
                                .hover(|style| style.bg(rgba(0x0000000a)))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(gpui::DismissEvent)))
                                .child("Open"),
                        ),
                ),
        )
        .with_priority(1)
    }
}

struct Host {
    menu: Option<(Entity<ContextMenu>, Subscription)>,
}
impl Host {
    fn open_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let previous_focus = window.focused(cx);
        let menu = cx.new(|cx| ContextMenu {
            focus: cx.focus_handle(),
            position,
        });
        window.focus(&menu.read(cx).focus.clone(), cx);
        let dismissed = cx.subscribe_in(
            &menu,
            window,
            move |this, _, _: &gpui::DismissEvent, window, cx| {
                this.menu = None;
                if let Some(focus) = &previous_focus {
                    window.focus(focus, cx);
                }
                cx.notify();
            },
        );
        self.menu = Some((menu, dismissed));
        cx.notify();
    }
}

// ---- images ---------------------------------------------------------------------------------

/// Wraps straight-alpha BGRA pixels without copying them.
fn image_from_bgra(width: u32, height: u32, pixels: Vec<u8>) -> anyhow::Result<Arc<RenderImage>> {
    let frame = ImageFrame::from_bgra(width, height, pixels, Duration::ZERO)?;
    Ok(Arc::new(RenderImage::from_frames([frame])))
}

struct Preview {
    image: Option<Arc<RenderImage>>,
}
impl Preview {
    /// Free the previous texture now rather than when 64 MB of idle textures pile up.
    fn show(&mut self, image: Arc<RenderImage>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.image.replace(image) {
            cx.drop_image(old, Some(window));
        }
        cx.notify();
    }
}
impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(
            self.image
                .clone()
                .map(|image| img(image).size_full().object_fit(ObjectFit::ScaleDown)),
        )
    }
}

// ---- drag, drop and clipboard ---------------------------------------------------------------

#[derive(Clone)]
struct DraggedFiles(Rc<[(PathBuf, bool)]>);
struct DragBadge(usize);
impl Render for DragBadge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .rounded_md()
            .bg(rgb(0x0067c0))
            .child(format!("{} items", self.0))
    }
}

fn draggable_row(files: DraggedFiles) -> impl IntoElement {
    div()
        .id("row")
        .on_drag(files, |files, _, _, cx| {
            let count = files.0.len();
            cx.new(|_| DragBadge(count))
        })
        // After `on_drag`. Runs once, when the pointer leaves the window.
        .external_drag_payload(|files: &DraggedFiles, _, _| {
            Some(ExternalDragPayload::Files(FileDragPaths::new(
                files.0.iter().cloned(),
            )))
        })
}

fn drop_target() -> impl IntoElement {
    div()
        .id("folder")
        .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgba(0x0067c026)))
        .drag_over::<DraggedFiles>(|style, _, _, _| style.bg(rgba(0x0067c026)))
        .on_drop(|paths: &ExternalPaths, window, _| {
            let copy = window.modifiers().control;
            println!("{} from another app, copy: {copy}", paths.paths().len());
        })
        .on_drop(|files: &DraggedFiles, _, _| println!("{} from Bex", files.0.len()))
}

fn paste_files(cx: &App) -> Vec<PathBuf> {
    cx.read_clipboard(ClipboardKind::Standard)
        .iter()
        .flat_map(|item| item.entries())
        .filter_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn copy_text(path: &str, cx: &mut App) {
    cx.write_clipboard(
        ClipboardKind::Standard,
        ClipboardItem::new_string(path.to_owned()),
    );
}

// ---- painting -------------------------------------------------------------------------------

fn usage_bar(used: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(fill(bounds, rgba(0x0000001a)).corner_radii(px(2.)));
            let used = Bounds::new(
                bounds.origin,
                size(bounds.size.width * used, bounds.size.height),
            );
            let gradient = linear_gradient(
                90.,
                linear_color_stop(rgb(0x0067c0), 0.),
                linear_color_stop(rgb(0x4cc2ff), 1.),
            );
            window.paint_quad(fill(used, gradient).corner_radii(px(2.)));
        },
    )
    .h(px(4.))
    .w_full()
}

fn grid_and_shadow() -> AnyElement {
    div()
        .grid()
        .grid_cols(4)
        .gap_2()
        .child(div().col_span(2).rounded(px(8.)).shadow_md())
        .into_any_element()
}

// ---- text, icons, tooltips -------------------------------------------------------------------

/// Digits of one width, so sizes and dates line up.
const TABULAR: gpui::FontFeatureTag = gpui::FontFeatureTag::expect_valid(*b"tnum");

/// File names are shortened in the middle, which keeps the extension visible.
fn name_and_size(name: SharedString, bytes: SharedString) -> impl IntoElement {
    div()
        .flex()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .child(name),
        )
        .child(
            div()
                .font_features(gpui::FontFeatures::new([(TABULAR, 1)]))
                .child(bytes),
        )
}

struct Assets;
impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(match path {
            "icons/folder.svg" => Some(std::borrow::Cow::Borrowed(b"<svg/>")),
            _ => None,
        })
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

struct Tip(SharedString);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(4.))
            .bg(rgb(0xf9f9f9))
            .shadow_md()
            .child(self.0.clone())
    }
}

/// An `svg()` is a one-color mask: it paints in the text color. Use `img()` for color SVGs.
fn icon_button() -> impl IntoElement {
    div()
        .id("up")
        .role(gpui::Role::Button)
        .aria_label("Up")
        .accessibility_id("toolbar.up")
        .size(px(32.))
        .child(
            gpui::svg()
                .path("icons/folder.svg")
                .size(px(16.))
                .text_color(rgb(0x1a1a1a)),
        )
        .tooltip(|_, cx| cx.new(|_| Tip("Up (Alt+Up)".into())).into())
        .tooltip_show_delay(Duration::from_millis(500))
        .focus_visible(|style| style.border_2())
        .on_mouse_down(
            gpui::MouseButton::Navigate(gpui::NavigationDirection::Back),
            |_, _, _| {},
        )
}

/// A spinner that repaints without rebuilding any element.
fn spinner() -> impl IntoElement {
    gpui::svg()
        .path("icons/spinner.svg")
        .size(px(16.))
        .with_timed_transformation(
            gpui::TimedTransformation::rotation(Duration::from_secs(1), Default::default())
                .with_max_fps(30.),
        )
}

// ---- Windows --------------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::{
        UI::ViewManagement::{UIColorType, UISettings},
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, WPARAM},
            UI::Shell::{DefSubclassProc, SetWindowSubclass},
        },
    };

    pub fn hwnd(window: &Window) -> anyhow::Result<HWND> {
        // Fully qualified: `Window` has an inherent `window_handle()` that returns GPUI's own.
        // `HandleError` implements `Error` only with raw-window-handle's `std` feature.
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|error| anyhow::anyhow!("get the HWND: {error}"))?;
        match handle.as_raw() {
            RawWindowHandle::Win32(handle) => Ok(HWND(handle.hwnd.get() as *mut _)),
            _ => anyhow::bail!("not a Win32 window"),
        }
    }

    pub fn accent_color() -> windows::core::Result<gpui::Rgba> {
        let color = UISettings::new()?.GetColorValue(UIColorType::Accent)?;
        Ok(rgb(u32::from_be_bytes([0, color.R, color.G, color.B])))
    }

    /// GPUI has no message hook, but its window procedure can be subclassed from its own thread.
    pub fn hook_messages(window: &Window) -> anyhow::Result<()> {
        let hwnd = hwnd(window)?;
        // SAFETY: `hwnd` is a live window of this thread, and `procedure` only forwards.
        anyhow::ensure!(
            unsafe { SetWindowSubclass(hwnd, Some(procedure), 1, 0) }.as_bool(),
            "subclass the window"
        );
        Ok(())
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        // SAFETY: Forwards the arguments this procedure was called with.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }
}

fn weak_use(this: WeakEntity<Folder>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let names = cx
            .background_spawn(async { std::fs::read_to_string("names.txt") })
            .await?;
        this.update(cx, |this, cx| {
            this.names.push(names.into());
            cx.notify();
        })?;
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
    let _ = point(px(0.), px(0.));
}

fn main() {
    let ease = cubic_bezier(0.1, 0.9, 0.2, 1.);
    println!("{:?}", [0., 0.1, 0.25, 0.5, 1.].map(ease));
}

#[cfg(test)]
#[path = "snippets_tests.rs"]
mod tests;
