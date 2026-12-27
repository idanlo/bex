//! Bex updates itself, if it was built with an address to ask (docs/updates.md).
//!
//! The address and the public key come in when `bex.exe` is built (`build.rs`). A build without them has [`BUILT_IN`]
//! `None`, and then nothing in here is ever called: it asks nobody.
//!
//! What is trusted is the signature on one small file and not the server: see `offer.rs`. The new `bex.exe` is
//! checked and tried under another name and takes the place of the old one in a single step: see `swap.rs`.
//!
//! Everything here blocks. Call it on a thread of its own.

mod fetch;
mod offer;
mod signature;
mod swap;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod win;

use std::path::Path;

use bex_platform::win_e::{self, ExePlace};

pub use offer::Version;
pub use swap::tidy;

use fetch::{Problem, Server};
use offer::Refusal;

/// The argument with which a new `bex.exe` is asked for its version before it takes the place of the old one. It
/// answers with [`version`] on its standard output and ends with 0, without a window. Every later Bex has to go on doing
/// that, because older ones ask.
pub const VERSION_QUESTION: &str = "--version";

/// The version of this build, as `bex.exe` answers it.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Whom to ask for updates and whose signature counts.
#[derive(Clone, Copy, Debug)]
pub struct Source {
    /// The folder on the server, with a `/` at the end.
    address: &'static str,
    /// The public key in base64, behind [`KEY_MARK`].
    key: &'static str,
}

const KEY_MARK: &str = "bex-update-key:";

/// What this build was given. `None` for every build that wasn't told whom to ask.
pub const BUILT_IN: Option<Source> = match (
    option_env!("BEX_BUILT_UPDATE_ADDRESS"),
    option_env!("BEX_BUILT_UPDATE_KEY"),
) {
    (Some(address), Some(key)) => Some(Source { address, key }),
    _ => None,
};

impl Source {
    /// The name of the server, for people: `github.com`. Without the rest of the address.
    pub fn host(&self) -> &'static str {
        let rest = self.address.split_once("://").map_or("", |(_, rest)| rest);
        rest.split('/').next().unwrap_or_default()
    }

    fn key(&self) -> &'static str {
        self.key.strip_prefix(KEY_MARK).unwrap_or(self.key)
    }
}

/// How a look for an update ended, or how far it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nobody has looked yet.
    Unknown,
    /// The server is being asked.
    Asking,
    /// That version is on its way, or being checked.
    Fetching(Version),
    /// The server has nothing newer.
    Newest,
    /// It is in the place of `bex.exe` and runs from the next start on.
    Ready(Version),
    /// `bex.exe` runs from a folder for temporary files.
    TemporaryPlace,
    /// This person may not change the folder of `bex.exe`, or `bex.exe` itself.
    LockedPlace,
    /// The server can't be reached, or has no such file.
    NoServer,
    /// What the server has isn't signed with the key of this Bex, or can't be read.
    NotSigned,
    /// The new `bex.exe` that came isn't the one that was signed.
    Damaged(Version),
    /// The new one didn't say its version when it was started. `sha256` is what [`Look::skip`] takes.
    DoesNotStart { version: Version, sha256: String },
    /// The new version isn't there for this kind of processor.
    NotForThisPc(Version),
    /// Something else on this PC went wrong. The log says what.
    Failed,
}

/// One look for an update.
#[derive(Clone, Copy, Debug)]
pub struct Look<'a> {
    pub source: Source,
    /// Only something newer than this is of interest: the version that runs, or the one that is ready.
    pub newer_than: Version,
    /// The SHA-256 of a `bex.exe` that didn't start here before. It isn't fetched again.
    pub skip: Option<&'a str>,
}

