#!/bin/sh
# Write the Homebrew formula of a release of few: packaging/homebrew/few.rb
# with its version, the repository's address and the checksums of the three
# archives it installs (Apple silicon, and the static musl builds for x86_64
# and aarch64 Linux), read from the .sha256 files published beside them.
# The release workflow pushes it to the tap, github.com/OWNER/homebrew-tap.
#
#   scripts/homebrew-formula.sh TAG URL OUT
#
# TAG is the release's tag (v0.1.1), URL the repository's address
# (https://github.com/OWNER/few), OUT where the formula is written.
set -eu

tag="${1:?usage: homebrew-formula.sh TAG URL OUT}"
url="${2:?usage: homebrew-formula.sh TAG URL OUT}"
out="${3:?usage: homebrew-formula.sh TAG URL OUT}"
root="$(cd "$(dirname "$0")/.." && pwd)"

version="${tag#v}"
printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' \
  || { echo "homebrew-formula: $tag is no release tag" >&2; exit 1; }

# The checksum published for an archive: the first word of its .sha256.
checksum() {
  file="few-$version-$1.tar.gz"
  sum="$(curl -fsSL "$url/releases/download/$tag/$file.sha256" \
    | cut -d' ' -f1)"
  printf '%s\n' "$sum" | grep -Eq '^[0-9a-f]{64}$' \
    || { echo "homebrew-formula: no checksum for $file" >&2; exit 1; }
  printf '%s\n' "$sum"
}
mac="$(checksum aarch64-apple-darwin)"
intel="$(checksum x86_64-unknown-linux-musl)"
arm="$(checksum aarch64-unknown-linux-musl)"

sed -e "s|@VERSION@|$version|g" \
  -e "s|@URL@|$url|g" \
  -e "s|@SHA256_AARCH64_APPLE_DARWIN@|$mac|" \
  -e "s|@SHA256_X86_64_UNKNOWN_LINUX_MUSL@|$intel|" \
  -e "s|@SHA256_AARCH64_UNKNOWN_LINUX_MUSL@|$arm|" \
  "$root/packaging/homebrew/few.rb" > "$out"
if grep -n '@[A-Z0-9_]*@' "$out"; then
  echo "homebrew-formula: a name was left unfilled" >&2
  exit 1
fi
echo "==> wrote $out for few $version"
