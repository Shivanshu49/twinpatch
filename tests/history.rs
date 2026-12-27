//! Tests for the history, the reported cost and `stats`.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Project, assert_clean, finish, read_pids, send_signal};

const SETTINGS: &str = "[race]\nagents = [\"a\", \"b\"]\n[project]\ncheck = 'test -f a.txt'\n";

fn project(settings: &str) -> Project {
    let a: &[&str] = &["cost:0.1", "write:a.txt=secret-code\\n", "cost:0.42"];
    let b: &[&str] = &["write:b.txt=1\\n"];
    Project::with_agents(&[("a", a), ("b", b)], &format!("{SETTINGS}{settings}"))
}

fn history(project: &Project) -> String {
    let file = project.base.join("data/twinpatch/history.jsonl");
    std::fs::read_to_string(file).unwrap_or_default()
}

/// Runs a race and applies the result of agent 1 or 2. Then it removes the changes again.
fn race(project: &Project, winner: &str) {
    let run = project.run(&["race", "secret-prompt"], &format!("y\na\n{winner}\n"));
    assert!(run.ok, "{run:?}");
    project.git(&["add", "-A"]);
    project.git(&["reset", "-q", "--hard"]);
}

#[test]
fn shows_reported_cost_and_never_guesses() {
    let project = project("");
    let run = project.run(&["race", "go"], "y\nq\n");
    let row = run.out.lines().find(|line| line.starts_with("Cost"));
    let row: Vec<&str> = row.unwrap().split_whitespace().collect();
    // The cost is the total of the session, so the last number counts.
    assert_eq!(row, ["Cost", "$0.42", "not", "reported"], "{run:?}");
}

#[test]
fn a_wrong_cost_is_not_reported() {
    let project = Project::with_agents(&[("a", &["cost:-5"]), ("b", &[])], SETTINGS);
    let run = project.run(&["race", "go"], "y\nq\n");
    let row = run.out.lines().find(|line| line.starts_with("Cost"));
    assert!(!row.unwrap().contains('5'), "{run:?}");
}

