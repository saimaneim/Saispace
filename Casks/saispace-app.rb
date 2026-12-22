cask "saispace-app" do
  version "0.6.0"

  on_arm do
    sha256 "963395298574a306746d197f50b3ece6e318f9f57b9f328c185f94317f0245de"
    url "https://github.com/saimaneim/saispace/releases/download/v0.6.0/saispace-v0.6.0-macos-arm64.tar.gz"
  end
  on_intel do
    sha256 "10c727aea6ca5d291a972c2f1011a60983d2b8fb55a9df81cfcc01a46d61289f"
    url "https://github.com/saimaneim/saispace/releases/download/v0.6.0/saispace-v0.6.0-macos-x64.tar.gz"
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
