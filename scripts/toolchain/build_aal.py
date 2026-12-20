#!/usr/bin/env python3
"""Build the locked AtracDEnc-AAL command-line tool (macOS, Windows, Linux).

The source is the checksum-pinned release archive recorded in
toolchain/toolchain.lock.json. It is verified before extraction, built with
CMake, tested with the upstream test suite, and staged beside bbt together
with the upstream license notices.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import urllib.request
import zipfile
from pathlib import Path

NOTICE_FILES = ("LICENSE", "THIRD-PARTY-NOTICES.txt", "UPSTREAM.md", "CREDITS.md")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(command: list[str]) -> None:
    print("+", " ".join(command), file=sys.stderr, flush=True)
    subprocess.run(command, check=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--output", default="dist", help="directory that receives the tool")
    parser.add_argument("--work", default="atracdenc-aal-work", help="scratch build directory")
    parser.add_argument("--archive", help="already-downloaded source archive (still checksummed)")
    parser.add_argument("--osx-arch", help="CMAKE_OSX_ARCHITECTURES, e.g. arm64")
    parser.add_argument("--osx-deployment-target", help="CMAKE_OSX_DEPLOYMENT_TARGET, e.g. 26.0")
    parser.add_argument("--skip-tests", action="store_true", help="development builds only")
    args = parser.parse_args()

    tool = json.loads(Path(args.manifest).read_text(encoding="utf-8"))["tools"]["atracdenc-aal"]
    work = Path(args.work).resolve()
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    if args.archive:
        archive = Path(args.archive).resolve()
    else:
        archive = work / "source.zip"
        request = urllib.request.Request(tool["source"], headers={"User-Agent": "BakBeat-toolchain-source"})
        try:
            with urllib.request.urlopen(request, timeout=300) as response, archive.open("wb") as handle:
                shutil.copyfileobj(response, handle)
        except Exception:
            # Fall back to curl (system certificate store) for hosts whose
            # Python was not installed with a CA bundle.
            run(["curl", "-fL", "--retry", "3", "--user-agent", "BakBeat-toolchain-source",
                 "-o", str(archive), tool["source"]])
    actual = sha256(archive)
    if actual != tool["source_sha256"]:
        raise SystemExit(f"source checksum mismatch: expected {tool['source_sha256']}, got {actual}")

    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(work / "source")
    roots = [path for path in (work / "source").iterdir() if (path / "CMakeLists.txt").is_file()]
    if len(roots) != 1:
        raise SystemExit("source archive does not contain exactly one CMake project")
    source = roots[0]
    build = work / "build"

    configure = [
        "cmake", "-S", str(source), "-B", str(build),
        "-DCMAKE_BUILD_TYPE=Release",
        "-DCMAKE_POLICY_VERSION_MINIMUM=3.5",
        "-DAAL_BUILD_GUI=OFF",
        f"-DBUILD_TESTING={'OFF' if args.skip_tests else 'ON'}",
    ]
    if args.osx_arch:
        configure.append(f"-DCMAKE_OSX_ARCHITECTURES={args.osx_arch}")
    if args.osx_deployment_target:
        configure.append(f"-DCMAKE_OSX_DEPLOYMENT_TARGET={args.osx_deployment_target}")
    if os.name == "nt":
        # Self-contained executable: no Visual C++ redistributable requirement.
        # The upstream conformance test uses std::to_string without including
        # <string>; MSVC's standard headers do not provide it transitively.
        # Force-include a C-safe shim so C sources are unaffected, and retain
        # the normal MSVC C++ defaults (/EHsc etc.) when overriding the flags.
        build.mkdir(parents=True, exist_ok=True)
        force_include = build / "msvc_force_include.h"
        force_include.write_text(
            "#ifdef __cplusplus\n#include <string>\n#endif\n", encoding="ascii"
        )
        configure += [
            "-A", "x64",
            "-DCMAKE_POLICY_DEFAULT_CMP0091=NEW",
            "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
            "-DCMAKE_CXX_FLAGS=/DWIN32 /D_WINDOWS /W3 /GR /EHsc /FI"
            + force_include.resolve().as_posix(),
        ]
    run(configure)
    run(["cmake", "--build", str(build), "--config", "Release", "--parallel"])
    if not args.skip_tests:
        run(["ctest", "--test-dir", str(build), "--build-config", "Release", "--output-on-failure"])

    name = "atracdenc-aal.exe" if os.name == "nt" else "atracdenc-aal"
    built = next((path for path in (build / name, build / "Release" / name) if path.is_file()), None)
    if built is None:
        raise SystemExit(f"{name} was not produced")

    output = Path(args.output)
    notices = output / "notices" / "AtracDEnc-AAL"
    notices.mkdir(parents=True, exist_ok=True)
    shutil.copy2(built, output / name)
    for notice in NOTICE_FILES:
        shutil.copy2(source / notice, notices / notice)
    print(f"staged {output / name} (sha256 {sha256(output / name)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
