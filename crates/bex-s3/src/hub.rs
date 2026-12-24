//! The saved connections, opened when they are needed.

use std::{
    collections::HashMap,
    fmt::Write as _,
    hash::{BuildHasher, RandomState},
    sync::Arc,
    time::Duration,
};

use bex_core::{
    backend::Backends,
    error::{Error, Result},
    job::Cancel,
    location::{ConnId, Location, Scheme},
};
use bex_platform::{Secret, Secrets};
use bex_settings::{
    AcceptedCertificate, Connection, Connections, FetchedCertificate, Proxy, SignIn, Store,
};
use parking_lot::Mutex;

use crate::{
    aws_files::Surroundings,
    certificate::ServerCertificate,
    client::{Call, Client, Teller},
    decide::{Decided, Deciding, Keeper, Rules},
    evidence::Evidence,
    issuer::{self, MOST_IN_A_ROW, Missing, Offer, Unfetched},
    parts::Pending,
    place::{Access, Place, Shared},
    problem::{Action, Fault, Problem},
    proxy, proxy_secret_name, secret_name,
    tls::{Accepted, Links, Vouched},
    wire::Stop,
};

/// The S3 connections of this Bex. One for the whole program; clones are the same.
///
/// ```no_run
/// # use std::sync::Arc;
/// # use bex_core::{backend::Backends, location::Location};
/// # use bex_platform::Services;
/// # use bex_settings::DataFolder;
/// let backends = Backends::new();
/// let s3 = bex_s3::S3::new(DataFolder::open().store(), Services::new().secrets);
/// s3.register(&backends);
/// // On a worker thread:
/// let at = s3.resolve(&Location::parse("s3://backups-prod/nightly/").unwrap());
/// let entry = backends.for_location(&at)?.stat(&at)?;
/// # Ok::<(), bex_core::error::Error>(())
/// ```
#[derive(Clone)]
pub struct S3(Arc<Hub>);

/// Gets the connection, and whether its server is busy.
type TellBusy = Box<dyn Fn(&ConnId, bool) + Send + Sync>;

/// See [`S3::when_busy`].
struct OnBusy {
    after: Duration,
    tell: TellBusy,
}

/// So long a test of a connection may take. Somebody waits for it, with a button "Add anyway" if it fails.
const TEST_PATIENCE: Duration = Duration::from_secs(25);
/// The same for looking at a server again, after a certificate was fetched for it.
const LOOK_PATIENCE: Duration = Duration::from_secs(15);

struct Hub {
    store: Store<Connections>,
    secrets: Arc<dyn Secrets>,
    around: Surroundings,
    open: Mutex<HashMap<ConnId, (Connection, Arc<Shared>)>>,
    /// Who decides about certificates that Windows refuses, and what each location knows about them.
    deciding: Arc<Deciding>,
    /// Of all connections, saved or not.
    pending: Arc<Pending>,
    on_busy: Mutex<Option<Arc<OnBusy>>>,
    clock_error: i64,
}

/// What a test of a connection found.
#[derive(Clone, Debug, PartialEq)]
pub struct Tested {
    /// What the keys may do in the bucket. Nothing is known without a bucket.
    pub access: Access,
    /// How many buckets there are, if the connection has none of its own.
    pub buckets: Option<usize>,
    /// Where the bucket is. Save it with the connection, to spare each start a detour.
    pub region: String,
    /// "Connected. The bucket is readable. …"
    pub text: String,
    /// What Bex has decided about the server's certificate by itself. Save it with the location.
    pub decided: Option<Decided>,
}

/// What came of [`S3::fetch`].
#[derive(Clone, Debug, PartialEq)]
pub struct Fetched {
    /// What was fetched, to be saved with the location. It trusts nothing.
    pub certificates: Vec<FetchedCertificate>,
    /// Why the last one wasn't fetched, if it wasn't.
    pub failed: Option<Unfetched>,
    /// What this PC says to the server now. `None` if nothing was fetched.
    pub verdict: Option<Verdict>,
}

/// What this PC says to a server's certificate.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// It is trusted.
    Trusted,
    /// It is refused all the same. With [`ServerCertificate::missing`], another certificate is missing.
    Refused(Arc<ServerCertificate>),
    /// The server couldn't be reached to find out.
    Unknown,
}

