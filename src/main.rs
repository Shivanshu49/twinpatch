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

use clap::{CommandFactory, Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, watch};

use agent::Stop;
use config::Config;
use cross::Cross;
use race::{Outcome, Racer, Task};
use ui::home::{AgentChoice, Context as HomeContext, Home, HomeAction, RaceInfo};
use ui::plain::Plain;
use ui::screen::Window;
use ui::style::Theme;
use workspace::{Project, Run};

/// Give one coding task to two AI agents, compare the results, keep the better one.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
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
        /// Internal: stop if this parent process ends
        #[arg(long, hide = true)]
        parent: Option<u32>,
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
        None => start_session().await,
        Some(Command::Guard {
            parent,
            folder,
            port,
            command,
            run: _, // Only visible in the process list, so that a run can be found there.
        }) => return process::guard(parent, &folder, port, &command).await,
        Some(Command::Demo {
            plain,
            inside: false,
            parent,
        }) => match start_demo(plain, parent).await {
            Ok(code) => return code,
            Err(error) => Err(error),
        },
        Some(Command::Demo { plain, parent, .. }) => {
            let stop = stop_on_signal_or_parent(parent);
            match stop {
                Ok(stop) => race(demo::TASK, plain, true, true, None, stop, None)
                    .await
                    .map(drop),
                Err(error) => Err(error),
            }
        }
        Some(Command::DemoAgent { name }) => demo::agent(&name).await,
        Some(Command::Init) => init(),
        Some(Command::Doctor) => doctor(),
        Some(Command::Race {
            task,
            plain,
            no_cross,
        }) => match stop_on_signal() {
            Ok(stop) => race(&task, plain, !no_cross, false, None, stop, None)
                .await
                .map(drop),
            Err(error) => Err(error),
        },
        Some(Command::Review { task }) => review(&task).await,
        Some(Command::Team { goal }) => team(&goal).await,
        Some(Command::Stats { project }) => stats(project),
        Some(Command::Clean) => clean().await,
        Some(Command::Ask { agent, prompt }) => ask(&agent, &prompt).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Without a command, open the interactive session in a terminal, or print help in a script.
async fn start_session() -> Result<(), String> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Cli::command()
            .print_help()
            .map_err(|error| format!("cannot print help: {error}"));
    }
    session().await
}

