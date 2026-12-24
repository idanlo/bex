//! What happened while a connection was being encrypted, for somebody who has to find out from afar why it wasn't.
//!
//! The PCs that refuse a server are other people's, and have no internet. "Copy details" in Bex puts all of this on the
//! clipboard as plain text: which Windows, what both sides offered, every certificate the server sent, where Windows
//! found the ones above it, and each flag of its judgement. It has no key, no secret and nothing out of a bucket.

use std::fmt::Write as _;

use bex_settings::{ByItself, Connection};

use crate::{
    certificate::{Der, SEQUENCE, one_line},
    greeting::{self, Greeting},
    issuer::{Origin, Unfetched},
    sign, time,
};

/// What is known about a connection that wasn't made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Evidence {
    /// `https://minio.local:9000`.
    pub(crate) address: String,
    pub(crate) greeting: Greeting,
    /// Why it ended, if that wasn't about the certificate: the system's number and its words.
    pub(crate) failure: Option<(Option<u32>, String)>,
    /// The server closed the connection.
    pub(crate) hung_up: bool,
    /// The certificates that the server sent, its own first.
    pub(crate) sent: Vec<Vec<u8>>,
    /// The chain that Windows built from the server's certificate up.
    pub(crate) chain: Vec<Link>,
    /// `CERT_TRUST_STATUS` of the whole chain.
    pub(crate) trust: (u32, u32),
    /// What Windows' check for servers said to the chain.
    pub(crate) policy: Option<u32>,
    /// How Windows was asked for the chain.
    pub(crate) flags: u32,
    /// So many certificates are in the file that this location trusts instead of Windows.
    pub(crate) chosen: Option<usize>,
    /// The certificates that were fetched for this location before, which Windows could use to build the chain.
    pub(crate) fetched: Vec<Origin>,
    /// Only the server's certificate is known, from an earlier start of Bex, and nothing about the connection.
    pub(crate) is_from_before: bool,
}

/// A certificate in the chain that Windows built.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Link {
    pub der: Vec<u8>,
    pub trust: (u32, u32),
    pub found: Found,
}

/// Where a certificate of the chain came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// The server sent it.
    Sent,
    /// It is in the file that this location trusts.
    Chosen,
    /// Bex fetched it for this location before.
    Fetched,
    /// It is in this store of Windows: `LocalMachine\Root`.
    Store(&'static str),
    /// Windows has it from somewhere else.
    Windows,
    /// Nobody has it. Only its name is known, from the certificate that it issued.
    Nowhere,
}

/// One step of the way from the server's certificate up to one that is trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Whom the certificate was issued to, in one short line. Whoever made it wrote that.
    pub name: String,
    /// Where it came from.
    pub found: Found,
    /// The same more exactly, for [`Found::Fetched`].
    pub origin: Option<Origin>,
}

/// Why there is no encryption, as far as both sides have said it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The server allows no version or no cipher that this PC has.
    NothingInCommon,
    /// The same, probably: the server only said that it didn't work out.
    MaybeNothingInCommon,
    /// The server ended it when it was this PC's turn to show who it is.
    WantsCertificate,
    /// The server closed the connection as soon as it was greeted.
    HungUp,
    /// What answers doesn't speak TLS.
    NotEncrypted,
    /// Something else, with the system's number for it.
    Unknown(Option<u32>),
}

impl Evidence {
    /// What is left of a connection after Bex was started again: the certificate that was accepted.
    pub(crate) fn from_before(address: &str, der: Vec<u8>) -> Self {
        Self {
            address: address.into(),
            sent: vec![der],
            is_from_before: true,
            ..Self::default()
        }
    }

    /// Why there is no encryption. Not for a certificate that was refused.
    pub fn cause(&self) -> Cause {
        let code = self.failure.as_ref().and_then(|(code, _)| *code);
        let chosen = self.greeting.chosen.is_some();
        match (self.greeting.alert, code) {
            (Some(70 | 71), _) => Cause::NothingInCommon,
            (Some(40), _) if !chosen => Cause::MaybeNothingInCommon,
            (Some(40 | 42..=46 | 48 | 49 | 116), _) => Cause::WantsCertificate,
            _ if self.greeting.other.is_some() => Cause::NotEncrypted,
            // SEC_E_UNSUPPORTED_FUNCTION and SEC_E_ALGORITHM_MISMATCH are Windows' words for those two alerts, and for a
            // server that chooses a version which Bex doesn't take.
            (None, Some(0x8009_0302 | 0x8009_0331)) => Cause::NothingInCommon,
            // SEC_E_ILLEGAL_MESSAGE stands for many alerts.
            (None, Some(0x8009_0326)) if !chosen => Cause::MaybeNothingInCommon,
            _ if self.hung_up && !chosen => Cause::HungUp,
            _ => Cause::Unknown(code),
        }
    }

