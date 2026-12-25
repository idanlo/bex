//! What is typed into "Add S3 location", and the connection it makes. No window here, so all of it can be tested.

use bex_platform::Secret;
use bex_s3::Pasted;
use bex_settings::{
    AcceptedCertificate, Addressing, Connection, Connections, FetchedCertificate, Proxy, SignIn,
    Trust,
};

/// What most servers that are not Amazon's want to hear.
pub(crate) const REGION: &str = "us-east-1";

/// Where the keys come from, without the keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SignInKind {
    Profile,
    #[default]
    AccessKey,
    Environment,
    None,
}

impl SignInKind {
    /// In the order of the list.
    pub const ALL: [Self; 4] = [
        Self::Profile,
        Self::AccessKey,
        Self::Environment,
        Self::None,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Profile => "Profile in .aws\\credentials",
            Self::AccessKey => "Access key",
            Self::Environment => "Environment variables",
            Self::None => "No sign-in (public bucket)",
        }
    }
}

/// A field that can be wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Name,
    Endpoint,
    Bucket,
    Profile,
    KeyId,
    Secret,
}

/// Everything in the dialog.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Form {
    /// The connection that is edited. Empty for a new one.
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub sign_in: SignInKind,
    pub profile: String,
    pub key_id: String,
    /// Typed just now. `None` keeps the one that is saved.
    pub secret: Option<Secret>,
    /// The access key ID whose secret is saved, if there is one.
    pub saved_key_id: Option<String>,
    pub path_style: bool,
    pub trust: Trust,
    /// Certificates that were accepted in front of [`crate::certificate`].
    pub accepted: Vec<AcceptedCertificate>,
    /// Certificates of issuers that were fetched, because the server leaves them out.
    pub fetched: Vec<FetchedCertificate>,
    /// [`Connection::ask_at`] and [`Connection::told`].
    pub ask_at: Vec<String>,
    pub told: Vec<String>,
    pub proxy: Proxy,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            endpoint: String::new(),
            region: REGION.into(),
            bucket: String::new(),
            prefix: String::new(),
            sign_in: SignInKind::default(),
            profile: String::new(),
            key_id: String::new(),
            secret: None,
            saved_key_id: None,
            // Every server that is not Amazon's understands these; the other kind needs a DNS entry for each bucket.
            path_style: true,
            trust: Trust::System,
            accepted: Vec::new(),
            fetched: Vec::new(),
            ask_at: Vec::new(),
            told: Vec::new(),
            proxy: Proxy::Automatic,
        }
    }
}

impl Form {
    /// For editing. The secret is not in it: once saved it is never shown again.
    pub fn of(connection: &Connection) -> Self {
        let c = connection.clone();
        let mut form = Self {
            id: c.id,
            name: c.name,
            path_style: match c.addressing {
                Addressing::Path => true,
                Addressing::VirtualHost => false,
                Addressing::Automatic => c.endpoint.is_some(),
            },
            endpoint: c.endpoint.unwrap_or_default(),
            region: c.region,
            bucket: c.bucket,
            prefix: c.prefix,
            trust: c.trust,
            accepted: c.accepted,
            fetched: c.fetched,
            ask_at: c.ask_at,
            told: c.told,
            proxy: c.proxy,
            ..Self::default()
        };
        match c.sign_in {
            SignIn::Profile(name) => {
                form.sign_in = SignInKind::Profile;
                form.profile = name;
            }
            SignIn::AccessKey(id) => {
                form.sign_in = SignInKind::AccessKey;
                form.saved_key_id = Some(id.clone());
                form.key_id = id;
            }
            SignIn::Environment => form.sign_in = SignInKind::Environment,
            SignIn::None => form.sign_in = SignInKind::None,
        }
        form
    }

