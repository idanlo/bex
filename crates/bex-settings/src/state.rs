//! What Bex remembers by itself: windows, tabs, pins, recent places.

use bex_core::{entry::Time, location::Location};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Document, Place,
    store::{mark_bad, skip_bad},
};

/// In `state.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The open windows. The last one was in front.
    #[serde(deserialize_with = "skip_bad")]
    pub windows: Vec<WindowState>,
    /// Tabs to reopen, the latest last. Add with [`tab_closed`](Self::tab_closed).
    #[serde(deserialize_with = "skip_bad")]
    pub closed_tabs: Vec<TabState>,
    /// Set while Bex runs. If it is set at the start, Bex did not end properly last time.
    pub running: bool,

    /// Width of the navigation pane, in pixels at 100%. The same in every window, like the other widths.
    pub navigation_width: Option<f32>,
    /// Width of the preview pane.
    pub preview_width: Option<f32>,
    /// Width of the tabs when they are down the side.
    pub side_tabs_width: Option<f32>,
    /// Closed sections of the navigation pane, by automation name: `nav.network`.
    pub closed_sections: Vec<String>,

    /// Pinned places in order. `None` until the person changes them: Desktop, Downloads, Documents, Pictures.
    pub pinned: Option<Vec<Place>>,
    /// Folders pinned in File Explorer or in Clover that Bex doesn't show, because they were unpinned here.
    #[serde(deserialize_with = "skip_bad")]
    pub hidden_pins: Vec<Place>,
    /// What was pinned in File Explorer when Bex last asked, in its order. Explorer is asked after the first frame: with this
    /// the rows are in their places before.
    #[serde(deserialize_with = "skip_bad")]
    pub explorer_pins: Vec<Place>,
    /// The order that the person gave the pinned folders by moving one, whoever keeps them. Empty until then. It also has
    /// folders that are not pinned at the moment, so that they come back to their place.
    #[serde(deserialize_with = "skip_bad")]
    pub pin_order: Vec<Place>,
    /// Places that were open, the latest first. Add with [`visited`](Self::visited).
    #[serde(deserialize_with = "skip_bad")]
    pub recent_locations: Vec<Place>,
    /// Files that were opened, the latest first. Add with [`file_opened`](Self::file_opened).
    #[serde(deserialize_with = "skip_bad")]
    pub recent_files: Vec<RecentFile>,
    /// Folders that somebody worked in, in the order of the section "Recent", and behind them those that dropped out of it.
    /// Change with [`worked_in`](Self::worked_in) and [`recent_removed`](Self::recent_removed).
    #[serde(deserialize_with = "skip_bad")]
    pub recent_folders: Vec<RecentFolder>,
    /// Folders that were removed from the section. File Explorer may still list them.
    #[serde(deserialize_with = "skip_bad")]
    pub hidden_recents: Vec<Place>,
    /// Commands that were run from the command palette, by id, the latest first. Add with
    /// [`command_used`](Self::command_used).
    pub recent_commands: Vec<String>,
    /// How loud the player of the preview is, from 0 to 1.
    pub player_volume: Option<f32>,
    /// Whether it is muted. The volume is kept for later.
    pub player_muted: bool,
    /// The SHA-256 of a new `bex.exe` that didn't start on this PC. It isn't fetched again by itself.
    pub failed_update: Option<String>,
}

impl Document for State {
    const FILE: &'static str = "state.json";
}

/// A window.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "WrittenWindow")]
pub struct WindowState {
    /// Left edge when not maximized, in GPUI's global pixels.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width when not maximized. Zero: not known.
    pub width: f32,
    /// Height when not maximized.
    pub height: f32,
    /// It filled the screen.
    pub maximized: bool,
    /// The tabs in order.
    pub tabs: Vec<TabState>,
    /// Which one was active.
    pub active: usize,
}

/// A window as it is in the file, where a tab can be damaged.
#[derive(Default, Deserialize)]
#[serde(default)]
struct WrittenWindow {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    maximized: bool,
    #[serde(deserialize_with = "mark_bad")]
    tabs: Vec<Option<TabState>>,
    active: usize,
}

impl From<WrittenWindow> for WindowState {
    fn from(written: WrittenWindow) -> Self {
        let before = written.tabs.iter().take(written.active);
        // Without its own tab, the one after it comes to the front, as when a tab is closed.
        let active = before.flatten().count();
        let tabs: Vec<TabState> = written.tabs.into_iter().flatten().collect();
        Self {
            x: written.x,
            y: written.y,
            width: written.width,
            height: written.height,
            maximized: written.maximized,
            active: active.min(tabs.len().saturating_sub(1)),
            tabs,
        }
    }
}

