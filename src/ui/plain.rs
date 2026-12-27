//! Plain text output, and questions that the user answers with a line of text.

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::agent::{Event, clean};
use crate::config::Config;
use crate::race::Outcome;
use crate::workspace::{Patch, Project, Run};

#[derive(Default)]
pub struct Plain {
    /// A thread that waits for a line. Keeping it here means that no line gets lost.
    reader: Option<oneshot::Receiver<Option<String>>>,
    /// The agent that wrote the last text, if its line is not finished yet.
    open_line: Option<String>,
    /// True in the demo. Then the end has a different text.
    pub demo: bool,
}

impl Plain {
    /// Shows a question and returns the typed line. `None` means that the input is closed.
    pub async fn ask(&mut self, question: &str) -> Option<String> {
        self.end_line();
        loop {
            print!("{question} ");
            let _ = std::io::stdout().flush();
            let shown = Instant::now();
            let line = self.read_line().await?;
            // A line that comes at once was typed before the question was visible.
            if std::io::stdin().is_terminal() && shown.elapsed() < Duration::from_millis(50) {
                println!("(ignored, because you typed it before the question)");
                continue;
            }
            return Some(line.trim().to_string());
        }
    }

    /// Only "y" is a yes.
    pub async fn confirm(&mut self, question: &str) -> bool {
        let answer = self.ask(&format!("{question} [y/N]")).await;
        answer.is_some_and(|answer| answer.eq_ignore_ascii_case("y"))
    }

    async fn read_line(&mut self) -> Option<String> {
        let reader = self.reader.get_or_insert_with(|| {
            let (sender, receiver) = oneshot::channel();
            // Reading blocks, so it happens in its own thread.
            std::thread::spawn(move || {
                let mut line = String::new();
                let size = std::io::stdin().read_line(&mut line).unwrap_or(0);
                let _ = sender.send((size > 0).then_some(line));
            });
            receiver
        });
        let line = reader.await.unwrap_or(None);
        self.reader = None;
        line
    }

    /// Shows what will run. The commands come from a file in the project, so the user must see them.
    pub fn commands(&mut self, config: &Config, agents: &[&str]) -> Result<(), String> {
        for (index, name) in agents.iter().enumerate() {
            // In team mode, two roles can have the same agent.
            if !agents[..index].contains(name) {
                let command = clean(&config.agent(name)?.command);
                self.line(&format!("  agent {name}: {command}"));
            }
        }
        let project = &config.project;
        if !project.copy.is_empty() {
            let folders = project.copy.join(", ");
            self.line(&format!(
                "  copy: {folders} (instead of the setup, if the disk can do it)"
            ));
        }
        for (name, command) in [("setup", &project.setup), ("check", &project.check)] {
            let command = clean(command.as_deref().unwrap_or("not set"));
            self.line(&format!("  {name}: {command}"));
        }
        Ok(())
    }

    /// Shows the results of a race. It is an error if there is no result at all.
    pub fn results(&mut self, outcomes: &[Outcome]) -> Result<(), String> {
        self.line(&format!("\n{}", super::table(outcomes)));
        for outcome in outcomes {
            if let Some(error) = &outcome.error {
                self.line(&format!("{} failed: {error}", outcome.name));
            }
        }
        if outcomes.iter().all(|outcome| outcome.error.is_some()) {
            return Err("no agent finished its work".into());
        }
        Ok(())
    }

    /// Lets the user pick one result. `suggestion` is a reviewer and only its own changes.
    /// Returns the name of the agent whose result was applied.
    pub async fn choose(
        &mut self,
        project: &Project,
        run: &Run,
        outcomes: &[Outcome],
        suggestion: Option<(&str, &Patch)>,
    ) -> Result<Option<String>, String> {
        let numbers = || outcomes.iter().enumerate().map(|(i, o)| (i + 1, &o.name));
        let mut show: String = numbers()
            .map(|(number, name)| format!("[{number}] show {name} diff   "))
            .collect();
        if let Some((name, _)) = suggestion {
            show += &format!("[s] show only the changes of {name}   ");
        }
        let pick: String = numbers()
            .map(|(number, name)| format!("[{number}] {name}   "))
            .collect();
        // Finds the outcome for a typed number.
        let find = |typed: &str| outcomes.get(typed.parse::<usize>().ok()?.checked_sub(1)?);

        let has_changes = outcomes.iter().any(|o| !o.patch.files.is_empty());
        let end = if has_changes {
            "[a] apply one   [q] keep none"
        } else {
            self.line("\nNothing to apply.");
            "[q] quit"
        };

        loop {
            let question = format!("\n{show}{end}");
            match self.ask(&question).await.as_deref() {
                // No input is possible any more, so nothing is applied.
                None | Some("q") => {
                    self.the_end(None);
                    return Ok(None);
                }
                Some("a") => {
                    let typed = self.ask(&format!("Apply which one? {pick}")).await;
                    let Some(outcome) = typed.and_then(|typed| find(&typed)) else {
                        self.line("There is no such result.");
                        continue;
                    };
                    let name = &outcome.name;
                    if outcome.patch.files.is_empty() {
                        self.line(&format!("{name} has no changes."));
                        continue;
                    }
                    match project.apply(run, name, &outcome.patch) {
                        Ok(()) => {
                            self.the_end(Some((name, &outcome.patch)));
                            return Ok(Some(name.clone()));
                        }
                        Err(error) => self.line(&format!("Not applied: {error}")),
                    }
                }
                Some("s") if let Some((_, patch)) = suggestion => {
                    self.line(&format!("\n{}", patch.text));
                }
                Some(typed) => match find(typed) {
                    Some(outcome) => self.details(outcome),
                    None => self.line("Type a number, a or q."),
                },
            }
        }
    }

