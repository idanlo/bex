//! What Bex decides by itself about a certificate that Windows refuses, and what it leaves to the person.
//!
//! The PCs that Bex is for have no internet, and many of their S3 servers a certificate that Windows can't check. A
//! colleague types the endpoint and the keys, and has to see files. So the first certificate of a server is remembered, for
//! one location and one address, and from then on only that one counts: whoever gets in between later has another one, and
//! is refused before anything was sent. That is what SSH does, and it is worth less than a certificate that Windows trusts:
//! nobody has checked the first one. The person is told once, and can take it back.
//!
//! [`decide`] is the whole rule, and does nothing. [`Keeper`] does what it says for the connections of one location. Both
//! only ever see a certificate that Windows has refused already.
//!
//! Nothing here decides without the person about a server that Windows trusted until now, about a certificate that was
//! withdrawn, or where the person has taken trust back.

use std::{cell::RefCell, collections::HashMap, sync::Arc, time::Duration};

use bex_core::{entry::Time, location::ConnId};
use bex_settings::{
    AcceptedCertificate, Addressing, ByItself, Connection, Connections, FetchedCertificate, Store,
    Trust, UnknownCertificate, VouchedCertificate,
};
use parking_lot::Mutex;

use crate::{
    certificate::{self, ServerCertificate},
    issuer::{self, Missing, Offer, Unfetched},
    problem::Problem,
    sign,
    tls::{Accepted, Links},
    wire::Stop,
};

/// The two settings that decide about certificates which Windows refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// `Settings::unknown_certificate`.
    pub unknown: UnknownCertificate,
    /// `Settings::fetch_certificates`.
    pub fetch: bool,
}

impl Default for Rules {
    /// Bex decides nothing and fetches nothing. A program that wants it otherwise says so: see
    /// [`S3::decide_by`](crate::S3::decide_by).
    fn default() -> Self {
        Self {
            unknown: UnknownCertificate::Ask,
            fetch: false,
        }
    }
}

/// So long fetching by itself may take, all in all. Somebody waits for their files, and on most of these PCs the address
/// leads nowhere.
const PATIENCE: Duration = Duration::from_secs(5);

/// `CERT_TRUST_STATUS`: withdrawn, and distrusted on purpose.
const REVOKED: u32 = 0x4;
const DISTRUSTED: u32 = 0x400_0000;
/// That Windows can't ask whether a certificate was withdrawn.
const UNCHECKED: u32 = 0x40 | 0x100_0000;
/// What Windows may hold against a renewal: that, or that it doesn't know the authority.
const ONLY_UNKNOWN: u32 = UNCHECKED | 0x20 | 0x1_0000 | 0x20_0000;

/// So many certificates Bex fetches by itself for one address while it runs. A server that shows another one each time
/// chooses whom that would ask.
const MOST_FETCHED: usize = 3;

/// What is known at the address that has shown a certificate.
#[derive(Clone, Debug, Default)]
pub(crate) struct Known {
    /// What this location accepts there.
    pub here: Vec<AcceptedCertificate>,
    /// What this location accepts at the other addresses of the same server, and other locations at any of them.
    pub elsewhere: Vec<AcceptedCertificate>,
    /// Windows accepted a certificate there before.
    pub vouched: bool,
    /// The person has taken trust back there.
    pub asks: bool,
    /// The location trusts a file instead of Windows.
    pub has_file: bool,
}

impl Known {
    pub fn at(shown: &ServerCertificate, connection: &Connection, saved: &Connections) -> Self {
        let is_there = same_server(&shown.address, connection, saved);
        let others = saved.connections.iter().filter(|c| c.id != connection.id);
        let all = std::iter::once(connection).chain(others);
        let accepted = all.clone().flat_map(|c| {
            let all = c.accepted.iter().filter(|one| is_there(&one.address));
            all.map(move |one| (c.id == connection.id && one.address == shown.address, one))
        });
        let (here, elsewhere): (Vec<_>, Vec<_>) = accepted.partition(|(is_here, _)| *is_here);
        let only = |all: Vec<(bool, &AcceptedCertificate)>| {
            all.into_iter().map(|(_, one)| one.clone()).collect()
        };
        Self {
            here: only(here),
            elsewhere: only(elsewhere),
            vouched: is_vouched(shown, connection, saved),
            // Whoever takes trust back in one location means the server.
            asks: all.flat_map(|c| &c.ask_at).any(|at| is_there(at)),
            // It can also be the one that a profile or the environment names.
            has_file: connection.trust != Trust::System || shown.evidence.chosen.is_some(),
        }
    }
}

