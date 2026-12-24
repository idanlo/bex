//! Tooltips of the list: what a name was before it was shortened, and how many bytes a size is.
//!
//! The rows know nothing of them. The list looks where the pointer rests, and makes the text only when it is shown, so
//! that scrolling costs nothing extra.

use std::time::Duration;

use bex_core::dir::Slot;
use bex_ui::{TooltipLayer, TooltipPlacement};
use gpui::{Bounds, Context, Entity, MouseMoveEvent, Pixels, SharedString, Task, Window};

use crate::{shared::Shared, tab::FilesTab};

/// The pointer rests this long first (ux-spec.md, section 10). Longer than on a button: in a list it is always on
/// something.
const REST: Duration = Duration::from_secs(1);

/// The part of a row that says more when the pointer rests on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// The icon and the name.
    Name,
    Size,
}

/// What the pointer is on, and the tooltip about it.
pub(crate) struct Tip {
    slot: Slot,
    part: Part,
    /// Where the tooltip is, once it shows.
    layer: Option<Entity<TooltipLayer>>,
    _rests: Task<()>,
}

impl FilesTab {
    /// The pointer moved over the list.
    pub(crate) fn pointer_over(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button.is_some() {
            self.hide_tip(cx);
            return self.pressed_over(event, window, cx);
        }
        let free = self.renaming.is_none();
        let on = free
            .then(|| self.part_at(event.position, window, cx))
            .flatten()
            .and_then(|(row, part, _)| Some((self.ready()?.snapshot.slot(row)?, part)));
        let now = self.tip.as_ref().map(|tip| (tip.slot, tip.part));
        if on == now {
            return;
        }
        self.hide_tip(cx);
        let Some((slot, part)) = on else {
            return;
        };
        let at = event.position;
        let rests = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REST).await;
            this.update_in(cx, |tab, window, cx| {
                // The list may have moved below the pointer.
                let Some((row, _, bounds)) = tab
                    .part_at(at, window, cx)
                    .filter(|(_, now, _)| *now == part)
                else {
                    return;
                };
                let Some(text) = tab.tip_text(row, slot, part, bounds, window, cx) else {
                    return;
                };
                let layer = TooltipLayer::of(window, cx);
                layer.update(cx, |layer, cx| {
                    layer.show_text("files.tip", text, bounds, TooltipPlacement::Below, cx);
                });
                if let Some(tip) = &mut tab.tip {
                    tip.layer = Some(layer);
                }
            })
            .ok();
        });
        self.tip = Some(Tip {
            slot,
            part,
            layer: None,
            _rests: rests,
        });
    }

    /// Takes the tooltip away, or the one that was about to come.
    pub(crate) fn hide_tip(&mut self, cx: &mut Context<Self>) {
        if let Some(layer) = self.tip.take().and_then(|tip| tip.layer) {
            layer.update(cx, |layer, cx| _ = layer.dismiss(cx));
        }
    }

    pub(crate) fn tip_text(
        &self,
        row: usize,
        slot: Slot,
        part: Part,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<SharedString> {
        let item = self
            .ready()?
            .snapshot
            .row(row)
            .filter(|item| item.slot == slot)?;
        let format = &Shared::of(cx).services.platform.format;
        if part == Part::Size {
            return Some(match item.size? {
                1 => "1 byte".into(),
                bytes => format!("{} bytes", format.number(bytes)).into(),
            });
        }
        let mut lines = Vec::new();
        if self.name_width(row, window, cx)? > bounds.size.width {
            lines.push(item.name.display().into_owned());
        }
        lines.push(format!("Type: {}", item.file_type.name));
        if let Some(size) = item.size.filter(|_| !item.kind.is_container()) {
            lines.push(format!("Size: {}", format.size(size)));
        }
        if item.modified.is_known() {
            lines.push(format!("Modified: {}", format.date_time(item.modified)));
        }
        Some(lines.join("\n").into())
    }
}
