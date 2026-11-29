#!/bin/sh
# Print the Homebrew formula for a release of ramchk, for the coderhs/homebrew-tap tap.
#
#   scripts/homebrew-formula.sh v0.1.0 > Formula/ramchk.rb
#
# It reads the release's three archives with gh, so the release must already have them.
# The release workflow (.github/workflows/release.yml) runs this after publishing a
# release and commits the result to the tap, which is what `brew upgrade` picks up.
set -eu
tag=${1:?usage: scripts/homebrew-formula.sh <tag>}
repo=${GITHUB_REPOSITORY:-coderhs/ramchk}
version=${tag#v}

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
gh release download "$tag" -R "$repo" -p "ramchk-$version-*.tar.gz" -D "$dir" >&2
sha() {
  f="$dir/ramchk-$version-$1.tar.gz"
  [ -f "$f" ] || { echo "release $tag has no $(basename "$f")" >&2; exit 1; }
  shasum -a 256 "$f" | cut -d' ' -f1
}
mac=$(sha macos-universal)
amd64=$(sha linux-amd64)
arm64=$(sha linux-arm64)
base="https://github.com/$repo/releases/download/v$version/ramchk-$version"

cat <<RUBY
class Ramchk < Formula
  desc "See which apps eat your RAM and what to quit to get it back"
  homepage "https://github.com/$repo"
  license "MIT"

  on_macos do
    url "$base-macos-universal.tar.gz"
    sha256 "$mac"
  end

  on_linux do
    on_intel do
      url "$base-linux-amd64.tar.gz"
      sha256 "$amd64"
    end
    on_arm do
      url "$base-linux-arm64.tar.gz"
      sha256 "$arm64"
    end
  end

  def install
    bin.install "ramchk"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/ramchk --version")
  end
end
RUBY
