//! Requests: signed, sent, tried again when that can help, and their answers read.

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use bex_core::worker::Worker;
use bex_platform::{Secret, Secrets};
use bex_settings::{Addressing, Connection, SignIn, Trust};
use md5::{Digest, Md5};
use parking_lot::Mutex;
use ureq::{
    Agent, Body,
    http::{Response, header::HeaderMap},
    tls::Certificate,
    unversioned::transport::{ConnectProxyConnector, Connector},
};

use crate::{
    address::Server,
    aws_files::Surroundings,
    certificate::ServerCertificate,
    decide::{ComesBack, Keeper},
    evidence::Evidence,
    keys::Keys,
    parts::Pending,
    problem::{Fault, Problem, Result},
    proxy,
    sign::{self, Credentials, Scope, ToSign},
    time,
    tls::{Accepted, Judge, Links, Secure, Vouched},
    transit::Sending,
    wire::{self, Dial, Later, Limits, Stop},
    xml::{self, OpenUpload, Page},
};

/// The most of an answer that is kept in memory. A page of 1,000 objects is below 1 MB.
const LARGEST_ANSWER: u64 = 64 << 20;

/// Bodies from this size on wait for the server's permission. A server that refuses closes the connection, and what
/// it said is lost if we were still sending.
const ASK_FIRST: usize = 1 << 20;

/// Servers refuse requests that are further off than this.
const CLOCK_TOLERANCE: i64 = 15 * 60;

/// "S3 is busy. Still trying…" goes on for this long.
const BUSY_PATIENCE: Duration = Duration::from_secs(5 * 60);
/// The same for somebody who waits for the result of a test.
const BUSY_PATIENCE_OF_A_TEST: Duration = Duration::from_secs(4);

/// How patient a request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    /// Somebody is looking at an empty pane.
    Browse,
    /// Somebody is looking at a dialog, to learn whether the server answers. That it is busy is an answer.
    Test,
    /// Part of a long transfer, which should survive a short loss of the network.
    Transfer,
    /// The beginning of a transfer, or all of a small one. Nothing is lost when it fails, and whoever asked for it tries
    /// again as a whole: both of them being patient would add up to minutes in which nobody hears of it.
    Start,
    /// Tidies up behind the scenes, or can wait a little.
    Settle,
    /// Somebody has cancelled and waits. If it doesn't work now, it is done later.
    Hurry,
    /// Begins an upload. Not sent again when no answer comes: each one that arrives makes an upload of its own, and
    /// the id of the first would never be known.
    Begin,
    /// A copy of a moderate size, by the server.
    Copy,
    /// The server works for minutes before it answers: copying large parts, putting parts together.
    Slow,
}

/// How one request behaves.
#[derive(Clone, Debug)]
pub(crate) struct Call {
    pub stop: Stop,
    pub pace: Pace,
    /// Is told how much of the request was sent.
    sending: Option<Arc<Sending>>,
}

impl Call {
    pub fn browse(stop: &Stop) -> Self {
        Self {
            stop: stop.clone(),
            pace: Pace::Browse,
            sending: None,
        }
    }

    /// The same, for a request with content that somebody watches.
    pub fn sending(self, sending: &Arc<Sending>) -> Self {
        Self {
            sending: Some(sending.clone()),
            ..self
        }
    }

    pub fn test(stop: &Stop) -> Self {
        Self {
            pace: Pace::Test,
            ..Self::browse(stop)
        }
    }

    pub fn transfer(stop: &Stop) -> Self {
        Self {
            pace: Pace::Transfer,
            ..Self::browse(stop)
        }
    }

    pub fn start(stop: &Stop) -> Self {
        Self {
            pace: Pace::Start,
            ..Self::browse(stop)
        }
    }

    pub fn slow(stop: &Stop) -> Self {
        Self {
            pace: Pace::Slow,
            ..Self::browse(stop)
        }
    }

    pub fn settle(stop: &Stop) -> Self {
        Self {
            pace: Pace::Settle,
            ..Self::browse(stop)
        }
    }

    /// One that nobody can stop. See [`wire::see_through`].
    fn unstoppable(pace: Pace) -> Self {
        Self {
            stop: Stop::default(),
            pace,
            sending: None,
        }
    }

    pub fn hurry() -> Self {
        Self::unstoppable(Pace::Hurry)
    }

    pub fn limits(&self) -> Limits {
        let (connect, silence) = match self.pace {
            Pace::Browse | Pace::Test => (5, 10),
            Pace::Transfer => (10, 30),
            Pace::Start => (5, 30),
            Pace::Settle => (5, 15),
            Pace::Hurry => (2, 3),
            Pace::Begin => (10, 60),
            Pace::Copy => (5, 60),
            Pace::Slow => (10, 15 * 60),
        };
        Limits {
            stop: self.stop.clone(),
            connect: Duration::from_secs(connect),
            silence: Duration::from_secs(silence),
            sending: self.sending.clone(),
        }
    }

    /// How long to wait before trying again after `tries` failures of this kind, or `None` to give up.
    fn pause(&self, problem: Problem, tries: u32, busy: Duration) -> Option<Duration> {
        let mut left = Duration::MAX;
        let (most, base) = match (problem, self.pace) {
            (Problem::Disconnected, Pace::Hurry) => (1, 50), // it may have been an old connection
            (_, Pace::Hurry) => (0, 0),
            (Problem::Busy, pace) => {
                let patience = match pace {
                    Pace::Settle => BUSY_PATIENCE / 10,
                    Pace::Test => BUSY_PATIENCE_OF_A_TEST,
                    _ => BUSY_PATIENCE,
                };
                left = patience.saturating_sub(busy);
                (if left.is_zero() { 0 } else { u32::MAX }, 400)
            }
            (Problem::Disconnected | Problem::ServerError, Pace::Transfer | Pace::Slow) => (6, 200),
            (Problem::Disconnected | Problem::ServerError, _) => (4, 100),
            // Waiting for nothing has taken long enough already.
            (Problem::NoAnswer, Pace::Transfer) => (3, 200),
            (Problem::NoAnswer, Pace::Settle) => (1, 200),
            // The network can be gone for a moment. Somebody who looks at the pane wants to know at once.
            (
                Problem::ConnectionRefused | Problem::CantConnect | Problem::HostUnknown,
                Pace::Transfer | Pace::Slow,
                // About a minute and a half. What has arrived of all the parts is worth that, and `Lost` tells.
            ) => (13, 500),
            (
                Problem::ConnectionRefused | Problem::CantConnect | Problem::HostUnknown,
                Pace::Start | Pace::Begin,
            ) => (1, 400),
            (
                Problem::ConnectionRefused | Problem::CantConnect | Problem::HostUnknown,
                Pace::Settle,
            ) => (2, 500),
            _ => (0, 0),
        };
        (tries < most).then(|| {
            let longest = Duration::from_millis(base << tries.min(5)).min(Duration::from_secs(10));
            // Half of it is chance, so that many requests that failed together don't come back together.
            let chance = RandomState::new().hash_one(tries) as u32;
            let pause =
                longest / 2 + longest.mul_f64(f64::from(chance) / f64::from(u32::MAX) / 2.0);
            // The last try is when the patience ends. A whole pause more would double the time of a test.
            pause.min(left)
        })
    }
}

