//! Which encoding a text is in.

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

/// The encoding of a text that starts with `head`, and the length of the mark that says so.
///
/// The mark decides. Then UTF-8, which nothing else looks like, then UTF-16 without a mark, then what the letters
/// make likely: that finds Hebrew in windows-1255.
pub fn detect(head: &[u8]) -> (&'static Encoding, usize) {
    if let Some((encoding, mark)) = Encoding::for_bom(head) {
        return (encoding, mark);
    }
    let zeros = |odd: usize| {
        let bytes = head.iter().take(4096).skip(odd).step_by(2);
        bytes.filter(|byte| **byte == 0).count() * 3 > head.len().min(4096) / 2
    };
    match (zeros(0), zeros(1)) {
        (false, true) => return (UTF_16LE, 0),
        (true, false) => return (UTF_16BE, 0),
        _ => {}
    }
    let valid = match std::str::from_utf8(head) {
        Ok(_) => true,
        // The last character may be cut in two.
        Err(error) => error.error_len().is_none() && error.valid_up_to() + 4 > head.len(),
    };
    if valid {
        return (UTF_8, 0);
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(head, true);
    (detector.guess(None, Utf8Detection::Deny), 0)
}

#[cfg(test)]
mod tests {
    use encoding_rs::{SHIFT_JIS, WINDOWS_1252, WINDOWS_1255};

    use super::*;

    #[test]
    fn encodings() {
        let hebrew = "רשימת ציוד למשרד, שולחן, כיסא, מנורה, מחשב נייד";
        assert_eq!(detect(hebrew.as_bytes()), (UTF_8, 0));
        assert_eq!(detect(&hebrew.as_bytes()[..5]), (UTF_8, 0), "cut in two");
        assert_eq!(detect(b"\xEF\xBB\xBFa,b"), (UTF_8, 3));
        assert_eq!(detect(b"\xFF\xFEa\0"), (UTF_16LE, 2));
        assert_eq!(detect(b"a\0,\0b\0\n\0"), (UTF_16LE, 0));
        assert_eq!(detect(b"\0a\0,\0b\0\n"), (UTF_16BE, 0));
        assert_eq!(detect(&WINDOWS_1255.encode(hebrew).0), (WINDOWS_1255, 0));
        let german = WINDOWS_1252.encode("Größe, Länge, Übermaß, Straße").0;
        assert_eq!(detect(&german), (WINDOWS_1252, 0));
        let japanese = SHIFT_JIS.encode("東京都の人口,大阪の人口,カタカナ").0;
        assert_eq!(detect(&japanese), (SHIFT_JIS, 0));
        assert_eq!(detect(b""), (UTF_8, 0));
    }
}
