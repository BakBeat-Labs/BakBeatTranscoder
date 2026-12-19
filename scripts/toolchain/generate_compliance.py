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
import shutil
from pathlib import Path


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", default="toolchain/toolchain.lock.json")
    parser.add_argument("--platform", required=True)
    parser.add_argument("--output", default="dist/compliance")
    parser.add_argument("--bin-dir")
    parser.add_argument("--license-dir")
    args = parser.parse_args()

    manifest = json.loads(Path(args.manifest).read_text())
    platform = manifest["platforms"][args.platform]
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=True)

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

    ffmpeg = manifest["ffmpeg"]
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
        f"Revision: {ffmpeg.get('revision', 'archive')}",
        f"Source SHA-256: {ffmpeg.get('source_sha256', 'not applicable')}",
        "Configuration:",
        "  " + " ".join(ffmpeg["configure"]),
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
        "",
        "FFmpeg build dependencies statically linked into FFmpeg:",
    ]
    for dep in manifest["ffmpeg_dependencies"]:
        lines.extend(
            [
                "",
                f"  {dep['name']}",
                f"    License: {dep['license']}",
                f"    Source: {dep['source']}",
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
                f"License: {tool['license']}",
                f"Source: {tool['source']}",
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

    lines.extend(
        [
            "",
            "PART 2 - RUST DEPENDENCIES",
            "--------------------------",
            "bbt is licensed MPL-2.0. The Rust dependency inventory is generated",
            "from Cargo.lock and cargo metadata by the toolchain validation job.",
            "The repository carries MPL-2.0.txt and the crate notices in this file.",
            "",
            "PART 3 - SOURCE AND RELINKING MATERIALS",
            "---------------------------------------",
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
        "",
        "No statement in this file is a legal opinion. Distribution-specific",
        "approval remains an owner decision where the terms are not settled.",
        "",
    ]
    (output / "SOURCE-OFFER.md").write_text("\n".join(source_offer))

    components = []
    components.append(
        {
            "type": "application",
            "name": "ffmpeg",
            "version": ffmpeg["version"],
            "licenses": [{"license": {"id": ffmpeg["license"]}}],
            "properties": [
                {"name": "source", "value": ffmpeg["source"]},
                {"name": "source_sha256", "value": ffmpeg.get("source_sha256", "")},
                {"name": "revision", "value": ffmpeg.get("revision", "")},
                {"name": "configure", "value": " ".join(ffmpeg["configure"])},
            ],
        }
    )
    for dep in manifest["ffmpeg_dependencies"]:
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
        checksum_lines = []
        for path in sorted(bin_dir.iterdir()):
            if path.is_file():
                checksum_lines.append(f"{sha256(path)}  {path.name}")
        (output / "checksums.sha256").write_text("\n".join(checksum_lines) + "\n")

    print(f"wrote compliance materials to {output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
