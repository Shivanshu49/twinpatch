//! Fast setup: copies of dependency folders, and a free port for each worktree.
#![allow(clippy::unwrap_used)]
mod common;

use std::collections::BTreeSet;

use common::{Project, Run, assert_clean, finish, is_running, send_signal, wait_until};

/// The tests must work on every disk. This `cp` writes down how it was called, and then it makes a
/// normal copy, like a real `cp` on a disk with copy-on-write.
const GOOD_CP: &str = r#"echo "$*" >>"$HOME/cp-calls"
for word do shift; [ "$word" = --reflink=always ] || set -- "$@" "$word"; done
PATH="$REAL" exec cp "$@""#;

/// A project with an installed folder "web/deps" that git ignores.
fn project(a: &[&str], b: &[&str], settings: &str) -> Project {
    let project = Project::new();
    project.write(".gitignore", "deps\nsetup-ran\nport\n");
    project.write("web/app.txt", "app\n");
    project.write("web/package.json", "{}\n");
    project.write("web/deps/lib.txt", "real\n");
    project.write("web/deps/.bin/run.sh", "echo run\n");
    std::os::unix::fs::symlink("../lib.txt", project.root.join("web/deps/.bin/lib")).unwrap();
    let settings = format!("[race]\nagents = [\"a\", \"b\"]\n[project]\n{settings}");
    project.settings(&[("a", a), ("b", b)], &settings);
    project
}

/// Like `npm ci`, this makes the folder new.
const SETTINGS: &str = "copy = ['web/deps']\n\
    setup = 'touch setup-ran; test ! -e web/deps && mkdir web/deps && echo new >web/deps/lib.txt'\n";

fn race(project: &Project) -> Run {
    let run = project.run(&["race", "--no-cross", "go"], "y\nq\n");
    assert!(run.ok, "{run:?}");
    assert_clean(project);
    // Nothing ever changes the real folder.
    assert_eq!(project.read("web/deps/lib.txt"), "real\n");
    run
}

fn tests_row(run: &Run) -> Vec<&str> {
    let row = run.out.lines().find(|line| line.starts_with("Tests"));
    row.unwrap().split_whitespace().skip(1).collect()
}

#[test]
fn copies_a_folder_and_does_not_run_the_setup() {
    let check = "check = 'test ! -e setup-ran && cat web/deps/lib.txt web/deps/.bin/lib'";
    let change = ["write:web/deps/lib.txt=agent\\n", "write:web/a.txt=1"];
    let project = project(&change, &change, &format!("{SETTINGS}{check}"));
    project.program("cp", GOOD_CP);
    let run = race(&project);
    assert_eq!(tests_row(&run), ["pass", "pass"], "{run:?}");
    assert!(run.out.contains("[a] * copy") && !run.out.contains("* setup"));
    // The user sees before the start what will be copied.
    assert!(run.out.contains("copy: web/deps"), "{run:?}");
    let calls = std::fs::read_to_string(project.base.join("cp-calls")).unwrap();
    assert!(calls.lines().all(|call| call.contains("--reflink=always")));
    // These options would make links instead of copies.
    let options: Vec<&str> = calls.split_whitespace().collect();
    for link in ["-l", "-s", "-a", "-d", "--link", "--symbolic-link"] {
        assert!(!options.contains(&link), "{calls}");
    }
}

#[test]
fn without_copy_on_write_the_normal_setup_runs() {
    let check = "check = 'test -e setup-ran && grep new web/deps/lib.txt'";
    let project = project(
        &["write:a.txt=1"],
        &["write:b.txt=1"],
        &format!("{SETTINGS}{check}"),
    );
    // This disk supports it nowhere.
    project.program("cp", "echo \"$*\" >>\"$HOME/cp-calls\"; exit 1");
    let run = race(&project);
    assert_eq!(tests_row(&run), ["pass", "pass"], "{run:?}");
    assert!(run.out.contains("copy-on-write"), "{run:?}");
    let calls = std::fs::read_to_string(project.base.join("cp-calls")).unwrap();
    assert!(
        !calls.contains("web/deps"),
        "one small try is enough: {calls}"
    );

    // This disk fails in the middle of a folder. The setup must not find the broken copy.
    let broken = "for to do :; done\ncase \"$to\" in *deps) mkdir \"$to\"; \
                  : >\"$to/lib.txt\"; exit 1;; esac";
    project.program("cp", broken);
    let run = race(&project);
    assert_eq!(tests_row(&run), ["pass", "pass"], "{run:?}");
}

