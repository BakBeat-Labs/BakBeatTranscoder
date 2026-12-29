#!/usr/bin/env bash
# Sign a packaged BBT release archive locally, on the platform it was built for.
#
#   scripts/sign.sh [archive]
#
# macOS:  Developer ID signing of every bundled binary (and the atracdenc relink
#         kit Mach-O members) + notarization and stapling. The workflow reuses
#         BakBeat's local release flow (Scripts/release in BakBeatMac): the
#         same Developer ID Application identity resolution and the same
#         `bakbeat-notary` keychain profile (NOTARY_KEYCHAIN_PROFILE overrides),
#         falling back to inline APPLE_ID / APPLE_APP_PASSWORD / APPLE_TEAM_ID
#         when the profile is absent. After submission the ticket is stapled
#         with `xcrun stapler`. The signed binaries are repackaged into the
#         archive; no disk image is created (a DMG is only the shape BakBeat's
#         packaging uses to carry this same workflow).
# Linux:  GPG detached signature of the archive (bbt-*.tar.gz.asc).
# Windows: Authenticode signing of the .exe files inside the archive (signtool).
#
# Environment overrides:
#   macOS:  BBT_SIGN_IDENTITY          codesign identity (default: the single
#                                      "Developer ID Application" in the
#                                      keychain; APPLE_DEVELOPER_IDENTITY also
#                                      selects one, as in BakBeat's release flow)
#           NOTARY_KEYCHAIN_PROFILE    keychain profile for notarytool
#                                      (default: bakbeat-notary — same profile
#                                      BakBeat's release flow uses)
#           APPLE_ID / APPLE_APP_PASSWORD / APPLE_TEAM_ID   fallback notarization
#                                      creds when the keychain profile is absent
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

