# Toolchain Licensing Requirements

This document separates explicit license text from interpretation and from
decisions that require owner approval. It is an engineering compliance record,
not a legal opinion.

Primary texts are vendored under `licenses/` and are also available from the
Free Software Foundation and Mozilla:

- GPL-3.0: https://www.gnu.org/licenses/gpl-3.0.txt
- LGPL-2.1: https://www.gnu.org/licenses/lgpl-2.1.txt
- LGPL-3.0: https://www.gnu.org/licenses/lgpl-3.0.txt
- MPL-2.0: https://www.mozilla.org/MPL/2.0/
- GNU license FAQ: https://www.gnu.org/licenses/gpl-faq.html
- FFmpeg legal page: https://ffmpeg.org/legal.html
- Apple App Review Guidelines, 2.4.5: https://developer.apple.com/app-store/review/guidelines/
- Microsoft Store Policies: https://learn.microsoft.com/windows/apps/publish/store-policies

## 1. GPL-3.0-or-later FFmpeg/ffprobe

The full profile FFmpeg binary reports GPL version 3 or later because it is
built with `--enable-gpl` and `--enable-version3`, and links GPL components
including x264 and Xvid.

### Explicit requirements

- GPL-3.0 section 4: conveying verbatim copies requires conspicuous copyright
  notices, license notices, and a copy of the license.
- Section 5: conveying modified source versions requires prominent modification
  notices and licensing of the whole work under GPL-3.0.
- Section 6: conveying object code requires corresponding source by one of the
  permitted methods, including accompanying source, a written offer, or a
  network server. The source must be the preferred form for modification.
- Section 6 also addresses Installation Information for covered works in User
  Products. Whether a desktop application or a store-distributed app is a User
  Product requires a product-specific analysis.
- Section 8: violation terminates the license, but provides conditional
  reinstatement when the violation is cured and certain conditions are met.
- Section 10: recipients may not be prohibited from exercising GPL rights.
- Section 11: patent licenses are addressed by the GPL; patent licensing for
  codecs is a separate issue from copyright licensing.
- FFmpeg's own legal page states that GPL builds are GPL, that `--enable-nonfree`
  builds are not redistributable, and that compliance is the distributor's
  responsibility.

### Engineering interpretation

- FFmpeg is a separate executable. The applications do not link Libav and do not
  include FFmpeg headers or libraries. This is the architecture to preserve.
- Separate executables do not, by themselves, answer every GPL question. The
  corresponding-source, notice, modification, and anti-restriction obligations
  must still be met for the FFmpeg binary and its GPL components.
- The exact FFmpeg source, configure line, patches, dependency sources, and
  build scripts must be available for the distributed binary. A generic
  upstream link is not a complete corresponding-source package.

### Distribution decision

The full GPL profile is used for direct macOS Developer ID distribution and for
direct Windows/Linux distribution. The Mac App Store is not a distribution
channel for BakBeatMac or BakBeatSyncMac. Microsoft Store compatibility is
retained and analyzed in `docs/legal/store-distribution-analysis.md`.

- Historical cure/notice/source publication remains a remediation step; no
  historical asset has been withdrawn.

## 2. LGPL-2.1 atracdenc and libsndfile

atracdenc is LGPL-2.1. The macOS atracdenc binary statically links libsndfile
1.2.2, which is also LGPL-2.1-or-later. The Windows binary uses the same
atracdenc source and a separately built libsndfile.

### Explicit requirements

- LGPL-2.1 section 6: a work that uses the library may be distributed under
  terms of the distributor's choice if it is a work that uses the library, but
  the distributor must allow modification and reverse engineering for debugging
  and must provide the library source and relinking materials.
- Static linking requires providing the application object code and/or other
  materials necessary to relink with a modified library, or an equivalent
  permitted mechanism. The bundled source archive must include the atracdenc
  and libsndfile sources, build scripts, and configuration.
- LGPL-2.1 section 6 also requires notice and a copy of the license.

### Engineering interpretation

- atracdenc and libsndfile are separate executables from bbt and the apps, but
  libsndfile is statically linked into atracdenc. The atracdenc distribution
  therefore needs libsndfile source and relinking materials, not merely an
  atracdenc repository link.
- The previous notice said atracdenc was LGPL-3.0. The upstream LICENSE is
  LGPL-2.1. The notice has been corrected to the actual upstream text.

### Distribution note

- The relinking package must accompany direct macOS/Windows/Linux distributions
  and any Microsoft Store package. The Mac App Store is not a distribution
  channel.

## 3. MPL-2.0 bbt

### Explicit requirements

- MPL-2.0 is file-level copyleft. Source files modified by BakBeat must remain
  available under MPL-2.0, and the license and notices must accompany the
  binary. Larger works may be distributed under other terms.
- The public BBT repository is the source location for the MPL-2.0 code.

### Engineering interpretation

- Keeping the BBT source public and shipping the MPL-2.0 text satisfies the
  source-availability path for the BBT code itself. Third-party components have
  their own obligations.

## 4. Distribution channels, signing, and store terms

### Established distribution decisions

- BakBeatMac and BakBeatSyncMac are distributed directly, Developer ID-signed
  and notarized. They are not distributed through the Mac App Store.
- BakBeatSyncWin retains direct distribution and Microsoft Store support.
- BBT and all applications retain the full GPL standalone executable toolchain.
  No separate LGPL/native-framework macOS toolchain is planned.

### Explicit requirements

- Developer ID signing and notarization must not add restrictions to the GPL
  executable beyond those permitted by GPL-3.0 section 10. The corresponding
  source and notices must accompany each direct distribution.
- Microsoft Store policies impose certification, packaging, and content
  requirements, including requirements about code that is downloaded or
  executed.
- Store DRM, signing, and EULA terms can impose restrictions that interact with
  GPL-3.0 section 6 and section 10 and LGPL relinking requirements.

### Engineering interpretation

- Microsoft Store distribution is not resolved by a successful package build.
  The full GPL profile must be evaluated against the actual Store terms and
  packaged with notices and source offer.
- No Mac App Store profile or reduced macOS toolchain is required.

### Decision remaining

- Approve publication of the prepared Microsoft Store package after its
  validation run completes, and approve the EULA terms if any restriction on the
  GPL executable would otherwise be introduced.

## 5. Codec patents are separate from copyright licenses

GPL/LGPL/MPL compliance does not grant patent rights for codecs such as H.264,
HEVC, MP3, or AAC. Patent licensing and royalty obligations are a separate
question. This record does not claim that open-source copyright compliance
resolves patent licensing.

## 6. Historical distributions

GPL-3.0 section 8 permits conditional reinstatement after a violation is cured.
LGPL-2.1 has its own termination and cure structure. Historical binaries were
distributed under notices that described LGPL while the macOS FFmpeg binaries
were GPL. The exact historical source for some prebuilt binaries and for
atracdenc/libsndfile builds is not proven by BBT records.

### Owner decision

- Approve corrective releases, notices, and source publication for historical
  distributions.
- Approve or reject withdrawal/replacement of historical assets.
- Approve any cure communication after the exact missing material is documented.
