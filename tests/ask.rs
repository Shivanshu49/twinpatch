//! Tests for `twinpatch ask`, with the fake agent.
#![allow(clippy::unwrap_used)]
mod common;

use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

use common::{Project, TWINPATCH, finish, is_running, read_pids, send_signal, wait_until};

#[test]
fn prints_the_answer() {
    let project = Project::with_agents(&[("fake", &[])], "");
    let run = project.run(&["ask", "fake", "What is 2+2?"], "");
    assert!(run.ok, "{run:?}");
    assert!(run.out.contains("What is 2+2?"), "{run:?}");
}

#[test]
fn permission_is_given_only_for_y() {
    let project = Project::with_agents(&[("fake", &["ask:new.txt=x"])], "");
    // The last input is empty: the user closed the input.
    for (input, answer) in [
        ("y\n", "answer=once"),
        ("n\n", "answer=no"),
        ("\n", "answer=no"),
        ("yes please\n", "answer=no"),
        ("", "answer=no"),
    ] {
        let run = project.run(&["ask", "fake", "go"], input);
        assert!(run.out.contains(answer), "input {input:?}: {run:?}");
        assert!(run.out.contains("Write"), "shows the question: {run:?}");
    }
}

#[test]
fn switches_the_agent_to_a_mode_that_asks() {
    let project = Project::with_agents(&[("fake", &["mode"])], "");
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(run.out.contains("mode=default"), "{run:?}");
}

#[test]
fn removes_terminal_control_codes() {
    let project = Project::with_agents(&[("fake", &["control", "ask:a.txt=1"])], "");
    let run = project.run(&["ask", "fake", "go"], "n\n");
    assert!(run.out.contains("red"), "{run:?}");
    for bad in ['\u{1b}', '\u{7}', '\u{202e}'] {
        assert!(!run.out.contains(bad), "{run:?}");
    }
}

#[test]
fn unknown_agent_is_a_clear_error() {
    let project = Project::with_agents(&[("fake", &[])], "");
    let run = project.run(&["ask", "nobody", "go"], "");
    assert!(!run.ok);
    assert!(
        run.err.contains("nobody") && run.err.contains("fake"),
        "{run:?}"
    );
}

#[test]
fn signed_out_agent_shows_what_to_do() {
    let project = Project::with_agents(&[("fake", &["signed-out"])], "");
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(!run.ok);
    assert!(run.err.contains("not signed in"), "{run:?}");
}

#[test]
fn a_wrong_api_key_names_the_variable_and_never_shows_the_key() {
    let key = "sk-ant-api03-Secret_123456789";
    let text = format!("Invalid API key: {key}. Fix it");
    let (error, say) = (format!("error:{text}"), format!("say:{text}"));
    let project = Project::with_agents(
        &[
            ("claude", &[&error]),
            ("codex", &[&say]),
            ("other", &[&error]),
        ],
        "",
    );
    // Some agents send an error, others only write a text and stop normally.
    for (agent, variable) in [
        ("claude", "ANTHROPIC_API_KEY"),
        ("codex", "OPENAI_API_KEY"),
        ("other", "the matching variable"),
    ] {
        let run = project.run(&["ask", agent, "go"], "");
        let all = format!("{}{}", run.out, run.err);
        assert!(all.contains("Invalid API key"), "{run:?}");
        assert!(all.contains(&format!("heck {variable}")), "{run:?}");
        assert!(!all.contains("Secret"), "{run:?}");
    }
}

#[test]
fn missing_program_and_crash_are_clear_errors() {
    let project = Project::with_agents(&[("fake", &["crash"])], "");
    let run = project.run(&["ask", "fake", "go"], "");
    assert!(!run.ok);
    assert!(run.err.contains("fake"), "{run:?}");

    project.write(
        "twinpatch.toml",
        "[agents.gone]\ncommand = \"no-such-program-here\"\n",
    );
    project.commit();
    let run = project.run(&["ask", "gone", "go"], "");
    assert!(!run.ok);
    assert!(run.err.contains("no-such-program-here"), "{run:?}");
}

#[test]
fn ctrl_c_leaves_no_process() {
    let project = Project::with_agents(&[("fake", &["hang"])], "");
    // INT is Ctrl+C, TERM is a normal kill, HUP is a closed terminal.
    for signal in ["INT", "TERM", "HUP"] {
        let mut child = project.start(&["ask", "fake", "go"]);
        let pids = read_pids(&mut child);
        assert_eq!(pids.len(), 2);
        assert!(pids.iter().all(|pid| is_running(pid)));
        // After this time the fake agent is blocked and ignores that its input closes.
        std::thread::sleep(Duration::from_millis(400));
        send_signal(signal, child.id());
        assert!(!finish(child).ok);
        for pid in &pids {
            wait_until("agent process ends", || !is_running(pid));
        }
    }
}

#[test]
fn the_guard_leaves_nothing_open_even_if_twinpatch_looks_alive() {
    // After a hard kill, the system shows twinpatch as running for a few more milliseconds. If the
    // agent ends in this short time, only the guard can stop the rest. Here the test takes the
    // place of that twinpatch: it is alive, but it stops nothing.
    let me = std::process::id().to_string();
    let output = Command::new(TWINPATCH)
        .args(["guard", "--parent", &me, "--run", "r-test"])
        .args(["--folder", "/", "--", "sh", "-c"])
        .arg("sleep 60 >/dev/null 2>&1 & echo $!; exit 7")
        .process_group(0)
        .output()
        .unwrap();
    // The exit code decides pass or fail, so it must stay the same.
    assert_eq!(output.status.code(), Some(7));
    let left = String::from_utf8(output.stdout).unwrap();
    wait_until("the rest ends", || !is_running(left.trim()));
}

#[test]
fn a_killed_twinpatch_leaves_no_process() {
    let project = Project::with_agents(&[("fake", &["hang"])], "");
    // Without a wait, the agent ends by itself but its child stays. With it, the agent is blocked.
    for wait in [0, 400] {
        let mut child = project.start(&["ask", "fake", "go"]);
        let pids = read_pids(&mut child);
        std::thread::sleep(Duration::from_millis(wait));
        // KILL cannot be caught, so twinpatch itself cannot clean up here.
        send_signal("KILL", child.id());
        child.wait().unwrap();
        for pid in &pids {
            wait_until("agent process ends", || !is_running(pid));
        }
    }
}
