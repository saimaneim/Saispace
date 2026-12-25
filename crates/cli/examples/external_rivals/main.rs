//! Puts the same external datasets in saispace, Engram and claude-mem through
//! the interface that each one documents, asks the same questions and scores
//! the answers alike. Method and limits: `docs/bench.md`.
//!
//! `cargo run --release -p saispace-cli --example external_rivals -- --help`

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("external_rivals: the boxes and the memory of a process need Linux");
}

#[cfg(target_os = "linux")]
mod cases;
/// `sai bench --dataset` uses more of it.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../src/bench_dataset.rs"]
mod dataset;
#[cfg(target_os = "linux")]
mod evaluation;
#[cfg(target_os = "linux")]
mod processes;
#[cfg(target_os = "linux")]
#[path = "../impact/provenance.rs"]
mod provenance;
#[cfg(target_os = "linux")]
mod report;
#[cfg(target_os = "linux")]
#[path = "../impact/results.rs"]
mod results;
/// The evaluation with an agent uses more of these.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../impact/rival.rs"]
mod rival;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../impact/stats.rs"]
mod stats;
#[cfg(target_os = "linux")]
mod tools;

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    evaluation::run_from_arguments()
}
