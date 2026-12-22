# Database fixtures

These are real databases created by the release in their name, not by the
current binary, with the migrations it shipped: fifteen in `v0_1_0.sqlite`,
twenty in `v0_2_0.sqlite`, twenty-seven in `v0_2_2.sqlite`, twenty-nine in
`v0_4_0.sqlite`, thirty in `v0_5_0.sqlite` and thirty-one in `v0_6_0.sqlite`.
Each has five global memories with deterministic text. The first three add one
goal and its two tasks; the others, four memories of the project with a link, a trigger and a deadline.

`crates/core/tests/upgrade_keeps_content.rs` upgrades every one of them and
compares each saved value, and checks that a migration that fails halfway
changes nothing.

`crates/core/tests/upgrade_from_v0_1_0.rs` copies it to a temporary directory,
runs the current migrations, checks that every table keeps its row count, and
asserts that known searches still return the same memories. The CLI test with
the same fixture runs `sai memory search` through the real command path.

`crates/core/tests/upgrade_from_v0_2_0.rs` and
`crates/core/tests/upgrade_from_v0_2_2.rs` do the same for `v0_2_0.sqlite` and
`v0_2_2.sqlite`: each migrates its fixture to the current schema, compares row
counts for the selected tables and checks the first result of five searches.

Regenerate `v0_1_0.sqlite` with `scripts/make-v0-1-0-fixture.sh`, and the
others with `scripts/make-db-fixture.sh <version>` (for example `0.2.2`), which
also takes the path of a published `sai` instead of building the tag. The
seed values live in each script and its test, so changing one means changing
both.
