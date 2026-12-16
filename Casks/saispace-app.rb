cask "saispace-app" do
  version "0.3.0"

  on_arm do
    sha256 "ab9e53dcdfc3e8ba21ba63cbe47972c2a57ef46f15deb49225c6b61ab7af7d80"
    url "https://github.com/saimaneim/saispace/releases/download/v0.3.0/saispace-v0.3.0-macos-arm64.tar.gz"
  end
  on_intel do
    sha256 "71fd71bd31ad01df1b0384813346950526addea6cc3495267e868567dc2dc92d"
    url "https://github.com/saimaneim/saispace/releases/download/v0.3.0/saispace-v0.3.0-macos-x64.tar.gz"
  end

  name "saispace"
  desc "Local-first memory, plan and project context shared by coding agents"
  homepage "https://github.com/saimaneim/saispace"

  app "saispace.app"

  caveats <<~EOS
    saispace.app is signed ad-hoc, not notarized. On first launch macOS may
    refuse it: right-click the app and choose Open, or run
    xattr -dr com.apple.quarantine "#{appdir}/saispace.app"
    Notarization requires the paid Apple Developer Program.
  EOS
end
