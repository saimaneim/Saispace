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

On 2026-12-25 we ran the full reproducible suite (`reproduce_rivals.sh`) with
Engram's six-tool `engram-core` profile added, a longer working-day horizon (five
sessions, fourteen messages), fixed token-tax probes, head-to-head search on
LoCoMo and a 50-question LongMemEval-S sample, and the 48 green-CI traps of
arXiv:2612.02421 ([results](impact.md#full-rival-suite-2026-12-25),
[search](bench.md#measured-head-to-head-retrieval-2026-12-25)):

- **Fixed overhead (58 notes, 10-turn session):** saispace +2,281 opening tokens
  (`$0.0104`), `engram-core` +3,792 (`$0.0104`), Claude's own memory +4,810
  (`$0.0120`), saispace + own memory +7,092 (`$0.0132`), claude-mem +10,813
  (`$0.0344`, `$0.0214` in background), Engram default +12,474 (`$0.0136`).
- **Three sessions later (60 runs each):** `engram-core` repeated 0 %
  (`$0.0144`), saispace 5 % (`$0.0156`), Engram default 5 % (`$0.0191`).
- **After a working day (14 messages):** saispace repeated 3 % (`$0.0276`),
  Engram default 60 % (`$0.0325`), `engram-core` 62 % (`$0.0259`). Two caveats
  on Engram's drop: 14 messages pushes unsaved corrections past its 10-message
  window, and the compressed day never hits its 15-minute save reminder.
- **Head-to-head search (LoCoMo `any-hit@5`, 1,536 questions):** saispace 0.595
  (14.4 ms, 15 MiB), claude-mem 0.575 (31.9 ms, 782 MiB, 17.5 s indexing),
  Engram 0.510 (15.8 ms, 21 MiB). On the 50-question LongMemEval-S sample all
  three hit 1.000 `any-hit@5`; `recall-all@5` was 0.840 claude-mem, 0.820
  saispace, 0.780 Engram.
- **Green-CI traps (48 cases, 3 reps):** saispace's verify gate stopped 144 of
  144 sessions (119 already right), leaving 25 escaped bugs vs 26 without memory
  and 23 with Engram, for 30 % more money.
- **`claude-mem` agent runs from 2026-12-25 are excluded:** its observer aborted
  when the weekly Claude quota crossed 93 %. Its search and token-tax figures
  are valid.

We have not run agentmemory. Published retrieval scores use different questions,
budgets and definitions of a hit, so putting them in one table would mislead.

[cm]: https://github.com/thedotmack/claude-mem
[en]: https://github.com/Gentleman-Programming/engram
[am]: https://github.com/rohitg00/agentmemory
[cc]: https://code.claude.com/docs/en/memory
