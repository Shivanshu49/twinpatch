//! Team mode: a planner makes a task list, workers do the tasks, a reviewer reads the result.
//!
//! The list comes from an AI, so it is untrusted. `Plan::parse` checks everything in it, and
//! nothing from it runs before the user approved it.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use crate::agent::{self, Event, Events, Stop, clean};
use crate::check::Check;
use crate::config::Config;
use crate::race::{Outcome, Task};
use crate::ui::plain::Plain;
use crate::workspace::{Patch, Project, Run};

/// Limits, so that one run cannot use the full plan of the user.
const MAX_TASKS: usize = 8;
const MAX_WORKERS: usize = 3;

/// The names of the other agents and folders. A task cannot use them as its ID.
const PLANNER: &str = "planner";
const REVIEWER: &str = "reviewer";

/// The answer of the planner. Unknown fields are an error.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub goal: String,
    pub tasks: Vec<PlanTask>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    pub files: Vec<String>,
    pub depends_on: Vec<String>,
    pub check: String,
    pub role: String,
}

impl Plan {
    /// Finds the JSON in an answer and checks it. `roles` are the roles that a task can have.
    pub fn parse(answer: &str, roles: &[&str]) -> Result<Self, String> {
        // Agents often write some text before the JSON. The last ```json block counts.
        let json = match answer.rsplit_once("```json") {
            Some((_, rest)) => rest.split("\n```").next().unwrap_or(rest),
            None => match (answer.find('{'), answer.rfind('}')) {
                (Some(start), Some(end)) if start < end => &answer[start..=end],
                _ => answer,
            },
        };
        let plan: Self = agent::from_json(json)?;
        plan.check(roles)?;
        Ok(plan)
    }

    fn check(&self, roles: &[&str]) -> Result<(), String> {
        if self.tasks.is_empty() || self.tasks.len() > MAX_TASKS {
            let count = self.tasks.len();
            return Err(format!(
                "it has {count} tasks, but 1 to {MAX_TASKS} are allowed"
            ));
        }
        check_text("the goal", &self.goal)?;
        let mut ids = HashSet::new();
        for task in &self.tasks {
            let id = &task.id;
            let reserved = [PLANNER, REVIEWER].contains(&id.to_lowercase().as_str());
            if !crate::config::is_simple_name(id) || reserved {
                return Err(format!("the ID {id:?} is not allowed"));
            }
            // Some systems see "t1" and "T1" as the same folder.
            if !ids.insert(id.to_lowercase()) {
                return Err(format!("the ID {id} is there twice"));
            }
            check_text(&format!("the title of {id}"), &task.title)?;
            if !roles.contains(&task.role.as_str()) {
                let roles = roles.join(", ");
                return Err(format!(
                    "{id} has the role {:?}. Known roles: {roles}",
                    task.role
                ));
            }
            if task.files.is_empty() {
                return Err(format!("{id} names no files"));
            }
            for file in &task.files {
                check_text(&format!("a file of {id}"), file)?;
                safe_path(file).map_err(|error| format!("{id}: {error}"))?;
            }
            check_words(&task.check).map_err(|error| format!("{id}: {error}"))?;
        }
        for task in &self.tasks {
            for other in &task.depends_on {
                if !self.tasks.iter().any(|task| task.id == *other) {
                    return Err(format!(
                        "{} depends on {other:?}, which does not exist",
                        task.id
                    ));
                }
            }
        }
        self.check_cycles()
    }

    /// Takes away tasks that wait for nothing, again and again. What is left is a cycle.
    fn check_cycles(&self) -> Result<(), String> {
        let mut left: Vec<&PlanTask> = self.tasks.iter().collect();
        loop {
            let waiting: HashSet<&str> = left.iter().map(|task| task.id.as_str()).collect();
            let before = left.len();
            left.retain(|task| {
                task.depends_on
                    .iter()
                    .any(|id| waiting.contains(id.as_str()))
            });
            if left.is_empty() {
                return Ok(());
            }
            if left.len() == before {
                let ids: Vec<&str> = left.iter().map(|task| task.id.as_str()).collect();
                return Err(format!(
                    "these tasks wait for each other: {}",
                    ids.join(", ")
                ));
            }
        }
    }

