//! Cross-tests in a race: the tests of one agent run on the code of the other one.
#![allow(clippy::unwrap_used)]
mod common;

use std::io::{Read, Write};
use std::process::Child;

use common::{Project, Run, assert_clean, finish, is_running, send_signal, wait_until};

/// Names and runs each script in tests/ and stops at the first one that fails. It writes the name
/// of that test in the same way as `cargo test`.
const CHECK: &str = r#"check = 'for t in tests/*.sh; do echo "run $t"; sh "$t" || { echo "test $t ... FAILED"; exit 1; }; done'"#;

/// `a` and `b` give different text to app.txt. The test of `a` accepts only its own text.
const A: &[&str] = &[
    "write:app.txt=new\\n",
    "write:tests/a_test.sh=grep -q new app.txt\\n",
];
const B: &[&str] = &[
    "write:app.txt=other\\n",
    "write:tests/b_test.sh=test -f app.txt\\n",
];

/// A project with app.txt and one old test. The old test wants the text "old" or "new".
fn project(a: &[&str], b: &[&str], settings: &str) -> Project {
    let project = Project::new();
    project.write("app.txt", "old\n");
    project.write("tests/old_test.sh", "test -f app.txt\n");
    let settings = format!("[race]\nagents = [\"a\", \"b\"]\n[project]\n{settings}");
    project.settings(&[("a", a), ("b", b)], &settings);
    project
}

fn race(a: &[&str], b: &[&str]) -> Run {
    let project = project(a, b, CHECK);
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.ok, "{run:?}");
    assert_clean(&project);
    run
}

/// The result and the last column of one row, for example `row(&run, "a", "b")`.
fn row(run: &Run, tests: &str, code: &str) -> (String, String) {
    let title = format!("{tests} tests on {code}  ");
    let line = run.out.lines().find(|line| line.starts_with(&title));
    let line = line.unwrap_or_else(|| panic!("no row {title}: {run:?}"));
    let (result, last) = line[title.len()..].trim().split_once("  ").unwrap();
    (result.to_string(), last.trim().to_string())
}

fn pair(result: &str, last: &str) -> (String, String) {
    (result.into(), last.into())
}

const HINT: &str = "may be a different name, not a different behaviour";

fn history(project: &Project) -> String {
    let file = project.base.join("data/twinpatch/history.jsonl");
    std::fs::read_to_string(file).unwrap_or_default()
}

#[test]
fn shows_all_four_rows_and_the_first_failing_test() {
    let run = race(A, B);
    assert_eq!(row(&run, "a", "a"), pair("pass", "-"));
    assert_eq!(row(&run, "a", "b"), pair("fail (1)", "tests/a_test.sh"));
    assert_eq!(row(&run, "b", "a"), pair("pass", "-"));
    assert_eq!(row(&run, "b", "b"), pair("pass", "-"));
    assert!(run.out.contains("a question for you, not a verdict"));
    assert!(!run.out.contains(HINT), "{run:?}");
    // The start question says what a cross-test needs.
    assert!(run.out.contains("--no-cross"), "{run:?}");
    // Nobody picked a result, so there is none.
    assert!(run.out.contains("Nothing was applied"), "{run:?}");
}

#[test]
fn an_old_test_that_the_other_agent_updated_stays_updated() {
    // `b` changes a behaviour and updates the old test for it. `a` does not touch that test.
    let project = project(
        &["write:tests/a_test.sh=test -f app.txt\\n"],
        &[
            "write:app.txt=changed\\n",
            "write:tests/old_test.sh=grep -q changed app.txt\\n",
        ],
        CHECK,
    );
    project.write("tests/old_test.sh", "grep -q old app.txt\n");
    project.commit();
    let run = project.run(&["race", "go"], "y\nq\n");
    assert_eq!(row(&run, "a", "b"), pair("pass", "-"), "{run:?}");
    // The other way round it is a real difference: `a` kept the old behaviour.
    assert_eq!(row(&run, "b", "a"), pair("fail (1)", "tests/old_test.sh"));
}

#[test]
fn with_the_same_path_the_file_of_the_tester_wins() {
    let run = race(
        &[A[0], "write:tests/x_test.sh=grep -q new app.txt\\n"],
        &[B[0], "write:tests/x_test.sh=grep -q other app.txt\\n"],
    );
    assert_eq!(row(&run, "a", "b"), pair("fail (1)", "tests/x_test.sh"));
    assert_eq!(row(&run, "b", "a"), pair("fail (1)", "tests/x_test.sh"));
    let simple = "b fails a test that a wrote: tests/x_test.sh.\n\
                  a fails a test that b wrote: tests/x_test.sh.\n\
                  Look at both diffs and decide who is right.\n";
    assert!(run.out.contains(simple), "{run:?}");
}

