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

/// Which certificates are accepted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trust {
    /// Those that Windows trusts.
    #[default]
    System,
    /// Only those signed by the ones in this file.
    File(PathBuf),
    /// Any. The tab says so all the time.
    Anyone,
}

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
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            serde_json::from_str::<Connections>(&serde_json::to_string(&all).unwrap()).unwrap(),
            all
        );
    }
}
