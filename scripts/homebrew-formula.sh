#!/usr/bin/env bash
# Prints a Homebrew formula for the release archives in <dist>:
#   scripts/homebrew-formula.sh v0.1.2 dist > Formula/saispace.rb
# `brew tap saimaneim/saispace <repo url>` reads Formula/ at the repo root; install with the
# fully qualified name (brew install saimaneim/saispace/saispace), which trusts the formula.
set -euo pipefail

tag="$1"
dist="$2"
version="${tag#v}"
base="https://github.com/saimaneim/saispace/releases/download/$tag"

asset() {
  local name="saispace-$tag-$1.tar.gz"
  local file="$dist/$name"
  if [ ! -f "$file" ]; then
    echo "missing $file" >&2
    exit 1
  fi
  printf '      url "%s/%s"\n      sha256 "%s"\n' "$base" "$name" "$(sha256sum "$file" | cut -d' ' -f1)"
}

macos_arm=$(asset macos-arm64)
macos_intel=$(asset macos-x64)
linux_intel=$(asset linux-x64)

cat <<RUBY
class Saispace < Formula
  desc "Memory that keeps coding agents from making the same mistake twice"
  homepage "https://github.com/saimaneim/saispace"
  version "$version"
  license "MIT"

  on_macos do
    on_arm do
$macos_arm
    end
    on_intel do
$macos_intel
    end
  end

  on_linux do
    on_intel do
$linux_intel
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
RUBY
