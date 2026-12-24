//! What can be wrong with an archive, in the terms of [`bex_core::Error`].

use std::io;

use bex_core::error::{Error, ErrorKind};

/// Windows' own code for "the file is damaged", which [`Error::code`] documents.
const FILE_CORRUPT: u32 = 1392;

/// The archive, or one file in it, doesn't hold what it says.
pub(crate) fn damaged(why: impl Into<String>) -> Error {
    Error::new(ErrorKind::Other)
        .with_code(FILE_CORRUPT)
        .with_text(why)
}

/// Whether an error means "this archive is damaged": it is the file's fault, and trying again won't help.
pub fn is_damaged(error: &Error) -> bool {
    error.kind() == ErrorKind::Other && error.code() == Some(FILE_CORRUPT)
}

/// A password is missing or wrong.
pub(crate) fn wrong_password() -> Error {
    Error::new(ErrorKind::Auth)
}

/// Packed in a way Bex doesn't know.
pub(crate) fn unknown_method(what: impl Into<String>) -> Error {
    Error::unsupported().with_text(what)
}

/// An error that came out of a decoder. What the source of the bytes said stays what it was, and everything else means
/// that the data makes no sense.
pub(crate) fn from_decoder(e: io::Error) -> Error {
    if e.raw_os_error().is_some() {
        return e.into();
    }
    match e.downcast::<Error>() {
        Ok(ours) => ours,
        Err(e) => damaged(e.to_string()),
    }
}

/// Our error, for code that has to speak `io::Error`. [`from_decoder`] brings it back.
pub(crate) fn into_io(e: Error) -> io::Error {
    io::Error::other(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_survive_a_decoder() {
        let ours = from_decoder(into_io(Error::cancelled()));
        assert!(ours.is_cancelled());
        assert!(is_damaged(&from_decoder(io::Error::other("bad block"))));
        assert!(is_damaged(&from_decoder(
            io::ErrorKind::UnexpectedEof.into()
        )));
        assert!(is_damaged(&from_decoder(into_io(damaged("x")))));
        // 2 is "no such file" everywhere.
        let system = from_decoder(io::Error::from_raw_os_error(2));
        assert_eq!(system.kind(), ErrorKind::NotFound);
        assert!(!is_damaged(&wrong_password()) && !is_damaged(&unknown_method("x")));
    }
}
