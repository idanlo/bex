//! Where the keys to sign with come from.

use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use bex_platform::{Secret, Secrets};
use bex_settings::SignIn;
use parking_lot::Mutex;

use crate::{
    aws_files::Surroundings,
    problem::{Fault, Problem, Result},
    sign::Credentials,
    time,
    wire::Stop,
};

/// Files and variables are looked at again after this, so that a new sign-in is noticed without restarting anything.
const FRESH_FOR: Duration = Duration::from_secs(60);

/// Temporary keys are replaced when they have less than this left.
const SPARE_SECONDS: i64 = 120;

/// A program that hands out keys may have to ask a server, or even the person.
const PROGRAM_TIME: Duration = Duration::from_secs(60);

const AWS_CLI: &str = "the AWS CLI";

/// The keys of one connection. Loaded when first needed, on the thread that needs them.
pub(crate) struct Keys {
    sign_in: SignIn,
    /// Where the secret of a typed key is.
    secret_name: String,
    /// A secret that was typed but not saved yet.
    typed: Option<Secret>,
    secrets: Arc<dyn Secrets>,
    around: Surroundings,
    loaded: Mutex<Option<(Instant, Option<Arc<Credentials>>)>>,
}

impl Keys {
    pub fn new(
        sign_in: SignIn,
        secret_name: String,
        typed: Option<Secret>,
        secrets: Arc<dyn Secrets>,
        around: Surroundings,
    ) -> Self {
        Self {
            sign_in,
            secret_name,
            typed,
            secrets,
            around,
            loaded: Mutex::default(),
        }
    }

    /// The keys to use now. `None` means that requests are not signed.
    pub fn get(&self, stop: &Stop) -> Result<Option<Arc<Credentials>>> {
        // Held while loading: several requests that start together then run a slow program once.
        let mut loaded = stop.lock(&self.loaded)?;
        if let Some((when, keys)) = &*loaded {
            let expires = keys.as_ref().and_then(|keys| keys.expires);
            let good = match expires {
                Some(end) => time::now() < end - SPARE_SECONDS,
                None => when.elapsed() < FRESH_FOR,
            };
            if good {
                return Ok(keys.clone());
            }
        }
        let keys = self.load(stop)?.map(Arc::new);
        *loaded = Some((Instant::now(), keys.clone()));
        Ok(keys)
    }

    /// Loads the keys again after the server refused `used`. Says whether there are others now.
    pub fn renew(&self, used: Option<&Arc<Credentials>>, stop: &Stop) -> bool {
        if let Ok(mut loaded) = stop.lock(&self.loaded) {
            let current = loaded.as_ref().and_then(|(_, keys)| keys.as_ref());
            if current == used {
                *loaded = None;
            }
        }
        self.get(stop).is_ok_and(|keys| keys.as_ref() != used)
    }

    fn load(&self, stop: &Stop) -> Result<Option<Credentials>> {
        let keys = match &self.sign_in {
            SignIn::None => return Ok(None),
            SignIn::AccessKey(id) => self.saved(id)?,
            SignIn::Environment => self.environment()?,
            SignIn::Profile(name) => self.profile(name, stop)?,
        };
        if keys
            .expires
            .is_some_and(|end| end - SPARE_SECONDS / 4 <= time::now())
        {
            return Err(Fault::new(
                Problem::SignInExpired,
                "the keys are out of date",
            ));
        }
        Ok(Some(keys))
    }

    fn saved(&self, id: &str) -> Result<Credentials> {
        let saved = || {
            self.secrets
                .get(&self.secret_name)
                .map_err(|e| Fault::new(Problem::NoSignIn, format!("can't read the secret: {e}")))
        };
        let secret = match &self.typed {
            Some(secret) => Some(secret.clone()),
            None => saved()?,
        };
        let secret = secret.ok_or_else(|| Fault::new(Problem::NoSignIn, "no saved secret"))?;
        Ok(Credentials {
            access_key: id.trim().to_owned(),
            secret_key: secret.reveal().trim().to_owned(),
            session_token: None,
            expires: None,
        })
    }

