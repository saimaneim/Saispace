# saispace

Local project memory, static checks and a two-level plan for AI coding agents.
One SQLite database, no daemon, no account and no API key in the hot path.

Four interfaces over the same data:

- **`sai`** — CLI for memories, `sai check`, KPIs, benchmarks and stored secrets.
- **`saispace-mcp`** — MCP server over stdio, so any agent can read and write the same memory.
- **`sai tui`** — read-only terminal browser for memories, links, plan, history and status (EN/ES).
- **Desktop app** — Tauri 2 application over the same database.

The database lives in the platform's data folder, and anything written from
one interface is visible in the others:

- Linux: `~/.local/share/saispace/saispace.db` (or `$XDG_DATA_HOME/saispace`)
- macOS: `~/Library/Application Support/saispace/saispace.db`
- Windows: `%APPDATA%\saispace\saispace.db`

Set `SAISPACE_DB_PATH` to use another file.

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
sai doctor              # database, index, vault key and connected agents (read-only)
sai demo                # 30-second tour on a throwaway database
```

Agents can follow [INSTALL_FOR_AGENTS.md](INSTALL_FOR_AGENTS.md) to install and
verify saispace on their own.

## Measured baseline

| Metric | Value (`sai bench`) |
|---|---|
| Correction detection | F1 0.936 (holdout 0.652) |
| Error recall by trigger | precision 1.000, coverage 1.000 |
| Search quality (FTS5) | Recall@5 0.933, MRR 0.889 |
| LongMemEval-S retrieval | any-hit@5 0.952, recall-all@5 0.756 (500 questions) |
| Session index size | 2,889 bytes (~723 tokens) |
| MCP fixed surface | ~2,663 tokens |
| Latency, 1,000 memories | search p50 1.2 ms, save p50 4.4 ms, context p50 26 ms |

<!-- sai:link:bench-readme -->
| Metric | Value |
|---|---|
| `correction_f1` | 0.936 |
| `correction_precision` | 0.990 |
| `correction_recall` | 0.888 |
| `dupes_precision` | 1.000 |
| `dupes_recall` | 0.750 |
| `holdout_correction_f1` | 0.652 |
| `holdout_correction_fpr` | 0.026 |
| `holdout_correction_precision` | 0.922 |
| `holdout_correction_recall` | 0.504 |
| `index_bytes` | 2889.000 |
| `index_tokens_est` | 723.000 |
| `mcp_surface_tokens_est` | 2644.000 |
| `recall_precision` | 1.000 |
| `recall_recall` | 1.000 |
| `search_mrr` | 0.889 |
| `search_precision_at_1` | 0.867 |
| `search_recall_at_5` | 0.933 |
| `secret_scrub_precision` | 1.000 |
| `secret_scrub_recall` | 1.000 |
| `stop_accuracy` | 1.000 |
| `versioning_clean` | 1.000 |
<!-- /sai:link -->

Run `sai bench` to verify on your hardware. The fixtures live in
`bench/fixtures/` and `bench/holdout/`; your database is never touched.

## What it does

- **Trigger-based recall:** memories saved with `--trigger "<error text>"` are injected when a tool output matches, once per session; `env:<host>` memories load only in that host.
- **Levers, not suggestions:** repo rules in `.agents/checks/*.toml` run in `sai check` with zero prompt tokens.
- **Links that never drift:** `.agents/links/*.toml` keeps versions, generated benchmark blocks and docs sets in step, and `sai drift` queues the reviews a change owes.
- **Secrets stay out:** credentials matching known formats or vault names are redacted before writing to SQLite; stored secrets are injected only through `sai secret run`, with per-agent approval and masked output.
- **Captured from git:** `sai capture git` turns fix/feat commits into memories anchored to the files they touched, and `sai sync jsonl` versions them as a deterministic file.
- **Anchored to the symbol:** `sai anchor index` parses Rust, Python, TS/JS and Go; `sai anchor add` ties a memory to a function, method, struct, trait or class. `sai anchor refresh` marks it `stale` when the selected hash changed (`body` by default, `signature` with `--kind signature`) or when the file cannot be verified, and `orphaned` only when the symbol disappeared. Comments and reformatting stay fresh.
- **History survives:** replacing, merging or consolidating a memory keeps the old version as superseded instead of deleting it (`--supersedes`, `--include-superseded` to audit), and `sai sync` shares non-personal project memory through git.

## Symbol anchoring (v0.3.0)

A complete flow on a throwaway repo. IDs and hashes vary; the verdicts do not.

```sh
(
set -e
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY \
  GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE GIT_PREFIX GIT_CONFIG
cd "$(mktemp -d)"
export SAISPACE_DB_PATH="$(mktemp -d)/saispace.db"
unset SAISPACE_PROJECT
git init
git config user.name demo
git config user.email demo@example.com
printf 'fn add(a: i32, b: i32) -> i32 { a + b }\n' > lib.rs
git add . && git -c commit.gpgSign=false commit -qm initial
sai init demo
sai anchor index --full
# indexed 1 file(s), 1 symbol(s), 0 skipped, 0 removed

MID=$(sai memory save --title "add" --content "add sums two numbers" | head -1 | awk '{print $1}')
sai anchor add "$MID" --symbol add --file lib.rs --kind body
# anchored <id> to add (body)
# a moved symbol swaps its old anchor atomically:
# sai anchor add "$MID" --symbol add --file new.rs --replace add --replace-file lib.rs

sai anchor refresh
# memory | symbol | verdict | reason
# <id> | add | fresh | -
# checked 1 anchor(s)

sai anchor explain "$MID"
# memory | symbol | verdict | reason
# <id> | add | fresh | -
#   lib.rs:function anchor_hash=<hash> current_hash=<hash> reason=- commit=<sha>

printf 'fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n' > lib.rs
git add . && git -c commit.gpgSign=false commit -qm "change body"
sai anchor index
# indexed 1 file(s), 1 symbol(s), 0 skipped, 0 removed

sai anchor refresh
# memory | symbol | verdict | reason
# <id> | add | stale | body_changed
# checked 1 anchor(s)

sai anchor explain "$MID"
#   lib.rs:function anchor_hash=<hash> current_hash=<hash> reason=body_changed commit=<sha>
)
```

`body` ignores comments and formatting but treats a literal change as
semantic. See [docs/symbol-anchoring.md](docs/symbol-anchoring.md) for the
policy, qualified names and limitations.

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
crates/core     Database, migrations, models, FTS5 search, secret vault
crates/cli      `sai` binary
crates/mcp      `saispace-mcp` binary (rmcp, stdio transport)
crates/rules    Rule engine for `.agents/checks` (`sai check`)
crates/tui      Terminal viewer (`sai tui`)
apps/desktop    Tauri 2 desktop app (React + Vite frontend, Rust backend)
integrations/   Agent integrations (OpenCode plugin, Codex/Cursor/Windsurf docs)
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
