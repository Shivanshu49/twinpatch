//! Runs the setup and check commands with a time limit.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::agent::{Stop, clean, stopped};
use crate::process;

const LINES: usize = 200;

/// `first_failure` starts with this if the output has an error, but no name of a test.
pub const NO_NAME: &str = "no test name";

#[derive(Clone)]
pub struct Check {
    pub passed: bool,
    /// For people: "pass", "fail (2)" or "fail (time limit)".
    pub result: String,
    /// The last 200 lines of the output.
    pub output: String,
    /// The end of the output, up to 256 KB.
    pub text: String,
    /// The first failing test, or else the first line with an error. `None` if nothing was found.
    pub first_failure: Option<String>,
}

/// Why a command did not end by itself.
enum Reason {
    TimeLimit,
    Stopped,
}

/// Makes a shell command. Use it only for the user's own setup and check commands,
/// never for text from an agent.
pub fn shell(command: &str) -> Vec<String> {
    ["sh", "-c", command].map(String::from).to_vec()
}

/// Runs a command in `folder`, with `port` in the variable PORT. The output goes to the file `log`.
/// It returns an error if the command cannot run, or if the user stopped it.
pub async fn run(
    run: &str,
    folder: &Path,
    port: u16,
    command: &[String],
    log: &Path,
    limit: Duration,
    stop: Stop,
) -> Result<Check, String> {
    let failed = |error: std::io::Error| format!("cannot run {command:?}: {error}");
    let (program, arguments) = process::guarded(run, folder, port, command)?;
    let output = File::create(log).map_err(failed)?;
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(failed)?)
        .stderr(output)
        .process_group(0) // Its own group, so that it can be stopped with all its children.
        .spawn()
        .map_err(failed)?;
    let group = child.id().ok_or("the command ended too early")?;

    let end = tokio::select! {
        status = child.wait() => Ok(status.map_err(failed)?),
        () = tokio::time::sleep(limit) => Err(Reason::TimeLimit),
        () = stopped(stop) => Err(Reason::Stopped),
    };
    if end.is_err() {
        // First ask the programs to stop. Give them two seconds.
        process::signal_group("TERM", group).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
    // Also after a normal end: a server that a test started can still be open.
    process::signal_group("KILL", group).await;
    let _ = child.wait().await;

    let (passed, result) = match end {
        Ok(status) if status.success() => (true, "pass".to_string()),
        Ok(status) => (false, format!("fail ({})", status.code().unwrap_or(-1))),
        Err(Reason::TimeLimit) => (false, "fail (time limit)".to_string()),
        Err(Reason::Stopped) => return Err("stopped".into()),
    };
    let text = read_end(log).map_err(failed)?;
    let lines: Vec<&str> = text.lines().collect();
    Ok(Check {
        passed,
        result,
        output: lines[lines.len().saturating_sub(LINES)..].join("\n"),
        first_failure: if passed { None } else { first_failure(&lines) },
        text,
    })
}

fn read_end(log: &Path) -> std::io::Result<String> {
    let mut file = File::open(log)?;
    // The file can be very large, so read only the end of it.
    let start = file.metadata()?.len().saturating_sub(256 * 1024);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(clean(&String::from_utf8_lossy(&bytes)))
}

