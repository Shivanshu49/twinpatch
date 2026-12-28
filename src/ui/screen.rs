//! The terminal screen for a race (two agents) and `/ask` (one agent).
//!
//! `Window` is the real terminal. `App` has the state of the race. It changes with events (`event`)
//! and keys (`key`), and `draw` shows it. `App` never touches the real terminal, so tests can use
//! it directly.

use std::sync::Once;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::ExecutableCommand;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use tokio::sync::{mpsc, oneshot};

use super::duration;
use super::home::{Home, HomeAction};
use super::style::{Theme, TwinState};
use crate::agent::{self, Event, Stop, stopped};
use crate::cross::{Cell as CrossCell, Cross};
use crate::decide::{self, TITLE as DECISION};
use crate::demo;
use crate::race::{Outcome, Racer};
use crate::workspace::{self, Project};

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

  Esc            close a page, or switch between finish and logs
  q, then q      quit. Results that you did not apply are deleted
";
const KEYS_TITLE: &str = "All keys";
const KEYS_FOOTER: &str = "Esc close   q quit";

/// The title of the page with the cross-tests.
const CROSS: &str = "Cross-tests";

/// The part of the text of an agent that is kept for the screen.
const LOG_SIZE: usize = 20_000;

/// Step delay for the finish reveal. 7 steps * 150ms = 1.05s (under 2 seconds total).
const REVEAL_STEP: Duration = Duration::from_millis(150);
const REVEAL_ALL: usize = 7;

/// How often the live race polls `git status --porcelain` in each worktree.
const FILE_POLL: Duration = Duration::from_secs(2);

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
    /// Latest tool call or question summary shown in the lane.
    action: String,
    log: String,
    /// How many lines the user scrolled up from the end.
    scroll: usize,
    question: Option<Question>,
    outcome: Option<Outcome>,
    started: Instant,
    setup_started: Option<Instant>,
    setup_time: Option<Duration>,
    changed_files: usize,
}

/// A text that covers both panels: a diff or an error.
pub(super) struct Page {
    title: String,
    lines: Vec<String>,
    scroll: usize,
    is_diff: bool,
}

struct App {
    title: String,
    theme: Theme,
    /// False in `/ask` mode: only one agent runs and nothing can be applied.
    allow_apply: bool,
    panels: Vec<Panel>,
    focus: usize,
    page: Option<Page>,
    /// True when the finish summary view is open in place of the two log panels.
    finish_open: bool,
    finish_scroll: usize,
    /// Current step of the finish reveal (`0..=REVEAL_ALL`).
    reveal_step: usize,
    reveal_started: Option<Instant>,
    /// The table of the cross-tests. Empty if there is none.
    cross: String,
    /// Structured cross-test cells for the finish view.
    cross_cells: Vec<CrossCell>,
    cross_running: bool,
    cross_started: Option<Instant>,
    /// The text of the decision screen. Empty until both agents are finished.
    decision: String,
    message: String,
    /// True while the page with all keys is open. It covers everything else.
    help: bool,
    /// True after the first "q".
    quitting: bool,
    /// True after Ctrl+C.
    at_once: bool,
    started: Instant,
    ended: Option<Duration>,
    /// Spinner step counter, incremented only while something is working.
    tick: u64,
}

type Keys = mpsc::Receiver<std::io::Result<event::Event>>;

