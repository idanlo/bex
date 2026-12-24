//! What went wrong, exactly, and what to tell the person.

use std::{fmt::Write as _, sync::Arc};

use bex_core::error::{Error, ErrorKind, Reason};
use bex_settings::{Connection, SignIn, Trust};

use crate::{certificate::ServerCertificate, evidence::Evidence};

/// What went wrong with a connection or a request, in more detail than [`ErrorKind`] has.
///
/// Every error of this crate carries one: [`Problem::of`] gets it back from an [`Error`], wherever that came through. Those
/// that have a [`Reason`] have that too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Problem {
    /// There are no keys: the profile has none, the variables are not set, or the saved secret is gone.
    NoSignIn,
    /// The profile gets its keys from the AWS CLI, which isn't on this PC.
    NoAwsCli,
    /// The server doesn't know the access key ID.
    WrongKey,
    /// The secret doesn't belong to the access key ID.
    WrongSecret,
    /// Temporary keys are out of date.
    SignInExpired,
    /// This PC's clock is too far from the server's.
    ClockWrong {
        /// How far it is ahead of the server. Negative: behind. 0: unknown.
        seconds: i64,
    },
    /// The keys are fine, but may not do this.
    NoAccess,
    /// No bucket with that name.
    NoSuchBucket,
    /// No such object or folder.
    NotFound,
    /// The endpoint's name can't be looked up.
    HostUnknown,
    /// Somebody is there, and refuses connections at this port.
    ConnectionRefused,
    /// There is no way to the server.
    CantConnect,
    /// The server, or something before it, doesn't answer.
    NoAnswer,
    /// The server answers, but not within the time a test may take.
    TooSlow,
    /// The connection broke, also when tried again.
    Disconnected,
    /// The proxy can't be used or doesn't let us through.
    Proxy,
    /// The server's certificate is not signed by anyone we trust.
    CertificateUntrusted,
    /// The server sent its certificate without that of whoever issued it, and this PC doesn't have that either. Other
    /// programs fetch it by themselves. Bex does when somebody asks for it: [`S3::fetch`](crate::S3::fetch).
    CertificateIssuerMissing,
    /// The server's certificate is for another name.
    CertificateName,
    /// The server's certificate is no longer valid, or not yet.
    CertificateExpired,
    /// Encryption couldn't be agreed on.
    Tls,
    /// The endpoint says `https`, but the server speaks plain `http`.
    PlainHttp,
    /// The server asked us to slow down, for longer than we were willing to wait.
    Busy,
    /// The server failed, also when tried again.
    ServerError,
    /// The object is in an archive and has to be restored before it can be read.
    Archived,
    /// Something with that name is there already.
    AlreadyExists,
    /// The object was replaced while it was being read.
    Changed,
    /// The server is full, or a quota is used up.
    NoSpace,
    /// The key is longer than 1,024 bytes.
    TooLong,
    /// The bucket is in another region, and the server doesn't say in which.
    WrongRegion,
    /// Whatever answers there isn't S3.
    NotS3,
    /// The file with the certificate to trust can't be opened.
    NoCertificateFile,
    /// The file with the certificate to trust has none in it.
    NotACertificate,
    /// The settings of the connection can't work: a bad address, for example.
    Settings,
    /// The server, or S3, can't do that.
    Unsupported,
    /// Stopped on request.
    Cancelled,
    /// Anything else. The error's text has the server's words.
    Other,
}

