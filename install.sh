#!/bin/sh
# Installs `sai` and `saispace-mcp` from the latest GitHub release. `sai upgrade`
# runs it again. Checks the archive against SHA256SUMS before installing.
#   curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh
# Options: SAISPACE_VERSION=v0.1.0  SAISPACE_BIN_DIR=$HOME/.local/bin
set -eu

repo="saimaneim/saispace"
bin_dir="${SAISPACE_BIN_DIR:-$HOME/.local/bin}"
version="${SAISPACE_VERSION:-}"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=linux-x64 ;;
  Darwin-arm64) target=macos-arm64 ;;
  Darwin-x86_64) target=macos-x64 ;;
  *) echo "Unsupported system: $(uname -s) $(uname -m). Build with cargo install --path crates/cli" >&2; exit 1 ;;
esac

if [ -z "$version" ]; then
  version=$(curl -fsSL --connect-timeout 10 --max-time 30 "https://api.github.com/repos/$repo/releases/latest" | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)
fi
[ -n "$version" ] || { echo "Cannot find the latest version" >&2; exit 1; }
# Release tags are vX.Y.Z; accept the bare number too.
case "$version" in [0-9]*) version="v$version" ;; esac

archive="saispace-$version-$target.tar.gz"
base="https://github.com/$repo/releases/download/$version"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"; rm -f "$bin_dir"/.*.new.$$' EXIT

curl -fsSL --connect-timeout 10 --max-time 300 --speed-time 30 --speed-limit 1024 -o "$tmp/$archive" "$base/$archive"
curl -fsSL --connect-timeout 10 --max-time 30 -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"
expected=$(grep " $archive\$" "$tmp/SHA256SUMS" | cut -d' ' -f1)
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$tmp/$archive" | cut -d' ' -f1)
else
  actual=$(shasum -a 256 "$tmp/$archive" | cut -d' ' -f1)
fi
[ -n "$expected" ] && [ "$expected" = "$actual" ] || { echo "Checksum mismatch" >&2; exit 1; }

mkdir -p "$bin_dir"
tar -xzf "$tmp/$archive" -C "$tmp"
# Every binary is staged first under a name unique to this run, then each is
# renamed over the old one: a running copy (the MCP server or
# `sai upgrade` itself) keeps working, two runs never share a staging file and
# a failed copy leaves the old set in place.
for bin in sai saispace-mcp; do
  install -m 755 "$tmp/$bin" "$bin_dir/.$bin.new.$$"
done
# An older glibc or musl cannot load them: find out before replacing anything.
"$bin_dir/.sai.new.$$" --version >/dev/null || {
  echo "The $target build does not run on this system. Build with cargo install --path crates/cli" >&2
  exit 1
}
for bin in sai saispace-mcp; do
  mv -f "$bin_dir/.$bin.new.$$" "$bin_dir/$bin"
done
if [ "${SAISPACE_QUIET:-0}" != "1" ]; then
  echo "Installed $version in $bin_dir. Next: sai setup connects the agents on this machine, sai demo shows what it does. To upgrade: sai upgrade"
  case ":$PATH:" in *":$bin_dir:"*) ;; *) echo "Add $bin_dir to your PATH" ;; esac
fi
