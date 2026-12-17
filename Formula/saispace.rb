class Saispace < Formula
  desc "Local-first memory, plan and project context shared by coding agents"
  homepage "https://github.com/saimaneim/saispace"
  version "0.5.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.5.0/saispace-v0.5.0-macos-arm64.tar.gz"
      sha256 "6ece594bdc9d7c972d5414741369009063330d60cdeed0ff1ca80748a41afe22"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.5.0/saispace-v0.5.0-macos-x64.tar.gz"
      sha256 "7d0dae4fd05b843596046c1267b5580b5e02c52506680b198f5c0999736bf709"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.5.0/saispace-v0.5.0-linux-x64.tar.gz"
      sha256 "e8b5bfb1894fdc3031c93030f2862ff4cb36df8d53f339beb43c77fc37652e77"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
