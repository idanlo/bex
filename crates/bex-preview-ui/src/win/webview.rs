//! WebView2, the browser control of Windows, for one HTML file at a time.
//!
//! It lives on a thread of its own, `bex-web`, with a window that is a child of the window of Bex: calls into it cross to
//! other processes, and the main thread does not wait for those. The thread starts with the first page and ends with
//! [`Browser::drop`], and the browser's processes end with it.
//!
//! # What keeps a page from reaching anything
//!
//! A page in Downloads is hostile until proven otherwise, and Bex opens no connection that nobody asked for. So:
//!
//! - The page is not loaded from the disk but handed over at a made-up address, [`ORIGIN`]. Every request the page makes
//!   comes to [`answer`], which has the page itself, and then to [`beside`], which has the style sheets, pictures and
//!   fonts in the folder of the page. The rest gets a 403 before it leaves the process.
//! - The page comes with a content security policy that allows those and what is inside the page, and no more.
//! - Scripts are off. New windows, downloads, permissions, passwords, file dialogs and other programs' links are refused.
//! - The page is navigated to once, by us. A link, a form or a refresh that would load anything is refused, also when it is
//!   the page's own address: a page that refreshes itself every moment would keep a core busy.
//! - The browser is started without a proxy, with a name resolver that finds nothing, and without its own errands: updates of
//!   components, SmartScreen, experiments, crash reports.

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
};

use super::beside;

use crate::web::{Said, Scroll, Spot};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
    CapturePreviewCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DOMContentLoadedEventHandler, DownloadStartingEventHandler, ExecuteScriptCompletedHandler,
    FocusChangedEventHandler, LaunchingExternalUriSchemeEventHandler,
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, TrySuspendCompletedHandler,
    WebResourceRequestedEventHandler, ZoomFactorChangedEventHandler, take_pwstr,
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::{
        Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IStream, STATFLAG_NONAME,
            STATSTG, STREAM_SEEK_SET,
        },
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Input::KeyboardAndMouse::{GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE},
        Shell::SHCreateMemStream,
        WindowsAndMessaging::*,
    },
};
use windows_core::{HSTRING, Interface as _, PCWSTR, PWSTR, Result, w};

/// Where the page says it is from. Names under `.invalid` belong to nobody, by RFC 2606.
const ORIGIN: &str = "https://bex-preview.invalid/";
/// Tells the thread that there are orders.
const ORDERS: u32 = WM_APP + 1;
/// The timer that gives the keyboard back, how often it looks in milliseconds, and how many times.
const KEYBOARD: usize = 1;
const LOOK_EVERY: u32 = 20;
const LOOKS: u8 = 15;
/// The timer that brings in a page which is drawn out of sight, and after how many milliseconds: a few frames.
const ASIDE: usize = 2;
const DRAWN_WITHIN: u32 = 50;

const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline' 'self'; img-src data: 'self'; \
     font-src data: 'self'; media-src data:; form-action 'none'; base-uri 'none'; frame-src 'none'";

/// Everything that a browser does on its own over the network, switched off. The resolver is the last net: a request
/// that all the rest has missed finds no address. Its look for windows that cover the page is off as well: Bex says when
/// the page is hidden, and a wrong guess leaves the pane empty.
const ARGUMENTS: &str = "--host-resolver-rules=\"MAP * ~NOTFOUND\" --no-proxy-server \
     --disable-background-networking --disable-component-update --disable-domain-reliability \
     --disable-client-side-phishing-detection --disable-sync --disable-breakpad --no-pings \
     --no-first-run --no-default-browser-check --disable-default-apps --dns-prefetch-disable \
     --metrics-recording-only --disable-field-trial-config \
     --disable-features=CalculateNativeWinOcclusion,msSmartScreenProtection,OptimizationHints,MediaRouter,AutofillServerCommunication,\
CertificateTransparencyComponentUpdater,NetworkTimeServiceQuerying,msEdgeUpdateLaunchServicesPreferredVersion";

enum Order {
    Show(Page, Spot),
    Move(Spot),
    /// Something of ours is over the page. A picture of it is sent, and it stays until `Conceal`.
    Cover,
    /// The picture is on the screen.
    Conceal,
    /// Shows it again, after `Cover`.
    Uncover(Option<Spot>),
    /// Takes away what is still there of the page before, unless this one has come.
    Blank(u64),
    /// Nothing is shown any more.
    Hide,
    Scroll(Scroll),
    /// Bex takes the keyboard back if the page has it.
    Keyboard,
    End,
}

type Say = Rc<dyn Fn(Said)>;

