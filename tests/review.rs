//! Tests for `twinpatch review`: `a` writes, `b` reviews.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Project, Run, assert_clean, finish, is_running, read_pids, send_signal};

const CHECK: &str = "[project]\ncheck = 'grep -q good a.txt'\n";

fn project(a: &[&str], b: &[&str], settings: &str) -> Project {
    let settings = format!("[race]\nagents = [\"a\", \"b\"]\n{settings}");
    Project::with_agents(&[("a", a), ("b", b)], &settings)
}

fn review(project: &Project, input: &str) -> Run {
    project.run(&["review", "fix the orders"], input)
}

/// The cells of a row in the table of results.
fn row(run: &Run, title: &str) -> String {
    let row = run.out.lines().find(|line| line.starts_with(title));
    let cells: Vec<&str> = row.unwrap_or_default().split_whitespace().collect();
    cells.join(" ")
}

/// `a` writes a mistake, and `b` repairs it.
fn repaired() -> Project {
    project(
        &["write:a.txt=bad\\n"],
        &[
            "need:a.txt",
            "expect:fix the orders",
            "expect:+bad",
            "expect:fail (1)",
            "say:Line 1 is wrong.\\n",
            "write:a.txt=good\\n",
            "write:b.txt=new\\n",
        ],
        CHECK,
    )
}

