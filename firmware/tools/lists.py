#!/usr/bin/env python3
"""Hold every list of the flashable programs against the files (`just lists`, in CI).

The recipes `examples`, `bench` and `apps` print lists kept by hand, `s_apps` and `z_apps` say how each app
is built, Cargo.toml names what lies outside `examples/`, docs/firmware/sdk.md describes the examples and
the bench programs, and the documents around a release name the images it ships (tools/bundle.py).
All of them must name what is there, and nothing else. Python >= 3.11, standard library only.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

from bundle import EXAMPLES, IMAGES, ROOT

KINDS = ("examples", "bench", "apps")
# The documents that list the release's images, each of which a new image has to reach.
RELEASE_DOCS = (
    ".github/workflows/release.yml",
    "docs/getting-started.md",
    "docs/cli/cli.md",
)


def table(text: str, head: str) -> set[str]:
    """The names in the first column of the Markdown table whose first heading is `head`."""
    lines = text.splitlines()
    start = next((i for i, line in enumerate(lines) if line.startswith(f"| {head} |")), None)
    if start is None:
        return set()
    names = set()
    for line in lines[start + 2 :]:
        if not line.startswith("|"):
            break
        names.update(re.findall(r"`([a-z0-9_]+)`", line.split("|")[1]))
    return names


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--just", required=True)
    parser.add_argument("--s-apps", required=True)
    parser.add_argument("--z-apps", required=True)
    args = parser.parse_args(argv)

    drift = False

    def same(what: str, listed: set[str], there: set[str], where: str) -> None:
        nonlocal drift
        for names, problem in ((there - listed, f"{what} lacks"), (listed - there, f"{where} lacks, but {what} has")):
            if names:
                drift = True
                print(f"{problem}: {', '.join(sorted(names))}")

    files = {kind: {p.stem for p in Path(kind).glob("*.rs")} for kind in KINDS}
    for kind in KINDS:
        out = subprocess.run([args.just, kind], capture_output=True, text=True, check=True).stdout.split()
        same(f"`just {kind}`", set(out), files[kind], f"{kind}/")
        if out != sorted(out):
            drift = True
            print(f"`just {kind}` is not sorted")
    same("`s_apps` and `z_apps`", set(f"{args.s_apps} {args.z_apps}".split()), files["apps"], "apps/")

    manifest = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
    same("Cargo.toml [[bin]]", {t["name"] for t in manifest["bin"]}, files["apps"], "apps/")
    same("Cargo.toml [[example]]", {t["name"] for t in manifest["example"]}, files["bench"], "bench/")

    sdk = (ROOT / "docs/firmware/sdk.md").read_text(encoding="utf-8")
    same("docs/firmware/sdk.md (Example)", table(sdk, "Example"), files["examples"], "examples/")
    same("docs/firmware/sdk.md (Bench program)", table(sdk, "Bench program"), files["bench"], "bench/")

    shipped = set(IMAGES)
    same("tools/bundle.py", shipped, {n for n in IMAGES if n in files["examples" if n in EXAMPLES else "apps"]}, "the code")
    for doc in RELEASE_DOCS:
        # Only what is or was an app: a document may name other images (`firmware.bin`).
        named = set(re.findall(r"\b((?:radio|lcd|led)_[a-z0-9_]+|blinky)\.bin\b", (ROOT / doc).read_text(encoding="utf-8")))
        # Getting started leads to a working network, which needs no blinky.
        optional = EXAMPLES if doc.endswith("getting-started.md") else set()
        same(doc, named | optional, shipped, "tools/bundle.py")
    return 1 if drift else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
