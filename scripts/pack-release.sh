#!/usr/bin/env bash
# Build release few for one target and pack it into dist/:
#   few-VERSION-TARGET.tar.gz (few-VERSION-TARGET.zip on Windows), the
#   executable at its top level, its executable bit kept, and beside it
#   the man page, few.1 (not on Windows);
#   with FEW_PACKAGES set and a musl target, its packages beside it: .deb,
#   .rpm and .apk, made by nfpm from packaging/nfpm.yaml. The binary is
#   static, so the packages need no C library and install on any
#   distribution; a glibc target makes none.
#
#   scripts/pack-release.sh [TARGET]
#
# TARGET (default: this machine's own):
#   universal-apple-darwin      on a Mac: Apple silicon and Intel in one
#                               binary, signed and notarized by
#                               scripts/sign-macos.sh when its variables are
#                               set
#   x86_64-unknown-linux-gnu    glibc Linux, built on the oldest glibc the
#   aarch64-unknown-linux-gnu   binaries are meant to run on
#   x86_64-unknown-linux-musl   static musl Linux (Alpine and any other); a
#   aarch64-unknown-linux-musl  musl C compiler for the target (musl-gcc) or
#                               cargo-zigbuild builds it
#   x86_64-pc-windows-msvc      on Windows
#
# Environment:
#   FEW_CODESIGN_IDENTITY, FEW_NOTARY_*      see scripts/sign-macos.sh
#   FEW_PACK_README     set: README.md and LICENSE go into the archive too
#   FEW_PACKAGES        set: make the target's Linux packages (needs nfpm)
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
root="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

host="$(uname -sm)"
if [ $# -ge 1 ]; then
  target="$1"
else
  case "$host" in
    Darwin\ *) target="universal-apple-darwin" ;;
    "Linux x86_64") target="x86_64-unknown-linux-gnu" ;;
    "Linux aarch64") target="aarch64-unknown-linux-gnu" ;;
    MINGW*\ x86_64 | MSYS*\ x86_64 | CYGWIN*\ x86_64)
      target="x86_64-pc-windows-msvc" ;;
    *) echo "pack-release: no release build for $host" >&2; exit 1 ;;
  esac
fi

build() {
  local triple="$1"
  rustup target add "$triple" >/dev/null
  case "$triple" in
    *-linux-musl)
      # The C code (Oniguruma, mimalloc) needs a C compiler for musl.
      if command -v musl-gcc >/dev/null \
        && [ "$triple" = "$(uname -m)-unknown-linux-musl" ]; then
        local cc_var="CC_${triple//-/_}"
        echo "==> cargo build --release --target $triple (musl-gcc)"
        env "$cc_var=musl-gcc" \
          cargo build --release --locked -p few --target "$triple"
      elif command -v cargo-zigbuild >/dev/null; then
        echo "==> cargo zigbuild --release --target $triple"
        cargo zigbuild --release --locked -p few --target "$triple"
      else
        echo "pack-release: $triple needs musl-gcc (musl-tools) or" \
          "cargo-zigbuild" >&2
        exit 1
      fi
      ;;
    *)
      echo "==> cargo build --release --target $triple"
      cargo build --release --locked -p few --target "$triple"
      ;;
  esac
}

exe="few"
case "$target" in
  universal-apple-darwin)
    build aarch64-apple-darwin
    build x86_64-apple-darwin
    echo "==> lipo: one binary for both"
    lipo -create -output "$work/few" \
      target/aarch64-apple-darwin/release/few \
      target/x86_64-apple-darwin/release/few
    archs=" $(lipo -archs "$work/few") "
    for arch in arm64 x86_64; do
      case "$archs" in *" $arch "*) ;;
        *)
          echo "pack-release: the universal binary has no $arch:$archs" >&2
          exit 1
          ;;
      esac
    done
    ;;
  *-linux-gnu | *-linux-musl)
    build "$target"
    cp "target/$target/release/few" "$work/few"
    ;;
  x86_64-pc-windows-msvc)
    exe="few.exe"
    build "$target"
    cp "target/$target/release/few.exe" "$work/few.exe"
    ;;
  *)
    echo "pack-release: unknown target $target" >&2
    exit 1
    ;;
esac

