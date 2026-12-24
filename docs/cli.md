# CLI reference

`sai` is one binary over one SQLite database. Output is plain text when piped,
colored when it runs in a terminal; `NO_COLOR=1` turns color off.

## Database

One SQLite file in the platform's data folder, shared by every interface:

- Linux: `~/.local/share/saispace/saispace.db` (or `$XDG_DATA_HOME/saispace`)
- macOS: `~/Library/Application Support/saispace/saispace.db`
- Windows: `%APPDATA%\saispace\saispace.db`

Set `SAISPACE_DB_PATH` to use another file.

## Projects

The project is resolved from `SAISPACE_PROJECT`, then the nearest
`.saispace.toml`, then the git root (linked worktrees resolve to their main
checkout). `sai init [name]` writes `.saispace.toml` so a clone keeps the same
project.

## Memories

```sh
sai memory save --kind decision --topic architecture/storage \
    --title "SQLite as single store" \
    --content "CLI and MCP share one SQLite DB."
90f0ad12  2026-11-25  [Decision] SQLite as single store  (saispace)

sai memory search "sqlite"      # id, kind, title
sai memory search "sqlite" --include-superseded   # audit replaced versions too
sai memory get 90f0ad12         # short id (last 8 hex digits) or full id; shows links
sai memory context              # memory index for the current project
sai memory connect 90f0ad12 1ae0c0f3 --relation depends_on
sai memory merge 90f0ad12 55b298f2 --title "…" --content -   # archive, never delete
sai memory tidy [--apply]       # merge look-alikes, archive surplus sessions, attach orphans
sai memory purge <id> --yes     # irreversible, trace-free delete
sai memory save --personal …    # personal note: never exported
sai memory edit 90f0ad12 --never-run "git clean -fdx" --never-edit "migrations/*.sql"
sai memory edit 90f0ad12 --trigger "would remove .env" --trigger 'cmd:\bgit\s+clean\s+-\w*x'
```

`--never-run` takes a command as you type it and `--never-edit` a glob of files,
and both write the trigger for you. `--never-run "git commit on main"` holds only
on that branch; any other condition is refused. `--never-write "src/**/*.ts: any"` does
it for code, as you type it or as a `/regex/`. A glob that covers more than half
of the project is refused. Without `--kind`, a memory that forbids something is
a preference.

A trigger brings a lesson back on its own: error text recalls it after the
tool fails, `env:<host>` loads it in that host, and `cmd:<regex>` stops a
matching shell command before it runs. Sending the same command again goes
through; another command with the same mistake is stopped again, up to three
times per session. Text that no shell runs (a commit message, a comment, a
heredoc written to a file) does not count as a match.

Stopping a command costs the agent the same turn as letting it fail, so keep
`cmd:` for mistakes that destroy something, take long or fail without an error.
For the rest, the error text is enough.

`cmd-warn:<regex>` lets the command run and hands the agent the lesson, once
per session. A guard that arrives with `sai sync import` starts that way,
because it comes from whoever can push to the repository. To let it stop
commands on this machine, set it again with
`sai memory edit <id> --trigger 'cmd:<regex>'`; the choice is not shared.

`file:<glob>` stops changes to the files that match and exist, relative to the
project: `file:migrations/*.sql`, `file:bun.lock` (at any depth) or `file:vendor`
(all it holds). `file-warn:<glob>` only warns.

`forbid:<glob>:<regex>` names code. When a change leaves a new line of it in
those files, the agent hears about it right after, once per session. It stops
nothing, and lives in the memory: for a rule that the whole team keeps, use a
[check](checks.md).

Saving again with the same `--topic` updates the memory instead of creating a
duplicate. Mentioning another memory's id or `topic_key` in the content creates
a link, and only the latest 3 session summaries per project remain active.

### Anchors

```sh
sai memory save --title "Entry point" --content - --file src/main.rs
sai memory anchors                 # files that changed since the memory was written
sai memory anchors --refresh <id>  # after checking it, anchor again at HEAD
```