/// All but `ClockWrong`, with the word that stands for each in an error's text.
const WORDS: &[(Problem, &str)] = &[
    (Problem::NoSignIn, "NoSignIn"),
    (Problem::NoAwsCli, "NoAwsCli"),
    (Problem::WrongKey, "WrongKey"),
    (Problem::WrongSecret, "WrongSecret"),
    (Problem::SignInExpired, "SignInExpired"),
    (Problem::NoAccess, "NoAccess"),
    (Problem::NoSuchBucket, "NoSuchBucket"),
    (Problem::NotFound, "NotFound"),
    (Problem::HostUnknown, "HostUnknown"),
    (Problem::ConnectionRefused, "ConnectionRefused"),
    (Problem::CantConnect, "CantConnect"),
    (Problem::NoAnswer, "NoAnswer"),
    (Problem::TooSlow, "TooSlow"),
    (Problem::Disconnected, "Disconnected"),
    (Problem::Proxy, "Proxy"),
    (Problem::CertificateUntrusted, "CertificateUntrusted"),
    (
        Problem::CertificateIssuerMissing,
        "CertificateIssuerMissing",
    ),
    (Problem::CertificateName, "CertificateName"),
    (Problem::CertificateExpired, "CertificateExpired"),
    (Problem::Tls, "Tls"),
    (Problem::PlainHttp, "PlainHttp"),
    (Problem::Busy, "Busy"),
    (Problem::ServerError, "ServerError"),
    (Problem::Archived, "Archived"),
    (Problem::AlreadyExists, "AlreadyExists"),
    (Problem::Changed, "Changed"),
    (Problem::NoSpace, "NoSpace"),
    (Problem::TooLong, "TooLong"),
    (Problem::WrongRegion, "WrongRegion"),
    (Problem::NotS3, "NotS3"),
    (Problem::NoCertificateFile, "NoCertificateFile"),
    (Problem::NotACertificate, "NotACertificate"),
    (Problem::Settings, "Settings"),
    (Problem::Unsupported, "Unsupported"),
    (Problem::Cancelled, "Cancelled"),
    (Problem::Other, "Other"),
];
const CLOCK: &str = "ClockWrong";

/// What was being done when something went wrong. Decides which permission a sentence asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Listing the buckets.
    ListBuckets,
    /// Listing a bucket or a folder.
    List,
    /// Opening or downloading.
    Read,
    /// Uploading, copying to here, a new folder.
    Write,
    /// Deleting.
    Delete,
}

impl Problem {
    /// The problem behind an error that came from this crate. `None` for errors from elsewhere.
    pub fn of(error: &Error) -> Option<Self> {
        if error.is_cancelled() {
            return Some(Self::Cancelled);
        }
        let text = error.text()?;
        let word = text.split_once(": ").map_or(text, |(word, _)| word);
        if let Some(seconds) = word.strip_prefix(CLOCK) {
            return Some(Self::ClockWrong {
                seconds: seconds.parse().ok()?,
            });
        }
        WORDS
            .iter()
            .find(|(_, name)| *name == word)
            .map(|(problem, _)| *problem)
    }

    /// The nearest kind that the rest of Bex knows.
    pub fn kind(self) -> ErrorKind {
        match self {
            Self::NoSignIn
            | Self::NoAwsCli
            | Self::WrongKey
            | Self::WrongSecret
            | Self::SignInExpired
            | Self::ClockWrong { .. } => ErrorKind::Auth,
            Self::NoAccess | Self::Archived => ErrorKind::AccessDenied,
            Self::NoSuchBucket | Self::NotFound => ErrorKind::NotFound,
            Self::HostUnknown
            | Self::ConnectionRefused
            | Self::CantConnect
            | Self::NoAnswer
            | Self::TooSlow
            | Self::Disconnected
            | Self::Proxy
            | Self::CertificateUntrusted
            | Self::CertificateIssuerMissing
            | Self::CertificateName
            | Self::CertificateExpired
            | Self::Tls
            | Self::PlainHttp
            | Self::Busy
            | Self::ServerError => ErrorKind::Offline,
            Self::AlreadyExists => ErrorKind::AlreadyExists,
            Self::NoSpace => ErrorKind::NoSpace,
            Self::TooLong => ErrorKind::TooLong,
            Self::Unsupported => ErrorKind::Unsupported,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::Changed => ErrorKind::Changed,
            Self::WrongRegion
            | Self::NotS3
            | Self::NoCertificateFile
            | Self::NotACertificate
            | Self::Settings
            | Self::Other => ErrorKind::Other,
        }
    }

