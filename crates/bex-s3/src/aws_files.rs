//! `.aws\config` and `.aws\credentials`, by the rules of the AWS CLI.

use std::{collections::HashMap, fs, io, path::PathBuf, sync::Arc};

type Lookup = dyn Fn(&str) -> Option<String> + Send + Sync;

/// Where settings come from that don't belong to Bex: the environment and the AWS files. Tests have their own.
#[derive(Clone)]
pub(crate) struct Surroundings {
    variable: Arc<Lookup>,
    home: Option<PathBuf>,
}

impl Surroundings {
    /// Those of this process.
    pub fn real() -> Self {
        Self {
            variable: Arc::new(|name| std::env::var(name).ok()),
            home: std::env::home_dir(),
        }
    }

    #[cfg(test)]
    pub fn fake(variables: &[(&str, &str)], home: &std::path::Path) -> Self {
        let variables: HashMap<String, String> = variables
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        Self {
            variable: Arc::new(move |name| variables.get(name).cloned()),
            home: Some(home.into()),
        }
    }

    /// An environment variable that is set to something.
    pub fn variable(&self, name: &str) -> Option<String> {
        (self.variable)(name).filter(|value| !value.is_empty())
    }

    fn file(&self, variable: &str, name: &str) -> Option<PathBuf> {
        let own = self.variable(variable).map(PathBuf::from);
        own.or_else(|| Some(self.home.as_ref()?.join(".aws").join(name)))
    }

    /// Everything both files say. A missing file is an empty one. `Err` names the file that can't be read.
    pub fn profiles(&self) -> Result<Profiles, String> {
        let read = |path: Option<PathBuf>| -> Result<String, String> {
            let Some(path) = path else {
                return Ok(String::new());
            };
            match fs::read(&path) {
                Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
                Err(e) => Err(format!("can't read {}: {e}", path.display())),
            }
        };
        let mut all = Profiles::default();
        all.add(&read(self.file("AWS_CONFIG_FILE", "config"))?, true);
        // Second, because its keys win.
        all.add(
            &read(self.file("AWS_SHARED_CREDENTIALS_FILE", "credentials"))?,
            false,
        );
        Ok(all)
    }
}

/// Settings of one profile. Those of a group are named `group.name`: `s3.addressing_style`.
type Section = HashMap<String, String>;

/// The profiles of both files, in the order they appear.
#[derive(Default)]
pub(crate) struct Profiles {
    names: Vec<String>,
    profiles: HashMap<String, Section>,
    services: HashMap<String, Section>,
}