#[test]
fn never_copies_a_link_that_leaves_the_worktree() {
    let check = "check = 'test -e setup-ran'";
    let project = project(
        &["write:web/deps/bad/lib.txt=agent"],
        &["write:web/deps/bad=agent", "write:b.txt=1"],
        &format!("{SETTINGS}{check}"),
    );
    project.program("cp", GOOD_CP);
    let bad = project.root.join("web/deps/bad");
    let real = project.root.join("web/deps");
    // An absolute link to the real folder, and a link that goes out of the project.
    for target in [real.to_str().unwrap(), "../../../outside"] {
        std::os::unix::fs::symlink(target, &bad).unwrap();
        std::fs::create_dir_all(project.base.join("outside")).unwrap();
        let run = project.run(&["race", "--no-cross", "go"], "y\nq\n");
        assert!(run.out.contains("[b] * setup"), "{run:?}");
        assert!(run.out.contains("link"), "{run:?}");
        assert_eq!(project.read("web/deps/lib.txt"), "real\n");
        std::fs::remove_file(&bad).unwrap();
    }

    // The folder itself is a link.
    let moved = project.base.join("moved");
    std::fs::rename(&real, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &real).unwrap();
    let run = race(&project);
    assert!(run.out.contains("[a] * setup"), "{run:?}");
}

