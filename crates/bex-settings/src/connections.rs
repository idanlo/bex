//! S3 locations a person has added.

use std::path::PathBuf;

use bex_core::location::{ConnId, Location};
use serde::{Deserialize, Serialize};

use crate::{Document, store::skip_bad};

/// In `connections.json`. Never holds a secret: those are in Windows Credential Manager.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connections {
    /// In the order of the navigation pane.
    #[serde(deserialize_with = "skip_bad")]
    pub connections: Vec<Connection>,
    /// Certificates that Windows accepted, the last ones of each address. They trust nothing: they are how Bex can say
    /// that a server had a good certificate until now, when the same address shows one that Windows refuses.
    #[serde(deserialize_with = "skip_bad", skip_serializing_if = "Vec::is_empty")]
    pub vouched: Vec<VouchedCertificate>,
}

impl Document for Connections {
    const FILE: &'static str = "connections.json";
}

/// An S3 location (ux-spec.md, section 15, and terminal-s3.md, B3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    /// Names the connection in [`Location::S3`] and in Credential Manager. Never changes, unlike `name`.
    pub id: String,
    /// What the person calls it.
    pub name: String,
    /// `https://minio.local:9000`. `None` means Amazon S3.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// `us-east-1`.
    pub region: String,
    /// The bucket to start in. Empty: a list of all.
    #[serde(default)]
    pub bucket: String,
    /// Where in the bucket to start: `releases/2026/`.
    #[serde(default)]
    pub prefix: String,
    /// Where the keys come from.
    pub sign_in: SignIn,
    /// Where the bucket's name goes.
    #[serde(default)]
    pub addressing: Addressing,
    /// Whom to trust.
    #[serde(default)]
    pub trust: Trust,
    /// Certificates that are accepted although `trust` refuses them: by somebody who has looked at them, or by Bex the
    /// first time it met them. See [`AcceptedCertificate::by_itself`].
    #[serde(
        default,
        deserialize_with = "skip_bad",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub accepted: Vec<AcceptedCertificate>,
    /// Certificates of authorities that a server doesn't send, fetched by Bex.
    #[serde(
        default,
        deserialize_with = "skip_bad",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub fetched: Vec<FetchedCertificate>,
    /// Addresses, as in [`AcceptedCertificate`], where the person has taken trust back. Bex decides nothing there by itself
    /// any more: it asks.
    #[serde(
        default,
        deserialize_with = "skip_bad",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub ask_at: Vec<String>,
    /// The SHA-256 of certificates that Bex remembered by itself, of which the person has read that and closed the line.
    #[serde(
        default,
        deserialize_with = "skip_bad",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub told: Vec<String>,
    /// How to get there.
    #[serde(default)]
    pub proxy: Proxy,
}

/// Where the keys come from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignIn {
    /// A profile in `.aws\credentials`, by name.
    Profile(String),
    /// A key that was typed in. This is its id. The secret is in Credential Manager.
    AccessKey(String),
    /// `AWS_ACCESS_KEY_ID` and so on.
    Environment,
    /// A public bucket.
    None,
}

/// Where the bucket's name goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Addressing {
    /// Path style with an endpoint, virtual-host style for Amazon.
    #[default]
    Automatic,
    /// `https://host/bucket/key`.
    Path,
    /// `https://bucket.host/key`.
    VirtualHost,
}

/// Whose certificates are accepted. There is no way to accept all of them: see [`AcceptedCertificate`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trust {
    /// Those that Windows trusts. `anyone` turned checking off before there were accepted certificates.
    #[default]
    #[serde(alias = "anyone")]
    System,
    /// Only those signed by the ones in this file.
    File(PathBuf),
}

