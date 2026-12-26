//! What [`crate::show_in_folder`] shows other programs: just enough of a folder window that `SHOpenFolderAndSelectItems`
//! finds it and gives it the selection.
//!
//! The object lives in this process, and nothing of Bex is loaded anywhere else. That this is enough was learned from the
//! launcher of the Files app (`OpenInFolder.cpp`, Copyright (c) Files Community, MIT licence).

use std::{
    ffi::c_void,
    os::windows::ffi::{OsStrExt as _, OsStringExt as _},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_NOTIMPL, HWND, LPARAM, RECT, SHANDLE_PTR, VARIANT_BOOL},
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO, IDispatch,
                IDispatch_Impl, IServiceProvider, IServiceProvider_Impl, ITypeInfo,
            },
            Ole::IOleWindow_Impl,
            Threading::GetCurrentThreadId,
            Variant::{InitVariantFromBuffer, VARIANT},
        },
        UI::{
            Controls::LPFNSVADDPROPSHEETPAGE,
            Shell::{
                _SVGIO, Common::ITEMIDLIST, FOLDERSETTINGS, ILCombine, ILFree, ILGetSize,
                IShellBrowser, IShellView, IShellView_Impl, IShellWindows, IWebBrowser_Impl,
                IWebBrowserApp, IWebBrowserApp_Impl, SHGetNameFromIDList, SHParseDisplayName,
                SIGDN_FILESYSPATH, SWC_BROWSER, ShellWindows,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
                WINDOW_STYLE,
            },
        },
    },
    core::{
        BOOL, BSTR, GUID, HRESULT, IUnknown, IUnknownImpl as _, Interface as _, PCWSTR, Ref,
        Result, implement, w,
    },
};

/// The program looks again and again, so it finds this at once. Longer than a busy PC takes.
const PATIENCE: Duration = Duration::from_secs(3);
/// Several files are told one by one, and the program must not find this process gone in the middle.
const NEXT: Duration = Duration::from_millis(150);
const LOOK: Duration = Duration::from_millis(20);

pub fn wait(folder: &Path) -> Result<Option<PathBuf>> {
    // SAFETY: ended below by the guard, after everything that was made here is gone.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _com = Com;
    let folder = Id::of(folder)?;
    let (tell, told) = channel();
    let own = Hidden::new()?;
    // SAFETY: the bytes are as many as `ILGetSize` says, and they live until the end of this function.
    unsafe {
        let place = InitVariantFromBuffer(folder.0.cast(), ILGetSize(Some(folder.0)))?;
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let window = IWebBrowserApp::from(FolderWindow {
            folder: Id(ILCombine(Some(folder.0), None)),
            tell,
        });
        // The program is told of a new window once, by `Register`, and looks then what it shows. Windows knows that only
        // from what this thread has announced before.
        let (thread, none) = (GetCurrentThreadId() as i32, VARIANT::default());
        let announced = windows.RegisterPending(thread, &place, &none, SWC_BROWSER)?;
        let known = windows.Register(&window, own.0.0 as i32, SWC_BROWSER);
        let shown = known
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|known| windows.OnNavigate(*known, &place));
        let selected = shown.map(|()| own.wait(&told, PATIENCE));
        if let Ok(Some(_)) = &selected {
            while own.wait(&told, NEXT).is_some() {}
        }
        // Mostly one and the same.
        for one in [known.unwrap_or(announced), announced] {
            windows.Revoke(one).ok();
        }
        selected
    }
}

/// A window that nobody sees. Windows forgets the entry of a window that is gone, so also that of a Bex that was ended
/// while it waited.
struct Hidden(HWND);

impl Hidden {
    fn new() -> Result<Self> {
        let none = Default::default();
        // SAFETY: a class of Windows' own, and no pointers.
        unsafe {
            CreateWindowExW(
                none,
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
        }
        .map(Self)
    }

    /// A thread with a window has to take its messages, or whoever sends one to every window waits for it.
    fn wait(&self, told: &Receiver<PathBuf>, most: Duration) -> Option<PathBuf> {
        let end = Instant::now() + most;
        while Instant::now() < end {
            let mut message = MSG::default();
            // SAFETY: the message lives here, and the window belongs to this thread.
            unsafe {
                while PeekMessageW(&mut message, Some(self.0), 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            if let Ok(path) = told.recv_timeout(LOOK) {
                return Some(path);
            }
        }
        None
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        // SAFETY: made by this thread, and nobody else ends it.
        unsafe { DestroyWindow(self.0).ok() };
    }
}

struct Com;

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: made only after `CoInitializeEx` has worked, on the same thread.
        unsafe { CoUninitialize() };
    }
}

/// The shell's own name of a place.
struct Id(*mut ITEMIDLIST);

// SAFETY: it is only read once it is made, and the memory belongs to no thread.
unsafe impl Send for Id {}
unsafe impl Sync for Id {}

impl Id {
    fn of(path: &Path) -> Result<Self> {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut id = std::ptr::null_mut();
        // SAFETY: the path ends with a zero, and the result belongs to this function.
        unsafe { SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut id, 0, None)? };
        Ok(Self(id))
    }

    /// The path of an item in this folder.
    fn path_of(&self, item: *const ITEMIDLIST) -> Result<PathBuf> {
        // SAFETY: both were made by the shell, and what comes back is freed.
        unsafe {
            let item = Self(ILCombine(Some(self.0), Some(item)));
            let name = SHGetNameFromIDList(item.0, SIGDN_FILESYSPATH)?;
            let path = std::ffi::OsString::from_wide(name.as_wide());
            CoTaskMemFree(Some(name.0.cast()));
            Ok(path.into())
        }
    }
}

