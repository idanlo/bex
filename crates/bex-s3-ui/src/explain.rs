//! What to say when S3 doesn't work, and what to offer.

use std::fmt::Write as _;

use bex_core::error::Error;
use bex_platform::Format;
use bex_s3::{Action, Problem, Refused};
use bex_settings::{Connection, Trust};

use crate::{form, peer, peer::Peer};

/// While a listing still runs.
pub(crate) const BUSY: &str = "S3 is busy. Still trying\u{2026}";

/// Something the person can do about a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    /// "Try again".
    TryAgain,
    /// "Stop": the listing goes on by itself until then.
    Stop,
    /// "Edit location".
    EditLocation,
    /// "Open time settings".
    OpenTimeSettings,
    /// "Open terminal", for `aws sso login`.
    OpenTerminal,
    /// "Choose certificate…": whom this location should trust. Only the dialog offers it.
    ChooseCertificate,
    /// "Use http://". Only the dialog offers it.
    UsePlainHttp,
}

impl Remedy {
    /// The text of its button.
    pub fn label(self) -> &'static str {
        match self {
            Self::TryAgain => "Try again",
            Self::Stop => "Stop",
            Self::EditLocation => "Edit location",
            Self::OpenTimeSettings => "Open time settings",
            Self::OpenTerminal => "Open terminal",
            Self::ChooseCertificate => "Choose certificate\u{2026}",
            Self::UsePlainHttp => "Use http://",
        }
    }
}

/// The sentence for a folder that can't be shown, and its buttons (the table in ux-spec.md, section 15).
pub(crate) fn browsing(
    problem: Problem,
    connection: &Connection,
    bucket: &str,
    action: Action,
) -> (String, Vec<Remedy>) {
    let text = if connection.endpoint.is_none() {
        "This location has no endpoint. Edit it and enter the address of the S3 server.".into()
    } else {
        problem.explain(connection, bucket, action)
    };
    let remedies = match problem {
        Problem::ClockWrong { .. } => vec![Remedy::OpenTimeSettings, Remedy::TryAgain],
        Problem::SignInExpired => vec![Remedy::OpenTerminal, Remedy::TryAgain],
        // The server may only be off, and the address may be wrong.
        Problem::HostUnknown | Problem::ConnectionRefused => {
            vec![Remedy::TryAgain, Remedy::EditLocation]
        }
        problem if problem.is_about_settings() => vec![Remedy::EditLocation],
        _ => vec![Remedy::TryAgain],
    };
    (text, remedies)
}

/// The words at the end of a location's row in the navigation pane.
pub(crate) fn in_short(problem: Problem) -> &'static str {
    match problem {
        Problem::NoSignIn
        | Problem::NoAwsCli
        | Problem::WrongKey
        | Problem::WrongSecret
        | Problem::SignInExpired
        | Problem::ClockWrong { .. } => "Can't sign in",
        Problem::NoAccess => "No access",
        Problem::NoSuchBucket => "No such bucket",
        Problem::CertificateUntrusted
        | Problem::CertificateIssuerMissing
        | Problem::CertificateName
        | Problem::CertificateExpired
        | Problem::Tls => "Not trusted",
        Problem::Settings
        | Problem::NoCertificateFile
        | Problem::NotACertificate
        | Problem::NotS3
        | Problem::PlainHttp
        | Problem::WrongRegion => "Check settings",
        Problem::Busy => "Busy",
        Problem::ServerError => "Server error",
        _ => "Offline",
    }
}

/// What the dialog says about a test that failed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Diagnosis {
    pub text: String,
    pub remedy: Option<Remedy>,
}

/// More exact than [`browsing`], because the person is just typing these settings and can correct them. Blocks for some
/// seconds at most, to look at a certificate that was refused.
pub(crate) fn diagnose(
    refused: &Refused,
    connection: &Connection,
    format: &dyn Format,
) -> Diagnosis {
    let endpoint = connection.endpoint.as_deref().unwrap_or_default();
    let looks = matches!(
        refused.problem,
        Problem::CertificateUntrusted
            | Problem::CertificateIssuerMissing
            | Problem::CertificateName
            | Problem::CertificateExpired
    );
    // With a proxy the way to the server is another one, and going there directly may not be allowed.
    let direct = !matches!(connection.proxy, bex_settings::Proxy::Url(_));
    let peer = (looks && direct).then(|| peer::look(endpoint)).flatten();
    describe(refused, connection, peer.as_ref(), format)
}

