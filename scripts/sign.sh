#!/usr/bin/env bash
# Sign a packaged BBT release archive locally, on the platform it was built for.
#
#   scripts/sign.sh [archive]
#
# macOS:  Developer ID signing of every bundled binary (and the atracdenc relink
#         kit Mach-O members) + notarization when Apple credentials are present.
# Linux:  GPG detached signature of the archive (bbt-*.tar.gz.asc).
# Windows: Authenticode signing of the .exe files inside the archive (signtool).
#
# Environment overrides:
#   macOS:  BBT_SIGN_IDENTITY          codesign identity (default: the first
#                                      "Developer ID Application" in the keychain)
#           APPLE_ID / APPLE_APP_PASSWORD / APPLE_TEAM_ID   notarization creds;
#                                      notarization runs only when all three are set
#   Linux:  BBT_GPG_KEY_ID             gpg key to sign with (default: default key)
#   Windows: BBT_SIGN_THUMBPRINT       certificate thumbprint (default: signtool /a)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

os="$(uname -s)"
case "$os" in
  Darwin) host_os=macos ;;
  MINGW*|MSYS*|CYGWIN*) host_os=windows ;;
  Linux) host_os=linux ;;
  *) echo "unsupported host OS: $os" >&2; exit 2 ;;
esac

ARCHIVE="${1:-}"
if [[ -z "$ARCHIVE" ]]; then
  case "$host_os" in
    macos)   ARCHIVE="$(ls bbt-macos-arm64.tar.gz 2>/dev/null || true)" ;;
    linux)   ARCHIVE="$(ls bbt-linux-x86_64.tar.gz 2>/dev/null || true)" ;;
    windows) ARCHIVE="$(ls bbt-windows-x86_64*.zip 2>/dev/null || true)" ;;
  esac
fi
[[ -n "$ARCHIVE" && -f "$ARCHIVE" ]] || { echo "usage: scripts/sign.sh <archive>" >&2; exit 2; }
ARCHIVE="$(cd "$(dirname "$ARCHIVE")" && pwd)/$(basename "$ARCHIVE")"
echo "signing: $ARCHIVE"

sign_macos() {
  local identity="${BBT_SIGN_IDENTITY:-}"
  if [[ -z "$identity" ]]; then
    identity="$(security find-identity -v -p codesigning 2>/dev/null \
      | grep -F 'Developer ID Application:' | head -1 | sed -E 's/^[^"]*"([^"]+)".*/\1/' || true)"
  fi
  [[ -n "$identity" ]] || { echo "error: no Developer ID Application identity found; set BBT_SIGN_IDENTITY" >&2; exit 1; }
  echo "codesign identity: $identity"

  local work; work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  tar -xzf "$ARCHIVE" -C "$work"

  for binary in bbt ffmpeg ffprobe atracdenc atracdenc-aal; do
    [[ -f "$work/$binary" ]] || { echo "error: $ARCHIVE is missing $binary" >&2; exit 1; }
    codesign --force --options runtime --timestamp --sign "$identity" "$work/$binary"
    codesign --verify --strict --verbose=4 "$work/$binary"
    local sigout
    sigout="$(codesign -dv --verbose=4 "$work/$binary" 2>&1 || true)"
    if ! grep -qF "Authority=Developer ID Application:" <<< "$sigout"; then
      echo "$binary was not signed with a Developer ID Application certificate." >&2
      exit 1
    fi
  done

  # Sign every standalone Mach-O member in the LGPL relink kit (fat relocatable
  # objects), then re-verify it and repackage the archive.
  if [[ -d "$work/relink" ]]; then
    rm -rf "$work/relink-x"; mkdir -p "$work/relink-x"
    tar -xzf "$work/relink/atracdenc-relink-kit.tar.gz" -C "$work/relink-x"
    while IFS= read -r f; do
      local ftype
      ftype="$(file "$f")"
      if [[ "$ftype" == *Mach-O* && "$ftype" != *'ar archive'* ]]; then
        codesign --force --options runtime --timestamp --sign "$identity" "$f"
        codesign --verify --strict --verbose=4 "$f"
      fi
    done < <(find "$work/relink-x" -type f)
    rm -f "$work/relink/atracdenc-relink-kit.tar.gz"
    tar -czf "$work/relink/atracdenc-relink-kit.tar.gz" -C "$work/relink-x" atracdenc-build libsndfile-install RELINK.md
  fi

  (cd "$work" && tar -czf "$ARCHIVE" .)

  # Verify from the packaged archive itself.
  local verify; verify="$(mktemp -d)"
  tar -xzf "$ARCHIVE" -C "$verify"
  for binary in bbt ffmpeg ffprobe atracdenc atracdenc-aal; do
    codesign --verify --strict --verbose=4 "$verify/$binary"
  done
  rm -rf "$verify"
  echo "macOS codesign: ok"

  if [[ -n "${APPLE_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
    echo "notarizing..."
    (cd "$(dirname "$ARCHIVE")" && ditto -c -k --keepParent "$(basename "$ARCHIVE")" bbt-notarize.zip)
    xcrun notarytool submit "$(dirname "$ARCHIVE")/bbt-notarize.zip" \
      --apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
    rm -f "$(dirname "$ARCHIVE")/bbt-notarize.zip"
    echo "notarization: ok"
  else
    echo "notarization skipped: set APPLE_ID, APPLE_APP_PASSWORD and APPLE_TEAM_ID to enable"
  fi
}

sign_linux() {
  local key=()
  [[ -n "${BBT_GPG_KEY_ID:-}" ]] && key=("--local-user" "$BBT_GPG_KEY_ID")
  gpg --batch --pinentry-mode loopback --detach-sign --armor "${key[@]}" "$ARCHIVE"
  gpg --verify "$ARCHIVE.asc" "$ARCHIVE"
  echo "Linux GPG signature: $ARCHIVE.asc"
}

sign_windows() {
  local signtool
  signtool="$(command -v signtool || true)"
  if [[ -z "$signtool" ]]; then
    # signtool ships with the Windows SDK / VS.
    signtool="$(find "/c/Program Files (x86)/Windows Kits" "/c/Program Files/Windows Kits" \
      -name signtool.exe -path '*x64*' 2>/dev/null | sort | tail -1 || true)"
  fi
  [[ -n "$signtool" ]] || { echo "error: signtool not found; install the Windows SDK" >&2; exit 1; }

  local work; work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  powershell -NoProfile -Command \
    "Expand-Archive -Path '$ARCHIVE' -DestinationPath '$work' -Force"
  local args=("sign" "/a" "/fd" "SHA256" "/t" "http://timestamp.digicert.com")
  [[ -n "${BBT_SIGN_THUMBPRINT:-}" ]] && args=("sign" "/sha1" "$BBT_SIGN_THUMBPRINT" "/fd" "SHA256" "/t" "http://timestamp.digicert.com")
  while IFS= read -r f; do
    "$signtool" "${args[@]}" "$f"
    "$signtool" verify /pa /v "$f"
  done < <(find "$work" -name '*.exe' -type f)
  powershell -NoProfile -Command \
    "Compress-Archive -Path '$work\*' -DestinationPath '$ARCHIVE' -Force"
  echo "Windows Authenticode signing: ok"
}

case "$host_os" in
  macos) sign_macos ;;
  linux) sign_linux ;;
  windows) sign_windows ;;
esac
echo ""
echo "=== signing complete: $ARCHIVE ==="
