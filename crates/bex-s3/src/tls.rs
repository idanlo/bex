//! Encryption, and who decides about a server's certificate.
//!
//! Windows does the encryption (SChannel) and judges the certificate, and so does the Mac for development. `ureq` has a
//! connector that does the same, but it only says that a certificate was refused. This one also says which, and lets
//! those through that a person has accepted.
//!
//! An accepted certificate replaces the verdict on the chain, the name and the dates, and nothing else. The handshake is
//! the same for every certificate: SChannel checks the signature that proves the server has the key of the certificate it
//! shows, and fails without it whatever [`Judge`] says. Nothing of ours is sent before the handshake is over and the
//! certificate was judged, so a refused server never sees a request, a key or a signature.
//!
//! Certificates that were fetched for a location ([`Links`]) only help to build the chain. Whether anybody trusts it is
//! decided without them.

use std::{
    fmt,
    io::{self, Read, Write},
    sync::{Arc, Mutex, PoisonError},
};

use bex_settings::{AcceptedCertificate, FetchedCertificate};
use ureq::{
    http::Uri,
    unversioned::transport::{
        Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport,
        TransportAdapter,
    },
};

use crate::{
    certificate::ServerCertificate,
    decide::Keeper,
    evidence::Evidence,
    greeting::Listener,
    issuer::{self, Origin},
    problem::{Fault, Problem},
    sign, wire,
};

/// Decides about certificates for one location.
#[derive(Debug, Default)]
pub(crate) struct Judge {
    accepted: Accepted,
    /// Known, and not trusted.
    links: Links,
    /// Only what these have signed is trusted, instead of what Windows trusts. DER.
    roots: Option<Vec<Vec<u8>>>,
    /// Hears of the ones that Windows accepts.
    vouched: Option<Vouched>,
    /// Decides about the others, if there is anybody but the person to decide.
    keeper: Option<Arc<Keeper>>,
}

/// The certificates that a person trusts for one location. All connections of a saved location look at the same list, at
/// the moment they are made: a copy that was started before knows at once when somebody trusts or forgets one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Accepted(Arc<Mutex<Vec<AcceptedCertificate>>>);

impl Accepted {
    pub fn new(accepted: Vec<AcceptedCertificate>) -> Self {
        Self(Arc::new(Mutex::new(accepted)))
    }

    pub fn set(&self, accepted: Vec<AcceptedCertificate>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = accepted;
    }

    pub fn find(&self, address: &str, sha256: &str) -> Option<AcceptedCertificate> {
        let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        list.iter()
            .find(|one| one.address == address && one.sha256 == sha256)
            .cloned()
    }

    /// Whether a connection may go on that was made because of this one. Its renewal is as good: servers behind one name
    /// can each have one, and a copy to the first must not end because somebody met the second.
    fn still_has(&self, basis: &AcceptedCertificate) -> bool {
        let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        list.iter().any(|one| {
            one.address == basis.address
                && (one.sha256 == basis.sha256
                    || !basis.issuer_key.is_empty() && one.issuer_key == basis.issuer_key)
        })
    }
}

/// The certificates that were fetched for one location, because a server leaves them out. Windows gets them beside the
/// ones the server sent, to find a way up to an authority that it trusts by itself. They are never among the ones that
/// make a chain trusted: whoever makes a server's certificate decides where they come from.
///
/// Shared like [`Accepted`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Links(Arc<Mutex<Arc<Vec<Link>>>>);

/// The certificate, DER, and what there is to say about it.
type Link = (Vec<u8>, Origin);

impl Links {
    pub fn new(fetched: &[FetchedCertificate]) -> Self {
        let links = Self::default();
        links.set(fetched);
        links
    }

    pub fn set(&self, fetched: &[FetchedCertificate]) {
        let read = |one| Some((issuer::der(one)?, Origin::of(one)));
        let links = Arc::new(fetched.iter().filter_map(read).collect());
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = links;
    }

    pub fn has(&self, der: &[u8]) -> bool {
        self.get().iter().any(|one| one.0 == der)
    }

    /// Those that one judgement is made with. More can come at any moment, so what is said about it uses the same ones.
    fn get(&self) -> Arc<Vec<Link>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// What the evidence says about the certificates that a judgement was made with.
fn origins(links: &[Link]) -> Vec<Origin> {
    links.iter().map(|one| one.1.clone()).collect()
}

/// Is told the address and the SHA-256 of a certificate that Windows accepted. It has no say in the matter.
#[derive(Clone)]
pub(crate) struct Vouched(pub Arc<Tell>);

type Tell = dyn Fn(&str, &str) + Send + Sync;

impl fmt::Debug for Vouched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Vouched")
    }
}

