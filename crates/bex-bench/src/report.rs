//! The results: what was measured, how, and on what kind of PC. As a table to read and as JSON to compute with.

use std::fmt::Write as _;

use serde::Serialize;

/// When a row is "unsteady" and when it is "coarse": [`Row::spread`] in words. It stands in the results and in the method, and
/// a test holds the three together, because a reader can check it with the numbers in the table.
pub const RULE: &str = "A row is \"unsteady\" when its highest run is more than one and a half times its lowest plus an \
                        allowance: for a time from the screen two looks at the screen (each of the two runs can be off by \
                        one; \"looked every\" says how long one is), for every other number 2 ms or 2 MB. Don't quote such a \
                        row. A row is \"coarse\" when its highest run is more than one and a half times its lowest and only \
                        the allowance keeps it from being unsteady: the kit can't see such short times any finer. Say \
                        \"about\", and compute nothing from it. The rule is the same for every program.";
/// What to do about a program that asks others for their elements. The same words are in the README.
pub const LISTENER: &str = "If you can close it, close it and run again. If you can't (security software does this too, and a \
                            company may not let you close it), publish this warning with the numbers and leave out the rows \
                            about doing nothing.";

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
    /// What a reader might look for here, and why it is not here.
    pub not_measured: Vec<String>,
}

/// When a run had its turn.
#[derive(Clone, Copy, Debug)]
pub struct Turn {
    pub warm_up: bool,
    /// First, second, third in its round.
    pub place: usize,
}

/// A line of the short table at the top: which row of Bex stands beside which row of Explorer.
#[derive(Clone, Serialize)]
pub struct Line {
    pub task: String,
    pub bex: (String, String),
    pub explorer: (String, String),
    /// What a reader must know together with who is lower.
    pub remark: Option<String>,
}

/// How far the runs of a row lie apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spread {
    Steady,
    /// Far apart for its length, but no further than the kit's own looks at the screen explain.
    Coarse,
    /// The runs differ too much for their middle to say anything.
    Unsteady,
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
    pub summary: Vec<Line>,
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
    /// For each of `runs`: whether the program was first, second or third in that round.
    pub places: Vec<usize>,
    pub median: Option<f64>,
    pub lowest: Option<f64>,
    pub highest: Option<f64>,
    /// Why runs have no number.
    pub failed: Vec<String>,
    /// What a reader must know before quoting this very number.
    pub caution: Option<String>,
    /// Why there can't be a number on this PC. No run failed then.
    pub missing: Option<String>,
    /// Milliseconds between two looks at the screen, in the middle of all runs.
    pub looked_every: Option<f64>,
    /// The longest time between two looks in any run.
    pub longest_gap: Option<f64>,
    #[serde(skip)]
    looks: Vec<f64>,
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
    pub fn add(&mut self, turn: Turn, value: f64) {
        if turn.warm_up {
            self.first_run = Some(value);
            return;
        }
        self.runs.push(value);
        self.places.push(turn.place);
        let mut sorted = self.runs.clone();
        sorted.sort_by(f64::total_cmp);
        self.median = median(&sorted);
        self.lowest = sorted.first().copied();
        self.highest = sorted.last().copied();
    }

    pub fn looked(&mut self, every: f64, longest: f64) {
        self.looks.push(every);
        self.looks.sort_by(f64::total_cmp);
        self.looked_every = median(&self.looks);
        self.longest_gap = Some(self.longest_gap.map_or(longest, |old| old.max(longest)));
    }

    /// Also says it at once: whoever watches a long run then knows early that something is wrong.
    pub fn fail(&mut self, why: &str) {
        println!("            failed: {}, {}: {why}", self.program, self.what);
        self.failed.push(why.into());
    }

    /// This number does not exist on this PC.
    pub fn is_missing(&mut self, why: &str) {
        self.missing = Some(why.into());
    }

    /// What stands in place of the median when there is none.
    fn without_number(&self) -> String {
        match (&self.missing, self.failed.first()) {
            (Some(why), _) => why.clone(),
            (None, Some(why)) => format!("failed: {why}"),
            (None, None) => "-".into(),
        }
    }

    /// [`RULE`]. The allowance is there because two runs of the same length can fall one look apart at each end: without
    /// it one picture of the display against two would already be "unsteady", which would be about the display.
    fn spread(&self) -> Spread {
        let (Some(low), Some(high)) = (self.lowest, self.highest) else {
            return Spread::Steady;
        };
        let allowance = 2.0 * self.looked_every.unwrap_or(1.0);
        if self.runs.len() < 2 || high <= low * 1.5 {
            Spread::Steady
        } else if high <= low * 1.5 + allowance {
            Spread::Coarse
        } else {
            Spread::Unsteady
        }
    }

    /// What stands beside the median.
    fn remark(&self) -> &'static str {
        match self.spread() {
            Spread::Unsteady => " unsteady",
            Spread::Coarse => " coarse",
            // Not a middle of anything.
            Spread::Steady if self.runs.len() == 1 => " (one run)",
            Spread::Steady => "",
        }
    }
}

