//! The home screen of an interactive session: prompt box, summary, `/` list, `/agents`, `/ask`,
//! `/setup`, and first start.
//!
//! `Home` never touches the real terminal or git, so the tests can drive it directly.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use super::screen::{Page, draw_page, is_ctrl_c, scroll_lines, wrap};
use super::style::{Theme, TwinState};
use crate::agent;

/// How long a summary must be visible before `r` can start work that uses credits.
/// This stops fast pasted text from a terminal without bracketed paste.
pub const START_DELAY: Duration = Duration::from_millis(300);

const HELP_TITLE: &str = "All keys";
const HELP_FOOTER: &str = "Esc close   ↑↓ scroll";
const HELP: &str = "
  Type a task and press Enter to see a summary.
  Enter never starts a race. Only r on the summary starts it.

  Keys in the prompt box:
  Enter          show the summary, or run a / command
  /              open commands: demo, ask, stats, agents, setup, help, quit
  @              choose agents for this session (when the box is empty)
  Up / Down      bring back old tasks (or move in the / list)
  Tab            complete a / command (or switch agent in /ask)
  Esc            clear a / command, leave /ask, or close a page
  ?              open this page (when the box is empty)
  Ctrl+C         quit twinpatch

  A paste only puts text into the prompt box. It never starts anything.
";

struct SlashCommand {
    name: &'static str,
    description: &'static str,
}

const COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "demo",
        description: "a race with two fake agents, no credits",
    },
    SlashCommand {
        name: "ask",
        description: "one agent, one prompt, in a safe copy",
    },
    SlashCommand {
        name: "stats",
        description: "how often each agent won",
    },
    SlashCommand {
        name: "agents",
        description: "pick the two agents for this session",
    },
    SlashCommand {
        name: "setup",
        description: "check this computer and twinpatch.toml",
    },
    SlashCommand {
        name: "help",
        description: "all keys and commands",
    },
    SlashCommand {
        name: "quit",
        description: "leave twinpatch",
    },
];

/// One known agent from settings, for `/agents` and `/ask`.
#[derive(Clone, Debug)]
pub struct AgentChoice {
    pub name: String,
    pub command: String,
}

/// Everything the home screen needs to show the project, score, setup and summary.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub theme: Theme,
    /// Text on the right of the top line, for example "my-shop   main   clean".
    pub header_right: String,
    /// Optional status line under the tagline, for example outside a git project.
    pub notice: Option<String>,
    /// The two agents for this session.
    pub active_agents: Option<[String; 2]>,
    /// All known agents in `twinpatch.toml` (plus defaults).
    pub all_agents: Vec<AgentChoice>,
    /// For example "claude won   1m 40s   yesterday".
    pub last_race: Option<String>,
    /// For example "claude 6     codex 3     9 races here, only a hint".
    pub score: Option<String>,
    /// History line shown on the summary screen.
    pub advice: String,
    /// Details for the summary screen. `None` if a race cannot start right now.
    pub race: Option<RaceInfo>,
    /// Why a race or ask cannot start right now, for example uncommitted changes.
    pub blocked: Option<String>,
    /// Text for `/stats` in this project (`None` outside a git project).
    pub stats_project: Option<String>,
    /// Text for `/stats` across all projects.
    pub stats_all: String,
    /// Full text for `/setup`.
    pub setup_report: String,
    /// Short computer check lines for the first-start screen.
    pub computer_lines: Vec<String>,
    /// Full suggested `twinpatch.toml` when no file exists in a git project.
    pub suggested_config: Option<String>,
    /// Short preview of the suggested `twinpatch.toml` for first start.
    pub suggested_preview: Vec<String>,
    /// True when opening in a git project without `twinpatch.toml`.
    pub needs_first_start: bool,
}

/// What will run if the user starts a race.
#[derive(Clone, Debug)]
pub struct RaceInfo {
    /// Names and commands of the two agents, cleaned of control codes.
    pub agents: [(String, String); 2],
    /// Folders that twinpatch copies instead of running setup, if any.
    pub copy: Vec<String>,
    pub setup: Option<String>,
    pub check: Option<String>,
}

/// What the session loop must do after a key or paste.
#[derive(Debug, PartialEq)]
pub enum HomeAction {
    Nothing,
    Race(String),
    Ask { agent: String, prompt: String },
    SetAgents([String; 2]),
    WriteConfig,
    Demo,
    Quit,
}

enum View {
    FirstStart {
        scroll: usize,
    },
    FullConfig(Page),
    Prompt,
    Summary {
        task: String,
        opened: Instant,
        scroll: usize,
    },
    AskSummary {
        agent_index: usize,
        prompt: String,
        opened: Instant,
        scroll: usize,
    },
    Agents {
        cursor: usize,
        first: usize,
        second: usize,
    },
    Setup(Page),
    Stats {
        page: Page,
        only_project: bool,
    },
}

pub struct Home {
    context: Context,
    view: View,
    help: Option<Page>,
    /// When `Some(index)`, the prompt box is collecting a prompt for `/ask`.
    ask_agent: Option<usize>,
    input: String,
    /// Character index inside `input` (`0..=input.chars().count()`).
    cursor: usize,
    slash_selected: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    draft: String,
    /// One line about the last race, ask or demo. Stays until replaced.
    result_line: Option<String>,
    /// Short feedback for the last key. Clears on the next key.
    message: String,
}

impl Home {
    pub fn new(context: Context, initial_history: Vec<String>) -> Self {
        let view = if context.needs_first_start {
            View::FirstStart { scroll: 0 }
        } else {
            View::Prompt
        };
        Self {
            context,
            view,
            help: None,
            ask_agent: None,
            input: String::new(),
            cursor: 0,
            slash_selected: 0,
            history: initial_history,
            history_pos: None,
            draft: String::new(),
            result_line: None,
            message: String::new(),
        }
    }

    pub fn update_context(&mut self, context: Context) {
        self.context = context;
        if matches!(self.view, View::Setup(_)) {
            self.view = View::Setup(Page::new("Setup", &self.context.setup_report));
        }
    }

    pub fn leave_first_start(&mut self) {
        if matches!(self.view, View::FirstStart { .. } | View::FullConfig(_)) {
            self.view = View::Prompt;
        }
    }

    pub fn set_result(&mut self, line: impl Into<String>) {
        self.result_line = Some(agent::one_line(&line.into()));
    }

    /// Re-opens the race summary with refreshed settings and a fresh `START_DELAY` timer.
    pub fn reopen_race_summary(&mut self, task: String, notice: String, now: Instant) {
        self.input = task.clone();
        self.cursor = self.input.chars().count();
        self.history_pos = None;
        self.view = View::Summary {
            task,
            opened: now,
            scroll: 0,
        };
        self.message = agent::one_line(&notice);
    }

    /// Re-opens the `/ask` summary with refreshed settings and a fresh `START_DELAY` timer.
    pub fn reopen_ask_summary(
        &mut self,
        agent_name: &str,
        prompt: String,
        notice: String,
        now: Instant,
    ) {
        let agent_index = self
            .context
            .all_agents
            .iter()
            .position(|agent| agent.name == agent_name)
            .unwrap_or_else(|| self.default_ask_agent_index());
        self.ask_agent = Some(agent_index);
        self.input = prompt.clone();
        self.cursor = self.input.chars().count();
        self.history_pos = None;
        self.view = View::AskSummary {
            agent_index,
            prompt,
            opened: now,
            scroll: 0,
        };
        self.message = agent::one_line(&notice);
    }

    /// Formats the one-line result after applying one agent's patch, with the chosen twin.
    pub fn set_chosen_result(&mut self, agent_index: usize, name: &str, note: Option<&str>) {
        let twin = self.context.theme.twin(agent_index, TwinState::Chosen);
        let prefix = if twin.is_empty() {
            String::new()
        } else {
            format!("{twin} ")
        };
        let extra = note
            .map(|n| format!(" ({})", agent::one_line(n)))
            .unwrap_or_default();
        self.set_result(format!(
            "{prefix}chosen: {name} is in your files, not committed. See git diff.{extra}"
        ));
    }

