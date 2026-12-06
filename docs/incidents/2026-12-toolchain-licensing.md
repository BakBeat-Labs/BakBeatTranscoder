# 2026-12 Toolchain Licensing and Distribution Remediation

Status: implementation in progress. This is the consolidated incident record.
No legal conclusion is asserted here.

## Authoritative policy

The full toolchain profile is `full-gpl`: FFmpeg/ffprobe are GPL-3.0-or-later,
built with `--enable-gpl`, `--enable-version3`, `--enable-libx264`,
`--enable-libx265`, and `--enable-libxvid`, without `--enable-nonfree`.
FFmpeg is a separate executable. The applications do not link FFmpeg/Libav.

## Findings and corrective actions

| Finding | Affected products/releases | Requirement | Corrective action | Verification | Status |
|---|---|---|---|---|---|
| macOS/BBT FFmpeg was GPL but notices said LGPL | BBT v1.1.0, v1.2.5, v1.3.1; BakBeatMac v1.0.0-v1.14.0; SyncMac | Accurate license/notice/source | Generated notices from locked manifest; added GPL text and source offer; pinned source inputs | `verify_toolchain.py` checks `ffmpeg -L`; generated `THIRD-PARTY-LICENSES` | Implemented |
| macOS FFmpeg lacked libx265 | BBT/macOS, BakBeatMac, SyncMac | Preserve HEVC | Added BBT-owned patch enabling `--enable-libx265`; manifest requires it | macOS run 47692001348 passed build, locked-toolchain validation, strict distribution tests, compliance, and packaged smoke | Implemented; verified |
| Windows FFmpeg disabled x264/x265/xvid | BBT Windows, SyncWin | Preserve H.264/HEVC/Xvid | Replaced latest LGPL download with pinned BtbN 8.1 GPL archive + SHA-256 | Windows run 47692003717 passed build, functional encoder smoke, compliance, and source generation | Implemented; verified |
| BBT advertised static codec capabilities | All BBT callers | Runtime-accurate capabilities | FFmpeg adapter now parses `-encoders`; all codec availability checks use actual encoder names; Vorbis prefers libvorbis and falls back to native vorbis | `cargo test --locked --bins` (93 passed) | Implemented |
| atracdenc/libsndfile unpinned and mislicensed | macOS/Windows/BBT/Sync | Exact source and LGPL obligations | Pinned atracdenc 0.2.3+cb170709 and libsndfile 1.2.2; manifest records LGPL-2.1; source bundle includes both | Linux run 47689514196 and Windows run 47692003717 passed | Implemented; verified |
| Downstream apps carried unverified binaries | BakBeatMac, SyncMac, SyncWin | Hash/capability/compliance checks | Central manifest and downstream verification requirements added | Downstream integration pending | In progress |
| Historical releases lack corresponding source | v1.1.0/v1.2.5/v1.3.1; BakBeat tags; Sync current | Historical source/notices/cure | Historical inventory and source recovery documented; release withdrawal not authorized | See historical section | Owner decision required |
| Store channels may conflict with GPL/full profile | Mac App Store, Microsoft Store | Channel-specific terms | Direct full-GPL profile implemented; store profile/terms unresolved | Owner/legal decision required | Blocked on owner decision |

## Historical binary inventory

- BBT v1.1.0 macOS ffmpeg: SHA-256 `b9dcd1b100aef6ae34db03aa9753a96abeb99ea4c74bd8833f842c4b98456eed`, GPL3 flags, x86_64 evermeet source.
- BBT v1.2.5 macOS ffmpeg: SHA-256 `e783f0dc0e08aa5319988eb8450100d53ae6c291605e9346371e9ed5f0ff6529`, FFmpeg 8.1 GPL3, no libxvid.
- BBT v1.3.1 macOS ffmpeg: SHA-256 `0e21e3874e54f398294666a4c715c550e88e26caac4b4494f5dbf699218a583e`, FFmpeg 8.1 GPL3 with libxvid.
- BakBeatMac v1.0.0/v1.7.5: old ffmpeg `e783...`; atracdenc `c61c85...`.
- BakBeatMac v1.10.1-v1.14.0 and current: ffmpeg `0e21...`; atracdenc `325665...`.
- SyncMac current: same `0e21...` / `325665...`.
- SyncWin current: ffmpeg `deccc5939b2238679dc46efa9fafb9ca897e0752c7968dfc0a0029b4a0cfc29d`, FFmpeg N-129461-ga2c031c450-20261202 LGPL3 with x264/x265/xvid disabled; atracdenc `ff276d...`.

