//! Everything that the user sees.

pub mod home;
pub mod plain;
pub mod screen;
pub mod style;

use std::time::Duration;

use crate::agent::one_line;
use crate::race::Outcome;
use crate::workspace::Patch;

/// How many changed files the last page names.
const FILES: usize = 8;

/// The end of a race: what changed in the project, and what to do next. `applied` has the name
/// and the changes of the result that the user picked.
pub fn the_end(applied: Option<(&str, &Patch)>, demo: bool) -> String {
    let project = if demo {
        "the demo project"
    } else {
        "your project"
    };
    let mut text = match applied {
        None => format!(
            "Nothing was applied. twinpatch changed nothing in {project},\n\
             so there is nothing to commit.\n"
        ),
        Some((name, patch)) => {
            let mut text = format!("The changes of {name} are in {project}:\n\n");
            for file in patch.files.iter().take(FILES) {
                text += &format!("  {}\n", one_line(file));
            }
            if patch.files.len() > FILES {
                text += &format!("  and {} more\n", patch.files.len() - FILES);
            }
            text += if demo {
                "\nNothing is committed. In a real project, your next commands are:\n"
            } else {
                "\nNothing is committed. Your next commands are:\n"
            };
            // "-a" is important. twinpatch stages nothing, so a commit without it would be empty.
            text + "\n  git diff         read the changes\n  git commit -a    commit all of them\n"
        }
    };
    if demo {
        text += "\nThe demo folder is deleted at the end. To start a race with real agents:\n\n  \
                 cd your-project\n  \
                 twinpatch init                set your test command in twinpatch.toml\n  \
                 git add twinpatch.toml\n  \
                 git commit -m \"Add twinpatch.toml\"\n  \
                 twinpatch race \"your task\"    uses credits of both agents\n";
    }
    text
}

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
