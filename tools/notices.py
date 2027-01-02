#!/usr/bin/env python3
"""Write the two lists of what the release ships by others, each component with its license text.

- THIRD-PARTY-NOTICES.md, the programs for the computer: the Rust crates built into TOWER
  Playground (tower-gui) or the `tower` CLI (tower-cli) for the release targets, the npm packages
  in the app's front-end bundle, and the other components (its fonts and icons, the AppImage's
  system libraries). The app shows it in its settings and the CLI archives carry it. Node-RED and its Node.js have a list
  of their own, written with them (gui/scripts/flows.ts).
- firmware/THIRD-PARTY-NOTICES.md, the firmware images: the crates of the firmware workspace, and
  Rust's core library, which is linked into every image. The firmware archive carries it.

Both also list what the repository's own crates took from others: every `LICENSE-*` file beside a
crate that is built in (see BUNDLED).

    just notices              regenerate after a dependency change
    just notices --check      fail when a file is out of date (`just check`, CI)

Where a component offers a choice of licenses, the notices name the one used (MIT first, see
PREFERENCE). License texts are copied verbatim from the packages, so the files are exempt
from the repository's dash rule.

The npm half needs the front end's packages (`just gui install`): it builds the bundle with
source maps into a temporary folder and reads which packages the bundled code came from.

Ported from tower-bridge's scripts/notices.mjs, whose output it reproduces. Python >= 3.11 (the
release's Linux runner); no packages beyond the standard library.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Union

REPO = Path(__file__).resolve().parent.parent
GUI = REPO / "gui"


@dataclass(frozen=True)
class Build:
    """What is built: a Cargo workspace, its shipped packages and the targets they are built for."""

    workspace: Path
    programs: tuple[str, ...]
    platforms: tuple[str, ...]


#: The app and the CLI, for every target the release builds: the CLI's six (the app ships on
#: three of them).
HOST = Build(
    workspace=REPO,
    programs=("tower-gui", "tower-cli"),
    platforms=(
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "armv7-unknown-linux-gnueabihf",
        "x86_64-apple-darwin",
        "aarch64-apple-darwin",
        "x86_64-pc-windows-msvc",
    ),
)

#: The firmware, as the release builds it: the default features, so the Core Module r2 and the
#: Radio Dongle. All the apps are programs of the one package.
FIRMWARE = Build(
    workspace=REPO / "firmware",
    programs=("tower-sdk",),
    platforms=("thumbv6m-none-eabi",),
)

#: Build dependencies whose output is linked into the programs: openssl-sys builds the vendored
#: OpenSSL of the Linux CLI with it.
LINKED = ["openssl-src"]

#: The license used when a package offers several, best first.
PREFERENCE = [
    "MIT",
    "ISC",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "Zlib",
    "Apache-2.0",
    "Unicode-3.0",
    "BSL-1.0",
    "MPL-2.0",
    "0BSD",
    "MIT-0",
    "Unlicense",
    "CC0-1.0",
]


@dataclass(frozen=True)
class Extra:
    """What a crate carries beyond its own license files."""

    note: str
    files: tuple[str, ...] = ()


EXTRA: dict[str, Extra] = {
    "openssl-src": Extra(
        files=("openssl/LICENSE.txt",),
        note="Contains OpenSSL, built into the Linux CLI (its MQTT links' TLS), used under the Apache License 2.0.",
    ),
}

#: The holders of crates published without a license file and without authors, by repository: as
#: the MIT license file there names them.
HOLDERS: dict[str, str] = {
    "https://github.com/embassy-rs/embassy": "Embassy project contributors",
    "https://github.com/embassy-rs/stm32-data": "Embassy project contributors",
    "https://github.com/rust-embedded/cortex-m": (
        "2016 Jorge Aparicio\nCopyright (c) 2016-2026 The Embedded Devices Working Group Developers"
    ),
}

MIT_TEXT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""

# ---------------------------------------------------------------------------------------------
# Text helpers. JavaScript's whitespace, not Python's: the notices must not depend on the
# language that wrote them (Python's `\s` also matches U+001C to U+001F and U+0085, and misses
# U+FEFF, which JavaScript's `trim()` removes from the start of a file).

WS = "[\\t\\n\\v\\f\\r \\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000\\ufeff]"


def rx(pattern: str, flags: int = 0) -> re.Pattern[str]:
    """A pattern written with `\\s`, compiled with JavaScript's whitespace class."""
    return re.compile(pattern.replace("\\s", WS), flags)


