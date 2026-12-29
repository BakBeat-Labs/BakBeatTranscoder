#!/usr/bin/env python3
"""Generate review notices from a prepared, locked lossprint source tree offline."""

import argparse
import hashlib
import json
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    "macos-arm64": "aarch64-apple-darwin",
    "windows-x86_64": "x86_64-pc-windows-msvc",
    "linux-x86_64": "x86_64-unknown-linux-gnu",
}


def pinned_bytes(path, digest):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise SystemExit(f"checksum mismatch: {path}")
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=TARGETS, required=True)
    parser.add_argument("--source", type=Path, required=True, help="pinned upstream lossprint checkout")
    parser.add_argument("--notice-inputs", type=Path, required=True, help="pinned notice files named by SHA-256")
    parser.add_argument("--executable", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()

    pin = json.loads((ROOT / "toolchain/toolchain.lock.json").read_text())["audio_authenticity"]["lossprint"]
    if subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=args.source, text=True).strip() != pin["revision"]:
        raise SystemExit("wrong lossprint source revision")
    subprocess.run(["git", "diff", "--quiet", "HEAD", "--"], cwd=args.source, check=True)
    pinned_bytes(args.source / "Cargo.lock", pin["cargo_lock_sha256"])
    model = pinned_bytes(args.source / "model/model.onnx", pin["model"]["sha256"])
    executable = pinned_bytes(args.executable, pin["platforms"][args.platform]["executable_sha256"])
    if model not in executable:
        raise SystemExit("pinned ONNX model bytes absent from executable")

    target = TARGETS[args.platform]
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--features", "cli",
         "--format-version", "1"],
        cwd=args.source,
    ))
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "--offline", "--features", "cli", "--target", target,
         "--edges", "normal,build", "--prefix", "none", "--format", "{p}"],
        cwd=args.source, text=True,
    )
    packages = {f'{p["name"]} v{p["version"]}': p for p in metadata["packages"]}
    # Cargo tree appends (*) to repeated nodes and paths to workspace nodes.
    selected = sorted({line.split(" (", 1)[0] for line in tree.splitlines() if line})
    card_sha = pin["model"]["notice_sha256"]
    card = pinned_bytes(args.notice_inputs / card_sha, card_sha).decode()
    notices = [
        "lossprint distribution notices",
        f'Platform {target}. Source {pin["source"]} at {pin["revision"]}.',
        f'Model v{pin["model"]["version"]}: {pin["model"]["notice_source"]}',
        f'ONNX SHA-256: {pin["model"]["sha256"]}. The model card declares MIT.',
        "", "Pinned upstream model card", "", card.rstrip(), "",
        "Locked Cargo normal and build dependency closure (includes build-only tools)", "",
    ]
    dependencies = []
    license_texts = {}
    for identifier in selected:
        package = packages[identifier]
        name = f'{package["name"]}@{package["version"]}'
        root = Path(package["manifest_path"]).parent
        # Retain nested notices (for example, separately licensed vendored code).
        files = {
            path.relative_to(root).as_posix(): path.read_bytes()
            for path in root.rglob("*")
            if path.is_file() and path.name.lower().startswith(("license", "copying", "notice", "copyright"))
            and not {".git", "target"}.intersection(path.relative_to(root).parts)
        }
        for entry in pin["dependency_notice_overrides"].get(name, []):
            files[entry["source"]] = pinned_bytes(args.notice_inputs / entry["sha256"], entry["sha256"])
        if not files or not package["license"]:
            raise SystemExit(f"missing license data for {name}")
        notices.extend([name, f'SPDX: {package["license"]}', ""])
        refs = {}
        for filename, content in sorted(files.items()):
            text = content.decode("utf-8-sig").replace("\r\n", "\n").rstrip()
            notices.extend([filename, text, ""])
            digest = hashlib.sha256(text.encode()).hexdigest()
            refs[filename] = digest
            license_texts[digest] = text
        dependencies.append({"package": name, "license": package["license"], "notices": refs})

    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "LOSSPRINT-REVIEW-NOTICES.txt").write_text("\n".join(notices), encoding="utf-8")
    (args.output / "LOSSPRINT-DEPENDENCIES.json").write_text(
        json.dumps({"target": target, "packages": dependencies, "texts": license_texts}, indent=2) + "\n", encoding="utf-8",
    )


if __name__ == "__main__":
    main()
