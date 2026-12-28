#!/usr/bin/env python3
"""Write the third-party notices shipped with PE2DE.exe.

Use the locked Windows x86 dependency tree for pe2-host. Include license
files for bundled libraries, controller data and fonts. Where a crate
omits license text, use the corresponding SPDX template in tools/licenses/
with its authors. Group crates that share the same license text.

    python tools/third_party.py [OUT]    # default: dist/licenses/THIRD-PARTY-NOTICES.txt
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "i686-pc-windows-msvc"
LICENSES = ROOT / "tools" / "licenses"
HOST = "pe2-host"
LICENSE_FILE = re.compile(r"(?i)^(licen[cs]e|copying|notice|ofl)|licen[cs]e[^/\\]*\.(txt|md)$")


def shipped_crates(metadata: dict) -> list[dict]:
    """Match the host's target-specific runtime tree against metadata from the same lockfile."""
    # Workspace metadata alone also resolves importer, test and build features.
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "--target", TARGET, "-p", HOST,
         "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}"],
        cwd=ROOT, encoding="utf-8")
    wanted = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    packages = {}
    for package in metadata["packages"]:
        key = (package["name"], "v" + package["version"])
        if key in wanted:
            if key in packages:
                raise ValueError(f"Ambiguous Cargo package {key}")
            packages[key] = package
    if wanted != packages.keys() or not any(name == HOST for name, _ in wanted):
        raise ValueError(f"Cannot match Cargo runtime tree to metadata: {wanted - packages.keys()}")
    return [packages[key] for key in sorted(packages) if key[0] != HOST]


def license_files(package: dict) -> list[Path]:
    """The license files a package ships, outside its tests."""
    top = Path(package["manifest_path"]).parent
    found = []
    for dirpath, dirs, files in os.walk(top):
        dirs[:] = sorted(d for d in dirs if d not in ("tests", "target", ".git"))
        found += [Path(dirpath) / f for f in sorted(files) if LICENSE_FILE.search(f)]
    if package.get("license_file"):
        named = top / package["license_file"]
        if named.is_file() and named not in found:
            found.append(named)
    return found


# A phrase each text of tools/licenses has, to tell whether a license file
# shipped with a crate already is one.
MARKERS = {
    "MIT": "Permission is hereby granted, free of charge",
    "Apache-2.0": "Apache License",
    "BSL-1.0": "Boost Software License - Version 1.0",
    "BSD-2-Clause": "Redistribution and use in source and binary forms",
    "BSD-3-Clause": "Redistribution and use in source and binary forms",
    "MPL-2.0": "Mozilla Public License",
    "Ubuntu-font-1.0": "UBUNTU FONT LICENCE",
}


def standard_text(package: dict, spdx_ids: list[str]) -> str | None:
    """The standard text of the first of `spdx_ids` that tools/licenses
    has, with the package's authors where it names holders."""
    for spdx in spdx_ids:
        path = LICENSES / f"{spdx}.txt"
        if path.is_file():
            text = path.read_text(encoding="utf-8")
            authors = ", ".join(a.split(" <")[0] for a in package.get("authors", [])) or f"the {package['name']} authors"
            text = text.replace("<year> <copyright holders>", authors).replace("<year> <owner>", authors)
            return f"(No file of this license ships with the crate; it is under {spdx}.)\n\n{text}"
    return None


def missing_terms(package: dict, bodies: list[str]) -> list[list[str]]:
    """The terms of the package's license expression (`A AND (B OR C)`)
    none of whose licenses the shipped `bodies` hold, as their SPDX ids;
    a license tools/licenses lacks is taken as shipped."""
    expression = (package.get("license") or "").replace("/", " OR ")
    terms = [re.findall(r"[A-Za-z0-9.\-]+", t) for t in re.split(r"\s+AND\s+", expression) if t.strip()]
    terms = [[i for i in ids if i not in ("OR", "WITH")] for ids in terms]
    known = lambda i: i in MARKERS
    held = lambda i: any(normalized(MARKERS[i]).lower() in normalized(b).lower() for b in bodies)
    return [ids for ids in terms if ids and all(known(i) for i in ids) and not any(held(i) for i in ids)]


def normalized(text: str) -> str:
    return " ".join(text.split())


def main() -> int:
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "dist" / "licenses" / "THIRD-PARTY-NOTICES.txt"
    metadata = json.loads(subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET],
        cwd=ROOT, capture_output=True, check=True).stdout.decode("utf-8"))
    crates = shipped_crates(metadata)
    # Text (normalized) -> (text, the crates under it).
    texts: dict[str, tuple[str, list[str]]] = {}
    missing = []
    for c in crates:
        line = f"{c['name']} {c['version']} ({c.get('license') or 'no license given'})"
        if c.get("repository"):
            line += f", {c['repository']}"
        bodies = [f.read_text(encoding="utf-8", errors="replace") for f in license_files(c)]
        for ids in missing_terms(c, bodies):
            bodies.append(standard_text(c, ids))
        if not bodies or not all(b and b.strip() for b in bodies):
            missing.append(c["name"])
            continue
        for body in bodies:
            texts.setdefault(normalized(body), (body.strip(), []))[1].append(line)
    if missing:
        print(f"third_party: no license text for {', '.join(missing)}: add theirs to tools/licenses/")
        return 1
    parts = [
        "Third-party notices for PE2DE.exe\n"
        "=================================\n\n"
        "Parasite Eve II: Divergent Evolution is based on PE2PC. The port and\n"
        "decompilation code use CC0 1.0 (LICENSE.txt). Game content and artwork\n"
        "remain the property of their respective owners.\n\n"
        "This file lists the Rust dependencies of the Windows x86 launcher and game,\n"
        "including bundled native code and fonts. Each group names the crates and\n"
        "versions covered by the license text that follows. Their source packages\n"
        "are available at https://crates.io and the repositories listed below.\n\n"
        "See the accompanying LICENSE-*.txt files for additional font notices and\n"
        "the Microsoft Fluent Emoji license for Discord Rich Presence icons.\n"
    ]
    # The linked C client is built by cc and does not appear in cargo tree.
    client = ROOT / "vendor" / "rcheevos-12.5.0"
    parts.append("-" * 72 + "\n\nrcheevos 12.5.0 (MIT), https://github.com/RetroAchievements/rcheevos\n\n"
                 + (client / "LICENSE").read_text(encoding="utf-8").strip() + "\n")
    for body, users in sorted(texts.values(), key=lambda t: t[1][0]):
        parts.append("-" * 72 + "\n\n" + "\n".join(users) + "\n\n" + body + "\n")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(parts), encoding="utf-8", newline="\n")
    print(f"third_party: {len(crates)} crates, {len(texts)} license texts in {out.relative_to(ROOT) if out.is_relative_to(ROOT) else out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