/// Counts the requests of transfers that have found nobody to talk to and try again. It is over when this is dropped.
struct Lost<'a>(&'a AtomicUsize);

impl<'a> Lost<'a> {
    /// `None` if that isn't what happened, or if nobody watches such a request. `tries` is how often it was before: a
    /// connection that was kept open can have been closed by the server long ago, which means nothing.
    fn begin(count: &'a AtomicUsize, pace: Pace, problem: Problem, tries: u32) -> Option<Self> {
        let is_watched = matches!(
            pace,
            Pace::Transfer | Pace::Start | Pace::Begin | Pace::Copy | Pace::Slow
        );
        let is_lost = match problem {
            Problem::HostUnknown
            | Problem::ConnectionRefused
            | Problem::CantConnect
            | Problem::Proxy
            | Problem::NoAnswer => true,
            Problem::Disconnected => tries > 0,
            _ => false,
        };
        (is_watched && is_lost).then(|| {
            count.fetch_add(1, Relaxed);
            Self(count)
        })
    }
}

impl Drop for Lost<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

/// One request, before it is signed.
pub(crate) struct Request<'a> {
    method: &'static str,
    bucket: Option<&'a str>,
    key: &'a str,
    query: Vec<(&'a str, &'a str)>,
    headers: Vec<(Cow<'static, str>, String)>,
    body: &'a [u8],
}

impl<'a> Request<'a> {
    fn new(method: &'static str, bucket: Option<&'a str>, key: &'a str) -> Self {
        Self {
            method,
            bucket,
            key,
            query: Vec::new(),
            headers: Vec::new(),
            body: &[],
        }
    }

    fn query(mut self, name: &'a str, value: &'a str) -> Self {
        self.query.push((name, value));
        self
    }

    fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    fn making(mut self, making: &Making) -> Self {
        let own = making.metadata.iter().cloned();
        self.headers
            .extend(own.map(|(name, value)| (name.into(), value)));
        if !making.storage_class.is_empty() {
            self = self.header("x-amz-storage-class", &*making.storage_class);
        }
        if !making.tags.is_empty() {
            self = self.header("x-amz-tagging", &*making.tags);
        }
        self
    }

    /// The hash lets the server notice damage, and buckets with object lock insist on it.
    fn body(mut self, body: &'a [u8]) -> Self {
        self.body = body;
        self.header("content-md5", BASE64_STANDARD.encode(Md5::digest(body)))
    }
}

/// An answer whose body hasn't been read yet.
pub(crate) struct Answer {
    headers: HeaderMap,
    pub status: u16,
    body: Body,
    limits: Limits,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    fn number(&self, name: &str) -> Option<u64> {
        self.header(name)?.parse().ok()
    }

    /// The rest as text. An error can hide behind status 200: copying and completing an upload start to answer before
    /// they know how it ends.
    fn text(self) -> Result<String> {
        let Self { body, limits, .. } = self;
        let text = read_text(body, &limits)?;
        if text.contains("<Error>") && !text.contains("<DeleteResult") {
            return Err(from_xml(200, &text, 0, None));
        }
        Ok(text)
    }

    /// Reads the answer with a function of [`xml`].
    fn parse<T>(self, read: impl FnOnce(&str) -> Result<T, String>) -> Result<T> {
        read(&self.text()?).map_err(|why| Fault::new(Problem::NotS3, why))
    }

    /// The body, to be read as it comes.
    pub fn stream(self) -> Stream {
        Stream {
            body: self.body.into_reader(),
            limits: self.limits,
        }
    }
}