/// Why a test of a connection failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    /// What is wrong.
    pub problem: Problem,
    /// What to tell the person.
    pub text: String,
    /// With the words of the server or the system, for the log and for people who want to know.
    pub error: Error,
    /// The server's certificate, if that is what was refused. See [`ServerCertificate::accept`].
    pub certificate: Option<Arc<ServerCertificate>>,
    /// How far the connection got, if there is no encryption for another reason.
    pub evidence: Option<Arc<Evidence>>,
    /// As in [`Tested`]: the server can say no after its certificate was accepted.
    pub decided: Option<Box<Decided>>,
}

impl S3 {
    /// Quick: reads nothing but what `store` has in memory.
    pub fn new(store: Store<Connections>, secrets: Arc<dyn Secrets>) -> Self {
        Self::with(store, secrets, Surroundings::real(), 0)
    }

    /// The same with a clock that is wrong by so many seconds. For tests of what the server says to that.
    #[doc(hidden)]
    pub fn with_clock_error(
        store: Store<Connections>,
        secrets: Arc<dyn Secrets>,
        seconds: i64,
    ) -> Self {
        Self::with(store, secrets, Surroundings::real(), seconds)
    }

    pub(crate) fn with(
        store: Store<Connections>,
        secrets: Arc<dyn Secrets>,
        around: Surroundings,
        clock_error: i64,
    ) -> Self {
        Self(Arc::new(Hub {
            deciding: Arc::new(Deciding::new(store.clone())),
            store,
            secrets,
            around,
            open: Mutex::default(),
            pending: Arc::default(),
            on_busy: Mutex::default(),
            clock_error,
        }))
    }

    /// How to decide about certificates that Windows refuses, from now on. `rules` is asked for each of them, on the thread
    /// that connects, and has to be quick. Until this is called Bex decides nothing by itself, and fetches nothing.
    pub fn decide_by(&self, rules: impl Fn() -> Rules + Send + Sync + 'static) {
        *self.0.deciding.rules.lock() = Arc::new(rules);
    }

    /// The same as [`decide_by`](Self::decide_by) says now.
    pub fn rules(&self) -> Rules {
        let rules = self.0.deciding.rules.lock().clone();
        rules()
    }

    /// Calls `tell` when Bex has remembered a certificate for a saved location by itself, and when
    /// [`is_checking`](Self::is_checking) has changed. On the thread that connects, so it has to be quick. There is one such
    /// listener; the last one counts.
    pub fn when_decided(&self, tell: impl Fn(&ConnId) + Send + Sync + 'static) {
        *self.0.deciding.tell.lock() = Some(Arc::new(tell));
    }

    /// Whether Bex is fetching a certificate for this location by itself, or waiting for that. One that is being tested
    /// before it is saved has an empty id. Quick.
    pub fn is_checking(&self, id: &ConnId) -> bool {
        self.0.deciding.is_checking(id)
    }

    /// Why Bex could not fetch by itself what is missing above this certificate of a server. `None` if it hasn't tried.
    /// Quick.
    pub fn unfetched(&self, shown: &ServerCertificate) -> Option<Unfetched> {
        self.0.deciding.unfetched(&shown.sha256)
    }

    /// A certificate that a location accepts, with all that is still known about it. `None` if only its fingerprint is.
    /// Quick.
    pub fn remembered(&self, one: &AcceptedCertificate) -> Option<Arc<ServerCertificate>> {
        self.0.deciding.remembered(one)
    }

    /// Makes `s3://` locations work everywhere.
    pub fn register(&self, backends: &Backends) {
        let this = self.clone();
        backends.register(Scheme::S3, move |at, _| Ok(Arc::new(this.place(at)?)));
    }

    /// Calls `tell` with `true` when the server of a saved connection has answered nothing but "come back later" for
    /// `after`, and with `false` when that is over: it did answer, or nobody is asking any more. On the thread that asks,
    /// so `tell` has to be quick. There is one such listener; the last one counts.
    ///
    /// Requests go on trying for some minutes by themselves. This is for "S3 is busy. Still trying…".
    pub fn when_busy(&self, after: Duration, tell: impl Fn(&ConnId, bool) + Send + Sync + 'static) {
        let tell = Box::new(tell);
        *self.0.on_busy.lock() = Some(Arc::new(OnBusy { after, tell }));
        for (conn, (_, shared)) in &*self.0.open.lock() {
            self.listen(conn, shared);
        }
    }

