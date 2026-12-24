//! AWS Signature V4 for S3: signed headers and presigned links.

use std::fmt;

use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest, Sha256};

/// What a URL may hold unencoded, by the rules of the signature and not those of URLs.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
const PATH: &AsciiSet = &UNRESERVED.remove(b'/');

/// Goes into the signature in place of the body's hash.
pub(crate) const UNSIGNED: &str = "UNSIGNED-PAYLOAD";

/// Keys to sign with. `Debug` shows only the access key ID, which is not a secret.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    /// Goes with temporary keys.
    pub session_token: Option<String>,
    /// When temporary keys end, in seconds since 1970.
    pub expires: Option<i64>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Credentials({}, …)", self.access_key)
    }
}

/// An object's key or a header value that holds one, with its slashes.
pub(crate) fn encode_path(path: &str) -> String {
    utf8_percent_encode(path, PATH).to_string()
}

fn encode(text: &str) -> String {
    utf8_percent_encode(text, UNRESERVED).to_string()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [b >> 4, b & 15].map(|digit| DIGITS[digit as usize] as char))
        .collect()
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Option<Vec<u8>> = text.chars().map(|c| Some(c.to_digit(16)? as u8)).collect();
    let digits = digits.filter(|digits| digits.len() % 2 == 0)?;
    Some(
        digits
            .chunks(2)
            .map(|pair| pair[0] << 4 | pair[1])
            .collect(),
    )
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    // HMAC takes keys of any length.
    #[allow(clippy::expect_used)]
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("any length is fine");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// The query of a URL, encoded and in the order the signature wants.
pub(crate) fn canonical_query(query: &[(&str, &str)]) -> String {
    let mut pairs: Vec<_> = query.iter().map(|(k, v)| (encode(k), encode(v))).collect();
    pairs.sort();
    let pairs: Vec<_> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
    pairs.join("&")
}

/// The parts of a request that are signed.
pub(crate) struct ToSign<'a> {
    pub method: &'a str,
    /// Encoded.
    pub path: &'a str,
    /// From [`canonical_query`].
    pub query: &'a str,
    /// Names in lower case, in order, `host` included.
    pub headers: &'a [(String, String)],
    pub payload_hash: &'a str,
}

/// Where and when a signature is good.
pub(crate) struct Scope<'a> {
    pub region: &'a str,
    /// `20261224T081500Z`.
    pub date: &'a str,
}

impl Scope<'_> {
    fn text(&self) -> String {
        format!("{}/{}/s3/aws4_request", &self.date[..8], self.region)
    }
}

/// A header's value as it is signed. It is sent unchanged, but several spaces in a row count as one.
fn canonical_value(value: &str) -> String {
    let words: Vec<_> = value.trim().split(' ').filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

fn signature(keys: &Credentials, scope: &Scope, what: &ToSign) -> String {
    let headers: String = what
        .headers
        .iter()
        .map(|(name, value)| format!("{name}:{}\n", canonical_value(value)))
        .collect();
    let canonical = format!(
        "{}\n{}\n{}\n{headers}\n{}\n{}",
        what.method,
        what.path,
        what.query,
        names(what.headers),
        what.payload_hash
    );
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        scope.date,
        scope.text(),
        sha256_hex(canonical.as_bytes())
    );
    let key = hmac(
        format!("AWS4{}", keys.secret_key).as_bytes(),
        &scope.date[..8],
    );
    let key = [scope.region, "s3", "aws4_request"]
        .iter()
        .fold(key, |key, part| hmac(&key, part));
    hex(&hmac(&key, &to_sign))
}

fn names(headers: &[(String, String)]) -> String {
    let names: Vec<_> = headers.iter().map(|h| h.0.as_str()).collect();
    names.join(";")
}

/// The `Authorization` header.
pub(crate) fn authorization(keys: &Credentials, scope: &Scope, what: &ToSign) -> String {
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        keys.access_key,
        scope.text(),
        names(what.headers),
        signature(keys, scope, what)
    )
}

