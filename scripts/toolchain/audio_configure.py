#!/usr/bin/env python3
"""Emit the shared local-audio additions to the pinned FFmpeg configure recipes."""

import argparse
import json
import shlex
import subprocess
from pathlib import Path


def audio_configure(profile):
    encoders = {output["encoder"] for output in profile["outputs"].values()}
    encoders.update(profile["extra_encoders"])
    components = {
        "decoder": profile["decoders"],
        "encoder": sorted(encoders),
        "demuxer": profile["demuxers"] + sorted(profile["artwork_demuxers"]),
        "muxer": profile["muxers"],
        "parser": profile["parsers"],
    }
    return [f"--enable-{kind}={','.join(names)}" for kind, names in components.items()]


def check_configure(binary, flags):
    version = subprocess.run([binary, "-hide_banner", "-version"], capture_output=True, text=True, check=True)
    config = next((line.partition(":")[2] for line in version.stdout.splitlines() if line.startswith("configuration:")), "")
    missing = set(flags) - set(shlex.split(config))
    if missing:
        raise ValueError(f"{binary} was built without the current BBT audio profile")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", nargs="+", metavar="BINARY")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    lock = json.loads((root / "toolchain/toolchain.lock.json").read_text(encoding="utf-8"))
    profile = json.loads((root / lock["audio_profile"]).read_text(encoding="utf-8"))
    flags = audio_configure(profile)
    if args.check:
        try:
            for binary in args.check:
                check_configure(binary, flags)
        except (OSError, ValueError, subprocess.CalledProcessError) as exc:
            parser.exit(1, f"{exc}\n")
    else:
        print(" ".join(flags))
