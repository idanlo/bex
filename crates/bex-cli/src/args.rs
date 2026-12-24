//! Command line arguments: `--flag`, `--option value`, and the rest in order.

use std::{ffi::OsString, path::Path, str::FromStr};

use bex_core::{location::Location, path::LocalPath};

use crate::Failure;

/// Arguments that nobody has asked for yet. Take what you know, then call [`done`](Self::done).
pub struct Args(Vec<OsString>);

impl Args {
    pub fn new(all: impl Iterator<Item = OsString>) -> Self {
        Self(all.collect())
    }

    /// Whether `--name` was given.
    pub fn flag(&mut self, name: &str) -> bool {
        let at = self.0.iter().position(|arg| arg == name);
        at.map(|at| self.0.remove(at)).is_some()
    }

    /// The value after `--name`.
    pub fn option<T: FromStr>(&mut self, name: &str) -> Result<Option<T>, Failure> {
        let Some(at) = self.0.iter().position(|arg| arg == name) else {
            return Ok(None);
        };
        self.0.remove(at);
        if at == self.0.len() {
            return Err(Failure::Usage(format!("{name} needs a value")));
        }
        let value = self.0.remove(at);
        let parsed = value.to_str().and_then(|text| text.parse().ok());
        parsed
            .map(Some)
            .ok_or_else(|| Failure::Usage(format!("{name} can't be {value:?}")))
    }

    /// The next place: an address as in the address bar, or a path relative to the current folder.
    pub fn place(&mut self) -> Result<Location, Failure> {
        self.next_place()?
            .ok_or_else(|| Failure::Usage("a place is missing".into()))
    }

    /// Like [`place`](Self::place), if there is one.
    pub fn next_place(&mut self) -> Result<Option<Location>, Failure> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let text = self.0.remove(0);
        Self::to_place(text).map(Some)
    }

    /// The place after `--name`.
    pub fn option_place(&mut self, name: &str) -> Result<Option<Location>, Failure> {
        let Some(at) = self.0.iter().position(|arg| arg == name) else {
            return Ok(None);
        };
        self.0.remove(at);
        if at == self.0.len() {
            return Err(Failure::Usage(format!("{name} needs a place")));
        }
        Self::to_place(self.0.remove(at)).map(Some)
    }

    /// The next argument as it is.
    pub fn text(&mut self, missing: &str) -> Result<String, Failure> {
        if self.0.is_empty() {
            return Err(Failure::Usage(missing.into()));
        }
        let text = self.0.remove(0).into_string();
        text.map_err(|text| Failure::Usage(format!("{text:?} is not text")))
    }

    fn to_place(text: OsString) -> Result<Location, Failure> {
        if text.to_str().is_some_and(|text| text.starts_with("--")) {
            return Err(Failure::Usage(format!("unknown option {text:?}")));
        }
        // First as a path, so that names that aren't valid text work too.
        let place = LocalPath::from_path(Path::new(&text)).map(Location::Local);
        let relative = || {
            LocalPath::from_path(&std::env::current_dir().ok()?)?
                .resolve(text.to_str()?)
                .map(Location::Local)
        };
        let typed = text.to_str().and_then(|text| Location::parse(text).ok());
        let place = typed.or(place).or_else(relative);
        place.ok_or_else(|| Failure::Usage(format!("{text:?} is not a place")))
    }

    /// The next argument as it is, for a command of a command or a key.
    pub fn word(&mut self) -> Result<String, Failure> {
        if self.0.is_empty() {
            return Err(Failure::Usage("something is missing".into()));
        }
        let word = self.0.remove(0);
        word.into_string()
            .map_err(|word| Failure::Usage(format!("{word:?} is not text")))
    }

    /// The next argument as it is, for a command of a command or a key.
    pub fn word(&mut self) -> Result<String, Failure> {
        if self.0.is_empty() {
            return Err(Failure::Usage("something is missing".into()));
        }
        let word = self.0.remove(0);
        word.into_string()
            .map_err(|word| Failure::Usage(format!("{word:?} is not text")))
    }

    /// Fails if something is left over.
    pub fn done(self) -> Result<(), Failure> {
        match self.0.first() {
            Some(extra) => Err(Failure::Usage(format!(
                "don't know what to do with {extra:?}"
            ))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(all: &[&str]) -> Args {
        Args::new(all.iter().map(OsString::from))
    }

    #[test]
    fn in_any_order() {
        let mut a = args(&["--time", r"C:\x", "--limit", "5"]);
        assert!(a.flag("--time") && !a.flag("--time"));
        assert_eq!(a.option("--limit").ok(), Some(Some(5)));
        assert_eq!(a.option::<u32>("--limit").ok(), Some(None));
        assert_eq!(a.place().ok(), Location::parse(r"C:\x").ok());
        assert!(a.place().is_err());
        assert!(a.done().is_ok());
    }

    #[test]
    fn mistakes() {
        assert!(args(&["--limit"]).option::<u32>("--limit").is_err());
        assert!(args(&["--limit", "x"]).option::<u32>("--limit").is_err());
        assert!(args(&["--nope"]).place().is_err());
        assert!(args(&["left"]).done().is_err());
    }
}