/// Finds the first failing test in the output of a check.
///
/// Each test program writes this in its own way, so this is a guess. It knows cargo, pytest, go,
/// jest, vitest, mocha and node.
fn first_failure(lines: &[&str]) -> Option<String> {
    // Each of these gets one line and returns the name of a test.
    let forms: [fn(&str) -> Option<&str>; 7] = [
        // cargo: "test orders::limit ... FAILED"
        |line| line.strip_prefix("test ")?.strip_suffix(" ... FAILED"),
        // pytest: "FAILED tests/test_a.py::test_limit - AssertionError"
        |line| {
            let name = line.strip_prefix("FAILED ")?.split(" - ").next()?;
            name.contains("::").then_some(name)
        },
        // go: "--- FAIL: TestLimit (0.00s)"
        |line| line.strip_prefix("--- FAIL: "),
        // jest: "● orders › limit". It also uses this sign for other things.
        |line| {
            let name = line.strip_prefix("● ")?;
            let other = ["Console", "Test suite failed to run"];
            (!other.contains(&name)).then_some(name)
        },
        // jest, vitest and node: "✕ limit (5 ms)"
        |line| line.strip_prefix(['✕', '×', '✖'])?.strip_prefix(' '),
        // node: "not ok 2 - limit". mocha: "1) limit"
        |line| {
            let (number, name) = match line.strip_prefix("not ok ") {
                Some(rest) => rest.split_once(" - ")?,
                None => line.split_once(") ")?,
            };
            number.parse::<u32>().ok().map(|_| name)
        },
        // jest and vitest: "FAIL src/orders.test.ts"
        |line| line.strip_prefix("FAIL "),
    ];
    let find = |form: &fn(&str) -> Option<&str>| lines.iter().find_map(|line| form(line.trim()));
    if let Some(name) = forms.iter().find_map(find) {
        return Some(short(without_time(name.trim())));
    }
    // A line that starts with "error" says more than a line that only contains the word.
    let find = |matches: fn(&str) -> bool| {
        let mut lines = lines.iter().map(|line| line.trim());
        lines.find(|line| matches(&line.to_lowercase()))
    };
    let error = find(|line| line.starts_with("error"))
        .or_else(|| find(|line| line.contains("error") || line.contains("fail")))?;
    Some(short(&format!("{NO_NAME}: {error}")))
}

/// Removes a time at the end, for example "limit (5 ms)" or "TestLimit (0.00s)".
fn without_time(name: &str) -> &str {
    match name.rsplit_once(" (") {
        Some((rest, time))
            if time.ends_with("s)") && time.starts_with(|c: char| c.is_ascii_digit()) =>
        {
            rest
        }
        _ => name,
    }
}

/// Cuts a very long line, so that it does not hide the rest of a table.
fn short(text: &str) -> String {
    const MAX: usize = 120;
    if text.chars().count() <= MAX {
        return text.into();
    }
    text.chars().take(MAX).chain(['…']).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(output: &str) -> Option<String> {
        first_failure(&output.lines().collect::<Vec<_>>())
    }

    #[test]
    fn finds_the_first_failing_test() {
        for (output, name) in [
            (
                "test a::one ... ok\ntest a::two ... FAILED\ntest b ... FAILED",
                "a::two",
            ),
            (
                "E  assert 1 == 2\nFAILED tests/test_a.py::test_limit[0] - assert 1 == 2",
                "tests/test_a.py::test_limit[0]",
            ),
            (
                "=== RUN TestA\n    --- FAIL: TestA/zero (0.00s)",
                "TestA/zero",
            ),
            (
                "FAIL src/a.test.ts\n  ● Console\n  ● orders › rejects limit 0\n",
                "orders › rejects limit 0",
            ),
            ("  ✓ one (2 ms)\n  ✕ two (5 ms)", "two"),
            ("ok 1 - one\nnot ok 2 - two\n", "two"),
            (
                "  1 passing\n  1) orders (old) limit\n",
                "orders (old) limit",
            ),
            (
                "FAIL src/a.test.ts\n  ● Test suite failed to run\n",
                "src/a.test.ts",
            ),
        ] {
            assert_eq!(found(output).as_deref(), Some(name), "{output}");
        }
    }

    #[test]
    fn without_a_name_it_shows_the_error() {
        let output = "warning: 1 error type is not used\n  error[E0425]: cannot find `x`\nlast";
        let expected = "no test name: error[E0425]: cannot find `x`";
        assert_eq!(found(output).as_deref(), Some(expected));
        let expected = "no test name: ./a_test.go:3: failed";
        assert_eq!(
            found("ok\n./a_test.go:3: failed").as_deref(),
            Some(expected)
        );
        assert_eq!(found("all good (1) here\n"), None);
        assert_eq!(found(""), None);
        let long = format!("test {} ... FAILED", "é".repeat(500));
        assert_eq!(found(&long).unwrap().chars().count(), 121);
    }
}
