//! Windows' proxy settings, through WinHTTP, and which Windows it is.

use windows::{
    Wdk::System::SystemServices::RtlGetVersion,
    Win32::{
        Foundation::{GlobalFree, HGLOBAL},
        Networking::WinHttp::{
            WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
            WINHTTP_AUTO_DETECT_TYPE_DHCP, WINHTTP_AUTO_DETECT_TYPE_DNS_A,
            WINHTTP_AUTOPROXY_AUTO_DETECT, WINHTTP_AUTOPROXY_CONFIG_URL, WINHTTP_AUTOPROXY_OPTIONS,
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO, WinHttpCloseHandle,
            WinHttpGetIEProxyConfigForCurrentUser, WinHttpGetProxyForUrl, WinHttpOpen,
        },
        Security::Cryptography::{
            CERT_CONTEXT, CRYPT_VERIFY_CERT_SIGN_DISABLE_MD2_MD4_FLAG,
            CRYPT_VERIFY_CERT_SIGN_ISSUER_CERT, CRYPT_VERIFY_CERT_SIGN_SUBJECT_CERT,
            CertCreateCertificateContext, CertFreeCertificateContext,
            CryptVerifyCertificateSignatureEx, X509_ASN_ENCODING,
        },
        System::{
            Registry::{
                HKEY_LOCAL_MACHINE, REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
            },
            SystemInformation::OSVERSIONINFOEXW,
            SystemServices::VER_NT_WORKSTATION,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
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

/// The edition of the Windows 10 or 11 that several people use at once through Remote Desktop. It says that it is a server.
const MULTI_SESSION: &str = "ServerRdsh";

/// Which Windows this is, as it says itself: `Windows 10 build 19045.5247, 22H2, Enterprise`.
pub(crate) fn version() -> String {
    let mut version = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a structure of ours. Its first field says that it is the longer one of the two that are allowed. It
    // doesn't depend on what the manifest names, as others do.
    if unsafe { RtlGetVersion((&raw mut version).cast()) }.is_err() {
        return "Windows of an unknown version".into();
    }
    let [display, edition] = [w!("DisplayVersion"), w!("EditionID")].map(registered_text);
    let is_server = u32::from(version.wProductType) != VER_NT_WORKSTATION
        && edition.as_deref() != Some(MULTI_SESSION);
    let mut text = crate::evidence::windows_name(version.dwBuildNumber, is_server);
    let mut update = 0u32;
    if registered(
        w!("UBR"),
        RRF_RT_REG_DWORD,
        (&raw mut update).cast(),
        size_of::<u32>(),
    )
    .is_some()
    {
        text += &format!(".{update}");
    }
    for words in [display, edition].into_iter().flatten() {
        text += &format!(", {words}");
    }
    text
}

fn registered_text(name: PCWSTR) -> Option<String> {
    let mut words = [0u16; 64];
    let size = size_of_val(&words);
    let size = registered(name, RRF_RT_REG_SZ, words.as_mut_ptr().cast(), size)?;
    // Its size counts the zero at the end.
    Some(String::from_utf16_lossy(
        &words[..(size / 2).saturating_sub(1)],
    ))
}

/// Reads what Windows has written down about itself into `to`, which has room for `size` bytes. Says how many it was.
fn registered(
    name: PCWSTR,
    kind: windows::Win32::System::Registry::REG_ROUTINE_FLAGS,
    to: *mut core::ffi::c_void,
    size: usize,
) -> Option<usize> {
    let mut size = u32::try_from(size).ok()?;
    let mut _found = REG_VALUE_TYPE::default();
    // SAFETY: the names end in a zero, `to` has room for `size` bytes, and Windows writes no more than that.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            name,
            kind,
            Some(&mut _found),
            Some(to),
            Some(&mut size),
        )
    };
    result.is_ok().then_some(size as usize)
}

/// Whether the key in the certificate `issuer` made the signature of the certificate `below`. Computes, and asks nobody.
pub(crate) fn has_signed(issuer: &[u8], below: &[u8]) -> bool {
    struct Context(*mut CERT_CONTEXT);
    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: made below, and freed once.
            _ = unsafe { CertFreeCertificateContext(Some(self.0)) };
        }
    }
    let read = |der: &[u8]| {
        // SAFETY: Windows copies the bytes, and gives null for what is no certificate.
        let context = unsafe { CertCreateCertificateContext(X509_ASN_ENCODING, der) };
        (!context.is_null()).then_some(Context(context))
    };
    let Some((issuer, below)) = read(issuer).zip(read(below)) else {
        return false;
    };
    // SAFETY: both are certificates, as the two kinds say, and live until the end. The provider isn't used any more.
    let result = unsafe {
        CryptVerifyCertificateSignatureEx(
            None,
            X509_ASN_ENCODING,
            CRYPT_VERIFY_CERT_SIGN_SUBJECT_CERT,
            below.0.cast(),
            CRYPT_VERIFY_CERT_SIGN_ISSUER_CERT,
            Some(issuer.0.cast()),
            CRYPT_VERIFY_CERT_SIGN_DISABLE_MD2_MD4_FLAG,
            None,
        )
    };
    result.is_ok()
}
