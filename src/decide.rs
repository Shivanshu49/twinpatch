//! The decision screen: only the differences between the results, and what could be a risk.
//!
//! The risks are a guess from file names and changed lines. They help the user to look at the
//! right place, but "no risk was found" is not a promise.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::agent::{from_json, one_line};
use crate::cross::{Cross, is_test_file};
use crate::race::Outcome;
use crate::ui::screen::wrap;
use crate::workspace::{Patch, Run};

pub const TITLE: &str = "What is different";

/// The text fits into a terminal with 80 columns and a border.
const WIDTH: usize = 78;

/// How many names one line shows. The diff has all of them.
const NAMES: usize = 5;

/// How many dependency files twinpatch reads for each agent.
const READS: u32 = 20;

/// A diff with this number of changed lines is "very large".
const LARGE: u64 = 1000;

/// The text for the user. It has no diff, because the user asks for that.
pub fn summary(run: &Run, outcomes: &[&Outcome], cross: Option<&Cross<'_>>) -> String {
    let tests = outcomes.iter().map(|o| format!("{} {}", o.name, o.tests()));
    let tests: Vec<String> = tests.collect();
    let mut lines = vec![("Tests".to_string(), tests.join(", "))];
    for text in cross.map(Cross::differences).unwrap_or_default() {
        lines.push(("Cross-tests".into(), text));
    }
    for (index, outcome) in outcomes.iter().enumerate() {
        let others = outcomes.iter().enumerate().filter(|(i, _)| *i != index);
        let others: BTreeSet<&String> = others.flat_map(|(_, o)| &o.patch.files).collect();
        let files = outcome.patch.files.iter();
        let own: Vec<String> = files.filter(|f| !others.contains(f)).cloned().collect();
        if !own.is_empty() {
            lines.push((format!("Only {}", outcome.name), list(&own)));
        }
    }
    let before = lines.len();
    for outcome in outcomes {
        for risk in risks(run, &outcome.patch) {
            lines.push((format!("Risk of {}", outcome.name), risk));
        }
    }
    if lines.len() == before {
        let text = "No risk was found. This is a guess from file names and changed lines.";
        lines.push(("Risk".into(), text.into()));
    }

    let width = lines.iter().map(|(title, _)| title.len()).max();
    let width = width.unwrap_or(0) + 2;
    let mut text = cross
        .map(|cross| cross.explain(outcomes))
        .unwrap_or_default();
    let mut last = "";
    for (title, value) in &lines {
        // The same title comes only one time.
        let shown = if title == last { "" } else { title };
        // A long value continues in the same column.
        let value = wrap(value, WIDTH.saturating_sub(width)).join(&format!("\n{:width$}", ""));
        text += &format!("{shown:<width$}{value}\n");
        last = title;
    }
    text
}

/// The first names. They come from an agent, so they are cleaned here.
fn list(names: &[String]) -> String {
    let first: Vec<String> = names
        .iter()
        .take(NAMES)
        .map(|name| one_line(name))
        .collect();
    let text = first.join(", ");
    match names.len().saturating_sub(NAMES) {
        0 => text,
        more => format!("{text} and {more} more"),
    }
}

