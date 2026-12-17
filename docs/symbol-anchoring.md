# Symbol anchoring

A memory can be anchored to a function, method, struct, trait or class. The
goal is to avoid marking it stale when only a comment or formatting changed,
and to catch a real body or signature change.

## Walkthrough

A complete flow on a throwaway repo. IDs and hashes vary; the verdicts do not.

```sh
(
set -e
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY \
  GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE GIT_PREFIX GIT_CONFIG
cd "$(mktemp -d)"
export SAISPACE_DB_PATH="$(mktemp -d)/saispace.db"
unset SAISPACE_PROJECT
git init
git config user.name demo
git config user.email demo@example.com
printf 'fn add(a: i32, b: i32) -> i32 { a + b }\n' > lib.rs
git add . && git -c commit.gpgSign=false commit -qm initial
sai init demo
sai anchor index --full
# indexed 1 file(s), 1 symbol(s), 0 skipped, 0 removed

MID=$(sai memory save --title "add" --content "add sums two numbers" | head -1 | awk '{print $1}')
sai anchor add "$MID" --symbol add --file lib.rs --kind body
# anchored <id> to add (body)
# a moved symbol swaps its old anchor atomically:
# sai anchor add "$MID" --symbol add --file new.rs --replace add --replace-file lib.rs

sai anchor refresh
# memory | symbol | verdict | reason
# <id> | add | fresh | -
# checked 1 anchor(s)

sai anchor explain "$MID"
# memory | symbol | verdict | reason
# <id> | add | fresh | -
#   lib.rs:function anchor_hash=<hash> current_hash=<hash> reason=- commit=<sha>

printf 'fn add(a: i32, b: i32) -> i32 { a + b + 1 }\n' > lib.rs
git add . && git -c commit.gpgSign=false commit -qm "change body"
sai anchor index
# indexed 1 file(s), 1 symbol(s), 0 skipped, 0 removed

sai anchor refresh
# memory | symbol | verdict | reason
# <id> | add | stale | body_changed
# checked 1 anchor(s)

sai anchor explain "$MID"
#   lib.rs:function anchor_hash=<hash> current_hash=<hash> reason=body_changed commit=<sha>
)
```

## Semantic policy

- `body` (default): compares `body_hash`. Comments, whitespace and formatting
  are ignored. Literals are semantic: `1` to `2` is a change, and so is the
  text of a string (`"a\n"` to `"b\n"`) or a Python format specifier
  (`{x:03}` to `{x:04}`). Go's optional `;` between statements is formatting.
- `signature`: compares `signature_hash` (name, parameter names and types,
  return type, generics). A body-only change is fresh.
- `file`: keeps the old v0.2.0 file-level behavior for legacy anchors.

Renaming a parameter changes both hashes only when the name also appears in
the body; a rename in an unused parameter changes `signature_hash` alone, so a
`body` anchor stays fresh. Use `--kind signature` for signature-only changes.

`content_hash` is `blake3(signature_hash_hex || body_hash_hex)`.

## Qualified names

| Language | Example | Convention |
| --- | --- | --- |
| Rust | `Foo::run`, `mod::function` | the implementing type for impl methods, the module for free items |
| Rust trait impl | `<X as Display>::fmt` | `impl Trait for X` keeps the trait in the name, so two impls of the same method do not collide |
| Python | `Class::method` | `::` between class and method |
| TypeScript/JavaScript | `Class::method` | `::` between class and method |
| Go | `Type::Method`, `Function` | receiver type for methods |

A function moved to another file keeps the same name but the old row receives
`removed_at`; the old anchor becomes `orphaned`. Swap it in one transaction
with `sai anchor add <memory> --symbol <name> --file <new> --replace <name>
--replace-file <old>`; the optional `--replace-file` defaults to `--file`. Pass
`--kind signature` when the old anchor tracked the signature; the default
`body` would stop noticing signature-only changes. A
relative `--file` and `--replace-file` resolve from the directory the command
runs in: from `src/`, use `--file b.rs --replace-file a.rs` for the same files
the root names `src/b.rs` and `src/a.rs`.

Re-adding an anchor that already exists needs the same `--kind`: `sai anchor
add` defaults to `body`, which would replace a signature policy.

`--replace` needs an existing `symbol_anchors` row on the old symbol. A memory
that backfill left with only a legacy `memory_anchors` row has none: add the
new symbol anchor with `sai anchor add` (without `--replace`), then run
`sai memory anchors --refresh <memory>` from that checkout. The refresh drops
file anchors whose file is gone and keeps the new symbol anchor. It reindexes
the checkout and rebaselines every live symbol anchor of that memory, so check
`sai anchor status <memory>` first: another anchor's checked change would be
hidden by the same refresh. When the old
file still exists (for example, another symbol stayed in `src/a.rs`), its file
anchor stays: it covers the whole file, so an edit to that other symbol still
marks the memory stale. Save the memory again in place (same `--topic`) with
only `--file src/b.rs` to replace its file anchors. That save records a
selected file anchor, so an unrelated edit in `b.rs` still marks the memory
stale; there is no separate command to drop it while the file exists. A memory
without a topic needs `--supersedes <memory>` on the replacement save, with
`--personal` on both saves when the original is personal: the replacement
takes the scope before superseding. The original then leaves search together
with its file anchor, but its symbol anchor is not transferred. Add it to the
replacement from the repository root with
`sai anchor add <replacement> --symbol foo --file src/b.rs`, pass `--kind` to
match the old policy, and include every other file the memory should keep
tracking: saving again replaces all of its file anchors. Superseding does not
move symbol anchors, so recreate each other symbol anchor on the replacement
with its original kind. Phase 2's call-graph work will resolve moves on their own.

