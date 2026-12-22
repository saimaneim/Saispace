# Benchmarks

`sai bench` runs deterministic fixtures from `bench/fixtures/` and
`bench/holdout/` against a throwaway database; it never touches yours.

It covers:

- correction detection (train, holdout and false-positive rate)
- Stop hook accuracy
- error-trigger recall
- FTS5 search quality (`Recall@5`, `MRR`, `Precision@1`)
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

## Measured: LongMemEval-S

Run on 2026-12-17 against `longmemeval_s_cleaned.json` (500 questions, 0
skipped), one in-memory database per question, retrieval only (not question
answering). "Before" is v0.4.0 on the same file:

| Metric | Before | Now |
|---|---|---|
| any-hit@5 | 0.954 | 0.972 |
| recall-all@5 | 0.758 | 0.840 |
| query latency p50 | 6.0 ms | 4.6 ms |
| query latency p95 | 15.8 ms | 6.5 ms |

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

Run on 2026-12-17 against the published `locomo10.json` (10 conversations,
1,536 questions with evidence plus 446 adversarial, 4 skipped for having no
evidence), retrieval only, one in-memory database per conversation. "Before"
is v0.4.0 on the same file:

| Category | N | any-hit@5 before | any-hit@5 | recall-all@5 | any-hit@10 | recall-all@10 |
|---|---|---|---|---|---|---|
| all | 1,536 | 0.486 | 0.571 | 0.462 | 0.658 | 0.533 |
| multi-hop | 282 | 0.333 | 0.461 | 0.082 | 0.606 | 0.142 |
| temporal | 321 | 0.564 | 0.645 | 0.586 | 0.704 | 0.648 |
| open-domain | 92 | 0.261 | 0.315 | 0.141 | 0.402 | 0.185 |
| single-hop | 841 | 0.532 | 0.608 | 0.578 | 0.686 | 0.659 |
| adversarial | 446 | 0.518 | 0.614 | 0.603 | 0.709 | 0.697 |

LoCoMo asks about paraphrased facts ("What is Caroline's identity?" against
a turn that never uses the word), so lexical search tops out here; closing
the rest of the gap needs semantic retrieval.

Query latency p50 3.7 ms, p95 4.3 ms. Multi-hop questions name several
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
| `holdout_correction_f1` | 0.681 |
| `holdout_correction_fpr` | 0.026 |
| `holdout_correction_precision` | 0.926 |
| `holdout_correction_recall` | 0.538 |
| `index_bytes` | 1881.000 |
| `index_tokens_est` | 471.000 |
| `mcp_surface_tokens_est` | 1397.000 |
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
