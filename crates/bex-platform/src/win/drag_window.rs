//! A window for trying drag and drop, and cutting and copying, without the rest of Bex: `bex-cli drag`.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    fs,
    io::ErrorKind,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::Instant,
};

use bex_core::{error::Result, location::Location, path::LocalPath};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

use super::{clipboard::WindowsClipboard, drag_drop::WindowsDragDrop, error, ole::Ole};
use crate::{
    Clipboard, Drag, DragDrop, DragImage, DragItem, DragState, DropAnswer, DropEffects, DropEvent,
    FileIntent, FilesOnClipboard, Image, Owner, Registration, default_drop_effect,
};

/// What the window does.
#[derive(Clone, Debug)]
pub struct DragWindow {
    /// What is dragged out of the left half.
    pub files: Vec<DragItem>,
    /// Where files go that are dropped on the right half.
    pub into: LocalPath,
    /// What other programs may do with `files`.
    pub allowed: DropEffects,
    /// Drags with a picture of ours, not with Windows' own.
    pub picture: bool,
}

const WIDTH: i32 = 800;
const HEIGHT: i32 = 560;
const LOG_TOP: i32 = 200;

struct State {
    options: DragWindow,
    clipboard: Rc<WindowsClipboard>,
    log: Box<dyn Fn(&str)>,
    lines: Vec<String>,
    /// Where a button went down on the left half, and whether it was the right one.
    pressed: Option<(i32, i32, bool)>,
    /// Files that were dropped with the right button and wait for an answer.
    asking: Option<Vec<LocalPath>>,
    /// What other threads have to say, announced with `WM_DONE`.
    done: (Sender<String>, Receiver<String>),
}

type Shared = Rc<RefCell<State>>;

thread_local! {
    static STATE: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

impl DragWindow {
    /// Shows the window until it is closed. `log` gets a line for everything that happens.
    pub fn run(self, log: impl Fn(&str) + 'static) -> Result<()> {
        let _ole = Ole::start().map_err(error)?;
        let state = Rc::new(RefCell::new(State {
            options: self,
            clipboard: Rc::default(),
            log: Box::new(log),
            lines: Vec::new(),
            pressed: None,
            asking: None,
            done: channel(),
        }));
        STATE.set(Some(state.clone()));
        // SAFETY: a window of this thread with an ordinary message loop. Everything passed outlives its call.
        unsafe {
            let program = GetModuleHandleW(None).map_err(error)?.into();
            let class = w!("BexDragWindow");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: program,
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).map_err(error)?,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut c_void),
                ..Default::default()
            });
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Bex drag test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                40,
                40,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(program),
                None,
            )
            .map_err(error)?;
            let registrations = (accept(window, &state)?, follow_clipboard(window, &state)?);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            drop(registrations);
        }
        STATE.set(None);
        Ok(())
    }
}

impl State {
    fn say(&mut self, window: HWND, line: String) {
        (self.log)(&line);
        self.lines.push(line);
        // SAFETY: only asks for a repaint.
        let _ = unsafe { InvalidateRect(Some(window), None, true) };
    }
}

fn accept(window: HWND, state: &Shared) -> Result<Registration> {
    let state = state.clone();
    let (paths, allowed) = (
        RefCell::new(Vec::<LocalPath>::new()),
        Cell::new(DropEffects::empty()),
    );
    let last = RefCell::new(DropAnswer::NO);
    let target = window.0 as isize;
    WindowsDragDrop.accept_drops(
        Owner(target),
        Box::new(move |event| {
            let window = HWND(target as *mut c_void);
            let answer = |at: DragState| {
                let state = state.borrow();
                let into = &state.options.into;
                let paths = paths.borrow();
                if paths.is_empty() {
                    return DropAnswer::new(DropEffects::empty(), "Not a file", "");
                }
                if at.x < WIDTH / 2 {
                    return DropAnswer::new(DropEffects::empty(), "Can't move here", "");
                }
                let same = paths[0].root().is_same(&into.root());
                let effect = default_drop_effect(at, same, allowed.get());
                let text = match effect {
                    DropEffects::COPY => "Copy to %1",
                    DropEffects::MOVE => "Move to %1",
                    DropEffects::LINK => "Create link in %1",
                    _ => "Can't do that here",
                };
                DropAnswer::new(effect, text, into.name_or_root().display())
            };
            let now = match event {
                DropEvent::Enter {
                    paths: new,
                    allowed: may,
                    state: at,
                } => {
                    let line = format!("enter: {} files, may {may:?}, {at:?}", new.len());
                    state.borrow_mut().say(window, line);
                    paths.replace(new);
                    allowed.set(may);
                    answer(at)
                }
                DropEvent::Over(at) => answer(at),
                DropEvent::Leave => {
                    state.borrow_mut().say(window, "leave".into());
                    DropAnswer::NO
                }
                DropEvent::Drop(at) => {
                    let answer = answer(at);
                    let line = format!("drop: {:?}, {at:?}", answer.effect);
                    state.borrow_mut().say(window, line);
                    let paths = paths.take();
                    if at.right_button && !answer.effect.is_empty() {
                        state.borrow_mut().asking = Some(paths);
                        // SAFETY: only posts. The menu has to wait until the source has its answer.
                        let _ = unsafe { PostMessageW(Some(window), WM_ASK, WPARAM(0), LPARAM(0)) };
                        return DropAnswer::NO;
                    }
                    carry_out(window, &state, paths, answer.effect);
                    answer
                }
            };
            if *last.borrow() != now {
                let line = format!(
                    "answer: {:?} {:?}",
                    now.effect,
                    now.tag.as_ref().map(|t| &t.text)
                );
                state.borrow_mut().say(window, line);
                last.replace(now.clone());
            }
            now
        }),
    )
}

