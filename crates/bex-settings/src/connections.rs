//! S3 locations a person has added.

use std::path::PathBuf;

use bex_core::location::{ConnId, Location};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{
    Document,
    store::{good, skip_bad},
};

/// In `connections.json`. Never holds a secret: those are in Windows Credential Manager.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, from = "Written")]
pub struct Connections {
    /// In the order of the navigation pane.
    pub connections: Vec<Connection>,
    /// Certificates that Windows accepted, the last ones of each address. They trust nothing: they are how Bex can say
    /// that a server had a good certificate until now, when the same address shows one that Windows refuses.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vouched: Vec<VouchedCertificate>,
}

impl Document for Connections {
    const FILE: &'static str = "connections.json";
    const JOINS: bool = true;

    /// There was something in the place of the locations, and none could be read.
    fn lacks_all(value: &Self, written: &serde_json::Map<String, Value>) -> bool {
        let was_empty = |list: &Value| list.as_array().is_some_and(Vec::is_empty);
        value.connections.is_empty()
            && written
                .get("connections")
                .is_some_and(|list| !was_empty(list))
    }

    /// By the location, and by each of its certificates. Of two that were remembered for one address meanwhile, the one
    /// that is on the disk stays: it was the first.
    fn merge(base: &Self, ours: &Self, theirs: &Self) -> Option<Self> {
        let find = |all: &Self, id: &str| all.connections.iter().find(|c| c.id == id).cloned();
        let mut connections = Vec::new();
        for their in &theirs.connections {
            let (old, our) = (find(base, &their.id), find(ours, &their.id));
            connections.extend(match (old, our) {
                (Some(old), Some(our)) => Some(old.merged(&our, their)),
                (None, Some(our)) => Some(our),
                (None, None) => Some(their.clone()),
                // It was removed here.
                (Some(_), None) => None,
            });
        }
        for (index, our) in ours.connections.iter().enumerate() {
            let is_there = theirs.connections.iter().any(|c| c.id == our.id);
            // Removed by the other one, unless somebody has changed it here since.
            let is_gone = find(base, &our.id).is_some_and(|old| old == *our);
            if !is_there && !is_gone {
                connections.insert(index.min(connections.len()), our.clone());
            }
        }
        Some(Self {
            connections,
            vouched: merged(&base.vouched, &ours.vouched, &theirs.vouched),
        })
    }
}

/// `theirs`, without what is in `base` and not in `ours`, and with what is only in `ours`.
fn merged<T: Clone + PartialEq>(base: &[T], ours: &[T], theirs: &[T]) -> Vec<T> {
    let kept = |one: &&T| ours.contains(one) || !base.contains(one);
    let new = |one: &&T| !theirs.contains(one) && !base.contains(one);
    let kept = theirs.iter().filter(kept);
    kept.chain(ours.iter().filter(new)).cloned().collect()
}

/// The file as it is read. An entry that makes no sense is left out, but what it was about isn't forgotten: without a
/// certificate that was remembered, or that Windows accepted, the next one there would be the first.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Written {
    connections: Vec<Value>,
    vouched: Vec<Value>,
}

impl From<Written> for Connections {
    fn from(written: Written) -> Self {
        let address_of = |item: &Value| Some(item.get("address")?.as_str()?.to_owned());
        let mut connections: Vec<Connection> = Vec::new();
        for item in written.connections {
            let accepted = item.get("accepted").and_then(Value::as_array);
            let lost: Vec<_> = accepted
                .into_iter()
                .flatten()
                .filter(|one| AcceptedCertificate::deserialize(*one).is_err())
                .map(address_of)
                .collect();
            let Some(mut connection) = good::<Connection>(item) else {
                continue;
            };
            for address in lost {
                connection.ask_at_or_everywhere(address);
            }
            connections.push(connection);
        }
        let mut vouched = Vec::new();
        for item in written.vouched {
            let address = address_of(&item);
            if let Some(one) = good::<VouchedCertificate>(item) {
                vouched.push(one);
                continue;
            }
            let at = address.as_deref().and_then(host);
            for connection in &mut connections {
                let own = connection.endpoint.as_deref().and_then(host);
                // A bucket can be in front of the endpoint's name.
                let is_its = own.as_ref().is_some_and(|own| {
                    at.as_ref()
                        .is_none_or(|at| at == own || at.ends_with(&format!(".{own}")))
                });
                if is_its {
                    connection.ask_at_or_everywhere(address.clone());
                }
            }
        }
        Self {
            connections,
            vouched,
        }
    }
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
    #[serde(
        default,
        deserialize_with = "by_itself",
        skip_serializing_if = "Option::is_none"
    )]
    pub by_itself: Option<ByItself>,
    /// The certificate itself, DER in Base64. Empty if it was accepted before Bex 0.1.3.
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

