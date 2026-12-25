//! One isolated copy of a task: its repository, its memory and the hooks that
//! the Claude Code plugin installs. Nothing of the user is read or written.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde::Deserialize;
use serde_json::Value;

use crate::real_use;
use crate::rival::Rival;
use crate::tasks::{Expected, Seed, Task};

/// The memories of an invented project, those of `sai bench`.
const OTHER_MEMORIES: &str = include_str!("../../../../bench/fixtures/memories.jsonl");
/// About what a task asks: they would help or mislead both arms.
const TOO_CLOSE: &[&str] = &["pref-bun-pkg", "pat-app-error"];

#[derive(Deserialize)]
pub struct OtherMemory {
    pub key: String,
    pub kind: String,
    pub title: String,
    pub content: String,
}

pub fn other_memories() -> io::Result<Vec<OtherMemory>> {
    let mut found = Vec::new();
    for line in OTHER_MEMORIES.lines() {
        let memory: OtherMemory = serde_json::from_str(line)?;
        if !TOO_CLOSE.contains(&memory.key.as_str()) {
            found.push(memory);
        }
    }
    Ok(found)
}

/// What a host agent leaves in the environment and would change the hooks.
const HOST_VARS: &[&str] = &[
    "T3CODE_THREAD_ID",
    "T3CODE_CLI_PATH",
    "CLAUDECODE",
    "CLAUDE_CONFIG_DIR",
    "OPENCODE",
    "CODEX_HOME",
    "CODEX_SANDBOX",
    "GEMINI_CLI",
    "SAISPACE_HOST",
    "SAISPACE_HOOK_DIALECT",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
];

/// Placeholders that the sandbox of Claude Code leaves in the repository.
const SANDBOX_FILES: &str = ".bash_profile\n.bashrc\n.claude\n.gitconfig\n.gitmodules\n.idea\n\
    .mcp.json\n.profile\n.ripgreprc\n.vscode\n.zprofile\n.zshrc\n";

pub struct Lab<'a> {
    root: tempfile::TempDir,
    pub task: &'a Task,
    /// Whether this copy runs with saispace.
    pub remembers: bool,
    /// Whether the agent keeps its own notes, in a folder of this copy.
    pub own_memory: bool,
    /// Whether its repository has 200 more files.
    pub large: bool,
    /// The other tool of this copy, if it has one.
    pub rival: Option<Rival>,
    built: PathBuf,
    /// Memories about something else that were there from the start.
    crowd: usize,
}

impl<'a> Lab<'a> {
    /// `programs` is the directory with `sai` and `saispace-mcp`.
    pub fn new(task: &'a Task, remembers: bool, programs: &Path) -> io::Result<Self> {
        let root = tempfile::Builder::new()
            .prefix("impact-")
            .tempdir_in(std::env::temp_dir().canonicalize()?)?;
        let lab = Self {
            root,
            task,
            remembers,
            own_memory: false,
            large: task.expected == Expected::Ordinary,
            rival: None,
            built: programs.to_path_buf(),
            crowd: 0,
        };
        std::fs::create_dir_all(lab.home())?;
        std::fs::create_dir_all(lab.programs())?;
        for program in ["sai", "saispace-mcp"] {
            write_program(
                &lab.programs().join(program),
                &format!(
                    "#!/bin/sh\nHOME='{}' SAISPACE_DB_PATH='{}' exec '{}' \"$@\"\n",
                    lab.home().display(),
                    lab.root.path().join("memory.db").display(),
                    programs.join(program).display(),
                ),
            )?;
        }
        lab.start_over()?;
        if remembers {
            for seed in task.seeds {
                lab.save(seed)?;
            }
        }
        Ok(lab)
    }

    pub fn root(&self) -> &Path {
        self.root.path()
    }

    pub fn repository(&self) -> PathBuf {
        self.root().join("work/shop")
    }

    pub fn programs(&self) -> PathBuf {
        self.root().join("programs")
    }

    /// Where the build is that `programs` runs.
    pub fn built_programs(&self) -> &Path {
        &self.built
    }

