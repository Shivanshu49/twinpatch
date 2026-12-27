//! Cross-tests: after a race, the tests of each agent run on the code of the other one.
//!
//! A failure shows where the two results behave differently. It is a question for the user and
//! never picks a winner, because the tests come from an AI and can be wrong or too strict.

use std::path::Path;

use crate::agent::{Events, Stop};
use crate::check::{Check, NO_NAME};
use crate::config::Config;
use crate::race::{Outcome, Racer, Task};
use crate::workspace::Run;

/// The result if nobody can see that a copied test ran.
const NOT_CONFIRMED: &str = "pass (not confirmed)";

/// One cell of the cross-test grid, for the finish screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub tests: usize,
    pub code: usize,
    /// Short word: "pass", "pass (not confirmed)", "fail", "not comparable" or "running".
    pub result: String,
    /// True when the tests failed.
    pub failed: bool,
    /// First failing test name, or why the comparison is not possible.
    pub detail: String,
}

/// One row of the table: the tests of one agent on the code of one agent.
struct Row {
    /// The positions of the two agents in the race.
    tests: usize,
    code: usize,
    /// For example "claude tests on codex".
    title: String,
    /// `None` until it is finished. An error says why the two are not comparable.
    result: Option<Result<Check, String>>,
    /// The test files that were copied for a mixed row.
    copied: Vec<String>,
}

impl Row {
    fn is_mixed(&self) -> bool {
        self.tests != self.code
    }

    /// The check of a mixed row that failed.
    fn failure(&self) -> Option<&Check> {
        let check = self.result.as_ref()?.as_ref().ok()?;
        (self.is_mixed() && !check.passed).then_some(check)
    }

    /// True if a copied test passed, but the output does not show that it ran at all.
    fn is_not_confirmed(&self) -> bool {
        let passed = matches!(&self.result, Some(Ok(check)) if check.passed
            && !self.copied.iter().any(|file| names_file(&check.text, file)));
        self.is_mixed() && passed
    }
}

/// All cross-tests of one race.
pub struct Cross<'a> {
    pub run: &'a Run,
    config: &'a Config,
    stop: Stop,
    /// False with `--no-cross`.
    enabled: bool,
    /// Empty until both agents are finished.
    rows: Vec<Row>,
}

impl<'a> Cross<'a> {
    pub fn new(run: &'a Run, config: &'a Config, stop: Stop, enabled: bool) -> Self {
        Self {
            run,
            config,
            stop,
            enabled,
            rows: Vec::new(),
        }
    }

    /// Starts the next cross-test, if there is one. Call it when both agents are finished, and
    /// again after each cross-test. They run one after the other, because two checks at the same
    /// time could disturb each other, for example if both use the same port.
    pub fn next(&mut self, outcomes: &[&Outcome], events: &Events) -> Option<Racer> {
        if !self.enabled || *self.stop.borrow() {
            return None;
        }
        if self.rows.is_empty() {
            self.rows = self.first_rows(outcomes);
        }
        for (index, row) in self.rows.iter_mut().enumerate() {
            if row.result.is_some() {
                continue;
            }
            // The dot is important. The name of an agent has no dot, so this folder is free.
            let folder = format!("cross.{index}");
            let (tests, code) = (outcomes[row.tests], outcomes[row.code]);
            let files = test_files(tests);
            row.copied = files.iter().map(|file| (*file).to_string()).collect();
            let base = &self.run.base;
            let task = Task::prepare(
                self.run,
                self.config,
                &folder,
                &code.name,
                base,
                String::new(),
            );
            let task = task.and_then(|mut task| {
                task.name.clone_from(&row.title);
                task.cross_test(&code.patch, &tests.patch, &files)?;
                Ok(task)
            });
            match task {
                Ok(task) => {
                    return Some(Racer::start(task, events.clone(), self.stop.clone()));
                }
                Err(error) => row.result = Some(Err(first_line(&error))),
            }
        }
        None
    }

    /// The four rows, with every result that needs no new check.
    fn first_rows(&self, outcomes: &[&Outcome]) -> Vec<Row> {
        let mut rows = Vec::new();
        for (tests, owner) in outcomes.iter().enumerate() {
            for (code, other) in outcomes.iter().enumerate() {
                let result = match self.obstacle(owner, other) {
                    Some(reason) => Some(Err(reason)),
                    // This check already ran in the race.
                    None if tests == code => owner.check.clone().map(Ok),
                    None => None,
                };
                rows.push(Row {
                    tests,
                    code,
                    title: format!("{} tests on {}", owner.name, other.name),
                    result,
                    copied: Vec::new(),
                });
            }
        }
        rows
    }