/// The query of a link that works for whoever has it.
pub(crate) fn presigned_query(
    keys: &Credentials,
    scope: &Scope,
    method: &str,
    host: &str,
    path: &str,
    seconds: u64,
) -> String {
    let credential = format!("{}/{}", keys.access_key, scope.text());
    let seconds = seconds.to_string();
    let mut query = vec![
        ("X-Amz-Algorithm", "AWS4-HMAC-SHA256"),
        ("X-Amz-Credential", &credential),
        ("X-Amz-Date", scope.date),
        ("X-Amz-Expires", &seconds),
        ("X-Amz-SignedHeaders", "host"),
    ];
    if let Some(token) = &keys.session_token {
        query.push(("X-Amz-Security-Token", token));
    }
    let query = canonical_query(&query);
    let what = ToSign {
        method,
        path,
        query: &query,
        headers: &[("host".into(), host.into())],
        payload_hash: UNSIGNED,
    };
    format!("{query}&X-Amz-Signature={}", signature(keys, scope, &what))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Credentials {
        Credentials {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
            expires: None,
        }
    }

    const SCOPE: Scope = Scope {
        region: "us-east-1",
        date: "20130524T000000Z",
    };

    fn sign(path: &str, query: &str, headers: &[(&str, &str)]) -> String {
        let empty = sha256_hex(b"");
        let mut all: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        all.push(("x-amz-content-sha256".into(), empty.clone()));
        all.push(("x-amz-date".into(), SCOPE.date.into()));
        all.sort();
        let what = ToSign {
            method: "GET",
            path,
            query,
            headers: &all,
            payload_hash: &empty,
        };
        authorization(&keys(), &SCOPE, &what)
    }

    // The three examples below are published by AWS: "Authenticating Requests: Using the Authorization Header" and
    // "Authenticating Requests: Using Query Parameters".

    #[test]
    fn aws_example_get_object() {
        let got = sign(
            "/test.txt",
            "",
            &[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("range", "bytes=0-9"),
            ],
        );
        assert_eq!(
            got,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn aws_example_list_objects() {
        let query = canonical_query(&[("prefix", "J"), ("max-keys", "2")]);
        let got = sign("/", &query, &[("host", "examplebucket.s3.amazonaws.com")]);
        assert!(
            got.ends_with(
                "Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
            ),
            "{got}"
        );
    }

    #[test]
    fn aws_example_link() {
        let host = "examplebucket.s3.amazonaws.com";
        let got = presigned_query(&keys(), &SCOPE, "GET", host, "/test.txt", 86_400);
        assert!(
            got.ends_with(
                "X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
            ),
            "{got}"
        );
    }

    #[test]
    fn spaces_in_a_row_count_as_one() {
        let sign = |note| sign("/k", "", &[("host", "h"), ("x-amz-meta-note", note)]);
        assert_eq!(sign("Report  2026   (final)"), sign("Report 2026 (final)"));
        assert_eq!(sign("  a b "), sign("a b"));
        assert_ne!(sign("a b"), sign("ab"));
        assert_eq!(canonical_value(""), "");
    }

    #[test]
    fn temporary_keys_put_their_token_in_the_link() {
        let keys = Credentials {
            session_token: Some("a+b/c=".into()),
            ..keys()
        };
        let got = presigned_query(&keys, &SCOPE, "GET", "h", "/k", 60);
        assert!(got.contains("&X-Amz-Security-Token=a%2Bb%2Fc%3D&"), "{got}");
    }

    #[test]
    fn encoding() {
        assert_eq!(
            encode_path("a b+c/é%20?#&.txt"),
            "a%20b%2Bc/%C3%A9%2520%3F%23%26.txt"
        );
        assert_eq!(
            canonical_query(&[("prefix", "a/b c"), ("delete", "")]),
            "delete=&prefix=a%2Fb%20c"
        );
    }

    #[test]
    fn secrets_stay_out_of_logs() {
        let shown = format!("{:?}", keys());
        assert!(
            shown.contains("AKIA") && !shown.contains("wJalr"),
            "{shown}"
        );
    }
}
