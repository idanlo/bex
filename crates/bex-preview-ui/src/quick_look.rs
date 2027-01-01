//! Quick Look: a large preview over the list, while the list keeps the keyboard. Up and Down go on through the files, and
//! Space closes it again.

use bex_ui::{
    ActiveTheme as _, ControlExt as _, Divider, IconButton, IconName, Label, Shorten,
    TooltipPlacement, TypeExt as _, metrics,
};
use bex_workbench::{
    OverlayId, OverlayOptions, OverlayStack, Placement, Workbench,
    actions::{ListMove, ListStep, MoveInList},
    context, show_overlay,
};
use gpui::{
    App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render, Role,
    SharedString, Size, Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
    size,
};

use crate::{
    actions, pane,
    previews::{Place, Previews, Subject},
    stage::{Kind, PADDING, Stage, item_icon, text_form},
    words,
};

const HEADER: Pixels = px(44.);
const FOOTER: Pixels = px(28.);
const LARGEST: Size<Pixels> = size(px(1000.), px(640.));

/// Opens Quick Look for what is selected. Does nothing when nothing is, or when it is open.
pub fn open_quick_look(window: &mut Window, cx: &mut App) {
    if is_quick_look_open(window, cx) {
        return;
    }
    let (Some(workbench), Some(previews)) =
        (Workbench::of(window, cx), Previews::of_window(window, cx))
    else {
        return;
    };
    let Some(tab) = workbench
        .read(cx)
        .active_tab()
        .map(|tab| (tab.entity_id(), tab.selection(cx).is_empty()))
    else {
        return;
    };
    let (tab, false) = tab else { return };
    let view = cx.new(|cx| QuickLook::new(previews.clone(), window, cx));
    let options = OverlayOptions::panel(Placement::Center)
        .without_focus()
        .for_tab(tab);
    let id = show_overlay(view, options, window, cx);
    previews.update(cx, |previews, _| previews.panel = Some(id));
}

/// Closes Quick Look. Does nothing when it is not open.
pub fn close_quick_look(window: &mut Window, cx: &mut App) {
    if let Some(id) = panel(window, cx) {
        OverlayStack::of(window, cx).update(cx, |stack, cx| stack.close(id, window, cx));
    }
}

/// Opens Quick Look, or closes it: what Space does.
pub fn toggle_quick_look(window: &mut Window, cx: &mut App) {
    match is_quick_look_open(window, cx) {
        true => close_quick_look(window, cx),
        false => open_quick_look(window, cx),
    }
}

/// Whether Quick Look is open in this window.
pub fn is_quick_look_open(window: &mut Window, cx: &mut App) -> bool {
    panel(window, cx).is_some()
}

fn panel(window: &mut Window, cx: &mut App) -> Option<OverlayId> {
    let id = Previews::of_window(window, cx)?.read(cx).panel?;
    OverlayStack::of(window, cx)
        .read(cx)
        .is_open(id)
        .then_some(id)
}

struct QuickLook {
    previews: Entity<Previews>,
    stage: Entity<Stage>,
    /// Only to have a place among the keys. The list keeps the keyboard.
    focus: FocusHandle,
    full_screen: bool,
    _follow: [Subscription; 4],
}

impl EventEmitter<DismissEvent> for QuickLook {}

impl Focusable for QuickLook {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl QuickLook {
    fn new(previews: Entity<Previews>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stage = cx.new(|cx| Stage::new(Place::QuickLook, previews.clone(), cx));
        let this = Self {
            previews: previews.clone(),
            stage: stage.clone(),
            focus: cx.focus_handle(),
            full_screen: false,
            _follow: [
                cx.observe(&previews, |_, _, cx| cx.notify()),
                cx.observe(&stage, |_, _, cx| cx.notify()),
                cx.on_release(|this, cx| {
                    this.previews.update(cx, |previews, cx| {
                        previews.panel = None;
                        previews.set_visible(Place::QuickLook, false, cx);
                    });
                }),
                // The list opens the file. This only gets out of the way of the program that comes up.
                cx.observe_keystrokes(|_, event, window, cx| {
                    let key = &event.keystroke;
                    let elsewhere = OverlayStack::has_keyboard(window, cx)
                        || window
                            .context_stack()
                            .iter()
                            .any(|context| context.contains("TextField"));
                    if key.key == "enter" && !key.modifiers.modified() && !elsewhere {
                        cx.emit(DismissEvent);
                    }
                }),
            ],
        };
        this.set_box(window, cx);
        previews.update(cx, |previews, cx| {
            previews.set_visible(Place::QuickLook, true, cx)
        });
        this
    }

