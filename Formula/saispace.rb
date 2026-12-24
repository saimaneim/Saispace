class Saispace < Formula
  desc "Memory that keeps coding agents from making the same mistake twice"
  homepage "https://github.com/saimaneim/saispace"
  version "0.7.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.7.0/saispace-v0.7.0-macos-arm64.tar.gz"
      sha256 "34e8e6f9365850557d5efab3aed6c68f227990e27580e21fde2e2c7a844f08a0"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.7.0/saispace-v0.7.0-macos-x64.tar.gz"
      sha256 "dbf9aee6fe2802a5e3e599a64def28600f400d6203c64cbf90e7630eed9615c0"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.7.0/saispace-v0.7.0-linux-x64.tar.gz"
      sha256 "d7eca5760c883c286a1c05b5009a12f5facd140e0023d0d726081773ebb2fcf8"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
