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

> Install saispace by following https://raw.githubusercontent.com/saimaneim/saispace/main/INSTALL_FOR_AGENTS.md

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
- **Guards.** A command you ruled out is stopped before it runs, with the lesson as the reason.
- **One memory for all your agents.** What Claude Code learns, Codex knows.
- **Local.** One SQLite file. No daemon, no account, no API key, no model calls. Known credential formats are redacted before they are written.

## Agents

| Agent | Lessons and guards | Memory tools (MCP) |
|---|---|---|
| Claude Code, Codex, Gemini CLI, Qwen Code, OpenCode 2.4+, Hermes | Yes | Yes |
| Cursor, Antigravity | Yes, from their documentation: not tried in the editors | Yes |
| VS Code, Claude Desktop, Zed, Kiro, any other MCP client | No | Yes |

## Does it work?

Two agents, ten small tasks, 200 runs. In the six tasks where a mistake had been
made before:

| | Without | With saispace |
|---|---:|---:|
| Haiku 5.5 repeats the mistake | 100 % | 20 % |
| Sonnet 5.6 repeats the mistake | 100 % | 17 % |
| Cost per run | | 12 % to 18 % more |

Claude's own memory was off in both columns. In 80 later runs with it on, against
saispace alone, Haiku repeated 80 % of the mistakes with its own memory and
Sonnet 20 %, against none with saispace. When the user corrected Sonnet, its own
memory was enough.

The tasks are ours and make the mistake easy to repeat: they show that it can
help, not how often it will in your work. One of the six did not improve.
[Method and every result](docs/impact.md).

## More

- [How it works](docs/lifecycle.md): when it asks, recalls and stops
- [Commands](docs/cli.md), [MCP server](docs/mcp.md) and [code checks](docs/checks.md)
- [Next to claude-mem, Engram, agentmemory and the agent's own memory](docs/comparison.md)
- [Search benchmarks](docs/bench.md)
- [Contributing](CONTRIBUTING.md) and [reporting a vulnerability](SECURITY.md)

Inspired by [Engram](https://github.com/Gentleman-Programming/engram).
[MIT license](LICENSE).