    fn environment(&self) -> Result<Credentials> {
        let get = |name: &str| {
            let missing = || Fault::new(Problem::NoSignIn, format!("{name} is not set"));
            self.around.variable(name).ok_or_else(missing)
        };
        Ok(Credentials {
            access_key: get("AWS_ACCESS_KEY_ID")?,
            secret_key: get("AWS_SECRET_ACCESS_KEY")?,
            session_token: self.around.variable("AWS_SESSION_TOKEN"),
            expires: self
                .around
                .variable("AWS_CREDENTIAL_EXPIRATION")
                .and_then(|text| time::from_iso(&text)),
        })
    }

    fn profile(&self, name: &str, stop: &Stop) -> Result<Credentials> {
        let all = self
            .around
            .profiles()
            .map_err(|why| Fault::new(Problem::NoSignIn, why))?;
        if !all.has(name) {
            return Err(Fault::new(
                Problem::NoSignIn,
                format!("there is no profile {name}"),
            ));
        }
        let get = |key: &str| all.get(name, key);
        // Signing in to these takes other services of Amazon. Their own program knows how.
        let elsewhere = [
            "role_arn",
            "web_identity_token_file",
            "sso_session",
            "sso_start_url",
            "login_session",
        ];
        let role_from_program = elsewhere.iter().any(|key| get(key).is_some());
        if !role_from_program
            && let (Some(access_key), Some(secret_key)) =
                (get("aws_access_key_id"), get("aws_secret_access_key"))
        {
            return Ok(Credentials {
                access_key: access_key.into(),
                secret_key: secret_key.into(),
                session_token: get("aws_session_token").map(str::to_owned),
                expires: None,
            });
        }
        if role_from_program {
            let mut command = Command::new("aws");
            command
                .args(["configure", "export-credentials", "--format", "process"])
                .args(["--profile", name]);
            return keys_from_program(command, AWS_CLI, stop);
        }
        if let Some(line) = get("credential_process") {
            let command = command_from_line(line).ok_or_else(|| {
                Fault::new(
                    Problem::NoSignIn,
                    "credential_process names no program".to_owned(),
                )
            })?;
            return keys_from_program(command, "credential_process", stop);
        }
        Err(Fault::new(
            Problem::NoSignIn,
            format!("the profile {name} has no keys"),
        ))
    }
}

/// The program, which may be in quotes, and the rest of the line.
fn split_program(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let (program, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => line.split_once(char::is_whitespace).unwrap_or((line, "")),
    };
    (!program.is_empty()).then_some((program, rest.trim()))
}

#[cfg(windows)]
fn command_from_line(line: &str) -> Option<Command> {
    use std::os::windows::process::CommandExt;
    let (program, rest) = split_program(line)?;
    let mut command = Command::new(program);
    command.raw_arg(rest); // each program splits its line itself on Windows
    Some(command)
}

#[cfg(not(windows))]
fn command_from_line(line: &str) -> Option<Command> {
    let (program, rest) = split_program(line)?;
    let mut command = Command::new(program);
    command.args(rest.split_whitespace().map(|part| part.trim_matches('"')));
    Some(command)
}

