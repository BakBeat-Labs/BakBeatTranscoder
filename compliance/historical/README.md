# Historical Distribution Corrective Materials

Prepared for publication approval. Nothing in this directory has been published.

Affected releases include BBT v1.1.0, v1.2.5, v1.3.1, BakBeatMac v1.0.0-v1.14.0,
and current Sync builds. The notices below correct the LGPL statement to the
actual GPL FFmpeg builds and identify the corresponding-source materials that
are available.

## Recovery status

- v1.3.1: fork commit `36624bd` and FFmpeg 8.1 source are recoverable. Build
  recipe and patches are in the BBT remediation branch. A corresponding-source
  archive can be generated from the pinned lock. Exact dependency refs were not
  recorded in the original build, so the package uses the recorded refs and
  clearly labels them as reconstructed.
- v1.2.5: prebuilt archive was pinned to `FFmpeg-arm-silicon-Tools-20260424.zip`
  SHA-256 `7262b3ff400c0e88235647d99ab79067010694f059c4aa8af0bb0c43a951b2fc`.
  The underlying source repository is recoverable, but exact dependency commits
  were not recorded.
- v1.1.0: evermeet.cx prebuilt FFmpeg was downloaded without a source/build
  pin. Exact corresponding source cannot be recovered from BBT records. The
  prepared notice identifies upstream FFmpeg 8.1 and the actual configure flags
  and states the missing build dependency revisions.
- BakBeatMac v1.0.0/v1.7.5: same old FFmpeg/atracdenc hashes as BBT v1.2.5.
- BakBeatMac v1.10.1-v1.14.0 and SyncMac: same new FFmpeg/atracdenc hashes as
  BBT v1.3.1.
- SyncWin: old LGPL BtbN build with x264/x265/xvid disabled; BtbN build scripts
  are pinned by BBT's final lock and source correspondence record.

## Prepared notices

See the version-specific `.md` files. They are written for publication only
after owner approval. They do not withdraw or replace any existing release.
