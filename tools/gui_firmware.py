#!/usr/bin/env python3
"""Build the matched firmware set of a development build of TOWER Playground.

A release bundles the images the release workflow builds from its commit (`tower-firmware-v*`);
a development build (`just gui dev`) has no release to take them from, so this builds the same set
from the checkout, one image at a time with `just fw build`, into gui/src-tauri/firmware/ (not
committed), which a debug build of the app reads. The images then always match the app's schema.

    just gui firmware              every image of the set
    just gui firmware radio_button only these

Keep IMAGES in step with the release workflow's `apps`, `z_apps` and `examples` lists. Python >=
3.10; no packages beyond the standard library.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "gui" / "src-tauri" / "firmware"
BUILT = ROOT / "firmware" / "target" / "firmware.bin"

# (kind, name): what `just fw build <kind> <name>` takes; the release ships the same set.
IMAGES: list[tuple[str, str]] = [
    ("app", "radio_button"),
    ("app", "radio_climate"),
    ("app", "radio_control"),
    ("app", "radio_gateway"),
    ("app", "radio_motion"),
    ("app", "radio_thermostat"),
    ("example", "blinky"),
]


def main(argv: list[str]) -> int:
    just = shutil.which("just")
    if just is None:
        print("gui_firmware: `just` is not on PATH", file=sys.stderr)
        return 1
    wanted = set(argv)
    unknown = wanted - {name for _, name in IMAGES}
    if unknown:
        print(f"gui_firmware: not in the set: {', '.join(sorted(unknown))}", file=sys.stderr)
        return 2
    OUT.mkdir(parents=True, exist_ok=True)
    for kind, name in IMAGES:
        if wanted and name not in wanted:
            continue
        print(f"== {name}", flush=True)
        built = subprocess.run([just, "fw", "build", kind, name], cwd=ROOT)
        if built.returncode != 0:
            return built.returncode
        shutil.copyfile(BUILT, OUT / f"{name}.bin")
    print(f"images in {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
