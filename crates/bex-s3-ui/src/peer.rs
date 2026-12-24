//! Who a server says it is, for the sentence that explains why its certificate isn't accepted.
//!
//! Windows only says "not trusted". Who made the certificate, or for which names it is, is what the person has to know to
//! get it right, so Bex looks at the certificate itself. It opens a connection to the server that was just refused, takes
//! the certificate from the greeting and hangs up: nothing is sent over a connection that isn't trusted, no request and
//! no key.

use std::{
    net::{TcpStream, ToSocketAddrs as _},
    time::Duration,
};

use bex_core::entry::Time;

use crate::form;

/// The person waits for this, after having waited for the test.
const PATIENCE: Duration = Duration::from_secs(4);

/// What a certificate says.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Peer {
    /// Who it is about.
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

/// Asks the server of an endpoint for its certificate. Blocks for some seconds at most.
pub(crate) fn look(endpoint: &str) -> Option<Peer> {
    let host = form::host_and_port(endpoint).filter(|_| form::is_https(endpoint))?;
    let (name, port) = form::split_port(&host);
    let name = name.trim_start_matches('[').trim_end_matches(']');
    let port = port.map_or(Some(443), |port| port.parse().ok())?;
    let stream = (name, port)
        .to_socket_addrs()
        .ok()?
        .find_map(|address| TcpStream::connect_timeout(&address, PATIENCE).ok())?;
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    let connector = native_tls::TlsConnector::builder()
        // Only to read the certificate that was refused. The stream is dropped below without a byte of ours in it.
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .ok()?;
    let stream = connector.connect(name, stream).ok()?;
    let der = stream.peer_certificate().ok()??.to_der().ok()?;
    let peer = read(&der);
    if peer.is_none() {
        log::warn!("can't read the certificate of {host}");
    }
    peer
}

/// Reads the parts of an X.509 certificate that people understand.
pub(crate) fn read(der: &[u8]) -> Option<Peer> {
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
    Some(Peer {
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
                        let units = value
                            .chunks_exact(2)
                            .map(|u| u16::from_be_bytes([u[0], u[1]]));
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
    const SIGNED: &[u8] = include_bytes!("../tests/signed.der");
    const SELF_SIGNED: &[u8] = include_bytes!("../tests/self-signed.der");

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
}
