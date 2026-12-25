//! What to say when S3 doesn't work, and what to offer.

use std::{fmt::Write as _, sync::Arc};

use bex_core::{entry::Time, error::Error};
use bex_platform::Format;
use bex_s3::{
    Action, Cause, CertificateFault, Decided, Evidence, Missing, Offer, Problem, Refused,
    ServerCertificate, Unfetched,
};
use bex_settings::{
    AcceptedCertificate, ByItself, Connection, Connections, Trust, UnknownCertificate, Unread,
};

use gpui::SharedString;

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
    /// "Try to fetch it again", after Bex has tried by itself. The sentence above it names whom it asks.
    FetchAgain,
    /// "Fetch certificate from …": the one of an issuer that the server leaves out, from the address in the certificate
    /// below it.
    FetchCertificate,
    /// "Show certificate…": what the server has shown, and the button that trusts it.
    ShowCertificate,
    /// "Choose certificate…": whom this location should trust.
    ChooseCertificate,
    /// "Copy details": what is known about a connection that couldn't be encrypted, for whoever can explain it.
    CopyDetails,
    /// "Use http://". Only the dialog offers it.
    UsePlainHttp,
}

impl Remedy {
    /// The text of its button. `offer` is whom [`Self::FetchCertificate`] would ask: nobody may press that without having
    /// read it, so the name is on the button itself.
    pub(crate) fn label(self, offer: Option<&Offer>) -> SharedString {
        let label = match self {
            Self::TryAgain => "Try again",
            Self::Stop => "Stop",
            Self::EditLocation => "Edit location",
            Self::OpenTimeSettings => "Open time settings",
            Self::OpenTerminal => "Open terminal",
            Self::FetchCertificate => match offer {
                Some(offer) => return format!("Fetch certificate from {}", offer.host()).into(),
                None => "Fetch certificate",
            },
            Self::FetchAgain => "Try to fetch it again",
            Self::ShowCertificate => "Show certificate\u{2026}",
            Self::ChooseCertificate => "Choose certificate\u{2026}",
            Self::CopyDetails => "Copy details",
            Self::UsePlainHttp => "Use http://",
        };
        label.into()
    }
}

/// Whom Bex could ask for the certificate that is missing above this one.
pub(crate) fn offer(shown: &ServerCertificate) -> Option<Offer> {
    match shown.missing()? {
        Missing::At(offer) => Some(offer),
        Missing::Nowhere | Missing::OtherKind => None,
    }
}

/// While Bex asks for a certificate.
pub(crate) fn fetching(from: &str) -> String {
    format!("Asking {from} for the missing certificate\u{2026}")
}

/// That it didn't work, and what is left. `host` is the S3 server.
pub(crate) fn unfetched(from: &str, why: Unfetched, host: &str) -> String {
    format!(
        "Bex asked {from} for the missing certificate, but {why}. The certificate for {host} still can't be checked. Ask IT for a file with the certificates above it."
    )
}

/// The sentence and the buttons for a certificate that was refused, with what else there is to say: that Bex couldn't
/// fetch the one that is missing above it, and that the settings let nobody trust it.
///
/// Whoever makes a certificate chooses where its issuer's would be. So nothing about that takes the place of a warning, or
/// the first button from the one that shows the certificate.
pub(crate) fn refused(
    (mut text, mut remedies): (String, Vec<Remedy>),
    shown: &ServerCertificate,
    (connection, saved): (&Connection, &Connections),
    unfetched: Option<(&str, Unfetched)>,
    unknown: UnknownCertificate,
) -> (String, Vec<Remedy>) {
    let host = shown.host();
    let known = certificate::known(shown, connection, saved);
    let has_warning = known.warning(host).is_some();
    if let Some((from, why)) = unfetched {
        text = if has_warning {
            format!("{text} Bex asked {from} for a certificate that is missing, but {why}.")
        } else {
            self::unfetched(from, why, host)
        };
        for remedy in &mut remedies {
            if *remedy == Remedy::FetchCertificate {
                *remedy = Remedy::FetchAgain;
            }
        }
    }
    if has_warning {
        remedies.sort_by_key(|remedy| *remedy != Remedy::ShowCertificate);
    }
    if unknown == UnknownCertificate::Refuse {
        text = when_refusing(&text);
    }
    (text, remedies)
}

