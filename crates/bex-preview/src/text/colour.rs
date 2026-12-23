//! Colours for code: which stretches of a line are keywords, strings, comments and so on.
//!
//! The grammars are Sublime Text's, as `bat` ships them, run by `syntect`. That takes about 2 ms for a kilobyte of
//! dense code, so it always comes after the plain text.

use std::{collections::HashMap, ops::Range, sync::Arc};

use parking_lot::Mutex;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};

use super::powershell::{self, Inside};
use crate::{api::FileKind, model::Tone};

static GRAMMARS: Mutex<Option<Arc<SyntaxSet>>> = Mutex::new(None);

/// The grammars, shared by all files. Loaded in 1 to 2 ms.
///
/// They stay until [`forget`]: each compiles its patterns when it is first used, which takes up to 300 ms for the
/// larger ones, and nobody should wait for that at every file.
fn grammars() -> Arc<SyntaxSet> {
    let mut loaded = GRAMMARS.lock();
    let new = || Arc::new(two_face::syntax::extra_newlines());
    loaded.get_or_insert_with(new).clone()
}

/// Gives back the memory of the grammars, some 10 MB, once no open file uses them.
pub fn forget() {
    let old = GRAMMARS.lock().take();
    drop(old); // after the lock: it is a lot of small pieces
}

/// A language.
#[derive(Clone)]
pub enum Syntax {
    /// One of the grammars, by its position in the set.
    Grammar(Arc<SyntaxSet>, usize),
    /// The one that people have on Windows and the set does not.
    PowerShell,
}

impl Syntax {
    /// The language of a file by its name, its kind, or a first line such as `#!/usr/bin/env python`. `None` for plain
    /// text.
    pub fn find(name: &str, kind: FileKind, head: &[u8]) -> Option<Self> {
        let wanted: &str = match kind {
            FileKind::Json => "json",
            FileKind::Xml | FileKind::Svg => "xml",
            FileKind::Html => "html",
            FileKind::Markdown => "md",
            FileKind::Code => "",
            // A script without an extension says what it is in the first line.
            FileKind::Unknown | FileKind::Text if head.starts_with(b"#!") => "",
            // Such as LICENSE or CMakeLists.txt: only by the whole name.
            FileKind::Unknown | FileKind::Text => "?",
            _ => return None,
        };
        let extension = name.rsplit_once('.').map_or("", |(_, e)| e).to_lowercase();
        let extension = match &*extension {
            "ps1" | "psm1" | "psd1" if wanted.is_empty() => return Some(Self::PowerShell),
            "jsx" => "tsx",
            other => other,
        };
        let grammars = grammars();
        let first = || {
            let line = head.split(|&b| b == b'\n').next()?;
            std::str::from_utf8(&line[..line.len().min(200)]).ok()
        };
        let found = match wanted {
            "" => grammars
                .find_syntax_by_extension(name)
                .or_else(|| grammars.find_syntax_by_extension(extension))
                .or_else(|| grammars.find_syntax_by_first_line(first()?)),
            "?" => grammars.find_syntax_by_extension(name),
            wanted => grammars.find_syntax_by_extension(wanted),
        }?;
        if found.name == "Plain Text" {
            return None;
        }
        let index = grammars
            .syntaxes()
            .iter()
            .position(|s| std::ptr::eq(s, found))?;
        Some(Self::Grammar(grammars, index))
    }

    /// Its name, for logs.
    pub fn name(&self) -> &str {
        match self {
            Self::Grammar(grammars, index) => {
                grammars.syntaxes().get(*index).map_or("", |s| &s.name)
            }
            Self::PowerShell => "PowerShell",
        }
    }

    fn start(&self) -> Option<Parser> {
        Some(match self {
            Self::Grammar(grammars, index) => {
                let reference = grammars.syntaxes().get(*index)?;
                Parser::Grammar(ParseState::new(reference), ScopeStack::new())
            }
            Self::PowerShell => Parser::PowerShell(Inside::Nothing),
        })
    }
}

/// Where a parser stands between two lines.
#[derive(Clone)]
enum Parser {
    Grammar(ParseState, ScopeStack),
    PowerShell(Inside),
}

/// The colouring of one file, page by page from the top.
pub struct Colours {
    syntax: Syntax,
    /// Where the parser stood at the start of each page.
    states: Vec<Parser>,
    tones: Tones,
}

/// The coloured stretches of a line.
pub type Spans = Vec<(Range<u32>, Tone)>;

impl Colours {
    /// Nothing is coloured yet.
    pub fn new(syntax: Syntax) -> Self {
        Self {
            states: syntax.start().into_iter().collect(),
            syntax,
            tones: Tones::new(),
        }
    }

