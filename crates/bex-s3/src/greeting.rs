//! What this PC and a server say to each other before anything is encrypted.
//!
//! Windows says "the function requested is not supported" when a server wants a version of TLS that this Windows lacks,
//! and nothing at all about what it had offered. Both sides send that in the clear, so it is read here, from what passes
//! through anyway: which versions and ciphers this PC offers, which the server chooses, or how it says no. That works the
//! same on every Windows, and is how Bex knows whether this one has TLS 1.3 without going by its build number.

use std::sync::{Arc, Mutex, PoisonError};

/// The most a record can carry. More than that, and it isn't TLS.
const RECORD: usize = (1 << 14) + 2048;

pub(crate) const TLS_1_2: u16 = 0x0303;
pub(crate) const TLS_1_3: u16 = 0x0304;

/// What was heard.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Greeting {
    /// How Windows was asked for encryption: the structure, and its number if it refused the newer one.
    pub asked_with: Option<(&'static str, Option<u32>)>,
    /// The versions this PC offers, in its order. Empty until it has said something.
    pub offered: Vec<u16>,
    /// The cipher suites it offers.
    pub suites: Vec<u16>,
    /// The version and the cipher suite that the server has chosen.
    pub chosen: Option<(u16, u16)>,
    /// The number of the server's alert: why it doesn't go on.
    pub alert: Option<u8>,
    /// How the server's answer began, if it isn't TLS.
    pub other: Option<Vec<u8>>,
    /// Whether anything at all came from the server.
    pub answered: bool,
    /// Whether the server closed the connection.
    pub closed: bool,
}

impl Greeting {
    /// Whether this PC can speak TLS 1.3. No Windows 10 can.
    pub fn has_tls_1_3(&self) -> bool {
        self.offered.contains(&TLS_1_3)
    }
}

/// Listens to both directions of a connection.
#[derive(Clone, Default)]
pub(crate) struct Listener(Arc<Mutex<Heard>>);

#[derive(Default)]
struct Heard {
    ours: Records,
    theirs: Records,
    greeting: Greeting,
}

impl Listener {
    pub fn sent(&self, bytes: &[u8]) {
        let heard = &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !heard.greeting.offered.is_empty() {
            return;
        }
        let greeting = &mut heard.greeting;
        heard.ours.feed(bytes, |kind, body| {
            if kind == Records::HANDSHAKE
                && let Some((versions, suites)) = client_hello(body)
            {
                (greeting.offered, greeting.suites) = (versions, suites);
            }
        });
    }

    #[cfg_attr(not(windows), expect(dead_code))]
    pub fn asked_with(&self, structure: &'static str, newer_refused: Option<u32>) {
        let heard = &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        heard.greeting.asked_with = Some((structure, newer_refused));
    }

    pub fn received(&self, bytes: &[u8]) {
        let heard = &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let greeting = &mut heard.greeting;
        greeting.answered |= !bytes.is_empty();
        greeting.closed |= bytes.is_empty();
        heard.theirs.feed(bytes, |kind, body| match kind {
            Records::HANDSHAKE if greeting.chosen.is_none() => greeting.chosen = server_hello(body),
            // Two bytes: how bad, and what. A longer one is encrypted, and nobody's business here.
            Records::ALERT if body.len() == 2 => greeting.alert = Some(body[1]),
            _ => {}
        });
        if heard.theirs.broken && greeting.chosen.is_none() && greeting.other.is_none() {
            greeting.other = Some(heard.theirs.body.clone());
        }
    }

    pub fn heard(&self) -> Greeting {
        let heard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        heard.greeting.clone()
    }
}

/// Cuts a stream into the records of TLS: a kind, a version, a length, and so many bytes.
#[derive(Default)]
struct Records {
    head: Vec<u8>,
    body: Vec<u8>,
    /// It isn't TLS. `body` has how it began.
    broken: bool,
}

impl Records {
    const ALERT: u8 = 21;
    const HANDSHAKE: u8 = 22;

    fn feed(&mut self, mut bytes: &[u8], mut found: impl FnMut(u8, &[u8])) {
        while !self.broken && !bytes.is_empty() {
            if self.head.len() < 5 {
                let take = bytes.len().min(5 - self.head.len());
                self.head.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                let is_tls =
                    matches!(self.head[0], 20..=24) && self.head.get(1).is_none_or(|b| *b == 3);
                if !is_tls || (self.head.len() == 5 && self.length() > RECORD) {
                    self.broken = true;
                    self.body = std::mem::take(&mut self.head);
                    self.body.extend(bytes.iter().take(16));
                    return;
                }
            }
            if self.head.len() == 5 {
                let take = bytes.len().min(self.length() - self.body.len());
                self.body.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                if self.body.len() == self.length() {
                    found(self.head[0], &self.body);
                    self.head.clear();
                    self.body.clear();
                }
            }
        }
    }

