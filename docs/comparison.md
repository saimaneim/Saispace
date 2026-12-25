# Compared with other memories

Read on 2026-12-23, and claude-mem again on 2026-12-24, from each project's own documentation and source. These
projects move fast: check the links before you decide. Tell us in an issue if a
row is wrong or out of date.

| | saispace | [claude-mem][cm] | [Engram][en] | [agentmemory][am] | Claude Code's own memory |
|---|---|---|---|---|---|
| Version read | This one | 17.20.1 | 3.9.0 | 0.9.39 | [docs][cc], 2.1.356 |
| Made for | Not repeating a mistake | Picking up where the last session ended | Decisions and fixes the agent saves on purpose | Shared history across agents, with search | Notes Claude keeps for itself |
| What gets saved | Lessons the agent saves when it is corrected or finds the way out of an error | Everything the agent does, summarised by a second agent | What the agent saves with `mem_save` | Session events, recorded by hooks, and lessons the agent saves | What Claude decides, as Markdown |
| Stops a shell command or a file change that repeats a mistake | Yes, with a guard made from the lesson | Not found. It can stop a whole-file read when it knows the file | Not found. It can refuse calls to its own tools | Not found: its `PreToolUse` hook adds context, and only if you turn it on | No: "They aren't enforced configuration" |
| Turns a lesson into a code check | Yes, `sai lesson promote` and `sai check` | Not found. It suggests rules, which you approve into a file, and recalls the ones marked as standing before each prompt | Not found | Not found | No |
| Runs in the background | Nothing | A local worker (Bun) | A local server for session tracking | A local server and a viewer | Nothing |
| Model calls of its own | None | Yes, to take the notes and to pick the standing rules that fit a prompt | None needed | Optional | Within Claude's session |
| Search | Keywords (FTS5) | Keywords and local embeddings | Keywords (FTS5) | Keywords; embeddings and graph optional | Loads the index, reads files on demand |
| Sync between machines | A file in git | Optional paid cloud | Git or optional cloud | Workspaces on a shared server | None |
| License | MIT | Apache-2.0 | MIT | Apache-2.0 | Part of Claude Code |

"Not found" means that we looked in the documentation and the source and did not
see it, not that it cannot be done.

## When another one is the better choice

- **You want to remember everything without anyone saving it:** claude-mem or
  agentmemory. saispace keeps lessons, not a diary: what nobody saved is lost.
- **You search by meaning, not by words:** claude-mem or agentmemory have
  embeddings. saispace misses a memory that shares no words with the question.
- **You want to look at your agents' work in a browser:** claude-mem and
  agentmemory have a richer viewer.
- **You only use Claude Code and your notes fit in a page:** its own memory is
  already there, costs nothing to set up and works next to saispace. In our test
  it was enough for Sonnet 5.6 whenever the user corrected it, also with 58 other
  notes in it. It was not for Haiku 5.5, nor for an error that nobody mentioned
  ([numbers](impact.md#against-claudes-own-memory)).
- **You want the most used one:** claude-mem has over 120,000 stars on GitHub
  and agentmemory over 30,000. saispace is young and has few users.

## What we measured

Ten mistakes corrected once and tried again in a new session, with Haiku 5.5 and
58 other notes in each memory ([method and limits](impact.md#against-other-memory-tools-after-a-compaction-and-in-another-agent)):

| | Repeated the mistake | with saispace | Dollars per run | with saispace |
|---|---:|---:|---:|---:|
| Engram 3.7.2 | 2 of 30 | 0 of 30 | 0.0084 | 0.0073 |
| Engram 3.9.0 | 4 of 30 | 0 of 30 | 0.0087 | 0.0073 |
| claude-mem 17.20.1 | 18 of 30 | 1 of 30 | 0.0139 | 0.0073 |

Sonnet 5.6 repeated nothing with any of the three, on the ten tasks run once each.
saispace cost 19 % less than claude-mem and 27 % less than Engram 3.9.0.

The dollars are those of tiny repositories with Claude's own memory off. In a real
session the difference is a much smaller share of the bill
([why](impact.md#what-it-costs-in-real-sessions)). The ten tasks are those where
Claude's own memory had failed most: short rules, the strong point of saispace. None
is about picking up unfinished work, the strong point of claude-mem.

Later we tried again with three sessions in between, other words and a larger repository:
Engram 3.9.0 repeated 2 of 30, claude-mem 19 of 30 and saispace none
([results](impact.md#closer-to-real-use)).

Engram comes close, with no real difference in that last try nor with 3.7.2: it keeps what the
user says word for word, and shows the last ten messages.
claude-mem wrote down what had been done rather than the rule. It is made to pick
up the work where it was left, which this does not measure.

We have not run agentmemory. Published retrieval scores use different questions,
budgets and definitions of a hit, so putting them in one table would mislead.

[cm]: https://github.com/thedotmack/claude-mem
[en]: https://github.com/Gentleman-Programming/engram
[am]: https://github.com/rohitg00/agentmemory
[cc]: https://code.claude.com/docs/en/memory
