# Saispace

**Made so that your coding agent does not make the same mistake twice.**

You correct the agent once. It saves the lesson, and saispace brings it back
when it matters or stops the command that repeats the mistake. In any session,
in any of your agents, with no commands for you to type.

With 58 other notes already in memory, Claude Haiku 5.5 repeated a mistake that
the user had corrected in **22 of 60 runs with its own memory, and in 1 of 60 with
saispace**. Haiku and Sonnet both cost a quarter less per run.
[How we measured it](#does-it-work), and where it makes no difference.

![sai demo: on Tuesday the same command is blocked before it runs](assets/demo.gif)

This is `sai demo`, recorded with [this script](assets/demo.tape). It uses a
temporary database.

## Would it help you?

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh
sai audit
```

```text
Last 30 days: 12 sessions and 372 shell commands of Claude Code.
3 errors came back in another session

5 sessions, 5 times  error: unknown option …
  npm test -- --watch=false
```

That is what it prints, here on made-up sessions: the errors that your agents hit
again in another session, from the transcripts they already keep. It writes
nothing, sends nothing and connects nothing: that is what `sai setup` does.

## Install

Tell your agent:

```text
Install saispace by following https://raw.githubusercontent.com/saimaneim/saispace/main/INSTALL_FOR_AGENTS.md
```

Or do it yourself, on Linux or macOS, with the same script and then:

```sh
sai setup      # connects every agent found here; --dry-run shows the plan, --uninstall undoes it
```

Homebrew, Windows and system requirements are in
[docs/build.md](docs/build.md#install).

After that, work as always. The agent saves, recalls and guards on its own.

## What you get

- **Lessons that come back.** When an error or a situation repeats, the agent reads the saved lesson before it tries again.
- **Guards.** A command you ruled out, or a change to a file you said not to touch, is stopped before it happens, with the lesson as the reason.
- **Checks on the spot.** An edit that breaks a [rule of your project](docs/checks.md), or leaves code that you ruled out, is reported to the agent right away, not at the push.
- **One memory for all your agents.** What Claude Code learns, Codex knows.
- **Local.** One SQLite file. No daemon, no account, no API key, no model calls. Known credential formats are redacted before they are written.

## Agents

| Agent | Lessons and guards | Memory tools (MCP) |
|---|---|---|
| Claude Code, Codex, Cursor, Antigravity, Gemini CLI, Qwen Code, OpenCode 2.4+, Hermes | Yes | Yes |
| VS Code, Claude Desktop, Zed, Kiro, any other MCP client | No | Yes |

## Does it work?

Mistakes that people reported in public, corrected once by the user and tried
again later, with 58 notes about other things already in every memory.

| Claude Haiku 5.5 | Repeated the mistake | with saispace | Cost per run | with saispace |
|---|---:|---:|---:|---:|
| Claude's own memory, 20 mistakes | 22 of 60 | **1 of 60** | $0.0090 | **$0.0068** |
| claude-mem 17.20, the 10 hardest | 18 of 30 | **1 of 30** | $0.0139 | **$0.0073** |
| Engram 3.9, the 10 hardest | 4 of 30 | **0 of 30** | $0.0087 | **$0.0073** |
| The work goes on in OpenCode, cut short (see below) | 17 of 18 | **0 of 15** | | |
| The session is compacted, the 10 hardest | 0 of 30 | 0 of 30 | $0.0101 | **$0.0090** |

- **It costs less, not more:** a quarter less than Claude's own memory with both
  Haiku and Sonnet ($0.131 to $0.097).
- **What Claude Code learns, the next agent knows.** Without saispace OpenCode
  started from nothing. That row stopped at 33 of 60 runs, in random order, when
  the free quota of its model ran out: that is why its two counts differ.
- **Engram holds up well.** The gap is small, and with its version 3.7 (2 of 30) it
  was no real difference. saispace read a third fewer tokens than both.
- **After compacting a short session it changes nothing:** the summary keeps the
  correction. A long one was not tried.
- **Sonnet 5.6 hardly repeats what you corrected:** 1 of 40 runs with its own
  memory, and none with saispace, claude-mem or Engram. There saispace saves
  money: 19 % less than claude-mem and 27 % less than Engram per run.
- **The mistakes are not ours, the small repositories are:** they show that it
  can help, not how often it will in your work. "The hardest" are the ones where
  Claude's own memory had failed most.

With no memory at all both models repeated the mistake every time.
[Method and every result](docs/impact.md), also what did not work.

## More

- [How it works](docs/lifecycle.md): when it asks, recalls and stops
- [Commands](docs/cli.md), [MCP server](docs/mcp.md) and [code checks](docs/checks.md)
- [Next to claude-mem, Engram, agentmemory and the agent's own memory](docs/comparison.md)
- [Search benchmarks](docs/bench.md)
- [Contributing](CONTRIBUTING.md) and [reporting a vulnerability](SECURITY.md)

Inspired by [Engram](https://github.com/Gentleman-Programming/engram).
[MIT license](LICENSE).