    /// Why the tests of one agent say nothing about the code of an agent.
    fn obstacle(&self, tests: &Outcome, code: &Outcome) -> Option<String> {
        if self.config.project.check.is_none() {
            return Some("no check is set".into());
        }
        if let Some(failed) = [tests, code].iter().find(|o| o.error.is_some()) {
            return Some(format!("{} failed", failed.name));
        }
        if test_files(tests).is_empty() {
            return Some(if self.has_inner_tests(tests) {
                "tests are inside code files".into()
            } else {
                format!("{} added no test files", tests.name)
            });
        }
        if code.patch.files.is_empty() {
            return Some(format!("{} changed nothing", code.name));
        }
        // Nobody can see which failure is new if there was one before.
        let failed = code.check.as_ref().is_some_and(|check| !check.passed);
        (failed && tests.name != code.name).then(|| format!("{} fails its own check", code.name))
    }

    /// True if the agent added or changed Rust tests in the same file as the code.
    fn has_inner_tests(&self, outcome: &Outcome) -> bool {
        // Usually the tests are the last part of a file.
        let tests = |tree: &str, file: &str| {
            let text = self.run.read(tree, file);
            let starts = ["#[cfg(test)]", "#[test]"];
            let start = starts.iter().filter_map(|start| text.find(start)).min();
            start.map(|start| text[start..].to_string())
        };
        let patch = &outcome.patch;
        let mut code = patch.kept.iter().filter(|file| file.ends_with(".rs"));
        code.any(|file| {
            let new = tests(&patch.tree, file);
            new.is_some() && new != tests(&self.run.base, file)
        })
    }

    /// Takes the result of a cross-test. It gives back an outcome that is not from a cross-test.
    pub fn take(&mut self, outcome: Outcome) -> Option<Outcome> {
        let Some(row) = self.rows.iter_mut().find(|row| row.title == outcome.name) else {
            return Some(outcome);
        };
        row.result = Some(match outcome.error {
            Some(error) => Err(first_line(&error)),
            None => outcome.check.ok_or("no check is set".into()),
        });
        None
    }

    /// Call it when no more cross-tests can start. The rows without a result were stopped.
    pub fn end(&mut self) {
        for row in &mut self.rows {
            row.result.get_or_insert(Err("stopped".into()));
        }
    }

    /// True if all four rows have a result.
    pub fn is_finished(&self) -> bool {
        !self.rows.is_empty() && self.rows.iter().all(|row| row.result.is_some())
    }

    /// True while cross-tests are still running.
    pub fn is_running(&self) -> bool {
        !self.rows.is_empty() && !self.is_finished()
    }

    /// The four cells in order (A on A, A on B, B on A, B on B), for the finish screen.
    pub fn cells(&self) -> Vec<Cell> {
        self.rows
            .iter()
            .map(|row| {
                let (result, failed, detail) = match &row.result {
                    None => ("running".into(), false, String::new()),
                    Some(Err(reason)) => ("not comparable".into(), false, reason.clone()),
                    _ if row.is_not_confirmed() => (NOT_CONFIRMED.into(), false, String::new()),
                    Some(Ok(check)) if check.passed => ("pass".into(), false, String::new()),
                    Some(Ok(check)) => (
                        "fail".into(),
                        true,
                        check.first_failure.clone().unwrap_or_default(),
                    ),
                };
                Cell {
                    tests: row.tests,
                    code: row.code,
                    result,
                    failed,
                    detail,
                }
            })
            .collect()
    }

    /// True if the tests of one agent failed on the code of the other one.
    pub fn found_difference(&self) -> bool {
        self.rows.iter().any(|row| row.failure().is_some())
    }

    /// Each failure in a mixed row in simple words, for the decision screen. The test can be
    /// wrong too, so this never says that an agent is wrong.
    pub fn explain(&self, outcomes: &[&Outcome]) -> String {
        let mut text = String::new();
        for row in &self.rows {
            if let Some(check) = row.failure() {
                let (writer, other) = (&outcomes[row.tests].name, &outcomes[row.code].name);
                let test = check.first_failure.as_deref();
                // Without a name, this is only a line of the output. The details below show it.
                let test = test.filter(|test| !test.starts_with(NO_NAME));
                let test = test.map(|test| format!(": {test}")).unwrap_or_default();
                text += &format!("{other} fails a test that {writer} wrote{test}.\n");
            }
        }
        if !text.is_empty() {
            text += "Look at both diffs and decide who is right.\n\n";
        }
        text
    }

