class Saispace < Formula
  desc "Local-first memory, plan and project context shared by coding agents"
  homepage "https://github.com/saimaneim/saispace"
  version "0.6.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.6.0/saispace-v0.6.0-macos-arm64.tar.gz"
      sha256 "963395298574a306746d197f50b3ece6e318f9f57b9f328c185f94317f0245de"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.6.0/saispace-v0.6.0-macos-x64.tar.gz"
      sha256 "10c727aea6ca5d291a972c2f1011a60983d2b8fb55a9df81cfcc01a46d61289f"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.6.0/saispace-v0.6.0-linux-x64.tar.gz"
      sha256 "b015001e5205fb831cda054041c409deffdcc25fc39fbeaebeb8eb56d1198449"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
