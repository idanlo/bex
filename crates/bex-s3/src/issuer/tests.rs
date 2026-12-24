use super::*;

const SIGNED: &[u8] = include_bytes!("../../tests/data/signed.der");
const ISSUING: &[u8] = include_bytes!("../../tests/data/chain/issuing.cer");
const POLICY: &[u8] = include_bytes!("../../tests/data/chain/policy.cer");
const IMPOSTOR: &[u8] = include_bytes!("../../tests/data/chain/impostor.cer");
const BOTH: &[u8] = include_bytes!("../../tests/data/chain/both.p7b");

fn asks(address: &str) -> Option<(String, String)> {
    let source = Source::parse(address.as_bytes())?;
    Some((source.host(), source.address()))
}

#[test]
fn who_would_be_asked() {
    for (address, host, whole) in [
        (
            "http://pki.company.local/ca.cer",
            "pki.company.local",
            "http://pki.company.local/ca.cer",
        ),
        (
            "HTTP://PKI.Company.Local:8088/Ca(1)%20x.crt?a=b",
            "pki.company.local:8088",
            "http://pki.company.local:8088/Ca(1)%20x.crt?a=b",
        ),
        ("http://pki:80", "pki", "http://pki/"),
        ("http://pki:080/x", "pki", "http://pki/x"),
        (
            "http://10.0.0.7/x#http://other/",
            "10.0.0.7",
            "http://10.0.0.7/x",
        ),
        (
            "http://[FE80::1]:81/x",
            "[fe80::1]:81",
            "http://[fe80::1]:81/x",
        ),
        (
            "http://xn--mnchen-3ya.example/x",
            "xn--mnchen-3ya.example",
            "http://xn--mnchen-3ya.example/x",
        ),
        ("http://pki?x", "pki", "http://pki/?x"),
        // What is behind the first slash is never the host.
        (
            "http://evil.example/@pki.company.local",
            "evil.example",
            "http://evil.example/@pki.company.local",
        ),
        (
            "http://evil.example?@pki.company.local/",
            "evil.example",
            "http://evil.example/?@pki.company.local/",
        ),
    ] {
        assert_eq!(
            asks(address),
            Some((host.into(), whole.into())),
            "{address}"
        );
    }
}

/// Every way that could make Windows sign in somewhere, and every address that reads like another one.
#[test]
fn who_is_never_asked() {
    for address in [
        "file:///C:/ca.cer",
        "file://server/share/ca.cer",
        r"\\server\share\ca.cer",
        r"http://server\share\ca.cer",
        "//server/share/ca.cer",
        "ldap:///CN=CA,DC=company,DC=local?cACertificate",
        "ldap://server/CN=CA",
        "https://pki.company.local/ca.cer",
        "ftp://pki/ca.cer",
        "http:pki/ca.cer",
        "http:///ca.cer",
        " http://pki/ca.cer",
        "http://user:word@pki/ca.cer",
        "http://pki.company.local@evil.example/ca.cer",
        "http://pki.company.local:80@evil.example/ca.cer",
        "http://pki.company.local /ca.cer",
        "http://pki/ca.cer\r\nHost: other",
        "http://pki/\0",
        "http://pki/\u{202E}rec.ac",
        "http://p\u{430}ypal.example/ca.cer",
        "http://pki..local/x",
        "http://.pki/x",
        "http://2130706433/x",
        "http://0x7f000001/x",
        "http://127.1/x",
        "http://010.0.0.1/x",
        "http://1.2.3.4.5/x",
        "http://pki:0/x",
        "http://pki:99999/x",
        "http://pki:+80/x",
        "http://pki:/x",
        "http://pki:80:80/x",
        "http://[::1/x",
        "http://[::1]x/x",
        "http://[fe80::1%25eth0]/x",
        "",
    ] {
        assert_eq!(asks(address), None, "{address:?}");
    }
    let long = format!("http://pki/{}", "a".repeat(1100));
    assert_eq!(asks(&long), None);
}

#[test]
fn a_long_name_keeps_its_end() {
    let long = format!("pki.company.local.{}.evil.example", "a".repeat(60));
    let (host, _) = asks(&format!("http://{long}:8080/x")).expect("a name");
    assert_eq!(host.chars().count(), LONGEST_NAME);
    assert!(host.ends_with(".evil.example:8080"), "{host}");
    assert!(host.contains('\u{2026}'), "{host}");
}

#[test]
fn what_comes_back() {
    let pem = |der: &[u8]| {
        format!(
            "-----BEGIN CERTIFICATE-----\r\n{}\r\n-----END CERTIFICATE-----\r\n",
            BASE64_STANDARD.encode(der)
        )
    };
    let one = Some(vec![ISSUING.to_vec()]);
    assert_eq!(certificates_in(ISSUING), one);
    assert_eq!(certificates_in(pem(ISSUING).as_bytes()), one);
    let both = certificates_in(BOTH).expect("a bundle");
    assert_eq!(both.len(), 2);
    assert!(both.iter().any(|der| der == ISSUING) && both.iter().any(|der| der == POLICY));

    let two = pem(ISSUING) + &pem(POLICY);
    for (what, bytes) in [
        ("two of them", two.as_bytes()),
        ("two of them", &[ISSUING, POLICY].concat()),
        ("a piece", &ISSUING[..ISSUING.len() - 1]),
        ("something behind it", &[ISSUING, b"\n<html>"].concat()),
        ("a page", b"<html>-----BEGIN CERTIFICATE-----</html>"),
        ("nothing", b""),
        ("a sequence of nothing", &[0x30, 0]),
        (
            "a length that isn't there",
            &[0x30, 0x84, 0xFF, 0xFF, 0xFF, 0xFF],
        ),
    ] {
        assert_eq!(certificates_in(bytes), None, "{what}");
    }
    // Whatever is cut off or changed, it doesn't crash.
    for end in 0..BOTH.len() {
        certificates_in(&BOTH[..end]);
        let mut changed = BOTH.to_vec();
        changed[end] ^= 0x7F;
        certificates_in(&changed);
    }
}

#[test]
fn only_the_one_that_signed_it() {
    assert!(has_issued(POLICY, ISSUING));
    assert!(!has_issued(ISSUING, POLICY));
    assert!(!has_issued(SIGNED, ISSUING));
    // The same name, and another key.
    let near = include_bytes!("../../tests/data/chain/near.pem");
    let near = certificates_in(near).expect("a certificate").remove(0);
    assert!(has_issued(ISSUING, &near));
    assert!(!has_issued(IMPOSTOR, &near));
    // Its last byte is one of the signature.
    let mut changed = near.clone();
    *changed.last_mut().expect("a byte") ^= 1;
    assert!(!has_issued(ISSUING, &changed));
}

#[test]
fn a_location_keeps_the_newest() {
    let one = |n: usize| FetchedCertificate {
        certificate: n.to_string(),
        ..FetchedCertificate::default()
    };
    let mut all = Vec::new();
    for n in (0..MOST_KEPT + 3).chain([5]) {
        keep(&mut all, one(n));
    }
    assert_eq!(all.len(), MOST_KEPT);
    assert_eq!((&all[0], all.last()), (&one(3), Some(&one(5))));
}
