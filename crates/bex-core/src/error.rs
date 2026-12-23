//! Errors.

use std::{fmt, io};

use crate::location::Location;

/// The result of everything that touches files, the network or Windows.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What went wrong, in the terms the UI can act on.
///
/// Match on this to choose the message and the buttons. More kinds may be added, so keep a `_` arm that treats the
/// error like [`ErrorKind::Other`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// It isn't there, or isn't there any more.
    NotFound,
    /// The person may not do this.
    AccessDenied,
    /// Another program has the file open.
    InUse,
    /// Something with that name is there already.
    AlreadyExists,
    /// The disk is full, or a quota is used up.
    NoSpace,
    /// The server, share or drive doesn't answer. Trying again later can help.
    Offline,
    /// Stopped on request. Usually not shown at all.
    Cancelled,
    /// This place can't do that. Callers with another way to do it should take it.
    Unsupported,
    /// The path or name is too long.
    TooLong,
    /// The sign-in was refused: wrong password, wrong key, expired session.
    Auth,
    /// Anything else. Show the system's text and code.
    Other,
}

/// An error with everything needed to tell a person about it.
///
/// The parts are facts, not messages. What people read is written by the UI from [`kind`](Self::kind) and
/// [`location`](Self::location). `Display` is for logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    code: Option<u32>,
    location: Option<Box<Location>>,
    text: Option<Box<str>>,
}

impl Error {
    /// An error of a kind, with nothing else known. Allocates nothing.
    pub fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            code: None,
            location: None,
            text: None,
        }
    }

    /// Stopped on request.
    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled)
    }

    /// This place can't do that.
    pub fn unsupported() -> Self {
        Self::new(ErrorKind::Unsupported)
    }

    /// Any other problem, described in text for the log and "Copy details".
    pub fn other(text: impl Into<String>) -> Self {
        Self::new(ErrorKind::Other).with_text(text)
    }

    /// From a Win32 error code, with the system's text for it.
    ///
    /// Also takes an `HRESULT` that wraps a Win32 code, such as 0x80070005.
    pub fn from_windows(code: u32) -> Self {
        let code = if code >> 16 == 0x8007 {
            code & 0xFFFF
        } else {
            code
        };
        let error = Self {
            code: Some(code),
            ..Self::new(ErrorKind::from_windows(code))
        };
        // Only Windows knows the texts. Elsewhere the number would be looked up as an errno, which is nonsense.
        if cfg!(windows) {
            error.with_text(system_text(code))
        } else {
            error
        }
    }

    /// Adds the item the error is about.
    pub fn at(mut self, location: &Location) -> Self {
        self.location = Some(Box::new(location.clone()));
        self
    }

    /// Adds the item the error is about, unless it already names one.
    pub fn or_at(self, location: &Location) -> Self {
        if self.location.is_some() {
            self
        } else {
            self.at(location)
        }
    }

    /// Adds the text of the system, the server or the library.
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into().into_boxed_str());
        self
    }

    /// What the UI should act on.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The item it is about, if known.
    pub fn location(&self) -> Option<&Location> {
        self.location.as_deref()
    }

    /// The system's error code: a Win32 code on Windows, an errno elsewhere. For S3 the HTTP status.
    ///
    /// Tells apart what the kinds don't. 21: no disk in the drive. 19: write-protected. 223: too large for the file
    /// system. 1392 and 1393: damaged. Those are Win32 codes.
    pub fn code(&self) -> Option<u32> {
        self.code
    }

    /// The text of the system, the server or the library, without the code.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Whether the operation was stopped on request, which is not a failure.
    pub fn is_cancelled(&self) -> bool {
        self.kind == ErrorKind::Cancelled
    }

    /// Sets the code, for backends whose codes are not Win32 codes.
    pub fn with_code(mut self, code: u32) -> Self {
        self.code = Some(code);
        self
    }
}

fn system_text(code: u32) -> String {
    let text = io::Error::from_raw_os_error(code as i32).to_string();
    // The standard library appends " (os error 5)". The code has its own field.
    match text.rfind(" (os error") {
        Some(at) => text[..at].trim_end().to_owned(),
        None => text,
    }
}

impl ErrorKind {
    /// What a Win32 error code means for a person.
    pub fn from_windows(code: u32) -> Self {
        match code {
            // FILE, PATH, INVALID_DRIVE, BAD_NET_NAME (no such share), DELETE_PENDING, NO_SUCH_DEVICE
            2 | 3 | 15 | 67 | 303 | 433 => Self::NotFound,
            // ACCESS_DENIED, WRITE_PROTECT, NETWORK_ACCESS_DENIED, PRIVILEGE_NOT_HELD, ELEVATION_REQUIRED
            5 | 19 | 65 | 1314 | 740 => Self::AccessDenied,
            // SHARING, LOCK, BUSY, USER_MAPPED_FILE
            32 | 33 | 170 | 1224 => Self::InUse,
            80 | 183 => Self::AlreadyExists,
            // HANDLE_DISK_FULL, DISK_FULL, NOT_ENOUGH_QUOTA, DISK_QUOTA_EXCEEDED
            39 | 112 | 1816 | 1295 => Self::NoSpace,
            // NOT_READY, REM_NOT_LIST, BAD_NETPATH, DEV_NOT_EXIST, UNEXP_NET_ERR, NETNAME_DELETED, SEM_TIMEOUT,
            // DEVICE_NOT_CONNECTED, DEVICE_REMOVED, CONNECTION_*, NETWORK/HOST_UNREACHABLE, NO_NET_OR_BAD_PATH,
            // the cloud file provider is not running, or has no network
            21 | 51 | 53 | 55 | 59 | 64 | 121 | 1167 | 1617 | 1225 | 1231 | 1232 | 1236 | 1203
            | 1222 | 362 | 397 => Self::Offline,
            // OPERATION_ABORTED, CANCELLED, REQUEST_ABORTED
            995 | 1223 | 1235 => Self::Cancelled,
            // INVALID_FUNCTION, NOT_SAME_DEVICE, NOT_SUPPORTED, CALL_NOT_IMPLEMENTED
            1 | 17 | 50 | 120 => Self::Unsupported,
            111 | 206 => Self::TooLong,
            // INVALID_PASSWORD, ACCOUNT_RESTRICTION, LOGON_FAILURE, PASSWORD_EXPIRED, ACCOUNT_DISABLED, LOGON_TYPE,
            // SESSION_CREDENTIAL_CONFLICT, NO_SUCH_LOGON_SESSION, LOCKED_OUT, PASSWORD_MUST_CHANGE
            86 | 1326 | 1327 | 1330 | 1331 | 1385 | 1219 | 1312 | 1909 | 1907 => Self::Auth,
            _ => Self::Other,
        }
    }

