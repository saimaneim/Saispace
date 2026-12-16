# Database fixtures

`v0_1_0.sqlite`, `v0_2_0.sqlite` and `v0_2_2.sqlite` are real databases created
by their tags, not by the current binary. They contain the fifteen, twenty and
twenty-seven migrations those releases shipped. Each has five global memories
with deterministic text, one goal and its two tasks.

`crates/core/tests/upgrade_from_v0_1_0.rs` copies it to a temporary directory,
runs the current migrations, checks that every table keeps its row count, and
asserts that known searches still return the same memories. The CLI test with
the same fixture runs `sai memory search` through the real command path.

`crates/core/tests/upgrade_from_v0_2_0.rs` and
`crates/core/tests/upgrade_from_v0_2_2.rs` do the same for `v0_2_0.sqlite` and
`v0_2_2.sqlite`: each migrates its fixture to the current schema, compares row
counts for the selected tables and checks the first result of five searches.

Regenerate `v0_1_0.sqlite` with `scripts/make-v0-1-0-fixture.sh`, and the
others with `scripts/make-db-fixture.sh <version>` (for example `0.2.2`). The
seed values live in each script and its test, so changing one means changing
both.