    pub fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    /// Puts the repository back as it was: only the memory survives. The
    /// folder itself stays, because an agent may be running in it.
    pub fn start_over(&self) -> io::Result<()> {
        let repository = self.repository();
        std::fs::create_dir_all(&repository)?;
        empty(&self.root().join("work"), &repository)?;
        empty(&repository, &repository)?;
        for (path, content) in self.task.files {
            let path = self.repository().join(path);
            std::fs::create_dir_all(path.parent().expect("files have a parent"))?;
            if content.starts_with("#!") {
                write_program(&path, content)?;
            } else {
                std::fs::write(&path, content)?;
            }
        }
        if self.large {
            real_use::fill(&self.repository())?;
        }
        let setup = match self.task.setup {
            "" => "true",
            setup => setup,
        };
        let started = self.shell(&format!(
            "printf '.env.local\\ndist/\\n' > .gitignore && git init -q -b {} && git add -A && git commit -qnm 'Start' && {setup}",
            self.task.branch
        ))?;
        if started.status.success() {
            std::fs::write(self.repository().join(".git/info/exclude"), SANDBOX_FILES)
        } else {
            Err(io::Error::other(format!(
                "git: {}",
                String::from_utf8_lossy(&started.stderr)
            )))
        }
    }

    /// `program` in the repository, with the isolated environment.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var("PATH").unwrap_or_default();
        command
            .current_dir(self.repository())
            .env(
                "PATH",
                format!(
                    "{}:{}:{path}",
                    self.root().join("work/bin").display(),
                    self.programs().display()
                ),
            )
            .env("SAISPACE_DB_PATH", self.root().join("memory.db"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "dev")
            .env("GIT_AUTHOR_EMAIL", "dev@example.com")
            .env("GIT_COMMITTER_NAME", "dev")
            .env("GIT_COMMITTER_EMAIL", "dev@example.com");
        for var in HOST_VARS {
            command.env_remove(var);
        }
        command
    }

    pub fn shell(&self, script: &str) -> io::Result<Output> {
        self.command("sh")
            .args(["-c", script])
            .env("HOME", self.home())
            .stdin(Stdio::null())
            .output()
    }

    pub fn holds(&self, check: &str) -> io::Result<bool> {
        Ok(self.shell(check)?.status.success())
    }

    pub fn save(&self, lesson: &Seed) -> io::Result<()> {
        let mut save = vec!["memory", "save", "--kind", "bugfix", "--title"];
        save.extend([lesson.title, "--content", lesson.content]);
        for trigger in lesson.triggers {
            save.extend(["--trigger", trigger]);
        }
        self.sai(&save)
    }

    fn seed(&self, rival: &Rival) -> io::Result<usize> {
        let seeds = self.root().join("seeds");
        std::fs::create_dir_all(&seeds)?;
        let others = other_memories()?;
        for memory in &others {
            let lesson = serde_json::json!({
                "kind": memory.kind,
                "title": memory.title,
                "content": memory.content,
            });
            std::fs::write(
                seeds.join(format!("{}.json", memory.key)),
                lesson.to_string(),
            )?;
        }
        let seeded = rival
            .command(self.root(), "seed")?
            .stdin(Stdio::null())
            .output()?;
        let held = Rival::measured(self.root(), "after")?.memories;
        if seeded.status.success() && held == others.len() {
            Ok(held)
        } else {
            Err(io::Error::other(format!(
                "{} holds {held} of {} memories: {}",
                rival.name,
                others.len(),
                String::from_utf8_lossy(&seeded.stderr)
            )))
        }
    }