/// Which addresses are the same server as this one, for a location: its endpoint, and all the buckets in front of it.
/// Every bucket has an address of its own, and the server names them: if each counted for itself, whoever gets in between
/// would only have to wait for one that nobody has opened yet.
///
/// Not the endpoint of another location that happens to have such a name: `test.s3.company.local` is another machine than
/// `s3.company.local`.
pub fn same_server(
    address: &str,
    connection: &Connection,
    saved: &Connections,
) -> impl Fn(&str) -> bool {
    let own_of = |c: &Connection| c.endpoint.as_deref().map(crate::certificate_address);
    let own = own_of(connection).unwrap_or_default();
    let is_ours = address == own || is_in_front(address, &own);
    let others: Vec<String> = saved
        .connections
        .iter()
        .filter_map(own_of)
        .filter(|other| *other != own)
        .collect();
    let address = address.to_owned();
    move |other| {
        other == address
            || is_ours
                && (other == own
                    || is_in_front(other, &own) && !others.iter().any(|one| one == other))
    }
}

/// Whether an address is that of a bucket in front of an endpoint: `https://reports.nas:9000`.
fn is_in_front(address: &str, own: &str) -> bool {
    let bucket = || {
        let own = own.strip_prefix("https://")?;
        address.strip_prefix("https://")?.strip_suffix(own)
    };
    !own.is_empty() && bucket().is_some_and(|bucket| bucket.len() > 1 && bucket.ends_with('.'))
}

/// Whether Windows accepted a certificate of this server until now, and this isn't just the same one at a bucket whose
/// name isn't in it: who has its key is the server.
fn is_vouched(shown: &ServerCertificate, connection: &Connection, saved: &Connections) -> bool {
    let is_there = same_server(&shown.address, connection, saved);
    let mut vouched = saved.vouched.iter().filter(|one| is_there(&one.address));
    let is_only_the_name =
        shown.problem == Problem::CertificateName && flags(shown) & !UNCHECKED == 0;
    let is_known = |one: &VouchedCertificate| {
        is_only_the_name && one.sha256 == shown.sha256 && one.address != shown.address
    };
    let mut any = vouched.clone().peekable();
    any.peek().is_some()
        && (saved.vouched_at(&shown.address).next().is_some() || !vouched.any(is_known))
}

/// What to do about a certificate that Windows refuses and nobody has accepted.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::large_enum_variant, reason = "there is one at a time")]
pub(crate) enum Step {
    /// Refuse it, and leave it to the person.
    Ask,
    /// Remember it, and connect.
    Remember,
    /// Remember it in the place of this one, and connect.
    Renew(AcceptedCertificate),
}

pub(crate) fn decide(
    shown: &ServerCertificate,
    known: &Known,
    unknown: UnknownCertificate,
    now: Time,
) -> Step {
    let is_left_to_the_person = unknown != UnknownCertificate::Remember
        || known.asks
        || known.has_file
        || known.vouched
        || is_withdrawn(shown)
        // Without the certificate itself nobody could tell later what was remembered.
        || shown.der().is_none();
    if is_left_to_the_person {
        return Step::Ask;
    }
    let renews = |old: &&AcceptedCertificate| is_renewal(old, shown, now);
    if !known.here.is_empty() {
        let old = known.here.iter().find(renews);
        return old.map_or(Step::Ask, |old| Step::Renew(old.clone()));
    }
    // This address is new, and the server isn't: it has another certificate than it had.
    let has_changed = !known.elsewhere.is_empty()
        && !known.elsewhere.iter().any(|one| one.sha256 == shown.sha256)
        && !known.elsewhere.iter().any(|one| renews(&one));
    if has_changed {
        return Step::Ask;
    }
    Step::Remember
}

