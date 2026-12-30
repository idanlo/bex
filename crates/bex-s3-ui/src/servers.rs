//! Addresses that people copy, send and type, and which saved location they mean. No window here, so all of it can be
//! tested.
//!
//! `s3://bucket/key` doesn't say on which server the bucket is, and somebody with several servers can have the same name on
//! each. So what Bex copies names the server, and what somebody pastes never leads to another one.

use std::collections::HashMap;

use bex_core::{Location, location::ConnId};
use bex_s3::{Pasted, WebServer};
use bex_settings::{Connection, Connections};

use crate::form::{Form, host_and_port, split_port};

/// An address in S3 that somebody typed. See [`crate::typed_address`].
pub struct TypedAddress(pub(crate) Typed);

#[derive(Debug, PartialEq)]
pub(crate) enum Typed {
    /// The place, in the saved location that it belongs to.
    Saved(Location),
    /// "Add S3 location", with what the address says.
    Unsaved(Box<Form>),
}

/// What the text means. `here` is the location of the tab it was typed in.
pub(crate) fn read(
    text: &str,
    here: Option<&Connection>,
    saved: &Connections,
) -> Option<TypedAddress> {
    let text = text.trim();
    let typed = if is_web(text) {
        read_web(text, here, saved)?
    } else {
        read_s3(text, here, saved)?
    };
    Some(TypedAddress(typed))
}

/// The addresses of places, each with its server. The place is as `s3://bucket/key` where nobody knows the server any more.
pub(crate) fn addresses(
    places: impl Iterator<Item = Location>,
    saved: &Connections,
) -> Vec<String> {
    // Thousands can be selected, all in one location.
    let mut servers: HashMap<ConnId, Option<WebServer>> = HashMap::new();
    places
        .map(|place| {
            let Location::S3 { conn, bucket, key } = &place else {
                return place.to_string();
            };
            let server = servers
                .entry(conn.clone())
                .or_insert_with(|| saved.get(conn).and_then(WebServer::of));
            match server {
                Some(server) if !bucket.is_empty() => server.address(bucket, key),
                _ => place.to_string(),
            }
        })
        .collect()
}

