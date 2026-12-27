//! Lets agents work: setup, agent, diff, check.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::agent::{self, Cost, Event, Events, Stop};
use crate::check::{self, Check};
use crate::config::Config;
use crate::ui::duration;
use crate::workspace::{Patch, Run, Worktree};

/// Everything that one agent needs for its work.
pub struct Task {
    /// The name for the user. In a race it is the agent, in team mode the task.
    pub name: String,
    pub prompt: String,
    pub model: Option<String>,
    /// The agent must not change files. All its permission questions get a "no".
    pub read_only: bool,
    pub setup: Option<Vec<String>>,
    pub check: Option<Vec<String>>,
    /// Run the check also if the agent changed nothing.
    pub check_always: bool,
    /// Do not start an agent. Run only setup and check, on files that are already there.
    no_agent: bool,
    command: String,
    run: String,
    worktree: Worktree,
    log: PathBuf,
    limit: Duration,
    check_limit: Duration,
}

/// The result of one agent.
pub struct Outcome {
    pub name: String,
    /// Why there is no result, for example "claude is not signed in".
    pub error: Option<String>,
    /// Everything that the agent wrote.
    pub answer: String,
    pub patch: Patch,
    /// `None` if no check command is set, or if the agent changed nothing.
    pub check: Option<Check>,
    /// The working time of the agent, without setup and check.
    pub time: Duration,
    /// `None` if the agent did not report a cost.
    pub cost: Option<Cost>,
}

impl Outcome {
    pub fn new(name: String) -> Self {
        Self {
            name,
            error: None,
            answer: String::new(),
            patch: Patch::default(),
            check: None,
            time: Duration::ZERO,
            cost: None,
        }
    }

    /// The rows of the comparison: a title and a value.
    pub fn rows(&self) -> [(&'static str, String); 5] {
        let patch = &self.patch;
        [
            ("Tests", self.tests()),
            ("Time", duration(self.time)),
            ("Files", patch.files.len().to_string()),
            ("Lines", format!("+{} -{}", patch.added, patch.removed)),
            (
                "Cost",
                self.cost
                    .as_ref()
                    .map_or("not reported".into(), Cost::to_string),
            ),
        ]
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
    /// Makes a worktree with the name `name` at `commit`. The agent does not start yet.
    pub fn prepare(
        run: &Run,
        config: &Config,
        name: &str,
        agent: &str,
        commit: &str,
        prompt: String,
    ) -> Result<Self, String> {
        Ok(Self {
            name: name.into(),
            prompt,
            model: None,
            read_only: false,
            setup: config.project.setup.as_deref().map(check::shell),
            check: config.project.check.as_deref().map(check::shell),
            check_always: false,
            no_agent: false,
            command: config.agent(agent)?.command.clone(),
            run: run.id.clone(),
            worktree: run.worktree(name, commit)?,
            log: run.folder.join(format!("{name}.log")),
            limit: config.race.limit(),
            check_limit: config.project.check_limit(),
        })
    }

    /// Changes this task into a cross-test: the result `code` of one agent, with the files `tests`
    /// from the result `other` on top. It starts no agent, so it uses no credits.
    pub fn cross_test(
        &mut self,
        code: &Patch,
        other: &Patch,
        tests: &[&str],
    ) -> Result<(), String> {
        self.no_agent = true;
        self.worktree.fill(&code.tree, &other.tree, tests)
    }

    /// Does the whole work one time.
    pub async fn work(mut self, events: Events, stop: Stop) -> Outcome {
        self.attempt(&events, &stop).await
    }

    /// Does the work: setup, agent, diff, check. It never fails: an error becomes a part of the
    /// outcome. A second attempt continues in the same worktree.
    pub async fn attempt(&mut self, events: &Events, stop: &Stop) -> Outcome {
        let mut outcome = Outcome::new(self.name.clone());
        let steps = async {
            self.run_setup(events, stop).await?;
            if self.no_agent {
                outcome.check = self.run_check(events, stop).await?;
                return Ok(());
            }
            self.run_agent(&mut outcome, events, stop).await?;
            outcome.patch = self.worktree.diff()?;
            if self.check_always || !outcome.patch.files.is_empty() {
                outcome.check = self.run_check(events, stop).await?;
            }
            Ok::<_, String>(())
        };
        let error = steps.await.err();
        outcome.error = error;
        outcome
    }

    async fn stage(&self, events: &Events, text: &str) {
        let event = Event::Stage(text.into());
        let _ = events.send((self.name.clone(), event)).await;
    }

    /// Runs the setup command, if there is one. After a success it does not run again.
    pub async fn run_setup(&mut self, events: &Events, stop: &Stop) -> Result<(), String> {
        let Some(setup) = &self.setup else {
            return Ok(());
        };
        self.stage(events, "setup").await;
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
        // Only now, so that a retry repeats a setup that failed.
        self.setup = None;
        Ok(())
    }

    pub async fn run_agent(
        &self,
        outcome: &mut Outcome,
        events: &Events,
        stop: &Stop,
    ) -> Result<(), String> {
        self.stage(events, "working").await;
        let job = agent::Job {
            name: self.name.clone(),
            command: self.command.clone(),
            model: self.model.clone(),
            read_only: self.read_only,
            run: self.run.clone(),
            folder: self.worktree.folder.clone(),
            prompt: self.prompt.clone(),
            limit: self.limit,
        };
        let start = Instant::now();
        let mut report = agent::Report::default();
        let result = agent::run(job, events.clone(), stop.clone(), &mut report).await;
        outcome.time = start.elapsed().saturating_sub(report.waited);
        outcome.cost = report.cost;
        outcome.answer = report.text;
        result
    }

    /// Runs the check command, if there is one.
    pub async fn run_check(&self, events: &Events, stop: &Stop) -> Result<Option<Check>, String> {
        let Some(check) = &self.check else {
            return Ok(None);
        };
        self.stage(events, "check").await;
        let folder = &self.worktree.folder;
        check::run(
            &self.run,
            folder,
            check,
            &self.log,
            self.check_limit,
            stop.clone(),
        )
        .await
        .map(Some)
    }
}

/// One agent at work, in its own background task.
pub struct Racer {
    pub name: String,
    stop: watch::Sender<bool>,
    work: JoinHandle<Outcome>,
}

impl Racer {
    /// Starts the work. It ends early after `stop_all`, or after a call of `stop`.
    pub fn start(task: Task, events: Events, stop_all: Stop) -> Self {
        let (stop, receiver) = watch::channel(false);
        let forward = stop.clone();
        tokio::spawn(async move {
            agent::stopped(stop_all).await;
            let _ = forward.send(true);
        });
        Self {
            name: task.name.clone(),
            stop,
            work: tokio::spawn(task.work(events, receiver)),
        }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    pub fn is_finished(&self) -> bool {
        self.work.is_finished()
    }

    /// Waits for the result.
    pub async fn finish(self) -> Outcome {
        match self.work.await {
            Ok(outcome) => outcome,
            // twinpatch never cancels the task, so this is a crash ("panic") in it.
            // Continue the crash here, so that twinpatch stops and cleans up.
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }
}
