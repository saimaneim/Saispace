# Saispace

**Made so that your coding agent does not make the same mistake twice.**

You correct the agent once. It saves the lesson, and saispace brings it back
when it matters or stops the command that repeats the mistake. In any session,
in any of your agents, with no commands for you to type.

![sai demo: on Tuesday the same command is blocked before it runs](assets/demo.gif)

This is `sai demo`, recorded with [this script](assets/demo.tape). It uses a
temporary database.

## Would it help you?

```sh
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh
sai audit
```

It lists the errors that your agents hit again in another session, from the
transcripts they already keep. It writes nothing, sends nothing and connects
nothing: that is what `sai setup` does.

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

Claude Code already keeps its own memory, so that is what we compare with.
Twenty mistakes that people reported in public, corrected once by the user and
tried again in a new session, 360 runs. In the full ones both memories already
held 58 notes about other things.

| | Claude's own memory | saispace |
|---|---:|---:|
| Haiku 5.5 repeats the mistake, empty memory | 32 of 60 | 3 of 60 |
| Haiku 5.5 repeats the mistake, full memory | 22 of 60 | 1 of 60 |
| Sonnet 5.6 repeats the mistake, empty memory | 1 of 20 | 0 of 20 |
| Sonnet 5.6 repeats the mistake, full memory | 1 of 40 | 0 of 40 |
| Cost per run, Haiku, full memory | $0.0090 | $0.0068 |
| Cost per run, Sonnet, full memory | $0.131 | $0.097 |

- **With Haiku the difference is clear. With Sonnet there is none to see:** when
  the user corrects it, its own memory is enough.
- **Claude's memory does not get worse when it fills up.** It fails when the
  agent does not write the correction down. What it wrote, it did not repeat.
- **With a full memory saispace costs a quarter less.** With an empty one both
  cost about the same.
- **The mistakes are not ours, the small repositories are:** they show that it
  can help, not how often it will in your work.
- **Not measured yet:** both memories on at once, which is what you would have,
  and a session that is compacted or goes on in another agent.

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
