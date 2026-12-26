//! Lets agents work: setup, agent, diff, check.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;

use crate::agent::{self, Event, Events, Stop};
use crate::check::{self, Check};
use crate::config::Config;
use crate::workspace::{Patch, Run, Worktree};

/// Everything that one agent needs for its work.
pub struct Task {
    pub name: String,
    command: String,
    prompt: String,
    run: String,
    worktree: Worktree,
    log: PathBuf,
    setup: Option<Vec<String>>,
    check: Option<Vec<String>>,
    limit: Duration,
    check_limit: Duration,
}

/// The result of one agent.
pub struct Outcome {
    pub name: String,
    /// Why there is no result, for example "claude is not signed in".
    pub error: Option<String>,
    pub patch: Patch,
    /// `None` if no check command is set, or if the agent changed nothing.
    pub check: Option<Check>,
    /// The working time of the agent, without setup and check.
    pub time: Duration,
}

impl Outcome {
    fn new(name: String) -> Self {
        Self {
            name,
            error: None,
            patch: Patch::default(),
            check: None,
            time: Duration::ZERO,
        }
    }

    /// The result of the check in a few words.
    pub fn tests(&self) -> String {
        match (&self.error, &self.check) {
            (Some(_), _) => "no result".into(),
            (None, Some(check)) => check.result.clone(),
            (None, None) if self.patch.files.is_empty() => "no changes".into(),
            (None, None) => "no check set".into(),
        }
    }
}

impl Task {
    /// Makes the worktree for the agent `name`. The agent does not start yet.
    pub fn prepare(run: &Run, config: &Config, name: &str, prompt: &str) -> Result<Self, String> {
        Ok(Self {
            name: name.into(),
            command: config.agent(name)?.command.clone(),
            prompt: prompt.into(),
            run: run.id.clone(),
            worktree: run.worktree(name)?,
            log: run.folder.join(format!("{name}.log")),
            setup: config.project.setup.as_deref().map(check::shell),
            check: config.project.check.as_deref().map(check::shell),
            limit: config.race.limit(),
            check_limit: config.project.check_limit(),
        })
    }

    /// Does the work. It never fails: an error becomes a part of the outcome.
    pub async fn work(mut self, events: Events, stop: Stop) -> Outcome {
        let mut outcome = Outcome::new(self.name.clone());
        outcome.error = self.steps(&mut outcome, events, stop).await.err();
        outcome
    }

    async fn steps(
        &mut self,
        outcome: &mut Outcome,
        events: Events,
        stop: Stop,
    ) -> Result<(), String> {
        let stage = async |text: &str| {
            let _ = events
                .send((self.name.clone(), Event::Stage(text.into())))
                .await;
        };
        if let Some(setup) = &self.setup {
            stage("setup").await;
            let folder = &self.worktree.folder;
            let result = check::run(
                &self.run,
                folder,
                setup,
                &self.log,
                self.limit,
                stop.clone(),
            )
            .await?;
            if !result.passed {
                return Err(format!("setup: {}\n{}", result.result, result.output));
            }
            self.worktree.mark_start()?;
        }

        stage("working").await;
        let job = agent::Job {
            name: self.name.clone(),
            command: self.command.clone(),
            run: self.run.clone(),
            folder: self.worktree.folder.clone(),
            prompt: self.prompt.clone(),
            limit: self.limit,
        };
        let start = Instant::now();
        let result = agent::run(job, events.clone(), stop.clone()).await;
        outcome.time = start.elapsed();
        result?;
        outcome.patch = self.worktree.diff()?;

        if let (Some(command), false) = (&self.check, outcome.patch.files.is_empty()) {
            stage("check").await;
            let folder = &self.worktree.folder;
            let result = check::run(
                &self.run,
                folder,
                command,
                &self.log,
                self.check_limit,
                stop,
            )
            .await?;
            outcome.check = Some(result);
        }
        Ok(())
    }
}

/// One agent at work, in its own background task.
pub struct Racer {
    pub name: String,
    work: JoinHandle<Outcome>,
}

impl Racer {
    pub fn start(task: Task, events: Events, stop: Stop) -> Self {
        Self {
            name: task.name.clone(),
            work: tokio::spawn(task.work(events, stop)),
        }
    }

    /// Waits for the result.
    pub async fn finish(self) -> Outcome {
        self.work.await.unwrap_or_else(|error| Outcome {
            error: Some(format!("internal error: {error}")),
            ..Outcome::new(self.name)
        })
    }
}
