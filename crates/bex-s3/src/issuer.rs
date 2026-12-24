//! Fetching the certificate of an authority that a server leaves out.
//!
//! Many servers send only their own certificate. It names an address where the one of whoever issued it can be had, and
//! Windows' own programs go there without a word. Bex does it too, once for each certificate and run, unless the person has
//! switched that off (`Keeper::mend` in `decide.rs`). Then it says whom it would ask ([`Offer::host`]), and does it when a
//! button with that name on it is pressed. Nothing else in Bex leads here.
//!
//! The address is out of a certificate that nobody has checked, so an attacker may have written it. That decides how it
//! is fetched:
//!
//! - Only `http://`, by a plain GET of our own. Windows' function for this (`CryptRetrieveObjectByUrlW`) also knows
//!   `ldap:` and `file:`, follows redirects and answers a server that asks for a Windows sign-in, which would hand the
//!   account's password hash to whoever is named. Here there is nothing that could.
//! - No redirects, no cookies, no sign-in, a small answer, little time.
//! - What comes back has to be the certificate that signed the one it is for. Anything else is thrown away.
//!
//! And nothing that was fetched is trusted. It only is a link that lets Windows go on to an authority that it knows, or
//! doesn't: see `Judge` in `tls.rs`, which keeps it apart from the certificates of a file that somebody chose.

use std::{fmt, io::Read as _, sync::Arc, time::Duration};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use bex_settings::FetchedCertificate;
use ureq::{
    Agent,
    unversioned::transport::{ConnectProxyConnector, Connector as _},
};

use crate::{
    certificate::{self, Der, SEQUENCE},
    problem::{Fault, Problem},
    sign, time,
    wire::{self, Dial, Later, Limits, Stop},
};

/// A certificate has 1 to 3 KB, and a `.p7b` with a whole chain some more.
const LARGEST: u64 = 64 << 10;
/// Nobody writes a longer address into a certificate.
const LONGEST_ADDRESS: usize = 1024;
/// So long one certificate may take, from looking up the name to the last byte.
const PATIENCE: Duration = Duration::from_secs(15);
/// So many one press fetches at most, each from the address in the one before.
pub(crate) const MOST_IN_A_ROW: usize = 4;
/// So many a location keeps. A chain is three or four long, and a renewed authority adds one.
const MOST_KEPT: usize = 16;
/// So long the name of a server is in a sentence or on a button.
const LONGEST_NAME: usize = 48;

/// An address out of a certificate that Bex would ask: `http://`, a server's name or number, and nothing that could be
/// taken for something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    /// `pki.company.example`, in small letters, with the port if it isn't the usual one.
    server: String,
    path: String,
}

