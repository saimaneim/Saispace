# Saispace

**Made so that your coding agent does not make the same mistake twice.**

You correct the agent once. It saves the lesson, and saispace brings it back
when it matters or stops the command that repeats the mistake. In any session,
in any of your agents, with no commands for you to type.

Claude Haiku 5.5 repeated a mistake that the user had corrected in **19 of 60 runs
with its own memory, and in 1 of 60 with saispace next to it**. In between there
were three sessions about other things, and the user asked again in other words.
[How we measured it](#does-it-work), what it costs and where it makes no difference.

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

> **For the lowest token cost in Claude Code, use one memory, not two:**
>
> ```sh
> sai setup claude --own-memory off    # `on` undoes it
> ```
>
> `sai setup` leaves Claude's own memory on, and two layers are read on every call:
> in our runs that cost 7 % to 11 % more than Claude's memory alone. With saispace in
> its place it cost 15 % less. You lose what Claude notes by itself.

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

Mistakes that people reported in public, corrected once by the user. Then come three
sessions about other things and the same request in other words, in a repository of
200 files and with 58 other notes in every memory.

| Claude Haiku 5.5 | Repeated the mistake | with saispace |
|---|---:|---:|
| Claude's own memory, 20 mistakes | 19 of 60 | **1 of 60** |
| claude-mem 17.20, the 10 hardest | 19 of 30 | **0 of 30** |
| Engram 3.9, the 10 hardest | 2 of 30 | 0 of 30 |

In the first row Claude's memory stays on next to saispace, as `sai setup` leaves it.
In the other two saispace takes the place of the other tool.

- **It costs more, not less.** Next to Claude's own memory, each call carries about
  2,300 more tokens: 7 % to 11 % more money in our short sessions, and a smaller share
  in long ones. In 69 real sessions of one user the hooks would have added about 1,500
  tokens. One session in four also took an extra turn to save a lesson.
- **With Claude's own memory off it costs less:** 0 of 60 mistakes and 15 % less money
  than that memory alone. [How to turn it off](#install).
- **It rarely gets in the way.** In 120 runs of everyday work it stopped nothing and
  every task was finished. In the runs above it stopped the right command in 1 of
  120; the agent sent it again.
- **Sonnet 5.6 hardly repeats what you corrected:** asked again at once, 1 of 40 runs
  with its own memory, and none with saispace, claude-mem or Engram.
- **Engram holds up well at three sessions:** 2 of 30 above, and in a second suite
  (2026-12-25, 60 runs each) `engram-core` repeated 0 % (`$0.0144`) vs 5 % for
  saispace (`$0.0156`). After a working day (14 messages in between), Engram
  repeated 60 % (default) and 62 % (core) vs 3 % for saispace — with two caveats:
  14 messages pushes unsaved corrections past Engram's 10-message window, and
  the compressed run never reaches its 15-minute save reminder.
  [Full 2026-12-25 suite, token tax and green-CI traps](docs/impact.md#full-rival-suite-2026-12-25).
- **The verify gate did not help on green-CI traps:** on 48 cases from
  arXiv:2612.02421 (144 runs), it stopped every session (119 already right),
  leaving 25 escaped bugs vs 26 without memory for 30 % more money.
- **After compacting a short session it changes nothing:** 0 of 30 with and without,
  because the summary keeps the correction. A long one was not tried.
- **What Claude Code learns, the next agent knows.** When the work went on in
  OpenCode, right after the correction, it repeated 28 of 30 mistakes without
  saispace and 1 of 30 with it.
- **It is still a test.** The repositories are made up and 8 of the 20 mistakes come
  from two reports. "The hardest" are the ones where Claude's own memory had failed
  most, which suits short rules, not picking up yesterday's work. It shows that
  saispace can help, not how often it will.

With no memory at all both models repeated the mistake every time.
[Method and every result](docs/impact.md), also what did not work. To run the comparison
with Engram and claude-mem yourself, with every run as a line that you can check:

```sh
sh bench/reproduce_rivals.sh --smoke                  # about half a dollar, only shows that it works
sh bench/reproduce_rivals.sh --full --max-usd 60
```

[What it runs and needs](docs/bench.md#against-other-tools).

## More

- [How it works](docs/lifecycle.md): when it asks, recalls and stops
- [Commands](docs/cli.md), [MCP server](docs/mcp.md) and [code checks](docs/checks.md)
- [Next to claude-mem, Engram, agentmemory and the agent's own memory](docs/comparison.md)
- [Search benchmarks](docs/bench.md)
- [Contributing](CONTRIBUTING.md) and [reporting a vulnerability](SECURITY.md)

Inspired by [Engram](https://github.com/Gentleman-Programming/engram).
[MIT license](LICENSE).
