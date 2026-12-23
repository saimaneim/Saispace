# Saispace

Local project memory and static checks for AI coding agents.
One SQLite database, no daemon, no account and no API key in the hot path.

Four interfaces over the same data:

- **`sai`** — CLI for memories, `sai check`, KPIs and benchmarks.
- **`saispace-mcp`** — MCP server over stdio, so any agent can read and write the same memory.
- **`sai tui`** — read-only terminal browser for memories, history and status (EN/ES).
- **Desktop app** — Tauri 2 application over the same database.

Works with Claude Code, Codex, Cursor, OpenCode, Gemini CLI, Antigravity,
Hermes, Qwen Code, Kiro, Zed, VS Code and Claude Desktop (`sai setup <agent>`),
and with any other MCP client through `sai setup manual`.

Anything written from one interface is visible in the others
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

## Quickstart

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh

# or, with Homebrew: the formula brings the CLI and MCP, the cask the app
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace
brew install --cask saimaneim/saispace/saispace-app   # macOS app bundle

sai setup claude        # memory hooks; see docs/mcp.md to register the MCP server
sai doctor              # database, index and connected agents (read-only)
sai demo                # 30-second tour on a throwaway database
```

Agents can follow [INSTALL_FOR_AGENTS.md](INSTALL_FOR_AGENTS.md) to install and
verify saispace on their own.

## Measured baseline

Public datasets, retrieval only (lexical FTS5, no embeddings, no LLM calls).
Method and per-category tables are in [docs/bench.md](docs/bench.md):

| Dataset | any-hit@5 | recall-all@5 | Query p50 |
|---|---|---|---|
| LongMemEval-S (500 questions) | 0.972 | 0.840 | 4.6 ms |
| LongMemEval-M (500 questions, v0.3.0) | 0.832 | 0.582 | ~37 ms |
| LoCoMo (1,536 questions) | 0.571 | 0.462 | 4.7 ms |

Shipped fixtures, from the last `sai bench --record` run:

<!-- sai:link:bench-readme -->
| Metric | Value |
|---|---|
| `correction_f1` | 0.947 |
| `correction_precision` | 0.991 |
| `correction_recall` | 0.906 |
| `dupes_precision` | 1.000 |
| `dupes_recall` | 1.000 |
| `holdout_correction_asked` | 0.838 |
| `holdout_correction_f1` | 0.681 |
| `holdout_correction_fpr` | 0.026 |
| `holdout_correction_precision` | 0.926 |
| `holdout_correction_recall` | 0.538 |
| `holdout_other_asked` | 0.500 |
| `index_bytes` | 1881.000 |
| `index_tokens_est` | 471.000 |
| `mcp_surface_tokens_est` | 1397.000 |
| `recall_precision` | 1.000 |
| `recall_recall` | 1.000 |
| `search_mrr` | 1.000 |
| `search_precision_at_1` | 1.000 |
| `search_recall_at_5` | 1.000 |
| `secret_scrub_precision` | 1.000 |
| `secret_scrub_recall` | 1.000 |
| `stop_accuracy` | 1.000 |
| `versioning_clean` | 1.000 |
<!-- /sai:link -->

Run `sai bench` to verify on your hardware. The fixtures live in
`bench/fixtures/` and `bench/holdout/`; your database is never touched.

## What it does

- **Trigger-based recall:** memories saved with `--trigger "<error text>"` are injected when a tool output matches, once per session; `env:<host>` memories load only in that host, and a `cmd:<regex>` trigger stops a matching shell command before it runs (`cmd-warn:<regex>` only warns).
- **From lesson to guard:** `sai lesson promote <id>` proposes a command guard or a static check for a lesson, shows which past commands it would have matched, and starts it as a warning ([how](docs/lifecycle.md#from-a-lesson-to-a-measure)).
- **One call to read code:** `sai code <name>` prints a symbol with its callers, tests, dependencies and saved lessons, instead of a chain of `grep` and `sed`; `sai code --changed` lists the callers an edit left behind. No index to build or keep fresh.
- **Levers, not suggestions:** repo rules in `.agents/checks/*.toml` run in `sai check` with zero prompt tokens.
- **Links that never drift:** `.agents/links/*.toml` keeps versions, generated benchmark blocks and docs sets in step, and `sai drift` queues the reviews a change owes.
- **Secrets stay out:** credentials matching known formats are redacted before writing to SQLite.
- **Captured from git:** `sai capture git` turns fix/feat commits into memories anchored to the files they touched, and `sai sync jsonl` versions them as a deterministic file.
- **Anchored to the symbol:** `sai anchor index` parses Rust, Python, TS/JS and Go; `sai anchor add` ties a memory to a function, method, struct, trait or class. `sai anchor refresh` marks it `stale` when the selected hash changed (`body` by default, `signature` with `--kind signature`) or when the file cannot be verified, and `orphaned` only when the symbol disappeared. Comments and reformatting stay fresh; see [docs/symbol-anchoring.md](docs/symbol-anchoring.md) for a walkthrough.
- **History survives:** replacing, merging or consolidating a memory keeps the old version as superseded instead of deleting it (`--supersedes`, `--include-superseded` to audit), and `sai sync` shares non-personal project memory through git.

## Docs

| Document | What it covers |
|---|---|
| [docs/cli.md](docs/cli.md) | Every command, project resolution and memory behavior |
| [docs/mcp.md](docs/mcp.md) | Registering the MCP server and its tools |
| [docs/checks.md](docs/checks.md) | Writing and running `.agents/checks` rules |
| [docs/symbol-anchoring.md](docs/symbol-anchoring.md) | Symbol hashes, policies, qualified names and limitations |
| [docs/lifecycle.md](docs/lifecycle.md) | Hooks, corrections and memory kinds |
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
