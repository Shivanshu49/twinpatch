//! Tests for `init`, `doctor` and `clean`.
#![allow(clippy::unwrap_used)]
mod common;

use std::os::unix::process::CommandExt;
use std::process::Command;

use common::{
    Project, TWINPATCH, assert_clean, finish, is_running, read_pids, send_signal, wait_until,
};

#[test]
fn init_makes_a_file_that_works_and_never_replaces_one() {
    let project = Project::new();
    project.write("package.json", "{}");
    let run = project.run(&["init"], "");
    assert!(run.ok, "{run:?}");
    let text = project.read("twinpatch.toml");
    assert!(text.contains("check = \"npm test\""), "{text}");
    assert!(text.contains("claude-agent-acp@"), "{text}");

    let run = project.run(&["init"], "");
    assert!(!run.ok && run.err.contains("exists"), "{run:?}");
    assert_eq!(project.read("twinpatch.toml"), text);
    // `doctor` reads the file, so this also shows that the file is correct.
    let run = project.run(&["doctor"], "");
    assert!(run.out.contains("npm test"), "{run:?}");
}

#[test]
fn init_does_not_guess_a_check() {
    let project = Project::new();
    assert!(project.run(&["init"], "").ok);
    assert!(project.read("twinpatch.toml").contains("# check = "));
}

#[test]
fn doctor_finds_a_missing_program() {
    let project = Project::with_agents(&[("fake", &[])], "");
    let run = project.run(&["doctor"], "");
    assert!(run.out.contains("git version"), "{run:?}");
    assert!(run.out.contains("ok       agent fake"), "{run:?}");

    project.write(
        "twinpatch.toml",
        "[agents.gone]\ncommand = \"no-such-program\"\n",
    );
    let run = project.run(&["doctor"], "");
    assert!(!run.ok);
    assert!(run.out.contains("problem  agent gone"), "{run:?}");
}

#[test]
fn clean_removes_only_lost_runs() {
    let project = Project::with_agents(&[("fake", &["hang"])], "");
    let cache = project.cache().join("twinpatch");

    // A run that is lost, because twinpatch was killed.
    let mut lost = project.start(&["ask", "fake", "go"]);
    let pids = read_pids(&mut lost);
    send_signal("KILL", lost.id());
    lost.wait().unwrap();
    for pid in &pids {
        wait_until("agent process ends", || !is_running(pid));
    }
    let lost_folder = std::fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
    let lost_id = lost_folder.file_name().into_string().unwrap();

    // A process of the lost run that is still open. Its guard thinks that twinpatch runs.
    let me = std::process::id().to_string();
    let mut process = Command::new(TWINPATCH)
        .args(["guard", "--parent", &me, "--run", &lost_id])
        .args(["--folder", "/", "--", "sleep", "63"])
        .process_group(0)
        .spawn()
        .unwrap();

    // A run that still works, a folder that is not from twinpatch, and a link to such a folder.
    let mut active = project.start(&["ask", "fake", "go"]);
    read_pids(&mut active);
    let foreign = cache.join("r-20200101-abcd");
    std::fs::create_dir_all(foreign.join("important")).unwrap();
    let outside = project.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("run.txt"), "1\n/\n").unwrap();
    let link = cache.join("r-20200101-1234");
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    let run = project.run(&["clean"], "");
    assert!(run.out.contains(&lost_id), "{run:?}");
    assert!(run.out.contains("still in use"), "{run:?}");
    assert!(!lost_folder.path().exists());
    assert!(foreign.join("important").exists() && outside.join("run.txt").exists());
    assert_eq!(project.git(&["worktree", "list"]).lines().count(), 2);
    assert_eq!(
        project
            .git(&["branch", "--list", "twinpatch/*"])
            .lines()
            .count(),
        1
    );
    process.wait().unwrap();

    send_signal("INT", active.id());
    finish(active);
    std::fs::remove_dir_all(&foreign).unwrap();
    std::fs::remove_file(&link).unwrap();
    assert_clean(&project);
}

#[test]
fn clean_works_when_the_project_is_gone_or_nothing_is_there() {
    let project = Project::with_agents(&[("fake", &["hang"])], "");
    let run = project.run(&["clean"], "");
    assert!(run.ok && run.out.contains("nothing"), "{run:?}");

    let mut lost = project.start(&["ask", "fake", "go"]);
    read_pids(&mut lost);
    send_signal("KILL", lost.id());
    lost.wait().unwrap();
    std::fs::remove_dir_all(project.root.join(".git")).unwrap();
    let run = project.run(&["clean"], "");
    assert!(run.ok, "{run:?}");
    let left = std::fs::read_dir(project.cache().join("twinpatch")).unwrap();
    assert_eq!(left.count(), 0);
}

#[test]
fn without_a_command_and_without_a_terminal_prints_help() {
    let project = Project::new();
    let run = project.run(&[], "");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("Usage: twinpatch"), "{run:?}");
    assert!(run.out.contains("demo"), "{run:?}");
    assert!(run.out.contains("race"), "{run:?}");

    // Also works outside a git project.
    let output = Command::new(TWINPATCH)
        .current_dir(&project.base)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(out.contains("Usage: twinpatch"), "{out}");
}
