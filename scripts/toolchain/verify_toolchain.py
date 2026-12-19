#!/usr/bin/env python3
"""
Validate the BakBeat toolchain lock and, when supplied, the actual binaries.

This is a release gate, not an informational report. It fails closed on:
  - mutable or missing source pins
  - missing or forbidden FFmpeg configure flags
  - incorrect license output
  - missing encoders/decoders
  - dynamic Libav/x264/x265/Xvid linkage
  - a binary hash or version that does not match the recorded artifact
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
MUTABLE_REFS = {"latest", "main", "master", "stable", "trunk", "default"}


def fail(message: str) -> None:
    print(f"toolchain validation FAILED: {message}", file=sys.stderr)
    raise SystemExit(1)


def run(command: list[str]) -> subprocess.CompletedProcess[str]:
    try:
        return subprocess.run(command, capture_output=True, text=True, check=False)
    except FileNotFoundError as exc:
        fail(f"required executable not found: {command[0]} ({exc})")


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load_manifest(path: Path) -> dict:
    try:
        manifest = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as exc:
        fail(f"cannot read manifest {path}: {exc}")
    if manifest.get("schema_version") != 1:
        fail("unsupported manifest schema_version")
    if not manifest.get("profile"):
        fail("manifest has no profile")
    return manifest


def validate_source_entry(kind: str, name: str, entry: dict) -> None:
    source = entry.get("source")
    if not isinstance(source, str) or not source.startswith(("https://", "http://")):
        fail(f"{kind} {name}: missing canonical source URL")
    revision = entry.get("revision")
    archive_sha = entry.get("source_sha256")
    if revision is not None and not HEX40.match(str(revision)):
        fail(f"{kind} {name}: revision is not an immutable 40-character commit")
    if archive_sha is not None and not HEX64.match(str(archive_sha)):
        fail(f"{kind} {name}: source_sha256 is not a 64-character SHA-256")
    if revision is None and archive_sha is None:
        fail(f"{kind} {name}: no immutable commit or archive checksum")
    ref = str(entry.get("ref", ""))
    if ref.lower() in MUTABLE_REFS and revision is None and archive_sha is None:
        fail(f"{kind} {name}: mutable ref {ref!r} is not pinned")


def validate_manifest(manifest: dict) -> dict:
    ffmpeg = manifest.get("ffmpeg")
    if not isinstance(ffmpeg, dict):
        fail("manifest has no ffmpeg section")
    validate_source_entry("ffmpeg", "ffmpeg", ffmpeg)
    if ffmpeg.get("source_sha256") and not HEX64.match(ffmpeg["source_sha256"]):
        fail("ffmpeg source_sha256 is invalid")
    if not ffmpeg.get("license"):
        fail("ffmpeg license is missing")
    if not ffmpeg.get("required_encoders"):
        fail("ffmpeg required_encoders is empty")
    if not ffmpeg.get("required_decoders"):
        fail("ffmpeg required_decoders is empty")

    deps = manifest.get("ffmpeg_dependencies")
    if not isinstance(deps, list) or not deps:
        fail("manifest has no ffmpeg_dependencies")
    seen = set()
    for dep in deps:
        name = dep.get("name")
        if not name or name in seen:
            fail(f"duplicate or missing dependency name: {name!r}")
        seen.add(name)
        validate_source_entry("dependency", name, dep)
        if not dep.get("license"):
            fail(f"dependency {name}: license is missing")

    tools = manifest.get("tools", {})
    for name, entry in tools.items():
        validate_source_entry("tool", name, entry)
        if not entry.get("license"):
            fail(f"tool {name}: license is missing")

    platforms = manifest.get("platforms", {})
    if not platforms:
        fail("manifest has no platforms")
    for name, entry in platforms.items():
        if entry.get("build") not in {"source", "prebuilt"}:
            fail(f"platform {name}: unsupported build kind")
        if entry.get("build") == "prebuilt":
            if not HEX64.match(str(entry.get("source_sha256", ""))):
                fail(f"platform {name}: prebuilt archive checksum is missing/invalid")
            if not entry.get("source"):
                fail(f"platform {name}: prebuilt source URL is missing")
        else:
            if not entry.get("ffmpeg"):
                fail(f"platform {name}: source build does not name an ffmpeg component")
    return manifest


def parse_encoder_decoder_names(output: str) -> set[str]:
    names: set[str] = set()
    in_table = False
    for raw in output.splitlines():
        line = raw.strip()
        if not in_table:
            if line.startswith("------"):
                in_table = True
            continue
        parts = line.split()
        if len(parts) >= 2:
            names.add(parts[1])
    return names


def parse_configuration(version_output: str) -> str:
    match = re.search(r"configuration:\s*(.*)", version_output)
    return match.group(1) if match else ""


def check_license(expected: str, license_output: str, label: str) -> None:
    text = license_output.lower()
    if "gnu general public license" in text and "version 3" in text:
        actual = "GPL-3.0-or-later"
    elif "gnu lesser general public license" in text and "version 3" in text:
        actual = "LGPL-3.0-or-later"
    elif "gnu lesser general public license" in text and "version 2.1" in text:
        actual = "LGPL-2.1-or-later"
    elif "mozilla public license" in text and "2.0" in text:
        actual = "MPL-2.0"
    else:
        fail(f"{label}: cannot identify license from -L output")

    expected_normalized = expected.replace("+", "-or-later")
    if expected_normalized == "GPL-3.0-or-later" and actual != "GPL-3.0-or-later":
        fail(f"{label}: expected GPL-3.0-or-later, found {actual}")
    if expected_normalized == "LGPL-3.0-or-later" and actual not in {"LGPL-3.0-or-later"}:
        fail(f"{label}: expected LGPL-3.0-or-later, found {actual}")
    if expected_normalized == "LGPL-2.1-or-later" and actual not in {"LGPL-2.1-or-later"}:
        fail(f"{label}: expected LGPL-2.1-or-later, found {actual}")


def check_linkage(path: Path, label: str) -> None:
    system = platform.system()
    if system == "Darwin":
        result = run(["otool", "-L", str(path)])
        if result.returncode != 0:
            fail(f"{label}: otool failed: {result.stderr.strip()}")
        forbidden = re.compile(
            r"libav(codec|format|util|filter|device)|libsw(scale|resample)|"
            r"libx264|libx265|libxvid|/opt/homebrew|/usr/local/Cellar",
            re.IGNORECASE,
        )
        for line in result.stdout.splitlines()[1:]:
            if forbidden.search(line):
                fail(f"{label}: forbidden dynamic dependency: {line.strip()}")
    elif system == "Linux":
        result = run(["ldd", str(path)])
        if result.returncode == 0:
            forbidden = re.compile(
                r"libav(codec|format|util|filter|device)|libsw(scale|resample)|"
                r"libx264|libx265|libxvid",
                re.IGNORECASE,
            )
            for line in result.stdout.splitlines():
                if forbidden.search(line):
                    fail(f"{label}: forbidden dynamic dependency: {line.strip()}")
    elif system == "Windows":
        objdump = shutil.which("objdump") or shutil.which("llvm-objdump")
        if objdump is None:
            fail(f"{label}: no objdump available to inspect PE imports")
        result = run([objdump, "-p", str(path)])
        forbidden = re.compile(
            r"avcodec|avformat|avutil|swscale|swresample|x264|x265|xvid",
            re.IGNORECASE,
        )
        for line in result.stdout.splitlines():
            if "DLL Name" in line and forbidden.search(line):
                fail(f"{label}: forbidden dynamic dependency: {line.strip()}")


def inspect_ffmpeg(path: Path, manifest: dict) -> dict:
    if not path.is_file():
        fail(f"ffmpeg binary not found: {path}")
    version = run([str(path), "-hide_banner", "-version"])
    if version.returncode != 0:
        fail(f"ffmpeg -version failed: {version.stderr.strip()}")
    config = parse_configuration(version.stdout)
    if not config:
        fail("ffmpeg did not report a configuration line")

    ffmpeg = manifest["ffmpeg"]
    expected_version = f"ffmpeg version {ffmpeg['version']} "
    if not version.stdout.startswith(expected_version):
        fail(f"ffmpeg is not the pinned build: expected {expected_version.strip()!r}")
    required_config = ffmpeg.get("required_configure", ffmpeg.get("configure", []))
    for flag in required_config:
        if flag.startswith("--enable-") and flag not in config.split():
            fail(f"ffmpeg is missing required configure flag: {flag}")
    for flag in ffmpeg.get("forbidden_configure", []):
        if flag in config.split():
            fail(f"ffmpeg contains forbidden configure flag: {flag}")

    license_result = run([str(path), "-hide_banner", "-L"])
    if license_result.returncode != 0:
        fail(f"ffmpeg -L failed: {license_result.stderr.strip()}")
    expected = manifest.get("license_expression", ffmpeg.get("license"))
    check_license(expected, license_result.stdout + license_result.stderr, "ffmpeg")

    encoders_result = run([str(path), "-hide_banner", "-encoders"])
    decoders_result = run([str(path), "-hide_banner", "-decoders"])
    if encoders_result.returncode != 0:
        fail(f"ffmpeg -encoders failed: {encoders_result.stderr.strip()}")
    if decoders_result.returncode != 0:
        fail(f"ffmpeg -decoders failed: {decoders_result.stderr.strip()}")
    encoders = parse_encoder_decoder_names(encoders_result.stdout)
    decoders = parse_encoder_decoder_names(decoders_result.stdout)
    missing_encoders = sorted(set(ffmpeg["required_encoders"]) - encoders)
    missing_decoders = sorted(set(ffmpeg["required_decoders"]) - decoders)
    if missing_encoders:
        fail("ffmpeg is missing required encoders: " + ", ".join(missing_encoders))
    if missing_decoders:
        fail("ffmpeg is missing required decoders: " + ", ".join(missing_decoders))

    check_linkage(path, "ffmpeg")
    return {
        "path": str(path),
        "sha256": sha256(path),
        "version": version.stdout.splitlines()[0].strip() if version.stdout else "",
        "configuration": config,
        "license": expected,
        "encoders": len(encoders),
        "decoders": len(decoders),
    }


def inspect_tool(path: Path, name: str) -> dict:
    if not path.is_file():
        fail(f"{name} binary not found: {path}")
    result = run([str(path), "-h"])
    if result.returncode != 0:
        fail(f"{name} -h failed with exit {result.returncode}")
    check_linkage(path, name)
    return {"path": str(path), "sha256": sha256(path), "help_exit": result.returncode}


def inspect_aal(path: Path, entry: dict) -> dict:
    """AtracDEnc-AAL must be the locked version and offer all ten profiles."""
    if not path.is_file():
        fail(f"atracdenc-aal binary not found: {path}")
    version = run([str(path), "--version"])
    expected = f"AtracDEnc-AAL {entry['version']}"
    if version.returncode != 0 or version.stdout.strip() != expected:
        fail(f"atracdenc-aal: expected {expected!r}, got {version.stdout.strip()!r}")
    listing = run([str(path), "--list-profiles"])
    profiles = {line.split()[0] for line in listing.stdout.splitlines()[1:] if line.split()}
    required = {"aal3-132"} | {f"aalp-{rate}" for rate in (48, 64, 96, 128, 160, 192, 256, 320, 352)}
    if listing.returncode != 0 or profiles != required:
        fail("atracdenc-aal does not report exactly the ten AAL profiles")
    check_linkage(path, "atracdenc-aal")
    return {"path": str(path), "sha256": sha256(path), "version": expected, "profiles": sorted(profiles)}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--platform")
    parser.add_argument("--ffmpeg")
    parser.add_argument("--ffprobe")
    parser.add_argument("--atracdenc")
    parser.add_argument("--atracdenc-aal")
    parser.add_argument("--bbt")
    parser.add_argument("--json-out")
    parser.add_argument("--manifest-only", action="store_true")
    args = parser.parse_args()

    manifest = validate_manifest(load_manifest(Path(args.manifest)))
    report: dict = {
        "manifest": args.manifest,
        "profile": manifest.get("profile"),
        "platform": args.platform,
        "manifest_valid": True,
    }

    platform_record = None
    if args.platform:
        if args.platform not in manifest.get("platforms", {}):
            fail(f"unknown platform: {args.platform}")
        platform_record = manifest["platforms"][args.platform]
        report["platform_record"] = platform_record

    if not args.manifest_only:
        if not args.ffmpeg:
            fail("--ffmpeg is required unless --manifest-only is used")
        report["ffmpeg"] = inspect_ffmpeg(Path(args.ffmpeg), manifest)
        if args.ffprobe:
            report["ffprobe"] = {"path": args.ffprobe, "sha256": sha256(Path(args.ffprobe))}
        if args.atracdenc:
            report["atracdenc"] = inspect_tool(Path(args.atracdenc), "atracdenc")
        aal_entry = manifest.get("tools", {}).get("atracdenc-aal")
        if aal_entry:
            if not args.atracdenc_aal:
                fail("--atracdenc-aal is required by the locked toolchain")
            report["atracdenc_aal"] = inspect_aal(Path(args.atracdenc_aal), aal_entry)
        if args.bbt:
            report["bbt"] = {"path": args.bbt, "sha256": sha256(Path(args.bbt))}
        expected = (platform_record or {}).get("binaries", {})
        supplied = {
            "ffmpeg": args.ffmpeg,
            "ffprobe": args.ffprobe,
            "atracdenc": args.atracdenc,
            "atracdenc-aal": args.atracdenc_aal,
            "bbt": args.bbt,
        }
        for name, expected_hash in expected.items():
            path = supplied.get(name)
            if not path:
                fail(f"manifest expects a {name} hash but no --{name} path was supplied")
            actual_hash = sha256(Path(path))
            if actual_hash != expected_hash:
                fail(f"{name}: binary hash {actual_hash} does not match manifest {expected_hash}")
            report.setdefault("matched_binary_hashes", {})[name] = actual_hash

    if args.json_out:
        Path(args.json_out).write_text(json.dumps(report, indent=2) + "\n")

    print(json.dumps(report, indent=2))
    print("toolchain validation PASSED", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
