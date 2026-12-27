//! Helpers for the tests: temporary git projects, and a way to run twinpatch in them.
#![allow(dead_code, clippy::unwrap_used)] // Each test file uses only some of these.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// No test waits longer than this for one thing.
const LIMIT: Duration = Duration::from_secs(20);

pub const TWINPATCH: &str = env!("CARGO_BIN_EXE_twinpatch");

/// The fake agent. `cargo test` builds it next to the twinpatch program.
pub fn fake_agent() -> String {
    let path = Path::new(TWINPATCH).with_file_name("examples/fake_agent");
    assert!(
        path.exists(),
        "fake agent not found, run: cargo build --examples"
    );
    path.to_str().unwrap().to_string()
}

/// A temporary folder with a git project in it. It is outside this repository.
pub struct Project {
    pub base: PathBuf,
    pub root: PathBuf,
}

impl Project {
    pub fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("twinpatch-test-{}-{number}", std::process::id());
        let base = std::env::temp_dir().canonicalize().unwrap().join(name);
        let root = base.join("project");
        std::fs::create_dir_all(&root).unwrap();
        let project = Self { base, root };
        project.git(&["init", "-q", "-b", "main"]);
        project.git(&["config", "user.name", "Test"]);
        project.git(&["config", "user.email", "test@example.com"]);
        project.write("README.md", "one\ntwo\nthree\n");
        project.commit();
        project
    }

    /// A project where each agent in `agents` is a fake agent with a list of actions.
    pub fn with_agents(agents: &[(&str, &[&str])], settings: &str) -> Self {
        let project = Self::new();
        project.settings(agents, settings);
        project
    }

    pub fn settings(&self, agents: &[(&str, &[&str])], settings: &str) {
        let mut text = format!("{settings}\n");
        for (name, actions) in agents {
            let actions: String = actions.iter().map(|a| format!(" '{a}'")).collect();
            let command = format!("{}{actions}", fake_agent());
            text += &format!(
                "[agents.{name}]\ncommand = \"\"\"{}\"\"\"\n",
                command.replace('\\', "\\\\")
            );
        }
        self.write("twinpatch.toml", &text);
        self.commit();
    }

    pub fn write(&self, path: &str, content: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join(path)).unwrap()
    }

    pub fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "test"]);
    }

    pub fn git(&self, args: &[&str]) -> String {
        let output = self.environment(Command::new("git").args(args)).output();
        let output = output.unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Keeps the tests away from the real home folder and the real git settings.
    fn environment<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        // Programs from `program` come before the real ones.
        let path = std::env::var("PATH").unwrap();
        command
            .env(
                "PATH",
                format!("{}:{path}", self.base.join("bin").display()),
            )
            .current_dir(&self.root)
            .env("HOME", &self.base)
            .env("XDG_CACHE_HOME", self.cache())
            .env("XDG_DATA_HOME", self.base.join("data"))
            .env("EDITOR", self.base.join("editor"))
            .env_remove("VISUAL")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            // For the demo: its folder is here, and its agents do not wait.
            .env("TMPDIR", &self.base)
            .env("TWINPATCH_DEMO_FAST", "1")
    }

    /// Makes a small program that twinpatch starts as the text editor.
    pub fn editor(&self, script: &str) {
        write_program(&self.base.join("editor"), script);
    }

    /// Makes a small program that replaces a real one, for example `cp`. In the script, `$REAL`
    /// is the path of the real programs.
    pub fn program(&self, name: &str, script: &str) {
        std::fs::create_dir_all(self.base.join("bin")).unwrap();
        let script = format!("REAL=\"${{PATH#*:}}\"\n{script}");
        write_program(&self.base.join("bin").join(name), &script);
    }

    pub fn cache(&self) -> PathBuf {
        self.base.join("cache")
    }

    pub fn start(&self, args: &[&str]) -> Child {
        self.environment(Command::new(TWINPATCH).args(args))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Runs twinpatch, types `input`, and waits for the end.
    pub fn run(&self, args: &[&str], input: &str) -> Run {
        let mut child = self.start(args);
        let mut stdin = child.stdin.take().unwrap();
        // twinpatch may stop before it reads the input. That is not an error here.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);
        finish(child)
    }
}

fn write_program(path: &Path, script: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(path, mode).unwrap();
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[derive(Debug)]
pub struct Run {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Self {
            ok: output.status.success(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

/// Nothing of a run is left: no folder, no worktree, no branch, and a clean project.
pub fn assert_clean(project: &Project) {
    assert_eq!(project.git(&["status", "--porcelain"]), "");
    assert_eq!(project.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(project.git(&["branch", "--list", "twinpatch/*"]), "");
    let runs = std::fs::read_dir(project.cache().join("twinpatch"));
    assert_eq!(runs.map_or(0, |runs| runs.count()), 0);
}

/// Waits for the end of twinpatch, but not forever.
pub fn finish(mut child: Child) -> Run {
    let (id, done) = (child.id(), Arc::new(AtomicBool::new(false)));
    let watcher_done = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(LIMIT);
        if !watcher_done.load(Ordering::Relaxed) {
            send_signal("KILL", id);
        }
    });
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    done.store(true, Ordering::Relaxed);
    let killed = std::os::unix::process::ExitStatusExt::signal(&output.status) == Some(9);
    assert!(!killed, "twinpatch did not finish in time: {output:?}");
    Run::from(output)
}

pub fn is_running(pid: &str) -> bool {
    // A "Z" process has ended. The system has only not cleaned it up yet.
    let output = Command::new("ps").args(["-o", "stat=", "-p", pid]).output();
    let state = String::from_utf8(output.unwrap().stdout).unwrap();
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Reads the output of a running twinpatch until the fake agent has said its process numbers.
/// It reads single bytes, so that the next call finds everything that comes later.
pub fn read_pids(child: &mut Child) -> Vec<String> {
    use std::io::Read;
    let (mut line, mut byte) = (String::new(), [0]);
    while child.stdout.as_mut().unwrap().read(&mut byte).unwrap() > 0 {
        if byte != *b"\n" {
            line.push(byte[0].into());
        } else if let Some((_, pids)) = std::mem::take(&mut line).split_once("pids=") {
            return pids.split(',').map(|p| p.trim().to_string()).collect();
        }
    }
    panic!("the agent did not say its process numbers");
}

pub fn send_signal(signal: &str, pid: u32) {
    let status = Command::new("kill")
        .args(["-s", signal, &pid.to_string()])
        .status();
    assert!(status.unwrap().success());
}