    /// The language.
    pub fn syntax(&self) -> Syntax {
        self.syntax.clone()
    }

    /// Pages from the top that have been parsed.
    pub fn pages(&self) -> usize {
        self.states.len().saturating_sub(1)
    }

    /// Colours the lines of page `at`. The pages before it must have been coloured once.
    pub fn page(&mut self, at: usize, lines: &[crate::model::TextLine]) -> Vec<Spans> {
        let Some(mut parser) = self.states.get(at).cloned() else {
            return vec![Spans::new(); lines.len()];
        };
        let mut text = String::new();
        let spans = lines
            .iter()
            .map(|line| {
                if line.cut {
                    return Spans::new(); // minified: takes for ever and nobody reads it
                }
                match (&mut parser, &self.syntax) {
                    (Parser::Grammar(state, scopes), Syntax::Grammar(grammars, _)) => {
                        text.clear();
                        text.push_str(&line.text);
                        text.push('\n');
                        self.tones.line(&text, grammars, state, scopes)
                    }
                    (Parser::PowerShell(inside), _) => {
                        let (spans, after) = powershell::line(&line.text, *inside);
                        *inside = after;
                        spans
                    }
                    _ => Spans::new(),
                }
            })
            .collect();
        if at + 1 == self.states.len() {
            self.states.push(parser);
        }
        spans
    }
}

/// From the names that grammars give to things, to our few tones. The first that fits wins, from the innermost name
/// outwards.
const NAMES: &[(&str, Tone)] = &[
    ("comment", Tone::Comment),
    ("punctuation.definition.comment", Tone::Comment),
    ("punctuation.definition.string", Tone::String),
    ("constant.character.escape", Tone::Constant),
    ("constant.other.placeholder", Tone::Constant),
    ("string", Tone::String),
    ("constant.numeric", Tone::Number),
    ("constant", Tone::Constant),
    ("variable.language", Tone::Constant),
    ("support.constant", Tone::Constant),
    ("keyword.operator", Tone::Punctuation),
    ("keyword", Tone::Keyword),
    ("storage", Tone::Keyword),
    ("entity.name.function", Tone::Function),
    ("support.function", Tone::Function),
    ("variable.function", Tone::Function),
    ("entity.name.macro", Tone::Function),
    ("support.macro", Tone::Function),
    ("entity.name.tag", Tone::Tag),
    ("punctuation.definition.tag", Tone::Tag),
    ("entity.other.attribute-name", Tone::Attribute),
    ("support.type.property-name", Tone::Attribute),
    ("entity.other.inherited-class", Tone::Type),
    ("entity.name", Tone::Type),
    ("support.type", Tone::Type),
    ("support.class", Tone::Type),
    ("markup.inserted", Tone::Added),
    ("markup.deleted", Tone::Removed),
    ("markup.heading", Tone::Keyword),
    ("markup.raw", Tone::String),
    ("punctuation", Tone::Punctuation),
];

struct Tones {
    names: Vec<(Scope, Tone)>,
    /// The key of a mapping: strings in JSON, but names of things rather than values.
    key: Option<Scope>,
    known: HashMap<Scope, Option<Tone>>,
}

impl Tones {
    fn new() -> Self {
        let scope = |name: &str| Scope::new(name).ok();
        Self {
            names: NAMES
                .iter()
                .filter_map(|(name, tone)| Some((scope(name)?, *tone)))
                .collect(),
            key: scope("meta.mapping.key"),
            known: HashMap::new(),
        }
    }

    /// Colours one line, given with its line end.
    fn line(
        &mut self,
        text: &str,
        grammars: &SyntaxSet,
        state: &mut ParseState,
        scopes: &mut ScopeStack,
    ) -> Spans {
        let mut spans = Spans::new();
        let Ok(changes) = state.parse_line(text, grammars) else {
            return spans;
        };
        let mut from = 0;
        let end = text.len() - 1;
        for (to, change) in changes {
            let to = to.min(end);
            if to > from {
                self.add(&mut spans, from..to, scopes);
                from = to;
            }
            if scopes.apply(&change).is_err() {
                return spans;
            }
        }
        if end > from {
            self.add(&mut spans, from..end, scopes);
        }
        spans
    }

