cask "hoardling" do
  version "0.1.1"
  sha256 "9a974ad66221ebbb996ef3ade98ae036e66ddb94b4f854dc6d8469dda544f8e1"

  url "https://github.com/tinywifi/hoardling/releases/download/v#{version}/Hoardling-#{version}-macos.dmg"
  name "Hoardling"
  desc "Clipboard history manager"
  homepage "https://github.com/tinywifi/hoardling"

  # No auto_updates: Hoardling never installs a new version by itself.

  depends_on :macos

  app "Hoardling.app"

  # No launchctl: Homebrew would run it for an upgrade too and delete the start at login.
  uninstall quit: "cc.tinywifi.hoardling"

  zap trash: [
    "~/Library/Application Support/Hoardling",
    "~/Library/Caches/cc.tinywifi.hoardling",
    "~/Library/LaunchAgents/cc.tinywifi.hoardling.plist",
  ]

  caveats <<~EOS
    Hoardling is not signed with a certificate from Apple, so macOS stops it at the
    first start. If you trust it, open it once, close the warning, and click
    "Open Anyway" under System Settings > Privacy & Security.

    To paste into other apps it needs your permission under Privacy & Security >
    Accessibility. macOS forgets that permission with every update of an app without
    a certificate, so you have to give it again then.
  EOS
end