#[test]
fn without_new_tests_nothing_runs() {
    let run = race(A, &[B[0]]);
    let reason = pair("not comparable", "b added no test files");
    assert_eq!(row(&run, "b", "a"), reason);
    assert_eq!(row(&run, "b", "b"), reason);
    assert!(!run.out.contains("[b tests on a]"), "{run:?}");

    // Deleting an old test does not add one.
    let project = project(&["delete:tests/old_test.sh"], &[B[0]], "check = 'true'");
    let run = project.run(&["race", "go"], "y\nq\n");
    let reason = pair("not comparable", "a added no test files");
    assert_eq!(row(&run, "a", "b"), reason, "{run:?}");
}

#[test]
fn a_pass_without_a_sign_of_the_copied_test_is_not_confirmed() {
    // This check never says which tests it runs, so maybe it did not run the copied one.
    let project = project(A, B, "check = 'echo all good'");
    let run = project.run(&["race", "go"], "y\nq\n");
    let reason = pair(
        "pass (not confirmed)",
        "the output does not name a copied test",
    );
    assert_eq!(row(&run, "a", "b"), reason, "{run:?}");
    assert_eq!(row(&run, "b", "a"), reason, "{run:?}");
    // Nothing was copied here.
    assert_eq!(row(&run, "a", "a"), pair("pass", "-"));
    let history = history(&project);
    let cross = r#""cross":["pass","pass (not confirmed)","pass (not confirmed)","pass"]"#;
    assert!(history.contains(cross), "{history}");
}

#[test]
fn code_that_fails_its_own_check_is_not_comparable() {
    let run = race(A, &[B[0], "write:tests/b_test.sh=exit 1\\n"]);
    let reason = pair("not comparable", "b fails its own check");
    assert_eq!(row(&run, "a", "b"), reason);
    assert_eq!(row(&run, "b", "b"), pair("fail (1)", "tests/b_test.sh"));
    // `a` passes its own check, so this direction still says something.
    assert_eq!(row(&run, "b", "a"), pair("fail (1)", "tests/b_test.sh"));
}

#[test]
fn an_agent_without_a_result_is_not_comparable() {
    let run = race(A, &["crash"]);
    assert_eq!(row(&run, "a", "a"), pair("pass", "-"));
    for (tests, code) in [("a", "b"), ("b", "a"), ("b", "b")] {
        let reason = pair("not comparable", "b failed");
        assert_eq!(row(&run, tests, code), reason, "{run:?}");
    }
    let run = race(A, &["say:nothing to do"]);
    let reason = pair("not comparable", "b changed nothing");
    assert_eq!(row(&run, "a", "b"), reason);
}

#[test]
fn needs_a_check_command() {
    let project = project(A, B, "");
    let run = project.run(&["race", "go"], "y\nq\n");
    let reason = pair("not comparable", "no check is set");
    assert_eq!(row(&run, "a", "b"), reason, "{run:?}");
}

#[test]
fn rust_tests_inside_code_files_have_their_own_reason() {
    let code = "pub fn one() {}\\n";
    let tests = "#[cfg(test)]\\nmod tests {\\n    #[test]\\n    fn works() {}\\n}\\n";
    let a = format!("write:src/lib.rs={code}{tests}");
    let b = format!("write:src/old.rs=pub fn two() {{}}\\n{tests}");
    let project = project(&[&a], &[&b], "check = 'true'");
    // `b` changes only the code above the old tests, so it added no tests.
    let old = format!("{code}{tests}").replace("\\n", "\n");
    project.write("src/old.rs", &old);
    project.commit();
    let run = project.run(&["race", "go"], "y\nq\n");
    let inside = pair("not comparable", "tests are inside code files");
    assert_eq!(row(&run, "a", "b"), inside, "{run:?}");
    let none = pair("not comparable", "b added no test files");
    assert_eq!(row(&run, "b", "a"), none, "{run:?}");
}

#[test]
fn gives_a_hint_about_a_missing_name() {
    let test = "grep -q new app.txt || { echo \"NameError: name 'x' is not defined\"; exit 1; }";
    let test = format!("write:tests/a_test.sh={}\\n", test.replace('\'', ""));
    let run = race(&[A[0], &test], B);
    // It is only a hint, so the result is still "fail".
    assert_eq!(row(&run, "a", "b"), pair("fail (1)", "tests/a_test.sh"));
    let hint = run.out.lines().find(|line| line.contains(HINT));
    assert!(hint.unwrap().starts_with("a tests on b"), "{run:?}");
}

