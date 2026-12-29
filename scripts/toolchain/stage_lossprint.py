#!/usr/bin/env python3
"""Stage the exact upstream lossprint executable and its code license."""

import argparse
import json
import subprocess
import tarfile
import zipfile
from pathlib import Path
from urllib.parse import urlsplit

from verify_toolchain import sha256


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, default=Path("toolchain/toolchain.lock.json"))
    args = parser.parse_args()
    entry = json.loads(args.manifest.read_text())["audio_authenticity"]["lossprint"]["platforms"][args.platform]
    url = entry["archive"]
    cache = Path("lossprint-dist")
    archive = cache / Path(urlsplit(url).path).name
    cache.mkdir(parents=True, exist_ok=True)
    if not archive.is_file() or sha256(archive) != entry["archive_sha256"]:
        partial = archive.with_suffix(archive.suffix + ".partial")
        try:
            subprocess.run(["curl", "-fL", "--retry", "3", "-o", str(partial), url], check=True)
            if sha256(partial) != entry["archive_sha256"]:
                raise SystemExit("lossprint archive SHA-256 mismatch")
            partial.replace(archive)
        finally:
            partial.unlink(missing_ok=True)

    member = entry["archive_member"]
    license_member = str(Path(member).parent.joinpath("LICENSE").as_posix())
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as source:
            binary = source.read(member)
            license_text = source.read(license_member)
    else:
        with tarfile.open(archive, "r:gz") as source:
            binary = source.extractfile(member).read()
            license_text = source.extractfile(license_member).read()

    args.output.mkdir(parents=True, exist_ok=True)
    staged = args.output / Path(member).name
    staged.write_bytes(binary)
    if sha256(staged) != entry["executable_sha256"]:
        staged.unlink()
        raise SystemExit("lossprint executable SHA-256 mismatch")
    staged.chmod(0o755)
    notice_path = args.output / "notices" / "lossprint"
    notice_path.mkdir(parents=True, exist_ok=True)
    (notice_path / "LICENSE").write_bytes(license_text)
    print(f"staged {staged} with its checksum-pinned embedded model")


if __name__ == "__main__":
    main()
