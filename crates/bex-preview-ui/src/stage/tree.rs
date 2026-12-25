//! What is in an archive or a folder.

use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

use bex_preview::model::{TreeDoc, TreeNode};
use bex_ui::{
    ActiveTheme as _, ControlExt as _, Icon, IconName, Label, Scrollbar, Shorten, TypeExt as _,
    metrics,
};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use super::{Stage, card};
use crate::previews::Previews;

#[derive(Default)]
pub(super) struct TreeView {
    pub scroll: UniformListScrollHandle,
    /// Folders the person opened or closed. The others are as `starts_open` says.
    changed: HashSet<u32>,
    rows: Arc<[(u32, TreeNode)]>,
    /// What `rows` was made from: the list, what is in it, and how many folders were changed. `Weak` keeps no archive in
    /// memory, but another one can't get its address: the same file is another list once it has changed.
    made_for: Option<(Weak<dyn TreeDoc>, u64, usize)>,
}

/// An archive with one folder in it shows what is in that.
fn starts_open(depth: u32, siblings: usize) -> bool {
    depth == 0 && siblings == 1
}

fn flatten(doc: &dyn TreeDoc, changed: &HashSet<u32>) -> Vec<(u32, TreeNode)> {
    let mut rows = Vec::new();
    let mut open = vec![(0, doc.children(None), 0)];
    while let Some((depth, nodes, at)) = open.pop() {
        let Some(node) = nodes.get(at).cloned() else {
            continue;
        };
        let siblings = nodes.len();
        open.push((depth, nodes, at + 1));
        let is_open = node.folder && (starts_open(depth, siblings) != changed.contains(&node.id));
        if is_open && depth < 64 {
            open.push((depth + 1, doc.children(Some(node.id)), 0));
        }
        rows.push((depth, node));
    }
    rows
}

pub(super) fn render(
    stage: &mut Stage,
    doc: Arc<dyn TreeDoc>,
    _: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let summary = doc.summary();
    let (count, changed) = (summary.files + summary.folders, stage.tree.changed.len());
    let is_made = |(of, had, were): &(Weak<dyn TreeDoc>, u64, usize)| {
        std::ptr::addr_eq(of.as_ptr(), Arc::as_ptr(&doc)) && (*had, *were) == (count, changed)
    };
    if !stage.tree.made_for.as_ref().is_some_and(is_made) {
        stage.tree.made_for = Some((Arc::downgrade(&doc), count, changed));
        stage.tree.rows = flatten(doc.as_ref(), &stage.tree.changed).into();
    }
    let rows = stage.tree.rows.clone();
    let this = cx.entity().downgrade();
    let list = uniform_list(stage.id("tree"), rows.len(), move |range, window, cx| {
        let Some(this) = this.upgrade() else {
            return Vec::new();
        };
        this.update(cx, |stage, cx| {
            range
                .filter_map(|at| rows.get(at).map(|(depth, node)| (at, *depth, node.clone())))
                .map(|(at, depth, node)| row(stage, at, depth, node, window, cx))
                .collect()
        })
    })
    .track_scroll(&stage.tree.scroll)
    .size_full()
    .p(px(4.));
    div()
        .size_full()
        .child(list)
        .child(Scrollbar::for_list(stage.id("scroll"), &stage.tree.scroll))
        .into_any_element()
}

fn row(
    stage: &mut Stage,
    at: usize,
    depth: u32,
    node: TreeNode,
    window: &mut Window,
    cx: &mut Context<Stage>,
) -> AnyElement {
    let theme = cx.theme();
    let siblings_open = stage
        .tree
        .rows
        .get(at + 1)
        .is_some_and(|(below, _)| *below > depth);
    let size = (!node.folder && !node.size_unknown)
        .then(|| Previews::environment(cx).services.format.size(node.size));
    let entry = match node.folder {
        true => bex_core::Entry::folder(node.name.as_ref()),
        false => bex_core::Entry::file(node.name.as_ref(), node.size),
    };
    let icon = card::icon(stage, Some(&entry), metrics::ICON_SIZE, window, cx);
    let id = node.id;
    let can_open = node.folder && node.children > 0;
    let name = match &size {
        Some(size) => format!("{}, {size}", node.name),
        None => node.name.to_string(),
    };
    div()
        .h(theme.sizes.row_height)
        .w_full()
        .pl(px(4.) + metrics::NAVPANE_INDENT * depth as f32)
        .pr(px(16.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .type_list(&theme.fonts)
        .text_color(theme.colors.text_fill_color_primary)
        .child(div().flex_none().w(px(12.)).when(can_open, |chevron| {
            let icon = if siblings_open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            chevron.child(
                Icon::new(icon)
                    .size(px(10.))
                    .color(theme.colors.text_fill_color_secondary),
            )
        }))
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Label::new(node.name.to_string()).shorten(Shorten::Middle)),
        )
        .children(size.map(|size| {
            div()
                .flex_none()
                .tabular_digits()
                .text_color(theme.colors.text_fill_color_secondary)
                .child(size)
        }))
        .control(stage.id(&format!("entry:{at}")), Role::ListItem, name)
        .when(can_open, |row| {
            row.hover(|style| style.bg(theme.colors.subtle_fill_color_secondary))
                .on_click(cx.listener(move |stage, _, _, cx| {
                    if !stage.tree.changed.remove(&id) {
                        stage.tree.changed.insert(id);
                    }
                    stage.tree.made_for = None;
                    cx.notify();
                }))
        })
        .into_any_element()
}
