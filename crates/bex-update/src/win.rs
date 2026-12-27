//! Windows' own crypto (BCrypt).

use sha2::{Digest as _, Sha256};
use windows::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_ECDSA_PUBLIC_P256_MAGIC,
    BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCryptDestroyKey, BCryptImportKeyPair, BCryptVerifySignature,
};

/// Closes the key.
struct Key(BCRYPT_KEY_HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: only this owns it, and it is open.
        _ = unsafe { BCryptDestroyKey(self.0) };
    }
}

/// See [`crate::signature::is_right`].
pub fn is_right(key: &[u8; 64], signed: &[u8], signature: &[u8; 64]) -> bool {
    // `BCRYPT_ECCKEY_BLOB`: which curve, how long a number is, and the two numbers.
    let mut blob = Vec::with_capacity(8 + key.len());
    blob.extend(BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes());
    blob.extend(32u32.to_le_bytes());
    blob.extend(key);
    let mut handle = BCRYPT_KEY_HANDLE::default();
    // SAFETY: Windows is told how long the blob is, and the handle belongs to this function. The algorithm is one of the
    // handles that are always there since Windows 10. A point that isn't on the curve is refused.
    let made = unsafe {
        BCryptImportKeyPair(
            BCRYPT_ECDSA_P256_ALG_HANDLE,
            None,
            BCRYPT_ECCPUBLIC_BLOB,
            &mut handle,
            &blob,
            0,
        )
    };
    if made.is_err() {
        log::warn!("update: Windows doesn't take the public key: {made:?}");
        return false;
    }
    let key = Key(handle);
    let hash = Sha256::digest(signed);
    // SAFETY: the key is open, and Windows is told how long both are.
    unsafe { BCryptVerifySignature(key.0, None, &hash, signature, BCRYPT_FLAGS(0)) }.is_ok()
}