/// Runs a program that prints keys as JSON: <https://docs.aws.amazon.com/sdkref/latest/guide/feature-process-credentials.html>.
fn keys_from_program(mut command: Command, what: &str, stop: &Stop) -> Result<Credentials> {
    let refuse = |why: String| Fault::new(Problem::NoSignIn, format!("{what}: {why}"));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command.spawn().map_err(|e| {
        let name = command.get_program().to_string_lossy().into_owned();
        let fault = refuse(format!("can't start {name}: {e}"));
        if what == AWS_CLI && e.kind() == std::io::ErrorKind::NotFound {
            return Fault {
                problem: Problem::NoAwsCli,
                ..fault
            };
        }
        fault
    })?;
    let (ok, output, errors) = run(child, stop).map_err(|fault| match fault.problem {
        Problem::Cancelled => fault,
        _ => refuse(fault.message),
    })?;
    if !ok {
        let errors = errors.trim();
        let lower = errors.to_ascii_lowercase();
        let expired = ["expired", "sso login", "aws login", "sso session"]
            .iter()
            .any(|sign| lower.contains(sign));
        // The last lines say why. They come from the AWS CLI or a company's own program and hold no keys.
        let last: Vec<&str> = errors.lines().rev().take(2).collect();
        let last = last.into_iter().rev().collect::<Vec<_>>().join(" ");
        return Err(if expired {
            Fault::new(Problem::SignInExpired, last)
        } else {
            refuse(last)
        });
    }
    // The output isn't put in the error: it can hold a secret.
    let json: serde_json::Value =
        serde_json::from_str(&output).map_err(|_| refuse("it printed something else".into()))?;
    let get = |key: &str| {
        json.get(key)
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
    };
    let need = |key: &str| get(key).ok_or_else(|| refuse(format!("it didn't print {key}")));
    Ok(Credentials {
        access_key: need("AccessKeyId")?.into(),
        secret_key: need("SecretAccessKey")?.into(),
        session_token: get("SessionToken").map(str::to_owned),
        expires: get("Expiration").and_then(time::from_iso),
    })
}