/// Says what is on the clipboard whenever that changes.
fn follow_clipboard(window: HWND, state: &Shared) -> Result<Registration> {
    let (done, window) = (state.borrow().done.0.clone(), window.0 as isize);
    let say = move |line: String| {
        let _ = done.send(line);
        // SAFETY: only posts, and a window that is gone by now is an error.
        let _ = unsafe {
            let window = HWND(window as *mut c_void);
            PostMessageW(Some(window), WM_DONE, WPARAM(0), LPARAM(0))
        };
    };
    // Another one than the window's, so that it asks as another part of Bex would.
    let clipboard = Arc::new(WindowsClipboard::default());
    let asks = clipboard.clone();
    clipboard.on_change(Arc::new(move || {
        let say = say.clone();
        asks.files(Box::new(move |files| {
            say(match files {
                Ok(Some(files)) => {
                    let first = files.paths[0].name_or_root().display().into_owned();
                    format!(
                        "clipboard: {:?} {} files, {first}",
                        files.intent,
                        files.paths.len()
                    )
                }
                Ok(None) => "clipboard: no files".into(),
                Err(e) => format!("clipboard: {e}"),
            });
        }));
    }))
}

/// Ctrl+C and Ctrl+X put the files on the clipboard, Esc takes them back.
fn key(window: HWND, state: &Shared, key: u16) {
    // SAFETY: only asks.
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let (clipboard, files) = {
        let state = state.borrow();
        (state.clipboard.clone(), state.options.files.clone())
    };
    let put = |intent| {
        let paths = files.into_iter().map(|file| file.path).collect();
        clipboard.set_files(
            Owner(window.0 as isize),
            &FilesOnClipboard { paths, intent },
        )
    };
    let start = Instant::now();
    let (what, result) = match key {
        0x43 if ctrl => ("copy", put(FileIntent::Copy)),
        0x58 if ctrl => ("cut", put(FileIntent::Cut)),
        _ if key == VK_ESCAPE.0 => ("take back", clipboard.take_back(Owner(window.0 as isize))),
        _ => return,
    };
    let line = match result {
        Ok(()) => format!("{what}: {:.2} ms", start.elapsed().as_secs_f64() * 1000.0),
        Err(e) => format!("{what}: {e}"),
    };
    state.borrow_mut().say(window, line);
}

/// Copies files or moves files and folders for real, on a worker as Bex would. Never replaces anything. Shortcuts are only
/// reported.
fn carry_out(window: HWND, state: &Shared, paths: Vec<LocalPath>, effect: DropEffects) {
    if effect.is_empty() {
        return;
    }
    let (into, done) = {
        let state = state.borrow();
        (state.options.into.clone(), state.done.0.clone())
    };
    let window = window.0 as isize;
    let work = move || {
        for path in paths {
            let Some(to) = path.file_name().and_then(|name| into.join(name)) else {
                continue;
            };
            let (from, to) = (path.to_path_buf(), to.to_path_buf());
            let result = match effect {
                _ if to.exists() => Err(ErrorKind::AlreadyExists.into()),
                DropEffects::COPY => fs::copy(&from, &to).map(|_| "copied"),
                DropEffects::MOVE => fs::rename(&from, &to).map(|()| "moved"),
                _ => Ok("would make a shortcut to"),
            };
            let _ = done.send(match result {
                Ok(what) => format!("{what} {path}"),
                Err(e) => format!("{effect:?} {path}: {e}"),
            });
        }
        // SAFETY: only posts, and a window that is gone by now is an error.
        let _ = unsafe {
            let window = HWND(window as *mut c_void);
            PostMessageW(Some(window), WM_DONE, WPARAM(0), LPARAM(0))
        };
    };
    let _ = thread::Builder::new()
        .name("bex-drag-test".into())
        .spawn(work);
}

