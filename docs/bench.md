# Benchmarks

`sai bench` runs deterministic fixtures from `bench/fixtures/` and
`bench/holdout/` against a throwaway database; it never touches yours. Whether an agent repeats
fewer mistakes is a different question: see [impact.md](impact.md).

It covers:

- correction detection (see [below](#correction-detection))
- Stop hook accuracy
- error-trigger recall
- FTS5 search quality (`Recall@5`, `MRR`, `Precision@1`), and the same with 45
  short queries by symptom ("customer charged twice", "504 pdf"), written before
  running them, because the first set scores 1.000 and cannot show a gain
- duplicate detection
- secret scrubbing precision and recall
- session index size and MCP schema surface
- 1,000-memory latencies for search, save and context

```sh
sai bench              # summary table
sai bench --json       # machine-readable report
sai bench --compare    # compare against bench/history.jsonl (fails on regressions)
sai bench --record     # append a baseline entry to bench/history.jsonl
sai bench --dataset longmemeval-s|longmemeval-m|locomo --input <PATH> [--limit N] [--json]
sai bench --external-longmemeval <PATH> [--json]   # same as --dataset longmemeval-s
```

`--compare` fails when a quality ratio drops more than 0.01 or when the index
or MCP surface grows more than 3%; CI runs it on every push.

## Correction detection

Whether a message corrects the agent often depends on the conversation, so the
decision has two steps:

1. The prompt hook picks the prompts worth a question. Phrase rules match known
   wordings, and a linear model over words and pieces of words lets through
   whatever resembles a correction. It is built into the binary (32 KiB): no
   network, no API key.
2. The hook adds a conditional reminder to those prompts, and the agent, who has
   read the conversation, decides. A prompt that a phrase rule matches gets the
   whole question once per session (about 75 tokens) and one line afterwards. One
   that only resembles a correction gets a line of about 23 tokens, because most
   of those are not one.

A rule for later work can come without a complaint ("run the linter before every
push"). A sentence that both gives an order and says that it lasts gets its own
reminder (about 45 tokens); it does not count as a correction.

`correction_*` and `holdout_correction_{precision,recall,f1,fpr}` measure the
phrase rules, which also count corrections for the Stop hook.
`holdout_correction_asked` and `holdout_other_asked` are the shares of prompts
that reach the agent. The second one is high on purpose (0.505): asking about a
prompt that was no correction costs a short reminder, and missing one loses the
lesson. It is only reported, and the filter is not tuned on this set.

At the end of a session, the Stop hook asks for a lesson when a correction or an
error that came back was left unsaved. Commands that failed in different ways do
not count.

### Measured on real sessions

These runs gave the whole question to every prompt they asked about, before the
short line for the doubtful ones. The path has not been scored again with it.

The last set is 216 prompts of 61 real coding sessions of one user, mostly in
Spanish, that share no prompt with the training data. Everything was frozen
before it was opened, and it was scored once (December 2026). The agent was
simulated: a model read the previous exchange, the prompt and the reminder, and
said whether it was a correction.

Two raters labelled every prompt without seeing the detector: one Claude, one
Gemini. The first table counts the 172 prompts where both gave the same clear
answer (39 corrections). Both raters are models, not people.

| Both raters agree | Recall | Precision | False positives |
|---|---|---|---|
| Phrase rules alone | 0.49 (0.34-0.64) | 0.86 (0.67-0.95) | 0.02 (0.01-0.06) |
| Whole path, Claude Sonnet 5.6 as the agent | 0.85 (0.70-0.93) | 1.00 (0.90-1.00) | 0.00 (0.00-0.03) |
| Whole path, Claude Haiku 5.5 as the agent | 0.85 (0.70-0.93) | 0.92 (0.78-0.97) | 0.02 (0.01-0.06) |

The other 44 prompts are the ones two careful readers can disagree on, so the
table above is the easier part. Against each rater alone, doubtful answers left
out:

| Whole path | Recall | Precision | False positives |
|---|---|---|---|
| Sonnet, Claude labels | 0.85 | 0.94 | 0.01 |
| Haiku, Claude labels | 0.85 | 0.85 | 0.04 |
| Sonnet, Gemini labels | 0.61 | 1.00 | 0.00 |
| Haiku, Gemini labels | 0.61 | 0.90 | 0.03 |

The ranges are 95% intervals. The hook asked about 42% of these prompts.

An earlier set of 420 prompts, scored with a looser filter that asked about 65%
of them, gave recall 0.95, precision 0.90 (0.896) and false positives 0.03 with
Sonnet, and precision 0.69 with false positives 0.11 with Haiku. The filter was
made stricter after that run, which is why a new set was needed.

An agent busy with a real task was tried on a small scale: two-turn sessions
with real edits and a throwaway database, where the second message corrected
the first result and asked for more work. It counts the sessions that saved the
lesson.

| Agent | With the reminder | Without it | Saved on an ordinary message |
|---|---|---|---|
| Claude Haiku 5.5 | 10 of 12 | 0 of 12 | 0 of 8 |
| Claude Sonnet 5.6 | 6 of 6 | 6 of 6 | 0 of 4 |

Sonnet saved it with the MCP instructions alone, so in this test the reminder
only made a difference for the smaller model.

Limits: one user, one main language, and few corrections, so the intervals are
wide. In English the filter was only checked on prompts of WildFeedback
conversations about software.

### Rebuilding the weights

```sh
cargo run --release -p saispace-core --example train_corrections -- real.jsonl wildfeedback.jsonl
cargo run --release -p saispace-core --example train_corrections -- real.jsonl wildfeedback.jsonl \
    --min-recall 0.8 --max-other-asked 0.2
```

It prints recall, precision and the share of other prompts asked about for a row
of thresholds. With `--max-other-asked` it only writes the model when the
cross-validation reaches both targets.

The weights come from 1,371 labelled prompts of that same user's other sessions,
which are private and not in the repository, and from 4,000 prompts of
[WildFeedback](https://huggingface.co/datasets/microsoft/WildFeedback)
(Microsoft, [ODC-BY](https://opendatacommons.org/licenses/by/1-0/)): 1,000 that
its annotation marks as dissatisfied (negative feedback, revision, factual
error, ignored, style or lower quality) and 3,000 that it does not, all from
conversations about software. The script prints figures for sessions left out of
the training and never reads `bench/holdout/`.

## External runs

`--dataset` runs the retrieval stack against a local JSON file; the datasets
are not in the repo, so the path is always passed with `--input`.
`--external-longmemeval <PATH>` still works as an alias for
`--dataset longmemeval-s`. `--limit N` keeps the first N questions (or the
first N conversations for LoCoMo), which is the practical way to try
LongMemEval-M: its full file is 2.7 GB and each question indexes ~1.5M
tokens.

None of these record history, compare against a baseline or touch your
database.

### LongMemEval-S

Each question gets its own in-memory database and one note per haystack
session; sessions over 15,000 characters become several notes, and hits are
deduplicated by session before scoring. It scores the top 5 with
`any-hit@5` and `recall-all@5`, and reports p50/p95 query latency, questions
evaluated and skipped items.

```sh
sai bench --dataset longmemeval-s --input longmemeval_s.json [--json]
```

### LongMemEval-M

The same parser and scoring with the larger haystacks (~500 sessions per
question). Instead of a database per question it indexes into one file
database in a temporary directory, reused across questions, so the run also
reports the median indexing time per question and the size a haystack leaves
on disk.

```sh
sai bench --dataset longmemeval-m --input longmemeval_m.json [--json]
```

### LoCoMo

```sh
sai bench --dataset locomo --input locomo10.json [--json]
```

Each conversation is indexed in its own in-memory database, one memory per
turn, with the turn's `dia_id` (`D1:3`) as the memory title. Every question is
scored by matching its `evidence` ids against the returned `dia_id`s at 5 and
10 results: `any-hit@k` (at least one evidence id found) and `recall-all@k`
(all of them found).

The table splits the metrics by LoCoMo category (multi-hop, temporal,
open-domain, single-hop). Adversarial questions are reported on their own
line and never join the aggregate, and questions without evidence are counted
as skipped. The JSON output carries the same breakdown under `categories` and
`adversarial`.

The parser accepts the published `locomo10.json` shape (sessions keyed
`session_1`, `session_2`, ... with turns keyed by number) and a list of
session objects with a `turns` list.

## Against other tools

```sh
sh bench/reproduce_rivals.sh --smoke                         # shows that it works, measures nothing
sh bench/reproduce_rivals.sh --full --max-usd 60 --dry-run   # how many sessions, for free
sh bench/reproduce_rivals.sh --full --max-usd 60
sh bench/reproduce_rivals.sh --full --max-usd 60 --into <folder>   # goes on where it stopped
sh bench/reproduce_rivals.sh --report <folder>               # the tables again, from the JSONL
```

It compares saispace with Engram, with Engram's own six-tool profile
(`ENGRAM_PROFILE=core`) and with claude-mem. Each one is installed by its own
installer in a home that is not yours, and runs with its own defaults in a box
(`crates/cli/examples/impact/rival.sh`). It needs Linux, `cargo`, `jq`, `curl`,
`bwrap`, `node`, `bun`, a Claude Code with its login and Engram 3.9.0 or later.

| Part (`--only`) | What it runs | Method |
|---|---|---|
| `retrieval` | LongMemEval-S and LoCoMo through each tool's own interface | below |
| `tax` | What each memory costs in a session that needs none | [impact](impact.md#many-memories-at-once) |
| `later`, `after-day` | A lesson after three sessions, or after five with fourteen messages | [impact](impact.md#many-memories-at-once) |
| `traps` | Repairs that turn CI green and keep the bug | [impact](impact.md#many-memories-at-once) |

The results go to `bench/runs/<hour>-<commit>/`: one JSON line per run or question,
with the versions, the commit, the seed, the hour and what it cost, also when it
failed; `meta.json` with the machine and the sums of the datasets; and `report.md`,
made only from those files. Git ignores the folder: publish a run with
`git add -f`. `--max-usd` is for the whole folder.

**Searching.** `external_rivals` reads, cuts and scores the datasets with the code of
`sai bench --dataset`. For each haystack it starts every tool empty, saves the
same memories one by one and asks each question word for word:

| | Saves with | Asks with |
|---|---|---|
| saispace | `sai memory save` | `sai memory search --json` |
| Engram | `engram save` | `engram search` |
| claude-mem | `POST /api/memory/save` | `GET /api/search`, with `curl` |

```sh
sh bench/fetch_external_datasets.sh
cargo build --release -p saispace-cli
cargo run --release -p saispace-cli --example external_rivals -- \
  --input ~/.cache/saispace/datasets/longmemeval_s.json --limit 10 --out search.jsonl
```

What to know before reading its figures:

- **It is only search.** claude-mem and Engram also bring things back by themselves
  when a session starts, and claude-mem writes its own memories from what it sees.
  None of that is here: the memories are given.
- **All are asked for 50 results.** Engram gives 20 at most. The score reads the first ten.
- **claude-mem searches by meaning** with a model that it downloads at the first search.
  Here it is already downloaded, and every question waits until its index is whole.
  A search that falls back to words is marked in its line and counted in the table.
- **The time of a search** includes starting `sai`, `engram` or `curl`, so it is
  longer than in `sai bench`. An agent uses the MCP server, which is already up.
- **Peak memory** is of the process that searches: the command in saispace and Engram,
  the server and all under it in claude-mem.
- **LongMemEval is slow for claude-mem:** about a minute of processor per question, to index
  the haystack. `QUESTIONS=100` draws a sample with `SEED`; more haystacks at once do not help.
- **`--split`** searches on half of the processors while the sessions use the other half.
  All the tools search under the same limit, and `meta.json` says it.
- `--limit` alone takes the first questions, and the file is sorted by kind of question.

### Measured: head-to-head retrieval (2026-12-25)

From the same run (`3517fa3`, `sai 0.8.1 (3517fa3f)`, `engram 3.9.0`,
`claude-mem 17.20.1`, seed 1, `--split` across half the CPU cores). Every
question started each tool empty, saved the same memories through its own API,
and queried word for word. All three arms had 0 errors and 0 word-only
fallbacks (every `claude-mem` query ran with its semantic model warmed).

**LoCoMo** (10 conversations, 1,536 questions with evidence; 446 adversarial
questions reported separately below):

| Tool | any-hit@5 | any-hit@10 | recall-all@5 | Search p50 | Search p95 | Save, each | Index, p50 | Database, p50 | Peak memory |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| saispace | 0.595 | 0.670 | 0.477 | 14.4 ms | 21.0 ms | 15.5 ms | 0.0 s | 1.4 MiB | 15 MiB |
| claude-mem | 0.575 | 0.660 | 0.462 | 31.9 ms | 47.9 ms | 8.0 ms | 17.5 s | 2.5 MiB | 782 MiB |
| engram | 0.510 | 0.591 | 0.419 | 15.8 ms | 22.3 ms | 15.5 ms | 0.0 s | 1.4 MiB | 21 MiB |

On the 446 adversarial questions, `any-hit@5` was 0.621 for saispace, 0.558 for
engram and 0.513 for claude-mem.

**LongMemEval-S** (random sample of 50 questions drawn with seed 1, not all
500):

| Tool | any-hit@5 | any-hit@10 | recall-all@5 | Search p50 | Search p95 | Save, each | Index, p50 | Database, p50 | Peak memory |
|---|--:|--:|--:|--:|--:|--:|--:|--:|--:|
| claude-mem | 1.000 | 1.000 | 0.840 | 159.0 ms | 271.7 ms | 35.0 ms | 93.7 s | 2.3 MiB | 999 MiB |
| saispace | 1.000 | 1.000 | 0.820 | 13.6 ms | 21.9 ms | 18.1 ms | 0.0 s | 2.4 MiB | 16 MiB |
| engram | 1.000 | 1.000 | 0.780 | 39.3 ms | 65.8 ms | 55.9 ms | 0.0 s | 2.3 MiB | 27 MiB |

On LongMemEval-S, 50 questions is a small sample, so read the 0.02–0.06 gap in
`recall-all@5` as indicative only. Background LLM usage was 0 for all three
tools because the memories were pre-seeded.

## Measured: LongMemEval-S

Run on 2026-12-23 against `longmemeval_s_cleaned.json` (500 questions, 0
skipped), one in-memory database per question, retrieval only (not question
answering):

| Metric | v0.4.0 | v0.6.0 | Now |
|---|---|---|---|
| any-hit@5 | 0.954 | 0.972 | 0.974 |
| recall-all@5 | 0.758 | 0.840 | 0.844 |

A query takes about 5 ms at the median.

The gain comes from the search itself, not the runner: question words are
dropped, words of four letters or more match by root ("ledgers" finds
"ledger"), and when rows holding every word do not fill the list, rows
holding some of them take the free slots.

## Measured: LongMemEval-M

Measured with v0.3.0 on 2026-12-01; not rerun since. The published `longmemeval_m` file is 2.7 GB and one question indexes about
1.5M tokens, so the runner was given it in five slices of 100 questions
(each slice a JSON array extracted from the file). All 500 questions ran:

| Metric | Value |
|---|---|
| any-hit@5 | 0.832 |
| recall-all@5 | 0.582 |
| query latency p50 per slice | 35.8 - 39.6 ms |
| query latency p95 per slice | 43.5 - 56.7 ms |
| indexing p50 per question | ~1.0 s |
| database after a 100-question slice | 34 - 55 MB |

Recall-all trails any-hit because many questions name several answer
sessions. The ten-question sample at the head of the file scores 1.000 on
both, which is why a slice of a few questions is not representative.

`--limit N` runs the first N questions of whatever file it is given, which
is the practical way to try a subset without splitting the file. The whole
file is still parsed, so the limit saves evaluation time, not memory.

## Measured: LoCoMo

Run on 2026-12-23 against the published `locomo10.json` (10 conversations,
1,536 questions with evidence plus 446 adversarial, 4 skipped for having no
evidence), retrieval only, one in-memory database per conversation:

| Category | N | any-hit@5 v0.4.0 | v0.6.0 | now | recall-all@5 | any-hit@10 | recall-all@10 |
|---|---|---|---|---|---|---|---|
| all | 1,536 | 0.486 | 0.571 | 0.595 | 0.477 | 0.670 | 0.542 |
| multi-hop | 282 | 0.333 | 0.461 | 0.514 | 0.085 | 0.621 | 0.152 |
| temporal | 321 | 0.564 | 0.645 | 0.651 | 0.595 | 0.713 | 0.657 |
| open-domain | 92 | 0.261 | 0.315 | 0.337 | 0.152 | 0.424 | 0.207 |
| single-hop | 841 | 0.532 | 0.608 | 0.629 | 0.599 | 0.697 | 0.666 |
| adversarial | 446 | 0.518 | 0.614 | 0.621 | 0.608 | 0.702 | 0.688 |

The last gain comes from counting, among the memories that miss some word, how
many of the words each one holds. Three weights were tried on this file and on
LongMemEval-S, and the one that lowered no figure stayed: a stronger one gives
0.604 here and loses 0.006 there. On 75 real searches of one user, about three
words each, the first five hold the answer as often as before, so expect it to
help with long questions only.

LoCoMo asks about paraphrased facts ("What is Caroline's identity?" against
a turn that never uses the word), so lexical search tops out here.

We tried embeddings in a prototype outside the product, with the same questions
and Reciprocal Rank Fusion. Its keyword search, before the change above, scored
0.601 because it also indexed dates and image captions. With
multilingual-e5-small it rose to between 0.632 and 0.658, depending on the
weights of the fusion, and with all-MiniLM-L6-v2 to 0.605 at best. With
potion-multilingual-128M, a static model that needs no runtime, it fell to 0.559
at best. The first one needs a 118 MB model, takes 0.7 to 0.9 s to load in each
new process and uses 540 MB of memory; a search takes about 5 ms today. That is
why saispace does not include them.

Query latency p50 5.3 ms, p95 6.8 ms, with other work on the machine. Multi-hop questions name several
pieces of evidence, so recall-all is naturally low when every memory is a
single turn; the adversarial row is there for completeness and never joins
the aggregate.
## Where the time goes (1,000 memories, release build)

`--compare` guards the trend; these are the numbers behind it, measured on
2026-12-01 with the release profile (thin LTO, one codegen unit):

| Path | Before | Now |
|---|---|---|
| context p50 | 17.9 ms | 2.0 ms |
| save p50 | 3.94 ms | 1.1 ms |
| search p50 | 1.66 ms | ~1.9 ms |
| `sai memory list` after 300 saves | 35 ms | 13 ms |
| write-ahead log after 300 saves | 24 MB | 82 KB |
| listing 200 memories (4,000 across 20 projects) | 6.2 ms | 4.0 ms |

The context no longer decodes 200 rows to show a dozen: it asks for
preferences, pinned memories and the newest summaries, plus the newest
ordinary rows, each with a plain equality that `EXPLAIN QUERY PLAN` resolves
through `idx_memories_active`. `recent_memories` uses the same split. The
write-ahead log is truncated when a one-shot command ends, because every new
process rebuilds its index by scanning the file.

What is left is the engine, not dead code: an FTS5 search with `bm25` over
every match costs 1-2 ms with 1,000 memories, and starting the process costs
~3.9 ms. A hundred-fold gain on these paths would need a different search engine or a
resident daemon. Latency metrics are informational: `--compare` gates quality
ratios and index size, not these timings, so they are a reference point rather
than a regression gate.

## Daily KPIs

`sai kpi` records daily snapshots (memories by kind, corrections, recall
hits, trigger coverage) and prints the trend. `sai kpi --json` is meant for
dashboards.

## Latest recorded run

Auto-generated from the newest `bench/history.jsonl` record; `sai check --fix` keeps it in step.

<!-- sai:link:bench-docs -->
| Metric | Value |
|---|---|
| `correction_f1` | 0.947 |
| `correction_precision` | 0.991 |
| `correction_recall` | 0.906 |
| `dupes_precision` | 1.000 |
| `dupes_recall` | 1.000 |
| `hard_search_mrr` | 0.894 |
| `hard_search_recall_at_5` | 0.922 |
| `holdout_correction_asked` | 0.838 |
| `holdout_correction_f1` | 0.695 |
| `holdout_correction_fpr` | 0.026 |
| `holdout_correction_precision` | 0.929 |
| `holdout_correction_recall` | 0.556 |
| `holdout_other_asked` | 0.505 |
| `index_bytes` | 1937.000 |
| `index_tokens_est` | 485.000 |
| `mcp_surface_tokens_est` | 848.000 |
| `recall_precision` | 1.000 |
| `recall_recall` | 1.000 |
| `search_mrr` | 1.000 |
| `search_precision_at_1` | 1.000 |
| `search_recall_at_5` | 1.000 |
| `secret_scrub_precision` | 1.000 |
| `secret_scrub_recall` | 1.000 |
| `stop_accuracy` | 1.000 |
| `versioning_clean` | 1.000 |
<!-- /sai:link -->