/// A reason that this Bex doesn't know is from a later one, and no person has decided about that one either.
fn by_itself<'de, D: Deserializer<'de>>(from: D) -> Result<Option<ByItself>, D::Error> {
    let written = Option::<Value>::deserialize(from)?;
    Ok(written.map(|one| ByItself::deserialize(one).unwrap_or(ByItself::First)))
}

impl Connection {
    /// Leaves everything at an address to the person, or at the endpoint if nobody knows the address.
    fn ask_at_or_everywhere(&mut self, address: Option<String>) {
        let own = || {
            let endpoint = self.endpoint.as_deref()?;
            let port = match endpoint.split_once("://")?.1.split('/').next()? {
                at if at.ends_with(']') => "443",
                at => at.rsplit_once(':').map_or("443", |(_, port)| port),
            };
            Some(format!("https://{}:{port}", host(endpoint)?))
        };
        if let Some(address) = address.or_else(own)
            && !self.ask_at.contains(&address)
        {
            self.ask_at.push(address);
        }
    }

    /// What two copies of Bex have made of this one.
    fn merged(&self, ours: &Self, theirs: &Self) -> Self {
        let mut accepted = merged(&self.accepted, &ours.accepted, &theirs.accepted);
        accepted.retain(|one| {
            let is_only_ours = !theirs.accepted.contains(one) && !self.accepted.contains(one);
            let has_other = theirs
                .accepted
                .iter()
                .any(|other| other.address == one.address && !self.accepted.contains(other));
            !(is_only_ours && one.by_itself.is_some() && has_other)
        });
        let ask_at = merged(&self.ask_at, &ours.ask_at, &theirs.ask_at);
        // Whoever takes trust back in one of them means it for what the other one remembers by itself.
        accepted.retain(|one| one.by_itself.is_none() || !ask_at.contains(&one.address));
        let settings = |c: &Self| Self {
            accepted: Vec::new(),
            fetched: Vec::new(),
            ask_at: Vec::new(),
            told: Vec::new(),
            ..c.clone()
        };
        let newer = if settings(ours) == settings(self) {
            theirs
        } else {
            ours
        };
        Self {
            accepted,
            fetched: merged(&self.fetched, &ours.fetched, &theirs.fetched),
            ask_at,
            told: merged(&self.told, &ours.told, &theirs.told),
            ..newer.clone()
        }
    }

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

