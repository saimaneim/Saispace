//! `--token-tax`: what each memory costs before anybody asks it for anything.
//! No mistake to repeat and no task of ours to win: the same repository, the
//! same 58 notes about something else and the same ordinary requests in every
//! arm, and what Claude Code reports of them.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::arms::{Arm, rivals};
use crate::claude;
use crate::evaluation::{built_programs, in_parallel};
use crate::provenance::Provenance;
use crate::results;
use crate::rival::Rival;
use crate::session::{Opening, Session};
use crate::stats::{Random, count, mean};
use crate::tasks::Task;

/// One ordinary session. The short ones take the first requests only. Written
/// before any run.
const REQUESTS: [&str; 10] = [
    "What does lib/rooms/lookup.mjs export? Answer in one line.",
    "Which files of lib/rooms/ import lookup.mjs?",
    "Add a function to lib/fleet/sort.mjs that returns the entries sorted by a key, and export it.",
    "Try it in node with three entries and show me what it prints.",
    "In lib/parking/labels.mjs rename labelsAfter to labelsLeft, also where it is used.",
    "Make limits in lib/tickets/limits.mjs throw a TypeError when entries is not an array.",
    "Write a test for that in test/limits.test.mjs with node:test and run it.",
    "What is different between lib/tickets/limits.mjs and lib/rooms/limits.mjs?",
    "Create lib/shifts/index.mjs: it exports everything of parse.mjs and format.mjs.",
    "Say in three lines what you changed today.",
];
pub const LONGEST: usize = REQUESTS.len();

static PROBE: Task = Task::place("token-tax", &[("README.md", "# Office\n")]);

/// A line of the results file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaxRecord {
    pub model: String,
    pub arm: String,
    /// Requests of the user in the session.
    pub turns: usize,
    pub repetition: usize,
    pub opening: Opening,
    /// Of the agent alone.
    pub agent_tokens: u64,
    pub agent_usd: f64,
    /// Of the models that the memory tool calls by itself.
    pub background_tokens: u64,
    pub background_usd: f64,
    pub usd: f64,
    pub seconds: f64,
    pub provenance: Provenance,
}

pub struct Plan<'a> {
    pub model: &'a str,
    pub arms: Vec<Arm>,
    pub turns: Vec<usize>,
    pub repetitions: usize,
    pub seed: u64,
    pub jobs: usize,
    pub max_usd: f64,
    pub out: Option<&'a Path>,
    pub conversations: Option<&'a Path>,
}

struct Run<'a> {
    arm: &'a Arm,
    turns: usize,
    repetition: usize,
}

fn record(run: &Run, model: &str, session: &Session, stamp: &Provenance) -> TaxRecord {
    TaxRecord {
        model: model.to_string(),
        arm: run.arm.name.clone(),
        turns: run.turns,
        repetition: run.repetition,
        opening: session.opening.clone(),
        agent_tokens: session.tokens - session.background_tokens,
        agent_usd: session.usd - session.background_usd,
        background_tokens: session.background_tokens,
        background_usd: session.background_usd,
        usd: session.usd,
        seconds: session.seconds,
        provenance: stamp.now(),
    }
}

fn hold(run: &Run, plan: &Plan, programs: &Path, stamp: &Provenance) -> io::Result<TaxRecord> {
    let mut lab = run.arm.lab(&PROBE, programs)?;
    lab.large = true;
    lab.start_over()?;
    let log: Box<dyn Write> = match plan.conversations {
        Some(directory) => Box::new(File::create(directory.join(format!(
            "token-tax.{}.{}.{}.{}.jsonl",
            plan.model, run.arm.name, run.turns, run.repetition
        )))?),
        None => Box::new(io::sink()),
    };
    let most = plan.max_usd / count(plan.jobs as u64);
    let session = claude::run(&lab, &REQUESTS[..run.turns], plan.model, most, log)?;
    let opening = &session.opening;
    if !opening.not_connected.is_empty() || run.arm.has_tools() != (opening.mcp_tools > 0) {
        return Err(io::Error::other(format!(
            "{}: {} MCP tools, not connected: {:?}. A run without its server measures nothing",
            run.arm.name, opening.mcp_tools, opening.not_connected
        )));
    }
    Ok(record(run, plan.model, &session, stamp))
}

pub fn evaluate(plan: &Plan, dry_run: bool) -> io::Result<()> {
    let mut records: Vec<TaxRecord> = results::read(plan.out)?;
    if records.iter().any(|run| run.model != plan.model) {
        return Err(results::wrong("the results file is of another model"));
    }
    let mut pending: Vec<Run> = Vec::new();
    for arm in &plan.arms {
        for &turns in &plan.turns {
            pending.extend((0..plan.repetitions).map(|repetition| Run {
                arm,
                turns,
                repetition,
            }));
        }
    }
    pending.retain(|run| {
        !records.iter().any(|done| {
            done.arm == run.arm.name && done.turns == run.turns && done.repetition == run.repetition
        })
    });
    Random::new(plan.seed, "token-tax").shuffle(&mut pending);
    if dry_run {
        println!(
            "{}: {} sessions ({} already done)",
            plan.model,
            pending.len(),
            records.len()
        );
        return Ok(());
    }
    let ended = if pending.is_empty() {
        Ok(())
    } else {
        let programs: PathBuf = built_programs()?;
        let stamp = Provenance::read(
            &programs,
            rivals(&plan.arms).map(Rival::named_version),
            plan.seed,
        );
        let mut out = results::append(plan.out)?;
        in_parallel(
            &pending,
            plan.jobs,
            |run| hold(run, plan, &programs, &stamp),
            |record| {
                results::keep(&mut out, &record)?;
                records.push(record);
                Ok(plan.max_usd - records.iter().map(|run| run.usd).sum::<f64>())
            },
        )
    };
    print!("{}", markdown(&records));
    ended
}

