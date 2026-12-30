#!/usr/bin/env python3
"""Fail if any tracked (or staged) file looks like data taken from the game discs.

The port must never ship copyrighted game data: the player supplies their own
disc dump and the game reads it at runtime. This check runs as a pre-commit
hook and in CI. It inspects this repository only; the local decomp source is included in the check.

Usage:
    python tools/check_no_game_data.py            # all tracked files
    python tools/check_no_game_data.py --staged   # only the staged changes
"""

import argparse
import hashlib
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FORBIDDEN_DIRS = (
    "rom/", "assets/", "disc/", "build/", "target/", "game/", "local/", "launcher/",
    "ui/", "cast/", "maps/", "mods/", "memcards/", "saves/", "voices/", "screenshots/",
    "decomp/rom/", "decomp/assets/", "decomp/build/",
)
# Small fallback resources shipped in the upstream source tree.
UPSTREAM_ART = {
    "crates/pe2-host/res/icon.png",
    "crates/pe2-host/res/launcher_bg.webp",
    "crates/pe2-host/res/launcher_logo.webp",
}
# Only the reviewed README banner and detail crops. Full backgrounds and captures stay local.
README_ART = {
    "docs/divergent-evolution.png": "ff5cdc8ffc78750c344b349f382ba19a82463d1b16c031b51646ceae7ebb5577",
    "docs/discord-rich-presence.png": "8214111f6801f6081592da6cea9ffe2da912480803c48c64eb915c9bd6cfb71a",
    "docs/after-midnight.png": "7d9fba8237ddd40d25fcc4848bc54e9a8abedd4c6017ca3214aa9d5643396a0b",
    "docs/comparisons/akropolis-promenade-after.png": "94fd664cc53b0d5cb445ba2d220575fece7e4b08f4c272d4749bed6a61cb4461",
    "docs/comparisons/akropolis-promenade-before.png": "66a52d3430d6e6a7555bf3f6f6ed24b79d2b93f740253f55c1f4b4db65ae22aa",
    "docs/comparisons/akropolis-east-hall-after.png": "b304a1cb857d70dee5e19c68e6e43e63dabdd1589610d04e9c5fea28ce26fcd2",
    "docs/comparisons/akropolis-east-hall-before.png": "3ca70000499cc90c08ae65445189d7ecde9bf14ae066e68b1c9ddf25661d9304",
    "docs/comparisons/aya-game-after.png": "fc0074691c5a74e1778ac225f21183448a7cd94b56151e195d01aec008930628",
    "docs/comparisons/aya-game-before.png": "e002c4ecd16a9b8690a5fd8a1a821f2658f8d640a424441dc012bf9eb536c91f",
    "docs/comparisons/aya-sheets-after.png": "868eae521e37f71430ab47d2c9b690860b7d3bea8dbbca1d059bd54d2330cdf6",
    "docs/comparisons/aya-sheets-before.png": "9e8cf214b2a21c77cbdf46608ef0be9d748bed75150d7714ad0f0a3ad1b06bd2",
    "docs/comparisons/dryfield-cellar-after.png": "3482dd03927a60abab45c99f5e50b308fab6f71ac31ce75e716416f332d089e6",
    "docs/comparisons/dryfield-cellar-before.png": "bddbc5a0c61b4bb6ab847fc4230e0a82626e6bf37fcdd15c3b6e29ea6ef347ea",
    "docs/comparisons/dryfield-map-after.png": "b60a0a2b5733ad570d374ec229b680c24b91130fc1ee99e0f89ea96e6347fb5f",
    "docs/comparisons/dryfield-map-before.png": "4c2fac01bff68c1dcde2c5425e837cee5e3588d1f0b1ef39468879855f7c1e5a",
    "docs/comparisons/dryfield-sacred-mesa-after.png": "a9946f87347c23dcdefbe9a699d8011421c4349a485f0be67226547b761cd78e",
    "docs/comparisons/dryfield-sacred-mesa-before.png": "32fac1d4a2ee692d466acd78051be5c36c03816a0e4baee8aa2eebed34cc2b0b",
}
FORBIDDEN_SUFFIXES = {
    ".wav", ".mp3", ".mp4", ".ogg", ".flac", ".webm", ".pe2p", ".sav",
    ".png", ".jpg", ".jpeg", ".webp", ".zip", ".7z", ".rar", ".log", ".exe", ".dll",
    ".bin", ".cue", ".iso", ".img", ".chd",  # disc images
    ".pe2pkg", ".pe2img", ".pe2clut",       # extracted game packages
    ".str", ".xa", ".vab", ".vh", ".vb",    # video / audio streams and banks
    ".tim", ".tmd",                         # textures / models
    ".mcd", ".mcr",                         # memory card images
}
# Binary files larger than this need an explicit allowlist entry.
MAX_BINARY_BYTES = 64 * 1024
ALLOWED_BINARIES: set[str] = {
    # The built-in fonts (their licenses beside them): the dialogue's
    # (DejaVu), the menus' (Hind), the loading captions' (Courier Prime).
    "crates/pe2-host/res/fonts/DejaVuSans-Bold.ttf",
    "crates/pe2-host/res/fonts/Hind-Bold.ttf",
    "crates/pe2-host/res/fonts/CourierPrime-Regular.ttf",
    # The Japanese dialogue's, which pe2-lang-import gives its mods.
    "crates/pe2-lang-import/res/ja/NotoSansJP-Bold.otf",
}

