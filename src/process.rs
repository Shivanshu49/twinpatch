//! Starts other programs so that none of them stays open after twinpatch stops.
//!
//! twinpatch does not start an agent directly. It starts itself again as a small "guard":
//!
//!   twinpatch guard --parent <twinpatch> --run <run ID> --folder <folder> --port <port>
//!     -- <program> <arguments>
//!
//! The guard and everything it starts are one "process group", which can be stopped together.
//! The guard also watches twinpatch. If twinpatch crashes, the guard stops the whole group.

use std::collections::BTreeSet;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use tokio::process::Command;
use tokio::signal::unix::{SignalKind, signal};

use crate::workspace::GIT_VARIABLES;

/// Builds the guard command: the program to start, and its list of arguments.
pub fn guarded(
    run: &str,
    folder: &Path,
    port: u16,
    command: &[String],
) -> Result<(PathBuf, Vec<String>), String> {
    let program = this_program()?;
    let folder = folder
        .to_str()
        .ok_or("the folder name is not valid text (UTF-8)")?;
    let (parent, port) = (std::process::id().to_string(), port.to_string());
    let mut arguments: Vec<String> = [
        "guard", "--parent", &parent, "--run", run, "--folder", folder, "--port", &port, "--",
    ]
    .map(String::from)
    .to_vec();
    arguments.extend_from_slice(command);
    Ok((program, arguments))
}

/// The path of the running twinpatch, to start it a second time.
pub fn this_program() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|error| format!("cannot find the twinpatch program: {error}"))
}

/// Finds a free port for the variable PORT. It never gives the same port two times.
pub fn free_port() -> Result<u16, String> {
    static GIVEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());
    let failed = |error: std::io::Error| format!("cannot find a free port: {error}");
    for _ in 0..100 {
        // With port 0, the system picks a free port. It is free again after this line.
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|listener| listener.local_addr())
            .map_err(failed)?
            .port();
        if GIVEN.lock().is_ok_and(|mut given| given.insert(port)) {
            return Ok(port);
        }
    }
    Err("cannot find a free port".into())
}

/// The guard itself. It runs `command` in `folder` and ends with the same exit code.
/// The program finds `port` in the variable PORT.
pub async fn guard(parent: u32, folder: &Path, port: Option<u16>, command: &[String]) -> ExitCode {
    let Some((program, arguments)) = command.split_first() else {
        return ExitCode::from(127);
    };
    // Listening for TERM means that the guard does not die from it. The program gets the same
    // signal and can end in its own way, and then the guard ends too.
    let _term = signal(SignalKind::terminate());
    let mut start = Command::new(program);
    for variable in GIT_VARIABLES {
        start.env_remove(variable);
    }
    if let Some(port) = port {
        start.env("PORT", port.to_string());
    }
    let mut child = match start.args(arguments).current_dir(folder).spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("cannot start {program}: {error}");
            return ExitCode::from(127);
        }
    };
    loop {
        tokio::select! {
            status = child.wait() => {
                // The program ended, but something that it started can still be open.
                stop_if_alone(parent).await;
                // twinpatch can be dead here and still look alive for some milliseconds. So the
                // guard never leaves the rest to twinpatch.
                stop_others().await;
                let code = status.ok().and_then(|status| status.code());
                return ExitCode::from(code.and_then(|c| u8::try_from(c).ok()).unwrap_or(1));
            }
            () = tokio::time::sleep(Duration::from_secs(1)) => {
                stop_if_alone(parent).await;
            }
        }
    }
}

/// Stops the guard and its whole group if twinpatch does not run any more.
async fn stop_if_alone(parent: u32) {
    // When a parent process dies, its children get a different parent.
    if std::os::unix::process::parent_id() != parent {
        signal_group("KILL", std::process::id()).await;
    }
}

/// Stops everything in the group of the guard, but not the guard itself: twinpatch still needs
/// its exit code.
async fn stop_others() {
    let guard = std::process::id().to_string();
    // A process can start a new one before it stops, so look again. The limit is for a process
    // that the guard is not allowed to stop.
    for _ in 0..10 {
        let list = ps(&["-A", "-o", "pid=,ppid=,pgid=,stat="]).await;
        let others: Vec<String> = list
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                let [process, parent, group, state] = words[..] else {
                    return None;
                };
                // The only child of the guard is `ps` itself. "Z" means that a process has ended.
                let is_other = process != guard && parent != guard && !state.starts_with('Z');
                (group == guard && is_other).then(|| process.to_string())
            })
            .collect();
        if others.is_empty() {
            return;
        }
        kill("KILL", &others).await;
    }
}

