//! `s3`: everything the S3 engine can do.

use std::{
    fs::{self, File},
    io::{self, BufRead, Read, Write},
    ops::{ControlFlow, Range},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use bex_core::{
    backend::{Backend, WriteOpts},
    entry::{Attrs, Entry, Kind},
    error::{Error, ErrorKind},
    job::Cancel,
    location::{ConnId, Location},
    name::{Name, NameRef},
    path::LocalPath,
};
use bex_platform::{MemorySecrets, Secret, partial_name};
use bex_s3::{Action, Pasted, Place, Problem, S3, StorageClass};
use bex_settings::{AcceptedCertificate, Addressing, Connection, DataFolder, Proxy, SignIn, Trust};

use super::{memory, ms};
use crate::{Args, Command, Context, Failure};

pub const COMMAND: Command = Command {
    name: "s3",
    usage: "ls|get|put|rm|cp|mkdir|stat|presign|test|uploads|mb|rb|fill|connections|profiles|add|remove ...",
    about: "ls [s3://bucket/folder/] [--starts-with TEXT] [--limit N] [--recursive] [--quiet]\n\
            get <s3://bucket/key> [to] [--range FROM-TO] [--null] [--replace]    a folder too, into the folder `to`\n\
            put <file or folder> <s3://bucket/key> [--replace] [--no-size]       behind a / the name is added\n\
            rm <s3://bucket/key>... [--recursive]\n\
            cp <s3://bucket/key> <s3://bucket/key> [--replace]                    within the server\n\
            mkdir, stat <s3://bucket/key>\n\
            presign <s3://bucket/key> [--for 3600]                                seconds\n\
            test [s3://bucket/folder/]                                            what \"Test connection\" does\n\
            uploads <s3://bucket/> [--abort]                                      uploads nobody finished\n\
            mb, rb <s3://bucket>                                                  make and remove a bucket\n\
            fill <s3://bucket/folder/> --count N [--size BYTES]                   makes objects, for tests\n\
            connections, profiles, remove <name>\n\
            add <name> [s3://bucket/folder/] and the options for a connection\n\
            Which connection: --connection NAME for a saved one, or [--endpoint URL] [--region NAME]\n\
            [--profile NAME | --key ID | --anonymous] [--path-style | --virtual-host] [--ca FILE]\n\
            [--accept SHA256]: a certificate of the endpoint to accept although Windows refuses it.\n\
            [--proxy URL | --direct]. Keys come from AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY if nothing else is\n\
            said. The secret for --key comes from BEX_S3_SECRET or the input, never from the command line.\n\
            For tests: --time, --cancel-after MS, --pretend-clock SECONDS (this PC's clock is off by so much).",
    run,
};

/// How long to wait at the end for parts to be removed from a server.
const CLEAN_UP: Duration = Duration::from_secs(10);

/// What every subcommand needs.
struct Session<'a> {
    context: &'a mut Context,
    s3: S3,
    /// From the options. `None`: by `--connection`, or by the bucket.
    typed: Option<(Connection, Option<Secret>)>,
    name: Option<String>,
    cancel: Cancel,
    cancel_after: Option<Duration>,
    time: bool,
}

