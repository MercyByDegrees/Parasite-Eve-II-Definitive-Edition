<h1 align="center"><img src="docs/divergent-evolution.png" width="100%" alt="Parasite Eve II: Divergent Evolution"></h1>

**Parasite Eve II: Divergent Evolution** is a fan-made native PC port (recompilation) of the original PlayStation release of *Parasite Eve II* (1999), built upon Snaity’s PE2PC and the decompilation work of GabeRealB and its contributors.

Divergent Evolution expands upon this foundation with restored HD environments, enhanced character and creature textures, redrawn maps, better modern controller support, and optional quality-of-life improvements while preserving the atmosphere and gameplay of the original.

The game runs natively on Windows without an emulator and requires both original US PlayStation disc images.

<p align="center">
  <a href="https://recomplauncher.com/game/parasite-eve-ii-divergent-evolution"><picture><source media="(prefers-color-scheme: dark)" srcset="https://recomplauncher.com/assets/press/launcher/badge-light.svg"><img alt="Get it on RecompLauncher" src="https://recomplauncher.com/assets/press/launcher/badge-dark.svg" height="48"></picture></a>

<a href="https://quiverlauncher.com/apps/parasite-eve-ii-parasite-eve-ii-divergent-evolution">
  <img src="https://quiverlauncher.com/badges/available-on-quiver.png" alt="Available on Quiver Launcher" height="56" />
</a></p>

<p align="center">
  <a href="#enhancements">Enhancements</a> &nbsp; · &nbsp;
  <a href="#before-and-after">Before and after</a> &nbsp; · &nbsp;
  <a href="#roadmap">Roadmap</a> &nbsp; · &nbsp;
  <a href="#build-on-windows">Build on Windows</a> &nbsp; · &nbsp;
  <a href="#credits">Credits</a>
</p>

**Parasite Eve II: Divergent Evolution** is an unofficial Windows project built on [PE2PC](UPSTREAM.md). Our aim is to keep the game we remember playing on PlayStation, with a modernized focus.

Co-op, character swapping or new special modes is out of the scope for this project. However, I will consider adding some modes in the future that fit the style of the game (such as a boss rush mode).

> [!NOTE]
> **You’ll need both US discs to play.** This repository contains the source, build tools and a few comparison images. The game data and HD packs are separate.

## Install on Windows

Testing on Linux or Steam Deck? Use the same Windows ZIP with Steam. See the [experimental Proton guide](docs/STEAM_DECK.md) for setup and limitations.

