//! The launcher: what pe2.exe shows when started without arguments.
//!
//! Setup (on first run, or while a disc is missing) picks the disc images,
//! checking them, the memory cards and a quality; Settings edits every
//! option of pe2.toml (keeping the file's comments); Play runs the game as a
//! child process (`pe2 --play`) and the launcher comes back when it quits.
//! English, Portuguese, French, Spanish, German or Italian.
//!
//! The Shelter cover includes the title. Source builds can fall back to text.
//!
//! A controller works it too: the d-pad or left stick moves between
//! buttons and settings (left and right change a choice), A (Cross)
//! presses or ticks, B (Circle) goes back without saving. The arrow keys,
//! Enter and Esc do the same (outside text fields).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use eframe::egui;
mod controllers;
mod cover;
mod discs;
mod languages;
mod drag;
pub(crate) mod news;
mod pack;
mod ra_ui;
pub(crate) use ra_ui::needs_sign_in;
use pack::PackProgress;
use cover::Art;
use discs::check_disc;

use crate::controls::{BUTTONS, RESERVED_KEYS, key_code, key_label, pad_button, pad_label};
use crate::runtime::memcard;
use crate::recomplauncher::StartupPrompt;

/// The template of a new pe2.toml: the documented example.
const EXAMPLE: &str = include_str!("../../../pe2.example.toml");

/// The window's size, the background's.
const WINDOW: [f32; 2] = [1120.0, 630.0];

/// The game window sizes the launcher offers, in pixels (4:3, the
/// picture's shape), after "auto" (960x720 scaled with the desktop's DPI).
const WINDOW_SIZES: [&str; 6] = ["640x480", "960x720", "1280x960", "1440x1080", "1600x1200", "1920x1440"];

/// Match the green of the Shelter menu.
const JADE: egui::Color32 = egui::Color32::from_rgb(153, 240, 174);

/// The font family of Windows' icon font (Segoe Fluent Icons or Segoe MDL2
/// Assets), when there is one.
const ICON_FAMILY: &str = "icons";

fn accent(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().selection.stroke.color
}

/// What a controller asks of the launcher this frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
}

/// The controller's focus on the Settings, Setup and Controls screens:
/// each interactive item registers itself as it is drawn, in order, and
/// the focused one is outlined, kept in view and gets the controller's
/// presses.
#[derive(Default)]
struct Focus {
    /// The focused item, the items counted last frame and so far this one.
    at: usize,
    count: usize,
    counting: usize,
    /// This frame's presses, for the focused item.
    accept: bool,
    left: bool,
    right: bool,
    /// The focus moved this frame (scroll to it); a move asked for by an
    /// item, for the next frame.
    moved: bool,
    pending: i32,
}

impl Focus {
    /// Starts a frame with the controller's moves.
    fn frame(&mut self, nav: &[Nav]) {
        self.count = self.counting;
        self.counting = 0;
        self.moved = false;
        let mut step = std::mem::take(&mut self.pending);
        step += nav.iter().map(|n| matches!(n, Nav::Down) as i32 - matches!(n, Nav::Up) as i32).sum::<i32>();
        if step != 0 && self.count > 0 {
            self.at = (self.at as i32 + step).clamp(0, self.count as i32 - 1) as usize;
            self.moved = true;
        }
        self.at = self.at.min(self.count.saturating_sub(1));
        self.accept = nav.contains(&Nav::Accept);
        self.left = nav.contains(&Nav::Left);
        self.right = nav.contains(&Nav::Right);
    }

    /// Back to the first item (a new screen).
    fn reset(&mut self) {
        *self = Focus::default();
    }

    /// Registers the next item (drawn as `response`): whether it has the
    /// focus. Left and right move to the neighbouring item unless `choice`
    /// (they change its value then).
    fn item(&mut self, ui: &egui::Ui, response: &egui::Response, choice: bool) -> bool {
        let k = self.counting;
        self.counting += 1;
        if k != self.at {
            return false;
        }
        ui.painter().rect_stroke(
            response.rect.expand(3.0),
            4.0,
            egui::Stroke::new(2.0, accent(ui)),
            egui::StrokeKind::Outside,
        );
        if self.moved {
            response.scroll_to_me(Some(egui::Align::Center));
        }
        if !choice && (self.left || self.right) {
            self.pending = if self.right { 1 } else { -1 };
            self.left = false;
            self.right = false;
        }
        true
    }

    /// A checkbox; A ticks it.
    fn checkbox(&mut self, ui: &mut egui::Ui, value: &mut bool, text: &str, enabled: bool) {
        let response = ui.add_enabled(enabled, egui::Checkbox::new(value, text));
        if self.item(ui, &response, false) && enabled && std::mem::take(&mut self.accept) {
            *value = !*value;
        }
    }

    /// A button: whether it was pressed (clicked, or A while focused).
    fn button(&mut self, ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
        self.press(ui, egui::Button::new(text), enabled)
    }

    fn primary(&mut self, ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
        let ink = egui::Color32::from_rgb(6, 31, 16);
        let button = egui::Button::new(egui::RichText::new(text).color(ink).strong())
            .fill(accent(ui))
            .min_size(egui::vec2(78.0, 30.0));
        self.press(ui, button, enabled)
    }

    fn press(&mut self, ui: &mut egui::Ui, button: egui::Button<'_>, enabled: bool) -> bool {
        let response = ui.add_enabled(enabled, button);
        let pressed = self.item(ui, &response, false) && enabled && std::mem::take(&mut self.accept);
        response.clicked() || pressed
    }

    /// A choice among `options`, shown as "◀ name ▶" after `label`: the
    /// arrows (or left and right, or A for the next) change it.
    fn choice<T: PartialEq + Clone>(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        value: &mut T,
        options: &[(T, String)],
        enabled: bool,
    ) {
        let at = options.iter().position(|(v, _)| v == value).unwrap_or(0);
        let mut to = at;
        let row = ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                if !label.is_empty() {
                    ui.label(label);
                }
                if ui.small_button("◀").clicked() {
                    to = at.checked_sub(1).unwrap_or(options.len() - 1);
                }
                let name = options.get(at).map_or("", |(_, n)| n.as_str());
                // As wide as there is room for, up to 230, with the arrow.
                let width = (ui.available_width() - 48.0).clamp(120.0, 230.0);
                ui.add_sized([width, 20.0], egui::Label::new(egui::RichText::new(name).strong()).truncate());
                if ui.small_button("▶").clicked() {
                    to = (at + 1) % options.len();
                }
            })
            .response
        });
        if self.item(ui, &row.inner, true) && enabled && !options.is_empty() {
            if std::mem::take(&mut self.left) {
                to = at.checked_sub(1).unwrap_or(options.len() - 1);
            }
            if std::mem::take(&mut self.right) || std::mem::take(&mut self.accept) {
                to = (at + 1) % options.len();
            }
        }
        if to != at && enabled {
            *value = options[to].0.clone();
        }
    }
}

impl Focus {
    /// A row of tabs, `value` the one shown: one item, whose left and right
    /// (or A, for the next) change the tab.
    fn tabs(&mut self, ui: &mut egui::Ui, value: &mut usize, names: &[&str]) {
        let mut to = *value;
        let row = ui.horizontal(|ui| {
            for (k, name) in names.iter().enumerate() {
                let text = egui::RichText::new(*name).size(16.0);
                let text = if k == *value { text.color(accent(ui)).strong() } else { text };
                let tab = ui.add(egui::Button::selectable(k == *value, text).min_size(egui::vec2(150.0, 32.0)));
                if tab.clicked() {
                    to = k;
                }
            }
        });
        if self.item(ui, &row.response, true) && !names.is_empty() {
            if std::mem::take(&mut self.left) {
                to = value.checked_sub(1).unwrap_or(names.len() - 1);
            }
            if std::mem::take(&mut self.right) || std::mem::take(&mut self.accept) {
                to = (*value + 1) % names.len();
            }
        }
        *value = to;
    }
}

/// Displays paths inside a portable installation relative to the executable's
/// folder (e.g. `.\memcards`).
fn shown_path(p: &std::path::Path) -> String {
    if crate::paths::is_portable()
        && let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && let Ok(rel) = p.strip_prefix(dir)
    {
        return format!(".{}{}", std::path::MAIN_SEPARATOR, rel.display());
    }
    p.display().to_string()
}

/// Formats a picked path for `pe2.toml`: in portable mode, stores paths under
/// the data folder relatively (with `/`) so moving the folder keeps working.
fn setting_path(p: &std::path::Path) -> String {
    if (crate::paths::is_portable() || crate::recomplauncher::managed())
        && let Ok(rel) = p.strip_prefix(crate::paths::user_dir())
    {
        return rel.display().to_string().replace('\\', "/");
    }
    p.display().to_string()
}

/// Pushes what follows (a screen's Save and Cancel) to the bottom of the
/// panel.
fn to_bottom(ui: &mut egui::Ui) {
    let rest = ui.available_height() - 48.0;
    if rest > 0.0 {
        ui.add_space(rest);
    }
    ui.separator();
}

/// A group of a screen's settings: a framed card with its title in the
/// accent colour, and room between its rows.
fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(title).color(accent(ui)).size(16.0).strong());
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            add(ui);
        });
}

/// The main screen's buttons.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Icon {
    Play,
    Settings,
    Controls,
    Setup,
    PackUpdate,
    LauncherUpdate,
    Exit,
}

impl Icon {
    /// The icon's glyph in Windows' icon font (Play is drawn).
    fn glyph(self) -> char {
        match self {
            Icon::Play => '\u{E768}',
            Icon::Settings => '\u{E713}',
            Icon::Controls => '\u{E7FC}',
            Icon::Setup => '\u{E7F4}',
            Icon::PackUpdate | Icon::LauncherUpdate => '\u{E896}',
            Icon::Exit => '\u{F3B1}',
        }
    }

    /// The icon drawn in lines, about as big as the glyph, where Windows'
    /// icon font is missing (under Wine and Proton).
    fn draw(self, painter: &egui::Painter, c: egui::Pos2, colour: egui::Color32) {
        use egui::{Rect, Stroke, StrokeKind, pos2, vec2};
        let line = Stroke::new(1.8, colour);
        let p = |x: f32, y: f32| pos2(c.x + x, c.y + y);
        match self {
            Icon::Play => {}
            // A gear: a ring, its eight teeth and its hole.
            Icon::Settings => {
                painter.circle_stroke(c, 7.0, line);
                painter.circle_stroke(c, 2.5, line);
                for k in 0..8 {
                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                    let d = vec2(a.cos(), a.sin());
                    painter.line_segment([c + d * 7.0, c + d * 10.5], Stroke::new(3.0, colour));
                }
            }
            // A controller: its body, a d-pad and two buttons.
            Icon::Controls => {
                painter.rect_stroke(Rect::from_center_size(c, vec2(24.0, 14.0)), 7.0, line, StrokeKind::Middle);
                painter.line_segment([p(-9.5, 0.0), p(-3.5, 0.0)], line);
                painter.line_segment([p(-6.5, -3.0), p(-6.5, 3.0)], line);
                painter.circle_filled(p(4.5, 1.5), 1.6, colour);
                painter.circle_filled(p(7.5, -1.5), 1.6, colour);
            }
            // A monitor on its stand.
            Icon::Setup => {
                painter.rect_stroke(
                    Rect::from_center_size(p(0.0, -2.5), vec2(22.0, 14.0)),
                    1.5,
                    line,
                    StrokeKind::Middle,
                );
                painter.line_segment([p(0.0, 4.5), p(0.0, 8.0)], line);
                painter.line_segment([p(-5.0, 8.5), p(5.0, 8.5)], line);
            }
            Icon::PackUpdate | Icon::LauncherUpdate => {
                painter.line_segment([p(0., -9.), p(0., 5.)], line);
                painter.line(vec![p(-6., -1.), p(0., 5.), p(6., -1.)], line);
                painter.line_segment([p(-9., 9.), p(9., 9.)], line);
            }
            // A door, and an arrow going out of it.
            Icon::Exit => {
                painter.line(
                    vec![p(1.0, -5.0), p(1.0, -9.0), p(-9.0, -9.0), p(-9.0, 9.0), p(1.0, 9.0), p(1.0, 5.0)],
                    line,
                );
                painter.line_segment([p(-3.0, 0.0), p(10.0, 0.0)], line);
                painter.line(vec![p(6.0, -4.0), p(10.0, 0.0), p(6.0, 4.0)], line);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    En,
    Pt,
    Fr,
    Es,
    De,
    It,
    Zh,
}

/// The launcher's languages: each, its code in pe2.toml, its name, and the
/// translations of its English texts (res/lang/launcher/<code>.toml) when
/// not given beside the English.
const LANGS: [(Lang, &str, &str, &str); 7] = [
    (Lang::En, "en", "English", ""),
    (Lang::Pt, "pt", "Português", ""),
    (Lang::Fr, "fr", "Français", include_str!("../res/lang/launcher/fr.toml")),
    (Lang::Es, "es", "Español", include_str!("../res/lang/launcher/es.toml")),
    (Lang::De, "de", "Deutsch", include_str!("../res/lang/launcher/de.toml")),
    (Lang::It, "it", "Italiano", include_str!("../res/lang/launcher/it.toml")),
    (Lang::Zh, "zh", "简体中文", include_str!("../res/lang/launcher/zh.toml")),
];

impl Lang {
    fn from_code(code: Option<&str>) -> Lang {
        LANGS.iter().find(|l| Some(l.1) == code).map_or(Lang::En, |l| l.0)
    }

    fn index(self) -> usize {
        LANGS.iter().position(|l| l.0 == self).unwrap_or(0)
    }

    fn code(self) -> &'static str {
        LANGS[self.index()].1
    }

    /// The text in this language.
    fn t(self, en: &'static str, pt: &'static str) -> &'static str {
        match self {
            Lang::En => en,
            Lang::Pt => pt,
            _ => translations()[self.index()].get(en).map_or(en, String::as_str),
        }
    }
}

/// Each of LANGS' translations of the launcher's English texts, read once.
fn translations() -> &'static [HashMap<String, String>] {
    static READ: OnceLock<Vec<HashMap<String, String>>> = OnceLock::new();
    READ.get_or_init(|| {
        LANGS
            .iter()
            .map(|l| toml::from_str(l.3).map_err(|e| eprintln!("pe2: launcher: {}: {e}", l.1)).unwrap_or_default())
            .collect()
    })
}

/// The [gameplay] options (quality of life): each key,
/// and its label in English and Portuguese, in GAMEPLAY_CARDS' groups.
const GAMEPLAY: [(&str, &str, &str); 12] = [
    ("fast_camera_changes", "Fast camera changes", "Troca de câmera rápida"),
    ("fast_doors", "Fast doors", "Portas rápidas"),
    ("instant_text", "Instant text", "Texto instantâneo"),
    ("skip_intro", "Skip the intro", "Pular a introdução"),
    ("classic_save_list", "Classic save list", "Lista de saves clássica"),
    ("skip_victory_reload", "Skip post-battle reload animation", "Pular animação de recarga após a batalha"),
    ("unlock_all_modes", "Unlock all game modes", "Desbloquear todos os modos"),
    ("unified_boxes", "Unified item boxes", "Baús unificados"),
    ("bigger_inventory", "Bigger inventory (30)", "Inventário maior (30)"),
    ("full_to_box", "Full inventory to the box", "Inventário cheio vai pro baú"),
    ("stack_items", "Stack identical items", "Empilhar itens iguais"),
    ("save_anywhere", "Save Anywhere", "Salvar em qualquer lugar"),
];

