#!/usr/bin/env bash
# Make a signed and notarized macOS release on this Mac: find your Developer
# ID identity in the keychain, then run scripts/pack-release.sh with it. CI
# sets the same variables from repository secrets, so there is one way of
# signing.
#
#   scripts/release-local.sh
#
# Set before running to change what it does:
#   FEW_CODESIGN_IDENTITY    sign with this identity instead of the one found
#   FEW_NOTARY_PROFILE       the notarytool keychain profile (default
#                            rubin-notary, the team's profile made once with
#                            `xcrun notarytool store-credentials`);
#                            set it empty to sign without notarizing:
#                              FEW_NOTARY_PROFILE= scripts/release-local.sh
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

if [ "$(uname -s)" != "Darwin" ]; then
  echo "release-local: signing is for macOS; elsewhere run" \
    "scripts/pack-release.sh" >&2
  exit 1
fi

# `-v` lists valid identities only, so an expired certificate is passed over.
if [ -z "${FEW_CODESIGN_IDENTITY:-}" ]; then
  ids="$(security find-identity -v -p codesigning \
    | sed -n 's/.*"\(Developer ID Application:[^"]*\)".*/\1/p')"
  count="$(printf '%s\n' "$ids" | grep -c . || true)"
  if [ "$count" -eq 0 ]; then
    echo "release-local: no Developer ID Application identity in your" \
      "keychain." >&2
    echo "               Import the certificate with its private key, or" \
      "run" >&2
    echo "               scripts/pack-release.sh for an unsigned build." >&2
    exit 1
  fi
  if [ "$count" -gt 1 ]; then
    echo "release-local: $count Developer ID identities; using the first." >&2
    echo "               Set FEW_CODESIGN_IDENTITY to choose another." >&2
  fi
  FEW_CODESIGN_IDENTITY="$(printf '%s\n' "$ids" | head -1)"
fi
export FEW_CODESIGN_IDENTITY

# `=` without a colon keeps an empty value: empty means sign only.
: "${FEW_NOTARY_PROFILE=rubin-notary}"
export FEW_NOTARY_PROFILE
export FEW_PACK_README=1

echo "==> local release"
echo "    identity: $FEW_CODESIGN_IDENTITY"
echo "    notary:   ${FEW_NOTARY_PROFILE:-none: signed only}"

exec scripts/pack-release.sh
