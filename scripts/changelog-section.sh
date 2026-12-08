#!/bin/sh
# Print CHANGELOG.md's section for one version: the lines under its
# "## [VERSION] - DATE" heading, up to the next "## " heading, without
# blank lines at either end. The release workflow gives them to the
# release as its notes.
#
# Fails when the version has no section, when its heading carries no date
# (it still says Unreleased), or when the section says nothing: releasing
# a version the changelog doesn't describe is a mistake.
#
#   scripts/changelog-section.sh VERSION
set -eu

version="${1:?usage: changelog-section.sh VERSION}"
changelog="$(dirname "$0")/../CHANGELOG.md"

heading="$(grep -F "## [$version]" "$changelog" | head -1 || true)"
if [ -z "$heading" ]; then
  echo "changelog-section: CHANGELOG.md has no section for $version" >&2
  exit 1
fi
if ! printf '%s\n' "$heading" \
  | grep -Eq '^## \[[^]]+\] - [0-9]{4}-[0-9]{2}-[0-9]{2}$'; then
  echo "changelog-section: $heading: give it the release's date" >&2
  exit 1
fi

notes="$(awk -v head="$heading" '
  $0 == head { grab = 1; next }
  /^## / { grab = 0 }
  grab { print }
' "$changelog" \
  | awk 'NF { found = 1 } found' \
  | awk '{ line[NR] = $0; if (NF) last = NR }
         END { for (i = 1; i <= last; i++) print line[i] }')"
if [ -z "$notes" ]; then
  echo "changelog-section: the section for $version says nothing" >&2
  exit 1
fi
printf '%s\n' "$notes"
