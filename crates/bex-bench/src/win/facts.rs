//! What kind of PC this is, as far as a reader of the results has to know, and nothing that says whose.

use std::{path::Path, time::Duration};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError},
        Graphics::Gdi::{
            DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS,
            EnumDisplayDevicesW, EnumDisplaySettingsW,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            GetDiskFreeSpaceExW, GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW,
            GetVolumeInformationW, GetVolumePathNameW, OPEN_EXISTING, VS_FIXEDFILEINFO,
            VerQueryValueW,
        },
        System::{
            Console::{CTRL_C_EVENT, GetConsoleProcessList, SetConsoleCtrlHandler},
            IO::DeviceIoControl,
            Ioctl::IOCTL_STORAGE_QUERY_PROPERTY,
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Power::{
                ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, GetSystemPowerStatus,
                SYSTEM_POWER_STATUS, SetThreadExecutionState,
            },
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
                RegGetValueW,
            },
            SystemInformation::{
                GetLocalTime, GetLogicalProcessorInformationEx, GetTickCount64,
                GlobalMemoryStatusEx, IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_ARM64, MEMORYSTATUSEX,
                RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
            },
            Threading::{
                ALL_PROCESSOR_GROUPS, CreateMutexW, GetActiveProcessorCount, GetCurrentProcess,
                GetSystemTimes, IsWow64Process2,
            },
        },
        UI::{
            Accessibility::UiaClientsAreListening,
            WindowsAndMessaging::{
                GetSystemMetrics, SM_REMOTESESSION, SPI_GETCLIENTAREAANIMATION,
                SPI_GETSCREENREADER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
            },
        },
    },
    core::{BOOL, HSTRING, PCWSTR, s, w},
};

use super::{desktop, input};
use crate::{Fail, report::Fact, stop};

const VERSION: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
const PROCESSOR: PCWSTR = w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");

