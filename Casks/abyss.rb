cask "abyss" do
  version "0.1.1"
  sha256 "55b693091608542a9ee6181b693c85b00153ab54a7e25ee9de30e77605fec451"

  url "https://github.com/tac0turtle/abyss/releases/download/v#{version}/abyss-#{version}-macos-arm64.zip"
  name "abyss"
  desc "Small, auditable Telegram client for macOS"
  homepage "https://github.com/tac0turtle/abyss"

  depends_on arch: :arm64
  depends_on macos: ">= :ventura"

  app "abyss.app"

  zap trash: [
    "~/Library/Containers/dev.abyss",
  ]

  caveats <<~EOS
    abyss is currently ad-hoc signed (not yet notarized with an Apple Developer ID).
    Install with `--no-quarantine`, or if macOS blocks the first launch, run:
      xattr -dr com.apple.quarantine /Applications/abyss.app

    To connect to Telegram, you need your own api_id and api_hash from my.telegram.org:
      https://github.com/tac0turtle/abyss/blob/main/docs/connecting.md
  EOS
end
