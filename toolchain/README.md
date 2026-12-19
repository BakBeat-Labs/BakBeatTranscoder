# BakBeat centralized toolchain

`toolchain.lock.json` is the authoritative source of truth for every external
tool and source input in the BakBeat ecosystem.

Rules:

- Every git input is pinned to a 40-character commit SHA.
- Every archive input is pinned to a SHA-256 checksum.
- Mutable refs such as `latest`, `main`, `master`, `stable`, and `trunk` are not
  accepted without an immutable revision/checksum.
- Every platform names an explicit full/GPL profile and required encoders.
- FFmpeg must be built with the recorded configure line and without
  `--enable-nonfree`.
- The binary must report the expected license, architecture, encoders, and
  decoders before distribution validation runs.

Commands:

```bash
python3 scripts/toolchain/verify_toolchain.py --manifest toolchain/toolchain.lock.json --manifest-only
python3 scripts/toolchain/verify_toolchain.py --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 --ffmpeg dist/ffmpeg --ffprobe dist/ffprobe --atracdenc dist/atracdenc \
  --atracdenc-aal dist/atracdenc-aal
python3 scripts/toolchain/build_aal.py --output dist   # add --osx-arch arm64 on macOS
python3 scripts/toolchain/generate_compliance.py --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 --output dist --bin-dir dist
python3 scripts/toolchain/fetch_sources.py --manifest toolchain/toolchain.lock.json \
  --platform macos-arm64 --output dist-source
```

The Windows, macOS, Linux, and downstream packaging jobs must fail closed on any
manifest or binary mismatch. A successful compilation alone is not a passing
toolchain validation.