impl Judge {
    pub fn new(accepted: Accepted, links: Links, roots: Option<Vec<Vec<u8>>>) -> Self {
        Self {
            accepted,
            links,
            roots,
            vouched: None,
            keeper: None,
        }
    }

    pub fn kept_by(mut self, keeper: Option<Arc<Keeper>>) -> Self {
        self.keeper = keeper;
        self
    }

    pub fn telling(mut self, vouched: Option<Vouched>) -> Self {
        self.vouched = vouched;
        self
    }

    /// `der` is the certificate that the server at `address` has shown, and `verdict` what Windows says about it. An error
    /// ends the connection, and carries the certificate for the person to look at, with the `evidence`. What the connection
    /// rests on, if not on Windows, goes into `basis`.
    ///
    /// `evidence` also says which fetched certificates the verdict was made with: [`Keeper::mend`] relies on it.
    /// `evidence(false)` leaves out where Windows found each certificate, which takes longer than all the rest.
    fn judge(
        &self,
        address: &str,
        der: &[u8],
        verdict: io::Result<()>,
        basis: &Basis,
        evidence: impl Fn(bool) -> Evidence,
    ) -> io::Result<()> {
        let Err(refusal) = verdict else {
            // With a file of one's own, it wasn't Windows that decided.
            if let (Some(Vouched(tell)), None) = (&self.vouched, &self.roots) {
                tell(address, &sign::sha256_hex(der));
            }
            basis.set(On::Windows);
            return Ok(());
        };
        let sha256 = sign::sha256_hex(der);
        let (problem, code) = wire::why_refused(&refusal);
        let words = wire::plain(&refusal);
        let accepted = self.accepted.find(address, &sha256);
        if let Some(one) = &accepted
            && self.keeper.is_none()
        {
            log::debug!("{address}: the certificate {sha256} was accepted before. {words}");
            basis.set(On::Accepted(one.clone()));
            return Ok(());
        }
        let certificate = |evidence| {
            let evidence = Evidence {
                address: address.into(),
                chosen: self.roots.as_ref().map(Vec::len),
                ..evidence
            };
            ServerCertificate::new(address, der, problem, code).with(evidence)
        };
        if let (Some(one), Some(keeper)) = (accepted, &self.keeper)
            && keeper.counts(&certificate(evidence(false)))
        {
            log::debug!("{address}: the certificate {sha256} was accepted before. {words}");
            // Once for each start of Bex: only its fingerprint and itself were saved.
            if !keeper.has_seen(&one) {
                keeper.saw(Arc::new(certificate(evidence(true))));
            }
            basis.set(On::Accepted(one));
            return Ok(());
        }
        let certificate = Arc::new(certificate(evidence(true)));
        if let Some(keeper) = &self.keeper
            && keeper.would_keep(&certificate)
            && basis.set(On::Decision(certificate.clone()))
        {
            return Ok(());
        }
        Err(refuse(certificate, &words))
    }

    /// The handshake is over, so the server has the key of what it has shown. Now what was left open is decided.
    fn conclude(&self, basis: &Basis) -> Result<Option<AcceptedCertificate>, ureq::Error> {
        match basis.close() {
            On::Decision(certificate) => {
                let is_kept = self.keeper.as_ref().is_some_and(|k| k.keep(&certificate));
                let one = self
                    .accepted
                    .find(&certificate.address, &certificate.sha256)
                    .filter(|_| is_kept);
                match one {
                    Some(one) => Ok(Some(one)),
                    None => Err(refuse(certificate, "decided otherwise meanwhile").into()),
                }
            }
            On::Accepted(one) => Ok(Some(one)),
            On::Windows | On::Closed => Ok(None),
        }
    }
}

fn refuse(certificate: Arc<ServerCertificate>, words: &str) -> io::Error {
    let (address, sha256) = (&certificate.address, &certificate.sha256);
    log::info!("{address}: the certificate {sha256} is refused. {words}");
    wire::carry_io(Fault {
        certificate: Some(certificate.clone()),
        ..Fault::new(certificate.problem, format!("{words} (SHA-256 {sha256})"))
    })
}

/// What a connection rests on that is being made.
#[derive(Clone, Debug, Default)]
struct Basis(Arc<Mutex<On>>);