A memory saved inside a Git repo records `HEAD` and the files it is about
(the ones passed with `--file`, or the paths its text names that exist). A
search checks only its own candidates: a changed file marks the memory
`stale`, a missing one `orphaned`, and both are demoted in the ranking rather
than hidden. Outside a repository nothing is anchored and the save works the
same.

### Symbol anchors

```sh
sai anchor index [--full]             # parse Rust, Python, TS/JS and Go
sai anchor add <memory> --symbol <name> --file <path> [--kind body|signature] [--replace <old> [--replace-file <path>]]
sai anchor refresh [--explain]        # recompute verdicts
sai anchor explain <memory>           # hashes, reason and commit (scope=symbol|file)
sai anchor status [<memory>]          # current verdicts
sai anchor backfill                   # resolve legacy file anchors
```

`body` ignores comments, whitespace and reformatting; `signature` ignores body
changes. See [symbol-anchoring.md](symbol-anchoring.md) for the exact policy
and the qualified-name convention per language.

### Reading code

```sh
sai code save_memory             # source, callers, tests, dependencies and lessons
sai code Db::open                # a member of a type
sai code src/db/mod.rs           # outline of a file
sai code src/db/mod.rs:137       # the symbol at that line, as compilers print it
sai code --changed               # what the uncommitted edits reach
sai code save_memory --lines 40  # fewer source lines per definition (default 150)
sai code save_memory --json
```

`sai code` reads the working tree each time: there is no index to build and
nothing is stored. It covers Rust, Python, TypeScript, JavaScript and Go, and
searches `.astro`, `.vue`, `.svelte` and `.mdx` templates as text. Uses are
matched by name and by what stands before it (`value.`, `Type::`), not by type,
so two unrelated symbols with one name can share a use. It exits with 1 when a
symbol does not exist, and prints close names.

`--changed` compares the working tree with `HEAD`: callers of a changed
signature that were not edited, removed symbols that something still uses, new
symbols that nothing uses, and the tests that name what changed.

The first time an agent reads a source file from the shell in a session, the
`PostToolUse` hook mentions the command.

### Capturing commits

```sh
sai capture git                 # fix/feat commits become memories, anchored to their files
sai capture git --install-hook  # opt-in post-commit hook (never replaces an existing one)
```

Only commits whose subject starts with a conventional prefix (`fix:`, `feat:`,
`refactor:`, `perf:`, `docs:`) become memories; the rest are counted and
skipped. `Decision:` and `Gotcha:` trailers in the body are kept, and the
files the commit touched become its anchors. Running it again does not
duplicate anything: each commit maps to one memory through its sha.

### Sharing with git as JSONL

```sh
sai sync jsonl                 # .saispace/memories.jsonl: one memory per line
sai sync import-jsonl [--dry-run]
```

The file is deterministic (fixed key order, LF, sorted by `created_at` then
`id`) so a diff only shows what changed. It carries decisions, architecture,
bugfixes and other curated kinds with their tombstones (`superseded_by`);
session summaries and notes stay local unless `--all` is passed. Import is an
idempotent upsert by id, never overwrites a newer local edit and never deletes
a memory the file does not mention. An export refuses to overwrite a file that
holds memories this database never imported: import them first, or pass
`--replace` to drop them (`sai sync export` does the same).

### Failing checks leave a trace

Every failing `.agents/checks` rule is counted per file, and a finding whose
file has an anchored memory prints `why: <memory>` under it, so the rule
carries its reason.

### Versioning

```sh
sai memory save --title "Deploy from staging" --content - \
    --topic deploy/staging --supersedes 90f0ad12
```

`--supersedes` keeps the old memory and marks it replaced (its date included):
it leaves search, context and listings but stays retrievable with
`--include-superseded` and `sai memory get`, so the history is auditable.
Triggers move to the replacement when it has none, so a lesson keeps firing.
A memory can only be replaced once, and both sides must share project and
visibility.

### Ranking

Results combine FTS5 relevance with a soft recency factor (relevance halves
every 90 days without use, with a floor of 0.75, so age decides ties but never
buries a good memory). Pinned memories, preferences and host lessons
(`env:<host>`) are exempt. At most two memories of one topic take the visible
top-K; the rest follow after other topics, so one subject cannot fill the list.