fn text(key: HKEY, path: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: Windows is told the size of the buffer.
    let result = unsafe {
        RegGetValueW(
            key,
            path,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    result.is_ok().then(|| from_wide(&buffer))
}

fn number(key: HKEY, path: PCWSTR, name: PCWSTR) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    // SAFETY: four bytes for a number of four bytes.
    let result = unsafe {
        RegGetValueW(
            key,
            path,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    result.is_ok().then_some(value)
}

fn from_wide(text: &[u16]) -> String {
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end]).trim().to_owned()
}

/// Whether the desktop is one of a Remote Desktop session.
pub fn is_remote() -> bool {
    // SAFETY: takes a number.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// Whether this is the only benchmark that runs. Two would delete each other's files and share the screen.
pub fn is_alone() -> bool {
    // SAFETY: a text that ends with a zero. The handle stays open until the process ends, on purpose.
    unsafe {
        CreateMutexW(None, false, w!(r"Local\BexBench is running")).is_ok()
            && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Whether the console window belongs to this program alone, as after a double click on it. It closes with the program.
pub fn owns_console() -> bool {
    let mut ids = [0u32; 4];
    // SAFETY: Windows is told the size of the list by its type.
    unsafe { GetConsoleProcessList(&mut ids) == 1 }
}

/// Whether a program is there that asks others for their elements: a screen reader, or anything that listens through
/// Windows' accessibility interface. It changes how fast every program is, each one differently.
pub fn listeners() -> (bool, bool) {
    let mut reader = BOOL(0);
    // SAFETY: writes four bytes into `reader`. The second call takes nothing.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETSCREENREADER,
            0,
            Some((&raw mut reader).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        (UiaClientsAreListening().as_bool(), reader.as_bool())
    }
}

/// How windows look, as far as it costs time.
fn look() -> String {
    let mut animations = BOOL(0);
    // SAFETY: writes four bytes into `animations`.
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animations).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let on = |yes: bool| if yes { "on" } else { "off" };
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let theme = match number(HKEY_CURRENT_USER, key, w!("AppsUseLightTheme")) {
        Some(0) => "dark",
        _ => "light",
    };
    let slide = match text(
        HKEY_CURRENT_USER,
        w!(r"Control Panel\Desktop\WindowMetrics"),
        w!("MinAnimate"),
    ) {
        Some(value) => on(value == "1"),
        None => "unknown",
    };
    let inside = asked.map_or("unknown", |()| on(animations.as_bool()));
    format!(
        "{theme} theme, animations inside windows {inside}, animations of opening windows {slide}"
    )
}

/// The computer, for the results.
pub fn computer(data: &Path) -> Vec<Fact> {
    let mut facts = Vec::new();
    let mut add = |name: &str, value: String| facts.push(Fact::new(name, value));

    let name = text(HKEY_LOCAL_MACHINE, PROCESSOR, w!("ProcessorNameString"));
    add("Processor", name.unwrap_or_else(|| "unknown".into()));
    // SAFETY: takes a number.
    let logical = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    let (cores, kinds) = cores().map_or(("unknown".into(), 1), |(n, kinds)| (n.to_string(), kinds));
    let kinds = if kinds > 1 {
        format!(", of {kinds} kinds: faster and slower ones, and Windows chooses")
    } else {
        String::new()
    };
    add(
        "Cores",
        format!("{cores} cores, {logical} logical processors{kinds}"),
    );
    add(
        "This kit was built for",
        format!("{}{}", std::env::consts::ARCH, translated()),
    );
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the size is set, as Windows asks.
    let _ = unsafe { GlobalMemoryStatusEx(&mut memory) };
    let gb = |bytes: u64| bytes as f64 / f64::from(1 << 30);
    add(
        "Memory",
        format!(
            "{:.1} GB, {:.1} GB of it free",
            gb(memory.ullTotalPhys),
            gb(memory.ullAvailPhys)
        ),
    );
    add("Disk under the test data", disk(data));
    let build = text(HKEY_LOCAL_MACHINE, VERSION, w!("CurrentBuild")).unwrap_or_default();
    let patch = number(HKEY_LOCAL_MACHINE, VERSION, w!("UBR")).unwrap_or(0);
    // The first one is there from 20H2 on.
    let release = [w!("DisplayVersion"), w!("ReleaseId")]
        .into_iter()
        .find_map(|name| text(HKEY_LOCAL_MACHINE, VERSION, name))
        .unwrap_or_default();
    let edition = text(HKEY_LOCAL_MACHINE, VERSION, w!("EditionID")).unwrap_or_default();
    // Windows 11 still calls itself Windows 10 in here.
    let windows = if build.parse::<u32>().unwrap_or(0) >= 22_000 {
        "Windows 11"
    } else {
        "Windows 10"
    };
    add(
        "Windows",
        format!("{windows} {edition} {release}, build {build}.{patch}"),
    );
    add("Display", display());
    add("Look of windows", look());
    add("Graphics adapter", adapters());
    add("Power", power());
    add("Antivirus", antivirus());
    // SAFETY: takes nothing.
    let minutes = unsafe { GetTickCount64() } / 60_000;
    add(
        "Time since Windows started",
        format!("{} h {} min", minutes / 60, minutes % 60),
    );
    add(
        "Remote Desktop session",
        if is_remote() {
            "YES".into()
        } else {
            "no".into()
        },
    );
    facts
}

fn translated() -> &'static str {
    let (mut this, mut native) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
    // GetNativeSystemInfo would not do: to an Intel program on an ARM64 PC it says that the PC is an Intel one.
    // SAFETY: writes into the two numbers, and the handle is the one that always means this process.
    let asked = unsafe { IsWow64Process2(GetCurrentProcess(), &mut this, Some(&mut native)) };
    if asked.is_ok() && native == IMAGE_FILE_MACHINE_ARM64 && std::env::consts::ARCH == "x86_64" {
        ", but this is an ARM64 PC: Windows translates it, and the times mean nothing"
    } else {
        ""
    }
}

pub fn is_translated() -> bool {
    !translated().is_empty()
}

/// How many, and of how many kinds.
fn cores() -> Option<(usize, usize)> {
    let mut size = 0;
    // SAFETY: the first call only asks for the size, the second gets that much room, and the walk follows the sizes
    // that Windows wrote, inside of it.
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer
            .as_mut_ptr()
            .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
        GetLogicalProcessorInformationEx(RelationProcessorCore, Some(first), &mut size).ok()?;
        let (mut at, mut cores, mut kinds) = (0, 0, std::collections::BTreeSet::new());
        while at + 8 <= size as usize {
            let entry = first
                .cast::<u8>()
                .add(at)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
            let length = (*entry).Size as usize;
            if length == 0 {
                break;
            }
            kinds.insert((*entry).Anonymous.Processor.EfficiencyClass);
            at += length;
            cores += 1;
        }
        Some((cores, kinds.len()))
    }
}

/// How the disk is connected and whether it has a moving head. Nothing that says which one it is.
fn disk(path: &Path) -> String {
    let mut root = [0u16; 300];
    // SAFETY: texts that end with a zero, and Windows is told the sizes of the buffers.
    unsafe {
        if GetVolumePathNameW(&HSTRING::from(path), &mut root).is_err() {
            return "unknown".into();
        }
        let kind = GetDriveTypeW(PCWSTR(root.as_ptr()));
        let mut system = [0u16; 32];
        let _ = GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            None,
            None,
            None,
            None,
            Some(&mut system),
        );
        let system = from_wide(&system);
        if kind == 4 {
            return format!("a network share ({system})");
        }
        let letter = from_wide(&root);
        let device = HSTRING::from(format!(r"\\.\{}", letter.trim_end_matches('\\')));
        // No right to read is asked for: that is enough for questions about the device.
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let opened = CreateFileW(
            &device,
            0,
            share,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        );
        let Ok(device) = opened else {
            return format!("a local disk ({system})");
        };
        let ask = |property: u32| {
            // What is asked for, then "the standard question", then room.
            let question = [property, 0, 0];
            let (mut answer, mut length) = ([0u8; 1024], 0);
            DeviceIoControl(
                device,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(question.as_ptr().cast()),
                12,
                Some(answer.as_mut_ptr().cast()),
                1024,
                Some(&mut length),
                None,
            )
            .ok()
            .map(|()| answer)
        };
        // STORAGE_DEVICE_DESCRIPTOR has the bus at byte 28; DEVICE_SEEK_PENALTY_DESCRIPTOR says yes or no at byte 8.
        let bus = ask(0).map(|a| match u32::from_le_bytes([a[28], a[29], a[30], a[31]]) {
            1 | 6 | 10 => "SCSI/SAS",
            3 | 11 => "SATA",
            7 => "USB",
            8 => "RAID",
            14 | 15 => "virtual disk",
            17 => "NVMe",
            _ => "other bus",
        });
        let moving = ask(7).map(|a| {
            if a[8] == 0 {
                "SSD"
            } else {
                "hard disk or unknown"
            }
        });
        let _ = CloseHandle(device);
        [bus, moving, Some(system.as_str())]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Bytes free for this user where the folder is.
pub fn free_room(folder: &Path) -> Option<u64> {
    let mut free = 0;
    // SAFETY: the text ends with a zero, and `free` outlives the call.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }
        .ok()
        .map(|()| free)
}

/// Pictures a second that the display shows, if it says so.
pub fn refresh_rate() -> Option<u32> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: the size is set, as Windows asks.
    let asked = unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    (asked.as_bool() && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency)
}

fn display() -> String {
    // SAFETY: takes numbers.
    let (width, height) = unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{SM_CXSCREEN, SM_CYSCREEN};
        (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
    };
    let rate = refresh_rate().map_or("refresh rate unknown".into(), |hz| format!("{hz} Hz"));
    format!(
        "{width} x {height} at {:.0}%, {rate}",
        desktop::scale() * 100.0
    )
}

fn adapters() -> String {
    let mut names = Vec::new();
    for index in 0..16 {
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: the size is set, as Windows asks.
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut device, 0) }.as_bool() {
            break;
        }
        let name = from_wide(&device.DeviceString);
        if device
            .StateFlags
            .contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP)
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names.join(", ")
}

