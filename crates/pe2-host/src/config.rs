//! Settings from `settings/pe2.toml` in the data folder (paths.rs;
//! see pe2.example.toml). Command-line arguments and
//! `PE2_*` environment variables take precedence over the file; anything
//! it leaves out keeps its default. Relative paths in the file are relative
//! to the data folder, including for installations migrated from a root-level file.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: General,
    pub discs: Discs,
    pub video: Video,
    pub audio: Audio,
    pub input: Input,
    pub memcard: Memcard,
    pub mods: Mods,
    pub gameplay: Gameplay,
    pub cheats: Cheats,
    pub debug: Debug,
}

/// Quality-of-life changes to how the game plays.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gameplay {
    /// Camera changes load their pictures as fast as the PC can, instead of
    /// at the console's disc and decoder speed.
    pub fast_camera_changes: Option<bool>,
    /// The game starts at the title, without the intro: the startup splash
    /// (splash.rs), the publisher's picture, Squaresoft's logo and the
    /// opening movie.
    pub skip_intro: Option<bool>,
    /// Skip the victory animation while retaining the normal ammo refill.
    pub skip_victory_reload: Option<bool>,
    /// Offer every game mode at the start of a run, independent of rank.
    pub unlock_all_modes: Option<bool>,
    /// Dialogue that waits for a button shows its lines whole at once, as a
    /// press shows them (the scenes' timed captions keep their pace).
    pub instant_text: Option<bool>,
    /// Doors change rooms while their sound plays on, instead of after it,
    /// and the room loads as fast as the PC can (controls::fast_loading).
    pub fast_doors: Option<bool>,
    /// Every item box shows the same contents: all the boxes' rows.
    pub unified_boxes: Option<bool>,
    /// The player carries 30 items instead of 20.
    pub bigger_inventory: Option<bool>,
    /// With unified boxes, an item picked up with a full inventory goes to
    /// the item box.
    pub full_to_box: Option<bool>,
    /// Identical medicines stack, up to 10 in a row.
    pub stack_items: Option<bool>,
    /// Show Save in the status menu only during safe exploration.
    pub save_anywhere: Option<bool>,
    /// Use the original single-preview memory card selector.
    pub classic_save_list: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Debug {
    /// Record each session's input into recordings/ (runtime/replay.rs;
    /// default off).
    pub record_input: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cheats {
    /// Every weapon hit is a critical hit (default off).
    pub always_critical: Option<bool>,
    /// The player takes no damage (default off).
    pub infinite_hp: Option<bool>,
    /// Every hit of the player's kills (default off).
    pub one_hit_kill: Option<bool>,
    /// The player's MP never goes down (default off).
    pub infinite_mp: Option<bool>,
    /// Firing leaves loaded and carried ammunition intact.
    pub infinite_ammo: Option<bool>,
    /// What a won battle's EXP is multiplied by (default 1).
    pub exp_multiplier: Option<u32>,
    /// What a won battle's BP is multiplied by (default 1).
    pub bp_multiplier: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mods {
    /// Legacy switch for HD Pack artwork (default on).
    pub enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    /// Player 1's controller: "auto" (the one last used, the default) or a
    /// controller's name.
    pub controller: Option<String>,
    /// Controller vibration (default on).
    pub vibration: Option<bool>,
    /// Accept legacy pause bindings in existing profiles without claiming any buttons.
    #[serde(rename = "menu_button")]
    pub _legacy_menu_button: Option<String>,
    /// How far L2 and R2 go before they count as pressed, in percent of
    /// their travel (15-95; default 15).
    pub trigger_press: Option<i64>,
    /// With modern movement, how far the left stick goes before the player
    /// walks (10-60) and runs (up to 95), in percent of its travel. 0, the
    /// default: as the game has it.
    pub stick_walk: Option<i64>,
    pub stick_run: Option<i64>,
    /// PlayStation button name -> key name (see controls.rs).
    pub keyboard: std::collections::BTreeMap<String, String>,
    /// PlayStation button name -> controller button name.
    pub gamepad: std::collections::BTreeMap<String, String>,
    /// "tank" (the original, the default) or "modern" (the stick or d-pad
    /// points where to go, relative to the camera).
    pub movement: Option<String>,
    /// Back + run turns around, with tank movement (default on).
    pub quick_turn: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Discs {
    pub disc1: Option<PathBuf>,
    pub disc2: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Video {
    /// Internal resolution, a multiple of the console's (1-8).
    pub scale: Option<i32>,
    /// Exact (sub-pixel) vertex positions at higher resolutions (default on).
    pub subpixel: Option<bool>,
    /// Perspective-correct textures and colours (with subpixel; default on).
    pub perspective: Option<bool>,
    /// The graphics API: "auto" (the default: Vulkan, else OpenGL),
    /// "vulkan" or "opengl".
    pub graphics_api: Option<String>,
    /// The window's size in pixels, "<width>x<height>", or "auto" (the
    /// default: 960x720 scaled with the desktop's DPI).
    pub window_size: Option<String>,
    /// Start in full screen (Alt+Enter toggles it; default off).
    pub fullscreen: Option<bool>,
    /// Hide the mouse cursor over the picture in full screen (default on).
    pub hide_cursor: Option<bool>,
    /// 3D textures: "nearest" (the default) or "bilinear".
    pub texture_filter: Option<String>,
    /// The game's text drawn from high-definition fonts instead of its
    /// pictures of text: the dialogue (the built-in font, or a mod's), the
    /// menus and the loading captions (default on; only above scale 1).
    pub hd_fonts: Option<bool>,
    /// Pre-rendered backgrounds and full-screen pictures: "nearest" (the
    /// default) or "bicubic".
    pub background_filter: Option<String>,
    /// Frames in between at 60 fps (with subpixel; default on).
    pub frame_interpolation: Option<bool>,
    /// The look of a CRT television: scanlines and an aperture grille
    /// (graphics card presentation; default off).
    pub crt: Option<bool>,
    /// The picture at whole multiples of its height, with black borders
    /// (graphics card presentation; default off).
    pub integer_scaling: Option<bool>,
    /// Field framing. The interface stays centered in its 4:3 frame.
    pub aspect_ratio: Option<String>,
    /// Show the full field height by widening the scene. Off by default.
    pub stretch_widescreen: Option<bool>,
    /// Legacy field framing when aspect_ratio is absent (true = 16:9).
    pub widescreen: Option<bool>,
    /// Play using disc artwork even when the HD Pack is installed.
    pub original_presentation: Option<bool>,
    /// An old GPS-only choice must not disable the entire pack after an upgrade.
    #[serde(rename = "original_maps")]
    pub _legacy_original_maps: Option<bool>,
}

impl Config {
    pub fn original_presentation(&self) -> bool {
        self.video.original_presentation.unwrap_or(self.mods.enabled == Some(false))
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Audio {
    /// The sound's volume, 0 to 100 percent (default 100).
    pub volume: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    /// Ask before closing the game window (default on).
    pub confirm_exit: Option<bool>,
    /// The language of the launcher and of PE2PC's own screens in the game
    /// (mods/strings.rs): "en" (the default), "pt", "fr", "es", "de", "it"
    /// or "zh" (the launcher only; the game's screens stay in English).
    pub language: Option<String>,
    /// Player-imported language, independent of the launcher UI and HD Pack.
    pub game_language: Option<String>,
    /// Read and ignored: it turned mods on before they were always on
    /// (kept so older settings files still load).
    pub experimental: Option<bool>,
    /// Discord shows where the player is, with their EXP and BP (default
    /// on; nothing happens without Discord running).
    pub discord: Option<bool>,
    /// RetroAchievements Casual mode, with account unlocks (opt-in).
    pub retroachievements: Option<bool>,
    pub ra_popup_corner: Option<String>,
    pub ra_popup_seconds: Option<i64>,
    /// Accept older settings files. The launcher ignores this field.
    pub deck_mode: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Memcard {
    pub slot1: Option<PathBuf>,
    pub slot2: Option<PathBuf>,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// The settings (loaded on first use; defaults when there is no file).
pub fn get() -> &'static Config {
    CONFIG.get_or_init(|| {
        let mut config = load();
        if crate::recomplauncher::managed() && std::env::var("RECOMPLAUNCHER_MODE").as_deref() == Ok("bigpicture") {
            config.video.fullscreen.get_or_insert(true);
        }
        if let Ok(name) = std::env::var("PE2_LAUNCH_CONTROLLER") {
            config.input.controller = Some(name);
        }
        config
    })
}

/// The settings file in use, or where a new one goes.
pub fn file_path() -> PathBuf {
    crate::paths::settings()
}

fn load() -> Config {
    let path = file_path();
    if !path.is_file() {
        return Config::default();
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("pe2: {}: {err}; using defaults", path.display());
            return Config::default();
        }
    };
    match toml::from_str::<Config>(&text) {
        Ok(mut c) => {
            let base = crate::paths::user_dir();
            let paths = [&mut c.discs.disc1, &mut c.discs.disc2, &mut c.memcard.slot1, &mut c.memcard.slot2];
            for p in paths.into_iter().flatten() {
                if p.is_relative() {
                    *p = base.join(&*p);
                }
            }
            eprintln!("pe2: settings from {}", path.display());
            c
        }
        Err(err) => {
            eprintln!("pe2: {}: {err}; using defaults", path.display());
            if text.lines().any(|l| l.contains('"') && l.contains('\\')) {
                eprintln!(
                    "pe2: hint: inside \"double quotes\" a backslash starts an escape; write Windows paths \
                     in 'single quotes' or with forward slashes (E:/Games/...)"
                );
            }
            Config::default()
        }
    }
}
