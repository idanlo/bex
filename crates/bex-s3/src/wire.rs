//! The socket under the HTTP client: connecting, waiting, and giving up when asked to.
//!
//! `ureq` waits inside the system and can't be interrupted there. A stalled server would hold a thread until a timeout,
//! long after the person closed the tab. So the sockets here never block: they wait in short steps and look at the
//! [`Cancel`] flags of the request in between. ureq doesn't pass such things down to the socket, so [`Limits::apply`]
//! leaves them where the socket finds them: with the thread.

use std::{
    cell::RefCell,
    fmt,
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        mpsc::{RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::job::Cancel;
use crossbeam_channel::{SendError, bounded};
use parking_lot::{Mutex, MutexGuard};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use ureq::{
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::{
            Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport,
        },
    },
};

use crate::{
    problem::{Fault, Problem},
    transit::Sending,
};

/// How long a wait goes on before it looks at the flags again. Costs a few wake-ups a second while a server is silent,
/// and nothing otherwise.
const STEP: Duration = Duration::from_millis(100);

/// A name can have several addresses, and the first may lead nowhere: `localhost` is tried as `::1` first, where the
/// server often doesn't listen, and Windows takes two seconds to say so. The next address gets its chance after this.
const NEXT_ADDRESS_AFTER: Duration = Duration::from_millis(250);

// Without this, Windows would open connections of its own to judge a certificate: see third_party/schannel/README.md.
#[cfg(windows)]
const _: () = assert!(schannel::VALIDATES_OFFLINE);

/// The flags that stop a request. Any of them does.
#[derive(Clone, Debug, Default)]
pub(crate) struct Stop {
    flags: Vec<Cancel>,
    /// When everything has to be over, however well it goes.
    end: Option<Instant>,
}

impl Stop {
    /// The flag being watched on this thread: see [`Cancel::watch`].
    pub fn here() -> Self {
        Self {
            flags: Cancel::current().into_iter().collect(),
            end: None,
        }
    }

    /// One more flag.
    pub fn and(&self, cancel: &Cancel) -> Self {
        let mut flags = self.flags.clone();
        flags.push(cancel.clone());
        Self {
            flags,
            end: self.end,
        }
    }

    /// Everything together may take so long from now on. No other limit is about that: a server that sends a byte every
    /// second is never silent. An earlier end stays.
    pub fn within(self, time: Duration) -> Self {
        let end = Instant::now() + time;
        Self {
            end: Some(self.end.map_or(end, |before| before.min(end))),
            ..self
        }
    }

    /// Whether somebody wants it to end.
    pub fn is_set(&self) -> bool {
        self.flags.iter().any(Cancel::is_cancelled)
    }

    pub fn check(&self) -> Result<(), Fault> {
        if self.is_set() {
            Err(Problem::Cancelled.into())
        } else if self.end.is_some_and(|end| Instant::now() >= end) {
            Err(Problem::TooSlow.into())
        } else {
            Ok(())
        }
    }

    /// Locks something that another thread may hold while it waits for a program or the network.
    pub fn lock<'a, T>(&self, mutex: &'a Mutex<T>) -> Result<MutexGuard<'a, T>, Fault> {
        loop {
            self.check()?;
            if let Some(guard) = mutex.try_lock_for(STEP / 2) {
                return Ok(guard);
            }
        }
    }

    /// Waits, unless a flag is set.
    pub fn sleep(&self, time: Duration) -> Result<(), Fault> {
        let end = Instant::now() + time;
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            thread::sleep(left.min(STEP / 2));
        }
    }
}