/// Shows the small menu after a drop with the right button.
const WM_ASK: u32 = WM_APP;
/// Another thread has something to say.
const WM_DONE: u32 = WM_APP + 1;

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let Some(state) = STATE.with_borrow(Clone::clone) else {
        // SAFETY: passes on what came.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    let (x, y) = (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32);
    // SAFETY: all of it is about our own window, on its thread. Nothing keeps `state` borrowed while messages are
    // handled further down the stack.
    unsafe {
        match message {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN if x < WIDTH / 2 => {
                state.borrow_mut().pressed = Some((x, y, message == WM_RBUTTONDOWN));
                SetCapture(window);
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                state.borrow_mut().pressed = None;
                let _ = ReleaseCapture();
            }
            WM_MOUSEMOVE => {
                let pressed = state.borrow().pressed;
                if let Some((from_x, from_y, right_button)) = pressed
                    && ((x - from_x).abs() > 4 || (y - from_y).abs() > 4)
                {
                    state.borrow_mut().pressed = None;
                    start(window, &state, right_button);
                }
            }
            WM_KEYDOWN => key(window, &state, wparam.0 as u16),
            WM_ASK => ask(window, &state),
            WM_DONE => {
                let mut state = state.borrow_mut();
                while let Ok(line) = state.done.1.try_recv() {
                    state.say(window, line);
                }
            }
            WM_PAINT => paint(window, &state.borrow()),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
    }
    LRESULT(0)
}

fn start(window: HWND, state: &Shared, right_button: bool) {
    let options = state.borrow().options.clone();
    let drag = Drag {
        items: options.files,
        allowed: options.allowed,
        image: options.picture.then(picture),
        right_button,
    };
    let line = format!("dragging {} files", drag.items.len());
    state.borrow_mut().say(window, line);
    let (owner, shared) = (Owner(window.0 as isize), state.clone());
    let done = move |result: Result<DropEffects>| {
        let line = match result {
            Ok(effect) if effect.is_empty() => "dragged: given up".into(),
            Ok(effect) => format!("dragged: {effect:?}"),
            Err(e) => format!("dragged: {e}"),
        };
        shared.borrow_mut().say(window, line);
    };
    if let Err(e) = WindowsDragDrop.start_drag(owner, drag, Box::new(done)) {
        state.borrow_mut().say(window, format!("can't drag: {e}"));
    }
}

/// A blue square that fades to the right, with a white frame, to see that colours, transparency and direction are right.
fn picture() -> DragImage {
    let (width, height) = (96u32, 64u32);
    let pixels = (0..width * height).flat_map(|i| {
        let (x, y) = (i % width, i / width);
        let frame = x < 2 || y < 2 || x >= width - 2 || y >= height - 2;
        let alpha = if frame { 255 } else { 230 - x * 2 };
        let premultiplied = |c: u32| (c * alpha / 255) as u8;
        let [blue, green, red] = if frame { [255; 3] } else { [212, 120, 0] };
        [
            premultiplied(blue),
            premultiplied(green),
            premultiplied(red),
            alpha as u8,
        ]
    });
    DragImage {
        image: Image {
            width,
            height,
            pixels: pixels.collect(),
        },
        hot_x: 10,
        hot_y: 10,
    }
}

/// # Safety
///
/// On the thread of the window, with `state` not borrowed.
unsafe fn ask(window: HWND, state: &Shared) {
    let Some(paths) = state.borrow_mut().asking.take() else {
        return;
    };
    // SAFETY: the menu is destroyed after use, and the strings are constants.
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Copy here"));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Move here"));
        let _ = AppendMenuW(menu, MF_STRING, 4, w!("Create shortcuts here"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, 8, w!("Cancel"));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            at.x,
            at.y,
            None,
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        chosen.0 as u32
    };
    let effect = DropEffects::from_bits(chosen).unwrap_or_default();
    state
        .borrow_mut()
        .say(window, format!("chosen: {effect:?}"));
    carry_out(window, state, paths, effect);
}

/// # Safety
///
/// Only in `WM_PAINT`.
unsafe fn paint(window: HWND, state: &State) {
    let options = &state.options;
    let mut lines = vec![
        (20, 20, "Drag from here:".to_owned()),
        (
            WIDTH / 2 + 20,
            20,
            format!("Drop here, into {}", Location::Local(options.into.clone())),
        ),
    ];
    for (row, file) in options.files.iter().take(6).enumerate() {
        lines.push((
            20,
            50 + 22 * row as i32,
            file.path.name_or_root().display().into_owned(),
        ));
    }
    let skip = state.lines.len().saturating_sub(14);
    for (row, line) in state.lines[skip..].iter().enumerate() {
        lines.push((20, LOG_TOP + 20 + 20 * row as i32, line.clone()));
    }
    // SAFETY: between `BeginPaint` and `EndPaint`, and the strings outlive their calls.
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let screen = BeginPaint(window, &mut paint);
        SelectObject(screen, GetStockObject(DEFAULT_GUI_FONT));
        let _ = MoveToEx(screen, WIDTH / 2, 0, None);
        let _ = LineTo(screen, WIDTH / 2, LOG_TOP);
        let _ = MoveToEx(screen, 0, LOG_TOP, None);
        let _ = LineTo(screen, WIDTH, LOG_TOP);
        for (x, y, line) in lines {
            let _ = TextOutW(screen, x, y, &HSTRING::from(line));
        }
        let _ = EndPaint(window, &paint);
    }
}
