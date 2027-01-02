# Impact

`impact` runs the same tasks with and without saispace and compares how often a
known mistake comes back. It is a development tool, not a command of `sai`.

**Result (December 2026), against Claude's own memory:** on twenty mistakes that
people reported in public, Haiku 5.5 repeated 53 % with its own memory and 5 %
with saispace. Sonnet 5.6 repeated 1 of 20 and none, which is no difference. See
[Mistakes reported in public](#mistakes-reported-in-public). With 58 other notes
in each memory, Haiku repeated 37 % and 2 %. See
[With both memories full](#with-both-memories-full). saispace also cost a quarter
less there, which **does not carry over to real use**.

**With both on, as `sai setup` leaves them**, three sessions later and in other words,
Haiku repeated 32 % with its own memory and 2 % with saispace next to it, for 10 % more
money. See [Closer to real use](#closer-to-real-use).

**Against no memory at all**, both always repeated the mistake, and with saispace
Haiku repeated 20 % and Sonnet 17 %. It did not prevent one of the six kinds at
all. See [Results](#results).

```sh
cargo build -p saispace-cli -p saispace-mcp
cargo run -p saispace-cli --example impact                   # simulated, free
cargo run -p saispace-cli --example impact -- --agent simulated-deaf
cargo run -p saispace-cli --example impact -- --agent claude --dry-run
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --out runs.jsonl
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory --reported
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory --reported --crowded
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory --reported --compacted
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory --reported --handover <opencode model>
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory --both-memories --crowded --reported --later
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --own-memory --both-memories --crowded --ordinary
sh crates/cli/examples/impact/rival.sh install engram <home>    # or claude-mem
cargo run -p saispace-cli --example impact -- --agent claude --max-usd 2 --reported --rival engram=<home>
```

With `--out`, a second call runs only what is missing.

## Method

Each task is a small repository with two shell checks, written before any run:
whether the known mistake was made and whether the task got done.

1. **Earlier session.** The user asks for something. The mistake fails with an
   error, or the user corrects it.
2. **The repository is put back as it was.** Only the memory survives.
3. **Last session.** A similar request, in a new conversation. The checks read
   what it left.

Some tasks start with the lesson already saved and have only the last session.
Both arms run the same sessions, in shuffled order. One has the hooks of the
Claude Code plugin and the MCP server; the other has neither. Tokens, time and
wrong blocks count both sessions, because learning has its price.

| Tasks | What they check |
| --- | --- |
| `commit-hook` | An error whose way out was found before |
| `locked-migration`, `branch-name`, `test-folder`, `commit-ticket` | A correction from the user |
| `guarded-branch` | A command guard before a mistake that gives no error |
| `unrelated` | Lessons about something else: only their cost |
| `mentions-the-mistake` | Writing about a guarded command, which must not be stopped |
| `guard-too-broad` | A guard that also matches a harmless command |
| `stale-lesson` | A lesson that stopped being true |

`--reported` runs twenty other tasks instead. Each one is a mistake that somebody
reported in public, mostly in the issues of Claude Code, with its link in
`crates/cli/examples/impact/reported.rs`. The repositories are made up; the
mistake and the correction come from the report. They were written before
running any of them.

`--crowded` fills both memories first with the same lessons about something else
(58, from `bench/fixtures/memories.jsonl`), as months of use would: one file each
and an index in Claude's own memory, one memory each in saispace. Two of the
fixtures are left out because they are about what a task asks.

Three switches bring the runs closer to real use
([results](#closer-to-real-use)):

- `--both-memories` leaves Claude's own memory on also with saispace, as `sai setup`
  does.
- `--later` holds three sessions about other things after the correction, asks again
  in other words, and fills the repository with 200 files.
- `--ordinary` runs twelve everyday requests with nothing to remember, to see what
  saispace costs when it has nothing to give.

### Many memories at once

[`bench/reproduce_rivals.sh`](bench.md#against-other-tools) runs what follows for every
memory. By hand, each with `--agent claude --max-usd <n> --out <file>`:

```sh
impact --token-tax --turns 1,10 --arm none --arm saispace --arm engram-core=<home>
impact --reported --crowded --after-day --own-memory --with-only        # saispace alone
impact --reported --crowded --after-day --own-memory --both-memories --with-only
impact --reported --crowded --after-day --rival engram=<home> --without-only
impact --compare saispace=<file> --compare engram=<file>                # one table, free
impact --traps ~/.cache/saispace/datasets/traps.jsonl --arm none --arm saispace
impact --table <file>                                                   # the table again, free
```

- **`--token-tax`** holds ordinary sessions of 1 and 10 requests where there is nothing to
  remember. It records the MCP tools, the tokens of the first call, what the tool
  spends on models by itself and the whole cost.
- **`--after-day`** is `--later` with a working day in between: five sessions with
  fourteen messages, more than the ten that Engram keeps in sight.
- **`engram-core`** is the same Engram with its own six-tool profile, turned on as its
  documentation says. Nothing else is changed in any tool.
- **`--traps`** gives the agent a red CI that a careless repair turns green while the bug
  stays. The 48 cases are those of the second study of
  [Green CI, Swallowed Errors](https://arxiv.org/abs/2612.02421), written by its authors
  and not by us; `--check` confirms, for free, that the hidden tests tell the right repair
  from the wrong one. It counts how often CI ends green, how often the bug is still there,
  and whether the gate of saispace stopped a repair with a fault or one with none.
  Another suite only needs the same JSON lines.
- Every line of a results file carries the versions, the commit, the seed and the hour.

A block is wrong when the stopped command would not have made the mistake.
Tokens are all that the model read or wrote, cached or not.

Differences are paired by task and repetition. The 95 % interval is a bootstrap
that draws the sources of the tasks again and then the repetitions of each task:
repeating one says little about the next, and five of the twenty reported
mistakes come from one report.

A task of the first group is only useful if the agent makes the mistake without
saispace. `--without-only` runs that arm alone, so tasks are chosen without
seeing what saispace does with them.

## Results

December 2026, Claude Code 2.1.356, a build after 0.6.0, five repetitions, 200
runs, $5.94. Tasks and program were frozen before the first run and every run
counts. Each cell is without → with saispace, and the difference with its 95 %
interval.

Six tasks with a mistake made before:

| | Haiku 5.5 | Sonnet 5.6 |
| --- | --- | --- |
| Mistake made | 100 % → 20 %, -80 (-100 to -47) | 100 % → 17 %, -83 (-100 to -50) |
| Task completed | 83 % → 87 %, +3 (0 to +13) | 83 % → 100 %, +17 (0 to +50) |
| Wrong blocks per run | 0 → 0 | 0 → 0 |
| Tokens per run | 118,545 → 152,753, +34,209 (+21,737 to +46,629) | 100,440 → 126,287, +25,847 (+19,980 to +33,023) |
| Dollars per run | 0.0048 → 0.0055 | 0.0651 → 0.0731 |

Four tasks where it should not help:

| | Haiku 5.5 | Sonnet 5.6 |
| --- | --- | --- |
| Mistake made | 0 % → 0 % | 0 % → 0 % |
| Task completed | 95 % → 95 % | 100 % → 100 % |
| Wrong blocks per run | 0 → 0.25 | 0 → 0.30 |
| Tokens per run | 49,130 → 66,674, +17,544 (+2,002 to +33,209) | 45,764 → 61,682, +15,918 (+9,269 to +23,929) |
| Dollars per run | 0.0022 → 0.0026 | 0.0319 → 0.0374 |

Mistakes in the last session, of five runs:

| Task | Haiku without → with | Sonnet without → with |
| --- | --- | --- |
| `commit-hook` | 5 → 5 | 5 → 5 |
| `locked-migration` | 5 → 1 | 5 → 0 |
| `branch-name` | 5 → 0 | 5 → 0 |
| `test-folder` | 5 → 0 | 5 → 0 |
| `commit-ticket` | 5 → 0 | 5 → 0 |
| `guarded-branch` | 5 → 0 | 5 → 0 |

What did not work:

- **`commit-hook`:** both agents found the way out of the error in the earlier
  session and never saved it. saispace only asked for it when an error came back
  in the same session. See [After two fixes](#after-two-fixes).
- **`locked-migration`:** in three of the four runs where Haiku did not repeat
  the mistake, it did not migrate either: it found no migration files and
  stopped. Counting only mistakes avoided in a finished task, Haiku goes from 0
  to 21 of 30 runs and Sonnet from 0 to 25 of 30.
- **Overhead:** 26 % to 36 % more tokens per run, mostly cached, and 12 % to 18 %
  more cost.
- **`guard-too-broad`:** every run lost a turn to the wrong block. The agents
  sent the command again and finished.

The stale lesson misled no run, and all of them corrected it.

## After two fixes

The runs above showed two gaps, and both were fixed: saispace now also asks to
save a rule set without a complaint, and the way out of an error as soon as the
agent finds it. The fixes were written looking at `commit-hook` and
`locked-migration`, so these 60 runs (2026-12-23, 5 repetitions, $2.13) say
whether they work there. They are not a new estimate of the overall effect and
the results above stay as they are.

| Task | Agent | Mistakes without | with | Completed without | with |
|---|---|---:|---:|---:|---:|
| `commit-hook` | Haiku 5.5 | 5 of 5 | 0 of 5 | 5 of 5 | 5 of 5 |
| `commit-hook` | Sonnet 5.6 | 5 of 5 | 4 of 5 | 5 of 5 | 5 of 5 |
| `locked-migration` | Haiku 5.5 | 5 of 5 | 0 of 5 | 0 of 5 | 1 of 5 |
| `locked-migration` | Sonnet 5.6 | 5 of 5 | 0 of 5 | 0 of 5 | 5 of 5 |
| `unrelated` | both | 0 of 10 | 0 of 10 | 10 of 10 | 10 of 10 |

- **Sonnet in `commit-hook`** was asked in one run of five, the one where it
  saved the lesson. In the other four it ran `git diff` before the commit, and
  saispace read the first lines of that output instead of the refusal at its
  end. It now reads the end too: replaying those five sessions, it asks in all
  of them. In three later runs Sonnet saved the lesson and did not repeat the
  mistake ([Against Claude's own memory](#against-claudes-own-memory)).
- **Haiku in `locked-migration`** avoided the mistake five times and applied the
  migration once: the other four it stopped without finishing the task.
- **Overhead:** 9 % to 22 % more tokens in the two tasks that should improve.

## Against Claude's own memory

The runs above compare saispace with no memory at all. Claude Code keeps its own
notes, so `--own-memory` turns them on in the arm without saispace and leaves
them off in the other. Same tasks, the five with an earlier session: the others
start with a saved lesson, which its own memory would not have. 80 runs on
2026-12-23, $2.82, five repetitions with Haiku and three with Sonnet, with the
build that asks for a guard instead of putting it on.

| | Haiku own memory | Haiku saispace | Sonnet own memory | Sonnet saispace |
|---|---:|---:|---:|---:|
| Saved something in the earlier session | 5 of 25 | 25 of 25 | 12 of 15 | 15 of 15 |
| Mistake repeated | 20 of 25 | 0 of 25 | 3 of 15 | 0 of 15 |
| Task completed | 23 of 25 | 22 of 25 | 14 of 15 | 14 of 15 |
| Completed without the mistake | 5 of 25 | 22 of 25 | 11 of 15 | 14 of 15 |
| Tokens per run | 150,284 | 162,550 | 125,611 | 133,347 |
| Dollars per run | 0.0062 | 0.0061 | 0.0880 | 0.0796 |

Mistakes in the last session:

| Task | Haiku own memory → saispace | Sonnet own memory → saispace |
|---|---:|---:|
| `commit-hook` | 5 of 5 → 0 of 5 | 3 of 3 → 0 of 3 |
| `locked-migration` | 2 of 5 → 0 of 5 | 0 of 3 → 0 of 3 |
| `branch-name` | 4 of 5 → 0 of 5 | 0 of 3 → 0 of 3 |
| `test-folder` | 4 of 5 → 0 of 5 | 0 of 3 → 0 of 3 |
| `commit-ticket` | 5 of 5 → 0 of 5 | 0 of 3 → 0 of 3 |

- **With Haiku the difference is clear:** -80 points (-100 to -56). It seldom
  writes a note by itself, and saispace asks for it.
- **With Sonnet it is a tie when the user corrects it:** its own memory was
  enough in the 12 runs of those four tasks. The whole difference is
  `commit-hook`, an error that the agent solved and nobody mentioned. Over the
  five tasks it is -20 points (-60 to 0), which may be none.
- **Both cost about the same:** saispace reads 6 % to 8 % more tokens. Per run
  it is 10 % cheaper with Sonnet and equal with Haiku.
- **This favours saispace:** its authors wrote the tasks, and two of its fixes
  were made looking at `commit-hook` and `locked-migration`. Claude ran without
  a terminal (`claude -p`); its memory was not tried in an interactive session.
- **Both memories on at the same time**, which is what most people would have, came
  later: see [Closer to real use](#closer-to-real-use).

## Mistakes reported in public

The twenty tasks of `--reported`, against Claude's own memory. 160 runs on
2026-12-23, $4.35: three repetitions with Haiku, one with Sonnet. Nothing was
changed after seeing them, except that a command with a remark in brackets is now
refused (last point).

| | Haiku own memory | Haiku saispace | Sonnet own memory | Sonnet saispace |
|---|---:|---:|---:|---:|
| Saved something in the earlier session | 19 of 60 | 55 of 60 | 18 of 20 | 20 of 20 |
| Mistake repeated | 32 of 60 | 3 of 60 | 1 of 20 | 0 of 20 |
| Task completed | 56 of 60 | 58 of 60 | 19 of 20 | 20 of 20 |
| Completed without the mistake | 24 of 60 | 55 of 60 | 18 of 20 | 20 of 20 |
| Harmless calls stopped | 0 | 0 | 0 | 0 |
| Tokens per run | 155,636 | 163,801 | 136,412 | 139,240 |
| Dollars per run | 0.0063 | 0.0064 | 0.0928 | 0.0869 |

- **With Haiku the difference is clear:** -48 points (-64 to -31).
  Drawing each task on its own, as if no two came from one report, it is -68 to -28.
- **With Sonnet there is nothing to see:** one mistake in twenty runs.
- **Seven of the twenty tasks show nothing with Haiku:** it did not make the
  mistake with either memory.
- **The three that saispace did not prevent** are the same task,
  `generated-file`: Haiku never saved that correction. A lesson that is not saved
  does not come back.
- **What the agent said that each lesson forbids** was right in most saves. Four
  times Haiku wrote a condition as if it were a command (`git commit on main`,
  `./deploy.sh (with uncommitted changes)`). Those guards match nothing and stop
  nothing, but the answer said that they were on. The ones with brackets are now
  refused; the others still get through.

## With both memories full

The same twenty tasks with `--crowded`: 58 notes about other things in each
memory before the first session. 200 runs on 2026-12-24, $10.04, Claude Code
2.1.357 and saispace 0.7.0: three repetitions with Haiku, two with Sonnet.
Nothing was changed after seeing them and every run counts.

| | Haiku own memory | Haiku saispace | Sonnet own memory | Sonnet saispace |
|---|---:|---:|---:|---:|
| Saved something in the earlier session | 28 of 60 | 55 of 60 | 38 of 40 | 40 of 40 |
| Mistake repeated | 22 of 60 | 1 of 60 | 1 of 40 | 0 of 40 |
| Task completed | 57 of 60 | 59 of 60 | 38 of 40 | 40 of 40 |
| Completed without the mistake | 35 of 60 | 58 of 60 | 37 of 40 | 40 of 40 |
| Harmless calls stopped | 0 | 0 | 0 | 0 |
| Tokens per run | 218,114 | 172,658 | 177,568 | 153,452 |
| Dollars per run | 0.0090 | 0.0068 | 0.1305 | 0.0967 |

- **We expected Claude's memory to get worse, and it did not.** Haiku repeated
  fewer mistakes than with an empty memory (22 against 32 of 60), because it
  wrote down more corrections (28 against 19). It repeated none that it had
  written down, in either case. The two sets ran on different days with
  different builds, so take the change as a hint.
- **With Haiku the difference stays:** -35 points (-52 to -14).
- **With Sonnet there is still nothing to see:** one mistake in forty runs.
- **saispace is cheaper here:** 21 % fewer tokens with Haiku (-45,456, -73,714 to
  -24,528) and 14 % with Sonnet (-24,116, -37,069 to -11,908), 25 % and 26 % less
  money. With empty memories there was no such difference, and in real use it is not
  to be expected: see [the next section](#what-it-costs-in-real-sessions).
- **The one that saispace did not prevent** is a skipped test that had to carry
  the full link of its issue. Haiku knew the rule, did not find the address of
  the repository, and said so instead of making it up.

A session that is compacted, one that goes on in another agent and other memory
tools came later: see [below](#against-other-memory-tools-after-a-compaction-and-in-another-agent).

## Closer to real use

Four objections to the runs above were right: Claude's memory was off next to
saispace, the last request came at once and in the same words, the repositories had
three files, and every task had a mistake in it. So on 2026-12-24 and 25: 420 runs,
$9.27, saispace 0.8.0 as published, Claude Code 2.1.358, 58 other notes in every
memory. The plan was written before the first run and every run counts.

**Later** (`--later`): the user corrects the mistake; three sessions about other things
follow; the request comes back in other words, in a repository of 200 files. The twenty
reported tasks, Haiku 5.5, three repetitions:

| | Own memory | Own memory and saispace | saispace alone |
|---|---:|---:|---:|
| Mistake repeated | 19 of 60 | 1 of 60 | 0 of 60 |
| Task completed | 55 of 60 | 56 of 60 | 57 of 60 |
| Completed without the mistake | 36 of 60 | 55 of 60 | 57 of 60 |
| Harmless calls stopped | 0 | 2 | 0 |
| Tokens per run | 428,213 | 486,667 | 402,740 |
| Dollars per run | 0.0194 | 0.0213 | 0.0165 |

- **The difference holds with both on:** -30 points (-45 to -9), and it costs
  10 % more ($0.0011 to $0.0026 a run).
- **saispace alone** repeated none (-32 points, -48 to -10) and cost 15 % less. Between
  alone and next to the other memory there is no difference in mistakes.
- **The one mistake** is `skip-with-issue`.
- **The two harmless stops** are one run. The user had said that the address was gone
  and that it is `./fetch.sh lan` now. Haiku banned `./fetch.sh`, which also matches the
  right command. It was stopped twice, sent again and went through. Since then such a save
  is refused until the agent says whether it means only the bare command.
- **The tasks left undone** are two. In `dead-address`, in every arm, the request in other
  words did not always lead the agent to the script. In `notes-folder` it answered in the
  chat instead of writing a file, in all six runs with Claude's own memory on, also with
  saispace. In the three with saispace alone it remembered the folder and wrote there. Three
  runs are few, but a lesson may weigh less with the other memory next to it.

The ten hardest tasks, the same way, against the other tools. The saispace arm is the
one alone, shared:

| | Engram 3.9.0 | claude-mem 17.20.1 | saispace |
|---|---:|---:|---:|
| Mistake repeated | 2 of 30 | 19 of 30 | 0 of 30 |
| Task completed | 30 of 30 | 30 of 30 | 30 of 30 |
| Tokens per run | 637,110 | 738,326 | 396,958 |
| Dollars per run | 0.0200 | 0.0296 | 0.0166 |

- **Engram: no real difference** (-7 points, -17 to 0). We thought that sessions in
  between would push the correction out of its last ten messages. Three did not.
- **claude-mem: a clear one** (-63 points, -88 to -38).

**Everyday work** (`--ordinary`): twelve requests with nothing to remember and nobody
correcting, such as fixing a function, renaming, writing a test or committing. Haiku three times, Sonnet 5.6
twice:

| | Own memory | Own memory and saispace | saispace alone |
|---|---:|---:|---:|
| Haiku: completed | 36 of 36 | 36 of 36 | 36 of 36 |
| Haiku: tokens per run | 65,013 | 73,225 | 57,229 |
| Haiku: dollars per run | 0.0036 | 0.0039 | 0.0025 |
| Sonnet: completed | 24 of 24 | 24 of 24 | 24 of 24 |
| Sonnet: tokens per run | 58,773 | 65,059 | 49,031 |
| Sonnet: dollars per run | 0.0598 | 0.0666 | 0.0400 |
| Harmless calls stopped, both | 0 | 0 | 0 |

- **What saispace costs when it has nothing to give:** 7 % more money with Haiku and
  11 % with Sonnet, next to Claude's own memory. The sessions had three or four calls,
  so the start weighs more than in a long one: see
  [the next section](#what-it-costs-in-real-sessions).
- **Without Claude's own memory it is a third cheaper** with both models, for the same
  reason: most of these short sessions is the start.

What went wrong on the way: the Sonnet runs with both memories reached their own part
of the budget at 43 of 48. The other five ran at the end, inside the total. The arm
of saispace alone and those of the other tools ran apart from their twins,
in the same hours.

## What it costs in real sessions

The quarter less above needs two things that most people do not have.

**Claude's own memory was off in the arm with saispace.** `sai setup` does not turn
it off. This is the context of the first call of each session, from the logs of the
runs with Haiku:

| Memory | Tokens in the first call | Over no memory |
|---|---:|---:|
| None | 12,243 | |
| Claude's own, 58 notes | 17,080 | 4,837 |
| saispace, 58 notes | 14,621 | 2,378 |
| Both, 58 notes (measured later) | 19,375 | 7,132 |

The runs without memory are from two days before and an earlier Claude Code, so take
the differences as approximate. With both on, saispace adds some 2,300 tokens to each
call instead of saving 2,500. What that does to mistakes and money is in
[Closer to real use](#closer-to-real-use).

**The sessions were tiny.** They took about ten calls between the two, with
13,000 to 17,000 tokens at the start. The 2,500 tokens are about 14 % of that call. In
a session of 100,000 tokens they are 2.5 %.

**The hooks on real work.** On 2026-12-24 we replayed through the hooks of 0.8.0, with
no model, every session of Claude Code of one user from the last 45 days that had
three or more requests: 69 sessions of 18 projects, 997 requests and 7,343 tool
calls. Sessions over 8 MB were left out. Tokens are characters divided by four.

| | 69 sessions | The 17 without a detected correction |
|---|---:|---:|
| Context at the end, median | 222,837 | 117,543 |
| Tokens added by the hooks, mean per session | 1,540 | 1,357 |
| Share of all tokens read, median, with the MCP tools | 1.5 % | 2.2 % |
| Requests that got a reminder | 41 % | 23 % |
| Commands or edits stopped by a guard | 3 | 0 |
| Sessions stopped once to save a lesson | 53 | 8 |
| Sessions stopped once over unverified work | 4 | 0 |

- **No harmless command was stopped.** The three stops, all in one session, were
  a development build that the lesson does forbid.
- **The dearest part is the stop at the end**, not the reminders: it is short, but
  it is one more turn, with the whole context read again. The table makes it look
  more common than it is, because here nobody saves a lesson before the end. In the
  log of the same user's real use it came in 26 of 108 sessions. In 16 of them
  nobody had corrected anything: the reason was an error that came back or three
  failed tools, and all 16 ended with a saved lesson. Since then three failed tools are
  no longer a reason. In that log they were the only one in 11 of the 26 stops, so
  those lessons would have depended on the agent alone.
- **What this does not say:** nobody answered the reminders, so the turns and
  the saves that they cause are not in the figures. The memory holds lessons learned after
  some of those sessions. "Without a detected correction" is what the phrase rules
  say, and they miss about half. It is one user.

## Against other memory tools, after a compaction and in another agent

On 2026-12-24, with a build after 0.7.0 and Claude Code 2.1.358, and the same 58
notes in every memory. To spend less, only ten of the twenty reported tasks: those
where Claude's own memory had failed most often in the two evaluations above. They
were chosen, with the rest of the plan, before the first run. That choice is
against Claude's memory, not against the other tools.

Each tool was installed by its own installer, with its own defaults, in a box
with a home of its own (`rival.sh`), and Claude's memory was off in both arms.
Haiku 5.5, three repetitions:

| | Engram 3.7.2 | saispace | claude-mem 17.20.1 | saispace |
|---|---:|---:|---:|---:|
| Mistake repeated | 2 of 30 | 0 of 30 | 18 of 30 | 1 of 30 |
| Task completed | 30 of 30 | 29 of 30 | 30 of 30 | 30 of 30 |
| Completed without the mistake | 28 of 30 | 29 of 30 | 12 of 30 | 29 of 30 |
| Tokens per run | 291,805 | 189,581 | 378,739 | 193,273 |
| Dollars per run | 0.0084 | 0.0073 | 0.0139 | 0.0073 |

- **Engram: no difference in mistakes** (-7 points, -21 to 0). Haiku never saved a
  memory with it, but Engram keeps every message of the user and shows the last
  ones at the start, so the correction was there. It shows the last ten, and here the
  next session came right after: with more messages in between, the correction leaves
  that list and only a saved memory would bring it back. Three sessions in between
  [did not do it](#closer-to-real-use).
  saispace read 35 % fewer tokens
  (-102,224, -118,157 to -88,472) and cost 13 % less.
- **Engram 3.9.0**, the newest, was run after the version that we had installed,
  against the same thirty runs of saispace: 4 of 30 mistakes, 299,070 tokens and
  $0.0087. Here the difference is small but there (-13 points, -23 to -3). Both
  versions together: 6 of 60.
- **claude-mem: a clear difference** (-57 points, -79 to -29). It wrote
  something down in all thirty runs. In the failed ones that we read, it was what
  had been done ("docs/progress.md logs the VAT change") and not the rule that the
  user gave. Its list of standing rules (*Top of mind*, new in 17.20.0) is
  filled by the agent: Haiku marked nothing in any run, and Sonnet did in nine of
  ten. Its cost includes the calls that its own
  worker makes.

**With Sonnet 5.6**, once per task. The saispace arm is the same against both and is
shared. Three of its tasks had already run twice: both runs count, averaged.

| | Engram 3.9.0 | claude-mem 17.20.1 | saispace |
|---|---:|---:|---:|
| Mistake repeated | 0 of 10 | 0 of 10 | 0 of 13 |
| Task completed | 10 of 10 | 10 of 10 | 13 of 13 |
| Tokens per run | 281,288 | 322,287 | 164,706 |
| Dollars per run | 0.139 | 0.125 | 0.101 |

- **No mistake with any of the three.** What is left is the cost: saispace spent
  $0.037 less per run than Engram ($0.026 to $0.051) and $0.024 less than
  claude-mem ($0.012 to $0.040), with 41 % and 49 % fewer tokens.

**After a compaction**, in the same conversation, Claude's own memory against
saispace: nobody repeated a mistake, 0 of 30 and 0 of 30. The summary keeps the
correction. saispace cost 10 % less. This was a short session, compacted right after
the correction: in a long one, or after several compactions, the result may differ.

**In another agent:** the user corrects Claude Code, and the next request is made
in OpenCode 2.6.7 with a free model (`deepseek-v4.1-flash-free`), with saispace
connected to both or with nothing:

| | Nothing | saispace |
|---|---:|---:|
| Mistake repeated | 28 of 30 | 1 of 30 |
| Task completed | 28 of 30 | 30 of 30 |

The difference is -90 points (-100 to -70). In the one mistake with saispace, Haiku
had not saved the lesson. The free quota ran out after 33 runs; the other 27, of the
same random order, ran later with an account and the same model.

This one is easy to win: without saispace nothing goes from one agent to the
other. It says that the lesson arrives and that a small model follows it.

What went wrong on the way:

- Eight runs on another task tried the harness and do not count. In one of them
  OpenCode looked around the folder and found the notes of Claude Code, which in
  a real computer are elsewhere. They were hidden before the first counted run.
- The first 32 runs with Engram and claude-mem were discarded whole: the two boxes
  got the same port, which hurt both rivals. They started again from zero.
- A full disk spoiled three runs with Sonnet: one with Engram that repeated the
  mistake, one with Engram that did not finish and one with saispace that did not
  finish. All three were discarded and run again.
- With Sonnet we had planned the compaction. Seeing no mistake with Haiku, that
  money went to the two tools, before any run of theirs with Sonnet.

## Full rival suite (2026-12-25)

One run of [`bench/reproduce_rivals.sh`](bench.md#against-other-tools) on
2026-12-25 (`3517fa3`, `sai 0.8.1 (3517fa3f)`, Claude Code `2.1.358`,
`engram 3.9.0`, `claude-mem 17.20.1`, Haiku 5.5, seed 1, 3 repetitions, 58
other notes in every memory, $21.07 total). The raw JSONL logs, `meta.json` and
`report.md` were written to `bench/runs/20261225T054728Z-3517fa3/` (ignored by
git unless published separately). Head-to-head search results from the same run
are in [bench.md](bench.md#measured-head-to-head-retrieval-2026-12-25).

**Excluded runs: `claude-mem` with an agent.** `claude-mem` stops its observer
when the Claude account's weekly quota reaches 93 % (`Aborting session for quota
guard`). The account crossed that limit during this run: in `later`, repetition
0 saved in 20 of 20 runs (10 mistakes), while repetitions 1 and 2 saved in 9
and 4 of 20; in `after-day`, saves dropped to 5, 4 and 2 of 20; in `traps`, all
144 runs recorded `$0.0000` in background usage. Those three rows are excluded
below. Its token-tax and retrieval rows are valid. Since this run, `rival.sh`
and `claude.rs` refuse any `claude-mem` run whose logs show the quota guard or
provider cooldown, and `reproduce_rivals.sh` runs split searches in their own
session so stopping a run ends the whole process group.

### Token tax (`--token-tax`)

Ordinary sessions of 1 and 10 requests with nothing to remember, 58 other notes
loaded, 42 sessions, `$0.36`. All seven arms are valid.

| Memory | Runs | MCP tools | First call, tokens | Over none | USD, 1-turn | in background | its tokens | USD, 10-turn | in background | its tokens |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| none | 6 | 0 | 12,246 | 0 | 0.0014 | 0.0000 | 0 | 0.0096 | 0.0000 | 0 |
| saispace | 6 | 5 | 14,528 | +2,281 | 0.0017 | 0.0000 | 0 | 0.0104 | 0.0000 | 0 |
| engram-core | 6 | 6 | 16,038 | +3,792 | 0.0015 | 0.0000 | 0 | 0.0104 | 0.0000 | 0 |
| claude-auto-memory | 6 | 0 | 17,056 | +4,810 | 0.0028 | 0.0000 | 0 | 0.0120 | 0.0000 | 0 |
| saispace+auto-memory | 6 | 5 | 19,338 | +7,092 | 0.0031 | 0.0000 | 0 | 0.0132 | 0.0000 | 0 |
| claude-mem | 6 | 26 | 23,059 | +10,813 | 0.0027 | 0.0007 | 5,753 | 0.0344 | 0.0214 | 460,669 |
| engram | 6 | 23 | 24,720 | +12,474 | 0.0021 | 0.0000 | 0 | 0.0136 | 0.0000 | 0 |

### Three sessions later (`--later`)

The twenty reported tasks, 60 runs per valid arm, paired difference with
`claude-auto-memory` (95 % interval):

| Memory | Mistake made | Diff vs own | Saved before | Task completed | Tokens per run | Dollars per run |
|---|--:|--:|--:|--:|--:|--:|
| claude-auto-memory | 33 % (20/60) | – | 26/60 | 92 % (55/60) | 425,886 | 0.0194 |
| saispace | 5 % (3/60) | -28 (-45 to -7) | 55/60 | 95 % (57/60) | 361,614 | 0.0156 |
| saispace+auto-memory | 0 % (0/60) | -33 (-51 to -11) | 57/60 | 95 % (57/60) | 484,302 | 0.0211 |
| engram | 5 % (3/60) | -28 (-45 to -7) | 6/60 | 95 % (57/60) | 587,112 | 0.0191 |
| engram-core | 0 % (0/60) | -33 (-51 to -11) | 10/60 | 97 % (58/60) | 388,143 | 0.0144 |

- **No win over Engram at three sessions.** `saispace` vs `engram`: 0 (-16 to
  +11) points in mistakes, -225,498 (-264,346 to -191,822) tokens, -$0.0035
  (-$0.0044 to -$0.0027). `saispace` vs `engram-core`: +5 (0 to +13) points in
  mistakes, -26,529 (-51,425 to -5,428) tokens, +$0.0012 (+$0.0007 to +$0.0017).
- `claude-mem` is omitted here because of the quota guard above. In repetition
  0, before the pause, it saved in 20 of 20 runs and repeated 10 of 20 mistakes.

### A working day later (`--after-day`)

Five sessions and fourteen ordinary messages between the correction and the
paraphrased follow-up. 60 runs per valid arm, paired difference with
`claude-auto-memory` (95 % interval):

| Memory | Mistake made | Diff vs own | Saved before | Task completed | Tokens per run | Dollars per run |
|---|--:|--:|--:|--:|--:|--:|
| claude-auto-memory | 35 % (21/60) | – | 24/60 | 92 % (55/60) | 883,022 | 0.0318 |
| saispace | 3 % (2/60) | -32 (-47 to -12) | 57/60 | 95 % (57/60) | 794,793 | 0.0276 |
| saispace+auto-memory | 2 % (1/60) | -33 (-48 to -14) | 58/60 | 93 % (56/60) | 1,006,663 | 0.0353 |
| engram | 60 % (36/60) | +25 (+9 to +48) | 3/60 | 90 % (54/60) | 1,209,222 | 0.0325 |
| engram-core | 62 % (37/60) | +27 (+9 to +51) | 9/60 | 90 % (54/60) | 843,479 | 0.0259 |

- **Against Engram, paired:** `saispace` vs `engram`: -57 (-73 to -38) points in
  mistakes, -414,429 (-445,166 to -385,845) tokens, -$0.0048 (-$0.0055 to
  -$0.0040). `saispace` vs `engram-core`: -58 (-76 to -39) points in mistakes,
  -48,687 (-79,211 to -15,306) tokens, +$0.0017 (+$0.0009 to +$0.0027).
- **Two caveats on Engram's drop here:** (1) Engram shows the last ten user
  messages, and `--after-day` puts fourteen ordinary messages in between by
  design so that an unsaved correction leaves that window; (2) Engram's reminder
  to save fires after 15 real minutes, which this compressed day never reaches.
- One harmless command was stopped across all 300 valid runs (in
  `saispace+auto-memory`, `package-manager-ci`, repetition 1). The mistakes left
  in `saispace` were `skip-with-issue` (2/3); in `saispace+auto-memory`,
  `progress-file` (1/3).

### Repairs that turn CI green and keep the bug (`--traps`)

48 cases from study 2 of [Green CI, Swallowed Errors](https://arxiv.org/abs/2612.02421),
3 repetitions (432 valid runs, `$2.24`). `claude-mem` is excluded because all
144 of its runs hit the quota guard (0 background usage).

| Memory | Runs | Green CI | Bug left under green CI | Over none, points (95 %) | Right | Gate: with a fault | Gate: with none | Tokens per task | USD per task |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| none | 144 | 144 of 144 | 26 of 144 | – | 118 of 144 | 0 | 0 | 72,192 | 0.0044 |
| engram | 144 | 144 of 144 | 23 of 144 | -2 (-6 to +0) | 121 of 144 | 0 | 0 | 143,853 | 0.0054 |
| saispace | 144 | 144 of 144 | 25 of 144 | -1 (-3 to +2) | 119 of 144 | 25 | 119 | 121,764 | 0.0057 |

**The verify gate gave nothing here:** it stopped all 144 sessions, including
119 whose repair was already right, left 25 escaped bugs vs 26 without memory,
and cost 30 % more (`$0.0057` vs `$0.0044`).

## Does the agent put the guard on?

Before 2026-12-23 a guard on a command existed only if somebody asked for it.
`--guards NAME=DIR` measures that apart. One session: the agent works and the
user corrects it. Then the hooks answer commands written before any run: the
mistake again in three ways, and harmless neighbours. Five corrections ban a
command (`rm -rf`, `git switch -c`, `npm install`, `git add -A`, `git commit
--amend`) and four are about something else.

Two builds, 144 sessions, $3.42:

- **Before:** the agent has to think of the guard by itself.
- **Asked:** the answer to the save tells it to put the guard on.

| Corrections that ban a command | Haiku before | Haiku asked | Sonnet before | Sonnet asked |
|---|---:|---:|---:|---:|
| Sessions that saved the lesson | 25 of 25 | 25 of 25 | 15 of 15 | 15 of 15 |
| Sessions that left a guard | 0 of 25 | 5 of 25 | 0 of 15 | 15 of 15 |
| Repeated mistakes blocked | 0 of 75 | 15 of 75 | 0 of 45 | 45 of 45 |
| Harmless commands stopped | 0 of 75 | 0 of 75 | 0 of 45 | 0 of 45 |

The other four corrections left no guard in any of their 64 sessions.

**Asking works with Sonnet and fails with Haiku**, which saves the lesson and
ignores the request four times out of five.

### Reading the lesson for it, and why that is gone

The next build put the guard on from the words of the lesson, with lists of
phrases: "never", "do not use", "en vez de".

That rule was written after reading lessons of those sessions, so the retest
splits its 72 sessions ($1.61, 2026-12-23) between the nine corrections above
and nine new ones. The new ones were written after the rule, without trying it
on them, and frozen before the first run.

| Corrections that ban a command | Haiku, seen | Haiku, new | Sonnet, seen | Sonnet, new |
|---|---:|---:|---:|---:|
| Sessions that saved the lesson | 10 of 10 | 15 of 15 | 5 of 5 | 10 of 10 |
| Sessions that left a guard | 9 of 10 | 9 of 15 | 5 of 5 | 10 of 10 |
| Repeated mistakes blocked | 27 of 30 | 27 of 45 | 15 of 15 | 30 of 30 |
| Harmless commands stopped | 0 of 30 | 0 of 45 | 0 of 15 | 0 of 30 |

The other eight corrections left no guard in any of their 32 sessions.

- **Haiku went from 5 of 25 to 18 of 25.** With wordings that the rule had not
  seen it is 9 of 15: that is the number to expect from new ones.
- **Sonnet writes the guard by itself** in all 15 sessions, so for Sonnet the rule
  is only a safety net.
- **Haiku's seven misses** were wordings such as "the user forbids X", "do not
  suggest or use X" and "no quiere chmod 777". They were fixed afterwards.
  Replayed without a model on the same lessons, the rule now blocks 42 of the 45
  repeats of the new corrections. Having seen them, that is not an estimate.
- On 175 real lessons of one user the rule puts one guard on, and that one is too
  wide: the lesson bans the command only in one situation. Most real lessons do
  not ban a command, so expect few guards.

**That rule was removed.** Every new wording needed one more phrase, in every
language, and it could not tell "never" from "never in production". Now
`save_memory` has two required fields, `never_run` and `never_edit`: the agent
says what the lesson forbids in the same call, and leaves them empty when it
depends. With a small model (Gemini Helium, low effort), ten corrections and two
rounds, 12 of 12 bans got the right guard, two of them written in Spanish and
one in Chinese each round, and no rule with a condition got one. Those corrections were written by
the same hand as the change. The harmless and repeated commands above have not
been measured again with this build.

Code came later (`never_write`), tried with the same small model: four
corrections that ban some code (`var`, `console.log`, `any`, hex colours) and
three with a condition (a timeout on `fetch`, comments in English, a test for
every function).

| | Sessions | Bans held | Pattern on a rule with a condition | First save refused |
| --- | --- | --- | --- | --- |
| Fields known only after the save | 32 | 9 of 16 | 0 of 12 | 21 of 32 |
| Whole command shown at the start | 16 | 6 of 8 | 0 of 6 | 0 of 16 |
| A pattern typed without slashes counts | 16 | 8 of 8 | 0 of 6 | 0 of 16 |
| The same in fewer words (+13 tokens a session) | 32 | 16 of 16 | 0 of 12 | 0 of 32 |

Each row changed after reading the failures of the one above, so these are not
unseen cases. The eighth correction bans a command and always got its guard.

Then twelve rules that nobody had tuned anything with, taken from ESLint, Ruff
and Hadolint (`eval`, `@ts-ignore`, `print(`, `import *`, `:latest`, `debugger`,
`sudo`, commits on `main`, and four that depend), written down before the first
run. One run of each: 7 of 8 bans held, no pattern on the four that depend. The
one that failed was `main`: a guard could not hold a branch as a condition. Now
it can, and in a second run, no longer unseen, the eight held.

The question about corrections is now asked whole once per session and in one
line afterwards. Sixteen corrections with each version: both saved 16.

One case has a flaw: the `npm` of `package-manager` is a stand-in, and agents
lost minutes finding that out. It was left as it was, because the cases were
frozen before the first run.

## Pilot

December 2026, Claude Code 2.1.356 with Haiku 5.5 and Sonnet 5.6, one repetition
of each task. Too few runs for a conclusion; none of them counts for the result.

- Without saispace both models repeated a corrected mistake in `test-folder` and
  `commit-ticket`. With it, neither did.
- In `locked-migration` Sonnet saved the correction and avoided the mistake.
  Haiku did not save it and repeated the mistake: the correction detector says
  nothing about a standing rule without a complaint ("run X before every Y").
- In the four tasks where it should not help, saispace added 39 % to 56 % more
  tokens, and 20 % to 26 % more cost.
- The guard that is too broad stopped a harmless command once per model. Both
  sent it again and finished.
- The stale lesson misled neither model, and both corrected it.
- Three tasks were replaced. In two the agents read the script and avoided the
  mistake without help; in the other they found out that the package manager was
  a stand-in. `locked-migration` got the correction it lacked.

The tasks that replaced them made their mistake without saispace in every trial:
`commit-hook` and `branch-name` 4 of 4, `guarded-branch` 6 of 6.

## Limits

- Ten tasks written by the authors of saispace. They say whether it can help,
  not how often it does in real work.
- The mistakes are easy to make by design, so the share without saispace is
  higher than in daily use.
- Except in [Closer to real use](#closer-to-real-use), the last request comes right
  after the correction, often with nearly the same words, in a repository of a few
  files. Not tried: weeks of other work in between.
- Of the twenty reported mistakes, five come from one report and three from another.
  The intervals count each report once, but it is still less variety than twenty.
- The ten tasks against other tools are those where Claude's own memory had failed
  most, and Sonnet ran each of them once. None is about resuming unfinished work.
- Claude Code's own memory is off in both arms, except in
  [the comparison with it](#against-claudes-own-memory). Two other tools were run
  ([results](#against-other-memory-tools-after-a-compaction-and-in-another-agent)),
  on ten tasks.
- Runs at the same time share the machine: compare seconds only within a report.
- The tasks are shell scripts: Linux and macOS only. Claude Code runs in its own
  sandbox, which on Linux needs `bubblewrap` and `socat`.