/// One certificate of one server, accepted for one location. No secret.
///
/// Only `address` and `sha256` decide about that certificate, and `certificate` and `issuer_key` about its renewal. The rest
/// is there to say later what was accepted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedCertificate {
    /// The only address it counts for, with its port and in small letters: `https://minio.local:9000`.
    pub address: String,
    /// The SHA-256 of the whole certificate: 64 hexadecimal digits in small letters.
    pub sha256: String,
    /// Whom it was issued to.
    #[serde(default)]
    pub issued_to: String,
    /// Who issued it.
    #[serde(default)]
    pub issued_by: String,
    /// Until when it is valid, in seconds since 1970.
    #[serde(default)]
    pub valid_until: Option<i64>,
    /// Why Windows refused it.
    #[serde(default)]
    pub reason: String,
    /// When it was accepted, in seconds since 1970.
    #[serde(default)]
    pub accepted_on: Option<i64>,
    /// Bex accepted it, and no person has decided about it. `None`: a person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_itself: Option<ByItself>,
    /// The certificate itself, DER in Base64. Empty if it was accepted before Bex 0.1.2.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub certificate: String,
    /// The SHA-256 of the public key that signed it, if the server sent the certificate of its issuer along and the
    /// signature was right. Empty otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub issuer_key: String,
}

/// Why Bex accepted a certificate without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ByItself {
    /// It was the first one at its address.
    First,
    /// It took the place of one from the same authority, for the same names.
    Renewed,
}

/// The certificate of an authority between a server and one that Windows knows. Bex fetched it once, from the address that
/// the certificate below it names.
///
/// It trusts nothing and nobody. Windows gets it as a link that was missing, and decides about the whole chain by the
/// authorities it knows itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchedCertificate {
    /// The certificate itself, DER in Base64.
    pub certificate: String,
    /// Where it came from: `http://pki.company.example/issuing.cer`.
    #[serde(default)]
    pub from: String,
    /// When it was fetched, in seconds since 1970.
    #[serde(default)]
    pub fetched_on: Option<i64>,
    /// Bex fetched it without being asked. Otherwise a person pressed the button for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_itself: bool,
}

/// A certificate that Windows accepted at an address. See [`Connections::vouched`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VouchedCertificate {
    /// As in [`AcceptedCertificate`].
    pub address: String,
    /// As in [`AcceptedCertificate`].
    pub sha256: String,
}

/// So many certificates are remembered for an address: machines behind one name can each have their own.
const VOUCHED_PER_ADDRESS: usize = 8;

/// How to get there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Proxy {
    /// Directly with an endpoint, through Windows' proxy for Amazon.
    #[default]
    Automatic,
    /// Directly.
    None,
    /// Through this one: `http://proxy:8080`, or `http://user@proxy:8080`. Never with a password: bex-s3 keeps that where
    /// Windows keeps passwords.
    Url(String),
}

impl Connection {
    /// The id for locations.
    pub fn conn_id(&self) -> ConnId {
        ConnId::new(&self.id)
    }

    /// Where the connection starts.
    pub fn location(&self) -> Location {
        let slash = if self.prefix.is_empty() || self.prefix.ends_with('/') {
            ""
        } else {
            "/"
        };
        Location::S3 {
            conn: self.conn_id(),
            bucket: self.bucket.as_str().into(),
            key: if self.bucket.is_empty() {
                "".into()
            } else {
                format!("{}{slash}", self.prefix).into()
            },
        }
    }
}

impl Connections {
    /// The connection of a location.
    pub fn get(&self, id: &ConnId) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id.as_str())
    }

    /// The fingerprints of what Windows accepted at an address.
    pub fn vouched_at(&self, address: &str) -> impl Iterator<Item = &str> {
        self.vouched
            .iter()
            .filter(move |one| one.address == address)
            .map(|one| &*one.sha256)
    }

    /// Remembers a certificate that Windows accepted. The oldest one of the address goes when there are too many.
    pub fn vouch(&mut self, address: &str, sha256: &str) {
        if self.vouched_at(address).any(|known| known == sha256) {
            return;
        }
        if self.vouched_at(address).count() >= VOUCHED_PER_ADDRESS
            && let Some(oldest) = self.vouched.iter().position(|one| one.address == address)
        {
            self.vouched.remove(oldest);
        }
        self.vouched.push(VouchedCertificate {
            address: address.into(),
            sha256: sha256.into(),
        });
    }

    /// Forgets a location, and what Windows accepted at servers that no other location uses.
    pub fn remove(&mut self, id: &ConnId) {
        self.connections.retain(|c| c.id != id.as_str());
        let hosts: Vec<String> = self
            .connections
            .iter()
            .filter_map(|c| host(c.endpoint.as_deref()?))
            .collect();
        self.vouched.retain(|one| {
            host(&one.address).is_some_and(|at| {
                // A bucket can be in front of the endpoint's name.
                hosts
                    .iter()
                    .any(|host| at == *host || at.ends_with(&format!(".{host}")))
            })
        });
    }
}

