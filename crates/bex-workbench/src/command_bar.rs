//! The bar of commands for the current tab.

use bex_ui::{
    ActiveTheme as _, ControlExt as _, Divider, Fonts, IconButton, IconName, IconSource, Press,
    Roving, TypeExt as _, list_text_width, metrics,
};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Render, Role, SharedString, Styled as _, Subscription,
    WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    Availability, BarItem, BarMenu, Command, CommandBarLayout, CommandScope, MenuBuilder,
    MenuEntry, MenuItem, MenuItemKind, MenuOptions, Placement, ShellLayout, TabEvent,
    actions::{MoveFirst, MoveLast, MoveLeft, MoveRight},
    context,
    overlay::OpenMenu,
    show_menu,
    workbench::{Workbench, WorkbenchEvent},
};

const GAP: Pixels = px(2.);
const DIVIDER_LENGTH: Pixels = px(20.);
/// The half of a [`BarItem::Split`] that opens its menu.
const SPLIT_WIDTH: Pixels = px(20.);
const MORE: &str = "commands.more";

/// The view.
pub(crate) struct CommandBar {
    workbench: WeakEntity<Workbench>,
    /// Around the bar: the keyboard is "in the command bar" when it is in here.
    pub(crate) focus_handle: FocusHandle,
    roving: Roving,
    menu: OpenMenu,
    _subscriptions: [Subscription; 2],
}

/// A button or a divider, ready to be drawn.
enum Part {
    Command {
        command: Command,
        /// What it is called now.
        title: SharedString,
        availability: Availability,
        toggled: Option<bool>,
        name: bool,
        /// Its variants, behind a chevron.
        menu: Option<MenuBuilder>,
    },
    Menu {
        menu: BarMenu,
        name: bool,
    },
    Divider,
}

impl Part {
    /// `None` for a command that nobody registered.
    fn new(item: &BarItem, names: bool, scope: &CommandScope, cx: &App) -> Option<Self> {
        let command = |id: &str, show_name: bool, menu: Option<MenuBuilder>| {
            let Some(command) = Command::find(id, cx) else {
                log::warn!("the command bar names {id:?}, which nobody registered");
                return None;
            };
            Some(Self::Command {
                title: command.name_now(scope, cx),
                availability: command.availability(scope, cx),
                toggled: command.is_toggled(scope, cx),
                name: show_name && names,
                command,
                menu,
            })
        };
        Some(match item {
            BarItem::Command { id, show_name } => return command(id, *show_name, None),
            BarItem::Split {
                id,
                show_name,
                menu,
            } => return command(id, *show_name, Some(menu.clone())),
            BarItem::Menu(menu) => Self::Menu {
                menu: menu.clone(),
                name: names,
            },
            BarItem::Divider => Self::Divider,
        })
    }

    /// The width `IconButton` will have. It has to be known before the layout to decide what fits.
    fn width(&self, fonts: &Fonts, window: &Window) -> Pixels {
        let padding = metrics::SPACE_S * 2.;
        let text = |name: &SharedString| metrics::SPACE_S + list_text_width(name, fonts, window);
        match self {
            Self::Command {
                command,
                title,
                name,
                menu,
                ..
            } => {
                let button = if *name {
                    padding
                        + metrics::ICON_SIZE
                        + text(command.short_name.as_ref().unwrap_or(title))
                } else {
                    metrics::ICON_BUTTON_SIZE
                };
                match menu {
                    Some(_) => button + SPLIT_WIDTH,
                    None => button,
                }
            }
            Self::Menu { menu, name } => {
                let chevron = metrics::SPACE_S - px(2.) + metrics::CHEVRON_SIZE;
                let text = if *name {
                    text(&menu.name)
                } else {
                    Pixels::ZERO
                };
                padding + metrics::ICON_SIZE + text + chevron
            }
            Self::Divider => metrics::STROKE_WIDTH + metrics::SPACE_XS * 2.,
        }
    }

    /// The automation ids of its buttons, as far as the keyboard can get there.
    fn stops(&self) -> impl Iterator<Item = SharedString> {
        let stops = match self {
            Self::Command {
                command,
                availability,
                menu,
                ..
            } => [
                availability
                    .is_enabled()
                    .then(|| command.automation_id.clone()),
                menu.as_ref().map(|_| split_id(command)),
            ],
            Self::Menu { menu, .. } => [menu.enabled.then(|| menu.automation_id.clone()), None],
            Self::Divider => [None, None],
        };
        stops.into_iter().flatten()
    }

