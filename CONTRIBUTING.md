# Contributing

The process below is the same for every change: one branch, one intent, one
squashed commit, and a release that release-please owns.

## Fast loop

- Frontend only: `cd apps/desktop && bun run dev` serves the UI in a plain
  browser with empty data and the window controls hidden, which is enough for
  layout and styling. `bunx tauri dev` runs the real app with the same hot
  reload when you need backend data. A UI change never rebuilds Rust.
- Before pushing: `bun run check`, `bun run lint` and `bun test` in
  `apps/desktop`.
- One crate: `cargo check -p saispace-cli` (or `-p saispace-core`,
  `-p saispace-desktop`). Use `cargo test -p saispace-core` for its tests.
- Never run `cargo build --workspace` to check a single change; build the crate
  you touched. `cargo check` is enough unless you need to run the binary.
- Link faster on Linux when `lld` is installed:
  `RUSTFLAGS="-C link-arg=-fuse-ld=lld" cargo build -p saispace-desktop`.
- Full gate before a push: `.githooks/pre-push`. Enable it once with
  `git config core.hooksPath .githooks`; it runs fmt, clippy, tests and
  `sai check` for the crates that changed.
- Rules and docs: `sai check`, `sai link check` and `sai drift check --changed`
  keep `.agents/` and `docs/` in step with the code.

## Branches and pull requests

1. Branch from `main` with a kebab-case name and a type prefix:
   `feat/context-editor`, `fix/anchor-staleness`, `chore/ci-cache`.
2. Commit in English with Conventional Commits (`feat:`, `fix:`, `chore:`,
   `docs:`, `refactor:`). The subject says what changed, the body says why.
3. Open the PR with what changed, why, and how you verified it. Keep it short;
   group related work in one PR instead of many tiny ones.
4. Wait for CI and Compatibility to pass and for review comments to be resolved.
5. Squash merge and delete the branch. `main` stays linear.

Direct pushes to `main` are only for the release pipeline: release-please
updates versions and tags, and the release workflow commits the Homebrew files.

## Versions and releases

Versioning is SemVer and release-please owns it. Never edit version fields by
hand: `Cargo.toml`, `Cargo.lock`, the desktop manifests and the changelog are
written by the release PR.

While the project is pre-1.0:

| Change | Commit | Version |
| --- | --- | --- |
| Bug fix | `fix:` | patch (`0.2.2` → `0.2.3`) |
| Feature | `feat:` | minor (`0.2.x` → `0.3.0`) |
| Breaking change | `feat!:` or `BREAKING CHANGE:` | minor, with the break called out in the changelog |

At 1.0 the same table applies but a breaking change moves the major version.

The release flow:

1. Merge work into `main`. `Release Please` opens or updates a
   `chore(main): release X` PR with the changelog and version bumps.
2. Merge that PR when its checks are green and the release is wanted. There is
   no fixed day: ship when there is something worth shipping, and hotfixes can
   go out the same day.
3. The merge creates the `vX.Y.Z` tag and a release marked as a pre-release, so
   the previous version stays the latest one. `Release` builds Linux (glibc
   2.31), Windows and macOS archives, publishes them with checksums, makes the
   release the latest one and updates the Homebrew formula and cask on `main`.
   Nothing to do by hand.
4. If the run fails, `Retry runnerless jobs` re-runs it automatically, up to
   three attempts, but only when every failed job was cancelled without a
   runner. If any job ran steps and failed, there is no retry: read that log
   and fix it. If the attempts run out and publishing is still blocked,
   dispatch the release again for the same tag:
   `gh workflow run release.yml -f tag=vX.Y.Z`.

Check the result with `sai --version` against the published archive, or
`brew upgrade saimaneim/saispace/saispace`.
