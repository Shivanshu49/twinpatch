//! The decision screen in plain text: only the differences between two results.
#![allow(clippy::unwrap_used)]
mod common;

use common::{Project, Run, assert_clean};

fn project(a: &[&str], b: &[&str], settings: &str) -> Project {
    let settings = format!("[race]\nagents = [\"a\", \"b\"]\n[project]\n{settings}");
    Project::with_agents(&[("a", a), ("b", b)], &settings)
}

/// The text between the title of the decision and the menu.
fn decision(run: &Run) -> &str {
    let (_, text) = run.out.split_once("What is different\n").unwrap();
    text.split_once("[1] show").unwrap().0
}

fn decide(project: &Project) -> String {
    let run = project.run(&["race", "go"], "y\nq\n");
    assert!(run.ok, "{run:?}");
    assert_clean(project);
    decision(&run).to_string()
}

#[track_caller]
fn has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part:?} is not in\n{text}");
    }
}

#[test]
fn shows_tests_and_files_of_only_one_agent_but_no_diff() {
    let project = project(
        &["write:both.txt=1\\n", "write:src/a.txt=from-a\\n"],
        &["write:both.txt=2\\n", "write:src/b.txt=from-b\\n"],
        "check = 'test -f src/a.txt'",
    );
    let run = project.run(&["race", "go"], "y\nq\n");
    let text = decision(&run);
    has(text, &["a pass", "b fail (1)", "Only a", "src/a.txt"]);
    has(text, &["Only b", "src/b.txt", "No risk was found"]);
    // A file that both changed is not a file of only one agent.
    assert!(!text.contains("both.txt"), "{text}");
    // The code itself comes only after a question.
    assert!(!run.out.contains("+from-a"), "{run:?}");
    let run = project.run(&["race", "go"], "y\n1\nq\n");
    assert!(run.out.contains("+from-a"), "{run:?}");
}

#[test]
fn shows_cross_test_failures() {
    let check = r#"check = 'for t in tests/*.sh; do echo "run $t"; sh "$t" || { echo "test $t ... FAILED"; exit 1; }; done'"#;
    let a: &[&str] = &["write:app.txt=a", "write:tests/a_test.sh=grep -q a app.txt"];
    let b: &[&str] = &["write:app.txt=b", "write:tests/b_test.sh=true"];
    let text = decide(&project(a, b, check));
    has(&text, &["a tests on b: fail (1), tests/a_test.sh"]);
    // The simple words come first. They blame nobody.
    let simple = "b fails a test that a wrote: tests/a_test.sh.\n\
                  Look at both diffs and decide who is right.\n\nTests ";
    assert!(text.starts_with(simple), "{text}");
    // A cross-test without a problem is not a difference.
    assert!(!text.contains("b tests on a"), "{text}");

    // Without the name of a test, the sentence does not invent one.
    let no_name =
        r#"check = 'for t in tests/*.sh; do sh "$t" || { echo "error: broken"; exit 1; }; done'"#;
    let text = decide(&project(a, b, no_name));
    let simple = "b fails a test that a wrote.\nLook at both diffs";
    assert!(text.starts_with(simple), "{text}");
    has(&text, &["fail (1), no test name: error: broken"]);

    let run = project(a, b, check).run(&["race", "--no-cross", "go"], "y\nq\n");
    assert!(!decision(&run).to_lowercase().contains("cross"), "{run:?}");
}