/// Everything that Windows holds against a certificate and the ones above it.
fn flags(shown: &ServerCertificate) -> u32 {
    let evidence = &shown.evidence;
    let above = evidence.chain.iter().map(|link| link.trust.0);
    above.fold(evidence.trust.0, |all, one| all | one)
}

/// Whether Windows says that whoever issued it has withdrawn it, or that this PC is told to distrust it. Windows gives one
/// reason for a refusal, and it may be another one, so the flags count too.
///
/// Not a wrong signature: whoever is in between would just make a certificate without one.
fn is_withdrawn(shown: &ServerCertificate) -> bool {
    matches!(shown.code, Some(0x8009_2010 | 0x800B_010C | 0x800B_0111))
        || flags(shown) & (REVOKED | DISTRUSTED) != 0
}

/// Whether a certificate is the next one of the same server: signed with the same key as the one before, for the same names,
/// and with nothing against it but that Windows doesn't know the authority.
///
/// Whoever is in between can send the authority's certificate along, which is no secret. They can't sign with its key.
fn is_renewal(old: &AcceptedCertificate, shown: &ServerCertificate, now: Time) -> bool {
    let is_unknown_only = matches!(
        shown.problem,
        Problem::CertificateUntrusted
            | Problem::CertificateIssuerMissing
            | Problem::CertificateName
    ) && flags(shown) & !ONLY_UNKNOWN == 0;
    let is_valid = shown
        .valid
        .is_some_and(|(from, until)| from <= now && now <= until);
    let names = |certificate: Option<ServerCertificate>| {
        let mut names = certificate?.names;
        for name in &mut names {
            name.make_ascii_lowercase();
        }
        names.sort_unstable();
        let is_known = !names.is_empty() && names.iter().all(|n| n != certificate::UNREADABLE);
        is_known.then_some(names)
    };
    let before = names(ServerCertificate::of(old));
    !old.issuer_key.is_empty()
        && is_unknown_only
        && is_valid
        && before.is_some()
        && before == names(Some(shown.clone()))
        && shown.issuer_key().is_some_and(|key| key == old.issuer_key)
}

/// Hears that something about the certificates of a saved location has changed.
type Tell = dyn Fn(&ConnId) + Send + Sync;

/// What the locations of one Bex have in common.
pub(crate) struct Deciding {
    pub store: Store<Connections>,
    /// Asked anew for each certificate, so that a changed setting counts at once.
    pub rules: Mutex<Arc<dyn Fn() -> Rules + Send + Sync>>,
    /// What each saved location trusts, and what was fetched for it, for everything that is open there, also since before
    /// it was changed. Who changes both that and the store holds this lock meanwhile.
    pub known: Mutex<HashMap<ConnId, (Accepted, Links)>>,
    /// What came of fetching by itself, by the SHA-256 of the server's certificate: each is tried once while Bex runs.
    tried: Mutex<HashMap<String, Result<FetchedCertificate, Unfetched>>>,
    /// How often that was done for each address.
    asked: Mutex<HashMap<String, usize>>,
    /// One at a time for each certificate: whoever opens the same place twice waits for the first.
    fetching: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The locations that a certificate is being fetched for.
    checking: Mutex<HashMap<ConnId, usize>>,
    /// The certificates that were remembered since Bex started, with all that Windows said about them.
    remembered: Mutex<HashMap<String, Arc<ServerCertificate>>>,
    pub tell: Mutex<Option<Arc<Tell>>>,
}

impl Deciding {
    pub fn new(store: Store<Connections>) -> Self {
        Self {
            store,
            rules: Mutex::new(Arc::new(Rules::default)),
            known: Mutex::default(),
            tried: Mutex::default(),
            asked: Mutex::default(),
            fetching: Mutex::default(),
            checking: Mutex::default(),
            remembered: Mutex::default(),
            tell: Mutex::default(),
        }
    }

    fn rules(&self) -> Rules {
        let ask = self.rules.lock().clone();
        ask()
    }

