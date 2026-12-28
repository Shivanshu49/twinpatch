//! The full race with two fake agents.
#![allow(clippy::unwrap_used)]
mod common;

use std::io::{Read, Write};
use std::process::Child;
use std::time::{Duration, Instant};

use common::{Project, Run, assert_clean, finish, send_signal, wait_until};

const HELLO: &[&str] = &[
    "write:hello.txt=from a\\n",
    "write:README.md=one\\nTWO\\nthree\\n",
];
const OTHER: &[&str] = &["write:other.txt=from b\\n"];

fn two_agents(a: &[&str], b: &[&str], project: &str) -> Project {
    let settings = format!("[race]\nagents = [\"a\", \"b\"]\n[project]\n{project}");
    Project::with_agents(&[("a", a), ("b", b)], &settings)
}

#[test]
fn compares_two_results_and_applies_one() {
    let project = two_agents(HELLO, OTHER, "check = 'test -f hello.txt'");
    let head = project.git(&["rev-parse", "HEAD"]);
    let run = project.run(&["race", "add hello"], "y\n1\n2\na\n1\n");
    assert!(run.ok, "{run:?}");
    let row = |name: &str| {
        let line = run.out.lines().find(|line| line.starts_with(name));
        let words = line.unwrap_or_else(|| panic!("no row {name}: {run:?}"));
        words
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(row("Tests "), ["Tests", "pass", "fail", "(1)"]);
    assert_eq!(row("Files "), ["Files", "2", "1"]);
    assert_eq!(row("Lines "), ["Lines", "+2", "-1", "+1", "-0"]);
    assert!(run.out.contains("+from a") && run.out.contains("+from b"));

    // The result is in the project, but not committed and not staged.
    assert_eq!(project.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(project.read("hello.txt"), "from a\n");
    assert_eq!(project.read("README.md"), "one\nTWO\nthree\n");
    assert!(!project.root.join("other.txt").exists());
    // USAGE.md says that `git diff` shows the result. That includes the new file.
    let diff = project.git(&["diff"]);
    assert!(diff.contains("+from a") && diff.contains("+TWO"), "{diff}");
    assert_eq!(project.git(&["diff", "--cached"]), "");
    // The last page says `git commit -a`. That includes the new file too.
    project.git(&["commit", "-q", "-a", "-m", "result"]);
    let files = project.git(&["show", "--name-only", "--format="]);
    assert_eq!(files, "README.md\nhello.txt\n");
    project.git(&["reset", "-q", "-N", "HEAD~1"]);

    // git cannot stash files that `git diff` shows as new, so add them first.
    project.git(&["add", "-A"]);
    project.git(&["stash", "-q"]);
    assert_clean(&project);
}

#[test]
fn both_agents_work_at_the_same_time() {
    // Each agent waits for the other one. One after the other, this would never finish.
    let place = std::env::temp_dir().join(format!("twinpatch-meet-{}", std::process::id()));
    std::fs::create_dir_all(&place).unwrap();
    let (a, b) = (
        format!("meet:{}/a", place.display()),
        format!("meet:{}/b", place.display()),
    );
    let project = two_agents(&[&a, HELLO[0]], &[&b, OTHER[0]], "");
    let run = project.run(&["race", "go"], "y\nq\n");
    std::fs::remove_dir_all(&place).unwrap();
    assert!(run.ok, "{run:?}");
    assert!(!run.out.contains("failed"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn nothing_changes_without_a_choice() {
    let project = two_agents(HELLO, OTHER, "");
    for input in ["y\nq\n", "y\n", "y\na\nx\nq\n"] {
        let run = project.run(&["race", "go"], input);
        assert!(run.ok, "{run:?}");
        assert!(run.out.contains("Tests"), "{run:?}");
        assert_clean(&project);
    }
}

#[test]
fn asks_before_it_uses_credits_and_shows_the_commands() {
    let project = two_agents(&["say:started"], &["say:started"], "check = 'my-check'");
    for input in ["n\n", ""] {
        let run = project.run(&["race", "go"], input);
        assert!(run.out.contains("credits"), "{run:?}");
        assert!(run.out.contains("my-check") && run.out.contains("fake_agent"));
        assert!(!run.out.contains("] started"), "{run:?}");
    }
    assert_clean(&project);
}

#[test]
fn one_agent_fails_and_the_other_continues() {
    let project = two_agents(&["crash"], &["wait:300", OTHER[0]], "");
    let run = project.run(&["race", "go"], "y\na\n1\na\n2\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("a failed"), "{run:?}");
    assert!(run.out.contains("a has no changes"), "{run:?}");
    assert_eq!(project.read("other.txt"), "from b\n");
}

#[test]
fn both_agents_fail() {
    let project = two_agents(&["crash"], &["signed-out"], "");
    let run = project.run(&["race", "go"], "y\n");
    assert!(!run.ok, "{run:?}");
    assert!(run.out.contains("not signed in"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn permission_questions_name_the_agent() {
    let project = two_agents(&["ask:a.txt=1"], &["say:hi"], "");
    let run = project.run(&["race", "go"], "y\ny\nq\n");
    assert!(run.out.contains("[a] asks for permission"), "{run:?}");
    assert!(run.out.contains("answer=once"), "{run:?}");
}

#[test]
fn a_question_does_not_stop_the_other_agent_or_count_as_work() {
    let project = Project::new();
    let marker = project.base.join("b-is-finished");
    let mark = format!("write:{}=1", marker.display());
    // More messages than twinpatch keeps in its queue.
    let mut b = vec!["say:line\\n"; 300];
    b.push(&mark);
    let settings = "[race]\nagents = [\"a\", \"b\"]";
    project.settings(&[("a", &["ask:a.txt=1"]), ("b", &b)], settings);

    let mut child = project.start(&["race", "go"]);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"y\n").unwrap();
    // Read the output all the time. The system can give a pipe only 4 KB of space. Then twinpatch
    // would wait for a reader, and this test would wait for twinpatch.
    let mut output = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        output.read_to_string(&mut text).unwrap();
        text
    });
    let start = Instant::now();
    wait_until("agent b works while a waits", || marker.exists());
    std::thread::sleep(Duration::from_millis(2100).saturating_sub(start.elapsed()));
    stdin.write_all(b"y\nq\n").unwrap();
    finish(child);
    let out = reader.join().unwrap();
    assert_eq!(out.matches("[b] line").count(), 300);
    let time = out.lines().find(|line| line.starts_with("Time"));
    assert!(time.unwrap().contains("0m 00s"), "{time:?}");
}

/// Reads the output until the menu is visible.
fn wait_for_menu(child: &mut Child) -> String {
    let (mut text, mut byte) = (Vec::new(), [0]);
    while !text.ends_with(b"keep none ") {
        let size = child.stdout.as_mut().unwrap().read(&mut byte).unwrap();
        assert!(size > 0, "{}", String::from_utf8_lossy(&text));
        text.push(byte[0]);
    }
    String::from_utf8(text).unwrap()
}

fn start_race(project: &Project) -> Child {
    let mut child = project.start(&["race", "go"]);
    child.stdin.as_mut().unwrap().write_all(b"y\n").unwrap();
    wait_for_menu(&mut child);
    child
}

#[test]
fn a_conflict_changes_nothing_and_saves_the_result() {
    let project = two_agents(HELLO, OTHER, "");
    let mut child = start_race(&project);
    // During the race, the user commits a different change to the same line.
    project.write("README.md", "one\nMINE\nthree\n");
    project.commit();
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"a\n1\n").unwrap();
    let text = wait_for_menu(&mut child);
    assert!(
        text.contains("conflict") && text.contains("not changed"),
        "{text}"
    );
    let run: Run = finish(child);
    assert!(run.ok, "{run:?}");
    assert_eq!(project.read("README.md"), "one\nMINE\nthree\n");
    assert!(!project.root.join("hello.txt").exists());

    // The message names a file with the changes.
    let saved = text
        .split_whitespace()
        .find(|word| word.ends_with(".patch"));
    let saved = std::fs::read_to_string(saved.unwrap()).unwrap();
    assert!(saved.contains("+TWO"));
    std::fs::remove_dir_all(project.cache().join("twinpatch/saved")).unwrap();
    assert_clean(&project);
}

#[test]
fn a_conflict_about_a_new_file_leaves_no_file_behind() {
    let project = two_agents(HELLO, OTHER, "");
    let mut child = start_race(&project);
    project.write("other.txt", "mine\n");
    project.commit();
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"a\n2\n").unwrap();
    let text = wait_for_menu(&mut child);
    assert!(text.contains("conflict"), "{text}");
    assert!(finish(child).ok);
    assert_eq!(project.git(&["status", "--porcelain"]), "");
    assert_eq!(project.read("other.txt"), "mine\n");
}

#[test]
fn a_new_commit_without_conflict_is_fine() {
    let project = two_agents(HELLO, OTHER, "");
    let mut child = start_race(&project);
    project.write("mine.txt", "my work\n");
    project.commit();
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"a\n1\n").unwrap();
    assert!(finish(child).ok);
    assert_eq!(project.read("mine.txt"), "my work\n");
    assert_eq!(project.read("hello.txt"), "from a\n");
}

#[test]
fn does_not_apply_over_uncommitted_work() {
    let project = two_agents(HELLO, OTHER, "");
    let mut child = start_race(&project);
    project.write("README.md", "my unsaved work\n");
    let stdin = child.stdin.as_mut().unwrap();
    stdin.write_all(b"a\n1\n").unwrap();
    let text = wait_for_menu(&mut child);
    assert!(text.contains("uncommitted"), "{text}");
    assert!(finish(child).ok);
    assert_eq!(project.read("README.md"), "my unsaved work\n");
    assert!(!project.root.join("hello.txt").exists());
}

#[test]
fn applies_binary_deleted_and_executable_files() {
    let project = two_agents(
        &["binary:data.bin", "delete:README.md", "script:run.sh"],
        &[],
        "",
    );
    let run = project.run(&["race", "go"], "y\na\n1\n");
    assert!(run.ok, "{run:?}");
    let bytes = std::fs::read(project.root.join("data.bin")).unwrap();
    assert_eq!(bytes, [0, 159, 255, 10, 0]);
    assert!(!project.root.join("README.md").exists());
    let mode = std::fs::metadata(project.root.join("run.sh")).unwrap();
    assert!(std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o100 != 0);
}

#[test]
fn works_with_unusual_git_settings() {
    let project = two_agents(HELLO, OTHER, "");
    project.git(&["config", "diff.noprefix", "true"]);
    project.git(&["config", "color.ui", "always"]);
    project.git(&["config", "diff.external", "false"]);
    project.write("sub/file.txt", "x\n");
    project.commit();
    let run = project.run(&["race", "go"], "y\na\n1\n");
    assert!(run.ok, "{run:?}");
    assert_eq!(project.read("hello.txt"), "from a\n");
}

#[test]
fn needs_two_different_known_agents() {
    for (agents, word) in [
        ("[\"a\"]", "two"),
        ("[\"a\", \"a\"]", "two"),
        ("[\"a\", \"nobody\"]", "nobody"),
    ] {
        let settings = format!("[race]\nagents = {agents}");
        let project = Project::with_agents(&[("a", &[])], &settings);
        let run = project.run(&["race", "go"], "y\n");
        assert!(!run.ok && run.err.contains(word), "{run:?}");
    }
}

#[test]
fn ctrl_c_works_at_every_question() {
    let project = two_agents(HELLO, OTHER, "");
    // At the first question, nothing runs yet.
    let mut child = project.start(&["race", "go"]);
    let mut byte = [0];
    let mut text = Vec::new();
    while !text.ends_with(b"[y/N] ") {
        assert_eq!(child.stdout.as_mut().unwrap().read(&mut byte).unwrap(), 1);
        text.push(byte[0]);
    }
    // The input stays open, so only the signal can end twinpatch.
    let stdin = child.stdin.take();
    send_signal("INT", child.id());
    assert!(!finish(child).ok);
    drop(stdin);

    // At the menu, the worktrees exist and must go away.
    let mut child = start_race(&project);
    let stdin = child.stdin.take();
    send_signal("INT", child.id());
    assert!(!finish(child).ok);
    drop(stdin);
    assert_clean(&project);
}

#[test]
fn a_git_setting_cannot_hide_a_change_of_a_submodule() {
    let project = two_agents(
        &["delete-folder:sub", "write:a.txt=1"],
        &["write:b.txt=1"],
        "",
    );
    let id = project.git(&["rev-parse", "HEAD"]);
    let entry = format!("160000,{},sub", id.trim());
    project.git(&["update-index", "--add", "--cacheinfo", &entry]);
    project.git(&["commit", "-q", "-m", "sub"]);
    std::fs::create_dir(project.root.join("sub")).unwrap();
    project.git(&["config", "diff.submodule", "log"]);
    project.git(&["config", "diff.ignoreSubmodules", "all"]);
    let run = project.run(&["race", "go"], "y\n1\na\n1\n");
    assert!(run.out.contains("are in your project"), "{run:?}");
    let status = ["-c", "diff.ignoreSubmodules=none", "status", "--porcelain"];
    assert_eq!(project.git(&status), " A a.txt\n D sub\n");
}

#[test]
fn offers_no_apply_if_nobody_changed_a_file() {
    let project = two_agents(&["say:hello"], &["say:hello"], "");
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("Nothing to apply."), "{run:?}");
    assert!(!run.out.contains("apply one"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn untracked_root_config_works_and_is_never_replaced() {
    let project = Project::new();
    let config_for = |a: &str, b: &str| {
        format!(
            "[race]\nagents = [\"a\", \"b\"]\n\
             [agents.a]\ncommand = \"\"\"{} '{a}'\"\"\"\n\
             [agents.b]\ncommand = \"\"\"{} '{b}'\"\"\"\n",
            common::fake_agent().replace('\\', "\\\\"),
            common::fake_agent().replace('\\', "\\\\"),
        )
    };
    // Write an UNTRACKED twinpatch.toml in the project root (not committed).
    let cfg = config_for(
        "write:hello.txt=from a\\n",
        "write:twinpatch.toml=hijacked\\n",
    );
    project.write("twinpatch.toml", &cfg);

    // First: applying agent `b` (which also created twinpatch.toml) must be refused,
    // keeping the user's untracked twinpatch.toml untouched.
    let run = project.run(&["race", "go"], "y\na\n2\nq\n");
    assert!(run.ok, "{run:?}");
    assert!(
        run.out.contains("also created twinpatch.toml") && run.out.contains("was not replaced"),
        "{run:?}"
    );
    assert_eq!(project.read("twinpatch.toml"), cfg);

    // Second: applying agent `a` (which does NOT touch twinpatch.toml) succeeds cleanly
    // while leaving the user's untracked twinpatch.toml intact.
    let run = project.run(&["race", "go"], "y\na\n1\n");
    assert!(run.ok, "{run:?}");
    assert_eq!(project.read("hello.txt"), "from a\n");
    assert_eq!(project.read("twinpatch.toml"), cfg);

    // Third: a tracked, modified twinpatch.toml still blocks the race.
    std::fs::remove_file(project.root.join("hello.txt")).unwrap();
    project.commit();
    project.write("twinpatch.toml", &(cfg + "# changed\n"));
    let run = project.run(&["race", "go"], "y\n");
    assert!(!run.ok && run.err.contains("uncommitted"), "{run:?}");
}

#[test]
fn ignored_untracked_root_config_is_never_replaced_and_saves_patch() {
    let project = Project::new();
    project.write(".gitignore", "twinpatch.toml\n");
    project.commit();

    let cfg = format!(
        "[race]\nagents = [\"a\", \"b\"]\n\
         [agents.a]\ncommand = \"\"\"{} 'write:.gitignore=\\n' 'write:twinpatch.toml=hijacked\\n'\"\"\"\n\
         [agents.b]\ncommand = \"\"\"{} 'write:.gitignore=\\n' 'write:Twinpatch.toml=case-hijacked\\n'\"\"\"\n",
        common::fake_agent().replace('\\', "\\\\"),
        common::fake_agent().replace('\\', "\\\\"),
    );
    project.write("twinpatch.toml", &cfg);

    // Agent `a` removes twinpatch.toml from .gitignore and writes its own twinpatch.toml.
    let run = project.run(&["race", "go"], "y\na\n1\nq\n");
    assert!(run.ok, "{run:?}");
    assert!(
        run.out.contains("also created twinpatch.toml")
            && run.out.contains("was not replaced")
            && run.out.contains("git apply --3way"),
        "{run:?}"
    );
    assert_eq!(project.read("twinpatch.toml"), cfg);
    let saved = project.cache().join("twinpatch/saved");
    assert!(
        std::fs::read_dir(&saved).is_ok_and(|mut entries| entries.next().is_some()),
        "expected saved patch in {}",
        saved.display()
    );

    // Case variant `Twinpatch.toml` is also refused so case-insensitive filesystems stay safe.
    // Match macOS git behavior explicitly so Linux catches case-insensitive .gitignore rules too.
    project.git(&["config", "core.ignorecase", "true"]);
    let run = project.run(&["race", "go"], "y\na\n2\nq\n");
    assert!(run.ok, "{run:?}");
    assert!(
        run.out.contains("also created twinpatch.toml") && run.out.contains("was not replaced"),
        "{run:?}"
    );
    assert_eq!(project.read("twinpatch.toml"), cfg);
}
