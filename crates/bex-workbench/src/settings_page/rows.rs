//! What the page shows: the settings of `bex-settings`, as rows, and those that other crates add.

use std::rc::Rc;

use bex_settings::{Animation, NewTab, PreviewLimit, RowHeight, Settings, Theme, WindowBackground};
use bex_ui::{ActiveTheme as _, IconName};
use gpui::{App, ClipboardItem, ClipboardKind, Global, SharedString, Window};

use crate::{AppSettings, AppState, Workbench, registry::Registry};

/// A part of the settings page, in the order of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    /// "Appearance".
    Appearance,
    /// "Tabs".
    Tabs,
    /// "Files and folders".
    Files,
    /// "Startup".
    Startup,
    /// "Preview".
    Preview,
    /// "S3 locations".
    S3,
    /// "Terminal".
    Terminal,
    /// "About".
    About,
}

impl SettingsSection {
    pub(super) const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Tabs,
        Self::Files,
        Self::Startup,
        Self::Preview,
        Self::S3,
        Self::Terminal,
        Self::About,
    ];

    /// The part after `settings.nav:` in the automation id.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Tabs => "tabs",
            Self::Files => "files",
            Self::Startup => "startup",
            Self::Preview => "preview",
            Self::S3 => "s3",
            Self::Terminal => "terminal",
            Self::About => "about",
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Tabs => "Tabs",
            Self::Files => "Files and folders",
            Self::Startup => "Startup",
            Self::Preview => "Preview",
            Self::S3 => "S3 locations",
            Self::Terminal => "Terminal",
            Self::About => "About",
        }
    }

    pub(super) fn icon(self) -> IconName {
        match self {
            Self::Appearance => IconName::Appearance,
            Self::Tabs => IconName::PaneLeft,
            Self::Files => IconName::Folder,
            Self::Startup => IconName::Home,
            Self::Preview => IconName::QuickLook,
            Self::S3 => IconName::Cloud,
            Self::Terminal => IconName::Terminal,
            Self::About => IconName::Info,
        }
    }
}

type Set<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;
type DoIt = Rc<dyn Fn(&mut Window, &mut App)>;

/// One line of the settings page: a name, perhaps an explanation, and what to change it with.
///
/// ```no_run
/// # use bex_workbench::{SettingRow, SettingsSection, register_settings_rows};
/// # fn remove(name: &str, cx: &mut gpui::App) {}
/// # fn example(cx: &mut gpui::App) {
/// register_settings_rows(
///     SettingsSection::S3,
///     |_cx| {
///         vec![
///             SettingRow::new("s3:0", "backups-prod")
///                 .explanation("https://s3.example.com")
///                 .button("s3.remove:0", "Remove\u{2026}", |_window, cx| remove("backups-prod", cx)),
///         ]
///     },
///     cx,
/// );
/// # }
/// ```
#[derive(Clone)]
pub struct SettingRow {
    /// The part after `settings.` in the automation id.
    pub(super) id: SharedString,
    pub(super) name: SharedString,
    pub(super) explanation: Option<SharedString>,
    pub(super) control: Control,
}

#[derive(Clone)]
pub(super) enum Control {
    Switch {
        on: bool,
        set: Set<bool>,
    },
    Choice {
        choices: Vec<SharedString>,
        current: usize,
        set: Set<usize>,
    },
    /// Along the top or down the side, as two pictures.
    TabPosition,
    /// The folder that new tabs open.
    Folder,
    /// Nothing, or buttons.
    Buttons(Vec<RowButton>),
}

#[derive(Clone)]
pub(super) struct RowButton {
    pub(super) id: SharedString,
    pub(super) name: SharedString,
    pub(super) press: DoIt,
    /// Its name after it was pressed, for one that does something nobody would see.
    pub(super) done: Option<SharedString>,
}