/// That a server which used encryption until now answers without it. `None` if it never did here.
pub(crate) fn unencrypted_now(connection: &Connection, saved: &Connections) -> Option<String> {
    let address = form::host_and_port(connection.endpoint.as_deref()?)?;
    used_encryption(&address, connection, saved)
        .map(|text| format!("{text} Somebody may be between this PC and the server. Ask IT."))
}

/// Why Windows refuses a certificate, as the end of a sentence: "this PC doesn't know whoever issued it".
pub(crate) fn reasons(certificate: &ServerCertificate) -> String {
    let faults = certificate.faults(Time::now());
    let is_alone = faults.len() == 1;
    let reasons: Vec<_> = faults
        .iter()
        // Nobody vouches for one that vouches for itself: that says it all.
        .map(|fault| match fault {
            CertificateFault::SelfSigned => "the server made its certificate itself",
            CertificateFault::UnknownAuthority => "this PC doesn't know whoever issued it",
            CertificateFault::IssuerMissing => "a certificate above it is missing",
            CertificateFault::OtherName => "it is made for another name",
            CertificateFault::Expired => "it is out of date",
            CertificateFault::NotYetValid => "it isn't valid yet by the clock of this PC",
            CertificateFault::OtherPurpose => "it isn't made for servers",
            CertificateFault::Refused if !is_alone => "Windows has something else against it",
            _ => "Windows refuses it",
        })
        .collect();
    match &reasons[..] {
        [] => "Windows refuses it".into(),
        [most @ .., last] if !most.is_empty() => format!("{} and {last}", most.join(", ")),
        [one, ..] => (*one).into(),
    }
}

/// What to say once about a certificate that Bex has remembered by itself. Nothing in it is out of the certificate.
pub(crate) fn remembered(one: &AcceptedCertificate) -> String {
    let certificate = ServerCertificate::of(one);
    let address = one.address.trim_start_matches("https://");
    let host = certificate.as_ref().map_or(address, |c| c.host());
    if one.by_itself == Some(ByItself::Renewed) {
        return format!(
            "The server {host} has a new certificate from the same authority. Bex has remembered it in place of the old one."
        );
    }
    let why = match &certificate {
        Some(certificate) => reasons(certificate),
        None => "Windows refuses it".into(),
    };
    let stops = if one.issuer_key.is_empty() {
        "will stop if it ever changes"
    } else {
        "will stop if it ever changes to one that isn't from the same authority"
    };
    format!(
        "Windows doesn't know the certificate of {host}: {why}. Bex has remembered this certificate and {stops}."
    )
}

/// That the file with the saved locations could not be read: the title of a dialog, and what else there is to say.
pub(crate) const UNREAD: &str = "The saved S3 locations couldn't be read";
pub(crate) fn unread(what: &Unread) -> String {
    match what {
        Unread::MovedTo(path) => format!(
            "Their file is damaged. Bex has kept it as {}. Add the locations again.",
            path.display()
        ),
        Unread::StillAt(path) => format!(
            "Bex can't read {}, and doesn't write over it. It tries again when you add a location: if it still can't, that location is gone when Bex ends.",
            path.display()
        ),
    }
}

/// For a tab whose saved location is gone, when nothing else explains that.
pub(crate) const UNSAVED: &str =
    "Bex has no saved S3 location for this place. Add it in the navigation pane.";

/// While Bex fetches by itself.
pub(crate) const CHECKING: &str = "Checking the server's certificate\u{2026}";

