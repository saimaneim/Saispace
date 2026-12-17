cask "saispace-app" do
  version "0.5.0"

  on_arm do
    sha256 "6ece594bdc9d7c972d5414741369009063330d60cdeed0ff1ca80748a41afe22"
    url "https://github.com/saimaneim/saispace/releases/download/v0.5.0/saispace-v0.5.0-macos-arm64.tar.gz"
  end
  on_intel do
    sha256 "7d0dae4fd05b843596046c1267b5580b5e02c52506680b198f5c0999736bf709"
    url "https://github.com/saimaneim/saispace/releases/download/v0.5.0/saispace-v0.5.0-macos-x64.tar.gz"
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
