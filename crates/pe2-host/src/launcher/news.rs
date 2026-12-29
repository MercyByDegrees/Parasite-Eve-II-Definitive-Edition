//! Local update receipts. Neither checking for offers nor starting a download
//! counts as an update. A pack may change independently of the executable.
use super::{Lang, Launcher, Nav, accent, cover, egui};
use crate::launcher_update::{VERSION, version};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

const NOTES: &str = include_str!("../../res/launcher-highlights.toml");
const APP: &str = "last-launcher-update.txt";
const PACK: &str = "last-hd-pack-update.txt";
const EMPTY: &str = "0.0.0";

struct Notice {
    receipt: PathBuf,
    version: String,
    lines: Vec<String>,
}

#[derive(Default)]
pub(super) struct Updates(Vec<Notice>);

fn lines(text: &str, language: Lang) -> Vec<String> {
    let Ok(mut all) = toml::from_str::<HashMap<String, Vec<String>>>(text) else { return vec![] };
    all.remove(language.code())
        .or_else(|| all.remove("en"))
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.chars().count() <= 100 && !s.contains(char::is_control))
        .take(3)
        .collect()
}

fn remember(path: &Path, value: &str) {
    let write = || -> io::Result<()> {
        use io::Write;
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let result = file.write_all(value.as_bytes());
        drop(file);
        let result = result.and_then(|_| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    };
    if let Err(e) = write() {
        eprintln!("pe2: could not remember update dismissal: {e}");
    }
}

// The first build with receipts supports upgrading from the old updater,
// manual ZIP replacement and existing managed profiles.
fn due(path: &Path, installed: &str, legacy: Option<&str>) -> bool {
    let Some(current) = version(installed) else { return false };
    let last = fs::read_to_string(path).ok().and_then(|s| version(s.trim()));
    let previous = last.or_else(|| legacy.and_then(version)).unwrap_or(current);
    if previous != [0; 3] && current > previous {
        return true;
    }
    if last.is_none() || (previous == [0; 3] && current != [0; 3]) {
        remember(path, installed);
    }
    false
}

fn pending_versions(pack: Option<&str>) -> (bool, bool) {
    let dir = crate::paths::user_dir().join("settings");
    let existing = crate::config::file_path().is_file() || dir.join("last-card-save.txt").is_file();
    let app = due(&dir.join(APP), VERSION, (existing || crate::launcher_update::restarting()).then_some("1.1.8"));
    let hd = due(&dir.join(PACK), pack.unwrap_or(EMPTY), existing.then_some("1.1.3"));
    (app, hd)
}

pub(crate) fn managed_pending(installed: bool) -> bool {
    let pack = installed.then(crate::pack_store::installed_version);
    let (app, hd) = pending_versions(pack.as_deref());
    app || hd
}

impl Updates {
    pub(super) fn load(pack: Option<&str>, lang: Lang) -> Self {
        let (app, hd) = pending_versions(pack);
        let mut updates = Self::default();
        if app {
            updates.push(APP, VERSION, NOTES, lang);
        }
        if hd && let Some(v) = pack {
            updates.add_pack(v, lang);
        }
        updates
    }

    fn push(&mut self, file: &str, v: &str, notes: &str, lang: Lang) {
        self.0.push(Notice {
            receipt: crate::paths::user_dir().join("settings").join(file),
            version: v.to_owned(),
            lines: lines(notes, lang),
        });
    }

    fn add_pack(&mut self, v: &str, lang: Lang) {
        let notes = crate::pack_store::highlights(v).unwrap_or_default();
        self.push(PACK, v, &notes, lang);
    }

    pub(super) fn pack_installed(&mut self, v: &str, lang: Lang) {
        if due(&crate::paths::user_dir().join("settings").join(PACK), v, None) {
            self.add_pack(v, lang);
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.0.is_empty()
    }

    fn dismiss(&mut self) {
        for n in self.0.drain(..) {
            remember(&n.receipt, &n.version);
        }
    }
}

impl Launcher {
    // Only draw this panel until dismissed. An input can't also reach Play,
    // the sign-in form or the download button beneath it.
    pub(super) fn news_screen(&mut self, ui: &mut egui::Ui) {
        use egui::{Color32, RichText, vec2};
        let lang = self.lang();
        let (title, app, ok, fallback) = match lang {
            Lang::En => ("What’s new", "Launcher", "Continue", "The update is installed and ready to use."),
            Lang::Pt => ("Novidades", "Inicializador", "Continuar", "Atualização instalada e pronta para uso."),
            Lang::Fr => ("Nouveautés", "Lanceur", "Continuer", "La mise à jour est installée."),
            Lang::Es => ("Novedades", "Lanzador", "Continuar", "La actualización está instalada."),
            Lang::De => ("Neuigkeiten", "Launcher", "Weiter", "Das Update wurde installiert."),
            Lang::It => ("Novità", "Launcher", "Continua", "Aggiornamento installato."),
            Lang::Zh => ("更新内容", "启动器", "继续", "更新已安装。"),
        };
        let full = ui.max_rect();
        cover::backdrop(ui, self.art.as_ref(), false);
        let margin = if self.news.0.len() == 1 { 114. } else { 30. };
        let mut panel = full.shrink2(vec2(38., margin));
        panel.set_left((panel.right() - 524.).max(panel.left()));
        self.focus.frame(&self.nav);
        let mut close = self.nav.contains(&Nav::Back);
        ui.scope_builder(egui::UiBuilder::new().max_rect(panel), |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(5, 17, 13, 237))
                .stroke(ui.visuals().window_stroke)
                .corner_radius(8.)
                .inner_margin(26.)
                .show(ui, |ui| {
                    ui.set_min_size(panel.size() - vec2(52., 52.));
                    ui.colored_label(accent(ui), RichText::new("DIVERGENT EVOLUTION").size(13.).strong());
                    ui.add_space(4.);
                    ui.label(RichText::new(title).size(31.).strong().color(Color32::WHITE));
                    ui.add_space(14.);
                    egui::ScrollArea::vertical().max_height(ui.available_height() - 60.).show(ui, |ui| {
                        for notice in &self.news.0 {
                            ui.separator();
                            ui.add_space(8.);
                            let component = if notice.receipt.ends_with(APP) { app } else { "HD Pack" };
                            ui.label(
                                RichText::new(format!("{component}   v{}", notice.version))
                                    .size(19.)
                                    .strong()
                                    .color(accent(ui)),
                            );
                            ui.add_space(6.);
                            if notice.lines.is_empty() {
                                ui.label(fallback);
                            }
                            for line in &notice.lines {
                                ui.horizontal_top(|ui| {
                                    ui.colored_label(accent(ui), "•");
                                    ui.add(egui::Label::new(RichText::new(line).size(16.)).wrap());
                                });
                                ui.add_space(5.);
                            }
                            ui.add_space(8.);
                        }
                    });
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                        ui.spacing_mut().button_padding = vec2(24., 10.);
                        close |= self.focus.primary(ui, ok, true);
                    });
                });
        });
        if close {
            self.news.dismiss();
            self.focus.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_install_repair_and_downgrade_stay_quiet() {
        let dir = std::env::temp_dir().join(format!("pe2-news-baseline-{}", std::process::id()));
        let p = dir.join(PACK);
        assert!(!due(&p, EMPTY, None));
        assert!(!due(&p, "1.1.9", None));
        assert!(!due(&p, "1.1.9", None));
        assert!(!due(&p, EMPTY, None));
        assert!(!due(&p, "1.1.1", None));
        assert!(!due(&p, "1.1.9", None));
        assert!(due(&p, "1.1.10", None));
        fs::remove_file(p).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn combined_notice_waits_for_dismissal_and_tracks_each_release() {
        let dir = std::env::temp_dir().join(format!("pe2-news-combined-{}", std::process::id()));
        let app = dir.join(APP);
        let pack = dir.join(PACK);
        assert!(due(&app, "1.1.9", Some("1.1.8")));
        assert!(!due(&pack, "1.1.3", None));
        assert!(due(&pack, "1.1.4", None));
        assert!(due(&pack, "1.1.4", None));
        let mut updates = Updates(vec![
            Notice { receipt: app.clone(), version: "1.1.9".into(), lines: vec![] },
            Notice { receipt: pack.clone(), version: "1.1.4".into(), lines: vec![] },
        ]);
        updates.dismiss();
        assert!(!updates.pending());
        assert!(!due(&app, "1.1.9", Some("1.1.8")));
        assert!(!due(&pack, "1.1.4", None));
        assert!(due(&app, "1.1.10", None));
        assert!(due(&pack, "1.1.5", None));
        fs::remove_file(app).unwrap();
        fs::remove_file(pack).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn short_localized_highlights_with_safe_fallback() {
        let translated: HashMap<String, Vec<String>> = toml::from_str(NOTES).unwrap();
        for (lang, code, _, _) in super::super::LANGS {
            let items = lines(NOTES, lang);
            assert_eq!(items, translated[code]);
            assert!(!items.is_empty());
        }
        assert!(lines("broken", Lang::En).is_empty());
        assert_eq!(lines(r#"en = ["  ", "a", "b", "c", "d"]"#, Lang::Zh), ["a", "b", "c"]);
    }
}
