//! Tests for team mode: planner, approval, workers, reviewer.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Project, Run, assert_clean, finish, is_running, read_pids, send_signal};

/// One task as JSON. The fake worker does each word in the title that starts with "do:".
fn task(id: &str, title: &str, files: &str, after: &str, check: &str) -> String {
    let list = |text: &str| {
        let words: Vec<String> = text.split_whitespace().map(|w| format!("{w:?}")).collect();
        words.join(",")
    };
    format!(
        r#"{{"id":"{id}","title":"{title}","files":[{}],"depends_on":[{}],"check":"{check}","role":"worker"}}"#,
        list(files),
        list(after)
    )
}

/// A project with a planner that answers with `plan`, a worker and a reviewer.
fn team(plan: &str, planner: &[&str], reviewer: &[&str]) -> Project {
    let project = Project::new();
    let file = project.base.join("plan.txt");
    std::fs::write(&file, plan).unwrap();
    let answer = format!("say-file:{}", file.display());
    let planner = [planner, &[answer.as_str()]].concat();
    project.settings(
        &[
            ("p", &planner),
            ("w", &["cost:0.5", "obey"]),
            ("r", reviewer),
        ],
        "[project]\ncheck = 'echo project-check; test ! -f broken.txt'\n\
         [roles.planner]\nagent = \"p\"\n\
         [roles.worker]\nagent = \"w\"\n\
         [roles.reviewer]\nagent = \"r\"\n",
    );
    project
}

fn plan(tasks: &[String]) -> String {
    format!(
        "I read the project.\n```json\n{{\"goal\":\"the goal\",\"tasks\":[{}]}}\n```\n",
        tasks.join(",")
    )
}

fn go(project: &Project, input: &str) -> Run {
    project.run(&["team", "build it"], input)
}

