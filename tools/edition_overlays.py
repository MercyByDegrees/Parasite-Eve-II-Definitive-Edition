"""Record or verify the local Divergent Evolution overlay files without packaging them."""
from pathlib import Path
import argparse
import hashlib
import json
import re
import sys

ROOT = Path(__file__).resolve().parents[1] / "edition"
INDEX = ROOT / "overlays.json"
IMAGE = re.compile(r"(?:backgrounds/[a-f0-9]{16}|textures/[a-f0-9]{16}-[a-f0-9]{16})\.png")


def collect(home):
    result = {}
    for manifest in sorted((ROOT / "packages").glob("*/mod.toml")):
        name = manifest.parent.name
        package = home / "mods" / name
        if not package.is_dir():
            raise SystemExit(f"Missing overlay: {name}")
        # Accept existing installations with the original display name. All other bytes must match.
        current = manifest.read_bytes()
        previous = current.replace(b'name = "Divergent Evolution - ', b'name = "Definitive Edition - ', 1)
        if (package / "mod.toml").read_bytes() not in (current, previous):
            raise SystemExit(f"Manifest differs: {name}")
        hints = manifest.with_name("prefetch.tsv")
        if hints.is_file():
            installed = package / hints.name
            if not installed.is_file() or installed.read_text(encoding="utf-8") != hints.read_text(encoding="utf-8"):
                raise SystemExit(f"Preload list missing or different: {name}")
        entries = {}
        for path in sorted(package.rglob("*.png")):
            key = path.relative_to(package).as_posix()
            if not IMAGE.fullmatch(key):
                raise SystemExit(f"Unexpected image name in {name}")
            entries[key] = hashlib.sha256(path.read_bytes()).hexdigest()
        if not entries:
            raise SystemExit(f"No images in {name}")
        result[name] = entries
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("home", type=Path, help="Local PE2DE installation")
    parser.add_argument("--record", action="store_true", help="Refresh the tracked file hashes")
    args = parser.parse_args()
    actual = collect(args.home)
    if args.record:
        INDEX.write_text(json.dumps(actual, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    expected = json.loads(INDEX.read_text(encoding="utf-8"))
    if expected != actual:
        for group in sorted(expected.keys() | actual.keys()):
            old, new = expected.get(group, {}), actual.get(group, {})
            for item in sorted(old.keys() | new.keys()):
                if old.get(item) != new.get(item):
                    print(f"Mismatch: {group}/{item}", file=sys.stderr)
        return 1
    print(f"{len(actual)} overlays, {sum(map(len, actual.values()))} image hashes verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
