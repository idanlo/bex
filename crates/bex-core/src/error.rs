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
    /// It isn't the version that was asked for any more: somebody changed it since.
    Changed,
    /// Anything else. Show the system's text and code.
    Other,
}

/// Why, where the kind alone would give the wrong message or the wrong buttons.
///
/// This is the one table from causes to texts: each reason stands for one row of ux-spec.md, and no caller compares
/// codes or texts to find out. An error without a reason gets the message of its [`ErrorKind`].
///
/// | Reason | Kind | Who finds out | Text in ux-spec.md |
/// | --- | --- | --- | --- |
/// | [`ReadOnly`](Self::ReadOnly) | `AccessDenied` | backends | 13, "Read-only": "Change it anyway" |
/// | [`BeingDeleted`](Self::BeingDeleted) | `AccessDenied` | Windows, only from its inner code | 13, "Being deleted" |
/// | [`WriteProtected`](Self::WriteProtected) | `AccessDenied` | Windows, 19 | none yet: "No permission" would offer what can't help |
/// | [`NeedsAdmin`](Self::NeedsAdmin) | `AccessDenied` | Windows, 740 and 1314 | 13, "No permission" |
/// | [`TooLarge`](Self::TooLarge) | `NoSpace` | Windows, 223 | 13, "Too large for the drive" |
/// | [`BadName`](Self::BadName) | `Other` | Windows, 123 | 13, "Name not allowed" |
/// | [`NoDisk`](Self::NoDisk) | `Offline` | Windows, 21 | 20, "Drive not ready" |
/// | [`Locked`](Self::Locked) | `AccessDenied` | Windows, BitLocker | 20, "BitLocker" |
/// | [`Damaged`](Self::Damaged) | `Other` | Windows, 23, 1392, 1393; archives | 14 and 20, "Damaged" |
/// | [`NeedsPassword`](Self::NeedsPassword) | `Auth` | archives | 14, "Encrypted" |
/// | [`WrongPassword`](Self::WrongPassword) | `Auth` | archives | 14, "Wrong password" |
/// | [`MissingPart`](Self::MissingPart) | `NotFound` | archives | 14, "Missing part" |
/// | [`WrongKey`](Self::WrongKey) | `Auth` | S3 | 15, "Wrong key" |
/// | [`WrongSecret`](Self::WrongSecret) | `Auth` | S3 | 15, "Wrong secret" |
/// | [`SessionExpired`](Self::SessionExpired) | `Auth` | S3 | 15, "Sign-in expired" |
/// | [`ClockSkew`](Self::ClockSkew) | `Auth` | S3 | 15, "Clock is wrong" |
/// | [`NoSuchBucket`](Self::NoSuchBucket) | `NotFound` | S3 | 15, "No such bucket" |
/// | [`BadCertificate`](Self::BadCertificate) | `Offline` | S3 | 15, "Untrusted certificate" |
/// | [`Busy`](Self::Busy) | `Offline` | S3 | 15, "Slow down" |
/// | [`Archived`](Self::Archived) | `AccessDenied` | S3 | 15, Glacier: "Restore…" |
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Reason {
    /// The item is marked read-only. [`Backend::set_meta`](crate::backend::Backend::set_meta) can change that.
    ReadOnly,
    /// It is deleted already, and goes when the last who has it open closes it. Nobody can open it until then, and no
    /// administrator can change that.
    BeingDeleted,
    /// The whole disk is: a switch on the card, or a disc.
    WriteProtected,
    /// It would work as an administrator.
    NeedsAdmin,
    /// The file is larger than this file system allows, as FAT32 does above 4 GB. There may be plenty of room.
    TooLarge,
    /// This place doesn't accept the name.
    BadName,
    /// There is no disk in the drive.
    NoDisk,
    /// BitLocker has the drive locked.
    Locked,
    /// The disk or the archive is damaged.
    Damaged,
    /// The content is encrypted and nobody gave a password.
    NeedsPassword,
    /// The password doesn't open the archive. A share that refuses a sign-in is `Auth` without a reason.
    WrongPassword,
    /// A part of a split archive isn't there. [`Error::location`] says which one.
    MissingPart,
    /// S3 doesn't know the access key.
    WrongKey,
    /// The secret doesn't belong to the access key.
    WrongSecret,
    /// The session has ended: sign in again.
    SessionExpired,
    /// This PC's clock is too far off for signed requests. [`Error::code`] has how many minutes.
    ClockSkew,
    /// There is no bucket with that name.
    NoSuchBucket,
    /// Windows doesn't trust the server's certificate.
    BadCertificate,
    /// The server asks to slow down. The backend has tried again for a while already.
    Busy,
    /// The object is in cold storage and has to be restored first, which takes hours.
    Archived,
}

