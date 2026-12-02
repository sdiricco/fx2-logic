#!/usr/bin/env bash
# Points the Homebrew cask (github.com/sdiricco/homebrew-probescope) at a release.
#   scripts/update-tap.sh 0.2.0 target/dist/Probescope_0.2.0_universal.dmg
set -euo pipefail
VERSION="$1"
SHA=$(shasum -a 256 "$2" | cut -d' ' -f1)
TMP=$(mktemp -d)
git clone -q https://github.com/sdiricco/homebrew-probescope.git "$TMP"
sed -i '' -e "s/^  version \".*\"/  version \"$VERSION\"/" -e "s/^  sha256 \".*\"/  sha256 \"$SHA\"/" "$TMP/Casks/probescope.rb"
if git -C "$TMP" diff --quiet; then
  echo "cask already at $VERSION"
else
  git -C "$TMP" commit -qam "chore: update Probescope to v$VERSION"
  git -C "$TMP" push -q
  echo "cask updated to $VERSION ($SHA)"
fi
rm -rf "$TMP"
