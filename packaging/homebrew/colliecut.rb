cask "colliecut" do
  version "0.4.0"
  sha256 "e252e904bd304d027887e7422098940f6c657622ebcaaafe1531ce2b5e67a760"

  url "https://github.com/johnathonstarkwill-jpg/colliecut/releases/download/v#{version}/CollieCut-macos-arm64.dmg"
  name "CollieCut"
  desc "AI-Agent-Native Programmable Video Editing Engine (Remotion for real footage & NLE)"
  homepage "https://github.com/johnathonstarkwill-jpg/colliecut"

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "CollieCut.app"
  binary "#{appdir}/CollieCut.app/Contents/MacOS/colliecut"

  caveats <<~EOS
    Connect CollieCut to your AI coding agents in 3 commands:
      colliecut --doctor
      colliecut --install-skills
      colliecut --install-mcp all

    Optional local SOTA open-source TTS (Qwen3-TTS 1.7B MLX):
      colliecut --setup-tts qwen3
  EOS
end
