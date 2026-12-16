class Saispace < Formula
  desc "Local-first memory, plan and project context shared by coding agents"
  homepage "https://github.com/saimaneim/saispace"
  version "0.3.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/saimaneim/saispace/releases/download/v0.3.0/saispace-v0.3.0-macos-arm64.tar.gz"
      sha256 "ab9e53dcdfc3e8ba21ba63cbe47972c2a57ef46f15deb49225c6b61ab7af7d80"
    end
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.3.0/saispace-v0.3.0-macos-x64.tar.gz"
      sha256 "71fd71bd31ad01df1b0384813346950526addea6cc3495267e868567dc2dc92d"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/saimaneim/saispace/releases/download/v0.3.0/saispace-v0.3.0-linux-x64.tar.gz"
      sha256 "c42e1ee623431a8dcba3ac057054fea9e38ec8457ba07d94f71fde84342119ad"
    end
  end

  def install
    bin.install "sai", "saispace-mcp"
  end

  test do
    system bin/"sai", "--version"
  end
end
