//! The demo with its two built-in agents, in plain text.
#![allow(clippy::unwrap_used)]
mod common;

use std::io::Read;

use common::{Project, Run, assert_clean, finish, send_signal, wait_until};

/// A project of the user. Its settings name a program that must never start.
fn project() -> Project {
    let project = Project::new();
    let text = "[race]\nagents = [\"x\", \"y\"]\n[agents.x]\ncommand = \"touch started\"\n\
                [agents.y]\ncommand = \"touch started\"\n";
    project.write("twinpatch.toml", text);
    project.write("tests/old_test.sh", "true\n");
    project.commit();
    project
}

/// The demo deleted its folder and changed nothing of the user.
fn assert_nothing_left(project: &Project) {
    let entries = std::fs::read_dir(&project.base).unwrap();
    let names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(names, ["project"], "only the project of the user stays");
    assert_clean(project);
}

fn has(run: &Run, parts: &[&str]) {
    for part in parts {
        assert!(run.out.contains(part), "{part:?} is not in\n{}", run.out);
    }
}

#[test]
fn the_demo_shows_a_full_race_and_leaves_nothing() {
    let project = project();
    let run = project.run(&["demo"], "y\ny\na\n2\n");
    assert!(run.ok, "{run:?}");
    has(
        &run,
        &[
            "Two fake agents work at the same time",
            "[fake-a] asks for permission:\nWrite the file NOTES.md",
            "Thank you. The note is there.",
            "Tests     pass                pass",
            "fake-b fails a test that fake-a wrote: rejects limit 0.\n\
             Look at both diffs and decide who is right.\n",
            "The changes of fake-b are in the demo project:\n\n  orders.sh\n  tests/two_test.sh\n",
            "Nothing is committed. In a real project, your next commands are:",
            "twinpatch race \"your task\"",
            "is deleted.",
        ],
    );
    // The demo has no real credits, and its history is deleted.
    assert!(!run.out.contains("double the credits"), "{run:?}");
    assert!(!run.out.contains("change your choice"), "{run:?}");
    assert_nothing_left(&project);
}

#[test]
fn the_user_can_say_no_everywhere() {
    let project = project();
    let run = project.run(&["demo"], "n\n");
    assert!(run.ok && !run.out.contains("working"), "{run:?}");
    assert_nothing_left(&project);

    let run = project.run(&["demo"], "y\nn\nq\n");
    assert!(run.ok, "{run:?}");
    has(
        &run,
        &[
            "OK, I continue without the note.",
            "Only fake-a  tests/zero_test.sh\n",
            "Nothing was applied. twinpatch changed nothing in the demo project",
        ],
    );
    assert_nothing_left(&project);
}

#[test]
fn a_stopped_demo_leaves_nothing() {
    let project = project();
    let mut child = project.start(&["demo"]);
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"y\n").unwrap();
    let (mut text, mut byte) = (String::new(), [0]);
    while !text.contains("asks for permission") {
        assert_eq!(child.stdout.as_mut().unwrap().read(&mut byte).unwrap(), 1);
        text.push(byte[0].into());
    }
    // A normal kill reaches only the first twinpatch, so it must stop the second one.
    send_signal("TERM", child.id());
    assert!(!finish(child).ok);
    assert_nothing_left(&project);
    let folder = project.base.to_str().unwrap().to_string();
    wait_until("all processes end", || {
        let mut ps = std::process::Command::new("ps");
        let output = ps.args(["-A", "-ww", "-o", "args="]).output().unwrap();
        !String::from_utf8_lossy(&output.stdout).contains(&folder)
    });
}

#[test]
fn the_race_of_the_demo_never_starts_another_agent() {
    // Someone can start the hidden part by hand, in a real project.
    let project = project();
    let run = project.run(&["demo", "--inside"], "y\ny\nq\n");
    has(
        &run,
        &["[fake-a] I am finished.", "[fake-b] I am finished."],
    );
    assert!(!project.root.join("started").exists());
    assert_clean(&project);

    let run = project.run(&["demo-agent", "claude"], "");
    assert!(!run.ok && run.err.contains("has no agent"), "{run:?}");
}