/// Interactive session: one prompt box that returns here after each race, ask or demo.
async fn session() -> Result<(), String> {
    let stop = stop_on_signal()?;
    let mut session_agents: Option<[String; 2]> = None;
    let loaded = build_context(session_agents.as_ref());
    let mut reviewed = loaded.reviewed;
    let mut home = Home::new(loaded.home, loaded.prompts);
    if let Some(warning) = loaded.warning {
        home.set_result(format!("warning: {warning}"));
    }
    let mut window = Window::open()?;
    loop {
        match window.home(&mut home, &stop).await? {
            HomeAction::Quit => return Ok(()),
            HomeAction::Nothing => {}
            HomeAction::SetAgents(pair) => {
                let message = format!(
                    "Agents for this session: {} and {}. {} did not change.",
                    pair[0],
                    pair[1],
                    config::FILE
                );
                session_agents = Some(pair);
                let loaded = build_context(session_agents.as_ref());
                reviewed = loaded.reviewed;
                home.update_context(loaded.home);
                home.set_result(message);
            }
            HomeAction::WriteConfig => {
                let result = current_folder()
                    .and_then(|folder| Project::find(&folder))
                    .and_then(|project| config::create(&project.root));
                let loaded = build_context(session_agents.as_ref());
                reviewed = loaded.reviewed;
                home.update_context(loaded.home);
                match result {
                    Ok(()) => {
                        home.leave_first_start();
                        home.set_result(format!(
                            "Wrote {}. Type a task to start a race.",
                            config::FILE
                        ));
                    }
                    Err(error) => home.set_result(error),
                }
            }
            HomeAction::Demo => {
                // Give the terminal back so the demo child process can own it cleanly.
                drop(window);
                let demo_result = run_demo_child(&stop).await;
                if *stop.borrow() {
                    return Ok(());
                }
                window = Window::open()?;
                let loaded = build_context(session_agents.as_ref());
                reviewed = loaded.reviewed;
                home.update_context(loaded.home);
                match demo_result {
                    Ok(true) => home.set_result(
                        "The demo finished. Your project and your statistics did not change.",
                    ),
                    Ok(false) => home.set_result("The demo ended with an error."),
                    Err(error) => home.set_result(format!("Demo failed: {error}")),
                }
            }
            HomeAction::Ask { agent, prompt } => {
                let Some(saved) = reviewed.as_ref().filter(|saved| saved.matches_disk()) else {
                    let loaded = build_context(session_agents.as_ref());
                    reviewed = loaded.reviewed;
                    home.update_context(loaded.home);
                    home.reopen_ask_summary(
                        &agent,
                        prompt,
                        format!(
                            "{} changed. Check the new settings, then press r again.",
                            config::FILE
                        ),
                        std::time::Instant::now(),
                    );
                    continue;
                };
                match ask_in_window(&mut window, &agent, &prompt, saved.config.clone(), &stop).await
                {
                    Ok(SessionRace { line, quit, .. }) => {
                        if quit || *stop.borrow() {
                            return Ok(());
                        }
                        let loaded = build_context(session_agents.as_ref());
                        reviewed = loaded.reviewed;
                        home.update_context(loaded.home);
                        home.set_result(line);
                    }
                    Err(error) => {
                        if *stop.borrow() {
                            return Ok(());
                        }
                        let loaded = build_context(session_agents.as_ref());
                        reviewed = loaded.reviewed;
                        home.update_context(loaded.home);
                        home.set_result(format!("Ask failed: {error}"));
                    }
                }
            }
            HomeAction::Race(prompt) => {
                let Some(saved) = reviewed.as_ref().filter(|saved| saved.matches_disk()) else {
                    let loaded = build_context(session_agents.as_ref());
                    reviewed = loaded.reviewed;
                    home.update_context(loaded.home);
                    home.reopen_race_summary(
                        prompt,
                        format!(
                            "{} changed. Check the new settings, then press r again.",
                            config::FILE
                        ),
                        std::time::Instant::now(),
                    );
                    continue;
                };
                match race(
                    &prompt,
                    false,
                    true,
                    false,
                    Some(&mut window),
                    stop.clone(),
                    Some(saved.config.clone()),
                )
                .await
                {
                    Ok(result) => {
                        if result.quit || *stop.borrow() {
                            return Ok(());
                        }
                        let loaded = build_context(session_agents.as_ref());
                        reviewed = loaded.reviewed;
                        home.update_context(loaded.home);
                        if let Some((index, name)) = result.applied {
                            home.set_chosen_result(index, &name, result.note.as_deref());
                        } else {
                            home.set_result(result.line);
                        }
                    }
                    Err(error) => {
                        if *stop.borrow() {
                            return Ok(());
                        }
                        let loaded = build_context(session_agents.as_ref());
                        reviewed = loaded.reviewed;
                        home.update_context(loaded.home);
                        home.set_result(format!("Race failed: {error}"));
                    }
                }
            }
        }
    }
}

/// Runs `/ask` inside the open terminal window using the exact reviewed settings.
async fn ask_in_window(
    window: &mut Window,
    name: &str,
    prompt: &str,
    config: Config,
    stop: &Stop,
) -> Result<SessionRace, String> {
    let project = Project::find(&current_folder()?)?;
    config.agent(name)?;
    project.check_clean()?;
    let theme = Theme::from_screen(&config.screen);
    let mut run = Run::create(&project)?;
    let task = Task::prepare(&run, &config, name, name, &run.base, prompt.into())?;
    let (sender, events) = mpsc::channel(100);
    let mut racers = vec![Racer::start(task, sender, stop.clone())];
    let mut outcomes = Vec::new();
    let title = agent::one_line(&format!("ask {name}  {prompt}"));
    let end = window
        .ask(
            &title,
            theme,
            &mut racers,
            events,
            stop.clone(),
            &mut outcomes,
        )
        .await;
    for racer in &racers {
        racer.stop();
    }
    if !racers.is_empty() {
        let _ = window.status(&title, &format!("\n  Stopping {name}...\n"));
    }
    for racer in racers {
        racer.stop();
        outcomes.push(racer.finish().await);
    }
    run.remove()?;
    let end = end?;
    let line = match outcomes.first().and_then(|outcome| outcome.error.as_ref()) {
        Some(error) => format!("{name} failed: {}", agent::one_line(error)),
        None => format!("Ask finished ({name}). Your project did not change."),
    };
    Ok(SessionRace {
        line,
        quit: end.at_once,
        ..SessionRace::default()
    })
}

