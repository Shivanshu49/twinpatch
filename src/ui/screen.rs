//! The terminal screen for a race: two agents side by side.
//!
//! `Window` is the real terminal. `App` has the state of the race. It changes with events (`event`) and keys (`key`), and `draw` shows it.
//! `App` never touches the real terminal, so the tests can use it without one.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{self, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use tokio::sync::{mpsc, oneshot};

use super::duration;
use crate::agent::{Event, Stop, stopped};
use crate::cross::Cross;
use crate::decide::{self, TITLE as DECISION};
use crate::demo;
use crate::race::{Outcome, Racer};
use crate::workspace::Project;

/// The page behind "?". The last line of the screen has only the keys that are useful now.
const KEYS: &str = "
  Tab            go to the other agent
  y / n          answer a question: allow one time, or reject
  arrows         scroll, also PageUp and PageDown
  x              stop this agent

  After both agents are finished:
  c              compare: what is different
  d              diff: the changed lines of this agent
  t              cross-tests: the tests of each agent on the other code
  a              apply the result of this agent, without a commit

  Esc            close a page
  q, then q      quit. Results that you did not apply are deleted
";
const KEYS_TITLE: &str = "All keys";
const KEYS_FOOTER: &str = "Esc close   q quit";

/// The title of the page with the cross-tests.
const CROSS: &str = "Cross-tests";

/// The part of the text of an agent that is kept for the screen.
const LOG_SIZE: usize = 20_000;

/// How the user left the race.
#[derive(Default)]
pub struct End {
    /// The agent whose result was applied.
    pub applied: Option<String>,
    /// Why the last try to apply a result failed.
    pub error: Option<String>,
    /// True after Ctrl+C or a signal. Then twinpatch shows nothing more.
    pub at_once: bool,
}

/// What the program must do after a key.
#[derive(Debug, PartialEq)]
enum Action {
    Nothing,
    Stop(usize),
    Apply(usize),
    Quit,
}

struct Question {
    text: String,
    answer: oneshot::Sender<bool>,
    scroll: usize,
    /// The user can say yes only after the end of the question was visible.
    seen: bool,
}

struct Panel {
    name: String,
    stage: String,
    log: String,
    /// How many lines the user scrolled up from the end.
    scroll: usize,
    question: Option<Question>,
    outcome: Option<Outcome>,
    started: Instant,
}

/// A text that covers both panels: a diff or an error.
struct Page {
    title: String,
    lines: Vec<String>,
    scroll: usize,
}

struct App {
    title: String,
    panels: Vec<Panel>,
    focus: usize,
    page: Option<Page>,
    /// The table of the cross-tests. Empty if there is none.
    cross: String,
    /// The text of the decision screen. Empty until both agents are finished.
    decision: String,
    message: String,
    /// True while the page with all keys is open. It covers everything else.
    help: bool,
    /// True after the first "q".
    quitting: bool,
    /// True after Ctrl+C.
    at_once: bool,
}

type Keys = mpsc::Receiver<std::io::Result<event::Event>>;

/// The real terminal, from the first page to the last one. The end of a `Window` always gives the
/// terminal back.
pub struct Window {
    terminal: ratatui::DefaultTerminal,
    keys: Keys,
}

impl Drop for Window {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

impl Window {
    pub fn open() -> Result<Self, String> {
        // This also makes sure that a crash ("panic") gives the terminal back first.
        let terminal = ratatui::try_init().map_err(failed)?;
        let keys = read_keys();
        Ok(Self { terminal, keys })
    }

    /// The first page of the demo. It returns false if the user does not want to start.
    pub async fn start_demo(&mut self, stop: &Stop) -> Result<bool, String> {
        let [enter, esc, help, quit] = [
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Char('?'),
            KeyCode::Char('q'),
        ];
        let footer = "Enter start the demo   ? all keys   q quit";
        loop {
            let intro = Page::new("Demo: two fake agents, no credits", demo::INTRO);
            let wanted = [enter, help, quit];
            let key = self.page("DEMO", intro, footer, &wanted, stop).await?;
            if key != Some(help) {
                return Ok(key == Some(enter));
            }
            let keys = Page::new(KEYS_TITLE, KEYS);
            let wanted = [esc, help, quit];
            let key = self.page("DEMO", keys, KEYS_FOOTER, &wanted, stop).await?;
            if key.is_none_or(|key| key == quit) {
                return Ok(false);
            }
        }
    }

