class Saispace < Formula
  desc "Memory that keeps coding agents from making the same mistake twice"
  homepage "https://github.com/saimaneim/saispace"
  version "0.8.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.8.0/saispace-v0.8.0-macos-arm64.tar.gz"
      sha256 "47c53c40e6813b598c95ec9244209f3d4d5eb1b2cc6d6653ed8d079a2598db80"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.8.0/saispace-v0.8.0-macos-x64.tar.gz"
      sha256 "7bf9882491053c3589ca4405c83bb0e7b37347560c9103ba5e492e5ba6f9e65d"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.8.0/saispace-v0.8.0-linux-x64.tar.gz"
      sha256 "78ebd2a3f2f51d1e207f45597c93180aa0762169e499cbfc31dfce2e173f0d82"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