    /// The same for the reason, where there is one.
    pub fn reason(self) -> Option<Reason> {
        Some(match self {
            Self::WrongKey => Reason::WrongKey,
            Self::WrongSecret => Reason::WrongSecret,
            Self::SignInExpired => Reason::SessionExpired,
            Self::ClockWrong { .. } => Reason::ClockSkew,
            Self::NoSuchBucket => Reason::NoSuchBucket,
            Self::CertificateUntrusted
            | Self::CertificateIssuerMissing
            | Self::CertificateName
            | Self::CertificateExpired => Reason::BadCertificate,
            Self::Busy => Reason::Busy,
            Self::Archived => Reason::Archived,
            _ => return None,
        })
    }

    /// Whether the server's certificate was refused. Then there is one to look at, and to accept.
    pub fn is_about_certificate(self) -> bool {
        matches!(
            self,
            Self::CertificateUntrusted
                | Self::CertificateIssuerMissing
                | Self::CertificateName
                | Self::CertificateExpired
        )
    }

    /// Whether the person should edit the connection, rather than try again or fix something else.
    pub fn is_about_settings(self) -> bool {
        matches!(
            self,
            Self::NoSignIn
                | Self::NoAwsCli
                | Self::WrongKey
                | Self::WrongSecret
                | Self::NoAccess
                | Self::NoSuchBucket
                | Self::HostUnknown
                | Self::CertificateUntrusted
                | Self::CertificateIssuerMissing
                | Self::CertificateName
                | Self::Tls
                | Self::PlainHttp
                | Self::Proxy
                | Self::WrongRegion
                | Self::NotS3
                | Self::NoCertificateFile
                | Self::NotACertificate
                | Self::Settings
        )
    }

