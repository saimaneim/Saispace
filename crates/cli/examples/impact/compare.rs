//! More than two memories on the same tasks: one results file each, and every
//! one against the first.

use std::fmt::Write as _;
use std::io;
use std::path::PathBuf;

use crate::report::{METRICS, change, differences, show};
use crate::results::{self, wrong};
use crate::session::Record;
use crate::stats::{bootstrap, mean};
use crate::tasks::{Expected, all};

/// The runs of one memory, as `name=results.jsonl`.
#[derive(Debug, Clone)]
pub struct Source {
    name: String,
    path: PathBuf,
}

impl Source {
    pub fn parse(text: &str) -> Result<Self, String> {
        let (name, path) = text.split_once('=').ok_or("write it as name=results")?;
        let path = PathBuf::from(path);
        if path.is_file() {
            Ok(Self {
                name: name.to_string(),
                path,
            })
        } else {
            Err(format!("{} does not exist", path.display()))
        }
    }
}

struct Arm {
    name: String,
    runs: Vec<Record>,
}

pub fn print(sources: &[Source], seed: u64) -> io::Result<()> {
    let arms: Vec<Arm> = sources
        .iter()
        .map(|source| {
            let runs: Vec<Record> = results::read(Some(&source.path))?;
            let both = runs.iter().any(|run| run.with_saispace)
                && runs.iter().any(|run| !run.with_saispace);
            if both {
                return Err(wrong(&format!(
                    "{} holds two memories: --with-only and --without-only write one",
                    source.path.display()
                )));
            }
            Ok(Arm {
                name: source.name.clone(),
                runs,
            })
        })
        .collect::<io::Result<_>>()?;
    print!("{}", markdown(&arms, seed));
    Ok(())
}

/// The runs of `first` and of `other` on the same task and repetition, as if
/// they came from one comparison.
fn as_pair(first: &Arm, other: &Arm) -> Vec<Record> {
    let side = |arm: &Arm, with_saispace| {
        arm.runs
            .iter()
            .cloned()
            .map(|run| Record {
                with_saispace,
                ..run
            })
            .collect::<Vec<_>>()
    };
    [side(first, false), side(other, true)].concat()
}

fn markdown(arms: &[Arm], seed: u64) -> String {
    let mut text = String::new();
    let Some((first, others)) = arms.split_first() else {
        return text;
    };
    for (expected, title) in [
        (Expected::HelpsAsReported, "Mistakes reported in public"),
        (Expected::Helps, "Tasks with a mistake made before"),
        (Expected::DoesNotHelp, "Tasks where it should not help"),
        (Expected::Ordinary, "Everyday work"),
    ] {
        let of_kind = |arm: &Arm| -> Vec<Vec<Record>> {
            all()
                .filter(|task| task.expected == expected)
                .map(|task| {
                    let runs = arm.runs.iter().filter(|run| run.task == task.id);
                    runs.cloned().collect::<Vec<_>>()
                })
                .filter(|runs| !runs.is_empty())
                .collect()
        };
        if arms.iter().all(|arm| of_kind(arm).is_empty()) {
            continue;
        }
        let _ = write!(text, "### {title}\n\n| Memory | Runs |");
        for (name, _, _) in METRICS {
            let _ = write!(text, " {name} |");
        }
        let _ = writeln!(text, "\n|---|--:|{}", "--:|".repeat(METRICS.len()));
        for arm in arms {
            let by_task = of_kind(arm);
            let runs: usize = by_task.iter().map(Vec::len).sum();
            let _ = write!(text, "| {} | {runs} |", arm.name);
            for (_, metric, share) in METRICS {
                let means: Vec<f64> = by_task
                    .iter()
                    .map(|runs| mean(&runs.iter().map(metric).collect::<Vec<_>>()))
                    .collect();
                let _ = write!(text, " {} |", show(mean(&means), share));
            }
            text.push('\n');
        }
        let _ = write!(
            text,
            "\nDifference with {}, on the runs that both have (95 % interval):\n\n| Memory |",
            first.name
        );
        for (name, _, _) in METRICS {
            let _ = write!(text, " {name} |");
        }
        let _ = writeln!(text, "\n|---|{}", "--:|".repeat(METRICS.len()));
        for other in others {
            let paired = as_pair(first, other);
            let _ = write!(text, "| {} |", other.name);
            for (_, metric, share) in METRICS {
                let found = bootstrap(&differences(&paired, expected, metric), seed);
                let _ = write!(
                    text,
                    " {} ({} to {}) |",
                    change(found.mean, share),
                    change(found.low, share),
                    change(found.high, share)
                );
            }
            text.push('\n');
        }
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm(name: &str, usd: f64, repetitions: usize) -> Arm {
        let task = all()
            .find(|task| task.expected == Expected::HelpsAsReported)
            .expect("a reported task");
        let runs = (0..repetitions)
            .map(|repetition| Record {
                agent: "claude".to_string(),
                task: task.id.to_string(),
                repetition,
                with_saispace: false,
                setting: String::new(),
                mistake: false,
                done: true,
                remembered: true,
                wrong_blocks: 0,
                tokens: 1000,
                seconds: 1.0,
                usd,
                provenance: None,
            })
            .collect();
        Arm {
            name: name.to_string(),
            runs,
        }
    }

    #[test]
    fn every_memory_is_compared_with_the_first() {
        let table = markdown(&[arm("own", 0.5, 2), arm("engram", 0.75, 2)], 1);
        assert!(table.contains("| own | 2 | 0 % | 100 % |"), "{table}");
        assert!(table.contains("| engram | 2 | 0 % | 100 % |"), "{table}");
        assert!(table.contains("+0.25 (+0.25 to +0.25)"), "{table}");
    }

    #[test]
    fn a_file_has_to_be_there() {
        assert!(Source::parse("engram").is_err());
        assert!(Source::parse("engram=/nowhere.jsonl").is_err());
    }
}
