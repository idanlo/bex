//! The little that Bex needs from the manifest of a packaged app: which files its entry in the "New" menu makes.
//!
//! Notepad and Paint are such apps since Windows 11, so without this the menu would offer neither a text document nor
//! a bitmap image.

/// `<uap:FileType uap4:ShellNewFileName="Assets\New.txt" uap4:ShellNewDisplayName="Text Document">.txt</uap:FileType>`
#[derive(Debug, PartialEq, Eq)]
pub struct NewFile {
    /// Without a dot, in lower case.
    pub extension: String,
    /// The template, below the folder of the app.
    pub template: String,
    /// The name in the menu, or `ms-resource:` and where to find it.
    pub display_name: Option<String>,
}

/// All of them. Windows has checked the file when the app was installed, so what looks odd here is only skipped.
pub fn new_files(manifest: &str) -> Vec<NewFile> {
    let mut files = Vec::new();
    for element in without_comments(manifest).split('<') {
        let Some((tag, text)) = element.split_once('>') else {
            continue;
        };
        let Some((name, attributes)) = tag.split_once(char::is_whitespace) else {
            continue;
        };
        if local(name) != "FileType" {
            continue;
        }
        let (Some(template), Some(extension)) = (
            attribute(attributes, "ShellNewFileName"),
            text.trim().strip_prefix('.'),
        ) else {
            continue;
        };
        files.push(NewFile {
            extension: extension.to_lowercase(),
            template,
            display_name: attribute(attributes, "ShellNewDisplayName"),
        });
    }
    files
}

fn without_comments(manifest: &str) -> String {
    let mut parts = manifest.split("<!--");
    let mut rest = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        rest.push_str(part.split_once("-->").map_or("", |(_, after)| after));
    }
    rest
}

/// A name without its namespace: every manifest may choose other letters for those.
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn attribute(mut attributes: &str, wanted: &str) -> Option<String> {
    while let Some((name, rest)) = attributes.split_once('=') {
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = rest[1..].split_once(quote)?;
        if local(name.trim()) == wanted {
            return Some(plain(value));
        }
        attributes = after;
    }
    None
}

fn plain(value: &str) -> String {
    [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&amp;", "&"), // last, or `&amp;lt;` would be read twice
    ]
    .iter()
    .fold(value.to_owned(), |text, (from, to)| text.replace(from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_files_a_packaged_app_can_make() {
        let manifest = r#"<uap:SupportedFileTypes>
            <uap:FileType>.log</uap:FileType>
            <!-- <uap:FileType uap4:ShellNewFileName="old.txt">.old</uap:FileType> -->
            <uap:FileType uap4:ShellNewFileName="Assets\NewTextDocument.txt" uap4:ShellNewDisplayName="ms-resource:Resources/ShellNewDisplayName_Txt">.TXT</uap:FileType>
            <u:FileType
                x:ShellNewFileName = 'Cats &amp; dogs.pet'
            > .pet </u:FileType>
          </uap:SupportedFileTypes>"#;
        assert_eq!(
            new_files(manifest),
            [
                NewFile {
                    extension: "txt".into(),
                    template: r"Assets\NewTextDocument.txt".into(),
                    display_name: Some("ms-resource:Resources/ShellNewDisplayName_Txt".into()),
                },
                NewFile {
                    extension: "pet".into(),
                    template: "Cats & dogs.pet".into(),
                    display_name: None,
                },
            ]
        );
    }

    #[test]
    fn damaged_manifests_give_nothing() {
        for damaged in [
            "",
            "<",
            "<FileType",
            "<FileType ShellNewFileName=>.a</FileType>",
            "<FileType ShellNewFileName=\"a>.a</FileType>",
            "<FileType ShellNewFileName=\"a\">txt</FileType>",
            "<!-- <FileType ShellNewFileName=\"a\">.a</FileType>",
            "<FileType é='ü' ShellNewFileName=é>.a</FileType>",
        ] {
            assert_eq!(new_files(damaged), [], "{damaged}");
        }
    }
}