impl Profiles {
    fn add(&mut self, text: &str, is_config: bool) {
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(text); // Notepad used to add that
        let (mut section, mut group): (Option<(bool, String)>, String) = (None, String::new());
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = trimmed.strip_prefix('[') {
                let name = name.split(']').next().unwrap_or(name).trim();
                let unquoted = |name: &str| name.trim().trim_matches(['"', '\'']).to_owned();
                group.clear();
                section = match name.split_once(char::is_whitespace) {
                    Some(("profile", name)) if is_config => Some((true, unquoted(name))),
                    Some(("services", name)) if is_config => Some((false, unquoted(name))),
                    None if name == "default" || !is_config => Some((true, unquoted(name))),
                    Some(_) if !is_config => Some((true, unquoted(name))),
                    _ => None, // sso-session and others
                };
                if let Some((true, name)) = &section
                    && !self.profiles.contains_key(name)
                {
                    self.names.push(name.clone());
                    self.profiles.insert(name.clone(), Section::new());
                }
                continue;
            }
            let (Some((is_profile, name)), Some((key, value))) =
                (&section, trimmed.split_once('='))
            else {
                continue;
            };
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            let is_indented = line.starts_with([' ', '\t']);
            let key = if is_indented && !group.is_empty() {
                format!("{group}.{key}")
            } else {
                group = if value.is_empty() {
                    key.clone()
                } else {
                    String::new()
                };
                key
            };
            // A comment behind a value. Not in commands, where the sign can mean something.
            let comment = [" #", " ;", "\t#", "\t;"]
                .iter()
                .filter_map(|sign| value.find(sign))
                .min();
            let value = match comment {
                Some(at) if key != "credential_process" => value[..at].trim_end(),
                _ => value,
            };
            let sections = if *is_profile {
                &mut self.profiles
            } else {
                &mut self.services
            };
            sections
                .entry(name.clone())
                .or_default()
                .insert(key, value.to_owned());
        }
    }

    /// All names, as they appear in the files.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn has(&self, profile: &str) -> bool {
        self.profiles.contains_key(profile)
    }

    /// A setting of a profile that isn't empty.
    pub fn get(&self, profile: &str, key: &str) -> Option<&str> {
        let value = self.profiles.get(profile)?.get(key)?;
        Some(value.as_str()).filter(|value| !value.is_empty())
    }

    /// The server a profile is for, if it isn't Amazon's.
    pub fn endpoint(&self, profile: &str) -> Option<&str> {
        let service = self
            .get(profile, "services")
            .and_then(|name| self.services.get(name));
        let for_s3 = service.and_then(|service| service.get("s3.endpoint_url"));
        for_s3
            .map(String::as_str)
            .filter(|url| !url.is_empty())
            .or_else(|| self.get(profile, "endpoint_url"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "\u{FEFF}
# comment
[default]
region = eu-west-1

[profile work]
Region=eu-central-1   # where the office is
endpoint_url = https://s3.work.example
s3 =
  addressing_style = path
  max_concurrent_requests = 20
output = json
[profile \"with space\"]
credential_process = \"C:\\Program Files\\keys.exe\" --id 7 # not a comment
[profile split]
services = office
[services office]
dynamodb =
  endpoint_url = http://wrong
s3 =
  endpoint_url = http://right:9000
[sso-session corp]
region = nowhere
[work]
region = ignored
";
    const CREDENTIALS: &str = "[work]\r\naws_access_key_id = AKIA\r\naws_secret_access_key = a/b+c=\r\n\
                               ;x\r\n[only here]\r\naws_access_key_id=B\r\n[broken\r\nrubbish\r\n= x\r\n";

    fn files() -> Profiles {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join(".aws")).unwrap();
        fs::write(folder.path().join(".aws/config"), CONFIG).unwrap();
        fs::write(folder.path().join("other"), CREDENTIALS).unwrap();
        let other = folder.path().join("other");
        let variables = [("AWS_SHARED_CREDENTIALS_FILE", other.to_str().unwrap())];
        Surroundings::fake(&variables, folder.path())
            .profiles()
            .unwrap()
    }

    #[test]
    fn both_files() {
        let all = files();
        assert_eq!(
            all.names(),
            [
                "default",
                "work",
                "with space",
                "split",
                "only here",
                "broken"
            ]
        );
        assert_eq!(all.get("default", "region"), Some("eu-west-1"));
        assert_eq!(all.get("work", "region"), Some("eu-central-1"));
        assert_eq!(all.get("work", "aws_secret_access_key"), Some("a/b+c="));
        assert_eq!(all.get("work", "s3.addressing_style"), Some("path"));
        assert_eq!(all.get("work", "output"), Some("json"));
        assert_eq!(all.endpoint("work"), Some("https://s3.work.example"));
        assert_eq!(all.endpoint("split"), Some("http://right:9000"));
        assert_eq!(all.endpoint("default"), None);
        assert_eq!(
            all.get("with space", "credential_process"),
            Some("\"C:\\Program Files\\keys.exe\" --id 7 # not a comment")
        );
        assert!(!all.has("corp") && all.get("nope", "region").is_none());
    }

    #[test]
    fn no_files() {
        let folder = tempfile::tempdir().unwrap();
        let none = Surroundings::fake(&[], folder.path()).profiles().unwrap();
        assert!(none.names().is_empty());
        // A folder where the file should be.
        fs::create_dir_all(folder.path().join(".aws/config")).unwrap();
        assert!(Surroundings::fake(&[], folder.path()).profiles().is_err());
    }
}