## Index

```sh
sai anchor index --full          # all supported files
sai anchor index                 # changed files + new/outdated parser entries
sai anchor add <memory> --symbol <qualified> --file <path> --kind body
sai anchor add <memory> --symbol <new> --file <new path> --replace <old> [--replace-file <old path>]
sai anchor refresh --explain
sai anchor explain <memory>
sai anchor status [<memory>]
sai anchor backfill
```

The incremental path walks the repository with `ignore` (so `.gitignore`
applies), asks `git diff --name-only <last>..HEAD`, and skips files whose blob
and `parser_version` did not change. `symbol_parse_meta.parsed_at` only moves
when a file is actually parsed.

`symbols` are never deleted: a missing file or symbol gets `removed_at`, which
keeps diagnostics and tests possible.

`symbol_anchors.parser_version` and `file_blob` record the parser and the
source blob that produced an anchor. After a parser upgrade, `anchor refresh`
moves an anchor to the new hashes only when the file still matches that blob;
an edited source cannot be rebaselined automatically. The verdict still comes
from the symbol hashes, so a comment-only edit can remain `fresh`.

`anchor status <memory>` and `anchor explain <memory>` evaluate file anchors
against the current working tree instead of printing their stored verdict, so
they never report a stale `fresh`. The repository-wide `anchor status` also
evaluates the working tree.

## Tables

- `symbols`: one row per parsed symbol and its three hashes.
- `symbol_anchors`: memory ↔ symbol with the chosen policy, parser, source blob
  and cached verdict.
- `symbol_parse_meta`: file blob, parser version and last parse.

The original `memory_anchors` table stays as the legacy file-level model. New
`--kind file` anchors continue to use it; `sai anchor backfill` can promote an
old file anchor to a body anchor when exactly one symbol name appears in the
memory text. Rows migrated from v0.2.0 keep `origin = 'explicit'` and are not
promoted automatically: the old schema cannot distinguish inferred attachments
from explicit selections, so re-anchor those memories manually.

The root-key migration keeps one legacy file anchor per memory, checkout and
file. When two old spellings disagree on the commit or blob baseline, the
newest explicit or selected attachment survives and the discarded baseline is
not recoverable; re-anchor that memory if the survivor reports stale.

## Evaluation

The 20-commit corpus in `crates/core/tests/anchor_corpus.rs` is **synthetic**:
10 commits add only a comment and 10 commits change a literal in the body. It
covers tests 1 (comments) and 4 (body changes). It does not claim to be real
history.

`crates/core/tests/anchor_corpus_real_history.rs` is the real-history
counterpart. It is `#[ignore]` so CI does not clone a repository; run it with a
local clone:

```sh
SAI_REAL_REPO=/path/to/repo cargo test -p saispace-core \
  --test anchor_corpus_real_history -- --ignored --nocapture
```

It compares `HEAD~1` against `HEAD`, anchors every symbol of the changed files
at the old commit, then reports mismatches between the hash-derived expectation
and the live verdict. A cosmetic change that alters a hash is expected to be
stale, so this is a hash-consistency check, not a measured semantic
false-positive rate; that would need independent labels. False negatives also
need a human label for every symbol, so the test prints
`false_negatives=not_labeled` and makes no claim about them. On a 30-commit
ripgrep clone it checked 177 symbols with no mismatch.

The ripgrep sample was **not verified** to contain a pure comment-only or
format-only commit. Those cases are exercised by the synthetic corpus
(`anchor_corpus.rs`); the real-history test compares one commit pair and stops
at 20 changed files, so it is a sanity check, not proof of broader coverage.

The save-latency comparison used **debug** builds on purpose, to isolate the
code change. Its absolute numbers are not comparable with the
release numbers in the original Phase D or with the final `sai bench` run.

## Backfill policy B

An existing file anchor is promoted to a symbol anchor only when exactly one
live symbol in the **original file path** is named in the memory text.

If the symbol moved to another file, the anchor stays `file` and requires
manual re-anchoring. The `--replace` form needs an existing symbol anchor on
the old path; a legacy-only memory uses the add-and-refresh path above:

```sh
sai anchor add <memory> --symbol foo --file src/b.rs \
  --replace foo --replace-file src/a.rs
```

Policy A (resolve a unique `qualified_name` anywhere in HEAD) was rejected for
v0.3.0: two modules can have a `foo`, and a wrong link is worse than a file
anchor. Phase 2's call-graph work will make moves resolvable with more context.

## Explain hashes and commit

`sai anchor explain` prints `anchor_hash`, `current_hash`, `reason` and a
commit with a `scope` saying where that commit came from. With `scope=symbol`
the commit is the newest one that touched the symbol's own line range
(`git log -L <start>,<end>:<file>`), so an edit to a neighbouring symbol no
longer shows up as the cause. The indexed line range only belongs to `HEAD`
when the working tree still holds the bytes the index parsed and no tracked
change separates it from `HEAD`; if the file was edited, committed again, or
shortened, the command falls back to `git log -1 --format=%H -- <file>`, the
last commit that touched the file, and prints `scope=file`.
`symbols.last_seen_commit` stays separate and records the index run.
`current_hash` is `unavailable` when the file cannot be read or parsed.