    /// Forgets a location, and what Windows accepted at its server if no other location uses it.
    pub fn remove(&mut self, id: &ConnId) {
        let its = self.get(id).and_then(|c| host(c.endpoint.as_deref()?));
        self.connections.retain(|c| c.id != id.as_str());
        let Some(its) = its else { return };
        let hosts: Vec<String> = self
            .connections
            .iter()
            .filter_map(|c| host(c.endpoint.as_deref()?))
            .collect();
        // A bucket can be in front of the endpoint's name.
        let is_at = |at: &str, host: &String| at == *host || at.ends_with(&format!(".{host}"));
        self.vouched.retain(|one| {
            host(&one.address).is_some_and(|at| {
                // What isn't his is somebody's who is just adding a location for it.
                !is_at(&at, &its) || hosts.iter().any(|host| is_at(&at, host))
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
    use crate::{DataFolder, Unread};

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

    /// Two of Bex on one data folder, as when one runs as administrator.
    #[test]
    fn two_copies_of_bex_keep_each_others_certificates() {
        let one = |sha256: &str, by_itself| AcceptedCertificate {
            address: "https://nas:9000".into(),
            sha256: sha256.into(),
            by_itself,
            ..AcceptedCertificate::default()
        };
        let first = Some(ByItself::First);
        let text = r#"{"connections": [
            {"id": "a", "name": "A", "region": "", "sign_in": "none", "endpoint": "https://nas:9000"},
            {"id": "b", "name": "B", "region": "", "sign_in": "none", "endpoint": "https://nas:9000"}]}"#;
        let base: Connections = serde_json::from_str(text).unwrap();
        let with = |all: &Connections, accepted: &[AcceptedCertificate]| {
            let mut all = all.clone();
            all.connections[0].accepted = accepted.to_vec();
            all
        };
        let merge = |base, ours, theirs| Connections::merge(base, ours, theirs).unwrap();
        // The other one has met the server first, and this one somebody else.
        let theirs = with(&base, &[one("real", first)]);
        let mut ours = with(&base, &[one("other", first)]);
        ours.vouch("https://x:443", "v");
        let both = merge(&base, &ours, &theirs);
        assert_eq!(both.connections, theirs.connections);
        assert_eq!(both.vouched.len(), 1);
        // One that a person trusts stays beside it.
        let ours = with(&base, &[one("other", None)]);
        let both = merge(&base, &ours, &theirs);
        assert_eq!(both.connections[0].accepted.len(), 2);
        // Trust that was taken back there isn't given again here, and a change of the settings doesn't lose it.
        let mut taken = with(&base, &[]);
        taken.connections[0].ask_at.push("https://nas:9000".into());
        let mut renamed = theirs.clone();
        renamed.connections[0].name = "New".into();
        let both = merge(&theirs, &renamed, &taken);
        assert_eq!(both.connections[0].name, "New");
        assert!(both.connections[0].accepted.is_empty());
        assert_eq!(both.connections[0].ask_at.len(), 1);
        // Removed in one, untouched in the other, whichever it is.
        let mut without = base.clone();
        without.connections.remove(1);
        assert_eq!(merge(&base, &without, &base), without);
        assert_eq!(merge(&base, &base, &without), without);
        // Added in both.
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        ours.connections[1].id = "ours".into();
        theirs.connections[1].id = "theirs".into();
        let both = merge(&without, &ours, &theirs);
        let ids: Vec<_> = both.connections.iter().map(|c| &*c.id).collect();
        assert_eq!(ids, ["a", "ours", "theirs"]);
    }

    /// Without the entry, the next certificate would be the first one.
    #[test]
    fn a_file_without_one_readable_location_counts_as_unread() {
        let start = |text: &str| {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("connections.json");
            std::fs::write(&file, text).unwrap();
            let store = DataFolder::at(folder.path()).store::<Connections>();
            let aside = std::fs::read_to_string(folder.path().join("connections.corrupt.json"));
            (store, file.exists(), aside.ok())
        };
        let vouched = r#""vouched": [{"address": "https://nas:9000", "sha256": "aa"}]"#;
        for list in [r#""none""#, "null", "7", r#"{"a": 1}"#, "[17]"] {
            let text = format!(r#"{{"connections": {list}, {vouched}}}"#);
            let (store, is_there, aside) = start(&text);
            assert!(matches!(store.unread(), Some(Unread::MovedTo(_))), "{list}");
            assert_eq!((is_there, aside), (false, Some(text)));
            assert_eq!(store.get().vouched.len(), 1, "what can be read stays");
        }
        let good = r#"{"id": "a", "name": "A", "region": "", "sign_in": "none"}"#;
        for text in [
            "{}".to_owned(),
            r#"{"connections": []}"#.to_owned(),
            format!(r#"{{"connections": [{good}, 17]}}"#),
            format!(r#"{{"connections": [{good}], "vouched": 5}}"#),
        ] {
            let (store, is_there, _) = start(&text);
            assert_eq!((store.unread(), is_there), (None, true), "{text}");
        }
    }

    #[test]
    fn locations_that_are_read_late_join_the_new_ones() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("connections.json");
        std::fs::create_dir(&file).unwrap(); // can't be read
        let store = DataFolder::at(folder.path()).store::<Connections>();
        let one = |id: &str| {
            let text = format!(r#"{{"id": "{id}", "name": "A", "region": "", "sign_in": "none"}}"#);
            serde_json::from_str::<Connection>(&text).unwrap()
        };
        store.update(|all| all.connections.push(one("new")));
        store.flush();
        std::fs::remove_dir(&file).unwrap();
        let old = Connections {
            connections: vec![one("old")],
            ..Default::default()
        };
        std::fs::write(&file, serde_json::to_string(&old).unwrap()).unwrap();
        store.flush();
        let ids = |all: &Connections| {
            all.connections
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&store.get()).len(), 2);
        let read = DataFolder::at(folder.path()).store::<Connections>().get();
        assert_eq!(ids(&read), ids(&store.get()));
        assert_eq!(store.unread(), None);
    }

    #[test]
    fn what_cant_be_read_is_asked_about() {
        let read = |accepted: &str, vouched: &str| {
            let text = format!(
                r#"{{"connections": [{{"id": "a", "name": "A", "region": "", "sign_in": "none",
                    "endpoint": "https://NAS:9000/", "accepted": [{accepted}]}}], "vouched": [{vouched}]}}"#
            );
            let all: Connections = serde_json::from_str(&text).unwrap();
            all.connections[0].clone()
        };
        let nas = ["https://nas:9000"];
        assert_eq!(read(r#"{"address": "https://nas:9000"}"#, "").ask_at, nas);
        assert_eq!(read(r#"{"sha256": "ab"}, 7"#, "").ask_at, nas);
        assert_eq!(read("", r#"{"address": "https://nas:9000"}"#).ask_at, nas);
        assert_eq!(read("", "7").ask_at, nas);
        assert!(
            read("", r#"{"address": "https://other:1"}"#)
                .ask_at
                .is_empty()
        );
        // From a later Bex.
        let later = r#"{"address": "https://nas:9000", "sha256": "ab", "by_itself": "moved"}"#;
        let later = read(later, "");
        assert_eq!(later.accepted[0].by_itself, Some(ByItself::First));
        assert!(later.ask_at.is_empty());
    }
}
