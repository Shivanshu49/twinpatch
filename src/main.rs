//! The commands of twinpatch.

mod agent;
mod check;
mod config;
mod copy;
mod cross;
mod decide;
mod demo;
mod process;
mod race;
mod review;
mod store;
mod team;
mod ui;
mod workspace;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

use agent::Stop;
use config::Config;
use cross::Cross;
use race::{Outcome, Racer, Task};
use ui::plain::Plain;
use ui::screen::Window;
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
    /// Try a race with two fake agents, without a sign-in and without credits
    Demo {
        /// Use plain text also in a terminal, without the full screen
        #[arg(long)]
        plain: bool,
        /// Internal: the race of the demo, in its temporary project
        #[arg(long, hide = true)]
        inside: bool,
    },
    /// Internal: one of the two fake agents of the demo
    #[command(hide = true)]
    DemoAgent { name: String },
    /// Make the settings file twinpatch.toml
    Init,
    /// Check git, Node.js and each agent
    Doctor,
    /// Give one task to two agents, compare the results and pick one
    Race {
        task: String,
        /// Use plain text also in a terminal, without the full screen
        #[arg(long)]
        plain: bool,
        /// Do not run the tests of each agent on the code of the other one
        #[arg(long)]
        no_cross: bool,
    },
    /// Let one agent do a task and another one review it. You pick the version
    Review { task: String },
    /// Let a planner split a big goal into tasks, and let other agents do them
    Team { goal: String },
    /// Show how often each agent won
    Stats {
        /// Count only the races of the current project
        #[arg(long)]
        project: bool,
    },
    /// Remove old worktrees and stop lost processes
    Clean,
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
        /// The program gets this number in the variable PORT
        #[arg(long)]
        port: Option<u16>,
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
            port,
            command,
            run: _, // Only visible in the process list, so that a run can be found there.
        } => return process::guard(parent, &folder, port, &command).await,
        Command::Demo {
            plain,
            inside: false,
        } => match start_demo(plain).await {
            Ok(code) => return code,
            Err(error) => Err(error),
        },
        Command::Demo { plain, .. } => race(demo::TASK, plain, true, true).await,
        Command::DemoAgent { name } => demo::agent(&name).await,
        Command::Init => init(),
        Command::Doctor => doctor(),
        Command::Race {
            task,
            plain,
            no_cross,
        } => race(&task, plain, !no_cross, false).await,
        Command::Review { task } => review(&task).await,
        Command::Team { goal } => team(&goal).await,
        Command::Stats { project } => stats(project),
        Command::Clean => clean().await,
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
    let task = Task::prepare(&run, &config, name, name, &run.base, prompt.into())?;

    let (sender, events) = mpsc::channel(100);
    let mut screen = Plain::default();
    let outcome = screen.show(events, task.work(sender, stop)).await;
    run.remove()?;

    if let Some(error) = outcome.error {
        return Err(format!("{}: {error}", outcome.name));
    }
    screen.details(&outcome);
    Ok(())
}

fn init() -> Result<(), String> {
    let project = Project::find(&current_folder()?)?;
    config::create(&project.root)?;
    println!(
        "Made {}. Check the commands in it, then commit it.",
        config::FILE
    );
    Ok(())
}

/// Looks for the programs that twinpatch needs. It does not start an agent.
fn doctor() -> Result<(), String> {
    let (project, config) = open_project()?;
    println!("ok       project {}", project.root.display());
    let mut problems = 0;
    let mut report = |name: &str, result: Result<String, String>| match result {
        Ok(text) => println!("ok       {name}: {text}"),
        Err(text) => {
            problems += 1;
            println!("problem  {name}: {text}");
        }
    };
    report("git", version("git"));
    let node = version("node").and_then(|version| {
        let major = version.trim_start_matches('v').split('.').next();
        match major.and_then(|major| major.parse::<u32>().ok()) {
            Some(major) if major >= 22 => Ok(version),
            _ => Err(format!(
                "{version} is too old, the Claude adapter needs 22 or later"
            )),
        }
    });
    report("Node.js", node);
    for (name, agent) in &config.agents {
        let found = agent::split_command(&agent.command).and_then(|words| {
            find_program(&words[0])
                .map(|_| agent.command.clone())
                .ok_or_else(|| format!("the program {:?} was not found", words[0]))
        });
        report(&format!("agent {name}"), found);
    }
    for (name, command) in [
        ("setup", &config.project.setup),
        ("check", &config.project.check),
    ] {
        println!(
            "info     {name}: {}",
            command.as_deref().unwrap_or("not set")
        );
    }
    println!("info     twinpatch cannot see if you are signed in. Use the official commands:");
    println!("         {}", agent::SIGN_IN_HELP);
    match problems {
        0 => Ok(()),
        _ => Err(format!("{problems} problem(s) found")),
    }
}

