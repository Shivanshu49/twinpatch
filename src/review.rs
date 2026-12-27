//! Review mode: one agent writes, then another agent reviews and can suggest changes.
//!
//! The reviewer works in its own worktree, which starts with the changes of the writer. So its
//! suggestion is a normal diff. The user gets both versions and picks one.

use tokio::sync::mpsc;

use crate::agent::{self, Stop};
use crate::check::Check;
use crate::config::Config;
use crate::decide;
use crate::race::{Outcome, Task};
use crate::ui::plain::Plain;
use crate::workspace::{Patch, Project, Run};

pub async fn run(
    project: &Project,
    run: &Run,
    config: &Config,
    prompt: &str,
    screen: &mut Plain,
    stop: Stop,
) -> Result<(), String> {
    let [writer, reviewer] = config.racers()?;
    let task = Task::prepare(run, config, writer, writer, &run.base, prompt.into())?;
    let first = work(task, screen, &stop).await?;
    if let Some(error) = &first.error {
        return Err(format!("{writer} failed: {error}"));
    }
    if first.patch.files.is_empty() {
        screen.line(&format!(
            "{writer} changed no files, so there is nothing to review."
        ));
        return Ok(());
    }

    let reviewed = review(run, config, prompt, &first, screen, &stop).await;
    if *stop.borrow() {
        return Err("stopped".into());
    }
    let mut outcomes = vec![first];
    let mut suggestion = None;
    let mut note = format!("{reviewer} suggests no changes.");
    match reviewed {
        Ok(Some((second, patch))) => {
            note = format!(
                "{} has the changes of both agents. Its time and cost are only for the review.\n\
                 {reviewer} suggests changes in {} file(s): +{} -{}",
                second.name,
                patch.files.len(),
                patch.added,
                patch.removed
            );
            outcomes.push(second);
            suggestion = Some((reviewer, patch));
        }
        Ok(None) => {}
        // The work of the writer is not lost.
        Err(error) => note = format!("warning: the review failed: {error}"),
    }
    screen.results(&outcomes)?;
    screen.line(&note);
    let both: Vec<&Outcome> = outcomes.iter().collect();
    let summary = decide::summary(run, &both, None);
    screen.line(&format!("\n{}\n{}", decide::TITLE, summary.trim_end()));

    let suggestion = suggestion.as_ref().map(|(name, patch)| (*name, patch));
    tokio::select! {
        result = screen.choose(project, run, &outcomes, suggestion) => result.map(drop),
        () = agent::stopped(stop) => Err("stopped".into()),
    }
}

/// Starts the reviewer. Returns the second version and only the changes of the reviewer, or
/// `None` if it changed nothing.
async fn review(
    run: &Run,
    config: &Config,
    prompt: &str,
    first: &Outcome,
    screen: &mut Plain,
    stop: &Stop,
) -> Result<Option<(Outcome, Patch)>, String> {
    let [writer, reviewer] = config.racers()?;
    let commit = run.combine(&run.base, writer, &first.patch)?;
    let prompt = reviewer_prompt(prompt, &first.patch, first.check.as_ref());
    let task = Task::prepare(run, config, reviewer, reviewer, &commit, prompt)?;
    let mut second = work(task, screen, stop).await?;
    if let Some(error) = second.error {
        return Err(error);
    }
    if second.patch.files.is_empty() {
        return Ok(None);
    }
    let commit = run.combine(&commit, reviewer, &second.patch)?;
    let suggestion = std::mem::replace(&mut second.patch, run.difference(&commit)?);
    // An agent cannot have a "+" in its name, so this name is always different.
    second.name = format!("{writer}+{reviewer}");
    Ok(Some((second, suggestion)))
}

/// Runs one agent and shows what it does. Ctrl+C is an error here. Then all processes of the
/// agent have already stopped.
async fn work(task: Task, screen: &mut Plain, stop: &Stop) -> Result<Outcome, String> {
    let (sender, events) = mpsc::channel(100);
    let outcome = screen.show(events, task.work(sender, stop.clone())).await;
    if *stop.borrow() {
        return Err("stopped".into());
    }
    Ok(outcome)
}

fn reviewer_prompt(task: &str, patch: &Patch, check: Option<&Check>) -> String {
    let check = match check {
        None => "not run".into(),
        Some(check) if check.passed => check.result.clone(),
        Some(check) => format!("{}\n{}", check.result, check.output),
    };
    format!(
        "Another coding agent did the task below. Its changes are already in this folder.\n\n\
         Task: {task}\n\n\
         Result of the project's check: {check}\n\n\
         Review the changes. First say in one or two sentences if they do the task. Then list \
         real problems, each with file and line. Fix these problems directly in the files, with \
         changes as small as possible. If there are none, say so and change nothing. \
         Do not make a commit.\n\n\
         The changes:\n{}",
        patch.for_prompt()
    )
}