    fn listen(&self, conn: &ConnId, shared: &Shared) {
        if let Some(on_busy) = self.0.on_busy.lock().clone() {
            let conn = conn.clone();
            shared.client.tell_when_busy(Arc::new(Teller {
                after: on_busy.after,
                tell: Box::new(move |busy| (on_busy.tell)(&conn, busy)),
            }));
        }
    }

    /// The saved connections, in the order of the navigation pane. Quick.
    pub fn connections(&self) -> Arc<Connections> {
        self.0.store.get()
    }

    /// Finds the saved connection for a location that was typed as `s3://bucket/…`: the one for that bucket, or one for
    /// all buckets that has it in its list. A single connection for all buckets gets those too that aren't known yet.
    ///
    /// Returns the location as it is if there is none, or if it has one already. Also if several connections for all
    /// buckets could be meant: then only the person knows. Quick, and asks no server.
    pub fn resolve(&self, at: &Location) -> Location {
        match at {
            Location::S3 { conn, bucket, .. } if conn.is_unresolved() && !bucket.is_empty() => {
                let all = self.connections();
                let own = all.connections.iter().find(|c| *c.bucket == **bucket);
                own.or_else(|| self.for_all_buckets(&all, bucket))
                    .map_or_else(|| at.clone(), |c| at.with_conn(&c.conn_id()))
            }
            _ => at.clone(),
        }
    }