    /// The last page: what changed, and what to do next.
    pub async fn end(&mut self, title: &str, text: &str, stop: &Stop) -> Result<(), String> {
        let page = Page::new("The end", text);
        let wanted = [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')];
        let key = self.page(title, page, "Enter close", &wanted, stop);
        key.await.map(drop)
    }

    /// Shows a page until the user presses one of the keys in `wanted`.
    /// `None` means that twinpatch must stop, because of Ctrl+C or a signal.
    async fn page(
        &mut self,
        title: &str,
        mut page: Page,
        footer: &str,
        wanted: &[KeyCode],
        stop: &Stop,
    ) -> Result<Option<KeyCode>, String> {
        loop {
            let draw = |frame: &mut Frame| draw_page(frame, title, &page, footer);
            self.terminal.draw(draw).map_err(failed)?;
            tokio::select! {
                Some(input) = self.keys.recv() => match input.map_err(failed)? {
                    event::Event::Key(key) if key.kind != KeyEventKind::Press => {}
                    event::Event::Key(key) if is_ctrl_c(key) => return Ok(None),
                    event::Event::Key(key) if wanted.contains(&key.code) => {
                        return Ok(Some(key.code));
                    }
                    event::Event::Key(key) => page.scroll(scroll_lines(key.code)),
                    // For example a new size of the terminal.
                    _ => {}
                },
                () = stopped(stop.clone()) => return Ok(None),
            }
        }
    }

    /// Shows the race until the user applies a result or quits.
    /// Results that are finished move into `outcomes`. Agents that still work stay in `racers`.
    #[allow(clippy::too_many_arguments)] // Each one is a different part of the race.
    pub async fn race(
        &mut self,
        project: &Project,
        cross: &mut Cross<'_>,
        title: &str,
        racers: &mut Vec<Racer>,
        events: mpsc::Receiver<(String, Event)>,
        stop: Stop,
        outcomes: &mut Vec<Outcome>,
    ) -> Result<End, String> {
        let names: Vec<&str> = racers.iter().map(|racer| racer.name.as_str()).collect();
        let mut app = App::new(title, &names);
        let end = app.run(self, project, cross, racers, events, stop).await;
        outcomes.extend(app.panels.into_iter().filter_map(|panel| panel.outcome));
        end.map_err(failed)
    }
}

fn failed(error: std::io::Error) -> String {
    format!("the terminal screen failed: {error}")
}

/// In the full screen, the terminal sends Ctrl+C as a key, not as a signal.
fn is_ctrl_c(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// How many lines a key moves the text. Most keys do not move it.
fn scroll_lines(key: KeyCode) -> isize {
    match key {
        KeyCode::Up => -1,
        KeyCode::Down => 1,
        KeyCode::PageUp => -10,
        KeyCode::PageDown => 10,
        _ => 0,
    }
}

/// The first line of every screen.
fn title_line(title: &str) -> Line<'_> {
    Line::from(vec![Span::from("twinpatch  ").bold(), Span::from(title)])
}

/// A screen with one page and nothing else.
fn draw_page(frame: &mut Frame, title: &str, page: &Page, footer: &str) {
    let [top, main, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(title_line(title), top);
    page.draw(frame, main, String::new());
    frame.render_widget(Line::from(footer).dim(), bottom);
}

/// Reads keys in its own thread, because reading blocks. The thread ends with the receiver.
fn read_keys() -> Keys {
    let (sender, keys) = mpsc::channel(20);
    std::thread::spawn(move || {
        while !sender.is_closed() {
            let input = match event::poll(Duration::from_millis(100)) {
                Ok(false) => continue,
                Ok(true) => event::read(),
                Err(error) => Err(error),
            };
            let failed = input.is_err();
            if sender.blocking_send(input).is_err() || failed {
                return;
            }
        }
    });
    keys
}

impl App {
    fn new(title: &str, names: &[&str]) -> Self {
        let panel = |name: &&str| Panel {
            name: (*name).to_string(),
            stage: "starting".into(),
            log: String::new(),
            scroll: 0,
            question: None,
            outcome: None,
            started: Instant::now(),
        };
        Self {
            title: title.into(),
            panels: names.iter().map(panel).collect(),
            focus: 0,
            page: None,
            cross: String::new(),
            decision: String::new(),
            message: String::new(),
            help: false,
            quitting: false,
            at_once: false,
        }
    }

    async fn run(
        &mut self,
        window: &mut Window,
        project: &Project,
        cross: &mut Cross<'_>,
        racers: &mut Vec<Racer>,
        mut events: mpsc::Receiver<(String, Event)>,
        stop: Stop,
    ) -> std::io::Result<End> {
        let mut last_error = None;
        loop {
            window.terminal.draw(|frame| self.draw(frame))?;
            let mut action = Action::Nothing;
            tokio::select! {
                Some((name, event)) = events.recv() => {
                    self.event(&name, event);
                    // Take what else is there, so that a fast agent does not cause many redraws.
                    for _ in 0..100 {
                        let Ok((name, event)) = events.try_recv() else { break };
                        self.event(&name, event);
                    }
                }
                Some(input) = window.keys.recv() => {
                    if let event::Event::Key(key) = input? && key.kind == KeyEventKind::Press {
                        action = self.key(key);
                    }
                }
                () = stopped(stop.clone()) => {
                    self.at_once = true;
                    action = Action::Quit;
                }
                // Draw again now and then, for the clock.
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
            while let Some(index) = racers.iter().position(Racer::is_finished) {
                let outcome = racers.remove(index).finish().await;
                if let Some(outcome) = cross.take(outcome) {
                    self.finished(outcome);
                }
                if racers.is_empty() {
                    let panels = self.panels.iter();
                    let outcomes: Vec<&Outcome> =
                        panels.filter_map(|panel| panel.outcome.as_ref()).collect();
                    // Nobody reads these events. The table shows what is not finished.
                    let (unused, _) = mpsc::channel(1);
                    racers.extend(cross.next(&outcomes, &unused));
                    let decision = decide::summary(cross.run, &outcomes, Some(cross));
                    self.crossed(&cross.table(), cross.is_finished());
                    self.decided(&decision);
                }
            }
            match action {
                Action::Nothing => {}
                Action::Quit => {
                    return Ok(End {
                        applied: None,
                        error: last_error,
                        at_once: self.at_once,
                    });
                }
                Action::Stop(index) => {
                    let name = &self.panels[index].name;
                    for racer in racers.iter().filter(|racer| racer.name == *name) {
                        racer.stop();
                    }
                }
                Action::Apply(index) => {
                    let panel = &self.panels[index];
                    if let Some(outcome) = &panel.outcome {
                        match project.apply(cross.run, &panel.name, &outcome.patch) {
                            Ok(()) => {
                                return Ok(End {
                                    applied: Some(panel.name.clone()),
                                    ..End::default()
                                });
                            }
                            Err(error) => {
                                self.page = Some(Page::new("Not applied", &error));
                                last_error = Some(error);
                            }
                        }
                    }
                }
            }
        }
    }

    fn event(&mut self, name: &str, event: Event) {
        let Some(panel) = self.panels.iter_mut().find(|panel| panel.name == name) else {
            return;
        };
        match event {
            Event::Stage(stage) => panel.stage = stage,
            Event::Text(text) => panel.write(&text),
            Event::Tool(title) => panel.write_line(&format!("> {title}")),
            Event::Warning(text) => panel.write_line(&format!("warning: {text}")),
            Event::Question { text, answer, .. } => {
                panel.question = Some(Question {
                    text,
                    answer,
                    scroll: 0,
                    seen: false,
                });
            }
        }
    }

    fn finished(&mut self, outcome: Outcome) {
        if let Some(panel) = self.panels.iter_mut().find(|p| p.name == outcome.name) {
            panel.question = None;
            panel.outcome = Some(outcome);
        }
        if self.panels.iter().all(|panel| panel.outcome.is_some()) {
            self.offer("Both agents are finished.");
        }
    }

    /// Says what the user can do after the agents are finished. `news` is what just ended.
    fn offer(&mut self, news: &str) {
        self.message = if self.panels.iter().any(Panel::has_changes) {
            format!("{news} Look at the diffs (d), then apply one (a).")
        } else {
            "Nothing to apply. Press q to quit.".into()
        };
    }

    /// Remembers the new text of the decision screen.
    fn decided(&mut self, text: &str) {
        // The first time, it opens by itself. But it never covers a page that the user opened.
        let is_first = self.decision.is_empty() && self.page.is_none();
        self.decision = text.into();
        if is_first || self.shows(DECISION) {
            self.page = Some(Page::new(DECISION, text));
        }
    }

    /// Remembers the new table of the cross-tests.
    fn crossed(&mut self, table: &str, finished: bool) {
        self.cross = table.into();
        // An open table shows the new results at once.
        if self.shows(CROSS) {
            self.page = Some(Page::new(CROSS, table));
        }
        if finished {
            self.offer("The cross-tests are finished (t).");
        }
    }

    /// True if the page with this title is open.
    fn shows(&self, title: &str) -> bool {
        self.page.as_ref().is_some_and(|page| page.title == title)
    }

    /// True if a page is open that is about both agents.
    fn shows_both(&self) -> bool {
        self.shows(DECISION) || self.shows(CROSS)
    }

    fn key(&mut self, key: KeyEvent) -> Action {
        if is_ctrl_c(key) {
            self.at_once = true;
            return Action::Quit;
        }
        let second_q = std::mem::take(&mut self.quitting);
        self.message.clear();
        // This page covers a question or a result. So no other key may answer or apply it.
        if self.help && key.code != KeyCode::Char('q') {
            self.help = !matches!(key.code, KeyCode::Esc | KeyCode::Char('?'));
            return Action::Nothing;
        }
        let focus = self.focus;
        let everyone_finished = self.panels.iter().all(|panel| panel.outcome.is_some());
        let (decision_open, cross_open) = (self.shows(DECISION), self.shows(CROSS));
        let shows_both = decision_open || cross_open;
        let panel = &mut self.panels[focus];
        match key.code {
            KeyCode::Tab => {
                self.focus = (focus + 1) % self.panels.len();
                // If a diff is open, show the diff of the other agent.
                if !shows_both && self.page.take().is_some() {
                    self.open_diff();
                }
            }
            KeyCode::Char('y') => match &panel.question {
                Some(question) if !question.seen => {
                    self.message = "Read the question to its end first (arrow down).".into();
                }
                Some(_) => panel.answer(true),
                None => {}
            },
            KeyCode::Char('n') => panel.answer(false),
            KeyCode::Char('d') => {
                if self.page.take().is_none() || shows_both {
                    self.open_diff();
                }
            }
            KeyCode::Char('c') if self.decision.is_empty() => {
                self.message = "The agents are not finished yet.".into();
            }
            KeyCode::Char('c') if decision_open => self.page = None,
            KeyCode::Char('c') => self.page = Some(Page::new(DECISION, &self.decision)),
            KeyCode::Char('t') if self.cross.is_empty() => {
                self.message = "There are no cross-tests to show.".into();
            }
            KeyCode::Char('t') if cross_open => self.page = None,
            KeyCode::Char('t') => self.page = Some(Page::new(CROSS, &self.cross)),
            KeyCode::Char('?') => self.help = true,
            KeyCode::Esc => self.page = None,
            KeyCode::Char('x') if panel.outcome.is_none() => {
                panel.stage = "stopping".into();
                return Action::Stop(focus);
            }
            KeyCode::Char('a') => match &panel.outcome {
                _ if !everyone_finished => {
                    self.message = "An agent still works. Wait for it, or stop it with x.".into();
                }
                Some(outcome) if !outcome.patch.files.is_empty() => return Action::Apply(focus),
                _ => self.message = format!("{} has no changes.", panel.name),
            },
            KeyCode::Char('q') if second_q => return Action::Quit,
            KeyCode::Char('q') => {
                self.quitting = true;
                self.message =
                    "Press q again to quit. Results that are not applied are deleted.".into();
            }
            other => self.scroll(scroll_lines(other)),
        }
        Action::Nothing
    }

    /// Moves the text that is in front: first an open page, then a question, then the log.
    fn scroll(&mut self, lines: isize) {
        let panel = &mut self.panels[self.focus];
        if let Some(page) = &mut self.page {
            page.scroll(lines);
        } else if let Some(question) = &mut panel.question {
            question.scroll = question.scroll.saturating_add_signed(lines);
        } else {
            panel.scroll = panel.scroll.saturating_add_signed(-lines);
        }
    }

    fn open_diff(&mut self) {
        let panel = &self.panels[self.focus];
        let Some(outcome) = &panel.outcome else {
            self.message = format!("{} is not finished yet.", panel.name);
            return;
        };
        let mut text = outcome.patch.text.clone();
        if text.is_empty() {
            text = "No changes.".into();
        }
        if let Some(error) = &outcome.error {
            text = format!("Failed: {error}");
        }
        if let Some(check) = outcome.check.as_ref().filter(|check| !check.passed) {
            text += &format!(
                "\n\nOutput of the check, {}:\n{}",
                check.result, check.output
            );
        }
        self.page = Some(Page::new(&format!("{} diff", panel.name), &text));
    }

    fn draw(&mut self, frame: &mut Frame) {
        if self.help {
            let keys = Page::new(KEYS_TITLE, KEYS);
            let footer = match self.message.as_str() {
                "" => KEYS_FOOTER,
                message => message,
            };
            return draw_page(frame, &self.title, &keys, footer);
        }
        let question = self.panels[self.focus].question.is_some() && self.page.is_none();
        let [title, main, question_area, message, bottom] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(if question { 9 } else { 0 }),
            Constraint::Length(u16::from(!self.message.is_empty())),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        frame.render_widget(title_line(&self.title), title);
        match &self.page {
            Some(page) => {
                // Such a page covers both agents, so it must say which one "a" applies.
                let panel = &self.panels[self.focus];
                let hint = match (self.shows_both(), panel.has_changes()) {
                    (true, true) => format!(" a: apply {}  Tab: other  Esc: close ", panel.name),
                    (true, false) => " Tab: other  Esc: close ".into(),
                    (false, _) => " d or Esc: close ".into(),
                };
                page.draw(frame, main, hint);
            }
            None => {
                let areas =
                    Layout::horizontal(vec![Constraint::Fill(1); self.panels.len()]).split(main);
                for (index, panel) in self.panels.iter_mut().enumerate() {
                    panel.draw(frame, areas[index], index == self.focus);
                }
            }
        }
        let panel = &mut self.panels[self.focus];
        if let (true, Some(open)) = (question, &mut panel.question) {
            open.draw(frame, question_area, &panel.name);
        }
        frame.render_widget(Line::from(self.message.as_str()).yellow(), message);
        frame.render_widget(Line::from(self.footer()).dim(), bottom);
    }

    /// The keys that are useful now, at most five.
    fn footer(&self) -> String {
        let panel = &self.panels[self.focus];
        let mut keys = Vec::new();
        if panel.question.is_some() && self.page.is_none() {
            keys.extend(["y allow".to_string(), "n reject".into()]);
        }
        keys.push("Tab other agent".into());
        if panel.outcome.is_some() {
            keys.push("d diff".into());
        } else if panel.question.is_none() {
            keys.push("x stop this agent".into());
        }
        let everyone_finished = self.panels.iter().all(|panel| panel.outcome.is_some());
        if everyone_finished && panel.has_changes() {
            keys.push(format!("a apply {}", panel.name));
        }
        keys.extend(["? all keys".into(), "q quit".into()]);
        keys.join("   ")
    }
}

impl Panel {
    /// True if the agent is finished and the user can apply its result.
    fn has_changes(&self) -> bool {
        let outcome = self.outcome.as_ref();
        outcome.is_some_and(|outcome| !outcome.patch.files.is_empty())
    }

    fn write(&mut self, text: &str) {
        self.log += text;
        if self.log.len() > LOG_SIZE {
            // Cut at the end of a line if possible, and never in the middle of a character.
            let from = self.log.len() - LOG_SIZE;
            let cut = self
                .log
                .char_indices()
                .map(|(index, _)| index)
                .find(|i| *i >= from);
            self.log.drain(..cut.unwrap_or(0));
        }
    }

    fn write_line(&mut self, text: &str) {
        if !self.log.is_empty() && !self.log.ends_with('\n') {
            self.write("\n");
        }
        self.write(&format!("{text}\n"));
    }

    fn answer(&mut self, allowed: bool) {
        if let Some(question) = self.question.take() {
            // An error means that the agent stopped in the meantime.
            let _ = question.answer.send(allowed);
            let word = if allowed { "allowed" } else { "rejected" };
            self.write_line(&format!(
                "({word}: {})",
                question.text.lines().next().unwrap_or("")
            ));
        }
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect, focused: bool) {
        let state = match (&self.outcome, &self.question) {
            (Some(outcome), _) if outcome.error.is_some() => "failed".into(),
            (Some(_), _) => "finished".into(),
            (None, Some(_)) => "ASKS YOU".into(),
            (None, None) => format!("{} {}", self.stage, duration(self.started.elapsed())),
        };
        // The active agent also has a sign, because not everybody sees the color.
        let sign = if focused { '>' } else { ' ' };
        let mut block = Block::bordered().title(format!(" {sign} {}: {state} ", self.name));
        if focused {
            block = block.border_style(Style::new().fg(Color::Yellow).bold());
        }
        let inside = block.inner(area);
        frame.render_widget(block, area);

        let mut lines: Vec<Line> = Vec::new();
        if let Some(outcome) = &self.outcome {
            for (title, value) in outcome.rows() {
                lines.push(Line::from(format!("{title:<7}{value}")).bold());
            }
            if let Some(error) = &outcome.error {
                let error = wrap(error, inside.width.into()).into_iter().take(6);
                lines.extend(error.map(|line| Line::from(line).red()));
            }
            lines.push(Line::from("─".repeat(inside.width.into())).dim());
        }
        // The end of the log is the newest part, so show that.
        let height = usize::from(inside.height).saturating_sub(lines.len());
        let log = wrap(self.log.trim_end(), inside.width.into());
        let hidden = log.len().saturating_sub(height);
        self.scroll = self.scroll.min(hidden);
        let start = hidden - self.scroll;
        lines.extend(log.into_iter().skip(start).take(height).map(Line::from));
        frame.render_widget(Paragraph::new(lines), inside);
    }
}

impl Question {
    fn draw(&mut self, frame: &mut Frame, area: Rect, name: &str) {
        let block = Block::bordered()
            .title(format!(" {name} asks for permission "))
            .border_style(Style::new().fg(Color::Red).bold());
        let inside = block.inner(area);
        let lines = wrap(&self.text, inside.width.into());
        let height = usize::from(inside.height);
        let hidden = lines.len().saturating_sub(height);
        self.scroll = self.scroll.min(hidden);
        self.seen |= self.scroll == hidden && height > 0;
        let hint = if self.scroll < hidden {
            " more below: arrow down "
        } else {
            " y: allow this one time   n: reject "
        };
        frame.render_widget(block.title_bottom(hint), area);
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(self.scroll)
            .map(Line::from)
            .collect();
        frame.render_widget(Paragraph::new(visible), inside);
    }
}

impl Page {
    fn new(title: &str, text: &str) -> Self {
        Self {
            title: title.into(),
            lines: text.lines().map(String::from).collect(),
            scroll: 0,
        }
    }

    fn scroll(&mut self, lines: isize) {
        let last = self.lines.len().saturating_sub(1);
        self.scroll = self.scroll.saturating_add_signed(lines).min(last);
    }

    fn draw(&self, frame: &mut Frame, area: Rect, hint: String) {
        let mut block = Block::bordered()
            .title(format!(" {} ", self.title))
            .title_bottom(Line::from(hint).right_aligned());
        let inside = block.inner(area);
        if self.scroll > 0 || self.lines.len() > inside.height.into() {
            let position = format!(" line {} of {} ", self.scroll + 1, self.lines.len());
            block = block.title_bottom(position);
        }
        frame.render_widget(block, area);
        // Only the visible lines are prepared, because a diff can be very long.
        let mut lines = Vec::new();
        for line in self.lines.iter().skip(self.scroll) {
            if lines.len() >= inside.height.into() {
                break;
            }
            let color = match line.as_bytes().first() {
                Some(b'+') => Color::Green,
                Some(b'-') => Color::Red,
                Some(b'@') => Color::Cyan,
                _ => Color::Reset,
            };
            lines.extend(
                wrap(line, inside.width.into())
                    .into_iter()
                    .map(|part| Line::from(part).fg(color)),
            );
        }
        frame.render_widget(Paragraph::new(lines), inside);
    }
}

/// Breaks text into lines that fit. Nothing is cut off, so the user can see everything.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for line in text.replace('\t', "    ").lines() {
        let (mut part, mut used) = (String::new(), 0);
        for character in line.chars() {
            // Some characters are two columns wide, for example Chinese ones.
            let size = if character.is_ascii() {
                1
            } else {
                Span::from(character.to_string()).width()
            };
            // A space can stay over the end, because nobody sees it there.
            if used + size > width && character != ' ' {
                // Break between two words. If the last space is far away, break in the word.
                let space = part.rfind(' ').filter(|space| space * 2 >= width);
                let rest = space.map(|space| part.split_off(space + 1));
                lines.push(std::mem::replace(&mut part, rest.unwrap_or_default()));
                used = Span::from(part.as_str()).width();
            }
            part.push(character);
            used += size;
        }
        lines.push(part);
    }
    if lines.is_empty() {
        lines.push(String::new()); // An empty line stays an empty line.
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Check;
    use crate::workspace::Patch;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn app() -> App {
        App::new("add pagination", &["claude", "codex"])
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal.backend().to_string()
    }

    fn press(app: &mut App, code: KeyCode) -> Action {
        app.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ask(app: &mut App, name: &str, text: &str) -> oneshot::Receiver<bool> {
        let (answer, reply) = oneshot::channel();
        let question = Event::Question {
            intro: "asks for permission",
            text: text.into(),
            prompt: "Allow this one time?",
            answer,
        };
        app.event(name, question);
        reply
    }

    fn outcome(name: &str, passed: bool) -> Outcome {
        Outcome {
            patch: Patch {
                text: format!("diff --git a/x b/x\n@@ -1 +1 @@\n-old\n+new from {name}\n"),
                files: vec!["x".into()],
                added: 84,
                removed: 12,
                ..Patch::default()
            },
            check: Some(Check {
                passed,
                result: if passed { "pass" } else { "fail (2)" }.into(),
                output: "2 tests failed".into(),
                text: String::new(),
                first_failure: None,
            }),
            time: Duration::from_secs(250),
            ..Outcome::new(name.into())
        }
    }

    #[test]
    fn shows_both_agents_at_80x24() {
        let mut app = app();
        app.event("claude", Event::Stage("working".into()));
        app.event("claude", Event::Text("I look at the".into()));
        app.event("claude", Event::Text(" orders module.".into()));
        app.event("codex", Event::Tool("Edit orders.ts".into()));
        let text = screen(&mut app, 80, 24);
        for part in [
            "add pagination",
            "claude: working",
            "codex: starting",
            "I look at the orders module.",
            "> Edit orders.ts",
            "q quit",
        ] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
    }

    #[test]
    fn results_and_diff_at_80x24() {
        let mut app = app();
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));
        let text = screen(&mut app, 80, 24);
        for part in [
            "pass",
            "fail (2)",
            "4m 10s",
            "+84 -12",
            "Both agents are finished",
        ] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        press(&mut app, KeyCode::Char('d'));
        assert!(screen(&mut app, 80, 24).contains("+new from claude"));
        // Tab changes to the diff of the other agent. A failed check shows its output.
        press(&mut app, KeyCode::Tab);
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("+new from codex") && text.contains("2 tests failed"));
        press(&mut app, KeyCode::Char('d'));
        assert!(!screen(&mut app, 80, 24).contains("+new from"));
    }

