#!/usr/bin/env bash
# The draft stays private until GitHub reports the digest of every download.
# A published version never changes: links to it and reports about it stay true.
set -euo pipefail
packages=$1
version=$2
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Not a version: $version" >&2; exit 1; }
tag=pixel-shift-$version
repo=${GITHUB_REPOSITORY:?}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
files=("$packages"/pixel-shift-mac.zip "$packages"/pixel-shift-windows.zip "$packages"/pixel-shift-linux.tar.gz)
view() {
  gh release view "$tag" --repo "$repo" --json isDraft,targetCommitish,assets
}

cat > "$work/notes.md" << NOTES
Merges the photos of a pixel-shift set from an X-T4 with FujiMod into one picture of 12480 x 8320, on your computer.

- **Mac** (macOS 11 or later, Apple silicon and Intel): \`pixel-shift-mac.zip\`
- **Windows** (64-bit): \`pixel-shift-windows.zip\`
- **Linux** (64-bit Intel or AMD): \`pixel-shift-linux.tar.gz\`

The program isn't signed, so Mac and Windows warn the first time it is opened. README.txt in the download says what to do then, and how to merge.

[How it works](https://github.com/$repo/tree/${GITHUB_SHA:?}/crates/pixel-shift). Built from $GITHUB_SHA.
NOTES

if view > "$work/release.json"; then
  if ! jq -e --arg commit "$GITHUB_SHA" '.isDraft and .targetCommitish == $commit' "$work/release.json" > /dev/null; then
    echo "$tag exists already; choose a new version" >&2
    exit 1
  fi
else
  gh release create "$tag" --repo "$repo" --target "$GITHUB_SHA" --draft --prerelease \
    --latest=false --title "Pixel Shift for computers $version" --notes-file "$work/notes.md"
fi
gh release upload "$tag" --repo "$repo" --clobber "${files[@]}"
view > "$work/release.json"
sha256sum "${files[@]}" | sed 's|  .*/| |' |
  jq -R -s 'split("\n") | map(select(. != "") | split(" ") | {name: .[1], digest: ("sha256:" + .[0])}) | sort_by(.name)' > "$work/expected.json"
jq -e --slurpfile expected "$work/expected.json" \
  '(.assets | map({name, digest}) | sort_by(.name)) == $expected[0]' "$work/release.json" > /dev/null
gh release edit "$tag" --repo "$repo" --draft=false --prerelease --latest=false
