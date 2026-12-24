//! That Windows, asked as Bex asks it, knows the public authorities it was shipped with.
//!
//! Only means something on a PC where no program has needed this authority before: `certutil -delstore AuthRoot` takes it
//! out again, as an administrator, because Windows adds it to the PC's store whenever it was asked for.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{ffi::c_void, ptr::null_mut};

use schannel::{RawPointer as _, cert_context::CertContext, tls_stream::CHAIN_FLAGS};

/// The root certificate of SSL.com, which is part of every Windows.
const AUTHORITY: &str = include_str!("data/public-authority.pem");

/// `CERT_CHAIN_PARA`, `CERT_USAGE_MATCH` and `CTL_USAGE`.
#[repr(C)]
struct Para {
    size: u32,
    usage: Usage,
}

#[repr(C)]
struct Usage {
    kind: u32,
    ids: Ids,
}

#[repr(C)]
struct Ids {
    count: u32,
    names: *mut c_void,
}

/// The beginning of `CERT_CHAIN_CONTEXT`.
#[repr(C)]
struct Chain {
    size: u32,
    errors: u32,
}

// By hand: `windows` has them behind a feature that nothing else in Bex needs, and everybody would compile it.
#[link(name = "crypt32")]
unsafe extern "system" {
    fn CertGetCertificateChain(
        engine: *mut c_void,
        certificate: *mut c_void,
        time: *mut c_void,
        store: *mut c_void,
        para: *const Para,
        flags: u32,
        reserved: *mut c_void,
        chain: *mut *mut Chain,
    ) -> i32;
    fn CertFreeCertificateChain(chain: *mut Chain);
}

fn wrong_with(authority: &CertContext, flags: u32) -> u32 {
    let para = Para {
        size: size_of::<Para>() as u32,
        // For anything.
        usage: Usage {
            kind: 0,
            ids: Ids {
                count: 0,
                names: null_mut(),
            },
        },
    };
    let (none, mut chain) = (null_mut(), null_mut());
    // SAFETY: the certificate lives until the end of this function, and the chain is freed once, after it was read.
    unsafe {
        let context = authority.as_ptr().cast();
        let done =
            CertGetCertificateChain(none, context, none, none, &para, flags, none, &mut chain);
        assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
        let errors = (*chain).errors;
        CertFreeCertificateChain(chain);
        errors
    }
}

#[test]
fn an_authority_that_nothing_on_this_pc_has_used_yet() {
    // And without looking anywhere but on this PC.
    const CACHE_ONLY_URL_RETRIEVAL: u32 = 0x4;
    const DISABLE_AIA: u32 = 0x2000;
    let offline = CACHE_ONLY_URL_RETRIEVAL | DISABLE_AIA;
    assert_eq!(CHAIN_FLAGS & offline, offline);
    // Asked once: a process that has heard no about an authority goes on hearing it, whatever the flags.
    let authority = CertContext::from_pem(AUTHORITY).unwrap();
    assert_eq!(wrong_with(&authority, CHAIN_FLAGS), 0);
}