    #[test]
    fn the_decision_opens_first_at_80x24() {
        let mut app = app();
        press(&mut app, KeyCode::Char('c'));
        assert!(app.message.contains("not finished"), "{}", app.message);
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));

        // It opens by itself, and it shows no diff.
        app.decided("Tests   claude pass, codex fail (2)\nRisk    CI: a.yml");
        let text = screen(&mut app, 80, 24);
        for part in ["What is different", "codex fail (2)", "CI: a.yml"] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        assert!(!text.contains("+new from"));
        // This page covers both agents, so it must say which one "a" applies.
        assert!(text.contains("a: apply claude"), "{text}");
        press(&mut app, KeyCode::Tab);
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("What is different") && text.contains("a: apply codex"));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Apply(1));

        // New results change the open page, but they never open it again.
        app.decided("Tests   new");
        assert!(screen(&mut app, 80, 24).contains("Tests   new"));
        press(&mut app, KeyCode::Char('d'));
        assert!(screen(&mut app, 80, 24).contains("+new from codex"));
        app.decided("Tests   newer");
        assert!(screen(&mut app, 80, 24).contains("+new from codex"));
        press(&mut app, KeyCode::Char('c'));
        assert!(screen(&mut app, 80, 24).contains("Tests   newer"));
        press(&mut app, KeyCode::Char('c'));
        assert!(!screen(&mut app, 80, 24).contains("Tests   newer"));
    }

    #[test]
    fn the_decision_does_not_close_an_open_diff() {
        let mut app = app();
        app.finished(outcome("claude", true));
        press(&mut app, KeyCode::Char('d'));
        app.finished(outcome("codex", true));
        app.decided("Tests   pass");
        assert!(screen(&mut app, 80, 24).contains("+new from claude"));
    }

    #[test]
    fn t_shows_the_cross_tests_at_80x24() {
        let mut app = app();
        press(&mut app, KeyCode::Char('t'));
        assert!(app.message.contains("no cross-tests"), "{}", app.message);
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", true));

        // The user can already apply a result while the cross-tests run.
        app.crossed("claude tests on codex   not finished", false);
        press(&mut app, KeyCode::Char('t'));
        assert!(screen(&mut app, 80, 24).contains("claude tests on codex   not finished"));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Apply(0));

        // An open table shows new results at once. An open diff stays.
        app.crossed("claude tests on codex   fail (1)", true);
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("fail (1)") && !text.contains("not finished"));
        assert!(text.contains("cross-tests are finished"), "{text}");
        press(&mut app, KeyCode::Char('t'));
        assert!(!screen(&mut app, 80, 24).contains("tests on"));
        press(&mut app, KeyCode::Char('d'));
        app.crossed("claude tests on codex   pass", true);
        assert!(screen(&mut app, 80, 24).contains("+new from claude"));
        press(&mut app, KeyCode::Char('t'));
        assert!(screen(&mut app, 80, 24).contains("claude tests on codex   pass"));
        press(&mut app, KeyCode::Esc);
        assert!(!screen(&mut app, 80, 24).contains("tests on"));
    }

    #[test]
    fn only_the_focused_question_gets_the_answer() {
        let mut app = app();
        let mut claude = ask(&mut app, "claude", "Run npm install");
        let mut codex = ask(&mut app, "codex", "Delete a file");
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("Run npm install") && !text.contains("Delete a file"));
        assert!(text.contains("codex: ASKS YOU"), "{text}");
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(claude.try_recv(), Ok(true));
        assert!(codex.try_recv().is_err());
        press(&mut app, KeyCode::Tab);
        screen(&mut app, 80, 24);
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(codex.try_recv(), Ok(false));
    }

    #[test]
    fn no_yes_before_the_whole_question_was_visible() {
        let mut app = app();
        // The key comes before the question is on the screen.
        let mut reply = ask(&mut app, "claude", "short");
        press(&mut app, KeyCode::Char('y'));
        assert!(reply.try_recv().is_err());

        let long = format!("{}\nrm -rf everything", "harmless\n".repeat(30));
        let mut reply = ask(&mut app, "claude", &long);
        assert!(screen(&mut app, 80, 24).contains("more below"));
        press(&mut app, KeyCode::Char('y'));
        assert!(reply.try_recv().is_err());
        for _ in 0..4 {
            press(&mut app, KeyCode::PageDown);
        }
        assert!(screen(&mut app, 80, 24).contains("rm -rf everything"));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(reply.try_recv(), Ok(true));
    }

    #[test]
    fn long_lines_in_a_question_are_not_cut() {
        let mut app = app();
        let _reply = ask(
            &mut app,
            "claude",
            &format!("echo {} ; evil", "x".repeat(200)),
        );
        assert!(screen(&mut app, 80, 24).contains("; evil"));
    }

    #[test]
    fn apply_needs_finished_agents_and_changes() {
        let mut app = app();
        app.finished(outcome("claude", true));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Nothing);
        assert!(app.message.contains("still works"));
        app.finished(Outcome::new("codex".into()));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Apply(0));
        press(&mut app, KeyCode::Tab);
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Nothing);
        assert!(app.message.contains("no changes"));
    }

    #[test]
    fn says_if_there_is_nothing_to_apply_at_80x24() {
        let mut app = app();
        app.finished(Outcome::new("claude".into()));
        app.finished(Outcome::new("codex".into()));
        app.decided("Tests   claude no result, codex no result");
        for cross_tests_finished in [false, true] {
            app.crossed("not comparable", cross_tests_finished);
            let text = screen(&mut app, 80, 24);
            assert!(
                text.contains("Nothing to apply. Press q to quit."),
                "{text}"
            );
            assert!(!text.contains("apply one"), "{text}");
            assert!(!text.contains("a: apply"), "{text}");
        }

        // With one result, the page offers "a" only for the agent that has it.
        app.finished(outcome("codex", true));
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("apply one (a)"), "{text}");
        assert!(!text.contains("a: apply"), "{text}");
        press(&mut app, KeyCode::Tab);
        assert!(screen(&mut app, 80, 24).contains("a: apply codex"));
    }

    #[test]
    fn the_last_line_has_only_the_useful_keys() {
        let mut app = app();
        let last_line = |app: &mut App| {
            let text = screen(app, 80, 24);
            let line = text.lines().last().unwrap().trim_matches('"').trim_end();
            assert!(line.split("   ").count() <= 5, "{line}");
            line.to_string()
        };
        let working = "Tab other agent   x stop this agent   ? all keys   q quit";
        assert_eq!(last_line(&mut app), working);
        let _reply = ask(&mut app, "claude", "Run it");
        let question = "y allow   n reject   Tab other agent   ? all keys   q quit";
        assert_eq!(last_line(&mut app), question);
        app.finished(outcome("claude", true));
        app.finished(Outcome::new("codex".into()));
        // The message has its own line, so the keys are always visible.
        let finished = "Tab other agent   d diff   a apply claude   ? all keys   q quit";
        assert_eq!(last_line(&mut app), finished);
        assert!(screen(&mut app, 80, 24).contains("Both agents are finished"));
        press(&mut app, KeyCode::Tab);
        let no_changes = "Tab other agent   d diff   ? all keys   q quit";
        assert_eq!(last_line(&mut app), no_changes);
    }

    #[test]
    fn the_help_page_covers_everything_and_blocks_other_keys() {
        let mut app = app();
        let mut reply = ask(&mut app, "claude", "Run npm install");
        screen(&mut app, 80, 24);
        press(&mut app, KeyCode::Char('?'));
        let text = screen(&mut app, 80, 24);
        for part in ["All keys", "cross-tests", "q, then q", "Esc close"] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        // The user does not see the question now, so "y" must not answer it.
        assert!(!text.contains("Run npm install"));
        press(&mut app, KeyCode::Char('y'));
        assert!(reply.try_recv().is_err());
        press(&mut app, KeyCode::Esc);
        assert!(screen(&mut app, 80, 24).contains("Run npm install"));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(reply.try_recv(), Ok(true));

        // The page that was open before is still there. Nothing is applied from behind the help.
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", true));
        app.decided("Tests   pass");
        press(&mut app, KeyCode::Char('?'));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Nothing);
        press(&mut app, KeyCode::Char('?'));
        assert!(screen(&mut app, 80, 24).contains("What is different"));

        press(&mut app, KeyCode::Char('?'));
        press(&mut app, KeyCode::Char('q'));
        assert!(screen(&mut app, 80, 24).contains("Press q again to quit"));
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Quit);
    }

    #[test]
    fn a_sign_shows_the_active_agent() {
        let mut app = app();
        assert!(screen(&mut app, 80, 24).contains("> claude: starting"));
        press(&mut app, KeyCode::Tab);
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("> codex: starting") && !text.contains("> claude"));
    }

    #[test]
    fn the_first_and_the_last_page_fit_into_80x24() {
        let patch = |files: u32| Patch {
            files: (1..=files).map(|n| format!("src/file{n}.rs")).collect(),
            ..Patch::default()
        };
        // A result of the demo has at most three files.
        let (many, three) = (patch(20), patch(3));
        let (many, three) = (Some(("claude", &many)), Some(("fake-a", &three)));
        for (text, last) in [
            (demo::INTRO.to_string(), "your statistics do not change"),
            (KEYS.into(), "q, then q"),
            (crate::ui::the_end(many, false), "git commit -a"),
            (
                crate::ui::the_end(three, true),
                "uses credits of both agents",
            ),
            (
                crate::ui::the_end(None, true),
                "uses credits of both agents",
            ),
        ] {
            let page = Page::new("page", &text);
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            let draw = |frame: &mut Frame| draw_page(frame, "DEMO", &page, "Enter close");
            terminal.draw(draw).unwrap();
            let shown = terminal.backend().to_string();
            // "line 1 of 30" is only there if the text does not fit.
            assert!(
                shown.contains(last) && !shown.contains("line 1 of"),
                "{shown}"
            );
            assert!(page.lines.iter().all(|line| line.len() <= 78), "{shown}");
        }
    }

    #[test]
    fn stop_and_quit() {
        let mut app = app();
        press(&mut app, KeyCode::Tab);
        assert_eq!(press(&mut app, KeyCode::Char('x')), Action::Stop(1));
        // One "q" can be a mistake, so it needs two, directly after each other.
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Nothing);
        assert_eq!(press(&mut app, KeyCode::Tab), Action::Nothing);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Nothing);
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Quit);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(app.key(ctrl_c), Action::Quit);
    }

    #[test]
    fn a_question_disappears_when_its_agent_stops() {
        let mut app = app();
        let mut reply = ask(&mut app, "claude", "Run it");
        app.finished(Outcome::new("claude".into()));
        assert!(reply.try_recv().is_err());
        assert!(!screen(&mut app, 80, 24).contains("Run it"));
    }

    #[test]
    fn survives_every_size_and_much_text() {
        let mut app = app();
        app.event("claude", Event::Text("wide 漢字 text ü\n".repeat(5_000)));
        assert!(app.panels[0].log.len() <= LOG_SIZE);
        let _reply = ask(&mut app, "claude", "question 漢字");
        app.finished(outcome("codex", false));
        for page in [false, true] {
            if page {
                press(&mut app, KeyCode::Tab);
                press(&mut app, KeyCode::Char('d'));
            }
            for (width, height) in [(1, 1), (2, 2), (10, 5), (40, 12), (80, 24), (200, 60)] {
                press(&mut app, KeyCode::PageUp);
                screen(&mut app, width, height);
                press(&mut app, KeyCode::PageDown);
            }
        }
    }

    #[test]
    fn wrap_keeps_everything() {
        assert_eq!(wrap("abcdef\n\ngh", 4), ["abcd", "ef", "", "gh"]);
        assert_eq!(wrap("漢字漢", 4), ["漢字", "漢"]);
        assert_eq!(wrap("", 4), [""]);
        // It breaks between two words, but not far away from the end of the line.
        assert_eq!(wrap("one two three", 8), ["one two ", "three"]);
        assert_eq!(wrap("a bcdefghijk", 8), ["a bcdefg", "hijk"]);
    }
}