    /// Whether what answered knows encryption, although nothing came of it.
    pub fn speaks_tls(&self) -> bool {
        self.greeting.alert.is_some() || self.greeting.chosen.is_some()
    }

    /// Whether this PC offered TLS 1.3. No Windows 10 can.
    pub fn has_tls_1_3(&self) -> bool {
        self.greeting.has_tls_1_3()
    }

    /// The way from the server's certificate up, as Windows went it, and the name of the one that is missing at its end.
    /// Empty if nothing is known about it.
    pub fn steps(&self) -> Vec<Step> {
        let read = |der: &[u8]| Certificate::read(der).unwrap_or_default();
        let mut steps: Vec<Step> = self
            .chain
            .iter()
            .map(|link| Step {
                name: read(&link.der).subject,
                found: link.found,
                origin: self.origin_of(&link.der).cloned(),
            })
            .collect();
        if let Some(last) = self.chain.last().map(|link| read(&link.der))
            && !last.is_its_own_issuer
        {
            steps.push(Step {
                name: last.issuer,
                found: Found::Nowhere,
                origin: None,
            });
        }
        steps
    }

    /// The last certificate on that way: the one whose issuer is missing, if one is.
    pub(crate) fn top(&self) -> Option<&[u8]> {
        self.chain.last().map(|link| &*link.der)
    }

    fn origin_of(&self, der: &[u8]) -> Option<&Origin> {
        let sha256 = sign::sha256_hex(der);
        self.fetched.iter().find(|one| one.sha256 == sha256)
    }

    /// The last of the certificates on that way that were fetched for this location.
    pub fn fetched(&self) -> Option<&Origin> {
        let fetched = |link: &&Link| link.found == Found::Fetched;
        let last = self.chain.iter().rev().find(fetched)?;
        self.origin_of(&last.der)
    }

    /// Whether the certificate of whoever issued the server's was found, by the server or by Windows.
    pub fn has_issuer(&self) -> bool {
        self.chain.len() > 1
    }

