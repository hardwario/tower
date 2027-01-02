#!/usr/bin/env python3
"""The product firmware set: what a release ships as `tower-firmware-<version>.zip`, built into a folder.

    just fw bundle <dir>                     the set, with its README.md, LICENSE and notices
    just fw bundle <dir> radio_button ...    only these images

IMAGES is the one list of the set. The release workflow packs this folder, and a development build of
TOWER Playground offers what `just gui firmware` builds with the same recipe. `just lists` holds the
documents that name the images against it (tools/lists.py).

Called by the justfile, which passes the apps built at opt-level "z" and exports the flags every image
is built with. The images are raw binaries, as `tower flash` takes them: `<name>.bin` for the Core Module
r2 (the gateway's for the Radio Dongle) and, of each node, `<name>-r1.bin` for the Core Module r1, whose
console is a USB port of its own. Python >= 3.11, standard library only.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parent.parent
ROOT = FIRMWARE.parent
TARGET = FIRMWARE / (os.environ.get("CARGO_TARGET_DIR") or "target")
TRIPLE = "thumbv6m-none-eabi"

# name: what it is, for the README.md of the archive. `blinky` is an example, the rest are apps.
IMAGES: dict[str, str] = {
    "radio_gateway": "the gateway (Radio Dongle)",
    "radio_button": "the push-button node (Core Module)",
    "radio_climate": "the climate node (Core Module; Climate Module, CO2 Module, VOC-LP Tag, LCD Module)",
    "radio_motion": "the motion node (Core Module, PIR Module)",
    "radio_sensor": "the node for what comes on a cable (Core Module, Sensor Module)",
    "radio_actuator": "the relay and LED strip node (Core Module; Power Module, Relay Module)",
    "radio_thermostat": "the thermostat node (Core Module; LCD Module)",
    "blinky": "the LED blink example",
}
EXAMPLES = {"blinky"}
# Without an image for the Core Module r1: the gateway runs on a Radio Dongle, and the actuator with its LED
# strip does not fit beside the r1's USB console (the r1's build is a stub that says so).
NOT_R1 = {"radio_gateway", "radio_actuator"}

README = """\
# TOWER firmware {version}

Raw images for `tower flash <image>.bin`, the `tower` binary of the same release:

{images}

Each `<name>-r1.bin` is the same program for the Core Module r1 (its USB connector is the chip's own, without
a USB-UART bridge); its thermostat has no screen, and its flash has no room for the actuator. An image for the
other board does not run.

In https://github.com/hardwario/tower, docs/getting-started.md leads from the boards to their
values, docs/firmware/taf.md describes the nodes and docs/firmware/gateway.md the gateway.

The images are MIT-licensed (`LICENSE`) and contain software by others, listed with its licenses in
`THIRD-PARTY-NOTICES.md`.
"""


def run(*command: str | Path) -> None:
    print("+", " ".join(map(str, command)), flush=True)
    code = subprocess.run([str(c) for c in command], cwd=FIRMWARE).returncode
    if code != 0:
        sys.exit(code)


def output(*command: str | Path) -> str:
    return subprocess.run(
        [str(c) for c in command], cwd=FIRMWARE, check=True, capture_output=True, text=True
    ).stdout.strip()


def objcopy() -> Path:
    """The toolchain's own (the `llvm-tools` component), so nothing else has to be installed."""
    tools = Path(output("rustc", "--print", "sysroot")) / "lib/rustlib" / output("rustc", "--print", "host-tuple")
    found = shutil.which("llvm-objcopy", path=str(tools / "bin"))
    if found is None:
        sys.exit(f"bundle: no llvm-objcopy in {tools / 'bin'} (rustup component add llvm-tools)")
    return Path(found)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="just fw bundle", description="Build the product firmware set.")
    parser.add_argument("--z-apps", default="", help="the apps built with the profile release-z")
    parser.add_argument("--from", dest="base", type=Path, default=Path.cwd(), help="what `dir` is relative to")
    parser.add_argument("dir", type=Path)
    parser.add_argument("names", nargs="*", metavar="name", help="only these images")
    args = parser.parse_args(argv)
    if unknown := sorted(set(args.names) - IMAGES.keys()):
        parser.error(f"not in the set: {', '.join(unknown)} (it has {', '.join(IMAGES)})")
    names = [n for n in IMAGES if not args.names or n in args.names]
    folder = args.base / args.dir

    folder.mkdir(parents=True, exist_ok=True)
    tool = objcopy()
    built = 0
    # The r1's in a target directory of their own, which `just fw check-r1` shares: an r1 image left where
    # the r2 one of the same name belongs would end up on the wrong board.
    for suffix, target, options in (
        ("", TARGET, []),
        ("-r1", TARGET / "core-module-r1", ["--features", "core-module-r1"]),
    ):
        images = [n for n in names if not (suffix and n in NOT_R1)]
        at_z = [n for n in images if n in args.z_apps.split()]
        at_s = [n for n in images if n not in at_z]
        # One cargo run a profile: cargo links the images in parallel.
        for profile, some in (("release", at_s), ("release-z", at_z)):
            if some:
                select = [w for n in some for w in ("--example" if n in EXAMPLES else "--bin", n)]
                run("cargo", "build", "--locked", "--profile", profile, "--target-dir", target, *options, *select)
        # The gate on exactly these images: enough stack, and no absolute source path left.
        apps = [f"{n}@release-z" if n in at_z else n for n in images if n not in EXAMPLES]
        if apps:
            run(sys.executable, "tools/check_ram_budget.py", "--target-dir", target, *apps)
        for name in images:
            elf = target / TRIPLE / ("release-z" if name in at_z else "release")
            elf = elf / "examples" / name if name in EXAMPLES else elf / name
            run(tool, "-O", "binary", elf, folder / f"{name}{suffix}.bin")
        built += len(images)
    if not args.names:
        version = output(sys.executable, ROOT / "tools/version.py")
        listed = "\n".join(
            f"- `{n}.bin`{'' if n in NOT_R1 else f', `{n}-r1.bin`'}: {what}" for n, what in IMAGES.items()
        )
        (folder / "README.md").write_text(README.format(version=version, images=listed), encoding="utf-8")
        shutil.copyfile(ROOT / "LICENSE", folder / "LICENSE")
        shutil.copyfile(FIRMWARE / "THIRD-PARTY-NOTICES.md", folder / "THIRD-PARTY-NOTICES.md")
    print(f"{built} images in {folder}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