/// Starts `twinpatch demo` as a child process with an argument list, never a shell.
async fn run_demo_child(stop: &Stop) -> Result<bool, String> {
    let program = process::this_program()?;
    let parent = std::process::id().to_string();
    let mut child = tokio::process::Command::new(program)
        .args(["demo", "--parent", &parent])
        .spawn()
        .map_err(|error| format!("cannot start the demo: {error}"))?;
    let status = tokio::select! {
        status = child.wait() => status,
        () = agent::stopped(stop.clone()) => {
            if let Some(id) = child.id() {
                process::kill("TERM", &[id.to_string()]).await;
            }
            child.wait().await
        }
    };
    let status = status.map_err(|error| format!("the demo failed: {error}"))?;
    Ok(status.success())
}

/// Exact settings shown on the summary, plus the raw `twinpatch.toml` text they came from.
struct ReviewedConfig {
    root: PathBuf,
    raw: Option<String>,
    config: Config,
}

impl ReviewedConfig {
    /// True if `twinpatch.toml` on disk is still byte-for-byte identical to the reviewed version.
    fn matches_disk(&self) -> bool {
        Config::read_raw(&self.root).is_ok_and(|raw| raw == self.raw)
    }
}

struct SessionContext {
    home: HomeContext,
    prompts: Vec<String>,
    warning: Option<String>,
    reviewed: Option<ReviewedConfig>,
}

/// Reads project, branch, settings, computer checks and history for the home screen.
fn build_context(session_agents: Option<&[String; 2]>) -> SessionContext {
    let folder = current_folder().ok();
    build_context_in(folder.as_deref(), session_agents)
}