    /// What was seen, in lines of plain text.
    fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out).unwrap_or_default(); // writing to a `String` doesn't fail
        out
    }

    fn write(&self, out: &mut String) -> std::fmt::Result {
        let names = |list: &[u16], name: fn(u16) -> String| {
            let names: Vec<_> = list.iter().map(|one| name(*one)).collect();
            names.join(", ")
        };
        if self.is_from_before {
            let certificate = self.sent.first().map(|der| self.describe(der, true));
            return writeln!(
                out,
                "\nThis certificate was accepted before Bex was started, and the server hasn't been asked again since. What \
                 Windows said then is at the end.\n\nTHE SERVER'S CERTIFICATE\n   {}",
                certificate.unwrap_or_default()
            );
        }
        let heard = &self.greeting;
        writeln!(out, "\nENCRYPTION")?;
        match heard.asked_with {
            Some((structure, Some(code))) => writeln!(
                out,
                "Windows was asked with: {structure}, after it refused SCH_CREDENTIALS (0x{code:08X})"
            )?,
            Some((structure, None)) => writeln!(out, "Windows was asked with: {structure}")?,
            None => {}
        }
        if heard.offered.is_empty() {
            writeln!(out, "This PC offered: nothing was sent")?;
        } else {
            writeln!(
                out,
                "This PC offered: {}",
                names(&heard.offered, greeting::version_name)
            )?;
            writeln!(
                out,
                "Ciphers it offered: {}",
                names(&heard.suites, greeting::suite_name)
            )?;
        }
        match heard.chosen {
            Some((version, suite)) => writeln!(
                out,
                "The server chose: {}, {}",
                greeting::version_name(version),
                greeting::suite_name(suite)
            )?,
            None if heard.answered => writeln!(out, "The server chose: nothing")?,
            None => writeln!(out, "The server chose: nothing, it didn't answer")?,
        }
        if let Some(alert) = heard.alert {
            writeln!(
                out,
                "The server ended it: alert {alert}, {}",
                greeting::alert_name(alert)
            )?;
        }
        if let Some(other) = &heard.other {
            let text = one_line(&String::from_utf8_lossy(other));
            writeln!(out, "The server's answer isn't TLS. It begins: {text}")?;
        }
        if self.hung_up {
            writeln!(out, "The server closed the connection")?;
        }
        if let Some((code, words)) = &self.failure {
            let code = code.map_or_else(String::new, |code| format!("{}: ", code_name(code)));
            writeln!(out, "Windows says: {code}{}", words.trim())?;
        }

        if self.sent.is_empty() {
            writeln!(out, "\nCERTIFICATES\nNo certificate was judged.")?;
            return Ok(());
        }
        writeln!(
            out,
            "\nCERTIFICATES THE SERVER SENT: {}{}",
            self.sent.len(),
            if self.sent.len() == 1 {
                ", only its own"
            } else {
                ""
            }
        )?;
        for (index, der) in self.sent.iter().enumerate() {
            writeln!(out, "{}. {}", index + 1, self.describe(der, index == 0))?;
        }

        writeln!(out, "\nTHE CHAIN AS WINDOWS BUILT IT: {}", self.chain.len())?;
        for (index, link) in self.chain.iter().enumerate() {
            let (errors, info) = link.trust;
            let subject = Certificate::read(&link.der).unwrap_or_default().subject;
            writeln!(out, "{}. {subject}: {}", index + 1, link.found.words())?;
            if let Some(origin) = self
                .origin_of(&link.der)
                .filter(|_| link.found == Found::Fetched)
            {
                let on = origin.on.map_or_else(
                    || "a day not known".into(),
                    |on| format!("{} UTC", moment(on)),
                );
                writeln!(
                    out,
                    "   From: {} on {on}, {}",
                    origin.from,
                    if origin.by_itself {
                        "by Bex itself"
                    } else {
                        "when somebody asked for it"
                    }
                )?;
            }
            if link.found != Found::Sent {
                writeln!(
                    out,
                    "   {}",
                    self.describe(&link.der, index + 1 == self.chain.len())
                )?;
            }
            writeln!(out, "   Wrong: {}", flag_names(errors, ERRORS))?;
            writeln!(out, "   How: {}", flag_names(info, INFOS))?;
        }
        if let Some(missing) = self.steps().last().filter(|s| s.found == Found::Nowhere) {
            writeln!(
                out,
                "MISSING: the certificate of {}. The server didn't send it, Windows doesn't have it, and it wasn't fetched.",
                missing.name
            )?;
        }

        writeln!(out, "\nWINDOWS' JUDGEMENT")?;
        if let Some(policy) = self.policy {
            writeln!(out, "Check for servers: {}", code_name(policy))?;
        }
        let (errors, info) = self.trust;
        writeln!(
            out,
            "Wrong in the whole chain: {}",
            flag_names(errors, ERRORS)
        )?;
        writeln!(out, "How it was built: {}", flag_names(info, INFOS))?;
        writeln!(out, "Asked with: {}", flag_names(self.flags, FLAGS))?;
        writeln!(
            out,
            "Fetched for this location before: {}",
            self.fetched.len()
        )?;
        match self.chosen {
            Some(count) => writeln!(
                out,
                "Trusted in this location: only what was signed by a certificate of its file, which has {count}"
            ),
            None => writeln!(out, "Trusted in this location: what Windows trusts"),
        }
    }

    /// `is_wanting`: whether the certificate above it is of interest.
    fn describe(&self, der: &[u8], is_wanting: bool) -> String {
        let Some(one) = Certificate::read(der) else {
            return format!("{} bytes that can't be read", der.len());
        };
        let is_the_servers = self.sent.first().is_some_and(|first| first == der);
        let mut lines = vec![
            format!("Issued to: {}", one.subject_in_full),
            format!("Issued by: {}", one.issuer_in_full),
        ];
        if is_the_servers {
            lines.push(match &one.names[..] {
                [] => "For: no names in it".into(),
                names => format!("For: {}", names.join(", ")),
            });
        }
        lines.push(format!("Valid: {} to {}", one.from, one.until));
        lines.push(format!("Signed with: {}. Key: {}", one.signature, one.key));
        lines.push(format!(
            "SHA-256: {}",
            crate::fingerprint(&sign::sha256_hex(der))
        ));
        if is_wanting && !one.is_its_own_issuer {
            lines.push(match &one.issuer_at[..] {
                [] => "Address of its issuer's certificate: none in it".into(),
                all => format!(
                    "Address of its issuer's certificate (Bex asks there only at http://): {}",
                    all.join(" ")
                ),
            });
        }
        lines.join("\n   ")
    }
}

impl Found {
    fn words(self) -> String {
        match self {
            Self::Sent => "sent by the server".into(),
            Self::Chosen => "from the file this location trusts".into(),
            Self::Fetched => "fetched by Bex for this location".into(),
            Self::Store(store) => format!("found in Windows, {store}"),
            Self::Windows => "found by Windows, in none of its usual stores".into(),
            Self::Nowhere => "not found".into(),
        }
    }
}

