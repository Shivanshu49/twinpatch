//! Everything that the user sees.

pub mod plain;
pub mod screen;

use std::time::Duration;

use crate::race::Outcome;

/// The comparison: one column for each agent.
pub fn table(outcomes: &[Outcome]) -> String {
    let columns: Vec<_> = outcomes.iter().map(Outcome::rows).collect();
    let names: String = outcomes.iter().map(|o| format!("{:<20}", o.name)).collect();
    let mut text = format!("{:<10}{names}", "").trim_end().to_string() + "\n";
    for (index, (title, _)) in columns.first().into_iter().flatten().enumerate() {
        let cells: String = columns
            .iter()
            .map(|rows| format!("{:<20}", rows[index].1))
            .collect();
        text += format!("{title:<10}{cells}").trim_end();
        text += "\n";
    }
    text
}

pub fn duration(time: Duration) -> String {
    let seconds = time.as_secs();
    format!("{}m {:02}s", seconds / 60, seconds % 60)
}
