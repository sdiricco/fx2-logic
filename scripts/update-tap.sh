#!/usr/bin/env bash
# Points the Homebrew cask (github.com/sdiricco/homebrew-fx2-logic) at a release.
#   scripts/update-tap.sh 0.1.0 target/dist/FX2-Logic_0.1.0_universal.dmg
set -euo pipefail
VERSION="$1"
SHA=$(shasum -a 256 "$2" | cut -d' ' -f1)
TMP=$(mktemp -d)
git clone -q https://github.com/sdiricco/homebrew-fx2-logic.git "$TMP"
sed -i '' -e "s/^  version \".*\"/  version \"$VERSION\"/" -e "s/^  sha256 \".*\"/  sha256 \"$SHA\"/" "$TMP/Casks/fx2-logic.rb"
if git -C "$TMP" diff --quiet; then
  echo "cask already at $VERSION"
else
  git -C "$TMP" commit -qam "chore: update FX2 Logic to v$VERSION"
  git -C "$TMP" push -q
  echo "cask updated to $VERSION ($SHA)"
fi
rm -rf "$TMP"
