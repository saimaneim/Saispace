class Saispace < Formula
  desc "Memory that keeps coding agents from making the same mistake twice"
  homepage "https://github.com/saimaneim/saispace"
  version "0.8.1"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.8.1/saispace-v0.8.1-macos-arm64.tar.gz"
      sha256 "462cf4f5941b01334a05f376a8c723361b58994a19a249d2f88dd2569e1c7582"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.8.1/saispace-v0.8.1-macos-x64.tar.gz"
      sha256 "7f653e4c4fc59a1c1f5b7f1f818192bee84ff90cbf49b12e0086d95fc3475967"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.8.1/saispace-v0.8.1-linux-x64.tar.gz"
      sha256 "833265bb2c92c9be8706102eca58fe9333786b4c02a88aedd0b85dc67a32a89e"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
