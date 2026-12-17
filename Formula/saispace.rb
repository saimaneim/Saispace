class Saispace < Formula
  desc "Local-first memory, plan and project context shared by coding agents"
  homepage "https://github.com/saimaneim/saispace"
  version "0.4.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.4.0/saispace-v0.4.0-macos-arm64.tar.gz"
      sha256 "5239c53a2a6b4ce7eaec9e7183cb5a794ba09119a27f572c90f0b04f1bac5bea"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.4.0/saispace-v0.4.0-macos-x64.tar.gz"
      sha256 "71bfc6ac7562216b33bf8e7e4b6d75ba7ab470f1a32c2a94242febfefaf34771"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.4.0/saispace-v0.4.0-linux-x64.tar.gz"
      sha256 "a015e984a90bcc5c0d650f15646eb05a34021a6569081de9eeb1c50a162b80c9"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
