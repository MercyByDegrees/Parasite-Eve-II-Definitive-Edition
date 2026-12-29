# Steam Deck and Linux (experimental)

PE2DE has no native Linux build. The normal Windows ZIP is meant to run
through Steam's Proton compatibility layer.

> **Steam Proton and Deck hardware still need testing.** The launcher rendered
> in an isolated x86-64 Linux guest using Wine 11.23 and software OpenGL.
> This check doesn't measure game performance or verify Steam integration.

## 1. Extract the files

You need [PE2DE-windows-x86.zip](https://github.com/MercyByDegrees/Parasite-Eve-II-Divergent-Evolution/releases/latest/download/PE2DE-windows-x86.zip)
and your own images of both US discs (SLUS-01042 and SLUS-01055), as `.chd`
files or as `.cue` sheets with their `.bin` tracks beside them.

In Desktop Mode, extract the whole ZIP into a writable folder in your home
directory. For automatic detection, create a `discs` folder beside `PE2DE.exe`.

```text
/home/deck/Games/PE2DE/
  PE2DE.exe
  recomplauncher.json
  licenses/
  discs/
    Disc 1.chd
    Disc 2.chd
```

Keep `licenses/` beside the executable. It marks the folder as a PE2DE
release, so your files stay there. You don't need `portable.txt`.

| Path in the PE2DE folder | Contents |
| --- | --- |
| `settings/pe2.toml` | Settings, created by Setup |
| `memcards/` | Default memory cards |
| `logs/pe2.log`, `logs/pe2.previous.log` | Latest and previous game logs |
| `DivergentEvolution/` | Optional HD Pack |

## 2. Add PE2DE to Steam

1. In Steam's desktop client, choose **Games > Add a Non-Steam Game to My
   Library**, then browse to `PE2DE.exe`. Show all files if it isn't listed.
2. Open the new entry's **Properties > Compatibility** and force the current
   stable version of Proton. If it fails, try Proton Experimental.
3. Start PE2DE from Steam. Do the first setup in Desktop Mode, where a mouse
   and keyboard are easier to use.

## 3. Complete Setup

On the first standalone setup, if both disc paths are blank and `discs/`
contains exactly two valid US images, one of each disc, PE2DE fills them in.
Check that both discs say **Found** before continuing. Otherwise, use
**Browse...** or type the paths.

- **Relative paths** start at the PE2DE folder: `discs/Disc 1.chd`. They keep
  working if you move the whole folder.
- **Absolute paths** normally use Wine's `Z:` drive:
  `Z:\home\deck\Games\PE2DE\discs\Disc 1.chd`. If a microSD card isn't visible
  to Proton, keep the images in your home directory.

You can also create `settings/pe2.toml` by hand:

```toml
[discs]
disc1 = 'discs/Disc 1.chd'
disc2 = 'discs/Disc 2.chd'
```

Linux filenames can be case-sensitive. Match the names exactly, including the
`.bin` names inside a `.cue` sheet.

Leave the memory card slots blank to create default cards. For the first test,
choose **Original** under **Graphics > Enhancements**. This skips the HD Pack
download. You can add the pack later.

## Graphics

The launcher uses OpenGL even if the game uses Vulkan. On desktop Linux
check your distribution's 32-bit graphics driver support for both APIs.
If the launcher fails, look for `logs/launcher-error.log`. After Setup you
can use `--play` in Steam's launch options to skip the launcher.

Suggested starting settings for a Deck

- Set **Internal Resolution** to 3x (960x720) or 4x (1280x960). Lower it if the
  game slows down.
- Choose **16:10** to match the 1280x800 Deck screen. Menus and movies stay 4:3.
- Enable **Start in full screen** if the game opens in a window.
- Leave **Graphics API** on **Automatic**, which prefers Vulkan. If the game
  shows a black screen or crashes at startup, try **OpenGL**.

## Controls

PE2DE prefers XInput under Wine and Proton. Leave Steam Input enabled with a
standard gamepad layout, including for a DualSense. Controllers should appear as **XInput controller 1**
and so on in the launcher's **Controls** screen.

| Deck control | PlayStation button |
| --- | --- |
| A / B / X / Y | Cross / Circle / Square / Triangle |
| L1 / R1 / L2 / R2 | L1 / R1 / L2 / R2 |
| View / Menu | Select / Start |

In the launcher, move with the d-pad or left stick, select with A and go back
with B. In the game, open **Option** from the title screen or status menu. There
is no Start + Select shortcut. Esc on a keyboard also opens Option.

## Updates

Back up `settings/` and `memcards/` first. The launcher can offer signed updates
that replace its files and restart it. This is untested under Proton, and Steam
may lose track of the restarted process.

To update by hand, close PE2DE and extract the new Windows ZIP over the same
folder. The ZIP contains no settings, cards, discs or HD Pack, so yours stay in
place. Keep the executable's path the same so the Steam entry still works.

HD Pack updates are separate. They need room for the old and new archives.

## Known limits

- There is no Linux package, AppImage or Flatpak.
- Automatic disc detection only covers the first standalone setup. It doesn't
  replace saved paths or choose between extra images.
- Don't rely on native DualSense features, Discord Rich Presence or saved
  RetroAchievements sign-ins. They depend on Windows interfaces or connections
  that haven't been checked through Proton.
- Suspend and resume is untested. Save before suspending.

## Smoke checklist

- [ ] The launcher opens from Steam with readable text and icons.
- [ ] Setup finds both discs, and the paths survive a restart.
- [ ] **Play** reaches the title screen with picture and sound.
- [ ] Buttons, both sticks, triggers and vibration work.
- [ ] A new game plays its movies and reaches player control.
- [ ] Several camera cuts and doors work without a stall.
- [ ] A save loads after fully closing and restarting PE2DE.
- [ ] Full screen looks right in Desktop Mode and Gaming Mode.
- [ ] Connecting a controller after startup works in Setup and gameplay.
- [ ] Steam keeps the game running after Play and returns to the library on quit.
- [ ] Optional: the HD Pack installs and displays correctly.
- [ ] Optional: a launcher update restarts and keeps settings and saves.
- [ ] Optional: the game survives suspend and resume.

[Report results](https://github.com/MercyByDegrees/Parasite-Eve-II-Divergent-Evolution/issues),
good or bad, with your device, Linux distribution, Proton version, PE2DE
version and graphics API. To collect `logs/pe2.log`, start the game with
**Play** in the launcher. A direct `--play` run may leave an older log in
place. Check the log for personal paths before attaching it and keep disc
images and game files private.
