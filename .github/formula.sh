#!/bin/sh
# Prints the Homebrew formula for a release:  formula.sh VERSION SHA256SUMS [OWNER/REPO]
# The release workflow commits it to the tap, OWNER/homebrew-spots.
set -eu
version=$1
sums=$2
repo=${3:-ReddragonLR/spots}

sum() { grep " spots-$1.tar.gz\$" "$sums" | cut -d' ' -f1; }
arm=$(sum aarch64-apple-darwin)
intel=$(sum x86_64-apple-darwin)
if [ -z "$arm" ] || [ -z "$intel" ]; then
    echo "formula.sh: $sums has no macOS builds" >&2
    exit 1
fi
url=https://github.com/$repo/releases/download/v$version

cat <<RUBY
class Spots < Formula
  desc "Self-hosted task tracker for you and your coding agents"
  homepage "https://reddragonlr.github.io/spots/"
  version "$version"
  license "MIT"

  # On Linux, use install.sh: there \`spots service install\` would record the Cellar path, which upgrades delete.
  depends_on :macos

  on_arm do
    url "$url/spots-aarch64-apple-darwin.tar.gz"
    sha256 "$arm"
  end

  on_intel do
    url "$url/spots-x86_64-apple-darwin.tar.gz"
    sha256 "$intel"
  end

  def install
    bin.install "spots"
  end

  def caveats
    <<~EOS
      Run Spots in the background, now and at every login, then open the board:
        spots service install
        spots open
      After \`brew upgrade spots\`, run \`spots service install\` again to restart it on the new version.
    EOS
  end

  test do
    assert_match "spots #{version}", shell_output("#{bin}/spots --version")
  end
end
RUBY
