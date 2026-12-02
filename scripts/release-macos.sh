#!/usr/bin/env bash
# Local release: signed + notarized universal .dmg, GitHub release vX.Y.Z,
# Homebrew cask bump. Same steps as .github/workflows/release.yml, run from
# this Mac (Developer ID certificate in the login keychain).
#
# Apple credentials are NOT in the repo: they are read from
#   ~/.private_keys/rustnotes-notarize.env   (or $APPLE_ENV_FILE)
# which exports APPLE_SIGNING_IDENTITY, APPLE_API_ISSUER, APPLE_API_KEY,
# APPLE_API_KEY_PATH.
set -euo pipefail
cd "$(dirname "$0")/.."

ENV_FILE="${APPLE_ENV_FILE:-$HOME/.private_keys/rustnotes-notarize.env}"
# shellcheck disable=SC1090
[[ -f "$ENV_FILE" ]] && source "$ENV_FILE"
for v in APPLE_SIGNING_IDENTITY APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_PATH; do
  [[ -n "${!v:-}" ]] || { echo "missing $v (see $ENV_FILE)" >&2; exit 1; }
done
export APPLE_SIGNING_IDENTITY APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_PATH

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TAG="v$VERSION"
[[ -z "$(git status --porcelain)" ]] || { echo "working tree not clean" >&2; exit 1; }

scripts/bundle-macos.sh
DMG="target/dist/Probescope_${VERSION}_universal.dmg"

git tag -f "$TAG" && git push -f origin "$TAG"
if gh release view "$TAG" >/dev/null 2>&1; then
  gh release upload "$TAG" "$DMG" --clobber
else
  gh release create "$TAG" "$DMG" --title "Probescope $TAG" --notes-file scripts/release-notes.md
fi

scripts/update-tap.sh "$VERSION" "$DMG"