#[test]
fn test_files_that_do_not_fit_are_not_comparable() {
    // "lib" is a folder for one agent and a file for the other one.
    let project = project(
        &["write:lib/tests/a.sh=true\\n"],
        &["write:lib=code\\n", B[1]],
        "check = 'test -f app.txt && ls tests'",
    );
    let run = project.run(&["race", "go"], "y\nq\n");
    let (result, reason) = row(&run, "a", "b");
    assert_eq!(result, "not comparable", "{run:?}");
    assert!(reason.contains("lib/tests/a.sh"), "{reason}");
    assert_eq!(row(&run, "b", "a"), pair("pass", "-"));
    assert_clean(&project);
}

#[test]
fn copying_never_follows_a_link() {
    let project = Project::new();
    let outside = project.base.join("outside");
    std::fs::create_dir_all(outside.join("tests")).unwrap();
    std::fs::write(outside.join("file"), "mine\n").unwrap();
    // `b` puts links where `a` has a test file and a folder.
    let file = format!("link:tests/x_test.sh={}/file", outside.display());
    let folder = format!("link:more={}", outside.display());
    let settings = "[race]\nagents = [\"a\", \"b\"]\n[project]\ncheck = 'ls tests'";
    let a: &[&str] = &["write:tests/x_test.sh=true\\n"];
    project.write("tests/old_test.sh", "true\n");
    project.settings(&[("a", a), ("b", &[&file])], settings);
    let run = project.run(&["race", "go"], "y\nq\n");
    assert_eq!(row(&run, "a", "b"), pair("pass", "-"), "{run:?}");
    assert_eq!(std::fs::read(outside.join("file")).unwrap(), b"mine\n");

    let a: &[&str] = &["write:more/tests/x.sh=true\\n"];
    project.settings(&[("a", a), ("b", &[&folder])], settings);
    let run = project.run(&["race", "go"], "y\nq\n");
    assert_eq!(row(&run, "a", "b").0, "not comparable", "{run:?}");
    assert!(!outside.join("tests/x.sh").exists());
}

#[test]
fn copies_a_link_as_a_link() {
    let project = Project::new();
    let (target, links) = (project.base.join("target"), project.base.join("links"));
    std::fs::write(&target, "true\n").unwrap();
    let link = format!("link:tests/x_test.sh={}", target.display());
    let settings = format!(
        "[race]\nagents = [\"a\", \"b\"]\n[project]\n\
         check = 'readlink tests/x_test.sh >>{}; ls tests'",
        links.display()
    );
    project.write("tests/old_test.sh", "true\n");
    project.settings(&[("a", &[&link]), ("b", &[B[0]])], &settings);
    let run = project.run(&["race", "go"], "y\nq\n");
    assert_eq!(row(&run, "a", "b"), pair("pass", "-"), "{run:?}");
    // One time in the race, and one time in the cross-test.
    let expected = format!("{0}\n{0}\n", target.display());
    assert_eq!(std::fs::read_to_string(links).unwrap(), expected);
}

#[test]
fn setup_runs_after_the_code_is_there() {
    // Like `npm ci`: the installed packages must fit to the list of packages.
    let project = project(
        &["write:tests/a_test.sh=cmp list.txt installed.txt\\n"],
        &["write:list.txt=two\\n", "write:installed.txt=two\\n"],
        &format!("setup = 'cp list.txt installed.txt'\n{CHECK}"),
    );
    project.write("list.txt", "one\n");
    project.write(".gitignore", "installed.txt\n");
    project.commit();
    let run = project.run(&["race", "go"], "y\nq\n");
    assert_eq!(row(&run, "a", "a"), pair("pass", "-"), "{run:?}");
    assert_eq!(row(&run, "a", "b"), pair("pass", "-"), "{run:?}");
}

#[test]
fn a_setup_that_fails_is_not_comparable() {
    let project = project(
        &["write:tests/a_test.sh=true\\n"],
        &["write:broken.txt=1\\n"],
        &format!("setup = 'test ! -f broken.txt'\n{CHECK}"),
    );
    let run = project.run(&["race", "go"], "y\nq\n");
    let reason = pair("not comparable", "setup: fail (1)");
    assert_eq!(row(&run, "a", "b"), reason, "{run:?}");
}

