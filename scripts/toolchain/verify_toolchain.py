#!/usr/bin/env python3
"""
Validate the BakBeat toolchain lock and, when supplied, the actual binaries.

This is a release gate, not an informational report. It fails closed on:
  - mutable or missing source pins
  - missing or forbidden FFmpeg configure flags
  - incorrect license output
  - missing encoders/decoders
  - dynamic Libav/x264/x265/Xvid linkage
  - missing or unresolved Windows shared-library/runtime dependencies
  - a binary hash or version that does not match the recorded artifact
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shlex
import shutil
import struct
import subprocess
import sys
from pathlib import Path

from audio_configure import audio_configure

HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
MUTABLE_REFS = {"latest", "main", "master", "stable", "trunk", "default"}
FFMPEG_DLL_RE = re.compile(
    r"^(avcodec|avformat|avutil|avfilter|swscale|swresample)-\d+\.dll$",
    re.IGNORECASE,
)
EXTERNAL_CODEC_RE = re.compile(
    r"(x264|x265|xvid|lame|opus|vpx|aom|vorbis|ogg|dav1d|zlib|mp3lame|sndfile)",
    re.IGNORECASE,
)
MSVC_RUNTIME_RE = re.compile(
    r"^(vcruntime140(_\d+)?|msvcp140(_\d+)?|concrt140|vccorlib140|vcomp140|vcamp140)\.dll$",
    re.IGNORECASE,
)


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


def resolve_ffmpeg(manifest: dict, platform_name: str | None = None) -> dict:
    """Return the effective FFmpeg configuration for a platform.

    The top-level ``ffmpeg`` section remains the shared baseline (and the
    complete configuration for platforms without an override). A platform may
    provide ``ffmpeg_override`` to record a platform-specific build, such as the
    Windows MSVC shared-library Deckard build, without changing macOS/Linux.
    """
    ffmpeg = dict(manifest.get("ffmpeg", {}))
    if platform_name:
        platform = manifest.get("platforms", {}).get(platform_name, {})
        override = platform.get("ffmpeg_override")
        if isinstance(override, dict):
            ffmpeg.update(override)
    return ffmpeg


def resolve_ffmpeg_dependencies(manifest: dict, platform_name: str | None = None) -> list[dict]:
    if platform_name:
        platform = manifest.get("platforms", {}).get(platform_name, {})
        deps = platform.get("ffmpeg_dependencies")
        if isinstance(deps, list):
            return deps
    return manifest.get("ffmpeg_dependencies", [])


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


def validate_dependency_list(kind: str, deps: object) -> None:
    if not isinstance(deps, list) or not deps:
        fail(f"manifest has no {kind}")
    seen = set()
    for dep in deps:
        name = dep.get("name")
        if not name or name in seen:
            fail(f"duplicate or missing dependency name: {name!r}")
        seen.add(name)
        validate_source_entry(kind, name, dep)
        if not dep.get("license"):
            fail(f"{kind} {name}: license is missing")


def validate_platform_override(platform_name: str, platform: dict, ffmpeg: dict) -> None:
    override = platform.get("ffmpeg_override")
    if override is not None:
        if not isinstance(override, dict):
            fail(f"platform {platform_name}: ffmpeg_override must be an object")
        validate_source_entry("ffmpeg", f"{platform_name}.ffmpeg_override", ffmpeg | override)
        if not override.get("license"):
            fail(f"platform {platform_name}: ffmpeg_override license is missing")
        if "upstream_revision" in override and not HEX40.match(str(override["upstream_revision"])):
            fail(f"platform {platform_name}: upstream_revision is not a 40-character commit")
        if "configure" in override and not isinstance(override["configure"], list):
            fail(f"platform {platform_name}: ffmpeg_override configure must be a list")
        for key in ("required_configure", "forbidden_configure"):
            value = override.get(key, [])
            if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
                fail(f"platform {platform_name}: {key} must be a list of strings")
        linkage = override.get("linkage")
        if linkage is not None and linkage not in {"static", "shared"}:
            fail(f"platform {platform_name}: unsupported ffmpeg linkage {linkage!r}")
        if linkage == "shared":
            shared = override.get("shared_libraries")
            if not isinstance(shared, list) or not shared:
                fail(f"platform {platform_name}: shared linkage requires shared_libraries")
            for name in shared:
                if not isinstance(name, str) or not name.lower().endswith(".dll"):
                    fail(f"platform {platform_name}: invalid shared library name {name!r}")
        runtime = override.get("runtime_dependencies", [])
        if not isinstance(runtime, list) or not all(
            isinstance(name, str) and name.lower().endswith(".dll") for name in runtime
        ):
            fail(f"platform {platform_name}: runtime_dependencies must list DLL names")
        compiler_version = override.get("compiler_version")
        if compiler_version is not None and not isinstance(compiler_version, str):
            fail(f"platform {platform_name}: compiler_version must be a string")

    if "ffmpeg_dependencies" in platform:
        validate_dependency_list("ffmpeg_dependencies", platform["ffmpeg_dependencies"])

    msvc = platform.get("msvc_runtime")
    if msvc is not None:
        if not isinstance(msvc, dict):
            fail(f"platform {platform_name}: msvc_runtime must be an object")
        libraries = msvc.get("libraries")
        if not isinstance(libraries, list) or not libraries:
            fail(f"platform {platform_name}: msvc_runtime.libraries is empty")
        for name in libraries:
            if not isinstance(name, str) or not name.lower().endswith(".dll"):
                fail(f"platform {platform_name}: invalid MSVC runtime library {name!r}")
        if not msvc.get("license"):
            fail(f"platform {platform_name}: msvc_runtime license is missing")

    fork = platform.get("fork")
    if fork is not None:
        if not isinstance(fork, dict):
            fail(f"platform {platform_name}: fork must be an object")
        source = fork.get("source")
        if not isinstance(source, str) or not source.startswith(("https://", "http://")):
            fail(f"platform {platform_name}: fork source URL is missing")
        if not HEX40.match(str(fork.get("commit", ""))):
            fail(f"platform {platform_name}: fork commit is not an immutable 40-character commit")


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

    validate_dependency_list("ffmpeg_dependencies", manifest.get("ffmpeg_dependencies"))

    tools = manifest.get("tools", {})
    for name, entry in tools.items():
        validate_source_entry("tool", name, entry)
        if not entry.get("license"):
            fail(f"tool {name}: license is missing")

    authenticity = manifest["audio_authenticity"]
    lossprint = authenticity["lossprint"]
    validate_source_entry("audio authenticity", "FlacCompagnon PCM", authenticity["flaccompagnon_pcm"])
    validate_source_entry("audio authenticity", "lossprint", lossprint)
    validate_source_entry("audio authenticity", "lossprint model", lossprint["model"])
    if lossprint["distribution"] != "bundled":
        fail("the distribution must include the pinned lossprint executable")
    digests = [lossprint["cargo_lock_sha256"], lossprint["model"]["sha256"],
               lossprint["model"]["notice_sha256"], lossprint["dependency_notices_sha256"]]
    digests.extend(entry["sha256"] for entry in lossprint["mpl_crates"])
    for platform in lossprint["platforms"].values():
        digests.extend([platform["archive_sha256"], platform["executable_sha256"]])
    digests.extend(entry["sha256"] for entries in lossprint["dependency_notice_overrides"].values()
                   for entry in entries)
    if not all(HEX64.fullmatch(digest) for digest in digests):
        fail("invalid SHA-256 pin in lossprint lock")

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
        validate_platform_override(name, entry, ffmpeg)
        effective = resolve_ffmpeg(manifest, name)
        if not effective.get("required_encoders"):
            fail(f"platform {name}: effective ffmpeg required_encoders is empty")
        if not effective.get("required_decoders"):
            fail(f"platform {name}: effective ffmpeg required_decoders is empty")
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


def check_configure_flags(config: str, ffmpeg: dict, label: str) -> None:
    try:
        tokens = set(shlex.split(config))
    except ValueError as exc:
        fail(f"{label}: cannot parse configuration line: {exc}")
    required_config = ffmpeg.get("required_configure", ffmpeg.get("configure", []))
    for flag in required_config:
        if flag not in tokens:
            fail(f"{label} is missing required configure flag: {flag}")
    for flag in ffmpeg.get("forbidden_configure", []):
        if flag in tokens:
            fail(f"{label} contains forbidden configure flag: {flag}")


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


def pe_info(path: Path) -> tuple[int, list[str]]:
    """Return (COFF machine, imported DLL names) for a PE image."""
    try:
        data = path.read_bytes()
    except OSError as exc:
        fail(f"{path}: cannot read PE image: {exc}")
    if len(data) < 0x40 or data[:2] != b"MZ":
        fail(f"{path}: not a PE image (missing MZ header)")
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_offset + 24 > len(data) or data[pe_offset : pe_offset + 4] != b"PE\0\0":
        fail(f"{path}: not a PE image (missing PE signature)")
    coff = pe_offset + 4
    machine, number_of_sections, _, _, _, optional_size, _ = struct.unpack_from(
        "<HHIIIHH", data, coff
    )
    optional = coff + 20
    if optional + optional_size > len(data) or optional_size < 2:
        fail(f"{path}: truncated PE optional header")
    magic = struct.unpack_from("<H", data, optional)[0]
    if magic == 0x20B:  # PE32+
        data_dir_count = struct.unpack_from("<I", data, optional + 108)[0]
        data_dir_off = optional + 112
    elif magic == 0x10B:  # PE32
        data_dir_count = struct.unpack_from("<I", data, optional + 92)[0]
        data_dir_off = optional + 96
    else:
        fail(f"{path}: unsupported PE optional header magic 0x{magic:04x}")

    section_off = optional + optional_size
    sections: list[tuple[int, int, int, int]] = []
    for index in range(number_of_sections):
        offset = section_off + index * 40
        if offset + 40 > len(data):
            fail(f"{path}: truncated PE section table")
        virtual_size, virtual_address, raw_size, raw_pointer = struct.unpack_from(
            "<IIII", data, offset + 8
        )
        sections.append((virtual_address, virtual_size, raw_pointer, raw_size))

    def rva_to_offset(rva: int) -> int | None:
        for virtual_address, virtual_size, raw_pointer, raw_size in sections:
            span = max(virtual_size, raw_size)
            if virtual_address <= rva < virtual_address + span:
                delta = rva - virtual_address
                if delta < raw_size:
                    return raw_pointer + delta
        return None

    imports: list[str] = []
    if data_dir_count > 1 and data_dir_off + 16 <= len(data):
        import_rva, _ = struct.unpack_from("<II", data, data_dir_off + 8)
        if import_rva:
            descriptor = rva_to_offset(import_rva)
            if descriptor is None:
                fail(f"{path}: import directory RVA 0x{import_rva:x} is not mapped")
            for _ in range(4096):
                if descriptor + 20 > len(data):
                    fail(f"{path}: truncated import descriptor")
                first_thunk, timestamp, forwarder, name_rva, _ = struct.unpack_from(
                    "<IIIII", data, descriptor
                )
                if not (first_thunk or timestamp or forwarder or name_rva):
                    break
                if name_rva == 0:
                    fail(f"{path}: import descriptor has no DLL name")
                name_offset = rva_to_offset(name_rva)
                if name_offset is None:
                    fail(f"{path}: import DLL name RVA 0x{name_rva:x} is not mapped")
                end = data.find(b"\0", name_offset)
                if end < 0:
                    fail(f"{path}: unterminated import DLL name")
                imports.append(data[name_offset:end].decode("ascii", errors="replace"))
                descriptor += 20
            else:
                fail(f"{path}: import descriptor table is not terminated")
    return machine, imports


def is_system_dll(name: str) -> bool:
    lower = name.lower()
    if lower.startswith(("api-ms-win-", "ext-ms-win-")):
        return True
    system_root = os.environ.get("SystemRoot") or os.environ.get("WINDIR") or r"C:\Windows"
    return (Path(system_root) / "System32" / name).is_file()


def check_windows_imports(
    path: Path,
    label: str,
    role: str,
    dist_dir: Path,
    expected_ffmpeg_dlls: list[str] | set[str],
    runtime_libraries: list[str] | set[str],
    *,
    allow_x86: bool = False,
) -> list[str]:
    machine, imports = pe_info(path)
    if machine != 0x8664 and not (allow_x86 and machine == 0x14C):
        fail(f"{label}: unexpected PE machine 0x{machine:04x}")
    expected_ffmpeg_lower = {name.lower() for name in expected_ffmpeg_dlls}
    runtime_lower = {name.lower() for name in runtime_libraries}
    for name in imports:
        lower = name.lower()
        if FFMPEG_DLL_RE.match(name):
            if role not in {"ffmpeg", "ffprobe", "ffmpeg-dll"}:
                fail(f"{label}: forbidden dynamic FFmpeg dependency: {name}")
            if lower not in expected_ffmpeg_lower:
                fail(f"{label}: unexpected FFmpeg DLL dependency: {name}")
            if not (dist_dir / name).is_file():
                fail(f"{label}: missing bundled FFmpeg DLL: {name}")
            continue
        if MSVC_RUNTIME_RE.match(name):
            if lower not in runtime_lower:
                fail(f"{label}: unexpected MSVC runtime dependency: {name}")
            if not (dist_dir / name).is_file():
                fail(f"{label}: missing bundled MSVC runtime DLL: {name}")
            continue
        if EXTERNAL_CODEC_RE.search(name):
            fail(f"{label}: forbidden external codec dependency: {name}")
        if (dist_dir / name).is_file():
            continue
        if is_system_dll(name):
            continue
        fail(f"{label}: unresolved runtime dependency: {name}")
    return imports


def check_linkage(
    path: Path,
    label: str,
    *,
    role: str = "tool",
    dist_dir: Path | None = None,
    platform_name: str | None = None,
    manifest: dict | None = None,
) -> list[str]:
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
        if manifest is not None and platform_name is not None and dist_dir is not None:
            ffmpeg = resolve_ffmpeg(manifest, platform_name)
            expected = (
                ffmpeg.get("shared_libraries", [])
                if ffmpeg.get("linkage") == "shared"
                else []
            )
            runtime = (
                manifest.get("platforms", {})
                .get(platform_name, {})
                .get("msvc_runtime", {})
                .get("libraries", [])
            )
            return check_windows_imports(
                path,
                label,
                role,
                dist_dir,
                expected,
                runtime,
                allow_x86=label.lower() == "bakbeat-netmd-driver.exe",
            )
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
    return []


def inspect_audio_profile(path: Path, profile: dict, *, probe: bool = False) -> dict:
    names = {
        "demuxer": {name: profile["demuxer_names"].get(name, name) for name in profile["demuxers"]}
        | profile["artwork_demuxers"],
    }
    if not probe:
        names.update({
            "muxer": {name: profile["muxer_names"].get(name, name) for name in profile["muxers"]},
            "decoder": {name: profile["decoder_names"].get(name, name) for name in profile["decoders"]},
            "encoder": {
                name: profile["encoder_names"].get(name, name)
                for name in {target["encoder"] for target in profile["outputs"].values()}
                | set(profile["extra_encoders"])
            },
        })
    flags = {"demuxer": "D", "muxer": "E", "decoder": "A", "encoder": "A"}
    report = {}
    for kind, expected in names.items():
        result = run([str(path), "-hide_banner", f"-{kind}s"])
        if result.returncode != 0:
            fail(f"{path.name} -{kind}s failed: {result.stderr.strip()}")
        found = {
            name
            for line in result.stdout.splitlines()
            if len(parts := line.split()) > 1 and parts[0].startswith(flags[kind])
            for name in parts[1].split(",")
        }
        missing = sorted(set(expected.values()) - found)
        if missing:
            fail(f"{path.name} is missing shared audio {kind}s: " + ", ".join(missing))
        report[f"{kind}s"] = sorted(set(expected.values()))
    return report


def inspect_ffmpeg(path: Path, manifest: dict, platform_name: str | None, dist_dir: Path) -> dict:
    if not path.is_file():
        fail(f"ffmpeg binary not found: {path}")
    version = run([str(path), "-hide_banner", "-version"])
    if version.returncode != 0:
        fail(f"ffmpeg -version failed: {version.stderr.strip()}")
    config = parse_configuration(version.stdout)
    if not config:
        fail("ffmpeg did not report a configuration line")

    ffmpeg = resolve_ffmpeg(manifest, platform_name)
    expected_version = f"ffmpeg version {ffmpeg['version']} "
    if not version.stdout.startswith(expected_version):
        fail(f"ffmpeg is not the pinned build: expected {expected_version.strip()!r}")
    compiler_version = ffmpeg.get("compiler_version")
    if compiler_version and compiler_version not in version.stdout:
        fail(f"ffmpeg was not built with the recorded compiler version {compiler_version!r}")
    check_configure_flags(config, ffmpeg, "ffmpeg")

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
    audio_authenticity = manifest["audio_authenticity"]
    required_encoders = set(ffmpeg["required_encoders"]) | set(audio_authenticity["required_ffmpeg_encoders"])
    missing_encoders = sorted(required_encoders - encoders)
    missing_decoders = sorted(set(ffmpeg["required_decoders"]) - decoders)
    if missing_encoders:
        fail("ffmpeg is missing required encoders: " + ", ".join(missing_encoders))
    if missing_decoders:
        fail("ffmpeg is missing required decoders: " + ", ".join(missing_decoders))

    required_filters = set(audio_authenticity["required_ffmpeg_filters"])
    filters_result = run([str(path), "-hide_banner", "-filters"])
    filters = {
        parts[1] for line in filters_result.stdout.splitlines()
        if len(parts := line.split()) >= 3 and "->" in parts[2]
    }
    if filters_result.returncode != 0:
        fail(f"ffmpeg -filters failed: {filters_result.stderr.strip()}")
    if missing_filters := sorted(required_filters - filters):
        fail("ffmpeg is missing audio authenticity filters: " + ", ".join(missing_filters))

    if required_demuxers := ffmpeg.get("required_demuxers"):
        demuxers_result = run([str(path), "-hide_banner", "-demuxers"])
        if demuxers_result.returncode != 0:
            fail(f"ffmpeg -demuxers failed: {demuxers_result.stderr.strip()}")
        demuxers = {
            name
            for line in demuxers_result.stdout.splitlines()
            if (parts := line.split()) and len(parts) > 1 and parts[0] == "D"
            for name in parts[1].split(",")
        }
        missing_demuxers = sorted(set(required_demuxers) - demuxers)
        if missing_demuxers:
            fail("ffmpeg is missing required demuxers: " + ", ".join(missing_demuxers))

    imports = check_linkage(
        path,
        "ffmpeg",
        role="ffmpeg",
        dist_dir=dist_dir,
        platform_name=platform_name,
        manifest=manifest,
    )
    if platform_name == "windows-x86_64" and ffmpeg.get("linkage") == "shared":
        imported_ffmpeg = {name.lower() for name in imports if FFMPEG_DLL_RE.match(name)}
        if not imported_ffmpeg:
            fail("ffmpeg: shared build does not import any FFmpeg DLL")
        for core in ("avcodec", "avformat", "avutil"):
            if not any(name.startswith(core + "-") for name in imported_ffmpeg):
                fail(f"ffmpeg: shared build does not import the {core} DLL")
    return {
        "path": str(path),
        "sha256": sha256(path),
        "version": version.stdout.splitlines()[0].strip() if version.stdout else "",
        "configuration": config,
        "license": expected,
        "encoders": len(encoders),
        "decoders": len(decoders),
        "audio_authenticity_filters": sorted(required_filters),
        "linkage": ffmpeg.get("linkage", "static"),
        "imports": imports,
    }


def inspect_ffprobe(path: Path, manifest: dict, platform_name: str | None, dist_dir: Path) -> dict:
    if not path.is_file():
        fail(f"ffprobe binary not found: {path}")
    version = run([str(path), "-hide_banner", "-version"])
    if version.returncode != 0:
        fail(f"ffprobe -version failed: {version.stderr.strip()}")
    ffmpeg = resolve_ffmpeg(manifest, platform_name)
    expected_version = f"ffprobe version {ffmpeg['version']} "
    if not version.stdout.startswith(expected_version):
        fail(f"ffprobe is not the pinned build: expected {expected_version.strip()!r}")
    config = parse_configuration(version.stdout)
    if config:
        check_configure_flags(config, ffmpeg, "ffprobe")
    imports = check_linkage(
        path,
        "ffprobe",
        role="ffprobe",
        dist_dir=dist_dir,
        platform_name=platform_name,
        manifest=manifest,
    )
    if platform_name == "windows-x86_64" and ffmpeg.get("linkage") == "shared":
        imported_ffmpeg = {name.lower() for name in imports if FFMPEG_DLL_RE.match(name)}
        if not imported_ffmpeg:
            fail("ffprobe: shared build does not import any FFmpeg DLL")
        for core in ("avcodec", "avformat", "avutil"):
            if not any(name.startswith(core + "-") for name in imported_ffmpeg):
                fail(f"ffprobe: shared build does not import the {core} DLL")
    return {
        "path": str(path),
        "sha256": sha256(path),
        "version": version.stdout.splitlines()[0].strip() if version.stdout else "",
        "configuration": config,
        "imports": imports,
    }


def inspect_tool(
    path: Path,
    name: str,
    manifest: dict,
    platform_name: str | None,
    dist_dir: Path,
) -> dict:
    if not path.is_file():
        fail(f"{name} binary not found: {path}")
    result = run([str(path), "-h"])
    if result.returncode != 0:
        fail(f"{name} -h failed with exit {result.returncode}")
    imports = check_linkage(
        path,
        name,
        role="tool",
        dist_dir=dist_dir,
        platform_name=platform_name,
        manifest=manifest,
    )
    return {
        "path": str(path),
        "sha256": sha256(path),
        "help_exit": result.returncode,
        "imports": imports,
    }


def inspect_aal(
    path: Path,
    entry: dict,
    manifest: dict,
    platform_name: str | None,
    dist_dir: Path,
) -> dict:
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
    imports = check_linkage(
        path,
        "atracdenc-aal",
        role="tool",
        dist_dir=dist_dir,
        platform_name=platform_name,
        manifest=manifest,
    )
    return {
        "path": str(path),
        "sha256": sha256(path),
        "version": expected,
        "profiles": sorted(profiles),
        "imports": imports,
    }


def inspect_bbt(
    path: Path,
    manifest: dict,
    platform_name: str | None,
    dist_dir: Path,
) -> dict:
    if not path.is_file():
        fail(f"bbt binary not found: {path}")
    version = run([str(path), "--version"])
    if version.returncode != 0:
        fail(f"bbt --version failed: {version.stderr.strip()}")
    imports = check_linkage(
        path,
        "bbt",
        role="tool",
        dist_dir=dist_dir,
        platform_name=platform_name,
        manifest=manifest,
    )
    return {
        "path": str(path),
        "sha256": sha256(path),
        "version": version.stdout.strip(),
        "imports": imports,
    }


def inspect_lossprint(path: Path, manifest: dict, platform_name: str, dist_dir: Path) -> dict:
    entry = manifest["audio_authenticity"]["lossprint"]
    pin = entry["platforms"][platform_name]
    if not path.is_file() or sha256(path) != pin["executable_sha256"]:
        fail("lossprint executable is missing or differs from the locked upstream image")
    version = run([str(path.resolve()), "--version"])
    if version.returncode != 0 or version.stdout.strip() != f'lossprint {entry["version"]}':
        fail(f"lossprint failed its version check: {version.stderr.strip()}")
    imports = check_linkage(
        path, "lossprint", dist_dir=dist_dir, platform_name=platform_name, manifest=manifest,
    )
    return {
        "path": str(path), "version": version.stdout.strip(),
        "sha256": pin["executable_sha256"], "model_sha256": entry["model"]["sha256"],
        "imports": imports,
    }


def verify_windows_runtime_layout(dist_dir: Path, manifest: dict, platform_name: str) -> dict:
    """Verify the Windows shared FFmpeg DLL and MSVC runtime layout.

    Every PE image in the distribution root is inspected. FFmpeg DLL imports are
    allowed only for ffmpeg.exe/ffprobe.exe and the FFmpeg DLLs themselves; the
    tools must not import Libav. Every imported FFmpeg DLL and MSVC runtime DLL
    must be bundled beside the executables. Other imports must be Windows system
    DLLs (including UCRT API sets).
    """
    ffmpeg = resolve_ffmpeg(manifest, platform_name)
    platform_record = manifest["platforms"][platform_name]
    expected_ffmpeg = [str(name) for name in ffmpeg.get("shared_libraries", [])]
    runtime_libraries = [
        str(name) for name in platform_record.get("msvc_runtime", {}).get("libraries", [])
    ]
    if not expected_ffmpeg:
        fail("windows-x86_64: no shared FFmpeg libraries recorded")
    if not runtime_libraries:
        fail("windows-x86_64: no MSVC runtime libraries recorded")

    for name in expected_ffmpeg + runtime_libraries:
        if not (dist_dir / name).is_file():
            fail(f"windows-x86_64: missing bundled runtime file: {name}")

    actual_ffmpeg = {
        path.name.lower()
        for path in dist_dir.glob("*.dll")
        if FFMPEG_DLL_RE.match(path.name)
    }
    expected_ffmpeg_lower = {name.lower() for name in expected_ffmpeg}
    if actual_ffmpeg != expected_ffmpeg_lower:
        fail(
            "windows-x86_64: FFmpeg DLL set mismatch: "
            f"expected {sorted(expected_ffmpeg_lower)}, found {sorted(actual_ffmpeg)}"
        )

    actual_runtime = {
        path.name.lower()
        for path in dist_dir.glob("*.dll")
        if MSVC_RUNTIME_RE.match(path.name)
    }
    expected_runtime_lower = {name.lower() for name in runtime_libraries}
    if actual_runtime != expected_runtime_lower:
        fail(
            "windows-x86_64: MSVC runtime DLL set mismatch: "
            f"expected {sorted(expected_runtime_lower)}, found {sorted(actual_runtime)}"
        )

    pe_files: dict[str, list[str]] = {}
    for path in sorted(dist_dir.iterdir()):
        if not path.is_file() or path.suffix.lower() not in {".exe", ".dll"}:
            continue
        lower = path.name.lower()
        if lower in {"ffmpeg.exe", "ffprobe.exe"}:
            role = lower.removesuffix(".exe")
        elif FFMPEG_DLL_RE.match(path.name):
            role = "ffmpeg-dll"
        else:
            role = "tool"
        imports = check_windows_imports(
            path,
            path.name,
            role,
            dist_dir,
            expected_ffmpeg,
            runtime_libraries,
            allow_x86=lower == "bakbeat-netmd-driver.exe",
        )
        if lower in {"ffmpeg.exe", "ffprobe.exe"}:
            imported_ffmpeg = {name.lower() for name in imports if FFMPEG_DLL_RE.match(name)}
            for core in ("avcodec", "avformat", "avutil"):
                if not any(name.startswith(core + "-") for name in imported_ffmpeg):
                    fail(f"{path.name}: shared build does not import the {core} DLL")
        pe_files[path.name] = imports

    return {
        "shared_libraries": expected_ffmpeg,
        "runtime_libraries": runtime_libraries,
        "pe_files": pe_files,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--platform")
    parser.add_argument("--ffmpeg")
    parser.add_argument("--ffprobe")
    parser.add_argument("--atracdenc")
    parser.add_argument("--atracdenc-aal")
    parser.add_argument("--bbt")
    parser.add_argument("--bbt-version", help="expected Cargo package version of the staged BBT")
    parser.add_argument("--dist-dir")
    parser.add_argument("--json-out")
    parser.add_argument("--manifest-only", action="store_true")
    args = parser.parse_args()

    manifest_path = Path(args.manifest)
    manifest = validate_manifest(load_manifest(manifest_path))
    audio_profile = None
    if args.platform in (None, "macos-arm64", "windows-x86_64"):
        try:
            audio_profile_path = manifest_path.resolve().parents[1] / manifest["audio_profile"]
            audio_profile = json.loads(audio_profile_path.read_text(encoding="utf-8"))
            shared_configure = audio_configure(audio_profile)
        except (OSError, ValueError, KeyError) as exc:
            fail(f"cannot read shared audio profile: {exc}")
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
        report["effective_ffmpeg"] = resolve_ffmpeg(manifest, args.platform)

    if not args.manifest_only:
        if not args.ffmpeg:
            fail("--ffmpeg is required unless --manifest-only is used")
        dist_dir = Path(args.dist_dir) if args.dist_dir else Path(args.ffmpeg).parent
        report["ffmpeg"] = inspect_ffmpeg(Path(args.ffmpeg), manifest, args.platform, dist_dir)
        if args.ffprobe:
            report["ffprobe"] = inspect_ffprobe(
                Path(args.ffprobe), manifest, args.platform, dist_dir
            )
        if audio_profile is not None and args.platform:
            if not args.ffprobe:
                fail("--ffprobe is required to verify the shared audio profile")
            for name in ("ffmpeg", "ffprobe"):
                path = Path(getattr(args, name))
                version = run([str(path), "-hide_banner", "-version"])
                check_configure_flags(
                    parse_configuration(version.stdout), {"required_configure": shared_configure}, name
                )
                report[name]["audio_profile"] = inspect_audio_profile(
                    path, audio_profile, probe=name == "ffprobe"
                )
        if args.atracdenc:
            report["atracdenc"] = inspect_tool(
                Path(args.atracdenc), "atracdenc", manifest, args.platform, dist_dir
            )
        aal_entry = manifest.get("tools", {}).get("atracdenc-aal")
        if aal_entry:
            if not args.atracdenc_aal:
                fail("--atracdenc-aal is required by the locked toolchain")
            report["atracdenc_aal"] = inspect_aal(
                Path(args.atracdenc_aal), aal_entry, manifest, args.platform, dist_dir
            )
        if args.bbt:
            report["bbt"] = inspect_bbt(Path(args.bbt), manifest, args.platform, dist_dir)
            if not args.platform:
                fail("--platform is required to validate a staged BBT distribution")
            name = "lossprint.exe" if args.platform == "windows-x86_64" else "lossprint"
            report["lossprint"] = inspect_lossprint(dist_dir / name, manifest, args.platform, dist_dir)
        if args.bbt_version:
            expected_version = f"bbt {args.bbt_version}"
            actual_version = report.get("bbt", {}).get("version")
            if actual_version != expected_version:
                fail(f"staged BBT version {actual_version!r}, expected {expected_version!r}")
        if platform.system() == "Windows" and args.platform == "windows-x86_64":
            report["windows_runtime_layout"] = verify_windows_runtime_layout(
                dist_dir, manifest, args.platform
            )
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