fn read_text(body: Body, limits: &Limits) -> Result<String> {
    let mut bytes = Vec::new();
    let mut body = body.into_reader().take(LARGEST_ANSWER);
    limits
        .apply(|| body.read_to_end(&mut bytes))
        .map_err(|e| wire::fault(e.into()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The content of an object.
pub(crate) struct Stream {
    body: ureq::BodyReader<'static>,
    limits: Limits,
}

impl Stream {
    /// `stop` counts from here on, not the one of the request.
    pub fn read(&mut self, buffer: &mut [u8], stop: &Stop) -> Result<usize> {
        let limits = Limits {
            stop: stop.clone(),
            sending: None,
            ..self.limits
        };
        limits
            .apply(|| self.body.read(buffer))
            .map_err(|e| wire::fault(e.into()))
    }
}

/// What the headers say about an object.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Head {
    pub size: u64,
    pub modified: String,
    pub etag: String,
    pub storage_class: String,
    /// The status of getting it out of the archive, in S3's words.
    pub restore: String,
    pub tags: u64,
    /// `content-type` and its like, and what people attached. To copy an object in parts, they have to be sent again.
    pub metadata: Vec<(String, String)>,
}

/// Headers that belong to the object and not to the answer.
const KEPT: &[&str] = &[
    "content-type",
    "content-encoding",
    "content-disposition",
    "content-language",
    "cache-control",
    "expires",
    "x-amz-website-redirect-location",
];

impl Head {
    fn from(answer: &Answer) -> Self {
        let text = |name: &str| answer.header(name).unwrap_or_default().to_owned();
        let kept = |name: &str| KEPT.contains(&name) || name.starts_with("x-amz-meta-");
        let metadata = answer
            .headers
            .iter()
            .filter(|(name, _)| kept(name.as_str()))
            // Not `to_str`, which takes only ASCII: some servers send names in Hebrew as they are.
            .filter_map(|(name, value)| {
                let value = std::str::from_utf8(value.as_bytes()).ok()?;
                Some((name.to_string(), value.to_owned()))
            })
            .collect();
        Self {
            size: answer.number("content-length").unwrap_or(0),
            modified: text("last-modified"),
            etag: text("etag"),
            storage_class: text("x-amz-storage-class"),
            restore: text("x-amz-restore"),
            tags: answer.number("x-amz-tagging-count").unwrap_or(0),
            metadata,
        }
    }
}

/// What an upload is told before the first byte.
#[derive(Clone, Debug, Default)]
pub(crate) struct Making {
    pub metadata: Vec<(String, String)>,
    pub storage_class: String,
    pub tags: String,
}

/// Speaks to one server with the keys of one connection. Shared by all threads that use the connection.
pub(crate) struct Client {
    connection: Connection,
    around: Surroundings,
    keys: Keys,
    ready: Mutex<Option<Arc<Ready>>>,
    /// Where each bucket turned out to be.
    regions: Mutex<HashMap<String, String>>,
    busy: Busy,
    /// See [`Lost`].
    lost: AtomicUsize,
    secrets: Arc<dyn Secrets>,
    /// Aborts uploads, and tries again when the server can't be reached.
    cleaner: Worker,
    pending: Arc<Pending>,
    /// The last certificate that was refused, for the person to look at.
    refused: Mutex<Option<Arc<ServerCertificate>>>,
    /// The last connection that could not be encrypted for another reason.
    unencrypted: Mutex<Option<Arc<Evidence>>>,
    vouched: Option<Vouched>,
    /// Decides about certificates that Windows refuses. Without one, only the person does.
    keeper: Option<Arc<Keeper>>,
    accepted: Accepted,
    links: Links,
    /// Pretends that the PC's clock is wrong by so many seconds. For tests.
    clock_error: i64,
}

/// What it takes to send requests. Needs the disk to put together: certificates, AWS files, proxy settings.
struct Ready {
    agent: Agent,
    server: Server,
    region: String,
    in_host: bool,
    through_proxy: bool,
    /// The proxy that this location is set to use.
    proxy: Option<ureq::Proxy>,
}

/// Tells somebody about a server that has been busy for long.
pub(crate) struct Teller {
    /// How long is long.
    pub after: Duration,
    pub tell: Box<dyn Fn(bool) + Send + Sync>,
}

/// Which requests the server has asked to come back later, and since when.
#[derive(Default)]
struct Busy {
    state: Mutex<BusyState>,
}

#[derive(Default)]
struct BusyState {
    /// The start of each such request.
    waiting: Vec<Instant>,
    teller: Option<Arc<Teller>>,
    told: bool,
}

/// One such request. It is over when this is dropped, however it ended.
struct Waiting<'a> {
    busy: &'a Busy,
    start: Instant,
}

impl Busy {
    fn begin(&self, start: Instant) -> Waiting<'_> {
        self.state.lock().waiting.push(start);
        Waiting { busy: self, start }
    }

    fn since(&self) -> Option<Instant> {
        self.state.lock().waiting.iter().min().copied()
    }

    /// Waits before the next try, and says on the way that it has been long, when it has.
    fn sleep(&self, pause: Duration, stop: &Stop) -> Result<()> {
        let end = Instant::now() + pause;
        let after = self.state.lock().teller.as_ref().map(|t| t.after);
        if let (Some(after), Some(since)) = (after, self.since())
            && since + after <= end
        {
            stop.sleep((since + after).saturating_duration_since(Instant::now()))?;
            self.tell();
        }
        stop.sleep(end.saturating_duration_since(Instant::now()))
    }

    fn tell(&self) {
        let mut state = self.state.lock();
        if let Some(teller) = state.teller.clone()
            && !state.told
        {
            state.told = true;
            // Under the lock, so that nobody hears of the end before the beginning.
            (teller.tell)(true);
        }
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut state = self.busy.state.lock();
        if let Some(at) = state.waiting.iter().position(|s| *s == self.start) {
            state.waiting.swap_remove(at);
        }
        if state.waiting.is_empty()
            && std::mem::take(&mut state.told)
            && let Some(teller) = &state.teller
        {
            (teller.tell)(false);
        }
    }
}

