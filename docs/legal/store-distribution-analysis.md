# Store Distribution Analysis

This analysis is based on the license texts in `licenses/`, the GNU GPL FAQ,
Apple App Review Guidelines, and Microsoft Store Policies. It identifies
specific conflicts and technical alternatives. It is not a substitute for a
legal opinion, but it is not a requirement for an attorney to approve a direct
distribution.

## Apple Mac App Store

Relevant Apple terms (App Review Guidelines 2.4.5):

- 2.4.5(i): the app must be appropriately sandboxed.
- 2.4.5(ii): it must be packaged through Xcode, be self-contained, single-app
  installation bundle, and must not install code or resources in shared
  locations.
- 2.4.5(iv): the app may not download or install standalone apps, kexts,
  additional code, or resources to add functionality or significantly change
  the app after review.

Relevant GPLv3 terms:

- Section 6: object-code conveyance requires corresponding source and, for a
  User Product, Installation Information.
- Section 10: recipients may not be prohibited from exercising GPL rights.
- GNU GPL FAQ on DRM: GPLv3 permits DRM, but section 3 means the DRM is not an
  effective technological protection measure against distribution of modified
  covered software.

**Specific conflict:** the full GPL FFmpeg is a separate executable inside the
submitted app. Apple's DRM/signing/EULA wrapper can restrict replacement or
modification of that executable, which is in tension with GPLv3 section 10 and
the source/installation rights. The self-contained/no-download rule also
prevents solving this by downloading FFmpeg after installation.

**Technically viable solution:** the Mac App Store profile must not rely on a
GPL FFmpeg executable. Use an LGPL/non-GPL FFmpeg profile with native
frameworks or permissively licensed encoders, and runtime capability detection
that truthfully reports what is available. The existing direct Developer ID
distribution keeps the full GPL profile. This preserves the store channel and
the direct channel without changing the application license.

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

- Direct macOS/Windows/Linux: full GPL profile implemented and validated.
- Mac App Store: a separate non-GPL store profile is required; the full profile
  is not submitted to that channel.
- Microsoft Store: full profile is technically viable; final MSIX inspection
  remains an environment/build step, not a policy decision.
