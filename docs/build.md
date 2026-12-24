# Install, build and release

## Install

```sh
# Linux and macOS: the CLI and the MCP server
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh

# Homebrew
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace
```

On Windows (x64), download the archive from the
[latest release](https://github.com/saimaneim/saispace/releases/latest).
What each system needs is in [Platform support](#platform-support).

Up to 0.6.1 a release also had a desktop app. Later ones do not: `sai upgrade`
leaves an installed app where it is, and `sai tui` shows the same memories in
the terminal.

## Requirements

- Rust stable (edition 2024)
- [Bun](https://bun.sh) 1.4.5+ for `integrations/opencode`
- Docker for the old-glibc Linux build (`scripts/build-linux-glibc.sh`)

## Platform support

| Artifact | Runtime requirement |
|---|---|
| `sai`, `saispace-mcp` for linux-x64 | glibc 2.31+ (Debian 11, Ubuntu 20.04 and newer) |
| `sai`, `saispace-mcp` for macos-arm64 / macos-x64 | macOS |
| `sai`, `saispace-mcp` for windows-x64 | Windows 10+ x64 |

The Linux CLI and MCP are built on `ubuntu:20.04` (glibc 2.31) on purpose, so
older distributions keep working.

## Workspace

```text
crates/core     Database, migrations, models, FTS5 search
crates/cli      `sai` binary
crates/mcp      `saispace-mcp` binary (rmcp, stdio transport)
crates/rules    Rule engine for `.agents/checks` (`sai check`)
crates/tui      Terminal viewer (`sai tui`)
integrations/   Agent integrations (OpenCode and Hermes plugins, Codex/Cursor docs)
```

## Build from source

```sh
cargo build --release -p saispace-cli -p saispace-mcp

cargo install --path crates/cli   # installs `sai`
cargo install --path crates/mcp   # installs `saispace-mcp`
```

## Old-glibc Linux binaries

```sh
scripts/build-linux-glibc.sh            # target/linux-glibc/{sai,saispace-mcp}
SAISPACE_LINUX_IMAGE=ubuntu:20.04 scripts/build-linux-glibc.sh /tmp/out
```

The wrapper mounts the checkout read-only and builds inside the image; the
toolchain and cargo caches live under `target/linux-glibc-cargo/` and are
handed back to the host user afterwards, so no root-owned files appear. It then
runs `sai --version` in a fresh container from the same image, which proves the
loader resolves everything on glibc 2.31.

`scripts/check-glibc.sh <binary>...` is the deterministic guard: it reads the
`GLIBC_*` symbol versions with `readelf` and fails when any of them is newer
than `GLIBC_MAX` (2.31 by default). CI and the release job both run it, so a
dependency that raises the requirement fails the PR instead of the next
release.

## Tests

```sh
cargo test
```

## Releases

Releases are cut by [release-please](https://github.com/googleapis/release-please):
merges to `main` feed an open release PR whose version and changelog come from
the Conventional Commits. Merging that PR tags `vX.Y.Z` and publishes:

- `sai` and `saispace-mcp` for linux-x64 (glibc 2.31), macos-arm64, macos-x64
  and windows-x64
- `SHA256SUMS`, `install.sh` and `saispace.rb`

macOS builds both arches in a single job. GitHub's hosted macOS pool is
capacity constrained and cancels a queued job after fifteen minutes when it
never gets a machine; v0.2.2 lost its Intel archive several times that way. One
job leaves each release with a single macOS allocation, cross-compiling
`x86_64` on the arm runner after `aarch64` (the Intel smoke test runs under
Rosetta). The `Retry runnerless jobs` workflow re-runs a cancelled job
automatically, up to three attempts, when it ended without a runner and
without steps; a job that ran steps is a real failure and stays failed.

The new release is not marked as the latest one until `publish` uploads its
archives, so `install.sh` and `sai upgrade` keep serving the previous version
while it builds.

The `formula` job keeps `Formula/saispace.rb` on `main` in step with the newest
release. `scripts/homebrew-formula.sh` generates it from the archives in `dist/`.

`sai upgrade` (alias `update`) installs the latest release next to the running
`sai` by running the release's `install.sh`. When `sai` is already current but
`saispace-mcp` is missing, it reinstalls the same release to bring it back. A build
newer than the latest release is left alone: an older binary could not open its
database. `sai upgrade --check` only reports the version and anything missing;
`sai --version` prints the version and commit.

An upgrade changes the programs, not the hooks that an earlier version wrote in
the settings of each agent. `sai doctor` names the agents that miss something new
and the `sai setup <agent>` that updates them.
