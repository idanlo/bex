//! What people paste where a bucket is asked for, and how servers are addressed.

use percent_encoding::percent_decode_str;

/// What a pasted address says. See [`Pasted::parse`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pasted {
    /// `None` for Amazon S3.
    pub endpoint: Option<String>,
    /// If the address says so.
    pub region: Option<String>,
    /// The bucket. Can be empty for the address of a server.
    pub bucket: String,
    /// What comes after the bucket.
    pub prefix: String,
    /// Whether the bucket stood in the path. Only addresses of a web server say anything about that.
    pub path_style: Option<bool>,
}

impl Pasted {
    /// Reads `s3://bucket/prefix`, the address of a bucket or object at Amazon in all its forms, a page of Amazon's web
    /// console, or `https://server/bucket/prefix` of another server. `None` for a plain bucket name and anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (scheme, rest) = text.split_once("://")?;
        let decode = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
        if scheme.eq_ignore_ascii_case("s3") {
            let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
            return (!bucket.is_empty()).then(|| Self {
                bucket: bucket.into(),
                prefix: prefix.into(),
                ..Self::default()
            });
        }
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let rest = rest.split('#').next()?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        let split = |path: &str| {
            let (bucket, prefix) = path.split_once('/').unwrap_or((path, ""));
            (decode(bucket), decode(prefix))
        };
        let asked = |name: &str| {
            let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
            pairs
                .filter(|(key, _)| *key == name)
                .map(|(_, value)| decode(value))
                .find(|value| !value.is_empty())
        };
        // https://eu-west-1.console.aws.amazon.com/s3/buckets/name?region=eu-west-1&prefix=a/
        if host.ends_with("console.aws.amazon.com") {
            let path = path
                .strip_prefix("s3/buckets/")
                .or_else(|| path.strip_prefix("s3/object/"))?;
            let (bucket, _) = split(path);
            return Some(Self {
                region: asked("region"),
                bucket,
                prefix: asked("prefix").unwrap_or_default(),
                ..Self::default()
            });
        }
        let amazon = host
            .strip_suffix(".amazonaws.com")
            .or_else(|| host.strip_suffix(".amazonaws.com.cn"));
        if let Some(name) = amazon {
            // `s3`, `s3.region`, `s3-region`, `s3.dualstack.region`, all of them maybe with `bucket.` in front.
            let service = name.rmatch_indices("s3").map(|(at, _)| at).find(|&at| {
                let before = at == 0 || name.as_bytes()[at - 1] == b'.';
                let after = name[at + 2..].bytes().next();
                before && matches!(after, None | Some(b'.' | b'-'))
            })?;
            let region = name[service + 2..]
                .trim_start_matches(['.', '-'])
                .trim_start_matches("dualstack.")
                .trim_start_matches("fips.");
            let region =
                (!region.is_empty() && !region.starts_with("website")).then(|| region.to_owned());
            let found = |bucket: String, prefix: String| Self {
                region,
                bucket,
                prefix,
                ..Self::default()
            };
            return Some(if service == 0 {
                let (bucket, prefix) = split(path);
                found(bucket, prefix)
            } else {
                found(name[..service - 1].into(), decode(path))
            });
        }
        let (bucket, prefix) = split(path);
        Some(Self {
            endpoint: Some(format!("{}://{host}", scheme.to_ascii_lowercase())),
            region: None,
            bucket,
            prefix,
            path_style: Some(true),
        })
    }
}

/// Where requests go.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Server {
    /// Amazon has a server for each region.
    Amazon,
    Own {
        is_https: bool,
        /// `host` or `host:port`, without the port that goes without saying.
        authority: String,
        /// Without the slash at the end. Some gateways have S3 below a path.
        path: String,
    },
}

impl Server {
    /// Reads an endpoint. `https://` is added when missing. `Err` says what is wrong.
    pub fn parse(endpoint: Option<&str>) -> Result<Self, String> {
        let Some(endpoint) = endpoint.map(str::trim).filter(|e| !e.is_empty()) else {
            return Ok(Self::Amazon);
        };
        // What somebody typed can hold a password, and this ends up in messages and logs.
        let shown = crate::proxy::without_sign_in(endpoint);
        let (scheme, rest) = endpoint.split_once("://").unwrap_or(("https", endpoint));
        let is_https = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => {
                return Err(format!("{shown} starts with neither https:// nor http://"));
            }
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let authority = authority.to_ascii_lowercase();
        let usual = if is_https { ":443" } else { ":80" };
        let authority = authority.strip_suffix(usual).unwrap_or(&authority);
        let url: Option<ureq::http::Uri> = format!("{scheme}://{authority}/").parse().ok();
        let is_good = url.is_some_and(|url| {
            url.host().is_some_and(|host| !host.is_empty()) && !authority.contains(['@', '?', '#'])
        });
        if !is_good {
            return Err(format!("{shown} is not an address"));
        }
        Ok(Self::Own {
            is_https,
            authority: authority.into(),
            path: match path.trim_matches('/') {
                "" => String::new(),
                path => format!("/{path}"),
            },
        })
    }

    pub fn is_https(&self) -> bool {
        !matches!(
            self,
            Self::Own {
                is_https: false,
                ..
            }
        )
    }