/// GAMEPLAY's groups: a title (English, Portuguese) and how many options.
const GAMEPLAY_CARDS: [(&str, &str, usize); 2] =
    [("Gameplay", "Jogabilidade", 7), ("Cheats", "Trapaças", 5)];

/// Additional rows in the Cheats card use [cheats], unlike the inventory
/// and save options that retain their original [gameplay] keys.
const CHEAT_FLAGS: [(&str, &str, &str); 5] = [
    ("always_critical", "Always critical", "Sempre crítico"),
    ("infinite_hp", "Infinite HP", "HP infinito"),
    ("one_hit_kill", "One-hit kills", "Mata com um golpe"),
    ("infinite_mp", "Infinite MP", "MP infinito"),
    ("infinite_ammo", "Infinite ammo", "Munição infinita"),
];
const REWARDS: [(&str, &str); 2] = [("exp_multiplier", "EXP"), ("bp_multiplier", "BP")];

fn reward_multiplier(doc: &toml_edit::DocumentMut, key: &str) -> i64 {
    let raw = doc.get("cheats").and_then(|t| t.get(key)).and_then(|v| v.as_integer()).unwrap_or(1);
    // The game's settings parser selects the nearest available choice.
    crate::settings::cheat_multipliers().map(|(n, _)| n).min_by_key(|n| n.abs_diff(raw)).unwrap_or(1)
}

/// pe2.toml's options, as the launcher edits them.
#[derive(Clone)]
struct Settings {
    language: Lang,
    game_language: String,
    confirm_exit: bool,
    /// [general] discord: the Discord presence.
    discord: bool,
    retroachievements: bool,
    ra_popup_corner: String,
    ra_popup_seconds: i64,
    discs: [String; 2],
    scale: i64,
    subpixel: bool,
    perspective: bool,
    bilinear: bool,
    smooth_backgrounds: bool,
    interpolation: bool,
    crt: bool,
    integer_scaling: bool,
    aspect_ratio: &'static str,
    stretch_widescreen: bool,
    original_presentation: bool,
    /// [video] hd_fonts.
    hd_fonts: bool,
    /// [video] graphics_api: "auto", "vulkan" or "opengl".
    graphics_api: String,
    /// [video] window_size: "auto" or "<width>x<height>" in pixels.
    window_size: String,
    /// [audio] volume, 0-100 in steps of 10.
    volume: i64,
    fullscreen: bool,
    hide_cursor: bool,
    /// Empty entries use their own default card in memcards/ (paths.rs).
    cards: [String; 2],
    /// Player 1's controller by name; empty: the one last used.
    controller: String,
    vibration: bool,
    /// [input] trigger_press, 15-95 percent.
    trigger_press: i64,
    /// [input] stick_walk and stick_run, percent; 0: the game's own.
    stick_walk: i64,
    stick_run: i64,
    /// Camera-relative movement ([input] movement = "modern"), and the
    /// tank movement's quick turn.
    modern: bool,
    quick_turn: bool,
    /// Key and controller button names, in controls::BUTTONS order.
    keys: [String; 16],
    pads: [String; 16],
    /// [gameplay], in GAMEPLAY order.
    gameplay: [bool; GAMEPLAY.len()],
    cheat_flags: [bool; CHEAT_FLAGS.len()],
    rewards: [i64; REWARDS.len()],
}

/// The choices of a setting in percent: `values`, the one it has now (which
/// may be one set by hand in pe2.toml), and `original` for 0.
fn percents(values: &[i64], now: i64, original: Option<&str>) -> Vec<(i64, String)> {
    let mut all = values.to_vec();
    all.extend([now].into_iter().chain(original.map(|_| 0)));
    all.sort();
    all.dedup();
    all.iter().map(|&v| (v, original.filter(|_| v == 0).map_or_else(|| format!("{v}%"), str::to_string))).collect()
}

impl Settings {
    fn load(doc: &toml_edit::DocumentMut) -> Settings {
        let get = |table: &str, key: &str| doc.get(table).and_then(|t| t.get(key));
        let text = |table: &str, key: &str| get(table, key).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let flag = |table: &str, key: &str, default: bool| get(table, key).and_then(|v| v.as_bool()).unwrap_or(default);
        let enhancement = |section, key| flag(section, key, crate::settings::default_flag(section, key));
        Settings {
            language: Lang::from_code(get("general", "language").and_then(|v| v.as_str())),
            game_language: get("general", "game_language").and_then(|v| v.as_str()).unwrap_or("en").to_owned(),
            confirm_exit: flag("general", "confirm_exit", true),
            discord: flag("general", "discord", true),
            retroachievements: flag("general", "retroachievements", false),
            ra_popup_corner: match get("general", "ra_popup_corner").and_then(|v| v.as_str()) {
                Some(corner @ ("top-left" | "bottom-left" | "bottom-right")) => corner.to_owned(),
                _ => "top-right".into(),
            },
            ra_popup_seconds: match get("general", "ra_popup_seconds").and_then(|v| v.as_integer()) {
                Some(seconds @ (3 | 6 | 9)) => seconds,
                _ => 6,
            },
            discs: [text("discs", "disc1"), text("discs", "disc2")],
            scale: get("video", "scale").and_then(|v| v.as_integer()).unwrap_or(1).clamp(1, 8),
            subpixel: flag("video", "subpixel", true),
            perspective: flag("video", "perspective", true),
            bilinear: get("video", "texture_filter").and_then(|v| v.as_str()) == Some("bilinear"),
            smooth_backgrounds: get("video", "background_filter").and_then(|v| v.as_str()) == Some("bicubic"),
            interpolation: enhancement("video", "frame_interpolation"),
            crt: flag("video", "crt", false),
            integer_scaling: flag("video", "integer_scaling", false),
            aspect_ratio: crate::settings::aspect_ratio(
                get("video", "aspect_ratio").and_then(|v| v.as_str()),
                get("video", "widescreen").and_then(|v| v.as_bool()),
            ),
            stretch_widescreen: flag("video", "stretch_widescreen", false),
            original_presentation: flag("video", "original_presentation", !flag("mods", "enabled", true)),
            hd_fonts: flag("video", "hd_fonts", true),
            graphics_api: get("video", "graphics_api")
                .and_then(|v| v.as_str())
                .filter(|n| crate::gfx::APIS.iter().any(|(a, _)| a == n))
                .unwrap_or("auto")
                .to_string(),
            window_size: get("video", "window_size")
                .and_then(|v| v.as_str())
                .and_then(crate::video::parse_size)
                .map_or_else(|| "auto".to_string(), |(w, h)| format!("{w}x{h}")),
            volume: get("audio", "volume").and_then(|v| v.as_integer()).unwrap_or(100).clamp(0, 100) / 10 * 10,
            fullscreen: flag("video", "fullscreen", false),
            hide_cursor: flag("video", "hide_cursor", true),
            cards: [text("memcard", "slot1"), text("memcard", "slot2")],
            controller: get("input", "controller")
                .and_then(|v| v.as_str())
                .filter(|n| *n != "auto")
                .map(crate::dualsense::controller_name)
                .unwrap_or("")
                .to_string(),
            vibration: flag("input", "vibration", true),
            trigger_press: get("input", "trigger_press")
                .and_then(|v| v.as_integer())
                .unwrap_or(crate::gamepad::TRIGGER_PRESS)
                .clamp(15, 95),
            stick_walk: get("input", "stick_walk").and_then(|v| v.as_integer()).unwrap_or(0).clamp(0, 60),
            stick_run: get("input", "stick_run").and_then(|v| v.as_integer()).unwrap_or(0).clamp(0, 95),
            modern: get("input", "movement").and_then(|v| v.as_str()) == Some("modern"),
            quick_turn: flag("input", "quick_turn", true),
            keys: std::array::from_fn(|i| {
                let b = &BUTTONS[i];
                doc.get("input")
                    .and_then(|t| t.get("keyboard"))
                    .and_then(|t| t.get(b.name))
                    .and_then(|v| v.as_str())
                    .unwrap_or(b.key)
                    .to_string()
            }),
            pads: std::array::from_fn(|i| {
                let b = &BUTTONS[i];
                doc.get("input")
                    .and_then(|t| t.get("gamepad"))
                    .and_then(|t| t.get(b.name))
                    .and_then(|v| v.as_str())
                    .unwrap_or(b.pad)
                    .to_string()
            }),
            gameplay: std::array::from_fn(|i| match GAMEPLAY[i].0 {
                // Launcher-only options have no in-game settings row to supply the default.
                key @ "unlock_all_modes" => flag("gameplay", key, false),
                key => enhancement("gameplay", key),
            }),
            cheat_flags: std::array::from_fn(|i| enhancement("cheats", CHEAT_FLAGS[i].0)),
            rewards: REWARDS.map(|(key, _)| reward_multiplier(doc, key)),
        }
    }