fn build_context_in(
    folder: Option<&std::path::Path>,
    session_agents: Option<&[String; 2]>,
) -> SessionContext {
    let (mut stats_all, mut warning) = match store::stats(None) {
        Ok((text, warn)) => (text, warn),
        Err(error) => (format!("Cannot read history: {error}\n"), None),
    };
    if let Some(warn) = &warning {
        stats_all = format!("warning: {warn}\n\n{stats_all}");
    }
    let Some(project) = folder.and_then(|folder| Project::find(folder).ok()) else {
        let defaults = Config::default();
        let (doctor_text, _) = doctor_lines(None, &defaults);
        let context = HomeContext {
            theme: Theme::from_screen(&defaults.screen),
            header_right: "not a git project".into(),
            notice: Some(
                "Not a git project. Open twinpatch in a git project for a race, or try /demo."
                    .into(),
            ),
            blocked: Some(
                "This folder is not a git project. Open twinpatch in a git project to start a race."
                    .into(),
            ),
            stats_all,
            setup_report: doctor_text.join("\n"),
            ..HomeContext::default()
        };
        return SessionContext {
            home: context,
            prompts: Vec::new(),
            warning,
            reviewed: None,
        };
    };

    let name = project.name();
    let branch = project.branch();
    let (clean_text, dirty_block) = match project.changed_files() {
        Ok(0) => ("clean".into(), None),
        Ok(1) => (
            "1 changed file".into(),
            Some("Commit or stash your changes first.".into()),
        ),
        Ok(count) => (
            format!("{count} changed files"),
            Some("Commit or stash your changes first.".into()),
        ),
        Err(error) => ("git error".into(), Some(error)),
    };
    let header_right = format!("{name}   {branch}   {clean_text}");
    let stats_project = match store::stats(Some(&project.root)) {
        Ok((text, Some(warn))) => Some(format!("warning: {warn}\n\n{text}")),
        Ok((text, None)) => Some(text),
        Err(error) => Some(format!("Cannot read history: {error}\n")),
    };

    let has_config = project.root.join(config::FILE).exists();
    let suggested_config = (!has_config).then(|| config::suggested(&project.root));
    let suggested_preview = suggested_config
        .as_deref()
        .map(short_config_preview)
        .unwrap_or_default();
    let mut notice = (!has_config)
        .then(|| format!("No {}. Run /setup to make one, or try /demo.", config::FILE));
    let mut theme = Theme::from_screen(&config::Screen::default());
    let mut active_agents = None;
    let mut all_agents = Vec::new();
    let mut last_race = None;
    let mut score = None;
    let mut advice = String::new();
    let mut race = None;
    let mut blocked = dirty_block;
    let mut prompts = Vec::new();
    let setup_report;
    let mut computer_lines = Vec::new();
    let mut reviewed = None;

    match Config::load_with_raw(&project.root) {
        Err(error) => {
            notice = Some(format!("Settings error: {}", agent::one_line(&error)));
            blocked = Some(format!("Fix {}: {}", config::FILE, agent::one_line(&error)));
            setup_report = format!("Settings error in {}:\n  {error}\n", config::FILE);
        }
        Ok((mut config, raw)) => {
            if let Some(pair) = session_agents
                && config.agent(&pair[0]).is_ok()
                && config.agent(&pair[1]).is_ok()
            {
                config.race.agents = pair.to_vec();
            }
            theme = Theme::from_screen(&config.screen);
            all_agents = config
                .agents
                .iter()
                .map(|(name, agent)| AgentChoice {
                    name: name.clone(),
                    command: agent::one_line(&agent.command),
                })
                .collect();
            let (lines, _) = doctor_lines(Some(&project), &config);
            computer_lines = short_computer_lines(&lines);
            setup_report = build_setup_report(&project, &lines, suggested_config.as_deref());

            match config.racers() {
                Err(error) => {
                    blocked = Some(error);
                }
                Ok(names @ [first, second]) => {
                    active_agents = Some([first.into(), second.into()]);
                    if let (Ok(first_agent), Ok(second_agent)) =
                        (config.agent(first), config.agent(second))
                    {
                        race = Some(RaceInfo {
                            agents: [
                                (first.into(), agent::one_line(&first_agent.command)),
                                (second.into(), agent::one_line(&second_agent.command)),
                            ],
                            copy: config.project.copy.clone(),
                            setup: config.project.setup.as_deref().map(agent::one_line),
                            check: config.project.check.as_deref().map(agent::one_line),
                        });
                    }
                    match store::project_summary(&project.root, &names, config.history.save_prompt)
                    {
                        Ok(summary) => {
                            last_race = summary.last_race;
                            score = summary.score;
                            advice = summary.advice;
                            prompts = summary.prompts;
                            if warning.is_none() {
                                warning = summary.warning;
                            }
                        }
                        Err(error) => {
                            if warning.is_none() {
                                warning = Some(error);
                            }
                        }
                    }
                }
            }
            reviewed = Some(ReviewedConfig {
                root: project.root.clone(),
                raw,
                config,
            });
        }
    }

    let context = HomeContext {
        theme,
        header_right,
        notice,
        active_agents,
        all_agents,
        last_race,
        score,
        advice,
        race,
        blocked,
        stats_project,
        stats_all,
        setup_report,
        computer_lines,
        suggested_config,
        suggested_preview,
        needs_first_start: !has_config,
    };
    SessionContext {
        home: context,
        prompts,
        warning,
        reviewed,
    }
}

fn short_config_preview(full: &str) -> Vec<String> {
    full.lines()
        .filter(|line| {
            let t = line.trim();
            !t.is_empty()
                && !t.starts_with("# Settings")
                && !t.starts_with("check_timeout")
                && !t.starts_with("timeout_minutes")
                && !t.starts_with("[agents.")
                && !t.starts_with("command =")
        })
        .take(6)
        .map(String::from)
        .collect()
}

fn short_computer_lines(doctor: &[String]) -> Vec<String> {
    doctor
        .iter()
        .filter(|line| {
            !line.starts_with("ok       project ")
                && !line.starts_with("info     setup:")
                && !line.starts_with("info     check:")
                && !line.starts_with("         ")
        })
        .take(5)
        .map(|line| {
            if let Some((prefix, cmd)) = line.split_once(": ")
                && prefix.starts_with("ok       agent ")
            {
                let program = cmd.split_whitespace().next().unwrap_or(cmd);
                format!("{prefix}: {program} found")
            } else if line.starts_with("info     twinpatch cannot see if you are signed in.") {
                "info     twinpatch cannot see if you are signed in.".into()
            } else {
                line.clone()
            }
        })
        .collect()
}