    /// The host, with its port, and the encoded path for a bucket and a key.
    pub fn place(
        &self,
        region: &str,
        bucket: Option<&str>,
        key: &str,
        in_host: bool,
    ) -> (String, String) {
        let (host, base) = match self {
            Self::Amazon => {
                let country = if region.starts_with("cn-") { ".cn" } else { "" };
                (format!("s3.{region}.amazonaws.com{country}"), "")
            }
            Self::Own {
                authority, path, ..
            } => (authority.clone(), path.as_str()),
        };
        let key = crate::sign::encode_path(key);
        match bucket {
            None => (host, format!("{base}/")),
            Some(bucket) if in_host && can_be_in_host(bucket, self.is_https()) => {
                (format!("{bucket}.{host}"), format!("{base}/{key}"))
            }
            Some(bucket) => {
                let bucket = crate::sign::encode_path(bucket);
                if key.is_empty() {
                    (host, format!("{base}/{bucket}"))
                } else {
                    (host, format!("{base}/{bucket}/{key}"))
                }
            }
        }
    }
}

/// Old buckets can have names that no host can have. And a certificate for `*.s3.region.amazonaws.com` doesn't cover
/// `a.b.s3.region.amazonaws.com`.
fn can_be_in_host(bucket: &str, is_https: bool) -> bool {
    let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (3..=63).contains(&bucket.len()) && bucket.bytes().all(|b| good(b) || (b == b'.' && !is_https))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_addresses() {
        let check = |text: &str, region: Option<&str>, bucket: &str, prefix: &str| {
            let got = Pasted::parse(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(
                (
                    got.endpoint.as_deref(),
                    got.region.as_deref(),
                    got.bucket.as_str(),
                    got.prefix.as_str()
                ),
                (None, region, bucket, prefix),
                "{text}"
            );
        };
        check("s3://b", None, "b", "");
        check(" S3://b/x/y z/ ", None, "b", "x/y z/");
        check("https://b.s3.amazonaws.com/x%20y/", None, "b", "x y/");
        check(
            "https://my.dotted.b.s3.eu-west-1.amazonaws.com/",
            Some("eu-west-1"),
            "my.dotted.b",
            "",
        );
        check(
            "https://s3.eu-west-1.amazonaws.com/b/x/",
            Some("eu-west-1"),
            "b",
            "x/",
        );
        check(
            "http://s3-eu-west-1.amazonaws.com/b",
            Some("eu-west-1"),
            "b",
            "",
        );
        check(
            "https://b.s3.dualstack.us-west-2.amazonaws.com/k?versionId=1",
            Some("us-west-2"),
            "b",
            "k",
        );
        check(
            "https://b.s3.cn-north-1.amazonaws.com.cn/k",
            Some("cn-north-1"),
            "b",
            "k",
        );
        check(
            "https://eu-west-1.console.aws.amazon.com/s3/buckets/b?region=eu-west-1&prefix=x/y%20z/&showversions=false",
            Some("eu-west-1"),
            "b",
            "x/y z/",
        );
        check("https://my-s3.s3.amazonaws.com/", None, "my-s3", "");
        let own = Pasted::parse("https://MinIO.local:9000/b/x/").unwrap();
        assert_eq!(own.endpoint.as_deref(), Some("https://minio.local:9000"));
        assert_eq!(
            (own.bucket.as_str(), own.prefix.as_str(), own.path_style),
            ("b", "x/", Some(true))
        );
        for text in [
            "bucket",
            "",
            "s3://",
            "ftp://x/y",
            "https://",
            r"C:\x",
            "https://ec2.amazonaws.com/x",
        ] {
            assert_eq!(Pasted::parse(text), None, "{text}");
        }
    }

    #[test]
    fn endpoints() {
        let own = |https, authority: &str, path: &str| {
            Ok(Server::Own {
                is_https: https,
                authority: authority.into(),
                path: path.into(),
            })
        };
        assert_eq!(Server::parse(None), Ok(Server::Amazon));
        assert_eq!(Server::parse(Some("  ")), Ok(Server::Amazon));
        assert_eq!(
            Server::parse(Some("minio.local:9000")),
            own(true, "minio.local:9000", "")
        );
        assert_eq!(Server::parse(Some("HTTP://A:80/")), own(false, "a", ""));
        assert_eq!(
            Server::parse(Some("https://a:443/s3/")),
            own(true, "a", "/s3")
        );
        assert_eq!(
            Server::parse(Some("http://[::1]:7070")),
            own(false, "[::1]:7070", "")
        );
        for bad in [
            "ftp://x",
            "https://",
            "http://a b",
            "https://u:p@h",
            "a:b:c",
        ] {
            assert!(Server::parse(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn places() {
        let amazon = |bucket: &str, key: &str, in_host| {
            Server::Amazon.place("eu-west-1", Some(bucket), key, in_host)
        };
        let host = "s3.eu-west-1.amazonaws.com";
        assert_eq!(
            amazon("buck", "a b", true),
            (format!("buck.{host}"), "/a%20b".into())
        );
        assert_eq!(amazon("a.b.c", "k", true), (host.into(), "/a.b.c/k".into()));
        assert_eq!(
            amazon("Old_one", "", true),
            (host.into(), "/Old_one".into())
        );
        assert_eq!(amazon("buck", "", false), (host.into(), "/buck".into()));
        assert_eq!(
            Server::Amazon.place("cn-north-1", None, "", true),
            ("s3.cn-north-1.amazonaws.com.cn".into(), "/".into())
        );
        let own = Server::parse(Some("http://h:1/s3")).unwrap();
        assert_eq!(
            own.place("r", Some("b.c"), "k/", true),
            ("b.c.h:1".into(), "/s3/k/".into())
        );
        assert_eq!(
            own.place("r", None, "", false),
            ("h:1".into(), "/s3/".into())
        );
    }
}