    fn for_all_buckets<'a>(&self, all: &'a Connections, bucket: &str) -> Option<&'a Connection> {
        let general: Vec<_> = all
            .connections
            .iter()
            .filter(|c| c.bucket.is_empty())
            .collect();
        let open = self.0.open.lock();
        let has = |c: &&&Connection| {
            let open = open.get(&c.conn_id());
            open.is_some_and(|(_, shared)| shared.has_listed(bucket))
        };
        let having: Vec<_> = general.iter().filter(has).collect();
        match (having.as_slice(), general.as_slice()) {
            ([one], _) => Some(**one),
            ([], [only]) => Some(only),
            _ => None,
        }
    }

    /// Waits until everything that goes on in the background has ended, at most so long, and says whether it has: parts
    /// of cancelled uploads are being removed from their servers. Call it before the program ends, or they stay there
    /// and cost money. Returns at once when there is nothing.
    pub fn settle(&self, most: Duration) -> bool {
        self.0.pending.wait(most)
    }

    /// Opens a location. Quick, and says nothing about whether it can be reached. Fails if no saved connection has it.
    pub fn place(&self, at: &Location) -> Result<Place> {
        let resolved = self.resolve(at);
        let Location::S3 { conn, bucket, .. } = &resolved else {
            return Err(Error::unsupported().at(at));
        };
        let all = self.connections();
        let connection = all.get(conn).ok_or_else(|| {
            let why = format!("no saved S3 location has the bucket {bucket}");
            Error::from(Fault::new(Problem::Settings, why)).at(at)
        })?;
        let mut open = self.0.open.lock();
        let shared = match open.get(conn) {
            Some((with, shared)) if is_as_it_was(with, connection) => {
                if with.accepted != connection.accepted || with.fetched != connection.fetched {
                    // Another Bex may have changed them on the disk.
                    self.0.deciding.lists(conn);
                }
                shared.clone()
            }
            _ => {
                let known = self.0.deciding.lists(conn);
                let (accepted, links) = known.clone();
                let keeper = Keeper::saved(self.0.deciding.clone(), conn.clone(), accepted, links);
                let shared = self.shared(
                    connection,
                    None,
                    Some(self.vouched(connection)),
                    known,
                    Some(keeper),
                );
                self.listen(conn, &shared);
                open.insert(conn.clone(), (connection.clone(), shared.clone()));
                shared
            }
        };
        Ok(Place::new(shared, bucket.clone()))
    }

    /// Remembers what Windows accepts at a saved location. That trusts nothing: see [`Connections::vouched`].
    fn vouched(&self, connection: &Connection) -> Vouched {
        let store = self.0.store.clone();
        // Amazon's certificates are nobody's to decide about, and each bucket there has an address of its own.
        let is_ours = connection.endpoint.is_some();
        Vouched(Arc::new(move |address, sha256| {
            // Asked for every connection, so it must cost nothing when there is nothing new.
            if is_ours && !store.get().vouched_at(address).any(|one| one == sha256) {
                store.update(|all| all.vouch(address, sha256));
            }
        }))
    }

    fn shared(
        &self,
        connection: &Connection,
        typed: Option<Secret>,
        vouched: Option<Vouched>,
        (accepted, links): (Accepted, Links),
        keeper: Option<Keeper>,
    ) -> Arc<Shared> {
        let hub = &self.0;
        Arc::new(Shared::new(Client::new(
            connection.clone(),
            typed,
            hub.secrets.clone(),
            hub.around.clone(),
            hub.pending.clone(),
            (accepted, links, vouched),
            keeper.map(Arc::new),
            hub.clock_error,
        )))
    }

    /// Opens a connection that isn't saved, for the bucket it names. `secret` is for [`SignIn::AccessKey`]. Quick.
    ///
    /// What Bex decides about its certificate counts for this place only: see [`Tested::decided`].
    pub fn unsaved(&self, connection: &Connection, secret: Option<Secret>) -> Place {
        self.of_its_own(connection, secret, true)
    }

    /// `decides`: whether Bex may decide about its certificate by itself.
    fn of_its_own(&self, connection: &Connection, secret: Option<Secret>, decides: bool) -> Place {
        let connection = tidy(connection.clone());
        let bucket = connection.bucket.as_str().into();
        // Of its own: what is trusted in an open dialog counts for nobody else before it is saved.
        let known = (
            Accepted::new(connection.accepted.clone()),
            Links::new(&connection.fetched),
        );
        let keeper = decides.then(|| {
            let (accepted, links) = known.clone();
            Keeper::unsaved(self.0.deciding.clone(), connection.clone(), accepted, links)
        });
        // Also before it is saved: the next certificate there must not be taken for the first.
        let vouched = decides.then(|| self.vouched(&connection));
        Place::new(
            self.shared(&connection, secret, vouched, known, keeper),
            bucket,
        )
    }

    /// Adds a connection, or changes the one with the same id. An empty id gets a new one. Returns it as it was saved:
    /// addresses are completed, and spaces around them removed.
    ///
    /// `secret` is for [`SignIn::AccessKey`]; `None` keeps the one that is saved. Blocks for some milliseconds, because
    /// secrets go to Windows. `AlreadyExists` if another connection has the name.
    ///
    /// The password of a proxy, `http://user:password@proxy:8080`, goes to Windows too. The address is saved as
    /// `http://user@proxy:8080`, and keeps its password for as long as it stays like that. An endpoint can't have a
    /// sign-in, and is refused.
    pub fn save(&self, connection: Connection, secret: Option<&Secret>) -> Result<Connection> {
        let mut connection = tidy(connection);
        if connection
            .endpoint
            .as_ref()
            .is_some_and(|e| e.contains('@'))
        {
            let why = "an endpoint can't have a user or a password";
            return Err(Fault::new(Problem::Settings, why).into());
        }
        let all = self.connections();
        let is_taken = all
            .connections
            .iter()
            .any(|c| c.id != connection.id && c.name.eq_ignore_ascii_case(&connection.name));
        if is_taken || connection.name.is_empty() {
            let why = "the name is missing or belongs to another S3 location";
            return Err(Fault::new(Problem::AlreadyExists, why).into());
        }
        if connection.id.is_empty() {
            connection.id = format!("{:016x}", RandomState::new().hash_one(&connection.name));
        }
        let name = secret_name(&connection.id);
        match (&connection.sign_in, secret) {
            (SignIn::AccessKey(_), Some(secret)) => self.0.secrets.set(&name, secret)?,
            (SignIn::AccessKey(_), None) => {}
            _ => {
                // One from before. It's only untidy if it stays.
                self.forget(&name);
            }
        }
        let name = proxy_secret_name(&connection.id);
        let password = match &mut connection.proxy {
            Proxy::Url(address) => {
                let (bare, password) = proxy::split_password(address);
                *address = bare;
                password
            }
            _ => None,
        };
        let old = all.get(&connection.conn_id());
        match password {
            Some(password) => self.0.secrets.set(&name, &Secret::new(password))?,
            None if old.is_some_and(|old| old.proxy == connection.proxy) => {}
            // It was for another proxy or another person.
            None => self.forget(&name),
        }
        log_accepted(old, &connection);
        self.0.store.update(|all| {
            let old = all.connections.iter_mut().find(|c| c.id == connection.id);
            match old {
                Some(old) => *old = connection.clone(),
                None => all.connections.push(connection.clone()),
            }
        });
        // Before the next connection of a copy that is running.
        self.0.deciding.lists(&connection.conn_id());
        // Its keys may have changed without anything else.
        self.0.open.lock().remove(&connection.conn_id());
        Ok(connection)
    }

    /// The last certificate that a location's server showed and that was refused: what to show the person, and to accept
    /// with [`accept`](Self::accept). Quick.
    pub fn refused_certificate(&self, id: &ConnId) -> Option<Arc<ServerCertificate>> {
        let open = self.0.open.lock();
        open.get(id)?.1.client.refused_certificate()
    }

    /// The last connection to a location's server that could not be encrypted, for another reason than its certificate.
    /// Quick.
    pub fn unencrypted(&self, id: &ConnId) -> Option<Arc<Evidence>> {
        let open = self.0.open.lock();
        open.get(id)?.1.client.unencrypted()
    }

    /// Accepts a certificate for a saved location, at the address that showed it and nowhere else. Only for one that a
    /// person has seen and decided about.
    pub fn accept(&self, id: &ConnId, certificate: &ServerCertificate) -> Result<Connection> {
        let accepted = certificate.accept();
        self.alter(id, |connection| {
            connection.accepted.retain(|old| !is_same(old, &accepted));
            connection.ask_at.retain(|at| *at != accepted.address);
            connection.accepted.push(accepted.clone());
        })
    }

    /// Takes that back, or what Bex has remembered by itself. From the next request on, also of what is running, the
    /// certificate is refused again unless Windows trusts it by now. Its connections end, and at this address the location
    /// asks from now on, whatever the settings say: who takes trust back doesn't want it given again behind their back.
    pub fn forget_accepted(
        &self,
        id: &ConnId,
        accepted: &AcceptedCertificate,
    ) -> Result<Connection> {
        self.alter(id, |connection| {
            connection.accepted.retain(|old| !is_same(old, accepted));
            ask_at(connection, &accepted.address);
        })
    }

    /// Ends what is open to the saved locations that trust a certificate which Windows refuses. For when the settings let
    /// that count no longer: the connections would notice at their next use, and until then nobody could tell. Returns the
    /// locations. Quick, but for the last one that uses a connection, which closes it.
    pub fn end_accepted(&self) -> Vec<ConnId> {
        let saved = self.connections();
        let trusts = |id: &ConnId| saved.get(id).is_some_and(|c| !c.accepted.is_empty());
        // They close after the lock was given back.
        let ended: Vec<_> = {
            let mut open = self.0.open.lock();
            open.extract_if(|id, _| trusts(id)).collect()
        };
        ended.into_iter().map(|(id, _)| id).collect()
    }

    /// The person has read that Bex remembered this certificate. See [`Connection::told`].
    pub fn told(&self, id: &ConnId, sha256: &str) {
        self.0.store.update(|all| {
            let mut all = all.connections.iter_mut();
            if let Some(connection) = all.find(|c| c.id == id.as_str()) {
                connection.told.retain(|one| one != sha256);
                if connection.told.len() >= MOST_TOLD {
                    connection.told.remove(0);
                }
                connection.told.push(sha256.into());
            }
        });
    }

    /// Changes the certificates of a saved location. In one step: a connection that is being made may change them too.
    fn alter(&self, id: &ConnId, change: impl FnOnce(&mut Connection)) -> Result<Connection> {
        let (mut before, mut after) = (None, None);
        self.0.store.update(|all| {
            let mut all = all.connections.iter_mut();
            if let Some(connection) = all.find(|c| c.id == id.as_str()) {
                before = Some(connection.clone());
                change(connection);
                after = Some(connection.clone());
            }
        });
        let gone = || Error::from(Fault::new(Problem::Settings, "the location is gone"));
        let after = after.ok_or_else(gone)?;
        log_accepted(before.as_ref(), &after);
        // Before the next connection of a copy that is running.
        self.0.deciding.lists(id);
        self.0.open.lock().remove(id);
        Ok(after)
    }

    /// Fetches the certificate that a server leaves out, from the server that `offer` names, and looks whether that one is
    /// trusted now. Only for an offer that a person has seen and pressed for: nothing in here calls it.
    ///
    /// If one more is missing above it, that is fetched too, but only from the same server, and only for the certificate
    /// that the person has seen. Anybody else is another offer: see [`Verdict::Refused`].
    ///
    /// Saves nothing. Blocks for as long as both servers take.
    pub fn fetch(&self, connection: &Connection, offer: &Offer, cancel: &Cancel) -> Fetched {
        let mut connection = tidy(connection.clone());
        let mut fetched = Fetched {
            certificates: Vec::new(),
            failed: None,
            verdict: None,
        };
        let stop = Stop::here().and(cancel);
        let mut next = offer.clone();
        for _ in 0..MOST_IN_A_ROW {
            let result = self
                .of_its_own(&connection, None, false)
                .client()
                .proxy(&stop)
                .map_err(|_| Unfetched::Unreachable)
                .and_then(|proxy| issuer::fetch(&next, proxy, &stop));
            match result {
                Ok(one) => {
                    issuer::keep(&mut connection.fetched, one.clone());
                    fetched.certificates.push(one);
                }
                Err(why) => {
                    fetched.failed = Some(why);
                    return fetched;
                }
            }
            let looking = Call::test(&stop.clone().within(LOOK_PATIENCE));
            // A connection of its own, which knows what was just fetched. The question is what this PC says, not Bex.
            let place = self.of_its_own(&connection, None, false);
            let verdict = match place.client().look(&looking, &offer.address) {
                Ok(()) => Verdict::Trusted,
                Err(fault) => match fault.certificate {
                    Some(shown) => Verdict::Refused(shown),
                    None => Verdict::Unknown,
                },
            };
            let more = match &verdict {
                Verdict::Refused(shown) if shown.sha256 == offer.shown => shown.missing(),
                _ => None,
            };
            fetched.verdict = Some(verdict);
            match more {
                Some(Missing::At(more))
                    if more.source.is_at(&offer.source) && more.below != next.below =>
                {
                    next = more;
                }
                _ => return fetched,
            }
        }
        fetched
    }

    /// Saves what was fetched for a location. Copies that are running know it from their next connection on.
    pub fn keep_fetched(
        &self,
        id: &ConnId,
        certificates: Vec<FetchedCertificate>,
    ) -> Result<Connection> {
        self.alter(id, |connection| {
            for one in certificates {
                issuer::keep(&mut connection.fetched, one);
            }
        })
    }

    /// Forgets a certificate that was fetched for a location. Unless Windows has it by now, a server that leaves it out is
    /// refused from the next connection on, and Bex doesn't fetch it again without being asked.
    pub fn forget_fetched(&self, id: &ConnId, one: &FetchedCertificate) -> Result<Connection> {
        self.alter(id, |connection| {
            connection.fetched.retain(|old| old != one);
            let address = connection.endpoint.as_deref();
            let address = address.map(crate::certificate_address).unwrap_or_default();
            ask_at(connection, &address);
        })
    }

    /// Removes a secret that isn't needed any more. It's only untidy if it stays.
    fn forget(&self, name: &str) {
        if let Err(e) = self.0.secrets.delete(name) {
            log::debug!("can't remove the secret {name}: {e}");
        }
    }

    /// Forgets a connection and its secrets. The bucket stays as it is. Blocks like [`save`](Self::save).
    pub fn remove(&self, id: &ConnId) -> Result<()> {
        self.0.store.update(|all| all.remove(id));
        self.0.open.lock().remove(id);
        let lists = self.0.deciding.known.lock().remove(id);
        if let Some((accepted, links)) = lists {
            accepted.set(Vec::new());
            links.set(&[]);
        }
        self.forget(&proxy_secret_name(id.as_str()));
        self.0.secrets.delete(&secret_name(id.as_str()))
    }

    /// The profiles of this person's `.aws` files, for the list to choose from. Blocks: reads the disk.
    pub fn profiles(&self) -> Result<Vec<String>> {
        let profiles = self.0.around.profiles().map_err(Error::other)?;
        Ok(profiles.names().to_vec())
    }

    /// Tries a connection before it is saved: whether the server is there, the keys are right, and what they may do.
    /// Leaves nothing behind but which certificate Windows accepted there. Blocks: some 10 seconds if the server is silent, and never longer than 25 seconds, also when
    /// it is busy or slow.
    ///
    /// Without `secret`, the one saved for the connection's id is used.
    pub fn test(
        &self,
        connection: &Connection,
        secret: Option<Secret>,
        cancel: &Cancel,
    ) -> Result<Tested, Refused> {
        let connection = tidy(connection.clone());
        let place = self.unsaved(&connection, secret);
        let result = place.test(&Stop::here().and(cancel).within(TEST_PATIENCE));
        let decided = place.client().keeper();
        let decided = decided.and_then(|keeper| keeper.decided(&connection));
        let result = result.map(|tested| Tested {
            decided: decided.clone(),
            ..tested
        });
        result.map_err(|(fault, action)| Refused {
            decided: decided.map(Box::new),
            problem: fault.problem,
            text: fault
                .problem
                .explain(&connection, &connection.bucket, action),
            certificate: fault.certificate.clone(),
            evidence: fault.evidence.clone(),
            error: fault.into(),
        })
    }
}

