//! That Windows, asked as Bex asks it, knows the public authorities it was shipped with.
//!
//! Only means something on a PC where no program has needed this authority before: `certutil -delstore AuthRoot` takes it
//! out again, as an administrator, because Windows adds it to the PC's store whenever it was asked for.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use schannel::{RawPointer as _, cert_context::CertContext, tls_stream::CHAIN_FLAGS};
use windows::Win32::Security::Cryptography::{
    CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL, CERT_CHAIN_DISABLE_AIA, CERT_CHAIN_PARA, CERT_CONTEXT,
    CertFreeCertificateChain, CertGetCertificateChain,
};

/// The root certificate of SSL.com, which is part of every Windows.
const AUTHORITY: &str = include_str!("data/public-authority.pem");

fn wrong_with(authority: &CertContext, flags: u32) -> u32 {
    let para = CERT_CHAIN_PARA {
        cbSize: size_of::<CERT_CHAIN_PARA>() as u32,
        ..Default::default()
    };
    let mut chain = std::ptr::null_mut();
    // SAFETY: the certificate lives until the end of this function, and the chain is freed once, after it was read.
    unsafe {
        let context = authority.as_ptr().cast::<CERT_CONTEXT>();
        CertGetCertificateChain(None, context, None, None, &para, flags, None, &mut chain).unwrap();
        let errors = (*chain).TrustStatus.dwErrorStatus;
        CertFreeCertificateChain(chain);
        errors
    }
}

#[test]
fn an_authority_that_nothing_on_this_pc_has_used_yet() {
    // And without looking anywhere but on this PC.
    let offline = CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_DISABLE_AIA;
    assert_eq!(CHAIN_FLAGS & offline, offline);
    let authority = CertContext::from_pem(AUTHORITY).unwrap();
    const DISABLE_AUTH_ROOT_AUTO_UPDATE: u32 = 0x100;
    let hidden = wrong_with(&authority, CHAIN_FLAGS | DISABLE_AUTH_ROOT_AUTO_UPDATE);
    eprintln!(
        "with the flag that Bex used to set: 0x{hidden:X}; 0 means that some program has used it before"
    );
    assert_eq!(wrong_with(&authority, CHAIN_FLAGS), 0);
}
