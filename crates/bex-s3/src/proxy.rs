//! Which proxy to use, if any.

use bex_platform::Secret;
use bex_settings::Proxy as Setting;

use crate::problem::{Fault, Problem, Result};

/// An address with a sign-in, `http://user:password@host:80`: the part up to the user, `user:password`, and the host.
fn parts(address: &str) -> Option<(&str, &str, &str)> {
    let is_scheme = |text: &&str| text.bytes().all(|b| b.is_ascii_alphanumeric());
    let scheme = address.split_once("://").map(|(scheme, _)| scheme);
    let start = scheme
        .filter(is_scheme)
        .map_or(0, |scheme| scheme.len() + 3);
    // The last one: somebody may type a password with an `@` in it as it is.
    let end = address[start..].rfind('@')? + start;
    Some((&address[..start], &address[start..end], &address[end + 1..]))
}

/// Takes the password out of an address. The user stays in it, and says that there is one.
pub(crate) fn split_password(address: &str) -> (String, Option<String>) {
    match parts(address).and_then(|(scheme, sign_in, host)| {
        let (user, password) = sign_in.split_once(':')?;
        Some((format!("{scheme}{user}@{host}"), password.to_owned()))
    }) {
        Some((address, password)) => (address, Some(password)),
        None => (address.to_owned(), None),
    }
}

/// Without user and password, for messages.
pub(crate) fn without_sign_in(address: &str) -> String {
    parts(address).map_or_else(
        || address.to_owned(),
        |(scheme, _, host)| format!("{scheme}{host}"),
    )
}

/// The setting with the password that `saved` has, if there is a user without one.
pub(crate) fn with_password(
    setting: &Setting,
    saved: impl FnOnce() -> Result<Option<Secret>>,
) -> Result<Setting> {
    if let Setting::Url(address) = setting
        && let Some((scheme, user, host)) = parts(address).filter(|p| !p.1.contains(':'))
        && let Some(password) = saved()?
    {
        let password = password.reveal();
        return Ok(Setting::Url(format!("{scheme}{user}:{password}@{host}")));
    }
    Ok(setting.clone())
}

/// The proxy for a server, or `None` to go there directly. Blocks: finding Windows' proxy can mean running a script from
/// the company's network.
pub(crate) fn choose(setting: &Setting, url: &str, is_amazon: bool) -> Result<Option<ureq::Proxy>> {
    let made = |address: &str| {
        ureq::Proxy::new(address).map(Some).map_err(|_| {
            let address = without_sign_in(address);
            Fault::new(Problem::Settings, format!("{address} is not a proxy"))
        })
    };
    match setting {
        Setting::None => Ok(None),
        Setting::Url(address) => {
            if address.trim_start().starts_with("socks") {
                // ureq would panic: Bex is built without support for these.
                return Err(Fault::new(Problem::Settings, "SOCKS proxies don't work"));
            }
            made(address.trim())
        }
        // A server of one's own is nearly always on this side of the proxy.
        Setting::Automatic if !is_amazon => Ok(None),
        Setting::Automatic => {
            // `HTTPS_PROXY`, which the AWS CLI uses too, with `NO_PROXY`.
            let set = ureq::Proxy::try_from_env().filter(|proxy| {
                use ureq::ProxyProtocol::{Http, Https};
                matches!(proxy.protocol(), Http | Https)
            });
            if set.is_some() {
                return Ok(set);
            }
            system(url).as_deref().map_or(Ok(None), made)
        }
    }
}

/// Windows' own proxy for a URL.
pub(crate) fn system(url: &str) -> Option<String> {
    #[cfg(windows)]
    let found = crate::win::proxy_for(url);
    #[cfg(not(windows))]
    let found: Option<Found> = None;
    let found = found?;
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(authority, |(host, _)| host);
    if is_exempt(host, &found.exempt) {
        return None;
    }
    first_for(scheme, &found.proxies)
}

/// What Windows says: `proxy:8080`, or `http=a:80;https=b:81`, and the hosts to reach directly: `*.local;<local>`.
#[derive(Debug, Default, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Found {
    pub proxies: String,
    pub exempt: String,
}

