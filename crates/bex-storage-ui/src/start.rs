//! Before a place is chosen: the drives, and how full each is.

use std::sync::Arc;

use bex_core::Location;
use bex_platform::{Drive, DriveKind, Format, VolumeInfo};
use bex_ui::{
    ActiveTheme as _, BoundsProbe, BoundsProbeExt as _, ControlExt as _, FocusExt as _, Icon,
    IconName, Label, Meter, Roving, TypeExt as _, metrics,
};
use bex_workbench::{
    actions::{MoveFirst, MoveLast, MoveLeft, MoveRight},
    context,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

use crate::drives::Drives;

/// The cards of drives look the same as on Home: design-language.md, section 8.
const CARD_WIDTH: Pixels = px(240.);
const CARD_GAP: Pixels = metrics::SPACE_XS;
const ICON: Pixels = px(40.);
/// A drive this full is shown in red.
const CRITICAL: f64 = 0.9;

/// A drive was chosen.
pub struct Chosen(pub Location);

pub struct Start {
    drives: Entity<Drives>,
    format: Arc<dyn Format>,
    /// Holds the keyboard until the drives are there.
    focus: FocusHandle,
    cards: Roving,
    probe: BoundsProbe,
}

impl EventEmitter<Chosen> for Start {}

impl Focusable for Start {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        let current = self.cards.current();
        current
            .and_then(|id| self.cards.handle(id))
            .unwrap_or_else(|| self.focus.clone())
    }
}

impl Start {
    pub fn new(drives: Entity<Drives>, format: Arc<dyn Format>, cx: &mut Context<Self>) -> Self {
        cx.observe(&drives, |_, _, cx| cx.notify()).detach();
        Self {
            drives,
            format,
            focus: cx.focus_handle(),
            cards: Roving::new(),
            probe: BoundsProbe::new(),
        }
    }

    /// Whether the keyboard is on this page.
    pub fn has_focus(&self, window: &Window) -> bool {
        self.focus.is_focused(window) || self.cards.contains_focus(window)
    }

    fn columns(&self) -> isize {
        let width = self.probe.bounds().size.width + CARD_GAP;
        ((width / (CARD_WIDTH + CARD_GAP)) as isize).max(1)
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.cards.step(delta, window, cx);
        cx.notify();
    }

    fn card(
        &self,
        drive: &Drive,
        volume: Option<&VolumeInfo>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let colors = theme.colors;
        let name: SharedString = drive.display_name(volume).into();
        let free: SharedString = match volume {
            Some(volume) => format!(
                "{} free of {}",
                self.format.size(volume.free),
                self.format.size(volume.total)
            )
            .into(),
            None => "".into(),
        };
        let used = volume
            .filter(|volume| volume.total > 0)
            .map(|volume| volume.total.saturating_sub(volume.free) as f64 / volume.total as f64);
        let id = id_of(drive);
        let spoken: SharedString = match volume {
            Some(_) => format!("{name}, {free}").into(),
            None => name.clone(),
        };
        let place = Location::Local(drive.root.clone());
        div()
            .control(format!("storage.drive:{id}"), Role::ListItem, spoken)
            .when_some(self.cards.handle(&id), |card, handle| {
                card.track_focus(&handle)
            })
            .flex()
            .items_center()
            .gap(metrics::SPACE_M)
            .w(CARD_WIDTH)
            .min_h(px(64.))
            .py(metrics::SPACE_S)
            .px(metrics::SPACE_M)
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .hover(|card| card.bg(colors.subtle_fill_color_secondary))
            .active(|card| card.bg(colors.subtle_fill_color_tertiary))
            .focus_ring(&theme)
            .keep_focus_on_click()
            .child(
                Icon::new(match drive.kind {
                    DriveKind::Network => IconName::MapDrive,
                    _ => IconName::Storage,
                })
                .size(ICON * 0.7)
                .color(colors.text_fill_color_secondary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_XS)
                    .type_list(&theme.fonts)
                    .child(
                        div()
                            .text_color(colors.text_fill_color_primary)
                            .child(Label::new(name)),
                    )
                    .when_some(used, |lines, used| {
                        lines.child(
                            Meter::new(used as f32)
                                .height(metrics::METER_HEIGHT_LARGE)
                                .critical(used >= CRITICAL),
                        )
                    })
                    .child(
                        div()
                            .text_color(colors.text_fill_color_secondary)
                            .child(free),
                    ),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Chosen(place.clone()))))
    }
}

/// `C`, or the root for a drive without a letter.
fn id_of(drive: &Drive) -> String {
    match drive.root.drive_letter() {
        Some(letter) => letter.into(),
        None => drive.root.to_string(),
    }
}

impl Render for Start {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let drives = self.drives.read(cx);
        let list = drives.list().map(<[Drive]>::to_vec);
        let volumes: Vec<_> = list
            .iter()
            .flatten()
            .map(|drive| drives.volume(&drive.root).cloned())
            .collect();
        let is_known = list.is_some();
        let list = list.unwrap_or_default();
        self.cards.set_items(list.iter().map(id_of), window, cx);
        if self.focus.is_focused(window) && !list.is_empty() {
            // The drives came after the keyboard did.
            let first = self.focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&first, cx));
        }
        let cards: Vec<_> = list
            .iter()
            .zip(&volumes)
            .map(|(drive, volume)| self.card(drive, volume.as_ref(), cx))
            .collect();
        div()
            .size_full()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_M)
            .child(
                div()
                    .control("storage.start", Role::Heading, "What takes up space?")
                    .type_subtitle(&theme.fonts)
                    .text_color(colors.text_fill_color_primary)
                    .child("What takes up space?"),
            )
            .child(
                div()
                    .type_list(&theme.fonts)
                    .text_color(colors.text_fill_color_secondary)
                    .child(
                        "Choose a drive. For one folder, choose \u{201C}Show in Storage\u{201D} in its menu.",
                    ),
            )
            .child(
                div()
                    .control("storage.drives", Role::List, "Drives")
                    // The first icon is under the first letter of the text.
                    .ml(-metrics::SPACE_M)
                    .probe_bounds(&self.probe)
                    .flex()
                    .flex_wrap()
                    .gap(CARD_GAP)
                    // Not the map's context: there, Enter and Space mean something else than "press this".
                    .key_context(context::TOOLBAR)
                    .on_action(cx.listener(|this, _: &MoveLeft, w, cx| this.step(-1, w, cx)))
                    .on_action(cx.listener(|this, _: &MoveRight, w, cx| this.step(1, w, cx)))
                    .on_action(cx.listener(|this, _: &MoveFirst, w, cx| {
                        this.step(isize::MIN / 2, w, cx);
                    }))
                    .on_action(cx.listener(|this, _: &MoveLast, w, cx| {
                        this.step(isize::MAX / 2, w, cx);
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.modifiers.modified() {
                            return;
                        }
                        let row = match &*event.keystroke.key {
                            "up" => -this.columns(),
                            "down" => this.columns(),
                            _ => return,
                        };
                        this.step(row, window, cx);
                        cx.stop_propagation();
                    }))
                    .children(cards),
            )
            .when(is_known && list.is_empty(), |page| {
                page.child(
                    div()
                        .type_body(&theme.fonts)
                        .text_color(colors.text_fill_color_primary)
                        .child("Windows shows no drives."),
                )
            })
    }
}