/// The control. Dropping it closes everything.
pub(crate) struct Browser {
    orders: mpsc::Sender<Order>,
    host: Arc<AtomicIsize>,
}

impl Browser {
    /// Starts the thread. `say` is called on it.
    pub fn start(owner: isize, say: impl Fn(Said) + Send + 'static) -> Option<Self> {
        let (orders, taken) = mpsc::channel();
        let host = Arc::new(AtomicIsize::new(0));
        let told = host.clone();
        let thread = std::thread::Builder::new().name("bex-web".into());
        let started = thread.spawn(move || {
            if let Err(error) = run(owner, &told, taken, Rc::new(say)) {
                log::warn!("the browser control ended: {error}");
            }
        });
        match started {
            Ok(_) => Some(Self { orders, host }),
            Err(error) => {
                log::error!("no thread for the browser control: {error}");
                None
            }
        }
    }

    /// `aside`: something else stands in its place until it is drawn. A browser that was hidden shows for a frame what it
    /// had drawn last, and that must not be seen.
    pub fn show(&self, number: u64, bytes: Arc<[u8]>, place: Spot, aside: bool) {
        let page = Page {
            number,
            bytes,
            aside,
        };
        self.order(Order::Show(page, place));
    }

    pub fn place(&self, place: Spot) {
        self.order(Order::Move(place));
    }

    pub fn uncover(&self, place: Option<Spot>) {
        self.order(Order::Uncover(place));
    }

    pub fn cover(&self) {
        self.order(Order::Cover);
    }

    pub fn conceal(&self) {
        self.order(Order::Conceal);
    }

    pub fn blank(&self, unless: u64) {
        self.order(Order::Blank(unless));
    }

    pub fn hide(&self) {
        self.order(Order::Hide);
    }

    pub fn scroll(&self, by: Scroll) {
        self.order(Order::Scroll(by));
    }

    pub fn take_keyboard(&self) {
        self.order(Order::Keyboard);
    }

    fn order(&self, order: Order) {
        if self.orders.send(order).is_err() {
            return;
        }
        let host = self.host.load(Ordering::SeqCst);
        if host != 0 {
            // SAFETY: posting copies the message. A window that is gone makes it fail, and then nobody needs it. Before there
            // is a window the thread looks for orders by itself.
            unsafe { PostMessageW(Some(HWND(host as _)), ORDERS, WPARAM(0), LPARAM(0)) }.ok();
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.order(Order::End);
    }
}

/// What the thread has. Behind a `RefCell`: WebView2 calls back from the message loop, never from within a call into
/// it, but a borrow is not held across such calls all the same.
struct Web {
    owner: HWND,
    host: HWND,
    say: Say,
    orders: mpsc::Receiver<Order>,
    state: State,
    /// The page that is wanted.
    page: Option<Page>,
    place: Option<Spot>,
    /// The number of the page that is there. It stays while the next one loads.
    there: Option<u64>,
    /// It is out of sight until it is drawn.
    aside: bool,
    /// Something of ours is over the page.
    covered: bool,
    /// The window is hidden because of that.
    concealed: bool,
    /// `Navigate` was called and the browser has not asked about it yet.
    expected: bool,
    /// The navigation that brings the wanted page. What is said about any other is not about it.
    navigation: Option<u64>,
    /// How many times to look yet whether the page has taken the keyboard.
    looks: u8,
}

impl Web {
    /// Whether the list keeps the keyboard when the page is clicked.
    fn leaves_keyboard(&self) -> bool {
        self.place.is_some_and(|place| !place.takes_keyboard)
    }
}

#[derive(Clone)]
struct Page {
    number: u64,
    bytes: Arc<[u8]>,
    aside: bool,
}

impl Page {
    fn address(&self) -> String {
        format!("{ORIGIN}{}", self.number)
    }