fn first_for(scheme: &str, proxies: &str) -> Option<String> {
    let mut any = None;
    for part in proxies.split([';', ' ']).filter(|part| !part.is_empty()) {
        let address = match part.split_once('=') {
            Some((which, address)) if which.eq_ignore_ascii_case(scheme) => {
                any = None;
                address
            }
            Some(_) => continue,
            None => part,
        };
        any = any.or_else(|| Some(address.to_owned()));
        if part.contains('=') {
            break;
        }
    }
    let address = any?;
    Some(if address.contains("://") {
        address
    } else {
        format!("http://{address}")
    })
}

fn is_exempt(host: &str, list: &str) -> bool {
    let host = host.to_ascii_lowercase();
    list.split([';', ' ']).any(|rule| {
        let rule = rule.trim().to_ascii_lowercase();
        if rule == "<local>" {
            return !host.contains('.');
        }
        !rule.is_empty() && matches(&rule, &host)
    })
}

/// `*` stands for any text.
fn matches(rule: &str, text: &str) -> bool {
    let mut parts = rule.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_lists() {
        assert_eq!(
            first_for("https", "p:8080").as_deref(),
            Some("http://p:8080")
        );
        assert_eq!(
            first_for("https", "http=a:80;https=b:81").as_deref(),
            Some("http://b:81")
        );
        assert_eq!(first_for("https", "http=a:80"), None);
        assert_eq!(first_for("https", "a:1;b:2").as_deref(), Some("http://a:1"));
        assert_eq!(
            first_for("http", "http=http://a:80").as_deref(),
            Some("http://a:80")
        );
        assert_eq!(first_for("https", ""), None);
    }

    #[test]
    fn exemptions() {
        let list = "*.corp.example;<local>;10.*;exact.example;*mid*end";
        for host in [
            "s3.corp.example",
            "S3.Corp.Example",
            "minio",
            "10.1.2.3",
            "exact.example",
            "a-mid-b-end",
        ] {
            assert!(is_exempt(host, list), "{host}");
        }
        for host in ["corp.example", "s3.amazonaws.com", "110.1.2.3", "mid.en"] {
            assert!(!is_exempt(host, list), "{host}");
        }
        assert!(!is_exempt("a.b", ""));
    }

    #[test]
    fn passwords_come_out_and_go_back_in() {
        for (whole, bare, password, host) in [
            (
                "http://me:pw@p:80",
                "http://me@p:80",
                Some("pw"),
                "http://p:80",
            ),
            ("me:pw@p", "me@p", Some("pw"), "p"),
            ("me:a:b@c://d@p", "me@p", Some("a:b@c://d"), "p"),
            ("http://:pw@p", "http://@p", Some("pw"), "http://p"),
            ("http://me:@p", "http://me@p", Some(""), "http://p"),
            ("http://me@p:80", "http://me@p:80", None, "http://p:80"),
            ("http://p:80", "http://p:80", None, "http://p:80"),
            ("p:80", "p:80", None, "p:80"),
            ("", "", None, ""),
        ] {
            let split = split_password(whole);
            assert_eq!((split.0.as_str(), split.1.as_deref()), (bare, password));
            assert_eq!(without_sign_in(whole), host);
            let saved = || Ok(password.map(Secret::new));
            let again = with_password(&Setting::Url(bare.into()), saved).unwrap();
            assert_eq!(again, Setting::Url(whole.into()));
        }
        // One that was just typed counts, and not the saved one.
        let typed = Setting::Url("http://me:new@p".into());
        let nobody_asks = || panic!("not needed");
        assert_eq!(with_password(&typed, nobody_asks).unwrap(), typed);
        let error = choose(
            &Setting::Url("http://me:pw@bad host".into()),
            "https://s3.example",
            false,
        );
        let error = format!("{:?}", error.unwrap_err());
        assert!(
            error.contains("bad host") && !error.contains("pw"),
            "{error}"
        );
    }

    #[test]
    fn settings() {
        let url = "https://s3.example";
        assert_eq!(choose(&Setting::Automatic, url, false).unwrap(), None);
        assert_eq!(choose(&Setting::None, url, true).unwrap(), None);
        let one = |address: &str| choose(&Setting::Url(address.into()), url, false);
        assert_eq!(one("http://p:3128").unwrap().unwrap().host(), "p");
        assert_eq!(one("p:3128").unwrap().unwrap().port(), 3128);
        assert!(one("socks5://p:1").is_err() && one("").is_err());
    }
}