#[derive(Clone, Debug, Default)]
enum On {
    /// Windows accepts the certificate, or none was judged yet.
    #[default]
    Windows,
    /// Somebody has accepted it before.
    Accepted(AcceptedCertificate),
    /// Bex will, once the server has proved that it is its own.
    Decision(Arc<ServerCertificate>),
    /// The handshake is over.
    Closed,
}

impl Basis {
    /// False if the handshake is over. A server can ask for another one later, and then there is nobody to conclude it.
    fn set(&self, on: On) -> bool {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let is_open = !matches!(*now, On::Closed);
        if is_open {
            *now = on;
        }
        is_open
    }

    fn close(&self) -> On {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut now, On::Closed)
    }
}

/// The address an accepted certificate counts for: `https://minio.local:9000`.
pub(crate) fn address_of(uri: &Uri) -> String {
    let host = uri.host().unwrap_or_default().to_ascii_lowercase();
    format!("https://{host}:{}", uri.port_u16().unwrap_or(443))
}

/// Encrypts connections to `https://` addresses.
#[derive(Debug)]
pub(crate) struct Secure(pub Arc<Judge>);

impl<In: Transport> Connector<In> for Secure {
    type Out = Either<In, Encrypted>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained else {
            return Ok(None);
        };
        if !details.needs_tls() || transport.is_tls() {
            return Ok(Some(Either::A(transport)));
        }
        let host = details.uri.host().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let mut below =
            TransportAdapter::new(Box::new(transport) as _, details.current_time.clone());
        below.set_timeout(details.timeout);
        let failure = Failure::default();
        let listener = Listener::default();
        let below = Below {
            transport: below,
            failure: failure.clone(),
            listener: Some(listener.clone()),
        };
        let address = address_of(details.uri);
        let basis = Basis::default();
        let judge = self.0.clone();
        let mut stream = system::connect(host, address.clone(), judge, basis.clone(), below)
            .map_err(|error| not_encrypted(address, &listener, failure.take(), error))?;
        stream.get_mut().listener = None;
        // Nothing of ours was sent yet. If this fails, the connection is closed.
        let rests_on = self.0.conclude(&basis)?;
        let config = details.config;
        Ok(Some(Either::B(Encrypted {
            stream,
            failure,
            rests_on: rests_on.map(|one| (self.0.clone(), one)),
            buffers: LazyBuffers::new(config.input_buffer_size(), config.output_buffer_size()),
        })))
    }
}

/// What it means that a connection didn't get encrypted. `below` is what broke underneath, if that was it.
fn not_encrypted(
    address: String,
    listener: &Listener,
    below: Option<ureq::Error>,
    error: io::Error,
) -> ureq::Error {
    let error = match below {
        Some(ureq::Error::Io(error)) => error,
        // Out of time, or stopped.
        Some(other) => return other,
        None => error,
    };
    if wire::is_carried(&error) || error.kind() == io::ErrorKind::TimedOut {
        return error.into();
    }
    let greeting = listener.heard();
    let hung_up = (greeting.closed && greeting.alert.is_none() && greeting.other.is_none())
        || matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
        );
    let words = wire::plain(&error);
    let evidence = Evidence {
        address,
        greeting,
        failure: Some((error.raw_os_error().map(|code| code as u32), words.clone())),
        hung_up,
        ..Evidence::default()
    };
    log::info!(
        "{}: no encryption, {:?}. {words}",
        evidence.address,
        evidence.cause()
    );
    // It can be a moment's trouble, and is worth another try: see `Fault::in_the_end`.
    let problem = if hung_up {
        Problem::Disconnected
    } else {
        Problem::Tls
    };
    wire::carry(Fault {
        evidence: Some(Arc::new(evidence)),
        ..Fault::new(problem, words)
    })
}

/// Why the connection below broke. What encrypts may pass on only that it did.
#[derive(Clone, Default)]
struct Failure(Arc<Mutex<Option<ureq::Error>>>);

impl Failure {
    fn take(&self) -> Option<ureq::Error> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn note(&self, error: io::Error) -> io::Error {
        let kind = error.kind();
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(error.into());
        io::Error::new(kind, "the connection below broke")
    }
}

/// The connection below, as something to read from and to write to.
pub(crate) struct Below {
    transport: TransportAdapter,
    failure: Failure,
    /// Until it is encrypted.
    listener: Option<Listener>,
}

impl Read for Below {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let got = self
            .transport
            .read(buffer)
            .map_err(|error| self.failure.note(error))?;
        if let Some(listener) = &self.listener {
            listener.received(&buffer[..got]);
        }
        Ok(got)
    }
}

