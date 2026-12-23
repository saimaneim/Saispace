# saispace plugin for OpenCode

For OpenCode 2.4 or later (plugin API v2: default export with `id` and `setup`).

On the first run of each main session it stores the output of `sai memory context` as a session instruction (`saispace-memory`). The agent sees the project memory index without touching OpenCode's base prompt.

- After compaction, during a run, it shows the `--source compact` variant, which asks for a `session_summary`. Then it goes back to the normal index.
- Child sessions (subagents) are ignored.
- `sai` runs with stdin closed and is killed after 3 s. The index is capped at 8 KB. On any failure nothing is injected and it retries on the next run.

## Automatic learning from mistakes

On every user message (`session.inbox.enqueued` event), the plugin sends the text as JSON to `sai memory nudge` over stdin:

```json
{"hook_event_name":"UserPromptSubmit","prompt":"<user text>"}
```

When the CLI detects that the prompt may be a correction, it returns a short reminder (≤ 300 characters). The plugin stores it as the `saispace-nudge` instruction entry and removes it when that turn ends. Without a correction nothing is injected. Errors and timeouts (1.5 s) are ignored silently.

Before a shell command or an edit runs (`tool.hook("execute.before")`), it goes through `sai memory nudge` as `PreToolUse`. When the `cmd:` or `file:` guard of a lesson stops it, the plugin throws the lesson and the agent reads it as the error of the tool; sending the same call again goes through. After an edit it asks for the rules of `.agents/checks` that the change broke.

Every finished tool call (`tool.hook("execute.after")`, or the `session.tool.*` events where OpenCode has no tool hooks) is sent to `sai memory nudge` as `PostToolUse` / `PostToolUseFailure` (tool name and input, output and error). When its text matches the triggers of a saved lesson (`sai memory save --trigger "…"`), the plugin keeps it as the `saispace-recall` entry until the run ends. `sai` runs with `SAISPACE_HOST=opencode`, so lessons with `env:opencode` show up in the index at start.

## Install

`sai` must be on the `PATH`:

```sh
sai setup opencode
```

It adds the MCP server to `opencode.json` and copies the plugin bundled in `sai` to `~/.config/opencode/plugins/saispace.ts` and its module to `~/.config/opencode/saispace-plugin/`. Run it again after upgrading `sai`; `--uninstall` removes it. An old link to the repo is replaced.

Restart OpenCode (or its background service) so it loads the plugin.