    fn size(&self, window: &Window) -> Size<Pixels> {
        let window = window.viewport_size();
        if self.full_screen {
            // The buttons of the window stay where they are, and stay usable.
            return size(window.width, window.height - metrics::TITLEBAR_HEIGHT);
        }
        size(
            (window.width - px(80.)).min(LARGEST.width),
            (window.height - px(160.)).min(LARGEST.height),
        )
    }

    /// Says how large a picture may be.
    fn set_box(&self, window: &Window, cx: &mut Context<Self>) {
        let size = self.size(window);
        let scale = window.scale_factor();
        let device = |side: Pixels| (side.as_f32().max(16.) * scale).floor().min(16_000.) as u16;
        let space = (
            device(size.width - PADDING * 2. - px(2.)),
            device(size.height - HEADER - FOOTER - PADDING * 2. - px(2.)),
        );
        // The content is drawn after this, so it needs nobody to tell it.
        self.previews.update(cx, |previews, _| {
            _ = previews.set_box(Place::QuickLook, space)
        });
    }

    /// Left and Right, and the buttons: to the next of several items, or a page, or a row of the list.
    fn step(&mut self, by: isize, button: bool, window: &mut Window, cx: &mut Context<Self>) {
        let among_items = self
            .previews
            .update(cx, |previews, cx| previews.step_item(by, cx));
        if among_items {
            return;
        }
        if !button {
            self.stage.update(cx, |stage, cx| stage.turn_page(by, cx));
            return;
        }
        let to = if by < 0 { ListStep::Up } else { ListStep::Down };
        let step = MoveInList {
            to,
            how: ListMove::Select,
        };
        window.defer(cx, move |window, cx| Workbench::run(&step, window, cx));
    }

    fn toggle_full_screen(&mut self, cx: &mut Context<Self>) {
        self.full_screen = !self.full_screen;
        cx.notify();
    }

    fn on_stage<A>(
        change: impl Fn(&mut Stage, &mut Context<Stage>) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        cx.listener(move |this: &mut Self, _: &A, _, cx| {
            this.stage.update(cx, |stage, cx| change(stage, cx));
        })
    }

