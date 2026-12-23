# Agent lifecycle

Agents persist lessons as events happen: a user correction maps to a
`preference`; a non-obvious tool or runtime failure maps to a `bugfix` with an
error trigger.

| When | What saispace does |
|---|---|
| Session starts | Injects the memory index (the project's own memories before global ones), lessons tagged for the active host (`env:<host>`) and lessons recalled three or more times. A resumed or forked session gets nothing: its transcript already holds the index. |
| User may be correcting the agent | Asks the agent to judge, with the conversation in view, and to save the lasting rule as a `preference` or the cause of its mistake as a `bugfix`. A phrase rule or a [small local filter](bench.md#correction-detection) picks the prompts; quoted text does not count. |
| Shell command matches a `cmd:` guard | Denies the command with the lesson as the reason, so the agent rewrites it before the mistake runs (Claude Code and Codex). Sending the same command again goes through; another command with the same mistake is stopped again, up to three times per session. A command that only quotes the mistake (a commit message, a heredoc written to a file) runs. A `cmd-warn:` guard, or one that came with a shared repository, lets the command run and adds the lesson once per session. |
| Tool call matches a trigger | Injects the matching lesson before the retry (once per session, and again after a compaction). A call that succeeded is matched on its stderr only, so reading code or docs that quote an error recalls nothing. |
| Session ends | Nudges to persist lessons when corrections or repeated errors went unsaved. |

`sai setup claude` installs the Claude Code hooks, `sai setup cursor-hooks`
the Cursor ones (`~/.cursor/hooks.json`), `sai setup gemini-cli-hooks` and
`sai setup qwen-code-hooks` the Gemini-style JSON hooks, `sai setup codex-hooks`
Codex and `sai setup antigravity-hooks` Antigravity. `sai setup hermes` installs
a Hermes plugin (`~/.hermes/plugins/saispace`) next to the MCP server, and the
OpenCode plugin handles the same lifecycle events there. All of them write to the same
database, so a lesson learned in one agent is available in the others.

Session hooks hand their payload to `sai memory context` on stdin. If the pipe
stays silent, the command gives up after a second and prints the context
anyway, so a broken hook cannot block the agent's session.

Cursor has no command hook that adds context to a prompt, so its correction
nudge is counted in `sai kpi` but not shown to the agent; lessons still come
back after a tool error or a repeated failure.

Antigravity gets the whole cycle: the index at `SessionStart`, the correction
nudge at `PreInvocation` (first invocation of a turn only), recalled lessons
appended to a failed tool's result through `overwriteResult`, and the `Stop`
nudge. Hermes gets the same through its plugin hooks: `pre_llm_call` injects
the index on the first turn and the nudge on every user message, and
`transform_tool_result` appends the lesson to a failed tool call.

## Lessons that do not hold

Showing a lesson again does not always stop the mistake. When its error comes
back in a session that already saw the lesson, saispace records it, and
`sai kpi lessons` lists how often that happened in the last 30 days. Once a
lesson has been shown in five sessions and its error came back in half of them,
the recalled text says so and asks the agent to fix the cause (a config, an
alias, a script) or to tell you what to change. `sai setup shell` is one of
those fixes.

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
session start lists them under "Recurring mistakes". A bugfix with a
`cmd:<regex>` guard is left out of that list: the guard stops the command
instead.