/// Runs a request that must not be broken off once it has begun, because the server would go on without us. When a flag
/// is set nobody waits for it any longer, and `late` gets the result whenever it comes.
pub(crate) fn see_through<T: Send + 'static>(
    stop: &Stop,
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
    late: impl FnOnce(Result<T, Fault>) + Send + 'static,
) -> Result<T, Fault> {
    stop.check()?;
    if stop.flags.is_empty() && stop.end.is_none() {
        return work();
    }
    // Without room for even one result: it is either taken or comes back, and never lost in between.
    let (sender, receiver) = bounded(0);
    let request = move || {
        if let Err(SendError(result)) = sender.send(work()) {
            late(result);
        }
    };
    thread::Builder::new()
        .name("bex-s3-request".into())
        .spawn(request)
        .map_err(|e| Fault::new(Problem::Other, format!("can't start a thread: {e}")))?;
    loop {
        stop.check()?;
        match receiver.recv_timeout(STEP / 2) {
            Ok(result) => return result,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                return Err(Fault::new(Problem::Other, "a request crashed"));
            }
        }
    }
}

/// How long to wait for what, and what ends the wait early.
#[derive(Clone, Debug)]
pub(crate) struct Limits {
    pub stop: Stop,
    /// To look up the name and get a connection.
    pub connect: Duration,
    /// Without a single byte moving.
    pub silence: Duration,
    /// Is told how much was sent.
    pub sending: Option<Arc<Sending>>,
}

thread_local! {
    static LIMITS: RefCell<Option<Limits>> = const { RefCell::new(None) };
}

struct Restore(Option<Limits>);

impl Drop for Restore {
    fn drop(&mut self) {
        LIMITS.set(self.0.take());
    }
}

impl Limits {
    /// Holds for every request that is sent and every body that is read in `work`.
    pub fn apply<T>(&self, work: impl FnOnce() -> T) -> T {
        let _restore = Restore(LIMITS.replace(Some(self.clone())));
        work()
    }

    fn current() -> Self {
        LIMITS.with_borrow(Clone::clone).unwrap_or(Self {
            stop: Stop::default(),
            connect: Duration::from_secs(5),
            silence: Duration::from_secs(30),
            sending: None,
        })
    }
}

/// Lets a fault travel through ureq.
#[derive(Debug)]
struct Carried(Fault);

impl fmt::Display for Carried {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.0.problem, self.0.message)
    }
}

impl std::error::Error for Carried {}

pub(crate) fn carry(fault: Fault) -> ureq::Error {
    ureq::Error::Other(Box::new(Carried(fault)))
}

/// The same for what encrypts, which passes on nothing but errors of the system.
pub(crate) fn carry_io(fault: Fault) -> std::io::Error {
    std::io::Error::other(Carried(fault))
}

/// Makes connections. Names are looked up here too, and only when a new connection is needed.
#[derive(Debug)]
pub(crate) struct Dial;

impl<In: Transport> Connector<In> for Dial {
    type Out = Either<In, Wire>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if let Some(tunnel) = chained {
            return Ok(Some(Either::A(tunnel))); // through a proxy
        }
        let bad = || ureq::Error::BadUri(details.uri.to_string());
        let host = details.uri.host().ok_or_else(bad)?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = details
            .uri
            .port_u16()
            .unwrap_or(if details.needs_tls() { 443 } else { 80 });
        let stream = dial(host, port, &Limits::current()).map_err(carry)?;
        stream.set_nodelay(true)?;
        stream.set_nonblocking(true)?;
        let config = details.config;
        let buffers = LazyBuffers::new(config.input_buffer_size(), config.output_buffer_size());
        Ok(Some(Either::B(Wire { stream, buffers })))
    }
}

