//! What to say when S3 doesn't work, and what to offer.

use std::{fmt::Write as _, sync::Arc};

use bex_core::{entry::Time, error::Error};
use bex_platform::Format;
use bex_s3::{Action, CertificateFault, Problem, Refused, ServerCertificate};
use bex_settings::{Connection, Trust};

use crate::{certificate, form};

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
    /// "Show certificate…": what the server has shown, and the button that trusts it.
    ShowCertificate,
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
            Self::ShowCertificate => "Show certificate\u{2026}",
            Self::ChooseCertificate => "Choose certificate\u{2026}",
            Self::UsePlainHttp => "Use http://",
        }
    }
}

/// The sentence for a folder that can't be shown, and its buttons (the table in ux-spec.md, section 15). `shown` is the
/// certificate that was refused, if that is the problem.
pub(crate) fn browsing(
    problem: Problem,
    connection: &Connection,
    bucket: &str,
    action: Action,
    shown: Option<&ServerCertificate>,
    format: &dyn Format,
) -> (String, Vec<Remedy>) {
    let text = if connection.endpoint.is_none() {
        "This location has no endpoint. Edit it and enter the address of the S3 server.".into()
    } else {
        let text = problem.explain(connection, bucket, action);
        match shown.filter(|_| problem.is_about_certificate()) {
            Some(shown) => refused_certificate(problem, text, connection, shown, format),
            None => text,
        }
    };
    let remedies = match problem {
        problem if problem.is_about_certificate() && shown.is_some() => {
            vec![Remedy::ShowCertificate, Remedy::EditLocation]
        }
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
    /// The main one first.
    pub remedies: Vec<Remedy>,
    /// For [`Remedy::ShowCertificate`].
    pub certificate: Option<Arc<ServerCertificate>>,
}

/// More exact than [`browsing`], because the person is just typing these settings and can correct them.
pub(crate) fn diagnose(
    refused: &Refused,
    connection: &Connection,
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
    let mut remedies = Vec::new();
    let text = match refused.problem {
        problem if let Some(shown) = &refused.certificate => {
            remedies.push(Remedy::ShowCertificate);
            // Whoever issued it isn't the problem of one that is for another name, or too old.
            if matches!(
                problem,
                Problem::CertificateUntrusted | Problem::CertificateIssuerMissing
            ) {
                remedies.push(Remedy::ChooseCertificate);
            }
            refused_certificate(problem, refused.text.clone(), connection, shown, format)
        }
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
        Problem::NoCertificateFile => {
            remedies.push(Remedy::ChooseCertificate);
            // The system's reason: the file is gone, or somebody else's.
            match words(&refused.error) {
                Some(words) => format!("{} The system says: {words}", refused.text),
                None => refused.text.clone(),
            }
        }
        Problem::NotACertificate => {
            remedies.push(Remedy::ChooseCertificate);
            refused.text.clone()
        }
        Problem::PlainHttp => {
            remedies.push(Remedy::UsePlainHttp);
            format!("{address} doesn't use encryption, so the endpoint has to start with http://.")
        }
        Problem::ClockWrong { .. } => {
            remedies.push(Remedy::OpenTimeSettings);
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
    Diagnosis {
        text,
        remedies,
        certificate: refused.certificate.clone(),
    }
}

/// Why a certificate was refused, whom it is from, and what can be done. `text` is the sentence for the problem alone.
///
/// The same words in a tab and in the dialog: they are how a person finds out which of the many reasons it is.
fn refused_certificate(
    problem: Problem,
    text: String,
    connection: &Connection,
    shown: &ServerCertificate,
    format: &dyn Format,
) -> String {
    const LOOK: &str = " If you know this server, look at its certificate and trust it.";
    let host = shown.host();
    if certificate::has_changed(shown, &connection.accepted) {
        return format!(
            "The certificate of {host} isn't the one you trusted before. The server may have a new one, or somebody is between this PC and the server. Ask IT which it is before you trust it."
        );
    }
    let faults = shown.faults(Time::now());
    let first = faults.first().copied();
    let in_words = |fault| certificate::in_words(fault, shown, format);
    match (problem, first) {
        (Problem::CertificateName, _) if !shown.names.is_empty() => format!(
            "The certificate of this server is for {}, not for {host}. Use a name it is for in the endpoint, or look at the certificate and trust it.",
            list(&shown.names)
        ),
        (Problem::CertificateExpired, Some(CertificateFault::NotYetValid)) => {
            let day = shown
                .valid
                .map_or_else(String::new, |(from, _)| format.date(from));
            format!(
                "The certificate for {host} isn't valid before {day}. Check the clock of this PC."
            )
        }
        (Problem::CertificateExpired, _) if let Some((_, until)) = shown.valid => format!(
            "The certificate for {host} expired on {}. Whoever runs the server has to renew it. If you know this server, you can look at the certificate and trust it until then.",
            format.date(until)
        ),
        (Problem::CertificateIssuerMissing, _)
            if !shown.issuer.is_empty() && connection.trust == Trust::System =>
        {
            format!(
                "The certificate for {host} was issued by \u{201C}{}\u{201D}. Neither the server nor Windows has the certificate of that issuer.{LOOK}",
                shown.issuer
            )
        }
        // The sentence says already that nobody has the issuer's.
        (Problem::CertificateIssuerMissing, _) if connection.trust == Trust::System => {
            format!("{text}{LOOK}")
        }
        (_, Some(CertificateFault::SelfSigned)) => {
            format!("{text} The server made it itself: it is self-signed.{LOOK}")
        }
        (_, Some(CertificateFault::UnknownAuthority | CertificateFault::IssuerMissing))
        | (_, None) => {
            let mut text = text;
            if !shown.issuer.is_empty() {
                // Writing to a `String` doesn't fail.
                _ = write!(text, " It was issued by \u{201C}{}\u{201D}.", shown.issuer);
            }
            text + LOOK
        }
        // Withdrawn, damaged and the like: no word that makes it sound harmless.
        (_, Some(fault)) => format!("{text} {} Ask IT about it.", in_words(fault)),
    }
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
pub(crate) fn list(names: &[String]) -> String {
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

    fn connection(endpoint: &str) -> Connection {
        form::Form {
            name: "x".into(),
            endpoint: endpoint.into(),
            bucket: "b".into(),
            ..form::Form::default()
        }
        .connection()
    }

    fn say(problem: Problem, words: &str, endpoint: &str) -> Diagnosis {
        say_of(problem, words, &connection(endpoint), None)
    }

    fn say_of(
        problem: Problem,
        words: &str,
        connection: &Connection,
        shown: Option<&ServerCertificate>,
    ) -> Diagnosis {
        let refused = Refused {
            problem,
            text: problem.explain(connection, "b", Action::List),
            error: Error::other(format!("{problem:?}: {words}")),
            certificate: shown.cloned().map(Arc::new),
        };
        let services = bex_platform::Services::fallback();
        diagnose(&refused, connection, &*services.format)
    }

    #[test]
    fn unreachable_servers() {
        let text = say(Problem::HostUnknown, "", "https://minio.lokal:9000").text;
        assert!(text.contains("named minio.lokal."), "{text}");
        // Whatever language Windows says it in.
        let refused = "\u{5E9}\u{5D2}\u{5D9}\u{5D0}\u{5D4}";
        let there = "http://127.0.0.1:7071";
        let text = say(Problem::ConnectionRefused, refused, there).text;
        assert!(
            text.starts_with("127.0.0.1 refuses connections on port 7071."),
            "{text}"
        );
        let text = say(Problem::CantConnect, "no route", "https://nas").text;
        assert!(
            text.starts_with("Can't connect to nas on port 443."),
            "{text}"
        );
        let text = say(Problem::Busy, "SlowDown: later", there).text;
        assert_eq!(text, "127.0.0.1 is busy. Try again in a moment.");
    }

    #[test]
    fn a_bucket_in_the_endpoint_is_pointed_out() {
        for problem in [Problem::NotS3, Problem::NotFound, Problem::NoSuchBucket] {
            let text = say(problem, "", "https://nas:9000/s3/backups").text;
            assert!(
                text.starts_with("nas:9000 doesn't answer like S3 at /s3/backups. If backups is"),
                "{text}"
            );
            let text = say(problem, "", "https://nas:9000").text;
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
            let found = say_of(problem, words, &chosen, None);
            assert_eq!(found.text, expected);
            assert_eq!(found.remedies, [Remedy::ChooseCertificate]);
        }
    }

    fn shown(problem: Problem) -> ServerCertificate {
        ServerCertificate {
            address: "https://nas:443".into(),
            sha256: "ab".repeat(32),
            problem,
            code: None,
            subject: "minio.local".into(),
            issuer: "Example Corp Root CA".into(),
            self_signed: false,
            names: vec!["minio.local".into(), "10.0.0.7".into()],
            valid: Some((Time::from_unix(0, 0), Time::from_unix(86_400 * 30, 0))),
        }
    }

    #[test]
    fn certificates_say_who_made_them() {
        let nas = connection("https://nas");
        let both = [Remedy::ShowCertificate, Remedy::ChooseCertificate];
        let say = |problem, connection: &Connection, shown: &ServerCertificate| {
            let found = say_of(problem, "", connection, Some(shown));
            assert_eq!(found.certificate.as_deref(), Some(shown));
            (found.text, found.remedies)
        };
        let untrusted = Problem::CertificateUntrusted;
        let (text, remedies) = say(untrusted, &nas, &shown(untrusted));
        assert!(
            text.starts_with("The certificate for nas isn't trusted by Windows. It was issued by \u{201C}Example Corp Root CA\u{201D}."),
            "{text}"
        );
        assert_eq!(remedies, both);

        let missing = Problem::CertificateIssuerMissing;
        let (text, remedies) = say(missing, &nas, &shown(missing));
        assert!(text.contains("Neither") && text.contains("Example Corp Root CA"));
        assert_eq!(remedies, both);
        // With a chosen certificate that isn't the issuer's, that one is the point.
        let chosen = Connection {
            trust: Trust::File("C:\\ca.pem".into()),
            ..nas.clone()
        };
        let (text, _) = say(missing, &chosen, &shown(missing));
        assert!(text.contains("C:\\ca.pem"), "{text}");
        assert!(text.contains("Example Corp Root CA"));

        let itself = ServerCertificate {
            self_signed: true,
            ..shown(untrusted)
        };
        assert!(say(untrusted, &nas, &itself).0.contains("self-signed"));

        let name = Problem::CertificateName;
        let (text, remedies) = say(name, &nas, &shown(name));
        assert!(
            text.contains("is for minio.local and 10.0.0.7, not for nas"),
            "{text}"
        );
        // Trusting whoever issued it wouldn't help.
        assert_eq!(remedies, [Remedy::ShowCertificate]);

        let expired = Problem::CertificateExpired;
        let (text, remedies) = say(expired, &nas, &shown(expired));
        assert!(text.contains("expired on"), "{text}");
        assert_eq!(remedies, [Remedy::ShowCertificate]);
        let early = ServerCertificate {
            valid: Some((
                Time::from_unix(9_000_000_000, 0),
                Time::from_unix(9_900_000_000, 0),
            )),
            ..shown(expired)
        };
        assert!(say(expired, &nas, &early).0.contains("Check the clock"));

        let withdrawn = ServerCertificate {
            code: Some(0x800B_010C),
            ..shown(untrusted)
        };
        let (text, _) = say(untrusted, &nas, &withdrawn);
        assert!(text.contains("has withdrawn it") && !text.contains("trust it"));
    }

    #[test]
    fn another_certificate_than_the_trusted_one_is_called_that() {
        let problem = Problem::CertificateUntrusted;
        let mut before = shown(problem);
        before.sha256 = "cd".repeat(32);
        let mut nas = connection("https://nas");
        nas.accepted = vec![before.accept()];
        let services = bex_platform::Services::fallback();
        let say = |nas: &Connection| {
            let now = shown(problem);
            let list = Action::List;
            browsing(problem, nas, "b", list, Some(&now), &*services.format).0
        };
        assert!(say(&nas).contains("isn't the one you trusted before"));
        // One for another address is none for this one.
        nas.accepted[0].address = "https://nas:9000".into();
        assert!(!say(&nas).contains("trusted before"));
    }

    #[test]
    fn every_problem_of_a_folder_has_a_button() {
        let services = bex_platform::Services::fallback();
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
            let (text, remedies) = browsing(
                problem,
                &connection,
                "b",
                Action::List,
                None,
                &*services.format,
            );
            assert!(!text.is_empty() && !remedies.is_empty(), "{problem:?}");
            let seen = shown(problem);
            let (_, remedies) = browsing(
                problem,
                &connection,
                "b",
                Action::List,
                Some(&seen),
                &*services.format,
            );
            let shows = remedies.contains(&Remedy::ShowCertificate);
            assert_eq!(shows, problem.is_about_certificate(), "{problem:?}");
        }
        let nowhere = Connection {
            endpoint: None,
            ..connection
        };
        let settings = Problem::Settings;
        let (text, _) = browsing(
            settings,
            &nowhere,
            "b",
            Action::List,
            None,
            &*services.format,
        );
        assert!(!text.contains("Amazon"), "{text}");
    }
}