impl Write for Below {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let sent = self
            .transport
            .write(buffer)
            .map_err(|error| self.failure.note(error))?;
        if let Some(listener) = &self.listener {
            listener.sent(&buffer[..sent]);
        }
        Ok(sent)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.transport
            .flush()
            .map_err(|error| self.failure.note(error))
    }
}

/// An encrypted connection to a server whose certificate was accepted.
pub(crate) struct Encrypted {
    stream: system::Stream,
    failure: Failure,
    /// The certificate that somebody has accepted for it, and where that can be taken back.
    rests_on: Option<(Arc<Judge>, AcceptedCertificate)>,
    buffers: LazyBuffers,
}

impl Encrypted {
    fn is_trusted(&self) -> bool {
        let still = |(judge, one): &(Arc<Judge>, _)| {
            judge.accepted.still_has(one) && !judge.keeper.as_ref().is_some_and(|k| k.refuses())
        };
        self.rests_on.as_ref().is_none_or(still)
    }

    /// Ends a connection whose certificate somebody has just taken trust back from. Whoever uses it tries again, and hears
    /// why from the next one.
    fn check(&self) -> Result<(), ureq::Error> {
        if self.is_trusted() {
            return Ok(());
        }
        log::info!("a connection ends, because its certificate isn't trusted any more");
        Err(io::Error::from(io::ErrorKind::ConnectionAborted).into())
    }
}

impl fmt::Debug for Encrypted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Encrypted")
    }
}