/// Finds the addresses of a name and connects to the one that answers first.
///
/// The system calls for both can't be interrupted, so they run on threads that are left behind when nobody waits for
/// them any more. They end by themselves.
fn dial(host: &str, port: u16, limits: &Limits) -> Result<TcpStream, Fault> {
    let end = Instant::now() + limits.connect;
    let (sender, receiver) = channel();
    let addresses = match host.parse() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => {
            let name = host.to_owned();
            spawn(move || {
                let found = (name.as_str(), port).to_socket_addrs();
                _ = sender.send(found.map(Iterator::collect::<Vec<_>>));
            })?;
            let found = wait_for(&receiver, end, &limits.stop)?
                .ok_or_else(|| Fault::new(Problem::NoAnswer, format!("looking up {host}")))?;
            found.map_err(|e| Fault::new(Problem::HostUnknown, format!("{host}: {}", plain(&e))))?
        }
    };

    let (sender, receiver) = channel();
    let mut left = addresses.into_iter();
    let (mut trying, mut last) = (0, None);
    loop {
        if let Some(address) = left.next() {
            let sender = sender.clone();
            let time = end.saturating_duration_since(Instant::now());
            if !time.is_zero() {
                spawn(move || {
                    let result = TcpStream::connect_timeout(&address, time);
                    _ = sender.send((address, result));
                })?;
                trying += 1;
            }
        }
        if trying == 0 {
            let nothing = || Fault::new(Problem::HostUnknown, format!("{host} has no address"));
            return Err(last.unwrap_or_else(nothing));
        }
        let until = if left.len() > 0 {
            end.min(Instant::now() + NEXT_ADDRESS_AFTER)
        } else {
            end
        };
        match wait_for(&receiver, until, &limits.stop)? {
            Some((_, Ok(stream))) => return Ok(stream),
            Some((address, Err(e))) => {
                trying -= 1;
                let problem = match e.kind() {
                    ErrorKind::TimedOut | ErrorKind::WouldBlock => Problem::NoAnswer,
                    ErrorKind::ConnectionRefused => Problem::ConnectionRefused,
                    _ => Problem::CantConnect,
                };
                last = Some(Fault::new(problem, format!("{address}: {}", plain(&e))));
            }
            None if Instant::now() >= end => {
                return Err(last.unwrap_or_else(|| {
                    Fault::new(Problem::NoAnswer, format!("connecting to {host}:{port}"))
                }));
            }
            None => {} // time for the next address
        }
    }
}

fn spawn(work: impl FnOnce() + Send + 'static) -> Result<(), Fault> {
    let thread = thread::Builder::new()
        .name("bex-s3-dial".into())
        .stack_size(256 * 1024);
    thread
        .spawn(work)
        .map(drop)
        .map_err(|e| Fault::new(Problem::Other, format!("can't start a thread: {e}")))
}

/// What comes through a channel until `end`, or nothing.
fn wait_for<T>(
    receiver: &std::sync::mpsc::Receiver<T>,
    end: Instant,
    stop: &Stop,
) -> Result<Option<T>, Fault> {
    loop {
        stop.check()?;
        let left = end.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(left.min(STEP)) {
            Ok(value) => return Ok(Some(value)),
            Err(RecvTimeoutError::Timeout) if left > STEP => {}
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Fault::new(Problem::Other, "the helper thread ended"));
            }
        }
    }
}

/// What the standard library puts between the system's text and its number, in every language.
const CODE: &str = " (os error ";

/// The system's text, without the number the standard library puts behind it.
pub(crate) fn plain(e: &std::io::Error) -> String {
    without_code(&e.to_string())
}

fn without_code(text: &str) -> String {
    let end = text.rfind(CODE).unwrap_or(text.len());
    text[..end].trim_end().to_owned()
}

/// A connected socket.
pub(crate) struct Wire {
    stream: TcpStream,
    buffers: LazyBuffers,
}

impl fmt::Debug for Wire {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Wire({:?})", self.stream.peer_addr().ok())
    }
}