/// The real terminal, from the first page to the last one. The end of a `Window` always gives the
/// terminal back.
pub struct Window {
    terminal: ratatui::DefaultTerminal,
    keys: Option<Keys>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Window {
    fn drop(&mut self) {
        // Close the receiver first so the key-reading thread stops and leaves stdin free.
        self.keys.take();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        let _ = std::io::stdout().execute(DisableBracketedPaste);
        ratatui::restore();
    }
}

impl Window {
    pub fn open() -> Result<Self, String> {
        // This also makes sure that a crash ("panic") gives the terminal back first.
        let terminal = ratatui::try_init().map_err(failed)?;
        static PASTE_HOOK: Once = Once::new();
        PASTE_HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                let _ = std::io::stdout().execute(DisableBracketedPaste);
                previous(info);
            }));
        });
        if let Err(error) = std::io::stdout().execute(EnableBracketedPaste) {
            ratatui::restore();
            return Err(failed(error));
        }
        let (keys, reader) = read_keys();
        Ok(Self {
            terminal,
            keys: Some(keys),
            reader: Some(reader),
        })
    }

    async fn next_input(&mut self) -> Option<std::io::Result<event::Event>> {
        match &mut self.keys {
            Some(keys) => keys.recv().await,
            None => None,
        }
    }

    /// Shows the home screen until the user starts a race, runs a command or quits.
    pub async fn home(&mut self, home: &mut Home, stop: &Stop) -> Result<HomeAction, String> {
        loop {
            self.terminal
                .draw(|frame| home.draw(frame))
                .map_err(failed)?;
            tokio::select! {
                Some(input) = self.next_input() => match input.map_err(failed)? {
                    event::Event::Key(key) if key.kind == KeyEventKind::Press => {
                        let action = home.key(key);
                        if action != HomeAction::Nothing {
                            return Ok(action);
                        }
                    }
                    event::Event::Paste(text) => {
                        let action = home.paste(&text);
                        if action != HomeAction::Nothing {
                            return Ok(action);
                        }
                    }
                    // For example a new size of the terminal.
                    _ => {}
                },
                () = stopped(stop.clone()) => return Ok(HomeAction::Quit),
            }
        }
    }

    /// Draws one short status page without waiting for a key.
    pub fn status(&mut self, title: &str, text: &str) -> Result<(), String> {
        let page = Page::new("Please wait", text);
        let draw = |frame: &mut Frame| draw_page(frame, title, &page, "", Theme::default());
        self.terminal.draw(draw).map_err(failed).map(drop)
    }

    /// Asks inside the screen if the cross-tests changed the user's choice.
    pub async fn ask_about_cross_tests(
        &mut self,
        title: &str,
        theme: Theme,
        stop: &Stop,
    ) -> Result<Option<bool>, String> {
        let text = "\n  Did the cross-tests change your choice?\n\n  \
                    Your answer is saved in the history, for `twinpatch stats`.\n";
        let page = Page::new("Cross-tests", text);
        let wanted = [
            KeyCode::Char('y'),
            KeyCode::Char('n'),
            KeyCode::Esc,
            KeyCode::Enter,
        ];
        let key = self
            .page(title, page, "y yes   n no   Esc skip", &wanted, theme, stop)
            .await?;
        Ok(match key {
            Some(KeyCode::Char('y')) => Some(true),
            Some(KeyCode::Char('n')) => Some(false),
            _ => None,
        })
    }

    /// The first page of the demo. It returns false if the user does not want to start.
    pub async fn start_demo(&mut self, theme: Theme, stop: &Stop) -> Result<bool, String> {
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
            let key = self
                .page("DEMO", intro, footer, &wanted, theme, stop)
                .await?;
            if key != Some(help) {
                return Ok(key == Some(enter));
            }
            let keys = Page::new(KEYS_TITLE, KEYS);
            let wanted = [esc, help, quit];
            let key = self
                .page("DEMO", keys, KEYS_FOOTER, &wanted, theme, stop)
                .await?;
            if key.is_none_or(|key| key == quit) {
                return Ok(false);
            }
        }
    }

    /// The last page: what changed, and what to do next.
    pub async fn end(
        &mut self,
        title: &str,
        text: &str,
        theme: Theme,
        stop: &Stop,
    ) -> Result<(), String> {
        let page = Page::new("The end", text);
        let wanted = [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('q')];
        let key = self.page(title, page, "Enter close", &wanted, theme, stop);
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
        theme: Theme,
        stop: &Stop,
    ) -> Result<Option<KeyCode>, String> {
        loop {
            let draw = |frame: &mut Frame| draw_page(frame, title, &page, footer, theme);
            self.terminal.draw(draw).map_err(failed)?;
            tokio::select! {
                Some(input) = self.next_input() => match input.map_err(failed)? {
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
        theme: Theme,
        racers: &mut Vec<Racer>,
        events: mpsc::Receiver<(String, Event)>,
        stop: Stop,
        outcomes: &mut Vec<Outcome>,
    ) -> Result<End, String> {
        let names: Vec<&str> = racers.iter().map(|racer| racer.name.as_str()).collect();
        let mut app = App::with_theme(title, &names, theme, true);
        let end = app
            .run(self, Some((project, cross)), racers, events, stop)
            .await;
        outcomes.extend(app.panels.into_iter().filter_map(|panel| panel.outcome));
        end.map_err(failed)
    }

    /// Shows one agent for `/ask`. Nothing can be applied to the project.
    pub async fn ask(
        &mut self,
        title: &str,
        theme: Theme,
        racers: &mut Vec<Racer>,
        events: mpsc::Receiver<(String, Event)>,
        stop: Stop,
        outcomes: &mut Vec<Outcome>,
    ) -> Result<End, String> {
        let names: Vec<&str> = racers.iter().map(|racer| racer.name.as_str()).collect();
        let mut app = App::with_theme(title, &names, theme, false);
        let end = app.run(self, None, racers, events, stop).await;
        outcomes.extend(app.panels.into_iter().filter_map(|panel| panel.outcome));
        end.map_err(failed)
    }
}

fn failed(error: std::io::Error) -> String {
    format!("the terminal screen failed: {error}")
}

/// In the full screen, the terminal sends Ctrl+C as a key, not as a signal.
pub(super) fn is_ctrl_c(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// How many lines a key moves the text. Most keys do not move it.
pub(super) fn scroll_lines(key: KeyCode) -> isize {
    match key {
        KeyCode::Up => -1,
        KeyCode::Down => 1,
        KeyCode::PageUp => -10,
        KeyCode::PageDown => 10,
        _ => 0,
    }
}

/// The first line of a standalone page screen.
fn title_line(title: &str) -> Line<'_> {
    Line::from(vec![Span::from("twinpatch  ").bold(), Span::from(title)])
}

/// A screen with one page and nothing else.
pub(super) fn draw_page(frame: &mut Frame, title: &str, page: &Page, footer: &str, theme: Theme) {
    let [top, main, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(title_line(title), top);
    page.draw(frame, main, String::new(), theme);
    frame.render_widget(Line::from(footer).dim(), bottom);
}

/// Reads keys in its own thread, because reading blocks. The thread ends with the receiver.
fn read_keys() -> (Keys, std::thread::JoinHandle<()>) {
    let (sender, keys) = mpsc::channel(20);
    let reader = std::thread::spawn(move || {
        while !sender.is_closed() {
            let input = match event::poll(Duration::from_millis(50)) {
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
    (keys, reader)
}

impl App {
    #[cfg(test)]
    fn new(title: &str, names: &[&str]) -> Self {
        Self::with_theme(title, names, Theme::default(), true)
    }

    fn with_theme(title: &str, names: &[&str], theme: Theme, allow_apply: bool) -> Self {
        let now = Instant::now();
        let panel = |name: &&str| Panel {
            name: (*name).to_string(),
            stage: "starting".into(),
            action: String::new(),
            log: String::new(),
            scroll: 0,
            question: None,
            outcome: None,
            started: now,
            setup_started: None,
            setup_time: None,
            changed_files: 0,
        };
        Self {
            title: title.into(),
            theme,
            allow_apply,
            panels: names.iter().map(panel).collect(),
            focus: 0,
            page: None,
            finish_open: false,
            finish_scroll: 0,
            reveal_step: 0,
            reveal_started: None,
            cross: String::new(),
            cross_cells: Vec::new(),
            cross_running: false,
            cross_started: None,
            decision: String::new(),
            message: String::new(),
            help: false,
            quitting: false,
            at_once: false,
            started: now,
            ended: None,
            tick: 0,
        }
    }

    async fn run(
        &mut self,
        window: &mut Window,
        mut race_ctx: Option<(&Project, &mut Cross<'_>)>,
        racers: &mut Vec<Racer>,
        mut events: mpsc::Receiver<(String, Event)>,
        stop: Stop,
    ) -> std::io::Result<End> {
        let mut last_error = None;
        let (counts_tx, mut counts_rx) = mpsc::channel::<(String, usize)>(8);
        let mut last_poll = Instant::now() - FILE_POLL;

        loop {
            if last_poll.elapsed() >= FILE_POLL && self.any_agent_working() {
                last_poll = Instant::now();
                for racer in racers.iter() {
                    if self
                        .panels
                        .iter()
                        .any(|p| p.name == racer.name && p.outcome.is_none())
                    {
                        let name = racer.name.clone();
                        let folder = racer.worktree.clone();
                        let git_folder = racer.git_folder.clone();
                        let tx = counts_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let count = workspace::worktree_changed_files(&folder, &git_folder);
                            let _ = tx.blocking_send((name, count));
                        });
                    }
                }
            }

            window.terminal.draw(|frame| self.draw(frame))?;
            let mut action = Action::Nothing;
            let delay = self.next_tick_delay();
            tokio::select! {
                Some((name, event)) = events.recv() => {
                    self.event(&name, event);
                    // Take what else is there, so that a fast agent does not cause many redraws.
                    for _ in 0..100 {
                        let Ok((name, event)) = events.try_recv() else { break };
                        self.event(&name, event);
                    }
                }
                Some((name, count)) = counts_rx.recv() => {
                    self.set_changed_files(&name, count);
                }
                Some(input) = window.next_input() => {
                    if let event::Event::Key(key) = input? && key.kind == KeyEventKind::Press {
                        action = self.key(key);
                    }
                }
                () = stopped(stop.clone()) => {
                    self.at_once = true;
                    action = Action::Quit;
                }
                // Only wake when something is actively working or revealing.
                () = async {
                    match delay {
                        Some(delay) => tokio::time::sleep(delay).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.on_tick(Instant::now());
                }
            }
            while let Some(index) = racers.iter().position(Racer::is_finished) {
                let outcome = racers.remove(index).finish().await;
                if let Some((_, cross)) = race_ctx.as_mut() {
                    if let Some(outcome) = cross.take(outcome) {
                        self.finished(outcome);
                    }
                    if racers.is_empty() {
                        let panels = self.panels.iter();
                        let outcomes: Vec<&Outcome> =
                            panels.filter_map(|panel| panel.outcome.as_ref()).collect();
                        // Nobody reads these events. The lanes/table show what is running.
                        let (unused, _) = mpsc::channel(1);
                        racers.extend(cross.next(&outcomes, &unused));
                        let decision = decide::summary(cross.run, &outcomes, Some(cross));
                        self.crossed_cells(
                            &cross.table(),
                            cross.cells(),
                            cross.is_running(),
                            cross.is_finished(),
                        );
                        self.decided(&decision);
                    }
                } else {
                    self.finished(outcome);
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
                    if let (Some((project, cross)), Some(outcome)) =
                        (race_ctx.as_ref(), &panel.outcome)
                    {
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

    fn any_agent_working(&self) -> bool {
        self.panels.iter().any(|panel| panel.outcome.is_none())
    }

    fn any_working(&self) -> bool {
        self.any_agent_working() || self.cross_running
    }

    fn target_reveal_step(&self) -> usize {
        if self.cross_running { 2 } else { REVEAL_ALL }
    }

    fn is_revealing(&self) -> bool {
        self.finish_open
            && self.page.is_none()
            && !self.help
            && self.theme.motion
            && self.reveal_step < self.target_reveal_step()
    }

    /// How long to wait before the next animation/clock tick. `None` means totally still.
    fn next_tick_delay(&self) -> Option<Duration> {
        if self.is_revealing() {
            Some(REVEAL_STEP)
        } else if self.any_working() {
            if self.theme.motion {
                Some(Duration::from_millis(250))
            } else {
                Some(Duration::from_secs(1))
            }
        } else {
            None
        }
    }

    fn on_tick(&mut self, now: Instant) {
        if self.any_working() && self.theme.motion {
            self.tick = self.tick.wrapping_add(1);
        }
        self.advance_reveal(now);
    }

    fn advance_reveal(&mut self, now: Instant) {
        if !self.finish_open || !self.theme.motion {
            return;
        }
        let target = self.target_reveal_step();
        if self.reveal_step >= target {
            return;
        }
        let start = *self.reveal_started.get_or_insert(now);
        let steps =
            (now.saturating_duration_since(start).as_millis() / REVEAL_STEP.as_millis()) as usize;
        // Skip empty cross-test steps when there are no cross-tests at all.
        let mut next = steps.min(target);
        if next > 2 && self.cross_cells.is_empty() && !self.cross_running {
            next = REVEAL_ALL;
        }
        self.reveal_step = self.reveal_step.max(next);
    }

    fn set_changed_files(&mut self, name: &str, count: usize) {
        if let Some(panel) = self.panels.iter_mut().find(|p| p.name == name)
            && panel.outcome.is_none()
        {
            panel.changed_files = count;
        }
    }

    fn event(&mut self, name: &str, event: Event) {
        let Some(panel) = self.panels.iter_mut().find(|panel| panel.name == name) else {
            return;
        };
        match event {
            Event::Stage(stage) => {
                if matches!(stage.as_str(), "setup" | "copy") && panel.setup_started.is_none() {
                    panel.setup_started = Some(Instant::now());
                } else if stage == "working"
                    && let Some(start) = panel.setup_started.take()
                {
                    panel.setup_time = Some(start.elapsed());
                }
                if panel.action.is_empty() || stage == "check" {
                    panel.action = stage.clone();
                }
                panel.stage = stage;
            }
            Event::Text(text) => panel.write(&text),
            Event::Tool(title) => {
                panel.action = agent::one_line(&title);
                panel.write_line(&format!("> {title}"));
            }
            Event::Warning(text) => panel.write_line(&format!("warning: {text}")),
            Event::Question { text, answer, .. } => {
                panel.action = agent::one_line(text.lines().next().unwrap_or(""));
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
            panel.changed_files = outcome.patch.files.len();
            panel.outcome = Some(outcome);
        }
        if self.panels.iter().all(|panel| panel.outcome.is_some()) {
            self.ended.get_or_insert_with(|| self.started.elapsed());
            if self.allow_apply {
                self.offer("Both agents are finished.");
            } else {
                self.message = "Finished. Press d for diff or q to return.".into();
            }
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

    /// Remembers the new text of the decision screen and opens the finish view the first time.
    fn decided(&mut self, text: &str) {
        let is_first = self.decision.is_empty() && self.page.is_none();
        self.decision = text.into();
        if is_first && self.allow_apply && self.panels.len() > 1 {
            self.finish_open = true;
            if self.theme.motion {
                self.reveal_started = Some(Instant::now());
                self.reveal_step = 1;
            } else {
                self.reveal_step = REVEAL_ALL;
            }
        } else if self.shows(DECISION) {
            self.page = Some(Page::new(DECISION, text));
        }
    }

    /// Remembers the cross-test table and cells.
    fn crossed_cells(&mut self, table: &str, cells: Vec<CrossCell>, running: bool, finished: bool) {
        let was_running = self.cross_running;
        self.cross = table.into();
        self.cross_cells = cells;
        self.cross_running = running;
        if running && self.cross_started.is_none() {
            self.cross_started = Some(Instant::now());
        }
        if was_running && !running && self.theme.motion && self.reveal_step < REVEAL_ALL {
            // Continue revealing cells 3..=7 right after cross-tests finish.
            self.reveal_started = Some(Instant::now() - REVEAL_STEP * 2);
        }
        if !self.theme.motion && finished {
            self.reveal_step = REVEAL_ALL;
        }
        if self.shows(CROSS) {
            self.page = Some(Page::new(CROSS, table));
        }
        if finished {
            self.offer("The cross-tests are finished (t).");
        }
    }

    #[cfg(test)]
    fn crossed(&mut self, table: &str, finished: bool) {
        self.crossed_cells(table, Vec::new(), false, finished);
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
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return Action::Nothing;
        }
        // Any key skips the finish reveal and does nothing else, so it cannot apply by mistake.
        if self.is_revealing() {
            self.reveal_step = self.target_reveal_step();
            return Action::Nothing;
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
        let panel_count = self.panels.len();
        let panel = &mut self.panels[focus];
        match key.code {
            KeyCode::Tab if panel_count > 1 => {
                self.focus = (focus + 1) % panel_count;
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
            KeyCode::Char('c') if !self.allow_apply => {}
            KeyCode::Char('c') if self.decision.is_empty() => {
                self.message = "The agents are not finished yet.".into();
            }
            KeyCode::Char('c') if decision_open => {
                self.page = None;
                self.finish_open = false;
            }
            KeyCode::Char('c') if self.page.is_none() && self.finish_open => {
                self.finish_open = false;
            }
            KeyCode::Char('c') => self.page = Some(Page::new(DECISION, &self.decision)),
            KeyCode::Char('t') if !self.allow_apply => {}
            KeyCode::Char('t') if self.cross.is_empty() => {
                self.message = "There are no cross-tests to show.".into();
            }
            KeyCode::Char('t') if cross_open => self.page = None,
            KeyCode::Char('t') => self.page = Some(Page::new(CROSS, &self.cross)),
            KeyCode::Char('?') => self.help = true,
            KeyCode::Esc => {
                if self.page.take().is_none() {
                    if self.finish_open {
                        self.finish_open = false;
                    } else if self.allow_apply
                        && everyone_finished
                        && self.panels.len() > 1
                        && !self.decision.is_empty()
                    {
                        self.finish_open = true;
                    } else if !self.allow_apply && everyone_finished {
                        return Action::Quit;
                    }
                }
            }
            KeyCode::Char('x') if panel.outcome.is_none() => {
                panel.stage = "stopping".into();
                return Action::Stop(focus);
            }
            KeyCode::Char('a') if self.allow_apply => match &panel.outcome {
                _ if !everyone_finished => {
                    self.message = "An agent still works. Wait for it, or stop it with x.".into();
                }
                Some(outcome) if !outcome.patch.files.is_empty() => return Action::Apply(focus),
                _ => self.message = format!("{} has no changes.", panel.name),
            },
            KeyCode::Char('q') if !self.allow_apply && everyone_finished => return Action::Quit,
            KeyCode::Char('q') if second_q => return Action::Quit,
            KeyCode::Char('q') => {
                self.quitting = true;
                self.message = if self.allow_apply {
                    "Press q again to quit. Results that are not applied are deleted.".into()
                } else {
                    "Press q again to stop the agent and return.".into()
                };
            }
            other => self.scroll(scroll_lines(other)),
        }
        Action::Nothing
    }

    /// Moves the text that is in front: an open page, finish view, question, or log.
    fn scroll(&mut self, lines: isize) {
        let panel = &mut self.panels[self.focus];
        if let Some(page) = &mut self.page {
            page.scroll(lines);
        } else if self.finish_open {
            self.finish_scroll = self.finish_scroll.saturating_add_signed(lines);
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
        self.page = Some(Page::diff(&format!("{} diff", panel.name), &text));
    }

    fn draw(&mut self, frame: &mut Frame) {
        if self.help {
            let keys = Page::new(KEYS_TITLE, KEYS);
            let footer = match self.message.as_str() {
                "" => KEYS_FOOTER,
                message => message,
            };
            return draw_page(frame, &self.title, &keys, footer, self.theme);
        }
        let area = frame.area();
        let show_lanes = area.height >= 10;
        let lane_height = if show_lanes {
            self.panels.len() as u16 + 1
        } else {
            0
        };
        let question =
            self.panels[self.focus].question.is_some() && self.page.is_none() && !self.finish_open;
        let [title, lanes, main, question_area, message, bottom] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(lane_height),
            Constraint::Min(0),
            Constraint::Length(if question { 9 } else { 0 }),
            Constraint::Length(u16::from(!self.message.is_empty())),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_title(frame, title);
        if show_lanes {
            self.draw_lanes(frame, lanes);
        }
        match &self.page {
            Some(page) => {
                // Such a page covers both agents, so it must say which one "a" applies.
                let panel = &self.panels[self.focus];
                let hint = match (self.shows_both(), self.allow_apply && panel.has_changes()) {
                    (true, true) => format!(" a: apply {}  Tab: other  Esc: close ", panel.name),
                    (true, false) => " Tab: other  Esc: close ".into(),
                    (false, _) => " d or Esc: close ".into(),
                };
                page.draw(frame, main, hint, self.theme);
            }
            None if self.finish_open => {
                self.draw_finish(frame, main);
            }
            None => {
                let areas =
                    Layout::horizontal(vec![Constraint::Fill(1); self.panels.len()]).split(main);
                for (index, panel) in self.panels.iter_mut().enumerate() {
                    panel.draw(frame, areas[index], index, index == self.focus, self.theme);
                }
            }
        }
        let panel = &mut self.panels[self.focus];
        if let (true, Some(open)) = (question, &mut panel.question) {
            open.draw(frame, question_area, &panel.name, self.theme);
        }
        frame.render_widget(
            Line::from(self.message.as_str()).style(self.theme.accent_style()),
            message,
        );
        frame.render_widget(Line::from(self.footer()).dim(), bottom);
    }

    fn draw_title(&self, frame: &mut Frame, area: Rect) {
        let elapsed = self.ended.unwrap_or_else(|| self.started.elapsed());
        let clock = short_clock(elapsed);
        let right = if self.ended.is_some() && self.panels.len() > 1 {
            format!("both finished   {clock} ")
        } else {
            format!("{clock} ")
        };
        let left = format!(" {}", self.title);
        let width = usize::from(area.width);
        let left_w = Span::from(left.as_str()).width();
        let right_w = Span::from(right.as_str()).width();
        let line = if left_w + right_w < width {
            let gap = " ".repeat(width - left_w - right_w);
            Line::from(vec![
                Span::from(left).bold(),
                Span::from(gap),
                Span::from(right).dim(),
            ])
        } else {
            Line::from(Span::from(left).bold())
        };
        frame.render_widget(line, area);
    }

    fn draw_lanes(&self, frame: &mut Frame, area: Rect) {
        let wide = area.width >= 100;
        let width = usize::from(area.width);
        let mut lines = Vec::with_capacity(self.panels.len());
        for (index, panel) in self.panels.iter().enumerate() {
            lines.push(self.lane_line(index, panel, width, wide));
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn lane_line(&self, index: usize, panel: &Panel, width: usize, wide: bool) -> Line<'static> {
        let focused = index == self.focus;
        let mark = if focused { "> " } else { "  " };
        let (twin_state, state_word) = match (&panel.outcome, &panel.question) {
            (Some(outcome), _) if outcome.error.is_some() => (TwinState::Failed, "failed"),
            (Some(_), _) => (TwinState::Finished, "finished"),
            (None, Some(_)) => (TwinState::AsksYou, "asks you"),
            (None, None) if panel.stage == "starting" => (TwinState::Ready, "starting"),
            (None, None) => (TwinState::Working, "working"),
        };
        let twin = self.theme.twin(index, twin_state);
        let twin_cell = if twin.is_empty() {
            String::new()
        } else {
            format!("{twin:<6} ")
        };
        let name_style = if focused {
            self.theme.agent_style(index).add_modifier(Modifier::BOLD)
        } else {
            self.theme.agent_style(index)
        };
        let twin_style = if twin_state == TwinState::AsksYou {
            self.theme.accent_style().add_modifier(Modifier::BOLD)
        } else {
            self.theme.agent_style(index)
        };

        let mut spans = vec![
            Span::styled(mark, self.theme.accent_style().add_modifier(Modifier::BOLD)),
            Span::styled(twin_cell, twin_style),
            Span::styled(format!("{:<8} ", panel.name), name_style),
        ];
        let state_style = match twin_state {
            TwinState::AsksYou => self.theme.accent_style().add_modifier(Modifier::BOLD),
            TwinState::Failed => Style::new().add_modifier(Modifier::BOLD),
            _ => Style::new(),
        };
        spans.push(Span::styled(format!("{state_word:<9} "), state_style));

        if let Some(outcome) = &panel.outcome {
            let files = file_count(outcome.patch.files.len());
            let cost = outcome
                .cost
                .as_ref()
                .map_or("cost not reported".into(), ToString::to_string);
            let rest = if let Some(error) = &outcome.error {
                let short = truncate_cols(&agent::one_line(error), width.saturating_sub(32));
                format!("{short}   {}", duration(outcome.time))
            } else {
                format!(
                    "{:<8} {:<9} +{} -{}   {cost}",
                    duration(outcome.time),
                    files,
                    outcome.patch.added,
                    outcome.patch.removed
                )
            };
            spans.push(Span::from(rest));
            return Line::from(spans);
        }

        // Running agent: spinner (or `?` for question), action, optional setup time, clock, files.
        let glyph = if panel.question.is_some() {
            "?"
        } else {
            self.theme.spinner(self.tick)
        };
        let files = file_count(panel.changed_files);
        let clock = short_clock(panel.started.elapsed());
        let tail = if wide {
            let setup = match panel.setup_time {
                Some(t) => format!("setup {} ok   ", short_clock(t)),
                None => String::new(),
            };
            format!("  {setup}work {clock:<5}  {files}")
        } else {
            format!("  {clock:<5}  {files}")
        };
        let used: usize = spans.iter().map(Span::width).sum::<usize>() + 2 + tail.len();
        let action_space = width.saturating_sub(used);
        let action_raw = if panel.question.is_some() && !focused {
            "press Tab to read"
        } else if panel.action.is_empty() {
            panel.stage.as_str()
        } else {
            panel.action.as_str()
        };
        let action = truncate_cols(action_raw, action_space);
        let pad = " ".repeat(action_space.saturating_sub(Span::from(action.as_str()).width()));
        spans.push(Span::styled(
            format!("{glyph} "),
            if panel.question.is_some() {
                self.theme.accent_style().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            },
        ));
        spans.push(Span::from(format!("{action}{pad}")));
        spans.push(Span::from(tail).dim());
        Line::from(spans)
    }

    fn draw_finish(&mut self, frame: &mut Frame, area: Rect) {
        let width = usize::from(area.width).saturating_sub(4);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let step = self.reveal_step;

        if step >= 1 {
            lines.push(Line::from("  Own check").bold());
            let name_width = self
                .panels
                .iter()
                .map(|panel| Span::from(panel.name.as_str()).width())
                .max()
                .unwrap_or(8)
                .clamp(8, 18);
            for (index, panel) in self.panels.iter().enumerate() {
                if step < index + 1 {
                    break;
                }
                if let Some(outcome) = &panel.outcome {
                    let (word, failed, detail) = match (&outcome.error, &outcome.check) {
                        (Some(error), _) => ("failed", true, agent::one_line(error)),
                        (None, Some(check)) if check.passed => ("pass", false, String::new()),
                        (None, Some(check)) => (
                            "fail",
                            true,
                            check
                                .first_failure
                                .clone()
                                .unwrap_or_else(|| check.result.clone()),
                        ),
                        (None, None) if outcome.patch.files.is_empty() => {
                            ("no changes", false, String::new())
                        }
                        (None, None) => ("no check set", false, String::new()),
                    };
                    let detail = truncate_cols(&detail, width.saturating_sub(name_width + 18));
                    let word_style = if failed {
                        Style::new().add_modifier(Modifier::BOLD)
                    } else {
                        Style::new()
                    };
                    let name_label = truncate_cols(&panel.name, name_width);
                    lines.push(Line::from(vec![
                        Span::from("    "),
                        Span::styled(
                            format!("{name_label:<name_width$}  "),
                            self.theme.agent_style(index),
                        ),
                        Span::styled(format!("{word:<14}"), word_style),
                        Span::from(detail),
                    ]));
                }
            }
        }

        // Cross-tests grid (or spinner while still running).
        if self.cross_running && step >= 2 {
            lines.push(Line::from(""));
            let spinner = self.theme.spinner(self.tick);
            let clock = self
                .cross_started
                .map(|t| short_clock(t.elapsed()))
                .unwrap_or_else(|| "0:00".into());
            lines.push(Line::from(format!(
                "  Cross-tests   {spinner} running   {clock}"
            )));
        } else if !self.cross_cells.is_empty() && step >= 3 && self.panels.len() == 2 {
            lines.push(Line::from(""));
            let a = &self.panels[0].name;
            let b = &self.panels[1].name;
            let col0_header = truncate_cols(&format!("on {a}"), 17);
            let col1_header = truncate_cols(&format!("on {b}"), width.saturating_sub(36));
            lines.push(Line::from(vec![
                Span::from(format!("  {:<18}", "Cross-tests")).bold(),
                Span::styled(format!("{col0_header:<17} "), self.theme.agent_style(0)),
                Span::styled(col1_header, self.theme.agent_style(1)),
            ]));
            for (row_idx, writer) in [a, b].iter().enumerate() {
                let base_step = 3 + row_idx * 2;
                if step < base_step {
                    break;
                }
                let short_writer = truncate_cols(writer, 9);
                let row_label = format!("{short_writer} tests");
                let mut row_spans = vec![
                    Span::from("    "),
                    Span::styled(format!("{row_label:<15} "), self.theme.agent_style(row_idx)),
                ];
                for col_idx in 0..2 {
                    let cell_step = base_step + col_idx;
                    if step < cell_step {
                        break;
                    }
                    if let Some(cell) = self
                        .cross_cells
                        .iter()
                        .find(|c| c.tests == row_idx && c.code == col_idx)
                    {
                        let style = if cell.failed {
                            Style::new().add_modifier(Modifier::BOLD)
                        } else {
                            Style::new()
                        };
                        let text = if cell.detail.is_empty() {
                            cell.result.clone()
                        } else {
                            format!("{}  {}", cell.result, cell.detail)
                        };
                        let text = if col_idx == 0 {
                            let short = truncate_cols(&text, 17);
                            format!("{short:<17} ")
                        } else {
                            truncate_cols(&text, width.saturating_sub(36))
                        };
                        row_spans.push(Span::styled(text, style));
                    }
                }
                lines.push(Line::from(row_spans));
            }
        }

        if step >= REVEAL_ALL {
            if !self.decision.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(format!("  {DECISION}")).bold());
                for line in self.decision.lines() {
                    for part in wrap(line, width) {
                        lines.push(Line::from(format!("    {part}")));
                    }
                }
            }
            lines.push(Line::from(""));
            let any_changes = self.panels.iter().any(Panel::has_changes);
            let prompt = if any_changes {
                let focused = &self.panels[self.focus];
                if focused.has_changes() {
                    format!(
                        "Pick a result. Your branch changes only when you press a (a: apply {}).",
                        focused.name
                    )
                } else {
                    "Pick a result. Press Tab to select an agent with changes.".into()
                }
            } else {
                "Nothing to apply. Press q to quit.".into()
            };
            for part in wrap(&prompt, width) {
                lines.push(Line::from(format!("  {part}")));
            }
        }

        let height = usize::from(area.height);
        let max_scroll = lines.len().saturating_sub(height);
        self.finish_scroll = self.finish_scroll.min(max_scroll);
        let visible: Vec<Line> = lines
            .into_iter()
            .skip(self.finish_scroll)
            .take(height)
            .collect();
        frame.render_widget(Paragraph::new(visible), area);
    }

    /// The keys that are useful now, at most five.
    fn footer(&self) -> String {
        if self.is_revealing() {
            return "Any key show all".into();
        }
        let panel = &self.panels[self.focus];
        let mut keys = Vec::new();
        if panel.question.is_some() && self.page.is_none() && !self.finish_open {
            keys.extend(["y allow".to_string(), "n reject".into()]);
        }
        if self.panels.len() > 1 {
            keys.push("Tab other agent".into());
        }
        if panel.outcome.is_some() {
            keys.push("d diff".into());
        } else if panel.question.is_none() {
            keys.push("x stop this agent".into());
        }
        let everyone_finished = self.panels.iter().all(|panel| panel.outcome.is_some());
        if self.allow_apply && everyone_finished && panel.has_changes() {
            keys.push(format!("a apply {}", panel.name));
        }
        keys.extend(["? all keys".into(), "q quit".into()]);
        // Never more than 5 keys at the bottom.
        keys.truncate(5);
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

    fn draw(&mut self, frame: &mut Frame, area: Rect, index: usize, focused: bool, theme: Theme) {
        let state = match (&self.outcome, &self.question) {
            (Some(outcome), _) if outcome.error.is_some() => "failed".into(),
            (Some(_), _) => "finished".into(),
            (None, Some(_)) => "asks you".into(),
            (None, None) => format!("{} {}", self.stage, duration(self.started.elapsed())),
        };
        // Focused panel gets both a `>` sign and a heavy border, never only a color.
        let sign = if focused { '>' } else { ' ' };
        let border_type = if focused {
            BorderType::Thick
        } else {
            BorderType::Plain
        };
        let mut block = Block::bordered()
            .border_type(border_type)
            .title(format!(" {sign} {}: {state} ", self.name));
        if self.question.is_some() {
            block = block.border_style(theme.accent_style().add_modifier(Modifier::BOLD));
        } else if focused {
            block = block.border_style(theme.agent_style(index).add_modifier(Modifier::BOLD));
        } else {
            block = block.border_style(theme.agent_style(index));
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
                lines.extend(error.map(|line| Line::from(line).bold()));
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
    fn draw(&mut self, frame: &mut Frame, area: Rect, name: &str, theme: Theme) {
        let block = Block::bordered()
            .border_type(BorderType::Thick)
            .title(format!(" {name} asks for permission "))
            .border_style(theme.accent_style().add_modifier(Modifier::BOLD));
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
    pub(super) fn new(title: &str, text: &str) -> Self {
        Self {
            title: title.into(),
            lines: text.lines().map(String::from).collect(),
            scroll: 0,
            is_diff: false,
        }
    }

    fn diff(title: &str, text: &str) -> Self {
        Self {
            is_diff: true,
            ..Self::new(title, text)
        }
    }

    pub(super) fn scroll(&mut self, lines: isize) {
        let last = self.lines.len().saturating_sub(1);
        self.scroll = self.scroll.saturating_add_signed(lines).min(last);
    }

    pub(super) fn draw(&self, frame: &mut Frame, area: Rect, hint: String, theme: Theme) {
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
            let style = if self.is_diff {
                match line.as_bytes().first() {
                    Some(b'+') => Style::new().fg(theme.diff_add()),
                    Some(b'-') => Style::new().fg(theme.diff_remove()),
                    // Bold instead of cyan so diff hunks do not look like agent 1.
                    Some(b'@') => Style::new().add_modifier(Modifier::BOLD),
                    _ => Style::new().fg(Color::Reset),
                }
            } else {
                Style::new()
            };
            lines.extend(
                wrap(line, inside.width.into())
                    .into_iter()
                    .map(|part| Line::from(part).style(style)),
            );
        }
        frame.render_widget(Paragraph::new(lines), inside);
    }
}

fn short_clock(time: Duration) -> String {
    let seconds = time.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn file_count(count: usize) -> String {
    if count == 1 {
        "1 file".into()
    } else {
        format!("{count} files")
    }
}

fn truncate_cols(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = if ch.is_ascii() {
            1
        } else {
            Span::from(ch.to_string()).width()
        };
        if used + w > max_cols {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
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

    fn app_with(theme: Theme, names: &[&str], allow_apply: bool) -> App {
        App::with_theme("add pagination", names, theme, allow_apply)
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
                first_failure: (!passed).then(|| "returns empty page".into()),
            }),
            time: Duration::from_secs(250),
            ..Outcome::new(name.into())
        }
    }

    #[test]
    fn shows_both_agents_and_lanes_at_80x24_and_120x40() {
        let mut app = app();
        app.event("claude", Event::Stage("working".into()));
        app.event("claude", Event::Text("I look at the".into()));
        app.event("claude", Event::Text(" orders module.".into()));
        app.event("codex", Event::Tool("Edit orders.ts".into()));
        app.set_changed_files("claude", 3);
        let text = screen(&mut app, 80, 24);
        for part in [
            "add pagination",
            "[-_-]",
            "claude: working",
            "3 files",
            "(o_o)",
            "codex: starting",
            "I look at the orders module.",
            "> Edit orders.ts",
            "q quit",
        ] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        // Focused panel uses heavy border, unfocused uses plain border.
        assert!(text.contains('┏') && text.contains('┌'), "{text}");

        // Wide layout (120x40) shows work clock and setup time if present.
        app.panels[0].setup_time = Some(Duration::from_secs(21));
        let wide = screen(&mut app, 120, 40);
        assert!(
            wide.contains("setup 0:21 ok") && wide.contains("work "),
            "{wide}"
        );
    }

    #[test]
    fn results_and_diff_at_80x24() {
        let mut app = app();
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));
        let text = screen(&mut app, 80, 24);
        for part in [
            "[^_^]",
            "(^_^)",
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
    fn finish_reveal_steps_one_by_one_and_any_key_skips_safely() {
        let mut app = app();
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));
        let cells = vec![
            CrossCell {
                tests: 0,
                code: 0,
                result: "pass".into(),
                failed: false,
                detail: String::new(),
            },
            CrossCell {
                tests: 0,
                code: 1,
                result: "fail".into(),
                failed: true,
                detail: "cursor after last".into(),
            },
            CrossCell {
                tests: 1,
                code: 0,
                result: "pass".into(),
                failed: false,
                detail: String::new(),
            },
            CrossCell {
                tests: 1,
                code: 1,
                result: "pass".into(),
                failed: false,
                detail: String::new(),
            },
        ];
        app.crossed_cells("table", cells, false, true);
        app.decided("Tests   claude pass, codex fail (2)\nRisk    CI: a.yml");

        // At step 1: only agent 0 own check is visible; cross-tests and decision are not yet shown.
        let s1 = screen(&mut app, 80, 24);
        assert!(
            s1.contains("Own check") && s1.contains("Any key show all"),
            "{s1}"
        );
        assert!(!s1.contains("What is different"), "{s1}");

        // Pressing `a` during reveal ONLY skips the reveal and does NOT apply!
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Nothing);
        assert!(!app.is_revealing());
        let full = screen(&mut app, 80, 24);
        for part in [
            "Own check",
            "Cross-tests",
            "cursor after last",
            "What is different",
            "CI: a.yml",
            "a: apply claude",
        ] {
            assert!(full.contains(part), "{part:?} is not in\n{full}");
        }

        // Now pressing `a` applies claude.
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Apply(0));
    }

    #[test]
    fn motion_off_shows_finish_at_once_and_no_idle_ticks() {
        let still = Theme {
            motion: false,
            ..Theme::default()
        };
        let mut app = app_with(still, &["claude", "codex"], true);
        // While working with motion=false, clock ticks once a second and spinner is static `*`.
        assert_eq!(app.next_tick_delay(), Some(Duration::from_secs(1)));
        assert!(screen(&mut app, 80, 24).contains("* "));

        app.finished(outcome("claude", true));
        app.finished(outcome("codex", true));
        app.decided("Tests   pass");
        // Everything appears at once, and there are zero idle timer ticks.
        assert!(!app.is_revealing());
        assert_eq!(app.next_tick_delay(), None);
        assert!(screen(&mut app, 80, 24).contains("What is different"));
    }

    #[test]
    fn twins_off_and_no_color_work() {
        let plain = Theme {
            no_color: true,
            motion: false,
            twins: false,
        };
        let mut app = app_with(plain, &["claude", "codex"], true);
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));
        app.decided("Tests   pass");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        for cell in buffer.content() {
            assert_eq!(
                cell.fg,
                Color::Reset,
                "unexpected color on {:?}",
                cell.symbol()
            );
        }
        let text = terminal.backend().to_string();
        assert!(!text.contains("[^_^]") && !text.contains("(^_^)"), "{text}");
        assert!(text.contains("finished"), "{text}");

        // Diff page under NO_COLOR also uses no colors, and @@ is bold.
        press(&mut app, KeyCode::Char('d'));
        terminal.draw(|frame| app.draw(frame)).unwrap();
        for cell in terminal.backend().buffer().content() {
            assert_eq!(cell.fg, Color::Reset, "diff color under NO_COLOR");
        }
    }

    #[test]
    fn ask_mode_never_applies() {
        let mut app = app_with(Theme::default(), &["claude"], false);
        app.finished(outcome("claude", true));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Nothing);
        let text = screen(&mut app, 80, 24);
        assert!(!text.contains("a apply"), "{text}");
        assert_eq!(press(&mut app, KeyCode::Char('q')), Action::Quit);
    }

    #[test]
    fn the_decision_opens_first_at_80x24() {
        let mut app = app_with(
            Theme {
                motion: false,
                ..Theme::default()
            },
            &["claude", "codex"],
            true,
        );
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
        // This view covers both agents, so it must say which one "a" applies.
        assert!(text.contains("a: apply claude"), "{text}");
        press(&mut app, KeyCode::Tab);
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("What is different") && text.contains("a: apply codex"));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Apply(1));

        // New results update the open view, and `d` / `c` toggle cleanly.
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
    fn the_decision_opens_first_at_80x24_with_motion_on() {
        let mut app = app();
        press(&mut app, KeyCode::Char('c'));
        assert!(app.message.contains("not finished"), "{}", app.message);
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));

        app.decided("Tests   claude pass, codex fail (2)\nRisk    CI: a.yml");
        assert!(app.is_revealing());
        // Reveal finishes within 2 seconds; after that every decision check matches.
        app.on_tick(Instant::now() + Duration::from_secs(2));
        assert!(!app.is_revealing());
        let text = screen(&mut app, 80, 24);
        for part in ["What is different", "codex fail (2)", "CI: a.yml"] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        assert!(!text.contains("+new from"));
        assert!(text.contains("a: apply claude"), "{text}");
        press(&mut app, KeyCode::Tab);
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("What is different") && text.contains("a: apply codex"));
        assert_eq!(press(&mut app, KeyCode::Char('a')), Action::Apply(1));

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
    fn esc_switches_between_finish_view_and_logs() {
        let mut app = app_with(
            Theme {
                motion: false,
                ..Theme::default()
            },
            &["claude", "codex"],
            true,
        );
        app.event("claude", Event::Text("I worked on a.".into()));
        app.finished(outcome("claude", true));
        app.finished(outcome("codex", false));
        app.decided("Tests   claude pass, codex fail (2)");
        assert!(screen(&mut app, 80, 24).contains("Own check"));

        // First Esc switches from finish view to agent logs.
        press(&mut app, KeyCode::Esc);
        let logs = screen(&mut app, 80, 24);
        assert!(
            logs.contains("I worked on a.") && !logs.contains("Own check"),
            "{logs}"
        );

        // Second Esc switches back from logs to the finish view.
        press(&mut app, KeyCode::Esc);
        let back = screen(&mut app, 80, 24);
        assert!(
            back.contains("Own check") && back.contains("What is different"),
            "{back}"
        );
    }

    #[test]
    fn long_agent_names_do_not_merge_or_clip_at_80x24() {
        let mut app = app_with(
            Theme {
                motion: false,
                ..Theme::default()
            },
            &["claude-sonnet", "codex-preview"],
            true,
        );
        app.finished(outcome("claude-sonnet", true));
        app.finished(outcome("codex-preview", true));
        let cells = vec![
            CrossCell {
                tests: 0,
                code: 0,
                result: "pass".into(),
                failed: false,
                detail: String::new(),
            },
            CrossCell {
                tests: 0,
                code: 1,
                result: "fail".into(),
                failed: true,
                detail: "limit zero".into(),
            },
            CrossCell {
                tests: 1,
                code: 0,
                result: "pass".into(),
                failed: false,
                detail: String::new(),
            },
            CrossCell {
                tests: 1,
                code: 1,
                result: "pass".into(),
                failed: false,
                detail: String::new(),
            },
        ];
        app.crossed_cells("table", cells, false, true);
        app.decided("Tests   both pass");
        let text = screen(&mut app, 80, 24);
        assert!(!text.contains("claude-sonnetpass"), "{text}");
        assert!(!text.contains("codex-previewpass"), "{text}");
        assert!(text.contains("claude-sonnet  pass"), "{text}");
        assert!(
            text.contains("(a: apply") && text.contains("claude-sonnet)."),
            "{text}"
        );
        assert!(!text.contains("testspass"), "{text}");
    }

    #[test]
    fn ctrl_modifiers_do_not_apply_or_approve() {
        let mut app = app();
        let mut reply = ask(&mut app, "claude", "Run npm install");
        screen(&mut app, 80, 24);
        let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert_eq!(app.key(ctrl_y), Action::Nothing);
        assert!(reply.try_recv().is_err());

        app.finished(outcome("claude", true));
        app.finished(outcome("codex", true));
        let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(app.key(ctrl_a), Action::Nothing);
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
        assert!(
            text.contains("(o_o)?") && text.contains("codex: asks you"),
            "{text}"
        );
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
        let mut app = app_with(
            Theme {
                motion: false,
                ..Theme::default()
            },
            &["claude", "codex"],
            true,
        );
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

        // With one result, the finish view offers "a" only for the agent that has it.
        app.finished(outcome("codex", true));
        let text = screen(&mut app, 80, 24);
        assert!(text.contains("apply one (a)"), "{text}");
        assert!(!text.contains("a: apply"), "{text}");
        press(&mut app, KeyCode::Tab);
        assert!(screen(&mut app, 80, 24).contains("a: apply codex"));
    }

    #[test]
    fn says_if_there_is_nothing_to_apply_at_80x24_with_motion_on() {
        let mut app = app();
        app.finished(Outcome::new("claude".into()));
        app.finished(Outcome::new("codex".into()));
        app.decided("Tests   claude no result, codex no result");
        assert!(app.is_revealing());
        app.on_tick(Instant::now() + Duration::from_secs(2));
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
        let mut app = app_with(
            Theme {
                motion: false,
                ..Theme::default()
            },
            &["claude", "codex"],
            true,
        );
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
    fn the_help_page_covers_everything_and_blocks_other_keys_with_motion_on() {
        let mut app = app();
        let mut reply = ask(&mut app, "claude", "Run npm install");
        screen(&mut app, 80, 24);
        press(&mut app, KeyCode::Char('?'));
        let text = screen(&mut app, 80, 24);
        for part in ["All keys", "cross-tests", "q, then q", "Esc close"] {
            assert!(text.contains(part), "{part} is not in\n{text}");
        }
        assert!(!text.contains("Run npm install"));
        press(&mut app, KeyCode::Char('y'));
        assert!(reply.try_recv().is_err());
        press(&mut app, KeyCode::Esc);
        assert!(screen(&mut app, 80, 24).contains("Run npm install"));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(reply.try_recv(), Ok(true));

        app.finished(outcome("claude", true));
        app.finished(outcome("codex", true));
        app.decided("Tests   pass");
        // First key during reveal skips the reveal and does not open help or apply.
        assert_eq!(press(&mut app, KeyCode::Char('?')), Action::Nothing);
        assert!(!app.is_revealing());
        assert!(!screen(&mut app, 80, 24).contains("All keys"));

        // Now `?` opens help and blocks `a`.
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
            let draw = |frame: &mut Frame| {
                draw_page(frame, "DEMO", &page, "Enter close", Theme::default())
            };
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
