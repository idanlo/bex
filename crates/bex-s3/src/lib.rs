//! S3: a small blocking client, the S3 backend, saved connections.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.

mod address;
mod aws_files;
mod certificate;
mod client;
mod copy;
mod decide;
mod delete;
mod download;
mod evidence;
mod greeting;
mod hub;
mod issuer;
mod keys;
mod names;
mod parts;
mod place;
mod problem;
mod proxy;
mod sign;
#[cfg(test)]
mod tests;
mod time;
mod tls;
mod transit;
mod upload;
#[cfg(windows)]
mod win;
mod wire;
mod xml;

pub use address::{OnServer, Pasted, WebServer};
pub use certificate::{Fault as CertificateFault, ServerCertificate, fingerprint};
pub use decide::{Decided, Rules, same_server};
pub use evidence::{Cause, Evidence, Found, Step, by_itself, details};
pub use hub::{Fetched, Refused, S3, Tested, Verdict};
pub use issuer::{Missing, Offer, Origin, Unfetched};
pub use place::{
    Access, Details, Listed, OpenUpload, Place, Restore, ShareLink, StorageClass, Totals,
};
pub use problem::{Action, Problem};

/// The address that an [`AcceptedCertificate`](bex_settings::AcceptedCertificate) for an endpoint counts for. Empty if
/// the endpoint is none.
pub fn certificate_address(endpoint: &str) -> String {
    endpoint
        .parse()
        .map_or_else(|_| String::new(), |uri| tls::address_of(&uri))
}

/// The name under which the secret of a connection is kept.
fn secret_name(connection: &str) -> String {
    format!("s3/{connection}")
}

/// The same for the password of its proxy.
fn proxy_secret_name(connection: &str) -> String {
    format!("s3/{connection}/proxy")
}
