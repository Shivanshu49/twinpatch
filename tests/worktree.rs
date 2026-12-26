//! Tests for Step 3: one agent works in its own worktree, and the project stays clean.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Project, finish, is_running, read_pids, send_signal, wait_until};

/// Nothing of a run is left: no folder, no worktree, no branch, and a clean project.
fn assert_clean(project: &Project) {
    assert_eq!(project.git(&["status", "--porcelain"]), "");
    assert_eq!(project.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(project.git(&["branch", "--list", "twinpatch/*"]), "");
    let runs = std::fs::read_dir(project.cache().join("twinpatch"));
    assert_eq!(runs.map_or(0, |runs| runs.count()), 0);
}

#[test]
fn agent_changes_only_its_worktree() {
    let actions = [
        "folder",
        "process-folder",
        "write:README.md=one\\nTWO\\nthree\\n",
        "write:src/new.txt=hello\\n",
    ];
    let project = Project::with_agents(&[("fake", &actions)], "");
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.ok, "{run:?}");
    let cache = project.cache().join("twinpatch");
    for name in ["folder", "process-folder"] {
        let start = format!("{name}={}", cache.display());
        assert!(run.out.contains(&start), "{start} not in {run:?}");
    }
    // The diff has the changed file and the new file.
    assert!(run.out.contains("-two\n+TWO"), "{run:?}");
    assert!(run.out.contains("+hello"), "{run:?}");
    assert_eq!(project.read("README.md"), "one\ntwo\nthree\n");
    assert!(!project.root.join("src").exists());
    assert_clean(&project);
}

#[test]
fn refuses_a_project_with_changes() {
    let project = Project::with_agents(&[("fake", &["write:a.txt=1"])], "");
    project.write("mine.txt", "not committed");
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(!run.ok);
    assert!(run.err.contains("uncommitted"), "{run:?}");
    assert_eq!(project.read("mine.txt"), "not committed");
}

#[test]
fn refuses_a_folder_without_git_or_without_commits() {
    let project = Project::new();
    std::fs::remove_dir_all(project.root.join(".git")).unwrap();
    let run = project.run(&["ask", "claude", "go"], "");
    assert!(!run.ok && run.err.contains("not a git project"), "{run:?}");

    std::fs::remove_file(project.root.join("README.md")).unwrap();
    project.git(&["init", "-q"]);
    let run = project.run(&["ask", "claude", "go"], "");
    assert!(!run.ok && run.err.contains("commit"), "{run:?}");
}

#[test]
fn setup_runs_first_and_its_files_are_not_in_the_diff() {
    let project = Project::with_agents(
        &[("fake", &["write:new.txt=mine\\n"])],
        "[project]\nsetup = 'echo generated > setup.txt'\ncheck = 'cat setup.txt new.txt'",
    );
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("+mine"), "{run:?}");
    assert!(!run.out.contains("+generated"), "{run:?}");
    assert!(run.out.contains("check: pass"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn a_failed_setup_stops_before_the_agent_starts() {
    let project = Project::with_agents(
        &[("fake", &["say:agent-started"])],
        "[project]\nsetup = 'echo broken setup; exit 4'",
    );
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(!run.ok);
    assert!(run.err.contains("broken setup"), "{run:?}");
    assert!(!run.out.contains("agent-started"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn failed_check_shows_exit_code_and_the_last_200_lines() {
    let project = Project::with_agents(
        &[("fake", &["write:new.txt=1"])],
        "[project]\ncheck = 'seq 1 500; printf \"\\033[31mred\"; exit 3'",
    );
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.out.contains("check: fail (3)"), "{run:?}");
    assert!(run.out.contains("\n500\n") && run.out.contains("\n302\n"));
    assert!(!run.out.contains("\n301\n"), "{run:?}");
    assert!(run.out.contains("red") && !run.out.contains('\u{1b}'));
    assert_clean(&project);
}

#[test]
fn check_and_agent_have_a_time_limit() {
    // 0.01 minutes is 0.6 seconds.
    let project = Project::with_agents(
        &[("fake", &["write:new.txt=1"]), ("slow", &["hang"])],
        "[project]\ncheck = 'sleep 61'\ncheck_timeout_minutes = 0.01\n\
         [race]\ntimeout_minutes = 0.01",
    );
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.out.contains("check: fail (time limit)"), "{run:?}");
    let run = project.run(&["ask", "slow", "go"], "");
    assert!(!run.ok && run.err.contains("not finished"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn ctrl_c_removes_the_worktree_and_stops_the_check() {
    let project = Project::with_agents(
        &[("slow", &["hang"]), ("fake", &["write:new.txt=1"])],
        "[project]\ncheck = 'echo $$ > \"$HOME/check-pid\"; sleep 62; true'",
    );
    let mut child = project.start(&["ask", "slow", "go"]);
    read_pids(&mut child);
    send_signal("INT", child.id());
    assert!(!finish(child).ok);
    assert_clean(&project);

    let child = project.start(&["ask", "fake", "go"]);
    let file = project.base.join("check-pid");
    let pid = || std::fs::read_to_string(&file).unwrap_or_default();
    wait_until("check starts", || pid().ends_with('\n'));
    send_signal("INT", child.id());
    assert!(!finish(child).ok);
    assert!(!is_running(pid().trim()));
    assert_clean(&project);
}

#[test]
fn agent_cannot_confuse_git_in_the_worktree() {
    // The agent replaces the file that connects the worktree to the project.
    let project = Project::with_agents(
        &[(
            "fake",
            &["write:.git=gitdir: /nowhere\\n", "write:a.txt=text\\n"],
        )],
        "",
    );
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.ok && run.out.contains("+text"), "{run:?}");
    assert_clean(&project);
}
