# Parasite Eve II: Definitive Edition

**PE2DE** is an unofficial Windows project based on PE2PC. It runs from the player's own US Parasite Eve II discs. This repository contains source and build metadata. The HD packs, game data, save files and recordings stay outside Git.

## What is on main

- The PE2DE launcher with Nocturne and Afterimage themes and a text fallback when cover art is missing.
- Native DualSense input, camera preloading and timing safeguards for the Brahman encounter.
- Rendering support for replacement backgrounds, foregrounds, movies, maps, key items, HUD elements, character textures and creature textures.
- [Package manifests](edition/packages) and a [checksum inventory](edition/overlays.json) for the Dryfield and Akropolis corrections. These record the test pack revisions separately from the executable.

The optional voiced saloon scene is developed on [experimental/saloon-voices](https://github.com/MercyByDegrees/PE2DE/tree/experimental/saloon-voices). No audio is included.

## Build on Windows

Install Python 3.10+, LLVM 18+ with clang and the LLVM binary tools, Visual Studio Build Tools with x86 libraries, and stable Rust. Run from the repository root in PowerShell.

```powershell
rustup target add i686-pc-windows-msvc
$env:PE2_SNAPSHOT = '1'
python tools/gen_units.py
python tools/build_game.py
cargo build --release --locked -p pe2-host --bin PE2DE
cargo test --release --locked -p pe2-host --bin PE2DE
```

The output is `target/i686-pc-windows-msvc/release/PE2DE.exe`. The snapshot supplies names, addresses and type information for the build. Playing requires both original discs (SLUS-01042 and SLUS-01055). Use a separate test folder with an empty `portable.txt` to isolate settings and saves.

The default build keeps the original player model. For a local art build, set `PE2_MODEL_DIR` to the absolute path of your trusted local model directory containing `aya9` and `aya11` before running Cargo. This embeds the model buffers and weapon mask into that local binary. Keep that binary private. The optional icon goes in `local/icon.png`. The launcher reads `launcher/nocturne.png`, `launcher/afterimage.png` and `launcher/edition.png` beside the executable. These inputs are excluded from Git.

## Check local content

```powershell
python tools/edition_overlays.py 'D:\Games\PE2DE Test'
```

This checks the seven Definitive Edition overlays, including the image hashes and manifest contents. Use `--record` only to update the inventory for a reviewed set. The inventory contains relative filenames and SHA-256 hashes. It does not install assets or check third-party packs.

Run `python tools/install_hooks.py` once per clone to enable the game-data check. Run `python tools/check_no_game_data.py` before sharing changes. Keep local inputs, test captures, credentials and player data outside the tracked source.

## Provenance

This independent snapshot starts from [PE2PC 0.11.0](https://github.com/Snaity-CORE/pe2-pc-port/commit/e746685a4583f8640a82a16b112aae290903fdd8) and the [decompilation source](https://github.com/Snaity-CORE/parasite-eve-2-decomp/commit/c689282e69f59cf3ff11ccf296b867dc24bcd678) based on GabeRealB's work. The native sources and configuration needed for the snapshot build are included directly in `decomp/`, with local changes. No submodule checkout is needed. The [upstream README](UPSTREAM.md) and docs describe the original project, including its separate release and disc extraction procedures. Use the commands above for PE2DE.

See the upstream [port](LICENSE) and [decompilation](decomp/LICENSE) licenses and [credits](UPSTREAM.md#credits). Fonts and dependencies retain their own terms. This repository grants no rights to the original game or third-party art, voices or other content.