fn describe(
    refused: &Refused,
    connection: &Connection,
    peer: Option<&Peer>,
    format: &dyn Format,
) -> Diagnosis {
    let endpoint = connection.endpoint.as_deref().unwrap_or_default();
    let address = form::host_and_port(endpoint).unwrap_or_default();
    let (host, port) = form::split_port(&address);
    let port = port.unwrap_or(if form::is_https(endpoint) {
        "443"
    } else {
        "80"
    });
    let mut remedy = None;
    let text = match refused.problem {
        Problem::HostUnknown => format!(
            "This PC can't find a server named {host}. Check the spelling of the endpoint, or the network and VPN."
        ),
        Problem::ConnectionRefused => format!(
            "{host} refuses connections on port {port}. Check the port, and whether the S3 server is running."
        ),
        Problem::CantConnect => format!(
            "Can't connect to {host} on port {port}. Check the endpoint, or the network and VPN."
        ),
        Problem::NoAnswer => format!(
            "{host} doesn't answer on port {port}. It may be off, or a firewall is in between. Check the endpoint, or the network and VPN."
        ),
        Problem::Disconnected => {
            format!("{host} hangs up without an answer. Check the endpoint and its port.")
        }
        Problem::CertificateUntrusted => {
            remedy = Some(Remedy::ChooseCertificate);
            untrusted(refused, connection, peer)
        }
        Problem::CertificateIssuerMissing => {
            remedy = Some(Remedy::ChooseCertificate);
            // With a chosen certificate, that one is the point: it is the wrong one, or too far up.
            match connection.trust {
                Trust::File(_) => untrusted(refused, connection, peer),
                _ => issuer_missing(host, peer),
            }
        }
        Problem::NoCertificateFile => {
            remedy = Some(Remedy::ChooseCertificate);
            // The system's reason: the file is gone, or somebody else's.
            match words(&refused.error) {
                Some(words) => format!("{} The system says: {words}", refused.text),
                None => refused.text.clone(),
            }
        }
        Problem::NotACertificate => {
            remedy = Some(Remedy::ChooseCertificate);
            refused.text.clone()
        }
        Problem::CertificateName => {
            // Another certificate to trust wouldn't help: this one is genuine, and for somebody else.
            match peer.map(|peer| list(&peer.names)).filter(|n| !n.is_empty()) {
                Some(names) => format!(
                    "The certificate of this server is for {names}, not for {host}. Use a name it is for in the endpoint."
                ),
                None => refused.text.clone(),
            }
        }
        Problem::CertificateExpired => expired(refused, host, peer, format),
        Problem::PlainHttp => {
            remedy = Some(Remedy::UsePlainHttp);
            format!("{address} doesn't use encryption, so the endpoint has to start with http://.")
        }
        Problem::ClockWrong { .. } => {
            remedy = Some(Remedy::OpenTimeSettings);
            refused.text.clone()
        }
        Problem::Busy => match refused.error.code() {
            Some(status) => format!("{host} is busy ({status}). Try again in a moment."),
            None => format!("{host} is busy. Try again in a moment."),
        },
        // The reason is one of Bex, and not of a server.
        Problem::Settings => match words(&refused.error) {
            Some(words) => format!("{}: {words}.", refused.text.trim_end_matches('.')),
            None => refused.text.clone(),
        },
        Problem::Other | Problem::Unsupported => {
            let mut text = refused.text.clone();
            // The server's own words are all there is to go by.
            if let Some(words) = words(&refused.error) {
                // Writing to a `String` doesn't fail.
                _ = write!(text, " It said: {words}");
            }
            text
        }
        // An answer that isn't the one of S3, or none about this bucket.
        Problem::NotS3 | Problem::NoSuchBucket | Problem::NotFound
            if form::path(endpoint).is_some() =>
        {
            let path = form::path(endpoint).unwrap_or_default();
            let last = path.rsplit('/').next().unwrap_or(path);
            format!(
                "{address} doesn't answer like S3 at /{path}. If {last} is a bucket, enter it in Bucket and take it out of Endpoint."
            )
        }
        _ => refused.text.clone(),
    };
    Diagnosis { text, remedy }
}