#[test]
fn shows_both_versions_and_applies_the_second() {
    let project = repaired();
    let run = review(&project, "y\n1\n2\ns\na\n2\n");
    assert!(run.ok, "{run:?}");
    // The reviewer sees the task, the changes and the result of the check.
    assert!(!run.out.contains("not in the prompt"), "{run:?}");
    assert!(run.out.contains("[b] Line 1 is wrong."), "{run:?}");
    // First the writer, then the reviewer.
    let place = |text: &str| run.out.find(text).unwrap_or_else(|| panic!("{text}"));
    assert!(place("[a] * check") < place("[b] * working"));

    assert_eq!(row(&run, "Tests "), "Tests fail (1) pass", "{run:?}");
    assert!(run.out.contains("a+b"), "{run:?}");
    let (before, menu) = run.out.split_once("[1] show a diff").unwrap();
    assert!(before.contains("What is different"), "{run:?}");
    assert!(before.contains("Only a+b  b.txt"), "{run:?}");
    assert!(
        !before.contains("+good"),
        "no diff without a question: {run:?}"
    );

    // [1] is the first version, [2] is all of the second one, [s] is only the review.
    assert!(menu.contains("+bad\n") && menu.contains("+good\n"));
    let suggestion = menu.rsplit("+++ b/a.txt").next().unwrap();
    assert!(suggestion.contains("-bad\n+good\n"), "{run:?}");

    assert_eq!(project.read("a.txt"), "good\n");
    assert_eq!(project.read("b.txt"), "new\n");
    // Nothing is committed, and nothing of the run is left.
    assert_eq!(project.git(&["rev-list", "--count", "HEAD"]).trim(), "2");
    assert_eq!(project.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(project.git(&["branch", "--list", "twinpatch/*"]), "");
}

#[test]
fn the_user_can_keep_the_first_version_or_none() {
    let project = repaired();
    let run = review(&project, "y\nq\n");
    assert!(run.ok && run.out.contains("Nothing was applied"), "{run:?}");
    assert_clean(&project);

    assert!(review(&project, "y\na\n1\n").ok);
    assert_eq!(project.read("a.txt"), "bad\n");
    assert!(!project.root.join("b.txt").exists());
}

#[test]
fn a_reviewer_can_suggest_nothing() {
    let project = project(&["write:a.txt=good\\n"], &["say:It is fine.\\n"], CHECK);
    let run = review(&project, "y\na\n1\n");
    assert!(run.out.contains("b suggests no changes"), "{run:?}");
    assert!(
        !run.out.contains("a+b") && !run.out.contains("[s]"),
        "{run:?}"
    );
    assert_eq!(project.read("a.txt"), "good\n");
}

#[test]
fn a_failed_review_keeps_the_first_version() {
    let project = project(&["write:a.txt=good\\n"], &["crash"], CHECK);
    let run = review(&project, "y\na\n1\n");
    assert!(run.out.contains("the review failed"), "{run:?}");
    assert_eq!(row(&run, "Tests "), "Tests pass", "{run:?}");
    assert_eq!(project.read("a.txt"), "good\n");
}

#[test]
fn without_a_first_version_the_reviewer_does_not_start() {
    let project = project(&["crash"], &["say:hello"], CHECK);
    let run = review(&project, "y\nq\n");
    assert!(!run.ok && run.err.contains("a failed"), "{run:?}");
    assert!(!run.out.contains("[b] *"), "{run:?}");
    assert_clean(&project);

    project.settings(
        &[("a", &["say:done"]), ("b", &["say:hello"])],
        "[race]\nagents = [\"a\", \"b\"]",
    );
    let run = review(&project, "y\nq\n");
    assert!(run.ok && run.out.contains("nothing to review"), "{run:?}");
    assert!(!run.out.contains("[b] *"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn asks_before_it_uses_credits() {
    let project = repaired();
    let run = review(&project, "n\n");
    assert!(run.ok && run.out.contains("credits"), "{run:?}");
    assert!(run.out.contains("a writes, b reviews"), "{run:?}");
    assert!(run.out.contains("check: grep -q good"), "{run:?}");
    assert!(!run.out.contains("] *"), "{run:?}");
    assert_clean(&project);

    // It needs two different agents and a clean project.
    project.write("new.txt", "my work");
    let run = review(&project, "y\n");
    assert!(!run.ok && !run.out.contains("] *"), "{run:?}");
    project.settings(&[("a", &[])], "[race]\nagents = [\"a\", \"a\"]");
    assert!(!review(&project, "y\n").ok);
}

#[test]
fn both_agents_ask_for_permission() {
    let project = project(&["ask:a.txt=1"], &["ask:b.txt=1"], "");
    // Yes to the writer, no to the reviewer.
    let run = review(&project, "y\ny\nn\nq\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("\n[a] ") && run.out.contains("Allow this one time?"));
    assert!(run.out.contains("b suggests no changes"), "{run:?}");
    // No answer is a "no", so there is nothing to review.
    let run = review(&project, "y\n");
    assert!(run.out.contains("nothing to review"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn files_from_the_setup_are_in_no_version() {
    let project = project(
        &["need:made.txt", "write:a.txt=1\\n"],
        &["need:made.txt", "write:b.txt=1\\n"],
        "[project]\nsetup = 'echo made >made.txt'\ncheck = 'test -e made.txt'\n",
    );
    let run = review(&project, "y\na\n2\n");
    assert_eq!(row(&run, "Tests "), "Tests pass pass", "{run:?}");
    assert_eq!(row(&run, "Files "), "Files 1 2", "{run:?}");
    assert!(!project.root.join("made.txt").exists());
}

#[test]
fn a_reviewer_cannot_change_the_terminal() {
    let project = project(&["write:a.txt=1"], &["control", "strange-file"], "");
    let run = review(&project, "y\n1\n2\ns\nq\n");
    assert!(run.ok && run.out.contains("red.txt"), "{run:?}");
    assert!(
        !run.out.contains(['\u{1b}', '\u{7}', '\u{202e}']),
        "{run:?}"
    );
}

#[test]
fn ctrl_c_stops_the_reviewer() {
    let project = project(&["write:a.txt=1"], &["hang"], "");
    let mut child = project.start(&["review", "go"]);
    let mut stdin = child.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, b"y\n").unwrap();
    let pids = read_pids(&mut child);
    send_signal("INT", child.id());
    let run = finish(child);
    drop(stdin);
    assert!(!run.ok && run.err.contains("stopped"), "{run:?}");
    assert!(pids.iter().all(|pid| !is_running(pid)));
    assert_clean(&project);
}