    /// What it becomes when it moves into "See more".
    fn into_entry(self, scope: &CommandScope, cx: &App) -> Option<MenuEntry> {
        Some(match self {
            Self::Command { command, menu, .. } => {
                let item = MenuItem::command(command.id, scope, cx)?;
                let Some(menu) = menu else {
                    return Some(item.into());
                };
                // The command and its variants, under the name of the command.
                let mut entries = vec![item.clone().into(), MenuEntry::Separator];
                entries.extend(menu(scope, cx));
                let variants = MenuItem::new(format!("{}.menu", item.id()), item.name().clone())
                    .kind(MenuItemKind::Submenu(entries));
                match command.icon {
                    Some(icon) => variants.icon(icon).into(),
                    None => variants.into(),
                }
            }
            Self::Menu { menu, .. } => {
                let id = menu.automation_id.rsplit('.').next().unwrap_or_default();
                MenuItem::new(id.to_owned(), menu.name.clone())
                    .icon(menu.icon.clone())
                    .disabled(!menu.enabled)
                    .kind(MenuItemKind::Submenu((menu.entries)(scope, cx)))
                    .into()
            }
            Self::Divider => MenuEntry::Separator,
        })
    }
}

/// The automation id of the chevron beside a command.
fn split_id(command: &Command) -> SharedString {
    format!("{}.menu", command.automation_id).into()
}

/// How many of the parts fit. Zero or more parts at the end go into "See more".
fn fitting(widths: &[Pixels], available: Pixels, more_button: Pixels, has_more: bool) -> usize {
    let mut used = Pixels::ZERO;
    let mut fits = 0;
    let total: Pixels = widths.iter().map(|width| *width + GAP).sum();
    let available = if has_more || total > available {
        available - more_button
    } else {
        available
    };
    for width in widths {
        used += *width + GAP;
        if used > available {
            break;
        }
        fits += 1;
    }
    fits
}

impl CommandBar {
    pub(crate) fn new(
        workbench: &Entity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workbench: workbench.downgrade(),
            focus_handle: cx.focus_handle(),
            roving: Roving::new(),
            menu: OpenMenu::new(|bar: &mut Self| &mut bar.menu, window, cx),
            _subscriptions: [
                cx.subscribe(workbench, |_, _, event, cx| match event {
                    WorkbenchEvent::ActiveTabChanged
                    | WorkbenchEvent::ActiveTabUpdated(
                        TabEvent::Commands | TabEvent::Location | TabEvent::Selection,
                    ) => cx.notify(),
                    _ => {}
                }),
                cx.observe_global::<ShellLayout>(|_, cx| cx.notify()),
            ],
        }
    }

    /// Puts the keyboard on the button it was on last.
    pub(crate) fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.roving.focus(window, cx);
        cx.notify();
    }

    fn scope(&self, window: &Window, cx: &App) -> CommandScope {
        self.workbench
            .upgrade()
            .map(|workbench| workbench.read(cx).command_scope(window, cx))
            .unwrap_or_default()
    }

    fn open_menu(
        &mut self,
        id: SharedString,
        name: SharedString,
        entries: &MenuBuilder,
        press: &Press,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = self.scope(window, cx);
        let menu = show_menu(
            entries(&scope, cx),
            MenuOptions {
                name,
                placement: Placement::Below(press.bounds),
                by_keyboard: press.by_keyboard(),
            },
            window,
            cx,
        );
        self.menu.set(id, menu);
        cx.notify();
    }

    fn render_part(&self, part: &Part, cx: &mut Context<Self>) -> AnyElement {
        match part {
            Part::Command {
                command,
                title,
                availability,
                toggled,
                name,
                menu,
            } => {
                let id = command.automation_id.clone();
                let action = command.action.clone();
                let button = IconButton::new(
                    id.clone(),
                    command.icon.unwrap_or(IconName::More),
                    title.clone(),
                )
                .show_name(*name)
                .short_name(command.short_name.clone())
                .disabled(!availability.is_enabled())
                .disabled_reason(availability.reason())
                .shortcut(command.shortcut())
                .when_some(*toggled, |button, on| button.toggled(on))
                .when_some(self.roving.handle(&id), |button, handle| {
                    button.track_focus(&handle)
                })
                .on_press(move |_, window, cx| Workbench::run(&*action, window, cx));
                let Some(entries) = menu.clone() else {
                    return button.into_any_element();
                };
                let id = split_id(command);
                let title = SharedString::from(format!("{title} options"));
                let chevron = self
                    .menu_button(&id, IconName::ChevronDown, &title)
                    .size(SPLIT_WIDTH, metrics::ICON_BUTTON_SIZE)
                    .expanded(self.menu.is(&id))
                    .on_press(cx.listener(move |bar, press: &Press, window, cx| {
                        bar.open_menu(id.clone(), title.clone(), &entries, press, window, cx);
                    }));
                div()
                    .flex()
                    .flex_none()
                    .child(button)
                    .child(chevron)
                    .into_any_element()
            }
            Part::Menu { menu, name } => {
                let (id, title) = (menu.automation_id.clone(), menu.name.clone());
                let entries = menu.entries.clone();
                self.menu_button(&id, menu.icon.clone(), &title)
                    .show_name(*name)
                    .menu(self.menu.is(&id))
                    .disabled(!menu.enabled)
                    .on_press(cx.listener(move |bar, press: &Press, window, cx| {
                        bar.open_menu(id.clone(), title.clone(), &entries, press, window, cx);
                    }))
                    .into_any_element()
            }
            Part::Divider => div()
                .flex_none()
                .mx(metrics::SPACE_XS)
                .child(Divider::vertical().length(DIVIDER_LENGTH))
                .into_any_element(),
        }
    }

    fn menu_button(
        &self,
        id: &SharedString,
        icon: impl Into<IconSource>,
        name: &SharedString,
    ) -> IconButton {
        IconButton::new(id.clone(), icon, name.clone())
            .when_some(self.roving.handle(id), |button, handle| {
                button.track_focus(&handle)
            })
    }
}

