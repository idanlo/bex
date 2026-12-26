//! What the pane and Quick Look say. The sentences are in `docs/design/ux-spec.md`, section 11.

use bex_core::{Entry, entry::Time};
use bex_platform::Format;
use bex_preview::{
    FileKind,
    model::{CardReason, Cut, LeftOut, TreeSummary, Unreadable},
};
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

/// Text that is written to be read, which is broken at the edge. Code and logs are not.
pub(crate) fn is_prose(entry: &Entry) -> bool {
    const PROSE: [&str; 8] = ["txt", "text", "md", "markdown", "nfo", "eml", "srt", "vtt"];
    extension(entry).is_none_or(|own| PROSE.iter().any(|prose| own.eq_ignore_ascii_case(prose)))
}

/// What is said about a file whose content gave nothing to show, such as a sound without a cover.
pub(crate) fn no_preview(entry: &Entry) -> SharedString {
    match extension(entry) {
        Some(extension) => format!("No preview for .{extension} files.").into(),
        None => "No preview for this file.".into(),
    }
}

/// What is said about a Word, Excel or PowerPoint file while "Preview Office files" is off.
pub(crate) const OFFICE_IS_OFF: &str = "Office previews are turned off in Settings.";

/// What is said below a table that has more rows than are shown.
pub(crate) fn first_rows(rows: u64, format: &dyn Format) -> SharedString {
    format!("First {} rows", format.number(rows)).into()
}

/// What is said below a text that goes on.
pub(crate) fn cut_text(cut: Cut, lines: u64, format: &dyn Format) -> SharedString {
    match cut {
        Cut::AfterLine if lines == 1 => "First 1 line".into(),
        Cut::AfterLine => format!("First {} lines", format.number(lines)).into(),
        Cut::InLine => "Only the first part is shown.".into(),
        Cut::Unreadable => "This file can't be read to the end.".into(),
    }
}

/// The number of lines, among the facts. `None` if there is nothing to say: of a single line only a part is there.
pub(crate) fn lines(count: u64, cut: Option<Cut>, format: &dyn Format) -> Option<String> {
    match cut {
        None => Some(format.number(count)),
        Some(Cut::AfterLine) => Some(format!("First {}", format.number(count))),
        // The last one may be a part of a line.
        Some(_) if count > 1 => Some(format!("More than {}", format.number(count - 1))),
        Some(_) => None,
    }
}

/// The same while they are only counted in a part of the file: about how many there are, in two digits.
pub(crate) fn about_lines(count: u64, format: &dyn Format) -> String {
    let unit = 10_u64.pow(count.max(1).ilog10().saturating_sub(1));
    let round = count.saturating_add(unit / 2) / unit * unit;
    format!("About {}", format.number(round))
}

/// What is said below the cells of a sheet that has more on it than cells.
pub(crate) fn left_out(what: LeftOut) -> Option<&'static str> {
    match (what.charts, what.pictures) {
        (true, true) => Some("Charts and pictures are not shown."),
        (true, false) => Some("Charts are not shown."),
        (false, true) => Some("Pictures are not shown."),
        (false, false) => None,
    }
}

/// What is said below the source of a web page where Windows has no browser control to show the page itself. Windows 11
/// comes with one; Windows 10 has it from Edge, Office or an update.
pub(crate) const NO_BROWSER: &str = "The source of the page. Showing the page needs Microsoft Edge WebView2, which this PC doesn't have.";

/// The same where it has one that does not start, or is older than what Bex needs of it.
pub(crate) const BROWSER_FAILS: &str =
    "The source of the page. Microsoft Edge WebView2 didn't start or is too old to show the page.";

/// Why there is no preview.
pub(crate) fn reason(
    reason: &CardReason,
    entry: Option<&Entry>,
    format: &dyn Format,
) -> SharedString {
    match reason {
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
        // The engine has names for its limits, which say nothing to anybody else.
        CardReason::Blocked(rule) => match rule.as_ref() {
            "limit" => "This file is too large or complex to preview.".into(),
            _ => "This file can't be previewed.".into(),
        },
        CardReason::ReadFailed(why) => unreadable(*why, entry),
        CardReason::Empty => "This file is empty.".into(),
        _ => entry.map_or("No preview for this file.".into(), no_preview),
    }
}