    /// The connection, to test or to save.
    pub fn connection(&self) -> Connection {
        Connection {
            id: self.id.clone(),
            name: self.name.trim().into(),
            endpoint: Some(complete_endpoint(&self.endpoint)).filter(|e| !e.is_empty()),
            region: match self.region.trim() {
                "" => REGION.into(),
                region => region.into(),
            },
            bucket: self.bucket.trim().into(),
            prefix: self.prefix.trim().into(),
            sign_in: match self.sign_in {
                SignInKind::Profile => SignIn::Profile(self.profile.clone()),
                SignInKind::AccessKey => SignIn::AccessKey(self.key_id.trim().into()),
                SignInKind::Environment => SignIn::Environment,
                SignInKind::None => SignIn::None,
            },
            addressing: if self.path_style {
                Addressing::Path
            } else {
                Addressing::VirtualHost
            },
            trust: self.trust.clone(),
            accepted: self.accepted.clone(),
            fetched: self.fetched.clone(),
            ask_at: self.ask_at.clone(),
            told: self.told.clone(),
            proxy: self.proxy.clone(),
        }
    }

    /// The name that is filled in while nobody typed one: the bucket's, or the server's. With a number behind it if
    /// another location has that already, as Windows does with files.
    pub fn suggested_name(&self, saved: &Connections) -> String {
        let name = self.plain_name();
        if name.is_empty() || !self.is_taken(&name, saved) {
            return name;
        }
        (2..)
            .map(|number| format!("{name} ({number})"))
            .find(|name| !self.is_taken(name, saved))
            .unwrap_or(name)
    }

    /// Whether another location has this name. Names are the same in upper and lower case.
    fn is_taken(&self, name: &str, saved: &Connections) -> bool {
        let name = name.to_lowercase();
        let mut others = saved.connections.iter().filter(|c| c.id != self.id);
        others.any(|c| c.name.to_lowercase() == name)
    }

    fn plain_name(&self) -> String {
        match self.bucket.trim() {
            "" => {
                let address = host_and_port(&self.endpoint).unwrap_or_default();
                split_port(&address).0.into()
            }
            bucket => bucket.into(),
        }
    }

    /// What has to be corrected before anything is worth trying, in the order of the fields.
    ///
    /// There is no default for the endpoint. Bex goes to no server that nobody typed, not even to Amazon's.
    pub fn problems(&self, saved: &Connections) -> Vec<(Field, String)> {
        let mut problems = Vec::new();
        let name = self.name.trim();
        if name.is_empty() {
            problems.push((Field::Name, "Give this location a name.".into()));
        } else if self.is_taken(name, saved) {
            let text = format!("There's already an S3 location named {name}.");
            problems.push((Field::Name, text));
        }
        if let Some(text) = endpoint_problem(&self.endpoint) {
            problems.push((Field::Endpoint, text.into()));
        }
        let bucket = self.bucket.trim();
        if bucket.contains(['/', '\\', ' ']) {
            let text = "A bucket's name has no slashes or spaces. A folder goes in Prefix.";
            problems.push((Field::Bucket, text.into()));
        } else if bucket.is_empty() && !self.prefix.trim().is_empty() {
            problems.push((Field::Bucket, "Which bucket is the prefix in?".into()));
        } else if bucket.is_empty() && self.sign_in == SignInKind::None {
            let text = "Without a sign-in, S3 doesn't list buckets. Enter the bucket's name.";
            problems.push((Field::Bucket, text.into()));
        }
        match self.sign_in {
            SignInKind::Profile if self.profile.is_empty() => {
                problems.push((Field::Profile, "Choose a profile.".into()));
            }
            SignInKind::AccessKey => {
                if self.key_id.trim().is_empty() {
                    problems.push((Field::KeyId, "Enter the access key ID.".into()));
                }
                if !self.keeps_secret() && self.secret.is_none() {
                    problems.push((Field::Secret, "Enter the secret access key.".into()));
                }
            }
            _ => {}
        }
        problems
    }

