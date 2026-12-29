# Validate a staged BBT distribution directory on Windows.
#
# Usage: pwsh -NoProfile -File scripts/validate-distribution.ps1 -Dist dist
#
# The directory must contain bbt.exe, ffmpeg.exe, ffprobe.exe, atracdenc.exe,
# atracdenc-aal.exe, and lossprint.exe beside each other, together with the shared FFmpeg DLLs
# and the MSVC runtime DLLs recorded in the toolchain lock. BBT environment
# overrides are cleared and PATH is restricted to the distribution plus Windows
# system directories so executable-relative discovery and bundled DLL resolution
# are exercised.

param(
    [string]$Dist = "dist"
)

$ErrorActionPreference = "Stop"
$Dist = (Resolve-Path $Dist).Path
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

$LockPath = Join-Path $RepoRoot "toolchain\toolchain.lock.json"
$Lock = Get-Content -Raw $LockPath | ConvertFrom-Json
$WinPlatform = $Lock.platforms.'windows-x86_64'
$DeckardVersion = $WinPlatform.ffmpeg_override.version ?? $Lock.ffmpeg.version
$FfmpegDlls = @($WinPlatform.ffmpeg_override.shared_libraries)
$RuntimeDlls = @($WinPlatform.msvc_runtime.libraries)

foreach ($tool in @("bbt.exe", "ffmpeg.exe", "ffprobe.exe", "atracdenc.exe", "atracdenc-aal.exe", "lossprint.exe", "bakbeat-netmd-driver.exe")) {
    $path = Join-Path $Dist $tool
    if (-not (Test-Path $path -PathType Leaf)) {
        throw "missing executable: $path"
    }
}

foreach ($dll in @($FfmpegDlls + $RuntimeDlls)) {
    $path = Join-Path $Dist $dll
    if (-not (Test-Path $path -PathType Leaf)) {
        throw "missing runtime DLL: $path"
    }
}

