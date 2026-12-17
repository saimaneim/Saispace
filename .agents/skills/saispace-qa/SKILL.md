---
name: saispace-qa
description: Run and interpret the saispace verification and release gate (`sai check`, `sai bench --compare`, `sai kpi`, `sai link check`, `sai drift check`, `.githooks/pre-push`, Conventional Commits for release-please). Use before calling a saispace change done, preparing a PR or cutting a release.
---

# saispace QA and release

## The gate

`.githooks/pre-push` is the same gate CI runs. Enable it once per clone with
`git config core.hooksPath .githooks`. It runs, in order:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -q -- -D warnings -W clippy::pedantic
cargo test -q
# desktop Rust crate only when it or core/Cargo changed
cargo clippy -p saispace-desktop --all-targets -q -- -D warnings -W clippy::pedantic
cargo test -p saispace-desktop -q
(cd apps/desktop && bun run check && bun run lint && bun test)
(cd integrations/opencode && bun check && bun test)
cargo run -q -p saispace-cli -- check
cargo run -q -p saispace-cli -- bench --compare
sai link check --strict
sai drift check --changed --strict
```

Run it by hand when you finish without pushing. Each worktree builds into its own `target/`.

## Quality signals

- `sai check`: deterministic rules under `.agents/checks/`. Fail on errors;
  `--strict` also fails warnings.
- `sai bench --compare`: compares against the last `bench/history.jsonl` and
  fails when quality ratios drop > 0.01 or index/surface tokens grow > 3%. New
  metrics show `new · no baseline` and pass. Refresh intentionally with
  `sai bench --record` and explain the deltas in the PR.
- `sai kpi`: daily memory and learning snapshots. `sai kpi --global --json` for
  agents, `--project NAME` for one repo. `--json` on both is the agent contract.

## Docs follow code

`.agents/links/*-drift.toml` maps watched sources to the docs they feed.
`sai drift check` (pre-push and the Stop hook) opens a review when a change touches a source
but not its doc. Update the doc in the same change, or add a `Docs: ok` line to
a commit message when nothing needs saying. Locally the review stays open
until the gap closes. `crates/cli/tests/docs_tests.rs` fails when the
README misses a command or an agent.

## Commits and releases

- Conventional Commits in English: `feat(cli): ...`, `fix(core): ...`. No AI
  co-author, no "Generated with" trailers.
- release-please turns merges to `main` into a release PR: version bump and
  changelog come from the commit types. Merging it tags `vX.Y.Z` and publishes
  `sai`, `saispace-mcp`, the desktop app, `SHA256SUMS`, `install.sh` and the
  Homebrew formula. A breaking change needs `!` or a `BREAKING CHANGE:` footer.
- After merging a PR, delete its branch (remote and local) unless it is `main`
  or another long-lived branch.

## Checklist before done

1. `cargo fmt --all -- --check` and clippy pedantic clean.
2. `cargo test` for the crates you touched.
3. `sai check` and `sai bench --compare` pass.
4. Docs updated, or `Docs: ok` recorded.
5. Commit in English; report worktree path, branch, head SHA and test summary.
