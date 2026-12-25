//! The Settings tab (ux-spec.md, section 18). Every change applies at once.
//!
//! The page shows what something in Bex follows, and nothing else. Most rows come from the settings of `bex-settings`
//! once the crate that obeys them is there; other crates add their own with [`register_settings_rows`].

mod rows;

pub use rows::{
    SettingRow, SettingsSection, Shell, register_settings_rows, set_shells, setting_is_obeyed,
    settings_rows_changed,
};

use std::collections::HashMap;

use bex_core::Location;
use bex_settings::{NewTab, TabPosition};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, Button, ControlExt as _, Dropdown,
    FocusExt as _, Icon, IconName, IconSource, Roving, Scrollbar, Switch, TextField,
    TextFieldEvent, Theme, TypeExt as _, metrics,
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    Toggled, Window, div, point, prelude::FluentBuilder as _, px,
};
use serde_json::Value;

use crate::{
    Address, AppSettings, Command, Crumb, OpenIn, OverlayStack, ShellLayout, TabEvent, TabItem,
    TabKind, TabRequest, Workbench, actions::OpenSettings, find_folder, register_action,
    register_command, register_tab_kind,
};
use rows::{Added, Control};

/// The kind of the tab. The word "settings" in the address bar opens it too.
pub(crate) const KIND: &str = "settings";

/// The page is no wider, or names and controls would be too far apart to belong together.
const PAGE_WIDTH: Pixels = px(760.);
const ROW_HEIGHT: Pixels = px(52.);
const SECTION_GAP: Pixels = px(16.);
const TITLE_GAP: Pixels = px(6.);
/// Room for a path.
const FOLDER_WIDTH: Pixels = px(320.);
/// Wide enough for "Same as current tab", so that nearly all boxes of the page line up on both sides. One with a longer
/// choice is wider.
const CHOICE_WIDTH: Pixels = px(176.);
/// A box that leaves less room than this for the name and the sentence goes below them.
const TEXT_BESIDE_CHOICE: Pixels = px(320.);
/// How far Up and Down scroll.
const LINE: Pixels = px(48.);

/// Registers the tab and the command that opens it.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(Added::default());
    register_tab_kind(
        TabKind::new(KIND, 900, |_, _, window, cx| {
            Ok(cx.new(|cx| SettingsPage::new(window, cx)))
        })
        .single(),
        cx,
    );
    register_command(
        Command::new("settings.open", "Settings", OpenSettings).icon(IconName::Settings),
        cx,
    );
    register_action(
        |_: &OpenSettings, workbench, window, cx| {
            workbench.update(cx, |workbench, cx| {
                workbench.open(TabRequest::new(KIND), OpenIn::NewTab, window, cx);
            });
        },
        cx,
    );
}

struct SettingsPage {
    /// What is in "Find a setting".
    filter: SharedString,
    focus_handle: FocusHandle,
    sections: Roving,
    /// One handle for each control, by its id.
    controls: HashMap<SharedString, FocusHandle>,
    /// The control that had the keyboard when the page was drawn last.
    focused: Option<SharedString>,
    /// Where each row was drawn.
    row_bounds: HashMap<SharedString, BoundsProbe>,
    /// The section that was clicked. It stays marked until the page is scrolled: the last sections never reach the top.
    chosen: Option<SettingsSection>,
    scroll: ScrollHandle,
    folder: Option<FolderField>,
    /// The button that says what it has done, by its id. Until the page is come back to.
    done: Option<SharedString>,
    /// The page was drawn while new tabs opened something else than a folder.
    had_no_folder: bool,
    _subscriptions: [Subscription; 4],
}

/// The line for a folder that new tabs open.
struct FolderField {
    field: Entity<TextField>,
    /// The text is being looked up.
    checking: Option<Task<()>>,
    _events: Subscription,
}

impl EventEmitter<TabEvent> for SettingsPage {}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TabItem for SettingsPage {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn title(&self, _: &App) -> SharedString {
        "Settings".into()
    }

    fn icon(&self, _: &App) -> IconSource {
        IconName::Settings.into()
    }

