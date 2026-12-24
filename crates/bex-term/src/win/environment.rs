//! The environment of a new shell: that of the person as it is now, not the one Bex started with days ago.

use std::os::windows::{
    ffi::OsStrExt,
    io::{FromRawHandle, OwnedHandle},
};

use windows::Win32::{
    Foundation::HANDLE,
    Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
    System::{
        Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

use super::error;
use crate::shells::{Start, cmd_prompt};

/// PowerShell 7 asks Microsoft for a newer version when it starts, and reports how it is used. Bex's terminals are for
/// computers without the internet, and nobody asked for either. Every shell gets these, because `pwsh` can also be typed
/// in another one.
const QUIET: [(&str, &str); 2] = [
    ("POWERSHELL_UPDATECHECK", "Off"),
    ("POWERSHELL_TELEMETRY_OPTOUT", "1"),
];

/// Names and values in UTF-16: values can hold anything.
pub struct Environment(Vec<(Vec<u16>, Vec<u16>)>);

impl Environment {
    /// What the registry says now, with the changes for a shell.
    pub fn of_the_person(what: &Start) -> Self {
        let mut environment = match fresh() {
            Ok(entries) => Self(entries),
            Err(e) => {
                log::warn!("can't read the current environment, so shells get Bex's own: {e}");
                let own = std::env::vars_os();
                Self(
                    own.map(|(name, value)| {
                        (name.encode_wide().collect(), value.encode_wide().collect())
                    })
                    .collect(),
                )
            }
        };
        for (name, value) in QUIET {
            // Somebody who has set it wants it that way.
            if environment.get(name).is_none() {
                environment.set(name, Some(value));
            }
        }
        for (name, value) in &what.environment {
            environment.set(name, value.as_deref());
        }
        if what.marks_prompt {
            let prompt = environment.get("PROMPT").unwrap_or("$P$G".into());
            environment.set("PROMPT", Some(&cmd_prompt(&prompt, &what.secret)));
        }
        environment
    }

    pub fn get(&self, name: &str) -> Option<String> {
        let entry = self.0.iter().find(|(other, _)| same(other, name))?;
        Some(String::from_utf16_lossy(&entry.1))
    }

    fn set(&mut self, name: &str, value: Option<&str>) {
        self.0.retain(|(other, _)| !same(other, name));
        if let Some(value) = value {
            self.0.push((
                name.encode_utf16().collect(),
                value.encode_utf16().collect(),
            ));
        }
    }

    /// Replaces `%NAME%` where there is such a variable.
    pub fn expand(&self, text: &str) -> String {
        let (mut out, mut rest) = (String::new(), text);
        while let Some((before, after)) = rest.split_once('%') {
            out.push_str(before);
            match after
                .split_once('%')
                .and_then(|(name, after)| Some((self.get(name)?, after)))
            {
                Some((value, after)) => {
                    out.push_str(&value);
                    rest = after;
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out + rest
    }

    /// In the form for `CreateProcessW`: `NAME=value`, zero, …, and another zero. Windows wants it in order.
    pub fn block(&self) -> Vec<u16> {
        let mut entries: Vec<_> = self.0.iter().collect();
        entries.sort_by_cached_key(|(name, _)| String::from_utf16_lossy(name).to_uppercase());
        let mut block = Vec::new();
        for (name, value) in entries {
            block.extend_from_slice(name);
            block.push(u16::from(b'='));
            block.extend(value.iter().filter(|unit| **unit != 0));
            block.push(0);
        }
        if block.is_empty() {
            block.push(0);
        }
        block.push(0);
        block
    }
}

fn same(name: &[u16], other: &str) -> bool {
    String::from_utf16_lossy(name).eq_ignore_ascii_case(other)
}

fn fresh() -> bex_core::Result<Vec<(Vec<u16>, Vec<u16>)>> {
    let (mut token, mut block) = (HANDLE::default(), std::ptr::null_mut());
    let mut entries = Vec::new();
    // SAFETY: the token is new and closed by its owner. The block is a list of texts that each end with a zero, with
    // an empty one as the last, so reading stops inside it, and it is freed after that and not used again.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        )
        .map_err(error)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        let handle = HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&token));
        CreateEnvironmentBlock(&mut block, Some(handle), false).map_err(error)?;
        let mut at: *const u16 = block.cast();
        while *at != 0 {
            let length = (0..).take_while(|&i| *at.add(i) != 0).count();
            let entry = std::slice::from_raw_parts(at, length);
            // `=C:=C:\x` is a variable named `=C:`.
            let split = entry[1..].iter().position(|unit| *unit == u16::from(b'='));
            if let Some(split) = split {
                entries.push((entry[..split + 1].to_vec(), entry[split + 2..].to_vec()));
            }
            at = at.add(length + 1);
        }
        let _ = DestroyEnvironmentBlock(block);
    }
    Ok(entries)
}