impl Client {
    /// Quick: nothing is read or asked before the first request.
    #[expect(
        clippy::too_many_arguments,
        reason = "each is another thing to know, and one place calls it"
    )]
    pub fn new(
        connection: Connection,
        typed: Option<Secret>,
        secrets: Arc<dyn Secrets>,
        around: Surroundings,
        pending: Arc<Pending>,
        (accepted, links, vouched): (Accepted, Links, Option<Vouched>),
        keeper: Option<Arc<Keeper>>,
        clock_error: i64,
    ) -> Self {
        let name = crate::secret_name(&connection.id);
        let sign_in = connection.sign_in.clone();
        Self {
            keys: Keys::new(sign_in, name, typed, secrets.clone(), around.clone()),
            connection,
            around,
            ready: Mutex::default(),
            regions: Mutex::default(),
            busy: Busy::default(),
            lost: AtomicUsize::new(0),
            secrets,
            cleaner: Worker::new("bex-s3-cleanup"),
            pending,
            refused: Mutex::default(),
            unencrypted: Mutex::default(),
            vouched,
            keeper,
            accepted,
            links,
            clock_error,
        }
    }

    /// Who decides about certificates that Windows refuses.
    pub fn keeper(&self) -> Option<&Keeper> {
        self.keeper.as_deref()
    }

    /// The last certificate that was refused.
    pub fn refused_certificate(&self) -> Option<Arc<ServerCertificate>> {
        self.refused.lock().clone()
    }

    /// The last connection that could not be encrypted, for another reason than its certificate.
    pub fn unencrypted(&self) -> Option<Arc<Evidence>> {
        self.unencrypted.lock().clone()
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn cleaner(&self) -> &Worker {
        &self.cleaner
    }

    /// What is still being tidied up, for all connections together.
    pub fn pending(&self) -> &Arc<Pending> {
        &self.pending
    }

    /// Whether the server is known to refuse a request whose condition isn't met. Older ones ignore conditions and
    /// overwrite without a word.
    pub fn checks_conditions(&self) -> bool {
        self.ready(&Stop::default())
            .is_ok_and(|ready| ready.server == Server::Amazon)
    }

    /// How long the server has been telling us to slow down. `None` if it isn't.
    pub fn busy_for(&self) -> Option<Duration> {
        self.busy.since().map(|since| since.elapsed())
    }

    /// Whether part of a transfer can't reach the server at the moment and is trying again.
    pub fn is_out_of_reach(&self) -> bool {
        self.lost.load(Relaxed) > 0
    }

    /// Who is told that the server has been busy for long, and when that is over.
    pub fn tell_when_busy(&self, teller: Arc<Teller>) {
        self.busy.state.lock().teller = Some(teller);
    }

    /// The region requests for a bucket are signed for.
    pub fn region(&self, bucket: &str, stop: &Stop) -> Result<String> {
        let known = self.regions.lock().get(bucket).cloned();
        Ok(match known {
            Some(region) => region,
            None => self.ready(stop)?.region.clone(),
        })
    }

    fn ready(&self, stop: &Stop) -> Result<Arc<Ready>> {
        let mut ready = stop.lock(&self.ready)?; // finding the proxy can take some seconds
        if let Some(ready) = &*ready {
            return Ok(ready.clone());
        }
        let made = Arc::new(self.prepare()?);
        *ready = Some(made.clone());
        Ok(made)
    }

    fn prepare(&self) -> Result<Ready> {
        let c = &self.connection;
        let wrong = |why: String| Fault::new(Problem::Settings, why);
        // What the connection leaves open is up to the profile or the environment, as with Amazon's own programs.
        let profiles = match &c.sign_in {
            SignIn::Profile(_) => self
                .around
                .profiles()
                .map_err(|why| Fault::new(Problem::NoSignIn, why))?,
            _ => Default::default(),
        };
        let from_profile = |key: &str| match &c.sign_in {
            SignIn::Profile(name) => profiles.get(name, key).map(str::to_owned),
            _ => None,
        };
        let variable = |name: &str| {
            (c.sign_in == SignIn::Environment)
                .then(|| self.around.variable(name))
                .flatten()
        };
        let own = c.endpoint.clone().filter(|e| !e.trim().is_empty());
        let endpoint = own
            .or_else(|| match &c.sign_in {
                SignIn::Profile(name) => profiles.endpoint(name).map(str::to_owned),
                _ => None,
            })
            .or_else(|| variable("AWS_ENDPOINT_URL_S3"))
            .or_else(|| variable("AWS_ENDPOINT_URL"));
        let server = Server::parse(endpoint.as_deref()).map_err(wrong)?;
        let is_amazon = server == Server::Amazon;
        let region = Some(c.region.trim().to_owned())
            .filter(|region| !region.is_empty())
            .or_else(|| from_profile("region"))
            .or_else(|| variable("AWS_REGION"))
            .or_else(|| variable("AWS_DEFAULT_REGION"))
            .unwrap_or_else(|| "us-east-1".into());
        let in_host = match c.addressing {
            Addressing::Path => false,
            Addressing::VirtualHost => true,
            Addressing::Automatic => match from_profile("s3.addressing_style").as_deref() {
                Some("path") => false,
                Some("virtual") => true,
                _ => is_amazon,
            },
        };

        let certificates = match &c.trust {
            Trust::File(path) => Some(path.clone()),
            Trust::System => from_profile("ca_bundle")
                .or_else(|| variable("AWS_CA_BUNDLE"))
                .map(Into::into),
        };
        let roots = match certificates {
            Some(path) => {
                let bytes = std::fs::read(&path)
                    .map_err(|e| Fault::new(Problem::NoCertificateFile, wire::plain(&e)))?;
                let all = read_certificates(&bytes);
                if all.is_empty() {
                    let path = path.display().to_string();
                    return Err(Fault::new(Problem::NotACertificate, path));
                }
                Some(all.iter().map(|one| one.der().to_vec()).collect())
            }
            None => None,
        };
        let judge = Judge::new(self.accepted.clone(), self.links.clone(), roots)
            .telling(self.vouched.clone())
            .kept_by(self.keeper.clone());

        let (example, _) = server.place(&region, None, "", false);
        let scheme = if server.is_https() { "https" } else { "http" };
        let setting = proxy::with_password(&c.proxy, || {
            let name = crate::proxy_secret_name(&c.id);
            self.secrets.get(&name).map_err(|e| {
                Fault::new(
                    Problem::Proxy,
                    format!("can't read the proxy's password: {e}"),
                )
            })
        })?;
        let proxy = proxy::choose(&setting, &format!("{scheme}://{example}/"), is_amazon)?;
        // What the person set for this location counts for its authority too. Otherwise that is asked directly, as the
        // server is. Windows' settings are not looked at: finding them can ask the network for a script.
        let set = proxy.clone().filter(|_| !is_amazon);
        let through_proxy = proxy.is_some();
        let config = Agent::config_builder()
            .proxy(proxy)
            .http_status_as_error(false)
            // The signature covers the host, so a request that is sent elsewhere is refused there.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .max_idle_connections_per_host(16)
            .timeout_await_100(Some(Duration::from_secs(1)))
            .user_agent("bex")
            .build();
        let connector =
            ().chain(ConnectProxyConnector::default())
                .chain(Dial)
                .chain(Secure(Arc::new(judge)));
        Ok(Ready {
            agent: Agent::with_parts(config, connector, Later),
            server,
            region,
            in_host,
            through_proxy,
            proxy: set,
        })
    }

    fn now(&self) -> i64 {
        time::now() + self.clock_error
    }

    /// Sends a request until it succeeds or there is no point in trying again, and reads the answer. Whatever goes
    /// wrong while reading counts too.
    fn run<T>(
        &self,
        call: &Call,
        request: &Request,
        read: impl Fn(Answer) -> Result<T>,
    ) -> Result<T> {
        let ready = self.ready(&call.stop)?;
        let bucket = request.bucket.unwrap_or("");
        let hash = if ready.server.is_https() {
            // The connection already protects the content. Hashing it takes longer than encrypting it.
            sign::UNSIGNED.to_owned()
        } else {
            sign::sha256_hex(request.body)
        };
        let mut failures: HashMap<std::mem::Discriminant<Problem>, u32> = HashMap::new();
        let (mut moved, mut renewed, mut unheard, mut mended) = (false, false, false, false);
        let mut _comes_back = None;
        let (mut busy, mut lost) = (None, None);
        let start = Instant::now();
        loop {
            call.stop.check()?;
            let keys = self.keys.get(&call.stop)?;
            let region = self.region(bucket, &call.stop)?;
            let attempt = Instant::now();
            let result = self
                .send(&ready, call, request, keys.as_deref(), &region, &hash)
                .and_then(&read);
            let took = attempt.elapsed().as_millis();
            let mut fault = match result {
                Ok(value) => {
                    log::debug!("{} {bucket}/{}: {took} ms", request.method, request.key);
                    if request.bucket.is_some() {
                        self.regions
                            .lock()
                            .entry(bucket.to_owned())
                            .or_insert(region);
                    }
                    return Ok(value);
                }
                Err(fault) => fault,
            };
            if let Some(sending) = &call.sending {
                sending.failed();
            }
            if fault.is_cancelled() {
                return Err(fault);
            }
            if let Some(certificate) = &fault.certificate {
                if !mended && let Some(keeper) = &self.keeper {
                    // Once, whatever comes of it. The next refusal stands.
                    mended = true;
                    if keeper.mend(certificate, ready.proxy.clone(), &call.stop) {
                        _comes_back = Some(ComesBack::after(certificate.clone()));
                        continue;
                    }
                    if call.stop.is_set() {
                        // Somebody went elsewhere before it was decided, so nobody has refused anything yet.
                        return Err(Problem::Cancelled.into());
                    }
                }
                *self.refused.lock() = Some(certificate.clone());
            }
            if let Some(evidence) = &fault.evidence {
                *self.unencrypted.lock() = Some(evidence.clone());
            }
            fault.unheard = unheard;
            // A gateway that says 502 or 504 has given up waiting. The server behind it may not have.
            unheard |= matches!(
                fault.problem,
                Problem::Disconnected | Problem::NoAnswer | Problem::ServerError
            );
            log::debug!(
                "{} {bucket}/{}: {:?} {} {} after {took} ms",
                request.method,
                request.key,
                fault.problem,
                fault.status,
                fault.code
            );
            if ready.through_proxy
                && matches!(
                    fault.problem,
                    Problem::HostUnknown | Problem::ConnectionRefused | Problem::CantConnect
                )
            {
                fault.problem = Problem::Proxy; // the only one we connect to ourselves
            }
            if let Some(right) = fault.region.clone().filter(|right| *right != region)
                && !moved
            {
                log::info!("the bucket {bucket} is in {right}, not in {region}");
                self.regions.lock().insert(bucket.to_owned(), right);
                moved = true;
                continue;
            }
            let about_keys = matches!(
                fault.problem,
                Problem::WrongKey | Problem::WrongSecret | Problem::SignInExpired
            );
            if about_keys && !renewed && self.keys.renew(keys.as_ref(), &call.stop) {
                renewed = true;
                continue;
            }
            if fault.problem == Problem::Busy {
                busy.get_or_insert_with(|| self.busy.begin(start));
            }
            let tries = failures
                .entry(std::mem::discriminant(&fault.problem))
                .or_default();
            let Some(pause) = call.pause(fault.problem, *tries, start.elapsed()) else {
                return Err(fault.in_the_end());
            };
            if lost.is_none() {
                lost = Lost::begin(&self.lost, call.pace, fault.problem, *tries);
            }
            *tries += 1;
            if fault.problem == Problem::Busy {
                self.busy.sleep(pause, &call.stop)?;
            } else {
                call.stop.sleep(pause)?;
            }
        }
    }

    fn send(
        &self,
        ready: &Ready,
        call: &Call,
        request: &Request,
        keys: Option<&Credentials>,
        region: &str,
        hash: &str,
    ) -> Result<Answer> {
        let (host, path) = ready
            .server
            .place(region, request.bucket, request.key, ready.in_host);
        let query = sign::canonical_query(&request.query);
        let scheme = if ready.server.is_https() {
            "https"
        } else {
            "http"
        };
        let separator = if query.is_empty() { "" } else { "?" };
        let url = format!("{scheme}://{host}{path}{separator}{query}");
        let mut builder = ureq::http::Request::builder()
            .method(request.method)
            .uri(url);
        if matches!(request.method, "PUT" | "POST") {
            // ureq leaves it out when it is 0, which some servers take for a mistake.
            builder = builder.header("content-length", request.body.len());
            if request.body.len() >= ASK_FIRST {
                builder = builder.header("expect", "100-continue");
            }
        }
        for (name, value) in &request.headers {
            // As bytes: a text would have to be ASCII, and metadata isn't always.
            builder = builder.header(&**name, value.as_bytes());
        }
        if let Some(keys) = keys {
            let date = time::amz_date(self.now());
            let mut signed: Vec<(String, String)> = request
                .headers
                .iter()
                .filter(|(name, _)| name.starts_with("x-amz-") || name.starts_with("content-"))
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect();
            let mut own = vec![("x-amz-content-sha256", hash), ("x-amz-date", &date)];
            if let Some(token) = &keys.session_token {
                own.push(("x-amz-security-token", token));
            }
            for (name, value) in own {
                builder = builder.header(name, value);
                signed.push((name.into(), value.into()));
            }
            signed.push(("host".into(), host));
            signed.sort();
            let what = ToSign {
                method: request.method,
                path: &path,
                query: &query,
                headers: &signed,
                payload_hash: hash,
            };
            let scope = Scope {
                region,
                date: &date,
            };
            builder = builder.header("authorization", sign::authorization(keys, &scope, &what));
        }
        let wrong = |e: ureq::http::Error| Fault::new(Problem::Settings, e.to_string());
        let limits = call.limits();
        let response = if request.body.is_empty() {
            let message = builder.body(()).map_err(wrong)?;
            limits.apply(|| ready.agent.run(message))
        } else {
            let message = builder.body(request.body).map_err(wrong)?;
            limits.apply(|| ready.agent.run(message))
        };
        let response = response.map_err(wire::fault)?;
        self.receive(response, limits, keys.is_some())
    }

    /// Tells answers from refusals.
    fn receive(&self, response: Response<Body>, limits: Limits, signed: bool) -> Result<Answer> {
        let (parts, body) = response.into_parts();
        let status = parts.status.as_u16();
        let answer = Answer {
            headers: parts.headers,
            status,
            body,
            limits,
        };
        if parts.status.is_success() {
            return Ok(answer);
        }
        let server_time = answer.header("date").and_then(time::from_http);
        let skew = server_time.map_or(0, |theirs| self.now() - theirs);
        let region = answer.header("x-amz-bucket-region").map(str::to_owned);
        let elsewhere = answer.header("location").map(str::to_owned);
        let Answer { body, limits, .. } = answer;
        // The status says enough if this fails.
        let text = read_text(body, &limits).unwrap_or_default();
        limits.stop.check()?;
        let mut fault = from_xml(status, &text, skew, region);
        // Without a signature nobody looks at our clock.
        if signed && fault.problem == Problem::NoAccess && skew.abs() > CLOCK_TOLERANCE {
            fault.problem = Problem::ClockWrong { seconds: skew };
        }
        if fault.problem == Problem::WrongRegion && fault.message.is_empty() {
            fault.message = elsewhere.map_or_else(String::new, |to| format!("moved to {to}"));
        }
        Err(fault)
    }

    // What follows is one function per request of the S3 API.

    pub fn list_buckets(&self, call: &Call) -> Result<Vec<(String, String)>> {
        let request = Request::new("GET", None, "");
        self.run(call, &request, |answer| answer.parse(xml::parse_buckets))
            .map_err(|fault| match fault.problem {
                // Amazon sends people without a sign-in to a page about S3.
                Problem::WrongRegion => Fault {
                    problem: Problem::NoAccess,
                    ..fault
                },
                _ => fault,
            })
    }

    pub fn create_bucket(&self, call: &Call, bucket: &str) -> Result<()> {
        let ready = self.ready(&call.stop)?;
        let body = if ready.server == Server::Amazon && ready.region != "us-east-1" {
            format!(
                "<CreateBucketConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
                 <LocationConstraint>{}</LocationConstraint></CreateBucketConfiguration>",
                xml::escape(&ready.region)
            )
        } else {
            String::new()
        };
        let mut request = Request::new("PUT", Some(bucket), "");
        if !body.is_empty() {
            request = request.body(body.as_bytes());
        }
        self.run(call, &request, |answer| answer.text().map(drop))
    }

    pub fn delete_bucket(&self, call: &Call, bucket: &str) -> Result<()> {
        let request = Request::new("DELETE", Some(bucket), "");
        self.run(call, &request, |answer| answer.text().map(drop))
    }

    /// Whether the bucket keeps old versions of objects. `None` if we may not know.
    pub fn is_versioned(&self, call: &Call, bucket: &str) -> Result<Option<bool>> {
        let request = Request::new("GET", Some(bucket), "").query("versioning", "");
        match self.run(call, &request, |a| a.parse(|xml| xml::find(xml, "Status"))) {
            Ok(status) => Ok(Some(status.as_deref() == Some("Enabled"))),
            Err(fault) if matches!(fault.problem, Problem::NoAccess | Problem::Unsupported) => {
                Ok(None)
            }
            Err(fault) => Err(fault),
        }
    }

    /// One page of up to `most` results, 1,000 at best. `after` is the `next` of the page before.
    pub fn list(
        &self,
        call: &Call,
        bucket: &str,
        prefix: &str,
        folders: bool,
        most: usize,
        after: Option<&str>,
    ) -> Result<Page> {
        let most = most.min(1000).to_string();
        let mut request = Request::new("GET", Some(bucket), "")
            .query("list-type", "2")
            .query("prefix", prefix)
            .query("encoding-type", "url")
            .query("max-keys", &most);
        if folders {
            request = request.query("delimiter", "/");
        }
        if let Some(after) = after {
            request = request.query("continuation-token", after);
        }
        let page = self.run(call, &request, |answer| answer.parse(xml::parse_page))?;
        if after.is_some() && page.next.as_deref() == after {
            // It would go on for ever.
            return Err(Fault::new(Problem::NotS3, "the same page comes again"));
        }
        Ok(page)
    }

    pub fn head_bucket(&self, call: &Call, bucket: &str) -> Result<()> {
        self.run(call, &Request::new("HEAD", Some(bucket), ""), |_| Ok(()))
    }

    /// Everything about an object. A refusal says why, which takes a second request: an answer to `HEAD` has no body, so
    /// it can't. A listing can, and finds new keys and the right region on the way if that is what is missing.
    pub fn head(&self, call: &Call, bucket: &str, key: &str) -> Result<Head> {
        let head = || {
            self.run(call, &Request::new("HEAD", Some(bucket), key), |answer| {
                Ok(Head::from(&answer))
            })
        };
        match head() {
            Err(fault) if matches!(fault.status, 400 | 401 | 403) && fault.code.is_empty() => {
                self.list(call, bucket, key, false, 1, None)?;
                head()
            }
            result => result,
        }
    }

    /// The bytes from `start` up to `end`, or up to the end. `etag` makes it fail if the object was replaced. The
    /// answer has status 200 if the server doesn't know about ranges.
    pub fn get(
        &self,
        call: &Call,
        bucket: &str,
        key: &str,
        (start, end): (u64, Option<u64>),
        etag: Option<&str>,
    ) -> Result<Answer> {
        let mut request = Request::new("GET", Some(bucket), key);
        match end {
            Some(end) => {
                request = request.header("range", format!("bytes={start}-{}", end.max(1) - 1));
            }
            None if start > 0 => request = request.header("range", format!("bytes={start}-")),
            None => {}
        }
        if let Some(etag) = etag {
            request = request.header("if-match", etag);
        }
        self.run(call, &request, Ok)
    }

    /// Makes an object in one request. `only_new` refuses with [`Problem::AlreadyExists`] if the key is taken.
    pub fn put(
        &self,
        call: &Call,
        (bucket, key): (&str, &str),
        body: &[u8],
        making: &Making,
        only_new: bool,
    ) -> Result<()> {
        let put = |only_new: bool| {
            let mut request = Request::new("PUT", Some(bucket), key)
                .making(making)
                .body(body);
            if only_new {
                request = request.header("if-none-match", "*");
            }
            self.run(call, &request, |answer| answer.text().map(drop))
        };
        let mut result = put(only_new);
        if only_new && matches!(&result, Err(f) if f.problem == Problem::Unsupported) {
            result = put(false); // an older server
        }
        match result {
            Err(fault) if only_new && fault.problem == Problem::Changed => {
                let ours = sign::hex(&Md5::digest(body));
                if self.got_through(call, &fault, (bucket, key), Some(ours))? {
                    return Ok(());
                }
                Err(taken(fault))
            }
            result => result,
        }
    }

    /// Whether an earlier try of a refused request was carried out, although its answer never reached us. Then the
    /// object is there, and it is ours: its ETag says so. An object of somebody else can be of the same size, so nothing
    /// less will do.
    fn got_through(
        &self,
        call: &Call,
        fault: &Fault,
        (bucket, key): (&str, &str),
        ours: Option<String>,
    ) -> Result<bool> {
        let Some(ours) = ours.filter(|_| fault.unheard) else {
            return Ok(false);
        };
        match self.head(&Call::browse(&call.stop), bucket, key) {
            Ok(there) => Ok(bare(&there.etag) == ours),
            Err(fault) if fault.is_cancelled() => Err(fault),
            Err(_) => Ok(false),
        }
    }

    pub fn delete(&self, call: &Call, bucket: &str, key: &str) -> Result<()> {
        let request = Request::new("DELETE", Some(bucket), key);
        self.run(call, &request, |answer| answer.text().map(drop))
    }

    /// Deletes a key that doesn't exist, to see whether it would be allowed. Where conditions are known, it can't even
    /// leave a mark in the bucket's history.
    pub fn try_delete(&self, call: &Call, bucket: &str, key: &str) -> Result<()> {
        let request = Request::new("DELETE", Some(bucket), key).header("if-match", "\"bex-test\"");
        self.run(call, &request, |answer| answer.text().map(drop))
    }

    /// Up to 1,000 keys. Returns those that are still there: key and why.
    pub fn delete_many(
        &self,
        call: &Call,
        bucket: &str,
        keys: &[&String],
    ) -> Result<Vec<(String, Fault)>> {
        let body = xml::delete_request(keys);
        let request = Request::new("POST", Some(bucket), "")
            .query("delete", "")
            .body(body.as_bytes());
        let failed = self.run(call, &request, |answer| {
            answer.parse(xml::parse_delete_errors)
        })?;
        Ok(failed
            .into_iter()
            .map(|[key, code, message]| (key, Fault::from_server(0, code, message, 0)))
            .collect())
    }

    /// Copies an object of up to 5 GB within the server. Everything that belongs to it comes along. `only_new` refuses
    /// with [`Problem::AlreadyExists`] if the key is taken, where the server can do that. Can't be stopped.
    pub fn copy(
        &self,
        from: (&str, &str),
        to: (&str, &str),
        source_head: &Head,
        only_new: bool,
    ) -> Result<()> {
        let call = Call::unstoppable(Pace::Copy);
        let copy = |only_new: bool| {
            let mut request =
                Request::new("PUT", Some(to.0), to.1).header("x-amz-copy-source", source(from));
            if !source_head.storage_class.is_empty() {
                // The only thing that doesn't come along by itself.
                request = request.header("x-amz-storage-class", &*source_head.storage_class);
            }
            if only_new {
                request = request.header("if-none-match", "*");
            }
            self.run(&call, &request, |answer| answer.text().map(drop))
        };
        let mut result = copy(only_new);
        if only_new && matches!(&result, Err(f) if f.problem == Problem::Unsupported) {
            result = copy(false); // most servers, and Amazon for some years
        }
        match result {
            Err(fault) if only_new && fault.problem == Problem::Changed => {
                let ours = bare(&source_head.etag).to_owned();
                if self.got_through(&call, &fault, to, Some(ours))? {
                    return Ok(());
                }
                Err(taken(fault))
            }
            result => result,
        }
    }

    /// The tags of an object, as a query string.
    pub fn tags(&self, call: &Call, bucket: &str, key: &str) -> Result<String> {
        let request = Request::new("GET", Some(bucket), key).query("tagging", "");
        self.run(call, &request, |answer| {
            answer.parse(|text| {
                let (mut tags, mut name) = (Vec::new(), String::new());
                xml::elements(text, |path, text| match path {
                    [.., "Tag", "Key"] => name = text,
                    [.., "Tag", "Value"] => tags.push((std::mem::take(&mut name), text)),
                    _ => {}
                })?;
                let tags: Vec<_> = tags.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                Ok(sign::canonical_query(&tags))
            })
        })
    }

    /// Starts an upload in parts and returns its id. Can't be stopped: the server might have made it, and we would not
    /// know its id to remove it. See [`Multipart`](crate::parts::Multipart).
    pub fn create_upload(&self, bucket: &str, key: &str, making: &Making) -> Result<String> {
        let request = Request::new("POST", Some(bucket), key)
            .query("uploads", "")
            .making(making);
        self.run(&Call::unstoppable(Pace::Begin), &request, |answer| {
            let id = answer.parse(|xml| xml::find(xml, "UploadId"))?;
            id.filter(|id| !id.is_empty())
                .ok_or_else(|| Fault::new(Problem::NotS3, "the upload has no id"))
        })
    }

    /// Returns the part's ETag.
    pub fn upload_part(
        &self,
        call: &Call,
        (bucket, key, id): (&str, &str, &str),
        number: u32,
        body: &[u8],
    ) -> Result<String> {
        let number = number.to_string();
        let request = Request::new("PUT", Some(bucket), key)
            .query("partNumber", &number)
            .query("uploadId", id)
            .body(body);
        self.run(call, &request, |answer| Ok(etag(&answer)))
    }

    /// A part that the server copies from another object. Returns its ETag.
    pub fn copy_part(
        &self,
        call: &Call,
        (bucket, key, id): (&str, &str, &str),
        number: u32,
        from: (&str, &str),
        (start, end): (u64, u64),
        source_etag: &str,
    ) -> Result<String> {
        let number = number.to_string();
        let mut request = Request::new("PUT", Some(bucket), key)
            .query("partNumber", &number)
            .query("uploadId", id)
            .header("x-amz-copy-source", source(from))
            .header(
                "x-amz-copy-source-range",
                format!("bytes={start}-{}", end - 1),
            );
        if !source_etag.is_empty() {
            request = request.header("x-amz-copy-source-if-match", source_etag);
        }
        self.run(call, &request, |answer| {
            answer
                .parse(|xml| xml::find(xml, "ETag"))
                .map(Option::unwrap_or_default)
        })
    }

    /// Puts the parts together. The object appears under its key only now. Can't be stopped either: the server goes on,
    /// whether we listen or not.
    ///
    /// When it fails, the parts are still there.
    pub fn complete_upload(
        &self,
        (bucket, key, id): (&str, &str, &str),
        etags: &[String],
        only_new: bool,
    ) -> Result<()> {
        let call = Call::unstoppable(Pace::Slow);
        let body = xml::complete_request(etags);
        let complete = |only_new: bool| {
            let mut request = Request::new("POST", Some(bucket), key)
                .query("uploadId", id)
                .body(body.as_bytes());
            if only_new {
                request = request.header("if-none-match", "*");
            }
            self.run(&call, &request, |answer| answer.text().map(drop))
        };
        let mut result = complete(only_new);
        if only_new && matches!(&result, Err(f) if f.problem == Problem::Unsupported) {
            result = complete(false); // an older server
        }
        let Err(fault) = result else { return Ok(()) };
        // There is no such upload, or the key is taken now. Both can be our own doing.
        let maybe_ours = matches!(fault.problem, Problem::NotFound | Problem::Changed);
        if maybe_ours && self.got_through(&call, &fault, (bucket, key), whole_etag(etags))? {
            return Ok(());
        }
        Err(match fault.problem {
            Problem::Changed => taken(fault),
            _ => fault,
        })
    }

    /// Throws away the parts of an upload. An upload that is gone counts as success.
    pub fn abort_upload(&self, call: &Call, (bucket, key, id): (&str, &str, &str)) -> Result<()> {
        let request = Request::new("DELETE", Some(bucket), key).query("uploadId", id);
        match self.run(call, &request, |answer| answer.text().map(drop)) {
            Err(fault) if fault.problem == Problem::NotFound => Ok(()),
            result => result,
        }
    }

    /// Whether the server still has anything of an upload.
    pub fn upload_exists(
        &self,
        call: &Call,
        (bucket, key, id): (&str, &str, &str),
    ) -> Result<bool> {
        let request = Request::new("GET", Some(bucket), key).query("uploadId", id);
        match self.run(call, &request, |answer| answer.text().map(drop)) {
            Ok(()) => Ok(true),
            Err(fault) if fault.problem == Problem::NotFound => Ok(false),
            Err(fault) => Err(fault),
        }
    }

    /// Uploads that were never finished or aborted, by whomever.
    pub fn list_uploads(&self, call: &Call, bucket: &str, prefix: &str) -> Result<Vec<OpenUpload>> {
        let (mut all, mut next) = (Vec::new(), None::<(String, String)>);
        loop {
            let mut request = Request::new("GET", Some(bucket), "")
                .query("uploads", "")
                .query("prefix", prefix)
                .query("encoding-type", "url");
            if let Some((key, id)) = &next {
                request = request
                    .query("key-marker", key)
                    .query("upload-id-marker", id);
            }
            let (uploads, more) =
                self.run(call, &request, |answer| answer.parse(xml::parse_uploads))?;
            all.extend(uploads);
            if more.is_none() || more == next {
                return Ok(all);
            }
            next = more;
        }
    }

    /// Asks for an archived object to be made readable for some days.
    pub fn restore(&self, call: &Call, bucket: &str, key: &str, days: u32) -> Result<()> {
        let body = format!(
            "<RestoreRequest xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Days>{days}</Days>\
             <GlacierJobParameters><Tier>Standard</Tier></GlacierJobParameters></RestoreRequest>"
        );
        let request = Request::new("POST", Some(bucket), key)
            .query("restore", "")
            .body(body.as_bytes());
        match self.run(call, &request, |answer| answer.text().map(drop)) {
            Err(fault) if fault.code == "RestoreAlreadyInProgress" => Ok(()),
            result => result,
        }
    }

    /// A link to an object that works without signing in, and when it ends.
    pub fn link(
        &self,
        call: &Call,
        bucket: &str,
        key: &str,
        time: Duration,
    ) -> Result<(String, i64)> {
        if !self.regions.lock().contains_key(bucket) {
            // Signed for the wrong region it wouldn't work, and nobody would tell us.
            self.head(call, bucket, key)?;
        }
        let ready = self.ready(&call.stop)?;
        let keys = self.keys.get(&call.stop)?;
        let keys = keys.ok_or_else(|| Fault::new(Problem::NoSignIn, "a link has to be signed"))?;
        let now = self.now();
        let mut seconds = time.as_secs().clamp(1, 7 * 86_400);
        if let Some(end) = keys.expires {
            // It ends with the keys, whatever it says.
            seconds = seconds.min(u64::try_from(end - now).unwrap_or(1).max(1));
        }
        let region = self.region(bucket, &call.stop)?;
        let (host, path) = ready
            .server
            .place(&region, Some(bucket), key, ready.in_host);
        let scope = Scope {
            region: &region,
            date: &time::amz_date(now),
        };
        let query = sign::presigned_query(&keys, &scope, "GET", &host, &path, seconds);
        let scheme = if ready.server.is_https() {
            "https"
        } else {
            "http"
        };
        Ok((
            format!("{scheme}://{host}{path}?{query}"),
            now + seconds as i64,
        ))
    }

    /// The proxy to ask an authority through, if this location has one of its own.
    pub fn proxy(&self, stop: &Stop) -> Result<Option<ureq::Proxy>> {
        Ok(self.ready(stop)?.proxy.clone())
    }

    /// Connects to a server, `https://minio.local:9000`, to hear whether its certificate is accepted now. What it says
    /// after that doesn't matter, and it isn't told who asks.
    pub fn look(&self, call: &Call, address: &str) -> Result<()> {
        let ready = self.ready(&call.stop)?;
        let get = || ready.agent.get(format!("{address}/")).call();
        call.limits().apply(get).map(drop).map_err(wire::fault)
    }

    /// Whether the server answers without encryption, although the endpoint says otherwise.
    pub fn speaks_plain_http(&self, call: &Call) -> bool {
        let Ok(ready) = self.ready(&call.stop) else {
            return false;
        };
        let (host, _) = ready.server.place(&ready.region, None, "", false);
        if !ready.server.is_https() || !host.contains(':') {
            return false; // on port 443 nobody does
        }
        let get = || ready.agent.get(format!("http://{host}/")).call();
        call.limits().apply(get).is_ok()
    }
}