impl Transport for Encrypted {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, most: NextTimeout) -> Result<(), ureq::Error> {
        self.check()?;
        self.stream.get_mut().transport.set_timeout(most);
        let sent = self.stream.write_all(&self.buffers.output()[..amount]);
        match self.failure.take() {
            Some(error) => Err(error),
            None => Ok(sent?),
        }
    }

    fn await_input(&mut self, most: NextTimeout) -> Result<bool, ureq::Error> {
        self.check()?;
        self.stream.get_mut().transport.set_timeout(most);
        let got = self.stream.read(self.buffers.input_append_buf());
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        let got = got?;
        self.buffers.input_appended(got);
        Ok(got > 0)
    }

    fn is_open(&mut self) -> bool {
        self.is_trusted() && self.stream.get_mut().transport.get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

#[cfg(windows)]
mod system {
    use std::{io, sync::Arc};

    use schannel::{
        cert_context::CertContext,
        cert_store::{CertAdd, CertStore, CertStoreBuilder, Memory},
        schannel_cred::{Direction, Protocol, SchannelCred, is_build},
        tls_stream::{Builder, CHAIN_FLAGS, HandshakeError, Judgement, TlsStream},
    };

    use super::{Below, Judge};
    use crate::evidence::{Evidence, Found, Link};

    pub(super) type Stream = TlsStream<Below>;

    const CERT_E_UNTRUSTEDROOT: i32 = 0x800B_0109_u32 as i32;

    pub(super) fn connect(
        host: &str,
        address: String,
        judge: Arc<Judge>,
        basis: super::Basis,
        below: Below,
    ) -> io::Result<Stream> {
        let mut asking = SchannelCred::builder();
        asking.enabled_protocols(versions(is_build(FIRST_WITH_TLS_1_3)));
        #[cfg(test)]
        if super::tests::NEWER_IS_REFUSED.get() {
            asking.spoil_newer();
        }
        let credentials = asking.acquire(Direction::Outbound)?;
        let listener = below.listener.clone();
        let asked = credentials.asked_with();
        let refused = asked.newer_refused.map(|code| code as u32);
        if let Some(code) = refused {
            log::warn!("Windows refused SCH_CREDENTIALS (0x{code:08X}). TLS 1.2 at most.");
        }
        if let Some(listener) = &listener {
            listener.asked_with(asked.structure, refused);
        }
        let mut builder = Builder::new();
        builder.domain(host);
        let roots = judge.roots.as_deref().map(store).transpose()?;
        if let Some(roots) = &roots {
            builder.cert_store(roots.clone());
        }
        // Not into the store above: what is in there is trusted.
        let links = judge.links.get();
        if !links.is_empty() {
            let ders: Vec<_> = links.iter().map(|one| one.0.clone()).collect();
            builder.links(store(&ders)?);
        }
        // Kept by the connection: a server with TLS 1.2 can ask for a new handshake later, on whatever thread reads by
        // then. SChannel still has the first certificate when this is asked again, so that is the one judged again. Only
        // who has the key of the first can ask for a new handshake.
        builder.verify_callback(move |found| {
            let mut verdict = found.result();
            // Windows trusts more than the ones that were chosen.
            if let (Ok(()), Some(roots)) = (&verdict, &roots) {
                let is_theirs = found.chain().is_some_and(|chain| {
                    chain
                        .certificates()
                        .any(|one| roots.certs().any(|root| root == one))
                });
                if !is_theirs {
                    verdict = Err(io::Error::from_raw_os_error(CERT_E_UNTRUSTEDROOT));
                }
            }
            let own = found.server_certificate().to_der();
            judge.judge(&address, own, verdict, &basis, |whole| Evidence {
                greeting: listener.as_ref().map(|l| l.heard()).unwrap_or_default(),
                ..said(
                    own,
                    found.judgement(),
                    judge.roots.as_deref().unwrap_or_default(),
                    &links,
                    whole,
                )
            })
        });
        match builder.connect(credentials, below) {
            Ok(stream) => Ok(stream),
            Err(HandshakeError::Failure(error)) => Err(error),
            // Nothing below ever says "would block": see `wire.rs`.
            Err(HandshakeError::Interrupted(_)) => Err(io::ErrorKind::TimedOut.into()),
        }
    }

    /// Windows 10 has the beginnings of TLS 1.3, which a policy can switch on. Microsoft calls that unsafe, and curl
    /// knows it as broken, so Bex doesn't ask for it there. Nothing in Windows tells the two apart but its number.
    const FIRST_WITH_TLS_1_3: u32 = 20348;

    fn versions(has_tls_1_3: bool) -> &'static [Protocol] {
        if has_tls_1_3 {
            &[Protocol::Tls12, Protocol::Tls13]
        } else {
            &[Protocol::Tls12]
        }
    }

    /// Everything Windows said to the certificate `own`.
    fn said(
        own: &[u8],
        judgement: Judgement,
        roots: &[Vec<u8>],
        links: &[super::Link],
        whole: bool,
    ) -> Evidence {
        let mut sent = judgement.sent;
        // Its own comes first. Windows has them in no order.
        sent.retain(|one| one != own);
        sent.insert(0, own.to_vec());
        let stores = if whole { stores() } else { Vec::new() };
        let chain = judgement.chain.into_iter().map(|link| Link {
            found: if sent.contains(&link.der) {
                Found::Sent
            } else if roots.contains(&link.der) {
                Found::Chosen
            } else {
                let has =
                    |(_, store): &&(_, CertStore)| store.certs().any(|c| c.to_der() == link.der);
                match stores.iter().find(has) {
                    Some((name, _)) => Found::Store(name),
                    None if links.iter().any(|one| one.0 == link.der) => Found::Fetched,
                    None => Found::Windows,
                }
            },
            der: link.der,
            trust: link.trust,
        });
        Evidence {
            chain: chain.collect(),
            sent,
            trust: judgement.trust,
            policy: Some(judgement.policy),
            flags: CHAIN_FLAGS,
            fetched: super::origins(links),
            ..Evidence::default()
        }
    }

    /// Those that Windows looks for issuers in. What the PC has is in the person's stores too, so it comes first.
    fn stores() -> Vec<(&'static str, CertStore)> {
        let mut reader = CertStoreBuilder::new();
        reader.read_only();
        [
            (r"LocalMachine\Root", reader.open_local_machine("Root")),
            (r"LocalMachine\CA", reader.open_local_machine("CA")),
            (r"CurrentUser\Root", reader.open_current_user("Root")),
            (r"CurrentUser\CA", reader.open_current_user("CA")),
        ]
        .into_iter()
        .filter_map(|(name, store)| Some((name, store.ok()?)))
        .collect()
    }

    fn store(roots: &[Vec<u8>]) -> io::Result<CertStore> {
        let mut store = Memory::new()?.into_store();
        for root in roots {
            store.add_cert(&CertContext::new(root)?, CertAdd::ReplaceExisting)?;
        }
        Ok(store)
    }
}

/// The Mac's, for development. It speaks TLS 1.2 at most.
#[cfg(not(windows))]
mod system {
    use std::{io, sync::Arc};

    use security_framework::{
        certificate::SecCertificate,
        policy::SecPolicy,
        secure_transport::{
            HandshakeError, SslConnectionType, SslContext, SslProtocol, SslProtocolSide, SslStream,
        },
        trust::SecTrust,
    };

    use super::{Below, Judge, Link};
    use crate::{
        evidence::{self, Evidence, Found},
        issuer,
    };