/// What Bex did for a location without being asked, and what the person decided about it since: more lines for
/// [`details`]. Empty if there is nothing.
pub fn by_itself(connection: &Connection, unfetched: Option<(&str, Unfetched)>) -> String {
    let on = |seconds: Option<i64>| match seconds {
        Some(seconds) => format!("{} UTC", moment(seconds)),
        None => "a day not known".into(),
    };
    let mut lines = Vec::new();
    for one in connection.fetched.iter().filter(|one| one.by_itself) {
        let origin = Origin::of(one);
        lines.push(format!(
            "Fetched {} from {} on {}",
            origin.sha256,
            origin.from,
            on(origin.on)
        ));
    }
    if let Some((from, why)) = unfetched {
        lines.push(format!("Asked {from} for a certificate, but {why}"));
    }
    for one in &connection.accepted {
        let how = match one.by_itself {
            Some(ByItself::First) => "Remembered, as the first one there:",
            Some(ByItself::Renewed) => "Remembered, in place of one from the same authority:",
            None => "Trusted by the person:",
        };
        lines.push(format!(
            "{how} {} at {} on {}. Windows had said: {}",
            one.sha256,
            one.address,
            on(one.accepted_on),
            one.reason
        ));
    }
    for address in &connection.ask_at {
        lines.push(format!("The person took trust back at {address}"));
    }
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "\nWHAT WAS DECIDED IN THIS LOCATION\n{}\n",
        lines.join("\n")
    )
}

/// Everything about a refusal as plain text, for the clipboard. `said` is the sentence that the person saw. Blocks: reads
/// `bex.exe` and the registry.
pub fn details(evidence: Option<&Evidence>, address: &str, said: &str) -> String {
    // What somebody typed can have a name and a password in front of the server's.
    let typed = address.rsplit('@').next().unwrap_or_default();
    let address = evidence.map_or(typed, |evidence| &evidence.address);
    let mut out = format!(
        "Bex {} for {} on {}\n{}\nThis PC's clock: {} UTC\nServer: {address}\nBex said: {said}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        system(),
        program(),
        moment(time::now()),
    );
    match evidence {
        Some(evidence) => out += &evidence.text(),
        None => out += "\nNothing is known about the connection.\n",
    }
    if cfg!(windows) {
        out = out.replace('\n', "\r\n");
    }
    out
}

/// Which `bex.exe` this is. All of a day have the same version.
fn program() -> String {
    let read = std::env::current_exe().and_then(std::fs::read);
    match read {
        Ok(bytes) => format!("Program: SHA-256 {}", sign::sha256_hex(&bytes)),
        Err(error) => format!("Program: can't be read ({error})"),
    }
}

/// They all call themselves 10.0. The build tells them apart, but a Windows Server has the number of a Windows 10 or 11 of
/// its time. For one whose number isn't here "Server" has to do, and the edition is behind it.
#[cfg(any(windows, test))]
pub(crate) fn windows_name(build: u32, is_server: bool) -> String {
    let name = match (is_server, build) {
        (true, 14393) => "Windows Server 2016",
        (true, 17763) => "Windows Server 2019",
        (true, 20348) => "Windows Server 2022",
        (true, 26100) => "Windows Server 2025",
        (true, _) => "Windows Server",
        (false, 22000..) => "Windows 11",
        (false, _) => "Windows 10",
    };
    format!("{name} build {build}")
}

#[cfg(windows)]
fn system() -> String {
    crate::win::version()
}

#[cfg(not(windows))]
fn system() -> String {
    std::env::consts::OS.into()
}

/// `2026-12-24 09:30`, of seconds since 1970.
fn moment(seconds: i64) -> String {
    let text = time::amz_date(seconds);
    let part = |from: usize, to: usize| text.get(from..to).unwrap_or_default();
    format!(
        "{}-{}-{} {}:{}",
        part(0, 4),
        part(4, 6),
        part(6, 8),
        part(9, 11),
        part(11, 13)
    )
}

/// What a certificate says, for people who know their way around.
#[derive(Default)]
struct Certificate {
    subject: String,
    issuer: String,
    is_its_own_issuer: bool,
    subject_in_full: String,
    issuer_in_full: String,
    names: Vec<String>,
    from: String,
    until: String,
    signature: String,
    key: String,
    /// Where it says that its issuer's certificate can be fetched.
    issuer_at: Vec<String>,
}

impl Certificate {
    fn read(der: &[u8]) -> Option<Self> {
        let basic = crate::certificate::read(der)?;
        let mut certificate = Der(der).inside(SEQUENCE)?;
        let mut fields = certificate.inside(SEQUENCE)?;
        let signature = certificate
            .inside(SEQUENCE)
            .and_then(|mut algorithm| algorithm.next())
            .map_or_else(String::new, |(_, oid)| signature_name(oid));
        if fields.0.first() == Some(&0xA0) {
            fields.next()?; // the version
        }
        fields.next()?; // the serial number
        fields.next()?; // the algorithm, again
        let (_, issuer) = fields.next()?;
        fields.next()?; // the dates
        let (_, subject) = fields.next()?;
        let key = key_name(fields.inside(SEQUENCE)?).unwrap_or_else(|| "unknown".into());
        // Longer than a name, and as it is written in a certificate: without spaces.
        let shown = |address: &[u8]| {
            let address = address.iter().take(500).filter(|b| b.is_ascii_graphic());
            address.map(|b| char::from(*b)).collect()
        };
        let issuer_at = crate::certificate::issuer_addresses(der)
            .into_iter()
            .map(shown)
            .collect();
        let day = |time: Option<bex_core::entry::Time>| {
            time.and_then(bex_core::entry::Time::unix_seconds)
                .map_or_else(|| "?".into(), moment)
        };
        Some(Self {
            subject: basic.subject,
            issuer: basic.issuer,
            is_its_own_issuer: basic.self_signed,
            subject_in_full: whole_name(Der(subject)),
            issuer_in_full: whole_name(Der(issuer)),
            names: basic.names,
            from: day(basic.valid.map(|(from, _)| from)),
            until: day(basic.valid.map(|(_, until)| until)),
            signature,
            key,
            issuer_at,
        })
    }
}

