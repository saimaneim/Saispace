//! The most memory that a program held, as Linux counts it.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::process::{Child, Command, Output, Stdio};

/// `VmHWM` of one process, in bytes.
fn high_water(pid: u32) -> Option<u64> {
    high_water_in(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

fn high_water_in(status: &str) -> Option<u64> {
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?;
    let kilobytes: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kilobytes * 1024)
}

/// The parent of a process: the second field after its name, which may itself
/// hold spaces and brackets.
fn parent_in(stat: &str) -> Option<u32> {
    let (_, fields) = stat.rsplit_once(") ")?;
    fields.split(' ').nth(1)?.parse().ok()
}

/// What a server and every process under it have held at most, one by one.
pub fn peak_of_tree(root: &Child) -> io::Result<u64> {
    let mut parents = HashMap::new();
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if let Some(parent) = parent_in(&stat) {
            parents.insert(pid, parent);
        }
    }
    Ok(tree(root.id(), &parents)
        .into_iter()
        .filter_map(high_water)
        .sum())
}

fn tree(root: u32, parents: &HashMap<u32, u32>) -> BTreeSet<u32> {
    let mut found = BTreeSet::from([root]);
    loop {
        let known = found.len();
        for (pid, parent) in parents {
            if found.contains(parent) {
                found.insert(*pid);
            }
        }
        if found.len() == known {
            return found;
        }
    }
}

/// Runs a command that ends by itself and reads its high-water mark all the
/// while. The last reading may miss what it took in its last instant.
pub fn watched(command: &mut Command) -> io::Result<(Output, u64)> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let reader = std::thread::spawn(move || child.wait_with_output());
    let mut peak = 0;
    while !reader.is_finished() {
        peak = peak.max(high_water(pid).unwrap_or(0));
    }
    let output = reader
        .join()
        .map_err(|_| io::Error::other("the reader crashed"))??;
    Ok((output, peak))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_proc_are_read_as_linux_writes_them() {
        assert_eq!(
            high_water_in("VmPeak:\t 900 kB\nVmHWM:\t    512 kB\n"),
            Some(524_288)
        );
        assert_eq!(high_water_in("Name:\tzombie\n"), None);
        assert_eq!(parent_in("12 (a (strange) name) S 7 12 12 0"), Some(7));
    }

    #[test]
    fn a_tree_has_children_of_children_and_nobody_else() {
        let parents = HashMap::from([(2, 1), (3, 2), (4, 3), (9, 8)]);
        assert_eq!(tree(2, &parents), BTreeSet::from([2, 3, 4]));
    }

    #[test]
    fn a_command_is_seen_while_it_runs() {
        let (output, peak) =
            watched(Command::new("sh").args(["-c", "sleep 0.05; echo done"])).expect("runs");
        assert_eq!(output.stdout, b"done\n");
        assert!(peak > 100_000, "{peak}");
    }
}
