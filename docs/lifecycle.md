# Agent lifecycle

Agents persist lessons as events happen: a user correction maps to a
`preference`; a non-obvious tool or runtime failure maps to a `bugfix` with an
error trigger.

| When | What saispace does |
|---|---|
| Session starts | Injects the memory index (the project's own memories before global ones), lessons tagged for the active host (`env:<host>`) and lessons recalled three or more times. A resumed or forked session gets nothing: its transcript already holds the index. |
| User may be correcting the agent | Asks the agent to judge, with the conversation in view, and to save the lasting rule as a `preference` or the cause of its mistake as a `bugfix`. A phrase rule or a [small local filter](bench.md#correction-detection) picks the prompts; quoted text does not count. The session reads the whole question once, and a shorter one after that. |
| User sets a rule for later work ("run X before every push") | Asks the agent to save it as a `preference` if it holds beyond this task, even without a complaint. |
| Shell command matches a `cmd:` guard | Denies the command with the lesson as the reason, so the agent rewrites it before the mistake runs. Sending the same command again goes through; another command with the same mistake is stopped again, up to three times per session. A command that only quotes the mistake (a commit message, a heredoc written to a file) runs. A `cmd-warn:` guard, or one that came with a shared repository, lets the command run and adds the lesson once per session: before the command in Claude Code, Codex and Qwen Code, with its result in the others. |
| A call changes a file with a `file:` guard | Denies the change with the lesson as the reason, by an edit tool or by the usual shell commands (`>`, `tee`, `sed -i`, `mv`, `cp`, `rm`). Only files that exist: a new migration is fine, an edit of an old one is not. The rest is as with `cmd:`, and `file-warn:` only warns. |
| Opening or changing a file that a lesson was saved about (`files`) | Hands over the lesson the first time, once per session, in 200 characters. In a month of real sessions it would have come up in 41 of 134, two lessons in the median one. Editors that read through a tool of their own with no hook before it get it with the result. |
| A call leaves something that `.agents/checks` or a lesson's `forbid:` rules out | Tells the agent the line and the fix right after the change, once per session. It reads the whole file and leaves out what the last commit already had, and says nothing when git cannot tell. |
| Tool call matches a trigger | Injects the matching lesson before the retry (once per session, and again after a compaction). A call that succeeded is matched on its stderr only, so reading code or docs that quote an error recalls nothing. |
| A failed command works done another way | Asks the agent whether a new session would hit the same error, and if so to save a `bugfix` with the way out as its title. It takes a short error message, no lesson that already covers it, and the same program on the same thing with something new in the command, within ten minutes. At most two questions per session. It needs an agent that reports failed and successful commands apart: Claude Code (checked), Qwen Code, Cursor, Antigravity and OpenCode. |
| The agent ends its turn with work that no check has seen | Keeps it working, once, with the files, commands and lines: see [Before the agent stops](#before-the-agent-stops). |
| Session ends | Nudges to persist lessons when corrections or repeated errors went unsaved. |

`sai setup` installs these hooks, next to the MCP server, in every agent it
finds: Claude Code, Codex, Cursor, Gemini CLI, Qwen Code and Antigravity. OpenCode and Hermes get
a plugin that handles the same events. All of them write to the same
database, so a lesson learned in one agent is available in the others.

Session hooks hand their payload to `sai memory context` on stdin. If the pipe
stays silent, the command gives up after a second and prints the context
anyway, so a broken hook cannot block the agent's session.

Cursor has no command hook that adds context to a prompt, so its correction
nudge is counted in `sai kpi` but not shown to the agent; lessons still come
back after a tool error or a repeated failure.

Command guards work in all of them. Codex, Qwen Code, Gemini CLI, OpenCode and
Hermes were checked with the real program against a scripted model: the command
does not run and the agent reads the lesson. Cursor and Antigravity were checked
with a real model in their command line programs (`cursor-agent` 2026.12.23,
`agy` 1.6.3): the index, both guards, the checks, a lesson after its error and
the MCP server. They were also checked in their windows (Cursor 3.35.11, now
Grok Build, and Antigravity 2.42.0): the index, both guards, code that a lesson
forbids, the lesson about a file when it is opened, and the MCP server. Cursor
asks for the index when a chat is created, so a chat that was open before
`sai setup` does not get it: open a new one. Antigravity can also run a
conversation in the cloud (`Remote`); that was not tried.
File guards and checks were not tried in the real program of the others. Every agent lets the call run when `sai` is missing or too slow, and
Codex runs new hooks only after you trust them in `/hooks`.

A subagent has its own context, so in Claude Code it gets the lessons that its
parent already read.

Antigravity gets the whole cycle: the index at `SessionStart`, the correction
nudge at `PreInvocation` (first invocation of a turn only), recalled lessons
appended to a failed tool's result through `overwriteResult`, and the `Stop`
nudge. Hermes gets the same through its plugin hooks: `pre_llm_call` injects
the index on the first turn and the nudge on every user message,
`pre_tool_call` holds the guard, and `transform_tool_result` appends the lesson to a failed tool call.

## Before the agent stops

The tool hooks write down which code files the session edited and which tests,
builds, type checks and linters it ran. When the agent stops, saispace holds it
back for one of these reasons, and names the file, the command or the line:

- **Edited after the last check.** `cargo test` ran, then code changed, and
  nothing ran again. Notes, licences and data do not count, and neither do files
  that git ignores, that are outside a repository or that are gone.
- **The last check failed** and none has passed since, in a session that edited
  code.
- **A shortcut that `HEAD` had not**, in a file that the session edited: a test
  turned off, a warning silenced (`#[allow(…)]`, `@ts-ignore`, `# noqa`…), fewer
  assertions in a test file, or an error caught and dropped. At most five. Code
  that moves between files is not new, a string that mentions one is not one, and
  an empty `catch` with a comment inside says why.

It never asks for tests in a session that ran no check: which ones a project has
is not guessed. Each thing is said once. An agent that explains it and stops
again goes through, and it only comes back when code changes. No model and no
database take part.

What it cannot see:

- A pipe hides how a command ended. For `cargo test | tail` it reads the result
  lines of the usual programs in the output; when the pipe leaves them out, the
  check counts as passed. When a longer command fails for another step (`cargo
  test && git push`), what is known about its checks is dropped.
- Code that a script, a formatter or `git checkout` changes, and files that are
  deleted.
- What is already committed when the agent stops, for the shortcuts. They are
  read in Rust, Python, TypeScript, JavaScript and Go.
- Who wrote the line: one that you left uncommitted in a file that the agent
  edited counts too.

It works in the agents with a `Stop` hook, also without a transcript. OpenCode
and Hermes have none here, and the failed check needs an agent that reports
failed commands apart. A compaction starts the record again.

## Lessons that do not hold

Showing a lesson again does not always stop the mistake. When its error comes
back in a session that already saw the lesson, saispace records it, and
`sai kpi lessons` lists how often that happened in the last 30 days. Once a
lesson has been shown in five sessions and its error came back in half of them,
the recalled text says so and asks the agent to fix the cause (a config, an
alias, a script) or to tell you what to change. `sai setup shell` is one of
those fixes.

### From a lesson to a measure

The agent decides it when it saves the lesson: `save_memory` asks it in every
call which commands (`never_run`), files (`never_edit`) and code (`never_write`) the
lesson forbids in every situation. In a `preference` they are blocked from then on. In a `bugfix`,
which is the agent's own conclusion, they only give a warning. Code is told
right after the change and stops nothing. A glob that covers more than half of
the project is refused: it says so, and the agent names the files. saispace does not
look for orders in the words of the lesson: it only turns `git add -A` into a
pattern that also stops `cd app && git add -A`. So it works in any language, and
a rule with a condition ("never on the server") stays as text. The commands that the lesson
quotes are only read to ask: when it forbids `./fetch.sh` and quotes `./fetch.sh lan`, the
save is refused until the agent says whether the second one is forbidden too.

A block is not a wall: the same command sent again goes through.
When three sessions have done that with one guard, it only warns from then on,
and the agent tells you. A guard that you remove does not come back when the
lesson is edited.

For the other lessons, when the error comes back in a session that already read
the lesson, saispace suggests `sai lesson promote <id>` to the agent once in that
session. A measure put on with `--apply` only warns, and `--enforce` makes it
stop the command or fail the check. You can run the same commands by hand. It
proposes a command guard from what the commands that hit the error have in
common. When they share nothing, it says so and lists them.

It tries the guard on the shell commands that Claude Code, Codex and OpenCode
ran on this machine in the last 30 days and shows how many that hit the error it
covers and which ones that worked it would also match. A guard is not proposed
when more than one in five of its matches worked, or when it explains less than
half of the failed commands. The agent can pass its own pattern, or a static
check on code, which is tried on the current files. A command that worked but
printed the error counts for neither side: a step may have failed in the middle.
The agents' files are only read, and at most 256 MB of transcripts, the newest
first.

```sh
sai lesson promote 1a2b3c4d                      # the proposal; writes nothing
sai lesson promote 1a2b3c4d --guard 'regex' --apply   # your own pattern
sai lesson promote 1a2b3c4d --forbid 'regex' --files '**/*.ts' --apply  # a check on code
sai lesson promote 1a2b3c4d --enforce            # from warning to stopping
sai lesson promote 1a2b3c4d --undo               # remove the guard or check
```

A measure put on with `--apply` starts as a warning: `cmd-warn:` for a guard, `severity =
"warn"` for a check, written to `.agents/checks/lesson-<id>.toml` in the repository
of the lesson's project and in no other. Most lessons are not about a command or
a line of code and stay as memory.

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