    /// One line for each failure in a mixed row, for the decision screen.
    pub fn differences(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for row in &self.rows {
            if let Some(check) = row.failure() {
                let name = check.first_failure.as_deref().unwrap_or(NO_NAME);
                let hint = if misses_a_name(&check.output) {
                    " (may be a different name)"
                } else {
                    ""
                };
                lines.push(format!("{}: {}, {name}{hint}", row.title, check.result));
            }
        }
        if !self.rows.is_empty() && !self.is_finished() {
            lines.push("not finished yet".into());
        }
        lines
    }

    /// The table for the user. It is empty if there are no cross-tests.
    pub fn table(&self) -> String {
        if self.rows.is_empty() {
            return String::new();
        }
        let titles = self.rows.iter().map(|row| row.title.len());
        let width = titles.max().unwrap_or(0).max("Cross-tests".len());
        let line = |title: &str, result: &str, last: &str| {
            format!("{title:<width$}   {result:<20}   {last}\n")
        };
        let mut text = line("Cross-tests", "Result", "First failing test");
        for row in &self.rows {
            text += &match &row.result {
                None => line(&row.title, "not finished", "-"),
                Some(Err(reason)) => line(&row.title, "not comparable", reason),
                _ if row.is_not_confirmed() => {
                    let reason = "the output does not name a copied test";
                    line(&row.title, NOT_CONFIRMED, reason)
                }
                Some(Ok(check)) if check.passed => line(&row.title, &check.result, "-"),
                Some(Ok(check)) => {
                    let name = check.first_failure.as_deref();
                    line(&row.title, &check.result, name.unwrap_or("not found"))
                }
            };
        }
        for row in &self.rows {
            if row.failure().is_some_and(|c| misses_a_name(&c.output)) {
                text += &format!(
                    "{}: may be a different name, not a different behaviour. This is only a hint.\n",
                    row.title
                );
            }
        }
        if self.found_difference() {
            text += "A failure is a question for you, not a verdict. \
                     The tests can be wrong or too strict.\n";
        }
        text
    }

    /// The results for the history: A on A, A on B, B on A, B on B.
    pub fn results(&self) -> Vec<String> {
        let word = |row: &Row| match &row.result {
            _ if row.is_not_confirmed() => NOT_CONFIRMED,
            Some(Ok(check)) if check.passed => "pass",
            Some(Ok(_)) => "fail",
            _ => "not comparable",
        };
        self.rows.iter().map(|row| word(row).into()).collect()
    }
}

/// An error can have many lines, for example the output of a setup. The table has room for one.
fn first_line(error: &str) -> String {
    error.lines().next().unwrap_or_default().into()
}

/// The test files that an agent added or changed.
fn test_files(outcome: &Outcome) -> Vec<&str> {
    let files = outcome.patch.kept.iter().map(String::as_str);
    files.filter(|file| is_test_file(file)).collect()
}

/// Finds test files by their path. This is a guess, but it needs no settings.
pub fn is_test_file(path: &str) -> bool {
    let mut folders: Vec<&str> = path.split('/').collect();
    let name = folders.pop().unwrap_or_default();
    // A Rust file in src/ is a part of the code: it runs only if another file names it.
    if name.ends_with(".rs") && folders.contains(&"src") {
        return false;
    }
    let is_test_folder = |name: &&str| ["test", "tests", "__tests__", "testdata"].contains(name);
    let stem = Path::new(name).file_stem().unwrap_or_default();
    let stem = stem.to_str().unwrap_or_default();
    folders.iter().any(is_test_folder)
        || [".test.", ".spec."].iter().any(|part| name.contains(part))
        || ["test", "tests", "conftest"].contains(&stem)
        || stem.starts_with("test_")
        || ["_test", "_spec", "Test", "Tests"]
            .iter()
            .any(|end| stem.ends_with(end))
}