    fn header(
        &self,
        name: SharedString,
        place: Option<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let entry = self.previews.read(cx).item().map(|item| item.entry.clone());
        let icon = item_icon(
            &self.previews,
            entry.as_ref(),
            metrics::ICON_SIZE,
            window,
            cx,
        );
        let full = self.full_screen;
        let kind = self.previews.read(cx).kind();
        let previews = self.previews.clone();
        let step = |by: isize| {
            cx.listener(move |this: &mut Self, _: &(), window, cx| this.step(by, true, window, cx))
        };
        let (back, forth) = (step(-1), step(1));
        let toggle = cx.listener(|this: &mut Self, _: &(), _, cx| this.toggle_full_screen(cx));
        let close = cx.listener(|_: &mut Self, _: &(), _, cx| cx.emit(DismissEvent));
        div()
            .flex_none()
            .h(HEADER)
            .pl(px(14.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon)
            .child(
                div()
                    .min_w_0()
                    .type_body_strong(&theme.fonts)
                    .text_color(theme.colors.text_fill_color_primary)
                    .child(Label::new(name.clone()).shorten(Shorten::Middle))
                    .control("quicklook.name", Role::Label, name),
            )
            // Beside the name, where the eye is while going through them.
            .children(place.map(|place| {
                div()
                    .flex_none()
                    .type_list(&theme.fonts)
                    .tabular_digits()
                    .text_color(theme.colors.text_fill_color_secondary)
                    .child(place.clone())
                    .control("quicklook.position", Role::Label, place)
            }))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(
                        header_button("quicklook.previous", IconName::ChevronLeft, "Previous item")
                            .on_press(move |_, window, cx| back(&(), window, cx)),
                    )
                    .child(
                        header_button("quicklook.next", IconName::ChevronRight, "Next item")
                            .on_press(move |_, window, cx| forth(&(), window, cx)),
                    )
                    .child(div().px(px(4.)).child(Divider::vertical().length(px(20.))))
                    .children(text_form::pencil(
                        "quicklook.edit",
                        Place::QuickLook,
                        &self.previews,
                        cx,
                    ))
                    // The pencil leaves its place empty: the next button would come under the pointer and show its tooltip,
                    // and the first Esc would be for that.
                    .when(self.previews.read(cx).text_form().is_some(), |buttons| {
                        buttons.child(div().flex_none().size(metrics::ICON_BUTTON_SIZE))
                    })
                    .child(
                        header_button("quicklook.open", IconName::OpenNew, "Open")
                            .shortcut(Some("Enter"))
                            .on_press(move |_, window, cx| {
                                pane::open(&previews, window, cx);
                                close_quick_look(window, cx);
                            }),
                    )
                    .child(
                        header_button(
                            "quicklook.fullscreen",
                            if full {
                                IconName::ExitFullScreen
                            } else {
                                IconName::FullScreen
                            },
                            if full {
                                "Exit full screen"
                            } else {
                                "Full screen"
                            },
                        )
                        .shortcut(Some("F11"))
                        .on_press(move |_, window, cx| toggle(&(), window, cx)),
                    )
                    .child(
                        header_button("quicklook.close", IconName::Close, "Close")
                            .shortcut(Some(if kind == Kind::Sound { "Esc" } else { "Space" }))
                            .on_press(move |_, window, cx| close(&(), window, cx)),
                    ),
            )
    }
}

/// A button of the header. What it says is above it: below could be the browser control, which nothing of ours can cover.
fn header_button(id: &'static str, icon: IconName, name: &'static str) -> IconButton {
    IconButton::new(id, icon, name).tooltip_placement(TooltipPlacement::Above)
}

impl Render for QuickLook {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.set_box(window, cx);
        let theme = cx.theme();
        let colors = &theme.colors;
        let format = Previews::environment(cx).services.format.clone();
        let previews = self.previews.read(cx);
        let (name, file_size, date) = match previews.item() {
            Some(item) => {
                let (size, date) = words::size_and_date(&item.entry, format.as_ref());
                (
                    SharedString::from(item.entry.name.display().to_string()),
                    size,
                    date,
                )
            }
            None => (SharedString::default(), None, None),
        };
        let several = match previews.subject() {
            Subject::Several(several) => Some((several.at, several.items.len())),
            _ => None,
        };
        // The one thing that says most about the content.
        let facts = previews.facts(format.as_ref());
        let fact = facts.iter().find_map(|(name, value)| match name.as_ref() {
            "Dimensions" | "Contents" => Some(value.to_string()),
            "Lines" | "Rows" | "Sheets" => {
                let many = name.to_lowercase();
                let one = many.trim_end_matches('s');
                Some(format!(
                    "{value} {}",
                    if value.as_ref() == "1" || value.ends_with(" 1") {
                        one
                    } else {
                        &many
                    }
                ))
            }
            _ => None,
        });
        let kind = previews.kind();
        let stage = self.stage.read(cx);
        // The stage learns that there is a page when it is drawn, which is after this, and the browser says later how long it
        // is. Until then PageDown must not take the list to another file.
        let scrolls = kind == Kind::Web || stage.can_scroll(cx);
        let copies = stage.has_selection();
        let typing = stage.is_typing(window, cx);
        let place = stage
            .page()
            .filter(|_| kind == Kind::Pages)
            .map(|(page, count)| {
                let name = if stage.shows_slides() {
                    "Slide"
                } else {
                    "Page"
                };
                format!("{name} {} of {count}", page + 1)
            });
        let paged = place.is_some();
        let position = several.map(|(at, count)| format!("Item {} of {count}", at + 1).into());
        let framed = kind.is_framed();
        // What comes with the content is at the left, and what is known at once at the right: nothing moves when the rest
        // arrives.
        let part = |id: &'static str, text: Option<String>| {
            text.map(|text| {
                div()
                    .flex_none()
                    .child(text.clone())
                    .control(id, Role::Label, text)
            })
        };
        let content = [
            part("quicklook.page", place),
            part("quicklook.fact", fact.filter(|_| !paged)),
        ];
        let file = [
            part("quicklook.size", file_size),
            part("quicklook.date", date),
        ];
        let size = self.size(window);
        let label = format!("Quick Look, {name}");
        let header = self.header(name, position, window, cx).into_any_element();
        div()
            // A password may have a space in it, which would close the panel.
            .key_context(if typing {
                "QuickLookField"
            } else {
                context::QUICK_LOOK
            })
            .track_focus(&self.focus)
            .w(size.width)
            .h(size.height)
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(colors.solid_background_fill_color_quarternary)
            .when(self.full_screen, |panel| panel.mt(metrics::TITLEBAR_HEIGHT))
            .when(!self.full_screen, |panel| {
                panel
                    .rounded(metrics::OVERLAY_CORNER_RADIUS)
                    .border_1()
                    .border_color(colors.surface_stroke_color_default)
            })
            // The list keeps the keyboard, also after a click in here.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_action(
                cx.listener(|this, _: &actions::ToggleFullScreen, _, cx| {
                    this.toggle_full_screen(cx)
                }),
            )
            .on_action(cx.listener(|this, _: &actions::PlayOrClose, _, cx| {
                let plays = this
                    .previews
                    .update(cx, |previews, cx| previews.toggle_sound(cx));
                if !plays {
                    cx.emit(DismissEvent);
                }
            }))
            .on_action(cx.listener(|_, _: &actions::ToggleQuickLook, _, cx| cx.emit(DismissEvent)))
            .on_action(Self::on_stage::<actions::ZoomIn>(
                |stage, cx| stage.zoom(1., cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::ZoomOut>(
                |stage, cx| stage.zoom(-1., cx),
                cx,
            ))
            .on_action(Self::on_stage::<actions::ZoomToFit>(
                |stage, cx| stage.zoom_to_fit(cx),
                cx,
            ))
            // What Quick Look has no use for goes to the list.
            .when(several.is_some() || paged, |panel| {
                panel
                    .on_action(cx.listener(|this, _: &actions::Previous, window, cx| {
                        this.step(-1, false, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &actions::Next, window, cx| {
                        this.step(1, false, window, cx)
                    }))
            })
            .when(scrolls || kind.is_document(), |panel| {
                panel
                    .on_action(Self::on_stage::<actions::PageUp>(
                        |stage, cx| stage.turn_page(-1, cx),
                        cx,
                    ))
                    .on_action(Self::on_stage::<actions::PageDown>(
                        |stage, cx| stage.turn_page(1, cx),
                        cx,
                    ))
                    .on_action(Self::on_stage::<actions::First>(
                        |stage, cx| stage.go_to_end(false, cx),
                        cx,
                    ))
                    .on_action(Self::on_stage::<actions::Last>(
                        |stage, cx| stage.go_to_end(true, cx),
                        cx,
                    ))
            })
            .when(copies, |panel| {
                panel.on_action(Self::on_stage::<actions::CopyText>(
                    |stage, cx| stage.copy(cx),
                    cx,
                ))
            })
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .bg(colors.solid_background_fill_color_base)
                    .when(kind == Kind::Picture, |stage| stage.p(PADDING))
                    .when(
                        !framed && kind != Kind::Nothing && kind != Kind::Sound,
                        |stage| {
                            stage
                                .border_t_1()
                                .border_b_1()
                                .border_color(colors.divider_stroke_color_default)
                        },
                    )
                    .child(self.stage.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .h(FOOTER)
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .type_list(&theme.fonts)
                    .tabular_digits()
                    .text_color(colors.text_fill_color_secondary)
                    .children(content.into_iter().flatten())
                    .child(div().flex_1())
                    .children(file.into_iter().flatten()),
            )
            .control("quicklook", Role::Dialog, label)
    }
}