/// The same sentence where the settings let nobody trust a certificate.
pub(crate) fn when_refusing(text: &str) -> String {
    let text = text.replace(ASK, " Ask IT to let Windows trust it.");
    format!("{text} In Settings, Bex is set to refuse certificates that Windows doesn't know.")
}

/// That it worked, and the PC trusts the server for it.
pub(crate) fn completed(from: &str, by_windows: bool) -> String {
    let trusts = if by_windows {
        "Windows trusts the server now."
    } else {
        "The server is trusted now."
    };
    format!("Bex fetched the missing certificate from {from}. {trusts}")
}

/// The sentence for a folder that can't be shown, and its buttons (the table in ux-spec.md, section 15). `shown` is the
/// certificate that was refused, if that is the problem, and `saved` are all locations.
pub(crate) fn browsing(
    problem: Problem,
    (connection, saved): (&Connection, &Connections),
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
            Some(shown) => refused_certificate(problem, text, connection, saved, shown, format),
            None => text,
        }
    };
    let remedies = match problem {
        // The one that a file from IT solves for good.
        Problem::CertificateIssuerMissing if let Some(shown) = shown => {
            let fetch = offer(shown).map(|_| Remedy::FetchCertificate);
            let others = [
                Remedy::ShowCertificate,
                Remedy::ChooseCertificate,
                Remedy::EditLocation,
            ];
            fetch.into_iter().chain(others).collect()
        }
        problem if problem.is_about_certificate() && shown.is_some() => {
            vec![Remedy::ShowCertificate, Remedy::EditLocation]
        }
        // Nothing here can be trusted or typed otherwise to make it work: IT has to look at the server.
        Problem::Tls => vec![Remedy::TryAgain, Remedy::EditLocation, Remedy::CopyDetails],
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
        | Problem::CertificateExpired => "Not trusted",
        Problem::Tls => "Can't connect",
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
    /// For [`Remedy::ShowCertificate`] and [`Remedy::FetchCertificate`].
    pub certificate: Option<Arc<ServerCertificate>>,
    /// For [`Remedy::CopyDetails`].
    pub evidence: Option<Arc<Evidence>>,
    /// What Bex has decided about the certificate before that.
    pub decided: Option<Decided>,
}

/// More exact than [`browsing`], because the person is just typing these settings and can correct them.
pub(crate) fn diagnose(
    refused: &Refused,
    connection: &Connection,
    saved: &Connections,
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
            remedies.extend(offer(shown).map(|_| Remedy::FetchCertificate));
            remedies.push(Remedy::ShowCertificate);
            // Whoever issued it isn't the problem of one that is for another name, or too old.
            if matches!(
                problem,
                Problem::CertificateUntrusted | Problem::CertificateIssuerMissing
            ) {
                remedies.push(Remedy::ChooseCertificate);
            }
            let text = refused.text.clone();
            refused_certificate(problem, text, connection, saved, shown, format)
        }
        Problem::Tls => {
            remedies.push(Remedy::CopyDetails);
            not_encrypted(refused.text.clone(), refused.evidence.as_deref())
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
        Problem::PlainHttp => match encrypted_until_now(&address, connection, saved) {
            Some(text) => {
                format!("{text} Somebody may be between this PC and the server. Ask IT.")
            }
            None => {
                remedies.push(Remedy::UsePlainHttp);
                format!(
                    "{address} doesn't use encryption, so the endpoint has to start with http://. Then everybody on the network in between can read and change what you transfer."
                )
            }
        },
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
        evidence: refused.evidence.clone(),
        decided: refused.decided.as_deref().cloned(),
    }
}