    /// The list for the user. It shows everything that will run.
    pub fn describe(&self, config: &Config) -> String {
        let mut text = format!("Goal: {}\n", self.goal);
        for task in &self.tasks {
            let role = config
                .role(&task.role)
                .map_or(String::new(), |role| role.describe());
            text += &format!("\n{}  {}\n", task.id, task.title);
            text += &format!("    {}: {role}\n", task.role);
            text += &format!("    files: {}\n", task.files.join(", "));
            if !task.depends_on.is_empty() {
                text += &format!("    after: {}\n", task.depends_on.join(", "));
            }
            text += &format!("    check: {}\n", task.check);
        }
        text
    }
}

/// Text that is shown to the user must have one line, some content and no control codes.
fn check_text(what: &str, text: &str) -> Result<(), String> {
    if text.trim().is_empty() || text.contains(['\n', '\t']) || clean(text) != text {
        return Err(format!(
            "{what} is empty, or has a line break or a control code"
        ));
    }
    Ok(())
}

/// Accepts only paths that stay in the project. "./src/a.ts" becomes "src/a.ts".
fn safe_path(path: &str) -> Result<PathBuf, String> {
    let mut safe = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) if !name.eq_ignore_ascii_case(".git") => safe.push(name),
            _ => return Err(format!("the file {path:?} is not inside the project")),
        }
    }
    if safe.as_os_str().is_empty() {
        return Err(format!("the file {path:?} is not a file"));
    }
    Ok(safe)
}

/// Splits the check of a task into a program and arguments.
///
/// This text comes from an AI, so it never goes to a shell. Characters that have a meaning only
/// in a shell are an error, because the command would not do what it seems to do.
fn check_words(check: &str) -> Result<Vec<String>, String> {
    check_text("the check", check)?;
    if check.contains(|c| "'\"`\\$|&;<>()*?~#".contains(c)) {
        return Err(format!(
            "the check {check:?} needs a shell. Use one program with simple arguments"
        ));
    }
    Ok(check.split_whitespace().map(String::from).collect())
}

/// True if two tasks name the same file, or if one names a folder that contains a file of the other.
fn overlap(first: &PlanTask, second: &PlanTask) -> bool {
    let paths = |task: &PlanTask| -> Vec<PathBuf> {
        task.files
            .iter()
            .filter_map(|file| safe_path(file).ok())
            .collect()
    };
    let second = paths(second);
    paths(first)
        .iter()
        .any(|a| second.iter().any(|b| a.starts_with(b) || b.starts_with(a)))
}

/// Counts the work of all agents.
#[derive(Default)]
struct Totals {
    sessions: usize,
    time: Duration,
    costs: Vec<agent::Cost>,
}

impl Totals {
    fn add(&mut self, outcome: &Outcome) {
        self.sessions += 1;
        self.time += outcome.time;
        self.costs.extend(outcome.cost.clone());
    }

    fn join(&mut self, other: Self) {
        self.sessions += other.sessions;
        self.time += other.time;
        self.costs.extend(other.costs);
    }
}

/// Everything that a part of the team needs.
struct Team<'a> {
    run: &'a Run,
    config: &'a Config,
    events: Events,
    stop: Stop,
}