#[test]
fn no_cross_turns_it_off() {
    let project = project(A, B, CHECK);
    let run = project.run(&["race", "--no-cross", "go"], "y\na\n2\n");
    assert!(run.ok, "{run:?}");
    assert!(!run.out.to_lowercase().contains("cross"), "{run:?}");
    assert!(!run.out.contains("tests on"), "{run:?}");
    assert!(!history(&project).contains("cross"), "{run:?}");
}

const QUESTION: &str = "Did the cross-tests change your choice?";

#[test]
fn asks_about_the_choice_and_counts_the_answers() {
    let project = project(A, B, CHECK);
    for (input, answer) in [
        ("y\na\n2\ny\n", Some("true")),
        ("y\na\n1\nn\n", Some("false")),
        // No answer is not a "no".
        ("y\na\n1\n", None),
    ] {
        let run = project.run(&["race", "secret-prompt"], input);
        assert!(run.ok && run.out.contains(QUESTION), "{run:?}");
        project.git(&["reset", "-q", "--hard"]);
        project.git(&["clean", "-fdq"]);
        let history = history(&project);
        let line = history.lines().last().unwrap();
        assert!(
            line.contains(r#""cross":["pass","fail","pass","pass"]"#),
            "{line}"
        );
        // Names of tests and their output are not saved.
        assert!(!line.contains("a_test") && !line.contains("fail ("));
        match answer {
            Some(answer) => {
                let field = format!("\"cross_changed_choice\":{answer}");
                assert!(line.contains(&field), "{line}");
            }
            None => assert!(!line.contains("cross_changed_choice"), "{line}"),
        }
    }
    let stats = project.run(&["stats"], "");
    let total = "Cross-tests changed your choice: 1 of 2 answers";
    assert!(stats.out.contains(total), "{stats:?}");
}

#[test]
fn does_not_ask_without_a_reason() {
    // Both mixed rows pass.
    let project_1 = project(&["write:tests/a_test.sh=true\\n"], B, CHECK);
    let run = project_1.run(&["race", "go"], "y\na\n1\n");
    assert!(run.ok && !run.out.contains(QUESTION), "{run:?}");
    // One fails, but the user keeps no result.
    let project_2 = project(A, B, CHECK);
    let run = project_2.run(&["race", "go"], "y\nq\n");
    assert!(run.ok && !run.out.contains(QUESTION), "{run:?}");
    assert!(history(&project_2).contains("\"winner\":null"));
    let stats = project_2.run(&["stats"], "");
    assert!(!stats.out.contains("Cross-tests"), "{stats:?}");
}

/// Reads the output until `text` appears.
fn wait_for(child: &mut Child, text: &str) {
    let (mut seen, mut byte) = (Vec::new(), [0]);
    while !seen.ends_with(text.as_bytes()) {
        let size = child.stdout.as_mut().unwrap().read(&mut byte).unwrap();
        assert!(size > 0, "{}", String::from_utf8_lossy(&seen));
        seen.push(byte[0]);
    }
}

#[test]
fn ctrl_c_stops_a_cross_test() {
    let place = Project::new();
    let pid = place.base.join("pid");
    // On the code of `b`, this test does not end by itself.
    let test = format!(
        "write:tests/a_test.sh=test -f mine || {{ echo $$ >{}; sleep 60; }}\\n",
        pid.display()
    );
    let project = project(&["write:mine=1", &test], B, CHECK);
    let mut child = project.start(&["race", "go"]);
    child.stdin.as_mut().unwrap().write_all(b"y\n").unwrap();
    let written = || std::fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n'));
    wait_until("the cross-test runs", written);
    let stdin = child.stdin.take();
    send_signal("INT", child.id());
    let run = finish(child);
    drop(stdin);
    assert!(!run.ok && run.err.contains("stopped"), "{run:?}");
    assert!(!is_running(std::fs::read_to_string(&pid).unwrap().trim()));
    assert_clean(&project);
}

#[test]
fn ctrl_c_at_the_last_question_keeps_the_result() {
    let project = project(A, B, CHECK);
    let mut child = project.start(&["race", "go"]);
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"y\na\n1\n").unwrap();
    wait_for(&mut child, QUESTION);
    let stdin = child.stdin.take();
    send_signal("INT", child.id());
    let run = finish(child);
    drop(stdin);
    assert!(run.ok, "{run:?}");
    assert_eq!(project.read("app.txt"), "new\n");
    assert!(history(&project).contains("\"winner\":\"a\""));
    project.git(&["add", "-A"]);
    project.git(&["reset", "-q", "--hard"]);
    assert_clean(&project);
}