fn version(program: &str) -> Result<String, String> {
    let output = std::process::Command::new(program)
        .arg("--version")
        .output();
    let output = output.map_err(|error| format!("cannot run {program}: {error}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Looks for a program in the same way as the system does.
fn find_program(program: &str) -> Option<PathBuf> {
    let folders = std::env::var_os("PATH").unwrap_or_default();
    // A program with a "/" is a path. `join` keeps an absolute path as it is.
    std::env::split_paths(&folders)
        .map(|folder| folder.join(program))
        .find(|path| path.is_file())
}

async fn start_demo(plain: bool) -> Result<ExitCode, String> {
    demo::run(plain, stop_on_signal()?).await
}

async fn race(prompt: &str, plain: bool, cross_tests: bool, demo: bool) -> Result<(), String> {
    let (project, mut config) = open_project()?;
    if demo {
        config = demo::settings()?;
    }
    let names = config.racers()?;
    project.check_clean()?;

    let is_terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut screen = Plain::default();
    screen.demo = demo;
    let stop = stop_on_signal()?;
    let mut window = None;
    if demo && is_terminal && !plain {
        if !window.insert(Window::open()?).start_demo(&stop).await? {
            return Ok(());
        }
    } else if demo {
        screen.line(demo::INTRO);
        if !confirm_start(&mut screen, "Start the demo?", &stop).await? {
            return Ok(());
        }
    } else {
        screen.line("A race uses about double the credits, because two agents do the same work.");
        if cross_tests {
            screen.line(
                "After that, cross-tests can run setup and check up to two more times. \
                 They use no credits. Turn them off with --no-cross.",
            );
        }
        screen.commands(&config, &names)?;
        match store::advice(&project.root, &names) {
            Ok(text) => screen.line(&text),
            Err(error) => eprintln!("warning: {error}"),
        }
        if !confirm_start(&mut screen, "Start the race?", &stop).await? {
            return Ok(());
        }
        if is_terminal && !plain {
            window = Some(Window::open()?);
        }
    }

    let mut run = Run::create(&project)?;
    let (sender, events) = mpsc::channel(100);
    let mut tasks = Vec::new();
    for name in names {
        let prompt = prompt.to_string();
        tasks.push(Task::prepare(&run, &config, name, name, &run.base, prompt)?);
    }
    let mut racers: Vec<Racer> = tasks
        .into_iter()
        .map(|task| Racer::start(task, sender.clone(), stop.clone()))
        .collect();
    drop(sender);
    let mut cross = Cross::new(&run, &config, stop.clone(), cross_tests);

    let mut outcomes = Vec::new();
    let result = if let Some(mut window) = window {
        let title = agent::one_line(&format!("{}{prompt}", if demo { "DEMO  " } else { "" }));
        let end = window
            .race(
                &project,
                &mut cross,
                &title,
                &mut racers,
                events,
                stop.clone(),
                &mut outcomes,
            )
            .await;
        // Stop them before the last page, so that no agent works while the user reads.
        for racer in &racers {
            racer.stop();
        }
        let end = end.map(|end| {
            let applied = outcomes
                .iter()
                .find(|o| Some(&o.name) == end.applied.as_ref());
            let text = ui::the_end(applied.map(|o| (o.name.as_str(), &o.patch)), demo);
            let error = end.error.as_ref().map(|error| format!("{error}\n\n"));
            (error.unwrap_or_default() + &text, end)
        });
        if let Ok((text, end)) = &end
            && !end.at_once
        {
            // An error is not important here, because the same text comes again below.
            let _ = window.end(&title, text, &stop).await;
        }
        drop(window);
        for racer in racers {
            println!("Stopping {}...", racer.name);
            racer.stop();
            outcomes.extend(cross.take(racer.finish().await));
        }
        cross.end();
        screen.line(&format!("{}\n{}", ui::table(&outcomes), cross.table()));
        end.map(|(text, end)| {
            screen.line(text.trim_end());
            end.applied
        })
    } else {
        let finish = async {
            for racer in racers {
                outcomes.push(racer.finish().await);
            }
        };
        screen.show(events, finish).await;
        compare(&mut screen, &project, &outcomes, &mut cross, stop.clone()).await
    };
    let mut changed_choice = None;
    // The history of the demo is deleted, so its answer would be useless.
    if matches!(result, Ok(Some(_))) && cross.found_difference() && !demo {
        // The result is already in the project, so Ctrl+C only skips this question.
        changed_choice = tokio::select! {
            answer = screen.ask_about_cross_tests() => answer,
            () = agent::stopped(stop) => None,
        };
    }
    // The history is less important than the result, so an error here is only a warning.
    if let Ok(winner) = &result
        && outcomes.iter().any(|outcome| outcome.error.is_none())
        && let Err(error) = store::save(
            &config.history,
            &run,
            prompt,
            &outcomes,
            winner.as_deref(),
            cross.results(),
            changed_choice,
        )
    {
        eprintln!("warning: {error}");
    }
    run.remove()?;
    result.map(drop)
}

/// Plain text: shows the results, runs the cross-tests and lets the user pick a result.
async fn compare(
    screen: &mut Plain,
    project: &Project,
    outcomes: &[Outcome],
    cross: &mut Cross<'_>,
    stop: Stop,
) -> Result<Option<String>, String> {
    if *stop.borrow() {
        return Err("stopped".into());
    }
    // The results come first, because the cross-tests can take some minutes.
    screen.results(outcomes)?;
    let (sender, events) = mpsc::channel(100);
    let work = async {
        let outcomes: Vec<&Outcome> = outcomes.iter().collect();
        while let Some(racer) = cross.next(&outcomes, &sender) {
            cross.take(racer.finish().await);
        }
    };
    // Ctrl+C also stops a cross-test. Then this waits until all its processes are gone.
    screen.show(events, work).await;
    if *stop.borrow() {
        return Err("stopped".into());
    }
    let table = cross.table();
    if !table.is_empty() {
        screen.line(&format!("\n{}", table.trim_end()));
    }
    let results: Vec<&Outcome> = outcomes.iter().collect();
    let summary = decide::summary(cross.run, &results, Some(cross));
    screen.line(&format!("\n{}\n{}", decide::TITLE, summary.trim_end()));
    tokio::select! {
        result = screen.choose(project, cross.run, outcomes, None) => result,
        () = agent::stopped(stop) => Err("stopped".into()),
    }
}

async fn review(prompt: &str) -> Result<(), String> {
    let (project, config) = open_project()?;
    let names @ [writer, reviewer] = config.racers()?;
    project.check_clean()?;

    let mut screen = Plain::default();
    screen.line(&format!(
        "Review mode uses credits of both agents, one after the other: \
         {writer} writes, {reviewer} reviews."
    ));
    screen.commands(&config, &names)?;
    let stop = stop_on_signal()?;
    if !confirm_start(&mut screen, "Start the writer?", &stop).await? {
        return Ok(());
    }
    let mut run = Run::create(&project)?;
    let result = review::run(&project, &run, &config, prompt, &mut screen, stop).await;
    run.remove()?;
    result
}

async fn team(goal: &str) -> Result<(), String> {
    let (project, config) = open_project()?;
    // The planner and the worker must be in the settings. The reviewer is optional.
    let mut roles = vec!["planner", "worker", "reviewer"];
    for name in &roles {
        config.role(name)?;
    }
    roles.extend(
        config
            .worker_roles()
            .iter()
            .filter(|name| **name != "worker"),
    );
    project.check_clean()?;

    let mut screen = Plain::default();
    screen
        .line("Team mode uses credits for each of these agents. Some of them work several times.");
    let mut agents = Vec::new();
    for name in roles {
        let role = config.role(name)?;
        screen.line(&format!("  {name}: {}", role.describe()));
        agents.push(role.agent.as_str());
    }
    screen.commands(&config, &agents)?;
    let stop = stop_on_signal()?;
    if !confirm_start(&mut screen, "Start the planner?", &stop).await? {
        return Ok(());
    }
    let mut run = Run::create(&project)?;
    let result = team::run(&project, &run, &config, goal, &mut screen, stop).await;
    run.remove()?;
    result
}

fn stats(only_this_project: bool) -> Result<(), String> {
    if !only_this_project {
        return store::stats(None);
    }
    let project = Project::find(&current_folder()?)?;
    store::stats(Some(&project.root))
}

/// Asks before twinpatch uses credits. Ctrl+C works here too.
async fn confirm_start(screen: &mut Plain, question: &str, stop: &Stop) -> Result<bool, String> {
    tokio::select! {
        yes = screen.confirm(question) => Ok(yes),
        () = agent::stopped(stop.clone()) => Err("stopped".into()),
    }
}

async fn clean() -> Result<(), String> {
    let report = workspace::clean().await?;
    if report.is_empty() {
        println!("There is nothing to clean.");
    }
    for line in report {
        println!("{line}");
    }
    Ok(())
}

/// Finds the git project of the current folder and reads its settings.
fn open_project() -> Result<(Project, Config), String> {
    let project = Project::find(&current_folder()?)?;
    let config = Config::load(&project.root)?;
    Ok((project, config))
}

fn current_folder() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|error| format!("cannot find the current folder: {error}"))
}

/// Listens for Ctrl+C, a normal kill and a closed terminal.
/// Without this, twinpatch would end at once and could not stop the agents.
fn stop_on_signal() -> Result<Stop, String> {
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