impl Look<'_> {
    /// Looks, and puts a newer version in the place of this `bex.exe` if there is one. `tell` hears how far it is.
    /// Whatever goes wrong, `bex.exe` stays as it was.
    pub fn run(&self, tell: &dyn Fn(State)) -> State {
        let exe = match win_e::this_exe() {
            Ok(exe) => exe,
            Err(error) => {
                log::warn!("update: where bex.exe is: {error}");
                return State::Failed;
            }
        };
        let is_temporary = matches!(win_e::place(), Ok(ExePlace::Temporary));
        let server = Server::new(self.source.address);
        let state = self.at(&exe, is_temporary, &server, &swap::ask_version, tell);
        log::info!("update: {state:?}");
        if let State::Ready(version) = &state {
            // "Installed apps" shows it. Only an installed Bex has an entry there.
            if let Err(error) = win_e::installed_version_is(&exe, &version.to_string()) {
                log::warn!("update: the entry in Installed apps: {error}");
            }
        }
        state
    }

    fn at(
        &self,
        exe: &Path,
        is_temporary: bool,
        server: &Server,
        ask_version: &dyn Fn(&Path) -> Option<String>,
        tell: &dyn Fn(State),
    ) -> State {
        if is_temporary {
            return State::TemporaryPlace;
        }
        tell(State::Asking);
        // Before the server is asked: from a place like Program Files nobody has to hear of this Bex.
        let place = match swap::Place::take(exe) {
            Ok(place) => place,
            Err(error) => return failed("the folder of bex.exe", &error),
        };
        let text = match server.text(offer::FILE) {
            Ok(text) => text,
            Err(problem) => {
                log::info!("update: {}: {problem}", offer::FILE);
                return State::NoServer;
            }
        };
        let offer = match offer::read(&text, self.source.key(), ARCHITECTURE) {
            Ok(offer) => offer,
            Err(Refusal(why)) => {
                log::warn!("update: {} is refused: {why}", offer::FILE);
                return State::NotSigned;
            }
        };
        if offer.version <= self.newer_than {
            return State::Newest;
        }
        let version = offer.version;
        let Some(new) = offer.exe else {
            return State::NotForThisPc(version);
        };
        if self.skip == Some(new.sha256.as_str()) {
            log::info!("update: Bex {version} didn't start here before");
            return State::DoesNotStart {
                version,
                sha256: new.sha256,
            };
        }
        // Another Bex that runs from the same file was quicker.
        if place.holds(&new) {
            return State::Ready(version);
        }
        // Or the person has put a newer one there. `newer_than` only knows this process, which can be days old by now, and an
        // old file on the server, whoever put it there, must not bring an older `bex.exe` back.
        if let Some(there) = place.version().filter(|there| *there >= version) {
            return State::Ready(there);
        }
        tell(State::Fetching(version));
        let mut file = match place.new_file() {
            Ok(file) => file,
            Err(error) => return failed("the file for the new version", &error),
        };
        // A full disk is noticed here and not after most of it was fetched, and nobody else can take the room meanwhile.
        if let Err(error) = file.set_len(new.size) {
            return failed("room for the new version", &error);
        }
        match server.exe(&new, &mut file) {
            Ok(()) => {}
            Err(Problem::Wrong(why)) => {
                log::warn!("update: {} is thrown away: {why}", new.file);
                return State::Damaged(version);
            }
            Err(Problem::Local(error)) => return failed("writing the new version", &error),
            Err(problem) => {
                log::info!("update: {}: {problem}", new.file);
                return State::NoServer;
            }
        }
        // Before anything else touches it: a file that is open for writing can't be started.
        if let Err(error) = file.sync_all() {
            return failed("writing the new version", &error);
        }
        drop(file);
        let says = ask_version(place.new_path());
        if says.as_deref() != Some(version.to_string().as_str()) {
            log::warn!("update: Bex {version} was asked for its version and said {says:?}");
            return State::DoesNotStart {
                version,
                sha256: new.sha256,
            };
        }
        match place.swap() {
            Ok(()) => State::Ready(version),
            Err(error) => failed("changing bex.exe", &error),
        }
    }
}

fn failed(what: &str, error: &std::io::Error) -> State {
    use std::io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem};
    log::info!("update: {what}: {error}");
    match error.kind() {
        PermissionDenied | ReadOnlyFilesystem => State::LockedPlace,
        _ => State::Failed,
    }
}

/// What the file on the server calls the processor that this `bex.exe` was built for. An x64 Bex on an ARM PC stays one.
const ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};