/// Runs a whole team. The user already agreed to use credits.
pub async fn run(
    project: &Project,
    run: &Run,
    config: &Config,
    goal: &str,
    screen: &mut Plain,
    stop: Stop,
) -> Result<(), String> {
    let mut totals = Totals::default();

    let (events, receiver) = mpsc::channel(100);
    let team = Team {
        run,
        config,
        events,
        stop: stop.clone(),
    };
    let planner = screen.show(receiver, team.plan(goal)).await?;
    totals.add(&planner);
    if let Some(error) = planner.error {
        return Err(format!("the planner failed: {error}"));
    }
    let roles = config.worker_roles();
    let plan = Plan::parse(&planner.answer, &roles)
        .map_err(|error| format!("the plan was rejected: {}", clean(&error)))?;
    let approval = tokio::select! {
        plan = approve(plan, &roles, run, config, screen) => plan?,
        () = agent::stopped(stop.clone()) => return Err("stopped".into()),
    };
    let Some(plan) = approval else {
        screen.line("Nothing was started.");
        return Ok(());
    };

    // The time in which the user reads the list is not work.
    let start = Instant::now();
    let (events, receiver) = mpsc::channel(100);
    let team = Team {
        run,
        config,
        events,
        stop: stop.clone(),
    };
    let work = async {
        let (commit, report) = team.work(&plan, &mut totals).await?;
        let patch = run.difference(&commit)?;
        let mut review = None;
        if !patch.files.is_empty() {
            review = Some(team.review(&plan, &patch, &commit).await?);
        }
        Ok::<_, String>((report, patch, review))
    };
    // `?` after the select, so that an error also ends the output correctly.
    let (report, patch, review) = screen.show(receiver, work).await?;
    if *stop.borrow() {
        return Err("stopped".into());
    }

    screen.line("");
    for line in report {
        screen.line(&line);
    }
    let mut check = None;
    if let Some(review) = review {
        totals.add(&review);
        match &review.error {
            None => screen.line(&format!("\nReview:\n{}", review.answer.trim())),
            Some(error) => screen.line(&format!("\nThere is no review: {error}")),
        }
        check = review.check;
    }
    if patch.files.is_empty() {
        return Err("the team changed nothing".into());
    }
    let result = Outcome {
        patch,
        check,
        time: planner.time + start.elapsed(),
        ..Outcome::new("team".into())
    };
    screen.line("");
    for (title, value) in result.rows() {
        // The result is the work of all agents, so it shows the cost of all of them.
        let value = match title {
            "Cost" => crate::store::total_cost(&totals.costs, totals.sessions),
            _ => value,
        };
        screen.line(&format!("{title:<10}{value}"));
    }
    let (time, sessions) = (crate::ui::duration(totals.time), totals.sessions);
    screen.line(&format!("Agents    {time} of work in {sessions} sessions"));
    tokio::select! {
        result = finish(project, run, &result, screen) => result,
        () = agent::stopped(stop) => Err("stopped".into()),
    }
}

/// Shows the list until the user approves it. `None` means that the user does not want it.
async fn approve(
    mut plan: Plan,
    roles: &[&str],
    run: &Run,
    config: &Config,
    screen: &mut Plain,
) -> Result<Option<Plan>, String> {
    // Keep the text too. After a mistake in the editor, the user can repair it.
    let mut text = agent::to_pretty_json(&plan)?;
    let mut good = true;
    loop {
        if good {
            screen.line(&format!("\n{}", plan.describe(config)));
        }
        let question = if good {
            "[y] run these tasks   [e] edit the list   [n] stop"
        } else {
            "[e] edit the list again   [n] stop"
        };
        match screen.ask(question).await.as_deref() {
            Some("y") if good => return Ok(Some(plan)),
            Some("e") => {
                text = edit(&text, &run.folder.join("plan.json")).await?;
                match Plan::parse(&text, roles) {
                    Ok(new) => (plan, good) = (new, true),
                    Err(error) => {
                        good = false;
                        screen.line(&format!("The list has a mistake: {}", clean(&error)));
                    }
                }
            }
            None | Some("n") => return Ok(None),
            Some(_) => {}
        }
    }
}

/// Opens the user's own text editor and returns the new text.
async fn edit(text: &str, file: &Path) -> Result<String, String> {
    let failed = |error: std::io::Error| format!("cannot edit the list: {error}");
    std::fs::write(file, text).map_err(failed)?;
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|name| std::env::var(name).ok());
    let editor = editor.unwrap_or_else(|| "vi".into());
    // An editor can have arguments, for example "code --wait".
    let mut words = editor.split_whitespace();
    let status = tokio::process::Command::new(words.next().unwrap_or("vi"))
        .args(words)
        .arg(file)
        .status()
        .await
        .map_err(|error| format!("cannot start the editor {editor:?}: {error}"))?;
    if !status.success() {
        return Err(format!("the editor {editor:?} ended with an error"));
    }
    std::fs::read_to_string(file).map_err(failed)
}