#[test]
fn a_whole_team_run() {
    let place = std::env::temp_dir().join(format!("twinpatch-team-{}", std::process::id()));
    std::fs::create_dir_all(&place).unwrap();
    // T1 and T2 wait for each other, so this works only if they run at the same time.
    let meet = |name: &str| format!("do:meet:{}/{name}", place.display());
    let project = team(
        &plan(&[
            task(
                "T1",
                &format!("{} do:write:a.txt=1", meet("a")),
                "a.txt",
                "",
                "test -f a.txt",
            ),
            task(
                "T2",
                &format!("{} do:write:b.txt=2", meet("b")),
                "b.txt",
                "",
                "test -f b.txt",
            ),
            // T3 sees the files of T1 and T2.
            task(
                "T3",
                "do:need:a.txt do:need:b.txt do:write:c.txt=3",
                "c.txt",
                "T1 T2",
                "test -f a.txt",
            ),
        ]),
        &[],
        &["expect:+++ b/c.txt", "say:Looks good to me."],
    );
    let head = project.git(&["rev-parse", "HEAD"]);
    let run = go(&project, "y\ny\nd\na\n");
    std::fs::remove_dir_all(&place).unwrap();
    assert!(run.ok, "{run:?}");
    for text in [
        "T1",
        "test -f a.txt",
        "Looks good to me.",
        "in the prompt: +++ b/c.txt",
    ] {
        assert!(run.out.contains(text), "{text} is not in {run:?}");
    }
    assert!(run.out.contains("Tests     pass"), "{run:?}");
    // There is one line about the cost. A second one in the table would say something else.
    assert!(!run.out.contains("not reported"), "{run:?}");
    // Three workers reported 0.5 each. Planner and reviewer reported nothing.
    assert!(run.out.contains("$1.50 (reported by 3 of 5)"), "{run:?}");
    for (file, content) in [("a.txt", "1"), ("b.txt", "2"), ("c.txt", "3")] {
        assert_eq!(project.read(file), content);
    }
    assert_eq!(project.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(project.git(&["diff", "--cached"]), "");
    project.git(&["add", "-A"]);
    project.git(&["reset", "-q", "--hard"]);
    assert_clean(&project);
}

#[test]
fn nothing_runs_before_the_approval() {
    let project = team(
        &plan(&[task(
            "T1",
            "do:write:a.txt=1",
            "a.txt",
            "",
            "touch ran-check",
        )]),
        &[],
        &[],
    );
    for input in ["y\nn\n", "y\n", "y\nmaybe\nn\n"] {
        let run = go(&project, input);
        // The user sees the check command, because it comes from an AI.
        assert!(run.out.contains("check: touch ran-check"), "{run:?}");
        assert!(!run.out.contains("[T1]"), "{run:?}");
        assert_clean(&project);
    }
    // The first question comes before the planner, because it already uses credits.
    let run = go(&project, "n\n");
    assert!(
        run.out.contains("credits") && !run.out.contains("[planner]"),
        "{run:?}"
    );
}

#[test]
fn a_wrong_plan_is_rejected() {
    let good = task("T1", "x", "a.txt", "", "true");
    let project = team(
        &plan(&[good.replace("\"role\"", "\"surprise\":1,\"role\"")]),
        &[],
        &[],
    );
    let run = go(&project, "y\ny\n");
    assert!(!run.ok && run.err.contains("surprise"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn the_planner_cannot_change_files_and_does_not_ask() {
    let project = team(
        &plan(&[task(
            "T1",
            "do:need-not:p.txt do:write:a.txt=1",
            "a.txt",
            "",
            "test -f a.txt",
        )]),
        &["ask:p.txt=1", "write:p.txt=1"],
        &["ask:r.txt=1"],
    );
    let run = go(&project, "y\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("[planner] answer=no"), "{run:?}");
    assert!(run.out.contains("[reviewer] answer=no"), "{run:?}");
    assert!(!run.out.contains("Allow this"), "{run:?}");
    assert!(!project.root.join("p.txt").exists() && !project.root.join("r.txt").exists());
    assert_eq!(project.read("a.txt"), "1");
}

#[test]
fn a_failed_check_gets_one_retry_with_the_output() {
    let title = "do:append:n.txt=x do:expect:needs-two";
    let project = team(
        &plan(&[task("T1", title, "n.txt", "", "sh check.sh")]),
        &[],
        &[],
    );
    project.write("check.sh", "echo needs-two; grep -q xx n.txt\n");
    project.commit();
    let run = go(&project, "y\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("not in the prompt: needs-two"), "{run:?}");
    assert!(run.out.contains("[T1] in the prompt: needs-two"), "{run:?}");
    assert!(!run.out.contains("Try again?"), "{run:?}");
    assert_eq!(project.read("n.txt"), "xx");
}

#[test]
fn a_retry_also_repeats_a_failed_setup() {
    let project = team(
        &plan(&[task(
            "T1",
            "do:need:tool.txt do:write:a.txt=1",
            "a.txt",
            "",
            "true",
        )]),
        &[],
        &[],
    );
    // The setup fails only the first time, like a download without a network.
    let mark = project.base.join("second-time");
    let setup = format!(
        "[project]\nsetup = 'test -f {0} || {{ touch {0}; exit 1; }}; touch tool.txt'\n",
        mark.display()
    );
    let settings = project.read("twinpatch.toml");
    project.write("twinpatch.toml", &settings.replace("[project]\n", &setup));
    project.commit();
    let run = go(&project, "y\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert!(!run.out.contains("Try again?"), "{run:?}");
    assert_eq!(project.read("a.txt"), "1");
    assert!(!project.root.join("tool.txt").exists());
}

#[test]
fn after_two_failures_the_user_decides() {
    let project = team(
        &plan(&[
            task("T1", "do:append:n.txt=x", "n.txt", "", "grep -q xxx n.txt"),
            task("T2", "do:write:b.txt=2", "b.txt", "T1", "true"),
            task("T3", "do:write:c.txt=3", "c.txt", "", "true"),
        ]),
        &[],
        &[],
    );
    // No third try: T1 and the task that needs it are not done, but T3 is.
    let run = go(&project, "y\ny\nn\na\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("Try again?"), "{run:?}");
    assert!(
        run.out.contains("T2: not done, because T1 is not done"),
        "{run:?}"
    );
    assert!(!project.root.join("n.txt").exists() && !project.root.join("b.txt").exists());
    assert_eq!(project.read("c.txt"), "3");
    project.git(&["add", "-A"]);
    project.git(&["reset", "-q", "--hard"]);

    // The third try works.
    let run = go(&project, "y\ny\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert_eq!(project.read("n.txt"), "xxx");
    assert_eq!(project.read("b.txt"), "2");
}

#[test]
fn tasks_with_the_same_file_run_one_after_the_other() {
    let lock = std::env::temp_dir().join(format!("twinpatch-lock-{}", std::process::id()));
    // "alone" fails if another agent is in the same place at the same time.
    let title = |line: &str| format!("do:alone:{} do:append:src/list.txt={line}", lock.display());
    let project = team(
        &plan(&[
            task("T1", &title("one."), "src/list.txt", "", "true"),
            task("T2", &title("two."), "./src/list.txt", "", "true"),
            task("T3", &title("three."), "src", "", "true"),
        ]),
        &[],
        &[],
    );
    let run = go(&project, "y\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert_eq!(project.read("src/list.txt"), "one.two.three.");
}

#[test]
fn a_conflict_between_tasks_is_done_again() {
    // Both tasks change a file that is not in their lists.
    let project = team(
        &plan(&[
            task(
                "T1",
                "do:write:a.txt=1 do:append:shared.txt=one.",
                "a.txt",
                "",
                "true",
            ),
            task(
                "T2",
                "do:write:b.txt=1 do:append:shared.txt=two.",
                "b.txt",
                "",
                "true",
            ),
        ]),
        &[],
        &[],
    );
    // The conflict must not leave anything in the project of the user.
    let run = go(&project, "y\ny\nq\n");
    assert!(run.ok, "{run:?}");
    assert_clean(&project);

    let run = go(&project, "y\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("shared.txt is not in its list"), "{run:?}");
    let shared = project.read("shared.txt");
    assert!(shared == "one.two." || shared == "two.one.", "{shared}");
}

#[test]
fn a_crashed_worker_and_a_failed_project_check() {
    let project = team(
        &plan(&[
            task("T1", "do:crash", "a.txt", "", "true"),
            task("T2", "do:write:broken.txt=1", "broken.txt", "", "true"),
        ]),
        &[],
        &["crash"],
    );
    let run = go(&project, "y\ny\nn\nq\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("T1: not done"), "{run:?}");
    assert!(run.out.contains("Tests     fail (1)"), "{run:?}");
    assert!(run.out.contains("project-check"), "{run:?}");
    assert!(run.out.contains("no review"), "{run:?}");
    assert_clean(&project);
}

#[test]
fn a_strange_file_name_cannot_change_the_terminal() {
    let project = team(
        &plan(&[task("T1", "do:strange-file", "a.txt", "", "true")]),
        &[],
        &[],
    );
    let run = go(&project, "y\ny\nd\nq\n");
    assert!(run.out.contains("is not in its list"), "{run:?}");
    assert!(!run.out.contains('\u{1b}'), "{run:?}");
}

#[test]
fn uses_the_model_of_the_role() {
    let project = team(
        &plan(&[task("T1", "do:model", "a.txt", "", "true")]),
        &["model"],
        &[],
    );
    let settings = project.read("twinpatch.toml");
    let with = |model: &str| {
        let role = "[roles.planner]\n";
        project.write(
            "twinpatch.toml",
            &settings.replace(role, &format!("{role}model = {model:?}\n")),
        );
        project.commit();
        go(&project, "y\nn\n")
    };
    let run = with("large");
    assert!(run.out.contains("model=large"), "{run:?}");
    let run = with("Small Model");
    assert!(run.out.contains("model=small"), "{run:?}");
    let run = with("huge");
    assert!(
        !run.ok && run.err.contains("huge") && run.err.contains("large"),
        "{run:?}"
    );
}

#[test]
fn the_user_can_edit_the_list() {
    let project = team(
        &plan(&[task("T1", "do:write:a.txt=1", "a.txt", "", "test -f a.txt")]),
        &[],
        &[],
    );
    // The first edit makes a mistake, and the second one repairs it.
    project.editor(
        "if grep -q ORIGINAL \"$1\"; then \
         sed 's/..\\/ORIGINAL/a.txt/; s/=1/=edited/' \"$1\" >\"$1.tmp\"; \
         else sed 's/\"a.txt\"/\"..\\/ORIGINAL\"/' \"$1\" >\"$1.tmp\"; \
         fi && mv \"$1.tmp\" \"$1\"",
    );
    let run = go(&project, "y\ne\ne\ny\na\n");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("The list has a mistake"), "{run:?}");
    assert_eq!(project.read("a.txt"), "edited");
}

#[test]
fn missing_roles_are_a_clear_error() {
    let project = Project::with_agents(&[("fake", &[])], "");
    let run = go(&project, "y\n");
    assert!(!run.ok && run.err.contains("[roles.planner]"), "{run:?}");
}

#[test]
fn ctrl_c_stops_all_workers() {
    let project = team(
        &plan(&[
            task("T1", "do:hang", "a.txt", "", "true"),
            task("T2", "do:hang", "b.txt", "", "true"),
        ]),
        &[],
        &[],
    );
    let mut child = project.start(&["team", "go"]);
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), b"y\ny\n").unwrap();
    let pids = [read_pids(&mut child), read_pids(&mut child)].concat();
    send_signal("INT", child.id());
    assert!(!finish(child).ok);
    assert!(!pids.iter().any(|pid| is_running(pid)));
    assert_clean(&project);
}
