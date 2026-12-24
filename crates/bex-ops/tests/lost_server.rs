//! Downloads from a server that goes away.

#![allow(clippy::unwrap_used)] // clippy.toml allows it in tests, but not in what they share

mod lab;

use std::{
    io::Read,
    ops::{ControlFlow, Range},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, Caps, Sink, VolumeKey, WriteOpts},
    entry::{Entry, Extra},
    error::{Error, ErrorKind, Reason, Result},
    job::{Cancel, Transit},
    location::{Location, Scheme},
    testing::{MemBackend, at},
};
use bex_ops::*;
use lab::{Lab, problem};

const MIB: u64 = 1 << 20;

/// What the test does to the server, and what the server has seen.
#[derive(Default)]
struct Plug {
    pulled: AtomicBool,
    /// It answers, but with a certificate that isn't trusted.
    untrusted: AtomicBool,
    /// Pulls itself when so many bytes were read. 0: never.
    at: AtomicU64,
    /// All bytes that were given out.
    read: AtomicU64,
    /// Bex asks whether the server is there.
    silent: AtomicBool,
    /// Where the latest reader reports what it has fetched ahead.
    transit: Mutex<Option<Transit>>,
}

impl Plug {
    fn check(&self) -> Result<()> {
        match (self.untrusted.load(Relaxed), self.pulled.load(Relaxed)) {
            (true, _) => Err(Error::because(Reason::BadCertificate)),
            (_, true) => Err(ErrorKind::Offline.into()),
            _ => Ok(()),
        }
    }
}

/// An S3 that can be unplugged.
struct Cloud(MemBackend, Arc<Plug>);

struct Reader(Box<dyn Read + Send>, Arc<Plug>);

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let plug = &self.1;
        let (read, end) = (plug.read.load(Relaxed), plug.at.load(Relaxed));
        if end > 0 && read >= end {
            plug.at.store(0, Relaxed);
            plug.pulled.store(true, Relaxed);
        }
        plug.check()?;
        let most = buffer.len().min(100_000);
        let got = self.0.read(&mut buffer[..most])?;
        plug.read.fetch_add(got as u64, Relaxed);
        Ok(got)
    }
}

impl Backend for Cloud {
    fn caps(&self) -> Caps {
        self.0.caps()
    }
    fn volume(&self, at: &Location) -> VolumeKey {
        self.0.volume(at)
    }
    fn is_out_of_reach(&self) -> bool {
        self.1.silent.load(Relaxed)
    }
    fn list(
        &self,
        at: &Location,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Vec<Entry>) -> ControlFlow<()>,
    ) -> Result<()> {
        self.0.list(at, cancel, sink)
    }
    fn stat(&self, at: &Location) -> Result<Entry> {
        self.1.check()?;
        self.0.stat(at)
    }
    fn open_read(&self, at: &Location, range: Option<Range<u64>>) -> Result<Box<dyn Read + Send>> {
        self.1.check()?;
        *self.1.transit.lock().unwrap() = Transit::current();
        let content = self.0.open_read(at, range)?;
        Ok(Box::new(Reader(content, self.1.clone())))
    }
    fn open_write(&self, at: &Location, options: &WriteOpts) -> Result<Box<dyn Sink + '_>> {
        self.0.open_write(at, options)
    }
    fn create_dir(&self, at: &Location) -> Result<()> {
        self.0.create_dir(at)
    }
    fn delete(&self, at: &Location) -> Result<()> {
        self.0.delete(at)
    }
    fn delete_many(
        &self,
        items: &[Location],
        cancel: &Cancel,
        each: &mut dyn FnMut(u64, &Location) -> ControlFlow<()>,
    ) -> Result<Vec<(Location, Error)>> {
        self.0.delete_many(items, cancel, each)
    }
}

const FROM: &str = "s3://bucket/big.iso";
const TO: &str = r"D:\out\big.iso";

/// Never the same twice, so that a piece in the wrong place is noticed.
fn content(seed: u64, size: u64) -> Vec<u8> {
    (0..size)
        .map(|n| (n.wrapping_mul(31).wrapping_add(n >> 8) ^ seed) as u8)
        .collect()
}