impl Reason {
    /// The kind an error with this reason has.
    pub fn kind(self) -> ErrorKind {
        match self {
            Self::ReadOnly
            | Self::BeingDeleted
            | Self::WriteProtected
            | Self::NeedsAdmin
            | Self::Locked
            | Self::Archived => ErrorKind::AccessDenied,
            Self::TooLarge => ErrorKind::NoSpace,
            Self::NoDisk | Self::BadCertificate | Self::Busy => ErrorKind::Offline,
            Self::BadName | Self::Damaged => ErrorKind::Other,
            Self::NeedsPassword
            | Self::WrongPassword
            | Self::WrongKey
            | Self::WrongSecret
            | Self::SessionExpired
            | Self::ClockSkew => ErrorKind::Auth,
            Self::MissingPart | Self::NoSuchBucket => ErrorKind::NotFound,
        }
    }

    /// The reason behind a Win32 error code or an `HRESULT`, for the codes that have one.
    fn from_windows(code: u32) -> Option<Self> {
        Some(match code {
            19 => Self::WriteProtected,
            21 => Self::NoDisk,
            // CRC, FILE_CORRUPT, DISK_CORRUPT
            23 | 1392 | 1393 => Self::Damaged,
            123 => Self::BadName,
            223 => Self::TooLarge,
            // ELEVATION_REQUIRED, PRIVILEGE_NOT_HELD
            740 | 1314 => Self::NeedsAdmin,
            0x8031_0000 => Self::Locked, // FVE_E_LOCKED_VOLUME
            _ => return None,
        })
    }
}

/// An error with everything needed to tell a person about it.
///
/// The parts are facts, not messages. What people read is written by the UI from [`reason`](Self::reason), or
/// [`kind`](Self::kind) where there is none, and [`location`](Self::location). `Display` is for logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    reason: Option<Reason>,
    code: Option<u32>,
    location: Option<Box<Location>>,
    text: Option<Box<str>>,
}

impl Error {
    /// An error of a kind, with nothing else known. Allocates nothing.
    pub fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            reason: None,
            code: None,
            location: None,
            text: None,
        }
    }

    /// An error of the kind that belongs to a reason.
    pub fn because(reason: Reason) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new(reason.kind())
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
        let reason = Reason::from_windows(code);
        let error = Self {
            code: Some(code),
            reason,
            ..Self::new(reason.map_or_else(|| ErrorKind::from_windows(code), Reason::kind))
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

    /// Why, if that is known and the kind doesn't say it.
    pub fn reason(&self) -> Option<Reason> {
        self.reason
    }

    /// The item it is about, if known.
    pub fn location(&self) -> Option<&Location> {
        self.location.as_deref()
    }

    /// The system's error code: a Win32 code on Windows, an errno elsewhere. For S3 the HTTP status.
    ///
    /// For the log and "Copy details". What a message depends on is in [`reason`](Self::reason).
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

    /// Adds the reason, for callers that know more than the code says. The kind stays as it is.
    pub fn with_reason(mut self, reason: Reason) -> Self {
        self.reason = Some(reason);
        self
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
            Self::Cancelled | Self::Changed | Self::Other => io::ErrorKind::Other,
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
        if let Some(reason) = self.reason {
            write!(f, ", {reason:?}")?;
        }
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
    }

    #[test]
    fn reasons_behind_windows_codes() {
        for (code, kind, reason) in [
            (5, ErrorKind::AccessDenied, None),
            (19, ErrorKind::AccessDenied, Some(Reason::WriteProtected)),
            (21, ErrorKind::Offline, Some(Reason::NoDisk)),
            (112, ErrorKind::NoSpace, None),
            (123, ErrorKind::Other, Some(Reason::BadName)),
            (223, ErrorKind::NoSpace, Some(Reason::TooLarge)),
            (740, ErrorKind::AccessDenied, Some(Reason::NeedsAdmin)),
            (1326, ErrorKind::Auth, None), // a share asks for a sign-in: not the text for archives
            (1392, ErrorKind::Other, Some(Reason::Damaged)),
            // BitLocker's is not a Win32 code.
            (0x8031_0000, ErrorKind::AccessDenied, Some(Reason::Locked)),
        ] {
            let error = Error::from_windows(code);
            assert_eq!((error.kind(), error.reason()), (kind, reason), "{code}");
            assert_eq!(error.code(), Some(code));
        }
        let expired = Error::because(Reason::SessionExpired).with_code(403);
        assert_eq!(expired.kind(), ErrorKind::Auth);
        assert_eq!(expired.to_string(), "Auth, SessionExpired (403)");
        let io: io::Error = expired.clone().into();
        assert_eq!(Error::from(io), expired);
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