The session context uses an 8,000-byte budget by default. `--max-bytes` cuts
the rendered text to at most that size, on a character boundary.
`SAISPACE_CONTEXT_BYTES` sets the default budget when `--max-bytes` is not
given, with a 1,000-byte floor, so smaller values are raised to 1,000. With
`--source compact`, the notice that tells the agent how to reply is paid for
out of the same budget. The trailing newline the CLI prints and the agent hook
envelope around it are not counted, and `--json` is not capped. It is filled
in order: preferences, host lessons, temporary facts, pinned memories, last
session summary and recent titles.

## Checks and rules

```sh
sai check                    # run .agents/checks against the repo
sai rule add|list|show|rm    # manage the rules in .agents/checks
sai context src/app.ts       # rules and guides that apply to these files
```

See [checks.md](checks.md) for the rule format.

## Sync and export

```sh
sai sync export | import     # share project memories through .saispace/sync/
sai export obsidian --out ~/vault   # notes with [[wikilinks]] from the memory graph
```

Sync never sends personal notes, nor a memory whose replacement is personal or
expired. The files are treated as anyone's: credentials in memories and rules
are redacted, a trigger or topic that carries a known token is dropped, facts already
expired are left out, and a file that unpacks past the limits (1 MiB a line,
128 MiB a file) is refused. An import is one transaction, and an export never
writes through a link found in the repository. Technology rules that arrive
this way hold in that project only and never replace the ones you wrote, and
command guards only warn.

## Import

```sh
sai import engram            # migrate memories and sessions from Engram (read-only)
sai import claude-mem        # migrate observations and summaries from claude-mem
sai import claude-code [--path DIR] [--project NAME] [--dry-run]
```

`claude-code` reads `~/.claude/projects` and imports corrections, resolved
errors and session summaries. Known credential formats are
redacted, so review imported summaries before syncing.

## Skills and setup

```sh
sai skills sync              # link .agents/skills into .claude/skills (Claude Code)
sai setup                    # every agent found here: MCP server and memory hooks
sai setup --dry-run          # what it would change; --uninstall takes it out again
sai setup claude             # one agent: any name in `sai setup --help`
sai setup codex --mcp-only   # only the MCP server; also with no agent, and with --uninstall
sai setup cursor-hooks       # only the hooks of an agent, without the MCP server
sai setup rules              # copy ~/.config/saispace/rules.md to every installed agent
sai setup shell              # zsh: a glob with no match no longer aborts an agent's command
```

Setup targets: `claude`, `opencode`, `cursor`, `vscode`, `codex`,
`gemini-cli`, `antigravity`, `claude-desktop`, `zed`, `qwen-code`, `kiro`,
`hermes` and `manual` (prints the config to paste into any other MCP client).
Every one can be repeated, takes `--dry-run` and `--uninstall`, and keeps a
`.bak` of the files it changes, made the first time. Your memories are never
part of an uninstall.