    /// Validate both slots before creating anything. Leaving the setup step
    /// only checks paths, so going back or cancelling never creates cards.
    fn prepare_cards(&self, root: &Path, create: bool) -> Result<(), String> {
        let mut missing = Vec::new();
        for (i, card) in self.cards.iter().enumerate() {
            let card = card.trim();
            let path = if card.is_empty() { memcard::default_path(root, i) } else { root.join(card) };
            if crate::recomplauncher::managed() && !crate::recomplauncher::local_card(root, &path) {
                return Err("Copy the card to recompdata/memcards and choose it there.".into());
            }
            if card.is_empty() && !path.try_exists().map_err(|e| format!("{}: {e}", path.display()))? {
                missing.push(path);
            } else {
                memcard::check_image(&path).map_err(|e| format!("Slot {} ({}): {e}", i + 1, path.display()))?;
            }
        }
        if create {
            for path in missing {
                memcard::create_default(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        Ok(())
    }

    /// Writes the options into `doc`, keeping everything else in it.
    fn store(&self, doc: &mut toml_edit::DocumentMut) {
        use toml_edit::value;
        doc["general"]["language"] = value(self.language.code());
        if self.game_language == "en" {
            if let Some(general) = doc["general"].as_table_like_mut() { general.remove("game_language"); }
        } else {
            doc["general"]["game_language"] = value(&self.game_language);
        }
        doc["general"]["confirm_exit"] = value(self.confirm_exit);
        doc["general"]["discord"] = value(self.discord);
        doc["general"]["retroachievements"] = value(self.retroachievements);
        doc["general"]["ra_popup_corner"] = value(self.ra_popup_corner.as_str());
        doc["general"]["ra_popup_seconds"] = value(self.ra_popup_seconds);
        let mut path = |table: &str, key: &str, text: &str| {
            if text.trim().is_empty() {
                if let Some(t) = doc.get_mut(table).and_then(|t| t.as_table_like_mut()) {
                    t.remove(key);
                }
            } else {
                doc[table][key] = value(text.trim());
            }
        };
        path("discs", "disc1", &self.discs[0]);
        path("discs", "disc2", &self.discs[1]);
        path("memcard", "slot1", &self.cards[0]);
        path("memcard", "slot2", &self.cards[1]);
        doc["video"]["scale"] = value(self.scale);
        doc["video"]["subpixel"] = value(self.subpixel);
        doc["video"]["perspective"] = value(self.perspective);
        doc["video"]["texture_filter"] = value(if self.bilinear { "bilinear" } else { "nearest" });
        doc["video"]["background_filter"] = value(if self.smooth_backgrounds { "bicubic" } else { "nearest" });
        doc["video"]["frame_interpolation"] = value(self.interpolation);
        doc["video"]["crt"] = value(self.crt);
        doc["video"]["integer_scaling"] = value(self.integer_scaling);
        crate::settings::save_aspect_ratio(doc, self.aspect_ratio);
        doc["video"]["stretch_widescreen"] = value(self.stretch_widescreen);
        doc["video"]["original_presentation"] = value(self.original_presentation);
        doc["video"].as_table_like_mut().unwrap().remove("original_maps");
        doc["video"]["hd_fonts"] = value(self.hd_fonts);
        doc["video"]["graphics_api"] = value(self.graphics_api.as_str());
        doc["video"]["window_size"] = value(self.window_size.as_str());
        if !doc.contains_table("audio") {
            doc["audio"] = toml_edit::table();
        }
        doc["audio"]["volume"] = value(self.volume);
        doc["video"]["fullscreen"] = value(self.fullscreen);
        doc["video"]["hide_cursor"] = value(self.hide_cursor);
        doc["input"]["controller"] = value(if self.controller.is_empty() { "auto" } else { self.controller.as_str() });
        doc["input"]["vibration"] = value(self.vibration);
        doc["input"]["trigger_press"] = value(self.trigger_press);
        doc["input"]["stick_walk"] = value(self.stick_walk);
        doc["input"]["stick_run"] = value(self.stick_run);
        doc["input"]["movement"] = value(if self.modern { "modern" } else { "tank" });
        doc["input"]["quick_turn"] = value(self.quick_turn);
        for (i, b) in BUTTONS.iter().enumerate() {
            doc["input"]["keyboard"][b.name] = value(self.keys[i].as_str());
            doc["input"]["gamepad"][b.name] = value(self.pads[i].as_str());
        }
        if !doc.contains_table("gameplay") {
            doc["gameplay"] = toml_edit::table();
        }
        for (i, (key, _, _)) in GAMEPLAY.iter().enumerate() {
            doc["gameplay"][key] = value(self.gameplay[i]);
        }
        if !doc.contains_key("cheats") {
            doc["cheats"] = toml_edit::table();
        }
        for ((key, _, _), enabled) in CHEAT_FLAGS.into_iter().zip(self.cheat_flags) {
            doc["cheats"][key] = value(enabled);
        }
        for ((key, _), multiplier) in REWARDS.into_iter().zip(self.rewards) {
            // Preserve hand-edited values if the player changed an unrelated option.
            if reward_multiplier(doc, key) != multiplier {
                doc["cheats"][key] = value(multiplier);
            }
        }
    }
}

/// Quiver can import a local program without catalog disc mappings.
/// If a saved disc was moved or swapped, take the player back to Setup.
pub(crate) fn saved_pair() -> Option<[PathBuf; 2]> {
    let discs = &crate::config::get().discs;
    let pair = [discs.disc1.as_ref()?, discs.disc2.as_ref()?];
    for (index, path) in pair.iter().enumerate() {
        check_disc(path.to_str()?, index, Lang::En).1.ok()?;
    }
    Some(pair.map(PathBuf::clone))
}

fn disc_boot_name(path: &Path) -> Result<String, String> {
    let mut image = crate::disc::open(path).map_err(|e| e.to_string())?;
    let (name, _) = crate::disc::iso9660::boot_executable(image.as_mut()).map_err(|e| e.to_string())?;
    Ok(name)
}

/// Optional portable setup. Never guess by filename or search the user's
/// library. Ignore BIN tracks, which belong to their CUE sheet.
fn discover_pair(root: &Path, identify: impl Fn(&Path) -> Option<usize>) -> Option<[String; 2]> {
    let mut candidates = Vec::new();
    for entry in std::fs::read_dir(root.join("discs")).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("chd") || e.eq_ignore_ascii_case("cue"))
            && entry.file_type().ok()?.is_file()
        {
            candidates.push(path);
            if candidates.len() > 2 {
                return None;
            }
        }
    }
    if candidates.len() != 2 {
        return None;
    }
    let mut pair = [None, None];
    for path in candidates {
        let index = identify(&path)?;
        *pair.get_mut(index)? = Some(format!("discs/{}", path.file_name()?.to_str()?));
    }
    let [first, second] = pair;
    Some([first?, second?])
}

#[derive(Clone, Copy)]
enum FileRow {
    Disc(usize),
    Card(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    /// The first-run setup, at a step.
    Setup(u8),
    PackUpdate,
    GraphicsDownload,
    PackOffer,
    SignIn,
    Settings,
    Controls,
}

type InstallJob = Arc<std::sync::Mutex<Option<Result<String, String>>>>;

struct Launcher {
    startup_result: Arc<std::sync::atomic::AtomicU8>,
    game_tx: std::sync::mpsc::Sender<std::process::Child>,
    drag_window: Option<isize>,
    file: PathBuf,
    doc: toml_edit::DocumentMut,
    saved: Settings,
    /// What Settings or Setup edits, until saved.
    edit: Settings,
    screen: Screen,
    /// Whether each disc can be played (US only), and what each one is.
    checks: [Option<Result<(), String>>; 2],
    found: [discs::Found; 2],
    running: Arc<AtomicBool>,
    message: Option<String>,
    /// Controls: the controller tab is shown (else the keyboard's), and the
    /// button waiting for a key or controller button (controller, index).
    pad_tab: bool,
    capture: Option<(bool, usize)>,
    /// Settings: the tab shown (general, graphics, discs and cards).
    settings_tab: usize,
    languages: languages::Languages,
    ra_account: ra_ui::Account,
    setup_tab: usize,
    controllers: controllers::Controllers,
    art: Option<Art>,
    /// Windows' icon font was found.
    icons: bool,
    /// The CJK font: not loaded yet (None), loaded, or not found. Loaded
    /// only once Simplified Chinese is chosen (it is large).
    cjk: Option<bool>,
    /// PE2_LAUNCHER_SHOT: frames drawn, to take the picture once settled.
    frames: u32,
    /// The game was started and has no window yet; why it could not start.
    starting: Arc<AtomicBool>,
    launch_error: Arc<std::sync::Mutex<Option<String>>>,
    /// This frame's controller moves, the controller button pressed (for
    /// the Controls screen), and the left stick's last direction (x, y).
    nav: Vec<Nav>,
    pad_pressed: Option<String>,
    stick: [i8; 2],
    /// The main screen's chosen button, and the other screens' focus.
    menu_focus: usize,
    focus: Focus,
    install_job: Option<InstallJob>,
    hd_progress: Option<PackProgress>,
    update_check: Option<std::sync::mpsc::Receiver<crate::pack_store::Release>>,
    launcher_check: Option<std::sync::mpsc::Receiver<crate::launcher_update::Offer>>,
    launcher_offer: Option<crate::launcher_update::Offer>,
    launcher_job: Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>,
    pack_update: Option<crate::pack_store::Release>,
    saved_disc_ready: bool,
    hd_installed: bool,
    hd_version: String,
    saved_download: u64,
    install_status: Option<Result<String, String>>,
    news: news::Updates,
    news_only: bool,
}

/// The pe2.toml name of a key egui reports ("A" -> "KeyA", "Num1" ->
/// "Digit1"), when a button can be mapped to it.
fn egui_key_name(key: egui::Key) -> Option<String> {
    let name = format!("{key:?}");
    let name = match name.as_str() {
        n if n.len() == 1 && n.as_bytes()[0].is_ascii_uppercase() => format!("Key{n}"),
        n if n.starts_with("Num") && n.len() == 4 => format!("Digit{}", &n[3..]),
        "Equals" => "Equal".into(),
        "Backtick" => "Backquote".into(),
        "OpenBracket" => "BracketLeft".into(),
        "CloseBracket" => "BracketRight".into(),
        n => n.to_string(),
    };
    key_code(&name).map(|_| name)
}

fn start_screen(disc_one: bool, both_discs: bool, needs_both: bool) -> Screen {
    if !disc_one {
        Screen::Setup(0)
    } else if needs_both && !both_discs {
        Screen::Setup(1)
    } else {
        Screen::Main
    }
}

// Write beside the destination so a failed write can't truncate an existing profile.
pub(crate) fn replace_text(path: &Path, text: &str) -> std::io::Result<()> {
    use std::{fs, io::Write};
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = file.write_all(text.as_bytes());
    drop(file);
    let result = result.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

// Original finishes on Graphics. An explicit Download still opens the fifth page.
fn setup_steps(step: u8, original: bool) -> u8 {
    if original && step < 4 { 4 } else { 5 }
}

impl Launcher {
    fn new(
        art: Option<Art>,
        icons: bool,
        discs: Option<[PathBuf; 2]>,
        prompt: Option<StartupPrompt>,
        startup_result: Arc<std::sync::atomic::AtomicU8>,
        game_tx: std::sync::mpsc::Sender<std::process::Child>,
    ) -> Launcher {
        let file = crate::config::file_path();
        let doc = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| t.parse::<toml_edit::DocumentMut>().ok())
            .unwrap_or_else(|| EXAMPLE.parse().expect("pe2.example.toml parses"));
        let mut saved = Settings::load(&doc);
        if let Some(discs) = discs {
            saved.discs = discs.map(|path| path.to_string_lossy().into_owned());
        }
        let offering = prompt.is_some();
        let sign_in = matches!(prompt, Some(StartupPrompt::SignIn));
        let news_only = matches!(prompt, Some(StartupPrompt::News));
        let hd_installed = crate::pack_store::installed();
        let hd_version = crate::pack_store::installed_version();
        let news = news::Updates::load(hd_installed.then_some(hd_version.as_str()), saved.language);
        let pack_update = match prompt {
            Some(StartupPrompt::Update(release)) => Some(release),
            _ => None,
        };
        let mut launcher = Launcher {
            startup_result,
            game_tx,
            drag_window: None,
            file,
            doc,
            edit: saved.clone(),
            controllers: controllers::Controllers::new(&saved.controller),
            saved,
            screen: Screen::Main,
            checks: [None, None],
            found: [None; 2],
            running: Arc::new(AtomicBool::new(false)),
            message: None,
            pad_tab: false,
            settings_tab: 0,
            languages: languages::Languages::default(),
            ra_account: ra_ui::Account::default(),
            setup_tab: 0,
            capture: None,
            art,
            icons,
            cjk: None,
            frames: 0,
            starting: Arc::new(AtomicBool::new(false)),
            launch_error: Arc::new(std::sync::Mutex::new(None)),
            nav: Vec::new(),
            pad_pressed: None,
            stick: [0; 2],
            menu_focus: 0,
            focus: Focus::default(),
            install_job: None,
            hd_progress: None,
            update_check: if offering || std::env::var_os("PE2_LAUNCHER_SHOT").is_some() {
                None
            } else {
                crate::pack_store::check_installed()
            },
            launcher_check: crate::launcher_update::check(),
            launcher_offer: None,
            launcher_job: None,
            saved_download: crate::pack_store::saved_bytes(pack_update.as_ref()),
            pack_update,
            saved_disc_ready: false,
            hd_installed,
            hd_version,
            news,
            news_only,
            install_status: None,
        };
        launcher.recheck();
        launcher.screen = if sign_in {
            Screen::SignIn
        } else if offering {
            Screen::PackOffer
        } else {
            // A wrong second disc needs Setup too, though none at all does not.
            let needs_both = crate::recomplauncher::managed() || !launcher.edit.discs[1].trim().is_empty();
            start_screen(matches!(launcher.checks[0], Some(Ok(()))), launcher.both_discs_ready(), needs_both)
        };
        launcher.prefill_discs();
        launcher
    }

    // Keep Setup open, with the detected pair still unsaved, so the
    // player can review it and choose graphics before finishing.
    fn prefill_discs(&mut self) {
        if matches!(self.screen, Screen::Setup(0))
            && !crate::recomplauncher::managed()
            && self.edit.discs.iter().all(|d| d.trim().is_empty())
            && let Some(pair) = discover_pair(crate::paths::user_dir(), |path| {
                crate::disc::iso9660::pe2_disc(&disc_boot_name(path).ok()?)
            })
        {
            self.edit.discs = pair;
            self.recheck();
        }
    }

    /// A controller button pressed: the Controls screen's catch, and a
    /// move for the buttons that navigate.
    fn pad_nav(&mut self, b: gilrs::Button) {
        self.pad_pressed = Some(format!("{b:?}"));
        let nav = match b {
            gilrs::Button::DPadUp => Some(Nav::Up),
            gilrs::Button::DPadDown => Some(Nav::Down),
            gilrs::Button::DPadLeft => Some(Nav::Left),
            gilrs::Button::DPadRight => Some(Nav::Right),
            gilrs::Button::South => Some(Nav::Accept),
            gilrs::Button::East => Some(Nav::Back),
            _ => None,
        };
        self.nav.extend(nav);
    }

    /// The left stick (k: 0 = x, 1 = y): a move each time it is pushed past
    /// half way.
    fn stick_nav(&mut self, k: usize, v: f32) {
        let dir = if v > 0.6 {
            1
        } else if v < -0.6 {
            -1
        } else if v.abs() < 0.3 {
            0
        } else {
            self.stick[k]
        };
        if dir != self.stick[k] && dir != 0 {
            self.nav.push(match (k, dir) {
                (0, 1) => Nav::Right,
                (0, _) => Nav::Left,
                (_, 1) => Nav::Up,
                _ => Nav::Down,
            });
        }
        self.stick[k] = dir;
    }

    fn lang(&self) -> Lang {
        self.edit.language
    }

    fn recheck(&mut self) {
        let lang = self.lang();
        for (d, path) in self.edit.discs.iter().enumerate() {
            let (found, check) = check_disc(path, d, lang);
            self.found[d] = found;
            self.checks[d] = Some(check);
        }
        if self.edit.discs == self.saved.discs {
            self.saved_disc_ready = self.required_discs_ready();
        }
    }

    fn save(&mut self) {
        if (matches!(self.screen, Screen::Setup(_)) || self.edit.cards != self.saved.cards)
            && let Err(e) = self.edit.prepare_cards(crate::paths::user_dir(), true)
        {
            self.message = Some(e);
            return;
        }
        self.edit.store(&mut self.doc);
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::fs::write(&self.file, self.doc.to_string()) {
            Ok(()) => {
                if self.screen == Screen::Controls {
                    self.controllers.commit();
                }
                self.saved = self.edit.clone();
                self.saved_disc_ready = self.required_discs_ready();
                self.message = None;
            }
            Err(e) => self.message = Some(format!("{}: {e}", self.file.display())),
        }
    }

    /// Runs the game as a child process. Starting it, and waiting for its
    /// window, happen on a thread of their own, so the launcher keeps
    /// drawing ("Starting the game..."); once the game's window shows, the
    /// launcher closes. It stays only if the game quits before that, to
    /// show what went wrong.
    fn play(&mut self, ctx: &egui::Context, window: Option<isize>) {
        crate::dualsense::rumble::cancel_test();
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(e) => {
                self.message = Some(e.to_string());
                return;
            }
        };
        let mut command = std::process::Command::new(exe);
        // Easy Setup supplies both paths without writing the player's TOML.
        if crate::recomplauncher::managed() && self.saved.discs.iter().all(|p| !p.trim().is_empty()) {
            command.args(self.saved.discs.iter().map(|p| crate::paths::user_dir().join(p.trim())));
        } else {
            command.arg("--play");
        }
        // The user can start playing without ever opening Controls or saving settings.
        // Pass this session's selection directly, including the temporary fallback.
        command.env("PE2_LAUNCH_CONTROLLER", &self.controllers.active);
        if !crate::has_console() {
            // Without one to share, a console program would get a new
            // console window; and the standard handles left by the console
            // the launcher let go are not valid to pass on. The game's log
            // goes to logs/pe2.log in the data folder.
            use std::os::windows::process::CommandExt;
            use std::process::Stdio;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null());
            match crate::paths::new_log().ok() {
                Some(file) => command.stderr(file),
                None => command.stderr(Stdio::null()),
            };
        }
        self.message = None;
        self.running.store(true, Ordering::SeqCst);
        self.starting.store(true, Ordering::SeqCst);
        let (running, starting, error, ctx) =
            (self.running.clone(), self.starting.clone(), self.launch_error.clone(), ctx.clone());
        // A Steam shortcut may track the original process. Keep it alive
        // without changing standalone storage, arguments or update policy.
        let tracked_game = (crate::recomplauncher::managed() || crate::wine_version().is_some())
            .then(|| self.game_tx.clone());
        std::thread::spawn(move || {
            let mut child = match command.spawn() {
                Ok(c) => c,
                Err(e) => {
                    *error.lock().unwrap() = Some(e.to_string());
                    starting.store(false, Ordering::SeqCst);
                    running.store(false, Ordering::SeqCst);
                    ctx.request_repaint();
                    return;
                }
            };
            // Until the game shows its window (or quits first).
            let since = std::time::Instant::now();
            while !has_window(child.id()) && since.elapsed() < std::time::Duration::from_secs(30) {
                if child.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            starting.store(false, Ordering::SeqCst);
            if child.try_wait().ok().flatten().is_none() {
                if let Some(tx) = tracked_game {
                    // The library tracks the original process for playtime and save backups.
                    // Dispose of the launcher UI and its input devices before waiting.
                    let _ = tx.send(child);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                // The game runs on its own; it changes pe2.toml itself
                // (its Options), which a launcher left open would undo.
                std::process::exit(0);
            }
            running.store(false, Ordering::SeqCst);
            show_window(window, true);
            ctx.request_repaint();
        });
    }

    fn menu_button(
        &self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        icon: Icon,
        label: &str,
        enabled: bool,
        chosen: bool,
    ) -> egui::Response {
        use egui::{Color32, FontFamily, FontId, Stroke, pos2, vec2};
        let response = ui.allocate_rect(rect, if enabled { egui::Sense::click() } else { egui::Sense::hover() });
        let lit = enabled && chosen;
        let p = ui.painter();
        let accent = JADE;
        let mut text = Color32::from_rgb(226, 229, 218);
        if lit {
            let fill = Color32::from_rgba_unmultiplied(123, 236, 154, 65);
            cover::gradient(p, rect, fill, Color32::TRANSPARENT, false);
            p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(3.0, rect.height())), 0.0, accent);
            let tip = pos2(rect.right() - 28.0, rect.center().y);
            let stroke = Stroke::new(2.0, text);
            for dy in [-6.0, 6.0] {
                p.line_segment([tip, tip + vec2(-5.0, dy)], stroke);
            }
            text = Color32::WHITE;
        } else if !enabled {
            text = text.gamma_multiply(0.55);
        }
        if matches!(icon, Icon::PackUpdate | Icon::LauncherUpdate) && enabled && !lit {
            text = JADE;
        }
        let center = pos2(rect.left() + 36.0, rect.center().y);
        let ink = if lit { accent } else { text };
        match icon {
            Icon::Play => {
                p.add(egui::Shape::convex_polygon(
                    vec![center + vec2(-7., -10.), center + vec2(10., 0.), center + vec2(-7., 10.)],
                    ink,
                    Stroke::NONE,
                ));
            }
            _ if self.icons => {
                p.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    icon.glyph(),
                    FontId::new(21.0, FontFamily::Name(ICON_FAMILY.into())),
                    ink,
                );
            }
            _ => icon.draw(p, center, ink),
        }
        let mut size = 22.;
        if matches!(icon, Icon::PackUpdate | Icon::LauncherUpdate) {
            let width = p.layout_no_wrap(label.to_owned(), FontId::proportional(size), text).size().x;
            size *= ((rect.width() - 109.) / width).min(1.);
        }
        p.text(pos2(rect.left() + 69., center.y), egui::Align2::LEFT_CENTER, label, FontId::proportional(size), text);
        response
    }

    fn main_screen(&mut self, ui: &mut egui::Ui, window: Option<isize>) {
        use egui::{Align2, Color32, FontId, Rect, pos2, vec2};
        let lang = self.lang();
        let ready = self.required_discs_ready();
        let running = self.running.load(Ordering::SeqCst);
        let full = ui.max_rect();
        let ink = Color32::from_rgb(217, 225, 217);
        let x = full.left() + full.width() * if self.art.is_some() { 0.186 } else { 0.5 };
        let top = full.top() + full.height() * 0.50;
        if self.art.is_none() {
            ui.painter().text(
                pos2(x, full.top() + full.height() * 0.21),
                Align2::CENTER_CENTER,
                "Parasite Eve II:\nDivergent Evolution",
                FontId::proportional(32.),
                ink,
            );
        }
        let mut buttons = vec![
            (Icon::Play, lang.t("Play", "Jogar"), ready && !running),
            (Icon::Settings, lang.t("Settings", "Configurações"), !running),
            (Icon::Controls, lang.t("Controls", "Controles"), !running),
            (Icon::Setup, lang.t("Setup", "Configuração inicial"), !running),
        ];
        let update_label;
        if let Some(pack) = &self.pack_update {
            let label = if self.saved_download > 0 {
                lang.t("Resume update", "Retomar atualização")
            } else {
                lang.t("Update pack", "Atualizar pacote")
            };
            update_label = format!("{label}  ·  {}", pack.version());
            buttons.push((Icon::PackUpdate, update_label.as_str(), !running));
        } else if crate::recomplauncher::managed() {
            buttons.push((Icon::PackUpdate, lang.t("HD Pack", "Pacote HD"), !running));
        }
        let launcher_label;
        if let Some(offer) = &self.launcher_offer {
            launcher_label = format!("{}  ·  {}", lang.t("Update launcher", "Atualizar launcher"), offer.label());
            buttons.push((Icon::LauncherUpdate, launcher_label.as_str(), !running));
        }
        buttons.push((Icon::Exit, lang.t("Exit", "Sair"), true));
        // The controller's or keyboard's choice: up and down skip the
        // buttons that are off; Accept (or Enter) presses.
        let keys = ui.ctx().input(|i| {
            (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::Enter))
        });
        let enabled: Vec<usize> = (0..buttons.len()).filter(|&k| buttons[k].2).collect();
        if !enabled.contains(&self.menu_focus) {
            self.menu_focus = enabled.first().copied().unwrap_or(0);
        }
        let step = |focus: usize, down: bool| {
            let at = enabled.iter().position(|&k| k == focus).unwrap_or(0);
            let next = if down { (at + 1).min(enabled.len().saturating_sub(1)) } else { at.saturating_sub(1) };
            enabled.get(next).copied().unwrap_or(focus)
        };
        if self.nav.contains(&Nav::Up) || keys.0 {
            self.menu_focus = step(self.menu_focus, false);
        }
        if self.nav.contains(&Nav::Down) || keys.1 {
            self.menu_focus = step(self.menu_focus, true);
        }
        let pressed = (self.nav.contains(&Nav::Accept) || keys.2).then_some(self.menu_focus);
        let row = (full.bottom() - full.height() * 0.102 - top) / buttons.len() as f32;
        let menu_width = (full.width() * 0.30).max(260.).min(385.);
        for (k, (icon, label, enabled)) in buttons.into_iter().enumerate() {
            let rect = Rect::from_min_size(pos2(x - menu_width / 2., top + row * k as f32), vec2(menu_width, row));
            let response = self.menu_button(ui, rect, icon, label, enabled, self.menu_focus == k);
            if response.hovered() && enabled && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                self.menu_focus = k;
            }
            if enabled && (response.clicked() || pressed == Some(k)) {
                match icon {
                    Icon::Play => self.play(ui.ctx(), window),
                    Icon::Settings => {
                        self.edit = self.saved.clone();
                        self.hd_installed = crate::pack_store::installed();
                        self.hd_version = crate::pack_store::installed_version();
                        self.go(Screen::Settings);
                    }
                    Icon::Controls => {
                        self.edit = self.saved.clone();
                        self.capture = None;
                        self.go(Screen::Controls);
                    }
                    Icon::Setup => {
                        self.edit = self.saved.clone();
                        self.recheck();
                        self.go(Screen::Setup(0));
                    }
                    Icon::PackUpdate if crate::recomplauncher::managed() => {
                        self.edit = self.saved.clone();
                        self.recheck();
                        self.go(if self.both_discs_ready() { Screen::PackUpdate } else { Screen::Setup(1) });
                    }
                    Icon::PackUpdate => self.begin_update(ui.ctx()),
                    Icon::LauncherUpdate => {
                        if let Some(offer) = self.launcher_offer.clone() {
                            self.message = None;
                            self.launcher_job = Some(crate::launcher_update::start(offer));
                        }
                    }
                    Icon::Exit => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                }
            }
        }
        let regional;
        let status = if self.starting.load(Ordering::SeqCst) {
            lang.t("Starting the game...", "Iniciando o jogo...")
        } else if running {
            lang.t("The game is running.", "O jogo está rodando.")
        } else if !ready && let Some(region) = discs::unsupported(self.found) {
            regional = format!("{}: {}", region.label(), lang.t("not playable yet. Choose the US discs in Setup.", "ainda não pode ser jogado. Escolha os discos dos EUA na Configuração inicial."));
            regional.as_str()
        } else if !ready {
            lang.t("Choose the disc images in Setup.", "Escolha as imagens dos discos na Configuração inicial.")
        } else if self.checks[1].as_ref().is_some_and(|c| c.is_ok()) {
            lang.t("Both discs ready", "Ambos os discos prontos")
        } else {
            lang.t("Disc 1 ready", "Disco 1 pronto")
        };
        let baseline = full.bottom() - 26.0;
        let p = ui.painter();
        let disc = pos2(full.left() + 50., baseline);
        p.circle_stroke(disc, 8., egui::Stroke::new(1.4, ink));
        p.circle_stroke(disc, 2.5, egui::Stroke::new(1.4, ink));
        p.text(disc + vec2(18., 0.), Align2::LEFT_CENTER, status, FontId::proportional(15.), ink);
        p.text(
            pos2(full.right() - 45., baseline),
            Align2::RIGHT_CENTER,
            "Powered by PE2PC",
            FontId::proportional(14.),
            ink,
        );
        if let Some(m) = &self.message {
            let banner = Rect::from_min_size(full.min, vec2(full.width(), 36.));
            p.rect_filled(banner, 0., Color32::from_rgb(87, 23, 27));
            p.text(banner.center(), Align2::CENTER_CENTER, m, FontId::proportional(15.), Color32::WHITE);
        }
    }

    /// A disc or memory card path: a text field and a
    /// Browse button (the item the controller focuses; A browses).
    fn path_row(&mut self, ui: &mut egui::Ui, row: FileRow) {
        let lang = self.lang();
        ui.horizontal(|ui| {
            let (text, hint) = match row {
                FileRow::Card(i) => {
                    ui.label(format!("{} {}", lang.t("Slot", "Slot"), i + 1));
                    (&mut self.edit.cards[i], lang.t("default (memcards folder)", "padrão (pasta memcards)"))
                }
                FileRow::Disc(d) => (&mut self.edit.discs[d], ""),
            };
            let mut changed = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width((ui.available_width() - 120.0).clamp(130.0, 520.0))).changed();
            if self.focus.button(ui, lang.t("Browse...", "Procurar..."), true) {
                let picked = match row {
                    FileRow::Card(_) => rfd::FileDialog::new().add_filter(lang.t("Memory card", "Memory card"), &["mcd", "mcr"]).pick_file(),
                    FileRow::Disc(_) => rfd::FileDialog::new().add_filter("CD image", &["chd", "cue"]).pick_file(),
                };
                if let Some(p) = picked {
                    *text = setting_path(&p);
                    changed = true;
                }
            }
            if changed {
                match row {
                    FileRow::Disc(d) => {
                        let (found, check) = check_disc(text, d, lang);
                        self.found[d] = found;
                        self.checks[d] = Some(check);
                    }
                    FileRow::Card(_) => self.message = None,
                }
            }
        });
    }

    /// Disc and memory card pickers (Setup and Settings).
    fn files(&mut self, ui: &mut egui::Ui, cards: bool) {
        let lang = self.lang();
        for d in 0..2 {
            ui.horizontal(|ui| {
                ui.label(format!("{} {}", lang.t("Disc", "Disco"), d + 1));
                ui.add_space(12.0);
                match &self.checks[d] {
                    Some(Ok(())) => ui.colored_label(
                        accent(ui),
                        lang.t("Found.", "Encontrado."),
                    ),
                    // A regional disc is a good one, only not playable yet.
                    Some(Err(e)) if self.found[d].is_some_and(|f| f.1 == d) => {
                        ui.colored_label(ui.visuals().warn_fg_color, e.as_str())
                    }
                    Some(Err(e)) => ui.colored_label(ui.visuals().error_fg_color, e.as_str()),
                    None => ui.label(""),
                };
            });
            self.path_row(ui, FileRow::Disc(d));
        }
        if let Some(note) = discs::note(self.found, lang) {
            ui.add_space(4.0);
            ui.colored_label(ui.visuals().warn_fg_color, note);
        }
        if cards {
            self.cards(ui);
        }
    }

    /// Both configured cards, including the spare.
    fn cards(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(lang.t(
            "Choose an existing .mcd file for either slot. PE2DE uses it in place. The game saves and loads in Slot 1. Slot 2 is a spare.",
            "Escolha um arquivo .mcd para usar no local original em qualquer slot. O PE2DE salva e carrega no Slot 1. O Slot 2 é reserva.",
        ));
        if crate::recomplauncher::managed() {
            ui.label(lang.t(
                "Copy custom cards into recompdata/memcards before choosing them. Leave a slot blank for a default card.",
                "Copie os cartões para recompdata/memcards antes de escolher. Deixe um campo vazio para o cartão padrão.",
            ));
            ui.weak(shown_path(&crate::paths::user_dir().join("memcards")));
        } else if crate::paths::is_portable() {
            ui.label(lang.t(
                "PE2DE creates one card per empty slot in the memcards folder beside PE2DE.exe. Existing cards are kept.",
                "Deixe ambos em branco para ter dois cartões. O PE2DE cria um cartão por slot vazio na pasta memcards ao lado de PE2DE.exe e mantém os cartões existentes.",
            ));
        } else {
            ui.label(lang.t(
                "PE2DE creates a card for each empty slot in the folder below. Existing cards are kept.",
                "O PE2DE cria um cartão por slot vazio na pasta abaixo e mantém os cartões existentes.",
            ));
            ui.weak(shown_path(&crate::paths::user_dir().join("memcards")));
        }
        for i in 0..2 {
            self.path_row(ui, FileRow::Card(i));
        }
    }

    /// The picture's settings: resolution, look, window.
    fn picture(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        let (f, e) = (&mut self.focus, &mut self.edit);
        ui.spacing_mut().item_spacing.y = 7.0;
        let scales: Vec<(i64, String)> = (1..=8).map(|s| (s, format!("{s}x ({}x{})", 320 * s, 240 * s))).collect();
        f.choice(ui, lang.t("Internal Resolution", "Resolução interna"), &mut e.scale, &scales, true);
        // A size set by hand in pe2.toml stays among the choices.
        let mut sizes = vec![("auto".to_string(), lang.t("Default", "Padrão").to_string())];
        sizes.extend(WINDOW_SIZES.iter().map(|s| (s.to_string(), s.to_string())));
        if !sizes.iter().any(|(s, _)| *s == e.window_size) {
            sizes.push((e.window_size.clone(), e.window_size.clone()));
        }
        f.choice(ui, lang.t("Window size", "Tamanho da janela"), &mut e.window_size, &sizes, true);
        let apis = [
            (
                "auto".to_string(),
                lang.t("Automatic (Vulkan, else OpenGL)", "Automático (Vulkan, senão OpenGL)").to_string(),
            ),
            ("vulkan".to_string(), "Vulkan".to_string()),
            ("opengl".to_string(), "OpenGL".to_string()),
        ];
        f.choice(ui, lang.t("Graphics API", "API gráfica"), &mut e.graphics_api, &apis, true);
        f.checkbox(ui, &mut e.crt, lang.t("CRT look (scanlines)", "Visual de TV de tubo (linhas)"), true);
        f.checkbox(
            ui,
            &mut e.integer_scaling,
            lang.t("Integer scaling (sharp, with borders)", "Escala inteira (nítida, com bordas)"),
            true,
        );
        f.checkbox(
            ui,
            &mut e.fullscreen,
            lang.t("Start in full screen (Alt+Enter toggles)", "Iniciar em tela cheia (Alt+Enter alterna)"),
            true,
        );
        f.checkbox(
            ui,
            &mut e.hide_cursor,
            lang.t("Hide the mouse cursor in full screen", "Esconder o cursor do mouse em tela cheia"),
            true,
        );
        ui.separator();
        f.choice(ui, lang.t("Aspect ratio", "Proporção"), &mut e.aspect_ratio,
            &crate::settings::ASPECT_RATIOS.map(|ratio| (ratio, ratio.to_owned())), true);
        let wide = e.aspect_ratio != "4:3";
        f.checkbox(ui, &mut e.stretch_widescreen, lang.t("Stretch widescreen", "Esticar a imagem"), wide);
        if !wide {
            ui.weak(lang.t("4:3 shows the full image. Select a wider ratio to enable stretching.",
                "4:3 mostra a imagem inteira. Escolha uma proporção mais larga para poder esticar a imagem."));
        } else if e.stretch_widescreen {
            ui.colored_label(ui.visuals().warn_fg_color, lang.t(
                "Warning! Shows the full image, but characters and backgrounds look wider. The HUD, menus and movies stay 4:3.",
                "Atenção! Mostra a imagem inteira, mas personagens e cenários ficam mais largos. HUD, menus e vídeos ficam em 4:3.",
            ));
        } else {
            ui.weak(lang.t(
                "Narrower ratios show more above and below, with side bars. Pan with the right stick or Page Up / Down. Menus and movies stay 4:3.",
                "Proporções menores mostram mais em cima e embaixo, com barras laterais. Use o analógico direito ou Page Up / Down. Menus e vídeos ficam em 4:3.",
            ));
        }
    }

    fn enhancements(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        let (f, e) = (&mut self.focus, &mut self.edit);
        let hi = e.scale > 1;
        ui.spacing_mut().item_spacing.y = 7.0;
        let mut download = false;
        ui.horizontal(|ui| {
            ui.strong(lang.t("Presentation Style", "Estilo de apresentação"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.hd_installed {
                    ui.colored_label(accent(ui), format!("HD Pack  ·  v{}", self.hd_version));
                } else {
                    download = f.button(ui, lang.t("Download", "Baixar"), true);
                }
            });
        });
        f.choice(ui, "", &mut e.original_presentation, &[
            (false, "Divergent Evolution".to_owned()),
            (true, lang.t("Original", "Original").to_owned()),
        ], true);
        ui.weak(if e.original_presentation {
            lang.t("Original backgrounds, models and maps.", "Cenários, modelos e mapas originais.")
        } else if !self.hd_installed {
            lang.t("Original graphics until the HD Pack is installed.", "Gráficos originais até instalar o Pacote HD.")
        } else if !hi {
            lang.t("Use 2× or higher for full detail.", "Use 2× ou mais para todos os detalhes.")
        } else {
            lang.t("Enhanced backgrounds, models and maps.", "Cenários, modelos e mapas aprimorados.")
        });
        ui.add_space(5.);
        ui.separator();
        f.checkbox(
            ui,
            &mut e.subpixel,
            lang.t("Sub-pixel precision (no wobbling)", "Precisão subpixel (sem tremido)"),
            hi,
        );
        f.checkbox(
            ui,
            &mut e.perspective,
            lang.t("Perspective-correct textures", "Texturas com correção de perspectiva"),
            hi && e.subpixel,
        );
        f.checkbox(ui, &mut e.bilinear, lang.t("Smooth 3D textures (bilinear)", "Suavizar texturas 3D (bilinear)"), hi);
        f.checkbox(
            ui,
            &mut e.hd_fonts,
            lang.t("Text in high-definition fonts", "Textos em fontes de alta definição"),
            hi,
        );
        f.checkbox(
            ui,
            &mut e.smooth_backgrounds,
            lang.t("Smooth backgrounds (bicubic)", "Suavizar cenários (bicúbico)"),
            hi,
        );
        f.checkbox(
            ui,
            &mut e.interpolation,
            lang.t("Smooth motion (60 fps)", "Movimento suave (60 fps)"),
            hi && e.subpixel,
        );
        if download {
            self.recheck();
            if matches!(self.screen, Screen::Setup(_)) {
                self.go(Screen::Setup(4));
            } else {
                self.go(Screen::GraphicsDownload);
            }
            if self.both_discs_ready() && crate::pack_store::available() {
                self.start_install(ui.ctx(), pack::Operation::Install);
            }
        }
    }

    fn language(&mut self, ui: &mut egui::Ui, label: &str) {
        // Simplified Chinese's own name needs the CJK font, loaded only
        // once it is chosen: before that, its name in English.
        let cjk = self.cjk == Some(true);
        let options =
            LANGS.map(|l| (l.0, if l.0 == Lang::Zh && !cjk { "Chinese (Simplified)" } else { l.2 }.to_string()));
        self.focus.choice(ui, label, &mut self.edit.language, &options, true);
    }

    fn setup_screen(&mut self, ui: &mut egui::Ui, step: u8) {
        let lang = self.lang();
        self.setup_header(ui, step);
        ui.add_space(10.0);
        match step {
            0 => card(ui, lang.t("Welcome", "Boas-vindas"), |ui| {
                self.language(ui, lang.t("Language", "Idioma"));
                ui.label(lang.t(
                    "You need your own dumps of Parasite Eve II (USA), discs 1 and 2, as .chd or .cue images. The Brazilian Portuguese fan translation's discs work too.",
                    "Você precisa das suas próprias cópias do Parasite Eve II (USA), discos 1 e 2, em imagens .chd ou .cue. Os discos da tradução brasileira também funcionam.",
                ));
            }),
            1 => card(ui, lang.t("Discs", "Discos"), |ui| self.files(ui, false)),
            2 => {
                egui::ScrollArea::vertical().max_height(ui.available_height() - 60.).show(ui, |ui| {
                    card(ui, lang.t("Memory cards", "Memory cards"), |ui| self.cards(ui));
                });
            }
            4 => card(ui, "HD Pack", |ui| self.pack_controls(ui)),
            _ => {
                let names = [lang.t("Picture", "Imagem"), lang.t("Enhancements", "Melhorias")];
                self.focus.tabs(ui, &mut self.setup_tab, &names);
                ui.add_space(6.0);
                egui::ScrollArea::vertical().id_salt(self.setup_tab).max_height(ui.available_height() - 60.).show(ui, |ui| {
                    if self.setup_tab == 0 {
                        self.picture(ui);
                    } else {
                        self.enhancements(ui);
                    }
                });
            }
        }
        if self.install_job.is_some() { return; }
        if self.screen != Screen::Setup(step) { return; }
        let discs_ok = self.required_discs_ready();
        // The disc rows already explain a regional or mismatched pair.
        if step == 1 && discs::note(self.found, lang).is_none() && (!discs_ok || (!self.edit.original_presentation && !self.hd_installed && !self.both_discs_ready())) {
            ui.add_space(8.0);
            ui.label(if crate::recomplauncher::managed() {
                lang.t("Select both US discs to continue.", "Selecione os dois discos dos EUA para continuar.")
            } else if !discs_ok && matches!(self.checks[0], Some(Ok(()))) {
                lang.t("Fix Disc 2, or clear it to continue with Disc 1 only.", "Corrija o disco 2 ou deixe-o vazio para continuar só com o disco 1.")
            } else if !discs_ok {
                lang.t("Select Disc 1 to continue.", "Selecione o disco 1 para continuar.")
            } else {
                lang.t("Both US discs are required to install the HD Pack.",
                       "Os dois discos dos EUA são necessários para instalar o Pacote HD.")
            });
        }
        to_bottom(ui);
        let ready = self.saved_ready();
        let mut go = None;
        ui.horizontal(|ui| {
            if step > 0 && self.focus.button(ui, lang.t("Back", "Voltar"), true) {
                go = Some(Screen::Setup(step - 1));
            }
            if step + 1 < setup_steps(step, self.edit.original_presentation) {
                if self.focus.primary(ui, lang.t("Next", "Avançar"), step != 1 || discs_ok) {
                    if step == 2 && let Err(e) = self.edit.prepare_cards(crate::paths::user_dir(), false) {
                        self.message = Some(e);
                    } else {
                        self.message = None;
                        go = Some(Screen::Setup(step + 1));
                    }
                }
            } else if self.focus.primary(ui, lang.t("Finish", "Concluir"), discs_ok) {
                self.save();
                if self.message.is_none() { go = Some(Screen::Main); }
            }
            if ready && self.focus.button(ui, lang.t("Cancel", "Cancelar"), true) {
                self.edit = self.saved.clone();
                self.recheck();
                go = Some(Screen::Main);
            }
        });
        if let Some(screen) = go {
            self.go(screen);
        }
    }

    /// Shows another screen, its focus on its first item.
    fn go(&mut self, screen: Screen) {
        if self.screen == Screen::Controls {
            crate::dualsense::rumble::cancel_test();
            self.controllers.pending = None;
        }
        if self.screen == Screen::Settings {
            self.ra_account = ra_ui::Account::default();
        }
        if !matches!((self.screen, screen), (Screen::Setup(_), Screen::Setup(_))) {
            self.install_status = None;
            self.setup_tab = 0;
        }
        self.screen = screen;
        self.focus.reset();
    }

    fn required_discs_ready(&self) -> bool {
        let ok = [0, 1].map(|d| matches!(self.checks[d], Some(Ok(()))));
        discs::playable(ok, self.edit.discs[1].trim().is_empty(), crate::recomplauncher::managed())
    }

    /// Use the last explicit disc check. Setup runs this on every repaint.
    fn saved_ready(&self) -> bool {
        self.saved_disc_ready
    }

    /// The Enhancements tab groups the gameplay options.
    fn gameplay(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang();
        ui.columns(2, |cols| {
            self.gameplay_card(&mut cols[0], 0);
            self.gameplay_card(&mut cols[1], 1);
            let ui = &mut cols[0];
            ui.add_space(10.0);
            ui.label(lang.t(
                "Unlock all game modes is available only in the launcher. You can also change the other settings in the game's Option menu.",
                "Só o inicializador permite desbloquear todos os modos. Os outros ajustes também estão no menu Opções do jogo.",
            ));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(lang.t(
                    "Full inventory to the box needs unified item boxes.",
                    "Inventário cheio vai pro baú precisa dos baús unificados.",
                ))
                .weak(),
            );
        });
    }

    /// GAMEPLAY_CARDS' group `n`, including reward selectors for Cheats.
    fn gameplay_card(&mut self, ui: &mut egui::Ui, n: usize) {
        let lang = self.lang();
        let first: usize = GAMEPLAY_CARDS[..n].iter().map(|c| c.2).sum();
        let (en, pt, count) = GAMEPLAY_CARDS[n];
        card(ui, lang.t(en, pt), |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (i, &(_, en, pt)) in GAMEPLAY.iter().enumerate().skip(first).take(count) {
                self.focus.checkbox(ui, &mut self.edit.gameplay[i], lang.t(en, pt), true);
            }
            if n == 1 {
                ui.separator();
                for ((_, en, pt), enabled) in CHEAT_FLAGS.into_iter().zip(&mut self.edit.cheat_flags) {
                    self.focus.checkbox(ui, enabled, lang.t(en, pt), true);
                }
                let choices: Vec<_> = crate::settings::cheat_multipliers()
                    .map(|(n, label)| (n, label.to_owned()))
                    .collect();
                for ((_, label), multiplier) in REWARDS.into_iter().zip(&mut self.edit.rewards) {
                    self.focus.choice(ui, label, multiplier, &choices, true);
                }
            }
        });
    }

    fn settings_screen(&mut self, ui: &mut egui::Ui) {
        if self.language_progress(ui) { return; }
        let lang = self.lang();
        ui.heading(lang.t("Settings", "Configurações"));
        ui.add_space(6.0);
        let tabs = [
            lang.t("General", "Geral"),
            lang.t("Graphics", "Gráficos"),
            lang.t("Enhancements", "Melhorias"),
            lang.t("Discs", "Discos"),
        ];
        let mut tab = self.settings_tab;
        self.focus.tabs(ui, &mut tab, &tabs);
        if self.settings_tab == 0 && tab != 0 {
            self.ra_account = ra_ui::Account::default();
        }
        self.settings_tab = tab;
        ui.add_space(10.0);
        // The panel's height, but for the buttons below.
        egui::ScrollArea::vertical().id_salt(("settings", tab)).max_height(ui.available_height() - 64.0).show(ui, |ui| match tab {
            0 => {
                card(ui, lang.t("Launcher", "Launcher"), |ui| {
                    self.language(ui, lang.t("Language", "Idioma"));
                    self.focus.checkbox(
                        ui,
                        &mut self.edit.confirm_exit,
                        lang.t("Ask before closing the window", "Perguntar antes de fechar a janela"),
                        true,
                    );
                    self.focus.checkbox(
                        ui,
                        &mut self.edit.discord,
                        "Discord Rich Presence",
                        true,
                    );
                    self.ra_account.show(ui, &mut self.focus, &mut self.edit.retroachievements, lang);
                    if self.edit.retroachievements {
                        let corners = [
                            ("top-right".to_owned(), lang.t("Top right", "Superior direito").to_owned()),
                            ("bottom-right".to_owned(), lang.t("Bottom right", "Inferior direito").to_owned()),
                            ("bottom-left".to_owned(), lang.t("Bottom left", "Inferior esquerdo").to_owned()),
                            ("top-left".to_owned(), lang.t("Top left", "Superior esquerdo").to_owned()),
                        ];
                        let times = [3, 6, 9].map(|s| (s, format!("{s} {}", lang.t("seconds", "segundos"))));
                        ui.columns(2, |columns| {
                            self.focus.choice(&mut columns[0], lang.t("Pop-ups", "Avisos"), &mut self.edit.ra_popup_corner, &corners, true);
                            self.focus.choice(&mut columns[1], lang.t("Duration", "Duração"), &mut self.edit.ra_popup_seconds, &times, true);
                        });
                    }
                });
                ui.add_space(12.0);
                self.game_language_card(ui);
                ui.add_space(12.0);
                card(ui, lang.t("Sound", "Som"), |ui| {
                    let volumes: Vec<(i64, String)> = (0..=10).map(|v| (v * 10, format!("{}%", v * 10))).collect();
                    self.focus.choice(ui, lang.t("Volume", "Volume"), &mut self.edit.volume, &volumes, true);
                });
                ui.add_space(12.0);
                card(ui, lang.t("Data folder", "Pasta de dados"), |ui| {
                    ui.label(lang.t(
                        "Settings, memory cards, screenshots and the HD Pack.",
                        "Configurações, memory cards, capturas e o pacote HD.",
                    ));
                    ui.horizontal(|ui| {
                        if self.focus.button(ui, lang.t("Open", "Abrir"), true) {
                            let (error, ctx) = (self.launch_error.clone(), ui.ctx().clone());
                            crate::paths::open_user_dir(move |e| {
                                *error.lock().unwrap() = Some(e);
                                ctx.request_repaint();
                            });
                        }
                        ui.label(egui::RichText::new(shown_path(crate::paths::user_dir())).weak());
                    });
                });
            }
            1 => {
                ui.columns(2, |cols| {
                    card(&mut cols[0], lang.t("Picture", "Imagem"), |ui| self.picture(ui));
                    card(&mut cols[1], lang.t("Enhancements", "Melhorias"), |ui| self.enhancements(ui));
                });
            }
            2 => self.gameplay(ui),
            _ => {
                card(ui, lang.t("Discs", "Discos"), |ui| self.files(ui, false));
                ui.add_space(12.0);
                card(ui, lang.t("Memory cards", "Memory cards"), |ui| self.cards(ui));
            }
        });
        if self.screen != Screen::Settings || self.languages.busy() { return; }
        to_bottom(ui);
        ui.horizontal(|ui| {
            if self.focus.primary(ui, lang.t("Save", "Salvar"), !self.ra_account.signing_in()) {
                self.save();
                if self.message.is_none() {
                    self.go(Screen::Main);
                }
            }
            if self.focus.button(ui, lang.t("Cancel", "Cancelar"), true) {
                self.edit = self.saved.clone();
                self.recheck();
                self.go(Screen::Main);
            }
        });
        // Handle Back, Cancel, tab changes and closing before accepting a
        // worker's result. No worker has access to the credential store.
        if !ui.input(|i| i.viewport().close_requested()) {
            self.ra_account.poll();
        }
    }
}

