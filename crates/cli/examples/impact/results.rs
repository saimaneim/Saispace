//! Results files: one JSON line per run, written as each one ends.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn wrong(problem: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, problem)
}

/// What an earlier call left, or nothing.
pub fn read<Record: DeserializeOwned>(path: Option<&Path>) -> io::Result<Vec<Record>> {
    let Some(path) = path.filter(|path| path.exists()) else {
        return Ok(Vec::new());
    };
    std::fs::read_to_string(path)?
        .lines()
        .map(|line| serde_json::from_str(line).map_err(io::Error::from))
        .collect()
}

pub fn append(path: Option<&Path>) -> io::Result<Option<File>> {
    path.map(|path| OpenOptions::new().create(true).append(true).open(path))
        .transpose()
}

pub fn keep(out: &mut Option<File>, record: &impl Serialize) -> io::Result<()> {
    match out {
        Some(out) => writeln!(out, "{}", serde_json::to_string(record)?),
        None => Ok(()),
    }
}
