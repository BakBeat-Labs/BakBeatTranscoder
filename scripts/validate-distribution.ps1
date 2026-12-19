# Validate a staged BBT distribution directory on Windows.
#
# Usage: pwsh -NoProfile -File scripts/validate-distribution.ps1 -Dist dist
#
# The directory must contain bbt.exe, ffmpeg.exe, ffprobe.exe, atracdenc.exe,
# and atracdenc-aal.exe beside each other. BBT environment overrides are cleared so
# executable-relative discovery is exercised.

param(
    [string]$Dist = "dist"
)

$ErrorActionPreference = "Stop"
$Dist = (Resolve-Path $Dist).Path
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

foreach ($tool in @("bbt.exe", "ffmpeg.exe", "ffprobe.exe", "atracdenc.exe", "atracdenc-aal.exe")) {
    $path = Join-Path $Dist $tool
    if (-not (Test-Path $path -PathType Leaf)) {
        throw "missing executable: $path"
    }
}

foreach ($required in @("LICENSE", "THIRD-PARTY-LICENSES", "SOURCE-OFFER.md", "GPL-3.0.txt", "LGPL-2.1.txt", "LGPL-3.0.txt", "notices/AtracDEnc-AAL/THIRD-PARTY-NOTICES.txt")) {
    $path = Join-Path $Dist $required
    if (-not (Test-Path $path -PathType Leaf)) {
        throw "missing compliance file: $path"
    }
}
if (-not (Select-String -Path (Join-Path $Dist "THIRD-PARTY-LICENSES") -Pattern "GPL-3.0-or-later" -Quiet)) {
    throw "THIRD-PARTY-LICENSES does not describe the GPL profile"
}

Remove-Item Env:BBT_FFMPEG_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_FFPROBE_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_ATRACDENC_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_ATRACENC_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_ATRACDENC_AAL_PATH -ErrorAction SilentlyContinue