#[test]
fn flags_new_dependencies() {
    let project = project(
        &[
            r#"write:package.json={"scripts":{"lint":"eslint"},"dependencies":{"left":"1","zod":"3"}}"#,
            "write:Cargo.toml=[dependencies]\\nserde = \"2\"\\n[dev-dependencies]\\nrand = \"1\"\\n",
        ],
        // Another version of the same package is not a new dependency.
        &[
            r#"write:package.json={"dependencies":{"left":"2"}}"#,
            "write:requirements.txt=flask==1\\nrequests>=2\\n",
        ],
        "",
    );
    project.write("package.json", r#"{"dependencies":{"left":"1"}}"#);
    project.write("Cargo.toml", "[dependencies]\nserde = \"1\"\n");
    project.write("requirements.txt", "flask==1\n");
    project.commit();
    let text = decide(&project);
    has(
        &text,
        &["new dependency: rand (Cargo.toml), zod (package.json)"],
    );
    has(&text, &["new dependency: requests (requirements.txt)"]);
    for old in ["left (", "serde (", "flask (", "lint"] {
        assert!(!text.contains(old), "{old} is in\n{text}");
    }
}

#[test]
fn flags_deleted_and_skipped_tests() {
    let project = project(
        &["delete:tests/old_test.py"],
        &["write:tests/two_test.py=@pytest.mark.skip\\ndef test_one(): pass\\n"],
        "",
    );
    project.write("tests/old_test.py", "def test_old(): pass\n");
    let two = "def test_one(): pass\n\ndef test_two(): pass\n";
    project.write("tests/two_test.py", two);
    project.commit();
    let text = decide(&project);
    has(&text, &["deleted test file: tests/old_test.py"]);
    has(&text, &["skipped test: tests/two_test.py"]);
    has(&text, &["fewer tests: tests/two_test.py"]);
}

#[test]
fn flags_config_ci_lock_files_and_a_large_diff() {
    let many = "write:big.txt=".to_string() + &"x\\n".repeat(1200);
    let project = project(
        &[
            "write:.github/workflows/test.yml=on: push\\n",
            "write:package-lock.json={}\\n",
            "write:tsconfig.json={}\\n",
        ],
        &[&many, "write:src/config/orders.ts=1\\n"],
        "",
    );
    let text = decide(&project);
    has(&text, &["CI: .github/workflows/test.yml"]);
    has(&text, &["lock file: package-lock.json"]);
    has(&text, &["config: tsconfig.json"]);
    has(&text, &["very large diff: +1201 -0"]);
    assert!(!text.contains("config: src/config"), "{text}");
}

#[test]
fn a_long_list_is_short_and_names_are_safe() {
    let files: Vec<String> = (10..40).map(|n| format!("write:many/f{n}.txt=1")).collect();
    let mut a: Vec<&str> = files.iter().map(String::as_str).collect();
    // A file name with a terminal control code.
    a.push("strange-file");
    let text = decide(&project(&a, &["say:hi"], ""));
    has(&text, &["and 26 more", "b no changes"]);
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.lines().count() <= 18, "{text}");
}

#[test]
fn an_agent_without_a_result_has_no_decision() {
    let project = project(&["write:a.txt=1"], &["crash"], "");
    let text = decide(&project);
    has(&text, &["b no result", "Only a", "a.txt"]);
}

#[test]
fn a_file_name_with_other_letters_hides_nothing() {
    let project = project(
        &[
            "write:tests/é_test.py=@pytest.mark.skip\\n",
            "write:a.txt=1",
        ],
        &["write:b.txt=1"],
        "",
    );
    let text = decide(&project);
    has(&text, &["skipped test: tests/é_test.py"]);
}

#[test]
fn many_dependency_files_do_not_block_the_screen() {
    let project = project(&["many:300"], &["write:b.txt=1"], "");
    // Each read starts git two times, so twinpatch reads only the first files.
    project.program(
        "git",
        "echo \"$*\" >>\"$HOME/git-calls\"; PATH=\"$REAL\" exec git \"$@\"",
    );
    let text = decide(&project);
    has(
        &text,
        &[
            "new dependency: zod (m/1/package.json)",
            "changed dependency file: m/",
        ],
    );
    let calls = std::fs::read_to_string(project.base.join("git-calls")).unwrap();
    let reads = calls
        .lines()
        .filter(|call| call.contains("cat-file"))
        .count();
    assert!(reads <= 100, "{reads}");
}