    /// Whether this only goes to another place in the page.
    fn is_within(&self, address: &str) -> bool {
        let rest = address.strip_prefix(&self.address());
        rest.is_some_and(|rest| rest.starts_with('#'))
    }
}

enum State {
    /// Nothing is asked for yet.
    Off,
    /// The browser is starting. Then the page is shown.
    Starting,
    On(ICoreWebView2Controller, ICoreWebView2),
    Missing,
}

thread_local! {
    /// For the window procedure, which gets nothing else.
    static WEB: RefCell<Option<Rc<RefCell<Web>>>> = const { RefCell::new(None) };
}

fn run(owner: isize, told: &AtomicIsize, orders: mpsc::Receiver<Order>, say: Say) -> Result<()> {
    // SAFETY: this thread is new and nobody else decides its apartment. WebView2 wants a single-threaded one with a message
    // loop, which is below. The calls get handles that this function made and strings that live as long as the call.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _end = Uninitialize;
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: instance,
            lpszClassName: w!("BexWebHost"),
            ..Default::default()
        };
        // Fails when an earlier thread has registered it, which is as good.
        RegisterClassW(&class);
        let host = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BexWebHost"),
            w!(""),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            0,
            0,
            Some(HWND(owner as _)),
            None,
            Some(instance),
            None,
        )?;
        let web = Rc::new(RefCell::new(Web {
            owner: HWND(owner as _),
            host,
            say,
            orders,
            state: State::Off,
            page: None,
            place: None,
            there: None,
            aside: false,
            covered: false,
            concealed: false,
            expected: false,
            navigation: None,
            looks: 0,
        }));
        WEB.set(Some(web.clone()));
        told.store(host.0 as isize, Ordering::SeqCst);
        obey(&web);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        told.store(0, Ordering::SeqCst);
        give_keyboard_back(&web);
        WEB.set(None);
        beside::end();
        let state = std::mem::replace(&mut web.borrow_mut().state, State::Off);
        if let State::On(controller, _) = state {
            controller.Close().ok();
        }
        // Gone already if the window of Bex was closed.
        if IsWindow(Some(host)).as_bool() {
            DestroyWindow(host).ok();
        }
    }
    Ok(())
}

struct Uninitialize;

impl Drop for Uninitialize {
    fn drop(&mut self) {
        // SAFETY: it balances the one successful call at the start of this thread.
        unsafe { CoUninitialize() }
    }
}

