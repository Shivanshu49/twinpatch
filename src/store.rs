//! Saves the result of each race, and makes statistics from it.
//!
//! The file is ~/.local/share/twinpatch/history.jsonl. Each line is one race, as JSON.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agent::{self, Cost};
use crate::config::History;
use crate::race::Outcome;
use crate::ui::duration;
use crate::workspace::{Run, make_folder, user_folder};

/// One race in the history.
#[derive(Deserialize, Serialize)]
struct Race {
    /// Seconds since 1 January 1970.
    time: u64,
    run: String,
    project: String,
    /// The agent whose result the user applied.
    winner: Option<String>,
    agents: Vec<Entry>,
    /// Only if the user turned on `save_prompt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    /// The cross-tests: "pass", "pass (not confirmed)", "fail" or "not comparable" for A on A, A on B, B on A and B on B.
    /// A and B are in the same order as in `agents`. Empty if there were no cross-tests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cross: Vec<String>,
    /// If the cross-tests changed the choice of the user. Only if the user answered this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cross_changed_choice: Option<bool>,
}

/// One agent in a race.
#[derive(Deserialize, Serialize)]
struct Entry {
    name: String,
    finished: bool,
    /// True or false for pass or fail. `None` if no check ran.
    check: Option<bool>,
    seconds: u64,
    files: usize,
    added: u64,
    removed: u64,
    cost: Option<Cost>,
    /// Only if the user turned on `save_code`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

fn file() -> Result<PathBuf, String> {
    Ok(user_folder("XDG_DATA_HOME", ".local/share")?.join("history.jsonl"))
}

/// Adds one race to the end of the file.
pub fn save(
    settings: &History,
    run: &Run,
    prompt: &str,
    outcomes: &[Outcome],
    winner: Option<&str>,
    cross: Vec<String>,
    cross_changed_choice: Option<bool>,
) -> Result<(), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let entry = |outcome: &Outcome| Entry {
        name: outcome.name.clone(),
        finished: outcome.error.is_none(),
        check: outcome.check.as_ref().map(|check| check.passed),
        seconds: outcome.time.as_secs(),
        files: outcome.patch.files.len(),
        added: outcome.patch.added,
        removed: outcome.patch.removed,
        cost: outcome.cost.clone(),
        code: settings.save_code.then(|| outcome.patch.text.clone()),
    };
    let race = Race {
        time: now.unwrap_or_default().as_secs(),
        run: run.id.clone(),
        project: run.project.display().to_string(),
        winner: winner.map(String::from),
        agents: outcomes.iter().map(entry).collect(),
        prompt: settings.save_prompt.then(|| prompt.into()),
        cross,
        cross_changed_choice,
    };
    let line = agent::to_json(&race)? + "\n";

    let file = file()?;
    let failed = |error| format!("cannot save the history in {}: {error}", file.display());
    if let Some(folder) = file.parent() {
        make_folder(folder, true).map_err(failed)?;
    }
    let mut open = std::fs::OpenOptions::new();
    // 0o600: only this user can read the file.
    let mut open = open
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&file)
        .map_err(failed)?;
    open.write_all(line.as_bytes()).map_err(failed)
}

/// The numbers of one agent.
#[derive(Default)]
struct Numbers {
    races: u32,
    wins: u32,
    checks: u32,
    passed: u32,
    seconds: u64,
    costs: Vec<Cost>,
}

/// Below this number of races, a win rate is only a hint.
const ENOUGH: u32 = 10;

/// Reads the history. With `project`, only the races of that project count.
fn read(project: Option<&Path>) -> Result<Vec<Race>, String> {
    let file = file()?;
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("cannot read {}: {error}", file.display())),
    };
    let (mut races, mut broken) = (Vec::new(), 0);
    for line in text.lines() {
        match agent::from_json::<Race>(line) {
            Ok(race) => races.push(race),
            Err(_) => broken += 1,
        }
    }
    if broken > 0 {
        eprintln!(
            "warning: {broken} line(s) in {} cannot be read",
            file.display()
        );
    }
    if let Some(project) = project {
        let project = project.display().to_string();
        races.retain(|race| race.project == project);
    }
    Ok(races)
}

