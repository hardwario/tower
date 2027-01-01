#!/usr/bin/env python3
"""The writing rule a machine can hold (AGENTS.md, "Writing style"): no em or en dashes, in no file.

    python3 tools/style.py        list each one with its file and line, exit 1 if there is any

Every text file git knows or would add is read; the two THIRD-PARTY-NOTICES.md are exempt, as they hold
other people's licence texts word for word. A file that needs the character itself (a test of this
rule, say) writes it as an escape. Python >= 3.11, standard library only.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXEMPT = {"THIRD-PARTY-NOTICES.md", "firmware/THIRD-PARTY-NOTICES.md"}
# The figure dash, the en dash, the em dash, the horizontal bar, and the two as HTML writes them.
DASHES = ("\u2012", "\u2013", "\u2014", "\u2015", "&" + "ndash;", "&" + "mdash;")


def files() -> list[str]:
    """Tracked files, and new ones not yet added (so a commit's new file fails before it, not after)."""
    command = ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    listed = subprocess.run(command, cwd=ROOT, check=True, capture_output=True).stdout
    return sorted({name.decode() for name in listed.split(b"\0") if name})


def main() -> int:
    found = 0
    for name in files():
        path = ROOT / name
        if name in EXEMPT or path.is_symlink() or not path.is_file():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue  # an image, a font, a fuzzing seed
        for number, line in enumerate(text.splitlines(), 1):
            if any(dash in line for dash in DASHES):
                found += 1
                print(f"{name}:{number}: {line.strip()[:100]}")
    if found:
        print(f"{found} lines with an em or en dash: use a comma, a colon, parentheses or two sentences")
        return 1
    print("no em or en dashes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
