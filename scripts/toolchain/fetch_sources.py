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


def resolve_ffmpeg(manifest: dict, platform_name: str) -> dict:
    ffmpeg = dict(manifest.get("ffmpeg", {}))
    platform = manifest.get("platforms", {}).get(platform_name, {})
    override = platform.get("ffmpeg_override")
    if isinstance(override, dict):
        ffmpeg.update(override)
    return ffmpeg


def resolve_ffmpeg_dependencies(manifest: dict, platform_name: str) -> list[dict]:
    platform = manifest.get("platforms", {}).get(platform_name, {})
    deps = platform.get("ffmpeg_dependencies")
    if isinstance(deps, list):
        return deps
    return manifest.get("ffmpeg_dependencies", [])


def fetch_lossprint(entry: dict, sources: Path) -> None:
    root = sources / "lossprint"
    run(["git", "clone", "--quiet", "--filter=blob:none", "--no-checkout", entry["source"], str(root)])
    run(["git", "fetch", "--quiet", "--depth", "1", "origin", entry["revision"]], cwd=root)
    # Buildable source and licenses. Exclude audio test fixtures.
    run(["git", "sparse-checkout", "set", "--no-cone", "/Cargo.toml", "/Cargo.lock",
         "/LICENSE", "/README.md", "/THIRD_PARTY.md", "/build.rs", "/rust-toolchain.toml",
         "/src/", "/tools/"], cwd=root)
    run(["git", "checkout", "--quiet", "--detach", "FETCH_HEAD"], cwd=root)
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    if revision != entry["revision"] or sha256(root / "Cargo.lock") != entry["cargo_lock_sha256"]:
        raise SystemExit("lossprint source or dependency lock mismatch")
    model = entry["model"]
    download(model["source"], root / "model" / "model.onnx", model["sha256"])
    card_url = model["notice_source"].replace("/blob/", "/resolve/")
    download(card_url, root / "model" / "README.md", model["notice_sha256"])
    for crate in entry["mpl_crates"]:
        name = crate["name"]
        filename = f'{name}-{crate["version"]}.crate'
        url = f"https://static.crates.io/crates/{name}/{filename}"
        download(url, sources / "lossprint-mpl-crates" / filename, crate["sha256"])
    shutil.rmtree(root / ".git")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--platform", required=True)
    parser.add_argument("--output", default="dist")
    parser.add_argument("--ffmpeg-dist", help="staged FFmpeg distribution with licenses/BUILD_INFO")
    parser.add_argument(
        "--extra-license-dir",
        action="append",
        default=[],
        help="additional license directory tree to include (repeatable)",
    )
    args = parser.parse_args()

    manifest = json.loads(Path(args.manifest).read_text())
    platform = manifest["platforms"][args.platform]
    ffmpeg = resolve_ffmpeg(manifest, args.platform)
    ffmpeg_dependencies = resolve_ffmpeg_dependencies(manifest, args.platform)
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="bbt-source-"))
    sources = work / "sources"
    sources.mkdir()

    try:
        fetch_lossprint(manifest["audio_authenticity"]["lossprint"], sources)
        entries: list[dict] = [ffmpeg]
        entries.extend(ffmpeg_dependencies)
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
            references = Path(correspondence["references"])
            if references.is_file():
                shutil.copy2(references, sources / "BTBN-SOURCE-REFERENCES.json")

        for patch in platform.get("patches", []) + platform.get("fork", {}).get("patches", []):
            patch_path = Path(patch)
            if not patch_path.is_file():
                raise SystemExit(f"missing recorded patch: {patch}")
            shutil.copy2(patch_path, sources / patch_path.name)
        for script in [
            "scripts/build.sh",
            "scripts/toolchain/audio_configure.py",
            "scripts/toolchain/verify_toolchain.py",
            "scripts/toolchain/stage_lossprint.py",
            "scripts/toolchain/audit_lossprint.py",
            "scripts/toolchain/fetch_sources.py",
            "scripts/toolchain/generate_compliance.py",
            "scripts/toolchain/build_aal.py",
            "scripts/toolchain/build_ffmpeg.sh",
            "scripts/toolchain/build_atracdenc.sh",
            "scripts/toolchain/build_bbt.sh",
            "scripts/toolchain/build-netmd-driver.ps1",
            "scripts/validate-distribution.ps1",
            "scripts/validate-distribution.sh",
            "tools/netmd-driver-installer/bakbeat-netmd-driver.c",
        ]:
            path = Path(script)
            if path.is_file():
                shutil.copy2(path, sources / path.name)
        if audio_profile := manifest.get("audio_profile"):
            shutil.copy2(audio_profile, sources / Path(audio_profile).name)
        for license_path in sorted(Path("licenses").glob("*.txt")):
            shutil.copy2(license_path, sources / license_path.name)

        if args.ffmpeg_dist:
            ffmpeg_dist = Path(args.ffmpeg_dist)
            if ffmpeg_dist.is_dir():
                has_ffmpeg_dist_files = (ffmpeg_dist / "licenses").is_dir() or any(
                    (ffmpeg_dist / name).is_file()
                    for name in ("THIRD-PARTY-LICENSES", "BUILD_INFO.txt", "LICENSE.txt")
                ) or any(ffmpeg_dist.glob("COPYING.*"))
                if has_ffmpeg_dist_files:
                    ffmpeg_stage = sources / "ffmpeg-distribution"
                    ffmpeg_stage.mkdir(parents=True, exist_ok=True)
                    if (ffmpeg_dist / "licenses").is_dir():
                        shutil.copytree(ffmpeg_dist / "licenses", ffmpeg_stage / "licenses")
                    for name in ("THIRD-PARTY-LICENSES", "BUILD_INFO.txt", "LICENSE.txt"):
                        source = ffmpeg_dist / name
                        if source.is_file():
                            shutil.copy2(source, ffmpeg_stage / name)
                    for source in sorted(ffmpeg_dist.glob("COPYING.*")):
                        if source.is_file():
                            shutil.copy2(source, ffmpeg_stage / source.name)

        for index, extra in enumerate(args.extra_license_dir):
            extra_dir = Path(extra)
            if extra_dir.is_dir():
                destination = sources / "distribution-licenses" / (extra_dir.name or f"extra-{index}")
                if destination.exists():
                    shutil.rmtree(destination)
                shutil.copytree(extra_dir, destination)

        run(["git", "archive", "--format=tar.gz", "-o", str(sources / "bbt-source.tar.gz"), "HEAD"])
        (sources / "SOURCE-MANIFEST.json").write_text(json.dumps(manifest, indent=2) + "\n")
        instructions = [
            "BakBeat toolchain corresponding source",
            "====================================",
            "",
            f"Profile: {manifest['profile']}",
            f"Platform: {args.platform}",
            "",
            "Git sources are checked out at the exact commits in SOURCE-MANIFEST.json.",
            "Lossprint uses its source tree, its pinned ONNX model and the included",
            "MPL dependency sources. Build with cargo build --release --locked --features cli",
            "in the lossprint directory after making the remaining locked crates available.",
            "The corrected lossprint notices are generated from the included BBT source.",

            "Archive sources retain their original archives and are verified by SHA-256.",
            "Apply the recorded patches, use the recorded FFmpeg configure line, and",
            "build with the BBT toolchain scripts included in this bundle.",
            "",
            "FFmpeg is GPL-3.0-or-later. atracdenc is LGPL-2.1 and statically links",
            "libsndfile (LGPL-2.1-or-later). Full license texts are included.",
            "atracdenc-aal is LGPL-2.1-or-later: the AtracDEnc-AAL release source zip",
            "is included unmodified; build it with build_aal.py (CMake, C++17).",
        ]
        if platform.get("ffmpeg_override"):
            instructions.extend(
                [
                    "",
                    "FFmpeg for this platform uses the shared Deckard source and the",
                    "Windows patches recorded in SOURCE-MANIFEST.json:",
                    f"  {ffmpeg['source']} ({ffmpeg.get('ref', '')}) at {ffmpeg.get('revision', '')}",
                    "Apply the recorded patches before running the build scripts:",
                    "  " + ", ".join(ffmpeg.get("build_scripts", [])),
                    "The Windows build uses the MSVC shared-library layout; the FFmpeg DLLs",
                    "and required MSVC runtime DLLs are bundled beside the executables.",
                ]
            )
        if platform.get("msvc_runtime"):
            instructions.extend(
                [
                    "",
                    "The bundled Microsoft Visual C++ runtime DLLs are redistributed under",
                    "Microsoft's Visual Studio redistribution terms. The applicable license",
                    "text is included in distribution-licenses/ when present.",
                ]
            )
        instructions.extend(
            [
                "",
                "The Windows NetMD driver helper is built from libwdi at the pinned revision",
                "with tools/netmd-driver-installer/bakbeat-netmd-driver.c and",
                "scripts/toolchain/build-netmd-driver.ps1.",
                "",
            ]
        )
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
