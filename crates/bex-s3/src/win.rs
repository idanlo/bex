//! Windows' proxy settings, through WinHTTP.

use windows::{
    Win32::{
        Foundation::{GlobalFree, HGLOBAL},
        Networking::WinHttp::{
            WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
            WINHTTP_AUTO_DETECT_TYPE_DHCP, WINHTTP_AUTO_DETECT_TYPE_DNS_A,
            WINHTTP_AUTOPROXY_AUTO_DETECT, WINHTTP_AUTOPROXY_CONFIG_URL, WINHTTP_AUTOPROXY_OPTIONS,
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO, WinHttpCloseHandle,
            WinHttpGetIEProxyConfigForCurrentUser, WinHttpGetProxyForUrl, WinHttpOpen,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use crate::proxy::Found;

/// Takes a string that WinHTTP allocated.
fn take(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: WinHTTP gives a string that ends in a zero and leaves it to us to free it with `GlobalFree`. Each field
    // is taken once and not used after.
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        _ = GlobalFree(Some(HGLOBAL(text.0.cast())));
        copy
    }
}

/// The proxy for a URL from "Proxy settings" in Windows: a script, one found in the network, or a fixed one. `None` to
/// go there directly. The script and the search can take seconds.
pub(crate) fn proxy_for(url: &str) -> Option<Found> {
    let mut settings = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: the structure is ours to be filled.
    unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut settings) }
        .inspect_err(|e| log::warn!("can't read the proxy settings: {e}"))
        .ok()?;
    let script = take(settings.lpszAutoConfigUrl);
    let fixed = Found {
        proxies: take(settings.lpszProxy),
        exempt: take(settings.lpszProxyBypass),
    };
    if (settings.fAutoDetect.as_bool() || !script.is_empty())
        && let Some(answer) = from_script(url, &script, settings.fAutoDetect.as_bool())
    {
        return answer;
    }
    (!fixed.proxies.is_empty()).then_some(fixed)
}

/// `None` if there is no script or it doesn't work, `Some(None)` if it says to go directly.
fn from_script(url: &str, script: &str, detect: bool) -> Option<Option<Found>> {
    let (url, script_text) = (HSTRING::from(url), HSTRING::from(script));
    let mut options = WINHTTP_AUTOPROXY_OPTIONS {
        fAutoLogonIfChallenged: true.into(),
        ..Default::default()
    };
    if detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    if !script.is_empty() {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = PCWSTR(script_text.as_ptr());
    }
    let mut answer = WINHTTP_PROXY_INFO::default();
    // SAFETY: the strings live until the end of the function, the structures are ours, and the session is closed once.
    let result = unsafe {
        let session = WinHttpOpen(
            PCWSTR::null(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let result = WinHttpGetProxyForUrl(session, &url, &mut options, &mut answer);
        _ = WinHttpCloseHandle(session);
        result
    };
    if let Err(e) = result {
        // Usual on a network without one, where "Automatically detect settings" is on all the same.
        log::debug!("no proxy script: {e}");
        return None;
    }
    let found = Found {
        proxies: take(answer.lpszProxy),
        exempt: take(answer.lpszProxyBypass),
    };
    Some((answer.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY).then_some(found))
}
