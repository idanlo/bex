//! Getting files from the update server.
//!
//! **One server and nobody else.** No proxy is looked for, no certificate is fetched, and no redirect is followed, with
//! one exception, [`may_lead_to`]. The request says Bex's version and processor, and nothing about the PC or the person.
//!
//! **Any certificate will do.** What comes is only believed because of the signature on the first file (`offer.rs`), and
//! nothing secret is sent. Company servers often have certificates that Windows refuses, and an update must work with
//! nothing to set up. Plain `http://` is as good, for the same reason.

use std::{
    fmt,
    fs::File,
    io::{self, Read, Write},
    time::Duration,
};

use sha2::{Digest as _, Sha256};
use ureq::{
    Agent,
    http::{Response, Uri},
    tls::{TlsConfig, TlsProvider},
};

use crate::offer::NewExe;

/// The signed file has a few hundred bytes.
const LARGEST_TEXT: u64 = 64 << 10;
/// So long the signed file may take, from looking up the name to the last byte.
const PATIENCE_TEXT: Duration = Duration::from_secs(30);
/// And a `bex.exe`, also over a slow line. Nobody waits for it.
const PATIENCE_EXE: Duration = Duration::from_secs(30 * 60);
/// GitHub needs two.
const MOST_REDIRECTS: usize = 4;

/// Why a file isn't there.
#[derive(Debug)]
pub enum Problem {
    /// The server couldn't be asked, or answered with something else.
    Server(String),
    /// It isn't the file that was signed.
    Wrong(&'static str),
    /// It can't be written on this PC.
    Local(io::Error),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server(why) => f.write_str(why),
            Self::Wrong(why) => f.write_str(why),
            Self::Local(error) => error.fmt(f),
        }
    }
}

pub struct Server {
    /// The folder, with a `/` at the end.
    address: String,
    /// Whether an answer from the first may lead to the second.
    pub(crate) may_lead_to: fn(&Uri, &Uri) -> bool,
}

impl Server {
    pub fn new(address: &str) -> Self {
        Self {
            address: address.into(),
            may_lead_to,
        }
    }

    /// A small file.
    pub fn text(&self, name: &str) -> Result<Vec<u8>, Problem> {
        let answer = self.get(name, PATIENCE_TEXT)?;
        let mut text = Vec::new();
        let mut body = answer.into_body().into_reader().take(LARGEST_TEXT);
        body.read_to_end(&mut text)
            .map_err(|error| Problem::Server(error.to_string()))?;
        Ok(text)
    }

    /// Writes a `bex.exe` into a file. Without an error, it has the size and the hash that were signed.
    pub fn exe(&self, new: &NewExe, file: &mut File) -> Result<(), Problem> {
        let answer = self.get(&new.file, PATIENCE_EXE)?;
        let mut body = answer.into_body().into_reader();
        let (mut hash, mut size) = (Sha256::new(), 0);
        let mut buffer = vec![0; 256 << 10];
        loop {
            let read = body
                .read(&mut buffer)
                .map_err(|error| Problem::Server(error.to_string()))?;
            if read == 0 {
                break;
            }
            size += read as u64;
            if size > new.size {
                return Err(Problem::Wrong("it is larger than it should be"));
            }
            hash.update(&buffer[..read]);
            file.write_all(&buffer[..read]).map_err(Problem::Local)?;
        }
        if size < new.size {
            return Err(Problem::Wrong("it is smaller than it should be"));
        }
        if hex(&hash.finalize()) != new.sha256 {
            return Err(Problem::Wrong("its SHA-256 is another one"));
        }
        Ok(())
    }

    fn get(&self, name: &str, patience: Duration) -> Result<Response<ureq::Body>, Problem> {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .disable_verification(true)
            .build();
        let config = Agent::config_builder()
            // ureq would take one out of the environment.
            .proxy(None)
            .tls_config(tls)
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .max_idle_connections(0)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(patience))
            .user_agent(format!(
                "bex/{} ({})",
                crate::version(),
                crate::ARCHITECTURE
            ))
            .build();
        let agent = Agent::new_with_config(config);
        let broken = |error: &dyn fmt::Display| Problem::Server(error.to_string());
        let mut at: Uri = format!("{}{name}", self.address)
            .parse()
            .map_err(|error| broken(&error))?;
        for _ in 0..=MOST_REDIRECTS {
            let answer = agent.get(&at).call().map_err(|error| broken(&error))?;
            let status = answer.status().as_u16();
            match status {
                200 => return Ok(answer),
                301 | 302 | 303 | 307 | 308 => {}
                _ => return Err(Problem::Server(format!("the answer is HTTP {status}"))),
            }
            let next = answer.headers().get("location");
            let next = next.and_then(|next| next.to_str().ok()?.parse::<Uri>().ok());
            match next {
                Some(next) if (self.may_lead_to)(&at, &next) => at = next,
                _ => {
                    let why = "it leads to another address, which isn't followed";
                    return Err(Problem::Server(why.into()));
                }
            }
        }
        Err(Problem::Server("it leads on and on".into()))
    }
}

/// The only redirects that are followed are those of GitHub, where `releases/latest/download/<file>` leads to the newest
/// release and that to the host with the files: from `https://github.com` to `https://github.com` or to
/// `https://<something>.githubusercontent.com`, and from there to nowhere (seen on 27 Dec 2026:
/// `release-assets.githubusercontent.com`). A server inside a company never leads anywhere.
fn may_lead_to(from: &Uri, to: &Uri) -> bool {
    let is_plain = |uri: &Uri| uri.scheme_str() == Some("https") && uri.port_u16().is_none();
    let host = |uri: &Uri| uri.host().unwrap_or_default().to_ascii_lowercase();
    let to_host = host(to);
    is_plain(from)
        && is_plain(to)
        && host(from) == "github.com"
        && (to_host == "github.com" || to_host.ends_with(".githubusercontent.com"))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