/// SAFETY: Windows calls it on the thread of the window with valid arguments. It is not called again while it runs,
/// other than for messages that go to the default procedure.
unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match message {
        ORDERS => {
            let web = WEB.with_borrow(Clone::clone);
            if let Some(web) = web {
                obey(&web);
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == KEYBOARD => {
            let web = WEB.with_borrow(Clone::clone);
            if let Some(web) = web {
                look_for_keyboard(&web);
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == ASIDE => {
            // SAFETY: the window belongs to this thread.
            unsafe { KillTimer(Some(window), ASIDE) }.ok();
            let web = WEB.with_borrow(Clone::clone);
            if let Some(web) = web
                && let Err(error) = bring_in(&web)
            {
                log::warn!("the browser control refused: {error}");
            }
            LRESULT(0)
        }
        beside::READ => {
            beside::answer();
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

fn obey(web: &Rc<RefCell<Web>>) {
    let mut orders: Vec<Order> = Vec::new();
    loop {
        match web.borrow().orders.try_recv() {
            // While a key is held the browser can be a few pages behind. Only the last one is worth loading.
            Ok(order) => {
                if matches!(order, Order::Show(..) | Order::Hide) {
                    orders.retain(|order| !matches!(order, Order::Show(..)));
                }
                orders.push(order);
            }
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => {
                orders.push(Order::End);
                break;
            }
        }
    }
    for order in orders {
        let done = match order {
            Order::Show(page, place) => show(web, page, place),
            Order::Move(place) => {
                web.borrow_mut().place = Some(place);
                put(web)
            }
            Order::Cover => cover(web),
            Order::Conceal => {
                let covered = web.borrow().covered;
                web.borrow_mut().concealed = covered;
                put(web)
            }
            Order::Uncover(place) => uncover(web, place),
            Order::Blank(unless) => {
                if web.borrow().there == Some(unless) {
                    continue;
                }
                web.borrow_mut().there = None;
                put(web)
            }
            Order::Hide => hide(web),
            Order::Scroll(by) => scroll(web, by),
            Order::Keyboard => {
                give_keyboard_back(web);
                Ok(())
            }
            Order::End => {
                // SAFETY: only ends the loop of this thread.
                unsafe { PostQuitMessage(0) };
                return;
            }
        };
        if let Err(error) = done {
            log::warn!("the browser control refused: {error}");
        }
    }
}

fn show(web: &Rc<RefCell<Web>>, page: Page, place: Spot) -> Result<()> {
    {
        let mut web = web.borrow_mut();
        web.page = Some(page);
        web.aside = false;
        web.place = Some(place);
    }
    enum Do {
        Start,
        Go(ICoreWebView2),
        Nothing,
    }
    let what = match &web.borrow().state {
        State::Off => Do::Start,
        State::On(_, view) => Do::Go(view.clone()),
        State::Starting | State::Missing => Do::Nothing,
    };
    match what {
        Do::Go(view) => go(web, &view),
        Do::Start => {
            if let Err(error) = find_runtime() {
                log::info!("no WebView2 on this PC: {error}");
                web.borrow_mut().state = State::Missing;
                let say = web.borrow().say.clone();
                say(Said::Missing);
            } else if let Err(error) = start(web) {
                not_started(web, &error);
            }
            Ok(())
        }
        Do::Nothing => Ok(()),
    }
}

/// Where the browser keeps what it needs. Nothing of a page: the profile is private and goes with it.
fn data_folder() -> PathBuf {
    let bex = std::env::var_os("BEX_DATA_DIR").map(PathBuf::from);
    let bex = bex.or_else(|| Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Bex")));
    bex.unwrap_or_else(std::env::temp_dir).join("WebView2")
}

/// Looks for the runtime. Nothing is downloaded without one: the loader can only find.
fn find_runtime() -> Result<()> {
    // SAFETY: it reads the registry, and the out pointer is a local whose string `take_pwstr` frees.
    unsafe {
        let mut version = PWSTR::null();
        GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version)?;
        log::info!("WebView2 {}", take_pwstr(version));
    }
    Ok(())
}

fn start(web: &Rc<RefCell<Web>>) -> Result<()> {
    // SAFETY: the pointers live as long as the calls, and the handlers are called on this thread by its message loop.
    unsafe {
        web.borrow_mut().state = State::Starting;
        let options = CoreWebView2EnvironmentOptions::default();
        options.set_additional_browser_arguments(ARGUMENTS.to_owned());
        options.set_is_custom_crash_reporting_enabled(true);
        options.set_enable_tracking_prevention(false);
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let folder = HSTRING::from(data_folder().as_os_str());
        let made = web.clone();
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &folder,
            &options,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |result, environment| {
                    let started = result.and_then(|()| make_view(&made, environment));
                    if let Err(error) = started {
                        not_started(&made, &error);
                    }
                    Ok(())
                },
            )),
        )
    }
}

fn not_started(web: &Rc<RefCell<Web>>, error: &windows_core::Error) {
    log::warn!("WebView2 did not start: {error}");
    web.borrow_mut().state = State::Missing;
    let say = web.borrow().say.clone();
    say(Said::Broken);
}

fn make_view(web: &Rc<RefCell<Web>>, environment: Option<ICoreWebView2Environment>) -> Result<()> {
    let environment = environment.ok_or_else(windows_core::Error::empty)?;
    let host = web.borrow().host;
    let made = web.clone();
    // SAFETY: as in `start`.
    unsafe {
        let private: ICoreWebView2Environment10 = environment.cast()?;
        let options = private.CreateCoreWebView2ControllerOptions()?;
        options.SetIsInPrivateModeEnabled(true)?;
        private.CreateCoreWebView2ControllerWithOptions(
            host,
            &options,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |result, controller| {
                    let started = result.and_then(|()| {
                        let controller = controller.ok_or_else(windows_core::Error::empty)?;
                        let view = controller.CoreWebView2()?;
                        lock_down(&made, &environment, &controller, &view)?;
                        made.borrow_mut().state = State::On(controller, view.clone());
                        go(&made, &view)
                    });
                    if let Err(error) = started {
                        not_started(&made, &error);
                    }
                    Ok(())
                },
            )),
        )
    }
}

/// The page itself for its own address, and nothing for any other.
fn answer(page: Option<&Page>, address: &str) -> Option<Arc<[u8]>> {
    page.filter(|page| address == page.address())
        .map(|page| page.bytes.clone())
}

/// Asks [`beside`] for what is not the page itself. Returns `false` if the page can't have it.
fn from_folder(
    web: &Rc<RefCell<Web>>,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    makes: &ICoreWebView2Environment,
    address: &str,
) -> Result<bool> {
    let Some(rest) = address.strip_prefix(ORIGIN) else {
        return Ok(false);
    };
    let (owner, host) = {
        let web = web.borrow();
        (web.owner, web.host)
    };
    beside::take(args, makes, rest, owner, host)
}

fn lock_down(
    web: &Rc<RefCell<Web>>,
    environment: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
    view: &ICoreWebView2,
) -> Result<()> {
    // SAFETY: calls into COM objects of this thread. Out pointers are locals that outlive the call, and the strings that come
    // back are freed by `take_pwstr`.
    unsafe {
        let settings = view.Settings()?;
        settings.SetIsScriptEnabled(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        // Ctrl and the wheel, as over every other preview.
        settings.SetIsZoomControlEnabled(true)?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        let settings4 = settings.cast::<ICoreWebView2Settings4>()?;
        settings4.SetIsPasswordAutosaveEnabled(false)?;
        settings4.SetIsGeneralAutofillEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings6>()?
            .SetIsSwipeNavigationEnabled(false)?;
        // SmartScreen asks Microsoft about every address.
        settings
            .cast::<ICoreWebView2Settings8>()?
            .SetIsReputationCheckingRequired(false)?;
        controller
            .cast::<ICoreWebView2Controller4>()?
            .SetAllowExternalDrop(false)?;

        let mut token = 0;
        view.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
        let (this, makes) = (web.clone(), environment.clone());
        view.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut address = PWSTR::null();
                args.Request()?.Uri(&mut address)?;
                let address = take_pwstr(address);
                let body = answer(this.borrow().page.as_ref(), &address);
                let response = match body.and_then(|bytes| SHCreateMemStream(Some(&bytes))) {
                    Some(body) => {
                        let headers = format!(
                            "Content-Type: text/html\r\nContent-Security-Policy: {POLICY}\r\n\
                             Referrer-Policy: no-referrer\r\nX-DNS-Prefetch-Control: off\r\nCache-Control: no-store"
                        );
                        makes.CreateWebResourceResponse(&body, 200, w!("OK"), &HSTRING::from(headers))?
                    }
                    None if from_folder(&this, &args, &makes, &address)? => return Ok(()),
                    None => {
                        log::debug!("the page asked for something else, which was refused");
                        makes.CreateWebResourceResponse(None, 403, w!("Blocked"), w!(""))?
                    }
                };
                args.SetResponse(&response)
            })),
            &mut token,
        )?;
        let this = web.clone();
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut address = PWSTR::null();
                args.Uri(&mut address)?;
                let address = take_pwstr(address);
                let mut id = 0;
                args.NavigationId(&mut id)?;
                let mut web = this.borrow_mut();
                let (own, within) = web.page.as_ref().map_or((false, false), |page| {
                    (address == page.address(), page.is_within(&address))
                });
                let ours = own && std::mem::take(&mut web.expected);
                if ours {
                    web.navigation = Some(id);
                }
                drop(web);
                if !ours && !within {
                    log::debug!("the page wanted to load something, which was refused");
                }
                args.SetCancel(!ours && !within)
            })),
            &mut token,
        )?;
        view.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                args.map_or(Ok(()), |args| args.SetCancel(true))
            })),
            &mut token,
        )?;
        view.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                args.map_or(Ok(()), |args| args.SetHandled(true))
            })),
            &mut token,
        )?;
        view.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                args.map_or(Ok(()), |args| {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)
                })
            })),
            &mut token,
        )?;
        view.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                args.SetHandled(true)?;
                args.SetCancel(true)
            })),
            &mut token,
        )?;
        view.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    args.map_or(Ok(()), |args| args.SetCancel(true))
                })),
                &mut token,
            )?;
        let this = web.clone();
        view.cast::<ICoreWebView2_2>()?.add_DOMContentLoaded(
            &DOMContentLoadedEventHandler::create(Box::new(move |view, args| {
                let (Some(view), Some(args)) = (view, args) else {
                    return Ok(());
                };
                let mut id = 0;
                args.NavigationId(&mut id)?;
                if this.borrow().navigation != Some(id) {
                    return Ok(());
                }
                arrived(&this, &view, true)
            })),
            &mut token,
        )?;
        let this = web.clone();
        view.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |view, args| {
                let (Some(view), Some(args)) = (view, args) else {
                    return Ok(());
                };
                let mut id = 0;
                args.NavigationId(&mut id)?;
                // A refused link and a page that another one has replaced end here as well.
                if this.borrow().navigation != Some(id) {
                    return Ok(());
                }
                let mut worked = windows_core::BOOL::default();
                args.IsSuccess(&mut worked)?;
                let mut why = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                args.WebErrorStatus(&mut why)?;
                if !worked.as_bool() && why == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                    return Ok(());
                }
                arrived(&this, &view, worked.as_bool())
            })),
            &mut token,
        )?;
        let this = web.clone();
        view.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let Some(args) = args {
                    args.ProcessFailedKind(&mut kind)?;
                }
                log::warn!("a process of the browser ended: {}", kind.0);
                let failed = this.borrow().page.as_ref().map(|page| page.number);
                let say = this.borrow().say.clone();
                match kind {
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => {
                        this.borrow_mut().state = State::Missing;
                        say(Said::Broken);
                    }
                    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => {
                        if let Some(number) = failed {
                            say(Said::Failed(number));
                        }
                    }
                    // The browser starts the others again by itself.
                    _ => {}
                }
                Ok(())
            })),
            &mut token,
        )?;
        // `<input type=file>` opens the file dialog of Windows, which no setting prevents. With this the browser reports
        // the click to a debugger, and there is none.
        for (method, how) in [
            (w!("Page.enable"), w!("{}")),
            (
                w!("Page.setInterceptFileChooserDialog"),
                w!("{\"enabled\":true}"),
            ),
        ] {
            view.CallDevToolsProtocolMethod(
                method,
                how,
                &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|result, _| {
                    if let Err(error) = result {
                        log::warn!("a page can open a file dialog: {error}");
                    }
                    Ok(())
                })),
            )?;
        }
        let this = web.clone();
        controller.add_ZoomFactorChanged(
            &ZoomFactorChangedEventHandler::create(Box::new(move |controller, _| {
                let Some(controller) = controller else {
                    return Ok(());
                };
                let mut zoom = 1.;
                controller.ZoomFactor(&mut zoom)?;
                let zoom = zoom as f32;
                let say = {
                    let mut web = this.borrow_mut();
                    if let Some(place) = &mut web.place {
                        place.zoom = zoom;
                    }
                    web.say.clone()
                };
                say(Said::Zoomed(zoom));
                Ok(())
            })),
            &mut token,
        )?;
        let this = web.clone();
        controller.add_GotFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                let (host, say, leaves) = {
                    let mut web = this.borrow_mut();
                    let leaves = web.leaves_keyboard();
                    if leaves {
                        web.looks = LOOKS;
                    }
                    (web.host, web.say.clone(), leaves)
                };
                // The browser takes it again while it handles the click, so giving it back once is not enough.
                if leaves {
                    give_keyboard_back(&this);
                    SetTimer(Some(host), KEYBOARD, LOOK_EVERY, None);
                } else {
                    say(Said::Entered);
                }
                Ok(())
            })),
            &mut token,
        )?;
        let this = web.clone();
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                key(&this, &args)
            })),
            &mut token,
        )?;
        Ok(())
    }
}