TRIM = rx(r"^\s+|\s+$")
RUNS = rx(r"\s+")


def trim(text: str) -> str:
    return TRIM.sub("", text)


def read(path: Path) -> str:
    """A text file as UTF-8 (invalid bytes become U+FFFD) with LF line ends, trimmed."""
    return trim(path.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n"))


# ---------------------------------------------------------------------------------------------
# License expressions


@dataclass(frozen=True)
class Leaf:
    id: str


@dataclass(frozen=True)
class AllOf:
    parts: list[Expr]


@dataclass(frozen=True)
class OneOf:
    options: list[Expr]


Expr = Union[Leaf, AllOf, OneOf]


def parse(expression: str) -> Expr:
    """Parses an SPDX expression (also the old `MIT/Apache-2.0` form) into a tree."""
    spaced = re.sub(r"([()])", r" \1 ", rx(r"\s*/\s*").sub(" OR ", expression))
    tokens = [t for t in RUNS.split(spaced) if t]
    i = 0

    def factor() -> Expr:
        nonlocal i
        if tokens[i] == "(":
            i += 1
            node = alternatives()
            i += 1  # ")"
            return node
        ident = tokens[i]
        i += 1
        if i < len(tokens) and tokens[i] == "WITH":
            ident += f" WITH {tokens[i + 1]}"
            i += 2
        return Leaf(ident)

    def conjunction() -> Expr:
        nonlocal i
        parts = [factor()]
        while i < len(tokens) and tokens[i] == "AND":
            i += 1
            parts.append(factor())
        return parts[0] if len(parts) == 1 else AllOf(parts)

    def alternatives() -> Expr:
        nonlocal i
        options = [conjunction()]
        while i < len(tokens) and tokens[i] == "OR":
            i += 1
            options.append(conjunction())
        return options[0] if len(options) == 1 else OneOf(options)

    return alternatives()


def rank(ident: str) -> int:
    return PREFERENCE.index(ident) if ident in PREFERENCE else len(PREFERENCE)


def choose(node: Expr) -> list[str]:
    """The licenses to comply with: every part of an AND, the best choice of an OR."""
    if isinstance(node, Leaf):
        return [node.id]
    if isinstance(node, AllOf):
        return list(dict.fromkeys(i for part in node.parts for i in choose(part)))
    options = [choose(o) for o in node.options]

    def cost(ids: list[str]) -> int:
        return sum(rank(i) + 1 for i in ids)

    best = options[0]
    for option in options[1:]:
        if cost(option) < cost(best):
            best = option
    return best


def phrase(text: str) -> re.Pattern[str]:
    """A pattern for a phrase, whatever the line breaks in the text."""
    escaped = re.sub(r"[.*+?^${}()|\[\]\\/]", lambda m: "\\" + m.group(0), text)
    return rx(escaped.replace(" ", "\\s+"), re.IGNORECASE)


WORDING: list[tuple[str, list[re.Pattern[str]]]] = [
    ("Apache-2.0", [phrase("Apache License"), re.compile("TERMS AND CONDITIONS")]),
    ("MIT", [phrase("Permission is hereby granted, free of charge")]),
    (
        "ISC",
        [
            rx(
                r"Permission\s+to\s+use,\s+copy,\s+modify,\s+and(\/or)?\s+distribute\s+this\s+software\s+for\s+any",
                re.IGNORECASE,
            )
        ],
    ),
    (
        "BSD-3-Clause",
        [
            phrase("Redistribution and use in source and binary forms"),
            rx(
                r"Neither\s+the\s+name|names\s+of\s+(its|the)\s+contributors|name\s+of\s+the\s+copyright\s+holder",
                re.IGNORECASE,
            ),
        ],
    ),
    ("Zlib", [rx(r"provided\s+['‘]as-is['’],\s+without\s+any\s+express\s+or\s+implied", re.IGNORECASE)]),
    ("MPL-2.0", [phrase("Mozilla Public License Version 2.0")]),
    ("BSL-1.0", [phrase("Boost Software License")]),
    ("Unlicense", [phrase("free and unencumbered software released into the public domain")]),
]

UNICODE = re.compile(r"UNICODE LICENSE V3|UNICODE, INC\. LICENSE AGREEMENT", re.IGNORECASE)
REDISTRIBUTION = phrase("Redistribution and use in source and binary forms")


def kinds_of(text: str) -> list[str]:
    """The licenses a text contains, from its wording (a file may combine several)."""
    # The Unicode license repeats the MIT wording; it is one license, not two.
    if UNICODE.search(text):
        return ["Unicode-3.0"]
    # The Boost license opens with the MIT one's first words ("Permission is hereby granted, free
    # of charge"); it too is one license.
    if phrase("Boost Software License").search(text) and not phrase("Apache License").search(text):
        return ["BSL-1.0"]
    kinds = [ident for ident, tests in WORDING if all(t.search(text) for t in tests)]
    if "BSD-3-Clause" in kinds:
        return kinds
    if REDISTRIBUTION.search(text):
        kinds.append("BSD-2-Clause")
    return kinds


LICENSE_FILE = re.compile(r"^((un)?licen[cs]e|copying|copyright|notice)", re.IGNORECASE)
NOTICE_FILE = re.compile(r"^notice", re.IGNORECASE)


@dataclass(frozen=True, eq=False)
class LicenseFile:
    name: str
    text: str


def license_files(folder: Path) -> list[LicenseFile]:
    names = sorted(n for n in os.listdir(folder) if LICENSE_FILE.match(n) and (folder / n).is_file())
    return [LicenseFile(n, read(folder / n)) for n in names]


@dataclass(frozen=True)
class Standard:
    """A license without a file in its package: filled in by `standard()`."""

    license: str
    holder: str


Text = Union[str, Standard]


def texts(name: str, folder: Path, licenses: list[str], authors: str, extra: Extra | None) -> list[Text]:
    """The texts that go into the notices for a package: for each license used, its file in the
    package (named after it if there are several); NOTICE files always. A license without a file
    gets the standard MIT text with the authors, or a pointer to the standard text below."""
    files = license_files(folder)
    picked: list[LicenseFile] = []

    def pick(f: LicenseFile) -> None:
        if not any(p is f for p in picked):
            picked.append(f)

    missing: list[str] = []
    for ident in licenses:
        # A file of this license alone first, then one named after it, then a combined one.
        matching = sorted((f for f in files if ident in kinds_of(f.text)), key=lambda f: len(kinds_of(f.text)))
        prefix = ident.split("-")[0].upper()
        named = [f for f in matching if prefix in f.name.upper()]
        alone = next((f for f in matching if len(kinds_of(f.text)) == 1 and any(n is f for n in named)), None)
        chosen = alone or (matching[0] if matching else None)
        if chosen:
            pick(chosen)
        else:
            missing.append(ident)
    # A combined file the wording test cannot place (several licenses in one).
    if missing:
        for f in files:
            if not kinds_of(f.text) and not NOTICE_FILE.match(f.name):
                pick(f)
    for f in files:
        if NOTICE_FILE.match(f.name):
            pick(f)
    out: list[Text] = [f.text for f in picked]
    for rel in extra.files if extra else ():
        out.append(read(folder / rel))
    if missing and not out:
        out.extend(Standard(i, authors or f"the {name} authors") for i in missing)
    return out


#: Licenses whose text names the copyright holder.
HOLDER = ["MIT", "ISC", "BSD-2-Clause", "BSD-3-Clause", "Zlib"]

COPYRIGHT_LINES = rx(r"^(\s*(copyright|\(c\)|all rights reserved)[^\n]*\n)+\s*", re.IGNORECASE)


def body(text: str) -> str:
    """A license text without the copyright lines at its top."""
    return COPYRIGHT_LINES.sub("", text, count=1)


@dataclass
class Package:
    name: str
    version: str
    url: str
    expression: str
    licenses: list[str]
    texts: list[Text]
    note: str | None = None


def standard(packages: list[Package]) -> dict[str, str]:
    """A package without a license file gets the standard text: with its authors as the holder
    where the license names one (taken from another package's file of that license), otherwise a
    pointer to "Standard license texts". Returns the licenses that need the pointer."""
    alone: dict[str, str] = {}
    for p in packages:
        for t in p.texts:
            if isinstance(t, str):
                kinds = kinds_of(t)
                if len(kinds) == 1 and kinds[0] not in alone:
                    alone[kinds[0]] = t
    referenced: dict[str, str] = {}

    def fill(p: Package, t: Text) -> str:
        if isinstance(t, str):
            return t
        if t.license == "MIT":
            return f"Copyright (c) {t.holder}\n\n{MIT_TEXT}"
        if t.license in HOLDER and t.license in alone:
            return f"Copyright (c) {t.holder}\n\n{body(alone[t.license])}"
        if t.license not in alone:
            raise SystemExit(f"{p.name}: no {t.license} text to refer to")
        referenced[t.license] = alone[t.license]
        return (
            f"The package carries no license file; the standard {t.license} text applies "
            '(see "Standard license texts").'
        )

    for p in packages:
        p.texts = [fill(p, t) for t in p.texts]
    return referenced


# ---------------------------------------------------------------------------------------------
# Rust crates


def crates(build: Build) -> tuple[list[Package], list[Path]]:
    """The crates by others that are built in, and the folders of our own that are."""
    args = ["cargo", "metadata", "--format-version", "1", "--locked"]
    for platform in build.platforms:
        args += ["--filter-platform", platform]
    run = subprocess.run(args, cwd=build.workspace, check=True, stdout=subprocess.PIPE, text=True)
    meta = json.loads(run.stdout)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    # The programs, not the whole workspace (which would list the HIL harness's dependencies).
    roots = [p for p in meta["packages"] if p["name"] in build.programs and p["source"] is None]
    if len(roots) != len(build.programs):
        raise SystemExit(f"not every one of {build.programs} is in the workspace")
    # Normal dependencies only: build and dev dependencies do not end up in the programs, except
    # the build dependencies in LINKED, which compile C code that is linked into them.
    seen: dict[str, None] = {}
    stack = [r["id"] for r in roots]
    while stack:
        ident = stack.pop()
        if ident in seen:
            continue
        seen[ident] = None
        # A LINKED package's own dependencies (cc and the like) only build it.
        if packages[ident]["name"] in LINKED:
            continue
        for dep in nodes[ident]["deps"]:
            linked = packages[dep["pkg"]]["name"] in LINKED
            if any(k["kind"] is None or (linked and k["kind"] == "build") for k in dep["dep_kinds"]):
                stack.append(dep["pkg"])
    out: list[Package] = []
    own_folders: list[Path] = []
    for ident in seen:
        p = packages[ident]
        folder = Path(p["manifest_path"]).parent
        if p["source"] is None:
            own_folders.append(folder)
            continue
        license = p.get("license")
        licenses = choose(parse(license)) if license else []
        extra = EXTRA.get(p["name"])
        own: list[Text] = []
        if p.get("license_file"):
            own.append(trim((folder / p["license_file"]).read_text(encoding="utf-8", errors="replace")))
        url = next(
            (u for u in (p.get("repository"), p.get("homepage")) if u is not None),
            f"https://crates.io/crates/{p['name']}",
        )
        authors = ", ".join(p["authors"]) or HOLDERS.get(url, "")
        out.append(
            Package(
                name=p["name"],
                version=p["version"],
                url=url,
                expression=license if license is not None else "see the license text",
                licenses=licenses,
                note=extra.note if extra else None,
                texts=own + texts(p["name"], folder, licenses, authors, extra),
            )
        )
    return out, own_folders


# ---------------------------------------------------------------------------------------------
# npm packages

PACKAGE_IN_PATH = re.compile(r"/node_modules/((?:@[^/]+/)?[^/]+)/")


def bundled_names() -> list[str]:
    """The npm packages whose code is in the front end's bundle: a production build with source
    maps, into a temporary folder, and the packages its sources come from."""
    vite = GUI / "node_modules" / "vite" / "bin" / "vite.js"
    node = shutil.which("node")
    if not vite.is_file() or not node:
        raise SystemExit("the front end's packages are missing: run `just gui install` (needs Node)")
    names: dict[str, None] = {}
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(
            [node, str(vite), "build", "--sourcemap", "--outDir", tmp, "--emptyOutDir", "--logLevel", "silent"],
            cwd=GUI,
            check=True,
        )
        for root, _, files in sorted(os.walk(tmp)):
            for f in sorted(files):
                if f.endswith(".js.map"):
                    sources = json.loads((Path(root) / f).read_text(encoding="utf-8"))["sources"]
                    for source in sources:
                        m = PACKAGE_IN_PATH.search("/" + source.replace("\\", "/"))
                        if m:
                            names[m.group(1)] = None
    # Vite injects its module-preload polyfill into every bundle, a virtual module that has no
    # source in the maps.
    names["vite"] = None
    return list(names)


def npm() -> list[Package]:
    out: list[Package] = []
    for name in bundled_names():
        folder = GUI / "node_modules" / name
        pkg = json.loads((folder / "package.json").read_text(encoding="utf-8"))
        license = pkg.get("license")
        licenses = choose(parse(license)) if license else []
        repository = pkg.get("repository")
        repo = repository if isinstance(repository, str) else (repository or {}).get("url")
        author = pkg.get("author")
        author_name = author if isinstance(author, str) else ((author or {}).get("name") or "")
        url = repo if repo is not None else f"https://www.npmjs.com/package/{name}"
        out.append(
            Package(
                name=name,
                version=pkg["version"],
                url=re.sub(r"\.git$", "", re.sub(r"^git\+", "", url)),
                expression=license if license is not None else "see the license text",
                licenses=licenses,
                texts=texts(name, folder, licenses, author_name, None),
            )
        )
    return out


# ---------------------------------------------------------------------------------------------
# Other components: what our own crates took from others, the AppImage's libraries, Rust's core


@dataclass(frozen=True)
class Asset:
    name: str
    what: str
    url: str
    expression: str
    texts: list[str] = field(default_factory=list)


#: The work of others in the repository's own crates, by the license file beside the crate.
BUNDLED: dict[str, Asset] = {
    "LICENSE-fastled": Asset(
        name="FastLED",
        what="the fire effect of the LED strip, after its example Fire2012 by Mark Kriegsman",
        url="https://github.com/FastLED/FastLED",
        expression="MIT",
    ),
    "LICENSE-spleen": Asset(
        name="Spleen",
        what="the fonts of the LCD",
        url="https://github.com/fcambus/spleen",
        expression="BSD-2-Clause",
    ),
    "LICENSE-x25519-cm0": Asset(
        name="x25519-cm0",
        what="the X25519 of the pairing and the key renewal",
        url="https://github.com/pornin/x25519-cm0",
        expression="MIT",
    ),
}


def bundled(folders: list[Path]) -> list[Asset]:
    """What the crates in `folders` took from others: an entry for each `LICENSE-*` file there, so
    a new one cannot be left out of the lists."""
    out: list[Asset] = []
    for f in (f for folder in folders for f in folder.glob("LICENSE-*")):
        if f.name not in BUNDLED:
            raise SystemExit(f"{f.relative_to(REPO)}: say in BUNDLED (tools/notices.py) what it is for")
        out.append(replace(BUNDLED[f.name], texts=[read(f)]))
    return sorted(out, key=lambda a: a.name)


def host_assets() -> list[Asset]:
    assets = GUI / "src/assets"
    return [
        Asset(
            name="Inter",
            what="the font of TOWER Playground",
            url="https://github.com/rsms/inter",
            expression="OFL-1.1",
            texts=[read(assets / "fonts/OFL-Inter.txt")],
        ),
        Asset(
            name="Lucide",
            what="the icons of TOWER Playground",
            url="https://lucide.dev",
            expression="ISC AND MIT",
            texts=[read(assets / "LICENSE-lucide.txt")],
        ),
        Asset(
            name="Roboto Mono",
            what="the font of code in TOWER Playground",
            url="https://github.com/googlefonts/robotomono",
            expression="OFL-1.1",
            texts=[read(assets / "fonts/OFL-RobotoMono.txt")],
        ),
        Asset(
            name="Libraries in the Linux AppImage",
            what="WebKitGTK, GTK, GLib and the libraries they need, bundled from Ubuntu 22.04",
            url="https://packages.ubuntu.com/jammy/",
            expression="LGPL-2.1-or-later and others",
            texts=[
                "The Linux AppImage contains shared libraries of Ubuntu 22.04 (jammy), among them WebKitGTK\n"
                "(libwebkit2gtk-4.1-0), GTK (libgtk-3-0), GLib (libglib2.0-0), libsoup and librsvg. Each is used\n"
                "under its own license, most under the GNU Lesser General Public License 2.1 or later. Their\n"
                "license texts and source code are in the Ubuntu packages of the same names, at\n"
                "https://packages.ubuntu.com/jammy/ and https://launchpad.net/ubuntu/jammy."
            ],
        ),
        Asset(
            name="Node.js and Node-RED",
            what="what the Flows page of TOWER Playground runs, a program of its own beside the app",
            url="https://nodejs.org/ and https://nodered.org/",
            expression="MIT, Apache-2.0 and others",
            texts=[
                "TOWER Playground brings the official Node.js and Node-RED with its dashboard. The list of their\n"
                "parts, each with its license text, is the file THIRD-PARTY-NOTICES.md in the app's folder\n"
                "`flows` (macOS: TOWER Playground.app/Contents/Resources/flows). It is written with them, by\n"
                "gui/scripts/flows.ts."
            ],
        ),
    ]


def firmware_assets() -> list[Asset]:
    return [
        Asset(
            name="Rust",
            what="the core library and the compiler's built-in functions",
            url="https://github.com/rust-lang/rust",
            expression="MIT",
            # The second line is for the built-in functions that came from LLVM
            # (library/compiler-builtins/LICENSE.txt). Those taken after 2019 are under the Apache
            # License 2.0 with the LLVM exception, which asks for no notice in a compiled program.
            # Its `math` module (libm) has more holders; no image contains it.
            texts=[
                "Copyright (c) The Rust Project Contributors\n"
                "Copyright (c) 2009-2016 by the contributors listed in CREDITS.TXT\n"
                "(https://github.com/llvm/llvm-project/blob/main/compiler-rt/CREDITS.TXT)\n\n" + MIT_TEXT
            ],
        ),
    ]


# ---------------------------------------------------------------------------------------------
# Output


def fenced(text: str) -> str:
    """A fence longer than any run of backticks in the text."""
    longest = max([2, *(len(m) for m in re.findall(r"`+", text))])
    fence = "`" * (longest + 1)
    return f"{fence}text\n{text}\n{fence}"


def esc(text: str) -> str:
    """Package metadata is third-party text too: it must not turn into HTML."""
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def label(p: Package) -> str:
    return esc(" AND ".join(p.licenses) if p.licenses else p.expression)


def by_name(packages: list[Package]) -> list[Package]:
    # By code points, so the file is the same on every machine (no locale collation).
    return sorted(packages, key=lambda p: (p.name, p.version))


def grouped(packages: list[Package]) -> str:
    """Packages with the same texts share one block, so each text appears once."""
    groups: dict[str, tuple[str, list[str], list[Package]]] = {}
    for p in by_name(packages):
        strings = [t for t in p.texts if isinstance(t, str)]
        key = "\n--\n".join(RUNS.sub(" ", t) for t in strings)
        if key not in groups:
            groups[key] = (label(p), strings, [])
        groups[key][2].append(p)
    ordered = sorted(groups.values(), key=lambda g: (rank(g[0]), g[0], g[2][0].name))
    blocks = []
    for license, strings, members in ordered:
        names = esc(", ".join(f"{p.name} {p.version}" for p in members))
        notes = "".join(f"{p.name}: {p.note}\n\n" for p in members if p.note)
        body_ = "\n\n".join(fenced(t) for t in strings)
        blocks.append(f"<details>\n<summary>{license}: {names}</summary>\n\n{notes}{body_}\n\n</details>")
    return "\n\n".join(blocks)


def table(packages: list[Package]) -> str:
    lines = []
    for p in by_name(packages):
        used = f", used under {label(p)}" if p.licenses and " AND ".join(p.licenses) != p.expression else ""
        # The address as text: the source of every component is named (MPL-2.0 asks for it).
        lines.append(f"- {esc(p.name)} {esc(p.version)}: {esc(p.expression)}{used}, {esc(p.url)}")
    return "\n".join(lines)


def standard_texts(referenced: dict[str, str]) -> str:
    """One copy of each standard text that a package without a license file refers to."""
    if not referenced:
        return ""
    blocks = [
        f"<details>\n<summary>{ident}</summary>\n\n{fenced(text)}\n\n</details>"
        for ident, text in sorted(referenced.items())
    ]
    return "\n\n## Standard license texts\n\n" + "\n\n".join(blocks)


GENERATED = "This file is generated by `just notices` (tools/notices.py); do not edit it by hand."


def other_components(others: list[Asset]) -> str:
    listed = "\n".join(f"- {a.name}, {a.what}: {a.expression}, {a.url}" for a in others)
    blocks = "\n\n".join(
        f"<details>\n<summary>{a.name}: {a.expression}</summary>\n\n"
        + "\n\n".join(fenced(t) for t in a.texts)
        + "\n\n</details>"
        for a in others
    )
    return f"## Other components\n\n{listed}\n\n{blocks}"


def packages_section(title: str, packages: list[Package]) -> str:
    return f"## {title} ({len(packages)})\n\n{table(packages)}\n\n{grouped(packages)}"


@dataclass(frozen=True)
class Document:
    path: Path
    text: str
    contents: str


def host_document() -> Document:
    rust, own = crates(HOST)
    js = npm()
    referenced = standard([*rust, *js])
    text = f"""# Third-party notices

TOWER Playground (the desktop app) and the `tower` CLI contain the following software by others, each used under the license named beside it. Where a component offers a choice of licenses, the one used is named. The license texts follow each list.

{GENERATED}

{other_components([*bundled(own), *host_assets()])}

{packages_section("JavaScript packages", js)}

{packages_section("Rust crates", rust)}{standard_texts(referenced)}
"""
    return Document(REPO / "THIRD-PARTY-NOTICES.md", text, f"{len(rust)} crates, {len(js)} npm packages")


def firmware_document() -> Document:
    rust, own = crates(FIRMWARE)
    referenced = standard(rust)
    text = f"""# Third-party notices: the firmware

The TOWER firmware images contain the following software by others, each used under the license named beside it. Where a component offers a choice of licenses, the one used is named. The license texts follow each list. The list is one for all the images; not every image contains every component.

{GENERATED}

{other_components([*bundled(own), *firmware_assets()])}

{packages_section("Rust crates", rust)}{standard_texts(referenced)}
"""
    return Document(REPO / "firmware" / "THIRD-PARTY-NOTICES.md", text, f"{len(rust)} crates")


def main() -> None:
    documents = [host_document(), firmware_document()]
    if "--check" in sys.argv[1:]:
        stale: list[str] = []
        for d in documents:
            current = ""
            if d.path.exists():
                with open(d.path, encoding="utf-8", newline="") as f:
                    current = f.read()
            if current != d.text:
                stale.append(str(d.path.relative_to(REPO)))
        if stale:
            raise SystemExit(f"out of date: {', '.join(stale)}; run `just notices`.")
        print("The third-party notices are up to date.")
    else:
        for d in documents:
            with open(d.path, "w", encoding="utf-8", newline="") as f:
                f.write(d.text)
            print(f"Wrote {d.path}: {d.contents}, {round(len(d.text) / 1024)} KB.")


if __name__ == "__main__":
    main()
