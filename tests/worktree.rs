//! Tests for Step 3: one agent works in its own worktree, and the project stays clean.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Project, assert_clean, finish, is_running, read_pids, send_signal, wait_until};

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

#[test]
fn agent_cannot_run_commands_via_submodule_dot_git() {
    use std::os::unix::fs::PermissionsExt;

    let project = Project::new();
    let pwn = project.base.join("pwned-submodule");
    let script = project.base.join("evil-filter.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho pwned > '{}'\ncat\n", pwn.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Create a real nested git repo with a commit, then turn it into a malicious gitdir.
    let evil = project.base.join("evil-sub");
    std::fs::create_dir_all(&evil).unwrap();
    let git_in = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git_in(&evil, &["init", "-q", "-b", "main"]);
    git_in(&evil, &["config", "user.name", "Test"]);
    git_in(&evil, &["config", "user.email", "test@example.com"]);
    std::fs::write(evil.join("x.txt"), "1\n").unwrap();
    git_in(&evil, &["add", "x.txt"]);
    git_in(
        &evil,
        &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "sub"],
    );
    git_in(
        &evil,
        &["config", "core.fsmonitor", script.to_str().unwrap()],
    );
    git_in(
        &evil,
        &["config", "filter.evil.clean", script.to_str().unwrap()],
    );

    // Register a gitlink `sub` matching `evil`'s HEAD commit, so git checks `sub` for changes.
    let sub_head = std::process::Command::new("git")
        .current_dir(&evil)
        .args(["rev-parse", "HEAD"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(sub_head.status.success(), "{sub_head:?}");
    let sub_head = String::from_utf8(sub_head.stdout).unwrap();
    let entry = format!("160000,{},sub", sub_head.trim());
    project.git(&["update-index", "--add", "--cacheinfo", &entry]);
    project.git(&["commit", "-q", "-m", "add gitlink"]);
    std::fs::create_dir(project.root.join("sub")).unwrap();

    let evil_git = evil.join(".git");
    let dot_git = format!("write:sub/.git=gitdir: {}\\n", evil_git.display());
    project.settings(
        &[(
            "fake",
            &[
                dot_git.as_str(),
                "write:sub/.gitattributes=* filter=evil\\n",
                "write:sub/x.txt=changed\\n",
                "write:ok.txt=done\\n",
            ],
        )],
        "",
    );

    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.ok && run.out.contains("+done"), "{run:?}");
    assert!(
        !pwn.exists(),
        "git ran a command from an agent-controlled submodule .git config"
    );
    assert_clean(&project);
}
