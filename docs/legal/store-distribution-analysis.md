# Store Distribution Analysis

This analysis is based on the license texts in `licenses/`, the GNU GPL FAQ,
Apple App Review Guidelines, and Microsoft Store Policies. It identifies
specific conflicts and technical alternatives. It is not a substitute for a
legal opinion, but it is not a requirement for an attorney to approve a direct
distribution.

## Apple Mac App Store — not a distribution channel

Established product decision: neither BakBeatMac nor BakBeatSyncMac is
distributed through the Mac App Store. Apple sandbox restrictions make that
channel unsuitable. Both macOS applications use direct Developer ID-signed and
notarized distribution.

Consequently there is no Mac App Store profile, no separate LGPL/native macOS
toolchain, and no Mac App Store license decision in this incident. The full GPL
standalone executable toolchain remains in use for direct macOS distribution.

Historical App Store feasibility analysis remains in the BakBeatMac repository
as background only; it is not a current distribution requirement.

## Microsoft Store

The Microsoft Store Policies reviewed do not contain a general prohibition on
GPL or other open-source components. The relevant requirements are packaged,
testable, secure products and truthful capability/representation. A packaged
desktop app can carry a separate GPL executable and the compliance materials.

**Specific requirement:** the MSIX/publish output must include the GPL text,
notices, source offer, and corresponding-source location; the app must not add
restrictions to the GPL-covered executable beyond those permitted by GPLv3.
The source offer must remain available after the Store listing, either bundled
or through a stable BBT source release URL.

**Conclusion:** Windows Store distribution of the full profile is technically
viable if the source offer and notices are included and the packaged app passes
the same gates as direct distribution. It is not blocked by a Store policy
found in the reviewed terms.

## Implementation status

- Direct macOS: full GPL profile, Developer ID signing and notarization.
- Direct Windows/Linux: full GPL profile.
- Microsoft Store: full profile is technically viable under the reviewed
  policies; Store package validation remains required.
- Mac App Store: not a distribution channel. No separate toolchain is planned.