fn put(lab: &Lab, version: &str, content: Vec<u8>) {
    lab.cloud.add_file(&at(FROM), content);
    lab.cloud.edit(&at(FROM), |entry| {
        entry.extra = Some(Arc::new(Extra {
            version: Some(version.into()),
            ..Extra::default()
        }));
    });
}

fn lab() -> (Lab, Arc<Plug>) {
    let plug = Arc::<Plug>::default();
    let cloud = MemBackend::new();
    cloud.set_caps(Caps {
        write: true,
        remote: true,
        ..Caps::default()
    });
    cloud.add_dir(&at("s3://bucket/"));
    let server = Arc::new(Cloud(cloud.clone(), plug.clone()));
    let mut lab = Lab::with(false, |setup| {
        setup
            .backends
            .register(Scheme::S3, move |_, _| Ok(server.clone()));
    });
    lab.cloud = cloud;
    (lab, plug)
}

/// Looks at the job like the flyout, until it has lost the server.
fn until_lost(job: &Job) -> Status {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        let status = job.status();
        if status.lost.is_some() {
            return status;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("nobody noticed: {:?}", job.status());
}

#[test]
fn what_is_on_its_way_counts_as_it_moves() {
    let (lab, plug) = lab();
    put(&lab, "one", content(1, 7 * MIB));
    plug.at.store(4 * MIB, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    assert_eq!(until_lost(&job).progress.bytes_done, 4 * MIB);
    let transit = plug.transit.lock().unwrap().clone().unwrap();
    transit.add(-(MIB as i64));
    let status = job.status();
    assert_eq!(status.progress.bytes_done, 3 * MIB);
    assert_eq!(status.lost, Some(at(FROM)));
    // One of the other connections is back first.
    transit.add(3 * MIB as i64);
    let status = job.status();
    assert_eq!((status.progress.bytes_done, status.lost), (6 * MIB, None));
    transit.add(-2 * MIB as i64);
    plug.pulled.store(false, Relaxed);
    assert_eq!(lab.ends(&job).bytes, 7 * MIB);
}

#[test]
fn a_download_goes_on_from_where_it_was() {
    let (lab, plug) = lab();
    let all = content(1, 7 * MIB + 5);
    put(&lab, "one", all.clone());
    plug.at.store(4 * MIB + 7, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    let status = until_lost(&job);
    assert_eq!(status.lost, Some(at(FROM)));
    assert_eq!((status.phase, status.speed), (Phase::Running, 0));
    assert_eq!((status.remaining, status.questions), (None, 0));
    assert_eq!(status.progress.bytes_done, 4 * MIB);
    // Longer than an attempt, and nothing goes back.
    thread::sleep(Duration::from_millis(1500));
    let status = job.status();
    assert_eq!(status.progress.bytes_done, 4 * MIB);
    assert_eq!(status.lost, Some(at(FROM)));
    assert!(lab.below(r"D:\out").iter().all(|name| name != "big.iso"));

    plug.pulled.store(false, Relaxed);
    let outcome = lab.ends(&job);
    assert_eq!((outcome.problem_count, outcome.items), (0, 1));
    assert_eq!(outcome.bytes, all.len() as u64);
    assert!(lab.disk.content(&at(TO)) == Some(all.clone()));
    let again = plug.read.load(Relaxed) - all.len() as u64;
    assert!(again < MIB, "{again} bytes were fetched twice");
    assert_eq!(job.status().lost, None);
}

#[test]
fn a_server_with_another_certificate_is_not_called_lost() {
    let (lab, plug) = lab();
    let all = content(1, 3 * MIB);
    put(&lab, "one", all.clone());
    plug.untrusted.store(true, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    assert!(until_lost(&job).untrusted);
    // The person has trusted it in a tab.
    plug.untrusted.store(false, Relaxed);
    let outcome = lab.ends(&job);
    assert_eq!((outcome.problem_count, outcome.items), (0, 1));
    assert!(!job.status().untrusted);

    plug.pulled.store(true, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\other")));
    assert!(!until_lost(&job).untrusted);
    job.cancel();
}

#[test]
fn a_cancel_does_not_wait_for_the_server_and_leaves_nothing() {
    let (lab, plug) = lab();
    put(&lab, "one", content(1, 5 * MIB));
    plug.at.store(3 * MIB, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    until_lost(&job);
    let start = Instant::now();
    job.cancel();
    assert!(lab.ends(&job).cancelled);
    assert!(start.elapsed() < Duration::from_millis(500));
    assert_eq!(lab.below(r"D:\out"), [""; 0]);
}

#[test]
fn another_version_is_fetched_from_its_beginning() {
    let (lab, plug) = lab();
    put(&lab, "one", content(1, 5 * MIB));
    plug.at.store(3 * MIB, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    until_lost(&job);
    let new = content(2, 6 * MIB);
    put(&lab, "two", new.clone());
    plug.pulled.store(false, Relaxed);
    let outcome = lab.ends(&job);
    assert_eq!((outcome.problem_count, outcome.items), (0, 1));
    assert!(lab.disk.content(&at(TO)) == Some(new));
    let progress = job.status().progress;
    assert_eq!(progress.bytes_done, progress.bytes_total);
}

/// Then half of one file and half of another could end up in one.
#[test]
fn without_a_version_it_starts_again() {
    let (lab, plug) = lab();
    lab.cloud.add_file(&at(FROM), content(1, 5 * MIB));
    plug.at.store(3 * MIB, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    assert_eq!(until_lost(&job).progress.bytes_done, 0);
    lab.cloud.add_file(&at(FROM), content(2, 5 * MIB));
    plug.pulled.store(false, Relaxed);
    lab.ends(&job);
    assert!(lab.disk.content(&at(TO)) == Some(content(2, 5 * MIB)));
}

#[test]
fn a_server_that_is_not_there_is_named() {
    let (lab, plug) = lab();
    lab.cloud
        .add_file(&at("s3://bucket/a.txt"), "14 bytes long.");
    lab.cloud.add_file(&at("s3://bucket/b.txt"), "x");
    plug.pulled.store(true, Relaxed);
    let from = [at("s3://bucket/a.txt"), at("s3://bucket/b.txt")];
    let job = lab.engine.start(Request::copy(from, at(r"D:\out")));
    let lost = until_lost(&job).lost.unwrap();
    assert_eq!(lost.scheme(), Scheme::S3);
    let questions = lab.asks(&job);
    assert_eq!(questions.len(), 1, "one question for both");
    let problem = problem(&questions[0]);
    assert_eq!(problem.kind, ProblemKind::ConnectionLost);
    assert_eq!(problem.error.location().unwrap().scheme(), Scheme::S3);
    assert_eq!(job.status().lost, None, "it doesn't try any more");
    plug.pulled.store(false, Relaxed);
    job.retry_problems();
    assert_eq!(lab.ends(&job).items, 2);
}

#[test]
fn nothing_is_not_all_of_it() {
    let (lab, plug) = lab();
    put(&lab, "one", content(1, 9));
    plug.pulled.store(true, Relaxed);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    until_lost(&job);
    lab.asks(&job);
    assert_eq!(job.status().fraction, Some(0.0));
    job.cancel();
    lab.ends(&job);
}

/// S3 tries again by itself, and says so only when it is asked.
#[test]
fn a_server_that_is_silent_is_noticed() {
    let (lab, plug) = lab();
    put(&lab, "one", content(1, 2 * MIB));
    let gate = lab.disk.stall(bex_core::testing::Op::Commit, 1);
    let job = lab.engine.start(Request::copy([at(FROM)], at(r"D:\out")));
    gate.wait();
    plug.silent.store(true, Relaxed);
    assert_eq!(job.status().lost, None, "it has only just begun");
    let status = until_lost(&job);
    assert_eq!(status.lost, Some(at(FROM)));
    plug.silent.store(false, Relaxed);
    assert_eq!(job.status().lost, None);
    gate.release();
    lab.ends(&job);
}
