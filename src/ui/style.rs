//! Shared colors, `NO_COLOR` handling, the twins and the spinner.
//!
//! Every screen uses the same `Theme`, so an agent keeps the same color and bracket shape
//! everywhere, and no screen uses only color to carry a meaning.

use ratatui::style::{Color, Style};

use crate::config::Screen;

/// The six states that the twins can show. Every twin sits next to text with the same state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TwinState {
    Ready,
    Working,
    AsksYou,
    Finished,
    Failed,
    Chosen,
}

/// Visual rules for all screens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub no_color: bool,
    pub motion: bool,
    pub twins: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            no_color: false,
            motion: true,
            twins: true,
        }
    }
}

impl Theme {
    /// Builds a theme from `[screen]` settings and the `NO_COLOR` environment variable.
    pub fn from_screen(screen: &Screen) -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
        Self {
            no_color,
            motion: screen.motion,
            twins: screen.twins,
        }
    }

    /// Accent color: prompt box, selected row, permission question.
    pub fn accent(self) -> Color {
        if self.no_color {
            Color::Reset
        } else {
            Color::Yellow
        }
    }

    /// Color for an agent by its position in `[race] agents` (0 = first, 1 = second).
    pub fn agent(self, index: usize) -> Color {
        if self.no_color {
            Color::Reset
        } else if index == 0 {
            Color::Cyan
        } else {
            Color::Magenta
        }
    }

    pub fn diff_add(self) -> Color {
        if self.no_color {
            Color::Reset
        } else {
            Color::Green
        }
    }

    pub fn diff_remove(self) -> Color {
        if self.no_color {
            Color::Reset
        } else {
            Color::Red
        }
    }

    pub fn accent_style(self) -> Style {
        if self.no_color {
            Style::new()
        } else {
            Style::new().fg(self.accent())
        }
    }

    pub fn agent_style(self, index: usize) -> Style {
        if self.no_color {
            Style::new()
        } else {
            Style::new().fg(self.agent(index))
        }
    }

    /// Returns the ASCII twin for agent `index` in `state`, or `""` when twins are turned off.
    pub fn twin(self, index: usize, state: TwinState) -> &'static str {
        if !self.twins {
            return "";
        }
        match (index == 0, state) {
            (true, TwinState::Ready) => "[o_o]",
            (true, TwinState::Working) => "[-_-]",
            (true, TwinState::AsksYou) => "[o_o]?",
            (true, TwinState::Finished) => "[^_^]",
            (true, TwinState::Failed) => "[x_x]",
            (true, TwinState::Chosen) => r"\[^o^]/",
            (false, TwinState::Ready) => "(o_o)",
            (false, TwinState::Working) => "(-_-)",
            (false, TwinState::AsksYou) => "(o_o)?",
            (false, TwinState::Finished) => "(^_^)",
            (false, TwinState::Failed) => "(x_x)",
            (false, TwinState::Chosen) => r"\(^o^)/",
        }
    }

    /// One frame of the spinner while something works, or a static `*` when motion is off.
    pub fn spinner(self, tick: u64) -> &'static str {
        if !self.motion {
            return "*";
        }
        const FRAMES: [&str; 4] = ["|", "/", "-", "\\"];
        FRAMES[(tick as usize) % FRAMES.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_color_disables_all_colors() {
        let colored = Theme::default();
        assert_eq!(colored.accent(), Color::Yellow);
        assert_eq!(colored.agent(0), Color::Cyan);
        assert_eq!(colored.agent(1), Color::Magenta);
        assert_eq!(colored.diff_add(), Color::Green);
        assert_eq!(colored.diff_remove(), Color::Red);

        let plain = Theme {
            no_color: true,
            ..Theme::default()
        };
        assert_eq!(plain.accent(), Color::Reset);
        assert_eq!(plain.agent(0), Color::Reset);
        assert_eq!(plain.agent(1), Color::Reset);
        assert_eq!(plain.diff_add(), Color::Reset);
        assert_eq!(plain.diff_remove(), Color::Reset);
    }

    #[test]
    fn twins_show_agent_by_bracket_and_state_by_face() {
        let on = Theme::default();
        assert_eq!(on.twin(0, TwinState::Ready), "[o_o]");
        assert_eq!(on.twin(1, TwinState::Ready), "(o_o)");
        assert_eq!(on.twin(0, TwinState::Working), "[-_-]");
        assert_eq!(on.twin(1, TwinState::Working), "(-_-)");
        assert_eq!(on.twin(0, TwinState::AsksYou), "[o_o]?");
        assert_eq!(on.twin(1, TwinState::AsksYou), "(o_o)?");
        assert_eq!(on.twin(0, TwinState::Finished), "[^_^]");
        assert_eq!(on.twin(1, TwinState::Finished), "(^_^)");
        assert_eq!(on.twin(0, TwinState::Failed), "[x_x]");
        assert_eq!(on.twin(1, TwinState::Failed), "(x_x)");
        assert_eq!(on.twin(0, TwinState::Chosen), r"\[^o^]/");
        assert_eq!(on.twin(1, TwinState::Chosen), r"\(^o^)/");

        let off = Theme {
            twins: false,
            ..Theme::default()
        };
        for state in [
            TwinState::Ready,
            TwinState::Working,
            TwinState::AsksYou,
            TwinState::Finished,
            TwinState::Failed,
            TwinState::Chosen,
        ] {
            assert_eq!(off.twin(0, state), "");
            assert_eq!(off.twin(1, state), "");
        }
    }

    #[test]
    fn spinner_stops_when_motion_is_off() {
        let moving = Theme::default();
        assert_eq!(moving.spinner(0), "|");
        assert_eq!(moving.spinner(1), "/");
        assert_eq!(moving.spinner(2), "-");
        assert_eq!(moving.spinner(3), "\\");
        assert_eq!(moving.spinner(4), "|");

        let still = Theme {
            motion: false,
            ..Theme::default()
        };
        for tick in 0..8 {
            assert_eq!(still.spinner(tick), "*");
        }
    }
}