fn etag(answer: &Answer) -> String {
    answer.header("etag").unwrap_or_default().to_owned()
}

/// An ETag without its quotes. Some servers leave them out in one place and not in another.
pub(crate) fn bare(etag: &str) -> &str {
    etag.trim().trim_matches('"')
}

/// The ETag of an object made of these parts: the MD5 of their MD5s, and how many there are. `None` if the server's tags
/// are something else, as they are for objects encrypted with a key of one's own.
fn whole_etag(parts: &[String]) -> Option<String> {
    let mut all = Md5::new();
    for part in parts {
        all.update(sign::unhex(bare(part)).filter(|md5| md5.len() == 16)?);
    }
    Some(format!("{}-{}", sign::hex(&all.finalize()), parts.len()))
}

/// The condition of a request wasn't met because something has the name.
fn taken(fault: Fault) -> Fault {
    Fault {
        problem: Problem::AlreadyExists,
        ..fault
    }
}

fn source((bucket, key): (&str, &str)) -> String {
    format!("/{}/{}", sign::encode_path(bucket), sign::encode_path(key))
}

/// A refusal. Whatever the body is, something can be said about it.
fn from_xml(status: u16, text: &str, skew: i64, region: Option<String>) -> Fault {
    let (mut code, mut message, mut in_body) = (String::new(), String::new(), None);
    let mut skew = skew;
    let parsed = xml::elements(text, |path, text| match path.last() {
        Some(&"Code") if code.is_empty() => code = text,
        Some(&"Message") if message.is_empty() => message = text,
        Some(&"Region") => in_body = Some(text),
        Some(&"ServerTime") if skew == 0 => {
            skew = time::from_iso(&text).map_or(0, |theirs| time::now() - theirs);
        }
        _ => {}
    });
    let is_foreign = !text.trim().is_empty() && (parsed.is_err() || code.is_empty());
    let mut fault = Fault::from_server(status, code, message, skew);
    fault.region = region.or(in_body).filter(|region| !region.is_empty());
    if status == 407 {
        fault.problem = Problem::Proxy;
    } else if is_foreign && status < 500 && status != 429 {
        // A web server that isn't S3 says "404" about anything. That doesn't mean that the object is gone.
        fault.problem = Problem::NotS3;
        fault.message = text.trim().chars().take(120).collect();
    }
    fault
}

