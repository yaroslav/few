#!/usr/bin/env bash
# Sign a macOS few binary with a Developer ID (hardened runtime, secure
# timestamp) and notarize it, so a downloaded copy passes Gatekeeper. Shared
# by scripts/pack-release.sh, run by hand (scripts/release-local.sh) or in CI
# (.github/workflows/release.yml); the only difference is where the identity
# comes from: your login keychain here, a temporary keychain made from a
# secret in CI.
#
# Does nothing off macOS, or when FEW_CODESIGN_IDENTITY is unset (the binary
# keeps the linker's ad-hoc signature: it runs here, but a downloaded copy is
# stopped by Gatekeeper).
#
# few loads only Apple's own frameworks at run time (ImageIO, CoreGraphics),
# which the hardened runtime allows, so it needs no entitlements.
#
# Environment:
#   FEW_CODESIGN_IDENTITY    "Developer ID Application: NAME (TEAMID)"
#   Notarization, one of (skipped when neither is set):
#     FEW_NOTARY_PROFILE                  a keychain profile made by
#                                         `xcrun notarytool store-credentials`
#     FEW_NOTARY_KEY, _KEY_ID, _ISSUER    an App Store Connect API key: the
#                                         .p8 file, its key id, the issuer
#
#   scripts/sign-macos.sh BINARY
set -euo pipefail

bin="${1:?usage: sign-macos.sh BINARY}"
[ "$(uname -s)" = "Darwin" ] \
  || { echo "sign-macos: not macOS, nothing to sign"; exit 0; }

if [ -z "${FEW_CODESIGN_IDENTITY:-}" ]; then
  echo "sign-macos: FEW_CODESIGN_IDENTITY is unset, so the binary keeps" \
    "its ad-hoc"
  echo "            signature (it runs here; a downloaded copy is stopped" \
    "by Gatekeeper)"
  exit 0
fi

echo "==> codesign: Developer ID, hardened runtime"
codesign --force --options runtime --timestamp \
  --sign "$FEW_CODESIGN_IDENTITY" "$bin"
codesign --verify --strict --verbose=2 "$bin"

if [ -n "${FEW_NOTARY_PROFILE:-}" ]; then
  set -- --keychain-profile "$FEW_NOTARY_PROFILE"
elif [ -n "${FEW_NOTARY_KEY:-}" ] && [ -n "${FEW_NOTARY_KEY_ID:-}" ] \
  && [ -n "${FEW_NOTARY_ISSUER:-}" ]; then
  set -- --key "$FEW_NOTARY_KEY" --key-id "$FEW_NOTARY_KEY_ID" \
    --issuer "$FEW_NOTARY_ISSUER"
else
  echo "sign-macos: signed, not notarized (no notary credentials): a" \
    "downloaded"
  echo "            copy is still stopped by Gatekeeper. Set" \
    "FEW_NOTARY_PROFILE,"
  echo "            or FEW_NOTARY_KEY, FEW_NOTARY_KEY_ID and" \
    "FEW_NOTARY_ISSUER."
  exit 0
fi

# notarytool takes a container, and a bare Mach-O can't be stapled, so the
# binary goes up in a zip and Gatekeeper checks it online by its hash, which
# is fine for a command-line tool.
echo "==> notarize: notarytool submit --wait (Apple scans it; it takes" \
  "minutes)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
ditto -c -k --keepParent "$bin" "$work/few.zip"
# `notarytool submit --wait` exits 0 once the submission ends in any state, a
# rejection ("Invalid") included, so the status is read from what it prints.
# pipefail still catches a failed login or upload, which exit non-zero.
xcrun notarytool submit "$work/few.zip" "$@" --wait 2>&1 \
  | tee "$work/notary.log"
if ! grep -q "status: Accepted" "$work/notary.log"; then
  id="$(sed -n 's/^ *id: //p' "$work/notary.log" | head -1)"
  echo "sign-macos: notarization was not accepted; see above" >&2
  [ -n "$id" ] \
    && echo "            details: xcrun notarytool log $id $*" >&2
  exit 1
fi
echo "==> signed and notarized: $bin"