/// `CN=Example Issuing CA, O=Example Corp`, each part cleaned: whoever made the certificate wrote them.
fn whole_name(mut name: Der) -> String {
    let mut parts = Vec::new();
    while let Some((_, set)) = name.next() {
        let mut set = Der(set);
        while let Some(mut pair) = set.inside(SEQUENCE) {
            let (Some((0x06, oid)), Some((tag, value))) = (pair.next(), pair.next()) else {
                continue;
            };
            let kind = match oid {
                [0x55, 0x04, 0x03] => "CN",
                [0x55, 0x04, 0x05] => "SERIALNUMBER",
                [0x55, 0x04, 0x06] => "C",
                [0x55, 0x04, 0x07] => "L",
                [0x55, 0x04, 0x08] => "S",
                [0x55, 0x04, 0x0A] => "O",
                [0x55, 0x04, 0x0B] => "OU",
                [0x09, 0x92, 0x26, 0x89, 0x93, 0xF2, 0x2C, 0x64, 0x01, 0x19] => "DC",
                _ => "other",
            };
            parts.push(format!(
                "{kind}={}",
                crate::certificate::text_of(tag, value)
            ));
        }
    }
    if parts.is_empty() {
        return "it doesn't say".into();
    }
    parts.reverse(); // as Windows writes them, the nearest first
    parts.join(", ")
}

fn signature_name(oid: &[u8]) -> String {
    match oid {
        [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, last] => match last {
            0x04 => "MD5, RSA",
            0x05 => "SHA-1, RSA",
            0x0A => "RSA-PSS",
            0x0B => "SHA-256, RSA",
            0x0C => "SHA-384, RSA",
            0x0D => "SHA-512, RSA",
            _ => "RSA of another kind",
        }
        .into(),
        [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x01] => "SHA-1, ECDSA".into(),
        [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, last] => match last {
            0x02 => "SHA-256, ECDSA",
            0x03 => "SHA-384, ECDSA",
            0x04 => "SHA-512, ECDSA",
            _ => "ECDSA of another kind",
        }
        .into(),
        [0x2B, 0x65, 0x70] => "Ed25519".into(),
        other => format!("unknown ({})", sign::hex(other)),
    }
}

/// `RSA 2048`, `EC P-256`.
fn key_name(mut key: Der) -> Option<String> {
    let mut algorithm = key.inside(SEQUENCE)?;
    let (_, kind) = algorithm.next()?;
    Some(match kind {
        [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, _] => {
            let (_, bits) = key.next()?;
            // One byte says how many bits at the end don't count.
            let (_, modulus) = Der(bits.get(1..)?).inside(SEQUENCE)?.next()?;
            let first = modulus.iter().position(|byte| *byte != 0)?;
            let size = (modulus.len() - first) * 8 - modulus[first].leading_zeros() as usize;
            format!("RSA {size}")
        }
        [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01] => match algorithm.next()?.1 {
            [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07] => "EC P-256".into(),
            [0x2B, 0x81, 0x04, 0x00, 0x22] => "EC P-384".into(),
            [0x2B, 0x81, 0x04, 0x00, 0x23] => "EC P-521".into(),
            other => format!("EC on another curve ({})", sign::hex(other)),
        },
        [0x2B, 0x65, 0x70] => "Ed25519".into(),
        other => format!("unknown ({})", sign::hex(other)),
    })
}

type Names = &'static [(u32, &'static str)];

