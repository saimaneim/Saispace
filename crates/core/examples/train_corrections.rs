//! Rebuilds `crates/core/src/correction_model.bin`, the filter that decides
//! which prompts the agent is asked to judge.
//!
//! ```sh
//! cargo run --release -p saispace-core --example train_corrections -- real.jsonl [extra.jsonl]
//! ```
//!
//! Each file holds labelled prompts, one JSON object per line:
//! `{"prompt": "...", "correction": true, "session": "..."}`. The first has
//! prompts of real coding sessions: they are private and stay out of the
//! repository, so only their owner can rebuild the published weights. The
//! second adds prompts of other people at a lower weight; `docs/bench.md` says
//! which. `bench/holdout/` is never read here.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use saispace_core::correction_model::{WEIGHTS, features};
use saispace_core::learning::{is_correction, own_words, written_by_harness};
use std::collections::BTreeMap;
use std::path::Path;

const FOLDS: usize = 5;
const EPOCHS: usize = 40;
const DECAY: f64 = 3e-4;
/// How much a prompt of the second file counts next to one of the first.
const EXTRA_WEIGHT: f64 = 0.2;
/// Share of the corrections in sessions the model did not see that have to
/// reach the agent, by a rule or by the filter.
const MIN_RECALL: f64 = 0.85;

#[derive(serde::Deserialize)]
struct Labelled {
    prompt: String,
    correction: bool,
    #[serde(default)]
    session: String,
}

struct Example {
    slots: Vec<usize>,
    rule: bool,
    correction: bool,
    session: String,
    weight: f64,
}

fn load(path: &str, weight: f64) -> Vec<Example> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Labelled>(line).expect("a labelled prompt"))
        .map(|row| (own_words(&row.prompt), row))
        .filter(|(words, _)| !words.trim().is_empty() && !written_by_harness(words))
        .map(|(words, row)| Example {
            slots: features(&words),
            rule: is_correction(&row.prompt),
            correction: row.correction,
            session: row.session,
            weight,
        })
        .collect()
}

/// Xorshift: the same shuffle on every machine.
struct Shuffler(u64);

impl Shuffler {
    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            items.swap(i, (self.0 % (i as u64 + 1)) as usize);
        }
    }
}

fn score(weights: &[f64], slots: &[usize]) -> f64 {
    slots.iter().map(|&slot| weights[slot]).sum::<f64>() / (slots.len() as f64).sqrt()
}

/// Logistic regression by averaged stochastic gradient descent.
fn train(examples: &[&Example]) -> Vec<f64> {
    let share = |correction: bool| {
        let of_kind = examples.iter().filter(|e| e.correction == correction);
        of_kind.map(|e| e.weight).sum::<f64>()
    };
    let balance = share(false) / share(true);
    let mut order = examples.to_vec();
    let mut shuffler = Shuffler(42);
    let mut weights = vec![0.0; WEIGHTS];
    let mut average = vec![0.0; WEIGHTS];
    let averaged = EPOCHS / 2;
    let mut shrink = 1.0;
    for epoch in 0..EPOCHS {
        let rate = 2.0 / (1.0 + 0.05 * epoch as f64);
        shuffler.shuffle(&mut order);
        for example in &order {
            let predicted = 1.0 / (1.0 + (-shrink * score(&weights, &example.slots)).exp());
            shrink *= 1.0 - rate * DECAY;
            let error = predicted - f64::from(u8::from(example.correction));
            let kind = if example.correction { balance } else { 1.0 };
            let step =
                rate * example.weight * kind * error / (example.slots.len() as f64).sqrt() / shrink;
            for &slot in &example.slots {
                weights[slot] -= step;
            }
        }
        if epoch >= EPOCHS - averaged {
            for (sum, weight) in average.iter_mut().zip(&weights) {
                *sum += weight * shrink / averaged as f64;
            }
        }
    }
    average
}

/// A prompt as a model that never saw its session scores it.
struct Judged<'e> {
    example: &'e Example,
    score: f64,
}