/// A tab. Each kind keeps what it needs beyond the place in `data`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabState {
    /// `files`, `terminal`, `storage`, `settings`. The crate that shows the tab decides.
    pub kind: String,
    /// What the tab shows, or the folder a terminal started in.
    pub location: Option<Place>,
    /// Scroll position, history, view, search text.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

/// A file that was opened from Bex.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentFile {
    /// Where it is.
    pub file: Place,
    /// When, in seconds since 1970.
    pub opened: i64,
}

/// A folder that somebody worked in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentFolder {
    /// Where it is.
    pub folder: Place,
    /// When, in seconds since 1970. 0: it is one of File Explorer's, and only here to keep its place above one that was
    /// worked in.
    pub used: i64,
}

impl State {
    /// Closed tabs that can come back.
    pub const CLOSED_TABS: usize = 20;
    /// Remembered places.
    pub const RECENT_LOCATIONS: usize = 30;
    /// Remembered files.
    pub const RECENT_FILES: usize = 50;
    /// Folders in the section "Recent".
    pub const RECENT_FOLDERS_SHOWN: usize = 5;
    /// Remembered folders: when one is removed from the section, the next one comes up.
    pub const RECENT_FOLDERS: usize = 20;
    /// Remembered folders that were removed.
    pub const HIDDEN_RECENTS: usize = 100;
    /// Remembered commands.
    pub const RECENT_COMMANDS: usize = 10;

    /// Remembers a tab that was closed.
    pub fn tab_closed(&mut self, tab: TabState) {
        self.closed_tabs.push(tab);
        let extra = self.closed_tabs.len().saturating_sub(Self::CLOSED_TABS);
        self.closed_tabs.drain(..extra);
    }

    /// Puts a place at the top of the recent ones.
    pub fn visited(&mut self, location: &Location) {
        self.recent_locations
            .retain(|place| !place.0.is_same(location));
        self.recent_locations.insert(0, location.clone().into());
        self.recent_locations.truncate(Self::RECENT_LOCATIONS);
    }

    /// Puts a file at the top of the recent ones.
    pub fn file_opened(&mut self, file: &Location, now: Time) {
        self.recent_files
            .retain(|recent| !recent.file.0.is_same(file));
        self.recent_files.insert(
            0,
            RecentFile {
                file: file.clone().into(),
                opened: now.unix_seconds().unwrap_or(0),
            },
        );
        self.recent_files.truncate(Self::RECENT_FILES);
    }

    /// Somebody worked in a folder. `shown` is what the section "Recent" shows, from the top down.
    ///
    /// One that is shown keeps its place, and so do the others. A new one comes in on top, and of a full section the one
    /// that was worked in longest ago drops out.
    pub fn worked_in(&mut self, folder: &Location, now: Time, shown: &[Location]) {
        self.hidden_recents.retain(|place| !place.0.is_same(folder));
        let list = &mut self.recent_folders;
        let entry = |folder: &Location, used| RecentFolder {
            folder: folder.clone().into(),
            used,
        };
        let used = now.unix_seconds().unwrap_or(0).max(1);
        if let Some(at) = shown.iter().position(|place| place.is_same(folder)) {
            for place in &shown[..=at] {
                if !list.iter().any(|recent| recent.folder.0.is_same(place)) {
                    list.push(entry(place, 0));
                }
            }
            let same = list.iter_mut().find(|r| r.folder.0.is_same(folder));
            if let Some(recent) = same {
                recent.used = used;
            }
            return;
        }
        list.retain(|recent| !recent.folder.0.is_same(folder));
        list.insert(0, entry(folder, used));
        let is_shown = |recent: &RecentFolder| shown.iter().any(|p| p.is_same(&recent.folder.0));
        let on_screen: Vec<usize> = (0..list.len()).filter(|i| is_shown(&list[*i])).collect();
        // Otherwise the last one is File Explorer's, and goes by itself.
        if on_screen.len() == Self::RECENT_FOLDERS_SHOWN
            && let Some(&last) = on_screen.last()
            && let Some(&oldest) = on_screen.iter().rev().min_by_key(|i| list[**i].used)
        {
            list[oldest..=last].rotate_left(1);
        }
        list.truncate(Self::RECENT_FOLDERS);
    }

    /// Takes a folder out of the section "Recent", until somebody works in it again.
    pub fn recent_removed(&mut self, folder: &Location) {
        self.recent_folders
            .retain(|recent| !recent.folder.0.is_same(folder));
        self.hidden_recents.retain(|place| !place.0.is_same(folder));
        self.hidden_recents.insert(0, folder.clone().into());
        self.hidden_recents.truncate(Self::HIDDEN_RECENTS);
    }