impl Launcher {
    /// A key or controller button for the button being changed, if one was
    /// pressed this frame; Esc gives up.
    fn catch(&mut self, ctx: &egui::Context) {
        let lang = self.lang();
        // The controller button pressed this frame (raw_input_hook).
        let pressed = self.pad_pressed.take();
        let Some((pad, i)) = self.capture else { return };
        if pad {
            if let Some(name) = pressed.filter(|n| pad_button(n).is_some()) {
                self.edit.pads[i] = name;
                self.capture = None;
            }
            if ctx.input(|inp| inp.key_pressed(egui::Key::Escape)) {
                self.capture = None;
            }
            return;
        }
        let mut caught = None;
        ctx.input_mut(|inp| {
            for ev in &inp.events {
                if let egui::Event::Key { key, pressed: true, .. } = ev {
                    caught = Some(if *key == egui::Key::Escape { None } else { egui_key_name(*key) });
                    break;
                }
            }
            if caught.is_none() && inp.modifiers.shift {
                caught = Some(Some("ShiftLeft".to_string()));
            } else if caught.is_none() && inp.modifiers.ctrl {
                caught = Some(Some("ControlLeft".to_string()));
            }
            if caught.is_some() {
                // The key must not also press the widget in focus.
                inp.events.clear();
            }
        });
        match caught {
            Some(Some(name)) if RESERVED_KEYS.contains(&name.as_str()) => {
                self.message = Some(format!(
                    "{}: {}",
                    key_label(&name),
                    lang.t("reserved (Esc, P, F9-F12, Alt)", "reservada (Esc, P, F9-F12, Alt)")
                ));
            }
            Some(Some(name)) => {
                self.edit.keys[i] = name;
                self.capture = None;
                self.message = None;
            }
            Some(None) => self.capture = None,
            None => {}
        }
    }

