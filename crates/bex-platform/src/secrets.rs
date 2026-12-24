//! A safe place for S3 keys.

use std::fmt;

use bex_core::error::Result;

/// Text that must not end up in a log. `Debug` doesn't show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a secret.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text itself, for the one place that needs it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// Windows Credential Manager (terminal-s3.md, B3). All methods block for some milliseconds.
///
/// A key is `s3/<connection id>`. The implementation puts `Bex/` in front of it, so that people recognize the entries.
/// Secrets stay on this computer and are encrypted for this person. Don't use keys that differ only in upper and lower case:
/// Windows takes them for one.
pub trait Secrets: Send + Sync {
    /// The secret for a key. `None` if there is none.
    fn get(&self, key: &str) -> Result<Option<Secret>>;

    /// Stores or replaces a secret. At most 2,560 bytes: `TooLong` otherwise.
    fn set(&self, key: &str, secret: &Secret) -> Result<()>;

    /// Removes a secret. No error if there is none.
    fn delete(&self, key: &str) -> Result<()>;

    /// The keys of all secrets, in order. For finding those whose connection is gone.
    fn list(&self) -> Result<Vec<String>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_stay_out_of_logs() {
        assert!(!format!("{:?}", Some(Secret::new("hunter2"))).contains("hunter2"));
        assert_eq!(Secret::new("hunter2").reveal(), "hunter2");
    }
}
