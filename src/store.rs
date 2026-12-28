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

/// Reads the history from `file`. With `project`, only the races of that project count.
/// Returns the races and an optional warning if some lines could not be read.
fn read_from(file: &Path, project: Option<&Path>) -> Result<(Vec<Race>, Option<String>), String> {
    let text = match std::fs::read_to_string(file) {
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
    let warning =
        (broken > 0).then(|| format!("{broken} line(s) in {} cannot be read", file.display()));
    if let Some(project) = project {
        let project = project.display().to_string();
        races.retain(|race| race.project == project);
    }
    Ok((races, warning))
}

/// Reads the history and prints any warning about broken lines to stderr.
fn read(project: Option<&Path>) -> Result<Vec<Race>, String> {
    let (races, warning) = read_from(&file()?, project)?;
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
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

/// Formats the win rate line for one project, without leading spaces.
fn format_advice(races: &[Race], names: &[&str]) -> String {
    if races.is_empty() {
        return "history: no races in this project yet".into();
    }
    let agents = numbers(races);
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
    format!("history of this project: {line}{hint}")
}

/// Short numbers for the home screen of one project.
#[derive(Debug, Default, PartialEq)]
pub struct ProjectSummary {
    /// For example "claude won   1m 40s   yesterday". `None` if there is no race yet.
    pub last_race: Option<String>,
    /// For example "claude 6     codex 3     9 races here, only a hint". `None` if no race yet.
    pub score: Option<String>,
    /// Same text as before a race in plain text, without leading spaces.
    pub advice: String,
    /// Saved prompts of this project, oldest first. Empty unless `save_prompt` is on.
    pub prompts: Vec<String>,
    /// Set if some lines in the history file could not be read.
    pub warning: Option<String>,
}

/// Returns the last race, score, advice and optional saved prompts for one project.
pub fn project_summary(
    project: &Path,
    names: &[&str],
    load_prompts: bool,
) -> Result<ProjectSummary, String> {
    let file = file()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    summary_from(&file, project, names, load_prompts, now)
}

fn summary_from(
    file: &Path,
    project: &Path,
    names: &[&str],
    load_prompts: bool,
    now: u64,
) -> Result<ProjectSummary, String> {
    let (races, warning) = read_from(file, Some(project))?;
    let advice = format_advice(&races, names);
    let Some(last) = races.last() else {
        return Ok(ProjectSummary {
            advice,
            warning,
            ..ProjectSummary::default()
        });
    };

    let who = match &last.winner {
        Some(winner) => format!("{} won", agent::one_line(winner)),
        None => "no winner".into(),
    };
    let secs = last
        .agents
        .iter()
        .map(|entry| entry.seconds)
        .max()
        .unwrap_or(0);
    let mut parts = vec![who];
    if load_prompts && let Some(prompt) = &last.prompt {
        let short = shorten(prompt, 24);
        if !short.is_empty() {
            parts.push(short);
        }
    }
    parts.push(duration(Duration::from_secs(secs)));
    parts.push(relative_time(last.time, now));
    let last_race = Some(parts.join("   "));

    let agents = numbers(&races);
    let mut is_hint = false;
    let counts: Vec<String> = names
        .iter()
        .map(|name| {
            let (wins, count) = agents.get(name).map_or((0, 0), |n| (n.wins, n.races));
            is_hint |= count < ENOUGH;
            format!("{} {wins}", agent::one_line(name))
        })
        .collect();
    let total = races.len();
    let word = if total == 1 { "race" } else { "races" };
    let hint = if is_hint { ", only a hint" } else { "" };
    let score = Some(format!(
        "{}     {total} {word} here{hint}",
        counts.join("     ")
    ));

    let mut prompts = Vec::new();
    if load_prompts {
        for race in &races {
            if let Some(prompt) = &race.prompt {
                let clean = agent::one_line(prompt).trim().to_string();
                if !clean.is_empty() && prompts.last() != Some(&clean) {
                    prompts.push(clean);
                }
            }
        }
    }

    Ok(ProjectSummary {
        last_race,
        score,
        advice,
        prompts,
        warning,
    })
}

fn shorten(text: &str, max: usize) -> String {
    let clean = agent::one_line(text);
    let trimmed = clean.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let cut: String = trimmed.chars().take(max.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}

fn relative_time(time: u64, now: u64) -> String {
    let ago = now.saturating_sub(time);
    match ago {
        0..120 => "just now".into(),
        120..3_600 => format!("{}m ago", ago / 60),
        3_600..86_400 => format!("{}h ago", ago / 3_600),
        86_400..172_800 => "yesterday".into(),
        _ => format!("{}d ago", ago / 86_400),
    }
}

/// Says how often each agent won in this project. It only informs the user.
/// twinpatch never uses these numbers to skip a race or to pick an agent.
pub fn advice(project: &Path, names: &[&str]) -> Result<String, String> {
    let races = read(Some(project))?;
    Ok(format!("  {}", format_advice(&races, names)))
}

/// Returns the statistics as text, and an optional warning about broken lines.
/// With `project`, only the races of that project count.
pub fn stats(project: Option<&Path>) -> Result<(String, Option<String>), String> {
    stats_from(&file()?, project)
}

fn stats_from(file: &Path, project: Option<&Path>) -> Result<(String, Option<String>), String> {
    let (races, warning) = read_from(file, project)?;
    if races.is_empty() {
        return Ok(("There are no races in the history yet.\n".into(), warning));
    }
    let agents = numbers(&races);
    let mut text = format!("Races: {}\n\n", races.len());
    let mut row = |cells: [&str; 7]| {
        let [name, rest @ ..] = cells;
        let rest: String = rest.iter().map(|cell| format!("{cell:<14}")).collect();
        text += format!("{name:<16}{rest}").trim_end();
        text.push('\n');
    };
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
        text += &format!("\nCross-tests changed your choice: {changed} of {total} answers\n");
    }
    if races.len() < ENOUGH as usize {
        text += "\nWith fewer than 10 races, this is only a hint.\n";
    }
    Ok((text, warning))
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

    #[test]
    fn project_summary_reads_temporary_history() {
        let path =
            std::env::temp_dir().join(format!("twinpatch-store-test-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let project = Path::new("/tmp/my-shop");
        let now = 1_000_000;

        // Missing file means no races yet, not an error.
        let empty = summary_from(&path, project, &["claude", "codex"], false, now).unwrap();
        assert_eq!(empty.last_race, None);
        assert_eq!(empty.score, None);
        assert!(empty.advice.contains("no races"), "{}", empty.advice);
        assert!(empty.prompts.is_empty());

        let entry = |name: &str, seconds: u64| Entry {
            name: name.into(),
            finished: true,
            check: Some(true),
            seconds,
            files: 1,
            added: 10,
            removed: 2,
            cost: None,
            code: None,
        };
        let race = |time, run: &str, proj: &str, winner: &str, prompt: &str, agents| {
            agent::to_json(&Race {
                time,
                run: run.into(),
                project: proj.into(),
                winner: Some(winner.into()),
                agents,
                prompt: Some(prompt.into()),
                cross: Vec::new(),
                cross_changed_choice: None,
            })
            .unwrap()
        };
        let lines = [
            race(
                now - 90_000,
                "r-1",
                "/tmp/my-shop",
                "claude",
                "first task",
                vec![entry("claude", 80), entry("codex", 100)],
            ),
            // Another project must be ignored.
            race(
                now - 10,
                "r-other",
                "/tmp/other",
                "codex",
                "other task",
                vec![entry("codex", 30)],
            ),
            race(
                now - 40,
                "r-2",
                "/tmp/my-shop",
                "codex",
                "add pagination\nnow",
                vec![entry("claude", 70), entry("codex", 100)],
            ),
            "not json{".into(),
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();

        // With load_prompts = false, prompts stay empty and are not shown in last_race.
        let summary = summary_from(&path, project, &["claude", "codex"], false, now).unwrap();
        assert_eq!(
            summary.last_race.as_deref(),
            Some("codex won   1m 40s   just now")
        );
        assert_eq!(
            summary.score.as_deref(),
            Some("claude 1     codex 1     2 races here, only a hint")
        );
        assert!(summary.advice.contains("claude won 1 of 2"));
        assert!(summary.prompts.is_empty());
        assert!(
            summary
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("1 line"))
        );

        // With load_prompts = true, prompts of this project are returned and shown in last_race.
        let with_prompts = summary_from(&path, project, &["claude", "codex"], true, now).unwrap();
        assert_eq!(
            with_prompts.last_race.as_deref(),
            Some("codex won   add pagination now   1m 40s   just now")
        );
        assert_eq!(with_prompts.prompts, ["first task", "add pagination now"]);

        // stats_from returns the table text and the warning without printing.
        let (all_text, all_warning) = stats_from(&path, None).unwrap();
        assert!(all_text.contains("Races: 3"), "{all_text}");
        assert!(all_text.contains("only a hint"), "{all_text}");
        assert!(all_warning.as_deref().is_some_and(|w| w.contains("1 line")));

        let (one_text, _) = stats_from(&path, Some(project)).unwrap();
        assert!(one_text.contains("Races: 2"), "{one_text}");

        // Relative times and 10+ races (no hint).
        assert_eq!(relative_time(now - 30, now), "just now");
        assert_eq!(relative_time(now - 300, now), "5m ago");
        assert_eq!(relative_time(now - 7_200, now), "2h ago");
        assert_eq!(relative_time(now - 90_000, now), "yesterday");
        assert_eq!(relative_time(now - 260_000, now), "3d ago");
        assert_eq!(shorten("short", 10), "short");
        assert_eq!(shorten("a very long task title here", 15), "a very long...");

        let ten = format!("{}\n", lines[0]).repeat(10);
        std::fs::write(&path, ten).unwrap();
        let ten_summary = summary_from(&path, project, &["claude", "codex"], false, now).unwrap();
        assert_eq!(
            ten_summary.score.as_deref(),
            Some("claude 10     codex 0     10 races here")
        );

        std::fs::remove_file(&path).unwrap();
    }
}