async fn finish(
    project: &Project,
    run: &Run,
    result: &Outcome,
    screen: &mut Plain,
) -> Result<(), String> {
    loop {
        match screen
            .ask("\n[d] show diff   [a] apply   [q] keep none")
            .await
            .as_deref()
        {
            Some("d") => screen.details(result),
            Some("a") => match project.apply(run, "team", &result.patch) {
                Ok(()) => {
                    screen.applied("the team");
                    return Ok(());
                }
                Err(error) => screen.line(&format!("Not applied: {error}")),
            },
            None | Some("q") => {
                screen.line("Nothing was applied.");
                return Ok(());
            }
            Some(_) => {}
        }
    }
}

/// What happens to one task of the plan.
enum Status {
    Waiting,
    Running,
    /// The text says something about the result.
    Done(String),
    /// The text says why.
    NotDone(String),
}

impl Team<'_> {
    /// Makes a task for the agent of a role, in its own worktree that starts at `commit`.
    fn task(&self, name: &str, role: &str, commit: &str, prompt: String) -> Result<Task, String> {
        let role = self.config.role(role)?;
        let mut task = Task::prepare(self.run, self.config, name, &role.agent, commit, prompt)?;
        task.model.clone_from(&role.model);
        Ok(task)
    }

    async fn plan(&self, goal: &str) -> Result<Outcome, String> {
        let prompt = planner_prompt(goal, &self.config.worker_roles())?;
        let mut task = self.task(PLANNER, PLANNER, &self.run.base, prompt)?;
        task.read_only = true;
        task.setup = None;
        task.copy.clear();
        task.check = None;
        Ok(task.work(self.events.clone(), self.stop.clone()).await)
    }

    async fn tell(&self, id: &str, text: String) {
        let _ = self.events.send((id.into(), Event::Warning(text))).await;
    }

    /// Does all tasks. Returns the commit with all results, and one line of text for each task.
    async fn work(
        &self,
        plan: &Plan,
        totals: &mut Totals,
    ) -> Result<(String, Vec<String>), String> {
        let mut commit = self.run.base.clone();
        let mut status: Vec<Status> = plan.tasks.iter().map(|_| Status::Waiting).collect();
        let mut starts = vec![0; plan.tasks.len()];
        let mut workers = JoinSet::new();
        loop {
            while let Some(index) = self.next(plan, &mut status) {
                let task = &plan.tasks[index];
                starts[index] += 1;
                // A task can start again after a conflict. Then it needs a new folder.
                let name = match starts[index] {
                    1 => task.id.clone(),
                    again => format!("{}.{again}", task.id),
                };
                let prompt = worker_prompt(&plan.goal, task);
                let mut work = self.task(&name, &task.role, &commit, prompt)?;
                work.name.clone_from(&task.id);
                work.check = Some(check_words(&task.check)?);
                work.check_always = true;
                status[index] = Status::Running;
                let work = do_task(work, self.events.clone(), self.stop.clone());
                workers.spawn(async move { (index, work.await) });
            }
            let Some(finished) = workers.join_next().await else {
                break;
            };
            let (index, (outcome, used)) = match finished {
                Ok(finished) => finished,
                Err(error) => std::panic::resume_unwind(error.into_panic()),
            };
            totals.join(used);
            let task = &plan.tasks[index];
            if let Some(problem) = problem(&outcome) {
                let reason = problem.lines().next().unwrap_or_default().to_string();
                status[index] = Status::NotDone(reason);
                continue;
            }
            for file in &outcome.patch.files {
                let listed =
                    |own: &String| safe_path(own).is_ok_and(|own| Path::new(file).starts_with(own));
                if !task.files.iter().any(listed) {
                    self.tell(
                        &task.id,
                        format!("{} is not in its list", agent::one_line(file)),
                    )
                    .await;
                }
            }
            status[index] = match self.run.combine(&commit, &task.id, &outcome.patch) {
                Ok(new) => {
                    commit = new;
                    let patch = &outcome.patch;
                    Status::Done(format!("+{} -{}", patch.added, patch.removed))
                }
                Err(error) if starts[index] == 1 => {
                    self.tell(
                        &task.id,
                        format!("it does not fit to another task, so it starts again. {error}"),
                    )
                    .await;
                    Status::Waiting
                }
                Err(error) => Status::NotDone(format!("it does not fit to another task. {error}")),
            };
        }
        let line = |(task, status): (&PlanTask, &Status)| match status {
            Status::Done(text) => format!("{}: done, {text}", task.id),
            Status::NotDone(reason) => format!("{}: not done, {reason}", task.id),
            Status::Waiting | Status::Running => format!("{}: not done, it was stopped", task.id),
        };
        Ok((commit, plan.tasks.iter().zip(&status).map(line).collect()))
    }

    /// Finds a task that can start now. Tasks that can never start become `NotDone`.
    fn next(&self, plan: &Plan, status: &mut [Status]) -> Option<usize> {
        if *self.stop.borrow() {
            return None;
        }
        let position: BTreeMap<&str, usize> = plan
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.as_str(), index))
            .collect();
        let is_running = |status: &Status| matches!(status, Status::Running);
        // One failed task can block a chain of tasks, so repeat this until nothing changes.
        for _ in 0..plan.tasks.len() {
            for (index, task) in plan.tasks.iter().enumerate() {
                let failed = task.depends_on.iter().find(|id| {
                    let other = position.get(id.as_str()).map(|other| &status[*other]);
                    matches!(other, Some(Status::NotDone(_)))
                });
                if let (Some(id), Status::Waiting) = (failed, &status[index]) {
                    status[index] = Status::NotDone(format!("because {id} is not done"));
                }
            }
        }
        if status.iter().filter(|status| is_running(status)).count() >= MAX_WORKERS {
            return None;
        }
        plan.tasks.iter().enumerate().position(|(index, task)| {
            let ready = task.depends_on.iter().all(|id| {
                let other = position.get(id.as_str()).map(|other| &status[*other]);
                matches!(other, Some(Status::Done(_)))
            });
            // Two tasks that change the same file never run at the same time.
            let free = plan
                .tasks
                .iter()
                .zip(status.iter())
                .all(|(other, status)| !is_running(status) || !overlap(task, other));
            matches!(status[index], Status::Waiting) && ready && free
        })
    }

    /// Runs the check of the project on the whole result, then asks the reviewer.
    async fn review(&self, plan: &Plan, patch: &Patch, commit: &str) -> Result<Outcome, String> {
        let (events, stop) = (self.events.clone(), self.stop.clone());
        let mut task = self.task(REVIEWER, REVIEWER, commit, String::new())?;
        task.read_only = true;
        let mut outcome = Outcome::new(REVIEWER.into());
        let checked = async {
            task.run_setup(&events, &stop).await?;
            task.run_check(&events, &stop).await
        };
        let check = checked.await;
        task.prompt = reviewer_prompt(plan, patch, check.as_ref().ok().and_then(Option::as_ref));
        match check {
            Ok(check) => {
                outcome.error = task.run_agent(&mut outcome, &events, &stop).await.err();
                outcome.check = check;
            }
            Err(error) => outcome.error = Some(error),
        }
        Ok(outcome)
    }
}