impl Place {
    pub(crate) fn test(&self, stop: &Stop) -> Result<Tested, (Fault, Action)> {
        let connection = self.connection();
        let client = self.client();
        let call = Call::test(stop);
        let bucket = connection.bucket.as_str();
        let clearer = |fault: Fault| {
            let is_tls = matches!(
                fault.problem,
                Problem::Tls | Problem::Disconnected | Problem::NotS3
            );
            // One that knows encryption leaves a plain question unanswered, and the person waiting.
            let speaks_tls = fault.evidence.as_ref().is_some_and(|e| e.speaks_tls());
            if is_tls && !speaks_tls && client.speaks_plain_http(&call) {
                return Fault {
                    problem: Problem::PlainHttp,
                    ..fault
                };
            }
            fault
        };
        if bucket.is_empty() {
            let buckets = client
                .list_buckets(&call)
                .map_err(|fault| (clearer(fault), Action::ListBuckets))?
                .len();
            return Ok(Tested {
                access: Access::default(),
                buckets: Some(buckets),
                region: client.region("", stop).unwrap_or_default(),
                text: match buckets {
                    1 => format!("{} There is 1 bucket.", connected(connection)),
                    _ => format!("{} There are {buckets} buckets.", connected(connection)),
                },
                decided: None,
            });
        }
        let folder = match connection.location() {
            Location::S3 { key, .. } => key,
            _ => "".into(),
        };
        let access = self
            .access(&call, &bucket.into(), &folder)
            .map_err(|fault| (clearer(fault), Action::List))?;
        Ok(Tested {
            access,
            buckets: None,
            region: client
                .region(bucket, stop)
                .map_err(|fault| (fault, Action::List))?,
            text: describe(access, connection),
            decided: None,
        })
    }
}