    /// The closest kind for a standard library error without a system code.
    fn from_io(kind: io::ErrorKind) -> Self {
        match kind {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Self::AccessDenied
            }
            io::ErrorKind::ResourceBusy | io::ErrorKind::ExecutableFileBusy => Self::InUse,
            io::ErrorKind::AlreadyExists => Self::AlreadyExists,
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::NoSpace,
            io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::NetworkDown
            | io::ErrorKind::TimedOut => Self::Offline,
            io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices => Self::Unsupported,
            io::ErrorKind::InvalidFilename => Self::TooLong,
            _ => Self::Other,
        }
    }

    fn to_io(self) -> io::ErrorKind {
        match self {
            Self::NotFound => io::ErrorKind::NotFound,
            Self::AccessDenied | Self::Auth => io::ErrorKind::PermissionDenied,
            Self::InUse => io::ErrorKind::ResourceBusy,
            Self::AlreadyExists => io::ErrorKind::AlreadyExists,
            Self::NoSpace => io::ErrorKind::StorageFull,
            Self::Offline => io::ErrorKind::NotConnected,
            Self::Unsupported => io::ErrorKind::Unsupported,
            Self::TooLong => io::ErrorKind::InvalidFilename,
            // Not `Interrupted`: `io::copy` and friends would silently try again.
            Self::Cancelled | Self::Other => io::ErrorKind::Other,
        }
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self::new(kind)
    }
}

/// A Bex error that travelled through `Read` or `Write` comes out unchanged. Anything else is classified.
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        if let Some(code) = e.raw_os_error() {
            if cfg!(windows) {
                return Self::from_windows(code as u32);
            }
            let kind = ErrorKind::from_io(e.kind());
            return Self {
                code: Some(code as u32),
                ..Self::new(kind)
            }
            .with_text(system_text(code as u32));
        }
        let kind = ErrorKind::from_io(e.kind());
        match e.downcast::<Error>() {
            Ok(ours) => ours,
            Err(e) => Self::new(kind).with_text(e.to_string()),
        }
    }
}

/// For `Read` and `Write` implementations of backends. [`Error::from`] gets the original back.
impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        io::Error::new(e.kind.to_io(), e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.kind)?;
        if let Some(text) = &self.text {
            write!(f, ": {text}")?;
        }
        if let Some(code) = self.code {
            write!(f, " ({code})")?;
        }
        if let Some(location) = &self.location {
            write!(f, " at {location}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_codes() {
        for (code, kind) in [
            (2, ErrorKind::NotFound),
            (3, ErrorKind::NotFound),
            (5, ErrorKind::AccessDenied),
            (32, ErrorKind::InUse),
            (53, ErrorKind::Offline),
            (112, ErrorKind::NoSpace),
            (183, ErrorKind::AlreadyExists),
            (206, ErrorKind::TooLong),
            (1326, ErrorKind::Auth),
            (87, ErrorKind::Other),
        ] {
            assert_eq!(Error::from_windows(code).kind(), kind, "{code}");
            let wrapped = Error::from_windows(0x8007_0000 | code);
            assert_eq!((wrapped.kind(), wrapped.code()), (kind, Some(code)));
        }
        assert_eq!(Error::from_windows(0x8031_0000).code(), Some(0x8031_0000)); // BitLocker: not a Win32 code
    }

    #[test]
    fn survives_a_trip_through_io() {
        let at = Location::parse(r"C:\a").unwrap();
        let error = Error::from_windows(112).at(&at).with_text("full");
        let io: io::Error = error.clone().into();
        assert_eq!(io.kind(), io::ErrorKind::StorageFull);
        assert_eq!(Error::from(io), error);
    }

    #[test]
    fn from_the_standard_library() {
        let missing = Error::from(std::fs::File::open("/no/such/file").unwrap_err());
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        assert!(missing.code().is_some());
        assert!(!missing.text().unwrap().contains("os error"), "{missing}");
        assert_eq!(
            Error::from(io::Error::new(io::ErrorKind::TimedOut, "slow")).kind(),
            ErrorKind::Offline
        );
    }

    #[test]
    fn small_enough_to_return() {
        assert!(size_of::<Error>() <= 40, "{}", size_of::<Error>());
    }
}