    fn address(&self, _: &App) -> Option<Address> {
        Some(Address {
            crumbs: vec![Crumb {
                name: "Settings".into(),
                has_menu: false,
                location: None,
            }],
            text: "settings".into(),
        })
    }

    fn fills_window(&self) -> bool {
        true
    }

    fn search_hint(&self, _: &App) -> Option<SharedString> {
        Some("Find a setting".into())
    }

    fn search_text(&self, _: &App) -> Option<SharedString> {
        (!self.filter.is_empty()).then(|| self.filter.clone())
    }

    fn search(&mut self, query: Option<&str>, _: &mut Window, cx: &mut Context<Self>) {
        self.filter = query.unwrap_or_default().to_owned().into();
        self.chosen = None;
        self.scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    fn save_state(&self, _: &App) -> Option<Value> {
        Some(Value::Null)
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        // While it was behind, a command may have changed something without telling.
        if active {
            self.done = None;
            crate::win_e::look(cx);
            cx.notify();
        }
    }
}

/// The folder that new tabs open, as text. Empty when they open something else.
fn saved_folder(cx: &App) -> SharedString {
    match &AppSettings::get(cx).new_tab {
        NewTab::Folder(place) => place.0.to_string().into(),
        _ => SharedString::default(),
    }
}

/// A section with the rows that the filter leaves.
type Shown = (SettingsSection, Vec<SettingRow>);

impl SettingsPage {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::win_e::look(cx);
        Self {
            filter: SharedString::default(),
            focus_handle: cx.focus_handle(),
            sections: Roving::new(),
            controls: HashMap::new(),
            focused: None,
            row_bounds: HashMap::new(),
            chosen: None,
            scroll: ScrollHandle::new(),
            folder: None,
            done: None,
            had_no_folder: false,
            _subscriptions: [
                cx.observe_global::<AppSettings>(|_, cx| cx.notify()),
                cx.observe_global::<ShellLayout>(|_, cx| cx.notify()),
                cx.observe_global::<Added>(|_, cx| cx.notify()),
                // Another program may have taken Win+E meanwhile.
                cx.observe_window_activation(window, |_, window, cx| {
                    if window.is_window_active() {
                        crate::win_e::look(cx);
                    }
                }),
            ],
        }
    }

    fn shown(&self, cx: &App) -> Vec<Shown> {
        let words: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        SettingsSection::ALL
            .into_iter()
            .filter_map(|section| {
                let mut rows = rows::rows_of(section, cx);
                rows.retain(|row| row.matches(section, &words));
                (!rows.is_empty()).then_some((section, rows))
            })
            .collect()
    }

    /// The section that was clicked, or the one that is being read. Where on the page that is moves down with the
    /// scrolling, from the top edge at the start to the bottom edge at the end, so that each section has its turn.
    fn current(&self, shown: &[Shown]) -> Option<SettingsSection> {
        let is_shown = |section: &SettingsSection| shown.iter().any(|(other, _)| other == section);
        self.chosen.filter(is_shown).or_else(|| {
            let page = self.scroll.bounds();
            let scrolled = -self.scroll.offset().y;
            let end = self.scroll.max_offset().y.max(px(1.));
            let line = page.top() + scrolled + page.size.height * (scrolled / end);
            let begun = (0..shown.len())
                .rev()
                .find(|index| {
                    let section = self.scroll.bounds_for_item(*index);
                    section.is_some_and(|section| section.top() < line)
                })
                .unwrap_or(0);
            Some(shown.get(begun).or(shown.first())?.0)
        })
    }

    fn go_to(&mut self, section: SettingsSection, index: usize, cx: &mut Context<Self>) {
        self.chosen = Some(section);
        self.scroll.scroll_to_top_of_item(index);
        cx.notify();
    }

    fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        let offset = self.scroll.offset();
        let y = (offset.y - distance).clamp(-self.scroll.max_offset().y, Pixels::ZERO);
        self.scroll.set_offset(point(offset.x, y));
        self.chosen = None;
        cx.notify();
    }

    /// The page scrolls like a document while no control has the keyboard.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let page = self.scroll.bounds().size.height - LINE;
        let distance = match event.keystroke.key.as_str() {
            "up" => -LINE,
            "down" => LINE,
            "pageup" => -page,
            "pagedown" => page,
            "home" => -self.scroll.max_offset().y,
            "end" => self.scroll.max_offset().y,
            _ => return,
        };
        cx.stop_propagation();
        self.scroll_by(distance, cx);
    }

    /// The Tab key can lead to a control that is not on the screen.
    fn follow_keyboard(&mut self, window: &Window) {
        let focused = self
            .controls
            .iter()
            .find(|(_, handle)| handle.is_focused(window))
            .map(|(id, _)| id.clone());
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        let Some(row) = (self.focused.as_ref()).and_then(|id| self.row_bounds.get(id)) else {
            return;
        };
        if !window.last_input_was_keyboard() {
            return;
        }
        let (row, page) = (row.bounds(), self.scroll.bounds());
        let mut offset = self.scroll.offset();
        if row.top() < page.top() + SECTION_GAP {
            offset.y += page.top() + SECTION_GAP - row.top();
        } else if row.bottom() > page.bottom() - SECTION_GAP {
            offset.y -= row.bottom() - page.bottom() + SECTION_GAP;
        } else {
            return;
        }
        offset.y = offset.y.clamp(-self.scroll.max_offset().y, Pixels::ZERO);
        self.scroll.set_offset(offset);
        self.chosen = None;
    }

    fn handle(&mut self, id: &SharedString, cx: &mut Context<Self>) -> FocusHandle {
        self.controls
            .entry(id.clone())
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone()
    }

    // The folder for new tabs

    fn folder_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextField> {
        if let Some(line) = &self.folder {
            return line.field.clone();
        }
        let folder = saved_folder(cx);
        let field = cx.new(|cx| {
            TextField::new("settings.newtabfolder", "Folder for new tabs", window, cx)
                .with_text(folder)
        });
        let events = cx.subscribe_in(
            &field,
            window,
            |page, field, event, window, cx| match event {
                TextFieldEvent::Changed => field.update(cx, |field, cx| field.set_error(None, cx)),
                TextFieldEvent::Blurred => {
                    if !OverlayStack::has_keyboard(window, cx) {
                        page.take_folder(window, cx);
                    }
                }
            },
        );
        self.folder = Some(FolderField {
            field: field.clone(),
            checking: None,
            _events: events,
        });
        // Whoever just chose "A folder…" wants to say which one.
        if self.had_no_folder && self.focus_handle.contains_focused(window, cx) {
            let field = field.clone();
            window.defer(cx, move |window, cx| {
                field.focus_handle(cx).focus(window, cx);
                field.update(cx, |field, cx| field.select_all(cx));
            });
        }
        field
    }

    /// Enter, or the keyboard went somewhere else.
    fn take_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = &mut self.folder else {
            return;
        };
        let text = line.field.read(cx).text().clone();
        if saved_folder(cx) == text.trim() {
            // Nothing to look up, and nothing that was wrong with it before is any more.
            line.checking = None;
            return;
        }
        let place = find_folder(&text, None, cx);
        line.checking = Some(cx.spawn_in(window, async move |page, cx| {
            let place = place.await;
            page.update_in(cx, |page, _, cx| page.folder_checked(place, cx))
                .ok();
        }));
    }

    fn folder_checked(&mut self, place: Result<Location, SharedString>, cx: &mut Context<Self>) {
        let Some(line) = &self.folder else {
            return;
        };
        match place {
            Ok(location) => {
                let text = location.to_string();
                line.field.update(cx, |field, cx| {
                    if field.text().as_ref() != text {
                        field.set_text(text, cx);
                    }
                });
                AppSettings::update(cx, |settings| {
                    // Another choice may have been made while the folder was looked up.
                    if matches!(settings.new_tab, NewTab::Folder(_)) {
                        settings.new_tab = NewTab::Folder(location.into());
                    }
                });
            }
            Err(message) => {
                (line.field).update(cx, |field, cx| field.set_error(Some(message), cx));
            }
        }
    }

    // Drawing

    fn render_sections(
        &mut self,
        shown: &[Shown],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let current = self.current(shown);
        let id = |section: SettingsSection| format!("settings.nav:{}", section.id());
        let ids: Vec<String> = shown.iter().map(|(section, _)| id(*section)).collect();
        self.sections.set_items(ids, window, cx);
        if let Some(current) = current {
            self.sections.rest_on(&id(current), window);
        }
        let mut rows = Vec::new();
        for (index, (section, _)) in shown.iter().enumerate() {
            let section = *section;
            let is_current = Some(section) == current;
            let focus = self.sections.handle(&id(section));
            rows.push(
                div()
                    .control(id(section), Role::ListItem, section.name())
                    .aria_selected(is_current)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(metrics::CONTROL_HEIGHT)
                    .px(metrics::SPACE_M)
                    .gap(metrics::SPACE_M)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                    .active(|style| style.bg(colors.subtle_fill_color_tertiary))
                    .when(is_current, |row| {
                        row.bg(colors.subtle_fill_color_secondary).child(
                            // The mark that the navigation pane has too.
                            div()
                                .absolute()
                                .left_0()
                                .top(px(8.))
                                .w(px(3.))
                                .h(px(16.))
                                .rounded(px(1.5))
                                .bg(colors.accent_fill_color_default),
                        )
                    })
                    .when_some(focus, |row, handle| row.track_focus(&handle))
                    .focus_ring(&theme)
                    .child(Icon::new(section.icon()).size(metrics::ICON_SIZE))
                    .child(section.name())
                    .on_click(cx.listener(move |page, _, _, cx| page.go_to(section, index, cx))),
            );
        }
        let sections: Vec<SettingsSection> = shown.iter().map(|(section, _)| *section).collect();
        div()
            .control("settings.nav", Role::List, "Settings")
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(ShellLayout::get(cx).nav_width)
            .py(metrics::SPACE_XS)
            .px(metrics::SPACE_S)
            .gap(px(2.))
            .type_list(&theme.fonts)
            .on_key_down(cx.listener(move |page, event: &KeyDownEvent, window, cx| {
                let step = match event.keystroke.key.as_str() {
                    _ if event.keystroke.modifiers.modified() => return,
                    "up" => -1,
                    "down" => 1,
                    _ => return,
                };
                cx.stop_propagation();
                page.sections.step(step, window, cx);
                let focused = page.sections.focused_id(window);
                let index = sections
                    .iter()
                    .position(|section| focused.as_ref().is_some_and(|f| *f == id(*section)));
                if let Some(index) = index {
                    page.go_to(sections[index], index, cx);
                }
            }))
            .children(rows)
    }

    fn render_control(
        &mut self,
        row: &SettingRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("settings.{}", row.id));
        match &row.control {
            Control::Switch { on, set } => {
                let handle = self.handle(&row.id, cx);
                let set = set.clone();
                Switch::new(id, row.name.clone(), *on)
                    .track_focus(&handle)
                    .on_change(move |on, window, cx| set(on, window, cx))
                    .into_any_element()
            }
            Control::Choice {
                choices,
                current,
                set,
            } => {
                let handle = self.handle(&row.id, cx);
                let set = set.clone();
                let choice = Dropdown::new(id, row.name.clone(), choices.iter().cloned())
                    .current(Some(*current))
                    .track_focus(&handle)
                    .on_change(move |index, window, cx| set(index, window, cx));
                // It is as wide as its longest choice, and fills this column if that is wider.
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .min_w(CHOICE_WIDTH)
                    .max_w_full()
                    .child(choice)
                    .into_any_element()
            }
            Control::TabPosition => self.render_pictures(cx).into_any_element(),
            Control::Folder => {
                let field = self.folder_field(window, cx);
                div()
                    .flex_none()
                    .w(FOLDER_WIDTH)
                    .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "enter" {
                            cx.stop_propagation();
                            page.take_folder(window, cx);
                        }
                    }))
                    .child(field)
                    .into_any_element()
            }
            Control::Buttons(buttons) => {
                let mut line = div().flex().flex_none().gap(metrics::SPACE_S);
                for button in buttons {
                    let handle = self.handle(&button.id, cx);
                    let (id, press) = (button.id.clone(), button.press.clone());
                    let done = button.done.clone();
                    let name = done.clone().filter(|_| self.done.as_ref() == Some(&id));
                    line = line.child(
                        Button::new(
                            format!("settings.{id}"),
                            name.unwrap_or_else(|| button.name.clone()),
                        )
                        .track_focus(&handle)
                        .on_press(cx.listener(
                            move |page, _, window, cx| {
                                press(window, cx);
                                if done.is_some() {
                                    page.done = Some(id.clone());
                                    cx.notify();
                                }
                            },
                        )),
                    );
                }
                line.into_any_element()
            }
        }
    }

    /// "Along the top" and "Down the side", as they look.
    fn render_pictures(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let position = AppSettings::get(cx).tab_position;
        let mut line = div()
            .control("settings.tabs", Role::RadioGroup, "Tab position")
            .flex()
            .flex_none()
            .gap(metrics::SPACE_M)
            // In a group of choices the arrows choose, and Tab leaves it.
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, window, cx| {
                let (to, id) = match event.keystroke.key.as_str() {
                    _ if event.keystroke.modifiers.modified() => return,
                    "left" | "up" => (TabPosition::Top, "tabs.top"),
                    "right" | "down" => (TabPosition::Side, "tabs.side"),
                    _ => return,
                };
                cx.stop_propagation();
                put_tabs(to, cx);
                if let Some(handle) = page.controls.get(id) {
                    window.focus(&handle.clone(), cx);
                }
            }));
        for (to, id, name) in [
            (TabPosition::Top, "tabs.top", "Along the top"),
            (TabPosition::Side, "tabs.side", "Down the side"),
        ] {
            let is_current = to == position;
            let handle = self.handle(&id.into(), cx).tab_stop(is_current);
            line = line.child(
                div()
                    .control(format!("settings.{id}"), Role::RadioButton, name)
                    .aria_toggled(Toggled::from(is_current))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(metrics::SPACE_XS)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .track_focus(&handle)
                    .focus_ring(&theme)
                    .child(picture(to, is_current, &theme))
                    .child(div().type_list(&theme.fonts).child(name))
                    .on_click(cx.listener(move |_, _, _, cx| put_tabs(to, cx))),
            );
        }
        line
    }

    fn render_row(
        &mut self,
        row: &SettingRow,
        first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let control = self.render_control(row, window, cx);
        let theme = cx.theme();
        let colors = theme.colors;
        let is_tall = matches!(row.control, Control::TabPosition);
        let is_choice = matches!(row.control, Control::Choice { .. });
        let probe = self.row_bounds.entry(row.id.clone()).or_default().clone();
        // Buttons are found by their own ids, and the pictures are two controls.
        let inside: Vec<SharedString> = match &row.control {
            Control::Buttons(buttons) => buttons.iter().map(|button| button.id.clone()).collect(),
            Control::TabPosition => vec!["tabs.top".into(), "tabs.side".into()],
            _ => Vec::new(),
        };
        for id in inside {
            self.row_bounds.insert(id, probe.clone());
        }
        div()
            .flex()
            .map(|line| {
                if is_tall {
                    line.items_start()
                } else {
                    line.items_center()
                }
            })
            .when(is_choice, |line| line.flex_wrap())
            .gap_x(metrics::SPACE_L)
            .gap_y(metrics::SPACE_S)
            .min_h(ROW_HEIGHT)
            .px(metrics::SPACE_L)
            .py(metrics::SPACE_S)
            .when(!first, |line| {
                line.border_t_1()
                    .border_color(colors.divider_stroke_color_default)
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(is_choice, |text| text.flex_basis(TEXT_BESIDE_CHOICE))
                    .child(row.name.clone())
                    .when_some(row.explanation.clone(), |text, explanation| {
                        text.child(
                            div()
                                .type_list(&theme.fonts)
                                .text_color(colors.text_fill_color_secondary)
                                .child(explanation),
                        )
                    }),
            )
            .child(control)
            .probe_bounds(&probe)
    }
}