/// Whoever reads "Connected" must not take it for "and nobody else can read it".
fn connected(connection: &Connection) -> &'static str {
    match &connection.endpoint {
        Some(endpoint) if endpoint.to_ascii_lowercase().starts_with("http://") => {
            "Connected, without encryption."
        }
        _ => "Connected.",
    }
}

/// The sentence for a successful test.
fn describe(access: Access, connection: &Connection) -> String {
    let who = match &connection.sign_in {
        SignIn::Profile(_) => "for this profile",
        SignIn::None => "without signing in",
        _ => "for this access key",
    };
    let mut text = format!(
        "{} {}",
        connected(connection),
        if access.read == Some(false) {
            "The bucket can be listed, but its objects can't be opened."
        } else {
            "The bucket is readable."
        }
    );
    // Writing to a `String` doesn't fail.
    let _ = match (access.write, access.delete) {
        (Some(true), Some(true)) => write!(text, " Uploading and deleting are allowed."),
        (Some(false), Some(false)) => {
            write!(text, " Uploading and deleting are not allowed {who}.")
        }
        (Some(true), Some(false)) => {
            write!(text, " Uploading is allowed, but deleting is not {who}.")
        }
        (Some(false), Some(true)) => {
            write!(text, " Deleting is allowed, but uploading is not {who}.")
        }
        (Some(true), None) => write!(text, " Uploading is allowed."),
        (Some(false), None) => write!(text, " Uploading is not allowed {who}."),
        (None, Some(true)) => write!(text, " Deleting is allowed."),
        (None, Some(false)) => write!(text, " Deleting is not allowed {who}."),
        (None, None) => Ok(()),
    };
    text
}