    fn controls_screen(&mut self, ui: &mut egui::Ui) {
        self.catch(ui.ctx());
        let lang = self.lang();
        ui.heading(lang.t("Controls", "Controles"));
        ui.add_space(6.0);
        let tab = [lang.t("Keyboard", "Teclado"), lang.t("Controller", "Controle")];
        let mut at = usize::from(self.pad_tab);
        if self.capture.is_none() {
            self.focus.tabs(ui, &mut at, &tab);
        }
        if (at == 1) != self.pad_tab {
            crate::dualsense::rumble::cancel_test();
            self.pad_tab = at == 1;
            self.capture = None;
        }
        ui.add_space(10.0);
        egui::ScrollArea::vertical().max_height(ui.available_height() - 64.0).show(ui, |ui| {
            ui.columns(2, |cols| {
                card(&mut cols[0], lang.t("Movement", "Movimento"), |ui| {
                    let movement = [
                        (false, lang.t("Tank (original)", "Tanque (original)").to_string()),
                        (true, lang.t("Modern (camera)", "Moderno (câmera)").to_string()),
                    ];
                    self.focus.choice(ui, "", &mut self.edit.modern, &movement, true);
                    let tank = !self.edit.modern;
                    self.focus.checkbox(
                        ui,
                        &mut self.edit.quick_turn,
                        lang.t("Quick turn (back + run)", "Meia-volta rápida (trás + correr)"),
                        tank,
                    );
                    if self.pad_tab {
                        let original = lang.t("Original", "Original");
                        let walks = percents(&[15, 20, 30, 40, 50], self.edit.stick_walk, Some(original));
                        self.focus.choice(
                            ui,
                            lang.t("Stick walks from", "Analógico: andar em"),
                            &mut self.edit.stick_walk,
                            &walks,
                            !tank,
                        );
                        let runs = percents(&[50, 60, 70, 80, 90], self.edit.stick_run, Some(original));
                        self.focus.choice(
                            ui,
                            lang.t("Stick runs from", "Analógico: correr em"),
                            &mut self.edit.stick_run,
                            &runs,
                            !tank,
                        );
                    }
                });
                if self.pad_tab {
                    card(&mut cols[1], lang.t("Controller", "Controle"), |ui| {
                        let pads = &mut self.controllers;
                        match pads.options.as_slice() {
                            [] => { ui.label(lang.t("No controller connected.", "Nenhum controle conectado.")); }
                            [(_, name)] => { ui.strong(name); }
                            choices => {
                                let mut choice = pads.active.clone();
                                self.focus.choice(ui, "", &mut choice, choices, true);
                                if choice != pads.active {
                                    crate::dualsense::rumble::cancel_test();
                                    self.edit.controller = choice.clone();
                                    pads.pending = Some(choice);
                                }
                            }
                        }
                        let native = pads.native_selected();
                        use crate::dualsense::rumble::{self, Status};
                        let status = rumble::status();
                        if native {
                            match status {
                                Status::Ready => {}
                                Status::Testing => { ui.label("Testing both motors…"); }
                                Status::Sent => { ui.label("Both vibration commands sent"); }
                                Status::Failed(error) => { ui.colored_label(ui.visuals().error_fg_color,
                                    format!("Vibration failed ({error})")); }
                            }
                        }
                        ui.horizontal(|ui| {
                            self.focus.checkbox(ui, &mut self.edit.vibration, lang.t("Vibration", "Vibração"), true);
                            let enabled = native && self.edit.vibration;
                            if !enabled && status == Status::Testing { rumble::cancel_test(); }
                            if native && self.focus.button(ui, lang.t("Test Vibration", "Testar vibração"),
                                enabled && status != Status::Testing) {
                                rumble::test();
                            }
                        });
                        let travel = percents(&[15, 30, 45, 60, 75, 90], self.edit.trigger_press, None);
                        self.focus.choice(
                            ui,
                            lang.t("L2/R2 press at", "L2/R2 acionam em"),
                            &mut self.edit.trigger_press,
                            &travel,
                            true,
                        );
                    });
                } else {
                    card(&mut cols[1], lang.t("Keyboard", "Teclado"), |ui| {
                        ui.label(lang.t(
                            "Esc, P, F9-F12 and Alt keep their own jobs.",
                            "Esc, P, F9-F12 e Alt mantêm suas funções.",
                        ));
                    });
                }
            });
            ui.add_space(12.0);
            card(ui, lang.t("Buttons", "Botões"), |ui| {
                // Four columns of four buttons: the directions, the face
                // buttons, Start, Select and the front ones, the rest.
                let rows = BUTTONS.len().div_ceil(4);
                egui::Grid::new("bindings").num_columns(8).spacing([10.0, 6.0]).show(ui, |ui| {
                    for row in 0..rows {
                        for i in (0..4).map(|c| c * rows + row) {
                            let Some(b) = BUTTONS.get(i) else { continue };
                            ui.label(b.label);
                            let waiting = self.capture == Some((self.pad_tab, i));
                            let text = if waiting {
                                if self.pad_tab {
                                    lang.t("Press a button...", "Aperte um botão...")
                                } else {
                                    lang.t("Press a key...", "Aperte uma tecla...")
                                }
                                .to_string()
                            } else if self.pad_tab {
                                pad_label(&self.edit.pads[i])
                            } else {
                                key_label(&self.edit.keys[i])
                            };
                            let enabled = !self.pad_tab || !self.controllers.options.is_empty();
                            let response = ui.add_enabled(enabled, egui::Button::new(text).min_size([116.0, 28.0].into()));
                            let pressed = enabled && self.focus.item(ui, &response, false)
                                && self.capture.is_none()
                                && std::mem::take(&mut self.focus.accept);
                            if response.clicked() || pressed {
                                self.capture = Some((self.pad_tab, i));
                                self.message = None;
                            }
                        }
                        ui.end_row();
                    }
                });
                if self.capture.is_some() {
                    ui.label(egui::RichText::new(lang.t("Esc cancels.", "Esc cancela.")).weak());
                }
            });
        });
        to_bottom(ui);
        ui.horizontal(|ui| {
            if self.focus.primary(ui, lang.t("Save", "Salvar"), true) {
                self.capture = None;
                self.save();
                if self.message.is_none() {
                    self.go(Screen::Main);
                }
            }
            if self.focus.button(ui, lang.t("Cancel", "Cancelar"), true) {
                self.capture = None;
                self.edit = self.saved.clone();
                self.message = None;
                self.go(Screen::Main);
            }
            if self.focus.button(ui, lang.t("Restore defaults", "Restaurar padrões"), true) {
                self.capture = None;
                for (i, b) in BUTTONS.iter().enumerate() {
                    if self.pad_tab {
                        self.edit.pads[i] = b.pad.to_string();
                    } else {
                        self.edit.keys[i] = b.key.to_string();
                    }
                }
            }
        });
    }
}