/// What the user should look at. Each line is one kind of risk.
fn risks(run: &Run, patch: &Patch) -> Vec<String> {
    const KINDS: [&str; 9] = [
        "new dependency",
        "changed dependency file",
        "deleted test file",
        "fewer tests",
        "skipped test",
        "CI",
        "lock file",
        "config",
        "very large diff",
    ];
    let mut found: Vec<(&str, String)> = Vec::new();
    let mut reads = 0;
    let kept: BTreeSet<&str> = patch.kept.iter().map(String::as_str).collect();
    for file in &patch.files {
        let name = file.rsplit('/').next().unwrap_or_default();
        let mut kind = file_kind(file);
        if is_dependency_file(name) {
            // ponytail: each read starts git, so many files would block the screen. The rest is
            // only "changed". If this is not enough, read all files with one `git cat-file --batch`.
            reads += 1;
            let names = |tree: &str| {
                let content = (reads <= READS).then(|| run.read(tree, file))?;
                dependencies(name, &content)
            };
            match (names(&run.base), names(&patch.tree)) {
                (Some(old), Some(new)) => {
                    for dependency in new.difference(&old) {
                        found.push(("new dependency", format!("{dependency} ({file})")));
                        kind = None;
                    }
                }
                _ => kind = Some("changed dependency file"),
            }
        }
        found.extend(kind.map(|kind| (kind, file.clone())));
        if is_test_file(file) && !kept.contains(file.as_str()) {
            found.push(("deleted test file", file.clone()));
        }
    }
    for change in changes(&patch.text, &patch.files) {
        let is_rust = change.file.ends_with(".rs");
        let is_deleted = !kept.contains(change.file);
        if is_deleted || !(is_rust || is_test_file(change.file)) {
            continue;
        }
        if change.grows(|line| is_skip(line, is_rust)) {
            found.push(("skipped test", change.file.into()));
        }
        if change.shrinks(is_test_start) {
            found.push(("fewer tests", change.file.into()));
        }
    }
    if patch.added + patch.removed >= LARGE {
        let size = format!("+{} -{}", patch.added, patch.removed);
        found.push(("very large diff", size));
    }
    let line = |kind: &&str| {
        let names = found.iter().filter(|(k, _)| k == kind);
        let names: Vec<String> = names.map(|(_, name)| name.clone()).collect();
        (!names.is_empty()).then(|| format!("{kind}: {}", list(&names)))
    };
    KINDS.iter().filter_map(line).collect()
}

/// The changed lines of one file.
struct Change<'a> {
    file: &'a str,
    added: Vec<&'a str>,
    removed: Vec<&'a str>,
}

impl Change<'_> {
    fn count(lines: &[&str], matches: impl Fn(&str) -> bool) -> usize {
        lines.iter().filter(|line| matches(line.trim())).count()
    }

    fn grows(&self, matches: impl Fn(&str) -> bool) -> bool {
        Self::count(&self.added, &matches) > Self::count(&self.removed, &matches)
    }

    fn shrinks(&self, matches: impl Fn(&str) -> bool) -> bool {
        Self::count(&self.added, &matches) < Self::count(&self.removed, &matches)
    }
}

/// Splits the text of a diff into files. git has the same order in the diff and in `files`.
/// The names in the text are not used, because git writes some of them in a different form.
fn changes<'a>(diff: &'a str, files: &'a [String]) -> Vec<Change<'a>> {
    let mut all: Vec<Change> = Vec::new();
    let mut in_code = false;
    for line in diff.lines() {
        // A line of code always starts with "+", "-" or a space.
        if line.starts_with("diff --git ") {
            all.push(Change {
                file: files.get(all.len()).map_or("", String::as_str),
                added: Vec::new(),
                removed: Vec::new(),
            });
            in_code = false;
        } else if line.starts_with("@@") {
            in_code = true;
        } else if let (true, Some(change)) = (in_code, all.last_mut()) {
            if let Some(added) = line.strip_prefix('+') {
                change.added.push(added);
            } else if let Some(removed) = line.strip_prefix('-') {
                change.removed.push(removed);
            }
        }
    }
    all
}

/// True for a line that starts a test.
fn is_test_start(line: &str) -> bool {
    const STARTS: [&str; 12] = [
        "#[test]",
        "#[tokio::test",
        "def test_",
        "async def test_",
        "func Test",
        "it(",
        "test(",
        "it.each",
        "test.each",
        "it \"",
        "it '",
        "@Test",
    ];
    STARTS.iter().any(|start| line.starts_with(start))
}

/// True for a line that turns tests off. ".only(" turns off all other tests.
fn is_skip(line: &str, is_rust: bool) -> bool {
    const SIGNS: [&str; 11] = [
        ".skip(",
        ".only(",
        ".todo(",
        "xit(",
        "xtest(",
        "xdescribe(",
        "mark.skip",
        "unittest.skip",
        ".Skip(",
        "@Disabled",
        "@Ignore",
    ];
    if is_rust {
        // Rust uses ".skip(" for lists.
        return line.starts_with("#[ignore");
    }
    SIGNS.iter().any(|sign| line.contains(sign))
}