#[test]
fn the_demo_cross_test_fails_even_with_bsd_head() {
    let project = project();
    // On macOS, BSD `head -n 0` fails with an error instead of printing 0 lines.
    project.program(
        "head",
        r#"prev=""
for word do
  if [ "$prev" = -n ] && [ "$word" -le 0 ] 2>/dev/null; then
    echo "head: illegal line count -- $word" >&2
    exit 1
  fi
  case "$word" in
    -n0|-n-*) echo "head: illegal line count -- ${word#-n}" >&2; exit 1 ;;
  esac
  prev=$word
done
PATH="$REAL" exec head "$@""#,
    );
    let run = project.run(&["demo"], "y\ny\nq\n");
    assert!(run.ok, "{run:?}");
    has(
        &run,
        &[
            "Tests     pass                pass",
            "fake-b fails a test that fake-a wrote: rejects limit 0.\n\
             Look at both diffs and decide who is right.\n",
        ],
    );
    let mut names: Vec<_> = std::fs::read_dir(&project.base)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["bin", "project"]);
    assert_clean(&project);
}

#[test]
fn a_hard_killed_demo_leaves_no_processes_and_clean_removes_its_folder() {
    let project = project();
    let mut child = project.start(&["demo"]);
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"y\n").unwrap();
    let (mut text, mut byte) = (String::new(), [0]);
    while !text.contains("asks for permission") {
        assert_eq!(child.stdout.as_mut().unwrap().read(&mut byte).unwrap(), 1);
        text.push(byte[0].into());
    }
    // Hard kill the outer demo process. Its child (`demo --inside`) and agents must still end.
    send_signal("KILL", child.id());
    child.wait().unwrap();
    let folder = project.base.to_str().unwrap().to_string();
    wait_until("all demo processes end after SIGKILL", || {
        let mut ps = std::process::Command::new("ps");
        let output = ps.args(["-A", "-ww", "-o", "args="]).output().unwrap();
        !String::from_utf8_lossy(&output.stdout).contains(&folder)
    });
    // `twinpatch clean` removes the leftover demo folder safely.
    let clean = project.run(&["clean"], "");
    assert!(clean.ok, "{clean:?}");
    assert_nothing_left(&project);
}

#[test]
fn demo_stops_and_deletes_its_folder_when_its_parent_dies() {
    let project = project();
    // Start a tiny shell parent that launches `twinpatch demo --parent $$` and waits.
    let mut parent = std::process::Command::new("sh")
        .current_dir(&project.root)
        .env("HOME", &project.base)
        .env("XDG_CACHE_HOME", project.cache())
        .env("XDG_DATA_HOME", project.base.join("data"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("TMPDIR", &project.base)
        .env("TWINPATCH_DEMO_FAST", "1")
        .args([
            "-c",
            &format!("\"{}\" demo --parent \"$$\"; true", common::TWINPATCH),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(parent.stdin.as_mut().unwrap(), b"y\n").unwrap();
    let (mut text, mut byte) = (String::new(), [0]);
    while !text.contains("asks for permission") {
        assert_eq!(parent.stdout.as_mut().unwrap().read(&mut byte).unwrap(), 1);
        text.push(byte[0].into());
    }
    // Hard-kill the parent shell while keeping stdin open on the pipe (simulates a killed session).
    send_signal("KILL", parent.id());
    parent.wait().unwrap();

    let folder = project.base.to_str().unwrap().to_string();
    wait_until("demo stops after parent dies", || {
        let mut ps = std::process::Command::new("ps");
        let output = ps.args(["-A", "-ww", "-o", "args="]).output().unwrap();
        !String::from_utf8_lossy(&output.stdout).contains(&folder)
    });
    wait_until("demo deletes its temp folder", || {
        let entries = std::fs::read_dir(&project.base).unwrap();
        let names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        names == ["project"]
    });
    assert_clean(&project);
}
