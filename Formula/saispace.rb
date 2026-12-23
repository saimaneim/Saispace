class Saispace < Formula
  desc "Local-first memory, plan and project context shared by coding agents"
  homepage "https://github.com/saimaneim/saispace"
  version "0.6.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.6.1/saispace-v0.6.1-macos-arm64.tar.gz"
      sha256 "2d0f4d8d37b97511fbd8e7db33995ae11032a15241c5c6213f20ead8deb349b4"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.6.1/saispace-v0.6.1-macos-x64.tar.gz"
      sha256 "23bd7b83ef9c8f77b2d35be8d2cabe6a268b3f3365e20be38fcb0cb044e87906"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.6.1/saispace-v0.6.1-linux-x64.tar.gz"
      sha256 "6502cca266183e20a39cd69dd8342a99b093fd9955ae4b7263dbce2e5d45800a"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