fn run(context: &mut Context, mut args: Args) -> Result<(), Failure> {
    let command = args.word("a subcommand")?;
    let clock: Option<i64> = args.option("--pretend-clock")?;
    let s3 = match clock {
        Some(seconds) => S3::with_clock_error(
            DataFolder::open().store(),
            Arc::new(MemorySecrets::default()),
            seconds,
        ),
        None => context.s3.clone(),
    };
    let name = args.option("--connection")?;
    let typed = connection(&mut args)?;
    let mut session = Session {
        s3,
        typed: (name.is_none()).then_some(typed),
        name,
        cancel: Cancel::new(),
        cancel_after: args.option("--cancel-after")?.map(Duration::from_millis),
        time: args.flag("--time"),
        context,
    };
    let start = Instant::now();
    if let Some(wait) = session.cancel_after {
        let cancel = session.cancel.clone();
        thread::spawn(move || {
            thread::sleep(wait);
            cancel.cancel();
        });
    }
    let cancel = session.cancel.clone();
    // So that calls without a flag of their own stop too.
    let result = cancel.watch(|| match command.as_str() {
        "ls" => ls(&mut session, args),
        "get" => get(&mut session, args),
        "put" => put(&mut session, args),
        "rm" => rm(&mut session, args),
        "cp" => cp(&mut session, args),
        "mkdir" => mkdir(&mut session, args),
        "stat" => stat(&mut session, args),
        "presign" => presign(&mut session, args),
        "test" => test(&mut session, args),
        "uploads" => uploads(&mut session, args),
        "mb" | "rb" => bucket(&mut session, args, command == "mb"),
        "fill" => fill(&mut session, args),
        "connections" => connections(&mut session, args),
        "profiles" => profiles(&mut session, args),
        "add" => add(&mut session, args),
        "remove" => remove(&mut session, args),
        other => Err(Failure::Usage(format!("there is no s3 {other}"))),
    });
    if let (Some(wait), true) = (session.cancel_after, session.time) {
        let late = start.elapsed().saturating_sub(wait);
        writeln!(
            session.context.out,
            "ended {:.0} ms after it was cancelled",
            ms(late)
        )?;
    }
    let start = Instant::now();
    if !session.s3.settle(CLEAN_UP) {
        eprintln!(
            "The server can't be reached to remove the parts of an upload. See: s3 uploads --abort"
        );
    } else if session.time && start.elapsed() > Duration::from_millis(1) {
        let time = ms(start.elapsed());
        writeln!(session.context.out, "cleaned up in another {time:.0} ms")?;
    }
    if session.time {
        writeln!(session.context.out, "{}", memory())?;
    }
    result
}

/// A connection from the options.
fn connection(args: &mut Args) -> Result<(Connection, Option<Secret>), Failure> {
    let profile = args.option("--profile")?.map(SignIn::Profile);
    let key = args.option("--key")?.map(SignIn::AccessKey);
    let anonymous = args.flag("--anonymous").then_some(SignIn::None);
    let sign_in = profile.or(key).or(anonymous).unwrap_or(SignIn::Environment);
    let secret = match (&sign_in, std::env::var("BEX_S3_SECRET")) {
        (SignIn::AccessKey(_), Ok(secret)) => Some(Secret::new(secret)),
        (SignIn::AccessKey(_), Err(_)) => {
            eprint!("Secret access key: ");
            let mut line = String::new();
            io::stdin().lock().read_line(&mut line)?;
            Some(Secret::new(line.trim()))
        }
        _ => None,
    };
    let addressing = match (args.flag("--path-style"), args.flag("--virtual-host")) {
        (true, _) => Addressing::Path,
        (_, true) => Addressing::VirtualHost,
        _ => Addressing::Automatic,
    };
    let trust = args
        .option::<PathBuf>("--ca")?
        .map_or(Trust::System, Trust::File);
    let accepted = args.option::<String>("--accept")?;
    let proxy = match (args.option("--proxy")?, args.flag("--direct")) {
        (Some(url), _) => Proxy::Url(url),
        (None, true) => Proxy::None,
        _ => Proxy::Automatic,
    };
    let endpoint: Option<String> = args.option("--endpoint")?;
    let accepted = accepted.map(|sha256| AcceptedCertificate {
        address: bex_s3::certificate_address(endpoint.as_deref().unwrap_or_default()),
        sha256: sha256.replace(':', "").to_ascii_lowercase(),
        reason: "--accept".into(),
        ..AcceptedCertificate::default()
    });
    let connection = Connection {
        id: String::new(),
        name: String::new(),
        endpoint,
        region: args.option("--region")?.unwrap_or_default(),
        bucket: String::new(),
        prefix: String::new(),
        sign_in,
        addressing,
        trust,
        accepted: accepted.into_iter().collect(),
        fetched: Vec::new(),
        ask_at: Vec::new(),
        told: Vec::new(),
        proxy,
    };
    Ok((connection, secret))
}

fn is_s3(at: &Location) -> bool {
    matches!(at, Location::S3 { .. })
}

fn s3_place(args: &mut Args) -> Result<Location, Failure> {
    let at = args.place()?.without_archives();
    if is_s3(&at) {
        Ok(at)
    } else {
        Err(Failure::Usage(format!("{at} is not in S3")))
    }
}

fn bucket_of(at: &Location) -> &str {
    match at {
        Location::S3 { bucket, .. } => bucket,
        _ => "",
    }
}