# ── Developer ID resolution (BakBeat release-flow contract) ──────────────────
# Same behavior as BakBeat's Scripts/release/local_signing_identity.sh, without
# requiring the BakBeat checkout: picks the single Developer ID Application
# identity in the login keychain, or a named one.
dev_id_identity() {
  local identities
  identities="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/.*"\(Developer ID Application:[^"]*\)".*/\1/p' \
    | sed '/^$/d')"
  if [[ -n "${APPLE_DEVELOPER_IDENTITY:-}" ]]; then
    if ! printf '%s\n' "$identities" | grep -Fx "$APPLE_DEVELOPER_IDENTITY" >/dev/null; then
      echo "error: APPLE_DEVELOPER_IDENTITY is not a Developer ID Application identity in the login keychain" >&2
      exit 1
    fi
    printf '%s\n' "$APPLE_DEVELOPER_IDENTITY"
    return 0
  fi
  if [[ -n "${BBT_SIGN_IDENTITY:-}" ]]; then
    printf '%s\n' "$BBT_SIGN_IDENTITY"
    return 0
  fi
  local count; count="$(printf '%s\n' "$identities" | sed '/^$/d' | wc -l | tr -d ' ')"
  [[ "$count" == "1" ]] && { printf '%s\n' "$identities"; return 0; }
  if [[ "$count" == "0" ]]; then
    echo "error: the login keychain has no Developer ID Application identity; set BBT_SIGN_IDENTITY" >&2
    exit 1
  fi
  echo "error: the login keychain has ${count} Developer ID Application identities. Set BBT_SIGN_IDENTITY to the one this product uses." >&2
  exit 1
}

# ── notarize_staple (BakBeat release-flow contract) ──────────────────────────
# Submit a signed target to Apple notarytool and staple the ticket, mirroring
# BakBeat's Scripts/release/notarize_staple.sh. A .dmg is submitted directly;
# any other target is zipped for submission because notarytool accepts a zip, a
# disk image, or a package. The ticket is stapled to the original target.
notarize_staple() {
  local target="$1"
  local profile="${NOTARY_KEYCHAIN_PROFILE:-bakbeat-notary}"
  local submit_args=()
  if xcrun notarytool history --keychain-profile "$profile" >/dev/null 2>&1; then
    echo "notarizing with keychain profile $profile"
    submit_args=(--keychain-profile "$profile")
  else
    [[ -n "${APPLE_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]] || {
      echo "error: notary keychain profile '$profile' is missing and APPLE_ID/APPLE_APP_PASSWORD/APPLE_TEAM_ID are not all set" >&2
      exit 1
    }
    echo "notarizing with inline APPLE_ID credentials"
    submit_args=(--apple-id "$APPLE_ID" --password "$APPLE_APP_PASSWORD" --team-id "$APPLE_TEAM_ID")
  fi

  local submit_path="$target"
  local zip_path=""
  if [[ "$target" != *.dmg ]]; then
    zip_path="${TMPDIR:-/tmp}/bbt-notarize-$RANDOM.zip"
    rm -f "$zip_path"
    (cd "$(dirname "$target")" && ditto -c -k --keepParent "$(basename "$target")" "$zip_path")
    submit_path="$zip_path"
  fi
  xcrun notarytool submit "$submit_path" "${submit_args[@]}" --wait
  rm -f "$zip_path"
  xcrun stapler staple "$target" 2>/dev/null || echo "warning: stapler could not staple $(basename "$target"); the submission is still notarized"
  xcrun stapler validate "$target" >/dev/null 2>&1 || echo "warning: no stapled ticket attached to $(basename "$target") (normal for a bare archive; downstream DMG/app packaging staples)"
  echo "notarized $(basename "$target")"
}

sign_macos() {
  local identity; identity="$(dev_id_identity)"
  echo "codesign identity: $identity"

  local work; work="$(mktemp -d)"
  trap 'rm -rf "${work:-}"' EXIT
  tar -xzf "$ARCHIVE" -C "$work"

  for binary in bbt ffmpeg ffprobe atracdenc atracdenc-aal lossprint; do
    [[ -f "$work/$binary" ]] || { echo "error: $ARCHIVE is missing $binary" >&2; exit 1; }
    codesign --force --options runtime --timestamp --sign "$identity" "$work/$binary"
    codesign --verify --strict --verbose=4 "$work/$binary"
    local sigout
    sigout="$(codesign -dv --verbose=4 "$work/$binary" 2>&1 || true)"
    if ! grep -qF "Authority=Developer ID Application:" <<< "$sigout"; then
      echo "$binary was not signed with a Developer ID Application certificate." >&2
      exit 1
    fi
    if ! grep -qF "flags=0x10000(runtime)" <<< "$sigout"; then
      echo "$binary does not have Hardened Runtime." >&2
      exit 1
    fi
  done

  # Sign every standalone Mach-O member in the LGPL relink kit (fat relocatable
  # objects), then re-verify it and repackage the archive. The signing
  # workspace (relink-x) is removed afterward so it never leaks into the
  # packaged distribution.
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
    rm -rf "$work/relink-x"
  fi

  (cd "$work" && tar -czf "$ARCHIVE" .)

  # Verify from the packaged archive itself.
  local verify; verify="$(mktemp -d)"
  tar -xzf "$ARCHIVE" -C "$verify"
  for binary in bbt ffmpeg ffprobe atracdenc atracdenc-aal lossprint; do
    codesign --verify --strict --verbose=4 "$verify/$binary"
  done
  rm -rf "$verify"
  echo "macOS codesign: ok"

  # The packaged archive carries checksums.sha256 generated before signing;
  # re-signing changed the binary bytes, so regenerate the checksums from the
  # signed tree in the same `sha256  relative-path` format dist/ uses. The
  # checksum file itself is excluded and written only after the walk.
  (cd "$work" && rm -f checksums.sha256 && python3 -c '
import hashlib, os
lines = []
for root, _, files in os.walk("."):
    if root == ".":
        files = [f for f in files if f != "checksums.sha256"]
    for name in files:
        path = os.path.join(root, name)
        rel = os.path.relpath(path, ".")
        digest = hashlib.sha256(open(path, "rb").read()).hexdigest()
        lines.append(f"{digest}  {rel}")
with open("checksums.sha256", "w") as handle:
    handle.write("\n".join(sorted(lines)) + "\n")
')
  tar -czf "$ARCHIVE" -C "$work" .

  notarize_staple "$ARCHIVE"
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
  trap 'rm -rf "${work:-}"' EXIT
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