impl Row {
    /// How far a short time from the screen may be off.
    fn about(&self) -> String {
        match (self.median, self.looked_every) {
            (Some(median), Some(every)) if median < 100.0 => format!(" \u{b1} {every:.0}"),
            _ => String::new(),
        }
    }
}

/// What the numbers of two programs allow to say, for the short table.
fn verdict(bex: &Row, explorer: &Row) -> &'static str {
    let (Some(a), Some(b)) = (bex.median, explorer.median) else {
        return "failed, see below";
    };
    let range = |row: &Row| (row.lowest.unwrap_or(0.0), row.highest.unwrap_or(0.0));
    let ((low, high), (other_low, other_high)) = (range(bex), range(explorer));
    let look = bex
        .looked_every
        .unwrap_or(0.0)
        .max(explorer.looked_every.unwrap_or(0.0));
    let is = |spread| bex.spread() == spread || explorer.spread() == spread;
    if is(Spread::Unsteady) {
        // The numbers jump about, but who was faster may be plain all the same.
        return if high + look < other_low {
            "Bex lower in every run, but unsteady: quote no number"
        } else if other_high + look < low {
            "File Explorer lower in every run, but unsteady: quote no number"
        } else {
            "too unsteady to compare"
        };
    }
    if low <= other_high && other_low <= high {
        "the ranges overlap: no clear difference"
    } else if (a - b).abs() < look {
        "less than one look at the screen apart"
    } else {
        match (a < b, is(Spread::Coarse)) {
            (true, false) => "Bex lower",
            (true, true) => "Bex lower, coarse: say \"about\"",
            (false, false) => "File Explorer lower",
            (false, true) => "File Explorer lower, coarse: say \"about\"",
        }
    }
}

/// The same for memory. File Explorer is read once in a run, so there are no two ranges to compare, and a difference of
/// less than a fifth is nothing that a second run would have to show again.
fn memory_verdict(bex: &Row, explorer: &Row) -> &'static str {
    if bex.missing.is_some() || explorer.missing.is_some() {
        return "see the notes there";
    }
    let (Some(a), Some(b)) = (bex.median, explorer.median) else {
        return "failed, see below";
    };
    if bex.spread() == Spread::Unsteady || explorer.spread() == Spread::Unsteady {
        "too unsteady to compare"
    } else if (a - b).abs() <= a.max(b) * 0.2 {
        "about the same"
    } else if a < b {
        "Bex lower"
    } else {
        "File Explorer lower"
    }
}