/// Sends a signal to a process group: "TERM" asks it to stop, "KILL" stops it at once.
/// If the group is already gone, nothing happens.
pub async fn signal_group(signal: &str, group: u32) {
    kill(signal, &[format!("-{group}")]).await;
}

/// Sends a signal to processes. A number with a "-" before it means a whole group.
pub async fn kill(signal: &str, targets: &[String]) {
    let _ = Command::new("kill")
        .args(["-s", signal, "--"])
        .args(targets)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Runs `ps` and returns its output.
async fn ps(arguments: &[&str]) -> Result<String, String> {
    // "-ww" means that long lines are not cut.
    let output = Command::new("ps").arg("-ww").args(arguments).output().await;
    let output = output.map_err(|error| format!("cannot run ps: {error}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// True if this process number belongs to a running twinpatch.
pub async fn is_twinpatch(process: u32) -> Result<bool, String> {
    let command = ps(&["-o", "args=", "-p", &process.to_string()]).await?;
    Ok(command.contains("twinpatch"))
}

/// True if the inner race of a demo still runs. It can outlive the outer program for a moment,
/// because it stops its agents and deletes its files first.
pub async fn is_demo_open(owner: u32) -> Result<bool, String> {
    let list = ps(&["-A", "-o", "stat=,args="]).await?;
    Ok(has_demo_inside(&list, owner))
}

/// True if `ps` output (`stat=,args=`) has a live `demo --inside --parent <owner>` process.
fn has_demo_inside(ps_output: &str, owner: u32) -> bool {
    let owner = owner.to_string();
    ps_output.lines().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some((state, args)) = words.split_first() else {
            return false;
        };
        !state.starts_with('Z')
            && args
                .windows(4)
                .any(|part| part == ["demo", "--inside", "--parent", owner.as_str()])
    })
}

/// Stops everything that belongs to a run and is still open.
pub async fn stop_run(id: &str) -> Result<(), String> {
    let list = ps(&["-A", "-o", "pgid=,args="]).await?;
    for group in guard_groups(&list, id) {
        signal_group("KILL", group).await;
    }
    Ok(())
}

/// Synchronous version of `stop_run`, for `Drop` cleanup after a crash or early return.
pub fn stop_run_sync(id: &str) {
    for _ in 0..20 {
        let Ok(output) = std::process::Command::new("ps")
            .args(["-ww", "-A", "-o", "pgid=,args="])
            .stdin(Stdio::null())
            .output()
        else {
            return;
        };
        let list = String::from_utf8_lossy(&output.stdout);
        let groups = guard_groups(&list, id);
        if groups.is_empty() {
            return;
        }
        let targets: Vec<String> = groups
            .into_iter()
            .map(|group| format!("-{group}"))
            .collect();
        let _ = std::process::Command::new("kill")
            .args(["-s", "KILL", "--"])
            .args(&targets)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Finds process group IDs of `twinpatch guard` processes belonging to run `id`.
fn guard_groups(ps_output: &str, id: &str) -> Vec<u32> {
    let mut groups = Vec::new();
    for line in ps_output.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        // This is how `guarded` starts a guard.
        let is_guard = words
            .windows(5)
            .any(|part| matches!(part, ["guard", "--parent", _, "--run", run] if *run == id));
        if let (true, Some(Ok(group))) = (is_guard, words.first().map(|word| word.parse())) {
            groups.push(group);
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::has_demo_inside;

    #[test]
    fn has_demo_inside_matches_only_live_exact_parent_pid() {
        let output = "\
S /usr/local/bin/twinpatch demo --inside --parent 123\n\
S+ /tmp/my folder/twinpatch demo --inside --parent 456 --plain\n\
S /usr/local/bin/twinpatch demo --inside --parent 1234\n\
Z /usr/local/bin/twinpatch demo --inside --parent 789\n\
Z+ /usr/local/bin/twinpatch demo --inside --parent 789 --plain\n";
        assert!(has_demo_inside(output, 123));
        assert!(has_demo_inside(output, 456));
        assert!(has_demo_inside(output, 1234));
        assert!(!has_demo_inside(output, 12));
        assert!(!has_demo_inside(output, 789));
        assert!(!has_demo_inside(
            "S /usr/local/bin/twinpatch demo --inside --parent 1234 --plain\n",
            123
        ));
    }
}