/// The server sent its own certificate and nothing above it. Browsers get the rest from the internet, so whoever runs the
/// server may not have noticed.
fn issuer_missing(host: &str, peer: Option<&Peer>) -> String {
    match peer
        .map(|peer| peer.issuer.as_str())
        .filter(|i| !i.is_empty())
    {
        Some(issuer) => format!(
            "The certificate for {host} was issued by \u{201C}{issuer}\u{201D}. Neither the server nor Windows has the certificate of that issuer. Choose it, or have it installed in Windows."
        ),
        None => format!(
            "The certificate for {host} can't be checked: neither the server nor Windows has the certificate of whoever issued it. Choose it, or have it installed in Windows."
        ),
    }
}

fn untrusted(refused: &Refused, connection: &Connection, peer: Option<&Peer>) -> String {
    let mut text = refused.text.clone();
    let from_file = matches!(connection.trust, Trust::File(_));
    match peer {
        Some(peer) if peer.self_signed => {
            text.push_str(" The server made it itself: it is self-signed.");
        }
        Some(peer) if !peer.issuer.is_empty() => {
            _ = write!(text, " It was issued by \u{201C}{}\u{201D}.", peer.issuer);
        }
        _ => {}
    }
    text.push_str(if from_file {
        " Choose the certificate of whoever issued it."
    } else {
        " If you know this server, choose its certificate, or have it installed in Windows."
    });
    text
}

fn expired(refused: &Refused, host: &str, peer: Option<&Peer>, format: &dyn Format) -> String {
    let Some((from, until)) = peer.and_then(|peer| peer.valid) else {
        return refused.text.clone();
    };
    if bex_core::entry::Time::now() < from {
        let day = format.date(from);
        return format!(
            "The certificate for {host} isn't valid before {day}. Check the clock of this PC."
        );
    }
    let day = format.date(until);
    format!("The certificate for {host} expired on {day}. Whoever runs the server has to renew it.")
}

/// What the server or the system said, without our word in front.
fn words(error: &Error) -> Option<&str> {
    let text = error.text()?;
    let words = text
        .split_once(": ")
        .map_or(text, |(_, words)| words)
        .trim();
    (!words.is_empty()).then_some(words)
}