#[test]
fn a_missing_folder_means_normal_setup() {
    let project = project(&["write:a.txt=1"], &["write:b.txt=1"], SETTINGS);
    project.program("cp", GOOD_CP);
    std::fs::remove_dir_all(project.root.join("web/deps")).unwrap();
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.out.contains("[a] * setup"), "{run:?}");
    assert!(run.out.contains("web/deps"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn a_new_dependency_needs_the_normal_setup() {
    let check = "check = 'ls web/tests'";
    let project = project(
        &["write:web/tests/a.txt=1"],
        &["write:web/tests/b.txt=1", "write:web/package.json={ }"],
        &format!("{SETTINGS}{check}"),
    );
    project.program("cp", GOOD_CP);
    let run = project.run(&["race", "go"], "y\nq\n");
    // `b` changed the list of packages, so the installed folder does not fit to its code.
    assert!(run.out.contains("[a tests on b] * setup"), "{run:?}");
    assert!(!run.out.contains("[a tests on b] * copy"), "{run:?}");
    assert!(run.out.contains("[b tests on a] * copy"), "{run:?}");
    assert!(!run.out.contains("[b tests on a] * setup"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn an_agent_cannot_move_a_copy_to_another_place() {
    let outside = Project::new();
    // `b` replaces the folder "web" with a link. A cross-test must not copy through it.
    let link = format!("link:web={}", outside.root.display());
    let project = project(
        &["write:tests/a.txt=1"],
        &[
            "delete:web/app.txt",
            "delete:web/package.json",
            "delete-folder:web",
            &link,
        ],
        "copy = ['web/deps']\ncheck = 'ls tests; true'\n",
    );
    project.program("cp", GOOD_CP);
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.ok && run.out.contains("a tests on b"), "{run:?}");
    assert!(!outside.root.join("deps").exists(), "{run:?}");
    assert!(run.out.contains("there is no setup command"), "{run:?}");
    assert!(!run.out.contains("setup runs"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn ctrl_c_stops_a_copy() {
    let project = project(&["say:started"], &["say:started"], SETTINGS);
    let slow = "for to do :; done\n\
                case \"$to\" in *deps) echo $$ >>\"$HOME/pids\"; sleep 64;; esac";
    project.program("cp", slow);
    let mut child = project.start(&["race", "go"]);
    let mut stdin = child.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, b"y\n").unwrap();
    let pids = || std::fs::read_to_string(project.base.join("pids")).unwrap_or_default();
    wait_until("both copies run", || pids().lines().count() == 2);
    send_signal("INT", child.id());
    let run = finish(child);
    drop(stdin);
    assert!(!run.ok && !run.out.contains("] started"), "{run:?}");
    assert!(pids().lines().all(|pid| !is_running(pid)));
    assert_clean(&project);
}

#[test]
fn each_worktree_has_its_own_port() {
    let project = project(
        &["env:PORT", "write:tests/a.txt=1"],
        &["env:PORT", "write:tests/b.txt=1"],
        "setup = 'echo $PORT >port; echo $PORT >>\"$HOME/ports\"'\n\
         check = 'ls tests; test \"$PORT\" = \"$(cat port)\"'\n",
    );
    let run = project.run(&["race", "go"], "y\nq\n");
    assert_eq!(tests_row(&run), ["pass", "pass"], "{run:?}");
    let ports = std::fs::read_to_string(project.base.join("ports")).unwrap();
    let ports: Vec<u16> = ports.lines().map(|port| port.parse().unwrap()).collect();
    // Two agents and two cross-tests.
    assert_eq!(ports.len(), 4, "{run:?}");
    assert_eq!(ports.iter().collect::<BTreeSet<_>>().len(), 4, "{ports:?}");
    assert!(ports.iter().all(|port| *port > 1023), "{ports:?}");
    // The agent gets the same port as the setup in its worktree.
    for agent in ["a", "b"] {
        let says = |port: &u16| {
            run.out
                .contains(&format!("[{agent}] PORT=Some(\"{port}\")"))
        };
        assert!(ports.iter().any(says), "{agent}: {run:?}");
    }
}

#[test]
fn a_read_only_folder_is_also_deleted_at_the_end() {
    let project = project(&["write:a.txt=1"], &["write:b.txt=1"], SETTINGS);
    project.program("cp", GOOD_CP);
    let folder = project.root.join("web/deps/fixed");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("x"), "1").unwrap();
    let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    std::fs::set_permissions(&folder, mode(0o555)).unwrap();
    let run = project.run(&["race", "--no-cross", "go"], "y\nq\n");
    std::fs::set_permissions(&folder, mode(0o755)).unwrap();
    assert!(run.ok, "{run:?}");
    assert_clean(&project);
}

#[test]
fn a_link_in_the_place_of_a_copy_is_not_followed() {
    let outside = Project::new();
    let target = outside.root.join("new");
    let link = format!("link:web/deps={}", target.display());
    let project = project(
        &["write:tests/a.txt=1"],
        &["delete-folder:web/deps", &link],
        "copy = ['web/deps/']\ncheck = 'ls tests; true'\n",
    );
    project.write(".gitignore", "deps/\n");
    project.commit();
    project.program("cp", GOOD_CP);
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.out.contains("a tests on b"), "{run:?}");
    assert!(!target.exists(), "{run:?}");
    assert_clean(&project);
}

#[test]
fn a_strange_folder_name_cannot_change_the_terminal() {
    let project = project(&["write:a.txt=1"], &["write:b.txt=1"], SETTINGS);
    let folder = project.root.join("web/deps/\u{1b}[31mstrange");
    std::fs::create_dir_all(&folder).unwrap();
    let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    // twinpatch cannot read this folder, so its name is in the warning.
    std::fs::set_permissions(&folder, mode(0o000)).unwrap();
    for cp in [
        GOOD_CP,
        "case \"$*\" in *deps*) printf 'cp: \\033[31mstrange\\n'; exit 1;; esac",
    ] {
        project.program("cp", cp);
        let run = race(&project);
        assert!(run.out.contains("[31mstrange"), "{run:?}");
        assert!(!run.out.contains('\u{1b}'), "{run:?}");
        std::fs::set_permissions(&folder, mode(0o755)).unwrap();
    }
}