fn put_tabs(to: TabPosition, cx: &mut App) {
    AppSettings::update(cx, |settings| settings.tab_position = to);
}

/// A window with its tabs along the top or down the side, small.
fn picture(position: TabPosition, is_current: bool, theme: &Theme) -> impl IntoElement + use<> {
    let colors = theme.colors;
    let at = |start: f32| {
        let tab = div()
            .absolute()
            .h(px(6.))
            .rounded(px(2.))
            .bg(colors.control_strong_fill_color_disabled);
        match position {
            TabPosition::Top => tab.w(px(26.)).top(px(5.)).left(px(start)),
            TabPosition::Side => tab.w(px(24.)).left(px(5.)).top(px(start)),
        }
    };
    let tabs = match position {
        TabPosition::Top => [5., 35., 65.],
        TabPosition::Side => [7., 18., 29.],
    };
    let page = div()
        .absolute()
        .right_0()
        .bottom_0()
        .bg(colors.solid_background_fill_color_quarternary);
    let page = match position {
        TabPosition::Top => page.left_0().top(px(14.)),
        TabPosition::Side => page.top_0().left(px(34.)),
    };
    div()
        .p(px(1.))
        .border_2()
        .rounded(px(7.))
        .border_color(if is_current {
            colors.accent_fill_color_default
        } else {
            colors.subtle_fill_color_transparent
        })
        .child(
            div()
                .relative()
                .overflow_hidden()
                .w(px(120.))
                .h(px(72.))
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .border_1()
                .border_color(colors.control_stroke_color_secondary)
                .bg(colors.solid_background_fill_color_base_alt)
                .child(page)
                .children(tabs.map(at)),
        )
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_keyboard(window);
        if !matches!(AppSettings::get(cx).new_tab, NewTab::Folder(_)) {
            self.folder = None;
            self.had_no_folder = true;
        }
        let shown = self.shown(cx);
        let theme = cx.theme();
        let colors = theme.colors;
        // As the navigation pane, which it stands in for.
        let has_sections = ShellLayout::get(cx).fit(window).nav_pane;
        let sections = has_sections.then(|| self.render_sections(&shown, window, cx));

        let mut page = div()
            .control("settings.page", Role::ScrollView, "Settings")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|page, _, _, cx| {
                page.chosen = None;
                cx.notify();
            }));
        if shown.is_empty() {
            let text = SharedString::from(format!(
                "No settings match \u{201C}{}\u{201D}.",
                self.filter.trim()
            ));
            page = page.child(
                div()
                    .control("settings.empty", Role::Label, text.clone())
                    .p(metrics::SPACE_XL)
                    .text_color(colors.text_fill_color_secondary)
                    .child(text),
            );
        }
        let last = shown.len().saturating_sub(1);
        for (index, (section, rows)) in shown.iter().enumerate() {
            let mut group = div()
                .rounded(metrics::CONTROL_CORNER_RADIUS)
                .border_1()
                .border_color(colors.card_stroke_color_default)
                .bg(colors.card_background_fill_color_default);
            for (index, row) in rows.iter().enumerate() {
                group = group.child(self.render_row(row, index == 0, window, cx));
            }
            page = page.child(
                div()
                    .control(
                        format!("settings.section:{}", section.id()),
                        Role::Group,
                        section.name(),
                    )
                    .max_w(PAGE_WIDTH)
                    .px(metrics::SPACE_XL)
                    .pt(SECTION_GAP)
                    .when(index == last, |section| section.pb(metrics::SPACE_XL))
                    .child(
                        div()
                            .pb(TITLE_GAP)
                            .type_body_strong(&theme.fonts)
                            .child(section.name()),
                    )
                    .child(group),
            );
        }

        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .children(sections)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(colors.surface_content)
                    .border_t_1()
                    .border_b_1()
                    .border_color(colors.card_stroke_color_default)
                    .when(has_sections, |content| {
                        content
                            .border_l_1()
                            .rounded_tl(metrics::OVERLAY_CORNER_RADIUS)
                    })
                    .type_body(&theme.fonts)
                    .text_color(colors.text_fill_color_primary)
                    .child(page)
                    .child(Scrollbar::vertical("settings.scrollbar", &self.scroll)),
            )
    }
}

impl Workbench {
    /// Shows the settings in this window.
    pub fn open_settings(window: &mut Window, cx: &mut App) {
        Self::run(&OpenSettings, window, cx);
    }
}