/// Waits until the socket can be read or written. `most` is ureq's own limit, which only counts for the pause before
/// a body that asked for permission.
fn wait(
    stream: &TcpStream,
    what: PollFlags,
    limits: &Limits,
    most: NextTimeout,
) -> Result<(), ureq::Error> {
    let start = Instant::now();
    let end = start + limits.silence.min(*most.after);
    loop {
        limits.stop.check().map_err(carry)?;
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(if *most.after < limits.silence {
                ureq::Error::Timeout(most.reason)
            } else {
                let seconds = limits.silence.as_secs();
                carry(Fault::new(
                    Problem::NoAnswer,
                    format!("nothing came for {seconds} s"),
                ))
            });
        }
        let step = Timespec::try_from(left.min(STEP)).unwrap_or_default();
        match poll(&mut [PollFd::new(stream, what)], Some(&step)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => {}
            // Also when the connection broke: reading or writing then says so.
            Ok(_) => return Ok(()),
            Err(e) => return Err(ureq::Error::Io(e.into())),
        }
    }
}

impl Transport for Wire {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, most: NextTimeout) -> Result<(), ureq::Error> {
        let limits = Limits::current();
        let mut left = &self.buffers.output()[..amount];
        while !left.is_empty() {
            limits.stop.check().map_err(carry)?;
            match (&self.stream).write(left) {
                Ok(0) => return Err(std::io::Error::from(ErrorKind::WriteZero).into()),
                Ok(sent) => {
                    left = &left[sent..];
                    if let Some(sending) = &limits.sending {
                        sending.sent(sent);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    wait(&self.stream, PollFlags::OUT, &limits, most)?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn await_input(&mut self, most: NextTimeout) -> Result<bool, ureq::Error> {
        let limits = Limits::current();
        loop {
            limits.stop.check().map_err(carry)?;
            match (&self.stream).read(self.buffers.input_append_buf()) {
                Ok(got) => {
                    self.buffers.input_appended(got);
                    return Ok(got > 0);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    wait(&self.stream, PollFlags::IN, &limits, most)?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn is_open(&mut self) -> bool {
        // Nothing should be waiting: the last answer was read to its end. Anything else, the end included, and the
        // connection is no good.
        matches!(self.stream.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }
}

/// Leaves the looking up to [`Dial`]. ureq would do it before every request, also when it has an open connection.
#[derive(Debug)]
pub(crate) struct Later;

impl Resolver for Later {
    fn resolve(
        &self,
        _: &Uri,
        _: &Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        Ok(self.empty())
    }
}

/// What an error of ureq means.
pub(crate) fn fault(error: ureq::Error) -> Fault {
    match error {
        ureq::Error::Other(inner) => match inner.downcast::<Carried>() {
            Ok(carried) => carried.0,
            Err(other) => Fault::new(Problem::Other, other.to_string()),
        },
        ureq::Error::Io(e) => {
            if is_carried(&e) {
                let inner = e
                    .into_inner()
                    .and_then(|inner| inner.downcast::<Carried>().ok());
                return inner.map_or_else(|| Problem::Other.into(), |carried| carried.0);
            }
            let problem = tls_problem(&e).unwrap_or(match e.kind() {
                ErrorKind::TimedOut => Problem::NoAnswer,
                ErrorKind::ConnectionRefused => Problem::ConnectionRefused,
                _ => Problem::Disconnected,
            });
            Fault::new(problem, plain(&e))
        }
        ureq::Error::Timeout(_) => Fault::new(Problem::NoAnswer, error.to_string()),
        ureq::Error::ConnectProxyFailed(why) => Fault::new(Problem::Proxy, why),
        ureq::Error::Protocol(_) | ureq::Error::LargeResponseHeader(..) => {
            Fault::new(Problem::NotS3, error.to_string())
        }
        ureq::Error::BadUri(_) | ureq::Error::Http(_) | ureq::Error::InvalidProxyUrl => {
            Fault::new(Problem::Settings, error.to_string())
        }
        other => Fault::new(Problem::Other, other.to_string()),
    }
}

/// SChannel's errors on a connection. None of them is about the server's certificate, whatever its name says: Bex judges
/// that one itself, and what it finds comes as a [`Fault`]. SChannel has the same numbers for a server that doesn't
/// like this PC: SEC_E_CERT_UNKNOWN when it wants a certificate from here, for example.
fn tls_problem(e: &std::io::Error) -> Option<Problem> {
    let code = e.raw_os_error().filter(|_| cfg!(windows))?;
    certificate_problem(code).map(|_| Problem::Tls)
}

/// Whether what came back is a refusal by [`crate::tls::Judge`].
pub(crate) fn is_carried(e: &std::io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<Carried>())
}

/// What a refusal of a certificate means, with Windows' number for it. All that reaches this is about a certificate, also
/// a number that isn't known here.
pub(crate) fn why_refused(refusal: &std::io::Error) -> (Problem, Option<u32>) {
    let code = refusal.raw_os_error();
    let problem = match code {
        Some(code) => certificate_problem(code).filter(|problem| problem.is_about_certificate()),
        None => tls_problem_by_text(&refusal.to_string()),
    };
    (
        problem.unwrap_or(Problem::CertificateUntrusted),
        code.map(|code| code as u32),
    )
}

fn certificate_problem(code: i32) -> Option<Problem> {
    Some(match code as u32 {
        // CERT_E_CHAINING
        0x800B_010A => Problem::CertificateIssuerMissing,
        // SEC_E_UNTRUSTED_ROOT, CERT_E_UNTRUSTEDROOT, CERT_E_UNTRUSTEDCA, SEC_E_CERT_UNKNOWN, CERT_E_WRONG_USAGE,
        // TRUST_E_CERT_SIGNATURE, CRYPT_E_REVOKED, CERT_E_REVOKED, TRUST_E_EXPLICIT_DISTRUST
        0x8009_0325 | 0x800B_0109 | 0x800B_0112 | 0x8009_0327 | 0x800B_0110 | 0x8009_6004
        | 0x8009_2010 | 0x800B_010C | 0x800B_0111 => Problem::CertificateUntrusted,
        // SEC_E_WRONG_PRINCIPAL, CERT_E_CN_NO_MATCH
        0x8009_0322 | 0x800B_010F => Problem::CertificateName,
        // SEC_E_CERT_EXPIRED, CERT_E_EXPIRED
        0x8009_0328 | 0x800B_0101 => Problem::CertificateExpired,
        // The other SEC_E_* codes.
        0x8009_0300..=0x8009_03FF => Problem::Tls,
        _ => return None,
    })
}

/// The same for the Mac, where only the text is to be had. For development.
fn tls_problem_by_text(text: &str) -> Option<Problem> {
    let has = |part: &str| text.to_ascii_lowercase().contains(part);
    if has("expired") {
        Some(Problem::CertificateExpired)
    } else if has("host name") || has("hostname") {
        Some(Problem::CertificateName)
    } else if has("not trusted") || has("trust") || has("root") || has("cert") {
        Some(Problem::CertificateUntrusted)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificates_are_judged_by_the_number() {
        use std::io::Error;
        for (code, expected) in [
            (0x800B_010F_u32, Problem::CertificateName),
            (0x800B_0109, Problem::CertificateUntrusted),
            (0x800B_0101, Problem::CertificateExpired),
            (0x800B_010A, Problem::CertificateIssuerMissing),
            // One that isn't in the list, and one that says nothing about a certificate.
            (0x800B_0105, Problem::CertificateUntrusted),
            (0x8009_0308, Problem::CertificateUntrusted),
        ] {
            let refusal = Error::from_raw_os_error(code as i32);
            assert_eq!(why_refused(&refusal), (expected, Some(code)));
        }
        let by_text = Error::other("\u{201C}nas\u{201D} certificate is expired");
        assert_eq!(why_refused(&by_text), (Problem::CertificateExpired, None));
        // While the connection is made, it is only trouble with encryption.
        assert_eq!(
            certificate_problem(0x8009_0308_u32 as i32),
            Some(Problem::Tls)
        );
        assert_eq!(certificate_problem(5), None);
        assert_eq!(without_code("No. (os error -5)"), "No.");
        assert_eq!(without_code("No."), "No.");
    }
}