    /// The sentence to show: the texts of ux-spec.md, section 15, and in the same tone where it has none.
    pub fn explain(self, connection: &Connection, bucket: &str, action: Action) -> String {
        let host = host_name(connection);
        let mut out = String::new();
        // Writing to a `String` doesn't fail.
        let _ = match self {
            Self::NoSignIn => match &connection.sign_in {
                SignIn::Profile(name) => write!(
                    out,
                    "The profile {name} has no keys that Bex can use. Look in .aws\\credentials."
                ),
                SignIn::AccessKey(_) => write!(
                    out,
                    "There's no secret key saved for this location. Enter it again."
                ),
                SignIn::Environment => write!(
                    out,
                    "AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are not set on this PC."
                ),
                SignIn::None => write!(
                    out,
                    "This needs a sign-in, and this location is set to use none."
                ),
            },
            Self::NoAwsCli => {
                let name = match &connection.sign_in {
                    SignIn::Profile(name) => name.as_str(),
                    _ => "",
                };
                write!(
                    out,
                    "The profile {name} signs in through the AWS CLI, which isn't installed on this PC."
                )
            }
            Self::WrongKey => write!(out, "S3 doesn't recognize this access key."),
            Self::WrongSecret => write!(out, "The secret key doesn't match the access key."),
            Self::SignInExpired => match &connection.sign_in {
                SignIn::Profile(name) => write!(
                    out,
                    "The sign-in for profile {name} has expired. Run aws sso login --profile {name} and try again."
                ),
                _ => write!(out, "The sign-in has expired. Get new keys and try again."),
            },
            Self::ClockWrong { seconds } => {
                let off = clock_text(seconds);
                write!(
                    out,
                    "This PC's clock is {off} off, so S3 refuses to sign in. Set the time and try again."
                )
            }
            Self::NoAccess => {
                let who = match &connection.sign_in {
                    SignIn::Profile(name) => format!("The profile {name}"),
                    SignIn::None => "Someone who isn't signed in".into(),
                    _ => "This access key".into(),
                };
                let (what, permission) = match action {
                    Action::ListBuckets => {
                        return format!("{who} can't list buckets. Type a bucket name to open it.");
                    }
                    Action::List => ("list this bucket", "s3:ListBucket"),
                    Action::Read => ("read this", "s3:GetObject"),
                    Action::Write => ("change objects here", "s3:PutObject"),
                    Action::Delete => ("delete this", "s3:DeleteObject"),
                };
                write!(out, "{who} can't {what}. Ask for {permission} on {bucket}.")
            }
            Self::NoSuchBucket => write!(out, "There's no bucket named {bucket} at {host}."),
            Self::NotFound => write!(out, "It isn't there any more."),
            Self::ConnectionRefused => write!(
                out,
                "{host} refuses connections. Check the port in the endpoint, and whether the S3 server is running."
            ),
            Self::HostUnknown | Self::CantConnect | Self::NoAnswer | Self::Disconnected => {
                write!(out, "Can't reach {host}. Check the network or VPN.")
            }
            Self::TooSlow => write!(
                out,
                "{host} takes too long to answer. Try again in a moment."
            ),
            Self::Proxy => write!(
                out,
                "Can't reach {host} through the proxy. Check the proxy."
            ),
            Self::CertificateIssuerMissing if let Trust::File(path) = &connection.trust => write!(
                out,
                "Bex can't get from the certificate for {host} to the one in {}: one in between is missing, or it is the wrong file. Ask IT for one file with all certificates above the server's.",
                path.display()
            ),
            Self::CertificateUntrusted if let Trust::File(path) = &connection.trust => {
                write!(
                    out,
                    "The certificate for {host} isn't signed by the one in {}.",
                    path.display()
                )
            }
            Self::CertificateUntrusted => {
                write!(out, "The certificate for {host} isn't trusted by Windows.")
            }
            Self::CertificateIssuerMissing => write!(
                out,
                "The certificate for {host} can't be checked: a certificate above it is missing on this PC, and the server doesn't send it."
            ),
            Self::CertificateName => {
                write!(out, "The certificate of this server isn't for {host}.")
            }
            Self::CertificateExpired => write!(out, "The certificate for {host} has expired."),
            Self::Tls => write!(out, "Can't make a secure connection to {host}."),
            // Somebody in between can answer like that too, so a server that is known gets no advice to follow them.
            Self::PlainHttp
                if !connection.accepted.is_empty()
                    || matches!(connection.trust, Trust::File(_)) =>
            {
                write!(
                    out,
                    "{host} answers without encryption now. Somebody may be between this PC and the server. Ask IT."
                )
            }
            Self::PlainHttp => write!(
                out,
                "{host} doesn't use encryption. If IT says that this is right, start the endpoint with http://. Then everybody on the network in between can read and change what is transferred."
            ),
            Self::Busy => write!(out, "S3 is busy. Try again in a few minutes."),
            Self::ServerError => write!(out, "{host} had a problem of its own. Try again."),
            Self::Archived => write!(
                out,
                "This object is archived. Restoring it takes hours and may cost money."
            ),
            Self::AlreadyExists => write!(out, "Something with that name is there already."),
            Self::Changed => write!(out, "The object was replaced while it was being read."),
            Self::NoSpace => write!(out, "{host} has no room left."),
            Self::TooLong => write!(
                out,
                "The name is too long for S3, together with its folders."
            ),
            Self::WrongRegion => write!(out, "The bucket is in another region. Set the region."),
            Self::NotS3 => write!(out, "{host} doesn't answer like S3. Check the endpoint."),
            Self::NoCertificateFile | Self::NotACertificate => {
                let file = match &connection.trust {
                    Trust::File(path) => path.display().to_string(),
                    _ => match &connection.sign_in {
                        SignIn::Profile(name) => {
                            format!("the ca_bundle of the profile {name}")
                        }
                        _ => "the file in AWS_CA_BUNDLE".into(),
                    },
                };
                if self == Self::NoCertificateFile {
                    write!(
                        out,
                        "Can't open {file}, which has the certificate to trust."
                    )
                } else {
                    write!(
                        out,
                        "There's no certificate in {file}. Choose a .pem, .crt or .cer file."
                    )
                }
            }
            Self::Settings => write!(out, "The settings of this location can't be used."),
            Self::Unsupported => write!(out, "{host} can't do that."),
            Self::Cancelled => write!(out, "Stopped."),
            Self::Other => write!(out, "S3 refused."),
        };
        out
    }
}

