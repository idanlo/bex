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
    TextFieldEvent, Theme, TooltipExt as _, TooltipPlacement, TypeExt as _, metrics,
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
/// The list of the sections where a window is too narrow for their names.
const ICONS_WIDTH: Pixels = px(48.);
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
    /// The section whose page is shown while nothing is searched for.
    section: SettingsSection,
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

/// A section with its rows, or those that were found.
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
            section: SettingsSection::Appearance,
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

    /// The sections that have rows, and what is on the page: the rows of one of them, or while something is searched for
    /// what was found in any of them.
    fn shown(&self, cx: &App) -> (Vec<SettingsSection>, Vec<Shown>) {
        let words: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut shown: Vec<Shown> = SettingsSection::ALL
            .into_iter()
            .map(|section| (section, rows::rows_of(section, cx)))
            .filter(|(_, rows)| !rows.is_empty())
            .collect();
        let sections: Vec<_> = shown.iter().map(|(section, _)| *section).collect();
        if words.is_empty() {
            shown.retain(|(section, _)| *section == self.section);
        } else {
            for (section, rows) in &mut shown {
                rows.retain(|row| row.matches(*section, &words));
            }
            shown.retain(|(_, rows)| !rows.is_empty());
        }
        (sections, shown)
    }

    /// Shows the page of a section, and ends a search.
    fn go_to(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        let searched = !self.filter.is_empty();
        if !searched && section == self.section {
            return;
        }
        self.section = section;
        self.done = None;
        self.scroll.set_offset(gpui::Point::default());
        if searched {
            self.filter = SharedString::default();
            // The box follows.
            cx.emit(TabEvent::Location);
        }
        cx.notify();
    }

    fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        let offset = self.scroll.offset();
        let y = (offset.y - distance).clamp(-self.scroll.max_offset().y, Pixels::ZERO);
        self.scroll.set_offset(point(offset.x, y));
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
        sections: Vec<SettingsSection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let layout = ShellLayout::get(cx);
        // Where the navigation pane gives way, the icons stay: nothing else leads to the other pages.
        let with_names = layout.fit(window).nav_pane;
        // What was found is of several sections.
        let current = self.filter.trim().is_empty().then_some(self.section);
        let id = |section: SettingsSection| format!("settings.nav:{}", section.id());
        let ids: Vec<String> = sections.iter().map(|section| id(*section)).collect();
        self.sections.set_items(ids, window, cx);
        if let Some(current) = current {
            self.sections.rest_on(&id(current), window);
        }
        let mut rows = Vec::new();
        for section in sections.iter().copied() {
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
                    .map(|row| {
                        if with_names {
                            return row.child(section.name());
                        }
                        let place = TooltipPlacement::Right;
                        row.tooltip_text(id(section), section.name(), place)
                    })
                    .on_click(cx.listener(move |page, _, _, cx| page.go_to(section, cx))),
            );
        }
        div()
            .control("settings.nav", Role::List, "Settings")
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(if with_names {
                layout.nav_width
            } else {
                ICONS_WIDTH
            })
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
                let section = sections
                    .iter()
                    .find(|section| focused.as_ref().is_some_and(|f| *f == id(**section)));
                if let Some(section) = section {
                    page.go_to(*section, cx);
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
        let (sections, shown) = self.shown(cx);
        let theme = cx.theme();
        let colors = theme.colors;
        let sections = self.render_sections(sections, window, cx);

        let mut page = div()
            .control("settings.page", Role::ScrollView, "Settings")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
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
            .child(sections)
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
                    .border_l_1()
                    .rounded_tl(metrics::OVERLAY_CORNER_RADIUS)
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