    /// Whether the secret that is saved still belongs to the access key ID that is typed.
    pub fn keeps_secret(&self) -> bool {
        self.saved_key_id.as_deref() == Some(self.key_id.trim())
    }

    /// Takes a pasted address apart. Returns whether `text` was one: `s3://bucket/prefix`, or the address of a bucket on
    /// a web server.
    pub fn paste_bucket(&mut self, text: &str) -> bool {
        let Some(pasted) = Pasted::parse(text).filter(|pasted| !pasted.bucket.is_empty()) else {
            return false;
        };
        let is_web = !text.trim_start().to_ascii_lowercase().starts_with("s3:");
        self.bucket = pasted.bucket;
        self.prefix = pasted.prefix;
        match pasted.endpoint {
            Some(endpoint) => self.endpoint = endpoint,
            // An address of Amazon's. It is the person who named it, and it is written out so that everybody sees it.
            None if is_web => {
                let region = pasted.region.clone().unwrap_or_else(|| REGION.into());
                self.endpoint = format!("https://s3.{region}.amazonaws.com");
            }
            None => {}
        }
        if let Some(region) = pasted.region {
            self.region = region;
        }
        if let Some(path_style) = pasted.path_style {
            self.path_style = path_style;
        }
        true
    }

    /// The same for what was pasted in Endpoint, where a whole address is most at hand. Only while there is no bucket: some
    /// gateways have S3 below a path, and then the path has to stay.
    pub fn paste_endpoint(&mut self) -> bool {
        let pasted = self.endpoint.clone();
        if !self.bucket.trim().is_empty() || !self.paste_bucket(&pasted) {
            return false;
        }
        if self.endpoint == pasted {
            // `s3://bucket/prefix` doesn't say where the server is.
            self.endpoint.clear();
        }
        true
    }
}

/// How much of `new` was put in at once, if `old` was there before.
pub(crate) fn inserted(old: &str, new: &str) -> usize {
    let same = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| {
        a.zip(b).take_while(|(a, b)| a == b).count()
    };
    let (before, after) = (old.chars().count(), new.chars().count());
    let front = same(&mut old.chars(), &mut new.chars());
    let back = same(&mut old.chars().rev(), &mut new.chars().rev());
    after - front - back.min(before.min(after) - front)
}

/// `https://` in front when there is nothing, and no slash behind.
pub(crate) fn complete_endpoint(typed: &str) -> String {
    let typed = typed.trim().trim_end_matches('/');
    if typed.is_empty() || typed.contains("://") {
        typed.into()
    } else {
        format!("https://{typed}")
    }
}

fn endpoint_problem(typed: &str) -> Option<&'static str> {
    let endpoint = complete_endpoint(typed);
    if endpoint.is_empty() {
        return Some(
            "Enter the address of the S3 server, for example https://s3.company.local:9000.",
        );
    }
    let scheme = endpoint.split("://").next().unwrap_or_default();
    if !["http", "https"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return Some("The address of an S3 server starts with https:// or http://.");
    }
    let host = host_and_port(&endpoint).unwrap_or_default();
    let port_is_wrong = split_port(&host)
        .1
        .is_some_and(|port| port.parse::<u16>().is_err());
    if host.is_empty() || host.contains([' ', '\\', '@']) || port_is_wrong {
        return Some("This isn't an address. Write it like https://s3.company.local:9000.");
    }
    None
}

/// `s3.company.local:9000` of an endpoint.
pub(crate) fn host_and_port(endpoint: &str) -> Option<String> {
    let endpoint = complete_endpoint(endpoint);
    let (_, rest) = endpoint.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (!host.is_empty()).then(|| host.to_owned())
}

/// `s3/backups` of `https://gateway.local/s3/backups`.
pub(crate) fn path(endpoint: &str) -> Option<&str> {
    let (_, rest) = endpoint.split_once("://").unwrap_or(("", endpoint));
    let (_, path) = rest.split_once('/')?;
    Some(path.trim_matches('/')).filter(|path| !path.is_empty())
}