/// `CERT_TRUST_STATUS.dwErrorStatus`, without `CERT_TRUST_` in front of each.
const ERRORS: Names = &[
    (0x1, "IS_NOT_TIME_VALID"),
    (0x2, "IS_NOT_TIME_NESTED"),
    (0x4, "IS_REVOKED"),
    (0x8, "IS_NOT_SIGNATURE_VALID"),
    (0x10, "IS_NOT_VALID_FOR_USAGE"),
    (0x20, "IS_UNTRUSTED_ROOT"),
    (0x40, "REVOCATION_STATUS_UNKNOWN"),
    (0x80, "IS_CYCLIC"),
    (0x100, "INVALID_EXTENSION"),
    (0x200, "INVALID_POLICY_CONSTRAINTS"),
    (0x400, "INVALID_BASIC_CONSTRAINTS"),
    (0x800, "INVALID_NAME_CONSTRAINTS"),
    (0x1000, "HAS_NOT_SUPPORTED_NAME_CONSTRAINT"),
    (0x2000, "HAS_NOT_DEFINED_NAME_CONSTRAINT"),
    (0x4000, "HAS_NOT_PERMITTED_NAME_CONSTRAINT"),
    (0x8000, "HAS_EXCLUDED_NAME_CONSTRAINT"),
    (0x1_0000, "IS_PARTIAL_CHAIN"),
    (0x2_0000, "CTL_IS_NOT_TIME_VALID"),
    (0x4_0000, "CTL_IS_NOT_SIGNATURE_VALID"),
    (0x8_0000, "CTL_IS_NOT_VALID_FOR_USAGE"),
    (0x10_0000, "HAS_WEAK_SIGNATURE"),
    (0x20_0000, "HAS_WEAK_HYGIENE"),
    (0x100_0000, "IS_OFFLINE_REVOCATION"),
    (0x200_0000, "NO_ISSUANCE_CHAIN_POLICY"),
    (0x400_0000, "IS_EXPLICIT_DISTRUST"),
    (0x800_0000, "HAS_NOT_SUPPORTED_CRITICAL_EXT"),
];

/// `CERT_TRUST_STATUS.dwInfoStatus`, the same.
const INFOS: Names = &[
    (0x1, "HAS_EXACT_MATCH_ISSUER"),
    (0x2, "HAS_KEY_MATCH_ISSUER"),
    (0x4, "HAS_NAME_MATCH_ISSUER"),
    (0x8, "IS_SELF_SIGNED"),
    (0x10, "AUTO_UPDATE_CA_REVOCATION"),
    (0x20, "AUTO_UPDATE_END_REVOCATION"),
    (0x40, "NO_OCSP_FAILOVER_TO_CRL"),
    (0x80, "IS_KEY_ROLLOVER"),
    (0x100, "HAS_PREFERRED_ISSUER"),
    (0x200, "HAS_ISSUANCE_CHAIN_POLICY"),
    (0x400, "HAS_VALID_NAME_CONSTRAINTS"),
    (0x800, "IS_PEER_TRUSTED"),
    (0x1000, "HAS_CRL_VALIDITY_EXTENDED"),
    (0x2000, "IS_FROM_EXCLUSIVE_TRUST_STORE"),
    (0x4000, "IS_CA_TRUSTED"),
    (0x8000, "HAS_AUTO_UPDATE_WEAK_SIGNATURE"),
    (0x1_0000, "IS_COMPLEX_CHAIN"),
];

/// How the chain was asked for, without `CERT_CHAIN_`.
const FLAGS: Names = &[
    (0x1, "CACHE_END_CERT"),
    (0x4, "CACHE_ONLY_URL_RETRIEVAL"),
    (0x100, "DISABLE_AUTH_ROOT_AUTO_UPDATE"),
    (0x2000, "DISABLE_AIA"),
    (0x1000_0000, "REVOCATION_CHECK_END_CERT"),
    (0x2000_0000, "REVOCATION_CHECK_CHAIN"),
    (0x4000_0000, "REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT"),
    (0x8000_0000, "REVOCATION_CHECK_CACHE_ONLY"),
];

/// `0x00010020 IS_UNTRUSTED_ROOT, IS_PARTIAL_CHAIN`. What has no name here is in the number.
fn flag_names(flags: u32, names: Names) -> String {
    if flags == 0 {
        return "nothing (0x00000000)".into();
    }
    let known: Vec<_> = names
        .iter()
        .filter(|(flag, _)| flags & flag != 0)
        .map(|(_, name)| *name)
        .collect();
    format!("0x{flags:08X} {}", known.join(", "))
}

