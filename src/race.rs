//! Lets agents work: setup, agent, diff, check.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::agent::{self, Cost, Event, Events, Stop};
use crate::check::{self, Check};
use crate::config::{self, Config};
use crate::copy;
use crate::decide::needs_install;
use crate::ui::duration;
use crate::workspace::{Patch, Run, Worktree, delete_folder};

/// Everything that one agent needs for its work.
pub struct Task {
    /// The name for the user. In a race it is the agent, in team mode the task.
    pub name: String,
    pub prompt: String,
    pub model: Option<String>,
    /// The agent must not change files. All its permission questions get a "no".
    pub read_only: bool,
    pub setup: Option<Vec<String>>,
    /// Folders to copy from the project instead of the setup.
    pub copy: Vec<String>,
    pub check: Option<Vec<String>>,
    /// Run the check also if the agent changed nothing.
    pub check_always: bool,
    /// Do not start an agent. Run only setup and check, on files that are already there.
    no_agent: bool,
    command: String,
    /// The folder of the project, and its commit when the run started.
    project: PathBuf,
    base: String,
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
            copy: config.project.copy.clone(),
            check: config.project.check.as_deref().map(check::shell),
            check_always: false,
            no_agent: false,
            command: config.agent(agent)?.command.clone(),
            project: run.project.clone(),
            base: run.base.clone(),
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

    /// Copies the folders with dependencies, or runs the setup command if that is not possible.
    /// After a success it does not run again.
    pub async fn run_setup(&mut self, events: &Events, stop: &Stop) -> Result<(), String> {
        if self.setup.is_none() && self.copy.is_empty() {
            return Ok(());
        }
        let copied = !self.copy.is_empty()
            && !self.needs_install()?
            && match self.copy_folders(events, stop).await? {
                Ok(()) => true,
                Err(reason) => {
                    let next = match self.setup {
                        Some(_) => "So the normal setup runs",
                        None => "And there is no setup command, so the folders are missing",
                    };
                    let text = format!("{reason}. {next}");
                    let _ = events.send((self.name.clone(), Event::Warning(text))).await;
                    false
                }
            };
        if !copied && let Some(setup) = &self.setup {
            self.stage(events, "setup").await;
            let result = self.run_command(setup, self.limit, stop).await?;
            if !result.passed {
                return Err(format!("setup: {}\n{}", result.result, result.output));
            }
        }
        self.worktree.mark_start()?;
        // Only now, so that a retry repeats a setup that failed.
        self.setup = None;
        self.copy.clear();
        Ok(())
    }

    /// True if the code here needs other packages than the project of the user has. Then a copy
    /// would be wrong. Without a setup command, an old copy is still better than nothing.
    fn needs_install(&self) -> Result<bool, String> {
        let files = self.worktree.changed_files(&self.base)?;
        Ok(self.setup.is_some() && files.iter().any(|file| needs_install(file)))
    }

    /// Copies all folders, or none. The inner error says why the normal setup must run.
    /// The outer error means that the worktree cannot be used.
    async fn copy_folders(
        &self,
        events: &Events,
        stop: &Stop,
    ) -> Result<Result<(), String>, String> {
        self.stage(events, "copy").await;
        // First try one small file. With a large folder, each file would give an error.
        let probe = self.log.with_extension("probe");
        let command = copy::command(&self.project.join(config::FILE), &probe)?;
        if !self.run_command(&command, self.limit, stop).await?.passed {
            return Ok(Err("this disk cannot make copy-on-write copies".into()));
        }
        let mut copies: Vec<PathBuf> = Vec::new();
        for folder in &self.copy {
            let result = match copy::check(&self.project, &self.worktree.folder, folder) {
                Ok((from, to)) => {
                    let command = copy::command(&from, &to)?;
                    copies.push(to);
                    let result = self.run_command(&command, self.limit, stop).await?;
                    let last = result.output.lines().last().unwrap_or_default().to_string();
                    if result.passed { Ok(()) } else { Err(last) }
                }
                Err(reason) => Err(reason),
            };
            if let Err(reason) = result {
                // The setup must not find a part of a copy. `check` made sure that these folders
                // were not there before, so twinpatch made them.
                for copy in copies.iter().filter(|copy| copy.exists()) {
                    delete_folder(copy)
                        .map_err(|error| format!("cannot delete {}: {error}", copy.display()))?;
                }
                return Ok(Err(format!("cannot copy {folder}: {reason}")));
            }
        }
        Ok(Ok(()))
    }

    /// Runs a command in the worktree. The output goes to the log of this task.
    async fn run_command(
        &self,
        command: &[String],
        limit: Duration,
        stop: &Stop,
    ) -> Result<Check, String> {
        let worktree = &self.worktree;
        check::run(
            &self.run,
            &worktree.folder,
            worktree.port,
            command,
            &self.log,
            limit,
            stop.clone(),
        )
        .await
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
            port: self.worktree.port,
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
        let result = self.run_command(check, self.check_limit, stop).await?;
        Ok(Some(result))
    }
}

/// One agent at work, in its own background task.
pub struct Racer {
    pub name: String,
    pub worktree: PathBuf,
    pub git_folder: String,
    stop: watch::Sender<bool>,
    forward: JoinHandle<()>,
    work: Option<JoinHandle<Outcome>>,
}

impl Drop for Racer {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        self.forward.abort();
        if let Some(work) = self.work.take() {
            work.abort();
        }
    }
}

impl Racer {
    /// Starts the work. It ends early after `stop_all`, or after a call of `stop`.
    pub fn start(task: Task, events: Events, stop_all: Stop) -> Self {
        let (stop, receiver) = watch::channel(false);
        let forward_stop = stop.clone();
        let forward = tokio::spawn(async move {
            agent::stopped(stop_all).await;
            let _ = forward_stop.send(true);
        });
        Self {
            name: task.name.clone(),
            worktree: task.worktree.folder.clone(),
            git_folder: task.worktree.git_folder.clone(),
            stop,
            forward,
            work: Some(tokio::spawn(task.work(events, receiver))),
        }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    pub fn is_finished(&self) -> bool {
        self.work.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the result.
    pub async fn finish(mut self) -> Outcome {
        let Some(work) = self.work.take() else {
            return Outcome::new(self.name.clone());
        };
        let result = work.await;
        self.forward.abort();
        match result {
            Ok(outcome) => outcome,
            // twinpatch never cancels the task, so this is a crash ("panic") in it.
            // Continue the crash here, so that twinpatch stops and cleans up.
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_racer_stops_its_task_and_notifies_stop_channel() {
        let (stop, mut receiver) = watch::channel(false);
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
        let forward = tokio::spawn(std::future::pending::<()>());
        let work = tokio::spawn(async move {
            let _keep = done_tx;
            std::future::pending::<Outcome>().await
        });
        let racer = Racer {
            name: "a".into(),
            worktree: PathBuf::new(),
            git_folder: String::new(),
            stop,
            forward,
            work: Some(work),
        };
        drop(racer);

        assert!(
            *receiver.borrow_and_update(),
            "dropping Racer did not signal stop"
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(1), &mut done_rx)
                .await
                .is_ok(),
            "dropping Racer did not abort its task"
        );
    }
}