impl eframe::App for Launcher {
    /// Reads the controllers before each frame: their moves, and the button
    /// pressed (for the Controls screen to catch); and, on the other
    /// screens, the arrow keys, Enter and Esc as moves.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.nav.clear();
        self.pad_pressed = None;
        // The keyboard moves the focus too on the other screens, unless a
        // text field is being typed in or a key is being caught.
        let typing = ctx.memory(|m| m.focused().is_some());
        if self.news.pending() || (self.screen != Screen::Main && self.capture.is_none() && !typing) {
            raw.events.retain(|ev| {
                let egui::Event::Key { key, pressed: true, modifiers, .. } = ev else { return true };
                let nav = match key {
                    egui::Key::ArrowUp => Nav::Up,
                    egui::Key::ArrowDown => Nav::Down,
                    egui::Key::ArrowLeft => Nav::Left,
                    egui::Key::ArrowRight => Nav::Right,
                    egui::Key::Enter if !modifiers.alt => Nav::Accept,
                    egui::Key::Escape => Nav::Back,
                    _ => return true,
                };
                self.nav.push(nav);
                false
            });
        }
        // Drain background input so it can't activate Play on refocus.
        // Wine's XInput backend delivers presses to every open launcher.
        let active = raw.focused && !self.running.load(Ordering::SeqCst);
        let (buttons, stick) = self.controllers.poll(self.capture.is_some(), active);
        if self.controllers.options.is_empty() && matches!(self.capture, Some((true, _))) {
            self.capture = None;
        }
        for b in buttons {
            self.pad_nav(b);
        }
        self.stick_nav(0, stick[0]);
        self.stick_nav(1, stick[1]);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let window = window_handle(frame);
        if window != self.drag_window {
            if let Some(hwnd) = window {
                drag::install(hwnd);
            }
            self.drag_window = window;
        }
        self.poll_pack_update();
        if let Some(rx) = &self.launcher_check {
            use std::sync::mpsc::TryRecvError;
            match rx.try_recv() {
                Ok(offer) => {
                    if self.screen == Screen::Main && self.menu_focus == 4 + usize::from(self.pack_update.is_some()) {
                        self.menu_focus += 1;
                    }
                    self.launcher_offer = Some(offer);
                    self.launcher_check = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.launcher_check = None,
            }
        }
        if let Some(job) = &self.launcher_job {
            use std::sync::mpsc::TryRecvError;
            let result = match job.try_recv() {
                Ok(result) => result.and_then(|path| crate::launcher_update::launch(&path).map_err(|e| e.to_string())),
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
                    ui.centered_and_justified(|ui| {
                        ui.heading("Downloading and verifying the launcher… PE2DE will restart.");
                    });
                    return;
                }
                Err(TryRecvError::Disconnected) => Err("Launcher download interrupted.".to_owned()),
            };
            self.launcher_job = None;
            match result {
                Ok(()) => {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Err(e) => self.message = Some(e),
            }
        }
        // The CJK font, once Simplified Chinese is chosen or saved.
        if self.cjk.is_none() && (self.edit.language == Lang::Zh || self.saved.language == Lang::Zh) {
            let (_, found) = add_fonts(ui.ctx(), true);
            self.cjk = Some(found);
        }
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        // Keep reading the controllers, and the game's start.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        self.install_finished();
        if self.news.pending() {
            self.news_screen(ui);
            crate::launcher_update::ready();
            self.debug_shot(&ctx);
            return;
        }
        if self.news_only {
            self.finish_startup(&ctx, 0);
            return;
        }
        if let Some(e) = self.launch_error.lock().unwrap().take() {
            self.message = Some(e);
        }
        // B (Circle): back to the main screen without saving.
        if (self.install_job.is_some() || self.languages.busy()) && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if self.screen != Screen::Main && self.capture.is_none() && self.install_job.is_none() && !self.languages.busy() && self.nav.contains(&Nav::Back) {
            if self.screen == Screen::GraphicsDownload {
                self.go(Screen::Settings);
                return;
            }
            if self.screen == Screen::PackOffer {
                self.finish_offer(&ctx);
                return;
            }
            if self.screen == Screen::SignIn {
                self.finish_startup(&ctx, crate::recomplauncher::WITHOUT_TRACKING);
                return;
            }
            self.edit = self.saved.clone();
            self.recheck();
            self.message = None;
            self.go(if self.saved_ready() { Screen::Main } else { Screen::Setup(0) });
            self.prefill_discs();
        }
        // While a controller button is being caught, the controller is not
        // moving the focus.
        let nav = if self.capture.is_some() { Vec::new() } else { self.nav.clone() };
        self.focus.frame(&nav);
        let compact = matches!(self.screen, Screen::Setup(_) | Screen::PackUpdate | Screen::GraphicsDownload | Screen::PackOffer) && full.width() >= 910.;
        let wide_panel = self.screen != Screen::Main && !compact;
        cover::backdrop(ui, self.art.as_ref(), wide_panel);
        if self.screen == Screen::Main {
            self.main_screen(ui, window);
        } else {
            // Keep the Shelter title clear beside the first-run controls.
            let mut panel = full.shrink2(egui::vec2(70.0, 28.0));
            if compact {
                panel.set_left(full.right() - 595.);
                panel.set_right(full.right() - 38.);
            } else {
                ui.painter().rect_filled(full, 0.0, egui::Color32::from_black_alpha(32));
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(panel), |ui| {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgba_unmultiplied(6, 16, 12, if compact { 208 } else { 211 }))
                    .stroke(ui.visuals().window_stroke)
                    .corner_radius(8.0)
                    .inner_margin(22.0)
                    .show(ui, |ui| {
                        ui.set_min_size(panel.size() - egui::vec2(44.0, 44.0));
                        if let Some(m) = &self.message {
                            ui.colored_label(ui.visuals().error_fg_color, m.as_str());
                        }
                        match self.screen {
                            Screen::Main => {}
                            Screen::Setup(step) => self.setup_screen(ui, step),
                            Screen::PackUpdate | Screen::GraphicsDownload => self.update_screen(ui),
                            Screen::PackOffer => self.offer_screen(ui),
                            Screen::SignIn => self.sign_in_screen(ui),
                            Screen::Settings => self.settings_screen(ui),
                            Screen::Controls => self.controls_screen(ui),
                        }
                    });
            });
        }
        crate::launcher_update::ready();
        self.debug_shot(ui.ctx());
    }
}