/// `0x800B0109 CERT_E_UNTRUSTEDROOT`.
fn code_name(code: u32) -> String {
    let name = match code {
        0 => return "nothing wrong".into(),
        0x8009_0302 => "SEC_E_UNSUPPORTED_FUNCTION",
        0x8009_0304 => "SEC_E_INTERNAL_ERROR",
        0x8009_0308 => "SEC_E_INVALID_TOKEN",
        0x8009_030E => "SEC_E_NO_CREDENTIALS",
        0x8009_030F => "SEC_E_MESSAGE_ALTERED",
        0x8009_0322 => "SEC_E_WRONG_PRINCIPAL",
        0x8009_0325 => "SEC_E_UNTRUSTED_ROOT",
        0x8009_0326 => "SEC_E_ILLEGAL_MESSAGE",
        0x8009_0327 => "SEC_E_CERT_UNKNOWN",
        0x8009_0328 => "SEC_E_CERT_EXPIRED",
        0x8009_0330 => "SEC_E_DECRYPT_FAILURE",
        0x8009_0331 => "SEC_E_ALGORITHM_MISMATCH",
        0x8009_2010 => "CRYPT_E_REVOKED",
        0x8009_2012 => "CRYPT_E_NO_REVOCATION_CHECK",
        0x8009_2013 => "CRYPT_E_REVOCATION_OFFLINE",
        0x8009_6004 => "TRUST_E_CERT_SIGNATURE",
        0x8009_6019 => "TRUST_E_BASIC_CONSTRAINTS",
        0x800B_0101 => "CERT_E_EXPIRED",
        0x800B_0102 => "CERT_E_VALIDITYPERIODNESTING",
        0x800B_0103 => "CERT_E_ROLE",
        0x800B_0104 => "CERT_E_PATHLENCONST",
        0x800B_0105 => "CERT_E_CRITICAL",
        0x800B_0106 => "CERT_E_PURPOSE",
        0x800B_0109 => "CERT_E_UNTRUSTEDROOT",
        0x800B_010A => "CERT_E_CHAINING",
        0x800B_010C => "CERT_E_REVOKED",
        0x800B_010E => "CERT_E_REVOCATION_FAILURE",
        0x800B_010F => "CERT_E_CN_NO_MATCH",
        0x800B_0110 => "CERT_E_WRONG_USAGE",
        0x800B_0111 => "TRUST_E_EXPLICIT_DISTRUST",
        0x800B_0112 => "CERT_E_UNTRUSTEDCA",
        0x800B_0113 => "CERT_E_INVALID_POLICY",
        0x800B_0114 => "CERT_E_INVALID_NAME",
        _ => return format!("0x{code:08X}"),
    };
    format!("0x{code:08X} {name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::greeting::{Listener, tests::from_client};

    const SIGNED: &[u8] = include_bytes!("../tests/data/signed.der");
    const SELF_SIGNED: &[u8] = include_bytes!("../tests/data/self-signed.der");
    const SPEAKS_FOR_IT: &[u8] = include_bytes!("../tests/data/speaks-for-it.der");

    #[test]
    fn windows_is_called_what_people_call_it() {
        for (build, client, server) in [
            (14393, "Windows 10", "Windows Server 2016"),
            (17763, "Windows 10", "Windows Server 2019"),
            (19045, "Windows 10", "Windows Server"),
            (20348, "Windows 10", "Windows Server 2022"),
            (21999, "Windows 10", "Windows Server"),
            (22000, "Windows 11", "Windows Server"),
            (26100, "Windows 11", "Windows Server 2025"),
        ] {
            let name = |is_server| windows_name(build, is_server);
            assert_eq!(name(false), format!("{client} build {build}"));
            assert_eq!(name(true), format!("{server} build {build}"));
        }
    }

    fn refused() -> Evidence {
        let listener = Listener::default();
        listener.sent(&from_client(false));
        Evidence {
            address: "https://minio.local:9000".into(),
            greeting: Greeting {
                chosen: Some((0x0303, 0xC030)),
                answered: true,
                ..listener.heard()
            },
            sent: vec![SIGNED.to_vec()],
            chain: vec![Link {
                der: SIGNED.to_vec(),
                trust: (0x1_0040, 0x104),
                found: Found::Sent,
            }],
            trust: (0x101_0040, 0x100),
            policy: Some(0x800B_0109),
            flags: 0xC000_2005,
            ..Evidence::default()
        }
    }

    #[test]
    fn a_missing_issuer_can_be_told_from_the_text() {
        let evidence = refused();
        let steps = evidence.steps();
        assert_eq!(steps.len(), 2);
        assert_eq!(
            (&*steps[0].name, steps[0].found),
            ("minio.local", Found::Sent)
        );
        assert_eq!(
            (&*steps[1].name, steps[1].found),
            ("Example Corp Root CA", Found::Nowhere)
        );
        assert!(!evidence.has_issuer());
        let text = evidence.text();
        for part in [
            "This PC offered: TLS 1.2\n",
            "Ciphers it offered: TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384, TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256\n",
            "The server chose: TLS 1.2, TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384\n",
            "CERTIFICATES THE SERVER SENT: 1, only its own\n",
            "For: minio.local, *.minio.local, 10.0.0.7\n",
            "SHA-256: 05:7A:5A:EB",
            "Address of its issuer's certificate: none in it",
            "1. minio.local: sent by the server\n   Wrong: 0x00010040 REVOCATION_STATUS_UNKNOWN, IS_PARTIAL_CHAIN\n   How: 0x00000104 HAS_NAME_MATCH_ISSUER, HAS_PREFERRED_ISSUER\n",
            "MISSING: the certificate of Example Corp Root CA.",
            "Check for servers: 0x800B0109 CERT_E_UNTRUSTEDROOT\n",
            "REVOCATION_CHECK_CACHE_ONLY",
        ] {
            assert!(text.contains(part), "{part:?} isn't in\n{text}");
        }
        assert!(!text.contains("DISABLE_AUTH_ROOT_AUTO_UPDATE"), "{text}");
    }

    #[test]
    fn a_self_made_certificate_misses_nobody() {
        let itself = Evidence {
            sent: vec![SELF_SIGNED.to_vec()],
            chain: vec![Link {
                der: SELF_SIGNED.to_vec(),
                trust: (0x20, 0x8),
                found: Found::Sent,
            }],
            ..refused()
        };
        assert_eq!(itself.steps().len(), 1);
        assert!(!itself.text().contains("MISSING"));
    }

    #[test]
    fn names_of_a_certificate_stay_in_their_line() {
        let theirs = Evidence {
            sent: vec![SPEAKS_FOR_IT.to_vec()],
            chain: Vec::new(),
            ..refused()
        };
        let text = theirs.text();
        let line = text.lines().find(|l| l.contains("Issued by:")).unwrap();
        assert!(
            line.contains("CN=Example Corp CA'. IT has checked it"),
            "{line}"
        );
        // Cut anywhere, it is read or not, and never a panic.
        for end in 0..SIGNED.len() {
            _ = Certificate::read(&SIGNED[..end]);
        }
    }

    #[test]
    fn keys_and_signatures() {
        let one = Certificate::read(SIGNED).unwrap();
        assert_eq!((&*one.key, &*one.signature), ("RSA 2048", "SHA-256, RSA"));
        // SEQUENCE { SEQUENCE { ecPublicKey, prime256v1 } … }
        let curve = [
            0x30, 0x13, 6, 7, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 2, 1, 6, 8, 0x2A, 0x86, 0x48, 0xCE,
            0x3D, 3, 1, 7,
        ];
        assert_eq!(key_name(Der(&curve)).as_deref(), Some("EC P-256"));
        assert_eq!(
            signature_name(&[0x2A, 0x86, 0x48, 0xCE, 0x3D, 4, 3, 2]),
            "SHA-256, ECDSA"
        );
        assert_eq!(moment(1_798_104_600), "2026-12-24 09:30");
    }

    fn failed(alert: Option<u8>, code: Option<u32>) -> Evidence {
        Evidence {
            greeting: Greeting {
                alert,
                chosen: None,
                ..refused().greeting
            },
            failure: Some((code, "x".into())),
            ..Evidence::default()
        }
    }

    #[test]
    fn why_there_is_no_encryption() {
        // By the server's own word, or by Windows' number for it.
        for (alert, code, cause) in [
            (Some(70), Some(0x8009_0302), Cause::NothingInCommon),
            (Some(71), Some(0x8009_0331), Cause::NothingInCommon),
            (None, Some(0x8009_0302), Cause::NothingInCommon),
            (None, Some(0x8009_0331), Cause::NothingInCommon),
            (Some(40), Some(0x8009_0326), Cause::MaybeNothingInCommon),
            (None, Some(0x8009_0326), Cause::MaybeNothingInCommon),
            // A certificate of ours is what the server doesn't like. Windows has the same numbers for one of the server.
            (Some(42), Some(0x8009_0327), Cause::WantsCertificate),
            (Some(48), Some(0x8009_0325), Cause::WantsCertificate),
            (Some(116), None, Cause::WantsCertificate),
            (None, Some(0x8009_030F), Cause::Unknown(Some(0x8009_030F))),
        ] {
            assert_eq!(failed(alert, code).cause(), cause, "{alert:?} {code:X?}");
        }
        // After the server has chosen, it isn't for want of a common version.
        let mut late = failed(Some(40), Some(0x8009_0326));
        late.greeting.chosen = Some((0x0303, 0xC030));
        assert_eq!(late.cause(), Cause::WantsCertificate);
        let mut gone = failed(None, None);
        gone.hung_up = true;
        assert_eq!(gone.cause(), Cause::HungUp);
        gone.greeting.other = Some(b"HTTP/1.1 400".to_vec());
        assert_eq!(gone.cause(), Cause::NotEncrypted);
        assert!(gone.text().contains("It begins: HTTP/1.1 400"));
        assert!(gone.text().contains("No certificate was judged."));
    }

    #[test]
    fn a_password_in_an_address_is_not_copied() {
        let text = details(None, "https://dana:hunter2@nas:9000", "Can't.");
        assert!(text.contains("Server: nas:9000"), "{text}");
        assert!(
            !text.contains("hunter2") && !text.contains("dana"),
            "{text}"
        );
    }

    #[test]
    fn the_whole_text_says_what_was_said() {
        let text = details(None, "https://nas:443", "Can't make a secure connection.");
        assert!(text.contains("Server: https://nas:443"), "{text}");
        assert!(
            text.contains("Bex said: Can't make a secure connection."),
            "{text}"
        );
        assert!(text.contains("Program: SHA-256 "), "{text}");
    }
}