#[test]
fn saves_each_race_without_prompt_and_code() {
    let project = project("");
    race(&project, "1");
    assert!(project.run(&["race", "secret-prompt"], "y\nq\n").ok);
    let history = history(&project);
    let lines: Vec<&str> = history.lines().collect();
    assert_eq!(lines.len(), 2, "{history}");
    assert!(lines[0].contains("\"winner\":\"a\""), "{history}");
    assert!(lines[1].contains("\"winner\":null"), "{history}");
    assert!(lines[0].contains("0.42") && lines[0].contains("\"cost\":null"));
    assert!(!history.contains("secret"), "{history}");

    use std::os::unix::fs::PermissionsExt;
    let file = project.base.join("data/twinpatch/history.jsonl");
    let mode = std::fs::metadata(file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn saves_prompt_and_code_only_if_the_user_wants_it() {
    let project = project("[history]\nsave_prompt = true\nsave_code = true\n");
    race(&project, "1");
    let history = history(&project);
    assert!(history.contains("secret-prompt") && history.contains("secret-code"));
}

#[test]
fn does_not_save_a_race_without_a_result() {
    let project = project("");
    project.run(&["race", "go"], "n\n");
    assert_eq!(history(&project), "");

    project.settings(&[("a", &["hang"]), ("b", &["hang"])], SETTINGS);
    let mut child = project.start(&["race", "go"]);
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"y\n").unwrap();
    read_pids(&mut child);
    send_signal("INT", child.id());
    assert!(!finish(child).ok);
    assert_eq!(history(&project), "");
    assert_clean(&project);
}

#[test]
fn stats_count_wins_for_all_projects_or_one() {
    let project = project("");
    let run = project.run(&["stats"], "");
    assert!(run.ok && run.out.contains("no races"), "{run:?}");

    race(&project, "1");
    race(&project, "1");
    race(&project, "2");
    // One race from another project, and one broken line.
    let file = project.base.join("data/twinpatch/history.jsonl");
    let text = history(&project);
    let other = text.lines().next().unwrap();
    let other = other.replace(project.root.to_str().unwrap(), "/other");
    std::fs::write(&file, format!("{text}{other}\nbroken{{\n")).unwrap();

    let row = |arguments: &[&str], name: &str| {
        let run = project.run(arguments, "");
        assert!(run.ok, "{run:?}");
        assert!(run.out.contains("only a hint"), "{run:?}");
        assert!(run.err.contains("1 line"), "{run:?}");
        let line = run.out.lines().find(|line| line.starts_with(name));
        line.unwrap()
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(row(&["stats"], "a ")[..4], ["a", "4", "3", "75%"]);
    assert_eq!(row(&["stats"], "b ")[..4], ["b", "4", "1", "25%"]);
    assert_eq!(
        row(&["stats", "--project"], "a ")[..4],
        ["a", "3", "2", "67%"]
    );
    let row = row(&["stats"], "a ").join(" ");
    assert!(row.contains("4 of 4") && row.contains("$1.68"), "{row}");
}

/// The path of the history file.
fn history_file(project: &Project) -> std::path::PathBuf {
    project.base.join("data/twinpatch/history.jsonl")
}

#[test]
fn shows_who_won_before_a_race() {
    let project = project("");
    let first = project.run(&["race", "go"], "n\n");
    assert!(first.out.contains("no races in this project"), "{first:?}");

    race(&project, "1");
    race(&project, "1");
    race(&project, "2");
    let other = "{\"time\":1,\"run\":\"x\",\"project\":\"/other\",\"winner\":\"b\",\"agents\":\
                 [{\"name\":\"b\",\"finished\":true,\"check\":null,\"seconds\":1,\"files\":1,\
                 \"added\":1,\"removed\":0,\"cost\":null}]}\n";
    let three = history(&project);
    std::fs::write(history_file(&project), format!("{three}{other}")).unwrap();

    // The user sees it before the question. A race in another project does not count.
    let run = project.run(&["race", "go"], "n\n");
    let (before, _) = run.out.split_once("Start the race?").unwrap();
    assert!(before.contains("a won 2 of 3, b won 1 of 3"), "{run:?}");
    assert!(before.contains("only a hint"), "{run:?}");

    // With nine races it is still a hint. With ten it is not.
    std::fs::write(history_file(&project), three.repeat(3)).unwrap();
    let run = project.run(&["race", "go"], "n\n");
    assert!(run.out.contains("a won 6 of 9") && run.out.contains("only a hint"));
    let ten = three.repeat(3) + three.lines().next().unwrap() + "\n";
    std::fs::write(history_file(&project), ten).unwrap();
    let run = project.run(&["race", "go"], "n\n");
    assert!(run.out.contains("a won 7 of 10"), "{run:?}");
    assert!(!run.out.contains("only a hint"), "{run:?}");
}

#[test]
fn the_advice_never_picks_an_agent() {
    let project = project("");
    race(&project, "1");
    let always = history(&project).repeat(20);
    std::fs::write(history_file(&project), always).unwrap();
    // `a` always won. Still, both agents work, and the user decides.
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.out.contains("a won 20 of 20, b won 0 of 20"), "{run:?}");
    assert!(run.out.contains("[a] * working") && run.out.contains("[b] * working"));
    assert!(run.out.contains("Nothing was applied"), "{run:?}");
}

#[test]
fn a_broken_history_does_not_stop_a_race() {
    let project = project("");
    // The file is a folder, so twinpatch cannot read it.
    std::fs::create_dir_all(history_file(&project)).unwrap();
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.ok && run.err.contains("warning"), "{run:?}");
    assert!(run.out.contains("[b] * working"), "{run:?}");

    // An agent that is new in this project has no numbers yet.
    std::fs::remove_dir(history_file(&project)).unwrap();
    race(&project, "1");
    let old = history(&project).replace("\"name\":\"b\"", "\"name\":\"old\\u001b[2J\"");
    std::fs::write(history_file(&project), old + "{broken\n").unwrap();
    let run = project.run(&["race", "go"], "n\n");
    assert!(run.out.contains("a won 1 of 1, b has no races"), "{run:?}");
    assert!(!run.out.contains('\u{1b}'), "{run:?}");
}