impl Launcher {
    /// PE2_LAUNCHER_SHOT=<file.png> (with PE2_LAUNCHER_SCREEN=main,
    /// settings, controls, pack or setup, and PE2_LAUNCHER_TAB=<n> for the
    /// settings' tab or the controller's mapping): saves the launcher's
    /// picture once it settles, and quits. For checking its looks.
    fn debug_shot(&mut self, ctx: &egui::Context) {
        let Some(path) = std::env::var_os("PE2_LAUNCHER_SHOT") else { return };
        self.frames += 1;
        if self.frames == 1 {
            let tab = std::env::var("PE2_LAUNCHER_TAB").ok().and_then(|t| t.parse::<usize>().ok()).unwrap_or(0);
            self.settings_tab = tab.min(3);
            self.pad_tab = tab == 1;
            self.setup_tab = usize::from(std::env::var_os("PE2_LAUNCHER_ENHANCEMENTS").is_some());
            self.screen = match std::env::var("PE2_LAUNCHER_SCREEN").as_deref() {
                Ok("settings") => Screen::Settings,
                Ok("controls") => Screen::Controls,
                Ok("pack") => Screen::PackUpdate,
                Ok("setup") => Screen::Setup(tab.min(4) as u8),
                _ => self.screen,
            };
        }
        if self.frames == 6 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
                let [w, h] = image.size;
                let rgba: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                if let Ok(file) = std::fs::File::create(&path) {
                    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    if let Ok(mut writer) = enc.write_header() {
                        let _ = writer.write_image_data(&rgba);
                    }
                }
                std::process::exit(0);
            })));
        }
        ctx.request_repaint();
    }
}

/// The launcher window's HWND.
fn window_handle(frame: &eframe::Frame) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Whether process `pid` shows a window yet.
fn has_window(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    struct Search {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        // SAFETY: `data` is the Search below, alive for the enumeration.
        let search = unsafe { &mut *(data as *mut Search) };
        let mut pid = 0;
        // SAFETY: a window handle Windows passed, and a local to write to.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        // SAFETY: the same window handle.
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            search.found = true;
            return 0;
        }
        1
    }
    let mut search = Search { pid, found: false };
    // SAFETY: `visit` only reads windows and writes `search`.
    unsafe { EnumWindows(Some(visit), &mut search as *mut Search as LPARAM) };
    search.found
}

/// Hides or shows (and brings forward) the launcher window; callable from
/// any thread.
fn show_window(window: Option<isize>, show: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, SetForegroundWindow, ShowWindow};
    let Some(hwnd) = window else { return };
    let hwnd = hwnd as *mut core::ffi::c_void;
    // SAFETY: the launcher's own window handle, alive while it runs.
    unsafe {
        ShowWindow(hwnd, if show { SW_SHOW } else { SW_HIDE });
        if show {
            SetForegroundWindow(hwnd);
        }
    }
}

/// Windows' fonts, where present: Segoe UI for text; Segoe UI Symbol (else
/// the built-in DejaVu Sans) as a fallback for the PlayStation face-button
/// symbols (the controller labels' ✕ ○ □ △) and the choices' ◀ ▶, which
/// egui's fonts lack; and the icon font (Segoe
/// Fluent Icons, or Segoe MDL2 Assets before Windows 11) for the main
/// screen's buttons; with `cjk`, a CJK font after them for Simplified
/// Chinese. Returns whether the icon font and the CJK font were found.
fn add_fonts(ctx: &egui::Context, cjk: bool) -> (bool, bool) {
    let read = |name: &str| std::fs::read(Path::new(r"C:\Windows\Fonts").join(name)).ok();
    let mut fonts = egui::FontDefinitions::default();
    let add = |fonts: &mut egui::FontDefinitions, key: &str, bytes: Vec<u8>| {
        fonts.font_data.insert(key.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    };
    if let Some(bytes) = read("segoeui.ttf") {
        add(&mut fonts, "segoe", bytes);
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    // Without it (under Wine and Proton), the built-in DejaVu Sans has them.
    let symbols = read("seguisym.ttf").unwrap_or_else(|| crate::mods::capfont::BUILT_IN.to_vec());
    add(&mut fonts, "symbols", symbols);
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("symbols".into());
    }
    let icons = read("SegoeIcons.ttf").or_else(|| read("segmdl2.ttf"));
    let found = icons.is_some();
    if let Some(bytes) = icons {
        add(&mut fonts, ICON_FAMILY, bytes);
        fonts.families.insert(egui::FontFamily::Name(ICON_FAMILY.into()), vec![ICON_FAMILY.into()]);
    }
    // CJK fallback after the Latin faces so Latin text keeps its look while
    // Simplified Chinese (including its name in the language picker) renders.
    let cjk = if cjk { load_cjk_font_bytes() } else { None };
    let cjk_found = cjk.is_some();
    if let Some(bytes) = cjk {
        add(&mut fonts, "cjk", bytes);
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("cjk".into());
        }
    }
    ctx.set_fonts(fonts);
    (found, cjk_found)
}

/// A CJK font for the launcher: `fonts/ui_cjk.{ttf,otf,ttc}` next to
/// pe2.exe if present, else a common Windows CJK font.
fn load_cjk_font_bytes() -> Option<Vec<u8>> {
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        for rel in ["fonts/ui_cjk.ttf", "fonts/ui_cjk.otf", "fonts/ui_cjk.ttc"] {
            if let Ok(bytes) = std::fs::read(dir.join(rel)) {
                return Some(bytes);
            }
        }
    }
    for path in [r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\msyh.ttf", r"C:\Windows\Fonts\simhei.ttf"] {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(bytes);
        }
    }
    None
}

