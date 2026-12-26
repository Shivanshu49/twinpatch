//! Runs the setup and check commands with a time limit.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::agent::{Stop, clean, stopped};
use crate::process;

const LINES: usize = 200;

pub struct Check {
    pub passed: bool,
    /// For people: "pass", "fail (2)" or "fail (time limit)".
    pub result: String,
    /// The last 200 lines of the output.
    pub output: String,
}

/// Why a command did not end by itself.
enum Reason {
    TimeLimit,
    Stopped,
}

/// Makes a shell command. Use it only for the user's own setup and check commands,
/// never for text from an agent.
pub fn shell(command: &str) -> Vec<String> {
    ["sh", "-c", command].map(String::from).to_vec()
}

/// Runs a command in `folder`. The output goes to the file `log`.
/// It returns an error if the command cannot run, or if the user stopped it.
pub async fn run(
    run: &str,
    folder: &Path,
    command: &[String],
    log: &Path,
    limit: Duration,
    stop: Stop,
) -> Result<Check, String> {
    let failed = |error: std::io::Error| format!("cannot run {command:?}: {error}");
    let (program, arguments) = process::guarded(run, folder, command)?;
    let output = File::create(log).map_err(failed)?;
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(failed)?)
        .stderr(output)
        .process_group(0) // Its own group, so that it can be stopped with all its children.
        .spawn()
        .map_err(failed)?;
    let group = child.id().ok_or("the command ended too early")?;

    let end = tokio::select! {
        status = child.wait() => Ok(status.map_err(failed)?),
        () = tokio::time::sleep(limit) => Err(Reason::TimeLimit),
        () = stopped(stop) => Err(Reason::Stopped),
    };
    if end.is_err() {
        // First ask the programs to stop. Give them two seconds.
        process::signal_group("TERM", group).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
    // Also after a normal end: a server that a test started can still be open.
    process::signal_group("KILL", group).await;
    let _ = child.wait().await;

    let (passed, result) = match end {
        Ok(status) if status.success() => (true, "pass".to_string()),
        Ok(status) => (false, format!("fail ({})", status.code().unwrap_or(-1))),
        Err(Reason::TimeLimit) => (false, "fail (time limit)".to_string()),
        Err(Reason::Stopped) => return Err("stopped".into()),
    };
    Ok(Check {
        passed,
        result,
        output: last_lines(log).map_err(failed)?,
    })
}

fn last_lines(log: &Path) -> std::io::Result<String> {
    let mut file = File::open(log)?;
    // The file can be very large, so read only the end of it.
    let start = file.metadata()?.len().saturating_sub(256 * 1024);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = clean(&String::from_utf8_lossy(&bytes));
    let lines: Vec<&str> = text.lines().collect();
    Ok(lines[lines.len().saturating_sub(LINES)..].join("\n"))
}