impl Source {
    /// `None` for everything that Bex doesn't ask: other kinds of address, a name and a password in front of the
    /// server's, and whatever isn't exactly an address.
    pub fn parse(address: &[u8]) -> Option<Self> {
        let address = std::str::from_utf8(address).ok()?;
        let odd = |b: u8| !b.is_ascii_graphic() || br#""<>\^`{|}"#.contains(&b);
        if address.len() > LONGEST_ADDRESS || address.bytes().any(odd) {
            return None;
        }
        let (scheme, rest) = address.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("http") {
            return None;
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (server, path) = rest.split_at(end);
        // What is in front of an @ looks like the server and isn't.
        if server.contains('@') {
            return None;
        }
        let (name, port) = match server.rsplit_once(':') {
            Some((name, port)) if !port.contains(']') => {
                let digits = port.bytes().all(|b| b.is_ascii_digit());
                let port = port
                    .parse::<u16>()
                    .ok()
                    .filter(|port| digits && *port > 0)?;
                (name, port)
            }
            _ => (server, 80),
        };
        let name = server_name(name)?;
        let path = path.split('#').next().unwrap_or_default();
        let slash = if path.starts_with('/') { "" } else { "/" };
        Some(Self {
            server: match port {
                80 => name,
                port => format!("{name}:{port}"),
            },
            path: format!("{slash}{path}"),
        })
    }

    pub fn address(&self) -> String {
        format!("http://{}{}", self.server, self.path)
    }

    /// Whether both are at the same server, at the same port.
    pub fn is_at(&self, other: &Self) -> bool {
        self.server == other.server
    }

    /// The server as a person sees it. A long name keeps its end, which says whose it is.
    fn host(&self) -> String {
        shortened(&self.server)
    }
}

/// The name of a server, or its number, if it can only be read as that one. Names in other alphabets are written as
/// `xn--…` in a certificate and are shown like that: many letters look like others.
fn server_name(name: &str) -> Option<String> {
    if let Some(number) = name.strip_prefix('[') {
        let number: std::net::Ipv6Addr = number.strip_suffix(']')?.parse().ok()?;
        return Some(format!("[{number}]"));
    }
    let last = name.rsplit('.').next()?;
    // `2130706433` and `0x7f.1` are numbers too, which nobody can read.
    let is_number = last.bytes().all(|b| b.is_ascii_digit())
        || last
            .get(..2)
            .is_some_and(|start| start.eq_ignore_ascii_case("0x"));
    if is_number {
        let number: std::net::Ipv4Addr = name.parse().ok()?;
        return Some(number.to_string());
    }
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    (name.len() <= 253 && name.split('.').all(is_label)).then(|| name.to_ascii_lowercase())
}

/// All of it is ASCII.
fn shortened(server: &str) -> String {
    if server.len() <= LONGEST_NAME {
        return server.to_owned();
    }
    let (start, end) = (12, LONGEST_NAME - 13);
    format!(
        "{}\u{2026}{}",
        &server[..start],
        &server[server.len() - end..]
    )
}

/// A certificate that is missing between a server and an authority, and where Bex can fetch it. Made by
/// [`ServerCertificate::offer`](crate::ServerCertificate::offer) and good for one press of a person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The server that shows the certificate, `https://minio.local:9000`, and the fingerprint of what it shows.
    pub(crate) address: String,
    pub(crate) shown: String,
    /// The certificate whose issuer is missing.
    pub(crate) below: Arc<[u8]>,
    pub(crate) source: Source,
}

impl Offer {
    /// The server that would be asked: `pki.company.example`, with the port if it isn't 80. Only letters, digits and
    /// a few marks, and never longer than a line.
    pub fn host(&self) -> String {
        self.source.host()
    }

    /// The whole address, for the technical text.
    pub fn from(&self) -> String {
        self.source.address()
    }
}

/// Whether a missing certificate can be fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    /// From there, if the person wants that.
    At(Offer),
    /// The certificate names no address for it.
    Nowhere,
    /// It names one, of a kind that Bex doesn't ask.
    OtherKind,
}

impl Missing {
    pub(crate) fn of(address: &str, shown: &str, below: &[u8]) -> Self {
        let named = certificate::issuer_addresses(below);
        if named.is_empty() {
            return Self::Nowhere;
        }
        match named.into_iter().find_map(Source::parse) {
            Some(source) => Self::At(Offer {
                address: address.into(),
                shown: shown.into(),
                below: below.into(),
                source,
            }),
            None => Self::OtherKind,
        }
    }
}

/// Why nothing was fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfetched {
    /// The person stopped it.
    Stopped,
    /// No server has this name.
    HostUnknown,
    /// It refuses connections, or can't be reached.
    Unreachable,
    /// It is silent, or too slow.
    NoAnswer,
    /// It answered with this status and no certificate.
    Status(u16),
    /// It wants to know who asks.
    WantsSignIn,
    /// It names another address.
    Moved,
    /// What it sent is too large for a certificate, or something else.
    NotACertificate,
    /// It sent a certificate, but not the one that signed this one.
    NotTheIssuer,
}

impl Unfetched {
    fn of(fault: &Fault) -> Self {
        match fault.problem {
            Problem::Cancelled => Self::Stopped,
            Problem::HostUnknown => Self::HostUnknown,
            Problem::ConnectionRefused | Problem::CantConnect | Problem::Proxy => Self::Unreachable,
            Problem::NotS3 => Self::NotACertificate,
            _ => Self::NoAnswer,
        }
    }
}

