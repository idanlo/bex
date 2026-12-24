//! The results and the method as pages that open with a double click: one file each, without a script and without
//! anything from outside. They are made from the same Markdown as `results.md`, so the two can't say different things.
//!
//! It knows what those two texts use and nothing more: headings, paragraphs, `>` lines, lists, tables, `**bold**` and
//! `` `code` ``. Everything else is shown as it is written.

use std::fmt::Write as _;

/// The method, which is published beside the numbers.
const METHOD: &str = include_str!("../../../docs/testing/benchmark.md");
/// Quiet colours, both themes, and black on white on paper.
const STYLE: &str = "\
:root{color-scheme:light dark;--ink:#1b1b1b;--dim:#5c5c5c;--line:#d5d5d5;--back:#fff;--stripe:#f5f5f5;--warn:#fff4ce;--edge:#b57f00}\
@media (prefers-color-scheme:dark){:root{--ink:#ececec;--dim:#a8a8a8;--line:#444;--back:#1f1f1f;--stripe:#292929;--warn:#433519;--edge:#e0a92e}}\
body{margin:0;background:var(--back);color:var(--ink);font:15px/1.5 \"Segoe UI\",system-ui,sans-serif}\
main{max-width:1080px;margin:0 auto;padding:32px 24px 64px}\
h1{font-size:28px;line-height:1.25;margin:0 0 12px}h2{font-size:20px;line-height:1.3;margin:40px 0 8px}h3{font-size:16px;margin:28px 0 6px}\
p,ul,ol{margin:8px 0;max-width:85ch}li{margin:4px 0}\
blockquote{margin:10px 0;padding:8px 14px;background:var(--warn);border-left:4px solid var(--edge);max-width:85ch}blockquote p{margin:0}\
table{border-collapse:collapse;margin:14px 0;font-size:14px;font-variant-numeric:tabular-nums}\
th,td{border-bottom:1px solid var(--line);padding:6px 12px 6px 6px;text-align:left;vertical-align:top;overflow-wrap:anywhere}\
th{color:var(--dim);font-weight:600}th.r,td.r{text-align:right;white-space:nowrap;overflow-wrap:normal}tbody tr:nth-child(even){background:var(--stripe)}\
td.r.long{white-space:normal;text-align:left}\
code{font-family:Consolas,monospace;font-size:.93em}\
@media print{:root{--ink:#000;--dim:#333;--line:#999;--back:#fff;--stripe:#fff;--warn:#fff;--edge:#000}main{max-width:none;padding:0}\
body{font-size:10pt}table{font-size:9pt}tr,blockquote{break-inside:avoid}h2,h3{break-after:avoid}}";

/// From here on the text is for whoever packs the kit, and not on the page.
const END: &str = "<!-- The published page ends here. -->";

/// The method as a page.
pub fn method() -> String {
    page(METHOD.split(END).next().unwrap_or(METHOD))
}

/// A whole page. The first heading is also its title.
pub fn page(markdown: &str) -> String {
    let title = markdown
        .lines()
        .find_map(|line| line.strip_prefix("# "))
        .unwrap_or("Bex benchmark");
    let mut out = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n",
        escape(title)
    );
    let lines: Vec<&str> = markdown.lines().collect();
    let mut at = 0;
    while at < lines.len() {
        at = block(&lines, at, &mut out);
    }
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

/// Writes what begins at this line, and says where the next one begins.
fn block(lines: &[&str], at: usize, out: &mut String) -> usize {
    let line = lines[at];
    if line.trim().is_empty() {
        return at + 1;
    }
    let level = line.len() - line.trim_start_matches('#').len();
    if (1..=6).contains(&level) && line[level..].starts_with(' ') {
        let _ = writeln!(out, "<h{level}>{}</h{level}>", inline(line[level..].trim()));
        return at + 1;
    }
    if line.starts_with('|') {
        let end = until(lines, at, |line| !line.starts_with('|'));
        table(&lines[at..end], out);
        return end;
    }
    if line.starts_with('>') {
        let end = until(lines, at, |line| !line.starts_with('>'));
        let text: Vec<&str> = lines[at..end]
            .iter()
            .map(|line| line.trim_start_matches('>').trim())
            .collect();
        let _ = writeln!(
            out,
            "<blockquote><p>{}</p></blockquote>",
            inline(&text.join(" "))
        );
        return end;
    }
    if let Some((list, _)) = item(line) {
        return self::list(lines, at, list, out);
    }
    let end = until(lines, at, |line| {
        line.trim().is_empty() || line.starts_with(['#', '|', '>']) || item(line).is_some()
    });
    let text: Vec<&str> = lines[at..end].iter().map(|line| line.trim()).collect();
    let _ = writeln!(out, "<p>{}</p>", inline(&text.join(" ")));
    end
}

/// The first line after `at` for which this is true, or the end.
fn until(lines: &[&str], at: usize, is_other: impl Fn(&str) -> bool) -> usize {
    let after = lines[at + 1..].iter().position(|line| is_other(line));
    after.map_or(lines.len(), |more| at + 1 + more)
}