/// A key in the page that has no letter. The page keeps the ones that scroll it and those that copy; Bex gets the rest.
fn key(web: &Rc<RefCell<Web>>, args: &ICoreWebView2AcceleratorKeyPressedEventArgs) -> Result<()> {
    // SAFETY: the out pointers are locals. The other calls take handles that are valid or fail.
    unsafe {
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        args.KeyEventKind(&mut kind)?;
        let mut key = 0;
        args.VirtualKey(&mut key)?;
        let down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
        let with_alt = kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
        if !down && !with_alt {
            return Ok(());
        }
        let (owner, say, leaves) = {
            let web = web.borrow();
            (web.owner, web.say.clone(), web.leaves_keyboard())
        };
        if down && key == u32::from(VK_ESCAPE.0) {
            args.SetHandled(true)?;
            SetFocus(Some(owner)).ok();
            say(Said::Left);
            return Ok(());
        }
        let control = GetKeyState(i32::from(VK_CONTROL.0)) < 0;
        let copies = control && (key == u32::from(b'C') || key == u32::from(b'A'));
        // F1 and up: F5, F6, F11. In Quick Look the arrows are for the list.
        let of_bex = with_alt
            || (leaves && !control)
            || (control && !copies && key != u32::from(VK_CONTROL.0))
            || (0x70..=0x7B).contains(&key);
        if of_bex {
            args.SetHandled(true)?;
            SetFocus(Some(owner)).ok();
            let message = if with_alt { WM_SYSKEYDOWN } else { WM_KEYDOWN };
            let flags = if with_alt { 1 | 1 << 29 } else { 1 };
            PostMessageW(Some(owner), message, WPARAM(key as usize), LPARAM(flags))?;
        }
        Ok(())
    }
}

