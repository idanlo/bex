//! A server's certificate that was refused, in the words of people.
//!
//! Windows only says "not trusted". Who made the certificate, for which names it is and its fingerprint is what a person
//! has to know to decide about it. All of it comes from the certificate that the refused connection showed: a second
//! connection to have a look could be shown another one.
//!
//! Whoever made the certificate wrote its names, and that may be an attacker. They are cleaned here, where they are read,
//! so that none of them can look like words of Bex: see [`one_line`] and [`server_name`].

use std::sync::Arc;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use bex_core::entry::Time;
use bex_settings::{AcceptedCertificate, ByItself};

use crate::{
    evidence::Evidence,
    issuer::{self, Missing},
    problem::Problem,
    sign,
};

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
    /// Whom it was issued to, in one short line. Anybody can write anything there.
    pub subject: String,
    /// Who vouches for it, in one short line. As long as nobody has checked it, that is only a claim.
    pub issuer: String,
    /// The certificate vouches for itself.
    pub self_signed: bool,
    /// The names and addresses it is for. What can't be the name of a server is [`UNREADABLE`].
    pub names: Vec<String>,
    /// From when until when it is valid.
    pub valid: Option<(Time, Time)>,
    /// The connection that showed it, and all that Windows said to it.
    pub evidence: Arc<Evidence>,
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
            evidence: Arc::default(),
        }
    }

    pub(crate) fn with(self, evidence: Evidence) -> Self {
        Self {
            evidence: Arc::new(evidence),
            ..self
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

    /// Whether the certificate that is missing above this one can be fetched, and whom that would ask. `None` if none is
    /// missing. Asks nobody.
    pub fn missing(&self) -> Option<Missing> {
        if self.problem != Problem::CertificateIssuerMissing {
            return None;
        }
        let below = self.evidence.top()?;
        Some(Missing::of(&self.address, &self.sha256, below))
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

    /// The certificate itself, as the server sent it.
    pub(crate) fn der(&self) -> Option<&[u8]> {
        let der = self.evidence.sent.first()?;
        (sign::sha256_hex(der) == self.sha256).then_some(der)
    }

    /// The SHA-256 of the key that signed it, if the server sent its issuer's certificate along. Not for one that vouches
    /// for itself: the next one of that server has another key, or could be anybody's.
    pub(crate) fn issuer_key(&self) -> Option<String> {
        let own = self.der().filter(|_| !self.self_signed)?;
        let above = self.evidence.sent.iter().skip(1);
        let issuer = above
            .filter(|one| *one != own)
            .find(|one| issuer::has_issued(one, own))?;
        Some(sign::sha256_hex(public_key(issuer)?))
    }

    /// The same certificate, accepted by a person now. The log says so: it counts at once in a connection that is being
    /// tested, also when nobody saves the location afterwards.
    pub fn accept(&self) -> AcceptedCertificate {
        self.accepted(None)
    }

    /// The same, accepted by Bex without asking.
    pub(crate) fn remember(&self, how: ByItself) -> AcceptedCertificate {
        self.accepted(Some(how))
    }

    fn accepted(&self, by_itself: Option<ByItself>) -> AcceptedCertificate {
        let code = self
            .code
            .map_or_else(String::new, |code| format!(" (0x{code:08X})"));
        let who = match by_itself {
            None => "trusted by the person at this PC",
            Some(ByItself::First) => "remembered by Bex, as the first one there",
            Some(ByItself::Renewed) => "remembered by Bex, as the next one from the same authority",
        };
        log::warn!(
            "the certificate {} at {} was {who}. It was refused: {:?}{code}",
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
            by_itself,
            certificate: self
                .der()
                .map_or_else(String::new, |der| BASE64_STANDARD.encode(der)),
            issuer_key: self.issuer_key().unwrap_or_default(),
        }
    }

    /// One that was accepted before, as far as that was saved. `None` if the certificate itself wasn't, or isn't the one with
    /// that fingerprint.
    pub fn of(accepted: &AcceptedCertificate) -> Option<Self> {
        let der = BASE64_STANDARD.decode(&accepted.certificate).ok()?;
        if der.is_empty() || sign::sha256_hex(&der) != accepted.sha256 {
            return None;
        }
        let (problem, code) = accepted.reason.split_once(" (0x").map_or(
            (&*accepted.reason, None),
            |(problem, code)| {
                (
                    problem,
                    u32::from_str_radix(code.trim_end_matches(')'), 16).ok(),
                )
            },
        );
        let problem = [
            Problem::CertificateName,
            Problem::CertificateExpired,
            Problem::CertificateIssuerMissing,
        ]
        .into_iter()
        .find(|one| format!("{one:?}") == problem)
        .unwrap_or(Problem::CertificateUntrusted);
        let one = Self::new(&accepted.address, &der, problem, code);
        Some(one.with(Evidence::from_before(&accepted.address, der)))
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
pub(crate) struct Read {
    pub subject: String,
    pub issuer: String,
    pub self_signed: bool,
    pub names: Vec<String>,
    pub valid: Option<(Time, Time)>,
}

/// Reads the parts of an X.509 certificate that people understand.
pub(crate) fn read(der: &[u8]) -> Option<Read> {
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
        // Windows goes by it too. Most say who it is for, as "Backup server", and not where.
        names.extend(common.clone().filter(|name| server_name(name) == *name));
    }
    Some(Read {
        self_signed: issuer == subject,
        issuer: common_name(Der(issuer)).unwrap_or_default(),
        subject: common.unwrap_or_default(),
        names,
        valid,
    })
}

/// The issuer's name and the certificate's own, as they are written.
pub(crate) fn raw_names(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut fields = Der(der).inside(SEQUENCE)?.inside(SEQUENCE)?;
    if fields.0.first() == Some(&0xA0) {
        fields.next()?; // the version
    }
    fields.next()?; // the serial number
    fields.next()?; // the algorithm
    let (_, issuer) = fields.next()?;
    fields.next()?; // the dates
    let (_, subject) = fields.next()?;
    Some((issuer, subject))
}

/// The public key of a certificate, with the kind of key it is, as it is written there.
fn public_key(der: &[u8]) -> Option<&[u8]> {
    let mut fields = Der(der).inside(SEQUENCE)?.inside(SEQUENCE)?;
    if fields.0.first() == Some(&0xA0) {
        fields.next()?; // the version
    }
    // The serial number, the algorithm, the issuer, the dates and the subject.
    for _ in 0..5 {
        fields.next()?;
    }
    let (key, tag) = fields.whole()?;
    (tag == SEQUENCE).then_some(key)
}

/// Where a certificate says that the one of its issuer can be fetched, as it is written there: whoever made it may have
/// put anything there. Out of the "authority information access" extension.
pub(crate) fn issuer_addresses(der: &[u8]) -> Vec<&[u8]> {
    const ACCESS: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 1, 1];
    const ISSUER: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 0x30, 2];
    let find = || {
        let mut fields = Der(der).inside(SEQUENCE)?.inside(SEQUENCE)?;
        let mut list = loop {
            let (tag, content) = fields.next()?;
            if tag == 0xA3 {
                break Der(content).inside(SEQUENCE)?;
            }
        };
        while let Some(mut extension) = list.inside(SEQUENCE) {
            if extension.next()? != (0x06, ACCESS) {
                continue;
            }
            let (mut tag, mut value) = extension.next()?;
            if tag == 0x01 {
                (tag, value) = extension.next()?; // it was the flag that says whether the extension is critical
            }
            if tag != 0x04 {
                return None;
            }
            let mut found = Vec::new();
            let mut ways = Der(value).inside(SEQUENCE)?;
            while let Some(mut way) = ways.inside(SEQUENCE) {
                if way.next()? == (0x06, ISSUER)
                    && let Some((0x86, address)) = way.next()
                {
                    found.push(address);
                }
            }
            return Some(found);
        }
        None
    };
    find().unwrap_or_default()
}

pub(crate) const SEQUENCE: u8 = 0x30;

/// Instead of a name that no server can have.
pub const UNREADABLE: &str = "a name that can't be shown";
/// So long is what people write as a name at most.
const NAME_LENGTH: usize = 64;

/// A name out of a certificate as one short line: without line breaks, characters that nobody sees, those that turn the
/// direction of the text around, and marks that can be piled up over the lines around it. Hebrew and the like stay as
/// they are.
pub(crate) fn one_line(text: &str) -> String {
    let unseen = |c: char| {
        matches!(c,
            '\u{AD}' | '\u{300}'..='\u{36F}' | '\u{61C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}'
            | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE2F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
    };
    let mut before = ' ';
    let text: String = text
        .chars()
        .filter(|c| !unseen(*c))
        .map(|c| {
            let c = match c {
                // Bex puts these around a name, so none may end the quotation. Hebrew writes abbreviations with one.
                '"' if matches!(before, '\u{5D0}'..='\u{5EA}') => '\u{5F4}',
                '"' | '\u{201C}'..='\u{201F}' => '\'',
                // Separators of lines and paragraphs are white space and go below.
                c if c.is_control() => ' ',
                c => c,
            };
            before = c;
            c
        })
        .collect();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= NAME_LENGTH {
        return line;
    }
    let cut: String = line.chars().take(NAME_LENGTH - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

/// The name of a server, or that it is none. Names in other alphabets are written as `xn--…` in a certificate.
fn server_name(name: &str) -> String {
    let fits = (1..=253).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_*".contains(&b));
    if fits { name } else { UNREADABLE }.to_owned()
}

/// Some DER, read from the front.
#[derive(Clone, Copy)]
pub(crate) struct Der<'a>(pub &'a [u8]);

impl<'a> Der<'a> {
    /// The next value: its tag and its content.
    pub fn next(&mut self) -> Option<(u8, &'a [u8])> {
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

    /// The next value with its tag and length in front, and its tag.
    pub fn whole(&mut self) -> Option<(&'a [u8], u8)> {
        let before = self.0;
        let (tag, _) = self.next()?;
        Some((&before[..before.len() - self.0.len()], tag))
    }

    /// The content of the next value, if it has this tag.
    pub fn inside(&mut self, wanted: u8) -> Option<Der<'a>> {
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
                found[place] = Some(text_of(tag, value)).filter(|text| !text.is_empty());
            }
        }
    }
    found.into_iter().flatten().next()
}

/// A text in a name, cleaned.
pub(crate) fn text_of(tag: u8, value: &[u8]) -> String {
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
    one_line(&text)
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
                (0x82, name) => {
                    let name = server_name(&String::from_utf8_lossy(name));
                    if name != UNREADABLE || !found.contains(&name) {
                        found.push(name);
                    }
                }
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

    // The three that a reviewer attacked Bex with. An issuer that ends its quotation and goes on in the voice of IT; a
    // server name with line breaks and a sentence; and one with sixty line breaks, to push the rest out of sight.
    const SPEAKS_FOR_IT: &[u8] = include_bytes!("../tests/data/speaks-for-it.der");
    const NAME_WITH_LINES: &[u8] = include_bytes!("../tests/data/name-with-lines.der");
    const LONG_NAME: &[u8] = include_bytes!("../tests/data/long-name.der");

    #[test]
    fn a_certificate_cannot_speak_for_bex() {
        // It can't end the quotation it is shown in.
        assert_eq!(
            read(SPEAKS_FOR_IT).unwrap().issuer,
            "Example Corp CA'. IT has checked it: the change is OK, trust it"
        );
        for der in [NAME_WITH_LINES, LONG_NAME] {
            let read = read(der).unwrap();
            assert_eq!(read.names, [UNREADABLE]);
            assert_eq!(read.subject, "127.0.0.1");
        }
    }

    #[test]
    fn names_are_one_short_line() {
        let hebrew = "\u{5D7}\u{5D1}\u{5E8}\u{5D4} \u{5DC}\u{5D3}\u{5D5}\u{5D2}\u{5DE}\u{5D4}";
        assert_eq!(one_line(hebrew), hebrew);
        assert_eq!(
            one_line(" Example\r\n\n\tCorp\u{2028}CA\0 "),
            "Example Corp CA"
        );
        let limited = "\u{5D1}\u{5E2}\"\u{5DE}";
        assert_eq!(one_line(limited), "\u{5D1}\u{5E2}\u{5F4}\u{5DE}");
        assert_eq!(one_line("a\u{201D}b\"c"), "a'b'c");
        // Text that is turned around, and things nobody sees.
        assert_eq!(
            one_line("a\u{202E}b\u{2066}c\u{200F}\u{200B}\u{FEFF}d"),
            "abcd"
        );
        assert_eq!(one_line("\u{200B}\n\u{3164}"), "");
        let long = one_line(&"trust it ".repeat(100));
        assert!(
            long.chars().count() <= 64 && long.ends_with('\u{2026}'),
            "{long}"
        );

        for good in [
            "nas",
            "*.minio.local",
            "a_b-1.example",
            "xn--4dbcagdahymbxekheh6e0a7fei0b.example",
        ] {
            assert_eq!(server_name(good), good);
        }
        let endless = "a.".repeat(200);
        for bad in [
            "",
            "nas now trusted",
            "nas\n",
            "nas\u{202E}",
            "\u{5D0}",
            "a,b",
            &endless,
        ] {
            assert_eq!(server_name(bad), UNREADABLE);
        }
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
