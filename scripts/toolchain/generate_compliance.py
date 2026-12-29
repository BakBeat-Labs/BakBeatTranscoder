#!/usr/bin/env python3
"""Generate compliance materials from the locked toolchain manifest.

The output is intentionally generated rather than hand-maintained so notices
cannot drift from the recorded dependency set. No legal conclusion is encoded
here; the generator records the manifest facts and includes the license texts.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shlex
import shutil
import subprocess
from pathlib import Path


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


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


def format_configure(tokens: list[str]) -> str:
    return " ".join(shlex.quote(token) if any(ch.isspace() for ch in token) else token for token in tokens)


def copy_tree(source: Path, destination: Path) -> None:
    if destination.exists():
        shutil.rmtree(destination)
    shutil.copytree(source, destination)


def generate_rust_notices(
    output: Path, platform_name: str, crate: str, filename: str, title: str, relationship: str
) -> list[dict]:
    target = {
        "macos-arm64": "aarch64-apple-darwin",
        "linux-x86_64": "x86_64-unknown-linux-gnu",
        "windows-x86_64": "x86_64-pc-windows-msvc",
    }[platform_name]
    root = Path(__file__).resolve().parents[2]
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--filter-platform", target],
        cwd=root,
    ))
    selected = subprocess.check_output(
        ["cargo", "tree", "--locked", "--offline", "--package", crate, "--edges", "normal",
         "--target", target, "--prefix", "none", "--no-dedupe", "--format", "{p}"],
        cwd=root, text=True,
    )
    packages = {f'{p["name"]} v{p["version"]}': p for p in metadata["packages"]}
    notices = [title, ""]
    components = []
    for identifier in sorted(set(selected.splitlines())):
        package = packages[identifier]
        root = Path(package["manifest_path"]).parent
        licenses = sorted({path for pattern in ("LICENSE*", "COPYING*", "NOTICE*")
                           for path in root.glob(pattern) if path.is_file()})
        if not package["license"] or not licenses:
            raise SystemExit(f"missing license data for {identifier}")
        notices.extend([identifier, f'SPDX: {package["license"]}', ""])
        for path in licenses:
            notices.extend([path.name, path.read_text(encoding="utf-8").rstrip(), ""])
        components.append({
            "type": "library", "name": package["name"], "version": package["version"],
            "purl": f'pkg:cargo/{package["name"]}@{package["version"]}',
            "licenses": [{"expression": package["license"]}],
            "properties": [{"name": "relationship", "value": relationship}],
        })
    (output / filename).write_text("\n".join(notices), encoding="utf-8")
    return components


def generate_lossprint_notices(output: Path, platform: str, entry: dict) -> list[dict]:
    root = Path(__file__).resolve().parents[2]
    catalog = root / entry["dependency_notices"]
    if sha256(catalog) != entry["dependency_notices_sha256"]:
        raise SystemExit("lossprint notice catalogue differs from the lock")
    data = json.loads(catalog.read_text(encoding="utf-8"))
    packages = [pkg for pkg in data["packages"] if platform in pkg["platforms"]]
    if not packages:
        raise SystemExit(f"no lossprint dependency notices for {platform}")
    model = entry["model"]
    notices = [
        f'lossprint {entry["version"]} by Max Johnson', f'{entry["source"]} at {entry["revision"]}',
        "", f'Embedded lossprint ONNX model v{model["version"]}, published by Max Johnson (maxdj).',
        f'Model license: {model["license"]} (pinned upstream model card).', model["notice_source"],
        f'Model SHA-256: {model["sha256"]}.', "",
        "The model and CLI use the MIT terms. The upstream copyright notice",
        "and MIT text appear below with the lossprint package.", "",
        "Locked CLI dependency notices (normal and build closure)", "",
    ]
    used_texts = {}
    components = [{
        "type": "file", "name": "lossprint ONNX model", "version": model["version"],
        "hashes": [{"alg": "SHA-256", "content": model["sha256"]}],
        "licenses": [{"expression": model["license"]}],
        "properties": [{"name": "source", "value": model["source"]}],
    }]
    for package in packages:
        name, version = package["package"].split("@", 1)
        notices.extend([package["package"], f'SPDX: {package["license"]}'])
        for filename, digest in sorted(package["notices"].items()):
            if digest not in used_texts:
                text = data["texts"][digest]
                if hashlib.sha256(text.encode()).hexdigest() != digest:
                    raise SystemExit(f"invalid lossprint license text for {name}")
                used_texts[digest] = len(used_texts) + 1
            notices.append(f'  License text {used_texts[digest]} ({filename})')
        notices.append("")
        properties = [{"name": "relationship", "value": "in the locked lossprint CLI build closure"}]
        if name == "lossprint":
            properties.extend([
                {"name": "source", "value": entry["source"]},
                {"name": "revision", "value": entry["revision"]},
            ])
        components.append({
            "type": "application" if name == "lossprint" else "library",
            "name": name, "version": version, "purl": f"pkg:cargo/{name}@{version}",
            "licenses": [{"expression": package["license"]}], "properties": properties,
        })
    for digest, number in used_texts.items():
        notices.extend([f"License text {number}", "", data["texts"][digest], ""])
    destination = output / "notices" / "lossprint"
    destination.mkdir(parents=True, exist_ok=True)
    (destination / "THIRD-PARTY-NOTICES.txt").write_text("\n".join(notices), encoding="utf-8")
    return components


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--platform", required=True)
    parser.add_argument("--output", default="dist/compliance")
    parser.add_argument("--bin-dir")
    parser.add_argument("--license-dir")
    parser.add_argument("--ffmpeg-dist", help="staged FFmpeg distribution containing licenses/BUILD_INFO")
    parser.add_argument("--msvc-license-file", help="Visual C++ Redistributable license text (Redist.txt)")
    args = parser.parse_args()

    manifest = json.loads(Path(args.manifest).read_text())
    platform = manifest["platforms"][args.platform]
    ffmpeg = resolve_ffmpeg(manifest, args.platform)
    ffmpeg_dependencies = resolve_ffmpeg_dependencies(manifest, args.platform)
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=True)
    id3_components = generate_rust_notices(
        output, args.platform, "id3", "BBT-ID3-NOTICES.txt",
        "BBT ID3 decoder and its linked dependencies", "linked into bbt for DSDIFF metadata",
    )
    lossprint_components = generate_lossprint_notices(output, args.platform, manifest["audio_authenticity"]["lossprint"])
    authenticity = manifest["audio_authenticity"]["flaccompagnon_pcm"]
    rate_components = generate_rust_notices(
        output, args.platform, f'rustfft@{authenticity["rustfft"]}', "BBT-PCM-ANALYSIS-NOTICES.txt",
        f'FlacCompagnon PCM-only analysis, {authenticity["source"]} at {authenticity["revision"]} '
        f'({authenticity["license"]}). See the bundled MPL-2.0 text and BBT source offer. '
        'Linked Rust dependencies follow.',
        "linked into bbt for standalone PCM bandwidth evidence",
    )
    rate_components.append({
        "type": "library",
        "name": "FlacCompagnon PCM bandwidth analysis",
        "version": authenticity["revision"],
        "licenses": [{"expression": authenticity["license"]}],
        "properties": [{"name": "source", "value": authenticity["source"]}],
    })

    manifest_path = Path(args.manifest)
    license_candidates = []
    if args.license_dir:
        license_candidates.append(Path(args.license_dir))
    license_candidates.extend([manifest_path.parent / "licenses", Path("licenses")])
    license_dir = next(
        (candidate for candidate in license_candidates if any(candidate.glob("*.txt"))),
        None,
    )
    if license_dir is None:
        raise SystemExit("no license text directory found next to manifest or at ./licenses")
    for license_file in sorted(license_dir.glob("*.txt")):
        shutil.copy2(license_file, output / license_file.name)

    # Stage the full upstream FFmpeg license texts and build metadata when a
    # staged FFmpeg distribution is supplied. The distribution build also
    # stages these directly into dist/licenses/ffmpeg before this generator runs.
    if args.ffmpeg_dist:
        ffmpeg_dist = Path(args.ffmpeg_dist)
        ffmpeg_license_out = output / "licenses" / "ffmpeg"
        has_ffmpeg_licenses = (ffmpeg_dist / "licenses").is_dir() or any(
            (ffmpeg_dist / name).is_file()
            for name in ("THIRD-PARTY-LICENSES", "BUILD_INFO.txt", "LICENSE.txt")
        ) or any(ffmpeg_dist.glob("COPYING.*"))
        if has_ffmpeg_licenses:
            if (ffmpeg_dist / "licenses").is_dir():
                copy_tree(ffmpeg_dist / "licenses", ffmpeg_license_out)
            ffmpeg_license_out.mkdir(parents=True, exist_ok=True)
            for name in ("THIRD-PARTY-LICENSES", "BUILD_INFO.txt", "LICENSE.txt"):
                source = ffmpeg_dist / name
                if source.is_file():
                    shutil.copy2(source, ffmpeg_license_out / name)
            for source in sorted(ffmpeg_dist.glob("COPYING.*")):
                if source.is_file():
                    shutil.copy2(source, ffmpeg_license_out / source.name)

    if args.msvc_license_file:
        msvc_license = Path(args.msvc_license_file)
        if msvc_license.is_file():
            msvc_out = output / "licenses" / "msvc"
            msvc_out.mkdir(parents=True, exist_ok=True)
            shutil.copy2(msvc_license, msvc_out / "Redist.txt")

    lines = [
        "THIRD-PARTY LICENSES",
        "====================",
        "",
        f"Generated from toolchain/toolchain.lock.json for profile "
        f"{manifest['profile']} ({args.platform}).",
        "",
        "This file is generated. Do not edit by hand.",
        "",
        "PART 1 - BUNDLED EXTERNAL TOOLS",
        "-------------------------------",
        "",
        "1.1 FFmpeg and ffprobe",
        f"Version: {ffmpeg['version']}",
        f"License: {ffmpeg['license']}",
        f"Source: {ffmpeg['source']}",
    ]
    if ffmpeg.get("ref"):
        lines.append(f"Ref: {ffmpeg['ref']}")
    lines.extend(
        [
            f"Revision: {ffmpeg.get('revision', 'archive')}",
            f"Source SHA-256: {ffmpeg.get('source_sha256', 'not applicable')}",
        ]
    )
    if ffmpeg.get("upstream_source"):
        lines.append(f"Upstream source: {ffmpeg['upstream_source']}")
    if ffmpeg.get("upstream_ref"):
        lines.append(f"Upstream ref: {ffmpeg['upstream_ref']}")
    if ffmpeg.get("upstream_revision"):
        lines.append(f"Upstream revision: {ffmpeg['upstream_revision']}")
    if ffmpeg.get("compiler"):
        lines.append(f"Compiler: {ffmpeg['compiler']}")
    if ffmpeg.get("toolset"):
        lines.append(f"Toolset: {ffmpeg['toolset']}")
    if ffmpeg.get("linkage"):
        lines.append(f"Linkage: {ffmpeg['linkage']}")
    if ffmpeg.get("shared_libraries"):
        lines.append("Shared libraries: " + ", ".join(ffmpeg["shared_libraries"]))
    if ffmpeg.get("runtime_dependencies"):
        lines.append("Runtime dependencies: " + ", ".join(ffmpeg["runtime_dependencies"]))
    if ffmpeg.get("build_profile"):
        lines.append(f"Build profile: {ffmpeg['build_profile']}")
    if ffmpeg.get("build_mode"):
        lines.append(f"Build mode: {ffmpeg['build_mode']}")
    if ffmpeg.get("build_scripts"):
        lines.append("Build scripts: " + ", ".join(ffmpeg["build_scripts"]))
    lines.extend(
        [
            "Configuration:",
            "  " + format_configure(ffmpeg["configure"]),
            "",
            "FFmpeg is invoked as a separate executable. It is not linked into bbt",
            "or into the BakBeat applications. The full GPL license text is included",
            "in this directory as GPL-3.0.txt.",
            "",
            "The FFmpeg source is deckard-ffmpeg, a fork of upstream FFmpeg 9.1.",
            "deckard-ffmpeg's own modifications are licensed LGPL-2.1-or-later; they",
            "are combined into this GPL build under the GNU GPL. Upstream FFmpeg",
            "source is dual-licensed (LGPL-2.1-or-later or GPL-2.0-or-later) and this",
            "build is configured with --enable-gpl.",
        ]
    )
    if (output / "licenses" / "ffmpeg").is_dir():
        lines.extend(
            [
                "",
                "Full upstream FFmpeg and third-party license texts, the Deckard",
                "THIRD-PARTY-LICENSES notice, and BUILD_INFO.txt are included in",
                "licenses/ffmpeg/.",
            ]
        )
    lines.extend(["", "FFmpeg build dependencies statically linked into FFmpeg:"])
    for dep in ffmpeg_dependencies:
        lines.extend(
            [
                "",
                f"  {dep['name']}",
                f"    License: {dep['license']}",
                f"    Source: {dep['source']}",
            ]
        )
        if dep.get("ref"):
            lines.append(f"    Ref: {dep['ref']}")
        lines.extend(
            [
                f"    Revision: {dep.get('revision', 'archive')}",
                f"    Archive SHA-256: {dep.get('source_sha256', 'not applicable')}",
                f"    Relationship: {dep['relationship']}",
            ]
        )

    for name, tool in manifest.get("tools", {}).items():
        lines.extend(
            [
                "",
                f"1.x {name}",
                f"Version: {tool.get('version', '')}",
                f"License: {tool['license']}",
                f"Source: {tool['source']}",
            ]
        )
        if tool.get("ref"):
            lines.append(f"Ref: {tool['ref']}")
        lines.extend(
            [
                f"Revision: {tool.get('revision', 'archive')}",
                f"Relationship: {tool.get('relationship', 'separate executable')}",
            ]
        )
        if tool.get("source_sha256"):
            lines.append(f"Source SHA-256: {tool['source_sha256']}")
        if tool.get("upstream_commit"):
            lines.append(f"Upstream: {tool['upstream_repository']} commit {tool['upstream_commit']}")
        lines.extend(tool.get("attribution", []))
        if tool.get("static_dependencies"):
            lines.append("Static dependencies: " + ", ".join(tool["static_dependencies"]))

    msvc = platform.get("msvc_runtime")
    if msvc:
        lines.extend(
            [
                "",
                "1.y Microsoft Visual C++ runtime",
                f"Toolset: {msvc.get('toolset', '')}",
                f"Compiler version: {msvc.get('compiler_version', '')}",
                "Libraries: " + ", ".join(msvc.get("libraries", [])),
                f"License: {msvc.get('license', '')}",
                f"License text: {msvc.get('license_text', '')}",
                "License URL: https://aka.ms/vs/18/redistribution",
                "Relationship: bundled application-local runtime DLLs required by the",
                "MSVC-built FFmpeg and tools; redistributed under Microsoft's",
                "Visual Studio redistribution terms.",
            ]
        )

    lines.extend(
        [
            "",
            "PART 2 - RUST DEPENDENCIES",
            "--------------------------",
            "bbt is licensed MPL-2.0. The Rust dependency inventory is generated",
            "from Cargo.lock and cargo metadata by the toolchain validation job.",
            "The DSDIFF ID3 decoder and its linked dependency notices are recorded",
            "in BBT-ID3-NOTICES.txt.",
            "",
            "PART 3 - SOURCE AND RELINKING MATERIALS",
            "---------------------------------------",
            "The pinned FlacCompagnon PCM source and its FFT dependencies are documented in",
            "BBT-PCM-ANALYSIS-NOTICES.txt.",
            "Lossprint 1.1.0 is a separate MIT executable containing the MIT v1.0 ONNX model.",
            "Its exact model identification and dependency notices are in",
            "notices/lossprint/THIRD-PARTY-NOTICES.txt.",
            "",
            "See SOURCE-OFFER.md and the corresponding source archive produced by",
            "scripts/toolchain/fetch_sources.py for the exact source revisions,",
            "patches, configure lines, and build scripts.",
            "",
        ]
    )
    (output / "THIRD-PARTY-LICENSES").write_text("\n".join(lines) + "\n")

    source_offer = [
        "# Corresponding Source Offer",
        "",
        f"Toolchain profile: `{manifest['profile']}`",
        f"Platform: `{args.platform}`",
        "",
        "The complete source inputs for this toolchain are identified by immutable",
        "commit SHA or archive SHA-256 in `toolchain/toolchain.lock.json`.",
        "The corresponding source archive is generated by:",
        "",
        "```bash",
        "python3 scripts/toolchain/fetch_sources.py --platform " + args.platform + " --output dist/source",
        "```",
        "",
        "It contains the upstream sources, local patches, build scripts, configure",
        "lines, and license files needed to rebuild and replace the covered tools.",
        "",
        "FFmpeg is GPL-3.0-or-later for the full profile. The bundled GPL text and",
        "the exact FFmpeg configure line are in THIRD-PARTY-LICENSES. FFmpeg is a",
        "separate executable; it is not linked into bbt or the applications.",
        "",
        "FFmpeg is built from deckard-ffmpeg (a fork of upstream FFmpeg 9.1).",
        "deckard-ffmpeg's modifications are LGPL-2.1-or-later and are combined into",
        "this GPL build under the GNU GPL; upstream FFmpeg source is dual-licensed",
        "(LGPL-2.1-or-later or GPL-2.0-or-later) and this build uses --enable-gpl.",
        "The deckard-ffmpeg source and the exact pinned revision are recorded in",
        "THIRD-PARTY-LICENSES and toolchain/toolchain.lock.json.",
    ]
    if platform.get("ffmpeg_override"):
        source_offer.extend(
            [
                "",
                "For this platform FFmpeg uses the shared Deckard source and Windows",
                "patches recorded in toolchain/toolchain.lock.json:",
                f"  {ffmpeg['source']} ({ffmpeg.get('ref', '')}) at {ffmpeg.get('revision', '')}",
                "The corresponding source archive includes the patch that supplies the",
                "BakBeat build profile (" + ", ".join(ffmpeg.get("build_scripts", [])) + ").",
                "The Windows build uses the MSVC shared-library layout; the FFmpeg DLLs",
                "and the required MSVC runtime DLLs are bundled beside the executables.",
            ]
        )
    source_offer.extend(
        [
            "",
            "atracdenc is LGPL-2.1 and statically links libsndfile 1.2.2 (LGPL-2.1-or-later).",
            "The atracdenc and libsndfile sources and build scripts are included in the",
            "corresponding source archive.",
            "",
            "atracdenc-aal (AtracDEnc-AAL, developed on top of AtracDEnc) is",
            "LGPL-2.1-or-later. It is a separate executable built from the unmodified,",
            "checksum-pinned release source, which the corresponding source archive",
            "contains together with scripts/toolchain/build_aal.py. To replace it,",
            "modify that source, rebuild it, and put the result beside bbt or point",
            "BBT_ATRACDENC_AAL_PATH at it.",
        ]
    )
    if msvc:
        source_offer.extend(
            [
                "",
                "The bundled Microsoft Visual C++ runtime DLLs are redistributed under",
                "Microsoft's Visual Studio redistribution terms. The license pointer",
                "shipped with Visual Studio is included at licenses/msvc/Redist.txt;",
                "the current terms are published at https://aka.ms/vs/18/redistribution.",
            ]
        )
    source_offer.extend(
        [
            "",
            "No statement in this file is a legal opinion. Distribution-specific",
            "approval remains an owner decision where the terms are not settled.",
            "",
        ]
    )
    source_offer.extend([
        "The MPL-2.0 PCM-only FlacCompagnon source is part of the BBT source",
        "archive under src/audio_authenticity/flaccompagnon. See",
        "BBT-PCM-ANALYSIS-NOTICES.txt for the upstream revision and FFT dependencies.",
        "The source archive contains the pinned lossprint source, MIT ONNX model,",
        "and checksum-verified source crates for its linked MPL-2.0 dependencies.",
        "",
    ])
    (output / "SOURCE-OFFER.md").write_text("\n".join(source_offer))

    components = []
    ffmpeg_properties = [
        {"name": "source", "value": ffmpeg["source"]},
        {"name": "source_sha256", "value": ffmpeg.get("source_sha256", "")},
        {"name": "revision", "value": ffmpeg.get("revision", "")},
        {"name": "ref", "value": ffmpeg.get("ref", "")},
        {"name": "configure", "value": " ".join(ffmpeg["configure"])},
    ]
    for key in (
        "upstream_source",
        "upstream_ref",
        "upstream_revision",
        "compiler",
        "compiler_version",
        "toolset",
        "linkage",
        "build_profile",
        "build_mode",
    ):
        if ffmpeg.get(key):
            ffmpeg_properties.append({"name": key, "value": str(ffmpeg[key])})
    if ffmpeg.get("shared_libraries"):
        ffmpeg_properties.append(
            {"name": "shared_libraries", "value": ", ".join(ffmpeg["shared_libraries"])}
        )
    if ffmpeg.get("runtime_dependencies"):
        ffmpeg_properties.append(
            {"name": "runtime_dependencies", "value": ", ".join(ffmpeg["runtime_dependencies"])}
        )
    if ffmpeg.get("build_scripts"):
        ffmpeg_properties.append(
            {"name": "build_scripts", "value": ", ".join(ffmpeg["build_scripts"])}
        )
    components.append(
        {
            "type": "application",
            "name": "ffmpeg",
            "version": ffmpeg["version"],
            "licenses": [{"license": {"id": ffmpeg["license"]}}],
            "properties": ffmpeg_properties,
        }
    )
    for dep in ffmpeg_dependencies:
        components.append(
            {
                "type": "library",
                "name": dep["name"],
                "version": dep.get("ref", ""),
                "licenses": [{"license": {"id": dep["license"]}}],
                "properties": [
                    {"name": "source", "value": dep["source"]},
                    {"name": "revision", "value": dep.get("revision", "")},
                    {"name": "source_sha256", "value": dep.get("source_sha256", "")},
                    {"name": "relationship", "value": dep["relationship"]},
                ],
            }
        )
    for name, tool in manifest.get("tools", {}).items():
        components.append(
            {
                "type": "application",
                "name": name,
                "version": tool.get("version", ""),
                "licenses": [{"license": {"id": tool["license"]}}],
                "properties": [
                    {"name": "source", "value": tool["source"]},
                    {"name": "revision", "value": tool.get("revision", tool.get("upstream_commit", ""))},
                    {"name": "source_sha256", "value": tool.get("source_sha256", "")},
                    {"name": "relationship", "value": tool.get("relationship", "")},
                ],
            }
        )
    if msvc:
        components.append(
            {
                "type": "library",
                "name": "msvc-runtime",
                "version": msvc.get("toolset", ""),
                "licenses": [{"license": {"name": msvc.get("license", "Microsoft Visual C++ Redistributable")}}],
                "properties": [
                    {"name": "compiler_version", "value": msvc.get("compiler_version", "")},
                    {"name": "libraries", "value": ", ".join(msvc.get("libraries", []))},
                    {"name": "license_text", "value": msvc.get("license_text", "")},
                ],
            }
        )
    components.extend(id3_components)
    components.extend(rate_components)
    components.extend(lossprint_components)
    bom = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": {"type": "application", "name": "bbt-toolchain", "version": manifest["profile"]},
            "properties": [
                {"name": "platform", "value": args.platform},
                {"name": "manifest", "value": args.manifest},
            ],
        },
        "components": components,
    }
    (output / "sbom.cdx.json").write_text(json.dumps(bom, indent=2) + "\n")

    if args.bin_dir:
        bin_dir = Path(args.bin_dir)
        checksum_path = bin_dir / "checksums.sha256"
        checksum_lines = []
        for path in sorted(bin_dir.rglob("*")):
            if not path.is_file():
                continue
            if path == checksum_path or path.name == "checksums.sha256":
                continue
            relative = path.relative_to(bin_dir).as_posix()
            checksum_lines.append(f"{sha256(path)}  {relative}")
        (output / "checksums.sha256").write_text("\n".join(checksum_lines) + "\n")

    print(f"wrote compliance materials to {output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
