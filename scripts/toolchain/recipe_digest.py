#!/usr/bin/env python3
"""Compute a platform-scoped recipe digest for a per-unit build script.

The per-unit build scripts under scripts/toolchain/ are shared across macOS,
Linux, and Windows, but each platform executes only a subset of the recipe.
Previously the whole script file was hashed into the unit cache key, so an edit
that only touched another platform's branch (for example a Windows-only change)
invalidated caches on every platform. This helper instead hashes only the
content that is effective for the requested platform, so:

- a change to a branch guarded for another platform does not change this
  platform's digest, and
- a change to the platform's own branch (or to shared code that executes on it)
  still changes the digest.

Two recipe shapes are recognized:

- case-based shells (build_bbt.sh, build_ffmpeg.sh): a ``case "$target"`` with
  one branch per build target, optionally followed by ``if [[ "$target" ==
  ... ]]`` tail blocks. The effective recipe is the preamble plus the selected
  branch (and matching tail blocks).
- platform-guarded scripts (build_atracdenc.sh with ``is_mac``/``is_win``/
  ``is_linux`` flags, build_aal.py with ``os.name == "nt"``): the effective
  recipe removes the guarded true-branch of *other* platforms while keeping
  the ``else``/shared code that actually executes.

Full-line comments and blank lines are excluded from the digest (they are not
effective build inputs), so documentation-only edits do not invalidate caches.

Usage:
  python3 scripts/toolchain/recipe_digest.py <unit> <platform> <script-path>

unit is one of ffmpeg|atracdenc|aal|bbt|netmd. platform is the build.sh
platform key (macos-arm64, linux-x86_64, windows-x86_64). Prints the sha256
hex digest of the effective recipe.
"""

from __future__ import annotations

import hashlib
import re
import sys

# ── platform key -> (shell case-label, os flag name) ─────────────────────────
# The case-label is the branch keyword inside `case "$target"`; the os flag is
# the variable name the script uses for platform guards.
CASE_LABELS = {
    # ffmpeg targets differ by platform key (linux64 vs linux-x86_64).
    "ffmpeg": {"linux-x86_64": "linux64", "windows-x86_64": "win64", "macos-arm64": "macos-arm64"},
    "bbt": {"linux-x86_64": "linux-x86_64", "windows-x86_64": "windows-x86_64", "macos-arm64": "macos-arm64"},
    "netmd": {"windows-x86_64": "windows-x86_64"},
}

OS_FLAG = {
    "macos-arm64": "mac",
    "linux-x86_64": "linux",
    "windows-x86_64": "win",
}

GUARD = re.compile(r'^if\s+\[\s*"\$\{is_([a-z]+):-}"')


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def clean(lines: list[str]) -> list[str]:
    """Drop full-line comments and blank lines (not effective build inputs)."""
    out = []
    for line in lines:
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        out.append(line)
    return out


def mask_heredocs(lines: list[str]) -> list[str]:
    """Replace heredoc bodies with a NONEMPTY marker line so embedded text
    cannot be mistaken for shell structure (build_ffmpeg.sh writes an install
    wrapper whose body contains a nested `case ... ;;`)."""
    out = []
    pending = None  # delimiter token
    for line in lines:
        if pending is not None:
            if line.strip() == pending:
                pending = None
            else:
                out.append("__HEREDOC_BODY__")
            continue
        m = re.search(r"<<[-]?['\"]?([A-Za-z_][A-Za-z0-9_]*?)['\"]?$", line.strip())
        if m:
            pending = m.group(1)
            out.append(line)
        else:
            out.append(line)
    return out


def _branch_range(lines: list[str], label: str) -> tuple[int, int] | None:
    """Return [start, end) of the `case` branch for label. Labels appear as
    lines like `  macos-arm64)` at the start of a case branch. Heredocs are
    masked so their text cannot fake a `;;` inside the branch."""
    masked = mask_heredocs(lines)
    start = None
    for idx, line in enumerate(masked):
        stripped = line.strip()
        if start is None and re.match(rf"^{re.escape(label)}\)", stripped):
            start = idx
        elif start is not None:
            if stripped == ";;":
                return start, idx + 1
            if stripped == "esac":
                return start, idx
    return None