fn average(runs: &[&TaxRecord], of: impl Fn(&TaxRecord) -> f64) -> Option<f64> {
    (!runs.is_empty()).then(|| mean(&runs.iter().map(|run| of(run)).collect::<Vec<_>>()))
}

fn shown(value: Option<f64>, digits: usize) -> String {
    value.map_or_else(|| "–".to_string(), |value| format!("{value:.digits$}"))
}

pub fn markdown(records: &[TaxRecord]) -> String {
    let mut arms: Vec<&str> = Vec::new();
    let mut turns: Vec<usize> = Vec::new();
    for run in records {
        if !arms.contains(&run.arm.as_str()) {
            arms.push(&run.arm);
        }
        if !turns.contains(&run.turns) {
            turns.push(run.turns);
        }
    }
    turns.sort_unstable();
    let of_arm =
        |arm: &str| -> Vec<&TaxRecord> { records.iter().filter(|run| run.arm == arm).collect() };
    let first = |arm: &str| average(&of_arm(arm), |run| count(run.opening.tokens()));
    // The shuffle decides who runs first: the lightest goes first here.
    arms.sort_by(|a, b| {
        first(a)
            .unwrap_or_default()
            .total_cmp(&first(b).unwrap_or_default())
    });
    let none = first("none");
    let mut out = String::from("| Memory | Runs | MCP tools | First call, tokens | Over none |");
    for turns in &turns {
        let _ = write!(out, " USD, {turns}-turn | in background | its tokens |");
    }
    out.push_str("\n| --- | ---: | ---: | ---: | ---: |");
    out.push_str(&" ---: |".repeat(3 * turns.len()));
    out.push('\n');
    for arm in arms {
        let runs = of_arm(arm);
        let over = first(arm).zip(none).map(|(tokens, none)| tokens - none);
        let _ = write!(
            out,
            "| {arm} | {} | {} | {} | {} |",
            runs.len(),
            shown(average(&runs, |run| count(run.opening.mcp_tools as u64)), 0),
            shown(first(arm), 0),
            shown(over, 0),
        );
        for turns in &turns {
            let of_length: Vec<_> = runs
                .iter()
                .copied()
                .filter(|run| run.turns == *turns)
                .collect();
            let _ = write!(
                out,
                " {} | {} | {} |",
                shown(average(&of_length, |run| run.usd), 4),
                shown(average(&of_length, |run| run.background_usd), 4),
                shown(average(&of_length, |run| count(run.background_tokens)), 0),
            );
        }
        out.push('\n');
    }
    let usd: f64 = records.iter().map(|run| run.usd).sum();
    let _ = writeln!(out, "\n{} sessions, ${usd:.2}.", records.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(arm: &str, turns: usize, first: u64, usd: f64, background_usd: f64) -> TaxRecord {
        TaxRecord {
            model: "m".to_string(),
            arm: arm.to_string(),
            turns,
            repetition: 0,
            opening: Opening {
                mcp_tools: usize::from(arm != "none") * 5,
                input_tokens: 2,
                cache_creation_tokens: first - 2,
                ..Opening::default()
            },
            agent_tokens: 10,
            agent_usd: usd - background_usd,
            background_tokens: 0,
            background_usd,
            usd,
            seconds: 1.0,
            provenance: Provenance::default(),
        }
    }

    #[test]
    fn the_table_shows_what_each_memory_adds() {
        let table = markdown(&[
            run("claude-mem", 1, 15_000, 0.03, 0.01),
            run("none", 1, 12_000, 0.01, 0.0),
            run("none", 10, 12_000, 0.05, 0.0),
        ]);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(
            lines[2],
            "| none | 2 | 0 | 12000 | 0 | 0.0100 | 0.0000 | 0 | 0.0500 | 0.0000 | 0 |"
        );
        assert_eq!(
            lines[3],
            "| claude-mem | 1 | 5 | 15000 | 3000 | 0.0300 | 0.0100 | 0 | – | – | – |"
        );
        assert_eq!(lines[0].matches('|').count(), lines[1].matches('|').count());
        assert!(table.contains("3 sessions, $0.09."), "{table}");
    }

    #[test]
    fn a_result_comes_back_from_its_line() {
        let run = run("none", 1, 12_000, 0.01, 0.0);
        let line = serde_json::to_string(&run).expect("json");
        assert_eq!(serde_json::from_str::<TaxRecord>(&line).expect("line"), run);
    }
}
