//! Messages and tooltips with file names in them.

use gpui::SharedString;

use super::name_from_left;

/// [`name_from_left`] for a text of several lines, because each line has its own direction.
pub(super) fn lines_from_left(text: SharedString) -> SharedString {
    if text.is_ascii() || !text.contains('\n') {
        return name_from_left(text);
    }
    let lines = text
        .split('\n')
        .map(|line| name_from_left(line.to_owned().into()));
    lines.collect::<Vec<_>>().join("\n").into()
}

#[cfg(test)]
mod tests {
    use unicode_bidi::{Direction, get_base_direction};

    use super::*;

    #[test]
    fn names_run_from_left_to_right() {
        for name in [
            "חוזה שכירות (סופי) v2",
            "דוח 2026.pdf",
            "תقرير.txt",
            "(סופי) דוח.docx",
            "Report 2026 דוח v2.txt",
            "2024",
            "",
        ] {
            let drawn = name_from_left(name.into());
            assert_ne!(get_base_direction(drawn.as_ref()), Direction::Rtl, "{name}");
            // What stands in front is all there is besides the name, so that a mark on some of its letters can move by it.
            assert!(drawn.ends_with(name), "{name}");
        }
        assert_eq!(name_from_left("report.pdf".into()), "report.pdf");
    }

    #[test]
    fn each_line_has_its_own_direction() {
        let drawn = lines_from_left("חוזה.txt\nabc.txt\nדוח.pdf".into());
        assert_eq!(drawn.lines().count(), 3);
        for line in drawn.lines() {
            assert_ne!(get_base_direction(line), Direction::Rtl, "{line}");
        }
        assert_eq!(lines_from_left("a\nb".into()), "a\nb");
    }
}