fn key_of(at: &Location) -> &str {
    match at {
        Location::S3 { key, .. } => key,
        _ => "",
    }
}

impl Session<'_> {
    /// The place for a location, and the location in it.
    fn open(&self, at: &Location) -> Result<(Place, Location), Failure> {
        if let Some((connection, secret)) = &self.typed {
            let no_options = Connection {
                endpoint: None,
                region: String::new(),
                sign_in: SignIn::Environment,
                addressing: Addressing::Automatic,
                trust: Trust::System,
                accepted: Vec::new(),
                fetched: Vec::new(),
                ask_at: Vec::new(),
                told: Vec::new(),
                proxy: Proxy::Automatic,
                ..connection.clone()
            };
            let resolved = self.s3.resolve(at);
            if *connection == no_options && resolved != *at {
                return Ok((self.s3.place(&resolved)?, resolved));
            }
            let connection = Connection {
                bucket: bucket_of(at).into(),
                ..connection.clone()
            };
            return Ok((self.s3.unsaved(&connection, secret.clone()), at.clone()));
        }
        let at = at.with_conn(&self.saved()?.conn_id());
        Ok((self.s3.place(&at)?, at))
    }

    fn saved(&self) -> Result<Connection, Failure> {
        let name = self.name.as_deref().unwrap_or_default();
        let all = self.s3.connections();
        let found = all
            .connections
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name));
        found
            .cloned()
            .ok_or_else(|| Failure::Usage(format!("there is no connection {name:?}")))
    }

    /// Prints the time and the speed, with `--time`.
    fn took(&mut self, start: Instant, bytes: u64) -> io::Result<()> {
        if self.time {
            let time = start.elapsed();
            let speed = bytes as f64 / f64::from(1 << 20) / time.as_secs_f64();
            writeln!(self.context.out, "{:.0} ms, {speed:.0} MB/s", ms(time))?;
        }
        Ok(())
    }
}

/// This program fetches no certificate and remembers none by itself, whatever the settings of Bex say: a script can't be
/// told what was decided. It uses what a location in Bex has.
const FETCH: &str = "Bex fetches it when you open the location in its window; this program doesn't. Or give IT's file to --ca.";

/// Says what the window would say, before the technical words.
fn explain(place: &Place, at: &Location, action: Action) -> impl Fn(Error) -> Failure {
    let (connection, bucket) = (place.connection().clone(), bucket_of(at).to_owned());
    move |e| {
        if let Some(problem) = Problem::of(&e).filter(|p| *p != Problem::Cancelled) {
            eprintln!("{}", problem.explain(&connection, &bucket, action));
            if problem == Problem::CertificateIssuerMissing {
                eprintln!("{FETCH}");
            }
        }
        Failure::Error(e)
    }
}

/// Where an item is, seen from the folder that is listed: `a/b.txt`, or `a/c/` for a folder. From the list of buckets,
/// it begins with the bucket.
fn path_below(top: &Location, folder: &Location, entry: &Entry) -> String {
    let Some(at) = folder.child(&entry.name, entry.kind) else {
        return entry.name.display().into_owned();
    };
    let key = key_of(&at);
    if bucket_of(top).is_empty() {
        return format!("{}/{key}", bucket_of(&at));
    }
    let below = key.strip_prefix(key_of(top)).unwrap_or(key);
    // Whoever types a folder can leave out the slash.
    let is_open = !matches!(key_of(top), "") && !key_of(top).ends_with('/');
    let below = below.strip_prefix('/').filter(|_| is_open).unwrap_or(below);
    below.to_owned()
}

fn row(context: &mut Context, path: &str, entry: &Entry) -> io::Result<()> {
    let format = &context.services.format;
    let is_file = entry.kind == Kind::File;
    let time = if entry.kind == Kind::Bucket {
        entry.created
    } else {
        entry.modified
    };
    let class = if is_file {
        StorageClass::of(entry).label()
    } else {
        ""
    };
    let letter = match (entry.kind, entry.attrs.contains(Attrs::DEHYDRATED)) {
        (Kind::Bucket, _) => 'B',
        (Kind::Folder, _) => 'd',
        (_, true) => 'o',
        _ => '-',
    };
    writeln!(
        context.out,
        "{letter} {:>20} {:>16}  {class:<16}  {path}",
        format.date_time(time),
        if is_file {
            format.number(entry.size)
        } else {
            String::new()
        },
    )
}

