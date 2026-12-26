//! The commands of twinpatch.

mod agent;
mod config;
mod process;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

use config::Config;
use ui::plain::Plain;

/// Give one coding task to two AI agents, compare the results, keep the better one.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Send one prompt to one agent and print the answer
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
        Command::Ask { agent, prompt } => ask(&agent, prompt).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn ask(name: &str, prompt: String) -> Result<(), String> {
    let folder = std::env::current_dir()
        .map_err(|error| format!("cannot find the current folder: {error}"))?;
    let config = Config::load(&folder)?;
    let job = agent::Job {
        name: name.into(),
        command: config.agent(name)?.command.clone(),
        run: "ask".into(),
        folder,
        prompt,
        limit: Duration::from_secs(30 * 60),
    };
    let stop = stop_on_signal()?;
    let (sender, events) = mpsc::channel(100);
    Plain::default()
        .show(events, agent::run(job, sender, stop))
        .await
        .map_err(|error| format!("{name}: {error}"))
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