/// `a, b and c`, and at most four of them.
fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        many if many.len() > 4 => {
            format!("{} and {} others", many[..3].join(", "), many.len() - 3)
        }
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::entry::Time;

    fn connection(endpoint: &str) -> Connection {
        form::Form {
            name: "x".into(),
            endpoint: endpoint.into(),
            bucket: "b".into(),
            ..form::Form::default()
        }
        .connection()
    }

    fn say(problem: Problem, words: &str, endpoint: &str, peer: Option<&Peer>) -> Diagnosis {
        let connection = connection(endpoint);
        let refused = Refused {
            problem,
            text: problem.explain(&connection, "b", Action::List),
            error: Error::other(format!("{problem:?}: {words}")),
        };
        let services = bex_platform::Services::fallback();
        describe(&refused, &connection, peer, &*services.format)
    }

    #[test]
    fn unreachable_servers() {
        let text = say(Problem::HostUnknown, "", "https://minio.lokal:9000", None).text;
        assert!(text.contains("named minio.lokal."), "{text}");
        // Whatever language Windows says it in.
        let refused = "\u{5E9}\u{5D2}\u{5D9}\u{5D0}\u{5D4}";
        let there = "http://127.0.0.1:7071";
        let text = say(Problem::ConnectionRefused, refused, there, None).text;
        assert!(
            text.starts_with("127.0.0.1 refuses connections on port 7071."),
            "{text}"
        );
        let text = say(Problem::CantConnect, "no route", "https://nas", None).text;
        assert!(
            text.starts_with("Can't connect to nas on port 443."),
            "{text}"
        );
        let text = say(Problem::Busy, "SlowDown: later", there, None).text;
        assert_eq!(text, "127.0.0.1 is busy. Try again in a moment.");
    }

    #[test]
    fn a_bucket_in_the_endpoint_is_pointed_out() {
        for problem in [Problem::NotS3, Problem::NotFound, Problem::NoSuchBucket] {
            let text = say(problem, "", "https://nas:9000/s3/backups", None).text;
            assert!(
                text.starts_with("nas:9000 doesn't answer like S3 at /s3/backups. If backups is"),
                "{text}"
            );
            let text = say(problem, "", "https://nas:9000", None).text;
            assert!(!text.contains("Endpoint"), "{text}");
        }
    }

    #[test]
    fn a_wrong_certificate_file_is_named_and_can_be_replaced() {
        let nothing = connection("https://nas");
        let chosen = Connection {
            trust: Trust::File("C:\\certs\\notes.txt".into()),
            ..nothing
        };
        for (problem, words, expected) in [
            (
                Problem::NotACertificate,
                "C:\\certs\\notes.txt",
                "There's no certificate in C:\\certs\\notes.txt. Choose a .pem, .crt or .cer file.",
            ),
            (
                Problem::NoCertificateFile,
                "Access is denied.",
                "Can't open C:\\certs\\notes.txt, which has the certificate to trust. The system says: Access is denied.",
            ),
        ] {
            let refused = Refused {
                problem,
                text: problem.explain(&chosen, "b", Action::List),
                error: Error::other(format!("{problem:?}: {words}")),
            };
            let services = bex_platform::Services::fallback();
            let found = describe(&refused, &chosen, None, &*services.format);
            assert_eq!(found.text, expected);
            assert_eq!(found.remedy, Some(Remedy::ChooseCertificate));
        }
    }

    #[test]
    fn certificates_say_who_made_them() {
        let peer = Peer {
            issuer: "Example Corp Root CA".into(),
            names: vec!["minio.local".into(), "10.0.0.7".into()],
            valid: Some((Time::from_unix(0, 0), Time::from_unix(86_400 * 30, 0))),
            ..Peer::default()
        };
        let found = say(
            Problem::CertificateUntrusted,
            "",
            "https://nas:9000",
            Some(&peer),
        );
        assert!(
            found
                .text
                .contains("issued by \u{201C}Example Corp Root CA\u{201D}")
        );
        assert_eq!(found.remedy, Some(Remedy::ChooseCertificate));

        let nas = "https://nas";
        for (peer, name) in [(Some(&peer), true), (None, false)] {
            let found = say(Problem::CertificateIssuerMissing, "", nas, peer);
            assert_eq!(found.text.contains("Example Corp Root CA"), name);
            assert!(found.text.contains("Neither") || found.text.contains("neither"));
            assert_eq!(found.remedy, Some(Remedy::ChooseCertificate));
        }
        // With a chosen certificate that isn't the issuer's, that one is the point.
        let chosen = Connection {
            trust: Trust::File("C:\\ca.pem".into()),
            ..connection(nas)
        };
        let problem = Problem::CertificateIssuerMissing;
        let refused = Refused {
            problem,
            text: problem.explain(&chosen, "b", Action::List),
            error: Error::other(format!("{problem:?}: ")),
        };
        let services = bex_platform::Services::fallback();
        let found = describe(&refused, &chosen, Some(&peer), &*services.format);
        assert!(found.text.contains("C:\\ca.pem"), "{}", found.text);
        assert!(found.text.contains("Example Corp Root CA"));

        let itself = Peer {
            self_signed: true,
            ..peer.clone()
        };
        let found = say(
            Problem::CertificateUntrusted,
            "",
            "https://nas",
            Some(&itself),
        );
        assert!(found.text.contains("self-signed"));

        let found = say(Problem::CertificateName, "", "https://nas", Some(&peer));
        assert!(
            found
                .text
                .contains("is for minio.local and 10.0.0.7, not for nas"),
            "{}",
            found.text
        );
        // Trusting the certificate of whoever made it wouldn't help.
        assert_eq!(found.remedy, None);

        let found = say(Problem::CertificateExpired, "", "https://nas", Some(&peer));
        assert!(found.text.contains("expired on"), "{}", found.text);
        // Without a look at it, there is still a sentence.
        let found = say(Problem::CertificateUntrusted, "", "https://nas", None);
        assert!(
            found
                .text
                .starts_with("The certificate for nas isn't trusted by Windows.")
        );
    }

    #[test]
    fn every_problem_of_a_folder_has_a_button() {
        let connection = connection("https://nas");
        for problem in [
            Problem::WrongKey,
            Problem::CantConnect,
            Problem::ConnectionRefused,
            Problem::NotACertificate,
            Problem::CertificateIssuerMissing,
            Problem::SignInExpired,
            Problem::ClockWrong { seconds: 540 },
            Problem::Other,
        ] {
            let (text, remedies) = browsing(problem, &connection, "b", Action::List);
            assert!(!text.is_empty() && !remedies.is_empty(), "{problem:?}");
        }
        let nowhere = Connection {
            endpoint: None,
            ..connection
        };
        let (text, _) = browsing(Problem::Settings, &nowhere, "b", Action::List);
        assert!(!text.contains("Amazon"), "{text}");
    }
}
