#!/usr/bin/env bash
# Write the AUR's few-bin for a release into DIR: its PKGBUILD, from
# packaging/aur/PKGBUILD with @VERSION@, @URL@, @SHA256_X86_64@ and
# @SHA256_AARCH64@ filled in (the checksums of the two static musl archives,
# read from the .sha256 files the release publishes), and its .SRCINFO. Then build the package from the
# release, which checks the archive for this machine against its checksum
# and that package() finds every file it installs, and run namcap over both
# when it is there.
#
# Runs on Arch Linux, as a user other than root (makepkg refuses root).
# .github/workflows/release.yml runs it for each release, then pushes the
# PKGBUILD and .SRCINFO to the AUR.
#
#   scripts/aur-pkgbuild.sh TAG URL DIR
#
#   TAG   the release's tag: v and a version, such as v0.1.0
#   URL   the project's address, such as https://github.com/OWNER/few; its
#         releases are read from URL/releases/download/TAG/
#   DIR   where to write; made if missing
set -euo pipefail

tag="${1:?usage: aur-pkgbuild.sh TAG URL DIR}"
url="${2:?usage: aur-pkgbuild.sh TAG URL DIR}"
dir="${3:?usage: aur-pkgbuild.sh TAG URL DIR}"
root="$(cd "$(dirname "$0")/.." && pwd)"

version="${tag#v}"
# A pkgver may hold no hyphen, and an AUR package follows releases only.
[[ "$tag" == v* && "$version" =~ ^[0-9]+(\.[0-9]+)*$ ]] \
  || { echo "aur-pkgbuild: $tag is no release tag" >&2; exit 1; }

checksum() {
  local file="few-$version-$1-unknown-linux-musl.tar.gz" sum
  sum="$(curl -fsSL "$url/releases/download/$tag/$file.sha256" \
    | cut -d' ' -f1)"
  [[ "$sum" =~ ^[0-9a-f]{64}$ ]] \
    || { echo "aur-pkgbuild: no checksum for $file" >&2; exit 1; }
  printf '%s' "$sum"
}
x86_64="$(checksum x86_64)"
aarch64="$(checksum aarch64)"

mkdir -p "$dir"
sed -e "s|@VERSION@|$version|" -e "s|@URL@|$url|" \
  -e "s|@SHA256_X86_64@|$x86_64|" -e "s|@SHA256_AARCH64@|$aarch64|" \
  "$root/packaging/aur/PKGBUILD" > "$dir/PKGBUILD"
if grep -n '@[A-Z0-9_]*@' "$dir/PKGBUILD"; then
  echo "aur-pkgbuild: a name was left unfilled" >&2
  exit 1
fi

cd "$dir"
makepkg --printsrcinfo > .SRCINFO
makepkg --force --cleanbuild --noconfirm
if command -v namcap >/dev/null; then
  namcap PKGBUILD few-bin-*.pkg.tar.zst
fi
echo "==> wrote $dir/PKGBUILD and $dir/.SRCINFO for few $version"