impl fmt::Display for Unfetched {
    /// As a part of a sentence that has named the server: "it didn't answer".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("it was stopped"),
            Self::HostUnknown => f.write_str("this PC can't find a server with that name"),
            Self::Unreachable => f.write_str("it can't be reached"),
            Self::NoAnswer => f.write_str("it didn't answer"),
            Self::Status(status) => write!(f, "it has none there (HTTP {status})"),
            Self::WantsSignIn => f.write_str("it wants a sign-in, which Bex doesn't give"),
            Self::Moved => f.write_str("it names another address, which Bex doesn't follow"),
            Self::NotACertificate => f.write_str("what it sent isn't a certificate"),
            Self::NotTheIssuer => {
                f.write_str("the certificate it sent isn't the one that issued this one")
            }
        }
    }
}

/// Fetches the certificate that an offer is about, and nothing else: one GET to the address of the offer. Blocks.
pub(crate) fn fetch(
    offer: &Offer,
    proxy: Option<ureq::Proxy>,
    stop: &Stop,
) -> Result<FetchedCertificate, Unfetched> {
    let from = offer.source.address();
    log::info!("asking {from} for a missing certificate");
    let result = get(&from, proxy, &stop.clone().within(PATIENCE)).and_then(|bytes| {
        let all = certificates_in(&bytes).ok_or(Unfetched::NotACertificate)?;
        let issuer = all.into_iter().find(|one| has_issued(one, &offer.below));
        issuer.ok_or(Unfetched::NotTheIssuer)
    });
    match result {
        Ok(der) => {
            log::info!("{from} sent the certificate {}", sign::sha256_hex(&der));
            Ok(FetchedCertificate {
                certificate: BASE64_STANDARD.encode(der),
                from,
                fetched_on: Some(time::now()),
                by_itself: false,
            })
        }
        Err(why) => {
            log::info!("{from}: {why}");
            Err(why)
        }
    }
}

fn get(from: &str, proxy: Option<ureq::Proxy>, stop: &Stop) -> Result<Vec<u8>, Unfetched> {
    let config = Agent::config_builder()
        // Never one out of the environment, which ureq would take by itself.
        .proxy(proxy)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .max_idle_connections(0)
        .max_response_header_size(16 << 10)
        .user_agent("bex")
        .build();
    let connector = ().chain(ConnectProxyConnector::default()).chain(Dial);
    let agent = Agent::with_parts(config, connector, Later);
    let limits = Limits {
        stop: stop.clone(),
        connect: Duration::from_secs(5),
        silence: Duration::from_secs(10),
        sending: None,
    };
    let failed = |error| {
        let fault = wire::fault(error);
        log::info!("{from}: {:?}: {}", fault.problem, fault.message);
        Unfetched::of(&fault)
    };
    limits.apply(|| {
        let answer = agent.get(from).call().map_err(failed)?;
        match answer.status().as_u16() {
            200 => {}
            401 | 407 => return Err(Unfetched::WantsSignIn),
            300..=399 => return Err(Unfetched::Moved),
            status => return Err(Unfetched::Status(status)),
        }
        let mut bytes = Vec::new();
        let mut body = answer.into_body().into_reader().take(LARGEST + 1);
        body.read_to_end(&mut bytes)
            .map_err(|error| failed(error.into()))?;
        if bytes.len() as u64 > LARGEST {
            return Err(Unfetched::NotACertificate);
        }
        Ok(bytes)
    })
}

/// The certificates in an answer: a single one, or a `.p7b` with some, each in binary or as text.
fn certificates_in(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let text;
    let der = if bytes.trim_ascii_start().starts_with(b"-----BEGIN ") {
        let whole = std::str::from_utf8(bytes).ok()?.trim();
        let (first, rest) = whole.split_once('\n')?;
        let (body, last) = rest.rsplit_once('\n')?;
        let kind = first.trim().strip_prefix("-----BEGIN ")?;
        // One block. Another one after it would be a line that isn't Base64.
        if last.trim().strip_prefix("-----END ")? != kind {
            return None;
        }
        let body: String = body.split_ascii_whitespace().collect();
        text = BASE64_STANDARD.decode(body).ok()?;
        &text[..]
    } else {
        bytes
    };
    let mut rest = Der(der);
    let (whole, _) = rest.whole()?;
    if !rest.0.is_empty() {
        return None;
    }
    if certificate::read(whole).is_some() {
        return Some(vec![whole.to_vec()]);
    }
    bundled(whole)
}