    fn tell(&self, id: &ConnId) {
        let tell = self.tell.lock().clone();
        if let Some(tell) = tell {
            tell(id);
        }
    }

    /// The lists of a saved location, brought up to date with what is saved.
    pub fn lists(&self, id: &ConnId) -> (Accepted, Links) {
        let mut all = self.known.lock();
        // Read under the lock: an older answer must not bring back what somebody has just forgotten.
        self.lists_in(&mut all, id)
    }

    fn lists_in(
        &self,
        all: &mut HashMap<ConnId, (Accepted, Links)>,
        id: &ConnId,
    ) -> (Accepted, Links) {
        let saved = self.store.get();
        let saved = saved.get(id);
        let (accepted, links) = all.entry(id.clone()).or_default();
        accepted.set(saved.map_or_else(Vec::new, |c| c.accepted.clone()));
        links.set(saved.map_or(&[], |c| &c.fetched));
        (accepted.clone(), links.clone())
    }

    pub fn is_checking(&self, id: &ConnId) -> bool {
        self.checking.lock().contains_key(id)
    }

    /// Why nothing was fetched for a certificate, if Bex tried that by itself.
    pub fn unfetched(&self, sha256: &str) -> Option<Unfetched> {
        self.tried.lock().get(sha256)?.as_ref().err().copied()
    }

    /// A certificate that was remembered, as it was when that happened if Bex has not been started since.
    pub fn remembered(&self, one: &AcceptedCertificate) -> Option<Arc<ServerCertificate>> {
        let key = format!("{} {}", one.address, one.sha256);
        let known = self.remembered.lock().get(&key).cloned();
        known.or_else(|| ServerCertificate::of(one).map(Arc::new))
    }
}

/// Whose connections a [`Keeper`] decides about.
#[expect(clippy::large_enum_variant, reason = "there is one at a time")]
enum Of {
    /// A saved location: what is decided is saved with it.
    Saved(ConnId),
    /// One in an open dialog. What is decided is kept here, and saved if the location is.
    Unsaved(Mutex<Connection>),
}

/// What was decided while a location was tested that isn't saved yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Decided {
    /// All certificates that the location accepts now.
    pub accepted: Vec<AcceptedCertificate>,
    /// All certificates of issuers it has now.
    pub fetched: Vec<FetchedCertificate>,
}

thread_local! {
    static REFUSED_BEFORE: RefCell<Option<Arc<ServerCertificate>>> = const { RefCell::new(None) };
}

/// While it is there, this thread connects again because of the certificate that it was refused with, and expects that
/// one: another one at the same address isn't the first there, also if nothing was remembered yet.
pub(crate) struct ComesBack(());

impl ComesBack {
    pub fn after(refused: Arc<ServerCertificate>) -> Self {
        REFUSED_BEFORE.set(Some(refused));
        Self(())
    }

    fn finds_another(shown: &ServerCertificate) -> bool {
        REFUSED_BEFORE.with_borrow(|before| {
            before
                .as_ref()
                .is_some_and(|one| one.address == shown.address && one.sha256 != shown.sha256)
        })
    }
}

impl Drop for ComesBack {
    fn drop(&mut self) {
        REFUSED_BEFORE.set(None);
    }
}

/// Decides for the connections of one location.
pub(crate) struct Keeper {
    all: Arc<Deciding>,
    of: Of,
    accepted: Accepted,
    links: Links,
}

impl std::fmt::Debug for Keeper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keeper")
    }
}

impl Keeper {
    pub fn saved(all: Arc<Deciding>, id: ConnId, accepted: Accepted, links: Links) -> Self {
        Self {
            all,
            of: Of::Saved(id),
            accepted,
            links,
        }
    }

    pub fn unsaved(
        all: Arc<Deciding>,
        connection: Connection,
        accepted: Accepted,
        links: Links,
    ) -> Self {
        Self {
            all,
            of: Of::Unsaved(Mutex::new(connection)),
            accepted,
            links,
        }
    }

