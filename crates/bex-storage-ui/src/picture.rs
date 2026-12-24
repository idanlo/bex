//! What the map, the list and the header all show: one board, what is selected on it, and what the pointer is on.

use std::sync::Arc;

use bex_scan::{Category, NodeId};
use gpui::{AppContext as _, Context};

use crate::board::Board;

/// Something a person can point at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A file or folder.
    Item(NodeId),
    /// The small items of a folder, together.
    Rest(NodeId),
}

impl Target {
    pub fn item(self) -> Option<NodeId> {
        match self {
            Self::Item(node) => Some(node),
            Self::Rest(_) => None,
        }
    }
}

/// Shared by the views of one tab. The tab changes it, the views observe it.
#[derive(Default)]
pub struct Picture {
    board: Option<Arc<Board>>,
    /// Everything else is faded.
    only: Option<Category>,
    pub selected: Option<Target>,
    pub hovered: Option<Target>,
    /// Grows when the board or the category changed, which is when tiles look different.
    version: usize,
}

impl Picture {
    pub fn board(&self) -> Option<&Arc<Board>> {
        self.board.as_ref()
    }

    pub fn only(&self) -> Option<Category> {
        self.only
    }

    pub fn version(&self) -> usize {
        self.version
    }

    /// Whether a category is to be seen at full strength.
    pub fn is_lit(&self, category: Category) -> bool {
        self.only.is_none_or(|only| only == category)
    }

    pub fn set_board(&mut self, board: Option<Arc<Board>>, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.board, board);
        // The tile under the pointer is found again when it moves.
        self.hovered = None;
        if let (Some(only), Some(board)) = (self.only, &self.board)
            && board.categories.iter().all(|(there, ..)| *there != only)
        {
            self.only = None;
        }
        self.version += 1;
        // The last one to hold a tree gives back tens of megabytes. That takes time the main thread doesn't have.
        cx.background_spawn(async move { drop(old) }).detach();
        cx.notify();
    }

    /// Shows one category, or all when it is the one that is shown.
    pub fn toggle_category(&mut self, category: Category, cx: &mut Context<Self>) {
        self.only = (self.only != Some(category)).then_some(category);
        self.version += 1;
        cx.notify();
    }

    pub fn show_all_categories(&mut self, cx: &mut Context<Self>) {
        if self.only.take().is_some() {
            self.version += 1;
            cx.notify();
        }
    }

    pub fn select(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        if self.selected != target {
            self.selected = target;
            cx.notify();
        }
    }

    pub fn hover(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        if self.hovered != target {
            self.hovered = target;
            cx.notify();
        }
    }
}
