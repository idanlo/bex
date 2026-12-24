//! A server's certificate that was refused, in the words of people.
//!
//! Windows only says "not trusted". Who made the certificate, for which names it is and its fingerprint is what a person
//! has to know to decide about it. All of it comes from the certificate that the refused connection showed: a second
//! connection to have a look could be shown another one.

use bex_core::entry::Time;
use bex_settings::AcceptedCertificate;

use crate::{problem::Problem, sign};

/// A certificate that a server showed and that was refused. Accepting it makes an [`AcceptedCertificate`] of this very
/// one.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerCertificate {
    /// Who showed it: `https://minio.local:9000`, always with the port, in small letters.
    pub address: String,
    /// The SHA-256 of the whole certificate: 64 hexadecimal digits in small letters.
    pub sha256: String,
    /// Why it was refused.
    pub problem: Problem,
    /// Windows' number for that: `CERT_E_UNTRUSTEDROOT`.
    pub code: Option<u32>,
    /// Whom it was issued to.
    pub subject: String,
    /// Who vouches for it.
    pub issuer: String,
    /// The certificate vouches for itself.
    pub self_signed: bool,
    /// The names and addresses it is for.
    pub names: Vec<String>,
    /// From when until when it is valid.
    pub valid: Option<(Time, Time)>,
}

impl ServerCertificate {
    /// `der` is the certificate as the server sent it.
    pub(crate) fn new(address: &str, der: &[u8], problem: Problem, code: Option<u32>) -> Self {
        let read = read(der).unwrap_or_else(|| {
            log::warn!("can't read the certificate of {address}");
            Read::default()
        });
        Self {
            address: address.into(),
            sha256: sign::sha256_hex(der),
            problem,
            code,
            subject: read.subject,
            issuer: read.issuer,
            self_signed: read.self_signed,
            names: read.names,
            valid: read.valid,
        }
    }

    /// The server's name or address, without the port.
    pub fn host(&self) -> &str {
        let rest = self
            .address
            .split_once("://")
            .map_or(&*self.address, |(_, rest)| rest);
        let host = rest.rsplit_once(':').map_or(rest, |(host, _)| host);
        host.trim_start_matches('[').trim_end_matches(']')
    }

    /// The fingerprint as Windows, browsers and `openssl` write it: `AB:CD:…`.
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.sha256)
    }

    /// Everything that is wrong with it. The first is why it was refused. Windows names only one reason, and accepting
    /// sets all of them aside.
    pub fn faults(&self, now: Time) -> Vec<Fault> {
        let mut faults = Vec::new();
        let mut add = |fault| {
            if !faults.contains(&fault) {
                faults.push(fault);
            }
        };
        let not_yet = self.valid.is_some_and(|(from, _)| now < from);
        match self.problem {
            Problem::CertificateExpired if not_yet => add(Fault::NotYetValid),
            Problem::CertificateExpired => add(Fault::Expired),
            Problem::CertificateName => add(Fault::OtherName),
            Problem::CertificateIssuerMissing => add(Fault::IssuerMissing),
            _ => add(match self.code {
                Some(0x8009_2010 | 0x800B_010C) => Fault::Revoked,
                Some(0x800B_0111) => Fault::Distrusted,
                Some(0x8009_6004) => Fault::Damaged,
                Some(0x800B_0110) => Fault::OtherPurpose,
                None | Some(0x8009_0325 | 0x800B_0109 | 0x800B_0112 | 0x8009_0327)
                    if self.self_signed =>
                {
                    Fault::SelfSigned
                }
                None | Some(0x8009_0325 | 0x800B_0109 | 0x800B_0112 | 0x8009_0327) => {
                    Fault::UnknownAuthority
                }
                Some(_) => Fault::Refused,
            }),
        }
        // Windows names one, and these can be seen here.
        if !self.names.is_empty() && !self.is_for(self.host()) {
            add(Fault::OtherName);
        }
        if not_yet {
            add(Fault::NotYetValid);
        } else if self.valid.is_some_and(|(_, until)| until < now) {
            add(Fault::Expired);
        }
        if self.self_signed {
            add(Fault::SelfSigned);
        }
        faults
    }

    /// Whether one of its names is this one. Only to say more: whether that is so is for Windows to judge.
    fn is_for(&self, host: &str) -> bool {
        self.names.iter().any(|name| {
            let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
            match name.strip_prefix("*.") {
                Some(domain) => host
                    .split_once('.')
                    .is_some_and(|(_, rest)| same(rest, domain)),
                None => same(name, host),
            }
        })
    }

    /// The same certificate, accepted by a person now. The log says so: it counts at once in a connection that is being
    /// tested, also when nobody saves the location afterwards.
    pub fn accept(&self) -> AcceptedCertificate {
        let code = self
            .code
            .map_or_else(String::new, |code| format!(" (0x{code:08X})"));
        log::warn!(
            "the certificate {} at {} was trusted by the person at this PC. It was refused: {:?}{code}",
            self.sha256,
            self.address,
            self.problem
        );
        AcceptedCertificate {
            address: self.address.clone(),
            sha256: self.sha256.clone(),
            issued_to: self.subject.clone(),
            issued_by: self.issuer.clone(),
            valid_until: self.valid.and_then(|(_, until)| until.unix_seconds()),
            reason: format!("{:?}{code}", self.problem),
            accepted_on: Time::now().unix_seconds(),
        }
    }
}