/// What is wrong with the result of a worker. `None` means that the task is done.
fn problem(outcome: &Outcome) -> Option<String> {
    match (&outcome.error, &outcome.check) {
        (Some(error), _) => Some(error.clone()),
        (None, Some(check)) if !check.passed => {
            Some(format!("check: {}\n{}", check.result, check.output))
        }
        _ => None,
    }
}

/// Works on one task until its check passes: one try, one retry, and then the user decides.
async fn do_task(mut task: Task, events: Events, stop: Stop) -> (Outcome, Totals) {
    let prompt = task.prompt.clone();
    let mut totals = Totals::default();
    for attempt in 1.. {
        let outcome = task.attempt(&events, &stop).await;
        totals.add(&outcome);
        let problem = problem(&outcome);
        let Some(problem) = problem.filter(|_| !*stop.borrow()) else {
            return (outcome, totals);
        };
        if attempt >= 2 {
            let (answer, reply) = oneshot::channel();
            let event = Event::Question {
                intro: "failed again",
                text: problem.clone(),
                prompt: "Try again?",
                answer,
            };
            let _ = events.send((task.name.clone(), event)).await;
            let again = tokio::select! {
                again = reply => again.unwrap_or(false),
                () = agent::stopped(stop.clone()) => false,
            };
            if !again {
                return (outcome, totals);
            }
        }
        task.prompt = format!(
            "{prompt}\n\nSomeone already tried this task here, and it failed. \
             Look at the files and repair the work. This was the problem:\n{problem}"
        );
    }
    unreachable!("the loop above ends only with a return")
}