/// Waits for a program: whether it succeeded, and what it printed to both outputs.
fn run(mut child: Child, stop: &Stop) -> Result<(bool, String, String)> {
    let (sender, receiver) = mpsc::channel();
    let pipes = (child.stdout.take(), child.stderr.take());
    let read = |pipe: Option<Box<dyn Read + Send>>, sender: mpsc::Sender<String>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            // A program that floods us is broken. It is stopped when the time is up.
            _ = pipe.map(|pipe| pipe.take(1 << 20).read_to_end(&mut bytes));
            _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
        });
    };
    let (error_sender, error_receiver) = mpsc::channel();
    read(pipes.0.map(|p| Box::new(p) as _), sender);
    read(pipes.1.map(|p| Box::new(p) as _), error_sender);

    let end = Instant::now() + PROGRAM_TIME;
    let result = loop {
        if let Err(stopped) = stop.check() {
            break Err(stopped);
        }
        if Instant::now() >= end {
            break Err(Fault::new(Problem::NoSignIn, "it took too long"));
        }
        // The end of its output comes a moment before the end of the program.
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.success()),
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(e) => break Err(Fault::new(Problem::NoSignIn, e.to_string())),
        }
    };
    if result.is_err() {
        _ = child.kill();
        _ = child.wait();
    }
    let ok = result?;
    // Something it started may still hold the pipe, so this doesn't wait for ever.
    let wait = Duration::from_secs(2);
    let output = receiver.recv_timeout(wait).unwrap_or_default();
    Ok((
        ok,
        output,
        error_receiver.recv_timeout(wait).unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_platform::MemorySecrets;
    #[cfg(unix)]
    use std::fs;
    use std::path::Path;

    fn keys(sign_in: SignIn, variables: &[(&str, &str)], home: &Path) -> Keys {
        Keys::new(
            sign_in,
            "s3/a".into(),
            None,
            Arc::new(MemorySecrets::default()),
            Surroundings::fake(variables, home),
        )
    }

    #[cfg(unix)]
    fn home(config: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join(".aws")).unwrap();
        fs::write(folder.path().join(".aws/config"), config).unwrap();
        folder
    }

    #[test]
    fn typed_and_saved() {
        let folder = tempfile::tempdir().unwrap();
        let mut keys = keys(SignIn::AccessKey("AKIA".into()), &[], folder.path());
        let missing = keys.get(&Stop::default()).unwrap_err();
        assert_eq!(missing.problem, Problem::NoSignIn);
        keys.secrets.set("s3/a", &Secret::new("saved\n")).unwrap();
        let got = keys.get(&Stop::default()).unwrap().unwrap();
        assert_eq!(
            (got.access_key.as_str(), got.secret_key.as_str()),
            ("AKIA", "saved")
        );
        keys.typed = Some(Secret::new("typed"));
        assert!(keys.renew(Some(&got), &Stop::default()));
        assert_eq!(
            keys.get(&Stop::default()).unwrap().unwrap().secret_key,
            "typed"
        );
        // Nothing new the second time.
        let now = keys.get(&Stop::default()).unwrap();
        assert!(!keys.renew(now.as_ref(), &Stop::default()));
    }

    #[test]
    fn from_the_environment() {
        let folder = tempfile::tempdir().unwrap();
        let get = |variables: &[(&str, &str)]| {
            keys(SignIn::Environment, variables, folder.path()).get(&Stop::default())
        };
        assert_eq!(get(&[]).unwrap_err().problem, Problem::NoSignIn);
        let some = [
            ("AWS_ACCESS_KEY_ID", "a"),
            ("AWS_SECRET_ACCESS_KEY", "b"),
            ("AWS_SESSION_TOKEN", "c"),
        ];
        assert_eq!(
            get(&some).unwrap().unwrap().session_token.as_deref(),
            Some("c")
        );
        let mut old = some.to_vec();
        old.push(("AWS_CREDENTIAL_EXPIRATION", "2020-01-01T00:00:00Z"));
        assert_eq!(get(&old).unwrap_err().problem, Problem::SignInExpired);
    }

    #[test]
    fn no_sign_in() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(
            keys(SignIn::None, &[], folder.path())
                .get(&Stop::default())
                .unwrap(),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn from_a_profile() {
        use std::os::unix::fs::PermissionsExt;
        let folder = home("");
        let program = folder.path().join("give keys");
        fs::write(
            &program,
            "#!/bin/sh\n\
             case $1 in\n\
             good) echo '{\"Version\":1,\"AccessKeyId\":\"P\",\"SecretAccessKey\":\"S\",\"SessionToken\":\"T\",\"Expiration\":\"2099-01-01T00:00:00Z\"}';;\n\
             old) echo 'The SSO session associated with this profile has expired' >&2; exit 255;;\n\
             slow) sleep 30;;\n\
             *) echo secret-stuff; esac\n",
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let program = program.display();
        fs::write(
            folder.path().join(".aws/config"),
            format!(
                "[profile plain]\naws_access_key_id=a\naws_secret_access_key=b\n\
                 [profile good]\ncredential_process = \"{program}\" good\n\
                 [profile old]\ncredential_process = \"{program}\" old\n\
                 [profile bad]\ncredential_process = \"{program}\" bad\n\
                 [profile slow]\ncredential_process = \"{program}\" slow\n\
                 [profile missing]\ncredential_process = /no/such/program\n\
                 [profile empty]\nregion = x\n"
            ),
        )
        .unwrap();
        let get = |name: &str| {
            keys(SignIn::Profile(name.into()), &[], folder.path()).get(&Stop::default())
        };
        assert_eq!(get("plain").unwrap().unwrap().secret_key, "b");
        let good = get("good").unwrap().unwrap();
        assert_eq!(
            (good.session_token.as_deref(), good.expires),
            (Some("T"), Some(4_070_908_800))
        );
        assert_eq!(get("old").unwrap_err().problem, Problem::SignInExpired);
        let bad = get("bad").unwrap_err();
        assert_eq!(bad.problem, Problem::NoSignIn);
        assert!(!bad.message.contains("secret-stuff"), "{}", bad.message);
        for name in ["missing", "empty", "nobody"] {
            assert_eq!(get(name).unwrap_err().problem, Problem::NoSignIn, "{name}");
        }

        // Asking for something slow can be stopped.
        let cancel = bex_core::Cancel::new();
        let stop = Stop::default().and(&cancel);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            cancel.cancel();
        });
        let start = Instant::now();
        let slow = keys(SignIn::Profile("slow".into()), &[], folder.path()).get(&stop);
        assert_eq!(slow.unwrap_err().problem, Problem::Cancelled);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn command_lines() {
        assert_eq!(
            split_program(r#""C:\Program Files\k.exe" --id 7"#),
            Some((r"C:\Program Files\k.exe", "--id 7"))
        );
        assert_eq!(
            split_program("aws-vault exec x"),
            Some(("aws-vault", "exec x"))
        );
        assert_eq!(split_program("tool"), Some(("tool", "")));
        assert_eq!(split_program("  "), None);
        assert_eq!(split_program("\"unfinished"), None);
    }
}