/// The kind of list that this line belongs to, and its text.
fn item(line: &str) -> Option<(&'static str, &str)> {
    if let Some(text) = line.strip_prefix("- ") {
        return Some(("ul", text));
    }
    let (number, text) = line.split_once(". ")?;
    let is_number = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit());
    is_number.then_some(("ol", text))
}

/// Items with their further lines, which are indented.
fn list(lines: &[&str], mut at: usize, kind: &'static str, out: &mut String) -> usize {
    let _ = writeln!(out, "<{kind}>");
    while let Some((_, first)) = lines
        .get(at)
        .and_then(|line| item(line))
        .filter(|(this, _)| *this == kind)
    {
        let end = until(lines, at, |line| !line.starts_with(' '));
        let mut text = vec![first.trim()];
        text.extend(lines[at + 1..end].iter().map(|line| line.trim()));
        let _ = writeln!(out, "<li>{}</li>", inline(&text.join(" ")));
        at = end;
    }
    let _ = writeln!(out, "</{kind}>");
    at
}

fn table(lines: &[&str], out: &mut String) {
    let cells = |line: &str| -> Vec<String> {
        let line = line.trim();
        let inside = line.strip_prefix('|').unwrap_or(line);
        let inside = inside.strip_suffix('|').unwrap_or(inside);
        inside
            .split('|')
            .map(|cell| cell.trim().to_owned())
            .collect()
    };
    let is_right: Vec<bool> = lines.get(1).map_or(Vec::new(), |line| {
        cells(line).iter().map(|cell| cell.ends_with(':')).collect()
    });
    let row = |line: &str, tag: &str, out: &mut String| {
        out.push_str("<tr>");
        for (i, cell) in cells(line).iter().enumerate() {
            let class = match is_right.get(i) {
                // A reason in the place of a number is a sentence.
                Some(true) if cell.chars().count() > 40 => " class=\"r long\"",
                Some(true) => " class=\"r\"",
                _ => "",
            };
            let _ = write!(out, "<{tag}{class}>{}</{tag}>", inline(cell));
        }
        out.push_str("</tr>\n");
    };
    out.push_str("<table>\n");
    let head = lines[0];
    if cells(head).iter().any(|cell| !cell.is_empty()) {
        out.push_str("<thead>");
        row(head, "th", out);
        out.push_str("</thead>\n");
    }
    out.push_str("<tbody>\n");
    for line in lines.iter().skip(2) {
        row(line, "td", out);
    }
    out.push_str("</tbody>\n</table>\n");
}

/// `**bold**` and `` `code` `` in a text. A mark without its partner stays what it is.
fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    loop {
        let bold = rest.find("**").map(|at| (at, "**", "strong"));
        let code = rest.find('`').map(|at| (at, "`", "code"));
        let next = match (bold, code) {
            (Some(bold), Some(code)) => Some(if bold.0 < code.0 { bold } else { code }),
            (one, other) => one.or(other),
        };
        let found = next.and_then(|(at, mark, tag)| {
            let inside = &rest[at + mark.len()..];
            Some((at, mark, tag, &inside[..inside.find(mark)?]))
        });
        let Some((at, mark, tag, inside)) = found else {
            out.push_str(&escape(rest));
            return out;
        };
        out.push_str(&escape(&rest[..at]));
        let inner = if tag == "code" {
            escape(inside)
        } else {
            inline(inside)
        };
        let _ = write!(out, "<{tag}>{inner}</{tag}>");
        rest = &rest[at + 2 * mark.len() + inside.len()..];
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_results_use() {
        let page = page(
            "# Results & more\n\nMade by `BexBench <1>`. **Bold\n`code`**, 2 ** 3\n\n> **Careful.**\n\n\
             | A | B |\n| --- | ---: |\n| x | **5** ± 17 |\n\n- one\n  goes on\n- two\n\n1. first\n2. second\n",
        );
        for part in [
            "<title>Results &amp; more</title>",
            "<h1>Results &amp; more</h1>",
            "<p>Made by <code>BexBench &lt;1&gt;</code>. <strong>Bold <code>code</code></strong>, 2 ** 3</p>",
            "<blockquote><p><strong>Careful.</strong></p></blockquote>",
            "<th>A</th><th class=\"r\">B</th>",
            "<td>x</td><td class=\"r\"><strong>5</strong> ± 17</td>",
            "<ul>\n<li>one goes on</li>\n<li>two</li>\n</ul>",
            "<ol>\n<li>first</li>\n<li>second</li>\n</ol>",
        ] {
            assert!(page.contains(part), "{part}\n{page}");
        }
    }

    #[test]
    fn the_method_is_a_page_of_its_own() {
        let page = method();
        let body = &page[page.find("<main>").unwrap()..];
        for raw in ["**", "| ---", "\n#", "`", "&lt;!--", "<script", "http"] {
            assert!(!body.contains(raw), "{raw}");
        }
        // It is published: nobody who reads it has the source.
        for word in ["repository", "the project's test VMs", "tools/bench-kit"] {
            assert!(!body.contains(word), "{word}");
        }
    }
}