    /// Puts a command at the top of the recent ones.
    pub fn command_used(&mut self, id: &str) {
        self.recent_commands.retain(|recent| recent != id);
        self.recent_commands.insert(0, id.into());
        self.recent_commands.truncate(Self::RECENT_COMMANDS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Location {
        Location::parse(text).unwrap()
    }

    #[test]
    fn lists_stay_short_and_without_doubles() {
        let mut state = State::default();
        (0..40).for_each(|i| state.visited(&at(&format!(r"C:\{i}"))));
        state.visited(&at(r"c:\39"));
        state.visited(&at(r"C:\20"));
        let recent: Vec<_> = state
            .recent_locations
            .iter()
            .take(3)
            .map(|p| p.0.to_string())
            .collect();
        assert_eq!(recent, [r"C:\20", r"C:\39", r"C:\38"]);
        assert_eq!(state.recent_locations.len(), State::RECENT_LOCATIONS);

        state.file_opened(&at(r"C:\a.txt"), Time::from_unix(5, 0));
        state.file_opened(&at(r"C:\A.TXT"), Time::from_unix(6, 0));
        assert_eq!(state.recent_files.len(), 1);
        assert_eq!(state.recent_files[0].opened, 6);

        let tab = |i: usize| TabState {
            kind: i.to_string(),
            location: None,
            data: Value::Null,
        };
        (0..25).for_each(|i| state.tab_closed(tab(i)));
        assert_eq!(
            (state.closed_tabs.len(), state.closed_tabs[0].kind.as_str()),
            (20, "5")
        );
    }

    #[test]
    fn recent_folders_keep_their_places() {
        fn shown(state: &State) -> Vec<Location> {
            let folders = state.recent_folders.iter().take(5);
            folders.map(|recent| recent.folder.0.clone()).collect()
        }
        fn work(state: &mut State, folder: &str, second: i64) -> String {
            let before = shown(state);
            state.worked_in(&at(folder), Time::from_unix(second, 0), &before);
            names(state)
        }
        fn names(state: &State) -> String {
            shown(state).iter().map(Location::title).collect()
        }
        let mut state = State::default();
        for (second, folder) in (1..).zip(["C:\\1", "C:\\2", "C:\\3", "C:\\4", "C:\\5", "C:\\6"]) {
            work(&mut state, folder, second);
        }
        assert_eq!(names(&state), "65432");
        assert_eq!(work(&mut state, r"c:\2", 7), "65432", "used again");
        assert_eq!(work(&mut state, r"C:\7", 8), "76542", "3 was the oldest");
        assert_eq!(work(&mut state, r"C:\8", 8), "87652");
        state.recent_removed(&at(r"C:\6"));
        assert_eq!(names(&state), "87524", "the last one that dropped out");
        assert_eq!(state.hidden_recents, [at(r"C:\6").into()]);
        assert_eq!(work(&mut state, r"C:\6", 9), "68752");
        assert!(state.hidden_recents.is_empty());
        (10..60).for_each(|n| _ = work(&mut state, &format!(r"C:\{n}"), n));
        assert_eq!(state.recent_folders.len(), State::RECENT_FOLDERS);
    }

    #[test]
    fn a_tab_that_makes_no_sense_costs_only_itself() {
        let text = r#"{"windows": [{"width": 900, "tabs": [
            {"kind": "files", "location": "local:C:\\a", "data": {"scroll": 12}},
            {"kind": "files", "location": "nowhere"},
            {"kind": "settings", "location": null}
        ], "active": 2}, 5]}"#;
        let state: State = serde_json::from_str(text).unwrap();
        assert_eq!(state.windows.len(), 1);
        let tabs = &state.windows[0].tabs;
        assert_eq!(
            tabs.iter().map(|t| t.kind.as_str()).collect::<Vec<_>>(),
            ["files", "settings"]
        );
        assert_eq!(tabs[0].data["scroll"], 12);
        assert_eq!(state.windows[0].active, 1, "still the settings");
        let again = serde_json::from_str::<State>(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(again, state);

        let front = |tabs: &str, active: usize| {
            let text = format!(r#"{{"tabs": [{tabs}], "active": {active}}}"#);
            serde_json::from_str::<WindowState>(&text).unwrap().active
        };
        let good = r#"{"kind": "files", "location": null}"#;
        assert_eq!(front(&format!("{good}, 5, {good}"), 1), 1, "the next one");
        assert_eq!(front(&format!("{good}, 5"), 1), 0, "there is no next one");
        assert_eq!(front(good, 99), 0);
        assert_eq!(front("", 3), 0);
    }
}
