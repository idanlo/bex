#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::evidence::Evidence;

const NAS: &str = "https://nas:9000";
const SIGNED: &[u8] = include_bytes!("../../tests/data/signed.der");
const SELF_SIGNED: &[u8] = include_bytes!("../../tests/data/self-signed.der");
const REMEMBER: UnknownCertificate = UnknownCertificate::Remember;

fn at(address: &str, der: &[u8], problem: Problem, code: u32, flags: u32) -> ServerCertificate {
    let evidence = Evidence {
        sent: vec![der.to_vec()],
        trust: (flags, 0),
        ..Evidence::default()
    };
    ServerCertificate::new(address, der, problem, Some(code)).with(evidence)
}

fn shown(der: &[u8], problem: Problem, code: u32, flags: u32) -> ServerCertificate {
    at(NAS, der, problem, code, flags)
}

fn unknown(der: &[u8]) -> ServerCertificate {
    shown(der, Problem::CertificateUntrusted, 0x800B_0109, 0x20)
}

fn now() -> Time {
    Time::now()
}

/// Each reason that a colleague's PC can have, and the first connection works.
#[test]
fn the_first_one_is_remembered_whatever_is_wrong_with_it() {
    for (problem, code, flags) in [
        (Problem::CertificateUntrusted, 0x800B_0109, 0x20),
        (Problem::CertificateUntrusted, 0x8009_0325, 0x20),
        (Problem::CertificateIssuerMissing, 0x800B_010A, 0x1_0000),
        (Problem::CertificateIssuerMissing, 0x800B_010A, 0x101_0040),
        (Problem::CertificateName, 0x800B_010F, 0x20),
        (Problem::CertificateExpired, 0x800B_0101, 0x21),
        // Not made for servers, and a signature of an old kind.
        (Problem::CertificateUntrusted, 0x800B_0110, 0x10),
        (Problem::CertificateUntrusted, 0x8009_6004, 0x10_0008),
    ] {
        for der in [SIGNED, SELF_SIGNED] {
            let shown = shown(der, problem, code, flags);
            let step = decide(&shown, &Known::default(), REMEMBER, now());
            assert_eq!(step, Step::Remember, "{problem:?} {code:08X}");
        }
    }
}

#[test]
fn what_is_left_to_the_person() {
    let first = unknown(SIGNED);
    let ask = |shown: &ServerCertificate, known: &Known, unknown| {
        assert_eq!(decide(shown, known, unknown, now()), Step::Ask);
    };
    // The settings.
    ask(&first, &Known::default(), UnknownCertificate::Ask);
    ask(&first, &Known::default(), UnknownCertificate::Refuse);
    // Withdrawn or distrusted, whether Windows gives that as its reason or only knows it.
    for (code, flags) in [
        (0x800B_010C, 0),
        (0x8009_2010, 0),
        (0x800B_0111, 0),
        (0x800B_0109, 0x24),
        (0x800B_0109, 0x400_0020),
    ] {
        let withdrawn = shown(SIGNED, Problem::CertificateUntrusted, code, flags);
        ask(&withdrawn, &Known::default(), REMEMBER);
    }
    // Also if it is one further up that was withdrawn.
    let mut above = first.clone();
    above.evidence = Arc::new(Evidence {
        chain: vec![crate::evidence::Link {
            der: SELF_SIGNED.to_vec(),
            trust: (0x4, 0),
            found: crate::evidence::Found::Sent,
        }],
        ..(*first.evidence).clone()
    });
    ask(&above, &Known::default(), REMEMBER);
    // Windows accepted one there until now; somebody took trust back; the location trusts a file.
    let known = Known::default();
    for known in [
        Known {
            vouched: true,
            ..known.clone()
        },
        Known {
            asks: true,
            ..known.clone()
        },
        Known {
            has_file: true,
            ..known
        },
    ] {
        ask(&first, &known, REMEMBER);
    }
    // Another one than before, here or in another location with that server.
    let old = unknown(SELF_SIGNED).remember(ByItself::First);
    let here = Known {
        here: vec![old.clone()],
        ..Known::default()
    };
    ask(&first, &here, REMEMBER);
    let elsewhere = Known {
        elsewhere: vec![old.clone()],
        ..Known::default()
    };
    ask(&first, &elsewhere, REMEMBER);
    // The same one as there is nothing new.
    let same = decide(&unknown(SELF_SIGNED), &elsewhere, REMEMBER, now());
    assert_eq!(same, Step::Remember);
}

#[test]
fn only_the_endpoint_is_the_locations_own() {
    let mut nas = crate::tests::connection(9000);
    nas.endpoint = Some("https://S3.corp.local:9000/".into());
    let own = "https://s3.corp.local:9000";
    let in_front = "https://logs.s3.corp.local:9000";
    assert!(is_own(own, &nas));
    for other in [
        "https://s3.corp.local:443",
        "https://evil:9000",
        "https://evils3.corp.local:9000",
        in_front,
        "",
    ] {
        assert!(!is_own(other, &nas), "{other}");
    }
    nas.addressing = Addressing::VirtualHost;
    assert!(is_own(in_front, &nas));
    for other in [
        "https://evils3.corp.local:9000",
        "https://.s3.corp.local:9000",
        "https://logs.s3.corp.local:443",
        "https://s3.corp.local.evil:9000",
    ] {
        assert!(!is_own(other, &nas), "{other}");
    }
    nas.endpoint = None;
    assert!(!is_own("https://s3.amazonaws.com:443", &nas));
}

/// What is saved is enough to show the certificate again after a restart.
#[test]
fn a_remembered_one_comes_back_as_it_was() {
    let expired = shown(SIGNED, Problem::CertificateExpired, 0x800B_0101, 1);
    let saved = expired.remember(ByItself::First);
    assert_eq!(saved.reason, "CertificateExpired (0x800B0101)");
    let back = ServerCertificate::of(&saved).unwrap();
    assert_eq!(
        (back.problem, back.code, &back.names, &back.sha256),
        (
            expired.problem,
            expired.code,
            &expired.names,
            &expired.sha256
        )
    );
    // Written by hand, or by an older Bex.
    let other = AcceptedCertificate {
        sha256: "ab".repeat(32),
        ..saved.clone()
    };
    assert!(ServerCertificate::of(&other).is_none());
    let old = AcceptedCertificate {
        certificate: String::new(),
        ..saved
    };
    assert!(ServerCertificate::of(&old).is_none());
}