    /// The location as it is now. `None` if it was removed.
    fn connection(&self, saved: &Connections) -> Option<Connection> {
        match &self.of {
            Of::Saved(id) => saved.get(id).cloned(),
            Of::Unsaved(connection) => Some(connection.lock().clone()),
        }
    }

    /// The location's id. That of one in an open dialog may be empty.
    fn id(&self) -> ConnId {
        match &self.of {
            Of::Saved(id) => id.clone(),
            Of::Unsaved(connection) => connection.lock().conn_id(),
        }
    }

    /// What was decided for a location that isn't saved, if it was anything.
    pub fn decided(&self, before: &Connection) -> Option<Decided> {
        let Of::Unsaved(connection) = &self.of else {
            return None;
        };
        let now = connection.lock();
        let is_different = now.accepted != before.accepted || now.fetched != before.fetched;
        is_different.then(|| Decided {
            accepted: now.accepted.clone(),
            fetched: now.fetched.clone(),
        })
    }

    /// Whether a certificate that Windows refuses now was accepted before, and that still holds. What Bex has accepted by
    /// itself doesn't once Windows has something to say about it that is for the person to decide.
    pub fn counts(&self, shown: &ServerCertificate) -> bool {
        if self.refuses() {
            return false;
        }
        let Some(one) = self.accepted.find(&shown.address, &shown.sha256) else {
            return false;
        };
        let saved = self.all.store.get();
        let is_left_to_the_person = || {
            // Who has chosen a file since wants what the file says.
            is_withdrawn(shown)
                || shown.evidence.chosen.is_some()
                || self
                    .connection(&saved)
                    .is_none_or(|connection| is_vouched(shown, &connection, &saved))
        };
        one.by_itself.is_none() || !is_left_to_the_person()
    }

    /// Whether the settings let nobody accept a certificate that Windows refuses.
    pub fn refuses(&self) -> bool {
        self.all.rules().unknown == UnknownCertificate::Refuse
    }

    /// Whether everything is known already about a certificate that [`counts`](Self::counts).
    pub fn has_seen(&self, one: &AcceptedCertificate) -> bool {
        let key = format!("{} {}", one.address, one.sha256);
        self.all.remembered.lock().contains_key(&key)
    }

    /// What Windows says now about a certificate that was accepted before Bex was started: for "Copy details".
    pub fn saw(&self, shown: Arc<ServerCertificate>) {
        let key = format!("{} {}", shown.address, shown.sha256);
        self.all.remembered.lock().insert(key, shown);
    }

    /// Whether [`keep`](Self::keep) would accept a certificate. Decides nothing yet: the server has still to prove that it
    /// has the key.
    pub fn would_keep(&self, shown: &ServerCertificate) -> bool {
        let saved = self.all.store.get();
        let Some(connection) = self.connection(&saved) else {
            return false;
        };
        // First the certificate that is missing, if there is one to be had.
        self.offer(shown, &connection, &saved).is_none()
            && !self.lacks_a_link(shown)
            && self.step(shown, &connection, &saved) != Step::Ask
    }

    fn step(
        &self,
        shown: &ServerCertificate,
        connection: &Connection,
        saved: &Connections,
    ) -> Step {
        if !is_own(&shown.address, connection) {
            return Step::Ask;
        }
        let known = Known::at(shown, connection, saved);
        let step = decide(shown, &known, self.all.rules().unknown, Time::now());
        if step == Step::Remember && ComesBack::finds_another(shown) {
            let address = &shown.address;
            log::warn!("{address} shows another certificate than a moment ago");
            return Step::Ask;
        }
        step
    }

