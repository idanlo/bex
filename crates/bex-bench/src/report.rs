//! The results: what was measured, how, and on what kind of PC. As a table to read and as JSON to compute with.

use std::fmt::Write as _;

use serde::Serialize;

/// Everything that ends up in the files.
#[derive(Default, Serialize)]
pub struct Report {
    pub kit: String,
    pub made: String,
    pub mode: String,
    /// What a reader must know before the numbers.
    pub warnings: Vec<String>,
    pub computer: Vec<Fact>,
    pub conditions: Vec<Fact>,
    pub scenarios: Vec<Scenario>,
}

#[derive(Clone, Serialize)]
pub struct Fact {
    pub name: String,
    pub value: String,
}

impl Fact {
    pub fn new(name: &str, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// One thing that was tried with every program.
#[derive(Clone, Default, Serialize)]
pub struct Scenario {
    pub title: String,
    /// Where the clock starts and what ends it.
    pub done_means: String,
    /// What Windows had in memory already.
    pub file_cache: String,
    pub unit: Unit,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Unit {
    #[default]
    Milliseconds,
    Megabytes,
}

/// One number of one program: all its runs.
#[derive(Clone, Default, Serialize)]
pub struct Row {
    pub program: String,
    /// What the number is.
    pub what: String,
    /// The first run, which warms everything up. Not in the others.
    pub first_run: Option<f64>,
    /// In the order in which they ran.
    pub runs: Vec<f64>,
    pub median: Option<f64>,
    pub lowest: Option<f64>,
    pub highest: Option<f64>,
    /// Why runs have no number.
    pub failed: Vec<String>,
    /// Milliseconds between two looks at the screen, in the middle of all runs.
    pub looked_every: Option<f64>,
    /// The longest time between two looks in any run.
    pub longest_gap: Option<f64>,
}

impl Row {
    pub fn new(program: &str, what: &str) -> Self {
        Self {
            program: program.into(),
            what: what.into(),
            ..Self::default()
        }
    }

    /// Adds a run. The first one is the warm-up.
    pub fn add(&mut self, warm_up: bool, value: f64) {
        if warm_up {
            self.first_run = Some(value);
            return;
        }
        self.runs.push(value);
        let mut sorted = self.runs.clone();
        sorted.sort_by(f64::total_cmp);
        self.median = median(&sorted);
        self.lowest = sorted.first().copied();
        self.highest = sorted.last().copied();
    }

    pub fn looked(&mut self, every: f64, longest: f64) {
        self.looked_every = Some(self.looked_every.map_or(every, |old| (old + every) / 2.0));
        self.longest_gap = Some(self.longest_gap.map_or(longest, |old| old.max(longest)));
    }

    pub fn fail(&mut self, why: &str) {
        self.failed.push(why.into());
    }
}

/// Of sorted numbers.
fn median(sorted: &[f64]) -> Option<f64> {
    let middle = sorted.len() / 2;
    match sorted.len() {
        0 => None,
        n if n % 2 == 1 => Some(sorted[middle]),
        _ => Some((sorted[middle - 1] + sorted[middle]) / 2.0),
    }
}

impl Scenario {
    /// The row of this program and number, new if it is not there yet.
    pub fn row(&mut self, program: &str, what: &str) -> &mut Row {
        let at = self
            .rows
            .iter()
            .position(|row| row.program == program && row.what == what);
        let at = at.unwrap_or_else(|| {
            self.rows.push(Row::new(program, what));
            self.rows.len() - 1
        });
        &mut self.rows[at]
    }
}

impl Report {
    /// Takes private names out of everything that comes from the computer. Texts of the kit itself only have folders in
    /// them, if anything: a computer that is called "Windows" must not change what they say.
    pub fn clean(&mut self, private: &Private) {
        let facts = self.computer.iter_mut().chain(&mut self.conditions);
        for fact in facts {
            fact.value = match fact.name.as_str() {
                "Processor" | "Graphics adapter" => private.clean(&fact.value),
                _ => private.clean_folders(&fact.value),
            };
        }
        for scenario in &mut self.scenarios {
            for row in &mut scenario.rows {
                for why in &mut row.failed {
                    *why = private.clean(why);
                }
            }
            for note in &mut scenario.notes {
                *note = private.clean_folders(note);
            }
        }
        for warning in &mut self.warnings {
            *warning = private.clean_folders(warning);
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "# Bex benchmark results\n");
        let _ = writeln!(out, "{}. {}\n", self.kit, self.made);
        for warning in &self.warnings {
            let _ = writeln!(out, "> **{warning}**\n");
        }
        let _ = writeln!(
            out,
            "Every time is measured from outside the program, in the same way for all: from a key, a click or the \
             creation of the process to pixels on the screen, or from the creation of a process to its end. \
             `median` is the middle of the runs, `lowest` and `highest` are the outermost. `first run` warms \
             everything up and is in none of them. Smaller is better everywhere.\n"
        );
        for (title, facts) in [
            ("The computer", &self.computer),
            ("The run", &self.conditions),
        ] {
            let _ = writeln!(out, "## {title}\n\n| | |\n| --- | --- |");
            for fact in facts {
                let _ = writeln!(out, "| {} | {} |", cell(&fact.name), cell(&fact.value));
            }
            out.push('\n');
        }
        for scenario in &self.scenarios {
            scenario.write(&mut out);
        }
        out
    }
}

impl Scenario {
    fn write(&self, out: &mut String) {
        let unit = match self.unit {
            Unit::Milliseconds => "ms",
            Unit::Megabytes => "MB",
        };
        let _ = writeln!(out, "## {}\n", self.title);
        let _ = writeln!(out, "**Done means:** {}\n", self.done_means);
        if !self.file_cache.is_empty() {
            let _ = writeln!(out, "**File cache:** {}\n", self.file_cache);
        }
        let _ = writeln!(
            out,
            "| Program | What | median {unit} | lowest | highest | runs | first run | looked every |\n\
             | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |"
        );
        for row in &self.rows {
            let number = |value: Option<f64>| value.map_or("-".into(), show);
            let gap = match (row.looked_every, row.longest_gap) {
                (Some(every), Some(longest)) => format!("{every:.1} ms, at most {longest:.0}"),
                _ => "-".into(),
            };
            let middle = match row.median {
                Some(median) => format!("**{}**", show(median)),
                None if row.failed.is_empty() => "-".into(),
                None => format!("failed: {}", cell(&row.failed[0])),
            };
            let _ = writeln!(
                out,
                "| {} | {} | {middle} | {} | {} | {} | {} | {gap} |",
                cell(&row.program),
                cell(&row.what),
                number(row.lowest),
                number(row.highest),
                row.runs.len(),
                number(row.first_run),
            );
        }
        out.push('\n');
        for row in self.rows.iter().filter(|row| !row.failed.is_empty()) {
            let mut reasons = row.failed.clone();
            reasons.sort();
            reasons.dedup();
            let _ = writeln!(
                out,
                "- failed: {}, {}: {} of {} runs: {}",
                row.program,
                row.what,
                row.failed.len(),
                row.failed.len() + row.runs.len() + usize::from(row.first_run.is_some()),
                reasons.join("; ")
            );
        }
        for note in &self.notes {
            let _ = writeln!(out, "- {note}");
        }
        out.push('\n');
    }
}

/// As exact as the measurement deserves.
fn show(value: f64) -> String {
    let digits = match value.abs() {
        v if v < 10.0 => 1,
        _ => 0,
    };
    let text = format!("{value:.digits$}");
    let (whole, rest) = text
        .split_once('.')
        .map_or((text.as_str(), None), |(a, b)| (a, Some(b)));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) && !grouped.ends_with('-') {
            grouped.push(',');
        }
        grouped.push(c);
    }
    rest.map_or(grouped.clone(), |rest| format!("{grouped}.{rest}"))
}

fn cell(text: &str) -> String {
    text.replace('|', "/").replace(['\r', '\n'], " ")
}

/// Takes out what says who and where somebody is. Words such as a user name are taken out as whole words, in any
/// case; folders come first, because a user name is part of them.
pub struct Private {
    folders: Vec<(String, &'static str)>,
    words: Vec<(String, &'static str)>,
}

impl Private {
    pub fn new(folders: Vec<(String, &'static str)>, words: Vec<(String, &'static str)>) -> Self {
        let keep = |list: Vec<(String, &'static str)>| {
            let mut list: Vec<_> = list
                .into_iter()
                .filter(|(text, _)| text.chars().count() >= 2)
                .collect();
            list.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));
            list
        };
        Self {
            folders: keep(folders),
            words: keep(words),
        }
    }

