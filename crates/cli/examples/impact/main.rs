//! Runs the same tasks with and without saispace and compares how often a
//! known mistake comes back. Method and limits: `docs/impact.md`.
//!
//! `cargo build -p saispace-cli -p saispace-mcp && cargo run -p saispace-cli --example impact`

#[cfg(not(unix))]
fn main() {
    eprintln!("impact: the tasks are shell scripts, run it on Linux or macOS");
}

#[cfg(unix)]
mod arms;
#[cfg(unix)]
mod claude;
#[cfg(unix)]
mod compare;
#[cfg(unix)]
mod evaluation;
#[cfg(unix)]
mod guards;
#[cfg(unix)]
mod lab;
#[cfg(unix)]
mod opencode;
#[cfg(unix)]
mod provenance;
#[cfg(unix)]
mod real_use;
#[cfg(unix)]
mod report;
#[cfg(unix)]
mod reported;
#[cfg(unix)]
mod results;
#[cfg(unix)]
mod rival;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod simulated;
#[cfg(unix)]
mod stats;
#[cfg(unix)]
mod tasks;
#[cfg(all(test, unix))]
mod tests;
#[cfg(unix)]
mod token_tax;
#[cfg(unix)]
mod traps;

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    evaluation::run_from_arguments()
}