/// Something that is wrong with a certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It vouches for itself.
    SelfSigned,
    /// Whoever issued it isn't trusted on this PC.
    UnknownAuthority,
    /// Neither the server nor this PC has the certificate of whoever issued it.
    IssuerMissing,
    /// It is for another server.
    OtherName,
    /// It isn't valid any more.
    Expired,
    /// It isn't valid yet, or this PC's clock is wrong.
    NotYetValid,
    /// Whoever issued it has withdrawn it.
    Revoked,
    /// This PC is told not to trust it.
    Distrusted,
    /// Its signature is wrong.
    Damaged,
    /// It isn't made for servers.
    OtherPurpose,
    /// Anything else.
    Refused,
}

/// `AB:CD:…` of `abcd…`.
pub fn fingerprint(sha256: &str) -> String {
    let digits: Vec<char> = sha256.to_ascii_uppercase().chars().collect();
    let pairs: Vec<String> = digits.chunks(2).map(|pair| pair.iter().collect()).collect();
    pairs.join(":")
}

/// What a certificate says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Read {
    subject: String,
    issuer: String,
    self_signed: bool,
    names: Vec<String>,
    valid: Option<(Time, Time)>,
}

/// Reads the parts of an X.509 certificate that people understand.
fn read(der: &[u8]) -> Option<Read> {
    let mut certificate = Der(der).inside(SEQUENCE)?;
    let mut fields = certificate.inside(SEQUENCE)?;
    if fields.0.first() == Some(&0xA0) {
        fields.next()?; // the version
    }
    fields.next()?; // the serial number
    fields.next()?; // the algorithm
    let (_, issuer) = fields.next()?;
    let mut validity = fields.inside(SEQUENCE)?;
    let valid = validity.time().zip(validity.time());
    let (_, subject) = fields.next()?;
    fields.next()?; // the key
    let mut names = Vec::new();
    while let Some((tag, content)) = fields.next() {
        if tag == 0xA3 {
            names = alternative_names(Der(content)).unwrap_or_default();
        }
    }
    let common = common_name(Der(subject));
    if names.is_empty() {
        names.extend(common.clone());
    }
    Some(Read {
        self_signed: issuer == subject,
        issuer: common_name(Der(issuer)).unwrap_or_default(),
        subject: common.unwrap_or_default(),
        names,
        valid,
    })
}

const SEQUENCE: u8 = 0x30;

/// Some DER, read from the front.
#[derive(Clone, Copy)]
struct Der<'a>(&'a [u8]);