$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("bbt-packaged-smoke-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Work | Out-Null
New-Item -ItemType Directory -Path (Join-Path $Work "out") | Out-Null

try {
    Write-Host "=== packaged distribution smoke ==="
    Write-Host "dist: $Dist"
    Write-Host "host: $([Environment]::OSVersion.VersionString) $env:PROCESSOR_ARCHITECTURE"
    $revision = try { (git -C $RepoRoot rev-parse HEAD) } catch { "unavailable" }
    Write-Host "source revision: $revision"

    foreach ($tool in @("bbt.exe", "ffmpeg.exe", "ffprobe.exe", "atracdenc.exe", "atracdenc-aal.exe")) {
        $path = Join-Path $Dist $tool
        $hash = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()
        Write-Host "${tool}: $path"
        Write-Host "${tool} sha256: $hash"
    }

    & (Join-Path $Dist "bbt.exe") --version
    & (Join-Path $Dist "ffmpeg.exe") -hide_banner -version | Select-Object -First 6
    & (Join-Path $Dist "ffprobe.exe") -hide_banner -version | Select-Object -First 2

    $x264 = Join-Path $Work "x264.mp4"
    $x265 = Join-Path $Work "x265.mp4"
    $xvid = Join-Path $Work "xvid.avi"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f lavfi -i "testsrc=size=64x64:rate=1" -frames:v 1 -c:v libx264 -preset ultrafast -pix_fmt yuv420p $x264
    if ($LASTEXITCODE -ne 0) { throw "libx264 functional encode failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f lavfi -i "testsrc=size=64x64:rate=1" -frames:v 1 -c:v libx265 -preset ultrafast -x265-params log-level=error -pix_fmt yuv420p $x265
    if ($LASTEXITCODE -ne 0) { throw "libx265 functional encode failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f lavfi -i "testsrc=size=64x64:rate=1" -frames:v 1 -c:v libxvid -q:v 5 $xvid
    if ($LASTEXITCODE -ne 0) { throw "libxvid functional encode failed" }
    $av1 = Join-Path $Work "av1.ivf"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f lavfi -i "testsrc=size=64x64:rate=1" -frames:v 1 -c:v libaom-av1 -cpu-used 8 -crf 40 -f ivf $av1
    if ($LASTEXITCODE -ne 0) { throw "libaom-av1 functional encode failed" }
    if ((( & (Join-Path $Dist "ffprobe.exe") -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 $x264) | Out-String).Trim() -ne "h264") { throw "x264 output codec mismatch" }
    if ((( & (Join-Path $Dist "ffprobe.exe") -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 $x265) | Out-String).Trim() -ne "hevc") { throw "x265 output codec mismatch" }
    if ((( & (Join-Path $Dist "ffprobe.exe") -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 $xvid) | Out-String).Trim() -ne "mpeg4") { throw "xvid output codec mismatch" }
    if ((( & (Join-Path $Dist "ffprobe.exe") -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 $av1) | Out-String).Trim() -ne "av1") { throw "AV1 output codec mismatch" }
    Write-Host "x264/x265/xvid/AV1 functional encode: ok"

    $checkPath = Join-Path $Work "check.json"
    & (Join-Path $Dist "bbt.exe") check --json | Out-File -Encoding utf8 $checkPath
    if ($LASTEXITCODE -ne 0) { throw "bbt check failed" }
    $check = Get-Content -Raw $checkPath | ConvertFrom-Json
    foreach ($pair in @(@("ffmpeg", "ffmpeg.exe"), @("ffprobe", "ffprobe.exe"), @("atracdenc", "atracdenc.exe"), @("atracdenc_aal", "atracdenc-aal.exe"))) {
        $entry = $check.($pair[0])
        if (-not $entry.available) { throw "$($pair[0]) is not available" }
        $actual = (Resolve-Path $entry.path).Path
        $expected = (Resolve-Path (Join-Path $Dist $pair[1])).Path
        if ($actual -ne $expected) {
            throw "$($pair[0]) resolved to $actual, expected $expected"
        }
    }
    Write-Host "executable-relative discovery: ok"

    $source = Join-Path $Work "source.flac"
    $wma = Join-Path $Work "source.wma"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f lavfi `
        -i "sine=frequency=440:sample_rate=44100:duration=2" `
        -ac 2 -sample_fmt s32 -bits_per_raw_sample 24 -c:a flac $source
    if ($LASTEXITCODE -ne 0) { throw "fixture flac generation failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f lavfi `
        -i "sine=frequency=440:sample_rate=44100:duration=2" `
        -ac 2 -c:a wmav2 -b:a 128k $wma
    if ($LASTEXITCODE -ne 0) { throw "fixture wma generation failed" }

    $flacProbe = Join-Path $Work "flac.json"
    $wmaProbe = Join-Path $Work "wma.json"
    & (Join-Path $Dist "bbt.exe") probe --json $source | Out-File -Encoding utf8 $flacProbe
    if ($LASTEXITCODE -ne 0) { throw "flac probe failed" }
    & (Join-Path $Dist "bbt.exe") probe --json $wma | Out-File -Encoding utf8 $wmaProbe
    if ($LASTEXITCODE -ne 0) { throw "wma probe failed" }

    $flac = Get-Content -Raw $flacProbe | ConvertFrom-Json
    if ($flac.media_type -ne "audio") { throw "flac media_type: $($flac.media_type)" }
    if ($flac.detected_container -ne "flac") { throw "flac detected_container: $($flac.detected_container)" }
    if ($flac.codec -ne "flac") { throw "flac codec: $($flac.codec)" }
    if ($flac.bits_per_sample -ne 24) { throw "flac bits_per_sample: $($flac.bits_per_sample)" }
    if ($flac.sample_rate_hz -ne 44100) { throw "flac sample_rate_hz: $($flac.sample_rate_hz)" }
    if ($flac.channels -ne 2) { throw "flac channels: $($flac.channels)" }

    $wmaFacts = Get-Content -Raw $wmaProbe | ConvertFrom-Json
    if ($wmaFacts.media_type -ne "audio") { throw "wma media_type: $($wmaFacts.media_type)" }
    if ($wmaFacts.detected_container -ne "asf") { throw "wma detected_container: $($wmaFacts.detected_container)" }
    if ($wmaFacts.codec -ne "wmav2") { throw "wma codec: $($wmaFacts.codec)" }
    if ($wmaFacts.sample_rate_hz -ne 44100) { throw "wma sample_rate_hz: $($wmaFacts.sample_rate_hz)" }
    if ($wmaFacts.channels -ne 2) { throw "wma channels: $($wmaFacts.channels)" }
    Write-Host "native and ASF/WMA probing: ok"

    $manifest = Join-Path $Work "manifest.json"
    $prepared = Join-Path $Work "out\prepared.flac"
    & (Join-Path $Dist "bbt.exe") transcode $source --no-skip --codec flac --bit-depth 16 `
        --output (Join-Path $Work "out") --output-file $prepared --manifest $manifest
    if ($LASTEXITCODE -ne 0) { throw "depth preparation failed" }
    $manifestJson = Get-Content -Raw $manifest | ConvertFrom-Json
    $params = $manifestJson.graph.nodes[0].params
    $artifact = $manifestJson.artifacts[0]
    if ($manifestJson.verification_contract -ne "measured_v1") { throw "verification_contract: $($manifestJson.verification_contract)" }
    if ($params.audio_bit_depth -ne 16) { throw "audio_bit_depth: $($params.audio_bit_depth)" }
    if ($artifact.status.type -ne "success") { throw "artifact status: $($artifact.status)" }
    if ($artifact.detected_container -ne "flac") { throw "artifact container: $($artifact.detected_container)" }
    if ($artifact.bits_per_sample -ne 16) { throw "artifact bits_per_sample: $($artifact.bits_per_sample)" }
    if ($artifact.sample_rate_hz -ne 44100) { throw "artifact sample_rate_hz: $($artifact.sample_rate_hz)" }
    if ($artifact.channels -ne 2) { throw "artifact channels: $($artifact.channels)" }
    if (-not $artifact.verified_at) { throw "artifact verified_at is missing" }
    Write-Host "24-bit to 16-bit preparation and measured manifest: ok"

    $verifyPath = Join-Path $Work "verify.json"
    & (Join-Path $Dist "bbt.exe") --json verify $manifest | Out-File -Encoding utf8 $verifyPath
    if ($LASTEXITCODE -ne 0) { throw "standalone verification failed" }
    $verify = Get-Content -Raw $verifyPath | ConvertFrom-Json
    if ($verify[0].status.type -ne "ok") { throw "verify status: $($verify[0].status)" }
    Write-Host "standalone verification: ok"

    # AAL round trip: the decoded samples must equal the encoder's input.
    $lossless = Join-Path $Work "out\lossless.oma"
    $restored = Join-Path $Work "out\restored.wav"
    & (Join-Path $Dist "bbt.exe") transcode $source --no-skip --codec aalp --bit-depth 16 `
        --output (Join-Path $Work "out") --output-file $lossless --manifest (Join-Path $Work "aal.json")
    if ($LASTEXITCODE -ne 0) { throw "AAL encode failed" }
    & (Join-Path $Dist "bbt.exe") transcode $lossless --codec wav `
        --output (Join-Path $Work "out") --output-file $restored --manifest (Join-Path $Work "aal-decode.json")
    if ($LASTEXITCODE -ne 0) { throw "AAL decode failed" }
    $expectedPcm = Join-Path $Work "expected.pcm"
    $restoredPcm = Join-Path $Work "restored.pcm"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -i $source -f s16le $expectedPcm
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -i $restored -f s16le $restoredPcm
    if ((Get-FileHash $expectedPcm).Hash -ne (Get-FileHash $restoredPcm).Hash) { throw "AAL round trip is not bit-exact" }
    Write-Host "AAL lossless round trip: ok"

    Write-Host "=== packaged distribution smoke passed ==="
}
finally {
    Remove-Item -Recurse -Force $Work -ErrorAction SilentlyContinue
}
