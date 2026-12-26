//! Plain text output, and questions that the user answers with a line of text.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

use crate::agent::Event;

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