/// The two parts of `s3.company.local:9000` or `[::1]:9000`.
pub(crate) fn split_port(address: &str) -> (&str, Option<&str>) {
    match address.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') || name.ends_with(']') => (name, Some(port)),
        _ => (address, None),
    }
}

/// Whether the endpoint is encrypted.
pub(crate) fn is_https(endpoint: &str) -> bool {
    complete_endpoint(endpoint)
        .to_ascii_lowercase()
        .starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> Form {
        Form {
            name: "backups".into(),
            endpoint: "s3.dc1.example.internal".into(),
            bucket: "backups-prod".into(),
            key_id: "AKIA".into(),
            secret: Some(Secret::new("s")),
            ..Form::default()
        }
    }

    fn wrong(form: &Form, saved: &Connections) -> Vec<Field> {
        form.problems(saved).into_iter().map(|(f, _)| f).collect()
    }

    #[test]
    fn an_empty_form_goes_nowhere() {
        let none = Connections::default();
        assert_eq!(
            wrong(&Form::default(), &none),
            [Field::Name, Field::Endpoint, Field::KeyId, Field::Secret]
        );
        // Above all: without an endpoint there is no server to fall back on.
        let form = Form {
            endpoint: "  ".into(),
            ..filled()
        };
        assert_eq!(wrong(&form, &none), [Field::Endpoint]);
        assert_eq!(form.connection().endpoint, None);
        assert_eq!(wrong(&filled(), &none), []);
    }

    #[test]
    fn endpoints() {
        for good in [
            "s3.local",
            "https://s3.local:9000/",
            "http://127.0.0.1:7070",
            "https://[::1]:9000",
            "https://gateway.local/s3",
            " HTTPS://S3.LOCAL ",
        ] {
            assert_eq!(endpoint_problem(good), None, "{good}");
        }
        for bad in [
            "",
            "ftp://s3.local",
            "https://",
            "https://a b",
            "https://s3.local:port",
        ] {
            assert!(endpoint_problem(bad).is_some(), "{bad}");
        }
        assert_eq!(complete_endpoint(" s3.local/ "), "https://s3.local");
        assert_eq!(
            host_and_port("https://s3.local:9000/x"),
            Some("s3.local:9000".into())
        );
    }

    #[test]
    fn names_fill_themselves_in() {
        let none = Connections::default();
        let mut form = filled();
        assert_eq!(form.suggested_name(&none), "backups-prod");
        form.bucket.clear();
        assert_eq!(form.suggested_name(&none), "s3.dc1.example.internal");
        form.endpoint = "http://127.0.0.1:7070".into();
        assert_eq!(form.suggested_name(&none), "127.0.0.1");
        form.endpoint = "https://[::1]:7070".into();
        assert_eq!(form.suggested_name(&none), "[::1]");
    }

    #[test]
    fn a_name_that_is_taken_gets_a_number() {
        let named = |id: &str, name: &str| {
            let form = Form {
                id: id.into(),
                name: name.into(),
                ..filled()
            };
            form.connection()
        };
        let mut saved = Connections {
            connections: vec![named("a", "NAS"), named("b", "nas (2)")],
            ..Default::default()
        };
        let mut form = Form {
            bucket: "nas".into(),
            ..Form::default()
        };
        assert_eq!(form.suggested_name(&saved), "nas (3)");
        // Its own name is not taken.
        form.id = "a".into();
        assert_eq!(form.suggested_name(&saved), "nas");
        saved.connections.remove(1);
        form.id = "c".into();
        assert_eq!(form.suggested_name(&saved), "nas (2)");
        // Nothing to call it yet.
        assert_eq!(Form::default().suggested_name(&saved), "");
    }

    #[test]
    fn names_are_unique_and_a_location_does_not_clash_with_itself() {
        let mut saved = Connections::default();
        let mut one = filled().connection();
        one.id = "1".into();
        saved.connections.push(one.clone());
        let mut form = filled();
        form.name = "BACKUPS ".into();
        assert_eq!(wrong(&form, &saved), [Field::Name]);
        assert_eq!(wrong(&Form::of(&one), &saved), []);
    }

    #[test]
    fn a_secret_stays_until_the_key_changes() {
        let mut one = filled().connection();
        one.id = "1".into();
        let mut form = Form::of(&one);
        assert!(form.secret.is_none() && form.keeps_secret());
        form.key_id = "OTHER".into();
        assert_eq!(wrong(&form, &Connections::default()), [Field::Secret]);
        assert!(!format!("{:?}", filled()).contains("\"s\""));
    }

    #[test]
    fn pasted_addresses_fill_the_other_fields() {
        let mut form = filled();
        assert!(!form.paste_bucket("just-a-name"));
        assert!(form.paste_bucket("s3://releases/2026/q4/"));
        assert_eq!(
            (&*form.endpoint, &*form.bucket, &*form.prefix),
            ("s3.dc1.example.internal", "releases", "2026/q4/")
        );
        assert!(form.paste_bucket("http://minio.local:9000/logs/a/"));
        assert_eq!(
            (&*form.endpoint, &*form.bucket, &*form.prefix),
            ("http://minio.local:9000", "logs", "a/")
        );
        assert!(form.paste_bucket("https://public.s3.eu-west-1.amazonaws.com/x/"));
        assert_eq!(
            (&*form.endpoint, &*form.region, &*form.bucket),
            ("https://s3.eu-west-1.amazonaws.com", "eu-west-1", "public")
        );
    }

    #[test]
    fn an_address_pasted_as_the_endpoint_is_taken_apart() {
        let paste = |endpoint: &str, bucket: &str| {
            let mut form = Form {
                endpoint: endpoint.into(),
                bucket: bucket.into(),
                ..filled()
            };
            let taken = form.paste_endpoint();
            (taken, form.endpoint, form.bucket, form.prefix)
        };
        let found = |endpoint: &str, bucket: &str, prefix: &str| {
            (true, endpoint.into(), bucket.into(), prefix.into())
        };
        assert_eq!(
            paste("https://s3.local:9000/backups/2026/", ""),
            found("https://s3.local:9000", "backups", "2026/")
        );
        assert_eq!(
            paste("s3://backups/2026/", ""),
            found("", "backups", "2026/")
        );
        for (endpoint, bucket) in [
            ("https://s3.local:9000/", ""),
            ("s3.local", ""),
            ("https://gateway.local/s3", "backups"),
        ] {
            let left = (false, endpoint.into(), bucket.into(), String::new());
            assert_eq!(paste(endpoint, bucket), left);
        }
        assert_eq!(path("https://gateway.local/s3/x/"), Some("s3/x"));
        assert_eq!(path("https://gateway.local/"), None);
        assert_eq!(path("gateway.local"), None);
    }

    #[test]
    fn pasting_is_told_from_typing() {
        for (old, new, expected) in [
            ("", "https://a/b", 11),
            ("https://a", "https://ab", 1),
            ("https://old/x", "https://new/x", 3),
            ("aaa", "aaaa", 1),
            ("aaaa", "aaa", 0),
            ("abc", "", 0),
            ("same", "same", 0),
            ("\u{5D0}\u{5D1}", "\u{5D0}\u{5D2}\u{5D1}", 1),
        ] {
            assert_eq!(inserted(old, new), expected, "{old:?} {new:?}");
        }
    }

    #[test]
    fn what_is_saved_comes_back() {
        for form in [
            filled(),
            Form {
                sign_in: SignInKind::Profile,
                profile: "dc1-readonly".into(),
                path_style: false,
                ..filled()
            },
        ] {
            let connection = form.connection();
            assert_eq!(Form::of(&connection).connection(), connection);
        }
    }
}