    fn length(&self) -> usize {
        usize::from(u16::from_be_bytes([self.head[3], self.head[4]]))
    }
}

/// Bytes, read from the front.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn short(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    /// A list with its length in front, in one byte or in two.
    fn list(&mut self, digits: usize) -> Option<Bytes<'a>> {
        let length = self.take(digits)?;
        let length = length.iter().fold(0, |n, d| n << 8 | usize::from(*d));
        self.take(length).map(Bytes)
    }

    fn shorts(self) -> Vec<u16> {
        let (pairs, _) = self.0.as_chunks::<2>();
        pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect()
    }
}

const SUPPORTED_VERSIONS: u16 = 43;

/// The start of a greeting: its version, up to where the two kinds differ.
fn hello(body: &[u8], kind: u8) -> Option<(u16, Bytes<'_>)> {
    let mut body = Bytes(body);
    if body.take(1)? != [kind] {
        return None;
    }
    let mut hello = body.list(3)?;
    let version = hello.short()?;
    hello.take(32)?; // the random number
    hello.list(1)?; // the session
    Some((version, hello))
}

fn extension<'a>(mut hello: Bytes<'a>, wanted: u16) -> Option<Bytes<'a>> {
    let mut all = hello.list(2)?;
    loop {
        let kind = all.short()?;
        let content = all.list(2)?;
        if kind == wanted {
            return Some(content);
        }
    }
}

fn client_hello(body: &[u8]) -> Option<(Vec<u16>, Vec<u16>)> {
    let (version, mut hello) = hello(body, 1)?;
    let suites = hello.list(2)?.shorts();
    hello.list(1)?; // how it may be compressed
    let versions = extension(hello, SUPPORTED_VERSIONS).and_then(|mut versions| versions.list(1));
    // Who doesn't know the extension says the newest in front.
    let versions = versions.map_or_else(|| vec![version], Bytes::shorts);
    Some((versions, suites))
}

fn server_hello(body: &[u8]) -> Option<(u16, u16)> {
    let (version, mut hello) = hello(body, 2)?;
    let suite = hello.short()?;
    hello.take(1)?; // how it is compressed
    let newer = extension(hello, SUPPORTED_VERSIONS).and_then(|mut version| version.short());
    Some((newer.unwrap_or(version), suite))
}

/// The name of a version of TLS.
pub(crate) fn version_name(version: u16) -> String {
    match version {
        0x0300 => "SSL 3.0".into(),
        0x0301 => "TLS 1.0".into(),
        0x0302 => "TLS 1.1".into(),
        TLS_1_2 => "TLS 1.2".into(),
        TLS_1_3 => "TLS 1.3".into(),
        other => format!("version 0x{other:04X}"),
    }
}

/// The name of a cipher suite. Those that Windows has, and the ones of servers that Windows 10 can't talk to.
pub(crate) fn suite_name(suite: u16) -> String {
    let name = match suite {
        0x1301 => "TLS_AES_128_GCM_SHA256",
        0x1302 => "TLS_AES_256_GCM_SHA384",
        0x1303 => "TLS_CHACHA20_POLY1305_SHA256",
        0xC02B => "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
        0xC02C => "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
        0xC02F => "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
        0xC030 => "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
        0xCCA8 => "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
        0xCCA9 => "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
        0x009E => "TLS_DHE_RSA_WITH_AES_128_GCM_SHA256",
        0x009F => "TLS_DHE_RSA_WITH_AES_256_GCM_SHA384",
        0xC023 => "TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA256",
        0xC024 => "TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA384",
        0xC027 => "TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256",
        0xC028 => "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA384",
        0xC009 => "TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA",
        0xC00A => "TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA",
        0xC013 => "TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA",
        0xC014 => "TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA",
        0x009C => "TLS_RSA_WITH_AES_128_GCM_SHA256",
        0x009D => "TLS_RSA_WITH_AES_256_GCM_SHA384",
        0x003C => "TLS_RSA_WITH_AES_128_CBC_SHA256",
        0x003D => "TLS_RSA_WITH_AES_256_CBC_SHA256",
        0x002F => "TLS_RSA_WITH_AES_128_CBC_SHA",
        0x0035 => "TLS_RSA_WITH_AES_256_CBC_SHA",
        0x000A => "TLS_RSA_WITH_3DES_EDE_CBC_SHA",
        other => return format!("0x{other:04X}"),
    };
    name.into()
}

