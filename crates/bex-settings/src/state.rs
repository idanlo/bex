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
    /// Places that were open, the latest first. Add with [`visited`](Self::visited).
    #[serde(deserialize_with = "skip_bad")]
    pub recent_locations: Vec<Place>,
    /// Files that were opened, the latest first. Add with [`file_opened`](Self::file_opened).
    #[serde(deserialize_with = "skip_bad")]
    pub recent_files: Vec<RecentFile>,
    /// Commands that were run from the command palette, by id, the latest first. Add with
    /// [`command_used`](Self::command_used).
    pub recent_commands: Vec<String>,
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

impl State {
    /// Closed tabs that can come back.
    pub const CLOSED_TABS: usize = 20;
    /// Remembered places.
    pub const RECENT_LOCATIONS: usize = 30;
    /// Remembered files.
    pub const RECENT_FILES: usize = 50;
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