/// Finds files that change how the project is built, tested or configured.
fn file_kind(file: &str) -> Option<&'static str> {
    let name = file.rsplit('/').next().unwrap_or_default();
    let starts = |starts: &[&str], text: &str| starts.iter().any(|start| text.starts_with(start));
    let ends = |ends: &[&str]| ends.iter().any(|end| name.ends_with(end));

    let folders = [
        ".github/workflows/",
        ".github/actions/",
        ".circleci/",
        ".buildkite/",
    ];
    let ci = [
        ".gitlab-ci.yml",
        ".travis.yml",
        ".drone.yml",
        "Jenkinsfile",
        "azure-pipelines.yml",
        "bitbucket-pipelines.yml",
    ];
    if starts(&folders, file) || ci.contains(&name) {
        return Some("CI");
    }
    let locks = ["go.sum", "npm-shrinkwrap.json", "bun.lockb"];
    if ends(&[".lock", "-lock.json", "-lock.yaml"]) || locks.contains(&name) {
        return Some("lock file");
    }
    let configs = [
        "tsconfig",
        "jsconfig",
        "Dockerfile",
        "docker-compose",
        "Makefile",
    ];
    let is_config = file.split('/').any(|part| part.starts_with('.'))
        || is_dependency_file(name)
        || name.contains(".config.")
        || ends(&[".toml", ".ini", ".cfg", ".conf"])
        || starts(&configs, name);
    is_config.then_some("config")
}

/// True if a change in this file means that other packages must be installed.
pub fn needs_install(file: &str) -> bool {
    is_dependency_file(file.rsplit('/').next().unwrap_or_default())
        || file_kind(file) == Some("lock file")
}

fn is_dependency_file(name: &str) -> bool {
    const FILES: [&str; 15] = [
        "package.json",
        "Cargo.toml",
        "pyproject.toml",
        "go.mod",
        // twinpatch cannot read the names in these.
        "Gemfile",
        "Pipfile",
        "composer.json",
        "setup.py",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "Package.swift",
        "mix.exs",
        "pubspec.yaml",
        "environment.yml",
    ];
    FILES.contains(&name) || is_requirements(name) || name.ends_with(".csproj")
}

fn is_requirements(name: &str) -> bool {
    name.starts_with("requirements") && name.ends_with(".txt")
}

/// The parts of package.json with dependencies.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct NodePackage {
    dependencies: std::collections::BTreeMap<String, IgnoredAny>,
    dev_dependencies: std::collections::BTreeMap<String, IgnoredAny>,
    peer_dependencies: std::collections::BTreeMap<String, IgnoredAny>,
    optional_dependencies: std::collections::BTreeMap<String, IgnoredAny>,
}

/// The names of all dependencies in a file. `None` means that twinpatch cannot read them.
fn dependencies(name: &str, content: &str) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    match name {
        // The file is new, so there was nothing before. Or it is deleted.
        _ if content.trim().is_empty() => {}
        "package.json" => {
            let package: NodePackage = from_json(content).ok()?;
            names.extend(package.dependencies.into_keys());
            names.extend(package.dev_dependencies.into_keys());
            names.extend(package.peer_dependencies.into_keys());
            names.extend(package.optional_dependencies.into_keys());
        }
        "Cargo.toml" | "pyproject.toml" => toml_names(&content.parse().ok()?, &mut names),
        "go.mod" => {
            for line in content.lines() {
                let line = line.trim();
                let mut words = line.strip_prefix("require ").unwrap_or(line).split(' ');
                if let (Some(module), Some(version)) = (words.next(), words.next())
                    && module.contains('.')
                    && version.starts_with('v')
                {
                    names.insert(module.into());
                }
            }
        }
        _ if is_requirements(name) => names.extend(content.lines().filter_map(python_name)),
        _ => return None,
    }
    Some(names)
}

/// Finds the tables and lists with dependencies, for example [target.x.dev-dependencies].
fn toml_names(table: &toml::Table, names: &mut BTreeSet<String>) {
    let add_list = |list: &[toml::Value], names: &mut BTreeSet<String>| {
        let texts = list.iter().filter_map(toml::Value::as_str);
        names.extend(texts.filter_map(python_name));
    };
    for (key, value) in table {
        let is_list = key.ends_with("dependencies") || key == "dependency-groups";
        match value {
            toml::Value::Array(list) if is_list => add_list(list, names),
            toml::Value::Table(inner) if is_list => {
                for (name, value) in inner {
                    match value {
                        // A group in pyproject.toml, for example dev = ["pytest"].
                        toml::Value::Array(list) => add_list(list, names),
                        _ => {
                            names.insert(name.clone());
                        }
                    }
                }
            }
            toml::Value::Table(inner) => toml_names(inner, names),
            _ => {}
        }
    }
}