fn is_same(a: &AcceptedCertificate, b: &AcceptedCertificate) -> bool {
    a.address == b.address && a.sha256 == b.sha256
}

/// So many certificates a location remembers that the person has read about.
const MOST_TOLD: usize = 32;

/// Leaves everything at an address of a location to the person from now on.
fn ask_at(connection: &mut Connection, address: &str) {
    if !address.is_empty() && !connection.ask_at.iter().any(|at| at == address) {
        connection.ask_at.push(address.into());
    }
}

/// Whether what is open for a location can go on being used. Its certificates don't count: the connections look at them
/// anew each time.
fn is_as_it_was(open: &Connection, now: &Connection) -> bool {
    let without = |connection: &Connection| Connection {
        accepted: Vec::new(),
        fetched: Vec::new(),
        ask_at: Vec::new(),
        told: Vec::new(),
        ..connection.clone()
    };
    open == now || without(open) == without(now)
}

/// Whoever looks into it later should find who was trusted, and since when.
fn log_accepted(old: Option<&Connection>, new: &Connection) {
    let before = old.map_or(&[][..], |old| &old.accepted);
    let (name, now) = (&new.name, &new.accepted);
    for one in now
        .iter()
        .filter(|one| !before.iter().any(|b| is_same(b, one)))
    {
        log::warn!(
            "{name}: the certificate {} at {} is accepted from now on, although it was refused: {}",
            one.sha256,
            one.address,
            one.reason
        );
    }
    for one in before
        .iter()
        .filter(|one| !now.iter().any(|n| is_same(n, one)))
    {
        log::warn!(
            "{name}: the certificate {} at {} isn't accepted any more",
            one.sha256,
            one.address
        );
    }
}