# Signing is the last change to the binary: everything after it, the smoke
# test included, runs the signed copy, so a signature that breaks few fails
# here.
if [ "$target" = "universal-apple-darwin" ]; then
  "$root/scripts/sign-macos.sh" "$work/few"
fi

# A smoke test of what is shipped, with a config directory of its own, so no
# few.toml on this machine changes what it does. Cat mode (no terminal)
# copies its input; few doesn't run on Windows yet, so there only --version
# is asked.
smoke() {
  local run=("$@") cfg out
  cfg="$(mktemp -d)"
  out="$(XDG_CONFIG_HOME="$cfg" "${run[@]}" --version)"
  case "$out" in
    "few "*) ;;
    *) echo "smoke: --version said: $out" >&2; return 1 ;;
  esac
  if [ "$exe" = "few" ]; then
    XDG_CONFIG_HOME="$cfg" "${run[@]}" --help | grep -q "^Formats:" \
      || { echo "smoke: --help has no Formats block" >&2; return 1; }
    out="$(printf 'plain text\n' | XDG_CONFIG_HOME="$cfg" "${run[@]}")"
    [ "$out" = "plain text" ] \
      || { echo "smoke: cat mode wrote: $out" >&2; return 1; }
  fi
  rm -rf "$cfg"
}
runs_here() {
  case "$target" in
    universal-apple-darwin) [ "${host%% *}" = Darwin ] ;;
    x86_64-pc-windows-msvc)
      case "$host" in MINGW* | MSYS* | CYGWIN*) true ;; *) false ;; esac ;;
    *-linux-*)
      [ "${host%% *}" = Linux ] && [ "${target%%-*}" = "$(uname -m)" ] ;;
  esac
}
if runs_here; then
  echo "==> smoke test"
  smoke "$work/$exe"
  if [ "$target" = "universal-apple-darwin" ]; then
    # The Intel half runs under Rosetta where it is installed.
    if arch -x86_64 /bin/sh -c true 2>/dev/null; then
      smoke arch -x86_64 "$work/few"
    else
      echo "    (no Rosetta here: the Intel half was built and joined," \
        "not run)"
    fi
  fi
else
  echo "==> no smoke test: $target doesn't run on $host"
fi

version="$(cargo metadata --no-deps --format-version 1 \
  | sed -n 's/.*"name":"few","version":"\([^"]*\)".*/\1/p')"
[ -n "$version" ] \
  || { echo "pack-release: no version for few" >&2; exit 1; }
mkdir -p dist
files=("$exe")
if [ "$exe" = "few" ]; then
  cp doc/few.1 "$work/few.1"
  files+=(few.1)
fi
if [ -n "${FEW_PACK_README:-}" ]; then
  cp README.md LICENSE "$work/"
  files+=(README.md LICENSE)
fi
name="few-$version-$target"
if [ "$exe" = "few.exe" ]; then
  archive="dist/$name.zip"
  rm -f "$archive"
  (cd "$work" && 7z a -tzip -bso0 "$root/$archive" "${files[@]}")
else
  archive="dist/$name.tar.gz"
  tar -czf "$archive" -C "$work" "${files[@]}"
fi
echo "==> wrote $archive ($(du -h "$archive" | cut -f1))"

if [ -n "${FEW_PACKAGES:-}" ]; then
  case "$target" in
    x86_64-*-linux-*) arch="amd64" ;;
    aarch64-*-linux-*) arch="arm64" ;;
    *) echo "==> no packages for $target"; exit 0 ;;
  esac
  case "$target" in
    *-linux-musl) formats=(deb rpm apk) ;;
    *) echo "==> no packages for $target: they come from the musl build"
       exit 0 ;;
  esac
  # nfpm takes the binary and the man page from a fixed place: it reads no
  # variables in paths. The page is packed with no name or time in it, so
  # the same page packs to the same bytes.
  mkdir -p target/package
  cp "$work/few" target/package/few
  gzip -9n -c doc/few.1 > target/package/few.1.gz
  for format in "${formats[@]}"; do
    echo "==> nfpm package --packager $format"
    FEW_VERSION="$version" FEW_ARCH="$arch" \
      nfpm package --config packaging/nfpm.yaml --packager "$format" \
        --target dist/
  done
fi
