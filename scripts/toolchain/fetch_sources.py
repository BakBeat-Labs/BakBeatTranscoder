#!/usr/bin/env python3
"""Fetch the exact locked sources and build a corresponding-source bundle.

Every git input is checked out at the immutable commit from the lock manifest.
Every archive input is verified against its recorded SHA-256 before it is kept.
Patches, license texts, and the BBT toolchain scripts are included in the bundle.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(command: list[str], cwd: Path | None = None) -> None:
    print("+", " ".join(command), file=sys.stderr)
    subprocess.run(command, cwd=cwd, check=True)


def download(url: str, destination: Path, expected: str) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    curl = shutil.which("curl")
    if curl:
        run([curl, "-fL", "--retry", "3", "--retry-delay", "1", "-o", str(destination), url])
    else:
        request = urllib.request.Request(url, headers={"User-Agent": "BakBeat-toolchain-source"})
        with urllib.request.urlopen(request, timeout=300) as response, destination.open("wb") as handle:
            shutil.copyfileobj(response, handle)
    actual = sha256(destination)
    if actual != expected:
        raise SystemExit(f"checksum mismatch for {url}: expected {expected}, got {actual}")


def fetch_git(name: str, url: str, revision: str, ref: str | None, destination: Path) -> None:
    target = destination / name
    if target.exists():
        shutil.rmtree(target)
    run(["git", "clone", "--quiet", "--filter=blob:none", "--no-checkout", url, str(target)])
    fetched = False
    # Prefer the immutable revision. This is what makes the bundle reproducible
    # even when the upstream branch has moved since the lock was written.
    try:
        run(["git", "fetch", "--quiet", "--depth", "1", "origin", revision], cwd=target)
        run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], cwd=target)
        fetched = True
    except subprocess.CalledProcessError:
        fetched = False
    if not fetched and ref and ref not in {"default-branch-at-lock-time"}:
        run(["git", "fetch", "--quiet", "--depth", "1", "origin", ref], cwd=target)
        run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], cwd=target)
    actual = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=target, capture_output=True, text=True, check=True
    ).stdout.strip()
    if actual != revision:
        raise SystemExit(f"{name}: checked out {actual}, expected {revision}")
    # atracdenc and a few FFmpeg dependencies use submodules.
    submodules = subprocess.run(
        ["git", "submodule", "status"], cwd=target, capture_output=True, text=True, check=False
    )
    if submodules.stdout.strip():
        run(["git", "submodule", "update", "--init", "--recursive", "--depth", "1"], cwd=target)


def add_tree(name: str, source_dir: Path, bundle: tarfile.TarFile, prefix: str) -> None:
    for path in sorted(source_dir.rglob("*")):
        if ".git" in path.parts:
            continue
        bundle.add(path, arcname=f"{prefix}/{name}/{path.relative_to(source_dir)}")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--platform", required=True)
    parser.add_argument("--output", default="dist")
    args = parser.parse_args()

    manifest = json.loads(Path(args.manifest).read_text())
    platform = manifest["platforms"][args.platform]
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="bbt-source-"))
    sources = work / "sources"
    sources.mkdir()

    try:
        entries: list[dict] = [manifest["ffmpeg"]]
        entries.extend(manifest["ffmpeg_dependencies"])
        entries.extend(manifest.get("tools", {}).values())
        if platform.get("fork"):
            entries.append(
                {
                    "name": "ffmpeg-arm-silicon",
                    "source": platform["fork"]["source"],
                    "revision": platform["fork"]["commit"],
                }
            )

        seen: set[tuple[str, str]] = set()
        for entry in entries:
            source = entry["source"]
            revision = entry.get("revision")
            archive_sha = entry.get("source_sha256")
            name = entry.get("name")
            if not name:
                name = source.rstrip("/").rsplit("/", 1)[-1].removesuffix(".git")
                for suffix in (".tar.xz", ".tar.bz2", ".tar.gz", ".zip"):
                    if name.endswith(suffix):
                        name = name[: -len(suffix)]
                        break
            key = (source, revision or archive_sha or "")
            if key in seen:
                continue
            seen.add(key)
            if revision:
                fetch_git(name, source, revision, entry.get("ref"), sources)
            elif archive_sha:
                suffix = next((s for s in (".tar.xz", ".tar.bz2", ".zip") if source.endswith(s)), ".bin")
                download(source, sources / f"{name}{suffix}", archive_sha)
            else:
                raise SystemExit(f"no immutable pin for {name}")

        correspondence = platform.get("source_correspondence")
        if correspondence:
            fetch_git(
                "btbn-build-scripts",
                correspondence["build_repo"],
                correspondence["build_revision"],
                None,
                sources,
            )
            fetch_git(
                "btbn-ffmpeg",
                correspondence["ffmpeg_repo"],
                correspondence["ffmpeg_commit"],
                correspondence["ffmpeg_branch"],
                sources,
            )
            references = Path(correspondence["references"])
            if references.is_file():
                shutil.copy2(references, sources / "BTBN-SOURCE-REFERENCES.json")

        for patch in platform.get("fork", {}).get("patches", []):
            patch_path = Path(patch)
            if not patch_path.is_file():
                raise SystemExit(f"missing recorded patch: {patch}")
            shutil.copy2(patch_path, sources / patch_path.name)
        for script in ["scripts/toolchain/verify_toolchain.py", "scripts/toolchain/fetch_sources.py",
                       "scripts/toolchain/generate_compliance.py", "scripts/toolchain/build_aal.py"]:
            path = Path(script)
            if path.is_file():
                shutil.copy2(path, sources / path.name)
        for license_path in sorted(Path("licenses").glob("*.txt")):
            shutil.copy2(license_path, sources / license_path.name)

        try:
            run(["git", "archive", "--format=tar.gz", "-o", str(sources / "bbt-source.tar.gz"), "HEAD"])
        except subprocess.CalledProcessError:
            print("warning: bbt source archive unavailable (not a git checkout)", file=sys.stderr)
        (sources / "SOURCE-MANIFEST.json").write_text(json.dumps(manifest, indent=2) + "\n")
        instructions = [
            "BakBeat toolchain corresponding source",
            "====================================",
            "",
            f"Profile: {manifest['profile']}",
            f"Platform: {args.platform}",
            "",
            "Git sources are checked out at the exact commits in SOURCE-MANIFEST.json.",
            "Archive sources retain their original archives and are verified by SHA-256.",
            "Apply the recorded patches, use the recorded FFmpeg configure line, and",
            "build with the BBT toolchain scripts included in this bundle.",
            "",
            "FFmpeg is GPL-3.0-or-later. atracdenc is LGPL-2.1 and statically links",
            "libsndfile (LGPL-2.1-or-later). Full license texts are included.",
            "atracdenc-aal is LGPL-2.1-or-later: the AtracDEnc-AAL release source zip",
            "is included unmodified; build it with build_aal.py (CMake, C++17).",
            "",
        ]
        (sources / "README-SOURCE.txt").write_text("\n".join(instructions))

        archive = output / f"bbt-toolchain-{manifest['profile']}-{args.platform}-SOURCE.tar.gz"
        with tarfile.open(archive, "w:gz") as bundle:
            for path in sorted(sources.iterdir()):
                bundle.add(path, arcname=f"bbt-toolchain-source/{path.name}")
        print(f"wrote {archive} ({archive.stat().st_size} bytes)")
        print(f"sha256 {sha256(archive)}")
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