    const CERT_E_CHAINING: i32 = 0x800B_010A_u32 as i32;

    /// The way up, as far as the certificates go that the server sent, that are in the chosen file and that were fetched.
    /// The Mac doesn't tell.
    fn chain(sent: &[Vec<u8>], roots: &[Vec<u8>], links: &[Link]) -> Vec<evidence::Link> {
        let link = |der: &[u8], found| evidence::Link {
            der: der.to_vec(),
            trust: (0, 0),
            found,
        };
        let mut chain: Vec<_> = sent
            .iter()
            .take(1)
            .map(|own| link(own, Found::Sent))
            .collect();
        while let Some(last) = chain.last().filter(|_| chain.len() < 8) {
            let is_next = |der: &&[u8]| *der != &*last.der && issuer::has_issued(der, &last.der);
            let one_of = |all: &[Vec<u8>]| {
                all.iter()
                    .map(|der| &**der)
                    .find(is_next)
                    .map(<[u8]>::to_vec)
            };
            let fetched = || links.iter().map(|one| &*one.0).find(is_next);
            let next = one_of(roots)
                .map(|der| link(&der, Found::Chosen))
                .or_else(|| Some(link(&one_of(sent)?, Found::Sent)))
                .or_else(|| Some(link(fetched()?, Found::Fetched)));
            match next {
                Some(next) => chain.push(next),
                None => break,
            }
        }
        chain
    }

    pub(super) type Stream = SslStream<Below>;