# Byte signatures that only appear in disc-derived data.
SIGNATURES = {
    b"PS-X EXE": "PlayStation executable header",
    b"\x00\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\x00": "raw CD sector sync",
    b"CD001": "ISO 9660 volume descriptor",
}


def git_files(staged: bool) -> list[str]:
    if staged:
        cmd = ["git", "diff", "--cached", "--name-only", "--diff-filter=ACMR"]
    else:
        cmd = ["git", "ls-files"]
    out = subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, text=True)
    return [line for line in out.stdout.splitlines() if line and line != "decomp"]


def is_binary(data: bytes) -> bool:
    return b"\x00" in data[:8192]


def check(path: str, *, staged: bool = False) -> list[str]:
    problems = []
    lower = path.lower()
    if lower.startswith(FORBIDDEN_DIRS):
        problems.append("lives in a directory reserved for game data / build output")
    full = ROOT / path
    if staged:
        data = subprocess.check_output(["git", "show", f":{path}"], cwd=ROOT)
    elif full.is_file():
        data = full.read_bytes()
    else:
        data = b""

    approved_art = path in README_ART and hashlib.sha256(data).hexdigest() == README_ART[path]
    if Path(lower).suffix in FORBIDDEN_SUFFIXES and path not in UPSTREAM_ART and not approved_art:
        problems.append(f"has a game-data extension ({Path(lower).suffix})")
    # Signatures only count in binary files: source code may name them (the
    # boot code checks for the "PS-X EXE" magic, for example).
    if is_binary(data):
        for sig, what in SIGNATURES.items():
            if sig in data:
                problems.append(f"contains a {what} signature")
    if is_binary(data) and len(data) > MAX_BINARY_BYTES and path not in ALLOWED_BINARIES and not approved_art:
        problems.append(f"is a {len(data)} byte binary file (limit {MAX_BINARY_BYTES})")
    # The snapshot's asset includes keep the shape of the game's data, never
    # its values (make_snapshot.py).
    if lower.startswith("snapshot/include/") and lower.endswith(".inc"):
        sys.path.insert(0, str(ROOT / "tools"))
        from make_snapshot import values_left

        if left := values_left(data.decode("utf-8", errors="surrogateescape")):
            problems.append(f"holds the game's values ({', '.join(left[:3])}...): regenerate it with make_snapshot.py")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--staged", action="store_true", help="check only staged files")
    args = parser.parse_args()

    failures = {p: probs for p in git_files(args.staged) if (probs := check(p, staged=args.staged))}
    for path, probs in failures.items():
        for prob in probs:
            print(f"{path}: {prob}", file=sys.stderr)
    if failures:
        print(f"\n{len(failures)} file(s) look like game data. Game data must never be "
              "committed; the port reads the player's own disc at runtime.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
