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
    let program = std::env::current_exe()
        .map_err(|error| format!("cannot find the twinpatch program: {error}"))?;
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
                // Normally twinpatch stops that. Without twinpatch, the guard has to do it.
                stop_if_alone(parent).await;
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

/// Sends a signal to a process group: "TERM" asks it to stop, "KILL" stops it at once.
/// If the group is already gone, nothing happens.
pub async fn signal_group(signal: &str, group: u32) {
    // The "-" before the number means "the whole group".
    let _ = Command::new("kill")
        .args(["-s", signal, "--", &format!("-{group}")])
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

/// Stops everything that belongs to a run and is still open.
pub async fn stop_run(id: &str) -> Result<(), String> {
    for line in ps(&["-A", "-o", "pgid=,args="]).await?.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        // This is how `guarded` starts a guard.
        let is_guard = words
            .windows(5)
            .any(|part| matches!(part, ["guard", "--parent", _, "--run", run] if *run == id));
        if let (true, Some(Ok(group))) = (is_guard, words.first().map(|word| word.parse())) {
            signal_group("KILL", group).await;
        }
    }
    Ok(())
}