Exact historical dependency commits for old prebuilt binaries and atracdenc/libsndfile builds are not proven by BBT records. Do not describe date-based candidates as verified provenance.

## Owner decisions still required

1. Whether to approve the full GPL profile for Mac App Store and Microsoft Store submissions, or authorize a separate reduced store profile.
2. Whether to publish corrective releases, notices, or source offers for historical distributions.
3. Whether to withdraw or replace historical assets (not done without approval).
4. Legal review of store terms, EULAs, and corresponding-source language where the technical record is complete but the terms are not dispositive.

## Build evidence

- Linux full toolchain, run `47689514196`: passed strict distribution validation, packaged smoke, compliance generation, and source generation.
  - ffmpeg `783511ae71511d5559dafcd6f14ae1b7153372afe4f56d2643948c5c2bf4c0bc`
  - atracdenc `4d3afe52a170648ee88b7a835ff0006fa7a0de60d0f5cb5b2be4056ecd700f82`
  - bbt `7946f5732f082e9b749bb99c6859ee097e3c9ad309c4873c72bcfb6454f76ce8`
- Windows full toolchain, run `47692003717`: passed build, functional x264/x265/xvid smoke, compliance, and source generation.
  - ffmpeg `ffbc63d7221c7965ee88e88107823cec2f52176ae7d3cf152a82bcd9b18a5276`
  - atracdenc `9bb85b437e859302006131fdc4f42f1e5855f38636bdc0ecf790797a14535ca9`
  - bbt `09b0a7e268d5653e73f75776f4156d488fcfdee460432ccc1fe86482993f4119`
- Final macOS corresponding-source bundle generated locally from `c99e06c`:
  - `bbt-toolchain-full-gpl-macos-arm64-SOURCE.tar.gz`
  - SHA-256 `8605467e8cefeb0f5d82b64a60a97b751fbff60e13566d589c724ec0b810f3a5`
- Downstream SyncWin branch `remediation/toolchain-licensing` commit `e67c570` carries the final verified Windows tools and generated compliance materials.

## Final verified artifacts

- Final matrix commit: `c99e06c586b9d6edac5706b5ea95f3f0f7a6e022`
- Test Build run `47692001348`: macOS and Linux both passed.
- Windows Build run `47692003717`: passed.
- macOS binaries from run `47692001348`:
  - ffmpeg `395dadfbbcc181f5efc6c9602e7e7315f2405ed8a852f1348e3ff719e92a7365`
  - ffprobe `25067a20238dfc8645bf4f609a1b4e0501532f4c9b8894b789ccf851e034d7bc`
  - atracdenc `f51729e6c1a4b9104612eaf9b44506d218e492aa779f46af1160407a6c4b40cd`
  - bbt `288d72b5a58944fffab176354dceaeeabaac70ca15c48b63b5e5425467954f99`
- Downstream remediation branches:
  - BakBeatMac `remediation/toolchain-licensing` at `7ec34b7e`
  - BakBeatSyncMac `remediation/toolchain-licensing` at `5962b50`
  - BakBeatSyncWin `remediation/toolchain-licensing` at `55effef`

## Remaining execution gaps

- Final BakBeatMac DMG, BakBeatSyncMac app bundle, and BakBeatSyncWin MSIX/publish artifact were not built in this environment. Their packaging/signing paths now call the verification gate, but final artifact inspection still needs to run in the respective macOS/Windows build environments.
- Store-channel approval remains an owner decision; the full-GPL profile is implemented for direct distributions.

## Explicit capability limitation

- `libaom-av1` is optional in the lock manifest. The current macOS fork does not build libaom, so runtime capability reporting now truthfully reports AV1 as unavailable on macOS; Windows and Linux GPL builds include AV1. The code mapping and platform support were not removed. Adding libaom to the macOS source build or accepting the platform difference requires an owner decision and a new verified build.