impl Drop for Id {
    fn drop(&mut self) {
        // SAFETY: only this owns it, and null does nothing.
        unsafe { ILFree(Some(self.0)) };
    }
}

/// It is asked on threads of COM's own.
#[implement(IWebBrowserApp, IServiceProvider, IShellView)]
struct FolderWindow {
    folder: Id,
    tell: Sender<PathBuf>,
}

/// What a window can do that nobody asks of this one.
macro_rules! not_done {
    ($($name:ident($($given:ty),*) $(-> $answer:ty)?;)*) => {$(
        fn $name(&self $(, _: $given)*) -> Result<not_done!(@ $($answer)?)> {
            Err(E_NOTIMPL.into())
        }
    )*};
    (@) => { () };
    (@ $answer:ty) => { $answer };
}

impl IServiceProvider_Impl for FolderWindow_Impl {
    fn QueryService(&self, _: *const GUID, id: *const GUID, out: *mut *mut c_void) -> Result<()> {
        // SAFETY: the pointers are those of whoever asks, as COM gives them.
        unsafe { self.to_interface::<IUnknown>().query(id, out).ok() }
    }
}

impl IShellView_Impl for FolderWindow_Impl {
    fn SelectItem(&self, item: *const ITEMIDLIST, _: u32) -> Result<()> {
        // Without an item, everything else is to lose the selection.
        if !item.is_null() {
            self.tell.send(self.folder.path_of(item)?).ok();
        }
        Ok(())
    }

    fn TranslateAccelerator(&self, _: *const MSG) -> HRESULT {
        E_NOTIMPL
    }

    not_done! {
        EnableModeless(BOOL);
        UIActivate(u32);
        Refresh();
        CreateViewWindow(Ref<IShellView>, *const FOLDERSETTINGS, Ref<IShellBrowser>, *const RECT) -> HWND;
        DestroyViewWindow();
        GetCurrentInfo() -> FOLDERSETTINGS;
        AddPropertySheetPages(u32, LPFNSVADDPROPSHEETPAGE, LPARAM);
        SaveViewState();
        GetItemObject(&_SVGIO, *const GUID, *mut *mut c_void);
    }
}

impl IOleWindow_Impl for FolderWindow_Impl {
    not_done! {
        GetWindow() -> HWND;
        ContextSensitiveHelp(BOOL);
    }
}

impl IWebBrowserApp_Impl for FolderWindow_Impl {
    not_done! {
        Quit();
        // Asked for, to bring the window forward. Bex does that itself.
        HWND() -> SHANDLE_PTR;
        ClientToWindow(*mut i32, *mut i32);
        PutProperty(&BSTR, &VARIANT);
        GetProperty(&BSTR) -> VARIANT;
        Name() -> BSTR;
        FullName() -> BSTR;
        Path() -> BSTR;
        Visible() -> VARIANT_BOOL;
        SetVisible(VARIANT_BOOL);
        StatusBar() -> VARIANT_BOOL;
        SetStatusBar(VARIANT_BOOL);
        StatusText() -> BSTR;
        SetStatusText(&BSTR);
        ToolBar() -> i32;
        SetToolBar(i32);
        MenuBar() -> VARIANT_BOOL;
        SetMenuBar(VARIANT_BOOL);
        FullScreen() -> VARIANT_BOOL;
        SetFullScreen(VARIANT_BOOL);
    }
}

impl IWebBrowser_Impl for FolderWindow_Impl {
    /// Asked next, and then for its `IShellView`.
    fn Document(&self) -> Result<IDispatch> {
        Ok(self.to_interface::<IWebBrowserApp>().into())
    }

    not_done! {
        GoBack();
        GoForward();
        GoHome();
        GoSearch();
        Navigate(&BSTR, *const VARIANT, *const VARIANT, *const VARIANT, *const VARIANT);
        Refresh();
        Refresh2(*const VARIANT);
        Stop();
        Application() -> IDispatch;
        Parent() -> IDispatch;
        Container() -> IDispatch;
        TopLevelContainer() -> VARIANT_BOOL;
        Type() -> BSTR;
        Left() -> i32;
        SetLeft(i32);
        Top() -> i32;
        SetTop(i32);
        Width() -> i32;
        SetWidth(i32);
        Height() -> i32;
        SetHeight(i32);
        LocationName() -> BSTR;
        LocationURL() -> BSTR;
        Busy() -> VARIANT_BOOL;
    }
}

/// Scripts that go through all windows of the shell ask each one for its name and address. This one has an empty answer to
/// everything: an error would end the script.
impl IDispatch_Impl for FolderWindow_Impl {
    fn GetIDsOfNames(
        &self,
        _: *const GUID,
        _: *const PCWSTR,
        count: u32,
        _: u32,
        ids: *mut i32,
    ) -> Result<()> {
        if !ids.is_null() {
            // SAFETY: whoever asks has room for as many as it says.
            unsafe { std::slice::from_raw_parts_mut(ids, count as usize) }.fill(1);
        }
        Ok(())
    }

    fn Invoke(
        &self,
        _: i32,
        _: *const GUID,
        _: u32,
        _: DISPATCH_FLAGS,
        _: *const DISPPARAMS,
        answer: *mut VARIANT,
        _: *mut EXCEPINFO,
        _: *mut u32,
    ) -> Result<()> {
        if !answer.is_null() {
            // SAFETY: the place belongs to whoever asks, and has nothing in it yet.
            unsafe { answer.write(VARIANT::default()) };
        }
        Ok(())
    }

    not_done! {
        GetTypeInfoCount() -> u32;
        GetTypeInfo(u32, u32) -> ITypeInfo;
    }
}