/// `minio.local` of `https://MinIO.local:9000/x`.
fn host(address: &str) -> Option<String> {
    let (_, rest) = address.split_once("://")?;
    let rest = rest.split('/').next()?;
    let host = match rest.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => host,
        _ => rest,
    };
    Some(host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_windows_accepted_is_remembered_for_as_long_as_a_location_is_there() {
        let nas = "https://nas:9000";
        let mut all: Connections = serde_json::from_str(
            r#"{"connections": [
                {"id": "a", "name": "A", "region": "", "sign_in": "none", "endpoint": "https://NAS:9000"},
                {"id": "b", "name": "B", "region": "", "sign_in": "none", "endpoint": "https://nas:9000/"},
                {"id": "c", "name": "C", "region": "", "sign_in": "none", "endpoint": "https://other"}]}"#,
        )
        .unwrap();
        assert!(!serde_json::to_string(&all).unwrap().contains("vouched"));
        for sha256 in ["0", "0", "1", "2", "3", "4", "5", "6", "7", "8"] {
            all.vouch(nas, sha256);
        }
        all.vouch("https://bucket.nas:9000", "9");
        all.vouch("https://other:443", "a");
        // Each once, and the oldest is gone.
        let kept: Vec<_> = all.vouched_at(nas).collect();
        assert_eq!(kept, ["1", "2", "3", "4", "5", "6", "7", "8"]);
        let written = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<Connections>(&written).unwrap(), all);

        all.remove(&ConnId::new("a"));
        assert_eq!(all.vouched.len(), 10, "B is there too");
        all.remove(&ConnId::new("b"));
        assert_eq!(all.vouched_at(nas).count(), 0);
        assert_eq!(all.vouched.len(), 1);
    }

    #[test]
    fn short_and_long_forms() {
        let text = r#"{"connections": [
            {"id": "a", "name": "Backups", "region": "eu-west-1", "sign_in": {"profile": "work"}, "bucket": "b", "prefix": "x/y"},
            {"id": "b", "name": "Broken"},
            {"id": "c", "name": "Minio", "region": "us-east-1", "sign_in": {"access-key": "AKIA"}, "endpoint": "https://m:9000",
             "addressing": "path", "trust": {"file": "C:\\ca.pem"}, "proxy": {"url": "http://p:1"}}
        ]}"#;
        let all: Connections = serde_json::from_str(text).unwrap();
        assert_eq!(all.connections.len(), 2);
        let first = all.get(&ConnId::new("a")).unwrap();
        assert_eq!(first.sign_in, SignIn::Profile("work".into()));
        assert_eq!(
            (first.addressing, &first.trust, &first.proxy),
            (Addressing::Automatic, &Trust::System, &Proxy::Automatic)
        );
        assert_eq!(
            first.location(),
            Location::parse("s3://b/x/y/")
                .unwrap()
                .with_conn(&ConnId::new("a"))
        );
        assert_eq!(all.connections[1].location().to_string(), "s3://");
        assert!(first.accepted.is_empty());
        assert_eq!(
            serde_json::from_str::<Connections>(&serde_json::to_string(&all).unwrap()).unwrap(),
            all
        );
    }

    #[test]
    fn accepted_certificates_are_kept_with_their_location() {
        let text = r#"{"connections": [{"id": "a", "name": "NAS", "region": "", "sign_in": "none",
            "trust": "anyone", "accepted": [
                {"address": "https://nas:9000", "sha256": "ab12"},
                {"address": "https://nas:9000"}]}]}"#;
        let all: Connections = serde_json::from_str(text).unwrap();
        let nas = all.get(&ConnId::new("a")).unwrap();
        // Checking can't be turned off any more, and a location that did is still there.
        assert_eq!(nas.trust, Trust::System);
        assert_eq!(nas.accepted.len(), 1, "one had no fingerprint");
        assert_eq!(nas.accepted[0].sha256, "ab12");
        let written = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<Connections>(&written).unwrap(), all);
    }
}