/// As people meant it.
fn tidy(mut connection: Connection) -> Connection {
    let trim = |text: &mut String| *text = text.trim().to_owned();
    if let Proxy::Url(address) = &mut connection.proxy {
        trim(address);
    }
    trim(&mut connection.name);
    trim(&mut connection.region);
    trim(&mut connection.bucket);
    connection.endpoint = connection
        .endpoint
        .map(|endpoint| endpoint.trim().trim_end_matches('/').to_owned())
        .filter(|endpoint| !endpoint.is_empty())
        .map(|endpoint| {
            if endpoint.contains("://") {
                endpoint
            } else {
                format!("https://{endpoint}")
            }
        });
    let prefix = connection.prefix.trim_start_matches('/');
    let slash = if prefix.is_empty() || prefix.ends_with('/') {
        ""
    } else {
        "/"
    };
    connection.prefix = format!("{prefix}{slash}");
    connection
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_says_when_everybody_can_read_along() {
        let access = Access {
            read: Some(true),
            ..Access::default()
        };
        for (endpoint, starts) in [
            ("https://nas:9000", "Connected. The bucket is readable."),
            (
                "HTTP://nas:9000",
                "Connected, without encryption. The bucket is readable.",
            ),
        ] {
            let nas = Connection {
                id: String::new(),
                name: "NAS".into(),
                endpoint: Some(endpoint.into()),
                region: String::new(),
                bucket: "b".into(),
                prefix: String::new(),
                sign_in: SignIn::Environment,
                addressing: Default::default(),
                trust: Default::default(),
                accepted: Vec::new(),
                fetched: Vec::new(),
                ask_at: Vec::new(),
                told: Vec::new(),
                proxy: Proxy::default(),
            };
            assert_eq!(describe(access, &nas), starts);
        }
    }
}