/// Whose code the numbers of Bex's engine belong to. `same_as` is the bex.exe that was measured, if it is the one that
/// the kit was packed with: `tools/bench-kit` packs it only if the source of the engine is the same in both commits.
pub fn engine_note(commit: &str, same_as: Option<&str>) -> String {
    match same_as {
        Some(bex) => format!(
            "Bex's engine is the one built into this kit. It is the same code as in the bex.exe that is named above \
             (Bex {bex}); \"This kit\" under \"The run\" says how that is known."
        ),
        None => format!(
            "Bex's engine is the code of commit {commit}, built into this kit. The bex.exe that is named above is not \
             the one that this kit was packed with, so whether its engine is the same code is not known."
        ),
    }
}

/// How a reader can tell, for the table about the run.
pub fn engine_fact(commit: &str, same_as: Option<&str>) -> String {
    match same_as {
        Some(bex) => format!(
            "Bex's engine for copying, deleting and zips is the one built into this kit, and it is the same code as in \
             Bex {bex}: the bex.exe above has the SHA-256 of the one that the kit was packed with, and the kit is only \
             packed if the source of the engine has no difference between commit {commit} and the commit of that bex.exe"
        ),
        None => "Bex's engine for copying, deleting and zips is the one built into this kit. The bex.exe above is not the \
                 one that the kit was packed with, so it is not known whether its engine is the same code"
            .into(),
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
        for warning in self.warnings.iter_mut().chain(&mut self.not_measured) {
            *warning = private.clean_folders(warning);
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The same page as [`Self::to_markdown`], to open with a double click and to publish.
    pub fn to_html(&self) -> String {
        crate::html::page(&self.to_markdown())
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
            "Every compared time is taken from outside the program: from a key, a click or the request to start it to \
             pixels on the screen, or from the creation of a process to its end. Two exceptions: the rows of Bex's \
             own log, which are marked and only there to compare, and Explorer making a zip, whose end the kit has to \
             look for (it is said there). `median` is the middle of the runs, `lowest` and `highest` are the outermost. \
             `first run` warms everything up and is in none of them. Smaller is better everywhere.\n"
        );
        let _ = writeln!(
            out,
            "**How exact.** The screen is looked at again and again; `looked every` is the usual time between two looks \
             and the longest one. A time from the screen can be off by about one look and one picture of the display, so \
             smaller differences mean nothing, and no factor (\"so many times faster\") should be computed from a time \
             under 100 ms: those have a \u{b1} beside them.\n\n**How steady.** {RULE}\n"
        );
        self.write_summary(&mut out);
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
        if !self.not_measured.is_empty() {
            let _ = writeln!(out, "## Not measured\n");
            for what in &self.not_measured {
                let _ = writeln!(out, "- {what}");
            }
        }
        out
    }

    /// One line for each task, medians only.
    fn write_summary(&self, out: &mut String) {
        if self.scenarios.iter().all(|one| one.summary.is_empty()) {
            return;
        }
        let _ = writeln!(
            out,
            "## In short\n\nMedians. What each number means, all runs and the other programs are below.\n\n\
             | Task | Bex | File Explorer | |\n| --- | ---: | ---: | --- |"
        );
        for scenario in &self.scenarios {
            let find = |(program, what): &(String, String)| {
                let mut rows = scenario.rows.iter();
                rows.find(|row| row.program == *program && row.what == *what)
            };
            let number = |row: &Row| match (row.median, &row.missing) {
                (Some(median), _) => {
                    format!("{}{} {}", show(median), row.about(), scenario.unit.name())
                }
                (None, Some(why)) => cell(why),
                (None, None) => "failed".into(),
            };
            for line in &scenario.summary {
                let (bex, explorer) = (find(&line.bex), find(&line.explorer));
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} |",
                    cell(&line.task),
                    bex.map_or("-".into(), number),
                    explorer.map_or("-".into(), number),
                    match (bex, explorer) {
                        (Some(bex), Some(explorer)) => {
                            let says = match scenario.unit {
                                Unit::Milliseconds => verdict(bex, explorer),
                                Unit::Megabytes => memory_verdict(bex, explorer),
                            };
                            match &line.remark {
                                Some(remark)
                                    if bex.median.is_some() && explorer.median.is_some() =>
                                {
                                    format!("{says}, {}", cell(remark))
                                }
                                _ => says.into(),
                            }
                        }
                        _ => "not measured".into(),
                    }
                );
            }
        }
        out.push('\n');
    }
}

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Self::Milliseconds => "ms",
            Self::Megabytes => "MB",
        }
    }
}