    pub(super) fn connect(
        host: &str,
        address: String,
        judge: Arc<Judge>,
        basis: super::Basis,
        below: Below,
    ) -> io::Result<Stream> {
        let wrong = |error: security_framework::base::Error| io::Error::other(error.to_string());
        let listener = below.listener.clone();
        let mut context = SslContext::new(SslProtocolSide::CLIENT, SslConnectionType::STREAM)
            .and_then(|mut context| {
                context.set_peer_domain_name(host)?;
                context.set_break_on_server_auth(true)?;
                context.set_protocol_version_min(SslProtocol::TLS12)?;
                Ok(context)
            })
            .map_err(wrong)?
            .handshake(below);
        loop {
            let paused = match context {
                Ok(stream) => return Ok(stream),
                Err(HandshakeError::Failure(error)) => return Err(wrong(error)),
                Err(HandshakeError::Interrupted(paused)) if paused.server_auth_completed() => {
                    paused
                }
                Err(HandshakeError::Interrupted(_)) => return Err(io::ErrorKind::TimedOut.into()),
            };
            let nothing = || io::Error::other("the server shows no certificate");
            let mut trust = paused
                .context()
                .peer_trust2()
                .map_err(wrong)?
                .ok_or_else(nothing)?;
            // As on Windows: nobody is asked for a certificate that is missing. Before anything else, because counting
            // them builds the chain already, and that would ask.
            trust.set_network_fetch_allowed(false).map_err(wrong)?;
            #[allow(deprecated)] // what replaces it needs a feature that native-tls leaves off
            let sent: Vec<_> = (0..trust.certificate_count())
                .filter_map(|index| trust.certificate_at_index(index))
                .collect();
            let policy = SecPolicy::create_ssl(SslProtocolSide::SERVER, Some(host));
            let links = judge.links.get();
            if !links.is_empty() {
                let links = links
                    .iter()
                    .filter_map(|one| SecCertificate::from_der(&one.0).ok());
                let all: Vec<_> = sent.iter().cloned().chain(links).collect();
                trust = SecTrust::create_with_certificates(&all, std::slice::from_ref(&policy))
                    .map_err(wrong)?;
                trust.set_network_fetch_allowed(false).map_err(wrong)?;
            }
            if let Some(roots) = &judge.roots {
                let roots: Result<Vec<_>, _> = roots
                    .iter()
                    .map(|der| SecCertificate::from_der(der))
                    .collect();
                trust
                    .set_anchor_certificates(&roots.map_err(wrong)?)
                    .map_err(wrong)?;
                trust
                    .set_trust_anchor_certificates_only(true)
                    .map_err(wrong)?;
            }
            trust.set_policy(&policy).map_err(wrong)?;
            let mut verdict = trust
                .evaluate_with_error()
                .map_err(|error| io::Error::other(error.to_string()));
            let sent: Vec<_> = sent.iter().map(SecCertificate::to_der).collect();
            let shown = sent.first().ok_or_else(nothing)?;
            let evidence = Evidence {
                greeting: listener.as_ref().map(|l| l.heard()).unwrap_or_default(),
                chain: chain(&sent, judge.roots.as_deref().unwrap_or_default(), &links),
                sent: sent.clone(),
                fetched: super::origins(&links),
                ..Evidence::default()
            };
            // The Mac remembers certificates it has met in other chains, also from one program to the next, and closes a
            // gap with them. What counts here is what Windows would have.
            if let (Ok(()), Some(roots)) = (&verdict, &judge.roots)
                && !evidence.chain.iter().any(|link| roots.contains(&link.der))
            {
                verdict = Err(io::Error::from_raw_os_error(CERT_E_CHAINING));
            }
            // The number that Windows has for a chain with a gap. The Mac has the same words for every chain it refuses.
            let is_about_trust = |error: &io::Error| {
                crate::wire::why_refused(error).0 == crate::problem::Problem::CertificateUntrusted
            };
            if verdict.as_ref().is_err_and(is_about_trust)
                && evidence
                    .steps()
                    .last()
                    .is_some_and(|step| step.found == Found::Nowhere)
            {
                verdict = Err(io::Error::from_raw_os_error(CERT_E_CHAINING));
            }
            judge.judge(&address, shown, verdict, &basis, |_| evidence.clone())?;
            context = paused.handshake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::problem::Problem;

    std::thread_local! {
        /// Makes Windows refuse the newer structure in connections of this thread. Only tests have it.
        #[cfg_attr(not(windows), expect(dead_code))]
        pub(super) static NEWER_IS_REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// A Windows that doesn't take `SCH_CREDENTIALS`: the connection is made with the older structure and TLS 1.2, and
    /// "Copy details" says so.
    #[cfg(windows)]
    #[test]
    fn windows_without_the_newer_structure() {
        use bex_core::{Location, backend::Backend as _};
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let identity = native_tls::Identity::from_pkcs8(
            include_bytes!("../tests/data/first.pem"),
            include_bytes!("../tests/data/first.key"),
        );
        // A server with TLS 1.3 too, so that nothing else keeps it at 1.2.
        let acceptor = native_tls::TlsAcceptor::builder(identity.unwrap())
            .build()
            .unwrap();
        let mut said = Vec::new();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                // Whoever refuses the certificate hangs up here.
                if let Ok(mut stream) = acceptor.accept(stream.unwrap()) {
                    _ = stream.read(&mut [0; 4096]);
                    let answer =
                        "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
                    _ = stream.write_all(answer.as_bytes());
                }
            }
        });
        for refused in [false, true] {
            NEWER_IS_REFUSED.set(refused);
            let folder = tempfile::tempdir().unwrap();
            let s3 = crate::S3::new(
                bex_settings::DataFolder::at(folder.path()).store(),
                Arc::new(bex_platform::MemorySecrets::default()),
            );
            let connection = bex_settings::Connection {
                id: "nas".into(),
                name: "NAS".into(),
                endpoint: Some(format!("https://127.0.0.1:{port}")),
                region: "us-east-1".into(),
                bucket: "b".into(),
                prefix: String::new(),
                sign_in: bex_settings::SignIn::None,
                addressing: Default::default(),
                trust: Default::default(),
                accepted: Vec::new(),
                fetched: Vec::new(),
                ask_at: Vec::new(),
                told: Vec::new(),
                proxy: Default::default(),
            };
            s3.save(connection.clone(), None).unwrap();
            let (at, id) = (connection.location(), connection.conn_id());
            let file = Location::parse("s3://b/a.txt")
                .unwrap()
                .without_archives()
                .with_conn(&id);
            s3.place(&at).unwrap().stat(&file).unwrap_err();
            let shown = s3.refused_certificate(&id).expect("the certificate");
            said.push(crate::details(Some(&shown.evidence), "", "No."));
            // And with the certificate trusted, a request gets through.
            s3.accept(&id, &shown).unwrap();
            let place = s3.place(&at).unwrap();
            place
                .stat(&file)
                .expect("an answer through that connection");
        }
        NEWER_IS_REFUSED.set(false);
        for text in &said {
            println!("{text}");
        }
        let line = |text: &str, wanted: &str| text.lines().any(|line| line.trim_end() == wanted);
        assert!(line(&said[0], "Windows was asked with: SCH_CREDENTIALS"));
        assert!(said[1].contains("with: SCHANNEL_CRED, after it refused SCH_CREDENTIALS (0x8009"));
        assert!(line(&said[1], "This PC offered: TLS 1.2"));
        assert!(said[1].contains("The server chose: TLS 1.2, "));
    }

