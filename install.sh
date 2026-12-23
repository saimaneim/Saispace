#!/bin/sh
# Installs `sai`, `saispace-mcp` and the desktop app from the latest GitHub
# release. On macOS the app is the `saispace.app` bundle; on Linux it is the
# `saispace` binary. `sai upgrade` runs it again. Checks the archive against
# SHA256SUMS before installing.
#   curl -fsSL https://github.com/saimaneim/saispace/releases/latest/download/install.sh | sh
# Options: SAISPACE_VERSION=v0.1.0  SAISPACE_BIN_DIR=$HOME/.local/bin
#          SAISPACE_APP_DIR=$HOME/Applications  (macOS app bundle)
set -eu

repo="saimaneim/saispace"
bin_dir="${SAISPACE_BIN_DIR:-$HOME/.local/bin}"
app_dir="${SAISPACE_APP_DIR:-$HOME/Applications}"
version="${SAISPACE_VERSION:-}"
desktop_bin="${SAISPACE_DESKTOP_BIN:-}"
if [ -z "$desktop_bin" ]; then
  if [ ! -e "$bin_dir/saispace" ] && [ -e "$bin_dir/saispace-desktop" ]; then
    desktop_bin="saispace-desktop"
  else
    desktop_bin="saispace"
  fi
fi
case "$desktop_bin" in
  saispace|saispace-desktop) ;;
  *) echo "Unsupported desktop binary name: $desktop_bin" >&2; exit 1 ;;
esac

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

archive="saispace-$version-$target.tar.gz"
base="https://github.com/$repo/releases/download/$version"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp" "$app_dir/.saispace.app.new.$$"; rm -f "$bin_dir"/.*.new.$$' EXIT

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
# renamed over the old one: a running copy (the app, the MCP server or
# `sai upgrade` itself) keeps working, two runs never share a staging file and
# a failed copy leaves the old set in place.
staged=""
for bin in sai saispace-mcp saispace; do
  [ -f "$tmp/$bin" ] || continue
  dest="$bin"
  [ "$bin" = "saispace" ] && dest="$desktop_bin"
  install -m 755 "$tmp/$bin" "$bin_dir/.$dest.new.$$"
  staged="$staged $dest"
done
for bin in $staged; do
  mv -f "$bin_dir/.$bin.new.$$" "$bin_dir/$bin"
done
# The macOS archive ships the app as a bundle: stage the new copy next to the
# old one and swap it in only once it is complete, so a failed download or
# unpack never leaves a half-written app.
if [ -d "$tmp/saispace.app" ]; then
  mkdir -p "$app_dir"
  staging="$app_dir/.saispace.app.new.$$"
  backup="$app_dir/.saispace.app.old.$$"
  rm -rf "$staging" "$backup"
  mkdir -p "$staging"
  tar -xzf "$tmp/$archive" -C "$staging" saispace.app
  # Move the old bundle aside first: if the swap fails, put it back instead of
  # leaving the machine without an app.
  if [ -d "$app_dir/saispace.app" ]; then
    mv "$app_dir/saispace.app" "$backup"
  fi
  if mv "$staging/saispace.app" "$app_dir/saispace.app"; then
    rm -rf "$backup"
  else
    if [ -d "$backup" ]; then
      mv "$backup" "$app_dir/saispace.app"
      echo "Could not install saispace.app in $app_dir; the previous app was restored." >&2
    else
      echo "Could not install saispace.app in $app_dir." >&2
    fi
    exit 1
  fi
  rmdir "$staging" 2>/dev/null || true
fi
if [ "${SAISPACE_QUIET:-0}" != "1" ]; then
  echo "Installed $version in $bin_dir. Next: sai setup connects the agents on this machine, sai demo shows what it does. To upgrade: sai upgrade"
  case ":$PATH:" in *":$bin_dir:"*) ;; *) echo "Add $bin_dir to your PATH" ;; esac
  if [ -d "$app_dir/saispace.app" ]; then
    echo "App: $app_dir/saispace.app (ad-hoc signed: right-click > Open the first time, or see docs/build.md#macos-app)"
  fi
fi