/// All certificates of a file: text with one or more blocks, or a single one in binary. What the system can't read as
/// one is left out: it would fail later, with words about encryption.
fn read_certificates(bytes: &[u8]) -> Vec<Certificate<'static>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    let is_one = |c: &Certificate<'_>| native_tls::Certificate::from_der(c.der()).is_ok();
    let text = String::from_utf8_lossy(bytes);
    if !text.contains(BEGIN) {
        let one = Certificate::from_der(bytes).to_owned();
        return Some(one).filter(is_one).into_iter().collect();
    }
    text.split(BEGIN)
        .skip(1)
        .filter_map(|block| Certificate::from_pem(format!("{BEGIN}{block}").as_bytes()).ok())
        .filter(is_one)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_server_gets_no_more_time_than_our_patience() {
        let test = Call::test(&Stop::default());
        let pause = |busy| test.pause(Problem::Busy, 5, busy);
        let nearly = BUSY_PATIENCE_OF_A_TEST - Duration::from_millis(1);
        assert_eq!(pause(nearly), Some(Duration::from_millis(1)));
        assert_eq!(pause(BUSY_PATIENCE_OF_A_TEST), None);
        assert!(pause(Duration::ZERO) >= Some(Duration::from_secs(4)));
    }

    #[test]
    fn the_etag_of_parts() {
        // Two parts, "hello" and "world": md5(md5("hello") + md5("world")).
        let parts = [
            "\"5d41402abc4b2a76b9719d911017c592\"".to_owned(),
            "7D793037A0760186574B0282F2F435E7".to_owned(),
        ];
        assert_eq!(
            whole_etag(&parts).as_deref(),
            Some("065947336a2f2a95ba8899f3675c3be6-2")
        );
        for bad in [
            "",
            "abc",
            "zz41402abc4b2a76b9719d911017c592",
            "5d41402abc4b2a76b9719d911017c592-3",
        ] {
            assert_eq!(whole_etag(&[bad.to_owned()]), None, "{bad:?}");
        }
    }
}