fn go(web: &Rc<RefCell<Web>>, view: &ICoreWebView2) -> Result<()> {
    let Some(address) = web.borrow().page.as_ref().map(Page::address) else {
        return Ok(());
    };
    {
        let mut web = web.borrow_mut();
        web.expected = true;
        web.navigation = None;
    }
    put(web)?;
    // SAFETY: calls into COM objects of this thread.
    unsafe {
        let view_3: ICoreWebView2_3 = view.cast()?;
        let mut asleep = windows_core::BOOL::default();
        view_3.IsSuspended(&mut asleep)?;
        if asleep.as_bool() {
            view_3.Resume()?;
        }
        if let Ok(view) = view.cast::<ICoreWebView2_19>() {
            view.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL)?;
        }
        view.Navigate(&HSTRING::from(address))
    }
}

/// The page is there, or it is not. Called when it can be read, and again when its pictures are there too: those can take
/// seconds from a share, and only then its length is known.
fn arrived(web: &Rc<RefCell<Web>>, view: &ICoreWebView2, worked: bool) -> Result<()> {
    let (number, known, say) = {
        let web = web.borrow();
        let Some(page) = &web.page else { return Ok(()) };
        let known = web.there == Some(page.number);
        (page.number, known, web.say.clone())
    };
    if !known {
        let (host, aside) = {
            let mut web = web.borrow_mut();
            let aside = worked && web.page.as_ref().is_some_and(|page| page.aside);
            (web.there, web.aside) = (worked.then_some(number), aside);
            (web.host, aside)
        };
        put(web)?;
        match worked {
            // SAFETY: the window belongs to this thread.
            true if aside => _ = unsafe { SetTimer(Some(host), ASIDE, DRAWN_WITHIN, None) },
            true => say(Said::Shown(number)),
            false => say(Said::Failed(number)),
        }
    }
    if !worked {
        return Ok(());
    }
    // SAFETY: the script is ours and only reads two lengths. Scripts of the page are off all the same.
    unsafe {
        view.ExecuteScript(
            w!("document.scrollingElement.scrollHeight > innerHeight + 1"),
            &ExecuteScriptCompletedHandler::create(Box::new(move |result, answer| {
                if result.is_ok() {
                    say(Said::Scrolls(number, answer == "true"));
                }
                Ok(())
            })),
        )
    }
}