impl SettingRow {
    /// A line with nothing to change yet. `id` is the part of the automation id after `settings.`.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            explanation: None,
            control: Control::Buttons(Vec::new()),
        }
    }

    /// A sentence below the name. Only where the name is not enough.
    pub fn explanation(mut self, text: impl Into<SharedString>) -> Self {
        self.explanation = Some(text.into());
        self
    }

    /// On or off. `set` gets what it should become, saves it and calls [`settings_rows_changed`] if it is not in
    /// [`AppSettings`].
    pub fn switch(mut self, on: bool, set: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.control = Control::Switch {
            on,
            set: Rc::new(set),
        };
        self
    }

    /// One of a few. `set` gets the place of the new choice in the list.
    pub fn choice<S: Into<SharedString>>(
        mut self,
        choices: impl IntoIterator<Item = S>,
        current: usize,
        set: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.control = Control::Choice {
            choices: choices.into_iter().map(Into::into).collect(),
            current,
            set: Rc::new(set),
        };
        self
    }

    /// A button at the end of the line. Call it again for more. `id` is the part of its automation id after `settings.`.
    pub fn button(
        mut self,
        id: impl Into<SharedString>,
        name: impl Into<SharedString>,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        let button = RowButton {
            id: id.into(),
            name: name.into(),
            press: Rc::new(press),
            done: None,
        };
        match &mut self.control {
            Control::Buttons(buttons) => buttons.push(button),
            _ => self.control = Control::Buttons(vec![button]),
        }
        self
    }

    /// What the last button says once it was pressed, if nothing else shows that it did something: "Details copied".
    pub fn then_says(mut self, done: impl Into<SharedString>) -> Self {
        if let Control::Buttons(buttons) = &mut self.control
            && let Some(button) = buttons.last_mut()
        {
            button.done = Some(done.into());
        }
        self
    }

    /// Whether every one of these words, in lower case, is the start of a word in it: "tab" is not in "comfortable".
    pub(super) fn matches(&self, section: SettingsSection, words: &[String]) -> bool {
        let mut text = format!("{} {}", section.name(), self.name);
        if let Some(explanation) = &self.explanation {
            text += " ";
            text += explanation;
        }
        match &self.control {
            Control::Choice { choices, .. } => {
                for choice in choices {
                    text += " ";
                    text += choice;
                }
            }
            Control::TabPosition => text += " along the top down the side vertical horizontal",
            _ => {}
        }
        let text = text.to_lowercase();
        let starts_word = |at: usize| {
            let before = text[..at].chars().next_back();
            before.is_none_or(|before| !before.is_alphanumeric())
        };
        words.iter().all(|word| {
            let mut places = text.match_indices(word.as_str());
            places.any(|(at, _)| starts_word(at))
        })
    }
}

type MakeRows = Rc<dyn Fn(&App) -> Vec<SettingRow>>;

/// What was added to the page. The page observes it.
#[derive(Default)]
pub(super) struct Added {
    rows: Vec<(SettingsSection, MakeRows)>,
    shells: Vec<Shell>,
    obeyed: Vec<&'static str>,
}

impl Global for Added {}

/// Adds lines to the end of a section. `rows` is called whenever the page is drawn, so it answers from memory.
pub fn register_settings_rows(
    section: SettingsSection,
    rows: impl Fn(&App) -> Vec<SettingRow> + 'static,
    cx: &mut App,
) {
    cx.global_mut::<Added>().rows.push((section, Rc::new(rows)));
}

/// Draws an open settings page again, because the rows that were registered would answer something else now.
pub fn settings_rows_changed(cx: &mut App) {
    // Taking it for writing is what tells the page.
    cx.global_mut::<Added>();
}

/// A shell that a new terminal can start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    /// What is saved in [`Settings::default_shell`]: `pwsh`, `wsl:Ubuntu`.
    pub id: SharedString,
    /// "PowerShell".
    pub name: SharedString,
}

/// Says which shells were found on this PC, the one that is taken without a setting first. "Default shell" is on the page
/// from then on. Call it again when the list changes.
pub fn set_shells(shells: Vec<Shell>, cx: &mut App) {
    cx.global_mut::<Added>().shells = shells;
}

/// Says that something in Bex follows this field of [`Settings`]. The page shows no setting that nothing obeys, and it
/// cannot tell by itself for these: `folder_sizes`, `confirm_recycle`, `open_folders_from_other_apps`.
pub fn setting_is_obeyed(field: &'static str, cx: &mut App) {
    cx.global_mut::<Added>().obeyed.push(field);
}

