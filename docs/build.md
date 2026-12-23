# Install, build and release

## Install

```sh
# Linux and macOS: the CLI and the MCP server, plus the app on macOS
curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh

# Homebrew: the formula brings the CLI and MCP, the cask the macOS app
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace
brew install --cask saimaneim/saispace/saispace-app
```

On Windows (x64), download the archive from the
[latest release](https://github.com/saimaneim/saispace/releases/latest). It also
has the desktop app for Linux. What each system needs is in
[Platform support](#platform-support).

## Requirements

- Rust stable (edition 2024)
- [Bun](https://bun.sh) 1.4.5+ for `apps/desktop` and `integrations/opencode`
- Tauri 2 system dependencies to build the desktop app
- Docker for the old-glibc Linux build (`scripts/build-linux-glibc.sh`)

## Platform support

| Artifact | Runtime requirement |
|---|---|
| `sai`, `saispace-mcp` for linux-x64 | glibc 2.31+ (Debian 11, Ubuntu 20.04 and newer) |
| `saispace` desktop app for linux-x64 | glibc 2.35+ and `libwebkit2gtk-4.1` (Ubuntu 22.04+, Debian 12+) |
| `saispace.app` for macos-arm64 / macos-x64 | Ad-hoc signed; see [macOS app](#macos-app) |
| `sai`, `saispace-mcp` for windows-x64 | Windows 10+ x64 |

The Linux CLI and MCP are built on `ubuntu:20.04` (glibc 2.31) on purpose, so
older distributions keep working. The desktop app cannot: Tauri 2 needs
webkit2gtk-4.1 and a newer glibc, so it is built on `ubuntu-22.04` (glibc 2.35)
and Debian 11 / Ubuntu 20.04 users get the CLI only.

## Workspace

```text
crates/core     Database, migrations, models, FTS5 search
crates/cli      `sai` binary
crates/mcp      `saispace-mcp` binary (rmcp, stdio transport)
crates/rules    Rule engine for `.agents/checks` (`sai check`)
crates/tui      Terminal viewer (`sai tui`)
apps/desktop    Tauri 2 desktop app (React + Vite frontend, Rust backend)
integrations/   Agent integrations (OpenCode and Hermes plugins, Codex/Cursor docs)
```

## Build from source

```sh
cargo build --release -p saispace-cli -p saispace-mcp

cargo install --path crates/cli   # installs `sai`
cargo install --path crates/mcp   # installs `saispace-mcp`
```

Desktop app:

```sh
cd apps/desktop
bun install
bunx tauri dev      # or: bunx tauri build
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
cargo test --workspace

cd apps/desktop
bun run check   # typecheck (bun check --no-script)
bun run lint    # bun lint + bun fmt --check
bun test        # frontend end-to-end tests
```

## Releases

Releases are cut by [release-please](https://github.com/googleapis/release-please):
merges to `main` feed an open release PR whose version and changelog come from
the Conventional Commits. Merging that PR tags `vX.Y.Z` and publishes:

- linux-x64: `sai`, `saispace-mcp` (glibc 2.31) and the `saispace` desktop binary
- macos-arm64, macos-x64: `sai`, `saispace-mcp` and the ad-hoc signed `saispace.app`
- windows-x64: `sai`, `saispace-mcp` and `saispace.exe`
- `SHA256SUMS`, `install.sh`, `saispace.rb` and `saispace-app.rb`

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

The `formula` job keeps `Formula/saispace.rb` (CLI and MCP) and
`Casks/saispace-app.rb` (app) on `main` in step with the newest release:

```sh
brew tap saimaneim/saispace https://github.com/saimaneim/saispace
brew install saimaneim/saispace/saispace
brew install --cask saimaneim/saispace/saispace-app
```

`scripts/homebrew-formula.sh` and `scripts/homebrew-cask.sh` generate those
files from the archives in `dist/`; the cask token is `saispace-app` so it does
not collide with the `saispace` formula.

`sai upgrade` (alias `update`) installs the latest release next to the running
`sai` by running the release's `install.sh`; `install.sh` also replaces the
macOS app bundle. When `sai` is already current but `saispace-mcp` or, on
macOS, `saispace.app` is missing, it reinstalls the same release to bring them
back. A build newer than the latest release is left alone: an older binary could
not open its database. `sai upgrade --check` only reports the version and anything missing;
`sai --version` prints the version and commit.

## macOS app

`install.sh` puts the bundle in `${SAISPACE_APP_DIR:-$HOME/Applications}` (the
cask installs it in `/Applications`). It is signed ad-hoc
(`codesign --force --deep --sign -`) and verified with
`codesign --verify --deep --strict` during the release build, but it is not
notarized: notarization requires the paid Apple Developer Program, so it is out
of scope for this project.

Because of that, a downloaded app may be blocked by Gatekeeper on first launch.
Once per install, either:

- right-click `saispace.app`, choose **Open**, then confirm; or
- `xattr -dr com.apple.quarantine ~/Applications/saispace.app` (or the cask's
  `/Applications/saispace.app`), then open it normally.

The signature stays valid through the archive and through `sai upgrade`; only
the quarantine flag needs clearing.