def _tail_ranges(lines: list[str], label: str) -> list[tuple[int, int]]:
    """Post-case `if [[ "$target" == <label> ]]` blocks (e.g. the Linux-only
    FFmpeg-Builds stage) that execute for this platform."""
    out = []
    for idx, line in enumerate(lines):
        if re.match(rf"^if\s+\[\[\s*\"\$target\"\s*==\s*\"{re.escape(label)}\"\s*\]\]", line.strip()):
            indent = len(line) - len(line.lstrip())
            depth = 0
            end = None
            for j in range(idx, len(lines)):
                s = lines[j].strip()
                if j > idx and s.startswith("fi") and depth == 0:
                    end = j + 1
                    break
                if (s.startswith("if ") or s.startswith("if[")) and j > idx:
                    depth += 1
                elif s.startswith("fi") and j > idx:
                    depth -= 1
            if end is None:
                end = len(lines)
            out.append((idx, end))
    return out


def case_recipe(path: str, unit: str, platform: str) -> str:
    with open(path, encoding="utf-8") as handle:
        lines = handle.read().splitlines()
    label = CASE_LABELS[unit][platform]
    case_idx = None
    for idx, line in enumerate(lines):
        if re.match(r'^case\s+"\$target"\s+in', line.strip()):
            case_idx = idx
            break
    if case_idx is None:
        selected = list(lines)  # no case structure; hash everything
    else:
        selected = list(lines[:case_idx])  # preamble (setup, helper functions)
        branch = _branch_range(lines, label)
        if branch:
            selected += lines[branch[0]:branch[1]]
        for start, end in _tail_ranges(lines, label):
            selected += lines[start:end]
    return "\n".join(clean(selected)) + "\n"


def atracdenc_recipe(path: str, platform: str) -> str:
    """Remove true-branches guarded for platforms that are not running; keep
    their ``else`` branches and shared code (including both branches of a
    guard for the current platform, whose condition is not statically known)."""
    with open(path, encoding="utf-8") as handle:
        lines = handle.read().splitlines()
    own = OS_FLAG[platform]
    drop = {f for f in ("mac", "win", "linux") if f != own}
    levels: list[bool] = []  # per open block: True => drop this block's lines
    kept: list[str] = []
    for line in lines:
        s = line.strip()
        guard = GUARD.match(s)
        if guard:
            # A guard evaluates on every platform; but a guard for another
            # platform is false here, so only its else branch can execute.
            lev_drop = guard.group(1) in drop
            if lev_drop and levels and any(levels):
                lev_drop = True  # nested under a dropped block stays dropped
            levels.append(lev_drop)
            if not lev_drop:
                kept.append(line)
            continue
        if s.startswith("elif"):
            # elif = else + a new condition for the same block. Keep the line
            # unless the enclosing block is dropped (where no condition runs).
            if levels:
                levels[-1] = False  # elif can execute when the guard was false
            kept.append(line)
            continue
        if s == "else":
            # The else branch of a dropped guard executes on this platform;
            # the else of a kept guard may also execute (compound conditions).
            if levels:
                levels[-1] = False
            continue
        if s in ("fi", "done", "esac"):
            if levels:
                levels.pop()
            continue
        if re.match(r"^(if|while|for|case)\b", s):
            # Nested construct: dropped if any enclosing block is dropped.
            if any(levels):
                levels.append(True)
                continue
            kept.append(line)
            continue
        if not any(levels):
            kept.append(line)
    return "\n".join(clean(kept)) + "\n"


def aal_recipe(path: str, platform: str) -> str:
    with open(path, encoding="utf-8") as handle:
        lines = handle.read().splitlines()
    if platform == "windows-x86_64":
        return "\n".join(clean(lines)) + "\n"
    # non-Windows: drop the `if os.name == "nt":` block (indented body until a
    # line that returns to the outer indent)
    out = []
    skip_depth = None
    for idx, line in enumerate(lines):
        stripped = line.strip()
        if skip_depth is None and re.match(r'^if\s+os\.name\s*==\s*["\']nt["\']:', stripped):
            skip_depth = len(line) - len(line.lstrip())
            continue
        if skip_depth is not None:
            indent = len(line) - len(line.lstrip())
            if line.strip() == "" or indent > skip_depth:
                continue
            skip_depth = None
        out.append(line)
    return "\n".join(clean(out)) + "\n"


def main() -> int:
    if len(sys.argv) != 4:
        sys.stderr.write("usage: recipe_digest.py <unit> <platform> <script-path>\n")
        return 2
    unit, platform, path = sys.argv[1], sys.argv[2], sys.argv[3]
    if unit == "bbt" or unit == "ffmpeg":
        text = case_recipe(path, unit, platform)
    elif unit == "atracdenc":
        text = atracdenc_recipe(path, platform)
    elif unit == "aal":
        text = aal_recipe(path, platform)
    elif unit == "netmd":
        with open(path, encoding="utf-8") as handle:
            text = "\n".join(clean(handle.read().splitlines())) + "\n"
    else:
        sys.stderr.write(f"unknown unit: {unit}\n")
        return 2
    print(sha256(text))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())