//! JSON that was written for machines, with line breaks and indents put in.

/// Larger files are shown as they are.
pub const LARGEST: u64 = 2 << 20;

/// Whether a person can't read it as it is: nearly everything is on one line.
pub fn is_dense(head: &[u8]) -> bool {
    let first = memchr::memchr_iter(b'\n', head).take(20).count();
    head.len() > 200 && first < 20 && head.len() / (first + 1) > 400
}

/// The same values, one to a line. `None` if the brackets don't match, or if it would become absurdly long.
///
/// Only spaces outside strings change. Numbers, escapes and the order of keys stay as they were written, which a parser
/// and printer would not guarantee.
pub fn spread(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 2);
    let mut open: Vec<u8> = Vec::new();
    let mut bytes = text.iter().copied().peekable();
    let line = |out: &mut Vec<u8>, depth: usize| {
        out.push(b'\n');
        out.extend(std::iter::repeat_n(b' ', depth.min(100) * 2));
    };
    let mut between = false; // two values at the top, as in a file of JSON lines
    while let Some(b) = bytes.next() {
        if out.len() > text.len() * 4 + (32 << 20) {
            return None;
        }
        if b.is_ascii_whitespace() {
            between |= b == b'\n' && open.is_empty() && !out.is_empty();
            continue;
        }
        if std::mem::take(&mut between) {
            line(&mut out, 0);
        }
        match b {
            b'"' => {
                out.push(b);
                loop {
                    let b = bytes.next()?;
                    out.push(b);
                    match b {
                        b'\\' => out.push(bytes.next()?),
                        b'"' => break,
                        _ => {}
                    }
                }
            }
            b'{' | b'[' => {
                out.push(b);
                let close = if b == b'{' { b'}' } else { b']' };
                while bytes.next_if(u8::is_ascii_whitespace).is_some() {}
                if bytes.next_if_eq(&close).is_some() {
                    out.push(close);
                } else {
                    open.push(close);
                    if open.len() > 1000 {
                        return None;
                    }
                    line(&mut out, open.len());
                }
            }
            b'}' | b']' => {
                if open.pop() != Some(b) {
                    return None;
                }
                line(&mut out, open.len());
                out.push(b);
            }
            b',' => {
                out.push(b);
                line(&mut out, open.len());
            }
            b':' => out.extend(b": "),
            _ => out.push(b),
        }
    }
    open.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spread(text: &str) -> Option<String> {
        super::spread(text.as_bytes()).map(|t| String::from_utf8(t).unwrap())
    }

    #[test]
    fn spreads() {
        assert_eq!(
            spread(r#"{"a":[1, 2.50],"b":{},"c":"x:{\",","d":[ ]}"#).unwrap(),
            "{\n  \"a\": [\n    1,\n    2.50\n  ],\n  \"b\": {},\n  \"c\": \"x:{\\\",\",\n  \"d\": []\n}"
        );
        assert_eq!(
            spread("{\"a\":1}\n{\"a\":2}\n").unwrap(),
            "{\n  \"a\": 1\n}\n{\n  \"a\": 2\n}"
        );
        for broken in ["{", "}", "[}", "\"abc", "{\"a\":\"\\"] {
            assert_eq!(spread(broken), None, "{broken}");
        }
        assert_eq!(super::spread("[".repeat(100_000).as_bytes()), None);
    }

    #[test]
    fn only_what_is_unreadable() {
        let dense = format!("[{}]", "{\"key\":\"value\"},".repeat(100));
        assert!(is_dense(dense.as_bytes()));
        assert!(!is_dense(b"{\"a\":1}"));
        assert!(!is_dense("{\n  \"a\": 1,\n".repeat(100).as_bytes()));
    }
}
