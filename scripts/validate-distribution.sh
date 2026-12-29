#!/usr/bin/env bash
# Validate a staged BBT distribution directory.
#
# Usage: scripts/validate-distribution.sh [dist-dir]
#
# The directory must contain bbt, ffmpeg, ffprobe, atracdenc, atracdenc-aal, and lossprint
# beside each other. BBT environment overrides are cleared so executable-relative
# discovery is exercised.

set -euo pipefail

DIST="${1:-dist}"
DIST="$(cd "$DIST" && pwd)"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

for tool in bbt ffmpeg ffprobe atracdenc atracdenc-aal lossprint; do
    if [[ ! -x "$DIST/$tool" ]]; then
        echo "missing executable: $DIST/$tool" >&2
        exit 1
    fi
done

for required in LICENSE THIRD-PARTY-LICENSES SOURCE-OFFER.md GPL-3.0.txt LGPL-2.1.txt LGPL-3.0.txt \
    BBT-PCM-ANALYSIS-NOTICES.txt notices/lossprint/LICENSE notices/lossprint/THIRD-PARTY-NOTICES.txt \
    notices/AtracDEnc-AAL/THIRD-PARTY-NOTICES.txt; do
    if [[ ! -f "$DIST/$required" ]]; then
        echo "missing compliance file: $DIST/$required" >&2
        exit 1
    fi
done
if ! grep -q "GPL-3.0-or-later" "$DIST/THIRD-PARTY-LICENSES"; then
    echo "THIRD-PARTY-LICENSES does not describe the GPL profile" >&2
    exit 1
fi

# Prove executable-relative discovery, not ambient overrides.
unset BBT_FFMPEG_PATH BBT_FFPROBE_PATH BBT_ATRACDENC_PATH BBT_ATRACENC_PATH BBT_ATRACDENC_AAL_PATH

WORK="$(mktemp -d "${TMPDIR:-/tmp}/bbt-packaged-smoke.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/out"

echo "=== packaged distribution smoke ==="
echo "dist: $DIST"
echo "host: $(uname -srm)"
if command -v git >/dev/null 2>&1; then
    echo "source revision: $(git -C "$REPO_ROOT" rev-parse HEAD 2>/dev/null || echo unavailable)"
else
    echo "source revision: unavailable"
fi

python3 - "$DIST" <<'PY'
import hashlib
import os
import sys

dist = sys.argv[1]
for name in ("bbt", "ffmpeg", "ffprobe", "atracdenc", "atracdenc-aal", "lossprint"):
    path = os.path.join(dist, name)
    digest = hashlib.sha256(open(path, "rb").read()).hexdigest()
    print(f"{name}: {path}")
    print(f"{name} sha256: {digest}")
PY

"$DIST/bbt" --version
"$DIST/ffmpeg" -hide_banner -version | sed -n '1,6p'
"$DIST/ffprobe" -hide_banner -version | sed -n '1,2p'

python3 - "$WORK" <<'PY'
import math
from pathlib import Path
import struct
import sys
import wave

