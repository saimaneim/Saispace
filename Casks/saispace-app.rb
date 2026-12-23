cask "saispace-app" do
  version "0.6.1"

  on_arm do
    sha256 "2d0f4d8d37b97511fbd8e7db33995ae11032a15241c5c6213f20ead8deb349b4"
    url "https://github.com/saimaneim/saispace/releases/download/v0.6.1/saispace-v0.6.1-macos-arm64.tar.gz"
  end
  on_intel do
    sha256 "23bd7b83ef9c8f77b2d35be8d2cabe6a268b3f3365e20be38fcb0cb044e87906"
    url "https://github.com/saimaneim/saispace/releases/download/v0.6.1/saispace-v0.6.1-macos-x64.tar.gz"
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
