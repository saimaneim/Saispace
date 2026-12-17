# Agent lifecycle

Agents persist lessons as events happen: a user correction maps to a
`preference`; a non-obvious tool or runtime failure maps to a `bugfix` with an
error trigger.

| When | What saispace does |
|---|---|
| Session starts | Injects the memory index (the project's own memories before global ones), lessons tagged for the active host (`env:<host>`) and lessons recalled three or more times. |
| User corrects the agent | Nudges the agent to save a `preference` memory. |
| Tool call matches a trigger | Injects the matching lesson before the retry (once per session). A call that succeeded is matched on its stderr only, so reading code or docs that quote an error recalls nothing. |
| Session ends | Nudges to persist lessons when corrections or repeated errors went unsaved. |

`sai setup claude` installs the Claude Code hooks, `sai setup cursor-hooks`
the Cursor ones (`~/.cursor/hooks.json`), `sai setup gemini-cli-hooks` and
`sai setup qwen-code-hooks` the Gemini-style JSON hooks, `sai setup codex-hooks`
Codex and `sai setup copilot-cli-hooks` GitHub Copilot CLI; the OpenCode
plugin handles the same lifecycle events there. All of them write to the same
database, so a lesson learned in one agent is available in the others.

Session hooks hand their payload to `sai memory context` on stdin. If the pipe
stays silent, the command gives up after a second and prints the context
anyway, so a broken hook cannot block the agent's session.

Cursor and Copilot have no command hook that adds context to a prompt, so their
correction nudge is counted in `sai kpi` but not shown to the agent; lessons
still come back after a tool error or a repeated failure. Antigravity's
`PostToolUse` only accepts an empty object, so `sai setup antigravity-hooks`
injects the index at session start and nothing after a tool.

## Versioning

Merging or replacing a memory never deletes it: the old row keeps its content
and points at the memory that replaced it (`superseded_by` + `superseded_at`),
so it leaves search and the session context but stays readable with
`sai memory get` and `sai memory search --include-superseded`. Only
`sai memory purge` removes a row.

## Memory kinds

`decision`, `architecture`, `bugfix`, `pattern`, `config`, `discovery`,
`preference`, `session_summary`, `note`. Preferences, host lessons
(`env:<host>`) and pinned memories are loaded on every session start; bugfixes
wait for their trigger until they have been recalled three times, then the
session start lists them under "Recurring mistakes".