/// Adds up the numbers of each agent.
fn numbers(races: &[Race]) -> BTreeMap<&str, Numbers> {
    let mut agents: BTreeMap<&str, Numbers> = BTreeMap::new();
    for race in races {
        for entry in &race.agents {
            let numbers = agents.entry(&entry.name).or_default();
            numbers.races += 1;
            numbers.wins += u32::from(race.winner.as_ref() == Some(&entry.name));
            numbers.checks += u32::from(entry.check.is_some());
            numbers.passed += u32::from(entry.check == Some(true));
            numbers.seconds += entry.seconds;
            numbers.costs.extend(entry.cost.clone());
        }
    }
    agents
}

/// Says how often each agent won in this project. It only informs the user.
/// twinpatch never uses these numbers to skip a race or to pick an agent.
pub fn advice(project: &Path, names: &[&str]) -> Result<String, String> {
    let races = read(Some(project))?;
    if races.is_empty() {
        return Ok("  history: no races in this project yet".into());
    }
    let agents = numbers(&races);
    let mut is_hint = false;
    let line = names.iter().map(|name| {
        let (wins, races) = agents.get(name).map_or((0, 0), |n| (n.wins, n.races));
        is_hint |= races < ENOUGH;
        match races {
            0 => format!("{name} has no races"),
            _ => format!("{name} won {wins} of {races}"),
        }
    });
    let line = line.collect::<Vec<_>>().join(", ");
    let hint = if is_hint {
        " (fewer than 10 races, so this is only a hint)"
    } else {
        ""
    };
    Ok(format!("  history of this project: {line}{hint}"))
}

/// Prints the statistics. With `project`, only the races of that project count.
pub fn stats(project: Option<&Path>) -> Result<(), String> {
    let races = read(project)?;
    if races.is_empty() {
        println!("There are no races in the history yet.");
        return Ok(());
    }
    let agents = numbers(&races);
    let row = |cells: [&str; 7]| {
        let [name, rest @ ..] = cells;
        let rest: String = rest.iter().map(|cell| format!("{cell:<14}")).collect();
        println!("{}", format!("{name:<16}{rest}").trim_end());
    };
    println!("Races: {}\n", races.len());
    row([
        "",
        "Races",
        "Wins",
        "Win rate",
        "Check passed",
        "Average time",
        "Reported cost",
    ]);
    for (name, numbers) in &agents {
        let average = numbers.seconds / u64::from(numbers.races);
        row([
            &agent::clean(name),
            &numbers.races.to_string(),
            &numbers.wins.to_string(),
            &format!(
                "{:.0}%",
                f64::from(numbers.wins) * 100.0 / f64::from(numbers.races)
            ),
            &format!("{} of {}", numbers.passed, numbers.checks),
            &duration(Duration::from_secs(average)),
            &total_cost(&numbers.costs, numbers.races as usize),
        ]);
    }
    let answers = races.iter().filter_map(|race| race.cross_changed_choice);
    let answers: Vec<bool> = answers.collect();
    if !answers.is_empty() {
        let changed = answers.iter().filter(|changed| **changed).count();
        let total = answers.len();
        println!("\nCross-tests changed your choice: {changed} of {total} answers");
    }
    if races.len() < ENOUGH as usize {
        println!("\nWith fewer than 10 races, this is only a hint.");
    }
    Ok(())
}

/// Adds up the costs. If not everyone reported a cost, the text says so.
pub fn total_cost(costs: &[Cost], expected: usize) -> String {
    let mut totals: BTreeMap<&str, f64> = BTreeMap::new();
    for cost in costs {
        *totals.entry(&cost.currency).or_default() += cost.amount;
    }
    let totals: Vec<String> = totals
        .into_iter()
        .map(|(currency, amount)| Cost::new(amount, currency).to_string())
        .collect();
    match costs.len() {
        0 => "not reported".into(),
        count if count < expected => {
            format!("{} (reported by {count} of {expected})", totals.join(" + "))
        }
        _ => totals.join(" + "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn total_cost_is_honest() {
        let cost = |amount, currency| Cost::new(amount, currency);
        assert_eq!(total_cost(&[], 2), "not reported");
        assert_eq!(
            total_cost(&[cost(1.0, "USD"), cost(0.5, "USD")], 2),
            "$1.50"
        );
        assert_eq!(
            total_cost(&[cost(1.0, "USD")], 2),
            "$1.00 (reported by 1 of 2)"
        );
        assert_eq!(
            total_cost(&[cost(1.0, "USD"), cost(2.0, "EUR")], 2),
            "2.00 EUR + $1.00"
        );
        assert_eq!(total_cost(&[cost(0.0012, "USD")], 1), "$0.0012");
    }
}