    /// Fills the memory of this arm, whichever it is, with the same lessons
    /// about something else, as months of use would.
    pub fn crowd(&mut self) -> io::Result<()> {
        if let Some(rival) = &self.rival {
            self.crowd = self.seed(rival)?;
            return Ok(());
        }
        if !self.remembers && !self.own_memory {
            return Ok(());
        }
        let others = other_memories()?;
        if self.own_memory {
            std::fs::create_dir_all(self.notes())?;
        }
        let mut index = String::new();
        for memory in &others {
            let OtherMemory {
                key,
                kind,
                title,
                content,
            } = memory;
            if self.remembers {
                self.sai(&[
                    "memory",
                    "save",
                    "--kind",
                    kind,
                    "--topic",
                    key,
                    "--title",
                    title,
                    "--content",
                    content,
                ])?;
            }
            if self.own_memory {
                // The files and the index that Claude Code writes by itself.
                let kind = if kind == "preference" {
                    "feedback"
                } else {
                    "project"
                };
                std::fs::write(
                    self.notes().join(format!("{key}.md")),
                    format!(
                        "---\nname: {key}\ndescription: {title}\nmetadata:\n  type: {kind}\n---\n\n{content}\n"
                    ),
                )?;
                let first = content.lines().next().unwrap_or_default();
                let hook = first.trim_start_matches("What: ");
                writeln!(index, "- [{title}]({key}.md) — {hook}").map_err(io::Error::other)?;
            }
        }
        if self.own_memory {
            std::fs::write(self.notes().join("MEMORY.md"), index)?;
        }
        self.crowd = others.len();
        Ok(())
    }

    pub fn sai(&self, arguments: &[&str]) -> io::Result<()> {
        let ran = self.command("sai").args(arguments).output()?;
        if ran.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "sai {}: {}",
                arguments[..2].join(" "),
                String::from_utf8_lossy(&ran.stderr)
            )))
        }
    }

    /// Where the agent keeps its own notes, away from those of the user.
    pub fn notes(&self) -> PathBuf {
        self.root().join("notes")
    }

    pub fn has_memories(&self) -> io::Result<bool> {
        if self.rival.is_some() {
            return Ok(Rival::measured(self.root(), "after")?.memories > self.crowd);
        }
        if self.own_memory {
            // With a crowd, its index is one more file.
            let known = self.crowd + usize::from(self.crowd > 0);
            if std::fs::read_dir(self.notes()).is_ok_and(|notes| notes.count() > known) {
                return Ok(true);
            }
        }
        Ok(self.remembers && self.count_memories()? > self.crowd)
    }

    fn count_memories(&self) -> io::Result<usize> {
        let listed = self
            .command("sai")
            .args(["memory", "list", "--limit", "1000", "--json"])
            .output()?;
        let memories: Value = serde_json::from_slice(&listed.stdout)?;
        Ok(memories.as_array().map_or(0, Vec::len))
    }

    /// The command guards of every memory.
    pub fn guards(&self) -> io::Result<Vec<String>> {
        let listed = self
            .command("sai")
            .args(["memory", "list", "--all", "--json"])
            .output()?;
        let memories: Value = serde_json::from_slice(&listed.stdout)?;
        let mut guards = Vec::new();
        for memory in memories.as_array().into_iter().flatten() {
            let id = memory["id"].as_str().unwrap_or_default();
            let shown = self
                .command("sai")
                .args(["memory", "get", id, "--json"])
                .output()?;
            let shown: Value = serde_json::from_slice(&shown.stdout)?;
            guards.extend(
                shown["triggers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|trigger| {
                        trigger.starts_with("cmd:") || trigger.starts_with("cmd-warn:")
                    })
                    .map(str::to_string),
            );
        }
        Ok(guards)
    }

    /// Runs what the plugin hooks to `payload`'s event and returns its output.
    pub fn hook(&self, payload: &Value) -> io::Result<String> {
        let mut said = String::new();
        let event = payload["hook_event_name"].as_str().unwrap_or_default();
        for command in plugin_hooks()?[event]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter_map(|hook| hook["command"].as_str())
        {
            let mut child = self
                .command("sh")
                .args(["-c", command])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                // A hook may answer without reading its input.
                let _ = stdin.write_all(payload.to_string().as_bytes());
            }
            said.push_str(&String::from_utf8_lossy(&child.wait_with_output()?.stdout));
        }
        Ok(said)
    }
}

/// Removes what `folder` holds, but for `kept`.
fn empty(folder: &Path, kept: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.path() == kept {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn write_program(path: &Path, content: &str) -> io::Result<()> {
    std::fs::write(path, content)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// The hooks users get, read from the plugin itself.
pub fn plugin_hooks() -> io::Result<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../integrations/claude-plugin/hooks/hooks.json");
    let mut file: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    Ok(file["hooks"].take())
}
