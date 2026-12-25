//! Each tool with an empty memory of its own, filled and asked only through
//! what it documents for its users: the command line of saispace and Engram,
//! the HTTP API of claude-mem. All of them answer to one new process per
//! question (`sai`, `engram`, `curl`), so the time to start one is in all.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tempfile::TempDir;

use crate::cases::Memory;
use crate::dataset::SEARCH_LIMIT;
use crate::processes::{peak_of_tree, watched};
use crate::provenance::said;
use crate::results::wrong;
use crate::rival::{Measure, Rival, free_port};

const PROJECT: &str = "shop";
const SERVER_START: Duration = Duration::from_secs(90);
const INDEX: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub enum Tool {
    Saispace { program: PathBuf },
    Engram,
    ClaudeMem(Rival),
}

/// What a tool found, best first.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub titles: Vec<String>,
    /// How it says that it searched, when it has more than one way.
    pub mode: Option<String>,
}

impl Tool {
    /// `saispace`, `engram` or `claude-mem=<home>`, installed by `rival.sh`.
    pub fn parse(text: &str, programs: &Path) -> Result<Self, String> {
        match text {
            "saispace" => {
                let program = programs.join("sai");
                if program.is_file() {
                    Ok(Self::Saispace { program })
                } else {
                    Err(format!("{} is not built", program.display()))
                }
            }
            "engram" => Ok(Self::Engram),
            other if other.starts_with("claude-mem=") => Rival::parse(other).map(Self::ClaudeMem),
            other => Err(format!(
                "no arm is called {other}: saispace, engram or claude-mem=<home>"
            )),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Saispace { .. } => "saispace",
            Self::Engram => "engram",
            Self::ClaudeMem(_) => "claude-mem",
        }
    }

    pub fn named_version(&self) -> Option<(String, String)> {
        match self {
            Self::Saispace { .. } => None,
            Self::Engram => Some(("engram".to_string(), said("engram", &["version"]))),
            Self::ClaudeMem(rival) => Some(rival.named_version()),
        }
    }

    fn read_answer(&self, printed: &str) -> io::Result<Answer> {
        match self {
            Self::Saispace { .. } => saispace_answer(printed),
            Self::Engram => Ok(engram_answer(printed)),
            Self::ClaudeMem(_) => claude_mem_answer(printed),
        }
    }
}

struct Server {
    port: u16,
    child: Child,
}

/// One tool with one haystack.
pub struct Opened<'a> {
    tool: &'a Tool,
    root: TempDir,
    server: Option<Server>,
}