/// The certificates of PKCS #7 "signed data", which is what a `.p7b` is. RFC 5280 allows it for issuers' certificates.
fn bundled(der: &[u8]) -> Option<Vec<Vec<u8>>> {
    const SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 7, 2];
    let mut outer = Der(der).inside(SEQUENCE)?;
    if outer.next()? != (0x06, SIGNED_DATA) {
        return None;
    }
    let mut data = outer.inside(0xA0)?.inside(SEQUENCE)?;
    data.next()?; // the version
    data.next()?; // the algorithms
    data.next()?; // what was signed: nothing
    let mut list = data.inside(0xA0)?;
    let mut found = Vec::new();
    while let Some((whole, _)) = list.whole() {
        if certificate::read(whole).is_some() && found.len() < MOST_KEPT {
            found.push(whole.to_vec());
        }
    }
    (!found.is_empty()).then_some(found)
}

/// Whether `issuer` is the certificate that `below` was signed with. By its name, and by the signature itself.
pub(crate) fn has_issued(issuer: &[u8], below: &[u8]) -> bool {
    let names = certificate::raw_names(issuer).zip(certificate::raw_names(below));
    names.is_some_and(|((_, subject), (wanted, _))| subject == wanted)
        && system::has_signed(issuer, below)
}

/// The certificate itself, if what was saved is one.
pub(crate) fn der(one: &FetchedCertificate) -> Option<Vec<u8>> {
    BASE64_STANDARD
        .decode(&one.certificate)
        .ok()
        .filter(|der| certificate::read(der).is_some())
}

/// Adds one to those of a location. The oldest one goes when there are too many.
pub(crate) fn keep(all: &mut Vec<FetchedCertificate>, one: FetchedCertificate) {
    all.retain(|old| old.certificate != one.certificate);
    if all.len() >= MOST_KEPT {
        all.remove(0);
    }
    all.push(one);
}

/// What a person needs to know about a certificate that was fetched for a location: for the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origin {
    /// Whom it was issued to, in one short line. Whoever made it wrote that.
    pub name: String,
    /// The server it came from, as [`Offer::host`] has shown it.
    pub host: String,
    /// The whole address.
    pub from: String,
    /// When it was fetched, in seconds since 1970.
    pub on: Option<i64>,
    /// The SHA-256 of the certificate: 64 hexadecimal digits in small letters.
    pub sha256: String,
    /// Bex fetched it without being asked.
    pub by_itself: bool,
}

impl Origin {
    /// Reads one that was saved. What can't be read has no name.
    pub fn of(one: &FetchedCertificate) -> Self {
        let source = Source::parse(one.from.as_bytes());
        let der = der(one).unwrap_or_default();
        Self {
            name: certificate::read(&der).unwrap_or_default().subject,
            host: source.as_ref().map(Source::host).unwrap_or_default(),
            from: source.as_ref().map(Source::address).unwrap_or_default(),
            on: one.fetched_on,
            sha256: sign::sha256_hex(&der),
            by_itself: one.by_itself,
        }
    }
}

#[cfg(windows)]
mod system {
    /// Whether the key in `issuer` made the signature of `below`. Windows computes, and asks nobody.
    pub(super) fn has_signed(issuer: &[u8], below: &[u8]) -> bool {
        crate::win::has_signed(issuer, below)
    }
}

/// The Mac's, for development. It has no question for the signature alone, so it also looks at the dates.
#[cfg(not(windows))]
mod system {
    use security_framework::{certificate::SecCertificate, policy::SecPolicy, trust::SecTrust};

    pub(super) fn has_signed(issuer: &[u8], below: &[u8]) -> bool {
        let check = || {
            let issuer = SecCertificate::from_der(issuer).ok()?;
            let below = SecCertificate::from_der(below).ok()?;
            let policy = [SecPolicy::create_x509()];
            let mut trust = SecTrust::create_with_certificates(&[below], &policy).ok()?;
            trust.set_network_fetch_allowed(false).ok()?;
            trust.set_anchor_certificates(&[issuer]).ok()?;
            trust.set_trust_anchor_certificates_only(true).ok()?;
            trust.evaluate_with_error().ok()
        };
        check().is_some()
    }
}

#[cfg(test)]
mod tests;
