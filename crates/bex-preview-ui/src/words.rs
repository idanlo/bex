//! What the pane and Quick Look say. The sentences are in `docs/design/ux-spec.md`, section 11.

use bex_core::{Entry, entry::Time};
use bex_platform::Format;
use bex_preview::{FileKind, model::CardReason};
use gpui::SharedString;

/// The extension in lower case, without the dot.
pub(crate) fn extension(entry: &Entry) -> Option<String> {
    let name = entry.name.display().to_string();
    let (stem, extension) = name.rsplit_once('.')?;
    (!stem.is_empty() && !extension.is_empty()).then(|| extension.to_lowercase())
}

/// The kind of an item, for the summary of several: "PDF", "PowerPoint presentation".
pub(crate) fn type_of(entry: &Entry) -> SharedString {
    if entry.kind.is_container() {
        return "Folder".into();
    }
    let Some(extension) = extension(entry) else {
        return "File".into();
    };
    use FileKind::*;
    match FileKind::from_extension(&extension) {
        Jpeg | Png | Gif | Bmp | Tiff | WebP | Heif | Avif | JpegXl | CameraRaw | Svg => {
            format!("{} picture", extension.to_uppercase()).into()
        }
        Pdf => "PDF document".into(),
        Pptx => "PowerPoint presentation".into(),
        Docx => "Word document".into(),
        Xlsx | OtherSheet => "Excel workbook".into(),
        Zip | SevenZ | Tar | CompressedTar | Rar => "Archive".into(),
        Text => "Text file".into(),
        Html => "Web page".into(),
        Video => "Video".into(),
        Audio => "Sound".into(),
        _ => format!("{} file", extension.to_uppercase()).into(),
    }
}

/// Why there is no preview.
pub(crate) fn reason(
    reason: &CardReason,
    entry: Option<&Entry>,
    format: &dyn Format,
) -> SharedString {
    match reason {
        CardReason::NoPreview => match entry.and_then(extension) {
            Some(extension) => format!("No preview for .{extension} files.").into(),
            None => "No preview for this file.".into(),
        },
        CardReason::NeedsPassword(false) => "This file is protected with a password.".into(),
        CardReason::NeedsPassword(true) => "The password isn't correct.".into(),
        CardReason::Damaged => "This file is damaged or not what its name says.".into(),
        CardReason::TooLarge(size) => format!(
            "This file is too large to preview ({}).",
            format.size(*size)
        )
        .into(),
        CardReason::NotOnThisDevice(_) => "This file is online only.".into(),
        CardReason::MissingCodec(codec) => {
            format!("Windows needs the {codec} to show this file.").into()
        }
        CardReason::TookTooLong => "This file took too long to open.".into(),
        CardReason::Blocked(by) => format!("{by} doesn't allow a preview of this file.").into(),
        CardReason::ReadFailed(why) => format!("This file can't be read. {why}").into(),
        CardReason::Empty => "This file is empty.".into(),
        _ => "No preview for this file.".into(),
    }
}

/// "3 items selected".
pub(crate) fn selected(count: usize) -> SharedString {
    format!("{count} items selected").into()
}

/// "2 files, 1 folder".
pub(crate) fn contents(files: u64, folders: u64, format: &dyn Format) -> SharedString {
    let count = |n: u64, one: &str, many: &str| {
        let name = if n == 1 { one } else { many };
        format!("{} {name}", format.number(n))
    };
    match (files, folders) {
        (0, 0) => "Empty".into(),
        (files, 0) => count(files, "file", "files").into(),
        (0, folders) => count(folders, "folder", "folders").into(),
        (files, folders) => format!(
            "{}, {}",
            count(files, "file", "files"),
            count(folders, "folder", "folders")
        )
        .into(),
    }
}

/// The size and the date below a preview. Folders have no size of their own.
pub(crate) fn size_and_date(
    entry: &Entry,
    format: &dyn Format,
) -> (Option<String>, Option<String>) {
    let known = |time: Time| time.is_known().then(|| format.date_time(time));
    (
        (!entry.kind.is_container()).then(|| format.size(entry.size)),
        known(entry.modified),
    )
}

/// Letters and digits that work in an automation id: "Date taken" is `date_taken`.
pub(crate) fn id_part(name: &str) -> String {
    name.to_lowercase().replace([' ', ':'], "_")
}
