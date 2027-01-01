//! Theme tokens and controls in Windows 11 style, built on GPUI.
//!
//! Every colour, size and duration of `docs/design/design-language.md` is here under its own name, and every control that
//! more than one crate needs. Feature crates take all of it from here and write no hex colours and no pixel sizes.
//!
//! | You need | It is |
//! | --- | --- |
//! | A colour | `cx.theme().colors`, a [`Colors`], after `use bex_ui::ActiveTheme` |
//! | A size, a corner radius, a breakpoint | a constant in [`metrics`] |
//! | The height of a row, a menu item, a button | `cx.theme().sizes`, a [`Sizes`]: it follows the settings |
//! | A duration, an easing curve, an entrance | [`motion`] |
//! | A text style | [`TypeExt`]: `.type_list(&theme.fonts)`, `.type_body(..)`, `.type_subtitle(..)` |
//! | The shadow of something that floats | [`ElevationExt::elevation`] |
//! | A glyph or a shell icon | [`Icon`] with an [`IconName`] or a picture |
//! | A button in a bar | [`IconButton`] |
//! | A button in a dialog or a page | [`Button`] |
//! | One line of text that shortens | [`Label`] |
//! | A text of several rows that can have a file name in it | [`Sentence`] |
//! | A file name of a few lines that is shortened, below a picture | [`name_lines`] |
//! | One line of text to edit, a name to change, a search | [`TextField`], an entity, with a [`FieldLook`] |
//! | On and off, one of a few | [`Checkbox`] in a dialog, [`Switch`] on a settings page, [`RadioGroup`] |
//! | One of several choices | [`Dropdown`] |
//! | What is in a menu | [`MenuItem`]s in [`MenuEntry`]s; `bex_workbench::show_menu` opens it |
//! | The columns of a list, and the boxes of its rows | [`ColumnHeader`], an entity |
//! | The way to a folder | [`BreadcrumbBar`], an entity |
//! | A scroll bar, a list with one along two edges | [`Scrollbar`], [`ScrollPane`] |
//! | The look of a dialog | [`DialogFrame`]. To ask something, `bex_workbench::show_dialog` |
//! | A message in a page, a small count | [`InfoBar`], [`Badge`] |
//! | A tooltip on your own element | [`TooltipExt::tooltip_text`] |
//! | A line, a usage bar, a pane edge to drag | [`Divider`], [`Meter`], [`Splitter`] |
//! | Work in progress | [`ProgressBar`], [`ProgressRing`] |
//! | One Tab stop for a row of controls | [`Roving`] |
//!
//! `bex.exe --gallery` shows every control in every state, light and dark side by side.
//!
//! # How to write a control in Bex
//!
//! A control is a struct in its own file under `controls/`. It is built by chained methods, implements
//! [`gpui::RenderOnce`], keeps no state, and reports what the person did. Whoever draws it owns the state and passes it in
//! again on the next frame. This is a complete one:
//!
//! ```
//! use std::rc::Rc;
//!
//! use bex_ui::{
//!     ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Label, Press, TypeExt as _,
//!     metrics,
//! };
//! use gpui::{
//!     App, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, Role, SharedString,
//!     StatefulInteractiveElement as _, Styled as _, Toggled, Window, div, prelude::FluentBuilder as _,
//! };
//!
//! /// A word that is on or off, for the filters over a search result.
//! #[derive(IntoElement)]
//! pub struct Chip {
//!     id: SharedString,
//!     name: SharedString,
//!     on: bool,
//!     focus_handle: Option<FocusHandle>,
//!     on_press: Option<Rc<dyn Fn(&Press, &mut Window, &mut App)>>,
//! }
//!
//! impl Chip {
//!     /// A chip that is off. `id` is its automation id from section 21 of the UX spec.
//!     pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
//!         Self { id: id.into(), name: name.into(), on: false, focus_handle: None, on_press: None }
//!     }
//!
//!     /// Whether it is on.
//!     pub fn on(mut self, on: bool) -> Self {
//!         self.on = on;
//!         self
//!     }
//!
//!     /// Lets the keyboard reach it.
//!     pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
//!         self.focus_handle = Some(handle.clone());
//!         self
//!     }
//!
//!     /// What a click, Enter and Space do.
//!     pub fn on_press(mut self, handler: impl Fn(&Press, &mut Window, &mut App) + 'static) -> Self {
//!         self.on_press = Some(Rc::new(handler));
//!         self
//!     }
//! }
//!
//! impl RenderOnce for Chip {
//!     fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
//!         let theme = cx.theme();
//!         let colors = theme.colors;
//!         let probe = BoundsProbe::new();
//!         div()
//!             // 1. Who it is.
//!             .control(self.id, Role::Button, self.name.clone())
//!             .aria_toggled(Toggled::from(self.on))
//!             // 2. What it looks like.
//!             .flex()
//!             .flex_none()
//!             .items_center()
//!             .h(metrics::SMALL_BUTTON_SIZE)
//!             .px(metrics::SPACE_S)
//!             .rounded(metrics::CONTROL_CORNER_RADIUS)
//!             .type_list(&theme.fonts)
//!             .text_color(colors.text_fill_color_primary)
//!             .when(self.on, |chip| chip.bg(colors.subtle_fill_color_secondary))
//!             .hover(|style| style.bg(colors.subtle_fill_color_secondary))
//!             .active(|style| style.bg(colors.subtle_fill_color_tertiary))
//!             // 3. How the keyboard gets here.
//!             .when_some(self.focus_handle, |chip, handle| chip.track_focus(&handle))
//!             .focus_ring(&theme)
//!             .keep_focus_on_click()
//!             // 4. What is inside, and what it does.
//!             .child(Label::new(self.name))
//!             .probe_bounds(&probe)
//!             .when_some(self.on_press, |chip, on_press| {
//!                 chip.on_click(move |event, window, cx| {
//!                     on_press(&Press { event: event.clone(), bounds: probe.bounds() }, window, cx);
//!                 })
//!             })
//!     }
//! }
//! ```
//!
//! ## The rules behind it
//!
//! **Identity comes first and in one call.** [`ControlExt::control`] sets the element id, the role, the accessible name and
//! the automation id. GPUI leaves an element without a role out of the accessibility tree without saying so, and then
//! neither a screen reader nor a test in the VM can find it. The id is part of a contract (`docs/design/ux-spec.md` section
//! 21): take it from the caller, never make one up inside. State goes next to it: `.aria_toggled`, `.aria_expanded`,
//! `.aria_selected`, `.aria_disabled`.
//!
//! **The states are rest, hover, pressed, focused and disabled**, in the colours the design's table for the control names.
//! Hover and pressed come from `.hover` and `.active` and change on the next frame, without a transition. A disabled control
//! stays where it is and keeps its tooltip, but gets no `.hover` and no handler, and the keyboard passes it by. Only when
//! it has the focus at that moment it keeps it, so that Tab goes on from there.
//!
//! **Focus shows only for the keyboard.** [`FocusExt::focus_ring`] draws the ring when the last input was a key. It takes no
//! space, so nothing moves. Buttons in bars also call [`FocusExt::keep_focus_on_click`]: after a click on Refresh the arrow
//! keys still belong to the list. Controls that take text or that a click should activate leave it out.
//!
//! **Focus handles belong to the view.** A `RenderOnce` control is rebuilt every frame and cannot keep one. A view with one
//! or two controls keeps a [`gpui::FocusHandle`] for each, made with `.tab_index(0).tab_stop(true)`. A bar, a strip or a
//! list is one Tab stop with the arrows moving inside it: use [`Roving`].
//!
//! **One handler, with a [`Press`].** `on_press` runs for a click, for Enter and Space, and when an accessibility tool
//! invokes the control. `Press` says which of these it was, because nothing that the keyboard opened is animated, and where
//! the control is, because a menu opens under it.
//!
//! **In the title bar, take the click away from Windows.** What lies over a drag area must call `.occlude()`, or Windows
//! moves the window instead of pressing the button. [`IconButton::occlude`] does it. Do not call it elsewhere: it also
//! hides the pointer and the wheel from everything behind the control.
//!
//! **A surface is painted once, by the window.** The bars and the navigation pane are [`Colors::surface_chrome`], the view
//! of a tab stands on [`Colors::surface_content`]; both are opaque. Do not paint them again. The fills of controls are
//! translucent and work on either. What floats is `solid_background_fill_color_quarternary`.
//!
//! **Nothing ticks.** An animation from [`motion`] ends by itself, and an idle window draws no frames. Do not call
//! `request_animation_frame` in a loop, and do not start a timer that only checks something.
//!
//! **State that outlives a frame needs an entity.** A text field has a cursor and a selection: that is a type with
//! [`gpui::Render`] and [`gpui::Focusable`], which emits events. It follows the same rules, except that it owns its focus
//! handle and its colours come from `cx.theme()` in its own `render`. [`TextField`] is the example. An open menu or dialog
//! is such an entity too, and `bex-workbench` puts it above everything else.
//!
//! **Keys are not bound in a control.** All of Bex's keys are in one table in `bex-workbench`, so that a tooltip can name
//! them and nothing is bound twice. A control that wants keys of its own has an action for them, as [`EditText`] is for
//! text fields, and the table binds it in the control's key context.
//!
//! **Then show it.** Add the control to [`gallery`] in each of its states, with [`ShowAs`] for hover, pressed and focused,
//! and look at it in the VM in both themes at 100% and 150%.
#![warn(missing_docs)]

