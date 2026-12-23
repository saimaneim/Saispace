# Saispace

**Made so that your coding agent does not make the same mistake twice.**

You correct the agent once. It saves the lesson, and saispace brings it back
when it matters or stops the command that repeats the mistake. In any session,
in any of your agents, with no commands for you to type.

![sai demo: on Tuesday the same command is blocked before it runs](assets/demo.gif)

This is `sai demo`, recorded with [this script](assets/demo.tape). It uses a
temporary database.

## Install

Tell your agent:

```text
Install saispace by following https://raw.githubusercontent.com/saimaneim/saispace/main/INSTALL_FOR_AGENTS.md
```

Or do it yourself, on Linux or macOS:

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh
sai setup      # connects every agent found here; --dry-run shows the plan, --uninstall undoes it
```

Homebrew, Windows, the desktop app and system requirements are in
[docs/build.md](docs/build.md#install).

After that, work as always. The agent saves, recalls and guards on its own.

## What you get

- **Lessons that come back.** When an error or a situation repeats, the agent reads the saved lesson before it tries again.
- **Guards.** A command you ruled out, or a change to a file you said not to touch, is stopped before it happens, with the lesson as the reason.
- **Checks on the spot.** An edit that breaks a [rule of your project](docs/checks.md) is reported to the agent right away, not at the push.
- **One memory for all your agents.** What Claude Code learns, Codex knows.
- **Local.** One SQLite file. No daemon, no account, no API key, no model calls. Known credential formats are redacted before they are written.

## Agents

| Agent | Lessons and guards | Memory tools (MCP) |
|---|---|---|
| Claude Code, Codex, Gemini CLI, Qwen Code, OpenCode 2.4+, Hermes | Yes | Yes |
| Cursor, Antigravity | Yes, checked in their command line programs, not in their windows | Yes |
| VS Code, Claude Desktop, Zed, Kiro, any other MCP client | No | Yes |

## Does it work?

Claude Code already keeps its own memory, so that is what we compare with. Five
small tasks where a mistake had been made in an earlier session, 80 runs:

| | Claude's own memory | saispace |
|---|---:|---:|
| Haiku 5.5 repeats the mistake | 20 of 25 | 0 of 25 |
| Sonnet 5.6 repeats the mistake | 3 of 15 | 0 of 15 |
| Cost per run, Haiku | $0.0062 | $0.0061 |
| Cost per run, Sonnet | $0.0880 | $0.0796 |

- **With Haiku the difference is clear. With Sonnet it may be chance:** when the
  user corrected it, its own memory was enough. Its three mistakes were one error
  that it had solved and nobody mentioned.
- **The tasks are ours** and make the mistake easy to repeat: they show that it
  can help, not how often it will in your work.
- **Not measured yet:** both memories on at once, which is what you would have.

With no memory at all both agents repeated the mistake every time.
[Method and every result](docs/impact.md), also what did not work.

## More

- [How it works](docs/lifecycle.md): when it asks, recalls and stops
- [Commands](docs/cli.md), [MCP server](docs/mcp.md) and [code checks](docs/checks.md)
- [Next to claude-mem, Engram, agentmemory and the agent's own memory](docs/comparison.md)
- [Search benchmarks](docs/bench.md)
- [Contributing](CONTRIBUTING.md) and [reporting a vulnerability](SECURITY.md)

Inspired by [Engram](https://github.com/Gentleman-Programming/engram).
[MIT license](LICENSE).