fn is_web(text: &str) -> bool {
    text.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

/// `s3://bucket/key`: on the server of the tab if that has a location for it, or else in the first one that fits.
fn read_s3(text: &str, here: Option<&Connection>, saved: &Connections) -> Option<Typed> {
    let address = Location::parse(text).ok()?;
    let Location::S3 { conn, bucket, key } = &address else {
        return None;
    };
    if !conn.is_unresolved() {
        return None;
    }
    let all: Vec<&Connection> = saved.connections.iter().collect();
    let near: Vec<&Connection> = match here.and_then(WebServer::of) {
        Some(own) => {
            let is_near = |c: &&Connection| WebServer::of(c).is_some_and(|c| c.is_same(&own));
            all.iter().copied().filter(is_near).collect()
        }
        None => Vec::new(),
    };
    let found = best(bucket, key, &near, here).or_else(|| best(bucket, key, &all, here));
    Some(match found {
        Some(connection) => Typed::Saved(address.with_conn(&connection.conn_id())),
        None => {
            let form = Form {
                bucket: bucket.to_string(),
                prefix: folder_of(key).into(),
                ..Form::default()
            };
            Typed::Unsaved(Box::new(form))
        }
    })
}

/// `https://server/bucket/key`, or `https://bucket.server/key`.
fn read_web(text: &str, here: Option<&Connection>, saved: &Connections) -> Option<Typed> {
    let on_servers: Vec<_> = saved
        .connections
        .iter()
        .filter_map(|c| Some((c, WebServer::of(c)?.read(text)?)))
        .collect();
    // Addresses that Bex copies have none of these. Links to download something do, and so do most web pages.
    let is_plain = !text.contains(['?', '#']);
    let Some((server, at)) = on_servers.iter().max_by_key(|(_, at)| at.closeness) else {
        return read_unsaved(text).filter(|_| is_plain);
    };
    let its: Vec<&Connection> = on_servers
        .iter()
        .filter(|(_, other)| other.closeness == at.closeness)
        .map(|(connection, _)| *connection)
        .collect();
    if let Some(connection) = best(&at.bucket, &at.key, &its, here) {
        return Some(Typed::Saved(Location::S3 {
            conn: connection.conn_id(),
            bucket: at.bucket.as_str().into(),
            key: at.key.as_str().into(),
        }));
    }
    if at.bucket.is_empty() || !is_plain {
        return None;
    }
    let known = Form::of(server);
    Some(Typed::Unsaved(Box::new(Form {
        endpoint: known.endpoint,
        region: known.region,
        path_style: known.path_style,
        bucket: at.bucket.clone(),
        prefix: folder_of(&at.key).into(),
        ..Form::default()
    })))
}

/// An address on a server that is in no saved location. Nobody can tell a bucket there from a web page without asking the
/// server, and Bex asks none that the person hasn't added. So only what looks like S3 is taken for it.
fn read_unsaved(text: &str) -> Option<Typed> {
    let looks_like_s3 = match Pasted::parse(text)?.endpoint {
        // Amazon's, but no page of its console and no web site in a bucket.
        None => !["console.aws.amazon.com", ".s3-website"]
            .iter()
            .any(|page| text.to_ascii_lowercase().contains(page)),
        Some(endpoint) => {
            let address = host_and_port(&endpoint)?;
            let (host, port) = split_port(&address);
            let mut words = host.split(['.', '-']);
            // The port is MinIO's.
            port == Some("9000") || words.any(|w| w.starts_with("s3") || w.contains("minio"))
        }
    };
    let mut form = Form::default();
    if !looks_like_s3 || !form.paste_bucket(text) {
        return None;
    }
    form.prefix = folder_of(&form.prefix).into();
    Some(Typed::Unsaved(Box::new(form)))
}

/// A location starts in a folder. What is behind the last slash can be an object.
fn folder_of(key: &str) -> &str {
    &key[..key.rfind('/').map_or(0, |slash| slash + 1)]
}

/// The location that starts closest to a place, or else one that shows every bucket of its account. Among equals `here`.
fn best<'a>(
    bucket: &str,
    key: &str,
    among: &[&'a Connection],
    here: Option<&Connection>,
) -> Option<&'a Connection> {
    let is_here = |c: &Connection| here.is_some_and(|here| here.id == c.id);
    let first_of = |bucket: &str| {
        let mut own = among.iter().filter(|c| c.bucket == bucket);
        let first = own.clone().next();
        own.find(|c| is_here(c)).or(first)
    };
    among
        .iter()
        .filter(|c| c.bucket == bucket && key.starts_with(&c.prefix))
        .max_by_key(|c| (c.prefix.len(), is_here(c)))
        // One that starts deeper in the bucket has the keys for it all the same.
        .or_else(|| first_of(bucket))
        .or_else(|| first_of(""))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Locations of an endpoint, a bucket and a prefix. Their ids are their places in the list.
    fn saved(places: &[(&str, &str, &str)]) -> Connections {
        let connection = |(index, place): (usize, &(&str, &str, &str))| {
            let mut connection = Form {
                name: index.to_string(),
                endpoint: place.0.into(),
                bucket: place.1.into(),
                prefix: place.2.into(),
                ..Form::default()
            }
            .connection();
            connection.id = index.to_string();
            connection
        };
        Connections {
            connections: places.iter().enumerate().map(connection).collect(),
            ..Default::default()
        }
    }

    /// Which location it is, with bucket and key, or what the dialog says: endpoint, bucket and prefix.
    fn find(text: &str, here: Option<usize>, saved: &Connections) -> Option<String> {
        let here = here.map(|here| &saved.connections[here]);
        Some(match read(text, here, saved)?.0 {
            Typed::Saved(Location::S3 { conn, bucket, key }) => {
                format!("{} {bucket} {key}", conn.as_str())
            }
            Typed::Saved(other) => panic!("{other}"),
            Typed::Unsaved(form) => {
                format!("add {} {} {}", form.endpoint, form.bucket, form.prefix)
            }
        })
    }

    #[track_caller]
    fn check(text: &str, here: Option<usize>, saved: &Connections, expected: &str) {
        assert_eq!(find(text, here, saved).as_deref(), Some(expected), "{text}");
    }

    const A: &str = "https://s3.a.example";
    const B: &str = "http://s3.b.example:9000";

    #[test]
    fn typed_addresses_find_their_location() {
        let all = [
            (A, "logs", ""),
            (A, "logs", "2026/"),
            (A, "", ""),
            (A, "media", "raw/"),
        ];
        let two = saved(&all[..2]);
        let all = saved(&all);
        check("s3://logs/2026/x", None, &all, "1 logs 2026/x");
        check("s3://logs/2025/x", None, &all, "0 logs 2025/x");
        check("s3://media/", None, &all, "3 media ");
        check("s3://other/", None, &all, "2 other ");
        check("s3://other/a/b", None, &two, "add  other a/");
    }

    #[test]
    fn a_bucket_without_a_server_is_looked_for_on_the_one_of_the_tab() {
        let all = saved(&[
            (A, "logs", ""),
            (B, "logs", ""),
            (A, "", ""),
            (B, "", ""),
            (B, "", ""),
        ]);
        check("s3://logs/x", Some(2), &all, "0 logs x");
        check("s3://logs/x", Some(3), &all, "1 logs x");
        check("s3://other/x", Some(1), &all, "3 other x");
        // Two accounts on one server: the one of the tab.
        check("s3://other/x", Some(4), &all, "4 other x");
        // Nothing for it there.
        let all = saved(&[(A, "logs", ""), (B, "media", "")]);
        check("s3://logs/x", Some(1), &all, "0 logs x");
    }

    #[test]
    fn an_address_leads_to_its_own_server() {
        let all = saved(&[(A, "logs", ""), (B, "logs", ""), (A, "", ""), (B, "", "")]);
        for here in [None, Some(0), Some(1)] {
            check("https://s3.a.example/logs/x", here, &all, "0 logs x");
            check("http://s3.b.example:9000/logs/x", here, &all, "1 logs x");
            check("HTTP://LOGS.S3.b.example:9000/x", here, &all, "1 logs x");
            check("https://s3.a.example/other/x/", here, &all, "2 other x/");
            check("http://s3.b.example:9000/other/", here, &all, "3 other ");
            check("http://s3.b.example:9000/", here, &all, "3  ");
        }
        // The server is known, and nothing on it fits. The other one has the bucket, and isn't meant.
        let all = saved(&[(A, "logs", ""), (B, "media", "")]);
        check(
            "http://s3.b.example:9000/logs/a/b.txt",
            Some(0),
            &all,
            "add http://s3.b.example:9000 logs a/",
        );
        assert_eq!(find("http://s3.b.example:9000/", None, &all), None);
        assert_eq!(
            find("http://s3.b.example:9000/logs/a?sig=1", None, &all),
            None
        );
        // A gateway below the path of another one, and a server that looks like a bucket of another one.
        let gateway = "https://s3.a.example/gate";
        let front = "https://logs.s3.a.example";
        let all = saved(&[(A, "", ""), (gateway, "", ""), (front, "", "")]);
        check("https://s3.a.example/gate/b/k", None, &all, "1 b k");
        check("https://s3.a.example/b/k", None, &all, "0 b k");
        check("https://logs.s3.a.example/b/k", None, &all, "2 b k");
        // With the scheme that was typed, if that makes a difference.
        let all = saved(&[
            ("http://nas.example", "", ""),
            ("https://nas.example", "", ""),
        ]);
        check("https://nas.example/b/k", None, &all, "1 b k");
        check("http://nas.example/b/k", None, &all, "0 b k");
    }

    #[test]
    fn a_server_that_nobody_saved_is_offered_if_it_looks_like_one() {
        let all = saved(&[(A, "", "")]);
        for (text, expected) in [
            (
                "https://s3.c.example:8443/logs/a%20b/c.txt",
                "add https://s3.c.example:8443 logs a b/",
            ),
            (
                "http://minio2.example/logs/",
                "add http://minio2.example logs ",
            ),
            (
                "http://10.0.0.7:9000/logs/x",
                "add http://10.0.0.7:9000 logs ",
            ),
            (
                "https://logs.s3.eu-west-1.amazonaws.com/x/y",
                "add https://s3.eu-west-1.amazonaws.com logs x/",
            ),
        ] {
            check(text, None, &all, expected);
        }
        for page in [
            "https://example.com/news/today",
            "https://css3.example/guide/",
            "https://s3.c.example/",
            "https://s3.c.example/logs/x?X-Amz-Signature=1",
            "https://s3.c.example/docs/#top",
            "https://eu-west-1.console.aws.amazon.com/s3/buckets/logs",
            "https://logs.s3-website-eu-west-1.amazonaws.com/x/y",
            "ftp://s3.c.example/logs/x",
            "https://",
            r"C:\logs",
            "logs",
        ] {
            assert_eq!(find(page, None, &all), None, "{page}");
        }
    }

    #[test]
    fn what_is_copied_leads_back() {
        let mut all = saved(&[
            (A, "logs", ""),
            (B, "logs", "2026/"),
            (B, "", ""),
            ("https://gw.example/s3", "logs", ""),
            (A, "", ""),
        ]);
        all.connections[0].addressing = bex_settings::Addressing::VirtualHost;
        let keys = [
            "",
            "2026/",
            "2026/a b+c.txt",
            "2026/100%25 #1?.txt",
            "2026/\u{5D3}\u{5D5}\u{5D7}/\u{5E9}\u{5DC}\u{5D5}\u{5DD} 1.txt",
            "2026/old.zip/x",
            "2026//x",
        ];
        for (index, bucket) in [
            (0, "logs"),
            (1, "logs"),
            (2, "other"),
            (3, "logs"),
            (4, "other"),
        ] {
            for key in keys {
                if index == 1 && key.is_empty() {
                    continue;
                }
                let place = Location::S3 {
                    conn: all.connections[index].conn_id(),
                    bucket: bucket.into(),
                    key: key.into(),
                };
                let copied = addresses([place].into_iter(), &all).remove(0);
                assert!(copied.starts_with("http") && copied.is_ascii(), "{copied}");
                for here in [None, Some(0), Some(2)] {
                    check(&copied, here, &all, &format!("{index} {bucket} {key}"));
                }
            }
        }
        // The bucket is in the path, also where Bex itself asks for it in the host.
        let copy = |place: Location| addresses([place].into_iter(), &all).remove(0);
        assert_eq!(copy(all.connections[0].location()), format!("{A}/logs/"));
        assert_eq!(
            copy(all.connections[1].location()),
            format!("{B}/logs/2026/")
        );
        // The location was removed meanwhile.
        let gone = Location::parse("s3://logs/a b").unwrap();
        assert_eq!(copy(gone.with_conn(&ConnId::new("9"))), "s3://logs/a b");
    }
}
