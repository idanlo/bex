//! Whether a text was signed by whoever has the private key: ECDSA with the curve P-256 over SHA-256.
//!
//! Windows does the arithmetic (`win.rs`). It has known this one since Windows Vista, so it costs `bex.exe` nothing and
//! needs no crate; Ed25519, the other usual choice, came to Windows' own crypto much later than Windows 10 22H2. And
//! every OpenSSL makes such signatures, also the one that is part of macOS.

/// `key` is the point of the public key, x and y. `signature` is r and s. Each is 32 bytes, the largest first.
pub fn is_right(key: &[u8; 64], signed: &[u8], signature: &[u8; 64]) -> bool {
    #[cfg(windows)]
    return crate::win::is_right(key, signed, signature);
    #[cfg(not(windows))]
    by_openssl(key, signed, signature).unwrap_or(false)
}

/// For development and tests on the Mac, where Bex isn't used: with the `openssl` that comes with it.
#[cfg(not(windows))]
fn by_openssl(key: &[u8; 64], signed: &[u8], signature: &[u8; 64]) -> std::io::Result<bool> {
    use std::{
        fs,
        process::{Command, Stdio},
        sync::atomic::{AtomicUsize, Ordering},
    };

    /// `SubjectPublicKeyInfo` of a point on P-256, up to the point.
    const BEFORE_POINT: [u8; 27] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08,
        0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
    ];
    let number = |bytes: &[u8]| {
        let start = bytes.iter().position(|b| *b != 0).unwrap_or(31);
        let bytes = &bytes[start..];
        let zero: &[u8] = if bytes[0] >= 0x80 { &[0] } else { &[] };
        let len = (zero.len() + bytes.len()) as u8;
        [&[0x02, len], zero, bytes].concat()
    };
    let numbers = [number(&signature[..32]), number(&signature[32..])].concat();

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("bex-openssl-{}-{number}", std::process::id()));
    fs::create_dir(&folder)?;
    let write = || {
        fs::write(folder.join("key"), [&BEFORE_POINT[..], key].concat())?;
        fs::write(folder.join("signed"), signed)?;
        let head = [0x30, numbers.len() as u8];
        fs::write(folder.join("signature"), [&head[..], &numbers].concat())?;
        Command::new("/usr/bin/openssl")
            .current_dir(&folder)
            .args(["dgst", "-sha256", "-keyform", "DER", "-verify", "key"])
            .args(["-signature", "signature", "signed"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    };
    let status = write();
    fs::remove_dir_all(&folder).ok();
    Ok(status?.success())
}