    pub fn key(&mut self, key: KeyEvent) -> HomeAction {
        self.key_at(key, Instant::now())
    }

    pub fn key_at(&mut self, key: KeyEvent, now: Instant) -> HomeAction {
        if is_ctrl_c(key) {
            return HomeAction::Quit;
        }
        self.message.clear();

        if let Some(page) = &mut self.help {
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') => {
                    self.help = None;
                    match &mut self.view {
                        View::Summary { opened, .. } | View::AskSummary { opened, .. } => {
                            *opened = now;
                        }
                        _ => {}
                    }
                }
                other => page.scroll(scroll_lines(other)),
            }
            return HomeAction::Nothing;
        }

        match &self.view {
            View::FirstStart { .. } => self.first_start_key(key),
            View::FullConfig(_) => self.full_config_key(key),
            View::Prompt => self.prompt_key(key, now),
            View::Summary { .. } => self.summary_key(key, now),
            View::AskSummary { .. } => self.ask_summary_key(key, now),
            View::Agents { .. } => self.agents_key(key),
            View::Setup(_) => self.setup_key(key),
            View::Stats { .. } => self.stats_key(key),
        }
    }

    /// A paste only puts single-line text into the prompt box. It never starts anything.
    pub fn paste(&mut self, text: &str) -> HomeAction {
        if self.help.is_some() || !matches!(self.view, View::Prompt) {
            return HomeAction::Nothing;
        }
        let flattened = text.replace("\r\n", " ").replace(['\r', '\n', '\t'], " ");
        let clean = agent::clean(&flattened);
        if !clean.is_empty() {
            self.insert_str(&clean);
        }
        HomeAction::Nothing
    }

    fn first_start_key(&mut self, key: KeyEvent) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        match key.code {
            KeyCode::Char('d') => return HomeAction::Demo,
            KeyCode::Char('w') if self.context.suggested_config.is_some() => {
                return HomeAction::WriteConfig;
            }
            KeyCode::Char('e') => {
                if let Some(full) = &self.context.suggested_config {
                    self.view = View::FullConfig(Page::new("Suggested twinpatch.toml", full));
                }
            }
            KeyCode::Esc => {
                self.view = View::Prompt;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            other => {
                if let View::FirstStart { scroll } = &mut self.view {
                    *scroll = scroll.saturating_add_signed(scroll_lines(other));
                }
            }
        }
        HomeAction::Nothing
    }

    fn full_config_key(&mut self, key: KeyEvent) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('e') => {
                self.view = View::FirstStart { scroll: 0 };
            }
            KeyCode::Char('w') if self.context.suggested_config.is_some() => {
                return HomeAction::WriteConfig;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            other => {
                if let View::FullConfig(page) = &mut self.view {
                    page.scroll(scroll_lines(other));
                }
            }
        }
        HomeAction::Nothing
    }

    fn prompt_key(&mut self, key: KeyEvent, now: Instant) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        let slash = self.slash_open();
        match key.code {
            KeyCode::Enter => {
                if slash {
                    return self.run_slash_command(now);
                }
                let text = agent::one_line(&self.input).trim().to_string();
                if text.is_empty() {
                    return HomeAction::Nothing;
                }
                if let Some(agent_index) = self.ask_agent {
                    self.view = View::AskSummary {
                        agent_index,
                        prompt: text,
                        opened: now,
                        scroll: 0,
                    };
                } else {
                    self.view = View::Summary {
                        task: text,
                        opened: now,
                        scroll: 0,
                    };
                }
            }
            KeyCode::Esc => {
                if slash || self.ask_agent.take().is_some() {
                    self.clear_input();
                }
            }
            KeyCode::Tab if slash => {
                let matches = self.filtered_commands();
                if let Some(command) = matches.get(self.slash_selected) {
                    self.input = format!("/{}", command.name);
                    self.cursor = self.input.chars().count();
                    self.slash_selected = 0;
                }
            }
            KeyCode::Tab if self.ask_agent.is_some() && !self.context.all_agents.is_empty() => {
                if let Some(index) = &mut self.ask_agent {
                    *index = (*index + 1) % self.context.all_agents.len();
                }
            }
            KeyCode::Up => {
                if slash {
                    self.slash_selected = self.slash_selected.saturating_sub(1);
                } else {
                    self.history_up();
                }
            }
            KeyCode::Down => {
                if slash {
                    let max = self.filtered_commands().len().saturating_sub(1);
                    self.slash_selected = (self.slash_selected + 1).min(max);
                } else {
                    self.history_down();
                }
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                let len = self.input.chars().count();
                self.cursor = (self.cursor + 1).min(len);
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.chars().count(),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    let start = byte_index(&self.input, self.cursor);
                    if let Some(ch) = self.input[start..].chars().next() {
                        self.input.drain(start..start + ch.len_utf8());
                    }
                    self.history_pos = None;
                    self.slash_selected = 0;
                }
            }
            KeyCode::Delete => {
                let start = byte_index(&self.input, self.cursor);
                if let Some(ch) = self.input[start..].chars().next() {
                    self.input.drain(start..start + ch.len_utf8());
                    self.history_pos = None;
                    self.slash_selected = 0;
                }
            }
            KeyCode::Char('?') if self.input.is_empty() => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            KeyCode::Char('@') if self.input.is_empty() && self.ask_agent.is_none() => {
                self.open_agents();
            }
            KeyCode::Char(ch) => {
                let clean = agent::one_line(&ch.to_string());
                if !clean.is_empty() {
                    self.insert_str(&clean);
                }
            }
            _ => {}
        }
        HomeAction::Nothing
    }

    fn summary_key(&mut self, key: KeyEvent, now: Instant) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        match key.code {
            KeyCode::Esc => {
                self.view = View::Prompt;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            KeyCode::Char('r') => {
                if self.context.blocked.is_some() || self.context.race.is_none() {
                    return HomeAction::Nothing;
                }
                if let View::Summary { task, opened, .. } = &self.view
                    && now.saturating_duration_since(*opened) >= START_DELAY
                {
                    let task = task.clone();
                    self.remember_task(&task);
                    self.view = View::Prompt;
                    return HomeAction::Race(task);
                }
            }
            // Enter on the summary deliberately does nothing.
            KeyCode::Enter => {}
            other => {
                if let View::Summary { scroll, .. } = &mut self.view {
                    *scroll = scroll.saturating_add_signed(scroll_lines(other));
                }
            }
        }
        HomeAction::Nothing
    }

    fn ask_summary_key(&mut self, key: KeyEvent, now: Instant) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        match key.code {
            KeyCode::Esc => {
                self.view = View::Prompt;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            KeyCode::Tab if !self.context.all_agents.is_empty() => {
                if let View::AskSummary { agent_index, .. } = &mut self.view {
                    *agent_index = (*agent_index + 1) % self.context.all_agents.len();
                    self.ask_agent = Some(*agent_index);
                }
            }
            KeyCode::Char('r') => {
                if self.context.blocked.is_some() {
                    return HomeAction::Nothing;
                }
                if let View::AskSummary {
                    agent_index,
                    prompt,
                    opened,
                    ..
                } = &self.view
                    && now.saturating_duration_since(*opened) >= START_DELAY
                    && let Some(agent) = self.context.all_agents.get(*agent_index)
                {
                    let agent = agent.name.clone();
                    let prompt = prompt.clone();
                    self.ask_agent = None;
                    self.clear_input();
                    self.view = View::Prompt;
                    return HomeAction::Ask { agent, prompt };
                }
            }
            KeyCode::Enter => {}
            other => {
                if let View::AskSummary { scroll, .. } = &mut self.view {
                    *scroll = scroll.saturating_add_signed(scroll_lines(other));
                }
            }
        }
        HomeAction::Nothing
    }

    fn open_agents(&mut self) {
        if self.context.all_agents.len() < 2 {
            self.message = "A race needs at least two agents in twinpatch.toml.".into();
            return;
        }
        let find = |name: &str| {
            self.context
                .all_agents
                .iter()
                .position(|agent| agent.name == name)
        };
        let (first, second) = match &self.context.active_agents {
            Some([a, b]) => (find(a).unwrap_or(0), find(b).unwrap_or(1)),
            None => (0, 1),
        };
        let second = if second == first {
            (first + 1) % self.context.all_agents.len()
        } else {
            second
        };
        self.view = View::Agents {
            cursor: first,
            first,
            second,
        };
    }

    fn agents_key(&mut self, key: KeyEvent) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        let len = self.context.all_agents.len();
        if len < 2 {
            self.view = View::Prompt;
            return HomeAction::Nothing;
        }
        let View::Agents {
            ref mut cursor,
            ref mut first,
            ref mut second,
        } = self.view
        else {
            return HomeAction::Nothing;
        };
        match key.code {
            KeyCode::Esc => {
                self.view = View::Prompt;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            KeyCode::Up => *cursor = cursor.saturating_sub(1),
            KeyCode::Down => *cursor = (*cursor + 1).min(len - 1),
            KeyCode::Char('1') => {
                if *cursor == *second {
                    std::mem::swap(first, second);
                } else {
                    *first = *cursor;
                }
            }
            KeyCode::Char('2') => {
                if *cursor == *first {
                    std::mem::swap(first, second);
                } else {
                    *second = *cursor;
                }
            }
            KeyCode::Char('s') => std::mem::swap(first, second),
            KeyCode::Enter => {
                let names = [
                    self.context.all_agents[*first].name.clone(),
                    self.context.all_agents[*second].name.clone(),
                ];
                self.view = View::Prompt;
                return HomeAction::SetAgents(names);
            }
            _ => {}
        }
        HomeAction::Nothing
    }

    fn setup_key(&mut self, key: KeyEvent) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.view = View::Prompt;
            }
            KeyCode::Char('w') if self.context.suggested_config.is_some() => {
                return HomeAction::WriteConfig;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            other => {
                if let View::Setup(page) = &mut self.view {
                    page.scroll(scroll_lines(other));
                }
            }
        }
        HomeAction::Nothing
    }

    fn stats_key(&mut self, key: KeyEvent) -> HomeAction {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return HomeAction::Nothing;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.view = View::Prompt;
            }
            KeyCode::Char('?') => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
            }
            KeyCode::Char('p') if self.context.stats_project.is_some() => {
                if let View::Stats { only_project, .. } = self.view {
                    self.open_stats(!only_project);
                }
            }
            other => {
                if let View::Stats { page, .. } = &mut self.view {
                    page.scroll(scroll_lines(other));
                }
            }
        }
        HomeAction::Nothing
    }

    fn open_stats(&mut self, only_project: bool) {
        let (title, text) = match (only_project, &self.context.stats_project) {
            (true, Some(text)) => ("Statistics (this project)", text.as_str()),
            _ => ("Statistics (all projects)", self.context.stats_all.as_str()),
        };
        let only_project = only_project && self.context.stats_project.is_some();
        self.view = View::Stats {
            page: Page::new(title, text),
            only_project,
        };
    }

    fn run_slash_command(&mut self, now: Instant) -> HomeAction {
        let matches = self.filtered_commands();
        let Some(command) = matches.get(self.slash_selected).copied() else {
            self.message = format!("No command {}", agent::one_line(&self.input));
            return HomeAction::Nothing;
        };
        let arg = self.slash_arg();
        self.clear_input();
        match command.name {
            "demo" => HomeAction::Demo,
            "ask" => {
                if self.context.all_agents.is_empty() {
                    self.message = "No agents configured.".into();
                    return HomeAction::Nothing;
                }
                let default_idx = self.default_ask_agent_index();
                if arg.is_empty() {
                    self.ask_agent = Some(default_idx);
                } else {
                    self.ask_agent = Some(default_idx);
                    self.input = arg.clone();
                    self.cursor = self.input.chars().count();
                    self.view = View::AskSummary {
                        agent_index: default_idx,
                        prompt: arg,
                        opened: now,
                        scroll: 0,
                    };
                }
                HomeAction::Nothing
            }
            "stats" => {
                let only_project = self.context.stats_project.is_some();
                self.open_stats(only_project);
                HomeAction::Nothing
            }
            "agents" => {
                self.open_agents();
                HomeAction::Nothing
            }
            "setup" => {
                self.view = View::Setup(Page::new("Setup", &self.context.setup_report));
                HomeAction::Nothing
            }
            "help" => {
                self.help = Some(Page::new(HELP_TITLE, HELP));
                HomeAction::Nothing
            }
            "quit" => HomeAction::Quit,
            _ => HomeAction::Nothing,
        }
    }

    fn default_ask_agent_index(&self) -> usize {
        if let Some([first, _]) = &self.context.active_agents
            && let Some(pos) = self
                .context
                .all_agents
                .iter()
                .position(|agent| agent.name == *first)
        {
            return pos;
        }
        0
    }

    fn insert_str(&mut self, text: &str) {
        let start = byte_index(&self.input, self.cursor);
        self.input.insert_str(start, text);
        self.cursor += text.chars().count();
        self.history_pos = None;
        self.slash_selected = 0;
    }

    fn clear_input(&mut self) {
        self.input.clear();
        self.cursor = 0;
        self.history_pos = None;
        self.slash_selected = 0;
    }

    fn remember_task(&mut self, task: &str) {
        let clean = agent::one_line(task).trim().to_string();
        if !clean.is_empty() && self.history.last() != Some(&clean) {
            self.history.push(clean);
        }
        self.draft.clear();
        self.clear_input();
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_pos {
            None => {
                self.draft = self.input.clone();
                self.history.len() - 1
            }
            Some(index) => index.saturating_sub(1),
        };
        self.history_pos = Some(next);
        self.input = self.history[next].clone();
        self.cursor = self.input.chars().count();
    }

    fn history_down(&mut self) {
        let Some(index) = self.history_pos else {
            return;
        };
        if index + 1 < self.history.len() {
            let next = index + 1;
            self.history_pos = Some(next);
            self.input = self.history[next].clone();
        } else {
            self.history_pos = None;
            self.input = std::mem::take(&mut self.draft);
        }
        self.cursor = self.input.chars().count();
    }

    fn slash_open(&self) -> bool {
        self.ask_agent.is_none() && self.input.starts_with('/')
    }

    fn slash_query(&self) -> String {
        let rest = self.input.strip_prefix('/').unwrap_or("");
        rest.split_whitespace().next().unwrap_or("").to_lowercase()
    }

    fn slash_arg(&self) -> String {
        let rest = self.input.strip_prefix('/').unwrap_or("").trim_start();
        match rest.split_once(char::is_whitespace) {
            Some((_, arg)) => agent::one_line(arg).trim().to_string(),
            None => String::new(),
        }
    }

    fn filtered_commands(&self) -> Vec<&'static SlashCommand> {
        let query = self.slash_query();
        if query.is_empty() {
            return COMMANDS.iter().collect();
        }
        let mut prefix: Vec<&SlashCommand> = COMMANDS
            .iter()
            .filter(|cmd| cmd.name.starts_with(&query))
            .collect();
        let rest = COMMANDS
            .iter()
            .filter(|cmd| !cmd.name.starts_with(&query) && cmd.name.contains(&query));
        prefix.extend(rest);
        prefix
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let theme = self.context.theme;
        if let Some(page) = &self.help {
            return draw_page(frame, &self.context.header_right, page, HELP_FOOTER, theme);
        }
        match &self.view {
            View::FirstStart { .. } => self.draw_first_start(frame),
            View::FullConfig(page) => {
                let footer = "w write the file   ↑↓ scroll   Esc back";
                draw_page(frame, &self.context.header_right, page, footer, theme);
            }
            View::Setup(page) => {
                let footer = if self.context.suggested_config.is_some() {
                    "w write twinpatch.toml   ↑↓ scroll   Esc close"
                } else {
                    "↑↓ scroll   Esc close"
                };
                draw_page(frame, &self.context.header_right, page, footer, theme);
            }
            View::Stats { page, only_project } => {
                let footer = match (self.context.stats_project.is_some(), *only_project) {
                    (true, true) => "p all projects   ↑↓ scroll   Esc close",
                    (true, false) => "p this project   ↑↓ scroll   Esc close",
                    (false, _) => "↑↓ scroll   Esc close",
                };
                draw_page(frame, &self.context.header_right, page, footer, theme);
            }
            View::Agents { .. } => self.draw_agents(frame),
            View::Summary { .. } => self.draw_summary(frame),
            View::AskSummary { .. } => self.draw_ask_summary(frame),
            View::Prompt => self.draw_prompt(frame),
        }
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let left = format!(" twinpatch {}", env!("CARGO_PKG_VERSION"));
        let right = format!("{} ", self.context.header_right);
        let width = usize::from(area.width);
        let left_width = Span::from(left.as_str()).width();
        let right_width = Span::from(right.as_str()).width();
        let line = if left_width + right_width < width {
            let gap = " ".repeat(width - left_width - right_width);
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

    fn draw_first_start(&mut self, frame: &mut Frame) {
        let View::FirstStart { scroll } = self.view else {
            return;
        };
        let area = frame.area();
        let [header, body, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_header(frame, header);

        let width = usize::from(body.width).saturating_sub(4);
        let mut lines = vec![
            Line::from(""),
            Line::from("   This project has no twinpatch.toml yet.").bold(),
            Line::from(""),
            Line::from("   Suggested file. Nothing is written before you press w."),
            Line::from(""),
        ];
        for line in &self.context.suggested_preview {
            for part in wrap(line, width.saturating_sub(2)) {
                lines.push(Line::from(format!("     {part}")));
            }
        }
        if !self.context.computer_lines.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from("   This computer").bold());
            for line in &self.context.computer_lines {
                for part in wrap(line, width.saturating_sub(2)) {
                    lines.push(Line::from(format!("     {part}")));
                }
            }
        }
        lines.push(Line::from(""));
        for text in [
            "New here? The demo shows a full race in 30 seconds.",
            "It needs no sign-in and uses no credits.",
        ] {
            for part in wrap(text, width) {
                lines.push(Line::from(format!("   {part}")));
            }
        }

        let height = usize::from(body.height);
        let clamped = scroll.min(lines.len().saturating_sub(height));
        if let View::FirstStart { scroll } = &mut self.view {
            *scroll = clamped;
        }
        let visible: Vec<Line> = lines.into_iter().skip(clamped).take(height).collect();
        frame.render_widget(Paragraph::new(visible), body);

        let footer = "  d start the demo   w write the file   e full file   Esc skip   ? help";
        frame.render_widget(Line::from(footer).dim(), footer_area);
    }

    fn draw_agents(&self, frame: &mut Frame) {
        let View::Agents {
            cursor,
            first,
            second,
        } = self.view
        else {
            return;
        };
        let theme = self.context.theme;
        let area = frame.area();
        let [header, body, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_header(frame, header);

        let mut lines = vec![
            Line::from(""),
            Line::from("   Choose two agents for this session").bold(),
            Line::from("   twinpatch.toml does not change.").dim(),
            Line::from(""),
        ];

        for (index, agent) in self.context.all_agents.iter().enumerate() {
            let selected = index == cursor;
            let mark = if selected { "> " } else { "  " };
            let (role_tag, role_style, twin) = if index == first {
                (
                    "[1]",
                    theme.agent_style(0).add_modifier(Modifier::BOLD),
                    theme.twin(0, TwinState::Ready),
                )
            } else if index == second {
                (
                    "[2]",
                    theme.agent_style(1).add_modifier(Modifier::BOLD),
                    theme.twin(1, TwinState::Ready),
                )
            } else {
                ("   ", ratatui::style::Style::new(), "")
            };
            let twin_part = if twin.is_empty() {
                String::new()
            } else {
                format!("{twin} ")
            };
            let cmd_space = usize::from(body.width).saturating_sub(32);
            let cmd = truncate_line(&agent.command, cmd_space);
            lines.push(Line::from(vec![
                Span::from("   "),
                Span::styled(mark, theme.accent_style().add_modifier(Modifier::BOLD)),
                Span::styled(format!("{role_tag} "), role_style),
                Span::styled(twin_part, role_style),
                Span::styled(format!("{:<12}", agent.name), role_style),
                Span::from(cmd).dim(),
            ]));
        }

        frame.render_widget(Paragraph::new(lines), body);

        let footer = "  1 first   2 second   s swap   Enter apply   Esc cancel";
        frame.render_widget(Line::from(footer).dim(), footer_area);
    }

    fn draw_prompt(&mut self, frame: &mut Frame) {
        let theme = self.context.theme;
        let area = frame.area();
        let slash = self.slash_open();
        let commands = if slash {
            self.filtered_commands()
        } else {
            Vec::new()
        };
        let list_height = if slash {
            (commands.len().max(1) as u16).saturating_add(2)
        } else {
            0
        };
        let status_line = if !self.message.is_empty() {
            Some((self.message.as_str(), true))
        } else {
            self.result_line.as_deref().map(|line| (line, false))
        };
        let status_height = u16::from(status_line.is_some() && !slash);

        let [
            header,
            body,
            list_area,
            status_area,
            prompt_area,
            footer_area,
        ] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(list_height),
            Constraint::Length(status_height),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_header(frame, header);

        // Hero + active agents + project history with calm spacing.
        let mut lines = Vec::new();
        let pad = if body.height >= 12 { 2 } else { 0 };
        for _ in 0..pad {
            lines.push(Line::from(""));
        }
        let body_width = usize::from(body.width).saturating_sub(4);
        for part in wrap("Two agents. One task. Keep the better patch.", body_width) {
            lines.push(Line::from(format!("   {part}")).bold());
        }
        if let Some(notice) = &self.context.notice {
            lines.push(Line::from(""));
            for part in wrap(notice, body_width) {
                lines.push(Line::from(format!("   {part}")));
            }
        }
        if !slash {
            lines.push(Line::from(""));
            if let Some([first, second]) = &self.context.active_agents {
                let t0 = theme.twin(0, TwinState::Ready);
                let t1 = theme.twin(1, TwinState::Ready);
                let label0 = if t0.is_empty() {
                    first.clone()
                } else {
                    format!("{t0} {first}")
                };
                let label1 = if t1.is_empty() {
                    second.clone()
                } else {
                    format!("{t1} {second}")
                };
                lines.push(Line::from(vec![
                    Span::from("   Agents      "),
                    Span::styled(label0, theme.agent_style(0)),
                    Span::from("   "),
                    Span::styled(label1, theme.agent_style(1)),
                    Span::from("   ready").dim(),
                ]));
            }
            match (&self.context.last_race, &self.context.score) {
                (Some(last), Some(score)) => {
                    for part in wrap(&format!("Last race   {last}"), body_width) {
                        lines.push(Line::from(format!("   {part}")));
                    }
                    for part in wrap(&format!("Score       {score}"), body_width) {
                        lines.push(Line::from(format!("   {part}")));
                    }
                }
                _ => {
                    lines.push(Line::from("   No race yet. Try /demo.").dim());
                }
            }
        }
        frame.render_widget(Paragraph::new(lines), body);

        let margin = if area.width >= 20 { 2 } else { 0 };
        if slash && list_area.height >= 3 {
            let max_width = list_area.width.saturating_sub(margin * 2);
            let box_width = 58.min(max_width);
            let box_area = Rect {
                x: list_area.x.saturating_add(margin),
                y: list_area.y,
                width: box_width,
                height: list_area.height,
            };
            let block = Block::bordered().title(" commands ");
            let inside = block.inner(box_area);
            frame.render_widget(block, box_area);
            let selected = self.slash_selected.min(commands.len().saturating_sub(1));
            let rows: Vec<Line> = if commands.is_empty() {
                let typed = agent::one_line(&self.input);
                vec![Line::from(format!(" No command {typed}")).dim()]
            } else {
                commands
                    .iter()
                    .enumerate()
                    .map(|(index, cmd)| {
                        let mark = if index == selected { '>' } else { ' ' };
                        let text = format!(" {mark} {:<8} {}", cmd.name, cmd.description);
                        if index == selected {
                            Line::from(text)
                                .style(theme.accent_style().add_modifier(Modifier::BOLD))
                        } else {
                            Line::from(text)
                        }
                    })
                    .collect()
            };
            frame.render_widget(Paragraph::new(rows), inside);
        }

        if let Some((text, is_warning)) = status_line
            && status_area.height > 0
        {
            let shown = format!("   {text}");
            let line = if is_warning {
                Line::from(shown).style(theme.accent_style())
            } else {
                Line::from(shown)
            };
            frame.render_widget(line, status_area);
        }

        let prompt_prefix = match self.ask_agent {
            Some(idx) => {
                let name = self
                    .context
                    .all_agents
                    .get(idx)
                    .map(|a| a.name.as_str())
                    .unwrap_or("agent");
                format!(" ask {name} > ")
            }
            None => " > ".into(),
        };
        self.draw_prompt_box(
            frame,
            prompt_area,
            margin,
            &prompt_prefix,
            &self.input,
            Some(self.cursor),
        );

        let footer = if slash {
            "  Enter open   ↑↓ select   Tab complete   Esc close"
        } else if self.ask_agent.is_some() {
            "  Enter summary   Tab switch agent   Esc cancel   ? help"
        } else {
            "  Enter summary   / commands   @ agents   ↑ old tasks   ? help"
        };
        frame.render_widget(Line::from(footer).dim(), footer_area);
    }

    fn draw_summary(&mut self, frame: &mut Frame) {
        let View::Summary { task, scroll, .. } = &self.view else {
            return;
        };
        let (task, current_scroll) = (task.clone(), *scroll);
        let theme = self.context.theme;
        let area = frame.area();
        let show_box = area.height >= 16;
        let [header, body, prompt_area, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(if show_box { 3 } else { 0 }),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_header(frame, header);

        let width = usize::from(body.width).saturating_sub(4);
        let mut lines = Vec::new();
        lines.push(Line::from(""));
        lines.push(Line::from("   Before the race starts").bold());
        lines.push(Line::from(""));
        push_labeled(&mut lines, "Task", &task, width);
        if let Some(race) = &self.context.race {
            let [(a_name, a_cmd), (b_name, b_cmd)] = &race.agents;
            let t0 = theme.twin(0, TwinState::Ready);
            let t1 = theme.twin(1, TwinState::Ready);
            let label0 = if t0.is_empty() {
                format!("{a_name}: {a_cmd}")
            } else {
                format!("{t0} {a_name}: {a_cmd}")
            };
            let label1 = if t1.is_empty() {
                format!("{b_name}: {b_cmd}")
            } else {
                format!("{t1} {b_name}: {b_cmd}")
            };
            push_labeled_styled(&mut lines, "Agents", &label0, width, theme.agent_style(0));
            push_labeled_styled(&mut lines, "", &label1, width, theme.agent_style(1));
            if !race.copy.is_empty() {
                push_labeled(
                    &mut lines,
                    "Copy",
                    &format!(
                        "{} (instead of setup, if the disk can do it)",
                        race.copy.join(", ")
                    ),
                    width,
                );
            }
            push_labeled(
                &mut lines,
                "Setup",
                race.setup.as_deref().unwrap_or("not set"),
                width,
            );
            push_labeled(
                &mut lines,
                "Check",
                race.check
                    .as_deref()
                    .unwrap_or("not set. You compare only the diffs."),
                width,
            );
            push_labeled(
                &mut lines,
                "After",
                "cross-tests: the tests of each agent on the other code",
                width,
            );
        }
        lines.push(Line::from(""));
        for text in [
            "Two agents do the same work, so a race uses about double the credits.",
            "Cross-tests use no credits.",
        ] {
            for part in wrap(text, width) {
                lines.push(Line::from(format!("   {part}")));
            }
        }
        if !self.context.advice.is_empty() {
            for part in wrap(&self.context.advice, width) {
                lines.push(Line::from(format!("   {part}")).dim());
            }
        }
        for part in wrap(
            "Your branch does not change until you pick a result.",
            width,
        ) {
            lines.push(Line::from(format!("   {part}")));
        }
        if !self.message.is_empty() {
            lines.push(Line::from(""));
            for part in wrap(&self.message, width) {
                lines.push(
                    Line::from(format!("   {part}"))
                        .style(theme.accent_style().add_modifier(Modifier::BOLD)),
                );
            }
        }
        if let Some(blocked) = &self.context.blocked {
            lines.push(Line::from(""));
            for part in wrap(blocked, width) {
                lines.push(
                    Line::from(format!("   {part}"))
                        .style(theme.accent_style().add_modifier(Modifier::BOLD)),
                );
            }
        }

        let height = usize::from(body.height);
        let max_scroll = lines.len().saturating_sub(height);
        let clamped = current_scroll.min(max_scroll);
        if let View::Summary { scroll, .. } = &mut self.view {
            *scroll = clamped;
        }
        let visible: Vec<Line> = lines.into_iter().skip(clamped).take(height).collect();
        frame.render_widget(Paragraph::new(visible), body);

        let margin = if area.width >= 20 { 2 } else { 0 };
        if show_box {
            self.draw_prompt_box(frame, prompt_area, margin, " > ", &task, None);
        }

        let can_start = self.context.blocked.is_none() && self.context.race.is_some();
        let footer = if can_start {
            "  r start the race, uses credits   Esc change the task   ? help"
        } else {
            "  Esc back   ? help"
        };
        frame.render_widget(Line::from(footer).dim(), footer_area);
    }

    fn draw_ask_summary(&mut self, frame: &mut Frame) {
        let View::AskSummary {
            agent_index,
            prompt,
            scroll,
            ..
        } = &self.view
        else {
            return;
        };
        let (agent_index, prompt, current_scroll) = (*agent_index, prompt.clone(), *scroll);
        let theme = self.context.theme;
        let area = frame.area();
        let show_box = area.height >= 16;
        let [header, body, prompt_area, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(if show_box { 3 } else { 0 }),
            Constraint::Length(1),
        ])
        .areas(area);

        self.draw_header(frame, header);

        let width = usize::from(body.width).saturating_sub(4);
        let mut lines = Vec::new();
        lines.push(Line::from(""));
        lines.push(Line::from("   Before ask starts").bold());
        lines.push(Line::from(""));
        push_labeled(&mut lines, "Prompt", &prompt, width);
        if let Some(agent) = self.context.all_agents.get(agent_index) {
            push_labeled_styled(
                &mut lines,
                "Agent",
                &format!("{}: {}", agent.name, agent.command),
                width,
                theme.agent_style(0),
            );
        }
        if let Some(race) = &self.context.race {
            push_labeled(
                &mut lines,
                "Setup",
                race.setup.as_deref().unwrap_or("not set"),
                width,
            );
            push_labeled(
                &mut lines,
                "Check",
                race.check.as_deref().unwrap_or("not set"),
                width,
            );
        }
        lines.push(Line::from(""));
        for text in [
            "Ask uses credits of one agent.",
            "It works in a temporary copy, so your project does not change.",
        ] {
            for part in wrap(text, width) {
                lines.push(Line::from(format!("   {part}")));
            }
        }
        if !self.message.is_empty() {
            lines.push(Line::from(""));
            for part in wrap(&self.message, width) {
                lines.push(
                    Line::from(format!("   {part}"))
                        .style(theme.accent_style().add_modifier(Modifier::BOLD)),
                );
            }
        }
        if let Some(blocked) = &self.context.blocked {
            lines.push(Line::from(""));
            for part in wrap(blocked, width) {
                lines.push(
                    Line::from(format!("   {part}"))
                        .style(theme.accent_style().add_modifier(Modifier::BOLD)),
                );
            }
        }

        let height = usize::from(body.height);
        let max_scroll = lines.len().saturating_sub(height);
        let clamped = current_scroll.min(max_scroll);
        if let View::AskSummary { scroll, .. } = &mut self.view {
            *scroll = clamped;
        }
        let visible: Vec<Line> = lines.into_iter().skip(clamped).take(height).collect();
        frame.render_widget(Paragraph::new(visible), body);

        let margin = if area.width >= 20 { 2 } else { 0 };
        if show_box {
            self.draw_prompt_box(frame, prompt_area, margin, " > ", &prompt, None);
        }

        let can_start =
            self.context.blocked.is_none() && self.context.all_agents.get(agent_index).is_some();
        let footer = if can_start {
            "  r start ask, uses credits   Tab switch agent   Esc back   ? help"
        } else {
            "  Esc back   ? help"
        };
        frame.render_widget(Line::from(footer).dim(), footer_area);
    }

    fn draw_prompt_box(
        &self,
        frame: &mut Frame,
        area: Rect,
        margin: u16,
        prefix: &str,
        text: &str,
        cursor: Option<usize>,
    ) {
        if area.height < 3 || area.width < margin * 2 + 4 {
            return;
        }
        let box_area = Rect {
            x: area.x.saturating_add(margin),
            y: area.y,
            width: area.width.saturating_sub(margin * 2),
            height: area.height,
        };
        let block = Block::bordered().border_style(self.context.theme.accent_style());
        let inside = block.inner(box_area);
        frame.render_widget(block, box_area);
        let prefix_w = Span::from(prefix).width();
        if usize::from(inside.width) <= prefix_w + 1 || inside.height < 1 {
            return;
        }
        let max_text = usize::from(inside.width).saturating_sub(prefix_w + 1);
        let (shown, cursor_col) = visible_input(text, cursor.unwrap_or(0), max_text);
        frame.render_widget(Line::from(format!("{prefix}{shown}")), inside);
        if cursor.is_some() {
            let prefix_u16 = u16::try_from(prefix_w).unwrap_or(0);
            let x = inside
                .x
                .saturating_add(prefix_u16)
                .saturating_add(cursor_col)
                .min(inside.x.saturating_add(inside.width - 1));
            frame.set_cursor_position((x, inside.y));
        }
    }
}

