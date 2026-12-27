"""Build the local HD 1.0.0 ZIP64 from an isolated, asset-only directory."""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import zlib
from concurrent.futures import ThreadPoolExecutor
from zipfile import ZipFile, ZipInfo, ZIP_STORED, ZIP_DEFLATED

MODS = {"definitive-" + name for name in (
    "akropolis-continuity balcony dryfield-continuity dryfield-sign epilogue inventory "
    "loft mist-continuity saloon shelter-continuity water-tower controls terminal"
).split()} | {"reforged-" + name for name in (
    "backgrounds foregrounds hd-movies motion puzzles scene-layers"
).split()}
FILES = {"aya.png", "aya-outfit.png", "m4a1.png", "models/aya.bin", "effects/field.bin",
         "launcher/nocturne.png", "launcher/afterimage.png", "launcher/edition.png"}


def allowed(path):
    head, *tail = path.parts
    if path.as_posix() in FILES:
        return True
    if head in {"cast", "weapons", "maps", "ui"}:
        return path.suffix == ".png"
    return (head == "mods" and len(tail) >= 2 and tail[0] in MODS
            and path.suffix in {".toml", ".tsv", ".png", ".mp4"})


def compression(item):
    # PNG and MP4 payloads are already compressed. Try standard raw Deflate
    # for every entry and keep the original stream whenever it is smaller.
    _, src = item
    enc = zlib.compressobj(6, wbits=-15)
    size = 0
    with src.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            size += len(enc.compress(chunk))
        size += len(enc.flush())
    return ZIP_DEFLATED if size < src.stat().st_size else ZIP_STORED


def build(root, dest):
    names = {}
    rows = ["PE2DE-HD\t1.0.0\n"]
    for src in sorted(root.rglob("*"), key=lambda f: f.as_posix()):
        rel = src.relative_to(root)
        key = rel.as_posix()
        if src.is_symlink() or src.is_junction() or not re.fullmatch(r"[-_a-zA-Z0-9./]+", key):
            raise ValueError(key)
        if src.is_dir():
            continue
        if not allowed(rel) or key.lower() in names:
            raise ValueError(key)
        with src.open("rb") as fp:
            digest = hashlib.file_digest(fp, "sha256").hexdigest()
        rows.append(f"{digest}\t{src.stat().st_size}\t{key}\n")
        names[key.lower()] = (key, src)
    required = FILES | {f"mods/{mod}/mod.toml" for mod in MODS}
    if required.difference(names) or len(names) != 7298:
        raise ValueError((required.difference(names), len(names)))
    manifest = "".join(rows).encode("ascii")
    pin = hashlib.sha256(manifest).hexdigest()
    print(f"{len(names)} files. Manifest SHA256 {pin}", flush=True)
    with ZipFile(dest, "x", allowZip64=True) as z, ThreadPoolExecutor(6) as pool:
        z.writestr(ZipInfo("PE2DE-HD.tsv"), manifest, compress_type=ZIP_DEFLATED)
        for (name, src), method in zip(names.values(), pool.map(compression, names.values())):
            info = ZipInfo(name)
            info.compress_type = method
            info.file_size = src.stat().st_size
            with src.open("rb") as reader, z.open(info, "w") as writer:
                shutil.copyfileobj(reader, writer, 1024 * 1024)
    dest.with_suffix(".manifest.sha256").write_bytes((pin + "\n").encode("ascii"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("dest", type=Path)
    args = parser.parse_args()
    build(args.root.resolve(strict=True), args.dest)
