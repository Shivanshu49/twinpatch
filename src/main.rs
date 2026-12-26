//! The commands of twinpatch.

mod agent;
mod check;
mod config;
mod process;
mod race;
mod ui;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

use config::Config;
use race::Task;
use ui::plain::Plain;
use workspace::{Project, Run};

/// Give one coding task to two AI agents, compare the results, keep the better one.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Send one prompt to one agent. It works in a temporary copy, so your project does not change
    Ask { agent: String, prompt: String },
    /// Internal: runs a program and stops it when twinpatch stops
    #[command(hide = true)]
    Guard {
        #[arg(long)]
        parent: u32,
        #[arg(long)]
        run: String,
        #[arg(long)]
        folder: PathBuf,
        #[arg(last = true)]
        command: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Guard {
            parent,
            folder,
            command,
            run: _, // Only visible in the process list, so that a run can be found there.
        } => return process::guard(parent, &folder, &command).await,
        Command::Ask { agent, prompt } => ask(&agent, &prompt).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// One agent works in its own worktree. The user sees the answer, the diff and the check.
/// Nothing changes in the project.
async fn ask(name: &str, prompt: &str) -> Result<(), String> {
    let (project, config) = open_project()?;
    config.agent(name)?;
    project.check_clean()?;
    let stop = stop_on_signal()?;
    let mut run = Run::create(&project)?;
    let task = Task::prepare(&run, &config, name, prompt)?;

    let (sender, events) = mpsc::channel(100);
    let mut screen = Plain::default();
    let outcome = screen.show(events, task.work(sender, stop)).await;
    run.remove()?;

    if let Some(error) = outcome.error {
        return Err(format!("{}: {error}", outcome.name));
    }
    if !outcome.patch.files.is_empty() {
        screen.line(&format!("\n{}", outcome.patch.text));
    }
    if let Some(check) = outcome.check {
        if !check.passed {
            screen.line(&check.output);
        }
        screen.line(&format!("check: {}", check.result));
    }
    Ok(())
}

/// Finds the git project of the current folder and reads its settings.
fn open_project() -> Result<(Project, Config), String> {
    let folder = std::env::current_dir()
        .map_err(|error| format!("cannot find the current folder: {error}"))?;
    let project = Project::find(&folder)?;
    let config = Config::load(&project.root)?;
    Ok((project, config))
}

/// Listens for Ctrl+C, a normal kill and a closed terminal.
/// Without this, twinpatch would end at once and could not stop the agents.
fn stop_on_signal() -> Result<agent::Stop, String> {
    let (sender, stop) = watch::channel(false);
    for kind in [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
    ] {
        let mut signals =
            signal(kind).map_err(|error| format!("cannot listen for signals: {error}"))?;
        let sender = sender.clone();
        tokio::spawn(async move {
            signals.recv().await;
            let _ = sender.send(true);
        });
    }
    Ok(stop)
}