    pub fn clean(&self, text: &str) -> String {
        let mut text = self.clean_folders(text);
        for (word, name) in &self.words {
            text = replace(&text, word, name, true);
        }
        text
    }

    pub fn clean_folders(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (folder, name) in &self.folders {
            // In JSON every backslash is written twice.
            text = replace(&text, &folder.replace('\\', "\\\\"), name, false);
            text = replace(&text, folder, name, false);
        }
        text
    }
}

fn replace(text: &str, what: &str, with: &str, whole: bool) -> String {
    let what: Vec<char> = what.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<char> = text.chars().collect();
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    let is_word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let end = i + what.len();
        let same = !what.is_empty()
            && end <= chars.len()
            && chars[i..end]
                .iter()
                .zip(&what)
                .all(|(a, b)| lower(*a) == *b);
        let alone = !whole
            || !(is_word(i.checked_sub(1).and_then(|i| chars.get(i))) || is_word(chars.get(end)));
        if same && alone {
            out.push_str(with);
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_run_stands_apart() {
        let mut row = Row::new("Bex", "first rows");
        row.add(true, 900.0);
        for value in [30.0, 10.0, 20.0, 40.0] {
            row.add(false, value);
        }
        assert_eq!((row.first_run, row.median), (Some(900.0), Some(25.0)));
        assert_eq!((row.lowest, row.highest), (Some(10.0), Some(40.0)));
        assert_eq!(row.runs, [30.0, 10.0, 20.0, 40.0], "in their order");
    }

    #[test]
    fn a_failure_is_in_the_table() {
        let mut scenario = Scenario {
            title: "Sorting".into(),
            ..Scenario::default()
        };
        scenario.row("Bex", "sorted").fail("no window");
        scenario.row("Bex", "sorted").fail("no window");
        scenario.row("Explorer", "sorted").add(false, 1234.4);
        assert_eq!(scenario.rows.len(), 2);
        let report = Report {
            scenarios: vec![scenario],
            ..Report::default()
        };
        let text = report.to_markdown();
        assert!(text.contains("failed: no window"), "{text}");
        assert!(text.contains("2 of 2 runs"), "{text}");
        assert!(text.contains("**1,234**"), "{text}");
        assert!(
            report.to_json().contains("\"failed\": [\n"),
            "{}",
            report.to_json()
        );
    }

    #[test]
    fn numbers_are_readable() {
        assert_eq!(show(3.24), "3.2");
        assert_eq!(show(999.6), "1,000");
        assert_eq!(show(1_234_567.0), "1,234,567");
    }

    #[test]
    fn nobody_is_named() {
        let private = Private::new(
            vec![(r"C:\Users\Dana Levi\AppData\Local".into(), "%LOCALAPPDATA%")],
            vec![
                ("Dana Levi".into(), "<user>"),
                ("ANA".into(), "<computer>"),
                ("".into(), "<nothing>"),
            ],
        );
        assert_eq!(
            private.clean(r"in c:\users\dana levi\appdata\local\BexBench"),
            r"in %LOCALAPPDATA%\BexBench"
        );
        assert_eq!(
            private.clean(r"C:\\Users\\Dana Levi\\AppData\\Local\\x"),
            r"%LOCALAPPDATA%\\x"
        );
        assert_eq!(
            private.clean("dana LEVI on ana, an analysis"),
            "<user> on <computer>, an analysis"
        );
    }
}