impl Render for CommandBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let shell = ShellLayout::get(cx);
        let names = shell.fit(window).command_names;
        let scope = self.scope(window, cx);
        let layout = scope
            .tab
            .as_ref()
            .map_or_else(CommandBarLayout::default, |tab| tab.command_bar(cx));

        let make = |items: &[BarItem]| -> Vec<Part> {
            items
                .iter()
                .filter_map(|item| Part::new(item, names, &scope, cx))
                .collect()
        };
        let mut parts = make(&layout.items);
        let end = make(&layout.end);

        let widths: Vec<_> = parts
            .iter()
            .map(|part| part.width(&theme.fonts, window))
            .collect();
        let end_width: Pixels = end
            .iter()
            .map(|part| part.width(&theme.fonts, window) + GAP)
            .sum();
        let available =
            window.viewport_size().width - shell.side_width() - metrics::SPACE_S * 2. - end_width;
        let more_width = metrics::ICON_BUTTON_SIZE + GAP;
        let shown = fitting(&widths, available, more_width, layout.more.is_some());
        let moved = parts.split_off(shown);
        // A divider with nothing after it divides nothing.
        while matches!(parts.last(), Some(Part::Divider)) {
            parts.pop();
        }
        let has_more = layout.more.is_some() || !moved.is_empty();

        let stops: Vec<SharedString> = parts
            .iter()
            .flat_map(Part::stops)
            .chain(has_more.then(|| MORE.into()))
            .chain(end.iter().flat_map(Part::stops))
            .collect();
        self.roving.set_items(stops, window, cx);

        // Built again when the menu opens, because commands can change until then.
        let moved_items: Vec<BarItem> = layout.items[layout.items.len() - moved.len()..].to_vec();
        let more: MenuBuilder = std::rc::Rc::new(move |scope, cx| {
            let mut entries: Vec<MenuEntry> = moved_items
                .iter()
                .filter_map(|item| Part::new(item, true, scope, cx)?.into_entry(scope, cx))
                .skip_while(|entry| matches!(entry, MenuEntry::Separator))
                .collect();
            if let Some(more) = &layout.more {
                if !entries.is_empty() {
                    entries.push(MenuEntry::Separator);
                }
                entries.extend(more(scope, cx));
            }
            entries
        });

        let shown: Vec<_> = parts
            .iter()
            .map(|part| self.render_part(part, cx))
            .collect();
        let end: Vec<_> = end.iter().map(|part| self.render_part(part, cx)).collect();

        div()
            .control("commands", Role::Toolbar, "Commands")
            .key_context(context::TOOLBAR)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_action(cx.listener(|bar, _: &MoveLeft, window, cx| {
                bar.roving.step(-1, window, cx);
            }))
            .on_action(cx.listener(|bar, _: &MoveRight, window, cx| {
                bar.roving.step(1, window, cx);
            }))
            .on_action(cx.listener(|bar, _: &MoveFirst, window, cx| {
                bar.roving.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|bar, _: &MoveLast, window, cx| {
                bar.roving.step(isize::MAX, window, cx);
            }))
            .size_full()
            .flex()
            .items_center()
            .px(metrics::SPACE_S)
            .pb(metrics::SPACE_XS)
            .gap(GAP)
            .type_list(&theme.fonts)
            .children(shown)
            .when(has_more, |bar| {
                bar.child(
                    self.menu_button(&MORE.into(), IconName::More, &"See more".into())
                        .expanded(self.menu.is(MORE))
                        .on_press(cx.listener(move |bar, press: &Press, window, cx| {
                            bar.open_menu(MORE.into(), "See more".into(), &more, press, window, cx);
                        })),
                )
            })
            .child(div().flex_1())
            .children(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_move_into_the_menu_from_the_right() {
        let widths = [px(90.), px(9.), px(32.), px(32.), px(9.), px(80.)];
        // 252 of parts and 12 of gaps.
        assert_eq!(fitting(&widths, px(264.), px(34.), false), 6);
        assert_eq!(fitting(&widths, px(263.), px(34.), false), 5);
        assert_eq!(
            fitting(&widths, px(264.), px(34.), true),
            5,
            "the button is there anyway"
        );
        assert_eq!(fitting(&widths, px(150.), px(34.), false), 2);
        assert_eq!(fitting(&[], px(100.), px(34.), true), 0);
    }
}