/// Why there is no encryption at all, and who can do something about it. `text` is the sentence for the problem alone.
///
/// No certificate was judged, so none of this may sound as if trusting one could help.
pub(crate) fn not_encrypted(text: String, evidence: Option<&Evidence>) -> String {
    let Some(evidence) = evidence else {
        return text;
    };
    let allow = if evidence.has_tls_1_3() {
        "Ask IT: the server has to allow TLS 1.2 or 1.3, with a cipher that Windows has."
    } else {
        "Ask IT: the server has to allow TLS 1.2, with a cipher that Windows has, because this PC doesn't have TLS 1.3. No Windows 10 has it."
    };
    let why = match evidence.cause() {
        Cause::NothingInCommon => {
            format!("This PC and the server have no version of encryption in common. {allow}")
        }
        Cause::MaybeNothingInCommon => {
            format!("This PC and the server may have no version of encryption in common. {allow}")
        }
        Cause::HungUp => {
            format!("The server hangs up when encryption begins. It may not like the version. {allow}")
        }
        Cause::WantsCertificate => {
            "The server refused this PC. It may want a certificate from it, which Bex can't give. Ask IT.".into()
        }
        Cause::NotEncrypted => {
            "What answers there doesn't use encryption. Check the port in the endpoint, or ask IT.".into()
        }
        Cause::Unknown(Some(code)) => format!("Windows' number for the reason is 0x{code:08X}."),
        Cause::Unknown(None) => return text,
    };
    format!("{text} {why}")
}

const ASK: &str = " Ask IT whether this is the server's certificate before you trust it.";

/// Why a certificate was refused, and what can be done. `text` is the sentence for the problem alone.
///
/// The same words in a tab and in the dialog: they are how a person finds out which of the many reasons it is. They
/// quote nothing from the certificate but its dates, because whoever made it could go on in the voice of Bex, or send
/// people to a server of their own. Its names are in front of the certificate only, each in a row of its own.
fn refused_certificate(
    problem: Problem,
    text: String,
    connection: &Connection,
    saved: &Connections,
    shown: &ServerCertificate,
    format: &dyn Format,
) -> String {
    let host = shown.host();
    if let Some(warning) = certificate::known(shown, connection, saved).warning(host) {
        return warning;
    }
    let faults = shown.faults(Time::now());
    let first = faults.first().copied();
    let by_windows = connection.trust == Trust::System;
    match (problem, first) {
        (Problem::CertificateName, _) => format!(
            "The certificate of this server is for another name, not for {host}. Ask IT which address to use for it."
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
            "The certificate for {host} expired on {}. Whoever runs the server has to renew it.{ASK}",
            format.date(until)
        ),
        (_, Some(CertificateFault::SelfSigned)) => {
            format!("{text} The server made it itself: it is self-signed.{ASK}")
        }
        (_, Some(CertificateFault::UnknownAuthority))
            if let Some(origin) = shown.evidence.fetched() =>
        {
            format!(
                "{text} Bex fetched the missing certificate from {}. The chain is complete now, but it ends at an authority this PC doesn't know.{ASK}",
                origin.host
            )
        }
        (_, Some(CertificateFault::UnknownAuthority)) if by_windows => {
            format!("{text} This PC doesn't know whoever issued it.{ASK}")
        }
        (_, Some(CertificateFault::IssuerMissing)) if let Some(missing) = shown.missing() => {
            let what = if !by_windows {
                // Which file it doesn't go together with.
                text
            } else if shown.evidence.fetched().is_some() {
                format!(
                    "The certificate for {host} can't be checked yet: Bex fetched a certificate that was missing, and the one above it is missing too."
                )
            } else if shown.evidence.has_issuer() {
                format!(
                    "The certificate for {host} can't be checked: this PC doesn't know the authority above whoever issued it, and the server doesn't send its certificate."
                )
            } else {
                format!(
                    "The certificate for {host} can't be checked: this PC doesn't have the certificate of whoever issued it, and the server doesn't send it."
                )
            };
            match missing {
                Missing::At(offer) => format!(
                    "{what} Other programs fetch such a certificate from the network without a word. Bex can ask {} for it.",
                    offer.host()
                ),
                Missing::Nowhere => format!(
                    "{what} Bex can't fetch it, because the certificate doesn't say where it is.{ASK}"
                ),
                Missing::OtherKind => format!(
                    "{what} Bex can't fetch it: the certificate names an address for it, but none that starts with http://.{ASK}"
                ),
            }
        }
        // The sentence says already what is missing.
        (_, Some(CertificateFault::UnknownAuthority | CertificateFault::IssuerMissing))
        | (_, None) => text + ASK,
        // Withdrawn, damaged and the like: no word that makes it sound harmless.
        (_, Some(fault)) => format!(
            "{text} {} Ask IT about it.",
            certificate::in_words(fault, shown, format)
        ),
    }
}