/// The name in a line like "requests[socks]>=2.0".
fn python_name(line: &str) -> Option<String> {
    let line = line.trim();
    let end = line.find(|c: char| !(c.is_alphanumeric() || "-_.".contains(c)));
    let name = &line[..end.unwrap_or(line.len())];
    // A line can also be an option like "-r other.txt" or a comment.
    name.starts_with(char::is_alphanumeric)
        .then(|| name.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(file: &str, content: &str) -> Vec<String> {
        let names = dependencies(file, content).unwrap();
        names.into_iter().collect()
    }

    #[test]
    fn reads_dependencies() {
        let package = r#"{"name":"x","scripts":{"test":"t"},"dependencies":{"b":"1"},
                          "devDependencies":{"a":{"x":1}}}"#;
        assert_eq!(names("package.json", package), ["a", "b"]);
        let cargo = "[package]\nname='x'\n[dependencies]\na='1'\nb={version='1'}\n\
                     [dependencies.c]\nversion='1'\n[target.'cfg(unix)'.dev-dependencies]\nd='1'\n\
                     [workspace.dependencies]\ne='1'";
        assert_eq!(names("Cargo.toml", cargo), ["a", "b", "c", "d", "e"]);
        let python = "[project]\ndependencies=['Flask>=2','x[y]==1']\n\
                      [project.optional-dependencies]\ndev=['pytest']\n\
                      [dependency-groups]\nlint=['ruff']\n\
                      [tool.poetry.group.dev.dependencies]\nblack='*'";
        let expected = ["black", "flask", "pytest", "ruff", "x"];
        assert_eq!(names("pyproject.toml", python), expected);
        let go = "module example.com/me\n\ngo 1.22\nrequire a.com/one v1.0.0\nrequire (\n\
                  \tb.com/two v0.1.0 // indirect\n)";
        assert_eq!(names("go.mod", go), ["a.com/one", "b.com/two"]);
        let text = "# comment\n-r other.txt\nflask==1 ; python_version > '3'\n";
        assert_eq!(names("requirements-dev.txt", text), ["flask"]);

        assert!(names("package.json", "").is_empty());
        assert_eq!(dependencies("package.json", "{broken"), None);
        assert_eq!(dependencies("Cargo.toml", "= broken"), None);
        assert_eq!(dependencies("pom.xml", "<x/>"), None);
        // An agent can write a file that is made to crash a reader.
        let deep = format!("[{}a]\nx=1", "a.".repeat(2_000_000));
        dependencies("Cargo.toml", &deep);
    }

    #[test]
    fn knows_kinds_of_files() {
        for (file, kind) in [
            (".github/workflows/ci.yml", Some("CI")),
            ("sub/.gitlab-ci.yml", Some("CI")),
            ("web/pnpm-lock.yaml", Some("lock file")),
            ("Cargo.lock", Some("lock file")),
            ("web/vite.config.ts", Some("config")),
            ("twinpatch.toml", Some("config")),
            (".env.example", Some("config")),
            ("package.json", Some("config")),
            ("src/config.rs", None),
            ("src/orders.ts", None),
            ("docs/tsconfig-guide/readme.md", None),
        ] {
            assert_eq!(file_kind(file), kind, "{file}");
        }
    }

    #[test]
    fn reads_the_changed_lines_of_each_file() {
        // The removed line looks like a header, but it is inside the code.
        let diff = "diff --git a/src/a b.rs b/src/a b.rs\n--- a/src/a b.rs\n+++ b/src/a b.rs\n\
                    @@ -1,2 +1 @@\n--- one\n+two\n context\n\
                    diff --git a/x b/x\nBinary files differ\n";
        let files = ["src/a b.rs", "x"].map(String::from);
        let changes = changes(diff, &files);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].file, "src/a b.rs");
        assert_eq!(changes[0].removed, ["-- one"]);
        assert_eq!(changes[0].added, ["two"]);
        assert!(changes[1].file == "x" && changes[1].added.is_empty());
        assert_eq!(super::changes("diff --git a/", &[])[0].file, "");
    }

    #[test]
    fn a_skip_in_rust_is_only_ignore() {
        assert!(is_skip("#[ignore = \"slow\"]", true));
        assert!(!is_skip("for line in lines.skip(1) {", true));
        assert!(is_skip("it.skip('works', () => {", false));
        assert!(is_skip("t.Skip(\"later\")", false));
    }
}
