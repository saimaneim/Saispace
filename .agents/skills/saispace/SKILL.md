---
name: saispace
description: Use in any project registered in saispace. Defines how to read and store project memory (replaces engram), stack and tech rules through the saispace MCP, and how to add and run verifiable code rules with the `sai` CLI.
---

# saispace

saispace is the local memory and rules hub. The MCP server `saispace` and the `sai` CLI share one SQLite database, so anything saved from one is visible in the other and in the desktop app.

## Session start

1. `get_project_context` with the project path: `stack` with exact versions, and the `tech_rules` that match that stack. Follow those rules.
2. `memory_context` (defaults to the working directory): an index with the user's preferences, the last session summary and recent memories with short previews. Open what you need with `get_memory`.
3. Memories are scoped to the project: the registered project containing the path, else its git root. Saving the first memory registers it; `register_project` is only needed for the stack.

From a shell, `sai memory context` prints the same index for the current directory and `sai memory get <id>` opens one memory.

`save_memory` returns `similar` memories: merge into the existing one (same `topic_key`) or delete the stale one. Use kind `preference` for the user's standing rules; they always appear at session start. `search_memory` stays in the current project plus global entries; pass `all: true` to search every project.

## Memory

Save only knowledge that is durable and costly to rebuild. Group related conclusions in one memory.

| Tool | Use |
|---|---|
| `save_memory` | `title`, `content` (What, Why, Where, Learned), `kind` (decision, architecture, bugfix, pattern, config, discovery, preference, session_summary, note), `topic_key` for things that evolve. The same `topic_key` in the same project replaces the old memory. `global: true` for cross-project knowledge. |
| `search_memory` | FTS5 search over memories, project names and tech rules. Search before asking the user to repeat something. |
| `get_memory` | Full content of one memory by full or 8-digit short id, with its links. Follow the links before searching again. |
| `link_memories` | Connect two memories: `related` or `depends_on`. Saving already links memories whose id or `topic_key` the content mentions. |
| `consolidate_memories` | Merge memories that hold the same knowledge (the pairs `memory_context` lists under `consolidate`). Nothing is deleted: the rest are archived, readable by id, out of the index and search. |
| `delete_memory` | Remove a memory that turned out to be wrong. |

Only the latest 3 session summaries per project stay active; older ones are archived automatically. From a shell: `sai memory get <id>`, `sai memory connect <a> <b>`, `sai memory merge <id> <id> --title … --content -`.

Never store secrets, raw logs, routine progress, or anything the code or git history already shows. At the end of a significant session, save one `session_summary` with Goal, Discoveries, Accomplished, Next steps.

## Learning from mistakes

Save the lesson when it happens, not at the end:

- The user corrects you or states a rule: `kind: preference` once resolved (same `topic_key` if that preference exists).
- Your own mistake with a non-obvious cause: `kind: bugfix` with the root cause, plus `triggers`: a stable, specific piece of the error message, never a generic word like `error`. When that text shows up in a later tool call, the hook hands the lesson back before you retry.
- A shell command to avoid: write it in backticks after "never" ("Never run `git add -A`"). A new `preference` then blocks it in every session, and a `bugfix` warns. When the answer to the save has a `guard` line, tell the user in one line. For anything finer, add the trigger `cmd:<regex>` (blocks) or `cmd-warn:<regex>` (warns) yourself.
- A quirk of the host you run in: add the trigger `env:<host>` (`t3code`, `opencode`, `claude-code`…). Those lessons open the session index under "Entorno".
- Before handing a step to the user (a password, a command for their terminal), check whether a saved lesson already solves it.
- `memory_context` lists pairs under `consolidate` (the CLI index calls it "Para consolidar"): merge them with `consolidate_memories` before finishing.

Hooks remind you. `sai setup claude` installs `sai memory context` on SessionStart and `sai memory nudge` on UserPromptSubmit (a reminder when the prompt looks like a correction) and Stop (blocks once per session if there was a correction or 3+ failed tools and nothing was saved). PostToolUse and PostToolUseFailure run the same command to recall lessons whose triggers match the call (once per session each); Stop also names errors that repeated in the session so you save their fix with a trigger. The OpenCode plugin (`sai setup opencode`) adds the reminder on each user message and the recall after each tool call.

## Stack

| Item | Tool |
|---|---|
| Stack | `get_project_context` re-detects it from the manifests on every call. Never type versions by hand. |
| Rules about a technology | `upsert_tech_rule`: one short sentence per dependency name and optional version prefix (`tauri`, `2`). |

## Verifiable code rules (`sai`)

When a correction will repeat and can be checked with a regex, a required pattern or a line limit, turn it into a rule instead of prose. Rules live in `.agents/checks/<id>.toml` (legacy `.saispace/rules` is still read) and cost zero prompt tokens.

```sh
sai rule add --id rust-no-unwrap \
  --description "Sin .unwrap() en código de producción" \
  --files 'crates/*/src/**/*.rs' \
  --forbid '\.unwrap\(\)' --stop-at '^\s*#\[cfg\(test\)\]' \
  --fix "Propaga el error con ? y un error tipado"
sai check                 # exit 0 ok, 1 errors, 2 config error
sai check --json src/     # machine output for agents
sai context src/app.tsx   # rules and guides that apply to a file
sai rule list | sai rule rm <id>
```

- Kinds: `--forbid <regex>` (per line, optional `--stop-at`), `--require <regex>` (per file), `--max-lines <n>`.
- `--guide "<text>"` adds scoped guidance shown by `sai context`, for rules that cannot be checked by code. A rule can have only a guide.
- `--severity warn` for advisory rules; `sai check --strict` fails on warnings too.
- A saved lesson whose mistake keeps coming back: `sai lesson promote <id>` proposes a command guard or a check and what it would have caught. Run it yourself and add `--apply` when it is right: it only warns, and `--undo` removes it. `--enforce` blocks the command: use it when the user ruled the command out for good or agrees, and tell them in one line. Never ask the user to type these commands.
- `rule add` prints how many current violations the rule finds. Fix them or narrow the globs before finishing.
- Silence one line on purpose with `sai-ignore: <rule-id>` on that line or the line above.

Run `sai check` before declaring work done.

## Reading code

`sai code <name>` replaces a chain of `grep` and `sed`: the symbol's source, who calls it, its tests, what it depends on and the lessons saved about it. `sai code <file>` prints an outline and `sai code <file>:<line>` the symbol at that line. After an edit, `sai code --changed` lists callers you did not touch, removed symbols still in use and the tests that name what changed. Uses are matched by name, not by type.
