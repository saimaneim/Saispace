//! Which haystacks are left for which tool, and the record of each question.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use clap::Parser;

use crate::cases::{Case, Dataset};
use crate::dataset::{score_top, unique_top};
use crate::provenance::Provenance;
use crate::report::{Haystack, Record, markdown, summarize};
use crate::results::{self, wrong};
use crate::tools::{Answer, Opened, Tool};

#[derive(Parser)]
#[command(about = "Compares the search of saispace, Engram and claude-mem on external datasets")]
struct Arguments {
    #[arg(long, value_enum, default_value = "longmemeval-s")]
    dataset: Dataset,
    /// The dataset: `bench/fetch_external_datasets.sh` downloads it.
    #[arg(long, required_unless_present = "report")]
    input: Option<PathBuf>,
    /// saispace, engram or claude-mem=<home where rival.sh installed it>.
    #[arg(long = "arm", default_values = ["saispace", "engram"])]
    arms: Vec<String>,
    /// Only the first haystacks: questions of `LongMemEval`, conversations of `LoCoMo`.
    #[arg(long)]
    limit: Option<usize>,
    /// With `--limit`, draws them with this seed instead of taking the first
    /// ones: `LongMemEval` comes sorted by kind of question.
    #[arg(long)]
    seed: Option<u64>,
    /// One JSON line per question. What it already holds is not asked again.
    #[arg(long)]
    out: PathBuf,
    /// Haystacks at once. With more than one, the times are of a busy machine.
    #[arg(long, default_value_t = 1)]
    jobs: usize,
    /// Asks nothing: writes again the table of what `--out` holds.
    #[arg(long)]
    report: bool,
    /// The summary as JSON instead of the Markdown table.
    #[arg(long)]
    json: bool,
    /// Folder with the `sai` to measure. By default, the one of this build.
    #[arg(long)]
    programs: Option<PathBuf>,
}

pub fn run_from_arguments() -> io::Result<()> {
    let arguments = Arguments::parse();
    if !arguments.report {
        ask_what_is_left(&arguments)?;
    }
    let records: Vec<Record> = results::read(Some(&arguments.out))?;
    if arguments.json {
        println!("{}", serde_json::to_string_pretty(&summarize(&records))?);
    } else {
        print!("{}", markdown(&records));
    }
    Ok(())
}

fn built_programs() -> io::Result<PathBuf> {
    let example = std::env::current_exe()?;
    example
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .ok_or_else(|| wrong("no build is next to this example"))
}

fn ask_what_is_left(arguments: &Arguments) -> io::Result<()> {
    let programs = match &arguments.programs {
        Some(programs) => programs.canonicalize()?,
        None => built_programs()?,
    };
    let tools: Vec<Tool> = arguments
        .arms
        .iter()
        .map(|arm| Tool::parse(arm, &programs).map_err(|problem| wrong(&problem)))
        .collect::<io::Result<_>>()?;
    let input = arguments.input.as_deref().unwrap_or(Path::new(""));
    let cases = arguments
        .dataset
        .read(input, arguments.limit, arguments.seed)?;
    let done: BTreeSet<(String, String, String)> = results::read::<Record>(Some(&arguments.out))?
        .into_iter()
        .map(|record| (record.dataset, record.case, record.arm))
        .collect();
    let stamp = Provenance::read(
        &programs,
        tools.iter().filter_map(Tool::named_version),
        arguments.seed.unwrap_or(0),
    );
    let mut out = results::append(Some(&arguments.out))?;
    let pending: Vec<(&Case, &Tool)> = cases
        .iter()
        .filter(|case| !case.questions.is_empty())
        .flat_map(|case| tools.iter().map(move |tool| (case, tool)))
        .filter(|(case, tool)| {
            !done.contains(&(
                arguments.dataset.name().to_string(),
                case.id.clone(),
                tool.name().to_string(),
            ))
        })
        .collect();
    let jobs = arguments.jobs.max(1);
    let next = AtomicUsize::new(0);
    let (send, examined) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            let (send, next, pending, stamp) = (send.clone(), &next, &pending, &stamp);
            scope.spawn(move || {
                while let Some((case, tool)) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let records = examine(tool, arguments.dataset, case, jobs, stamp);
                    if send.send((*case, *tool, records)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(send);
        for (number, (case, tool, records)) in examined.iter().enumerate() {
            let kept = records.and_then(|records| {
                records
                    .iter()
                    .try_for_each(|record| results::keep(&mut out, record))
            });
            if let Err(problem) = kept {
                next.store(pending.len(), Ordering::Relaxed);
                return Err(io::Error::other(format!(
                    "{} in {}: {problem}",
                    tool.name(),
                    case.id
                )));
            }
            eprintln!(
                "{}/{} {} {}",
                number + 1,
                pending.len(),
                case.id,
                tool.name()
            );
        }
        Ok(())
    })
}

/// Fills one tool with one haystack and asks all its questions. What stops the
/// tool from starting or saving stops the evaluation: that is ours to mend. A
/// question that it does not answer is a miss with its reason.
fn examine(
    tool: &Tool,
    dataset: Dataset,
    case: &Case,
    jobs: usize,
    stamp: &Provenance,
) -> io::Result<Vec<Record>> {
    let opened = Opened::new(tool)?;
    let start = Instant::now();
    opened.fill(&case.memories)?;
    let ingest_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let index = opened.settle()?;
    let index_ms = start.elapsed().as_secs_f64() * 1000.0;

    let mut records = Vec::new();
    for (number, question) in case.questions.iter().enumerate() {
        let (answer, latency_ms, error) = match opened.ask(&question.text) {
            Ok((answer, latency_ms)) => (answer, Some(latency_ms), None),
            Err(error) => (Answer::default(), None, Some(error.to_string())),
        };
        let returned = answer.titles.len();
        let found = unique_top(answer.titles, 10);
        let at_5 = score_top(&question.evidence, &found, 5);
        let at_10 = score_top(&question.evidence, &found, 10);
        records.push(Record {
            dataset: dataset.name().to_string(),
            case: case.id.clone(),
            question: number,
            arm: tool.name().to_string(),
            category: question.category.to_string(),
            text: question.text.clone(),
            evidence: question.evidence.clone(),
            found,
            returned,
            any_hit_at_5: at_5.0,
            any_hit_at_10: at_10.0,
            recall_all_at_5: at_5.1,
            recall_all_at_10: at_10.1,
            latency_ms,
            mode: answer.mode,
            error,
            haystack: Haystack::default(),
            jobs,
            provenance: stamp.now(),
        });
    }
    let peak_rss_bytes = opened.peak_bytes(&case.questions[0].text)?;
    let (spent, database_bytes) = opened.close()?;
    let haystack = Haystack {
        memories: case.memories.len(),
        ingest_ms,
        index_ms,
        index,
        database_bytes,
        peak_rss_bytes,
        background_usd: spent.usd,
        background_tokens: spent.tokens,
    };
    for record in &mut records {
        record.haystack = haystack.clone();
    }
    Ok(records)
}