impl<'a> Der<'a> {
    /// The next value: its tag and its content.
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.0.split_first()?;
        let (&first, rest) = rest.split_first()?;
        let (length, rest) = if first < 0x80 {
            (usize::from(first), rest)
        } else {
            let digits = usize::from(first & 0x7F);
            if digits > 4 || digits > rest.len() {
                return None;
            }
            let (digits, rest) = rest.split_at(digits);
            let length = digits.iter().fold(0, |n, d| n << 8 | usize::from(*d));
            (length, rest)
        };
        if length > rest.len() {
            return None;
        }
        let (content, rest) = rest.split_at(length);
        self.0 = rest;
        Some((tag, content))
    }

    /// The content of the next value, if it has this tag.
    fn inside(&mut self, wanted: u8) -> Option<Der<'a>> {
        self.next()
            .filter(|(tag, _)| *tag == wanted)
            .map(|(_, content)| Der(content))
    }

    /// `261224093000Z` or `20261224093000Z`.
    fn time(&mut self) -> Option<Time> {
        let (tag, content) = self.next()?;
        let text = std::str::from_utf8(content).ok()?;
        let (year, rest) = match tag {
            0x17 => {
                let year: i64 = text.get(..2)?.parse().ok()?;
                (if year < 50 { 2000 } else { 1900 } + year, text.get(2..)?)
            }
            0x18 => (text.get(..4)?.parse().ok()?, text.get(4..)?),
            _ => return None,
        };
        let part = |at: usize| rest.get(at..at + 2)?.parse::<i64>().ok();
        let days = days_from_civil(year, part(0)?, part(2)?);
        let seconds = part(4)? * 3600 + part(6)? * 60 + part(8).unwrap_or(0);
        Some(Time::from_unix(days * 86_400 + seconds, 0))
    }
}

/// Days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// The best name in a distinguished name: common name, then unit, then organization.
fn common_name(mut name: Der) -> Option<String> {
    let mut found: [Option<String>; 3] = Default::default();
    while let Some((_, set)) = name.next() {
        let mut set = Der(set);
        while let Some(mut pair) = set.inside(SEQUENCE) {
            let Some((0x06, oid)) = pair.next() else {
                continue;
            };
            let place = match oid {
                [0x55, 0x04, 0x03] => 0,
                [0x55, 0x04, 0x0B] => 1,
                [0x55, 0x04, 0x0A] => 2,
                _ => continue,
            };
            if let Some((tag, value)) = pair.next() {
                let text = match tag {
                    // BMPString: UTF-16, the big end first.
                    0x1E => {
                        let (units, _) = value.as_chunks::<2>();
                        let units = units.iter().map(|unit| u16::from_be_bytes(*unit));
                        char::decode_utf16(units)
                            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                            .collect()
                    }
                    _ => String::from_utf8_lossy(value).into_owned(),
                };
                found[place] = Some(text).filter(|text| !text.trim().is_empty());
            }
        }
    }
    found.into_iter().flatten().next()
}