/// The page has been drawn out of sight, and comes to its place.
fn bring_in(web: &Rc<RefCell<Web>>) -> Result<()> {
    let (number, say) = {
        let mut web = web.borrow_mut();
        let Some(number) = web.there.filter(|_| web.aside) else {
            return Ok(());
        };
        web.aside = false;
        (number, web.say.clone())
    };
    put(web)?;
    say(Said::Shown(number));
    Ok(())
}

fn scroll(web: &Rc<RefCell<Web>>, by: Scroll) -> Result<()> {
    let view = match &web.borrow().state {
        State::On(_, view) => view.clone(),
        _ => return Ok(()),
    };
    // At once: a page can ask for a slow ride, and a held key would fall behind it.
    let script = match by {
        Scroll::Screens(screens) => {
            format!("scrollBy({{top:innerHeight*{screens},behavior:'instant'}})")
        }
        Scroll::Pixels(pixels) => format!("scrollBy({{top:{pixels},behavior:'instant'}})"),
        Scroll::Start => "scrollTo({top:0,behavior:'instant'})".to_owned(),
        Scroll::End => {
            "scrollTo({top:document.scrollingElement.scrollHeight,behavior:'instant'})".to_owned()
        }
    };
    // SAFETY: a call into a COM object of this thread, with a string that lives as long.
    unsafe {
        view.ExecuteScript(
            &HSTRING::from(script),
            &ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(()))),
        )
    }
}

/// Gives the keyboard to the window of Bex if the page has it. A click in Bex's own window does not do it: for Windows
/// that window has had it all along.
fn give_keyboard_back(web: &Rc<RefCell<Web>>) {
    let (owner, host) = {
        let web = web.borrow();
        (web.owner, web.host)
    };
    // SAFETY: calls with handles that are valid or make them fail. The threads of a window and its child share the keyboard.
    unsafe {
        let has = GetFocus();
        if !has.is_invalid() && (has == host || IsChild(host, has).as_bool()) {
            SetFocus(Some(owner)).ok();
        }
    }
}

/// The page was clicked in Quick Look. The list keeps the keyboard, so for a moment this looks whether the page has it.
fn look_for_keyboard(web: &Rc<RefCell<Web>>) {
    let (host, done) = {
        let mut web = web.borrow_mut();
        web.looks = web.looks.saturating_sub(1);
        (web.host, web.looks == 0 || !web.leaves_keyboard())
    };
    if done {
        // SAFETY: the window belongs to this thread.
        unsafe { KillTimer(Some(host), KEYBOARD) }.ok();
    }
    if web.borrow().leaves_keyboard() {
        give_keyboard_back(web);
    }
}