impl<'a> Opened<'a> {
    pub fn new(tool: &'a Tool) -> io::Result<Self> {
        let root = tempfile::Builder::new()
            .prefix("rivals-")
            .tempdir_in(std::env::temp_dir().canonicalize()?)?;
        let repository = root.path().join("work/shop");
        std::fs::create_dir_all(&repository)?;
        std::fs::create_dir_all(root.path().join("home"))?;
        succeeded(
            &Command::new("git")
                .args(["init", "-q"])
                .arg(&repository)
                .output()?,
        )?;
        let mut opened = Self {
            tool,
            root,
            server: None,
        };
        if let Tool::ClaudeMem(rival) = tool {
            opened.serve(rival)?;
        }
        Ok(opened)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn serve(&mut self, rival: &Rival) -> io::Result<()> {
        let port = free_port()?;
        let log = self.path("log");
        let child = rival
            .command_on(port, self.root.path(), "serve")?
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(File::create(&log)?)
            .spawn()?;
        let mut server = Server { port, child };
        let started = Instant::now();
        while !self.path("ready").exists() {
            if server.child.try_wait()?.is_some() || started.elapsed() > SERVER_START {
                return Err(io::Error::other(format!(
                    "{} did not start: {}",
                    rival.name,
                    std::fs::read_to_string(&log)?.trim()
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.server = Some(server);
        Ok(())
    }

    /// A command of the tool, which sees nothing of the user.
    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("LANG", "C.UTF-8")
            .env("HOME", self.path("home"))
            .env("SAISPACE_DB_PATH", self.path("memory.db"))
            .current_dir(self.path("work/shop"));
        command
    }

    fn api(&self, path: &str) -> Command {
        let port = self.server.as_ref().map_or(0, |server| server.port);
        let mut curl = self.command(Path::new("curl"));
        curl.args(["-sSf", "-m", "120"])
            .arg(format!("http://127.0.0.1:{port}/api/{path}"));
        curl
    }

    /// Saves every memory, one by one, as an agent would.
    pub fn fill(&self, memories: &[Memory]) -> io::Result<()> {
        for memory in memories {
            let Memory { title, content } = memory;
            let (mut command, input) = match self.tool {
                Tool::Saispace { program } => {
                    let mut save = self.command(program);
                    save.args(["memory", "save", "--kind", "note", "--title", title])
                        .args(["--content", "-"]);
                    (save, content.clone())
                }
                Tool::Engram => {
                    let mut save = self.command(Path::new("engram"));
                    save.args(["save", title, content, "--type", "note"])
                        .args(["--project", PROJECT]);
                    (save, String::new())
                }
                Tool::ClaudeMem(_) => {
                    let mut save = self.api("memory/save");
                    save.args(["-H", "content-type: application/json"])
                        .args(["--data-binary", "@-"]);
                    let note =
                        serde_json::json!({ "title": title, "text": content, "project": PROJECT });
                    (save, note.to_string())
                }
            };
            succeeded(&given(&mut command, &input)?)?;
        }
        Ok(())
    }

    /// Waits until everything saved can be found by meaning, for the tool that
    /// indexes after it answers. Returns what its index says at the end.
    pub fn settle(&self) -> io::Result<Option<String>> {
        if !matches!(self.tool, Tool::ClaudeMem(_)) {
            return Ok(None);
        }
        succeeded(&self.api("search/backfill").args(["-X", "POST"]).output()?)?;
        let started = Instant::now();
        loop {
            let status: IndexStatus =
                serde_json::from_slice(&succeeded(&self.api("search/status").output()?)?)?;
            if status.is_whole() || started.elapsed() > INDEX {
                return Ok(Some(format!(
                    "{} {}/{}",
                    status.state, status.indexed, status.total
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn search(&self, question: &str) -> Command {
        let limit = SEARCH_LIMIT.to_string();
        match self.tool {
            Tool::Saispace { program } => {
                let mut search = self.command(program);
                search.args([
                    "memory", "search", "--json", "--limit", &limit, "--", question,
                ]);
                search
            }
            Tool::Engram => {
                let mut search = self.command(Path::new("engram"));
                search
                    .args(["search", question, "--project", PROJECT])
                    .args(["--limit", &limit]);
                search
            }
            Tool::ClaudeMem(_) => {
                let mut search = self.api("search");
                search
                    .arg("-G")
                    .args(["--data-urlencode", &format!("query={question}")])
                    .args(["-d", &format!("project={PROJECT}")])
                    .args(["-d", &format!("limit={limit}")])
                    .args(["-d", "format=json"]);
                search
            }
        }
    }

    /// The answer, and the milliseconds from the start of the process to its end.
    pub fn ask(&self, question: &str) -> io::Result<(Answer, f64)> {
        let mut search = self.search(question);
        search.stdin(Stdio::null());
        let start = Instant::now();
        let output = search.output()?;
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        let printed = succeeded(&output)?;
        let answer = self.tool.read_answer(&String::from_utf8_lossy(&printed))?;
        Ok((answer, latency_ms))
    }

    /// The most memory of what answers a search: the server of the tool that
    /// has one, and the command itself of the others, asked once more so that
    /// watching it does not slow the search that is timed.
    pub fn peak_bytes(&self, question: &str) -> io::Result<u64> {
        match &self.server {
            Some(server) => peak_of_tree(&server.child),
            None => Ok(watched(&mut self.search(question))?.1),
        }
    }

    /// Closes the tool. What it spent on a model by itself, and its database.
    pub fn close(mut self) -> io::Result<(Measure, u64)> {
        let mut spent = Measure::default();
        if let Some(mut server) = self.server.take() {
            drop(server.child.stdin.take());
            server.child.wait()?;
            let before = Rival::measured(self.root.path(), "before")?;
            spent = Rival::measured(self.root.path(), "after")?;
            spent.usd -= before.usd;
            spent.tokens = spent.tokens.saturating_sub(before.tokens);
        }
        let database = match self.tool {
            Tool::Saispace { .. } => "memory.db",
            Tool::Engram => "home/.engram/engram.db",
            Tool::ClaudeMem(_) => "layer/.claude-mem/claude-mem.db",
        };
        let size = |name: String| std::fs::metadata(self.path(&name)).map_or(0, |file| file.len());
        let bytes = size(database.to_string()) + size(format!("{database}-wal"));
        Ok((spent, bytes))
    }
}

impl Drop for Opened<'_> {
    /// After a failure: its box ends when nobody holds its input.
    fn drop(&mut self) {
        if let Some(mut server) = self.server.take() {
            drop(server.child.stdin.take());
            let _ = server.child.wait();
        }
    }
}

fn given(command: &mut Command, input: &str) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    // A tool that ends without reading says why in its own words.
    let _ = stdin.write_all(input.as_bytes());
    drop(stdin);
    child.wait_with_output()
}

fn succeeded(output: &Output) -> io::Result<Vec<u8>> {
    if output.status.success() {
        Ok(output.stdout.clone())
    } else {
        Err(io::Error::other(format!(
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[derive(Deserialize)]
struct IndexStatus {
    state: String,
    #[serde(default)]
    indexed: u64,
    #[serde(default)]
    total: u64,
}

impl IndexStatus {
    fn is_whole(&self) -> bool {
        self.state == "ready" && self.indexed >= self.total
    }
}

#[derive(Deserialize)]
struct Titled {
    title: String,
}

fn saispace_answer(printed: &str) -> io::Result<Answer> {
    let hits: Vec<Titled> = serde_json::from_str(printed)?;
    Ok(Answer {
        titles: hits.into_iter().map(|hit| hit.title).collect(),
        mode: None,
    })
}

/// Its results are `[1] #2 (note) — title`, numbered from 1. A memory that
/// holds a line like that does not carry the number that comes next.
fn engram_answer(printed: &str) -> Answer {
    let mut titles = Vec::new();
    for line in printed.lines() {
        let next = format!("[{}] #", titles.len() + 1);
        if let Some((_, title)) = line
            .strip_prefix(&next)
            .and_then(|rest| rest.split_once(" — "))
        {
            titles.push(title.to_string());
        }
    }
    Answer { titles, mode: None }
}

fn claude_mem_answer(printed: &str) -> io::Result<Answer> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Found {
        observations: Vec<Titled>,
        #[serde(default)]
        keyword_fallback: bool,
    }
    let found: Found =
        serde_json::from_str(printed).map_err(|error| wrong(&format!("claude-mem: {error}")))?;
    let mode = if found.keyword_fallback {
        "words"
    } else {
        "meaning"
    };
    Ok(Answer {
        titles: found
            .observations
            .into_iter()
            .map(|observation| observation.title)
            .collect(),
        mode: Some(mode.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_titles_of_engram_are_read_in_order() {
        let printed = "Found 2 memories:\n\n[1] #2 (note) — D1:3\n    Ana: near — the river\n\
            [7] #9 (note) — not a result\n    2026-12-25 05:04:59 | project: bench\n\n\
            [2] #1 (note) — session_1\n    user: a dog\n";
        assert_eq!(engram_answer(printed).titles, ["D1:3", "session_1"]);
        let none = engram_answer("No memories found for: \"zzz\"\n");
        assert_eq!(none.titles.len(), 0);
    }

    #[test]
    fn the_titles_of_the_others_come_from_their_json() {
        let sai = saispace_answer(r#"[{"id": "1", "title": "D1:3", "rank": 1}]"#).expect("json");
        assert_eq!(sai.titles, ["D1:3"]);
        assert_eq!(saispace_answer("[]").expect("json").titles.len(), 0);
        let meaning = r#"{"observations": [{"id": 4, "title": "s2"}], "sessions": []}"#;
        let answer = claude_mem_answer(meaning).expect("json");
        assert_eq!(answer.titles, ["s2"]);
        assert_eq!(answer.mode.as_deref(), Some("meaning"));
        let words = r#"{"observations": [], "keywordFallback": true}"#;
        let answer = claude_mem_answer(words).expect("json");
        assert_eq!(answer.mode.as_deref(), Some("words"));
        assert!(claude_mem_answer("{}").is_err());
    }

    #[test]
    fn an_index_is_whole_when_it_is_ready_and_misses_nothing() {
        let status = |text| serde_json::from_str::<IndexStatus>(text).expect("json");
        assert!(status(r#"{"state": "ready", "indexed": 3, "total": 3}"#).is_whole());
        assert!(!status(r#"{"state": "ready", "indexed": 2, "total": 3}"#).is_whole());
        assert!(!status(r#"{"state": "loading"}"#).is_whole());
    }

    #[test]
    fn arms_are_told_by_name() {
        assert!(matches!(
            Tool::parse("engram", Path::new("/")),
            Ok(Tool::Engram)
        ));
        assert!(Tool::parse("claude-mem", Path::new("/")).is_err());
        assert!(Tool::parse("saispace", Path::new("/nowhere")).is_err());
    }
}