    /// Asks if the cross-tests were useful. `None` means that the user gave no clear answer.
    pub async fn ask_about_cross_tests(&mut self) -> Option<bool> {
        let question = "Did the cross-tests change your choice? y/n";
        match self.ask(question).await?.to_lowercase().as_str() {
            "y" => Some(true),
            "n" => Some(false),
            _ => None,
        }
    }

    pub fn the_end(&mut self, applied: Option<(&str, &Patch)>) {
        self.line(&format!(
            "\n{}",
            super::the_end(applied, self.demo).trim_end()
        ));
    }

    /// Shows the diff, and the output of a failed check.
    pub fn details(&mut self, outcome: &Outcome) {
        if outcome.patch.files.is_empty() {
            return self.line(&format!("{} changed no files.", outcome.name));
        }
        self.line(&format!("\n{}", outcome.patch.text));
        if let Some(check) = &outcome.check {
            if !check.passed {
                self.line(&check.output);
            }
            self.line(&format!("check: {}", check.result));
        }
    }

    /// Prints events and answers questions until `work` is finished.
    pub async fn show<T>(
        &mut self,
        mut events: mpsc::Receiver<(String, Event)>,
        work: impl Future<Output = T>,
    ) -> T {
        tokio::pin!(work);
        // Events that came while a question was open. They wait here, so that the other agents
        // can continue and their text does not hide the question.
        let mut later = VecDeque::new();
        let result = 'work: loop {
            let (name, event) = match later.pop_front() {
                Some(event) => event,
                None => tokio::select! {
                    // First events, then the end of the work, so that no event is missed.
                    biased;
                    Some(event) = events.recv() => event,
                    result = &mut work => break result,
                },
            };
            let shown = self.event(&name, event);
            tokio::pin!(shown);
            loop {
                tokio::select! {
                    biased;
                    () = &mut shown => break,
                    Some(event) = events.recv() => later.push_back(event),
                    // The work can also end while a question is open, for example by Ctrl+C.
                    result = &mut work => break 'work result,
                }
            }
        };
        while let Some((name, event)) = later.pop_front().or_else(|| events.try_recv().ok()) {
            // Dropping an open question means "no".
            if !matches!(event, Event::Question { .. }) {
                self.event(&name, event).await;
            }
        }
        self.end_line();
        result
    }

    async fn event(&mut self, name: &str, event: Event) {
        match event {
            Event::Stage(stage) => self.line(&format!("[{name}] * {stage}")),
            Event::Text(text) => self.text(name, &text),
            Event::Tool(title) => self.line(&format!("[{name}] > {title}")),
            Event::Warning(text) => self.line(&format!("[{name}] warning: {text}")),
            Event::Question {
                intro,
                text,
                prompt,
                mut answer,
            } => {
                self.line(&format!("\n[{name}] {intro}:\n{text}"));
                tokio::select! {
                    allowed = self.confirm(prompt) => {
                        let _ = answer.send(allowed);
                    }
                    // The agent stopped, so the question is not needed any more.
                    () = answer.closed() => self.line("(the agent stopped)"),
                }
            }
        }
    }

    /// Prints text that comes in small parts. Each line starts with the name of the agent.
    fn text(&mut self, name: &str, text: &str) {
        if self.open_line.as_deref().is_some_and(|open| open != name) {
            self.end_line();
        }
        for part in text.split_inclusive('\n') {
            if self.open_line.is_none() {
                print!("[{name}] ");
            }
            print!("{part}");
            self.open_line = (!part.ends_with('\n')).then(|| name.to_string());
        }
        let _ = std::io::stdout().flush();
    }

    pub fn line(&mut self, text: &str) {
        self.end_line();
        println!("{text}");
    }

    fn end_line(&mut self) {
        if self.open_line.take().is_some() {
            println!();
        }
    }
}