/// Puts the window where it belongs.
fn put(web: &Rc<RefCell<Web>>) -> Result<()> {
    let (host, place, x, visible, controller, view) = {
        let web = web.borrow();
        let (Some(place), State::On(controller, view)) = (web.place, &web.state) else {
            return Ok(());
        };
        (
            web.host,
            place,
            // Left of the window of Bex it is drawn, as it isn't hidden, but cut off.
            if web.aside { -place.width } else { place.x },
            web.there.is_some() && !web.concealed,
            controller.clone(),
            view.clone(),
        )
    };
    // SAFETY: as above. The window belongs to this thread.
    unsafe {
        let size = RECT {
            left: 0,
            top: 0,
            right: place.width,
            bottom: place.height,
        };
        controller.SetBounds(size)?;
        controller.SetZoomFactor(f64::from(place.zoom))?;
        let scheme = if place.dark {
            COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
        } else {
            COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
        };
        view.cast::<ICoreWebView2_13>()?
            .Profile()?
            .SetPreferredColorScheme(scheme)?;
        if !visible {
            give_keyboard_back(web);
        }
        if !visible {
            controller.SetIsVisible(false)?;
        }
        let show = if visible {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        SetWindowPos(
            host,
            Some(HWND_TOP),
            x,
            place.y,
            place.width,
            place.height,
            SWP_NOACTIVATE | show,
        )?;
        // After its window: the browser does not draw a page whose window it finds hidden.
        if visible {
            controller.SetIsVisible(true)?;
        }
    }
    Ok(())
}

/// Sends a picture of the page. The window stays until the picture is on the screen, or nothing would be there meanwhile.
fn cover(web: &Rc<RefCell<Web>>) -> Result<()> {
    web.borrow_mut().covered = true;
    let view = match &*web.borrow() {
        Web {
            state: State::On(_, view),
            there: Some(_),
            concealed: false,
            ..
        } => Some(view.clone()),
        _ => None,
    };
    let Some(view) = view else {
        // There is nothing yet that a picture could be of. A page that comes stays away until the menu is closed.
        web.borrow_mut().concealed = true;
        return Ok(());
    };
    // SAFETY: the stream is made here and read when the browser says that it has written it.
    unsafe {
        let picture = SHCreateMemStream(None).ok_or_else(windows_core::Error::empty)?;
        let (this, taken) = (web.clone(), picture.clone());
        view.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &picture,
            &CapturePreviewCompletedHandler::create(Box::new(move |result| {
                let say = this.borrow().say.clone();
                if result.is_ok()
                    && let Ok(bytes) = read_all(&taken)
                {
                    say(Said::Picture(bytes));
                }
                Ok(())
            })),
        )
    }
}

fn uncover(web: &Rc<RefCell<Web>>, place: Option<Spot>) -> Result<()> {
    {
        let mut web = web.borrow_mut();
        web.covered = false;
        web.concealed = false;
        web.place = place.or(web.place);
    }
    put(web)
}

/// SAFETY: `stream` is one of this thread.
unsafe fn read_all(stream: &IStream) -> Result<Vec<u8>> {
    unsafe {
        let mut info = STATSTG::default();
        stream.Stat(&mut info, STATFLAG_NONAME)?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0u8; usize::try_from(info.cbSize).unwrap_or(0).min(64 << 20)];
        let mut read = 0;
        stream
            .Read(
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
                Some(&mut read),
            )
            .ok()?;
        bytes.truncate(read as usize);
        Ok(bytes)
    }
}

/// Takes the page off the screen and lets the browser rest.
fn hide(web: &Rc<RefCell<Web>>) -> Result<()> {
    let state = {
        let mut web = web.borrow_mut();
        web.page = None;
        web.there = None;
        web.aside = false;
        web.concealed = web.covered;
        web.navigation = None;
        web.expected = false;
        match &web.state {
            State::On(controller, view) => Some((web.host, controller.clone(), view.clone())),
            // If it is still starting, the page it starts for is no longer wanted.
            _ => None,
        }
    };
    let Some((host, controller, view)) = state else {
        return Ok(());
    };
    give_keyboard_back(web);
    // SAFETY: as above.
    unsafe {
        _ = ShowWindow(host, SW_HIDE);
        controller.SetIsVisible(false)?;
        if let Ok(view) = view.cast::<ICoreWebView2_19>() {
            view.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW)?;
        }
        view.cast::<ICoreWebView2_3>()?
            .TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_page_itself_is_answered() {
        let page = Page {
            number: 7,
            bytes: Arc::from(*b"<p>"),
            aside: false,
        };
        assert!(answer(Some(&page), "https://bex-preview.invalid/7").is_some());
        for other in [
            "https://bex-preview.invalid/8",
            "https://bex-preview.invalid/7/../8",
            "https://bex-preview.invalid/7?x",
            "https://bex-preview.invalid.example.com/7",
            "http://bex-preview.invalid/7",
            "file:///C:/Windows/win.ini",
            "https://example.com/7",
        ] {
            assert!(answer(Some(&page), other).is_none(), "{other}");
        }
        assert!(answer(None, "https://bex-preview.invalid/7").is_none());
        assert!(page.is_within("https://bex-preview.invalid/7#part"));
        assert!(!page.is_within("https://bex-preview.invalid/7"));
        assert!(!page.is_within("https://bex-preview.invalid/78#part"));
    }
}