foreach ($required in @(
    "LICENSE", "THIRD-PARTY-LICENSES", "SOURCE-OFFER.md", "GPL-3.0.txt", "LGPL-2.1.txt",
    "LGPL-3.0.txt", "BBT-PCM-ANALYSIS-NOTICES.txt", "notices/lossprint/LICENSE", "notices/lossprint/THIRD-PARTY-NOTICES.txt", "notices/AtracDEnc-AAL/THIRD-PARTY-NOTICES.txt",
    "licenses/ffmpeg/THIRD-PARTY-LICENSES", "licenses/ffmpeg/BUILD_INFO.txt",
    "licenses/msvc/Redist.txt", "checksums.sha256", "sbom.cdx.json",
    "toolchain-verification.json", "relink/atracdenc-relink-kit.zip", "relink/RELINK.md",
    "bakbeat-netmd-driver-corresponding-source.zip", "LICENSE-bakbeat-netmd-driver-LGPL-3.0.txt"
)) {
    $path = Join-Path $Dist $required
    if (-not (Test-Path $path -PathType Leaf)) {
        throw "missing compliance file: $path"
    }
}
$sourceArchives = @(Get-ChildItem (Join-Path $Dist "SOURCE") -Filter "*.tar.gz" -File -ErrorAction SilentlyContinue)
if ($sourceArchives.Count -eq 0) {
    throw "missing corresponding source archive under $Dist\SOURCE"
}
if (-not (Select-String -Path (Join-Path $Dist "THIRD-PARTY-LICENSES") -Pattern "GPL-3.0-or-later" -Quiet)) {
    throw "THIRD-PARTY-LICENSES does not describe the GPL profile"
}
if (-not (Select-String -Path (Join-Path $Dist "THIRD-PARTY-LICENSES") -Pattern $DeckardVersion -SimpleMatch -Quiet)) {
    throw "THIRD-PARTY-LICENSES does not describe the locked Deckard FFmpeg build $DeckardVersion"
}
if (-not (Select-String -Path (Join-Path $Dist "licenses\ffmpeg\BUILD_INFO.txt") -Pattern "profile=BakBeat" -Quiet)) {
    throw "FFmpeg BUILD_INFO.txt does not describe the BakBeat profile"
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$netmdZip = [System.IO.Compression.ZipFile]::OpenRead((Join-Path $Dist "bakbeat-netmd-driver-corresponding-source.zip"))
try {
    $revEntry = $netmdZip.GetEntry("PINNED-LIBWDI-REVISION.txt")
    if (-not $revEntry) { throw "NetMD corresponding source is missing PINNED-LIBWDI-REVISION.txt" }
    $revReader = New-Object System.IO.StreamReader($revEntry.Open())
    try { $netmdRevision = $revReader.ReadToEnd().Trim() } finally { $revReader.Dispose() }
    if ($netmdRevision -ne $Lock.tools.libwdi.revision) {
        throw "NetMD corresponding source pins libwdi $netmdRevision, expected $($Lock.tools.libwdi.revision)"
    }
} finally {
    $netmdZip.Dispose()
}
Write-Host "NetMD helper corresponding source: ok"

# Verify every file in the distribution is covered by checksums.sha256.
$checksumPath = Join-Path $Dist "checksums.sha256"
$listed = @{}
foreach ($line in Get-Content $checksumPath) {
    if ($line -notmatch '^([0-9a-fA-F]{64})  (.+)$') {
        throw "malformed checksums.sha256 line: $line"
    }
    $expectedHash = $Matches[1].ToLowerInvariant()
    $relative = $Matches[2] -replace '/', '\'
    $file = Join-Path $Dist $relative
    if (-not (Test-Path $file -PathType Leaf)) {
        throw "checksummed file missing: $relative"
    }
    $actualHash = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant()
    if ($actualHash -ne $expectedHash) {
        throw "checksum mismatch: $relative"
    }
    $listed[$relative] = $expectedHash
}
$actualFiles = Get-ChildItem $Dist -Recurse -File | Where-Object { $_.Name -ne "checksums.sha256" } | ForEach-Object {
    $_.FullName.Substring($Dist.Length + 1)
}
foreach ($relative in $actualFiles) {
    if (-not $listed.ContainsKey($relative)) {
        throw "file not listed in checksums.sha256: $relative"
    }
}
Write-Host "checksums: ok ($($listed.Count) files)"

Remove-Item Env:BBT_FFMPEG_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_FFPROBE_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_ATRACDENC_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_ATRACENC_PATH -ErrorAction SilentlyContinue
Remove-Item Env:BBT_ATRACDENC_AAL_PATH -ErrorAction SilentlyContinue

$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("bbt-packaged-smoke-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Work | Out-Null
New-Item -ItemType Directory -Path (Join-Path $Work "out") | Out-Null

function New-TestWav {
    param(
        [string]$Path,
        [int]$Bits,
        [int]$SampleRate = 44100,
        [int]$Channels = 2,
        [double]$Seconds = 1.0
    )
    $frames = [int]($SampleRate * $Seconds)
    $bytesPerSample = [int]($Bits / 8)
    $dataSize = $frames * $Channels * $bytesPerSample
    $data = New-Object byte[] $dataSize
    $offset = 0
    for ($i = 0; $i -lt $frames; $i++) {
        $value = [Math]::Sin(2.0 * [Math]::PI * 440.0 * $i / $SampleRate)
        for ($ch = 0; $ch -lt $Channels; $ch++) {
            if ($Bits -eq 16) {
                $sample = [int16]([Math]::Round(12000.0 * $value))
                $data[$offset] = [byte]($sample -band 0xFF)
                $data[$offset + 1] = [byte](($sample -shr 8) -band 0xFF)
                $offset += 2
            } else {
                $sample = [int]([Math]::Round(2000000.0 * $value))
                $data[$offset] = [byte]($sample -band 0xFF)
                $data[$offset + 1] = [byte](($sample -shr 8) -band 0xFF)
                $data[$offset + 2] = [byte](($sample -shr 16) -band 0xFF)
                $offset += 3
            }
        }
    }
    $byteRate = $SampleRate * $Channels * $bytesPerSample
    $blockAlign = $Channels * $bytesPerSample
    $fmtChunk = [byte[]]@(
        0x66, 0x6D, 0x74, 0x20, 0x10, 0x00, 0x00, 0x00,
        0x01, 0x00, [byte]$Channels, 0x00,
        [byte]($SampleRate -band 0xFF), [byte](($SampleRate -shr 8) -band 0xFF),
        [byte](($SampleRate -shr 16) -band 0xFF), [byte](($SampleRate -shr 24) -band 0xFF),
        [byte]($byteRate -band 0xFF), [byte](($byteRate -shr 8) -band 0xFF),
        [byte](($byteRate -shr 16) -band 0xFF), [byte](($byteRate -shr 24) -band 0xFF),
        [byte]$blockAlign, 0x00, [byte]$Bits, 0x00
    )
    $riffSize = 4 + $fmtChunk.Length + 8 + $dataSize
    $header = [byte[]]@(
        0x52, 0x49, 0x46, 0x46,
        [byte]($riffSize -band 0xFF), [byte](($riffSize -shr 8) -band 0xFF),
        [byte](($riffSize -shr 16) -band 0xFF), [byte](($riffSize -shr 24) -band 0xFF),
        0x57, 0x41, 0x56, 0x45
    )
    $dataHeader = [byte[]]@(
        0x64, 0x61, 0x74, 0x61,
        [byte]($dataSize -band 0xFF), [byte](($dataSize -shr 8) -band 0xFF),
        [byte](($dataSize -shr 16) -band 0xFF), [byte](($dataSize -shr 24) -band 0xFF)
    )
    $stream = [System.IO.File]::Create($Path)
    try {
        $stream.Write($header, 0, $header.Length)
        $stream.Write($fmtChunk, 0, $fmtChunk.Length)
        $stream.Write($dataHeader, 0, $dataHeader.Length)
        $stream.Write($data, 0, $data.Length)
    } finally {
        $stream.Dispose()
    }
}

function New-TestYuv {
    param(
        [string]$Path,
        [int]$Width = 64,
        [int]$Height = 64,
        [int]$Frames = 10
    )
    $ySize = $Width * $Height
    $uvSize = [int](($Width / 2) * ($Height / 2))
    $frameSize = $ySize + 2 * $uvSize
    $data = New-Object byte[] ($frameSize * $Frames)
    for ($f = 0; $f -lt $Frames; $f++) {
        $base = $f * $frameSize
        for ($y = 0; $y -lt $Height; $y++) {
            for ($x = 0; $x -lt $Width; $x++) {
                $data[$base + $y * $Width + $x] = [byte](($x * 4 + $y * 2 + $f * 8) % 256)
            }
        }
        $uvBase = $base + $ySize
        for ($i = 0; $i -lt $uvSize; $i++) {
            $data[$uvBase + $i] = [byte](128 + (($i + $f * 3) % 32))
            $data[$uvBase + $uvSize + $i] = [byte](128 - (($i + $f * 5) % 32))
        }
    }
    [System.IO.File]::WriteAllBytes($Path, $data)
}

function Get-WavDataHash {
    param([string]$Path)
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 12 -or
        [Text.Encoding]::ASCII.GetString($bytes, 0, 4) -ne "RIFF" -or
        [Text.Encoding]::ASCII.GetString($bytes, 8, 4) -ne "WAVE") {
        throw "not a WAV file: $Path"
    }
    $pos = 12
    while ($pos + 8 -le $bytes.Length) {
        $id = [Text.Encoding]::ASCII.GetString($bytes, $pos, 4)
        $size = [BitConverter]::ToUInt32($bytes, $pos + 4)
        $dataStart = $pos + 8
        if ($id -eq "data") {
            $sha = [System.Security.Cryptography.SHA256]::Create()
            try {
                return [BitConverter]::ToString($sha.ComputeHash($bytes, $dataStart, [int]$size)).Replace("-", "").ToLowerInvariant()
            } finally {
                $sha.Dispose()
            }
        }
        $pos = $dataStart + $size + ($size % 2)
    }
    throw "no data chunk in WAV file: $Path"
}

$OldPath = $env:PATH
try {
    Write-Host "=== packaged distribution smoke ==="
    Write-Host "dist: $Dist"
    Write-Host "host: $([Environment]::OSVersion.VersionString) $env:PROCESSOR_ARCHITECTURE"
    $revision = try { (git -C $RepoRoot rev-parse HEAD) } catch { "unavailable" }
    Write-Host "source revision: $revision"

    foreach ($tool in @("bbt.exe", "ffmpeg.exe", "ffprobe.exe", "atracdenc.exe", "atracdenc-aal.exe", "lossprint.exe")) {
        $path = Join-Path $Dist $tool
        $hash = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()
        Write-Host "${tool}: $path"
        Write-Host "${tool} sha256: $hash"
    }
    foreach ($dll in @($FfmpegDlls + $RuntimeDlls)) {
        $path = Join-Path $Dist $dll
        $hash = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()
        Write-Host "${dll} sha256: $hash"
    }

    # Restrict PATH to the distribution and Windows system directories. This
    # proves the bundled FFmpeg DLLs and MSVC runtime DLLs resolve from the
    # distribution rather than an ambient developer installation.
    $env:PATH = "$Dist;$env:SystemRoot\System32;$env:SystemRoot"
    Write-Host "restricted PATH: $env:PATH"

    & (Join-Path $Dist "bbt.exe") --version
    if ($LASTEXITCODE -ne 0) { throw "bbt --version failed with restricted PATH" }
    $ffmpegVersion = & (Join-Path $Dist "ffmpeg.exe") -hide_banner -version
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg -version failed with restricted PATH" }
    if ($ffmpegVersion[0] -notmatch ('^ffmpeg version ' + [regex]::Escape($DeckardVersion) + '(?:\s|$)')) {
        throw "FFmpeg does not report the locked Deckard version $DeckardVersion"
    }
    $ffmpegVersion | Select-Object -First 6
    $ffprobeVersion = & (Join-Path $Dist "ffprobe.exe") -hide_banner -version
    if ($LASTEXITCODE -ne 0) { throw "ffprobe -version failed with restricted PATH" }
    if ($ffprobeVersion[0] -notmatch ('^ffprobe version ' + [regex]::Escape($DeckardVersion) + '(?:\s|$)')) {
        throw "FFprobe does not report the locked Deckard version $DeckardVersion"
    }
    $ffprobeVersion | Select-Object -First 2
    $atracdencHelp = & (Join-Path $Dist "atracdenc.exe") -h
    if ($LASTEXITCODE -ne 0) { throw "atracdenc -h failed with restricted PATH" }
    $atracdencHelp | Select-Object -First 3
    & (Join-Path $Dist "atracdenc-aal.exe") --version
    if ($LASTEXITCODE -ne 0) { throw "atracdenc-aal --version failed with restricted PATH" }
    Write-Host "runtime dependency resolution (bundled DLLs, restricted PATH): ok"

    $rawYuv = Join-Path $Work "fixture.yuv"
    New-TestYuv -Path $rawYuv -Width 64 -Height 64 -Frames 10

    $x264 = Join-Path $Work "x264.mp4"
    $x265 = Join-Path $Work "x265.mp4"
    $xvid = Join-Path $Work "xvid.avi"
    $av1 = Join-Path $Work "av1.ivf"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f rawvideo -pix_fmt yuv420p -s 64x64 -r 10 -i $rawYuv -frames:v 1 -c:v libx264 -preset ultrafast -pix_fmt yuv420p $x264
    if ($LASTEXITCODE -ne 0) { throw "libx264 functional encode failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f rawvideo -pix_fmt yuv420p -s 64x64 -r 10 -i $rawYuv -frames:v 1 -c:v libx265 -preset ultrafast -x265-params log-level=error -pix_fmt yuv420p $x265
    if ($LASTEXITCODE -ne 0) { throw "libx265 functional encode failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f rawvideo -pix_fmt yuv420p -s 64x64 -r 10 -i $rawYuv -frames:v 1 -c:v libxvid -q:v 5 $xvid
    if ($LASTEXITCODE -ne 0) { throw "libxvid functional encode failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f rawvideo -pix_fmt yuv420p -s 64x64 -r 10 -i $rawYuv -frames:v 1 -c:v libaom-av1 -cpu-used 8 -crf 40 -f ivf $av1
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

    $wav16 = Join-Path $Work "source16.wav"
    $wav24 = Join-Path $Work "source24.wav"
    New-TestWav -Path $wav16 -Bits 16 -Seconds 1.0
    New-TestWav -Path $wav24 -Bits 24 -Seconds 1.0
    $source = Join-Path $Work "source.flac"
    $wma = Join-Path $Work "source.wma"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -i $wav24 -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 $source
    if ($LASTEXITCODE -ne 0) { throw "fixture flac generation failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -i $source -ac 2 -c:a wmav2 -b:a 128k $wma
    if ($LASTEXITCODE -ne 0) { throw "fixture wma generation failed" }

    $padding = Join-Path $Work "padding.flac"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -stream_loop 2 -i $wav16 -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 $padding
    if ($LASTEXITCODE -ne 0) { throw "padded FLAC generation failed" }
    $authOutput = & (Join-Path $Dist "bbt.exe") analyze-audio $padding
    if ($LASTEXITCODE -ne 0) { throw "standalone audio analysis failed" }
    $auth = $authOutput | ConvertFrom-Json
    if ($auth.expanded_pcm_bit_depth.status -ne "evidence_detected" -or
        $auth.expanded_pcm_bit_depth.evidence.exact_effective_bits -ne 16 -or
        $auth.engines.lossprint.installation -ne "bundled" -or
        $null -eq $auth.prior_lossy_encoding.evidence.transcode_probability) {
        throw "unexpected PCM padding evidence: $authOutput"
    }
    Write-Host "standalone PCM padding and bundled lossprint: ok"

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

    # ATRAC3plus through bbt and the bundled atracdenc.
    $atrac3pDir = Join-Path $Work "atrac3p"
    New-Item -ItemType Directory -Path $atrac3pDir | Out-Null
    $atrac3pOut = Join-Path $atrac3pDir "track.oma"
    $atrac3pManifest = Join-Path $Work "atrac3p.json"
    & (Join-Path $Dist "bbt.exe") transcode $source --no-skip --codec atrac3p `
        --output $atrac3pDir --output-file $atrac3pOut --manifest $atrac3pManifest
    if ($LASTEXITCODE -ne 0) { throw "ATRAC3plus encode failed" }
    $atrac3pManifestJson = Get-Content -Raw $atrac3pManifest | ConvertFrom-Json
    $atrac3pParams = $atrac3pManifestJson.graph.nodes[0].params
    $atrac3pArtifact = $atrac3pManifestJson.artifacts[0]
    if ($atrac3pParams.audio_codec -ne "atrac3p") { throw "ATRAC3plus codec: $($atrac3pParams.audio_codec)" }
    if ($atrac3pParams.container -ne "oma") { throw "ATRAC3plus container: $($atrac3pParams.container)" }
    if ($atrac3pArtifact.status.type -ne "success") { throw "ATRAC3plus artifact status: $($atrac3pArtifact.status)" }
    if (-not (Test-Path $atrac3pOut -PathType Leaf)) { throw "ATRAC3plus output missing: $atrac3pOut" }
    $atrac3pBytes = [System.IO.File]::ReadAllBytes($atrac3pOut)
    if ($atrac3pBytes.Length -le 16) { throw "ATRAC3plus output is empty: $($atrac3pBytes.Length) bytes" }
    if ([Text.Encoding]::ASCII.GetString($atrac3pBytes, 0, 3) -ne "EA3") { throw "ATRAC3plus output does not have an OMA (EA3) header" }
    Write-Host "ATRAC3plus encode: ok ($($atrac3pBytes.Length) bytes, OMA EA3 header)"

    # Test lossy ATRAC decoding in the packaged BBT, with its own bundled tools.
    $atrac3Dir = Join-Path $Work "atrac3"
    New-Item -ItemType Directory -Path $atrac3Dir | Out-Null
    $atrac3Out = Join-Path $atrac3Dir "track.oma"
    & (Join-Path $Dist "bbt.exe") transcode $source --no-skip --codec atrac3 `
        --container oma --extension oma --output $atrac3Dir --output-file $atrac3Out `
        --manifest (Join-Path $Work "atrac3.json")
    if ($LASTEXITCODE -ne 0) { throw "ATRAC3 encode failed" }

    foreach ($inputAudio in @(
        @{ Name = "atrac3"; Path = $atrac3Out },
        @{ Name = "atrac3p"; Path = $atrac3pOut }
    )) {
        $facts = & (Join-Path $Dist "bbt.exe") probe --json $inputAudio.Path | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0 -or $facts.codec -ne $inputAudio.Name -or $facts.detected_container -ne "oma") {
            throw "$($inputAudio.Name) probe failed to identify the audio stream"
        }
        foreach ($targetCodec in @("flac", "mp3")) {
            $decodedDir = Join-Path $Work "$($inputAudio.Name)-$targetCodec"
            $decoded = Join-Path $decodedDir "track.$targetCodec"
            & (Join-Path $Dist "bbt.exe") transcode $inputAudio.Path --no-skip --audio-only `
                --codec $targetCodec --output $decodedDir --output-file $decoded `
                --manifest (Join-Path $Work "$($inputAudio.Name)-$targetCodec.json")
            if ($LASTEXITCODE -ne 0) { throw "$($inputAudio.Name) to $targetCodec failed" }
            $decodedFacts = & (Join-Path $Dist "bbt.exe") probe --json $decoded | ConvertFrom-Json
            if ($LASTEXITCODE -ne 0 -or $decodedFacts.codec -ne $targetCodec `
                -or $decodedFacts.sample_rate_hz -ne 44100 -or $decodedFacts.channels -ne 2 `
                -or $decodedFacts.duration_secs -le 0) {
                throw "$($inputAudio.Name) decoded $targetCodec output did not verify"
            }
        }
    }
    Write-Host "ATRAC3 and ATRAC3plus decoding to FLAC and MP3: ok"

    # Video transcode through bbt (H.264/AAC MP4).
    $videoSrc = Join-Path $Work "video_src.mp4"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -f rawvideo -pix_fmt yuv420p -s 64x64 -r 10 -i $rawYuv `
        -i $source -shortest -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -b:a 64k $videoSrc
    if ($LASTEXITCODE -ne 0) { throw "video fixture generation failed" }
    $videoOutDir = Join-Path $Work "video_out"
    New-Item -ItemType Directory -Path $videoOutDir | Out-Null
    $videoOut = Join-Path $videoOutDir "video.mp4"
    $videoManifest = Join-Path $Work "video.json"
    & (Join-Path $Dist "bbt.exe") transcode $videoSrc --media video `
        --video-codec h264 --video-bitrate 300 --width 64 --height 64 --frame-rate 10 --pixel-format yuv420p `
        --codec aac --bitrate 64 --container mp4 --extension mp4 `
        --output $videoOutDir --output-file $videoOut --manifest $videoManifest --no-skip
    if ($LASTEXITCODE -ne 0) { throw "video transcode failed" }
    $videoManifestJson = Get-Content -Raw $videoManifest | ConvertFrom-Json
    if ($videoManifestJson.artifacts[0].status.type -ne "success") { throw "video transcode status: $($videoManifestJson.artifacts[0].status)" }
    $videoCodec = (& (Join-Path $Dist "ffprobe.exe") -v error -select_streams v:0 -show_entries "stream=codec_name" -of "csv=p=0" $videoOut | Out-String).Trim()
    $audioCodec = (& (Join-Path $Dist "ffprobe.exe") -v error -select_streams a:0 -show_entries "stream=codec_name" -of "csv=p=0" $videoOut | Out-String).Trim()
    if ($videoCodec -ne "h264") { throw "video codec mismatch: $videoCodec" }
    if ($audioCodec -ne "aac") { throw "video audio codec mismatch: $audioCodec" }
    Write-Host "video transcode (H.264/AAC MP4): ok"

    # AAL round trip: the decoded samples must equal the encoder's input.
    $lossless = Join-Path $Work "out\lossless.oma"
    $restored = Join-Path $Work "out\restored.wav"
    & (Join-Path $Dist "bbt.exe") transcode $source --no-skip --codec aalp --bit-depth 16 `
        --output (Join-Path $Work "out") --output-file $lossless --manifest (Join-Path $Work "aal.json")
    if ($LASTEXITCODE -ne 0) { throw "AAL encode failed" }
    & (Join-Path $Dist "bbt.exe") transcode $lossless --codec wav `
        --output (Join-Path $Work "out") --output-file $restored --manifest (Join-Path $Work "aal-decode.json")
    if ($LASTEXITCODE -ne 0) { throw "AAL decode failed" }
    $expectedWav = Join-Path $Work "expected.wav"
    $restoredWav = Join-Path $Work "restored.wav"
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -i $source -c:a pcm_s16le $expectedWav
    if ($LASTEXITCODE -ne 0) { throw "expected PCM decode failed" }
    & (Join-Path $Dist "ffmpeg.exe") -v error -y -i $restored -c:a pcm_s16le $restoredWav
    if ($LASTEXITCODE -ne 0) { throw "restored PCM decode failed" }
    if ((Get-WavDataHash $expectedWav) -ne (Get-WavDataHash $restoredWav)) { throw "AAL round trip is not bit-exact" }
    Write-Host "AAL lossless round trip: ok"

    Write-Host "=== packaged distribution smoke passed ==="
}
finally {
    $env:PATH = $OldPath
    Remove-Item -Recurse -Force $Work -ErrorAction SilentlyContinue
}