/// The names of a list of choices, and which of them is `value`.
fn choices<T: PartialEq + Copy>(
    row: SettingRow,
    all: &'static [(T, &'static str)],
    value: T,
    set: fn(&mut Settings, T),
) -> SettingRow {
    let current = all
        .iter()
        .position(|(choice, _)| *choice == value)
        .unwrap_or(0);
    row.choice(
        all.iter().map(|(_, name)| *name),
        current,
        move |index, _, cx| {
            if let Some((choice, _)) = all.get(index) {
                AppSettings::update(cx, |settings| set(settings, *choice));
            }
        },
    )
}

fn switch(row: SettingRow, on: bool, field: fn(&mut Settings) -> &mut bool) -> SettingRow {
    row.switch(on, move |on, _, cx| {
        AppSettings::update(cx, |settings| *field(settings) = on);
    })
}

const THEMES: [(Theme, &str); 3] = [
    (Theme::System, "Use system setting"),
    (Theme::Light, "Light"),
    (Theme::Dark, "Dark"),
];
const WINDOW_BACKGROUNDS: [(WindowBackground, &str); 2] = [
    (WindowBackground::Automatic, "Automatic"),
    (WindowBackground::Solid, "Solid"),
];
const ROW_HEIGHTS: [(RowHeight, &str); 3] = [
    (RowHeight::Default, "Default"),
    (RowHeight::Compact, "Compact"),
    (RowHeight::Comfortable, "Comfortable"),
];
const ANIMATIONS: [(Animation, &str); 2] = [
    (Animation::System, "Use system setting"),
    (Animation::Off, "Off"),
];
const PREVIEW_LIMITS: [(PreviewLimit, &str); 4] = [
    (PreviewLimit::Mb128, "128 MB"),
    (PreviewLimit::Mb20, "20 MB"),
    (PreviewLimit::Gb1, "1 GB"),
    (PreviewLimit::None, "No limit"),
];
const TEXT_SIZES: [(u8, &str); 11] = [
    (10, "10"),
    (11, "11"),
    (12, "12"),
    (13, "13"),
    (14, "14"),
    (15, "15"),
    (16, "16"),
    (18, "18"),
    (20, "20"),
    (24, "24"),
    (28, "28"),
];