fn ls(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let starts_with: String = args.option("--starts-with")?.unwrap_or_default();
    let limit = args.option("--limit")?.unwrap_or(usize::MAX);
    let (recursive, quiet) = (args.flag("--recursive"), args.flag("--quiet"));
    let at = args.next_place()?.map(|at| at.without_archives());
    args.done()?;
    let all_buckets = Location::S3 {
        conn: ConnId::unresolved(),
        bucket: "".into(),
        key: "".into(),
    };
    let at = match (at, &session.name) {
        (Some(at), _) => at,
        (None, Some(_)) => session.saved()?.location(),
        (None, None) => all_buckets,
    };
    let (place, at) = session.open(&at)?;
    let action = if bucket_of(&at).is_empty() {
        Action::ListBuckets
    } else {
        Action::List
    };
    let failed = explain(&place, &at, action);

    let start = Instant::now();
    let (mut pages, mut first, mut count) = (0, None, 0);
    let mut after = None;
    let cancel = session.cancel.clone();
    if recursive {
        let mut problem = Ok(());
        place
            .walk(&at, &cancel, &mut |folder, items| {
                let items = match items {
                    Ok(items) => items,
                    Err(e) => {
                        eprintln!("{folder}: {e}");
                        return ControlFlow::Continue(());
                    }
                };
                first.get_or_insert_with(|| (start.elapsed(), items.len()));
                pages += 1;
                for entry in items.iter().take(limit - count) {
                    count += 1;
                    if !quiet && problem.is_ok() {
                        let path = path_below(&at, folder, entry);
                        problem = row(session.context, &path, entry);
                    }
                }
                if count >= limit || problem.is_err() {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .map_err(failed)?;
        problem?;
    } else {
        loop {
            let most = limit - count;
            let page = place
                .page(&at, &starts_with, most, after.as_deref(), &cancel)
                .map_err(&failed)?;
            first.get_or_insert_with(|| (start.elapsed(), page.entries.len()));
            pages += 1;
            count += page.entries.len();
            if !quiet {
                for entry in &page.entries {
                    row(session.context, &entry.name.display(), entry)?;
                }
            }
            after = page.next;
            if after.is_none() || count >= limit {
                break;
            }
        }
    }
    if quiet {
        writeln!(session.context.out, "{count} items")?;
    }
    if session.time {
        let (time, rows) = first.unwrap_or_default();
        writeln!(
            session.context.out,
            "first {rows} after {:.0} ms, {count} after {:.0} ms, in {pages} batches",
            ms(time),
            ms(start.elapsed())
        )?;
    }
    Ok(())
}

/// Copies until the end and returns how much it was.
fn pump(from: &mut dyn Read, to: &mut dyn Write) -> Result<u64, Error> {
    let mut buffer = vec![0; 256 << 10];
    let mut done = 0;
    loop {
        let got = from.read(&mut buffer)?;
        if got == 0 {
            return Ok(done);
        }
        to.write_all(&buffer[..got])?;
        done += got as u64;
    }
}

/// Downloads to another name first, so that half a file never looks like a whole one.
fn download(
    place: &Place,
    at: &Location,
    range: Option<Range<u64>>,
    to: &Path,
    replace: bool,
) -> Result<u64, Error> {
    if !replace && to.exists() {
        return Err(Error::from(ErrorKind::AlreadyExists));
    }
    let mut from = place.open_read(at, range)?;
    let name = Name::from_os(to.file_name().unwrap_or_default());
    let partial = to.with_file_name(&*partial_name(name.as_ref()).display());
    // Never a file that is there already: it would be somebody's.
    let mut file = File::create_new(&partial)?;
    let written = pump(&mut from, &mut file);
    drop(file);
    let result = written.and_then(|bytes| Ok(fs::rename(&partial, to).map(|()| bytes)?));
    if result.is_err() {
        _ = fs::remove_file(&partial);
    }
    result
}

fn get(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let range = args.option::<String>("--range")?.map(|text| {
        let (from, to) = text.split_once('-').unwrap_or((&text, ""));
        let from = from.parse().ok()?;
        Some(from..to.parse().unwrap_or(u64::MAX))
    });
    let range = match range {
        Some(None) => return Err(Failure::Usage("--range wants two numbers: 0-100".into())),
        range => range.flatten(),
    };
    let (to_null, replace) = (args.flag("--null"), args.flag("--replace"));
    let at = s3_place(&mut args)?;
    let to = args.next_place()?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    let failed = explain(&place, &at, Action::Read);
    let start = Instant::now();
    if to_null {
        let mut from = place.open_read(&at, range).map_err(&failed)?;
        let first = start.elapsed();
        let bytes = pump(&mut from, &mut io::sink()).map_err(&failed)?;
        writeln!(
            session.context.out,
            "{bytes} bytes, the answer came after {:.0} ms",
            ms(first)
        )?;
        return Ok(session.took(start, bytes)?);
    }
    let to = match &to {
        Some(Location::Local(path)) => path.to_path_buf(),
        Some(other) => return Err(Failure::Usage(format!("{other} is not on this PC"))),
        None => ".".into(),
    };
    let key = key_of(&at);
    if !key.is_empty() && !key.ends_with('/') {
        let to = if to.is_dir() {
            to.join(name_here(key.rsplit('/').next().unwrap_or(key)))
        } else {
            to
        };
        let bytes = download(&place, &at, range, &to, replace).map_err(&failed)?;
        // As people write it, without the `\\?\` that Windows' calls get.
        let shown = to.to_string_lossy();
        let shown = LocalPath::parse(&shown).map_or(shown.clone(), |p| p.to_string().into());
        writeln!(session.context.out, "{bytes} bytes to {shown}")?;
        return Ok(session.took(start, bytes)?);
    }
    // Collected first: downloading while a listing waits would let the server hang up.
    let (mut items, mut unread) = (Vec::new(), Ok(()));
    place
        .walk(&at, &session.cancel, &mut |folder, batch| match batch {
            Ok(batch) => {
                items.extend(batch.into_iter().map(|entry| (folder.clone(), entry)));
                ControlFlow::Continue(())
            }
            Err(e) => {
                unread = Err(e);
                ControlFlow::Break(())
            }
        })
        .and(unread)
        .map_err(&failed)?;
    let (mut bytes, mut count) = (0, 0);
    for (folder, entry) in &items {
        let path = path_below(&at, folder, entry);
        let path = path.strip_suffix('/').unwrap_or(&path);
        let to = to.join(path.split('/').map(name_here).collect::<PathBuf>());
        if entry.kind == Kind::Folder {
            fs::create_dir_all(&to).map_err(Error::from)?; // comes before what is in it
            continue;
        }
        let from = folder
            .child(&entry.name, entry.kind)
            .ok_or_else(Error::unsupported)?;
        bytes += download(&place, &from, None, &to, replace).map_err(&failed)?;
        count += 1;
    }
    writeln!(session.context.out, "{bytes} bytes in {count} objects")?;
    Ok(session.took(start, bytes)?)
}

/// A part of a key as a name on this PC.
fn name_here(part: &str) -> PathBuf {
    let name = NameRef::new(part).to_windows();
    PathBuf::from(&*name.display())
}

fn upload(
    place: &Place,
    from: &Path,
    to: &Location,
    replace: bool,
    hint: bool,
) -> Result<u64, Error> {
    let mut file = File::open(from)?;
    let size = file.metadata()?.len();
    let options = WriteOpts {
        replace,
        size_hint: hint.then_some(size),
        modified: None,
    };
    let mut sink = place.open_write(to, &options)?;
    let bytes = pump(&mut file, &mut sink)?;
    sink.commit()?;
    Ok(bytes)
}

fn put(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let (replace, no_size) = (args.flag("--replace"), args.flag("--no-size"));
    let from = match args.place()? {
        Location::Local(path) => path.to_path_buf(),
        Location::Archive { file, .. } if file.local().is_some() => file
            .local()
            .map(|path| path.to_path_buf())
            .unwrap_or_default(),
        other => return Err(Failure::Usage(format!("{other} is not on this PC"))),
    };
    let to = s3_place(&mut args)?;
    args.done()?;
    let (place, to) = session.open(&to)?;
    let failed = explain(&place, &to, Action::Write);
    let start = Instant::now();
    let mut files = Vec::new();
    if from.is_dir() {
        collect(&from, &mut String::new(), &mut files).map_err(Error::from)?;
    } else {
        let name = from.file_name().unwrap_or_default().to_string_lossy();
        files.push((from.clone(), name.into_owned()));
    }
    let count = files.len();
    let mut bytes = 0;
    for (file, name) in files {
        let key = key_of(&to);
        let to = if from.is_dir() || key.is_empty() || key.ends_with('/') {
            to.child(name.as_str(), Kind::File)
                .ok_or_else(Error::unsupported)?
        } else {
            to.clone()
        };
        bytes += upload(&place, &file, &to, replace, !no_size).map_err(&failed)?;
    }
    writeln!(session.context.out, "{bytes} bytes in {count} objects")?;
    Ok(session.took(start, bytes)?)
}

/// All files below a folder, with their paths as keys.
fn collect(folder: &Path, path: &mut String, files: &mut Vec<(PathBuf, String)>) -> io::Result<()> {
    for item in fs::read_dir(folder)? {
        let item = item?;
        let length = path.len();
        path.push_str(&item.file_name().to_string_lossy());
        if item.file_type()?.is_dir() {
            path.push('/');
            collect(&item.path(), path, files)?;
        } else {
            files.push((item.path(), path.clone()));
        }
        path.truncate(length);
    }
    Ok(())
}

fn rm(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let recursive = args.flag("--recursive");
    let mut items = vec![s3_place(&mut args)?];
    while let Some(more) = args.next_place()? {
        items.push(more.without_archives());
    }
    if !recursive && items.iter().any(|at| key_of(at).ends_with('/')) {
        return Err(Failure::Usage("a folder needs --recursive".into()));
    }
    let (place, at) = session.open(&items[0])?;
    let Location::S3 { conn, .. } = &at else {
        return Err(Error::unsupported().into());
    };
    let items: Vec<_> = items.iter().map(|at| at.with_conn(conn)).collect();
    let failed = explain(&place, &at, Action::Delete);
    let start = Instant::now();
    let (mut gone, mut steps) = (0, 0);
    let left = place
        .delete_many(&items, &session.cancel, &mut |count, _| {
            (gone, steps) = (gone + count, steps + 1);
            ControlFlow::Continue(())
        })
        .map_err(&failed)?;
    writeln!(session.context.out, "{gone} deleted, in {steps} steps")?;
    session.took(start, 0)?;
    for (at, e) in &left {
        writeln!(session.context.out, "still there: {at}: {e}")?;
    }
    match left.into_iter().next() {
        Some((_, e)) => Err(failed(e)),
        None => Ok(()),
    }
}

fn cp(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let replace = args.flag("--replace");
    let (from, to) = (s3_place(&mut args)?, s3_place(&mut args)?);
    args.done()?;
    let (place, from) = session.open(&from)?;
    let Location::S3 { conn, .. } = &from else {
        return Err(Error::unsupported().into());
    };
    let to = to.with_conn(conn);
    let failed = explain(&place, &to, Action::Write);
    let start = Instant::now();
    let (mut bytes, mut steps) = (0, 0);
    place
        .copy_native(&from, &to, replace, &session.cancel, &mut |done| {
            (bytes, steps) = (done, steps + 1);
            ControlFlow::Continue(())
        })
        .map_err(failed)?;
    writeln!(session.context.out, "{bytes} bytes in {steps} steps")?;
    Ok(session.took(start, bytes)?)
}

fn mkdir(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let at = s3_place(&mut args)?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    place
        .create_dir(&at)
        .map_err(explain(&place, &at, Action::Write))
}

fn stat(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let at = s3_place(&mut args)?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    let failed = explain(&place, &at, Action::Read);
    let entry = place.stat(&at).map_err(&failed)?;
    let versions = place
        .keeps_versions(&at, &session.cancel)
        .map_err(&failed)?;
    let format = session.context.services.format.clone();
    let out = &mut session.context.out;
    writeln!(out, "{:?} {}", entry.kind, entry.name.display())?;
    writeln!(out, "volume:   {}", place.volume(&at).as_str())?;
    writeln!(out, "versions: {versions:?}")?;
    if entry.kind == Kind::File {
        let details = place.details(&at, &session.cancel).map_err(&failed)?;
        writeln!(out, "size:     {}", format.number(entry.size))?;
        writeln!(out, "modified: {}", format.date_time(entry.modified))?;
        writeln!(out, "class:    {}", details.storage_class.label())?;
        writeln!(out, "type:     {}", details.content_type)?;
        writeln!(out, "etag:     {}", details.etag)?;
        writeln!(
            out,
            "restore:  {:?}, {} tags",
            details.restore, details.tags
        )?;
        for (name, value) in details.metadata {
            writeln!(out, "          {name} = {value}")?;
        }
    }
    Ok(())
}

fn presign(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let seconds = args.option("--for")?.unwrap_or(3600);
    let at = s3_place(&mut args)?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    let link = place
        .share_link(&at, Duration::from_secs(seconds), &session.cancel)
        .map_err(explain(&place, &at, Action::Read))?;
    writeln!(session.context.out, "{}", link.url)?;
    let until = session.context.services.format.date_time(link.expires);
    eprintln!("works until {until}");
    Ok(())
}

fn test(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let at = args.next_place()?.map(|at| at.without_archives());
    args.done()?;
    let (mut connection, secret) = match &session.typed {
        Some(typed) => typed.clone(),
        None => (session.saved()?, None),
    };
    if let Some(Location::S3 { bucket, key, .. }) = &at {
        connection.bucket = bucket.to_string();
        connection.prefix = key.to_string();
    }
    let start = Instant::now();
    match session.s3.test(&connection, secret, &session.cancel) {
        Ok(tested) => {
            let out = &mut session.context.out;
            writeln!(out, "{}", tested.text)?;
            writeln!(out, "region {}, {:?}", tested.region, tested.access)?;
            Ok(session.took(start, 0)?)
        }
        Err(refused) => {
            writeln!(session.context.out, "{}", refused.text)?;
            if refused.problem == Problem::CertificateIssuerMissing {
                writeln!(session.context.out, "{FETCH}")?;
            }
            session.took(start, 0)?;
            Err(refused.error.into())
        }
    }
}

fn uploads(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let abort = args.flag("--abort");
    let at = s3_place(&mut args)?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    let failed = explain(&place, &at, Action::Write);
    let open = place.open_uploads(&at, &session.cancel).map_err(&failed)?;
    for upload in &open {
        let started = session.context.services.format.date_time(upload.started);
        writeln!(
            session.context.out,
            "{started}  {}  {}",
            upload.id, upload.key
        )?;
        if abort {
            place.abort_upload(&at, upload).map_err(&failed)?;
        }
    }
    let what = if abort { "aborted" } else { "open" };
    writeln!(session.context.out, "{} {what}", open.len())?;
    Ok(())
}

fn bucket(session: &mut Session, mut args: Args, make: bool) -> Result<(), Failure> {
    let at = s3_place(&mut args)?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    let result = if make {
        place.create_bucket(bucket_of(&at))
    } else {
        place.delete_bucket(bucket_of(&at))
    };
    result.map_err(explain(&place, &at, Action::Write))
}

fn fill(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let count: u32 = args.option("--count")?.unwrap_or(1000);
    let size: usize = args.option("--size")?.unwrap_or(10);
    let at = s3_place(&mut args)?;
    args.done()?;
    let (place, at) = session.open(&at)?;
    let start = Instant::now();
    let next = AtomicU32::new(0);
    let (content, cancel) = (vec![b'x'; size], &session.cancel);
    let work = || {
        cancel.watch(|| {
            loop {
                let number = next.fetch_add(1, Relaxed);
                if number >= count {
                    return Ok(());
                }
                let name = format!("{number:06}.txt");
                let to = at.child(name.as_str(), Kind::File);
                let options = WriteOpts {
                    replace: true,
                    size_hint: Some(size as u64),
                    modified: None,
                };
                let mut sink = place.open_write(&to.ok_or_else(Error::unsupported)?, &options)?;
                sink.write_all(&content)?;
                sink.commit()?;
            }
        })
    };
    let results: Vec<Result<(), Error>> = thread::scope(|scope| {
        let threads: Vec<_> = (0..16).map(|_| scope.spawn(work)).collect();
        let ended = |thread: thread::ScopedJoinHandle<_>| {
            thread
                .join()
                .unwrap_or_else(|_| Err(Error::other("a thread crashed")))
        };
        threads.into_iter().map(ended).collect()
    });
    let result: Result<Vec<()>, Error> = results.into_iter().collect();
    result.map_err(explain(&place, &at, Action::Write))?;
    writeln!(session.context.out, "{count} objects")?;
    Ok(session.took(start, u64::from(count) * size as u64)?)
}

fn connections(session: &mut Session, args: Args) -> Result<(), Failure> {
    args.done()?;
    for c in &session.s3.connections().connections {
        writeln!(
            session.context.out,
            "{:<20} {} at {} in {}, {:?}, {:?}, {:?}, {:?}",
            c.name,
            c.location(),
            c.endpoint.as_deref().unwrap_or("Amazon S3"),
            c.region,
            c.sign_in,
            c.addressing,
            c.trust,
            c.proxy
        )?;
    }
    Ok(())
}

fn profiles(session: &mut Session, args: Args) -> Result<(), Failure> {
    args.done()?;
    for name in session.s3.profiles()? {
        writeln!(session.context.out, "{name}")?;
    }
    Ok(())
}

/// Reads the bucket of `s3 add`. An address can say more than the bucket, or name only a server. What can't be a bucket's
/// name is refused here, because nothing would say so before the location is opened. Servers allow more than Amazon does,
/// so only what an address is made of counts.
fn bucket_typed(text: &str) -> Result<Pasted, Failure> {
    let pasted = Pasted::parse(text).unwrap_or_else(|| Pasted {
        bucket: text.trim().into(),
        ..Pasted::default()
    });
    let is_part_of_address =
        |c: char| matches!(c, '/' | '\\' | ':') || c.is_whitespace() || c.is_control();
    let is_blank = pasted.bucket.is_empty() && pasted.endpoint.is_none();
    if is_blank || pasted.bucket.contains(is_part_of_address) {
        return Err(Failure::Usage(format!(
            "\"{text}\" doesn't name a bucket. The name of a bucket has 3 to 63 lower-case letters, digits, dots and \
             hyphens: backups-prod, or s3://backups-prod/2026/ with a folder. Leave it out for all buckets."
        )));
    }
    Ok(pasted)
}

fn add(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    let name = args.word("a name")?;
    let at = if args.is_empty() {
        None
    } else {
        Some(bucket_typed(&args.word("a bucket")?)?)
    };
    args.done()?;
    let Some((mut connection, secret)) = session.typed.clone() else {
        return Err(Failure::Usage("--connection is for saved ones".into()));
    };
    connection.name = name;
    if let Some(pasted) = at {
        connection.bucket = pasted.bucket;
        connection.prefix = pasted.prefix;
        connection.endpoint = connection.endpoint.or(pasted.endpoint);
        if connection.region.is_empty() {
            connection.region = pasted.region.unwrap_or_default();
        }
    }
    session.s3.save(connection, secret.as_ref())?;
    session.context.settle();
    Ok(())
}

fn remove(session: &mut Session, mut args: Args) -> Result<(), Failure> {
    session.name = Some(args.word("a name")?);
    args.done()?;
    let id = session.saved()?.conn_id();
    let result = session.s3.remove(&id);
    session.context.settle();
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_has_a_name() {
        let named = |text| match bucket_typed(text) {
            Ok(pasted) => Some((pasted.bucket, pasted.prefix)),
            Err(Failure::Usage(problem)) => {
                assert!(problem.contains("backups-prod"), "{problem}");
                None
            }
            Err(_) => panic!("{text:?} is refused as something else"),
        };
        for (text, bucket, prefix) in [
            ("reports", "reports", ""),
            ("Old_Reports", "Old_Reports", ""),
            ("s3://reports", "reports", ""),
            ("s3://reports/2026/week 1/", "reports", "2026/week 1/"),
            ("https://minio.local:9000/reports", "reports", ""),
            // Only a server: all its buckets.
            ("https://minio.local:9000", "", ""),
        ] {
            assert_eq!(named(text), Some((bucket.into(), prefix.into())), "{text}");
        }
        for text in [
            "s3://",
            "S3://",
            "s3:///",
            "s3:///2026/",
            "s3:",
            "s3://a b/",
            "reports/2026",
            "",
            " ",
        ] {
            assert_eq!(named(text), None, "{text:?}");
        }
    }
}
