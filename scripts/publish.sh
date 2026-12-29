#!/usr/bin/env bash
# Publish finished BBT release archives to GitHub when you choose.
#
#   scripts/publish.sh <version> [files...]
#
# version is e.g. 1.2.3 (no leading v). Files default to the packaged archives,
# signatures, and corresponding-source tarballs present in the repo root and
# source-dist/. Requires the GitHub CLI (gh) and push access.
#
# Examples:
#   scripts/publish.sh 1.2.3
#   scripts/publish.sh 1.2.3 bbt-macos-arm64.tar.gz source-dist/*-macos-arm64-SOURCE.tar.gz
set -euo pipefail

version="${1:?usage: scripts/publish.sh <version> [files...]}"
shift || true
tag="v$version"

command -v gh >/dev/null 2>&1 || { echo "error: GitHub CLI (gh) is required" >&2; exit 1; }
repo="$(git remote get-url origin | sed -E 's#^.*github\.com[:/]##; s#\.git$##')"
echo "repo: $repo   tag: $tag"

if [[ "$#" -eq 0 ]]; then
  candidates=(bbt-*.tar.gz bbt-*.zip bbt-*.tar.gz.asc bbt-*.zip.asc source-dist/*.tar.gz)
else
  candidates=("$@")
fi
files=()
for f in "${candidates[@]}"; do
  [[ -f "$f" ]] && files+=("$f")
done
if [[ "${#files[@]}" -eq 0 ]]; then
  echo "error: no archives to publish. Run scripts/build.sh first." >&2
  exit 2
fi
echo "uploading: ${files[*]}"

if ! git rev-parse "$tag" >/dev/null 2>&1; then
  git tag "$tag"
  git push origin "$tag"
fi

prerelease="false"
[[ "$version" == *-* ]] && prerelease="true"

# Build the release notes from the files actually being uploaded, so the body
# never describes an archive or signature that is not in this release.
has_linux=0; has_windows=0; has_macos=0; has_asc=0; has_source=0
for f in "${files[@]}"; do
  case "$f" in
    bbt-macos-*.tar.gz|bbt-only-macos-*.tar.gz) has_macos=1 ;;
    bbt-linux-*.tar.gz|bbt-only-linux-*.tar.gz) has_linux=1 ;;
    bbt-windows-*.zip) has_windows=1 ;;
    *.asc) has_asc=1 ;;
    source-dist/*-SOURCE.tar.gz) has_source=1 ;;
  esac
done

body="## BakBeat Transcoder $tag

### Downloads

| Platform | Archive |
|---|---|"
[[ "$has_macos" -eq 1 ]] && body+="
| macOS (Apple Silicon) | \`bbt-macos-arm64.tar.gz\` |"
[[ "$has_linux" -eq 1 ]] && body+="
| Linux x86_64 | \`bbt-linux-x86_64.tar.gz\` |"
[[ "$has_windows" -eq 1 ]] && body+="
| Windows x86_64 | \`bbt-windows-x86_64-unsigned.zip\` |"
if [[ "$has_macos" -eq 0 && "$has_linux" -eq 0 && "$has_windows" -eq 0 ]]; then
  body+="
| bbt only | the \`bbt-only-*\` archive(s) |"
fi
body+="

Each archive contains \`bbt\`, \`ffmpeg\`, \`ffprobe\`, \`atracdenc\`, \`atracdenc-aal\`, and \`lossprint\`"
[[ "$has_windows" -eq 1 ]] && body+=" (Windows also includes the FFmpeg DLLs, MSVC runtime DLLs, and the NetMD driver helper)"
body+=". Extract and place all binaries and libraries in the same directory. See the README for usage."

if [[ "$has_asc" -eq 1 ]]; then
  body+="

### Verifying releases

The Linux archives are signed with the project GPG key. Each \`.asc\` file is a detached signature:

\`\`\`
gpg --verify <archive>.asc <archive>
\`\`\`"
fi

body+="

### Bundled tools and corresponding source
- FFmpeg / ffprobe: GPL-3.0-or-later, built from deckard-ffmpeg (fork of FFmpeg 9.1; deckard's modifications are LGPL-2.1+, combined under GPL). Full profile; x264/x265/xvid/aom enabled.
- atracdenc: LGPL-2.1 (statically links libsndfile LGPL-2.1-or-later)
- atracdenc-aal (AtracDEnc-AAL, ATRAC Advanced Lossless): LGPL-2.1-or-later
- lossprint executable and embedded ONNX model: MIT. See the bundled dependency notices."

if [[ "$has_source" -eq 1 ]]; then
  body+="

The corresponding-source archive for each platform is attached to this release.
See \`THIRD-PARTY-LICENSES\` and \`SOURCE-OFFER.md\` inside each archive."
fi

created=0
if gh release view "$tag" --repo "$repo" >/dev/null 2>&1; then
  echo "release $tag exists; uploading assets"
  gh release upload "$tag" "${files[@]}" --repo "$repo" --clobber
else
  echo "creating release $tag"
  gh release create "$tag" "${files[@]}" --repo "$repo" \
    --title "BakBeat Transcoder $tag" \
    --notes "$body" \
    --prerelease="$prerelease"
  created=1
fi
# Keep the notes accurate on an existing release too.
if [[ "$created" -eq 0 ]]; then
  printf '%s\n' "$body" > /tmp/bbt-release-notes.md
  gh release edit "$tag" --repo "$repo" --notes-file /tmp/bbt-release-notes.md
  rm -f /tmp/bbt-release-notes.md
fi
echo ""
echo "=== published: https://github.com/$repo/releases/tag/$tag ==="