/// Whole sessions go to one fold: the prompts of a session resemble each other.
fn fold_of_session(real: &[Example]) -> BTreeMap<&str, usize> {
    let mut sizes = BTreeMap::<&str, usize>::new();
    for example in real {
        *sizes.entry(&example.session).or_default() += 1;
    }
    let mut sessions: Vec<_> = sizes.into_iter().collect();
    sessions.sort_by_key(|(session, size)| (std::cmp::Reverse(*size), *session));
    let mut filled = [0; FOLDS];
    sessions
        .into_iter()
        .map(|(session, size)| {
            let fold = (0..FOLDS).min_by_key(|fold| filled[*fold]).expect("a fold");
            filled[fold] += size;
            (session, fold)
        })
        .collect()
}

fn cross_validate<'e>(real: &'e [Example], extra: &[Example]) -> Vec<Judged<'e>> {
    let folds = &fold_of_session(real);
    std::thread::scope(|scope| {
        let running: Vec<_> = (0..FOLDS)
            .map(|fold| {
                scope.spawn(move || {
                    let (held, rest): (Vec<_>, Vec<_>) = real
                        .iter()
                        .partition(|example| folds[example.session.as_str()] == fold);
                    let weights = train(&rest.into_iter().chain(extra).collect::<Vec<_>>());
                    held.into_iter()
                        .map(|example| Judged {
                            example,
                            score: score(&weights, &example.slots),
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        running
            .into_iter()
            .flat_map(|fold| fold.join().expect("fold"))
            .collect()
    })
}

/// Share of the corrections and of the other prompts that `accepts` takes.
fn shares(judged: &[Judged], accepts: impl Fn(&Judged) -> bool) -> (f64, f64) {
    let share = |correction: bool| {
        let of_kind = judged.iter().filter(|j| j.example.correction == correction);
        of_kind.clone().filter(|j| accepts(j)).count() as f64 / of_kind.count().max(1) as f64
    };
    (share(true), share(false))
}

/// The highest limit that still lets `MIN_RECALL` of the corrections through.
fn choose(judged: &[Judged]) -> f64 {
    (-100..100)
        .rev()
        .map(|step| f64::from(step) / 20.0)
        .find(|limit| shares(judged, |j| j.example.rule || j.score > *limit).0 >= MIN_RECALL)
        .expect("a limit")
}

fn average_precision(judged: &[Judged]) -> f64 {
    let mut ranked: Vec<_> = judged.iter().collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut found = 0.0;
    let mut sum = 0.0;
    for (at, one) in ranked.iter().enumerate() {
        if one.example.correction {
            found += 1.0;
            sum += found / (at + 1) as f64;
        }
    }
    sum / found
}

fn write_model(weights: &[f64], limit: f64) -> usize {
    let largest = weights.iter().fold(0.0_f64, |max, w| max.max(w.abs()));
    let scale = largest / f64::from(i8::MAX);
    let mut model = Vec::with_capacity(WEIGHTS + 8);
    for value in [scale, limit] {
        model.extend((value as f32).to_le_bytes());
    }
    model.extend(
        weights
            .iter()
            .map(|w| ((w / scale).round() as i8).to_le_bytes()[0]),
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/correction_model.bin");
    std::fs::write(path, &model).expect("write the model");
    model.len()
}

fn main() {
    let mut files = std::env::args().skip(1);
    let real = load(&files.next().expect("a file of real prompts"), 1.0);
    let extra = files
        .next()
        .map_or_else(Vec::new, |path| load(&path, EXTRA_WEIGHT));

    let judged = cross_validate(&real, &extra);
    let limit = choose(&judged);
    let rules = shares(&judged, |j| j.example.rule);
    let asked = shares(&judged, |j| j.example.rule || j.score > limit);
    println!(
        "{} prompts of sessions the model did not see, average precision {:.3}",
        judged.len(),
        average_precision(&judged)
    );
    for (name, (corrections, others)) in [("rules", rules), ("rules or filter", asked)] {
        println!("{name:<16} {corrections:.3} of the corrections, {others:.3} of the rest");
    }

    let weights = train(&real.iter().chain(&extra).collect::<Vec<_>>());
    println!("model: {} bytes", write_model(&weights, limit));
}