    /// Remembers a certificate, if that is what [`decide`] says now. Says whether the connection may be used.
    pub fn keep(&self, shown: &Arc<ServerCertificate>) -> bool {
        if let Of::Saved(_) = &self.of {
            // Another Bex, one that runs as administrator, may have met the server before this one.
            self.all.store.read_again();
        }
        // One after the other: of two servers behind one address, only one can be the first.
        let mut lists = self.all.known.lock();
        if let Of::Saved(id) = &self.of {
            self.all.lists_in(&mut lists, id);
        }
        let saved = self.all.store.get();
        let Some(connection) = self.connection(&saved) else {
            return false;
        };
        let is_there =
            |one: &AcceptedCertificate| one.address == shown.address && one.sha256 == shown.sha256;
        if connection.accepted.iter().any(is_there) {
            drop(lists);
            return self.counts(shown);
        }
        let step = self.step(shown, &connection, &saved);
        let (new, old) = match &step {
            Step::Ask => return false,
            Step::Remember => (shown.remember(ByItself::First), None),
            Step::Renew(old) => (shown.remember(ByItself::Renewed), Some(old)),
        };
        let change = |connection: &mut Connection| {
            connection.accepted.retain(|one| Some(one) != old);
            connection.accepted.push(new.clone());
        };
        match &self.of {
            Of::Saved(id) => {
                self.all.store.update(|all| {
                    let mut all = all.connections.iter_mut();
                    if let Some(connection) = all.find(|c| c.id == id.as_str()) {
                        change(connection);
                    }
                });
                self.all.lists_in(&mut lists, id);
            }
            Of::Unsaved(connection) => {
                let mut connection = connection.lock();
                change(&mut connection);
                self.accepted.set(connection.accepted.clone());
            }
        }
        drop(lists);
        self.saw(shown.clone());
        if let Of::Saved(id) = &self.of {
            self.all.store.flush();
            self.all.tell(id);
        }
        true
    }

    /// What to fetch before anybody decides about a certificate: what is [`wanted`](Self::wanted), if nobody has tried yet.
    fn offer(
        &self,
        shown: &ServerCertificate,
        connection: &Connection,
        saved: &Connections,
    ) -> Option<Offer> {
        let offer = self.wanted(shown, connection, saved)?;
        let is_open = match self.all.tried.lock().get(&shown.sha256) {
            None => {
                let asked = self.all.asked.lock().get(&shown.address).copied();
                asked.unwrap_or_default() < MOST_FETCHED
            }
            Some(Ok(one)) => issuer::der(one).is_some_and(|der| !self.links.has(&der)),
            Some(Err(_)) => false,
        };
        is_open.then_some(offer)
    }

    /// Whether the certificate that is missing was fetched, but only after this one had been judged.
    fn lacks_a_link(&self, shown: &ServerCertificate) -> bool {
        let is_missing = matches!(shown.missing(), Some(Missing::At(offer))
            if shown.der() == Some(&offer.below));
        let tried = self.all.tried.lock().get(&shown.sha256).cloned();
        let link = tried.and_then(|result| issuer::der(&result.ok()?));
        is_missing
            && link.is_some_and(|der| {
                let sha256 = sign::sha256_hex(&der);
                self.links.has(&der) && !shown.evidence.fetched.iter().any(|o| o.sha256 == sha256)
            })
    }

    /// The certificate of an issuer that the server leaves out, if the settings let Bex fetch it by itself and the server's
    /// own certificate says where it is.
    fn wanted(
        &self,
        shown: &ServerCertificate,
        connection: &Connection,
        saved: &Connections,
    ) -> Option<Offer> {
        let is_wanted = self.all.rules().fetch
            && is_own(&shown.address, connection)
            && !Known::at(shown, connection, saved).asks;
        let Some(Missing::At(offer)) = is_wanted.then(|| shown.missing()).flatten() else {
            return None;
        };
        // Only what the server's own certificate names. Further up it would be a second request, to whoever the first
        // answer names.
        (shown.der() == Some(&offer.below)).then_some(offer)
    }

    /// Whether a certificate that was refused because its issuer's was still to be fetched would not be refused like that
    /// any more, because another connection has seen to it meanwhile. Then this one lost a race, and connects again.
    ///
    /// That trusts nothing. All that comes of it is a new connection, whose certificate is judged from the start like any
    /// other: by Windows, now with what was fetched, and then by [`decide`] with what is known by then. Nothing is taken
    /// over from here, and the certificate that is asked about here isn't accepted here. If the server shows another one
    /// by then, it is refused as changed: by `decide`, if the first was remembered, and by [`ComesBack`] if not yet.
    ///
    /// It can't go round in circles either: `Client::run` asks once for each request, and the next refusal stands. And it
    /// fetches nothing, so the limit for each address holds.
    fn was_overtaken(&self, shown: &ServerCertificate) -> bool {
        self.lacks_a_link(shown) || self.counts(shown) || self.would_keep(shown)
    }