    const SHOWN: &[u8] = include_bytes!("../tests/data/self-signed.der");
    const OTHER: &[u8] = include_bytes!("../tests/data/signed.der");

    fn accepted(address: &str, der: &[u8]) -> AcceptedCertificate {
        ServerCertificate::new(address, der, Problem::CertificateUntrusted, None).accept()
    }

    #[test]
    fn only_the_accepted_certificate_at_its_address() {
        let nas = "https://nas:9000";
        let judge = Judge::new(
            Accepted::new(vec![accepted(nas, SHOWN)]),
            Links::default(),
            None,
        );
        let refused = || Err(io::Error::other("not trusted"));
        assert!(
            judge
                .judge(nas, SHOWN, refused(), &Basis::default(), |_| {
                    Evidence::default()
                })
                .is_ok()
        );
        assert!(
            judge
                .judge(nas, OTHER, refused(), &Basis::default(), |_| {
                    Evidence::default()
                })
                .is_err()
        );
        // Another port and another name are other servers.
        for elsewhere in [
            "https://nas:9001",
            "https://nas.local:9000",
            "https://nas:443",
        ] {
            assert!(
                judge
                    .judge(elsewhere, SHOWN, refused(), &Basis::default(), |_| {
                        Evidence::default()
                    })
                    .is_err()
            );
        }
        // What Windows trusts needs nobody's word.
        assert!(
            judge
                .judge("https://nas:443", OTHER, Ok(()), &Basis::default(), |_| {
                    Evidence::default()
                })
                .is_ok()
        );

        // It is only told of what Windows accepted, and decides nothing.
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = {
            let told = told.clone();
            Vouched(Arc::new(move |address, sha256| {
                told.lock()
                    .unwrap()
                    .push((address.to_owned(), sha256.to_owned()));
            }))
        };
        let judge = Judge::new(
            Accepted::new(vec![accepted(nas, SHOWN)]),
            Links::default(),
            None,
        )
        .telling(Some(tell.clone()));
        assert!(
            judge
                .judge(
                    nas,
                    OTHER,
                    Ok(()),
                    &Basis::default(),
                    |_| Evidence::default()
                )
                .is_ok()
        );
        assert!(
            judge
                .judge(nas, SHOWN, refused(), &Basis::default(), |_| {
                    Evidence::default()
                })
                .is_ok()
        );
        assert!(
            judge
                .judge(nas, OTHER, refused(), &Basis::default(), |_| {
                    Evidence::default()
                })
                .is_err()
        );
        let with_file =
            Judge::new(Accepted::default(), Links::default(), Some(Vec::new())).telling(Some(tell));
        assert!(
            with_file
                .judge(
                    nas,
                    OTHER,
                    Ok(()),
                    &Basis::default(),
                    |_| Evidence::default()
                )
                .is_ok()
        );
        assert_eq!(
            *told.lock().unwrap(),
            [(nas.to_owned(), sign::sha256_hex(OTHER))]
        );

        // A piece of a fingerprint is none.
        for part in ["", "a", &accepted(nas, SHOWN).sha256[..32]] {
            let mut cut = accepted(nas, SHOWN);
            cut.sha256 = part.into();
            let judge = Judge::new(Accepted::new(vec![cut]), Links::default(), None);
            assert!(
                judge
                    .judge(nas, SHOWN, refused(), &Basis::default(), |_| {
                        Evidence::default()
                    })
                    .is_err()
            );
        }
    }

    #[test]
    fn a_refusal_brings_the_certificate_along() {
        let judge = Judge::default();
        let error = judge
            .judge(
                "https://nas:9000",
                SHOWN,
                Err(io::Error::other("not trusted")),
                &Basis::default(),
                |_| Evidence::default(),
            )
            .unwrap_err();
        let fault = wire::fault(error.into());
        assert_eq!(fault.problem, Problem::CertificateUntrusted);
        let shown = fault.certificate.expect("the certificate");
        assert_eq!(shown.address, "https://nas:9000");
        assert_eq!(shown.names, ["nas01"]);
        assert_eq!(shown.accept().sha256, sign::sha256_hex(SHOWN));
    }

    #[test]
    fn addresses() {
        for (uri, address) in [
            ("https://NAS.Local/b/k?x=1", "https://nas.local:443"),
            ("https://nas:9000/", "https://nas:9000"),
            ("https://[::1]:9000/", "https://[::1]:9000"),
        ] {
            assert_eq!(address_of(&uri.parse().unwrap()), address);
        }
    }
}