impl Scenario {
    fn write(&self, out: &mut String) {
        let unit = self.unit.name();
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
                Some(median) => format!(
                    "**{}**{}{}",
                    show(median),
                    row.about(),
                    match &row.caution {
                        Some(caution) => format!(" {}", cell(caution)),
                        None => row.remark().into(),
                    }
                ),
                None => cell(&row.without_number()),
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
        let turn = |warm_up| Turn { warm_up, place: 1 };
        row.add(turn(true), 900.0);
        for value in [30.0, 10.0, 20.0, 40.0] {
            row.add(turn(false), value);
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
        let turn = Turn {
            warm_up: false,
            place: 2,
        };
        scenario.row("Explorer", "sorted").add(turn, 1234.4);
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
    fn a_number_that_this_windows_does_not_have_is_no_zero() {
        let mut scenario = Scenario {
            title: "Memory".into(),
            unit: Unit::Megabytes,
            ..Scenario::default()
        };
        let why = "not available on this Windows";
        for program in ["Bex", "File Explorer"] {
            scenario.row(program, "private").is_missing(why);
        }
        scenario.summary.push(Line {
            task: "Private memory".into(),
            bex: ("Bex".into(), "private".into()),
            explorer: ("File Explorer".into(), "private".into()),
            remark: None,
        });
        let report = Report {
            scenarios: vec![scenario],
            ..Report::default()
        };
        let text = report.to_markdown();
        assert!(
            text.contains(&format!("| Private memory | {why} | {why} |")),
            "{text}"
        );
        assert!(
            text.contains(&format!("| Bex | private | {why} | - |")),
            "{text}"
        );
        assert!(!text.contains("0.0") && !text.contains("failed:"), "{text}");
    }

    fn row(values: &[f64]) -> Row {
        let mut row = Row::new("x", "y");
        let turn = Turn {
            warm_up: false,
            place: 1,
        };
        for value in values {
            row.add(turn, *value);
        }
        row
    }

    /// The runs of a first-time user, who found rows that broke the rule as it was printed then.
    #[test]
    fn the_printed_rule_is_the_one_that_is_applied() {
        let seen = |low: f64, high: f64| {
            let mut row = row(&[low, high]);
            row.looked(17.0, 34.0);
            row
        };
        for (low, high, is) in [
            (24.0, 48.0, Spread::Coarse),    // 24 * 1.5 + 34 = 70
            (42.0, 82.0, Spread::Coarse),    // 42 * 1.5 + 34 = 97
            (87.0, 183.0, Spread::Unsteady), // 87 * 1.5 + 34 = 164.5
            (30.0, 45.0, Spread::Steady),
            (30.0, 79.1, Spread::Unsteady),
        ] {
            assert_eq!(seen(low, high).spread(), is, "{low} to {high}");
        }
        // Not from the screen: 2 ms.
        assert_eq!(row(&[10.0, 16.9]).spread(), Spread::Coarse);
        assert_eq!(row(&[10.0, 17.1]).spread(), Spread::Unsteady);
        assert_eq!(row(&[10.0]).remark(), " (one run)");

        let mut scenario = Scenario::default();
        let mut one = seen(42.0, 82.0);
        (one.program, one.what) = ("Bex".into(), "settled".into());
        scenario.rows.push(one);
        let report = Report {
            scenarios: vec![scenario],
            ..Report::default()
        };
        let text = report.to_markdown();
        assert!(text.contains(RULE), "{text}");
        assert!(
            text.contains("**62** \u{b1} 17 coarse | 42 | 82 |"),
            "{text}"
        );
        assert!(
            report
                .to_html()
                .contains("<strong>62</strong> \u{b1} 17 coarse")
        );
    }

    /// The results, the method and the README must not say different things.
    #[test]
    fn one_text_in_all_places() {
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let method = flat(include_str!("../../../docs/testing/benchmark.md"));
        let readme = flat(include_str!("../kit/README.txt"));
        assert!(method.contains(RULE), "the rule in benchmark.md");
        assert!(method.contains(LISTENER), "the listener in benchmark.md");
        assert!(readme.contains(LISTENER), "the listener in the README");
    }

    #[test]
    fn the_short_table_claims_no_more_than_the_runs() {
        let steady = row(&[100.0, 110.0, 105.0]);
        assert_eq!(verdict(&steady, &row(&[200.0, 210.0])), "Bex lower");
        assert_eq!(verdict(&steady, &row(&[50.0, 55.0])), "File Explorer lower");
        assert!(verdict(&steady, &row(&[108.0, 120.0])).contains("overlap"));
        assert_eq!(
            verdict(&steady, &row(&[200.0, 900.0])),
            "Bex lower in every run, but unsteady: quote no number"
        );
        assert_eq!(
            verdict(&steady, &row(&[108.0, 900.0])),
            "too unsteady to compare"
        );
        assert!(verdict(&steady, &row(&[])).contains("failed"));
        let mut jumps = row(&[24.0, 48.0]);
        jumps.looked(17.0, 34.0);
        assert_eq!(
            verdict(&jumps, &row(&[200.0, 210.0])),
            "Bex lower, coarse: say \"about\""
        );
        let mut short = row(&[18.0, 19.0]);
        short.looked(16.7, 30.0);
        assert_eq!(short.about(), " \u{b1} 17");
        assert_eq!(steady.about(), "", "not from the screen");
    }

    #[test]
    fn memory_has_a_winner_only_where_the_difference_is_plain() {
        let bex = row(&[36.0, 38.0, 39.0]);
        assert_eq!(memory_verdict(&bex, &row(&[34.0])), "about the same");
        assert_eq!(memory_verdict(&bex, &row(&[47.0])), "about the same");
        assert_eq!(memory_verdict(&bex, &row(&[107.0])), "Bex lower");
        assert_eq!(memory_verdict(&bex, &row(&[20.0])), "File Explorer lower");
        assert_eq!(memory_verdict(&bex, &row(&[])), "failed, see below");
        assert_eq!(
            memory_verdict(&row(&[30.0, 90.0]), &row(&[107.0])),
            "too unsteady to compare"
        );

        let mut scenario = Scenario {
            unit: Unit::Megabytes,
            ..Scenario::default()
        };
        for (program, value) in [("Bex", 38.0), ("File Explorer", 107.0)] {
            let mut one = row(&[value]);
            (one.program, one.what) = (program.into(), "private".into());
            scenario.rows.push(one);
        }
        scenario.summary.push(Line {
            task: "All".into(),
            bex: ("Bex".into(), "private".into()),
            explorer: ("File Explorer".into(), "private".into()),
            remark: Some("but not fresh".into()),
        });
        let report = Report {
            scenarios: vec![scenario],
            ..Report::default()
        };
        let text = report.to_markdown();
        assert!(
            text.contains("| All | 38 MB | 107 MB | Bex lower, but not fresh |"),
            "{text}"
        );
    }

    #[test]
    fn the_engine_is_the_same_code_only_for_the_bex_it_was_packed_with() {
        let same = Some("0.1.2, build 57706a4");
        for text in [engine_note("abc", same), engine_fact("abc", same)] {
            assert!(text.contains("the same code as in"), "{text}");
            assert!(text.contains("0.1.2, build 57706a4"), "{text}");
        }
        for text in [engine_note("abc", None), engine_fact("abc", None)] {
            assert!(text.contains("not the one that"), "{text}");
            assert!(text.contains("known"), "{text}");
        }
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