    fn add(&mut self, spans: &mut Spans, range: Range<usize>, scopes: &ScopeStack) {
        let names = &self.names;
        let mut tone = scopes.as_slice().iter().rev().find_map(|scope| {
            *self.known.entry(*scope).or_insert_with(|| {
                let fits = names.iter().filter(|(name, _)| name.is_prefix_of(*scope));
                // `comment` and `punctuation.definition.comment` both fit the latter: take the more exact one.
                fits.max_by_key(|(name, _)| name.len()).map(|(_, t)| *t)
            })
        });
        let is_key = |key: Scope| scopes.as_slice().iter().any(|s| key.is_prefix_of(*s));
        if tone == Some(Tone::String) && self.key.is_some_and(is_key) {
            tone = Some(Tone::Attribute);
        }
        let Some(tone) = tone else { return };
        let range = range.start as u32..range.end as u32;
        match spans.last_mut() {
            Some((last, same)) if *same == tone && last.end == range.start => last.end = range.end,
            _ => spans.push((range, tone)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::{ByteSource, Cancel},
        model::TextDoc,
        source::MemSource,
        text::file::TextFile,
    };

    fn coloured(name: &str, text: &str) -> Vec<Vec<(String, Tone)>> {
        let kind = FileKind::from_name(name);
        let syntax = Syntax::find(name, kind, text.as_bytes()).unwrap();
        let source: Arc<dyn ByteSource> = Arc::new(MemSource::new(text.as_bytes()));
        let file = TextFile::new(source, text.as_bytes(), Some(syntax));
        let count = file.line_count().0;
        assert!(file.wants(0..count));
        assert!(file.colour(0..count, &Cancel::new(), || false).unwrap());
        assert!(!file.wants(0..count));
        let lines = file.lines(0..count).into_iter().flatten();
        lines
            .map(|line| {
                let part = |(r, t): &(Range<u32>, Tone)| {
                    (line.text[r.start as usize..r.end as usize].to_owned(), *t)
                };
                line.spans.iter().map(part).collect()
            })
            .collect()
    }

    fn has(line: &[(String, Tone)], text: &str, tone: Tone) -> bool {
        line.iter().any(|(t, n)| t.trim() == text && *n == tone)
    }

    #[test]
    fn languages_people_have() {
        let rust = coloured("a.rs", "// hi\nfn main() { let x = \"a\"; }\n");
        assert_eq!(rust[0], [("// hi".into(), Tone::Comment)]);
        assert!(has(&rust[1], "fn", Tone::Keyword), "{rust:?}");
        assert!(has(&rust[1], "main", Tone::Function), "{rust:?}");
        assert!(has(&rust[1], "\"a\"", Tone::String), "{rust:?}");
        let json = coloured("a.json", "{\"name\": 12, \"b\": \"c\"}");
        assert!(has(&json[0], "\"name\"", Tone::Attribute), "{json:?}");
        assert!(has(&json[0], "12", Tone::Number), "{json:?}");
        assert!(has(&json[0], "\"c\"", Tone::String), "{json:?}");
        let xml = coloured("a.csproj", "<Project Sdk=\"x\"><!-- c --></Project>");
        assert!(has(&xml[0], "<!-- c -->", Tone::Comment), "{xml:?}");
        for name in [
            "a.ts",
            "a.tsx",
            "Cargo.toml",
            "a.ps1",
            "a.kt",
            "a.py",
            "a.cs",
            "a.cpp",
            "a.sql",
            "a.bat",
            "a.css",
            "a.yaml",
            "a.ini",
            "Makefile",
            "Dockerfile",
            "a.sh",
            "a.java",
            "a.go",
            "a.js",
            "a.lua",
            "a.pl",
            "a.swift",
            "a.m",
            "a.r",
            "a.dart",
            "a.cfg",
            "a.conf",
            "a.inf",
            ".env",
            ".gitignore",
            ".editorconfig",
            "a.cmake",
            "a.gradle",
            "a.tf",
            "a.proto",
            "a.tex",
            "a.vue",
            "a.svelte",
            "a.asm",
            "a.psm1",
            "a.cmd",
            "a.rb",
            "a.php",
            "a.scss",
            "a.less",
            "a.jsx",
            "a.reg",
            "a.diff",
        ] {
            let kind = FileKind::from_name(name);
            assert_eq!(kind, FileKind::Code, "{name}");
            let found = Syntax::find(name, kind, b"");
            assert!(found.is_some(), "{name}");
        }
        assert!(Syntax::find("a.txt", FileKind::Text, b"hello").is_none());
        assert!(Syntax::find("a.log", FileKind::Log, b"hello").is_none());
        let script = Syntax::find("deploy", FileKind::Unknown, b"#!/usr/bin/env python3\n");
        assert_eq!(script.unwrap().name(), "Python");
    }

    #[test]
    fn a_comment_goes_on_over_pages() {
        let text = format!("/* start\n{}end */ int x;\n", "inside\n".repeat(200));
        let lines = coloured("a.c", &text);
        assert_eq!(lines[150], [("inside".into(), Tone::Comment)]);
        assert!(has(&lines[201], "int", Tone::Keyword), "{:?}", lines[201]);
    }
}