fn push_labeled(lines: &mut Vec<Line<'static>>, label: &str, value: &str, width: usize) {
    push_labeled_styled(lines, label, value, width, ratatui::style::Style::new());
}

fn push_labeled_styled(
    lines: &mut Vec<Line<'static>>,
    label: &str,
    value: &str,
    width: usize,
    style: ratatui::style::Style,
) {
    let value_width = width.saturating_sub(10).max(1);
    for (index, part) in wrap(value, value_width).into_iter().enumerate() {
        let prefix = if index == 0 { label } else { "" };
        lines.push(Line::from(vec![
            Span::from(format!("   {prefix:<10}")),
            Span::styled(part, style),
        ]));
    }
}

fn truncate_line(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max.saturating_sub(3)).collect();
        format!("{cut}...")
    }
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(index, _)| index)
}

/// Returns the part of `input` that fits in `max_width` columns while keeping `cursor` visible.
fn visible_input(input: &str, cursor: usize, max_width: usize) -> (String, u16) {
    let chars: Vec<(char, usize)> = input
        .chars()
        .map(|ch| {
            let w = if ch.is_ascii() {
                1
            } else {
                Span::from(ch.to_string()).width()
            };
            (ch, w)
        })
        .collect();
    let cursor = cursor.min(chars.len());
    let mut start = 0;
    let mut cursor_width: usize = chars[..cursor].iter().map(|(_, w)| *w).sum();
    while cursor_width > max_width && start < cursor {
        cursor_width = cursor_width.saturating_sub(chars[start].1);
        start += 1;
    }
    let mut shown = String::new();
    let mut used = 0;
    for &(ch, w) in &chars[start..] {
        if used + w > max_width.saturating_add(1) {
            break;
        }
        shown.push(ch);
        used += w;
    }
    let col = u16::try_from(cursor_width).unwrap_or(u16::MAX);
    (shown, col)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    fn sample_context() -> Context {
        Context {
            theme: Theme::default(),
            header_right: "my-shop   main   clean".into(),
            notice: None,
            active_agents: Some(["claude".into(), "codex".into()]),
            all_agents: vec![
                AgentChoice {
                    name: "claude".into(),
                    command: "npx claude-acp".into(),
                },
                AgentChoice {
                    name: "codex".into(),
                    command: "npx codex-acp".into(),
                },
                AgentChoice {
                    name: "local".into(),
                    command: "my-agent".into(),
                },
            ],
            last_race: Some("claude won   1m 40s   yesterday".into()),
            score: Some("claude 6     codex 3     9 races here, only a hint".into()),
            advice: "history of this project: claude won 6 of 9, codex won 3 of 9 (fewer than 10 races, so this is only a hint)".into(),
            race: Some(RaceInfo {
                agents: [
                    ("claude".into(), "npx claude-acp".into()),
                    ("codex".into(), "npx codex-acp".into()),
                ],
                copy: Vec::new(),
                setup: Some("npm ci".into()),
                check: Some("npm test".into()),
            }),
            blocked: None,
            stats_project: Some("Races: 9\n\nclaude 6\n".into()),
            stats_all: "Races: 12\n\nclaude 8\n".into(),
            setup_report: "ok       git 2.47.1\nok       Node.js v22.11.0\n".into(),
            computer_lines: vec![
                "ok        git 2.47.1".into(),
                "ok        Node.js v22.11.0".into(),
            ],
            suggested_config: None,
            suggested_preview: Vec::new(),
            needs_first_start: false,
        }
    }

    fn render(home: &mut Home, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| home.draw(frame)).unwrap();
        terminal.backend().to_string()
    }

    fn press_at(home: &mut Home, code: KeyCode, now: Instant) -> HomeAction {
        home.key_at(KeyEvent::new(code, KeyModifiers::NONE), now)
    }

    fn press(home: &mut Home, code: KeyCode) -> HomeAction {
        press_at(home, code, Instant::now())
    }

    fn type_text(home: &mut Home, text: &str) {
        for ch in text.chars() {
            assert_eq!(press(home, KeyCode::Char(ch)), HomeAction::Nothing);
        }
    }

    #[test]
    fn home_shows_project_branch_twins_score_and_prompt_at_80x24() {
        let mut home = Home::new(sample_context(), Vec::new());
        home.set_chosen_result(0, "claude", None);
        type_text(&mut home, "Add pagination");
        let text = render(&mut home, 80, 24);
        for part in [
            "twinpatch",
            "my-shop   main   clean",
            "Two agents. One task. Keep the better patch.",
            "[o_o] claude",
            "(o_o) codex",
            "ready",
            "claude won   1m 40s   yesterday",
            "claude 6     codex 3     9 races here, only a hint",
            r"\[^o^]/ chosen: claude is in your files, not committed",
            "> Add pagination",
            "Enter summary",
            "@ agents",
        ] {
            assert!(text.contains(part), "{part:?} is not in\n{text}");
        }
    }

    #[test]
    fn first_start_suggests_file_and_offers_demo_at_80x24() {
        let mut context = sample_context();
        context.needs_first_start = true;
        context.suggested_config = Some("[project]\ncheck = \"npm test\"\n".into());
        context.suggested_preview = vec![
            "[project]".into(),
            "setup = \"npm ci\"".into(),
            "check = \"npm test\"".into(),
        ];
        let mut home = Home::new(context, Vec::new());
        let text = render(&mut home, 80, 24);
        for part in [
            "This project has no twinpatch.toml yet.",
            "Nothing is written before you press w.",
            "check = \"npm test\"",
            "This computer",
            "git 2.47.1",
            "demo shows a full race in 30 seconds",
            "d start the demo",
            "w write the file",
        ] {
            assert!(text.contains(part), "{part:?} is not in\n{text}");
        }
        assert_eq!(press(&mut home, KeyCode::Char('d')), HomeAction::Demo);
        assert_eq!(
            press(&mut home, KeyCode::Char('w')),
            HomeAction::WriteConfig
        );

        // `e` shows the full file; Esc goes back to first start; second Esc skips to home.
        press(&mut home, KeyCode::Char('e'));
        assert!(render(&mut home, 80, 24).contains("Suggested twinpatch.toml"));
        press(&mut home, KeyCode::Esc);
        assert!(render(&mut home, 80, 24).contains("This project has no twinpatch.toml yet."));
        press(&mut home, KeyCode::Esc);
        assert!(render(&mut home, 80, 24).contains("Two agents. One task."));
    }

    #[test]
    fn enter_shows_summary_and_second_enter_does_nothing() {
        let mut home = Home::new(sample_context(), Vec::new());
        let t0 = Instant::now();
        assert_eq!(press_at(&mut home, KeyCode::Enter, t0), HomeAction::Nothing);
        assert!(!render(&mut home, 80, 24).contains("Before the race starts"));

        type_text(&mut home, "Add pagination");
        assert_eq!(press_at(&mut home, KeyCode::Enter, t0), HomeAction::Nothing);
        let text = render(&mut home, 80, 24);
        for part in [
            "Before the race starts",
            "Add pagination",
            "npx claude-acp",
            "npx codex-acp",
            "npm ci",
            "npm test",
            "double the credits",
            "Your branch does not change until you pick a result.",
            "r start the race",
        ] {
            assert!(text.contains(part), "{part:?} is not in\n{text}");
        }

        let later = t0 + Duration::from_secs(5);
        assert_eq!(
            press_at(&mut home, KeyCode::Enter, later),
            HomeAction::Nothing
        );
        assert!(render(&mut home, 80, 24).contains("Before the race starts"));

        assert_eq!(
            press_at(&mut home, KeyCode::Esc, later),
            HomeAction::Nothing
        );
        let back = render(&mut home, 80, 24);
        assert!(back.contains("> Add pagination") && !back.contains("Before the race starts"));
    }

    #[test]
    fn r_does_nothing_for_300ms_then_starts_race() {
        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "Add pagination");
        let opened = Instant::now();
        assert_eq!(
            press_at(&mut home, KeyCode::Enter, opened),
            HomeAction::Nothing
        );

        assert_eq!(
            press_at(&mut home, KeyCode::Char('r'), opened),
            HomeAction::Nothing
        );
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                opened + Duration::from_millis(299)
            ),
            HomeAction::Nothing
        );
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                opened + Duration::from_millis(300)
            ),
            HomeAction::Race("Add pagination".into())
        );
        assert_eq!(press(&mut home, KeyCode::Up), HomeAction::Nothing);
        assert!(render(&mut home, 80, 24).contains("> Add pagination"));
    }

    #[test]
    fn r_does_nothing_when_blocked_or_behind_help() {
        let mut context = sample_context();
        context.blocked = Some("Commit or stash your changes first.".into());
        let mut home = Home::new(context, Vec::new());
        type_text(&mut home, "Fix bug");
        let opened = Instant::now();
        press_at(&mut home, KeyCode::Enter, opened);
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("Commit or stash your changes first."),
            "{text}"
        );
        assert!(!text.contains("r start the race"), "{text}");
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                opened + Duration::from_secs(2)
            ),
            HomeAction::Nothing
        );

        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "Fix bug");
        press_at(&mut home, KeyCode::Enter, opened);
        press_at(
            &mut home,
            KeyCode::Char('?'),
            opened + Duration::from_secs(1),
        );
        assert!(render(&mut home, 80, 24).contains("All keys"));
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                opened + Duration::from_secs(2)
            ),
            HomeAction::Nothing
        );
    }

    #[test]
    fn paste_only_puts_clean_text_in_box_and_never_starts() {
        let mut home = Home::new(sample_context(), Vec::new());
        let action = home.paste("Add\npagination\r\nto\torders\u{1b}[31m\n");
        assert_eq!(action, HomeAction::Nothing);
        let text = render(&mut home, 80, 24);
        assert!(text.contains("> Add pagination to orders"), "{text}");
        assert!(!text.contains("Before the race starts"), "{text}");
        assert!(!text.contains('\u{1b}'));

        let mut home = Home::new(sample_context(), Vec::new());
        assert_eq!(home.paste("/quit\n"), HomeAction::Nothing);

        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "task");
        let opened = Instant::now();
        press_at(&mut home, KeyCode::Enter, opened);
        assert_eq!(home.paste("r"), HomeAction::Nothing);
    }

    #[test]
    fn up_and_down_bring_back_old_tasks() {
        let mut home = Home::new(
            sample_context(),
            vec!["first task".into(), "second task".into()],
        );
        type_text(&mut home, "my draft");

        press(&mut home, KeyCode::Up);
        assert!(render(&mut home, 80, 24).contains("> second task"));
        press(&mut home, KeyCode::Up);
        assert!(render(&mut home, 80, 24).contains("> first task"));
        press(&mut home, KeyCode::Up);
        assert!(render(&mut home, 80, 24).contains("> first task"));

        press(&mut home, KeyCode::Down);
        assert!(render(&mut home, 80, 24).contains("> second task"));
        press(&mut home, KeyCode::Down);
        assert!(render(&mut home, 80, 24).contains("> my draft"));
    }

    #[test]
    fn slash_list_filters_all_seven_commands_and_runs_them() {
        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "/");
        let text = render(&mut home, 80, 24);
        for part in [
            "commands", "> demo", "ask", "stats", "agents", "setup", "help", "quit",
        ] {
            assert!(text.contains(part), "{part:?} is not in\n{text}");
        }

        // "/s" matches stats and setup.
        type_text(&mut home, "s");
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("> stats") && text.contains("setup") && !text.contains("quit"),
            "{text}"
        );

        press(&mut home, KeyCode::Tab);
        assert!(render(&mut home, 80, 24).contains("> /stats"));

        press(&mut home, KeyCode::Esc);
        let text = render(&mut home, 80, 24);
        assert!(
            !text.contains("┌ commands ") && !text.contains("/stats"),
            "{text}"
        );

        // Unknown slash command never starts a race.
        type_text(&mut home, "/nope");
        let text = render(&mut home, 80, 24);
        assert!(text.contains("No command /nope"), "{text}");
        assert_eq!(press(&mut home, KeyCode::Enter), HomeAction::Nothing);
        assert!(!render(&mut home, 80, 24).contains("Before the race starts"));

        press(&mut home, KeyCode::Esc);
        type_text(&mut home, "/d");
        assert_eq!(press(&mut home, KeyCode::Enter), HomeAction::Demo);

        type_text(&mut home, "/q");
        assert_eq!(press(&mut home, KeyCode::Enter), HomeAction::Quit);
    }

    #[test]
    fn ask_command_requires_summary_and_delay() {
        let mut home = Home::new(sample_context(), Vec::new());
        let opened = Instant::now();
        type_text(&mut home, "/ask Explain orders");
        assert_eq!(
            press_at(&mut home, KeyCode::Enter, opened),
            HomeAction::Nothing
        );
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("Before ask starts")
                && text.contains("Explain orders")
                && text.contains("claude"),
            "{text}"
        );
        // Tab switches agent on the ask summary; r waits 300ms.
        press_at(&mut home, KeyCode::Tab, opened);
        assert!(render(&mut home, 80, 24).contains("codex: npx codex-acp"));
        assert_eq!(
            press_at(&mut home, KeyCode::Char('r'), opened),
            HomeAction::Nothing
        );
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                opened + Duration::from_millis(300)
            ),
            HomeAction::Ask {
                agent: "codex".into(),
                prompt: "Explain orders".into(),
            }
        );
    }

    #[test]
    fn agents_picker_opens_via_at_or_slash_and_changes_session_agents() {
        let mut home = Home::new(sample_context(), Vec::new());
        // Typing `@` inside text does NOT open the picker.
        type_text(&mut home, "Fix @types");
        assert!(render(&mut home, 80, 24).contains("> Fix @types"));

        let mut home = Home::new(sample_context(), Vec::new());
        press(&mut home, KeyCode::Char('@'));
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("Choose two agents for this session")
                && text.contains("[1]")
                && text.contains("[2]"),
            "{text}"
        );
        // Move to `local` (index 2) and assign as second agent.
        press(&mut home, KeyCode::Down);
        press(&mut home, KeyCode::Down);
        press(&mut home, KeyCode::Char('2'));
        press(&mut home, KeyCode::Char('s'));
        assert_eq!(
            press(&mut home, KeyCode::Enter),
            HomeAction::SetAgents(["local".into(), "claude".into()])
        );
    }

    #[test]
    fn setup_command_shows_report_and_offers_write_only_when_missing() {
        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "/setup");
        press(&mut home, KeyCode::Enter);
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("git 2.47.1") && !text.contains("w write"),
            "{text}"
        );
        assert_eq!(press(&mut home, KeyCode::Char('w')), HomeAction::Nothing);

        let mut missing = sample_context();
        missing.suggested_config = Some("[project]\n".into());
        let mut home = Home::new(missing, Vec::new());
        type_text(&mut home, "/setup");
        press(&mut home, KeyCode::Enter);
        assert!(render(&mut home, 80, 24).contains("w write twinpatch.toml"));
        assert_eq!(
            press(&mut home, KeyCode::Char('w')),
            HomeAction::WriteConfig
        );
    }

    #[test]
    fn no_color_and_twins_off_apply_to_home() {
        let mut context = sample_context();
        context.theme = Theme {
            no_color: true,
            motion: false,
            twins: false,
        };
        let mut home = Home::new(context, Vec::new());
        home.set_chosen_result(0, "claude", None);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| home.draw(frame)).unwrap();
        for cell in terminal.backend().buffer().content() {
            assert_eq!(
                cell.fg,
                Color::Reset,
                "unexpected color on {:?}",
                cell.symbol()
            );
        }
        let text = terminal.backend().to_string();
        assert!(
            !text.contains("[o_o]") && !text.contains(r"\[^o^]/"),
            "{text}"
        );
        assert!(text.contains("chosen: claude"), "{text}");
    }

    #[test]
    fn question_mark_opens_help_only_when_box_is_empty() {
        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "Why?");
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("> Why?") && !text.contains("All keys"),
            "{text}"
        );

        let mut home = Home::new(sample_context(), Vec::new());
        press(&mut home, KeyCode::Char('?'));
        assert!(render(&mut home, 80, 24).contains("All keys"));
        press(&mut home, KeyCode::Esc);
        assert!(!render(&mut home, 80, 24).contains("All keys"));
    }

    #[test]
    fn stats_page_switches_between_project_and_all() {
        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "/stats");
        assert_eq!(press(&mut home, KeyCode::Enter), HomeAction::Nothing);
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("Races: 9") && text.contains("this project"),
            "{text}"
        );

        press(&mut home, KeyCode::Char('p'));
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("Races: 12") && text.contains("all projects"),
            "{text}"
        );

        press(&mut home, KeyCode::Esc);
        assert!(!render(&mut home, 80, 24).contains("Races: 12"));
    }

    #[test]
    fn every_footer_has_at_most_five_keys_and_survives_any_size() {
        let check_footer = |home: &mut Home| {
            let text = render(home, 80, 24);
            let line = text.lines().last().unwrap().trim_matches('"').trim();
            assert!(!line.is_empty(), "empty footer in\n{text}");
            assert!(line.split("   ").count() <= 5, "too many keys: {line}");
        };

        let mut home = Home::new(sample_context(), Vec::new());
        check_footer(&mut home);
        type_text(&mut home, "/");
        check_footer(&mut home);
        press(&mut home, KeyCode::Esc);
        press(&mut home, KeyCode::Char('@'));
        check_footer(&mut home);
        press(&mut home, KeyCode::Esc);
        type_text(&mut home, "/setup");
        press(&mut home, KeyCode::Enter);
        check_footer(&mut home);
        press(&mut home, KeyCode::Esc);
        type_text(&mut home, "/ask check");
        press(&mut home, KeyCode::Enter);
        check_footer(&mut home);
        press(&mut home, KeyCode::Esc);
        type_text(&mut home, "very long 漢字 task ".repeat(10).as_str());
        check_footer(&mut home);
        press(&mut home, KeyCode::Enter);
        check_footer(&mut home);
        press(&mut home, KeyCode::Char('?'));
        check_footer(&mut home);
        press(&mut home, KeyCode::Esc);
        press(&mut home, KeyCode::Esc);
        type_text(&mut home, "/stats");
        press(&mut home, KeyCode::Enter);
        check_footer(&mut home);

        for (w, h) in [(1, 1), (2, 2), (10, 5), (40, 12), (80, 24), (160, 50)] {
            render(&mut home, w, h);
        }
    }

    #[test]
    fn editing_and_ctrl_c_work() {
        let mut home = Home::new(sample_context(), Vec::new());
        type_text(&mut home, "ac");
        press(&mut home, KeyCode::Left);
        type_text(&mut home, "b");
        assert!(render(&mut home, 80, 24).contains("> abc"));
        press(&mut home, KeyCode::Home);
        press(&mut home, KeyCode::Delete);
        assert!(render(&mut home, 80, 24).contains("> bc"));
        press(&mut home, KeyCode::End);
        press(&mut home, KeyCode::Backspace);
        assert!(render(&mut home, 80, 24).contains("> b "));

        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(home.key(ctrl_c), HomeAction::Quit);
    }

    #[test]
    fn reopen_summary_shows_notice_and_requires_delay_again() {
        let mut home = Home::new(sample_context(), Vec::new());
        let mut updated = sample_context();
        updated.race.as_mut().unwrap().check = Some("npm run test:new".into());
        home.update_context(updated);

        let t0 = Instant::now();
        home.reopen_race_summary(
            "Add pagination".into(),
            "twinpatch.toml changed. Check the new settings, then press r again.".into(),
            t0,
        );
        let text = render(&mut home, 80, 24);
        assert!(text.contains("npm run test:new"), "{text}");
        assert!(text.contains("twinpatch.toml changed"), "{text}");

        // r before 300ms does not start.
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                t0 + Duration::from_millis(299)
            ),
            HomeAction::Nothing
        );
        // r at 300ms starts with the updated task.
        assert_eq!(
            press_at(
                &mut home,
                KeyCode::Char('r'),
                t0 + Duration::from_millis(300)
            ),
            HomeAction::Race("Add pagination".into())
        );
    }

    #[test]
    fn esc_from_ask_summary_keeps_prompt_for_editing() {
        let mut home = Home::new(sample_context(), Vec::new());
        let t0 = Instant::now();
        type_text(&mut home, "/ask Explain orders");
        assert_eq!(press_at(&mut home, KeyCode::Enter, t0), HomeAction::Nothing);
        assert!(render(&mut home, 80, 24).contains("Before ask starts"));

        press(&mut home, KeyCode::Esc);
        let text = render(&mut home, 80, 24);
        assert!(
            text.contains("ask claude > Explain orders"),
            "prompt lost on Esc:\n{text}"
        );
    }

    #[test]
    fn ctrl_modifiers_do_not_trigger_page_actions() {
        let mut missing = sample_context();
        missing.suggested_config = Some("[project]\n".into());
        let mut home = Home::new(missing, Vec::new());
        type_text(&mut home, "/setup");
        press(&mut home, KeyCode::Enter);
        let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(home.key(ctrl_w), HomeAction::Nothing);
    }
}