fn planner_prompt(goal: &str, roles: &[&str]) -> Result<String, String> {
    let example = Plan {
        goal: "Add pagination to orders".into(),
        tasks: vec![PlanTask {
            id: "T1".into(),
            title: "Add limit and cursor to the orders query".into(),
            files: vec!["src/orders/orders.service.ts".into()],
            depends_on: vec![],
            check: "npm test -- orders".into(),
            role: roles.first().copied().unwrap_or("worker").into(),
        }],
    };
    Ok(format!(
        "You are the planner of a team of coding agents. Read this project, but do not change \
         any file. Split the goal into small tasks for the other agents.\n\n\
         Goal: {goal}\n\n\
         End your answer with one JSON block like this example:\n```json\n{}\n```\n\n\
         Rules:\n\
         - Use at most {MAX_TASKS} tasks. Fewer is better.\n\
         - An agent sees only its own task, so each title must be clear without the others.\n\
         - `files` has all files that the task makes or changes, as paths in this project. Tasks \
         that share a file cannot run at the same time.\n\
         - `depends_on` has the IDs of the tasks that must be done before.\n\
         - `check` is one program with simple arguments. It ends with exit code 0 if the task is \
         done. It does not run in a shell, so quotes, pipes, && and variables are not allowed.\n\
         - `role` is one of: {}.\n\
         - Do not add other fields.",
        agent::to_pretty_json(&example)?,
        roles.join(", ")
    ))
}

fn worker_prompt(goal: &str, task: &PlanTask) -> String {
    format!(
        "You are one of several coding agents that work on this goal: {goal}\n\n\
         Your task: {}\n\n\
         Do only this task. The other agents do the rest.\n\
         Change only these files: {}\n\
         At the end, this command must succeed: {}\n\
         Do not commit.",
        task.title,
        task.files.join(", "),
        task.check
    )
}

