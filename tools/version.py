#!/usr/bin/env python3
"""The version of the release line (docs/decisions.md, D23): one number for everything built here.

    python3 tools/version.py             the version that names a build's files
    python3 tools/version.py --check     fail if a manifest or the tag says another one

`[workspace.package] version` in the root Cargo.toml is the number; `tower-cli` and `tower-gui`
inherit it, and three files have to repeat it, as no tool takes it from there: firmware/Cargo.toml (the
firmware is a Cargo workspace of its own; a device says it in its boot `Hello`), gui/package.json and
gui/package-lock.json. `--check` holds them equal (`just check`; release.yml with the tag).

A release names its files by its tag (`v1.3.0`), any other build by the version and the commit
(`1.3.0-c4eb3a7`): what `tower-cli-...`, `tower-gui-...` and `tower-firmware-...` carry. The workflows
pass the tag (GITHUB_REF_TYPE, GITHUB_REF_NAME) and the commit (COMMIT, else GITHUB_SHA: a pull request
is built from its merge with main, and its author knows the head). Python >= 3.11, standard library only.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def workspace_version() -> str:
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    return str(manifest["workspace"]["package"]["version"])


def tag() -> str | None:
    """The tag a workflow runs on, `v1.3.0`."""
    return os.environ.get("GITHUB_REF_NAME") if os.environ.get("GITHUB_REF_TYPE") == "tag" else None


def file_version() -> str:
    if name := tag():
        return name
    commit = os.environ.get("COMMIT") or os.environ.get("GITHUB_SHA")
    if not commit:
        git = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True)
        commit = git.stdout.strip()
    return f"{workspace_version()}-{commit[:7]}" if commit else workspace_version()


def check() -> int:
    lock = json.loads((ROOT / "gui/package-lock.json").read_text(encoding="utf-8"))
    firmware = tomllib.loads((ROOT / "firmware/Cargo.toml").read_text(encoding="utf-8"))
    said = {
        "firmware/Cargo.toml": firmware["package"]["version"],
        "gui/package.json": json.loads((ROOT / "gui/package.json").read_text(encoding="utf-8"))["version"],
        "gui/package-lock.json": lock["version"],
        "gui/package-lock.json (packages)": lock["packages"][""]["version"],
    }
    if name := tag():
        said["the tag"] = name.removeprefix("v")
    version = workspace_version()
    wrong = {where: v for where, v in said.items() if v != version}
    for where, v in wrong.items():
        print(f"version: {where} says {v}, the workspace (Cargo.toml) {version}", file=sys.stderr)
    if not wrong:
        print(f"version {version}: one everywhere")
    return 1 if wrong else 0


def main(argv: list[str]) -> int:
    if argv == ["--check"]:
        return check()
    if argv:
        print("usage: version.py [--check]", file=sys.stderr)
        return 2
    print(file_version())
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
