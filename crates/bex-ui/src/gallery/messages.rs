//! Dialogs, messages and what shows that work is going on.

use gpui::{IntoElement, ParentElement as _, Styled as _, div, px};

use super::{STATES, prefix, row};
use crate::{
    Badge, BadgeTone, Button, DialogFrame, InfoBar, ProgressBar, ProgressRing, RadioGroup,
    Severity, ShowAs, ThemeMode, metrics,
};

pub(super) fn radios(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    let group = |on: bool| {
        STATES
            .iter()
            .filter(|(_, _, disabled)| !disabled)
            .map(move |(state, show_as, _)| {
                let id = format!("{prefix}.radio.{on}.{state}");
                RadioGroup::new(format!("{id}.group"), *state, on.then_some(0))
                    .option_as(id, *state, *show_as)
            })
    };
    let disabled = |on: bool| {
        let id = format!("{prefix}.radio.{on}.disabled");
        RadioGroup::new(format!("{id}.group"), "disabled", on.then_some(0))
            .option(id, "disabled")
            .disabled(true)
    };
    div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_M)
        .child(
            row()
                .gap(metrics::SPACE_L)
                .children(group(false))
                .child(disabled(false)),
        )
        .child(
            row()
                .gap(metrics::SPACE_L)
                .children(group(true))
                .child(disabled(true)),
        )
}

pub(super) fn progress(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    let ring = |name: &str, fraction: f32| {
        ProgressRing::new(format!("{prefix}.ring.{name}"), "Example", fraction)
    };
    row()
        .gap(metrics::SPACE_XL)
        .child(div().w(px(160.)).child(ProgressBar::new(
            format!("{prefix}.progress"),
            "Example",
            0.42,
        )))
        .child(ring("quarter", 0.25))
        .child(ring("most", 0.8))
        .child(ring("all", 1.))
        .child(ring("small", 0.6).size(px(16.)))
        .child(Badge::new("3"))
        .child(Badge::count(1_111))
        .child(Badge::count(12).tone(BadgeTone::Neutral))
        .child(Badge::new("2 failed").tone(BadgeTone::Critical))
}

pub(super) fn bars(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    let bar = |name: &str, severity: Severity, text: &'static str| {
        InfoBar::new(format!("{prefix}.info.{name}"), severity, text)
    };
    div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_S)
        .child(
            bar(
                "info",
                Severity::Info,
                "Bex closed unexpectedly. Your tabs are back.",
            )
            .action(Button::new(format!("{prefix}.info.copy"), "Copy details"))
            .on_close("Close", |_, _, _| {}),
        )
        .child(bar("success", Severity::Success, "Moved 12 items."))
        .child(
            bar(
                "caution",
                Severity::Caution,
                "The network or VPN may be off. Files on this share show what was there an hour ago, and changes \
                 wait until it is back.",
            )
            .title("Can't reach \\\\files01")
            .on_close("Close", |_, _, _| {}),
        )
        .child(bar(
            "critical",
            Severity::Critical,
            "Windows can't read this folder. The drive may be damaged.",
        ))
}

pub(super) fn dialogs(mode: ThemeMode) -> impl IntoElement {
    let prefix = prefix(mode);
    let id = |name: &str| format!("{prefix}.dialog.{name}");
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(metrics::SPACE_L)
        .child(
            DialogFrame::new(id("delete"), "Delete these 3 items permanently?")
                .message("You can't undo this.")
                .button(Button::new(id("delete.primary"), "Delete permanently").accent(true))
                .button(Button::new(id("delete.cancel"), "Cancel").show_as(ShowAs::Focused)),
        )
        .child(
            DialogFrame::new(id("one"), "Windows can't open this file")
                .message("The program it opens with isn't installed any more.")
                .button(Button::new(id("one.primary"), "Close").accent(true)),
        )
        .child(
            // Names too long for buttons of the same width.
            DialogFrame::new(id("three"), "2 operations are still running.")
                .button(Button::new(id("three.primary"), "Finish, then close").accent(true))
                .button(Button::new(id("three.secondary"), "Cancel them and close"))
                .button(Button::new(id("three.cancel"), "Keep Bex open")),
        )
}