fn build_setup_report(project: &Project, doctor: &[String], suggested: Option<&str>) -> String {
    let mut text = doctor.join("\n");
    text.push_str("\n\n");
    match suggested {
        Some(file) => {
            text += &format!(
                "No {} yet. Suggested file (press w to write it):\n\n{file}",
                config::FILE
            );
        }
        None => {
            let path = project.root.join(config::FILE);
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    text += &format!("Current {}:\n\n{}", config::FILE, agent::clean(&content));
                }
                Err(error) => {
                    text += &format!("Cannot read {}: {error}\n", path.display());
                }
            }
        }
    }
    text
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
    let (lines, problems) = doctor_lines(Some(&project), &config);
    for line in lines {
        println!("{line}");
    }
    match problems {
        0 => Ok(()),
        _ => Err(format!("{problems} problem(s) found")),
    }
}

fn doctor_lines(project: Option<&Project>, config: &Config) -> (Vec<String>, usize) {
    let mut lines = Vec::new();
    if let Some(project) = project {
        lines.push(format!("ok       project {}", project.root.display()));
    }
    let mut problems = 0;
    let mut report = |name: &str, result: Result<String, String>| match result {
        Ok(text) => lines.push(format!("ok       {name}: {text}")),
        Err(text) => {
            problems += 1;
            lines.push(format!("problem  {name}: {text}"));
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
        lines.push(format!(
            "info     {name}: {}",
            command.as_deref().unwrap_or("not set")
        ));
    }
    lines.push(
        "info     twinpatch cannot see if you are signed in. Use the official commands:".into(),
    );
    lines.push(format!("         {}", agent::SIGN_IN_HELP));
    (lines, problems)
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

async fn start_demo(plain: bool, parent: Option<u32>) -> Result<ExitCode, String> {
    demo::run(plain, stop_on_signal_or_parent(parent)?).await
}

#[derive(Default)]
struct SessionRace {
    line: String,
    applied: Option<(usize, String)>,
    note: Option<String>,
    quit: bool,
}

async fn race(
    prompt: &str,
    plain: bool,
    cross_tests: bool,
    demo: bool,
    session_window: Option<&mut Window>,
    stop: Stop,
    reviewed_config: Option<Config>,
) -> Result<SessionRace, String> {
    let (project, config) = if demo {
        (Project::find(&current_folder()?)?, demo::settings()?)
    } else if let Some(config) = reviewed_config {
        (Project::find(&current_folder()?)?, config)
    } else {
        open_project()?
    };
    let theme = Theme::from_screen(&config.screen);
    let names = config.racers()?;
    project.check_clean()?;

    let is_terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut screen = Plain::default();
    screen.demo = demo;
    let mut window = None;
    if session_window.is_none() {
        if demo && is_terminal && !plain {
            if !window
                .insert(Window::open()?)
                .start_demo(theme, &stop)
                .await?
            {
                return Ok(SessionRace::default());
            }
        } else if demo {
            screen.line(demo::INTRO);
            if !confirm_start(&mut screen, "Start the demo?", &stop).await? {
                return Ok(SessionRace::default());
            }
        } else {
            screen
                .line("A race uses about double the credits, because two agents do the same work.");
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
                return Ok(SessionRace::default());
            }
            if is_terminal && !plain {
                window = Some(Window::open()?);
            }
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
    if let Some(window) = session_window {
        let title = agent::one_line(prompt);
        let end = window
            .race(
                &project,
                &mut cross,
                &title,
                theme,
                &mut racers,
                events,
                stop.clone(),
                &mut outcomes,
            )
            .await;
        for racer in &racers {
            racer.stop();
        }
        if !racers.is_empty() {
            let names: Vec<&str> = racers.iter().map(|racer| racer.name.as_str()).collect();
            let _ = window.status(&title, &format!("\n  Stopping {}...\n", names.join(", ")));
        }
        for racer in racers {
            racer.stop();
            outcomes.extend(cross.take(racer.finish().await));
        }
        cross.end();
        let end = match end {
            Ok(end) => end,
            Err(error) => {
                run.remove()?;
                return Err(error);
            }
        };
        let mut changed_choice = None;
        if end.applied.is_some() && cross.found_difference() && !end.at_once {
            changed_choice = window
                .ask_about_cross_tests(&title, theme, &stop)
                .await
                .unwrap_or(None);
        }
        let mut history_warning = None;
        if outcomes.iter().any(|outcome| outcome.error.is_none())
            && let Err(error) = store::save(
                &config.history,
                &run,
                prompt,
                &outcomes,
                end.applied.as_deref(),
                cross.results(),
                changed_choice,
            )
        {
            history_warning = Some(error);
        }
        run.remove()?;
        let note = history_warning.map(|w| format!("history not saved: {}", agent::one_line(&w)));
        let applied = end.applied.map(|name| {
            let index = usize::from(names[1] == name);
            (index, name)
        });
        let mut line = match &end.error {
            Some(error) => format!("Not applied: {}", agent::one_line(error)),
            None => "No result kept. Your files did not change.".into(),
        };
        if applied.is_none()
            && let Some(extra) = &note
        {
            line += &format!(" ({extra})");
        }
        return Ok(SessionRace {
            line,
            applied,
            note,
            quit: end.at_once,
        });
    }

    let result = if let Some(mut window) = window {
        let title = agent::one_line(&format!("{}{prompt}", if demo { "DEMO  " } else { "" }));
        let end = window
            .race(
                &project,
                &mut cross,
                &title,
                theme,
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
            let _ = window.end(&title, text, theme, &stop).await;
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
    result.map(|_| SessionRace::default())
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
    let project = if only_this_project {
        Some(Project::find(&current_folder()?)?)
    } else {
        None
    };
    let (text, warning) = store::stats(project.as_ref().map(|project| project.root.as_path()))?;
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    print!("{text}");
    Ok(())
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
    stop_on_signal_or_parent(None)
}

/// Same as `stop_on_signal`, and also stops if the parent process with ID `parent` dies.
fn stop_on_signal_or_parent(parent: Option<u32>) -> Result<Stop, String> {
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
    if let Some(parent) = parent {
        tokio::spawn(async move {
            while std::os::unix::process::parent_id() == parent {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            let _ = sender.send(true);
        });
    }
    Ok(stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn reviewed_config_detects_changed_file_and_keeps_exact_settings() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("twinpatch-reviewed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let git_in = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&root)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        git_in(&["init", "-q", "-b", "main"]);
        git_in(&["config", "user.name", "Test"]);
        git_in(&["config", "user.email", "test@example.com"]);
        std::fs::write(
            root.join(config::FILE),
            "[project]\ncheck = \"echo OLD_CHECK\"\n",
        )
        .unwrap();
        git_in(&["add", "-A"]);
        git_in(&["-c", "commit.gpgsign=false", "commit", "-q", "-m", "start"]);

        let first = build_context_in(Some(&root), None);
        let reviewed = first.reviewed.unwrap();
        assert_eq!(
            reviewed.config.project.check.as_deref(),
            Some("echo OLD_CHECK")
        );
        assert!(reviewed.matches_disk());

        // Edit twinpatch.toml on disk after the summary was built.
        std::fs::write(
            root.join(config::FILE),
            "[project]\ncheck = \"echo NEW_CHECK\"\n",
        )
        .unwrap();
        assert!(!reviewed.matches_disk());
        // The reviewed snapshot still holds the exact OLD settings and never silently changes.
        assert_eq!(
            reviewed.config.project.check.as_deref(),
            Some("echo OLD_CHECK")
        );

        // Rebuilding context picks up NEW_CHECK and matches disk again.
        let second = build_context_in(Some(&root), None);
        let reviewed2 = second.reviewed.unwrap();
        assert_eq!(
            reviewed2.config.project.check.as_deref(),
            Some("echo NEW_CHECK")
        );
        assert!(reviewed2.matches_disk());

        std::fs::remove_dir_all(&base).unwrap();
    }
}