/// The name of an alert, as the standard has it.
pub(crate) fn alert_name(alert: u8) -> &'static str {
    match alert {
        0 => "close_notify",
        10 => "unexpected_message",
        20 => "bad_record_mac",
        22 => "record_overflow",
        40 => "handshake_failure",
        42 => "bad_certificate",
        43 => "unsupported_certificate",
        44 => "certificate_revoked",
        45 => "certificate_expired",
        46 => "certificate_unknown",
        47 => "illegal_parameter",
        48 => "unknown_ca",
        49 => "access_denied",
        50 => "decode_error",
        51 => "decrypt_error",
        70 => "protocol_version",
        71 => "insufficient_security",
        80 => "internal_error",
        86 => "inappropriate_fallback",
        90 => "user_canceled",
        109 => "missing_extension",
        110 => "unsupported_extension",
        112 => "unrecognized_name",
        116 => "certificate_required",
        120 => "no_application_protocol",
        _ => "an alert without a name",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn record(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut all = vec![kind, 3, 3];
        all.extend(u16::try_from(body.len()).unwrap().to_be_bytes());
        all.extend(body);
        all
    }

    fn message(kind: u8, rest: &[u8]) -> Vec<u8> {
        // Version 1.2, a random number, no session.
        let mut body = vec![3, 3];
        body.extend([7; 32]);
        body.push(0);
        body.extend(rest);
        let length = u32::try_from(body.len()).unwrap().to_be_bytes();
        let mut all = vec![kind, length[1], length[2], length[3]];
        all.extend(body);
        all
    }

    /// Two suites, no compression, and an extension that nobody here knows.
    pub(crate) fn from_client(with_1_3: bool) -> Vec<u8> {
        let mut rest = vec![0, 4, 0xC0, 0x30, 0xC0, 0x2F, 1, 0];
        let versions: &[u8] = if with_1_3 {
            &[0, 43, 0, 5, 4, 3, 4, 3, 3]
        } else {
            &[]
        };
        rest.extend([
            0,
            u8::try_from(5 + versions.len()).unwrap(),
            0,
            99,
            0,
            1,
            42,
        ]);
        rest.extend(versions);
        record(22, &message(1, &rest))
    }

    #[test]
    fn what_both_sides_say() {
        let heard = Listener::default();
        assert_eq!(heard.heard(), Greeting::default());
        // In pieces, as it may come.
        for byte in from_client(true) {
            heard.sent(&[byte]);
        }
        let greeting = heard.heard();
        assert_eq!(greeting.offered, [TLS_1_3, TLS_1_2]);
        assert_eq!(greeting.suites, [0xC030, 0xC02F]);
        assert!(greeting.has_tls_1_3() && !greeting.answered);

        // TLS 1.3 calls itself 1.2 in front.
        let newer = record(22, &message(2, &[0x13, 1, 0, 0, 6, 0, 43, 0, 2, 3, 4]));
        heard.received(&newer);
        assert_eq!(heard.heard().chosen, Some((TLS_1_3, 0x1301)));

        let heard = Listener::default();
        heard.sent(&from_client(false));
        assert_eq!(heard.heard().offered, [TLS_1_2]);
        assert!(!heard.heard().has_tls_1_3());
        // Without extensions, and something else in the same record.
        let mut older = message(2, &[0xC0, 0x30, 0]);
        older.extend([11, 0, 0, 0]);
        heard.received(&record(22, &older));
        assert_eq!(heard.heard().chosen, Some((TLS_1_2, 0xC030)));
        // What the server doesn't like comes later here, still in the clear.
        heard.received(&record(21, &[2, 42]));
        assert_eq!(heard.heard().alert, Some(42));
    }

    #[test]
    fn a_server_that_says_no() {
        let heard = Listener::default();
        heard.sent(&from_client(false));
        heard.received(&record(21, &[2, 70]));
        let greeting = heard.heard();
        assert_eq!((greeting.alert, greeting.chosen), (Some(70), None));
        assert_eq!(alert_name(70), "protocol_version");
        // An encrypted alert says nothing here.
        let heard = Listener::default();
        heard.received(&record(21, &[9; 26]));
        assert_eq!(heard.heard().alert, None);
    }

    #[test]
    fn an_answer_that_is_not_tls() {
        let heard = Listener::default();
        heard.received(b"HTTP/1.1 400 Bad Request\r\n");
        heard.received(b"more");
        let other = heard.heard().other.expect("how it began");
        assert!(other.starts_with(b"HTTP/1.1 400") && other.len() < 32);
        // Whatever comes, cut anywhere, it is no panic.
        let hello = from_client(true);
        for end in 0..hello.len() {
            let mut cut = hello.clone();
            cut[end] ^= 0xFF;
            Listener::default().sent(&cut);
            Listener::default().received(&cut);
            _ = client_hello(&hello[5..][..end.min(hello.len() - 5)]);
        }
    }
}