/// The names in the "subject alternative name" extension.
fn alternative_names(mut extensions: Der) -> Option<Vec<String>> {
    let mut list = extensions.inside(SEQUENCE)?;
    while let Some(mut extension) = list.inside(SEQUENCE) {
        if extension.next()? != (0x06, &[0x55, 0x1D, 0x11]) {
            continue;
        }
        let (mut tag, mut value) = extension.next()?;
        if tag == 0x01 {
            (tag, value) = extension.next()?; // it was the flag that says whether the extension is critical
        }
        if tag != 0x04 {
            return None;
        }
        let mut names = Der(value).inside(SEQUENCE)?;
        let mut found = Vec::new();
        while let Some((tag, value)) = names.next() {
            match (tag, value) {
                (0x82, name) => found.push(String::from_utf8_lossy(name).into_owned()),
                (0x87, [a, b, c, d]) => found.push(format!("{a}.{b}.{c}.{d}")),
                (0x87, address) => {
                    let address: Option<[u8; 16]> = address.try_into().ok();
                    found.extend(address.map(|a| std::net::Ipv6Addr::from(a).to_string()));
                }
                _ => {}
            }
        }
        return Some(found);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with openssl for these tests: a server certificate for `minio.local`, `*.minio.local` and 10.0.0.7, signed by
    // "Example Corp Root CA", valid from 2026-12-24 for ten years. Nothing uses it.
    const SIGNED: &[u8] = include_bytes!("../tests/data/signed.der");
    const SELF_SIGNED: &[u8] = include_bytes!("../tests/data/self-signed.der");

    #[test]
    fn a_certificate_from_an_authority() {
        let peer = read(SIGNED).unwrap();
        assert_eq!(peer.issuer, "Example Corp Root CA");
        assert_eq!(peer.subject, "minio.local");
        assert!(!peer.self_signed);
        assert_eq!(peer.names, ["minio.local", "*.minio.local", "10.0.0.7"]);
        let (from, until) = peer.valid.unwrap();
        let days = (until.unix_seconds().unwrap() - from.unix_seconds().unwrap()) / 86_400;
        assert_eq!(days, 3650);
        assert!(from.unix_seconds().unwrap() > 1_798_000_000);
    }

    #[test]
    fn a_certificate_that_vouches_for_itself() {
        let peer = read(SELF_SIGNED).unwrap();
        assert!(peer.self_signed);
        assert_eq!(peer.names, ["nas01"]);
    }

    #[test]
    fn nonsense_is_no_certificate() {
        assert_eq!(read(b""), None);
        assert_eq!(read(b"\x30\x84\xFF\xFF\xFF\xFF"), None);
        // Cut anywhere, it is refused or read, and never a panic.
        for end in 0..SIGNED.len() {
            _ = read(&SIGNED[..end]);
        }
    }

    #[test]
    fn days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 12, 24), 20_811);
    }

    fn shown(der: &[u8], address: &str, problem: Problem, code: u32) -> ServerCertificate {
        ServerCertificate::new(address, der, problem, Some(code))
    }

    #[test]
    fn what_is_wrong_with_it() {
        let now = Time::from_unix(1_830_000_000, 0);
        let (untrusted, name) = (Problem::CertificateUntrusted, Problem::CertificateName);
        let of = |der, address: &str, problem, code| shown(der, address, problem, code).faults(now);
        assert_eq!(
            of(SIGNED, "https://minio.local:9000", untrusted, 0x800B_0109),
            [Fault::UnknownAuthority]
        );
        // Windows stops at the first one. Whoever accepts it should know about the others.
        assert_eq!(
            of(SIGNED, "https://10.0.0.8:443", untrusted, 0x800B_0109),
            [Fault::UnknownAuthority, Fault::OtherName]
        );
        assert_eq!(
            of(SIGNED, "https://a.minio.local:9000", name, 0x800B_010F),
            [Fault::OtherName]
        );
        assert_eq!(
            of(SELF_SIGNED, "https://nas01:9000", untrusted, 0x800B_0109),
            [Fault::SelfSigned]
        );
        assert_eq!(
            of(SIGNED, "https://minio.local:9000", untrusted, 0x800B_010C),
            [Fault::Revoked]
        );
        let late = Time::from_unix(4_000_000_000, 0);
        let old = shown(
            SELF_SIGNED,
            "https://nas01:9000",
            Problem::CertificateExpired,
            0x800B_0101,
        );
        assert_eq!(old.faults(late), [Fault::Expired, Fault::SelfSigned]);
        assert_eq!(old.faults(Time::from_unix(0, 0))[0], Fault::NotYetValid);
    }

    #[test]
    fn hosts_and_fingerprints() {
        for (address, host) in [
            ("https://minio.local:9000", "minio.local"),
            ("https://10.0.0.7:443", "10.0.0.7"),
            ("https://[::1]:9000", "::1"),
        ] {
            let certificate = shown(SIGNED, address, Problem::CertificateName, 1);
            assert_eq!(certificate.host(), host);
        }
        assert_eq!(fingerprint("ab12cd"), "AB:12:CD");
        // `openssl x509 -inform der -in signed.der -noout -fingerprint -sha256`
        let whole = shown(SIGNED, "https://a:1", Problem::CertificateName, 1).fingerprint();
        assert_eq!(
            whole,
            "05:7A:5A:EB:AD:07:DA:57:03:6B:31:0A:71:D8:D8:D8:58:D2:8D:68:3C:5E:E6:C1:AA:5B:02:C7:E7:50:35:A2"
        );
    }
}
