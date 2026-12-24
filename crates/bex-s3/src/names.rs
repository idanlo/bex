//! Names of objects as names of files, and what kind of content a name promises.

/// A name for a file on disk, made from the last part of an object's key or from one of its folders.
///
/// Keys allow what Windows doesn't. This also stops `..` and `C:` in a key from leading out of the folder that
/// something is downloaded to. Different keys can get the same name, `a:b` and `a?b` for example.
pub fn local_name(segment: &str) -> String {
    let allowed = |c: char| c >= ' ' && !"<>:\"/\\|?*".contains(c);
    let mut name: String = segment
        .chars()
        .map(|c| if allowed(c) { c } else { '_' })
        .collect();
    if name.ends_with(['.', ' ']) {
        name.pop();
        name.push('_');
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_uppercase();
    let numbered = |device: &str| {
        let digit = stem.strip_prefix(device);
        digit.is_some_and(|d| {
            matches!(
                d,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    };
    let is_device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT");
    if name.is_empty() || is_device {
        name.insert(0, '_');
    }
    name
}

/// What browsers are told an uploaded object is. Matters for links and static websites, and can't be changed later
/// without copying the object.
pub(crate) fn content_type(key: &str) -> &'static str {
    let name = key.rsplit('/').next().unwrap_or(key);
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    match extension.to_ascii_lowercase().as_str() {
        "txt" | "log" | "ini" | "cfg" | "conf" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "js" | "mjs" => "text/javascript",
        "json" | "map" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "zst" => "application/zstd",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_windows() {
        for (from, to) in [
            ("ok.txt", "ok.txt"),
            ("דוח שנתי.pdf", "דוח שנתי.pdf"),
            ("..", "._"),
            (".", "_"),
            ("a:b?.txt", "a_b_.txt"),
            ("NUL.txt", "_NUL.txt"),
            ("nul .txt", "_nul .txt"),
            ("com1", "_com1"),
            ("COM¹", "_COM¹"),
            ("COM10", "COM10"),
            ("x.", "x_"),
            ("x. .", "x. _"),
            ("", "_"),
            (r"..\..\evil", ".._.._evil"),
            ("C:", "C_"),
            ("a\nb", "a_b"),
        ] {
            assert_eq!(local_name(from), to, "{from:?}");
        }
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type("a/b.PNG"), "image/png");
        assert_eq!(content_type("a.png/b"), "application/octet-stream");
        assert_eq!(content_type("x.tar.gz"), "application/gzip");
        assert_eq!(content_type(""), "application/octet-stream");
    }
}
