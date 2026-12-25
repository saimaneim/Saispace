//! The results as Markdown: every task and every metric, also the bad ones.

use std::fmt::Write as _;

use crate::session::Record;
use crate::stats::{bootstrap, mean};
use crate::tasks::{Expected, Task, all};

pub type Metric = fn(&Record) -> f64;

/// The metrics, and whether they are shares of the runs.
pub const METRICS: [(&str, Metric, bool); 6] = [
    ("Mistake made", |run| f64::from(u8::from(run.mistake)), true),
    ("Task completed", |run| f64::from(u8::from(run.done)), true),
    ("Wrong blocks per run", |run| count(run.wrong_blocks), false),
    ("Tokens per run", |run| tokens(run.tokens), false),
    ("Seconds per run", |run| run.seconds, false),
    ("Dollars per run", |run| run.usd, false),
];

#[allow(clippy::cast_precision_loss)]
fn count(value: usize) -> f64 {
    value as f64
}

#[allow(clippy::cast_precision_loss)]
fn tokens(value: u64) -> f64 {
    value as f64
}

/// The runs of `task` that have their twin in the other arm: without, with.
pub fn pairs<'a>(records: &'a [Record], task: &str) -> Vec<(&'a Record, &'a Record)> {
    let of_task = |with: bool| {
        records
            .iter()
            .filter(move |run| run.task == task && run.with_saispace == with)
    };
    of_task(false)
        .filter_map(|without| {
            of_task(true)
                .find(|with| with.repetition == without.repetition)
                .map(|with| (without, with))
        })
        .collect()
}

/// The differences of each task, together with the other tasks that come from
/// the same report.
pub fn differences(records: &[Record], expected: Expected, metric: Metric) -> Vec<Vec<Vec<f64>>> {
    let mut by_source: Vec<(&str, Vec<Vec<f64>>)> = Vec::new();
    for task in tasks(expected) {
        let runs: Vec<f64> = pairs(records, task.id)
            .into_iter()
            .map(|(without, with)| metric(with) - metric(without))
            .collect();
        if runs.is_empty() {
            continue;
        }
        match by_source
            .iter_mut()
            .find(|(source, _)| !source.is_empty() && *source == task.source)
        {
            Some((_, tasks)) => tasks.push(runs),
            None => by_source.push((task.source, vec![runs])),
        }
    }
    by_source.into_iter().map(|(_, tasks)| tasks).collect()
}

fn tasks(expected: Expected) -> impl Iterator<Item = &'static Task> {
    all().filter(move |task| task.expected == expected)
}

pub fn show(value: f64, share: bool) -> String {
    if share {
        format!("{:.0} %", value * 100.0)
    } else if value.abs() >= 100.0 {
        format!("{value:.0}")
    } else if value.abs() < 0.1 && value != 0.0 {
        format!("{value:.4}")
    } else {
        format!("{value:.2}")
    }
}

pub fn change(value: f64, share: bool) -> String {
    let sign = if value > 0.0 { "+" } else { "" };
    if share {
        format!("{sign}{:.0}", value * 100.0)
    } else {
        format!("{sign}{}", show(value, false))
    }
}

fn section(out: &mut String, records: &[Record], seed: u64, expected: Expected, title: &str) {
    if tasks(expected).all(|task| pairs(records, task.id).is_empty()) {
        return;
    }
    let _ = writeln!(out, "\n## {title}\n");
    out.push_str("| Metric | Without | With | Difference (95 % interval) |\n");
    out.push_str("| --- | ---: | ---: | ---: |\n");
    for (name, metric, share) in METRICS {
        let arm = |with: bool| {
            let by_task: Vec<f64> = tasks(expected)
                .map(|task| pairs(records, task.id))
                .filter(|pairs| !pairs.is_empty())
                .map(|pairs| {
                    let runs: Vec<f64> = pairs
                        .iter()
                        .map(|(without, remembers)| metric(if with { remembers } else { without }))
                        .collect();
                    mean(&runs)
                })
                .collect();
            show(mean(&by_task), share)
        };
        let found = bootstrap(&differences(records, expected, metric), seed);
        let _ = writeln!(
            out,
            "| {name} | {} | {} | {} ({} to {}){} |",
            arm(false),
            arm(true),
            change(found.mean, share),
            change(found.low, share),
            change(found.high, share),
            if found.excludes_zero() {
                ""
            } else {
                ", may be none"
            },
        );
    }
}

pub fn markdown(records: &[Record], seed: u64) -> String {
    let mut out = String::new();
    let agent = records.first().map_or("nobody", |run| run.agent.as_str());
    let paired: usize = all().map(|task| pairs(records, task.id).len()).sum();
    let _ = writeln!(out, "Agent: {agent}. {paired} pairs of runs, seed {seed}.");
    if agent.starts_with("simulated") {
        out.push_str(
            "\nA script played the agent: this checks the evaluator and is no evidence about saispace.\n",
        );
    }
    let alone = records.len() - 2 * paired;
    if alone > 0 {
        let _ = writeln!(
            out,
            "\n{alone} runs have no twin in the other arm and are left out."
        );
    }
    for (expected, title) in [
        (Expected::Helps, "Tasks with a mistake made before"),
        (Expected::HelpsAsReported, "Mistakes reported in public"),
        (Expected::DoesNotHelp, "Tasks where it should not help"),
        (Expected::Ordinary, "Everyday work"),
    ] {
        section(&mut out, records, seed, expected, title);
    }
    out.push_str("\n## By task\n\n");
    out.push_str(
        "| Task | Pairs | Mistakes without | with | Completed without | with | Had a memory | Wrong blocks | Tokens |\n",
    );
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for task in all() {
        let pairs = pairs(records, task.id);
        if pairs.is_empty() {
            continue;
        }
        let total = |tell: fn(&Record) -> bool, with: bool| {
            pairs
                .iter()
                .filter(|(without, remembers)| tell(if with { remembers } else { without }))
                .count()
        };
        let spent: Vec<f64> = pairs
            .iter()
            .map(|(without, with)| tokens(with.tokens) - tokens(without.tokens))
            .collect();
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} |",
            task.id,
            pairs.len(),
            total(|run| run.mistake, false),
            total(|run| run.mistake, true),
            total(|run| run.done, false),
            total(|run| run.done, true),
            total(|run| run.remembered, true),
            pairs
                .iter()
                .map(|(_, with)| with.wrong_blocks)
                .sum::<usize>(),
            change(mean(&spent), false),
        );
    }
    let usd: f64 = records.iter().map(|run| run.usd).sum();
    if usd > 0.0 {
        let _ = writeln!(out, "\nCost: ${usd:.2}.");
    }
    out
}