Claude Code's MCP server is registered with `claude mcp add --scope user`; when
`claude` is not on the PATH, `sai` prints the command instead. When the
[saispace plugin](mcp.md#claude-code-plugin) is on, `sai setup claude` takes out
its own hooks and server, because the plugin brings both.

`sai setup shell` adds a marked block to `~/.zshenv` that sets `NO_NOMATCH`
when an agent opened the shell (`CLAUDECODE`, `OPENCODE`, `CODEX_SANDBOX` or
`GEMINI_CLI` is set). Agents write bash, and zsh aborts the whole line on
`grep --include=*.rs`. Your own terminals keep the zsh default, and
`--uninstall` removes the block.

The `-hooks` variants (`cursor-hooks`, `gemini-cli-hooks`, `qwen-code-hooks`,
`antigravity-hooks` and `codex-hooks`) are the hooks half of the agent's setup.
Each installed hook pins the dialect its client expects
(`SAISPACE_HOOK_DIALECT=...`), so the response keeps the right shape even when
the hook payload never arrives. On Windows, where agents run hooks with
PowerShell or `cmd`, the pin is a flag (`sai memory nudge --dialect cursor`) and
the drift check before the `Stop` reminder is left out. Claude Code keeps the
same hooks everywhere: on Windows it runs them with Git Bash.

`hermes` writes `~/.hermes/config.yaml` (`HERMES_HOME`), adds the memory
plugin under `plugins/saispace` and enables it in `plugins.enabled`. It refuses
to touch a `config.yaml` that already has its own `mcp_servers:` block and
prints the row to paste instead of guessing.

## Diagnostics and upkeep

```sh
sai migrate [--dry-run] [--to VERSION]  # apply schema migrations, or print their SQL
sai doctor [--deep] [--json]  # database, index, connected agents and hooks of an earlier version
sai kpi                       # daily memory and learning KPIs
sai kpi lessons               # which lessons work, and which errors come back anyway
sai lesson promote <id>       # the guard or check that would hold a lesson; --apply, --enforce, --undo
sai audit [--project <name>] [--json]  # errors your agents hit again in another session, from their transcripts; writes nothing
sai demo [--json]             # a mistake on Monday, blocked on Tuesday; throwaway database
sai upgrade [--check]         # install the latest GitHub release, or restore missing parts
sai tui [--lang en|es]        # browse memories, links, history and status (needs a terminal)
```

## Benchmarks

`sai bench` runs the shipped fixtures; `--dataset longmemeval-s|longmemeval-m|locomo --input <file>`
scores a local dataset instead, and `--limit N` keeps the first N questions or
conversations. See [bench.md](bench.md) for the metrics and the measured runs.

## Bundled skills

Shipped in `.agents/skills`, kept in step by `.agents/links/skills-docs.toml`.

- `rust-best-practices`
- `saispace`
- `saispace-checks`
- `saispace-qa`

## Links and drift

`.agents/links/*.toml` declares files that must stay in step:

- `value`: two config paths hold the same scalar (`Cargo.toml::package.version`
  to `package.json::version`), or a generated Markdown block between
  `<!-- sai:link:<id> -->` and `<!-- /sai:link -->` is rendered from a JSONL record.
  With `autofix = true` the scalar is rewritten in place (JSON, TOML and YAML keep
  their formatting, key order and comments).
- `set`: a glob, a structured array or a command's JSON output matches the list
  inside one heading (`docs/checks.md##Installed checks`). Command sources run
  only with `SAISPACE_ALLOW_LINK_COMMANDS=1`: a cloned repository must not be
  able to execute shell commands through `sai check`.
- `drift`: watched inputs changed and the target may need a review. `sai link check`
  reports a drift link whose target or watched files no longer exist.

```sh
sai link list                 # every declared link
sai link check [--strict]     # read-only; non-zero on a mismatch
sai link sync                 # apply autofix targets
sai check --fix               # run checks and sync links
sai check --changed           # only files changed since HEAD; nothing changed, nothing checked
sai drift list [--all]        # open reviews
sai drift check [--changed] [--strict]
sai drift ack <link> --reason "target is still accurate"
```

`sai context <files>` also lists the links and drift watches that depend on a
file, before it is edited. The verified hashes live in `.agents/drift-state.json`
(committed), so CI and a fresh clone start from the last review instead of
adopting the current state blindly. The `Stop` hook runs `sai drift check --changed`;
`.githooks/pre-push` and CI run `sai check --strict` and `sai link check --strict`.

## Learning from reviews

Replies in a thread and the walkthrough a review bot posts are skipped.

```sh
sai learn pr 52 --dry-run     # fetch review comments and classify them
sai learn pr 52 --save        # drafts in .agents/learn/pr-52 + KPI event
```

Each finding is mapped to the lowest durable rung: a static link, a static
check, a regression test or an active memory. `--save` writes rung 1/2 drafts
(a check draft forbids the code the comment rejects in backticks, if any),
persists rung 4 as active memories (`review/<category>/<hash of the comment>`), and records the KPI
event. `sai kpi` reports
`pr_reviews_ingested_7d`, `promoted_to_rule_or_link_7d` and
`repeated_review_categories_7d`.

## Supported agents

Every folder under `integrations/`, kept in step by `.agents/links/agents-docs.toml`:

- `agents`
- `claude-plugin`
- `codex`
- `cursor`
- `hermes`
- `opencode`