mod colors;
mod control;
mod controls;
mod elevation;
pub mod gallery;
mod icons;
pub mod metrics;
pub mod motion;
mod roving;
mod theme;
mod typography;

pub use colors::{AccentRamp, Colors};
pub use control::{BoundsProbe, BoundsProbeExt, ControlExt, FocusExt, focus_ring_shadows};
pub use controls::{
    Badge, BadgeTone, Breadcrumb, BreadcrumbBar, BreadcrumbEvent, BreadcrumbMenu, Button,
    CaretStep, Checkbox, Choice, Column, ColumnHeader, ColumnHeaderEvent, ColumnWidth, DialogFrame,
    Divider, Dropdown, EditLines, EditText, FieldLook, IconButton, InfoBar, Label, LazyEntries,
    LineStep, Menu, MenuCommands, MenuEntry, MenuItem, MenuItemKind, MenuKey, MenuPlace, Meter,
    NameLine, Press, ProgressBar, ProgressRing, RadioGroup, ScrollPane, ScrollRows, Scrollbar,
    Sentence, Severity, Shorten, ShowAs, Splitter, Switch, TextArea, TextAreaEvent, TextDocument,
    TextField, TextFieldEvent, TextMenu, TextMenuPlace, TooltipExt, TooltipLayer, TooltipPlacement,
    name_from_left, name_lines, name_without_extension,
};
pub use elevation::{Elevation, ElevationExt};
pub use icons::{Icon, IconName, IconSource};
pub use roving::Roving;
pub use theme::{
    ActiveTheme, Density, Sizes, SystemLook, Theme, ThemeChoice, ThemeMode, ThemeScope,
};
pub use typography::{
    BODY, BODY_STRONG, Fonts, GROUP_LABEL, LIST, SUBTITLE, TERMINAL, TypeExt, TypeStyle,
    label_text_width, list_text_width, with_shortcut, wrapped_lines,
};