/// The server's name as people know it.
pub(crate) fn host_name(connection: &Connection) -> String {
    let Some(endpoint) = connection.endpoint.as_deref().filter(|e| !e.is_empty()) else {
        return "Amazon S3".into();
    };
    let host = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host); // not for showing, and no good anyway
    host.split('/').next().unwrap_or(host).to_owned()
}

fn clock_text(seconds: i64) -> String {
    let some = |n: u64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match seconds.unsigned_abs() {
        0 => "too far".into(),
        s @ 1..60 => some(s, "second"),
        s @ 60..7200 => some((s + 30) / 60, "minute"),
        s @ 7200..172_800 => some((s + 1800) / 3600, "hour"),
        s => some((s + 43_200) / 86_400, "day"),
    }
}

/// A failed request, with what is needed to decide what to do next. Becomes an [`Error`] on the way out.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fault {
    pub problem: Problem,
    /// The HTTP status, or 0 if there was no answer.
    pub status: u16,
    /// S3's word for it: `NoSuchKey`.
    pub code: String,
    /// The words of the server or the system.
    pub message: String,
    /// The region that would be right.
    pub region: Option<String>,
    /// An earlier try of the same request ended without an answer. The server may have done what it was asked for, and
    /// refuse now for that reason.
    pub unheard: bool,
    /// The one that was refused, if that is the problem.
    pub certificate: Option<Arc<ServerCertificate>>,
    /// How far the connection got, if there is no encryption for another reason.
    pub evidence: Option<Arc<Evidence>>,
}

pub(crate) type Result<T, E = Fault> = std::result::Result<T, E>;

impl Fault {
    pub fn new(problem: Problem, message: impl Into<String>) -> Self {
        Self {
            problem,
            status: 0,
            code: String::new(),
            message: message.into(),
            region: None,
            unheard: false,
            certificate: None,
            evidence: None,
        }
    }

