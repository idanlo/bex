//! Text fields that work, with every key they have in Bex.

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, KeyBinding, ParentElement as _,
    Styled as _, Window, div, px,
};

use super::{Gallery, row};
use crate::{CaretStep, EditText, FieldLook, TextField};

/// The gallery opens without a workbench, whose table binds these for everybody else.
pub(super) fn bind_keys(cx: &mut App) {
    let key =
        |keys: &'static str, action: EditText| KeyBinding::new(keys, action, Some("TextField"));
    let mut bindings = Vec::new();
    for (name, step) in [
        ("left", CaretStep::Left),
        ("right", CaretStep::Right),
        ("ctrl-left", CaretStep::WordLeft),
        ("ctrl-right", CaretStep::WordRight),
        ("home", CaretStep::Start),
        ("end", CaretStep::End),
    ] {
        bindings.push(key(name, EditText::Move(step)));
    }
    bindings.extend([
        key("shift-left", EditText::Select(CaretStep::Left)),
        key("shift-right", EditText::Select(CaretStep::Right)),
        key("ctrl-shift-left", EditText::Select(CaretStep::WordLeft)),
        key("ctrl-shift-right", EditText::Select(CaretStep::WordRight)),
        key("shift-home", EditText::Select(CaretStep::Start)),
        key("shift-end", EditText::Select(CaretStep::End)),
        key("backspace", EditText::Erase(CaretStep::Left)),
        key("delete", EditText::Erase(CaretStep::Right)),
        key("ctrl-backspace", EditText::Erase(CaretStep::WordLeft)),
        key("ctrl-delete", EditText::Erase(CaretStep::WordRight)),
        key("ctrl-a", EditText::SelectAll),
        key("ctrl-x", EditText::Cut),
        key("ctrl-c", EditText::Copy),
        key("ctrl-v", EditText::Paste),
        key("ctrl-z", EditText::Undo),
        key("ctrl-y", EditText::Redo),
    ]);
    cx.bind_keys(bindings);
}

/// A field for a form, a name being changed, a search, a password, and a name in two directions.
pub(super) fn fields(window: &mut Window, cx: &mut Context<Gallery>) -> Vec<Entity<TextField>> {
    let mut field = |id: &str, name: &'static str, build: fn(TextField) -> TextField| {
        let id = format!("gallery.live.{id}");
        cx.new(|cx| build(TextField::new(id, name, window, cx)))
    };
    let form = field("field", "Name", |field| {
        field
            .placeholder("Type here")
            .with_text("Quarterly report.docx")
    });
    let search = field("search", "Search Downloads", |field| {
        field
            .look(FieldLook::Bar)
            .search("Clear search")
            .placeholder("Search Downloads")
    });
    let password = field("password", "Secret key", |field| {
        field.password().placeholder("Secret key")
    });
    let renames = [
        ("rename", "My report-final_v2 (3).tar"),
        ("rename.hebrew", "דוח שנתי 2026.docx"),
        ("rename.mixed", "abc שלום def.txt"),
    ]
    .map(|(id, text)| {
        let field = field(id, "Name", |field| {
            field.look(FieldLook::Rename).refusing(
                r#"\/:*?"<>|"#,
                r#"A file name can't contain any of these characters: \ / : * ? " < > |"#,
            )
        });
        (field, text)
    });
    let mut all = vec![form, search, password];
    for (rename, text) in renames {
        rename.update(cx, |rename, cx| {
            rename.set_text(text, cx);
            rename.select_name(cx);
        });
        all.push(rename);
    }
    all
}

pub(super) fn show(fields: &[Entity<TextField>]) -> impl IntoElement {
    row().children(
        fields
            .iter()
            .map(|field| div().flex().w(px(200.)).child(field.clone())),
    )
}