    /// Fetches what is missing above a certificate that was just refused, without being asked: one request, once for each
    /// certificate while Bex runs. Says whether it is worth connecting again. Blocks for some seconds at most.
    pub fn mend(&self, shown: &ServerCertificate, proxy: Option<ureq::Proxy>, stop: &Stop) -> bool {
        let saved = self.all.store.get();
        let Some(connection) = self.connection(&saved) else {
            return false;
        };
        if self.wanted(shown, &connection, &saved).is_none() {
            return false;
        }
        let Some(offer) = self.offer(shown, &connection, &saved) else {
            return self.was_overtaken(shown);
        };
        let id = self.id();
        let _checking = Checking::begin(&self.all, &id);
        let fetching = {
            let mut all = self.all.fetching.lock();
            all.entry(shown.sha256.clone()).or_default().clone()
        };
        let Ok(_alone) = stop.lock(&fetching) else {
            return false;
        };
        let before = self.all.tried.lock().get(&shown.sha256).cloned();
        let result = match before {
            Some(result) => result,
            None => {
                // Looked at and counted in one go: connections with different certificates come here at the same time.
                let may_ask = {
                    let mut asked = self.all.asked.lock();
                    let count = asked.entry(shown.address.clone()).or_default();
                    let may_ask = *count < MOST_FETCHED;
                    *count += usize::from(may_ask);
                    may_ask
                };
                if !may_ask {
                    return self.was_overtaken(shown);
                }
                let result = issuer::fetch(&offer, proxy, &stop.clone().within(PATIENCE));
                if stop.is_set() {
                    // Somebody went elsewhere. That says nothing about the address.
                    return false;
                }
                let result = result.map(|one| FetchedCertificate {
                    by_itself: true,
                    ..one
                });
                let mut tried = self.all.tried.lock();
                tried.insert(shown.sha256.clone(), result.clone());
                result
            }
        };
        if let Ok(one) = result {
            self.keep_link(one);
        }
        true
    }

    fn keep_link(&self, one: FetchedCertificate) {
        let mut lists = self.all.known.lock();
        match &self.of {
            Of::Saved(id) => {
                self.all.store.update(|all| {
                    let mut all = all.connections.iter_mut();
                    if let Some(connection) = all.find(|c| c.id == id.as_str()) {
                        issuer::keep(&mut connection.fetched, one);
                    }
                });
                self.all.lists_in(&mut lists, id);
            }
            Of::Unsaved(connection) => {
                let mut connection = connection.lock();
                issuer::keep(&mut connection.fetched, one);
                self.links.set(&connection.fetched);
            }
        }
    }
}

/// While it is there, the location says that its certificate is being checked.
struct Checking<'a>(&'a Deciding, &'a ConnId);

impl<'a> Checking<'a> {
    fn begin(all: &'a Deciding, id: &'a ConnId) -> Self {
        *all.checking.lock().entry(id.clone()).or_default() += 1;
        all.tell(id);
        Self(all, id)
    }
}

impl Drop for Checking<'_> {
    fn drop(&mut self) {
        let Self(all, id) = *self;
        {
            let mut checking = all.checking.lock();
            if let Some(count) = checking.get_mut(id) {
                *count -= 1;
                if *count == 0 {
                    checking.remove(id);
                }
            }
        }
        all.tell(id);
    }
}

/// Whether an address is the endpoint that the person typed, or a bucket in front of it where the location asks for that.
/// Whatever else a connection leads to, somebody else has named.
fn is_own(address: &str, connection: &Connection) -> bool {
    let Some(endpoint) = &connection.endpoint else {
        return false;
    };
    let own = crate::certificate_address(endpoint);
    let has_buckets_in_front = connection.addressing == Addressing::VirtualHost;
    !own.is_empty() && (address == own || has_buckets_in_front && is_in_front(address, &own))
}

#[cfg(test)]
mod tests;