    /// From what the server said. `skew` is how far our clock is ahead of the server's.
    pub fn from_server(status: u16, code: String, message: String, skew: i64) -> Self {
        let problem = match (status, code.as_str()) {
            (_, "InvalidAccessKeyId") => Problem::WrongKey,
            (_, "SignatureDoesNotMatch") => Problem::WrongSecret,
            (
                _,
                "ExpiredToken" | "ExpiredTokenException" | "TokenRefreshRequired" | "InvalidToken",
            ) => Problem::SignInExpired,
            (_, "RequestTimeTooSkewed" | "RequestExpired") => Problem::ClockWrong { seconds: skew },
            (_, "AccessDenied" | "AllAccessDisabled" | "AccountProblem") => Problem::NoAccess,
            (_, "InternalError") => Problem::ServerError,
            (_, "NoSuchBucket" | "InvalidBucketName") => Problem::NoSuchBucket,
            (_, "NoSuchKey" | "NoSuchUpload" | "NoSuchVersion") => Problem::NotFound,
            (_, "InvalidObjectState") => Problem::Archived,
            (_, "BucketAlreadyExists" | "BucketAlreadyOwnedByYou") => Problem::AlreadyExists,
            (_, "KeyTooLongError" | "KeyTooLong") => Problem::TooLong,
            (
                _,
                "QuotaExceeded"
                | "XMinioStorageFull"
                | "InsufficientStorage"
                | "XMinioAdminBucketQuotaExceeded",
            )
            | (507, _) => Problem::NoSpace,
            (
                _,
                "SlowDown"
                | "SlowDownRead"
                | "SlowDownWrite"
                | "RequestLimitExceeded"
                | "Throttling"
                | "TooManyRequests"
                | "ServiceUnavailable",
            )
            | (429 | 503, _) => Problem::Busy,
            (
                _,
                "PermanentRedirect"
                | "TemporaryRedirect"
                | "AuthorizationHeaderMalformed"
                | "IllegalLocationConstraintException",
            )
            | (301 | 302 | 307 | 308, _) => Problem::WrongRegion,
            (_, "NotImplemented" | "MethodNotAllowed" | "XNotImplemented") | (405 | 501, _) => {
                Problem::Unsupported
            }
            (412, _) | (409, "ConditionalRequestConflict") => Problem::Changed,
            (401 | 403, _) => Problem::NoAccess,
            (404, _) => Problem::NotFound,
            (500.., _) => Problem::ServerError,
            _ => Problem::Other,
        };
        Self {
            problem,
            status,
            code,
            message,
            region: None,
            unheard: false,
            certificate: None,
            evidence: None,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.problem == Problem::Cancelled
    }

    /// What to call it when there is no point in trying again. A server that closes the connection each time it is
    /// greeted is there: it is the encryption that doesn't work out, and not the network.
    pub fn in_the_end(self) -> Self {
        if self.problem == Problem::Disconnected && self.evidence.is_some() {
            return Self {
                problem: Problem::Tls,
                ..self
            };
        }
        self
    }
}

impl From<Problem> for Fault {
    fn from(problem: Problem) -> Self {
        Self::new(problem, "")
    }
}

impl From<Fault> for Error {
    fn from(fault: Fault) -> Self {
        let error = Error::new(fault.problem.kind());
        if fault.is_cancelled() {
            return error;
        }
        let error = match fault.problem.reason() {
            Some(reason) => error.with_reason(reason),
            None => error,
        };
        let word = match fault.problem {
            Problem::ClockWrong { seconds } => format!("{CLOCK}{seconds:+}"),
            problem => WORDS
                .iter()
                .find(|(p, _)| *p == problem)
                .map_or("Other", |(_, word)| word)
                .to_owned(),
        };
        let parts = [&word, &fault.code, &fault.message];
        let parts: Vec<_> = parts.iter().filter(|p| !p.is_empty()).collect();
        let text: Vec<_> = parts.iter().map(|part| part.as_str()).collect();
        let error = error.with_text(text.join(": "));
        match (fault.problem, fault.status) {
            (Problem::ClockWrong { seconds: 0 }, _) => error, // unknown
            // Not the status: see `Reason::ClockSkew`.
            (Problem::ClockWrong { seconds }, _) => {
                let minutes = (seconds.unsigned_abs() + 30) / 60;
                error.with_code(u32::try_from(minutes).unwrap_or(u32::MAX))
            }
            (_, 0) => error,
            (_, status) => error.with_code(status.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection() -> Connection {
        serde_json::from_str(
            r#"{"id": "a", "name": "n", "region": "r", "sign_in": {"profile": "dc1-readonly"},
                "endpoint": "https://s3.dc1.example.internal"}"#,
        )
        .unwrap()
    }

    #[test]
    fn a_problem_survives_the_trip_through_an_error() {
        for (problem, _) in WORDS {
            let error: Error = Fault::new(*problem, "why: because").into();
            assert_eq!(Problem::of(&error), Some(*problem), "{error}");
            assert_eq!(error.reason(), problem.reason());
            if let Some(reason) = error.reason() {
                assert_eq!(error.kind(), reason.kind(), "{error}");
            }
            // And through `Read`.
            let error = Error::from(std::io::Error::from(error));
            assert_eq!(Problem::of(&error), Some(*problem), "{error}");
        }
        for seconds in [540, -7200, 0] {
            let error: Error = Fault::from(Problem::ClockWrong { seconds }).into();
            assert_eq!(Problem::of(&error), Some(Problem::ClockWrong { seconds }));
            assert_eq!(
                (error.kind(), error.reason()),
                (ErrorKind::Auth, Some(Reason::ClockSkew))
            );
            let minutes = (seconds != 0).then_some(seconds.unsigned_abs() as u32 / 60);
            assert_eq!(error.code(), minutes);
        }
        assert_eq!(Problem::of(&Error::other("anything: else")), None);
        assert_eq!(Problem::of(&ErrorKind::NotFound.into()), None);
    }

    #[test]
    fn server_codes() {
        let of =
            |status, code: &str| Fault::from_server(status, code.into(), String::new(), 9).problem;
        assert_eq!(of(403, "InvalidAccessKeyId"), Problem::WrongKey);
        assert_eq!(of(403, "SignatureDoesNotMatch"), Problem::WrongSecret);
        assert_eq!(of(400, "ExpiredToken"), Problem::SignInExpired);
        assert_eq!(of(403, "AccessDenied"), Problem::NoAccess);
        assert_eq!(of(403, ""), Problem::NoAccess);
        assert_eq!(of(404, ""), Problem::NotFound);
        assert_eq!(of(404, "NoSuchBucket"), Problem::NoSuchBucket);
        assert_eq!(of(503, "SlowDown"), Problem::Busy);
        assert_eq!(of(500, "InternalError"), Problem::ServerError);
        assert_eq!(
            of(400, "AuthorizationHeaderMalformed"),
            Problem::WrongRegion
        );
        assert_eq!(of(400, "InvalidArgument"), Problem::Other);
        assert_eq!(
            of(403, "RequestTimeTooSkewed"),
            Problem::ClockWrong { seconds: 9 }
        );
    }

    #[test]
    fn sentences_of_the_spec() {
        let c = connection();
        let say = |p: Problem| p.explain(&c, "backups-prod", Action::List);
        assert_eq!(
            say(Problem::NoAccess),
            "The profile dc1-readonly can't list this bucket. Ask for s3:ListBucket on backups-prod."
        );
        assert_eq!(
            say(Problem::WrongKey),
            "S3 doesn't recognize this access key."
        );
        assert_eq!(
            say(Problem::WrongSecret),
            "The secret key doesn't match the access key."
        );
        assert_eq!(
            say(Problem::SignInExpired),
            "The sign-in for profile dc1-readonly has expired. Run aws sso login --profile dc1-readonly and try again."
        );
        assert_eq!(
            say(Problem::NoSuchBucket),
            "There's no bucket named backups-prod at s3.dc1.example.internal."
        );
        assert_eq!(
            say(Problem::ClockWrong { seconds: -540 }),
            "This PC's clock is 9 minutes off, so S3 refuses to sign in. Set the time and try again."
        );
        assert_eq!(
            say(Problem::NoAnswer),
            "Can't reach s3.dc1.example.internal. Check the network or VPN."
        );
        assert_eq!(
            say(Problem::CertificateUntrusted),
            "The certificate for s3.dc1.example.internal isn't trusted by Windows."
        );
        assert_eq!(
            say(Problem::NotACertificate),
            "There's no certificate in the ca_bundle of the profile dc1-readonly. Choose a .pem, .crt or .cer file."
        );
    }

    #[test]
    fn clocks() {
        assert_eq!(clock_text(1), "1 second");
        assert_eq!(clock_text(90), "2 minutes");
        assert_eq!(clock_text(-7200), "2 hours");
        assert_eq!(clock_text(86_400 * 3), "3 days");
    }
}