/// Keep highlights, selection, panel edges and controls in the cover's palette.
fn set_style(ctx: &egui::Context) {
    use egui::{Color32, FontFamily, FontId, Stroke, TextStyle};
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut v = egui::Visuals::dark();
    let rgb = Color32::from_rgb;
    let accent = JADE;
    let ink = rgb(231, 240, 229);
    let edge = rgb(50, 85, 63);
    let button = rgb(30, 51, 40);
    let hover = rgb(37, 78, 52);
    let active = rgb(33, 95, 59);
    v.selection.bg_fill = active;
    v.selection.stroke = Stroke::new(1.0, accent);
    v.hyperlink_color = accent;
    v.window_fill = rgb(12, 26, 19);
    v.window_stroke = Stroke::new(1.0, rgb(79, 140, 95));
    v.panel_fill = rgb(6, 16, 12);
    v.faint_bg_color = Color32::from_rgba_unmultiplied(15, 34, 23, 184);
    v.extreme_bg_color = rgb(5, 16, 10);
    v.weak_text_color = Some(rgb(174, 197, 180));
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, edge);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, ink);
    for (widget, fill, border, text) in [
        (&mut v.widgets.inactive, button, edge, ink),
        (&mut v.widgets.hovered, hover, accent, ink),
        (&mut v.widgets.active, active, accent, accent),
        (&mut v.widgets.open, hover, accent, ink),
    ] {
        widget.weak_bg_fill = fill;
        widget.bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, border);
        widget.fg_stroke = Stroke::new(1.5, text);
    }
    ctx.set_visuals(v);
    ctx.global_style_mut(|style| {
        style.text_styles.insert(TextStyle::Heading, FontId::new(26.0, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Body, FontId::new(15.0, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Button, FontId::new(15.0, FontFamily::Proportional));
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
    });
}

// The launcher stays alive through child.wait() under Wine. Hold the handle
// across that wait. The file may outlive a crash, but the exclusive open
// cannot. Using the data directory also keeps independent installs usable.
fn launcher_session(dir: &Path) -> std::io::Result<Option<std::fs::File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs)?;
    match std::fs::OpenOptions::new().write(true).create(true).truncate(false)
        .share_mode(0).open(logs.join("launcher.lock"))
    {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Runs the launcher until it is closed.
pub fn run(discs: Option<[PathBuf; 2]>, prompt: Option<StartupPrompt>) -> ExitCode {
    let offering = prompt.is_some();
    // Standalone desktop and Steam shortcuts. Keep managed dialogs and the
    // game's --play child independent of the launcher's lifetime.
    let _session = if !offering && !crate::recomplauncher::managed() && crate::wine_version().is_some() {
        match launcher_session(crate::paths::user_dir()) {
            Ok(Some(file)) => Some(file),
            Ok(None) => {
                eprintln!("pe2: launcher already active for this installation");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("pe2: launcher session check unavailable: {e}");
                None
            }
        }
    } else {
        None
    };
    let result = Arc::new(std::sync::atomic::AtomicU8::new(crate::recomplauncher::CANCELLED));
    let startup_result = result.clone();
    let (game_tx, game_rx) = std::sync::mpsc::channel();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(crate::TITLE)
        .with_inner_size(WINDOW)
        .with_resizable(false)
        .with_maximize_button(false);
    if std::env::var_os("PE2_LAUNCHER_SHOT").is_some() {
        viewport = viewport.with_active(false);
    }
    if let Some((rgba, side)) = crate::icon::rgba() {
        viewport = viewport.with_icon(egui::IconData { rgba, width: side, height: side });
    }
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
    let creator = Box::new(move |cc: &eframe::CreationContext<'_>| {
        let (icons, _) = add_fonts(&cc.egui_ctx, false);
        set_style(&cc.egui_ctx);
        Ok(Box::new(Launcher::new(Art::load(&cc.egui_ctx), icons, discs, prompt, startup_result, game_tx)) as Box<dyn eframe::App>)
    });
    match eframe::run_native(crate::TITLE, options, creator) {
        Ok(()) if offering => ExitCode::from(result.load(Ordering::SeqCst)),
        Ok(()) => {
            let Ok(mut child) = game_rx.try_recv() else { return ExitCode::SUCCESS };
            crate::dualsense::rumble::shutdown();
            match child.wait() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(status) => status.code().and_then(|c| u8::try_from(c).ok()).map(ExitCode::from).unwrap_or(ExitCode::FAILURE),
                Err(_) => ExitCode::FAILURE,
            }
        }
        Err(e) => {
            let version = crate::wine_version().unwrap_or("native Windows");
            let message = format!(
                "PE2DE {} ({}) could not open the launcher.\nRuntime: {version}\n\n{e}\n\n\
                 Check OpenGL support for 32-bit applications. If setup is complete, try starting PE2DE.exe with --play.",
                crate::launcher_update::VERSION, env!("PE2_COMMIT")
            );
            eprintln!("{message}");
            let path = crate::paths::user_dir().join("logs");
            if std::fs::create_dir_all(&path).is_ok() {
                let _ = std::fs::write(path.join("launcher-error.log"), &message);
            }
            // A managed prompt or updater is waiting for the exit status.
            if !offering && !crate::launcher_update::restarting() && std::env::var_os("PE2_LAUNCHER_SHOT").is_none() {
                crate::show_error(&message);
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_session_is_exclusive_per_install_and_reopens() {
        let dir = std::env::temp_dir().join(format!("pe2-session-{}", std::process::id()));
        let first = launcher_session(&dir).unwrap().unwrap();
        assert!(launcher_session(&dir).unwrap().is_none());
        assert!(launcher_session(&dir.join("other")).unwrap().is_some());
        drop(first);
        assert!(launcher_session(&dir).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn portable_pair_requires_exactly_one_image_of_each_disc() {
        let root = std::env::temp_dir().join(format!("pe2de-discovery-{}", std::process::id()));
        let dir = root.join("discs");
        assert!(discover_pair(&root, |_| unreachable!()).is_none());
        std::fs::create_dir_all(&dir).unwrap();
        let touch = |name| std::fs::write(dir.join(name), []).unwrap();
        touch("A.CUE");
        touch("A.bin");
        assert!(discover_pair(&root, |_| unreachable!()).is_none());
        touch("Zéro.chD");
        let pair = discover_pair(&root, |p| Some(usize::from(p.ends_with("A.CUE")))).unwrap();
        assert_eq!(pair, ["discs/Zéro.chD", "discs/A.CUE"]);
        assert!(discover_pair(&root, |_| Some(1)).is_none());
        assert!(discover_pair(&root, |_| None).is_none());
        touch("another.chd");
        assert!(discover_pair(&root, |_| unreachable!()).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn original_setup_finishes_on_graphics_but_allows_explicit_download() {
        assert_eq!(setup_steps(0, true), 4);
        assert_eq!(setup_steps(3, true), 4);
        assert_eq!(setup_steps(3, false), 5);
        assert_eq!(setup_steps(4, true), 5);
    }

    #[test]
    fn original_play_does_not_require_a_pack() {
        assert!(start_screen(false, false, false) == Screen::Setup(0));
        assert!(start_screen(true, false, true) == Screen::Setup(1));
        assert!(start_screen(true, false, false) == Screen::Main);
        assert!(start_screen(true, true, true) == Screen::Main);
    }

    /// Each language's file translates the same texts, each one the
    /// launcher shows.
    #[test]
    fn translations_are_the_launchers_texts() {
        let source = concat!(include_str!("launcher.rs"), include_str!("launcher/discs.rs"), include_str!("launcher/languages.rs"), include_str!("launcher/pack.rs"), include_str!("launcher/ra_ui.rs"));
        let all = translations();
        let fr = &all[Lang::Fr.index()];
        assert!(!fr.is_empty());
        for (lang, file) in LANGS.iter().zip(all).filter(|(l, _)| !l.3.is_empty()) {
            for en in file.keys() {
                assert!(source.contains(&format!("{en:?}")), "{}: {en:?} is no text of the launcher's", lang.1);
                assert!(fr.contains_key(en) && file.len() == fr.len(), "{}: not the texts fr.toml has", lang.1);
            }
        }
    }

    #[test]
    fn egui_keys_become_mapping_names() {
        assert_eq!(egui_key_name(egui::Key::Z).as_deref(), Some("KeyZ"));
        assert_eq!(egui_key_name(egui::Key::Num7).as_deref(), Some("Digit7"));
        assert_eq!(egui_key_name(egui::Key::ArrowLeft).as_deref(), Some("ArrowLeft"));
        assert_eq!(egui_key_name(egui::Key::OpenBracket).as_deref(), Some("BracketLeft"));
        assert_eq!(egui_key_name(egui::Key::Enter).as_deref(), Some("Enter"));
    }

    #[test]
    fn migrate_legacy_ps5_preference() {
        let native = crate::dualsense::NAME;
        let old = "PS5 Controller";
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        doc["input"]["controller"] = toml_edit::value(old);
        let settings = Settings::load(&doc);
        assert_eq!(settings.controller, native);
        settings.store(&mut doc);
        assert_eq!(doc["input"]["controller"].as_str(), Some(native));
    }

    #[test]
    fn legacy_launcher_fullscreen_does_not_change_the_game_window() {
        for mode in ["on", "off", "auto"] {
            let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
            doc["general"]["deck_mode"] = toml_edit::value(mode);
            doc["video"]["fullscreen"] = toml_edit::value(false);
            doc["video"]["window_size"] = toml_edit::value("1280x960");
            let settings = Settings::load(&doc);
            assert!(!settings.fullscreen);
            settings.store(&mut doc);
            let saved: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
            assert_eq!(saved.video.fullscreen, Some(false));
            assert_eq!(saved.video.window_size.as_deref(), Some("1280x960"));
        }
    }

    #[test]
    fn launcher_matches_the_gameplay_and_cheats_pages() {
        assert_eq!(GAMEPLAY_CARDS[1].0, "Cheats");
        assert_eq!(GAMEPLAY_CARDS.iter().map(|c| c.2).sum::<usize>(), GAMEPLAY.len());
        let mut launcher: Vec<_> = GAMEPLAY[GAMEPLAY_CARDS[0].2..].iter().map(|s| ("gameplay", s.0)).collect();
        launcher.extend(CHEAT_FLAGS.iter().map(|s| ("cheats", s.0)));
        launcher.extend(REWARDS.iter().map(|s| ("cheats", s.0)));
        let mut game: Vec<_> = crate::settings::cheat_keys().collect();
        launcher.sort_unstable();
        game.sort_unstable();
        assert_eq!(launcher, game);
    }

    #[test]
    fn all_combat_cheats_and_rewards_round_trip_with_the_game() {
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        doc.remove("cheats");
        let mut s = Settings::load(&doc);
        assert_eq!(s.cheat_flags, [false; CHEAT_FLAGS.len()]);
        assert_eq!(s.rewards, [1, 1]);
        for (flags, rewards) in [
            ([true, false, true, false, true], [10, 2]),
            ([false, true, false, true, false], [3, 5]),
            ([false; CHEAT_FLAGS.len()], [1, 1]),
        ] {
            s.cheat_flags = flags;
            s.rewards = rewards;
            s.store(&mut doc);
            let game: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
            let c = game.cheats;
            assert_eq!(
                [c.always_critical, c.infinite_hp, c.one_hit_kill, c.infinite_mp, c.infinite_ammo],
                flags.map(Some)
            );
            assert_eq!([c.exp_multiplier, c.bp_multiplier], rewards.map(|n| Some(n as u32)));
            assert_eq!(game.gameplay.save_anywhere, Some(false));
            s = Settings::load(&doc);
            assert_eq!(s.cheat_flags, flags);
            assert_eq!(s.rewards, rewards);
        }
    }

    #[test]
    fn ammo_and_victory_reload_are_independent_and_opt_in() {
        let mut doc: toml_edit::DocumentMut = "[gameplay]\nfast_doors = false".parse().unwrap();
        let ammo = CHEAT_FLAGS.iter().position(|x| x.0 == "infinite_ammo").unwrap();
        let skip = GAMEPLAY.iter().position(|x| x.0 == "skip_victory_reload").unwrap();
        assert!(skip < GAMEPLAY_CARDS[0].2);
        let mut s = Settings::load(&doc);
        assert!(!s.gameplay[skip] && !s.cheat_flags[ammo]);
        for (a, v) in [(true, false), (false, true), (true, true), (false, false)] {
            s.cheat_flags[ammo] = a;
            s.gameplay[skip] = v;
            s.store(&mut doc);
            let game: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
            assert_eq!(game.cheats.infinite_ammo, Some(a));
            assert_eq!(game.gameplay.skip_victory_reload, Some(v));
            assert_eq!(game.gameplay.fast_doors, Some(false));
            s = Settings::load(&doc);
            assert_eq!((s.cheat_flags[ammo], s.gameplay[skip]), (a, v));
        }
    }

    #[test]
    fn unlock_modes_is_opt_in_and_round_trips() {
        let mut doc: toml_edit::DocumentMut = "[gameplay]\nfast_doors = false".parse().unwrap();
        let index = GAMEPLAY.iter().position(|x| x.0 == "unlock_all_modes").unwrap();
        assert!(index < GAMEPLAY_CARDS[0].2);
        assert_eq!(GAMEPLAY_CARDS.iter().map(|c| c.2).sum::<usize>(), GAMEPLAY.len());
        let mut s = Settings::load(&doc);
        assert!(!s.gameplay[index]);
        for on in [true, false] {
            s.gameplay[index] = on;
            s.store(&mut doc);
            let game: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
            assert_eq!(game.gameplay.unlock_all_modes, Some(on));
            assert_eq!(game.gameplay.fast_doors, Some(false));
            assert_eq!(Settings::load(&doc).gameplay[index], on);
        }
    }

    #[test]
    fn shows_effective_rewards_without_rewriting_custom_values() {
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        doc["cheats"]["exp_multiplier"] = toml_edit::value(4);
        doc["cheats"]["bp_multiplier"] = toml_edit::value(100);
        let s = Settings::load(&doc);
        assert_eq!(s.rewards, [3, 10]);
        s.store(&mut doc);
        assert_eq!(doc["cheats"]["exp_multiplier"].as_integer(), Some(4));
        assert_eq!(doc["cheats"]["bp_multiplier"].as_integer(), Some(100));
    }

    #[test]
    fn first_run_enhancements_respect_saved_choices() {
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        let mut s = Settings::load(&doc);
        assert!(s.scale > 1 && s.subpixel && s.interpolation && s.aspect_ratio == "16:9");
        for (i, (key, _, _)) in GAMEPLAY.iter().enumerate() {
            assert_eq!(s.gameplay[i], matches!(*key, "fast_camera_changes" | "fast_doors"), "{key}");
        }
        s.interpolation = false;
        s.aspect_ratio = "4:3";
        s.gameplay.fill(false);
        s.store(&mut doc);
        let saved = Settings::load(&doc);
        assert!(!saved.interpolation && saved.aspect_ratio == "4:3" && !saved.gameplay.contains(&true));
    }

    #[test]
    fn aspect_ratio_round_trips_and_respects_old_widescreen_configs() {
        let mut doc: toml_edit::DocumentMut = "[video]\nwidescreen=false\noriginal_maps=true".parse().unwrap();
        let mut s = Settings::load(&doc);
        assert_eq!(s.aspect_ratio, "4:3");
        assert!(!s.original_presentation);
        assert!(!s.stretch_widescreen);
        assert!(!crate::settings::default_flag("video", "stretch_widescreen"));
        for ratio in crate::settings::ASPECT_RATIOS {
            s.aspect_ratio = ratio;
            for stretch in [true, false] {
                s.stretch_widescreen = stretch;
                s.store(&mut doc);
                let saved = Settings::load(&doc);
                assert_eq!(saved.aspect_ratio, ratio);
                assert_eq!(saved.stretch_widescreen, stretch);
                let config: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
                assert_eq!(config.video.stretch_widescreen, Some(stretch));
            }
            assert_eq!(doc["video"]["widescreen"].as_bool(), Some(ratio != "4:3"));
            assert!(doc["video"].get("original_maps").is_none());
        }
    }

    #[test]
    fn presentation_defaults_to_enhanced_and_round_trips_both_ways() {
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        let mut s = Settings::load(&doc);
        assert!(!s.original_presentation);
        for original in [true, false] {
            s.original_presentation = original;
            s.store(&mut doc);
            let saved = doc.to_string();
            let config: crate::config::Config = toml::from_str(&saved).unwrap();
            assert_eq!(config.video.original_presentation, Some(original));
            assert_eq!(Settings::load(&saved.parse().unwrap()).original_presentation, original);
        }
    }

    #[test]
    fn leaves_the_legacy_shortcut_untouched() {
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        let mut s = Settings::load(&doc);
        s.controller = crate::dualsense::NAME.into();
        doc["input"]["menu_button"] = toml_edit::value("touchpad");
        s.store(&mut doc);
        let saved = Settings::load(&doc);
        assert_eq!(doc["input"]["menu_button"].as_str(), Some("touchpad"));
        let _: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(saved.controller, crate::dualsense::NAME);
    }

    #[test]
    fn setup_cards_are_optional_independent_and_non_destructive() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("pe2de-cards-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut s = Settings::load(&EXAMPLE.parse().unwrap());
        s.prepare_cards(&root, false).unwrap();
        assert!(!root.join("memcards").exists(), "preview must not create anything");

        let first = root.join("memcards/pe2_card1.mcd");
        let second = root.join("memcards/pe2_card2.mcd");
        s.prepare_cards(&root, true).unwrap();
        for path in [&first, &second] {
            let data = std::fs::read(path).unwrap();
            assert_eq!(data.len(), 128 * 1024);
            assert_eq!(&data[..2], b"MC");
            assert_eq!(data[128], 0xa0);
            assert_eq!(&data[..128], &data[63 * 128..64 * 128]);
        }
        let mut used = std::fs::read(&first).unwrap();
        used[8192] = 42;
        std::fs::write(&first, &used).unwrap();
        s.prepare_cards(&root, true).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), used);

        let import = root.join("my card.mcd");
        std::fs::rename(&first, &import).unwrap();
        std::fs::remove_file(&second).unwrap();
        s.cards[0] = "my card.mcd".into();
        s.prepare_cards(&root, true).unwrap();
        assert!(!first.exists() && second.is_file());
        std::fs::remove_file(&second).unwrap();
        s.cards = [String::new(), import.to_string_lossy().into_owned()];
        s.prepare_cards(&root, true).unwrap();
        assert!(first.is_file() && !second.exists());
        assert_eq!(std::fs::read(&import).unwrap(), used);

        std::fs::remove_file(&first).unwrap();
        s.cards[1] = "invalid.mcd".into();
        let invalid = root.join("invalid.mcd");
        assert!(s.prepare_cards(&root, true).is_err(), "missing import");
        for data in [b"MC".to_vec(), vec![0; 128 * 1024]] {
            std::fs::write(&invalid, &data).unwrap();
            assert!(s.prepare_cards(&root, true).is_err());
            assert_eq!(std::fs::read(&invalid).unwrap(), data);
            assert!(!first.exists() && !second.exists());
        }
        s.cards[1].clear();
        std::fs::rename(&invalid, &second).unwrap();
        assert!(s.prepare_cards(&root, true).is_err(), "protect damaged defaults too");
        assert!(!first.exists());
        assert_eq!(std::fs::read(&second).unwrap(), vec![0; 128 * 1024]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn settings_round_trip_through_the_game_parser() {
        let mut doc: toml_edit::DocumentMut = EXAMPLE.parse().unwrap();
        let mut s = Settings::load(&doc);
        assert!(s.discord && !s.retroachievements);
        assert_eq!(s.ra_popup_corner, "top-right");
        assert_eq!(s.ra_popup_seconds, 6);
        s.ra_popup_corner = "bottom-left".into();
        s.ra_popup_seconds = 9;
        s.language = Lang::Pt;
        assert_eq!(s.game_language, "en");
        s.game_language = "fr".into();
        s.confirm_exit = false;
        s.aspect_ratio = "16:9";
        s.discord = false;
        s.retroachievements = true;
        s.hd_fonts = false;
        s.discs = [r"D:\Games\PE2 (Disc 1).chd".into(), String::new()];
        s.scale = 6;
        s.subpixel = false;
        s.bilinear = true;
        s.fullscreen = true;
        s.hide_cursor = false;
        s.graphics_api = "opengl".into();
        s.window_size = "1280x960".into();
        s.cards = ["cards/one.mcd".into(), "cards/two.mcd".into()];
        s.controller = "Xbox 360 Controller".into();
        s.vibration = false;
        s.trigger_press = 45;
        s.stick_walk = 20;
        s.volume = 40;
        s.gameplay[1] = true; // fast_doors
        s.keys[4] = "KeyJ".into(); // cross
        s.pads[8] = "Mode".into(); // start
        s.store(&mut doc);
        let text = doc.to_string();
        assert!(text.contains("# PE2DE saves settings/pe2.toml"), "comments kept");
        let config: crate::config::Config = toml::from_str(&text).expect("the game reads it");
        assert_eq!(config.general.language.as_deref(), Some("pt"));
        assert_eq!(config.general.game_language.as_deref(), Some("fr"));
        assert_eq!(Settings::load(&doc).game_language, "fr");
        s.game_language = "en".into();
        s.store(&mut doc);
        assert!(doc["general"].get("game_language").is_none());
        assert_eq!(config.general.confirm_exit, Some(false));
        assert!(doc["general"].get("deck_mode").is_none());
        assert_eq!(config.video.fullscreen, Some(true));
        assert_eq!(config.video.widescreen, Some(true));
        assert_eq!(config.general.discord, Some(false));
        assert_eq!(config.general.retroachievements, Some(true));
        assert_eq!(config.general.ra_popup_corner.as_deref(), Some("bottom-left"));
        assert_eq!(config.general.ra_popup_seconds, Some(9));
        assert_eq!(Settings::load(&doc).ra_popup_corner, "bottom-left");
        assert_eq!(Settings::load(&doc).ra_popup_seconds, 9);
        assert!(Settings::load(&doc).retroachievements);
        assert_eq!(config.video.hd_fonts, Some(false));
        assert_eq!(config.discs.disc1.as_deref(), Some(Path::new(r"D:\Games\PE2 (Disc 1).chd")));
        assert_eq!(config.discs.disc2, None);
        assert_eq!(config.video.scale, Some(6));
        assert_eq!(config.video.subpixel, Some(false));
        assert_eq!(config.video.texture_filter.as_deref(), Some("bilinear"));
        assert_eq!(config.video.hide_cursor, Some(false));
        assert_eq!(config.video.graphics_api.as_deref(), Some("opengl"));
        assert_eq!(config.video.window_size.as_deref(), Some("1280x960"));
        assert_eq!(config.memcard.slot1.as_deref(), Some(Path::new("cards/one.mcd")));
        assert_eq!(config.memcard.slot2.as_deref(), Some(Path::new("cards/two.mcd")));
        assert_eq!(Settings::load(&doc).cards, s.cards);
        assert_eq!(config.input.controller.as_deref(), Some("Xbox 360 Controller"));
        assert_eq!(config.input.vibration, Some(false));
        assert_eq!(config.input.trigger_press, Some(45));
        assert_eq!((config.input.stick_walk, config.input.stick_run), (Some(20), Some(0)));
        assert_eq!(config.audio.volume, Some(40));
        assert_eq!(config.gameplay.fast_doors, Some(true));
        assert_eq!(config.gameplay.save_anywhere, Some(false));
        assert_eq!(config.input.keyboard.get("cross").map(String::as_str), Some("KeyJ"));
        assert_eq!(config.input.keyboard.get("up").map(String::as_str), Some("ArrowUp"));
        assert_eq!(config.input.gamepad.get("start").map(String::as_str), Some("Mode"));
        let again = Settings::load(&doc);
        assert!(again.keys[4] == "KeyJ" && again.pads[8] == "Mode" && !again.vibration);
        assert!(again.language == Lang::Pt && again.scale == 6 && again.bilinear && !again.subpixel);
        assert!(again.graphics_api == "opengl" && again.window_size == "1280x960");
    }
}
