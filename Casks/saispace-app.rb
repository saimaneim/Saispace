cask "saispace-app" do
  version "0.4.0"

  on_arm do
    sha256 "5239c53a2a6b4ce7eaec9e7183cb5a794ba09119a27f572c90f0b04f1bac5bea"
    url "https://github.com/saimaneim/saispace/releases/download/v0.4.0/saispace-v0.4.0-macos-arm64.tar.gz"
  end
  on_intel do
    sha256 "71bfc6ac7562216b33bf8e7e4b6d75ba7ab470f1a32c2a94242febfefaf34771"
    url "https://github.com/saimaneim/saispace/releases/download/v0.4.0/saispace-v0.4.0-macos-x64.tar.gz"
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