work = Path(sys.argv[1])
width = height = 64
luma = bytes(16 + (x * 3 + y * 2) % 220 for y in range(height) for x in range(width))
chroma = bytes([128]) * (width * height // 2)
(work / "fixture.yuv").write_bytes(luma + chroma)

rate = 44100
with wave.open(str(work / "fixture.wav"), "wb") as wav:
    wav.setparams((2, 2, rate, 0, "NONE", "not compressed"))
    frames = bytearray()
    for i in range(2 * rate):
        sample = round(12000 * math.sin(math.tau * 440 * i / rate))
        frames.extend(struct.pack("<hh", sample, sample))
    wav.writeframes(frames)
PY

# Exercise the actual advertised encoders, not just the encoder listing.
video_input=(-f rawvideo -pixel_format yuv420p -video_size 64x64 -framerate 1 -i "$WORK/fixture.yuv")
"$DIST/ffmpeg" -v error -y "${video_input[@]}" -frames:v 1 \
    -c:v libx264 -preset ultrafast -pix_fmt yuv420p "$WORK/x264.mp4"
"$DIST/ffmpeg" -v error -y "${video_input[@]}" -frames:v 1 \
    -c:v libx265 -preset ultrafast -x265-params log-level=error -pix_fmt yuv420p "$WORK/x265.mp4"
"$DIST/ffmpeg" -v error -y "${video_input[@]}" -frames:v 1 \
    -c:v libxvid -q:v 5 "$WORK/xvid.avi"
"$DIST/ffmpeg" -v error -y "${video_input[@]}" -frames:v 1 \
    -c:v libaom-av1 -cpu-used 8 -crf 40 -f ivf "$WORK/av1.ivf"
[[ "$("$DIST/ffprobe" -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$WORK/x264.mp4")" == "h264" ]]
[[ "$("$DIST/ffprobe" -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$WORK/x265.mp4")" == "hevc" ]]
[[ "$("$DIST/ffprobe" -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$WORK/xvid.avi")" == "mpeg4" ]]
[[ "$("$DIST/ffprobe" -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 "$WORK/av1.ivf")" == "av1" ]]
echo "x264/x265/xvid/AV1 functional encode: ok"

"$DIST/bbt" check --json > "$WORK/check.json"
python3 - "$DIST" "$WORK/check.json" <<'PY'
import json
import os
import sys

dist = os.path.realpath(sys.argv[1])
check = json.load(open(sys.argv[2]))
for key, name in (("ffmpeg", "ffmpeg"), ("ffprobe", "ffprobe"), ("atracdenc", "atracdenc"), ("atracdenc_aal", "atracdenc-aal")):
    entry = check.get(key, {})
    if not entry.get("available"):
        raise SystemExit(f"{key} is not available")
    expected = os.path.join(dist, name)
    actual = os.path.realpath(entry.get("path", ""))
    if actual != os.path.realpath(expected):
        raise SystemExit(f"{key} resolved to {actual}, expected {expected}")
print("executable-relative discovery: ok")
PY

"$DIST/ffmpeg" -v error -y -i "$WORK/fixture.wav" \
    -sample_fmt s32 -bits_per_raw_sample 24 -c:a flac "$WORK/source.flac"
"$DIST/ffmpeg" -v error -y -i "$WORK/fixture.wav" \
    -c:a wmav2 -b:a 128k "$WORK/source.wma"

"$DIST/ffmpeg" -v error -y -stream_loop 2 -i "$WORK/fixture.wav" -sample_fmt s32 -bits_per_raw_sample 24 -c:a flac "$WORK/padded.flac"
"$DIST/bbt" analyze-audio "$WORK/padded.flac" > "$WORK/authenticity.json"
python3 - "$WORK/authenticity.json" <<'PY_AUDIO'
import json
import sys

report = json.load(open(sys.argv[1]))
assert report["expanded_pcm_bit_depth"]["status"] == "evidence_detected", report
assert report["expanded_pcm_bit_depth"]["evidence"]["exact_effective_bits"] == 16, report
assert report["engines"]["lossprint"]["installation"] == "bundled", report
assert isinstance(report["prior_lossy_encoding"]["evidence"]["transcode_probability"], float), report
print("standalone PCM padding and bundled lossprint: ok")
PY_AUDIO

"$DIST/bbt" probe --json "$WORK/source.flac" > "$WORK/flac.json"
"$DIST/bbt" probe --json "$WORK/source.wma" > "$WORK/wma.json"
python3 - "$WORK/flac.json" "$WORK/wma.json" <<'PY'
import json
import sys

flac = json.load(open(sys.argv[1]))
assert flac["media_type"] == "audio", flac
assert flac["detected_container"] == "flac", flac
assert flac["codec"] == "flac", flac
assert flac["bits_per_sample"] == 24, flac
assert flac["sample_rate_hz"] == 44100, flac
assert flac["channels"] == 2, flac

wma = json.load(open(sys.argv[2]))
assert wma["media_type"] == "audio", wma
assert wma["detected_container"] == "asf", wma
assert wma["codec"] == "wmav2", wma
assert wma["sample_rate_hz"] == 44100, wma
assert wma["channels"] == 2, wma
print("native and ASF/WMA probing: ok")
PY

"$DIST/bbt" transcode "$WORK/source.flac" --no-skip --codec flac --bit-depth 16 \
    --output "$WORK/out" --output-file "$WORK/out/prepared.flac" \
    --manifest "$WORK/manifest.json" > "$WORK/transcode.ndjson"
python3 - "$WORK/manifest.json" <<'PY'
import json
import sys

manifest = json.load(open(sys.argv[1]))
params = manifest["graph"]["nodes"][0]["params"]
artifact = manifest["artifacts"][0]
assert manifest["verification_contract"] == "measured_v1", manifest
assert params["audio_bit_depth"] == 16, params
assert artifact["status"]["type"] == "success", artifact
assert artifact["detected_container"] == "flac", artifact
assert artifact["bits_per_sample"] == 16, artifact
assert artifact["sample_rate_hz"] == 44100, artifact
assert artifact["channels"] == 2, artifact
assert artifact["verified_at"], artifact
print("24-bit to 16-bit preparation and measured manifest: ok")
PY

"$DIST/bbt" --json verify "$WORK/manifest.json" > "$WORK/verify.json"
python3 - "$WORK/verify.json" <<'PY'
import json
import sys

results = json.load(open(sys.argv[1]))
status = results[0]["status"]
assert status["type"] == "ok", status
print("standalone verification: ok")
PY

# AAL round trip: the decoded samples must equal the encoder's input.
"$DIST/bbt" transcode "$WORK/source.flac" --no-skip --codec aalp --bit-depth 16 \
    --output "$WORK/out" --output-file "$WORK/out/lossless.oma" \
    --manifest "$WORK/aal.json" > "$WORK/aal.ndjson"
"$DIST/bbt" transcode "$WORK/out/lossless.oma" --codec wav \
    --output "$WORK/out" --output-file "$WORK/out/restored.wav" \
    --manifest "$WORK/aal-decode.json" > "$WORK/aal-decode.ndjson"
"$DIST/ffmpeg" -v error -y -i "$WORK/source.flac" -f s16le "$WORK/expected.pcm"
"$DIST/ffmpeg" -v error -y -i "$WORK/out/restored.wav" -f s16le "$WORK/restored.pcm"
cmp "$WORK/expected.pcm" "$WORK/restored.pcm"
echo "AAL lossless round trip: ok"

echo "=== packaged distribution smoke passed ==="