[Download the Windows launcher](https://github.com/MercyByDegrees/Parasite-Eve-II-Divergent-Evolution/releases/latest/download/PE2DE-windows-x86.zip) or use the [website mirror](https://pe2de.com/). Extract the ZIP into a writable folder, keep the licenses folder beside PE2DE.exe and open PE2DE.exe. Choose your two original US disc images in Setup. On the Graphics step, open **Enhancements** and choose **Original** to finish setup without a download. For enhanced artwork, choose **Divergent Evolution** and continue to the optional HD Pack page. Download the pack or browse for an existing pack ZIP, then select **Finish**. Interrupted downloads can resume.

**Upgrading from Definitive Edition?** Open the launcher once. It moves your existing HD Pack and paused downloads from `DefinitiveEdition` to `DivergentEvolution` without downloading the pack again. If a file is locked or both folders contain the same filename, the launcher leaves the conflicting files in place. Keep both folders until you have checked your installation.

The launcher checks for pack and launcher updates separately. **Update pack** reuses unchanged files from the installed pack when available. It builds a second archive and verifies it before switching versions. Allow enough free space for both archives. **Update launcher** checks the signed download, replaces the executable and license files, and restarts the launcher. Your settings, memory cards and pack stay in place. No account is required. After an update, **What’s new** shows the highlights for the launcher, HD Pack or both. Select **Continue** to dismiss them for that version.

If you updated through the standalone launcher and later want to import the game into a library, extract the full Windows ZIP into a separate folder. Keep `recomplauncher.json` beside `PE2DE.exe` for library setup. The standalone updater can omit that file for compatibility with older versions.

## Game language

**Both US discs are required to play in every language**, even with Original graphics. The game code and enhancements use the US release, and the optional HD Pack matches artwork to its scene data. Other releases store some of that data differently. Importing their text lets you keep the same enhancements and switch languages locally.

English needs no import. For French, German, Italian or Spanish text, use both discs of the matching European release. For Japanese dialogue, use both Japanese discs. Some menus, signs, maps and movie text remain in English.

1. Keep the US discs selected for play. Open **Settings → General → Game language → Import both discs…**.
2. Hold **Ctrl** and select **Disc 1 and Disc 2 together** in the same window, then choose **Open**. Use CHD images or CUE sheets with their BIN tracks.
3. Allow about **3–5 minutes** for the first import of each language. Keep the launcher open and the discs available. Choose **Save** when the import finishes. You can switch between installed languages without importing again.

In RecompLauncher Easy Setup, use the separate **Language Disc 1** and **Language Disc 2** fields for the additional pair.

## Play through RecompLauncher or Quiver!

The same Windows ZIP works standalone and in both libraries. For a local Quiver import, point it at `PE2DE.exe`. Leave **Open the app’s own launcher first** enabled for the Shelter menu. Turn it off for direct play. If Quiver supplies no disc paths, complete PE2DE Setup once with both US discs. Direct play uses that saved pair and returns to Setup if either disc moves. Library launches keep their own data folder and leave executable updates to the library. For a manually added program, update the files yourself.

In **Easy Setup**, select US Disc 1 (SLUS-01042) and Disc 2 (SLUS-01055). Choose a `.chd` file or the `.cue` sheet with its BIN tracks beside it. Keep both images in place. **Play** starts the game directly by default. RecompLauncher updates the application. PE2DE manages the optional HD artwork and uses the original graphics if the pack is absent.

RecompLauncher keeps your cards in `recompdata/memcards`, settings in `recompdata/settings/pe2.toml` and logs in `recompdata/logs`. To bring over a save, close the game and copy your card into that memcards folder. Slot 1 defaults to `pe2_card1.mcd`. Back up any existing card first.

**Play** offers the HD Pack if it's missing and Divergent Evolution is selected. Choose **Play with original graphics** to save that preference and skip the offer on future starts. Switch **Presentation Style** back to **Divergent Evolution** to see the offer again. You can also download the artwork or choose a local ZIP. For a newer local ZIP, keep its signed `.release` file beside it. After a successful install the game starts automatically.

With a pack installed, PE2DE checks for a signed artwork update. Choose **Update and play** or **Play now, update later**. If the pack is current or the check times out, the game skips the update offer. No artwork downloads until you choose it. The pack stays in `recompdata/DivergentEvolution`.

For manual verification, repair or other settings, choose **Game Settings → Startup → On Play → PE2DE launcher & HD Pack**. The default start already includes pack notifications.

## Enhancements

- **Unlock all game modes** is off by default. In the launcher, enable it under **Settings → Enhancements → Gameplay** to choose Normal, Replay, Bounty, Scavenger or Nightmare from **New Game**. Fresh starts have no completion history or carryover rewards. Load a cleared save to keep earned bonuses.
- **HD Map Pack 1.1.6** adds new title screens for all four special modes, however you unlock them, and refines the Dryfield saloon bathroom at night.

- **Faster camera cuts.** As Aya moves, the game preloads nearby HD backgrounds and caches them at display size. That gives the next shot a head start even on your first trip through a room.
- **Faster doors.** The next room can load while the door sound plays. Both speed options let the PC skip PlayStation-era CPU, disc and image decoding delays during loading. Timed scenes keep their pacing so the action stays in sync with the music, including the Brahman intro.
- **HD artwork and menus.** The renderer supports replacement backgrounds, foregrounds, character and creature textures, and movies. The HD Pack also includes redrawn maps, key item renders, Parasite Energy icons and HUD elements. Pack 1.1.5 improves the Gantry bridge and corrects the doors and signs in Eve’s dream.
- **Presentation Style.** Choose **Original** for the disc backgrounds, models and maps or **Divergent Evolution** for enhanced artwork in **Settings → Graphics → Enhancements**. The installed HD Pack version appears beside the selector. If the pack is missing, select **Download** or play with the original artwork. Switching styles keeps the pack installed. Use 2× or higher for full detail.
- **Aspect ratio.** Choose **4:3**, **3:2**, **16:10**, **5:3** or **16:9** in Graphics or in the game's **Option → Video** menu. By default, wider ratios crop the top and bottom. Use the right stick or Page Up / Page Down to pan.
- **Stretch widescreen** (**Stretch view** in the game's Video menu) is off by default. Turn it on to show the full field at the selected ratio. Characters and backgrounds will look wider. The HUD, menus and movies keep their 4:3 proportions. Choose the ratio that matches your display to fill it during gameplay.
- **Skip post-battle reload animation** in Settings → Enhancements takes you to the results sooner. Aya still reloads from available supplies after a win. Reloads during combat work as usual.
- **Cheats.** Settings → Enhancements includes the same twelve options as the game's Cheats menu, including Infinite HP, Infinite MP, Always critical, One-hit kills and EXP and BP multipliers. With **Infinite ammo**, firing leaves loaded ammunition and reserves untouched. Empty weapons still need a compatible load.
- **Controllers.** Controls shows the connected pad by name. With multiple pads, use the arrows to switch from the last one used. Either pad can navigate Shelter. Gameplay uses the selected pad and can switch to another if it disconnects.
- **In-game controller setup.** Go to **Option → Controls → Controller** to switch devices, adjust Modern movement thresholds, set L2/R2 sensitivity or test vibration on a native DualSense. Under **D-pad and face** or **Other buttons**, press Confirm, release it, then press the new button. Esc cancels capture. Left and Right also swap assignments. Changes take effect immediately and save when you leave the page. Restore Defaults on the Controller page resets all 16 pad bindings, sensitivity, vibration and device selection. Keyboard bindings stay unchanged.
- **In-game settings.** Open **Option** from the title screen or status menu for Video, Audio, Controls, Gameplay and Cheats. Esc opens Option or goes back one level. Choose **Return to Title** during play or **Quit Game** from either menu.
- **Save and load grid.** See all 15 slots on a memory card at once. The grid remembers your last successful selection. The grid labels are in English. Enable **Classic save list** under Gameplay to return to the original list.
- **Saving and inventory.** Enable **Save Anywhere** under Cheats to show **Save** in the status menu when saving is safe. Telephone saves still work. Unified Item Boxes, Bigger Inventory, Full Inventory to Box and Stack Items are also under Cheats.

### RetroAchievements

Enable **RetroAchievements** in Settings, sign in and choose **Save** to track achievements in Casual mode. A jade notification shows the current disc and your earned count when tracking starts. Confirmed unlocks show the achievement name and badge when available.

The launcher stores your login token in Windows Credential Manager. Signing out removes the saved login. You can play without a RetroAchievements account.

In RecompLauncher, enable **Game Settings → General → RetroAchievements (Casual)**. This setting starts off for each new installation. PE2DE reuses your saved sign-in under the same Windows account on this PC. If no login is saved, PE2DE asks for your RetroAchievements username and password each time you start the game directly. **Play without tracking** skips sign-in for that session only. To change accounts, set **On Play** to **PE2DE launcher & HD Pack**, press **Play**, then open **Settings → General**.

The in-game Casual notice confirms the connection. RecompLauncher's **Achievements** tab tracks its own Recomp Achievements service and does not display RetroAchievements progress.

### Discord Rich Presence

Friends can see where Aya is, how long you’ve been playing, and whether you’re on Normal, Replay, Bounty, Scavenger or Nightmare. The card shows the current room where available, plus current and maximum HP and MP.

The heart turns yellow at half health and red at a quarter. Hover over the heart to see Aya’s condition or the game art to see your EXP and BP. Returning to the main menu clears the room and stats.

Rich Presence is on by default. To turn it off, uncheck **Discord Rich Presence** under **Settings → General** in the launcher.

<p align="center">
  <img src="docs/discord-rich-presence.png" width="520" alt="Discord showing Parasite Eve II: Divergent Evolution in the Shelter B1 Sterilization Room on Normal, with 155/155 HP and 113/113 MP">
</p>

## Before and after

Our background work starts with **PE2 Reforged**. We check each HD view against the PlayStation original, then follow Aya through the adjacent camera angles. The original tells us where a door leads or when a gate should open. For details like lettering or a shop sign, we often keep the clearest HD interpretation and carry it across the other shots.

Each background pair shows the same part of the same camera view, before and after our edits.

### Dryfield

**The cellar** · The checkerboard used to disappear when the camera cut to the other side of the table. The reverse shot now keeps the board, chips and ashtray in place. The drawer unit behind it also stays put.

| Before · PE2 Reforged | After · Divergent Evolution |
| :---: | :---: |
| ![Scattered pieces on a bare table beside a wooden crate](docs/comparisons/dryfield-cellar-before.png) | ![Checkerboard and chips on the table, with a cabinet against the back wall](docs/comparisons/dryfield-cellar-after.png) |

**Sacred Mesa** · Only a sliver of the shop sign is visible above the awning. Its lettering now matches the Sacred Mesa sign you see from the pumps.

| Before · PE2 Reforged | After · Divergent Evolution |
| :---: | :---: |
| ![A different shop name and accessories lettering above the awning](docs/comparisons/dryfield-sacred-mesa-before.png) | ![The same low angle with the Sacred Mesa lettering above the awning](docs/comparisons/dryfield-sacred-mesa-after.png) |

### Akropolis

**East elevator hall** · The glass doors used to look into a furnished lounge. Now you can see the fountain and the blood on the floor of the square beyond. The illuminated “SAFE AREA” sign replaces the arrow above the doors.

| Before · PE2 Reforged | After · Divergent Evolution |
| :---: | :---: |
| ![Arrow above glass doors with lounge chairs behind them](docs/comparisons/akropolis-east-hall-before.png) | ![Safe Area sign and glass doors looking onto the fountain and stained tiles](docs/comparisons/akropolis-east-hall-after.png) |

**The Promenade** · Look just above the railing at the fallen SWAT officer. His helmet is back, the wooden door on the left is now a pair of chained iron gates, and the columns line up beside the entrance.

| Before · HD Pack 1.1.4 | After · HD Pack 1.1.5 |
| :---: | :---: |
| [![Wooden door between the lamps and a fallen officer who appears bareheaded](docs/comparisons/akropolis-promenade-before.png)](https://pe2de.com/?scene=promenade#scenes) | [![Chained iron gates between the lamps and the officer wearing a dark helmet](docs/comparisons/akropolis-promenade-after.png)](https://pe2de.com/?scene=promenade#scenes) |

[Drag the slider to compare the full Promenade scene](https://pe2de.com/?scene=promenade#scenes).

### Aya Brea

**Face and outfit** · The top row shows details from Aya’s face and jacket texture sheets. Look for the strands of hair above her eyes and the stitching around the pocket. We captured the bottom row from the same Dryfield motel save with the camera and HD background unchanged.

| Before · Original textures | After · Divergent Evolution |
| :---: | :---: |
| ![Original texture details of Aya’s eyes, bangs and jacket pocket](docs/comparisons/aya-sheets-before.png) | ![Individual strands of hair, eyelashes and seams on the blue jacket](docs/comparisons/aya-sheets-after.png) |
| ![Aya’s original model facing the camera in the Dryfield motel](docs/comparisons/aya-game-before.png) | ![Aya in the same motel room with sharper hair, eyes, jacket and belt](docs/comparisons/aya-game-after.png) |

### GPS maps

**Dryfield 1F** · Follow the dirt road north from the junk yard. The new redraw keeps the dusty grid, road edges and cyan door markers of the PlayStation map while making the room names easier to read. [Drag the slider to compare six maps](https://pe2de.com/#maps).

| Before · PlayStation original | After · Divergent Evolution redraw |
| :---: | :---: |
| ![Original Dryfield map with a dirt road leading north from the junk yard](docs/comparisons/dryfield-map-before.png) | ![Redrawn Dryfield map with textured desert roads and sharper labels along Main Street](docs/comparisons/dryfield-map-after.png) |

## Roadmap

| Status | Goal |
| --- | --- |
| In progress | **More consistent upscaled scenes.** Check rooms from every angle and correct details that change between shots or between day and night. |
| Planned | **Further improve FMV quality.** Refine the full-motion video sequences while preserving the original lighting and color. |
| Experimental | **Linux and Steam Deck support via Proton.** Use the Windows ZIP. Tested on CachyOS with Proton-CachyOS and a Bluetooth DualSense. Steam client and Steam Deck testing is still needed. |
| Exploring | **Optional voice acting for cutscenes.** Try voices in selected scenes while keeping the original text-only experience available. |

## Build on Windows

You’ll need Python 3.10+, LLVM 18+ with Clang and the LLVM binary tools, Visual Studio Build Tools with x86 libraries, and stable Rust. Run these commands from the repository root in PowerShell.

```powershell
rustup target add i686-pc-windows-msvc
$env:PE2_SNAPSHOT = '1'
python tools/gen_units.py
python tools/build_game.py
cargo build --release --locked -p pe2-host --bin PE2DE
cargo test --release --locked -p pe2-host --bin PE2DE
```

The build produces `target/i686-pc-windows-msvc/release/PE2DE.exe`. The snapshot supplies names, addresses and type information for compilation. To play, provide images of your own US discs (`SLUS-01042` and `SLUS-01055`).

Keep `PE2DE.exe` and its `licenses` folder together in a writable directory. The launcher keeps preferences in `settings/pe2.toml`, memory cards in `memcards/` and startup logs in `logs/`. Relative paths in the settings file start at the data folder. For a standalone development build, an empty `portable.txt` beside the executable isolates it from existing profiles.

For an offline install, select **Browse for pack ZIP** during setup and choose the intact archive. Setup verifies the ZIP and keeps an installed copy in `DivergentEvolution`, where the game reads it directly. The original ZIP is left untouched. If you put the source ZIP in `DivergentEvolution/Install`, the file picker opens there.

<details>
<summary><strong>Local artwork and launcher files</strong></summary>

The default build uses the original player model. For a local art build, set `PE2_MODEL_DIR` to the absolute path of a trusted model directory containing `aya9` and `aya11` before running Cargo. This embeds the model buffers and weapon mask in the executable. Keep that build private.

The optional build icon goes in `local/icon.png`. Local builds can embed `shelter.png` from `local/launcher/` and use `afterglow.png` and `divergent.png` there for the splash. Builds without the embedded cover can load `launcher/shelter.png` beside the executable. Git ignores these local inputs.

</details>

<details>
<summary><strong>Check local content</strong></summary>

The [package manifests](edition/packages) and [checksum inventory](edition/overlays.json) track eleven Divergent Evolution overlays covering MIST, Akropolis, Dryfield, the Shelter, Neo Ark, the epilogue and regular inventory previews. To verify a local installation, run the following with your own test folder.

```powershell
python tools/edition_overlays.py 'D:\Games\PE2DE Test'
```

This checks image hashes and manifest contents. It leaves the installation untouched and skips third-party packs. Use `--record` only to update the inventory for a reviewed set. The inventory stores relative filenames and SHA-256 hashes.

Run `python tools/install_hooks.py` once per clone to enable the game-data check and `python tools/check_no_game_data.py` before sharing changes. Keep game files, local inputs, test captures, recordings, credentials and player data out of Git.

</details>

The optional [saloon voice experiment](https://github.com/MercyByDegrees/Parasite-Eve-II-Divergent-Evolution/tree/experimental/saloon-voices) lives on a separate branch. It contains no audio.

## Credits

- **PE2PC** · Our starting point is [PE2PC 0.11.0](https://github.com/Snaity-CORE/pe2-pc-port/commit/e746685a4583f8640a82a16b112aae290903fdd8) and the [decompilation source](https://github.com/Snaity-CORE/parasite-eve-2-decomp/commit/c689282e69f59cf3ff11ccf296b867dc24bcd678) based on GabeRealB’s work. The native sources and configuration are included with local changes in [decomp](decomp/). No submodules are required.
- **PE2 Reforged** · The HD backgrounds and foregrounds provide the foundation for our continuity work and the “before” images above.

See the [upstream credits](UPSTREAM.md#credits), [port license](LICENSE) and [decompilation license](decomp/LICENSE). The upstream documentation covers PE2PC’s own releases and disc extraction procedures. Use the [build steps above](#build-on-windows) for PE2DE.

Fonts and dependencies retain their own terms. This repository grants no rights to the original game, third-party artwork, voices or other content.