/// Why a file can't be read.
fn unreadable(why: Unreadable, entry: Option<&Entry>) -> SharedString {
    match (why, entry) {
        (Unreadable::Gone, Some(entry)) => {
            format!("“{}” was moved or deleted.", entry.name.display()).into()
        }
        (Unreadable::Gone, None) => "This file was moved or deleted.".into(),
        (Unreadable::NoPermission, _) => "You don't have permission to open this file.".into(),
        (Unreadable::InUse, _) => "This file is open in another program.".into(),
        (Unreadable::OutOfReach, _) => {
            "Can't reach this file. Check the network or VPN.".into()
        }
        (Unreadable::LockedArchive, _) => {
            "This file can't be read. Its archive is protected. Open the file to enter the password."
                .into()
        }
        (Unreadable::Archived, _) => {
            "This file is archived and has to be restored before it can be read.".into()
        }
        (Unreadable::Other, _) => "This file can't be read.".into(),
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

/// What is in an archive or a folder, and its size if that is known.
pub(crate) fn archive(all: &TreeSummary, format: &dyn Format) -> (String, Option<String>) {
    let contents = contents(all.files, all.folders, format);
    if all.cut {
        // The rest is not counted, and won't be.
        return (format!("More than {contents}"), None);
    }
    let more = if all.complete { "" } else { " so far" };
    // Without what is in the folders the size would be too small, and nobody could tell.
    let known = all.size > 0 && (!all.shallow || all.folders == 0);
    let size = known.then(|| format!("{}{more}", format.size(all.size)));
    (format!("{contents}{more}"), size)
}

/// The line above the list: "12 files, 3 folders, 1.2 GB".
pub(crate) fn total(all: &TreeSummary, format: &dyn Format) -> SharedString {
    let counted = TreeSummary {
        complete: true,
        ..all.clone()
    };
    let (mut line, size) = archive(&counted, format);
    if let Some(size) = size {
        line = format!("{line}, {size}");
    }
    if !all.complete && !all.cut {
        line += " so far";
    }
    if all.encrypted {
        line += ", protected with a password";
    }
    line.into()
}

/// Whether the preview of a file is the list of what is in it, by its name. A single compressed file shows its text.
pub(crate) fn is_archive(entry: &Entry) -> bool {
    let Some(extension) = extension(entry) else {
        return false;
    };
    match FileKind::from_extension(&extension) {
        FileKind::Zip | FileKind::SevenZ | FileKind::Rar | FileKind::Tar => true,
        FileKind::CompressedTar => {
            let name = entry.name.display().to_string().to_lowercase();
            extension.starts_with('t') || name.ends_with(&format!(".tar.{extension}"))
        }
        _ => false,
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

/// "A4 portrait", or the proportions of a slide. `size` is in points. `None` for sizes that have no name.
pub(crate) fn paper(size: (f32, f32)) -> Option<&'static str> {
    let (wide, high) = size;
    let is = |w: f32, h: f32| (wide - w).abs() < 4. && (high - h).abs() < 4.;
    let shape = wide / high.max(1.);
    Some(match () {
        () if is(595., 842.) => "A4 portrait",
        () if is(842., 595.) => "A4 landscape",
        () if is(842., 1191.) => "A3 portrait",
        () if is(1191., 842.) => "A3 landscape",
        () if is(420., 595.) => "A5 portrait",
        () if is(612., 792.) => "Letter portrait",
        () if is(792., 612.) => "Letter landscape",
        () if is(612., 1008.) => "Legal portrait",
        () if (shape - 16. / 9.).abs() < 0.01 => "16:9",
        () if (shape - 16. / 10.).abs() < 0.01 => "16:10",
        () if (shape - 4. / 3.).abs() < 0.01 => "4:3",
        () => return None,
    })
}

/// Letters and digits that work in an automation id: "Date taken" is `date_taken`.
pub(crate) fn id_part(name: &str) -> String {
    name.to_lowercase().replace([' ', ':'], "_")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bex_platform::{Format, Services};

    use super::*;

    fn format() -> Arc<dyn Format> {
        Services::new().format
    }

    #[test]
    fn no_reason_shows_a_word_of_the_engine() {
        let entry = Entry::file("a.pdf", 5);
        for (rule, says) in [
            ("limit", "This file is too large or complex to preview."),
            ("placeholder", "This file can't be previewed."),
            ("anything", "This file can't be previewed."),
        ] {
            let reason = reason(
                &CardReason::Blocked(rule.into()),
                Some(&entry),
                format().as_ref(),
            );
            assert_eq!(reason.as_ref(), says);
        }
    }

    #[test]
    fn a_file_that_is_gone_is_called_by_its_name() {
        let entry = Entry::file("long.csv", 5);
        let say = |why| {
            let why = CardReason::ReadFailed(why);
            reason(&why, Some(&entry), format().as_ref())
        };
        assert_eq!(
            say(Unreadable::Gone).as_ref(),
            "“long.csv” was moved or deleted."
        );
        assert_eq!(say(Unreadable::Other).as_ref(), "This file can't be read.");
    }

    #[test]
    fn a_part_of_a_text_is_never_called_the_whole() {
        let format = format();
        let say = |cut, count| {
            let below = cut_text(cut, count, format.as_ref());
            (below, lines(count, Some(cut), format.as_ref()))
        };
        let fact = |text: &str| Some(text.to_string());
        let first = say(Cut::AfterLine, 37_558);
        assert_eq!(first, ("First 37,558 lines".into(), fact("First 37,558")));
        let one = say(Cut::AfterLine, 1);
        assert_eq!(one, ("First 1 line".into(), fact("First 1")));
        let part = "Only the first part is shown.";
        assert_eq!(say(Cut::InLine, 2), (part.into(), fact("More than 1")));
        assert_eq!(say(Cut::InLine, 1), (part.into(), None));
        assert_eq!(
            say(Cut::Unreadable, 1990),
            (
                "This file can't be read to the end.".into(),
                fact("More than 1,989")
            )
        );
        assert_eq!(lines(3001, None, format.as_ref()), fact("3,001"));
        for (count, says) in [
            (25_890_412, "About 26,000,000"),
            (99_600, "About 100,000"),
            (7, "About 7"),
            (0, "About 0"),
        ] {
            assert_eq!(about_lines(count, format.as_ref()), says);
        }
    }

    #[test]
    fn a_long_archive_is_not_counted_for_ever() {
        let mut all = TreeSummary {
            files: 3,
            folders: 1,
            size: 2048,
            packed: None,
            ..TreeSummary::default()
        };
        let say = |all: &TreeSummary| archive(all, format().as_ref());
        assert!(say(&all).0.ends_with(" so far"));
        all.complete = true;
        assert_eq!(say(&all).0, "3 files, 1 folder");
        all.cut = true;
        assert_eq!(say(&all), ("More than 3 files, 1 folder".to_owned(), None));
    }

    #[test]
    fn the_line_above_a_list_says_all_of_it() {
        let format = format();
        let size = format.size(2048);
        let mut all = TreeSummary {
            files: 12,
            folders: 3,
            size: 2048,
            ..TreeSummary::default()
        };
        let say = |all: &TreeSummary| total(all, format.as_ref()).to_string();
        assert_eq!(say(&all), format!("12 files, 3 folders, {size} so far"));
        all.complete = true;
        assert_eq!(say(&all), format!("12 files, 3 folders, {size}"));
        all.encrypted = true;
        let protected = format!("12 files, 3 folders, {size}, protected with a password");
        assert_eq!(say(&all), protected);
        let empty = TreeSummary {
            complete: true,
            ..TreeSummary::default()
        };
        assert_eq!(say(&empty), "Empty");
    }

    #[test]
    fn a_compressed_text_is_no_archive() {
        let is = |name: &str| is_archive(&Entry::file(name, 1));
        assert!(["a.zip", "a.7z", "a.TAR", "a.tar.gz", "a.tgz"].map(is) == [true; 5]);
        assert!(["a.log.gz", "a.pdf", "zip"].map(is) == [false; 3]);
    }

    #[test]
    fn what_a_sheet_has_besides_its_cells_is_said() {
        let say = |charts, pictures| left_out(LeftOut { charts, pictures });
        assert_eq!(say(false, false), None);
        assert_eq!(say(true, false), Some("Charts are not shown."));
        assert_eq!(say(false, true), Some("Pictures are not shown."));
        assert_eq!(say(true, true), Some("Charts and pictures are not shown."));
    }

    #[test]
    fn a_size_without_the_folders_is_not_given() {
        let say = |files, folders, size| {
            let all = TreeSummary {
                files,
                folders,
                size,
                complete: true,
                shallow: true,
                ..TreeSummary::default()
            };
            archive(&all, format().as_ref())
        };
        assert_eq!(say(0, 1, 0), ("1 folder".to_owned(), None));
        assert_eq!(say(2, 1, 2048), ("2 files, 1 folder".to_owned(), None));
        // With no folder in it, this is all.
        assert!(say(2, 0, 2048).1.is_some());
    }
}