fn reviewer_prompt(plan: &Plan, patch: &Patch, check: Option<&Check>) -> String {
    const LIMIT: usize = 100_000;
    let mut diff: String = patch.text.chars().take(LIMIT).collect();
    if diff.len() < patch.text.len() {
        diff += "\n(The diff is longer. Read the rest in the files.)";
    }
    let check = check.map_or("not run".into(), |check| check.result.clone());
    format!(
        "You are the reviewer of a team of coding agents. Their changes are already in this \
         folder. Do not change any file.\n\n\
         Goal: {}\n\
         Result of the project's check: {check}\n\n\
         First say in one or two sentences if the changes reach the goal. Then list real problems, \
         each with file and line. If there are none, say so.\n\n\
         The changes:\n{diff}",
        plan.goal
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(tasks: &str) -> Result<Plan, String> {
        Plan::parse(&format!(r#"{{"goal":"g","tasks":[{tasks}]}}"#), &["worker"])
    }

    /// A good task. `changes` replaces fields.
    fn task(id: &str, changes: &[(&str, &str)]) -> String {
        let mut fields = BTreeMap::from([
            ("title", r#""do it""#),
            ("files", r#"["src/a.ts"]"#),
            ("depends_on", "[]"),
            ("check", r#""npm test -- orders""#),
            ("role", r#""worker""#),
        ]);
        fields.extend(changes.iter().copied());
        let fields: Vec<String> = fields.iter().map(|(k, v)| format!("{k:?}:{v}")).collect();
        format!("{{\"id\":{id:?},{}}}", fields.join(","))
    }

    #[test]
    fn finds_the_json_in_an_answer() {
        let json = format!(r#"{{"goal":"g","tasks":[{}]}}"#, task("T1", &[]));
        for answer in [
            json.clone(),
            format!(
                "I looked {{at}} it.\n```json\n{{}}\n```\nBetter:\n```json\n{json}\n```\nDone."
            ),
            format!("Here it is: {json} Good luck."),
        ] {
            assert_eq!(Plan::parse(&answer, &["worker"]).unwrap().tasks.len(), 1);
        }
        for answer in ["", "no json", "{", "}{", "```json", "[]"] {
            assert!(Plan::parse(answer, &["worker"]).is_err(), "{answer}");
        }
    }

    #[test]
    fn rejects_wrong_tasks() {
        assert!(parse(&task("T1", &[])).is_ok());
        assert!(parse("").is_err());
        let many = |count| {
            (1..=count)
                .map(|n| task(&format!("T{n}"), &[]))
                .collect::<Vec<_>>()
        };
        assert!(parse(&many(8).join(",")).is_ok());
        assert!(parse(&many(9).join(",")).is_err());
        assert!(parse(&format!("{},{}", task("T1", &[]), task("t1", &[]))).is_err());
        for id in ["", "../x", "a b", "-x", "planner", "Reviewer"] {
            assert!(parse(&task(id, &[])).is_err(), "{id}");
        }
        for (field, value) in [
            ("extra", "1"),
            ("title", r#""""#),
            ("title", r#""red \u001b[31m""#),
            ("title", r#""two\nlines""#),
            ("files", "[]"),
            ("files", r#"["/etc/passwd"]"#),
            ("files", r#"["src/../../x"]"#),
            ("files", r#"[".git/config"]"#),
            ("files", r#"["."]"#),
            ("depends_on", r#"["T9"]"#),
            ("depends_on", r#"["T1"]"#),
            ("depends_on", "null"),
            ("check", r#""""#),
            ("check", r#""npm test && rm -rf x""#),
            ("check", r#""echo $HOME""#),
            ("check", r#""cat a | sh""#),
            ("role", r#""boss""#),
        ] {
            let result = parse(&task("T1", &[(field, value)]));
            assert!(result.is_err(), "{field}: {value}");
        }
    }

    #[test]
    fn rejects_cycles() {
        let after = |id: &str, other: &str| task(id, &[("depends_on", other)]);
        let good = [
            task("T1", &[]),
            after("T2", r#"["T1"]"#),
            after("T3", r#"["T1","T2"]"#),
        ];
        assert!(parse(&good.join(",")).is_ok());
        let bad = [
            task("T1", &[]),
            after("T2", r#"["T4"]"#),
            after("T3", r#"["T2"]"#),
            after("T4", r#"["T3"]"#),
        ];
        let error = parse(&bad.join(",")).unwrap_err();
        assert!(
            error.contains("T2, T3, T4") && !error.contains("T1"),
            "{error}"
        );
    }

    #[test]
    fn finds_tasks_with_the_same_file() {
        let plan = |files: &str| {
            parse(&task("T1", &[("files", files)]))
                .unwrap()
                .tasks
                .remove(0)
        };
        let first = plan(r#"["src/a.ts"]"#);
        assert!(overlap(&first, &plan(r#"["x", "./src/a.ts"]"#)));
        assert!(overlap(&first, &plan(r#"["src"]"#)));
        assert!(!overlap(&first, &plan(r#"["src/a.tsx", "a.ts"]"#)));
    }
}
