//! Plain text output, and questions that the user answers with a line of text.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::agent::{Event, clean};
use crate::config::Config;
use crate::race::Outcome;
use crate::workspace::{Project, Run};

#[derive(Default)]
pub struct Plain {
    /// A thread that waits for a line. Keeping it here means that no line gets lost.
    reader: Option<oneshot::Receiver<Option<String>>>,
    /// The agent that wrote the last text, if its line is not finished yet.
    open_line: Option<String>,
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
        for name in agents {
            let command = clean(&config.agent(name)?.command);
            self.line(&format!("  agent {name}: {command}"));
        }
        let project = &config.project;
        for (name, command) in [("setup", &project.setup), ("check", &project.check)] {
            let command = clean(command.as_deref().unwrap_or("not set"));
            self.line(&format!("  {name}: {command}"));
        }
        Ok(())
    }

    /// Shows the results of a race and lets the user pick one.
    pub async fn choose(
        &mut self,
        project: &Project,
        run: &Run,
        outcomes: &[Outcome],
    ) -> Result<(), String> {
        self.line(&format!("\n{}", table(outcomes)));
        for outcome in outcomes {
            if let Some(error) = &outcome.error {
                self.line(&format!("{} failed: {error}", outcome.name));
            }
        }
        if outcomes.iter().all(|outcome| outcome.error.is_some()) {
            return Err("no agent finished its work".into());
        }
        let numbers = || outcomes.iter().enumerate().map(|(i, o)| (i + 1, &o.name));
        let show: String = numbers()
            .map(|(number, name)| format!("[{number}] show {name} diff   "))
            .collect();
        let pick: String = numbers()
            .map(|(number, name)| format!("[{number}] {name}   "))
            .collect();
        // Finds the outcome for a typed number.
        let find = |typed: &str| outcomes.get(typed.parse::<usize>().ok()?.checked_sub(1)?);

        loop {
            let question = format!("\n{show}[a] apply one   [q] keep none");
            match self.ask(&question).await.as_deref() {
                // No input is possible any more, so nothing is applied.
                None | Some("q") => {
                    self.line("Nothing was applied.");
                    return Ok(());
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
                            self.line(&format!(
                                "The changes of {name} are in your project, not committed. \
                                 Read them with `git diff`."
                            ));
                            return Ok(());
                        }
                        Err(error) => self.line(&format!("Not applied: {error}")),
                    }
                }
                Some(typed) => match find(typed) {
                    Some(outcome) => self.details(outcome),
                    None => self.line("Type a number, a or q."),
                },
            }
        }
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
        let result = loop {
            tokio::select! {
                // First events, then the end of the work, so that no event is missed.
                biased;
                Some((name, event)) = events.recv() => {
                    tokio::select! {
                        () = self.event(&name, event) => {}
                        // The work can also end while a question is open, for example by Ctrl+C.
                        result = &mut work => break result,
                    }
                }
                result = &mut work => break result,
            }
        };
        while let Ok((name, event)) = events.try_recv() {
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
            Event::Question { text, mut answer } => {
                self.line(&format!("\n[{name}] asks for permission:\n{text}"));
                tokio::select! {
                    allowed = self.confirm("Allow this one time?") => {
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

/// The comparison: one column for each agent.
fn table(outcomes: &[Outcome]) -> String {
    let row = |title: &str, cell: &dyn Fn(&Outcome) -> String| {
        let cells: String = outcomes
            .iter()
            .map(|o| format!("{:<20}", cell(o)))
            .collect();
        format!("{title:<10}{cells}").trim_end().to_string() + "\n"
    };
    row("", &|o| o.name.clone())
        + &row("Tests", &Outcome::tests)
        + &row("Time", &|o| duration(o.time))
        + &row("Files", &|o| o.patch.files.len().to_string())
        + &row("Lines", &|o| {
            format!("+{} -{}", o.patch.added, o.patch.removed)
        })
}

fn duration(time: Duration) -> String {
    let seconds = time.as_secs();
    format!("{}m {:02}s", seconds / 60, seconds % 60)
}