/// Whether a certificate is known from an address that now answers without encryption.
fn used_encryption(address: &str, connection: &Connection, saved: &Connections) -> Option<String> {
    let here = bex_s3::certificate_address(&format!("https://{address}"));
    let accepted = |c: &Connection| c.accepted.iter().any(|one| one.address == here);
    let used = accepted(connection)
        || saved.connections.iter().any(accepted)
        || saved.vouched_at(&here).next().is_some();
    used.then(|| format!("{address} answers without encryption now. It used encryption before."))
}

/// The location that says `https://` for an address that now answers without encryption, and whether it is known to have
/// used encryption. Somebody in between can answer like that too, and "Use http://" would then do what they want.
fn encrypted_until_now(
    address: &str,
    connection: &Connection,
    saved: &Connections,
) -> Option<String> {
    if let Some(text) = used_encryption(address, connection, saved) {
        return Some(text);
    }
    let is_https = |c: &Connection| c.endpoint.as_deref().is_some_and(form::is_https);
    let is_this = |c: &Connection| !c.id.is_empty() && c.id == connection.id;
    let asks_for_it = !connection.accepted.is_empty()
        || matches!(connection.trust, Trust::File(_))
        || saved.connections.iter().any(|c| is_this(c) && is_https(c));
    if asks_for_it {
        return Some(format!(
            "{address} answers without encryption, but this location is set to use it."
        ));
    }
    let same = |c: &&Connection| {
        let endpoint = c.endpoint.as_deref().unwrap_or_default();
        is_https(c)
            && form::host_and_port(endpoint).is_some_and(|at| at.eq_ignore_ascii_case(address))
    };
    let other = saved.connections.iter().find(same)?;
    Some(format!(
        "{address} answers without encryption, but the location {} is set to use it.",
        other.name
    ))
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

/// `a, b and c`, and at most four of them. Of a long name the end counts: whose server it is stands there.
pub(crate) fn list(names: &[String]) -> String {
    const LONGEST: usize = 64;
    let short = |name: &String| match name.char_indices().rev().nth(LONGEST - 1) {
        Some((at, _)) if at > 0 => format!("\u{2026}{}", &name[at..]),
        _ => name.clone(),
    };
    let shown = if names.len() > 4 { 3 } else { names.len() };
    let more = names.len() - shown;
    let names: Vec<String> = names[..shown].iter().map(short).collect();
    match &names[..] {
        [] => String::new(),
        [one] => one.clone(),
        many if more > 0 => format!("{} and {more} others", many.join(", ")),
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
            evidence: None,
            decided: None,
        };
        let services = bex_platform::Services::fallback();
        diagnose(
            &refused,
            connection,
            &Connections::default(),
            &*services.format,
        )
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
            evidence: Arc::default(),
        }
    }

    #[test]
    fn no_encryption_is_not_a_matter_of_trust() {
        let nas = connection("https://nas");
        let services = bex_platform::Services::fallback();
        // No certificate was judged: nothing may send the person to look for a button that trusts one.
        assert_eq!(in_short(Problem::Tls), "Can't connect");
        let found = say_of(Problem::Tls, "", &nas, None);
        assert_eq!(found.remedies, [Remedy::CopyDetails]);
        let old = shown(Problem::CertificateUntrusted);
        for before in [None, Some(&old)] {
            let of = (&nas, &Connections::default());
            let (text, remedies) = browsing(
                Problem::Tls,
                of,
                "b",
                Action::List,
                before,
                &*services.format,
            );
            assert_eq!(
                remedies,
                [Remedy::TryAgain, Remedy::EditLocation, Remedy::CopyDetails]
            );
            assert!(
                !text.contains("trust") && !text.contains("ertificate"),
                "{text}"
            );
        }
        // With nothing known, there is nothing to add.
        let alone = Problem::Tls.explain(&nas, "b", Action::List);
        assert_eq!(not_encrypted(alone.clone(), None), alone);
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
            text.starts_with("The certificate for nas isn't trusted by Windows. This PC doesn't know whoever issued it. Ask IT whether"),
            "{text}"
        );
        assert_eq!(remedies, both);

        let missing = Problem::CertificateIssuerMissing;
        let (text, remedies) = say(missing, &nas, &shown(missing));
        assert!(text.contains("a certificate above it is missing"), "{text}");
        assert_eq!(remedies, both);
        // In a tab too: a file from IT solves it for good.
        let services = bex_platform::Services::fallback();
        let (_, remedies) = browsing(
            missing,
            (&nas, &Connections::default()),
            "b",
            Action::List,
            Some(&shown(missing)),
            &*services.format,
        );
        assert!(remedies.starts_with(&both), "{remedies:?}");
        // With a chosen certificate that isn't the issuer's, that one is the point.
        let chosen = Connection {
            trust: Trust::File("C:\\ca.pem".into()),
            ..nas.clone()
        };
        let (text, _) = say(missing, &chosen, &shown(missing));
        assert!(text.contains("C:\\ca.pem"), "{text}");

        let itself = ServerCertificate {
            self_signed: true,
            ..shown(untrusted)
        };
        assert!(say(untrusted, &nas, &itself).0.contains("self-signed"));

        let name = Problem::CertificateName;
        let (text, remedies) = say(name, &nas, &shown(name));
        assert!(
            text.ends_with("not for nas. Ask IT which address to use for it."),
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
        let mut saved = Connections::default();
        let say = |nas: &Connection, saved: &Connections| {
            let now = shown(problem);
            let list = Action::List;
            let of = (nas, saved);
            browsing(problem, of, "b", list, Some(&now), &*services.format).0
        };
        assert!(say(&nas, &saved).contains("isn't the one you trusted before"));
        // One for another address is none for this one.
        let before = std::mem::take(&mut nas.accepted).remove(0);
        nas.accepted.push(bex_settings::AcceptedCertificate {
            address: "https://nas:9000".into(),
            ..before.clone()
        });
        assert!(!say(&nas, &saved).contains("before."));

        // A second location for the same server says so too, although accepting counts for the first only.
        nas.id = "second".into();
        let reports = Connection {
            id: "first".into(),
            name: "Reports".into(),
            accepted: vec![before.clone()],
            ..nas.clone()
        };
        saved.connections = vec![reports, nas.clone()];
        let text = say(&nas, &saved);
        assert!(
            text.contains("isn't the one that is trusted for this address in the location Reports. The server may"),
            "{text}"
        );
        // This very one is trusted there.
        let same = shown(problem).accept();
        saved.connections[0].accepted.push(same);
        assert!(!say(&nas, &saved).contains("Reports"));
        // What was forgotten in the dialog is still saved, and no reason to warn.
        saved.connections.remove(0);
        saved.connections[0].accepted = vec![before];
        assert!(!say(&nas, &saved).contains("trusted before"));

        // Nobody ever had to accept anything, because Windows did.
        saved.connections.clear();
        saved.vouch("https://nas:443", &"cd".repeat(32));
        let text = say(&nas, &saved);
        assert!(
            text.starts_with("Until now Windows trusted the certificate of nas. Now the server"),
            "{text}"
        );
        // It is the same one, only that Windows refuses it now.
        saved.vouch("https://nas:443", &shown(problem).sha256);
        assert!(!say(&nas, &saved).contains("Until now"));
    }

    /// Whoever is in between makes the certificate, and with it an address for its issuer that nobody answers at.
    #[test]
    fn a_fetch_that_failed_hides_no_warning() {
        let problem = Problem::CertificateIssuerMissing;
        let mut before = shown(problem);
        before.sha256 = "cd".repeat(32);
        let nas = connection("https://nas");
        let mut remembers = nas.clone();
        remembers.accepted = vec![bex_settings::AcceptedCertificate {
            by_itself: Some(ByItself::First),
            ..before.accept()
        }];
        let nothing = Connections::default();
        let mut vouched = Connections::default();
        vouched.vouch("https://nas:443", "ab");
        let services = bex_platform::Services::fallback();
        let say = |connection: &Connection, saved: &Connections, unknown| {
            let (now, of) = (shown(problem), (connection, saved));
            let list = Action::List;
            let (text, _) = browsing(problem, of, "b", list, Some(&now), &*services.format);
            let buttons = vec![Remedy::FetchCertificate, Remedy::ShowCertificate];
            let failed = Some(("192.0.2.1", Unfetched::NoAnswer));
            refused((text, buttons), &now, of, failed, unknown)
        };
        let remember = UnknownCertificate::Remember;
        for (connection, saved, warning) in [
            (
                &remembers,
                &nothing,
                "isn't the one that Bex has remembered for it.",
            ),
            (&nas, &vouched, "Until now Windows trusted the certificate"),
        ] {
            let (text, buttons) = say(connection, saved, remember);
            assert!(text.contains(warning), "{text}");
            assert!(text.contains("somebody is between"), "{text}");
            assert!(
                text.ends_with(
                    "Bex asked 192.0.2.1 for a certificate that is missing, but it didn't answer."
                ),
                "{text}"
            );
            assert_eq!(buttons, [Remedy::ShowCertificate, Remedy::FetchAgain]);
        }
        let (text, buttons) = say(&nas, &nothing, remember);
        assert!(text.starts_with("Bex asked 192.0.2.1 for the missing"));
        assert_eq!(buttons, [Remedy::FetchAgain, Remedy::ShowCertificate]);
        for (connection, saved) in [(&nas, &nothing), (&remembers, &nothing), (&nas, &vouched)] {
            let (text, _) = say(connection, saved, UnknownCertificate::Refuse);
            let end = "Bex is set to refuse certificates that Windows doesn't know.";
            assert!(text.ends_with(end), "{text}");
        }
    }

    /// The buckets in front of a server are that server.
    #[test]
    fn a_bucket_with_another_certificate_than_the_endpoint() {
        let mut now = shown(Problem::CertificateUntrusted);
        now.address = "https://reports.nas:443".into();
        let nas = connection("https://nas");
        let mut saved = Connections::default();
        saved.vouch("https://nas:443", "ab");
        let known = |saved: &Connections| certificate::known(&now, &nas, saved);
        assert_eq!(known(&saved), certificate::Known::Vouched);
        saved.vouch("https://nas:443", &now.sha256);
        assert_eq!(known(&saved), certificate::Known::Nothing);
    }

    #[test]
    fn no_sentence_repeats_what_the_certificate_says() {
        let nas = connection("https://nas");
        let services = bex_platform::Services::fallback();
        for problem in [
            Problem::CertificateUntrusted,
            Problem::CertificateIssuerMissing,
            Problem::CertificateName,
            Problem::CertificateExpired,
        ] {
            for code in [
                None,
                Some(0x800B_010C),
                Some(0x800B_0111),
                Some(0x8009_6004),
            ] {
                let theirs = ServerCertificate {
                    issuer: "ISSUER".into(),
                    subject: "SUBJECT".into(),
                    names: vec!["NAME".into()],
                    code,
                    ..shown(problem)
                };
                let mut said = say_of(problem, "", &nas, Some(&theirs)).text;
                for fault in theirs.faults(Time::now()) {
                    said += &certificate::in_words(fault, &theirs, &*services.format);
                }
                for word in ["ISSUER", "SUBJECT", "NAME", "If you know this server"] {
                    assert!(!said.contains(word), "{said}");
                }
            }
        }
    }

    #[test]
    fn a_server_that_was_encrypted_is_not_followed_to_http() {
        let services = bex_platform::Services::fallback();
        let say = |connection: &Connection, saved: &Connections| {
            let refused = Refused {
                problem: Problem::PlainHttp,
                text: String::new(),
                error: Error::other("x"),
                certificate: None,
                evidence: None,
                decided: None,
            };
            let found = diagnose(&refused, connection, saved, &*services.format);
            let offers = found.remedies.contains(&Remedy::UsePlainHttp);
            assert_eq!(offers, found.text.contains("http://"), "{}", found.text);
            assert_ne!(offers, found.text.contains("Ask IT."), "{}", found.text);
            (offers, found.text)
        };
        let new = connection("https://NAS:9000");
        let mut saved = Connections::default();
        assert!(say(&new, &saved).0, "only a location that is being added");

        saved.vouch("https://nas:9000", "ab");
        let (_, text) = say(&new, &saved);
        assert!(text.contains("It used encryption before."), "{text}");
        saved.vouched.clear();

        let mut trusts = new.clone();
        let mut accepted = shown(Problem::CertificateUntrusted).accept();
        accepted.address = "https://nas:9000".into();
        trusts.accepted = vec![accepted];
        assert!(
            say(&trusts, &saved)
                .1
                .contains("It used encryption before.")
        );
        let with_file = Connection {
            trust: Trust::File("C:\\ca.pem".into()),
            ..new.clone()
        };
        assert!(!say(&with_file, &saved).0);

        // Saved with https://, here and in another location. Another server is no reason.
        let first = Connection {
            id: "first".into(),
            name: "Reports".into(),
            ..new.clone()
        };
        saved.connections = vec![first.clone()];
        assert!(
            say(&first, &saved)
                .1
                .contains("this location is set to use it")
        );
        assert!(
            say(&new, &saved)
                .1
                .contains("the location Reports is set to use it")
        );
        assert!(say(&connection("https://other:9000"), &saved).0);
        saved.connections[0].endpoint = Some("http://nas:9000".into());
        assert!(say(&new, &saved).0);
    }

    #[test]
    fn long_names_keep_their_end() {
        let long = format!("{}.evil.example", "a".repeat(100));
        let text = list(&[long, "nas".into()]);
        assert!(text.starts_with('\u{2026}') && text.ends_with(".evil.example and nas"));
        assert_eq!(text.chars().count(), 65 + " and nas".len());
        let names: Vec<String> = (0..6).map(|n| n.to_string()).collect();
        assert_eq!(list(&names), "0, 1, 2 and 3 others");
        assert_eq!(list(&names[..4]), "0, 1, 2 and 3");
    }

    #[test]
    fn every_problem_of_a_folder_has_a_button() {
        let services = bex_platform::Services::fallback();
        let connection = connection("https://nas");
        let saved = Connections::default();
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
                (&connection, &saved),
                "b",
                Action::List,
                None,
                &*services.format,
            );
            assert!(!text.is_empty() && !remedies.is_empty(), "{problem:?}");
            let seen = shown(problem);
            let (_, remedies) = browsing(
                problem,
                (&connection, &saved),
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
            ..connection.clone()
        };
        let settings = Problem::Settings;
        let (text, _) = browsing(
            settings,
            (&nowhere, &saved),
            "b",
            Action::List,
            None,
            &*services.format,
        );
        assert!(!text.contains("Amazon"), "{text}");
    }
}
