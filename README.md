# Saispace

**Made so that your coding agent does not make the same mistake twice.**

You correct the agent, or a command fails. saispace gets it to save the lesson,
brings it back when it matters, and can stop the command that repeats the
mistake before it runs. In any session, in any of your agents.

It is one local SQLite file. No daemon, no account, no API key, no model calls
of its own.

## What it looks like

On Monday the agent pushes with `--force` and wipes a commit. You correct it, and
the lesson is saved. On Tuesday, in a new session, it tries the same command, and
saispace stops it before it runs.

![sai demo: on Tuesday the same command is blocked before it runs](assets/demo.gif)

This is `sai demo`, recorded with [this script](assets/demo.tape). Run it: it
takes seconds and uses a temporary database.

## Install

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh

# or, with Homebrew: the formula brings the CLI and MCP, the cask the app
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace
brew install --cask saimaneim/saispace/saispace-app   # macOS app bundle
```

Then connect your agents:

```sh
sai setup               # hooks and MCP server, in every agent found here
sai doctor              # what is connected
```

`sai setup` can be repeated, keeps a `.bak` of each file it changes, shows its
plan with `--dry-run` and leaves with `--uninstall`. To pick one agent:
`sai setup claude`.

| Agent | Memory index, lessons and guards | Memory tools (MCP) |
|---|---|---|
| Claude Code, Codex, Gemini CLI, Qwen Code, OpenCode 2.4+, Hermes | Yes | Yes |
| Cursor, Antigravity | Yes, from their documentation: not tried in the editors | Yes |
| VS Code, Claude Desktop, Zed, Kiro | No | Yes |
| Any other MCP client | No | `sai setup manual` |

What each agent gets exactly is in [docs/lifecycle.md](docs/lifecycle.md).
Coding agents can follow [INSTALL_FOR_AGENTS.md](INSTALL_FOR_AGENTS.md) to
install saispace on their own.

## Does it work?

We gave two agents ten small tasks, 200 runs in all, with and without saispace.
In the six where a mistake had been made before:

| | Without | With saispace |
|---|---:|---:|
| Haiku 5.5 repeats the mistake | 100 % | 20 % |
| Sonnet 5.6 repeats the mistake | 100 % | 17 % |
| Cost per run | | 12 % to 18 % more |

The tasks are ours and are built so that the mistake is easy to make: they say
that it can help, not how often it will in your work. One of the six did not
improve at all. The method, every result and what went wrong are in
[docs/impact.md](docs/impact.md).

Search finds the right memory in its first five results for 97 % of the
LongMemEval-S questions, in about 5 ms and without a model
([docs/bench.md](docs/bench.md)).

How it differs from claude-mem, Engram, agentmemory and the agent's own memory,
and when they are the better choice: [docs/comparison.md](docs/comparison.md).

## What it does

- **Asks at the right moment:** when you correct the agent, set a rule for later, or it finds the way out of an error, a short reminder asks it to save the lesson. A small local filter decides when; nothing leaves your machine.
- **Trigger-based recall:** memories saved with `--trigger "<error text>"` are injected when a tool output matches, once per session; `env:<host>` memories load only in that host, and a `cmd:<regex>` trigger stops a matching shell command before it runs (`cmd-warn:<regex>` only warns).
- **From lesson to guard:** `sai lesson promote <id>` proposes a command guard or a static check for a lesson, shows which past commands it would have matched, and starts it as a warning ([how](docs/lifecycle.md#from-a-lesson-to-a-measure)).
- **One call to read code:** `sai code <name>` prints a symbol with its callers, tests, dependencies and saved lessons, instead of a chain of `grep` and `sed`; `sai code --changed` lists the callers an edit left behind. No index to build or keep fresh.
- **Levers, not suggestions:** repo rules in `.agents/checks/*.toml` run in `sai check` with zero prompt tokens.
- **Links that never drift:** `.agents/links/*.toml` keeps versions, generated benchmark blocks and docs sets in step, and `sai drift` queues the reviews a change owes.
- **Secrets stay out:** credentials matching known formats are redacted before writing to SQLite.
- **Captured from git:** `sai capture git` turns fix/feat commits into memories anchored to the files they touched, and `sai sync jsonl` versions them as a deterministic file.
- **Anchored to the symbol:** `sai anchor index` parses Rust, Python, TS/JS and Go; `sai anchor add` ties a memory to a function, method, struct, trait or class. `sai anchor refresh` marks it `stale` when the selected hash changed (`body` by default, `signature` with `--kind signature`) or when the file cannot be verified, and `orphaned` only when the symbol disappeared. Comments and reformatting stay fresh; see [docs/symbol-anchoring.md](docs/symbol-anchoring.md) for a walkthrough.
- **History survives:** replacing, merging or consolidating a memory keeps the old version as superseded instead of deleting it (`--supersedes`, `--include-superseded` to audit), and `sai sync` shares non-personal project memory through git.

## Four ways in, one database

- **`sai`** — CLI for memories, `sai check`, KPIs and benchmarks.
- **`saispace-mcp`** — MCP server over stdio, so any agent can read and write the same memory.
- **`sai tui`** — read-only terminal browser for memories, history and status (EN/ES).
- **Desktop app** — Tauri 2 application over the same database.

Anything written from one is visible in the others
([where the database lives](docs/cli.md#database)).

## Requirements

- **Linux CLI and MCP**: glibc 2.31 or newer (Debian 11, Ubuntu 20.04 and
  newer). Release binaries are built against 2.31 on purpose and CI rejects a
  build that raises the requirement.
- **Linux desktop app**: glibc 2.35 or newer and `libwebkit2gtk-4.1`
  (Ubuntu 22.04+, Debian 12+). Debian 11 and Ubuntu 20.04 cannot run it.
- **macOS**: `saispace.app` is signed ad-hoc, not notarized; see
  [docs/build.md](docs/build.md#macos-app) for the one-time first-launch step.
- **Windows**: x64.

## Docs

| Document | What it covers |
|---|---|
| [docs/cli.md](docs/cli.md) | Every command, project resolution and memory behavior |
| [docs/mcp.md](docs/mcp.md) | Registering the MCP server and its tools |
| [docs/checks.md](docs/checks.md) | Writing and running `.agents/checks` rules |
| [docs/symbol-anchoring.md](docs/symbol-anchoring.md) | Symbol hashes, policies, qualified names and limitations |
| [docs/lifecycle.md](docs/lifecycle.md) | Hooks, corrections and memory kinds |
| [docs/impact.md](docs/impact.md) | Do agents repeat fewer mistakes? Method, results and limits |
| [docs/comparison.md](docs/comparison.md) | saispace next to other memories |
| [docs/bench.md](docs/bench.md) | What `sai bench` measures and how to read it |
| [docs/build.md](docs/build.md) | Building, testing and releasing |
| [SECURITY.md](SECURITY.md) | Supported versions and how to report a vulnerability privately |

## Workspace

```text
crates/core     Database, migrations, models, FTS5 search
crates/cli      `sai` binary
crates/mcp      `saispace-mcp` binary (rmcp, stdio transport)
crates/rules    Rule engine for `.agents/checks` (`sai check`)
crates/tui      Terminal viewer (`sai tui`)
apps/desktop    Tauri 2 desktop app (React + Vite frontend, Rust backend)
integrations/   Agent integrations (OpenCode and Hermes plugins, Codex/Cursor docs)
```

## Tests

```sh
cargo test --workspace
cd apps/desktop && bun run check && bun run lint && bun test
```

## Contributing

The loop, branch, pull request and release rules are in
[CONTRIBUTING.md](CONTRIBUTING.md).

## Acknowledgements

Inspired by [Engram](https://github.com/Gentleman-Programming/engram);
`sai import engram` migrates an existing Engram database.

## License

MIT, see [LICENSE](LICENSE).

## Security

Report vulnerabilities privately, see [SECURITY.md](SECURITY.md).