/// The rows of a section, without those that nothing would obey.
pub(super) fn rows_of(section: SettingsSection, cx: &App) -> Vec<SettingRow> {
    let settings = AppSettings::get(cx);
    let registry = Registry::get(cx);
    let added = cx.global::<Added>();
    let has_kind = |id: &str| registry.tab_kinds.iter().any(|kind| kind.id == id);
    let obeyed = |field: &str| added.obeyed.contains(&field);
    let row = SettingRow::new;
    let mut rows = match section {
        SettingsSection::Appearance => vec![
            choices(
                row("theme", "Theme"),
                &THEMES,
                settings.theme,
                |to, value| {
                    to.theme = value;
                },
            ),
            choices(
                row("background", "Window background").explanation(
                    "Automatic tints it with your wallpaper where Windows can. Choose Solid if you can see through it.",
                ),
                &WINDOW_BACKGROUNDS,
                settings.window_background,
                |to, value| to.window_background = value,
            ),
            choices(
                row("rowheight", "Row height")
                    .explanation("28 pixels. Compact is 24, comfortable is 32."),
                &ROW_HEIGHTS,
                settings.row_height,
                |to, value| to.row_height = value,
            ),
            choices(
                row("animation", "Animation")
                    .explanation("Follows Accessibility, Visual effects in Windows Settings."),
                &ANIMATIONS,
                settings.animation,
                |to, value| to.animation = value,
            ),
        ],
        SettingsSection::Tabs => {
            let mut position = row("tabs", "Tab position")
                .explanation("You can also switch with Ctrl+Shift+Comma.");
            position.control = Control::TabPosition;
            vec![
                position,
                switch(
                    row("tabnames", "Show tab names when tabs are down the side")
                        .explanation("Off shows icons only."),
                    settings.side_tab_names,
                    |to| &mut to.side_tab_names,
                ),
            ]
        }
        SettingsSection::Files => {
            let mut rows = Vec::new();
            if has_kind("files") {
                rows.extend([
                    switch(
                        row("extensions", "File name extensions"),
                        settings.show_extensions,
                        |to| &mut to.show_extensions,
                    ),
                    switch(row("hidden", "Hidden items"), settings.show_hidden, |to| {
                        &mut to.show_hidden
                    }),
                    switch(
                        row("protected", "Protected system files")
                            .explanation("Windows needs these. Turn this on only if you know why."),
                        settings.show_protected,
                        |to| &mut to.show_protected,
                    ),
                ]);
            }
            if obeyed("folder_sizes") {
                rows.push(switch(
                    row("foldersizes", "Folder sizes")
                        .explanation("Bex counts folders in view when the disk is idle."),
                    settings.folder_sizes,
                    |to| &mut to.folder_sizes,
                ));
            }
            if obeyed("confirm_recycle") {
                rows.push(switch(
                    row(
                        "confirmdelete",
                        "Ask before moving items to the Recycle Bin",
                    )
                    .explanation("Deleting permanently always asks."),
                    settings.confirm_recycle,
                    |to| &mut to.confirm_recycle,
                ));
            }
            rows
        }
        SettingsSection::Startup => {
            let mut rows = vec![new_tab(&settings.new_tab)];
            if matches!(settings.new_tab, NewTab::Folder(_)) {
                let mut folder = row("newtabfolder", "Folder for new tabs");
                folder.control = Control::Folder;
                rows.push(folder);
            }
            rows.push(switch(
                row("restore", "Reopen tabs from last time"),
                settings.reopen_tabs,
                |to| &mut to.reopen_tabs,
            ));
            if obeyed("open_folders_from_other_apps") {
                rows.push(switch(
                    row("otherapps", "Open folders from other apps in Bex")
                        .explanation("File Explorer stays available in Start."),
                    settings.open_folders_from_other_apps,
                    |to| &mut to.open_folders_from_other_apps,
                ));
            }
            rows.push(crate::win_e::row(cx));
            rows
        }
        SettingsSection::Preview if registry.preview.is_some() => vec![
            switch(
                row("previewpane", "Preview pane"),
                settings.preview_pane,
                |to| &mut to.preview_pane,
            ),
            choices(
                row("previewlimit", "Largest file to preview"),
                &PREVIEW_LIMITS,
                settings.preview_limit,
                |to, value| to.preview_limit = value,
            ),
            switch(
                row("previewoffice", "Preview Office files"),
                settings.preview_office,
                |to| &mut to.preview_office,
            ),
        ],
        SettingsSection::Terminal if has_kind("terminal") => {
            let mut rows = Vec::new();
            if !added.shells.is_empty() {
                rows.push(default_shell(
                    &added.shells,
                    settings.default_shell.as_deref(),
                ));
            }
            rows.push(choices(
                row("textsize", "Text size"),
                &TEXT_SIZES,
                settings.terminal_text_size,
                |to, value| to.terminal_text_size = value,
            ));
            rows.push(switch(
                row("pastelines", "Warn before pasting several lines"),
                settings.confirm_paste_lines,
                |to| &mut to.confirm_paste_lines,
            ));
            rows
        }
        SettingsSection::About => vec![
            SettingRow::new("version", format!("Bex {}", env!("CARGO_PKG_VERSION")))
                .button("copydiagnostics", "Copy diagnostic info", copy_diagnostics)
                .then_says("Diagnostic info copied"),
        ],
        _ => Vec::new(),
    };
    for (of, make) in &added.rows {
        if *of == section {
            rows.extend(make(cx));
        }
    }
    rows
}