pub fn on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: writes into `status`.
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.ACLineStatus == 0
}

fn power() -> String {
    let key = w!(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes");
    let name = if on_battery() {
        w!("ActiveOverlayDcPowerScheme")
    } else {
        w!("ActiveOverlayAcPowerScheme")
    };
    let plan = text(HKEY_LOCAL_MACHINE, key, w!("ActivePowerScheme")).unwrap_or_default();
    let (plan, has_modes) = match plan.to_lowercase().as_str() {
        "381b4222-f694-41f0-9685-ff5bb260df2e" => ("Balanced", true),
        "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c" => ("High performance", false),
        "a1841308-3541-4fab-bc81-f71556f20b4a" => ("Power saver", false),
        "e9a42b02-d5df-448d-aa00-03f14749eb61" => ("Ultimate performance", false),
        "" => ("unknown", true),
        // Often made from Balanced by the maker of the PC or by the company, and then the mode counts.
        _ => ("one that Windows does not come with", true),
    };
    let mode = match text(HKEY_LOCAL_MACHINE, key, name)
        .unwrap_or_default()
        .to_lowercase()
        .as_str()
    {
        "ded574b5-45a0-4f42-8737-46345c09c238" => "best performance",
        "3af9b8d9-7c97-431d-ad78-34a8bfea439f" => "better performance",
        "961cc777-2547-4f9d-8174-7d86181b8a7a" => "best power efficiency",
        "00000000-0000-0000-0000-000000000000" => "balanced",
        _ => "unknown",
    };
    let supply = if on_battery() {
        "on BATTERY"
    } else {
        "on mains"
    };
    // The mode is a slider within the plan Balanced. With the others Windows keeps it but does not follow it.
    if has_modes {
        format!("{supply}, power plan: {plan}, power mode: {mode}")
    } else {
        format!("{supply}, power plan: {plan}")
    }
}

/// What Windows' own security centre says. It names no product, and neither does this.
fn antivirus() -> String {
    type Health = unsafe extern "system" fn(u32, *mut i32) -> i32;
    const ANTIVIRUS: u32 = 4;
    let mut health = -1;
    // SAFETY: the function has this signature since Windows Vista, and the library stays loaded.
    let asked = unsafe {
        LoadLibraryExW(w!("wscapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .ok()
            .and_then(|library| GetProcAddress(library, s!("WscGetSecurityProviderHealth")))
            .map(|f| {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, Health>(f)(
                    ANTIVIRUS,
                    &mut health,
                )
            })
    };
    match (asked, health) {
        (Some(0), 0) => "on (Windows Security says: good)",
        (Some(0), 1) => "not watched by Windows Security",
        (Some(0), 2) => "off or out of date (Windows Security says: poor)",
        (Some(0), 3) => "paused (Windows Security says: snooze)",
        _ => "unknown: Windows did not say",
    }
    .into()
}

/// How much of all processors was in use during the next seconds, in percent.
pub fn busy(time: Duration) -> Result<f64, Fail> {
    let read = || {
        let (mut idle, mut kernel, mut user) = Default::default();
        // SAFETY: writes three times.
        let _ = unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) };
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        (ticks(idle), ticks(kernel) + ticks(user)) // the kernel's time has the idle time in it
    };
    let (idle, all) = read();
    let until = std::time::Instant::now() + time;
    while std::time::Instant::now() < until {
        stop::check()?;
        input::pause(50);
    }
    let (idle_after, all_after) = read();
    Ok(100.0 * (1.0 - (idle_after - idle) as f64 / ((all_after - all) as f64).max(1.0)))
}

/// The version in a program's file.
pub fn version(file: &Path) -> Option<String> {
    let name = HSTRING::from(file);
    // SAFETY: the block has the size Windows asked for, and what it points to lies in it.
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, None, size, block.as_mut_ptr().cast()).ok()?;
        let (mut at, mut length) = (std::ptr::null_mut(), 0);
        if !VerQueryValueW(block.as_ptr().cast(), w!(r"\"), &mut at, &mut length).as_bool()
            || at.is_null()
        {
            return None;
        }
        let info = &*at.cast::<VS_FIXEDFILEINFO>();
        let (high, low) = (info.dwFileVersionMS, info.dwFileVersionLS);
        let mut first = (high >> 16, high & 0xffff);
        // Of its own files Windows says 6.2, the number of Windows 8, to a program that does not name Windows 10 in a
        // manifest. Only these two numbers are changed, and there was no 6.2 with a build above 9200.
        if first == (6, 2) && low >> 16 >= 10_240 {
            first = (10, 0);
        }
        Some(format!(
            "{}.{}.{}.{}",
            first.0,
            first.1,
            low >> 16,
            low & 0xffff
        ))
    }
}

/// What a program's file says under Properties, Details, "Product version". For Bex that is the version and the build.
pub fn product(file: &Path) -> Option<String> {
    let name = HSTRING::from(file);
    // SAFETY: the block has the size Windows asked for, and both answers lie in it and have the length that Windows says.
    unsafe {
        let size = GetFileVersionInfoSizeW(&name, None);
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(&name, None, size, block.as_mut_ptr().cast()).ok()?;
        let ask = |what: &str| {
            let (mut at, mut length) = (std::ptr::null_mut(), 0);
            let there = VerQueryValueW(
                block.as_ptr().cast(),
                &HSTRING::from(what),
                &mut at,
                &mut length,
            );
            (there.as_bool() && !at.is_null() && length > 0).then_some((at, length as usize))
        };
        // The first language that it has.
        let (at, length) = ask(r"\VarFileInfo\Translation")?;
        if length < 4 {
            return None;
        }
        let [language, page] = at.cast::<[u16; 2]>().read_unaligned();
        let (at, length) = ask(&format!(
            r"\StringFileInfo\{language:04x}{page:04x}\ProductVersion"
        ))?;
        let text = from_wide(std::slice::from_raw_parts(at.cast::<u16>(), length));
        (!text.is_empty()).then_some(text)
    }
}

/// Explorer's version, with a word about the number that is not the one of the Windows it belongs to.
pub fn explorer_version(file: &Path) -> String {
    let version = version(file).unwrap_or_else(|| "unknown".into());
    let build = text(HKEY_LOCAL_MACHINE, VERSION, w!("CurrentBuild")).unwrap_or_default();
    if version.starts_with("10.0.19041.") && build != "19041" {
        format!(
            "{version} (the version of explorer.exe; from 2004 to 22H2 the files of Windows 10 all say 19041, whatever \
             the build of Windows is)"
        )
    } else {
        version
    }
}

/// Year, month, day, hour and minute, here.
pub fn now() -> [u16; 5] {
    // SAFETY: takes nothing.
    let t = unsafe { GetLocalTime() };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute]
}

/// Keeps the screen on while the kit runs. It ends with the process and changes no setting.
pub fn stay_awake() {
    // SAFETY: takes numbers.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
}

/// Somebody wants to stop: says so, and lets every loop of the kit know.
pub fn stop_now() {
    if !stop::asked() {
        stop::ask();
        eprintln!("\nStopping. Test data and windows are being removed, please wait.");
    }
}

/// Ctrl+C, a closed console window, signing out: all of them let the kit clean up first.
pub fn listen_for_stop() {
    // SAFETY: the handler only touches two flags.
    let _ = unsafe { SetConsoleCtrlHandler(Some(stopping), true) };
}

unsafe extern "system" fn stopping(event: u32) -> BOOL {
    if event == CTRL_C_EVENT {
        stop_now();
    }
    stop::ask();
    if event > 1 {
        // The console was closed. Windows ends the process as soon as this returns, or after a few seconds.
        for _ in 0..1000 {
            if stop::is_clean() {
                break;
            }
            input::pause(10);
        }
    }
    true.into()
}