/// True if the output of a check names a test file. Test programs do this in different ways:
/// the full path, a part of the path, only the name, or a class like "shop.OrderTest".
fn names_file(output: &str, file: &str) -> bool {
    let is_end = |long: &str, short: &str| {
        let before = long.strip_suffix(short);
        before.is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    let stem = Path::new(file).file_stem().unwrap_or_default();
    let stem = stem.to_str().unwrap_or_default();
    // A name like "tests" or "index" can be anything.
    let is_test_name = is_test_file(stem) && !["test", "tests", "conftest"].contains(&stem);
    let ends = |c: char| c.is_whitespace() || "\"'`():,;".contains(c);
    output.split(ends).any(|word| {
        !word.is_empty()
            && (is_end(file, word)
                || is_end(word, file)
                || (is_test_name && word.split('.').any(|part| part == stem)))
    })
}

/// True if a check failed because something has a different name, or does not compile.
fn misses_a_name(output: &str) -> bool {
    const SIGNS: [&str; 20] = [
        // Rust
        "error[E",
        "could not compile",
        // Python
        "ImportError",
        "ModuleNotFoundError",
        "NameError",
        "AttributeError",
        // JavaScript and TypeScript
        "Cannot find module",
        "Cannot find name",
        "error TS",
        "ReferenceError",
        "is not a function",
        "has no exported member",
        "does not provide an export",
        "Failed to resolve import",
        // Go
        "undefined: ",
        "[build failed]",
        // Java, C and Ruby
        "cannot find symbol",
        "undefined reference",
        "undefined method",
        "uninitialized constant",
    ];
    SIGNS.iter().any(|sign| output.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_test_files() {
        for path in [
            "tests/race.rs",
            "crates/core/tests/common/mod.rs",
            "src/__tests__/orders.ts",
            "src/test/java/Orders.java",
            "pkg/testdata/one.json",
            "app/[id]/page.test.tsx",
            "orders.spec.js",
            "test_orders.py",
            "conftest.py",
            "shop/tests.py",
            "orders_test.go",
            "models/order_spec.rb",
            "OrderTest.java",
            "OrderTests.cs",
        ] {
            assert!(is_test_file(path), "{path}");
        }
        for path in [
            "",
            "src/main.rs",
            "src/orders/tests.rs",
            "src/tests/orders.rs",
            "src/latest.ts",
            "contest.py",
            "attestation.go",
            "testing/readme.md",
            "spec/openapi.yaml",
        ] {
            assert!(!is_test_file(path), "{path}");
        }
    }

    #[test]
    fn knows_if_the_output_names_a_test_file() {
        for (output, file) in [
            (
                "     Running tests/race.rs (target/debug/race-1f)",
                "tests/race.rs",
            ),
            ("tests/test_a.py::test_one PASSED", "tests/test_a.py"),
            ("PASS app/[id]/page.test.ts", "web/app/[id]/page.test.ts"),
            ("✓ /home/me/x/src/a.test.ts (3 tests)", "src/a.test.ts"),
            (
                "test_one (tests.test_a.Case.test_one) ... ok",
                "tests/test_a.py",
            ),
            (
                "Running shop.OrderTest",
                "src/test/java/shop/OrderTest.java",
            ),
        ] {
            assert!(names_file(output, file), "{output}");
        }
        for (output, file) in [
            ("", "tests/a.rs"),
            ("ok  \texample.com/orders\t0.01s", "orders_test.go"),
            ("PASS src/data.test.ts", "src/a.test.ts"),
            ("PASS other/a.test.ts", "src/a.test.ts"),
            ("12 tests passed", "shop/tests.py"),
            ("Running tests/race.rs", "tests/common/mod.rs"),
        ] {
            assert!(!names_file(output, file), "{output}");
        }
    }

    #[test]
    fn a_reason_is_one_line_in_the_table() {
        assert_eq!(first_line("git: one\ntwo\n"), "git: one");
        assert_eq!(first_line(""), "");
    }

    #[test]
    fn knows_a_missing_name() {
        for output in [
            "error[E0425]: cannot find function `page` in this scope",
            "E   ImportError: cannot import name 'page' from 'orders'",
            "TypeError: orders.page is not a function",
            "./orders_test.go:5:2: undefined: Page",
        ] {
            assert!(misses_a_name(output), "{output}");
        }
        for output in ["assertion `left == right` failed", "expected 2, got 1", ""] {
            assert!(!misses_a_name(output), "{output}");
        }
    }
}
