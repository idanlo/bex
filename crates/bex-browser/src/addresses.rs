//! What the address bar understands: paths, names of places, and `%TEMP%` and `shell:` names.

use bex_core::{Location, path::LocalPath};
use bex_platform::KnownFolder;
use bex_ui::IconName;
use bex_workbench::{
    AddressResolver, Destination, Suggestion, not_found, register_address_resolver,
};
use gpui::{App, AppContext as _, SharedString, Task};

use crate::{commands::subfolders, shared::Shared};

/// Recent places in the list below the address.
const RECENT: usize = 20;
/// Suggestions at once.
const SUGGESTIONS: usize = 20;

struct Addresses;

pub(crate) fn register(cx: &mut App) {
    register_address_resolver(Addresses, cx);
}

/// Names that mean the same folder on every PC.
const KNOWN: [(&str, KnownFolder); 8] = [
    ("desktop", KnownFolder::Desktop),
    ("documents", KnownFolder::Documents),
    ("downloads", KnownFolder::Downloads),
    ("pictures", KnownFolder::Pictures),
    ("music", KnownFolder::Music),
    ("videos", KnownFolder::Videos),
    ("onedrive", KnownFolder::OneDrive),
    ("profile", KnownFolder::Profile),
];

/// Replaces `%NAME%` with the variable. A name that is not set stays as it is.
fn expand(text: &str) -> String {
    let mut parts = text.split('%');
    let mut result = parts.next().unwrap_or_default().to_owned();
    let parts: Vec<&str> = parts.collect();
    let mut index = 0;
    while index < parts.len() {
        // What stands between two signs is a name. The part after it is text again.
        match std::env::var(parts[index])
            .ok()
            .filter(|_| index + 1 < parts.len())
        {
            Some(value) => {
                result.push_str(&value);
                result.push_str(parts[index + 1]);
                index += 2;
            }
            None => {
                result.push('%');
                result.push_str(parts[index]);
                index += 1;
            }
        }
    }
    result
}

/// What the text can mean, the likeliest first.
fn meanings(text: &str, base: Option<&Location>, cx: &App) -> Vec<Location> {
    let text = expand(text.trim().trim_matches('"').trim());
    let places = Shared::of(cx).places.read(cx);
    let known = |name: &str| {
        let (_, which) = KNOWN.iter().find(|(known, _)| *known == name)?;
        places.known(*which).cloned().map(Location::Local)
    };
    let name = text.to_lowercase();
    if let Some(shell) = name.strip_prefix("shell:") {
        return known(shell).into_iter().collect();
    }
    if name == "~" {
        return known("profile").into_iter().collect();
    }
    let mut all = Vec::new();
    let base = base.and_then(Location::local);
    let whole = Location::parse(&text).ok();
    if whole.is_none()
        && let Some(path) = base.and_then(|base| base.resolve(&text))
    {
        all.push(Location::parse(&path.display()).unwrap_or(Location::Local(path)));
    }
    all.extend(whole);
    match name.as_str() {
        "home" => all.push(Location::Home),
        "this pc" => all.push(Location::ThisPc),
        name => all.extend(known(name)),
    }
    all
}

impl AddressResolver for Addresses {
    fn resolve(
        &self,
        text: &str,
        base: Option<&Location>,
        cx: &mut App,
    ) -> Task<Result<Destination, SharedString>> {
        let all = meanings(text, base, cx);
        let backends = Shared::of(cx).services.backends.clone();
        let sentence = not_found(text);
        cx.background_spawn(async move {
            for location in all {
                let place = |location, select| Destination::Place { location, select };
                if matches!(
                    location,
                    Location::Home | Location::ThisPc | Location::S3 { .. }
                ) || location.local().is_some_and(LocalPath::is_server)
                {
                    return Ok(place(location, None));
                }
                let found = backends
                    .for_location(&location)
                    .and_then(|backend| backend.stat(&location));
                match found {
                    Ok(entry) if entry.kind.is_container() => return Ok(place(location, None)),
                    Ok(entry) if entry.name.as_ref().is_archive() => {
                        return Ok(place(location.enter_archive(), None));
                    }
                    Ok(_) => {
                        if let Some(folder) = location.parent() {
                            let name = location.file_name();
                            return Ok(place(folder, name));
                        }
                    }
                    // It is there, or may be: the tab says what is wrong, with a button to try again.
                    Err(error) if error.kind() != bex_core::error::ErrorKind::NotFound => {
                        return Ok(place(location, None));
                    }
                    Err(_) => {}
                }
            }
            Err(sentence)
        })
    }

    fn suggest(&self, text: &str, base: Option<&Location>, cx: &mut App) -> Task<Vec<Suggestion>> {
        let typed = expand(text.trim().trim_matches('"')).replace('/', "\\");
        let recent: Vec<Suggestion> = {
            let wanted = typed.to_lowercase();
            self.recent(cx)
                .into_iter()
                .filter(|place| {
                    place.text.to_lowercase().starts_with(&wanted)
                        || place.name.to_lowercase().starts_with(&wanted)
                })
                .collect()
        };
        // The folders below what stands before the last separator.
        let Some((folder, start)) = typed.rsplit_once('\\') else {
            return Task::ready(recent);
        };
        let folder = match Location::parse(&format!("{folder}\\")) {
            Ok(folder) => folder,
            Err(_) => match base
                .and_then(Location::local)
                .and_then(|base| base.resolve(folder))
            {
                Some(path) => Location::Local(path),
                None => return Task::ready(recent),
            },
        };
        let start = start.to_lowercase();
        let folders = subfolders(folder, cx);
        cx.background_spawn(async move {
            let mut all: Vec<Suggestion> = folders
                .await
                .into_iter()
                .filter(|folder| folder.name.to_lowercase().starts_with(&start))
                .take(SUGGESTIONS)
                .map(|folder| Suggestion {
                    text: folder.location.to_string().into(),
                    name: folder.name,
                    icon: IconName::Folder.into(),
                    detail: None,
                })
                .collect();
            all.extend(recent);
            all.truncate(SUGGESTIONS);
            all
        })
    }

    fn recent(&self, cx: &App) -> Vec<Suggestion> {
        let shared = Shared::of(cx);
        let places = shared.places.read(cx);
        let state = shared.services.state.get();
        state
            .recent_locations
            .iter()
            .take(RECENT)
            .map(|place| Suggestion {
                text: place.0.to_string().into(),
                name: places.title(&place.0),
                icon: IconName::Folder.into(),
                detail: place.0.parent().map(|parent| parent.to_string().into()),
            })
            .collect()
    }
}
