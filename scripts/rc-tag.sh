#!/bin/sh
# The release candidate tag of HEAD, v<next>-rc.<N>, or nothing when
# release-plz proposes no release. <next> is the version release-plz's
# release PR proposes; N is 1 plus the count of v<next>-rc.* tags. The
# arguments go to `release-plz update`, which changes the work tree.
set -eu

# A re-run rebuilds the RC already tagged at this commit.
tagged=$(git tag --points-at HEAD --list 'v*-rc.*')
if [ -n "$tagged" ]; then
  echo "$tagged"
  exit 0
fi

release-plz update "$@" >&2
if [ -z "$(git status --porcelain)" ]; then
  exit 0
fi

next=$("$(dirname "$0")/crate-version.sh")
count=$(git tag --list "v$next-rc.*" | wc -l)
echo "v$next-rc.$((count + 1))"