fn new_tab(value: &NewTab) -> SettingRow {
    let current = match value {
        NewTab::Home => 0,
        NewTab::ThisPc => 1,
        NewTab::Folder(_) => 2,
        NewTab::SameAsCurrent => 3,
    };
    SettingRow::new("newtab", "Open new tabs to").choice(
        ["Home", "This PC", "A folder\u{2026}", "Same as current tab"],
        current,
        |index, _, cx| {
            let choice = match index {
                0 => NewTab::Home,
                1 => NewTab::ThisPc,
                // The last folder that was visited, until another one is typed in the line that appears.
                2 => {
                    let state = AppState::get(cx);
                    let mut places = state.recent_locations.iter();
                    let folder = places.find(|place| place.0.file_name().is_some());
                    match folder.cloned().or_else(start_of_disk) {
                        Some(folder) => NewTab::Folder(folder),
                        None => return,
                    }
                }
                _ => NewTab::SameAsCurrent,
            };
            AppSettings::update(cx, |settings| settings.new_tab = choice);
        },
    )
}

fn start_of_disk() -> Option<bex_settings::Place> {
    Some(bex_core::Location::parse(r"C:\").ok()?.into())
}

fn default_shell(shells: &[Shell], saved: Option<&str>) -> SettingRow {
    let current = saved
        .and_then(|saved| shells.iter().position(|shell| shell.id == saved))
        .unwrap_or(0);
    let ids: Vec<SharedString> = shells.iter().map(|shell| shell.id.clone()).collect();
    SettingRow::new("shell", "Default shell").choice(
        shells.iter().map(|shell| shell.name.clone()),
        current,
        move |index, _, cx| {
            let shell = ids.get(index).map(ToString::to_string);
            AppSettings::update(cx, |settings| settings.default_shell = shell);
        },
    )
}

/// What helps to explain a problem, and nothing that says who the person is or what files there are.
fn copy_diagnostics(window: &mut Window, cx: &mut App) {
    let settings = AppSettings::get(cx);
    let size = window.viewport_size();
    let mut text = format!(
        "Bex {}\n{}\nWindow {} \u{D7} {} at {}%\nTheme {:?}, tabs {:?}\n",
        env!("CARGO_PKG_VERSION"),
        bex_platform::which_windows(),
        f32::from(size.width),
        f32::from(size.height),
        window.scale_factor() * 100.,
        settings.theme,
        settings.tab_position,
    );
    let on_mica = Workbench::of(window, cx).is_some_and(|this| this.read(cx).on_mica());
    let theme = cx.theme();
    text += &match theme.system.no_mica {
        _ if on_mica => "Window background Mica\n".to_string(),
        _ if theme.solid => "Window background solid, as set\n".to_string(),
        Some(reason) => format!("Window background solid: {reason}\n"),
        None => "Window background solid: another program took the Mica away\n".to_string(),
    };
    if let Some(gpu) = window.gpu_specs() {
        text += &format!(
            "Graphics {} ({}, {}){}\n",
            gpu.device_name,
            gpu.driver_name,
            gpu.driver_info,
            if gpu.is_software_emulated {
                ", in software"
            } else {
                ""
            },
        );
    }
    text += accessibility(window, cx);
    for lines in &Registry::get(cx).diagnostics {
        text += &lines(cx);
    }
    cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
}

/// Whether a screen reader or another program asked for the elements of a window that is open now. GPUI draws everything
/// anew in such a window until it closes, so a Bex that feels slow on one PC only is often explained by this.
fn accessibility(window: &Window, cx: &mut App) -> &'static str {
    if !window.is_a11y_enabled() {
        return "Accessibility off for this run\n";
    }
    // This window is on loan and says nothing here.
    let asked = window.is_a11y_active()
        || cx.windows().into_iter().any(|other| {
            other
                .update(cx, |_, window, _| window.is_a11y_active())
                .unwrap_or(false)
        });
    if asked {
        "Accessibility asked for by another program\n"
    } else {
        "Accessibility not asked for\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_limits_have_the_words_of_the_specification() {
        let words = PREVIEW_LIMITS.map(|(_, name)| name).join(" \u{b7} ");
        assert_eq!(words, "128 MB \u{b7} 20 MB \u{b7} 1 GB \u{b7} No limit");
        // The first one in the list is the default, and every name says what the limit is.
        assert_eq!(PREVIEW_LIMITS[0].0, PreviewLimit::default());
        let bytes = PREVIEW_LIMITS.map(|(limit, _)| limit.bytes());
        assert_eq!(
            bytes,
            [Some(128 << 20), Some(20 << 20), Some(1 << 30), None]
        );
    }
}
