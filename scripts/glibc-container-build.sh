#!/usr/bin/env bash
# Runs inside the old-glibc build image (see scripts/build-linux-glibc.sh) and
# builds the Linux CLI + MCP against the image's glibc. Not meant to run on the
# host: it installs packages with apt and writes to the mount points below.
#
# Mounts (set by the wrapper): /work (repo), /target (build dir), /cargo
# (toolchain and registry cache), /out (finished binaries).
set -euo pipefail

host_uid="${HOST_UID:?HOST_UID is not set}"
host_gid="${HOST_GID:?HOST_GID is not set}"

# The archive is called linux-x64: refuse to build something else by accident
# (for example an arm64 CI runner pulling an arm64 image).
if [ "$(uname -m)" != "x86_64" ]; then
  echo "glibc-container-build: image is $(uname -m), linux-x64 needs x86_64" >&2
  exit 1
fi

# This script runs as root: hand the bind mounts back to the host user even when
# apt, rustup, cargo or the glibc guard fails, or the next host build cannot
# write to its own cache.
restore_ownership() {
  status=$?
  chown -R "$host_uid:$host_gid" /target /out /cargo 2>/dev/null || true
  exit "$status"
}
trap restore_ownership EXIT

export CARGO_HOME=/cargo/cargo
export RUSTUP_HOME=/cargo/rustup
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_TERM_COLOR=always

apt-get update
# No C dev libraries beyond libc: sqlx bundles SQLite, and the rest of the
# dependency tree is pure Rust. pkg-config stays for build scripts that probe
# optional libraries.
DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
  build-essential git pkg-config ca-certificates curl

# The checkout is owned by the host user and this script runs as root: git
# refuses it as "dubious ownership" without this, and `sai --version` would
# lose the commit. Run it from `/` so git finds no repository to discover.
(cd / && git config --global --add safe.directory /work)

# Stable is fine here: the toolchain runs on this image's glibc, so the
# binaries do too. The cache mount keeps it across runs. A restored cache can
# contain cargo without a complete rustup manifest: verify the toolchain, not
# only the binary, or every release fails with "missing manifest".
if [ ! -x "$CARGO_HOME/bin/cargo" ] ||
  ! "$CARGO_HOME/bin/cargo" --version >/dev/null 2>&1; then
  rm -rf "$CARGO_HOME" "$RUSTUP_HOME"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y --profile minimal --default-toolchain stable --no-modify-path
fi

cd /work
cargo build --release --locked -p saispace-cli -p saispace-mcp

bash scripts/check-glibc.sh /target/release/sai /target/release/saispace-mcp

install -d /out
install -m 755 /target/release/sai /target/release/saispace-mcp /out/
